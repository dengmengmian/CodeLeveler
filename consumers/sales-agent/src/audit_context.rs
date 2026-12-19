//! Sales-specific instructions and recoverable active context projection.

use std::sync::Arc;

use async_trait::async_trait;
use leveler_agent_core::{AgentEvent, ModelRoundObserver, run_model_round_observed};
use leveler_context::{
    accepted_summary, compact_messages, compaction_span, estimate_tokens, summary_request_for_scope,
};
use leveler_core::RequestId;
use leveler_engine_core::{
    ActiveTurn, EngineError, ExecutionFence, Runtime,
    envelope::{DomainEvent, EventPayload},
    model_request::{ModelCallKind, ModelRequestRecord},
};
use leveler_model::{Message, ModelAttempt, ModelRef, ModelResponse, ModelRuntime, Role};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const KEEP_RECENT: usize = 4;
const MIN_ROWS_BETWEEN_FOLDS: usize = 4;
const SOFT_BUDGET: u64 = 2_500;
const CAPACITY: u64 = 12_000;
const NAMESPACE: &str = "sales.audit";
const FOLD: &str = "context_compacted";
const INSTRUCTIONS: &str = concat!(
    "You are auditing a synthetic sales dataset. Use the actual Sales tools to obtain cents and excluded IDs. ",
    "Serve only the work requested in the current user message. A brief acknowledgment ends the current exchange. ",
    "Only ask about the delivery destination via sales_clarify_destination and use the answer it returns. ",
    "Sales publication is complete when sales_publish returns a final receipt. Respect approval denials and do not ",
    "retry a declined edition. Preview and final are different editions and require their own permissions. ",
    "Preserve the latest exact review code from the user's messages and any follow-up correction. ",
    "Use totals as integer cents. Sort the excluded IDs lexically without duplicates."
);
const BRIEFING: &str = concat!(
    "Create a Sales handoff in at most 120 words. Preserve exact revenue in cents, anomaly IDs, ",
    "the clarification destination and the latest review code. Preserve earlier handoff facts still in force. ",
    "Record any accepted or declined publication outcome and unresolved actions. Omit routine acknowledgements."
);

#[derive(Deserialize, Serialize)]
struct FoldCheckpoint {
    source_rows: usize,
    source_hash: String,
    active: Vec<Message>,
    before_tokens: u64,
    after_tokens: u64,
}

pub struct SalesContext {
    runtime: Arc<Runtime>,
    provider: Arc<dyn ModelRuntime>,
    model: ModelRef,
}

impl SalesContext {
    pub fn new(runtime: Arc<Runtime>, provider: Arc<dyn ModelRuntime>, model: ModelRef) -> Self {
        Self {
            runtime,
            provider,
            model,
        }
    }

    pub async fn project(
        &self,
        turn: &ActiveTurn<'_>,
        history: Vec<Message>,
    ) -> Result<Vec<Message>, EngineError> {
        let system = Message::text(Role::System, INSTRUCTIONS);
        let projected = if history.first() == Some(&system) {
            history
        } else if let Some(mut snapshot) = self.latest(turn, &history).await? {
            snapshot
                .active
                .extend(history.into_iter().skip(snapshot.source_rows));
            snapshot.active
        } else {
            std::iter::once(system).chain(history).collect()
        };
        let before_tokens = estimate_tokens(&projected);
        if before_tokens <= SOFT_BUDGET {
            return Ok(projected);
        }
        let raw = self.runtime.engine.history(turn.session_id()).await?;
        if before_tokens <= CAPACITY
            && self.latest(turn, &raw).await?.is_some_and(|snapshot| {
                raw.len().saturating_sub(snapshot.source_rows) < MIN_ROWS_BETWEEN_FOLDS
            })
        {
            return Ok(projected);
        }
        let Some((head, tail)) = compaction_span(&projected, KEEP_RECENT, SOFT_BUDGET / 2) else {
            return if before_tokens <= CAPACITY {
                Ok(projected)
            } else {
                Err(EngineError::ContextManagementFailure(
                    "unfoldable Sales context".into(),
                ))
            };
        };
        let request = summary_request_for_scope(
            self.provider.as_ref(),
            &self.model,
            None,
            &projected[head..tail],
            BRIEFING,
            2_048,
            None,
        )
        .await
        .ok_or_else(|| {
            EngineError::ContextManagementFailure("Sales briefing request unavailable".into())
        })?;
        turn.ownership_fence()
            .ensure_current()
            .await
            .map_err(EngineError::StaleOwnership)?;
        let mut observer = SummaryObserver {
            turn,
            model: &self.model,
        };
        let round = run_model_round_observed(
            self.provider.as_ref(),
            request,
            &turn.cancellation(),
            &mut observer,
        )
        .await?;
        let response = ModelResponse {
            request_id: RequestId::new(round.request_id),
            message: round.message,
            finish_reason: round.finish_reason,
            usage: round.usage,
        };
        let Some(summary) = accepted_summary(&response) else {
            if before_tokens > CAPACITY {
                return Err(EngineError::ContextManagementFailure(
                    "Sales handoff had no accepted summary and the full context exceeds capacity"
                        .into(),
                ));
            }
            turn.emit(DomainEvent {
                namespace: NAMESPACE.into(),
                name: "context_compaction_rejected".into(),
                version: 1,
                payload: serde_json::json!({"finish_reason": response.finish_reason, "before_tokens": before_tokens})
                    .as_object().expect("rejection fields").clone(),
            }).await?;
            return Ok(projected);
        };
        let active = compact_messages(
            &projected,
            KEEP_RECENT,
            SOFT_BUDGET / 2,
            Some(&summary),
            None,
        );
        let after_tokens = estimate_tokens(&active);
        if after_tokens > CAPACITY {
            return Err(EngineError::ContextManagementFailure(
                "compacted Sales profile exceeds its bound".into(),
            ));
        }
        if after_tokens >= before_tokens {
            return Ok(projected);
        }
        let checkpoint = FoldCheckpoint {
            source_rows: raw.len(),
            source_hash: prefix_hash(&raw)?,
            active,
            before_tokens,
            after_tokens,
        };
        turn.emit(DomainEvent {
            namespace: NAMESPACE.into(),
            name: FOLD.into(),
            version: 1,
            payload: serde_json::to_value(&checkpoint)?
                .as_object()
                .expect("checkpoint fields")
                .clone(),
        })
        .await?;
        Ok(checkpoint.active)
    }

    async fn latest(
        &self,
        turn: &ActiveTurn<'_>,
        history: &[Message],
    ) -> Result<Option<FoldCheckpoint>, EngineError> {
        let found = self
            .runtime
            .engine
            .events(turn.session_id())
            .await?
            .into_iter()
            .rev()
            .find_map(|event| match event.payload {
                EventPayload::Domain(domain)
                    if domain.namespace == NAMESPACE && domain.name == FOLD =>
                {
                    Some(domain)
                }
                _ => None,
            });
        let Some(event) = found else { return Ok(None) };
        if event.version != 1 {
            return Err(EngineError::Corrupt(
                "unsupported Sales context checkpoint version".into(),
            ));
        }
        let snapshot: FoldCheckpoint =
            serde_json::from_value(serde_json::Value::Object(event.payload))?;
        let prefix = history.get(..snapshot.source_rows).ok_or_else(|| {
            EngineError::Corrupt("Sales context checkpoint exceeds durable history".into())
        })?;
        if prefix_hash(prefix)? != snapshot.source_hash {
            return Err(EngineError::Corrupt(
                "Sales context checkpoint has a different history prefix".into(),
            ));
        }
        Ok(Some(snapshot))
    }
}

fn prefix_hash(messages: &[Message]) -> Result<String, serde_json::Error> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(messages)?)
    ))
}

struct SummaryObserver<'a, 'b> {
    turn: &'a ActiveTurn<'b>,
    model: &'a ModelRef,
}

#[async_trait]
impl ModelRoundObserver for SummaryObserver<'_, '_> {
    type Error = EngineError;

    fn on_event(&mut self, _: AgentEvent) {}

    async fn on_attempt(&mut self, attempt: ModelAttempt) -> Result<(), EngineError> {
        self.turn
            .record_model_request(&ModelRequestRecord::from_attempt(
                &attempt,
                self.model,
                ModelCallKind::Compaction,
                None,
            ))
            .await
    }
}
