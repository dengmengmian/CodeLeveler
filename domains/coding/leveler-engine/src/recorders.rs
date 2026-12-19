//! Approver/clarifier wrappers that record every request/decision into the
//! event stream — approvals were never persisted before the engine.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::sync::mpsc::{Receiver, Sender, error::TrySendError};
use tokio_util::sync::CancellationToken;

use leveler_core::TurnId;
use leveler_engine_core::TurnInteraction;
use leveler_execution::{
    ApprovalDecision, ApprovalOutcome, ApprovalRequest, Approver, ClarificationRequest, Clarifier,
    ClarifyOutcome,
};

use crate::EngineEvent;
use crate::ports::{ChildToolEvent, EventBarrier, PortError};

/// Bounded bridge from the executor's synchronous observer to the async event
/// log pump. Transient deltas may be dropped under pressure. The first
/// canonical event that cannot enter the queue is retained separately and
/// turns the run into an explicit overload failure.
///
/// The channel carries both events and flush markers, so a [`Self::flush`]
/// resolves exactly when the pump has durably appended everything emitted
/// before it — the side-effect barrier rides the same ordered queue and can
/// never race the events it waits for.
#[derive(Clone)]
pub struct EventEmitter {
    clock_origin: std::time::Instant,
    clock_id: String,
    tx: Sender<PumpItem>,
    state: EventPumpState,
    cancel: CancellationToken,
}

/// One unit of pump work: an event to persist-then-forward, or a flush marker
/// to acknowledge once every item before it has been handled.
///
/// `EngineEvent` is large (trace payloads on `SubAgentStarted` /
/// `SubAgentFinished`); boxing it would add a heap hop on every persist.
#[allow(clippy::large_enum_variant)]
pub enum PumpItem {
    Event(EngineEvent),
    Flush(tokio::sync::oneshot::Sender<Result<(), String>>),
}

#[derive(Clone)]
pub struct EventPumpState {
    overloaded: Arc<AtomicBool>,
    overflow: Arc<Mutex<Option<EngineEvent>>>,
}

impl EventEmitter {
    pub fn channel(
        capacity: usize,
        cancel: CancellationToken,
    ) -> (Self, Receiver<PumpItem>, EventPumpState) {
        let (tx, rx) = tokio::sync::mpsc::channel(capacity);
        let state = EventPumpState {
            overloaded: Arc::new(AtomicBool::new(false)),
            overflow: Arc::new(Mutex::new(None)),
        };
        (
            Self {
                clock_origin: std::time::Instant::now(),
                clock_id: leveler_core::new_uuid_string(),
                tx,
                state: state.clone(),
                cancel,
            },
            rx,
            state,
        )
    }

    pub fn emit(&self, event: EngineEvent) {
        if self.state.is_overloaded() {
            return;
        }
        match self.tx.try_send(PumpItem::Event(event)) {
            Ok(()) => {}
            Err(
                TrySendError::Full(PumpItem::Event(event))
                | TrySendError::Closed(PumpItem::Event(event)),
            ) if event.is_transient() => {}
            Err(
                TrySendError::Full(PumpItem::Event(event))
                | TrySendError::Closed(PumpItem::Event(event)),
            ) => {
                if !self.state.overloaded.swap(true, Ordering::AcqRel) {
                    *self.state.overflow.lock().unwrap() = Some(event);
                    self.cancel.cancel();
                }
            }
            // try_send returns what we sent; we only send Event here.
            Err(
                TrySendError::Full(PumpItem::Flush(_)) | TrySendError::Closed(PumpItem::Flush(_)),
            ) => {
                unreachable!("emit only sends PumpItem::Event")
            }
        }
    }

    /// Resolve once the pump has durably appended every event emitted before
    /// this call, or report why it cannot. Uses an awaiting send (never drops
    /// the marker): the barrier must not silently degrade under load.
    pub async fn flush(&self) -> Result<(), String> {
        if self.state.is_overloaded() {
            return Err("event pump overloaded; canonical event was dropped".into());
        }
        let (ack_tx, ack_rx) = tokio::sync::oneshot::channel();
        self.tx
            .send(PumpItem::Flush(ack_tx))
            .await
            .map_err(|_| "event pump closed before flush".to_string())?;
        ack_rx
            .await
            .map_err(|_| "event pump dropped the flush ack".to_string())?
    }
}

impl EventPumpState {
    pub fn is_overloaded(&self) -> bool {
        self.overloaded.load(Ordering::Acquire)
    }

    pub fn take_overflow(&self) -> Option<EngineEvent> {
        self.overflow.lock().unwrap().take()
    }
}

/// The engine's side-effect barrier: flushing the turn's event pump makes
/// every canonical event emitted so far durable (see `EventLog`). Handed to
/// the harness as the turn's [`EventBarrier`].
pub struct PumpBarrier {
    pub events: EventEmitter,
}

#[async_trait]
impl EventBarrier for PumpBarrier {
    async fn flush(&self) -> Result<(), PortError> {
        self.events.flush().await.map_err(PortError::Persistence)
    }

    fn record_tool_timing(
        &self,
        call_id: &str,
        agent_id: Option<&str>,
        started: std::time::Instant,
        finished: bool,
    ) {
        self.events.emit(EngineEvent::ToolExecutionTiming {
            clock_id: self.events.clock_id.clone(),
            call_id: call_id.into(),
            agent_id: agent_id.map(str::to_owned),
            started_ms: started
                .saturating_duration_since(self.events.clock_origin)
                .as_millis() as u64,
            elapsed_ms: started.elapsed().as_millis() as u64,
            finished,
        });
    }

    /// Enqueue a delegated agent's tool event on the SAME queue `flush`
    /// drains. That ordering is the whole point: a separate channel would let
    /// the flush marker overtake the event, and the barrier would report a
    /// side effect durable that is not recorded yet.
    fn record_child_tool_event(&self, event: ChildToolEvent) {
        self.events.emit(match event {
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
                // A child's model step is the child's own; the durable
                // execution-round identity here belongs to the parent loop.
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
        });
    }
}

pub struct RecordingApprover {
    pub inner: Arc<dyn Approver>,
    pub events: EventEmitter,
    pub turn_id: TurnId,
}

#[async_trait]
impl Approver for RecordingApprover {
    /// Delegate: this only records: wrapping a headless approver must not make
    /// the run look attended, or its denials get reported as user refusals.
    fn has_human(&self) -> bool {
        self.inner.has_human()
    }

    async fn decide(&self, request: &ApprovalRequest) -> ApprovalDecision {
        match self.decide_or_supersede(request).await {
            ApprovalOutcome::Decided(decision) => decision,
            // A superseded question is not a decision. Only callers without a
            // re-resolution loop reach this plain entry point, so refuse
            // rather than invent a grant.
            ApprovalOutcome::Superseded => ApprovalDecision::Deny,
        }
    }

    async fn decide_or_supersede(&self, request: &ApprovalRequest) -> ApprovalOutcome {
        self.ask(&self.turn_id, request).await
    }
}

#[async_trait]
impl TurnInteraction for RecordingApprover {
    type Request = ApprovalRequest;
    type Answer = ApprovalOutcome;

    async fn ask(&self, turn: &TurnId, request: &Self::Request) -> Self::Answer {
        if turn != &self.turn_id {
            return ApprovalOutcome::Superseded;
        }
        let mut request = request.clone();
        request.turn_id = Some(turn.clone());
        self.events.emit(EngineEvent::ApprovalRequested {
            grant: request.grant.clone(),
            id: request.id.clone(),
            call_id: Some(request.call_id.clone()),
            agent_id: request.agent_id.clone(),
            tool: request.tool.clone(),
            summary: request.description.clone(),
            command: request.command.clone(),
            risk: format!("{:?}", request.risk),
            reason_code: request.reason_code.clone(),
        });
        let outcome = self.inner.decide_or_supersede(&request).await;
        let decision = match &outcome {
            ApprovalOutcome::Decided(decision) => match decision {
                ApprovalDecision::ApproveOnce => "approve_once".to_string(),
                ApprovalDecision::ApproveSession => "approve_session".to_string(),
                ApprovalDecision::ApproveProject => "approve_project".to_string(),
                ApprovalDecision::ApproveAlways => "approve_always".to_string(),
                ApprovalDecision::Deny => "deny".to_string(),
            },
            // Nobody decided: the permission profile changed while the
            // question waited. Recording it as `superseded` keeps the log
            // honest — the question closed without a grant, and it is not a
            // user refusal.
            ApprovalOutcome::Superseded => "superseded".to_string(),
        };
        self.events.emit(EngineEvent::ApprovalResolved {
            id: request.id.clone(),
            call_id: Some(request.call_id.clone()),
            agent_id: request.agent_id.clone(),
            decision,
        });
        outcome
    }
}

pub struct RecordingClarifier {
    pub inner: Arc<dyn Clarifier>,
    pub events: EventEmitter,
    pub turn_id: TurnId,
}

#[async_trait]
impl Clarifier for RecordingClarifier {
    fn has_human(&self) -> bool {
        // Recording is an event-layer decoration, never an answerer. The host
        // fact belongs to the wrapped clarifier and must survive the wrap, or
        // the tool surface would treat a UI-backed turn as headless.
        self.inner.has_human()
    }

    async fn clarify(&self, request: &ClarificationRequest) -> ClarifyOutcome {
        self.ask(&self.turn_id, request).await
    }
}

#[async_trait]
impl TurnInteraction for RecordingClarifier {
    type Request = ClarificationRequest;
    type Answer = ClarifyOutcome;

    async fn ask(&self, turn: &TurnId, request: &Self::Request) -> Self::Answer {
        if turn != &self.turn_id {
            return ClarifyOutcome::Cancelled;
        }
        let mut request = request.clone();
        request.turn_id = Some(turn.clone());
        self.events.emit(EngineEvent::ClarificationRequested {
            id: request.id.clone(),
            question: request.question.clone(),
            options: request.options.clone(),
            call_id: request.call_id.clone(),
            tool: request.tool.clone(),
            questions: request.questions.clone(),
        });
        let outcome = self.inner.clarify(&request).await;
        self.events.emit(EngineEvent::ClarificationAnswered {
            id: request.id.clone(),
            answer: match &outcome {
                ClarifyOutcome::Answered(reply) => reply.text.clone(),
                _ => String::new(),
            },
            images: match &outcome {
                ClarifyOutcome::Answered(reply) => reply.image_refs(),
                _ => Vec::new(),
            },
            outcome: outcome.label().to_string(),
        });
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_timing_uses_one_monotonic_timeline_and_survives_the_event_queue() {
        use std::time::{Duration, Instant};
        let (mut events, mut rx, _) = EventEmitter::channel(4, CancellationToken::new());
        let origin = Instant::now() - Duration::from_secs(100);
        events.clock_origin = origin;
        let barrier = PumpBarrier { events };
        let started = origin + Duration::from_secs(5);
        barrier.record_tool_timing("a", None, started, false);
        barrier.record_tool_timing("a", None, started, true);
        barrier.record_tool_timing("b", Some("child"), origin + Duration::from_secs(10), true);
        for (id, agent, start, finished) in [
            ("a", None, 5000, false),
            ("a", None, 5000, true),
            ("b", Some("child"), 10000, true),
        ] {
            let PumpItem::Event(event) = rx.try_recv().unwrap() else {
                panic!("event expected")
            };
            assert!(!event.is_transient());
            let (_, payload) = event.to_row().unwrap();
            let EngineEvent::ToolExecutionTiming {
                clock_id: _,
                call_id,
                agent_id,
                started_ms,
                elapsed_ms,
                finished: ended,
            } = EngineEvent::from_payload(&payload).unwrap()
            else {
                panic!("timing expected")
            };
            assert_eq!(call_id, id);
            assert_eq!(agent_id.as_deref(), agent);
            assert_eq!(started_ms, start);
            assert_eq!(ended, finished);
            assert!(elapsed_ms >= 90_000);
        }
    }

    struct ProjectApprover;
    #[async_trait]
    impl Approver for ProjectApprover {
        async fn decide(&self, _: &ApprovalRequest) -> ApprovalDecision {
            ApprovalDecision::ApproveProject
        }
    }

    #[tokio::test]
    async fn resource_approval_audit_uses_the_exact_host_request_binding() {
        let (events, mut receiver, _) =
            EventEmitter::channel(4, tokio_util::sync::CancellationToken::new());
        let approver = RecordingApprover {
            inner: Arc::new(ProjectApprover),
            events,
            turn_id: TurnId::new("turn-a"),
        };
        let request = ApprovalRequest {
            id: leveler_core::ApprovalId::new("approval-a"),
            turn_id: None,
            call_id: "call-a".into(),
            agent_id: None,
            action_fingerprint: "fp".into(),
            tool: "run_command".into(),
            risk: leveler_execution::RiskLevel::Network,
            description: "model description is not authority".into(),
            command: Some("git push origin main".into()),
            paths: Vec::new(),
            grant: Some(leveler_coding_grants::GrantRequest {
                project_identity: "project-a".into(),
                bindings: vec![leveler_coding_grants::GrantBinding {
                    capability: leveler_coding_grants::Capability::RemoteMutate,
                    resource: leveler_coding_grants::ResourceIdentity::ConfiguredRemote {
                        repository: "repo-a".into(),
                        remote_name: "origin".into(),
                        canonical_url: "https://example.test/a.git".into(),
                        transport: "https".into(),
                    },
                }],
            }),
            write_scope_expanded: false,
            reason_code: None,
            exact_call_only: false,
        };
        assert_eq!(
            approver.decide(&request).await,
            ApprovalDecision::ApproveProject
        );
        match receiver.recv().await.unwrap() {
            PumpItem::Event(EngineEvent::ApprovalRequested { grant, .. }) => {
                assert_eq!(grant, request.grant)
            }
            _ => panic!("unexpected event"),
        }
        match receiver.recv().await.unwrap() {
            PumpItem::Event(EngineEvent::ApprovalResolved { decision, .. }) => {
                assert_eq!(decision, "approve_project")
            }
            _ => panic!("unexpected event"),
        }
    }

    #[tokio::test]
    async fn transient_overflow_is_lossy_without_failing_the_turn() {
        let (emitter, mut rx, state) =
            EventEmitter::channel(1, tokio_util::sync::CancellationToken::new());
        emitter.emit(EngineEvent::AssistantDelta {
            text: "first".into(),
        });
        emitter.emit(EngineEvent::AssistantDelta {
            text: "dropped".into(),
        });
        drop(emitter);

        assert!(matches!(
            rx.recv().await,
            Some(PumpItem::Event(EngineEvent::AssistantDelta { text })) if text == "first"
        ));
        assert!(rx.recv().await.is_none());
        assert!(!state.is_overloaded());
        assert!(state.take_overflow().is_none());
    }

    #[tokio::test]
    async fn canonical_overflow_is_retained_and_reported() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (emitter, mut rx, state) = EventEmitter::channel(1, cancel.clone());
        emitter.emit(EngineEvent::AssistantDelta {
            text: "first".into(),
        });
        emitter.emit(EngineEvent::PhaseChanged {
            from: leveler_coding_workflow::AgentState::Understand,
            to: leveler_coding_workflow::AgentState::Plan,
        });
        drop(emitter);

        assert!(cancel.is_cancelled());
        assert!(state.is_overloaded());
        assert!(matches!(
            rx.recv().await,
            Some(PumpItem::Event(EngineEvent::AssistantDelta { .. }))
        ));
        assert!(rx.recv().await.is_none());
        assert!(matches!(
            state.take_overflow(),
            Some(EngineEvent::PhaseChanged { .. })
        ));
    }

    /// The shape that broke in production: one parent and three children all
    /// emitting canonical tool events into a single channel. With the capacity
    /// the turn actually uses, a burst that large must fit — this is the
    /// regression for session `446c71ad`, where 256 slots did not.
    #[tokio::test]
    async fn a_four_agent_burst_fits_the_turn_s_buffer() {
        // Same capacity `run_turn` allocates.
        const CAPACITY: usize = 4096;
        let cancel = tokio_util::sync::CancellationToken::new();
        let (emitter, mut rx, state) = EventEmitter::channel(CAPACITY, cancel.clone());

        // 230 tool calls is what the real session made; four producers
        // interleaved, two canonical events each.
        let agents = ["main", "agent-euclid", "agent-newton", "agent-curie"];
        let mut emitted = 0;
        for i in 0..230 {
            let agent = agents[i % agents.len()];
            let agent_id = (agent != "main").then(|| agent.to_string());
            emitter.emit(EngineEvent::ToolCallStarted {
                call_id: format!("c{i}"),
                name: "read".into(),
                arguments: "{}".into(),
                parallel: true,
                risk: None,
                agent_id: agent_id.clone(),
                model_step: None,
            });
            emitter.emit(EngineEvent::ToolCallFinished {
                exit_code: None,
                stop: None,
                call_id: format!("c{i}"),
                name: "read".into(),
                is_error: false,
                preview: "ok".into(),
                agent_id,
                applied_diff: None,
            });
            emitted += 2;
        }
        drop(emitter);

        assert!(
            !state.is_overloaded(),
            "a four-agent burst must not overload the buffer"
        );
        assert!(!cancel.is_cancelled(), "and must not cancel the run");
        let mut drained = 0;
        while let Some(item) = rx.recv().await {
            if matches!(item, PumpItem::Event(_)) {
                drained += 1;
            }
        }
        assert_eq!(drained, emitted, "no canonical event was dropped");
    }

    /// When it does overload, the report must name the event and the agent.
    /// The bare "engine event buffer overloaded" string sent someone reading
    /// SQLite by hand to find out which of four agents was flooding.
    #[tokio::test]
    async fn an_overflow_names_the_event_and_the_producer() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (emitter, _rx, state) = EventEmitter::channel(1, cancel.clone());
        emitter.emit(EngineEvent::AssistantDelta { text: "a".into() });
        emitter.emit(EngineEvent::ToolCallFinished {
            exit_code: None,
            stop: None,
            call_id: "c9".into(),
            name: "read".into(),
            is_error: false,
            preview: "ok".into(),
            agent_id: Some("agent-newton".into()),
            applied_diff: None,
        });

        let overflow = state.take_overflow().expect("the canonical event is kept");
        assert_eq!(overflow.producer(), "agent-newton");
        let rendered = crate::EngineError::EventBufferOverloaded {
            event_type: overflow.to_row().unwrap().0,
            producer: overflow.producer().to_string(),
            capacity: 1,
            turn_id: "t-1".into(),
        }
        .to_string();
        for expected in ["tool_call_finished", "agent-newton", "1-slot", "t-1"] {
            assert!(
                rendered.contains(expected),
                "diagnostic must name {expected}: {rendered}"
            );
        }
    }

    /// A flush marker is acknowledged only after the pump has consumed every
    /// item queued before it, and an overloaded pump refuses the flush — the
    /// barrier never resolves optimistically.
    #[tokio::test]
    async fn flush_after_overload_reports_the_failure() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (emitter, _rx, state) = EventEmitter::channel(1, cancel.clone());
        emitter.emit(EngineEvent::AssistantDelta { text: "a".into() });
        emitter.emit(EngineEvent::PhaseChanged {
            from: leveler_coding_workflow::AgentState::Understand,
            to: leveler_coding_workflow::AgentState::Plan,
        }); // overflows: canonical
        assert!(state.is_overloaded());
        let err = emitter
            .flush()
            .await
            .expect_err("overloaded flush must fail");
        assert!(err.contains("overloaded"), "unexpected error: {err}");
    }
}

#[cfg(test)]
mod approver_delegation_tests {
    use super::*;
    use leveler_execution::AutoApprove;

    /// A decorator that answers `has_human()` for itself re-labels a headless
    /// run as an attended one, and every denial downstream then reads as "the
    /// user refused" — for something no user ever saw.
    #[tokio::test]
    async fn recording_approver_reports_the_inner_approver_s_humanity() {
        let (events, _rx, _state) =
            EventEmitter::channel(4, tokio_util::sync::CancellationToken::new());
        let recorder = RecordingApprover {
            inner: Arc::new(AutoApprove),
            events,
            turn_id: TurnId::new("t1"),
        };
        assert!(
            !recorder.has_human(),
            "wrapping AutoApprove must not conjure a human"
        );
    }
}
