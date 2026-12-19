//! Shared domain composition for the embedded and IPC Sales entrypoints.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use leveler_agent_core::{Agent, LoopStop, ModelStepLimits, ToolRuntime};
use leveler_engine_core::{
    ActiveTurn, EngineError, RuntimeBuilder, RuntimeDomain, TaskOutcome,
    host::{HostInteractions, RuntimeHost},
    tool_host::{Access, AdmittedCall, ResourceAction, ToolAuthority, ToolExecution, ToolMode},
};
use leveler_model::{Message, ModelRuntime, ToolCall, ToolDefinition};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::audit_context::SalesContext;
use crate::audit_store::{
    Audit, AuditReceipt, AuditStore, Destination, Edition, WriteError, valid_review_code,
};
use crate::{SalesTools, dataset, real_registry};

const CLARIFY: &str = "sales_clarify_destination";
const PUBLISH: &str = "sales_publish";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PublicationAck {
    Deliver,
    Hold,
}

pub async fn build_sales_runtime(
    state: &Path,
    publication_ack: PublicationAck,
) -> Result<RuntimeHost, EngineError> {
    let (provider, model) = real_registry("TAOTOKEN_API_KEY", "https://taotoken.net/api/v1")
        .map_err(EngineError::Config)?;
    let provider: Arc<dyn ModelRuntime> = provider;
    let agent = Agent::new(provider.clone(), model.clone())
        .with_context_window(16_384)
        .with_max_output_tokens(Some(2_048))
        .with_limits(ModelStepLimits {
            model_step_ceiling: Some(16),
            max_duration: Some(Duration::from_secs(180)),
            ..ModelStepLimits::default()
        });
    let runtime = Arc::new(
        RuntimeBuilder::new(state.join("runtime"))
            .build(agent, ToolMode::Assisted)
            .await?,
    );
    let store = AuditStore::open(&state.join("sales"))
        .await
        .map_err(sales_storage_error)?;
    let interactions = HostInteractions::default();
    let (reads, _) = SalesTools::new(dataset());
    let domain = Arc::new(SalesDomain {
        reads,
        store,
        interactions: interactions.clone(),
        publication_ack,
        context: SalesContext::new(runtime.clone(), provider, model),
    });
    Ok(RuntimeHost::new(runtime, domain, interactions))
}

struct SalesDomain {
    reads: SalesTools,
    store: AuditStore,
    interactions: HostInteractions,
    context: SalesContext,
    publication_ack: PublicationAck,
}

fn sales_storage_error(_error: std::io::Error) -> EngineError {
    EngineError::Execution {
        detail: "Sales data is unavailable".into(),
        model: None,
    }
}

fn refused(content: impl Into<String>) -> ToolExecution {
    ToolExecution::NoEffect {
        content: content.into(),
    }
}

fn executed(content: impl Into<String>, evidence: impl Into<String>) -> ToolExecution {
    ToolExecution::Executed {
        content: content.into(),
        evidence: evidence.into(),
    }
}

fn write_failure(error: WriteError) -> ToolExecution {
    match error {
        WriteError::BeforeWrite(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            refused("Sales record already exists. Read the previously confirmed outcome.")
        }
        WriteError::BeforeWrite(_) => refused("Sales record could not be created."),
        WriteError::Unknown(_) => ToolExecution::Unknown,
    }
}

fn publish_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "edition": { "enum": ["preview", "final"] },
            "destination": { "enum": Destination::OPTIONS },
            "total_cents": { "type": "integer" },
            "east_cents": { "type": "integer" },
            "west_cents": { "type": "integer" },
            "excluded_ids": { "type": "array", "items": { "type": "string" }, "uniqueItems": true },
            "review_code": { "type": "string", "pattern": "^[A-Z0-9-]{3,40}$" },
        },
        "required": ["edition", "destination", "total_cents", "east_cents", "west_cents", "excluded_ids", "review_code"],
        "additionalProperties": false,
    })
}

#[async_trait]
impl RuntimeDomain for SalesDomain {
    async fn context(
        &self,
        turn: &ActiveTurn<'_>,
        history: Vec<Message>,
    ) -> Result<Vec<Message>, EngineError> {
        let destination = self
            .store
            .destination(turn.session_id())
            .await
            .map_err(sales_storage_error)?;
        self.context.project(turn, history, destination).await
    }

    async fn complete(
        &self,
        turn: &ActiveTurn<'_>,
        _stop: &LoopStop,
    ) -> Result<TaskOutcome, EngineError> {
        let published = self
            .store
            .receipt(turn.session_id(), Edition::Final)
            .await
            .map_err(sales_storage_error)?;
        let completed = match published {
            Some(receipt) => self
                .store
                .destination(turn.session_id())
                .await
                .map_err(sales_storage_error)?
                .is_some_and(|destination| receipt.audit.validate(destination)),
            None => false,
        };
        Ok(if completed {
            TaskOutcome::Completed
        } else {
            TaskOutcome::Yielded
        })
    }
}

#[async_trait]
impl ToolAuthority for SalesDomain {
    fn definitions(&self) -> Vec<ToolDefinition> {
        let mut definitions = self.reads.definitions();
        definitions.extend([
            ToolDefinition {
                name: CLARIFY.into(),
                description: "Ask the person to choose the destination for this audit: finance or operations. Use this when the destination has not been confirmed.".into(),
                input_schema: json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            },
            ToolDefinition {
                name: PUBLISH.into(),
                description: "Publish a preview or final audit to the confirmed destination. Each edition is a separate approval. Supply the exact verified sales facts and current review code.".into(),
                input_schema: publish_schema(),
            },
        ]);
        definitions
    }

    async fn resolve(&self, call: &ToolCall) -> Result<ResourceAction, String> {
        let (resource, action, access) = match call.name.as_str() {
            CLARIFY => ("audit.destination", call.name.clone(), Access::Read),
            PUBLISH => {
                let audit: Audit =
                    serde_json::from_value(call.arguments.clone()).map_err(|_| "invalid audit")?;
                if !valid_review_code(&audit.review_code) {
                    return Err("invalid audit review code".into());
                }
                let resource = match audit.edition {
                    Edition::Preview => "audit.preview",
                    Edition::Final => "audit.final",
                };
                (
                    resource,
                    format!("sales_publish/{}", audit.review_code),
                    Access::Write,
                )
            }
            "sales_list" | "sales_summary" | "sales_validate" => {
                ("dataset.audit_sample", call.name.clone(), Access::Read)
            }
            _ => return Err("unknown Sales resource".into()),
        };
        Ok(ResourceAction {
            version: 1,
            authority: "sales.audit".into(),
            resource: resource.into(),
            action,
            generation: 1,
            access,
        })
    }

    async fn invoke(
        &self,
        admitted: AdmittedCall<'_>,
        cancellation: CancellationToken,
    ) -> ToolExecution {
        if self.resolve(admitted.call()).await.as_ref() != Ok(admitted.resource())
            || cancellation.is_cancelled()
        {
            return refused("Sales resource or permission changed before execution.");
        }
        match admitted.call().name.as_str() {
            CLARIFY => self.clarify(&admitted, cancellation).await,
            PUBLISH => self.publish(&admitted, cancellation).await,
            _ => match self
                .reads
                .execute(admitted.call().clone(), cancellation)
                .await
            {
                Ok(outcome) if !outcome.is_error => executed(outcome.content, "sales.dataset.read"),
                Ok(outcome) => refused(outcome.content),
                Err(_) => refused("Sales data read failed."),
            },
        }
    }
}

impl SalesDomain {
    async fn clarify(
        &self,
        admitted: &AdmittedCall<'_>,
        cancellation: CancellationToken,
    ) -> ToolExecution {
        let session = admitted.session_id();
        match self.store.destination(session).await {
            Ok(Some(destination)) => {
                return executed(
                    json!({"destination": destination}).to_string(),
                    "sales.destination.existing",
                );
            }
            Ok(None) => {}
            Err(_) => return refused("The confirmed Sales destination is unavailable."),
        }
        let answer = self
            .interactions
            .clarify(
                session,
                admitted.turn_id(),
                "Which destination should receive the Sales audit?".into(),
                Destination::OPTIONS.map(str::to_owned).to_vec(),
                cancellation,
            )
            .await;
        let Ok(answer) = answer else {
            return refused("The Sales destination was not confirmed.");
        };
        let Some(destination) = Destination::from_answer(&answer) else {
            return refused("Choose finance or operations.");
        };
        if let Err(error) = self.store.choose(session, destination).await {
            return write_failure(error);
        }
        executed(
            json!({"destination": destination}).to_string(),
            "sales.destination.confirmed",
        )
    }

    async fn publish(
        &self,
        admitted: &AdmittedCall<'_>,
        cancellation: CancellationToken,
    ) -> ToolExecution {
        let Ok(audit) = serde_json::from_value::<Audit>(admitted.call().arguments.clone()) else {
            return refused("Invalid Sales audit.");
        };
        let session = admitted.session_id();
        let Ok(Some(destination)) = self.store.destination(session).await else {
            return refused("Confirm the Sales destination before publishing.");
        };
        if !audit.validate(destination) {
            return refused("Sales facts or destination do not match the audit dataset.");
        }
        let receipt = AuditReceipt {
            session_id: session.clone(),
            turn_id: admitted.turn_id().clone(),
            operation_id: admitted.operation_id().into(),
            audit,
        };
        if let Err(error) = self.store.publish(&receipt).await {
            return write_failure(error);
        }
        if self.publication_ack == PublicationAck::Hold {
            if self.store.witness_publication_hold(&receipt).await.is_err() {
                return ToolExecution::Unknown;
            }
            cancellation.cancelled().await;
            return ToolExecution::Unknown;
        }
        ToolExecution::Applied {
            content: serde_json::to_string(&receipt).expect("audit receipt serializes"),
            evidence: receipt.operation_id,
        }
    }
}
