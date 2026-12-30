//! Follow-up turns on a settled delegated child.
//!
//! A follow-up continues the SAME child identity (parent session + child id):
//! its persisted transcript lives in the parent event stream as
//! `SubAgentTranscriptAppended` rows. The follow-up runs through the existing
//! restricted child executor (role, write scope, pinned model, approvals) and
//! records its own activation pair (`SubAgentFollowupStarted` /
//! `SubAgentFollowupFinished`) without touching the parent task lifecycle or
//! re-settling the original `SubAgentFinished`.

use std::sync::Arc;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use leveler_coding_workflow::ChildSpawnSpec;
use leveler_core::SessionId;
use leveler_engine::{
    ChildToolEvent, EngineError, EngineEvent, EventBarrier, EventLog, PortError, TranscriptSink,
    storage_model_request,
};
use leveler_lifecycle::{ChildStop, StopReason};
use leveler_model::{ContentPart, Message};

use crate::AgentError;
use crate::child_profile::AgentRole;
use crate::coding::factory::TurnProfile;
use crate::coding::run::CodingRuntime;
use crate::{ContinuationPolicy, ModelRequestRecord, StepLimits};

/// Outcome of one follow-up activation of a delegated child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildFollowupOutcome {
    pub ok: bool,
    pub summary: String,
    pub stop: Option<ChildStop>,
}

// The follow-up channel carries one `EngineEvent` per activation; indirection
// would add an allocation on the hot path for a single long-lived queue.
#[allow(clippy::large_enum_variant)]
enum FollowupItem {
    Event {
        event: EngineEvent,
        ack: Option<tokio::sync::oneshot::Sender<Result<(), String>>>,
    },
    Flush(tokio::sync::oneshot::Sender<Result<(), String>>),
}

struct FollowupBarrier {
    tx: mpsc::UnboundedSender<FollowupItem>,
}

#[async_trait::async_trait]
impl EventBarrier for FollowupBarrier {
    async fn flush(&self) -> Result<(), PortError> {
        let (ack_tx, ack_rx) = tokio::sync::oneshot::channel();
        self.tx
            .send(FollowupItem::Flush(ack_tx))
            .map_err(|_| PortError::Persistence("child follow-up event sink closed".into()))?;
        match ack_rx.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(PortError::Persistence(error)),
            Err(_) => Err(PortError::Persistence(
                "child follow-up event sink dropped the flush ack".into(),
            )),
        }
    }

    fn record_child_tool_event(&self, event: ChildToolEvent) {
        let mapped = match event {
            ChildToolEvent::Started {
                agent_id,
                call_id,
                name,
                arguments,
                risk,
            } => EngineEvent::ToolCallStarted {
                call_id,
                name,
                arguments,
                parallel: false,
                risk,
                agent_id: Some(agent_id),
                model_step: None,
            },
            ChildToolEvent::Finished {
                agent_id,
                call_id,
                name,
                is_error,
                preview,
            } => EngineEvent::ToolCallFinished {
                exit_code: None,
                stop: None,
                call_id,
                name,
                is_error,
                preview,
                agent_id: Some(agent_id),
                applied_diff: None,
            },
            ChildToolEvent::Ownership {
                agent_id,
                action,
                detail,
            } => EngineEvent::DelegationStage {
                action,
                detail: format!("{agent_id}: {detail}"),
            },
            ChildToolEvent::Transcript { agent_id, messages } => {
                EngineEvent::SubAgentTranscriptAppended {
                    id: agent_id,
                    messages,
                }
            }
        };
        let _ = self.tx.send(FollowupItem::Event {
            event: mapped,
            ack: None,
        });
    }
}

struct FollowupSink {
    tx: mpsc::UnboundedSender<FollowupItem>,
    child_id: String,
    model_requests: Arc<dyn leveler_storage::ModelRequestStore>,
    session_id: SessionId,
    input_tokens: u64,
    output_tokens: u64,
    cached_input_tokens: u64,
}

impl FollowupSink {
    fn capped(value: u64) -> u32 {
        value.min(u32::MAX as u64) as u32
    }
}

#[async_trait::async_trait]
impl TranscriptSink for FollowupSink {
    async fn append(&mut self, messages: &[Message]) -> Result<(), PortError> {
        if !messages.is_empty() {
            let (ack_tx, ack_rx) = tokio::sync::oneshot::channel();
            self.tx
                .send(FollowupItem::Event {
                    event: EngineEvent::SubAgentTranscriptAppended {
                        id: self.child_id.clone(),
                        messages: messages.to_vec(),
                    },
                    ack: Some(ack_tx),
                })
                .map_err(|_| PortError::Persistence("child follow-up event sink closed".into()))?;
            match ack_rx.await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => return Err(PortError::Persistence(error)),
                Err(_) => {
                    return Err(PortError::Persistence(
                        "child follow-up event sink dropped the append ack".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    async fn record_model_request(&mut self, record: &ModelRequestRecord) -> Result<(), PortError> {
        let record = ModelRequestRecord {
            agent_id: Some(self.child_id.clone()),
            ..record.clone()
        };
        let row = storage_model_request(&record, &self.session_id);
        self.model_requests
            .insert(&row)
            .await
            .map_err(|error| PortError::Persistence(error.to_string()))?;
        self.input_tokens = self.input_tokens.saturating_add(record.usage.input_tokens);
        self.output_tokens = self
            .output_tokens
            .saturating_add(record.usage.output_tokens);
        self.cached_input_tokens = self
            .cached_input_tokens
            .saturating_add(record.usage.cached_input_tokens);
        let _ = self.tx.send(FollowupItem::Event {
            event: EngineEvent::SubAgentProgress {
                id: self.child_id.clone(),
                active: true,
                input_tokens: Self::capped(self.input_tokens),
                output_tokens: Self::capped(self.output_tokens),
                cached_input_tokens: Self::capped(self.cached_input_tokens),
            },
            ack: None,
        });
        Ok(())
    }
}

fn child_stop(reason: StopReason) -> ChildStop {
    match reason {
        StopReason::Completed | StopReason::Answered => ChildStop::Completed,
        StopReason::BudgetExhausted | StopReason::TurnLimitReached => ChildStop::Budget,
        StopReason::Blocked
        | StopReason::Stalled
        | StopReason::Incomplete
        | StopReason::Yielded => ChildStop::Incomplete,
        StopReason::Cancelled => ChildStop::Cancelled,
    }
}

fn summary_text(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= 4000 {
        trimmed.to_string()
    } else {
        let head: String = trimmed.chars().take(4000).collect();
        format!("{head}…")
    }
}

impl CodingRuntime {
    /// Run one follow-up user turn on a settled delegated child in its own
    /// persisted conversation. The child's prior transcript and role/spec are
    /// supplied by the host from the durable spawn record; no parent task or
    /// parent transcript is started or modified here.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_child_followup(
        &self,
        parent_session_id: &SessionId,
        child_id: &str,
        role_label: &str,
        spec: &ChildSpawnSpec,
        prior: Vec<Message>,
        content: Vec<ContentPart>,
        observer: &mut (dyn FnMut(EngineEvent) + Send),
        cancellation: CancellationToken,
    ) -> Result<ChildFollowupOutcome, EngineError> {
        let role = AgentRole::from_label(role_label)
            .ok_or_else(|| EngineError::Config(format!("unknown child role `{role_label}`")))?;
        crate::sub_agent::ChildProfile::admit_recorded_activation(role_label, spec, None)
            .map_err(|reason| EngineError::Config(format!("child activation refused: {reason}")))?;
        // The follow-up must execute under exactly the session scope the host
        // admitted it for; never cross into a default or foreign session.
        if self.factory.tool_context.session_scope.as_deref() != Some(parent_session_id.as_str()) {
            return Err(EngineError::Config(
                "child follow-up session scope does not match the parent session".into(),
            ));
        }

        let profile = TurnProfile::Chat {
            continuation: ContinuationPolicy::UntilTerminal,
            limits: StepLimits::default(),
        };
        let parent = self.factory.build(profile, None).await?;
        let mut child = parent
            .child_for_spec(role, spec, None, None)
            .with_agent_id(child_id.to_string())
            .with_approver(self.approver.clone())
            .with_clarifier(self.clarifier.clone());
        // Preparation runs before the activation is announced, so a factory or
        // policy failure never leaves a durable Running follow-up behind.
        child.prepare_child_followup(role, spec).await?;

        let log = EventLog::new(
            self.engine.stores.events.as_ref(),
            parent_session_id.clone(),
        );
        log.append(
            None,
            EngineEvent::SubAgentFollowupStarted {
                id: child_id.to_string(),
            },
            &mut |event| observer(event),
        )
        .await?;

        let (tx, mut rx) = mpsc::unbounded_channel::<FollowupItem>();
        let barrier = Arc::new(FollowupBarrier { tx: tx.clone() });
        let child = child.with_event_barrier(barrier);
        let mut sink = FollowupSink {
            tx: tx.clone(),
            child_id: child_id.to_string(),
            model_requests: self.engine.stores.model_requests.clone(),
            session_id: parent_session_id.clone(),
            input_tokens: 0,
            output_tokens: 0,
            cached_input_tokens: 0,
        };
        let observer_tx = tx.clone();
        let observer_id = child_id.to_string();
        let mut child_observer = move |event: crate::AgentEvent| {
            let mapped = match event {
                crate::AgentEvent::ToolCall {
                    name, arguments, ..
                } => Some(EngineEvent::SubAgentActivity {
                    id: observer_id.clone(),
                    phase: "tool_started".to_string(),
                    tool: name,
                    preview: leveler_core::truncate_head_bytes(&arguments, 200, "…"),
                    is_error: false,
                }),
                crate::AgentEvent::ToolResult {
                    name,
                    is_error,
                    preview,
                    ..
                } => Some(EngineEvent::SubAgentActivity {
                    id: observer_id.clone(),
                    phase: "tool_finished".to_string(),
                    tool: name,
                    preview: leveler_core::truncate_head_bytes(&preview, 200, "…"),
                    is_error,
                }),
                crate::AgentEvent::SubAgentStarted { .. }
                | crate::AgentEvent::SubAgentFinished { .. }
                | crate::AgentEvent::SubAgentProgress { .. }
                | crate::AgentEvent::SubAgentActivity { .. } => Some(EngineEvent::from(event)),
                _ => None,
            };
            if let Some(event) = mapped {
                let _ = observer_tx.send(FollowupItem::Event { event, ack: None });
            }
        };

        let run = child.run_conversation(
            prior,
            content,
            &mut child_observer,
            &mut sink,
            cancellation.clone(),
        );
        tokio::pin!(run);
        let mut fatal: Option<EngineError> = None;
        let outcome = loop {
            tokio::select! {
                result = &mut run => break result,
                item = rx.recv() => match item {
                    Some(FollowupItem::Event { event, ack }) => {
                        let mut forward = |forwarded: EngineEvent| observer(forwarded);
                        match log.append(None, event, &mut forward).await {
                            Ok(()) => {
                                if let Some(ack) = ack {
                                    let _ = ack.send(Ok(()));
                                }
                            }
                            Err(error) => {
                                let text = error.to_string();
                                if let Some(ack) = ack {
                                    let _ = ack.send(Err(text.clone()));
                                }
                                // Fail closed: an unrecorded fact ends the
                                // activation instead of being silently dropped.
                                cancellation.cancel();
                                fatal = Some(error);
                                break Err(AgentError::Persistence(text));
                            }
                        }
                    }
                    Some(FollowupItem::Flush(ack)) => {
                        let flushed = match &fatal {
                            Some(error) => Err(error.to_string()),
                            None => Ok(()),
                        };
                        let _ = ack.send(flushed);
                    }
                    None => {}
                },
            }
        };
        if let Some(error) = fatal {
            return Err(error);
        }
        // Drain anything the child emitted right as it returned. Every append
        // is still checked: nothing may report success after a lost write.
        while let Ok(item) = rx.try_recv() {
            match item {
                FollowupItem::Event { event, ack } => {
                    let mut forward = |forwarded: EngineEvent| observer(forwarded);
                    match log.append(None, event, &mut forward).await {
                        Ok(()) => {
                            if let Some(ack) = ack {
                                let _ = ack.send(Ok(()));
                            }
                        }
                        Err(error) => {
                            if let Some(ack) = ack {
                                let _ = ack.send(Err(error.to_string()));
                            }
                            return Err(error);
                        }
                    }
                }
                FollowupItem::Flush(ack) => {
                    let _ = ack.send(Ok(()));
                }
            }
        }
        let (ok, summary, stop) = match outcome {
            Ok(outcome) => {
                let ok = matches!(
                    outcome.stop_reason,
                    StopReason::Completed | StopReason::Answered
                );
                let summary = if outcome.final_text.trim().is_empty() {
                    outcome.stop_detail.unwrap_or_default()
                } else {
                    outcome.final_text
                };
                (
                    ok,
                    summary_text(&summary),
                    Some(child_stop(outcome.stop_reason)),
                )
            }
            Err(AgentError::Cancelled) => (false, "已停止".to_string(), Some(ChildStop::Cancelled)),
            Err(error) => (
                false,
                summary_text(&error.to_string()),
                Some(ChildStop::Failed),
            ),
        };
        log.append(
            None,
            EngineEvent::SubAgentFollowupFinished {
                id: child_id.to_string(),
                ok,
                summary: summary.clone(),
                stop,
            },
            &mut |event| observer(event),
        )
        .await?;
        let _ = tx;
        Ok(ChildFollowupOutcome { ok, summary, stop })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn followup_sink_waits_for_durable_append_and_propagates_failure() {
        let db = leveler_storage::Database::connect_in_memory()
            .await
            .unwrap();
        let stores = leveler_storage::EngineStores::from_database(&db);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut sink = FollowupSink {
            tx,
            child_id: "c1".to_string(),
            model_requests: stores.model_requests.clone(),
            session_id: SessionId::new("s1"),
            input_tokens: 0,
            output_tokens: 0,
            cached_input_tokens: 0,
        };
        let handle = tokio::spawn(async move {
            sink.append(&[Message::text(leveler_model::Role::User, "continue")])
                .await
        });
        match rx.recv().await {
            Some(FollowupItem::Event { event, ack }) => {
                assert!(matches!(
                    event,
                    EngineEvent::SubAgentTranscriptAppended { ref id, .. } if id == "c1"
                ));
                let ack = ack.expect("a transcript append must wait for durability");
                let _ = ack.send(Err("disk full".to_string()));
            }
            other => panic!("unexpected follow-up item: {:?}", other.is_some()),
        }
        assert!(
            handle.await.unwrap().is_err(),
            "an append persistence failure must not report success"
        );
    }

    #[tokio::test]
    async fn followup_barrier_flush_reports_persistence_failure() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let barrier = FollowupBarrier { tx };
        let handle = tokio::spawn(async move { barrier.flush().await });
        match rx.recv().await {
            Some(FollowupItem::Flush(ack)) => {
                let _ = ack.send(Err("disk full".to_string()));
            }
            other => panic!("unexpected follow-up item: {:?}", other.is_some()),
        }
        assert!(
            handle.await.unwrap().is_err(),
            "flush must report a failed durable boundary"
        );
    }
}
