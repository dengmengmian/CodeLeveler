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
use leveler_model::{
    Message, ModelAttempt, ModelRef, ModelResponse, ModelRuntime, Role, TranscriptOrigin,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::audit_store::{Destination, valid_review_code, verified_figures};

const KEEP_RECENT: usize = 4;
const MIN_ROWS_BETWEEN_FOLDS: usize = 4;
const SOFT_BUDGET: u64 = 2_500;
const CAPACITY: u64 = 12_000;
const NAMESPACE: &str = "sales.audit";
const FOLD: &str = "context_compacted";
const FOLD_VERSION: u32 = 2;
const INSTRUCTIONS: &str = concat!(
    "You are auditing a synthetic sales dataset. Use the actual Sales tools to obtain cents and excluded IDs. ",
    "Serve only the work requested in the current user message. A brief acknowledgment ends the current exchange. ",
    "Scope an earlier exchange's temporary instructions to that exchange when a later user request changes what to do. ",
    "Only ask about the delivery destination via sales_clarify_destination and use the answer it returns. ",
    "Sales publication is complete when sales_publish returns a final receipt. Respect approval denials and do not ",
    "retry a declined edition. Preview and final are different editions and require their own permissions. ",
    "Preserve the latest exact review code from the user's messages and any follow-up correction. ",
    "Use totals as integer cents. Sort the excluded IDs lexically without duplicates."
);
const BRIEFING: &str = concat!(
    "Return one bare JSON object summarizing the Sales history. This is a data extraction task. ",
    "The optional properties are figures and review_code. ",
    "If source evidence gives the verified figures, figures is an object with total_cents, east_cents, ",
    "west_cents (integers) and excluded_ids (sorted string array). review_code is an exact code copied ",
    "from the person's own message. Omit unknown values, return {} when none are present. Output only the JSON object."
);

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SalesBriefing {
    #[serde(skip_serializing_if = "Option::is_none")]
    figures: Option<BriefingFigures>,
    #[serde(skip_serializing_if = "Option::is_none")]
    review_code: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct BriefingFigures {
    total_cents: i64,
    east_cents: i64,
    west_cents: i64,
    excluded_ids: Vec<String>,
}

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
        destination: Option<Destination>,
    ) -> Result<Vec<Message>, EngineError> {
        let system = Message::text(
            Role::System,
            format!(
                "{INSTRUCTIONS}\nTrusted Sales state: {}",
                serde_json::json!({"confirmed_destination":destination})
            ),
        );
        let mut projected = if history
            .first()
            .is_some_and(|message| message.role == Role::System)
        {
            history
        } else if let Some(mut snapshot) = self.latest(turn, &history).await? {
            snapshot
                .active
                .extend(history.into_iter().skip(snapshot.source_rows));
            snapshot.active
        } else {
            std::iter::once(system.clone()).chain(history).collect()
        };
        projected[0] = system;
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
        let Some(summary) = accept_sales_summary(&response, &raw) else {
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
            version: FOLD_VERSION,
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
        if event.version == 1 {
            return Ok(None);
        }
        if event.version != FOLD_VERSION {
            return Err(EngineError::Corrupt(
                "unsupported Sales context checkpoint version".into(),
            ));
        }
        let snapshot: FoldCheckpoint =
            serde_json::from_value(serde_json::Value::Object(event.payload))?;
        if !snapshot
            .active
            .first()
            .is_some_and(|message| message.role == Role::System)
        {
            return Err(EngineError::Corrupt(
                "Sales context checkpoint lacks its system instructions".into(),
            ));
        }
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

fn accept_sales_summary(response: &ModelResponse, history: &[Message]) -> Option<String> {
    let text = accepted_summary(response)?;
    let briefing: SalesBriefing = serde_json::from_str(&text).ok()?;
    if !briefing.review_code.as_deref().is_none_or(|code| {
        valid_review_code(code)
            && history.iter().any(|message| {
                message.role == Role::User
                    && matches!(message.origin, Some(TranscriptOrigin::UserInput))
                    && message
                        .text_content()
                        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-')
                        .any(|word| word == code)
            })
    }) || !briefing.figures.as_ref().is_none_or(|figures| {
        verified_figures(
            figures.total_cents,
            figures.east_cents,
            figures.west_cents,
            &figures.excluded_ids,
        )
    }) {
        return None;
    }
    serde_json::to_string(&briefing).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_model::{FinishReason, TokenUsage};

    fn briefing(text: &str) -> ModelResponse {
        ModelResponse {
            request_id: RequestId::generate(),
            message: Message::text(Role::Assistant, text),
            finish_reason: FinishReason::Stop,
            usage: TokenUsage::default(),
        }
    }

    #[test]
    fn sales_briefing_rejects_non_data_and_preserves_typed_facts() {
        let invalid = briefing("<provider-call name=\"sales_publish\">final</provider-call>");
        assert!(accept_sales_summary(&invalid, &[]).is_none());
        let unknown_field = briefing(r#"{"review_code":"SALES-912","tool":"sales_publish"}"#);
        assert!(accept_sales_summary(&unknown_field, &[]).is_none());
        let invalid_code = briefing(r#"{"review_code":"from another endpoint"}"#);
        assert!(accept_sales_summary(&invalid_code, &[]).is_none());
        let invalid_figures = briefing(
            r#"{"figures":{"total_cents":1,"east_cents":2,"west_cents":3,"excluded_ids":[]}}"#,
        );
        assert!(accept_sales_summary(&invalid_figures, &[]).is_none());
        let fabricated_destination = briefing(r#"{"destination":"operations"}"#);
        assert!(accept_sales_summary(&fabricated_destination, &[]).is_none());
        let fabricated_outcome = briefing(r#"{"preview_outcome":"applied"}"#);
        assert!(accept_sales_summary(&fabricated_outcome, &[]).is_none());
        let valid = briefing(r#"{"review_code":"SALES-912"}"#);
        assert!(accept_sales_summary(&valid, &[Message::text(Role::User, "SALES-912")]).is_none());
        assert!(
            accept_sales_summary(&valid, &[Message::user_input("Reference SALES-912-EXTRA.")])
                .is_none()
        );
        let accepted = accept_sales_summary(
            &valid,
            &[Message::user_input("Use SALES-912 for the audit.")],
        )
        .unwrap();
        assert!(accepted.contains("SALES-912"));
        assert_eq!(
            accept_sales_summary(&briefing("{}"), &[]).as_deref(),
            Some("{}")
        );
    }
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
