//! The turn runner: the ONE place a turn becomes durable.
//!
//! Each turn gets a `turns` row, its messages are stamped with the turn id,
//! its events flow through the persist-before-forward [`EventLog`], and its
//! approvals/clarifications are recorded. The engine owns all of that; what
//! actually runs inside the turn is a closure the harness supplies, and the
//! engine knows nothing about it beyond the facts it reports back.
//!
//! A harness observer is a sync callback and its future may be `!Send`, so
//! events are pumped over a bounded channel and drained concurrently on the
//! same task via `futures::join!` — ordering into the log is exactly
//! emission order.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use leveler_coding_workflow::ObjectiveAnchor;
use leveler_core::{GoalId, SessionId, TurnId};
use leveler_execution::{Approver, Clarifier};
use leveler_lifecycle::StopReason;
use leveler_model::{Message, Role};
use leveler_storage::{EngineStores, EventStore, MessageStore, ModelRequestStore};

use crate::log::EventLog;
use crate::ports::{EventBarrier, ExecutionFence, ModelRequestRecord, PortError, TranscriptSink};
use crate::recorders::{EventEmitter, RecordingApprover, RecordingClarifier};
use crate::{EngineError, EngineEvent, TurnKind, TurnOutcome, TurnUsage};

/// How many times one child may be continued after its activation died. A
/// child whose activations keep dying with their window is settled as lost
/// rather than resumed forever.
pub const MAX_CHILD_RESUMES: u32 = 3;

/// The mechanical input that starts a turn.
#[derive(Debug, Clone)]
pub enum TurnStart {
    /// A resumed turn has no new initiating message.
    Resume,
    /// A fresh user turn carries the request accepted into the write-ahead log.
    Fresh(Message),
    /// A fresh domain turn with its host-resolved objective. This is the
    /// durable continuation anchor; the model never reconstructs it.
    Anchored {
        message: Message,
        objective: ObjectiveAnchor,
        goal_id: Option<GoalId>,
        /// The session's durable goal declaration this turn was opened for.
        /// Consumed atomically with the turn's WAL row, so a crash can never
        /// leave the declaration to be adopted by an unrelated later turn.
        declaration: Option<String>,
    },
    /// Continue one exact turn lineage. `root_turn_id` remains stable across
    /// repeated provider failures/model switches.
    Continue {
        message: Option<Message>,
        objective: ObjectiveAnchor,
        root_turn_id: TurnId,
        goal_id: Option<GoalId>,
        /// See [`TurnStart::Anchored::declaration`].
        declaration: Option<String>,
    },
    /// Internal work performed inside an existing lineage/epoch.
    InternalLineage {
        objective: ObjectiveAnchor,
        root_turn_id: TurnId,
        goal_id: Option<GoalId>,
    },
    /// Legacy unscoped internal start. New node/repair turns reject this: an
    /// internal turn must name the lineage whose state it may consume.
    Internal,
}

/// Versioned write-ahead record for the input that initiated a fresh user
/// turn. It lives in the same row that makes the turn `running`, so a crash
/// can leave the transcript projection behind but can never lose the accepted
/// request itself.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct TurnInitiationPayload {
    version: u8,
    initiating_message: Message,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct TurnInitiationPayloadV2 {
    version: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    initiating_message: Option<Message>,
    objective: ObjectiveAnchor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    continuation_root_turn_id: Option<TurnId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    goal_id: Option<GoalId>,
}

/// Host-owned facts needed to continue an exact work lineage.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnContinuation {
    pub initiating_message: Option<Message>,
    pub objective: ObjectiveAnchor,
    pub root_turn_id: Option<TurnId>,
    pub goal_id: Option<GoalId>,
}

impl TurnInitiationPayload {
    const VERSION: u8 = 1;

    fn encode(message: Message) -> Result<String, EngineError> {
        if message.role != Role::User {
            return Err(EngineError::Config(
                "a turn initiating message must have the user role".to_string(),
            ));
        }
        Ok(serde_json::to_string(&Self {
            version: Self::VERSION,
            initiating_message: message,
        })?)
    }

    pub(crate) fn decode(payload: &str) -> Result<Message, EngineError> {
        let version = serde_json::from_str::<serde_json::Value>(payload)?
            .get("version")
            .and_then(|value| value.as_u64())
            .ok_or_else(|| EngineError::Corrupt("turn initiation payload has no version".into()))?;
        if version == 2 {
            return decode_turn_continuation(payload)?
                .initiating_message
                .ok_or_else(|| {
                    EngineError::Corrupt("continuation turn has no initiating message".into())
                });
        }
        let decoded: Self = serde_json::from_str(payload)?;
        if decoded.version != Self::VERSION {
            return Err(EngineError::Corrupt(format!(
                "unsupported turn initiation payload version {}",
                decoded.version
            )));
        }
        if decoded.initiating_message.role != Role::User {
            return Err(EngineError::Corrupt(
                "turn initiation payload is not a user message".to_string(),
            ));
        }
        Ok(decoded.initiating_message)
    }
}

fn encode_anchored(
    message: Option<Message>,
    objective: ObjectiveAnchor,
    root_turn_id: Option<TurnId>,
    goal_id: Option<GoalId>,
) -> Result<String, EngineError> {
    if message
        .as_ref()
        .is_some_and(|message| message.role != Role::User)
    {
        return Err(EngineError::Config(
            "a turn initiating message must have the user role".to_string(),
        ));
    }
    Ok(serde_json::to_string(&TurnInitiationPayloadV2 {
        version: 2,
        initiating_message: message,
        objective,
        continuation_root_turn_id: root_turn_id,
        goal_id,
    })?)
}

fn encode_internal_lineage(
    kind: &TurnKind,
    objective: ObjectiveAnchor,
    root_turn_id: TurnId,
    goal_id: Option<GoalId>,
) -> Result<String, EngineError> {
    let encoded = encode_anchored(None, objective, Some(root_turn_id), goal_id)?;
    let mut value: serde_json::Value = serde_json::from_str(&encoded)?;
    let object = value
        .as_object_mut()
        .ok_or_else(|| EngineError::Corrupt("turn lineage payload is not an object".into()))?;
    match kind {
        TurnKind::Node { node_id } => {
            object.insert("node_id".into(), serde_json::Value::String(node_id.clone()));
        }
        TurnKind::User | TurnKind::Chat => {}
    }
    Ok(serde_json::to_string(&value)?)
}

/// Decode a v2 continuation anchor. V1 rows remain readable by
/// [`decode_turn_initiating_message`] and are upgraded by the harness from
/// their initiating message and persisted turn kind.
pub fn decode_turn_continuation(payload: &str) -> Result<TurnContinuation, EngineError> {
    let decoded: TurnInitiationPayloadV2 = serde_json::from_str(payload)?;
    if decoded.version != 2 {
        return Err(EngineError::Corrupt(format!(
            "turn payload version {} has no continuation lineage",
            decoded.version
        )));
    }
    if decoded
        .initiating_message
        .as_ref()
        .is_some_and(|message| message.role != Role::User)
    {
        return Err(EngineError::Corrupt(
            "turn initiation payload is not a user message".to_string(),
        ));
    }
    Ok(TurnContinuation {
        initiating_message: decoded.initiating_message,
        objective: decoded.objective,
        root_turn_id: decoded.continuation_root_turn_id,
        goal_id: decoded.goal_id,
    })
}

/// Decode the authoritative initiating user message stored in `turns.payload`.
///
/// Asynchronous consumers must use this
/// boundary instead of duplicating the versioned wire format.
pub fn decode_turn_initiating_message(payload: &str) -> Result<Message, EngineError> {
    TurnInitiationPayload::decode(payload)
}

/// The initiating user message of a write-ahead payload, when the payload IS a
/// fresh turn.
///
/// A v2 continuation turn legitimately carries **no** new initiating message —
/// a bare resume re-enters an existing lineage with only an objective anchor —
/// so recovery paths that merely want to repair a missing transcript
/// projection must treat that as "nothing to rebuild", never as corruption.
/// Only a fresh user/chat turn has a message to project.
pub fn decode_turn_initiating_message_opt(payload: &str) -> Result<Option<Message>, EngineError> {
    let version = serde_json::from_str::<serde_json::Value>(payload)?
        .get("version")
        .and_then(|value| value.as_u64())
        .ok_or_else(|| EngineError::Corrupt("turn initiation payload has no version".into()))?;
    if version == 2 {
        return Ok(decode_turn_continuation(payload)?.initiating_message);
    }
    Ok(Some(TurnInitiationPayload::decode(payload)?))
}

/// Everything the engine offers the harness for one turn.
///
/// This is the whole seam. The engine hands over durable ports and the state
/// it read back; what the harness builds on top of them — a model loop, a
/// prompt, a tool surface — the engine never sees.
pub struct TurnPorts {
    pub turn_id: TurnId,
    /// Where harness events enter the persist-before-forward log.
    pub emitter: EventEmitter,
    /// Persists the transcript and the model-call rows for this turn.
    pub sink: TurnSink,
    /// The same request store, shared with owned child attempts so they can
    /// persist each attempt before retrying without borrowing the parent sink.
    pub model_requests: Arc<dyn ModelRequestStore>,
    /// The goal or root turn whose residual budget the execution consumes.
    pub budget_scope: String,
    /// Durable child terminal facts observed after ghost reconciliation. Their
    /// domain meaning belongs to the harness.
    pub finished_children: Vec<crate::log::FinishedChildFact>,
    /// Interrupted children this turn continues, already recorded as resumed.
    /// The harness launches their new activations.
    pub resumed_children: Vec<crate::ResumedChild>,
    /// Interrupted children this turn settled as lost before the harness ran.
    pub lost_children: Vec<crate::LostChild>,
    pub barrier: Arc<dyn EventBarrier>,
    pub fence: Arc<dyn ExecutionFence>,
    /// Durable goal identity for a Chat turn upgraded by `/goal`.
    pub goals: Arc<dyn crate::ports::GoalBinder>,
    /// The turn's approver/clarifier, wrapped so every request and decision
    /// is recorded before it is answered.
    pub approver: Arc<dyn Approver>,
    pub clarifier: Arc<dyn Clarifier>,
}

/// What the harness reports about a turn that ran to its own end.
///
/// `outcome` is the harness's own result type, carried through untouched —
/// the engine records the mechanical facts beside it and reads nothing from
/// it.
pub struct TurnFacts<T> {
    pub stop: StopReason,
    /// Model steps the harness started. Mechanical: it counts admitted model
    /// steps, including any a provider repair or a closeout nudge consumed.
    pub model_steps: u32,
    pub modified_files: Vec<String>,
    pub outcome: T,
}

/// Why the harness stopped without reporting facts.
#[derive(Debug)]
pub struct TurnFailure {
    /// A cancelled turn is `interrupted`, not `failed`: the run was stopped,
    /// it did not break.
    pub cancelled: bool,
    pub detail: String,
    /// This runtime lost the task mid-turn. The terminal write is skipped:
    /// the current owner decides the task's future.
    pub stale_ownership: bool,
    /// The provider failure behind this stop, when there was one.
    pub model: Option<leveler_model::ModelError>,
    /// Model steps the harness started before it failed. An interruption is
    /// not nothing: the terminal record keeps the work that actually happened.
    pub model_steps: u32,
    /// Files the harness had confirmed it modified before it failed, in the
    /// order it first recorded them.
    pub modified_files: Vec<String>,
}

impl From<TurnFailure> for EngineError {
    fn from(failure: TurnFailure) -> Self {
        if failure.cancelled {
            EngineError::Cancelled
        } else if failure.stale_ownership {
            EngineError::StaleOwnership(failure.detail)
        } else {
            EngineError::Execution {
                detail: failure.detail,
                model: failure.model,
            }
        }
    }
}

/// A finished turn, paired with whatever the harness returned for it.
pub struct TurnRecordedOutcome<T> {
    pub turn_id: TurnId,
    pub outcome: T,
}

/// A transcript sink that stamps every persisted message with the turn.
pub struct TurnSink {
    events: Arc<dyn EventStore>,
    messages: Arc<dyn MessageStore>,
    model_requests: Arc<dyn ModelRequestStore>,
    token: leveler_core::OwnershipToken,
    session_id: SessionId,
    turn_id: TurnId,
    budget_scope: String,
}

impl TurnSink {
    async fn append_payloads(&self, payloads: &[String]) -> Result<(), PortError> {
        self.messages
            .append_in_turn_owned(
                &self.token,
                &self.session_id,
                &self.turn_id,
                payloads,
                leveler_core::now(),
            )
            .await
            .map_err(|e| PortError::Persistence(e.to_string()))
    }
}

#[async_trait::async_trait]
impl TranscriptSink for TurnSink {
    async fn watermark(&mut self) -> Result<Option<u64>, PortError> {
        self.messages
            .count(&self.session_id)
            .await
            .map(Some)
            .map_err(|error| PortError::Persistence(error.to_string()))
    }

    async fn delivered_background_task_ids(&mut self) -> Result<Vec<String>, PortError> {
        let rows = self
            .messages
            .load(&self.session_id)
            .await
            .map_err(|error| PortError::Persistence(error.to_string()))?;
        let ids = rows
            .into_iter()
            .filter_map(|row| serde_json::from_str::<Message>(&row).ok()?.origin)
            .flat_map(|origin| origin.delivered_background_task_ids().to_vec())
            .collect();
        Ok(ids)
    }

    async fn background_task_results(&mut self) -> Result<Vec<EngineEvent>, PortError> {
        self.events
            .load_by_types(&self.session_id, &["background_task_finished"])
            .await
            .map_err(|error| PortError::Persistence(error.to_string()))?
            .into_iter()
            .map(|row| {
                EngineEvent::from_payload(&row.payload)
                    .map_err(|error| PortError::Persistence(error.to_string()))
            })
            .collect()
    }

    async fn append(&mut self, messages: &[Message]) -> Result<(), PortError> {
        let payloads: Vec<String> = messages
            .iter()
            .map(serde_json::to_string)
            .collect::<Result<_, _>>()
            .map_err(|e| PortError::Persistence(e.to_string()))?;
        self.append_payloads(&payloads).await
    }

    async fn append_input(
        &mut self,
        input_id: &str,
        message: &Message,
    ) -> Result<Option<u64>, PortError> {
        let payload =
            serde_json::to_string(message).map_err(|e| PortError::Persistence(e.to_string()))?;
        self.messages
            .append_input_in_turn_owned(
                &self.token,
                &self.session_id,
                &self.turn_id,
                input_id,
                &payload,
                leveler_core::now(),
            )
            .await
            .map_err(|e| match e {
                leveler_storage::OwnershipError::Stale { .. } => {
                    PortError::StaleOwnership(e.to_string())
                }
                other => PortError::Persistence(other.to_string()),
            })
    }

    async fn append_seed_input(
        &mut self,
        input_id: &str,
        message: &Message,
    ) -> Result<Option<u64>, PortError> {
        let payload =
            serde_json::to_string(message).map_err(|e| PortError::Persistence(e.to_string()))?;
        self.messages
            .append_seed_input_in_turn_owned(
                &self.token,
                &self.session_id,
                &self.turn_id,
                input_id,
                &payload,
                leveler_core::now(),
            )
            .await
            .map_err(|e| match e {
                leveler_storage::OwnershipError::Stale { .. } => {
                    PortError::StaleOwnership(e.to_string())
                }
                other => PortError::Persistence(other.to_string()),
            })
    }

    async fn append_partial_response(&mut self, text: &str) -> Result<(), PortError> {
        let message = Message::interrupted_response(text);
        let mut payload =
            serde_json::to_value(message).map_err(|e| PortError::Persistence(e.to_string()))?;
        // Host-only transcript metadata, ignored by model wire projections.
        // History uses the typed boolean, never a substring in model output.
        payload["incomplete"] = serde_json::Value::Bool(true);
        self.append_payloads(&[payload.to_string()]).await
    }

    async fn record_model_request(&mut self, record: &ModelRequestRecord) -> Result<(), PortError> {
        let mut row = storage_model_request(record, &self.session_id);
        if row.budget_scope.is_none() {
            row.budget_scope = Some(self.budget_scope.clone());
        }
        // The sink's turn is the call's turn. Auxiliary writers that do not
        // go through a turn sink leave the column unset.
        row.turn_id = Some(self.turn_id.as_str().to_string());
        self.model_requests
            .insert(&row)
            .await
            .map_err(|error| PortError::Persistence(error.to_string()))
    }
}

/// The durable row for one model call, whoever made it: the root turn, a
/// delegated child, or the harness-launched closure reviewer. The record
/// already carries the caller's `agent_id`; the engine owns the row's
/// identity and the session it belongs to.
pub fn storage_model_request(
    record: &ModelRequestRecord,
    session_id: &SessionId,
) -> leveler_storage::ModelRequestRecord {
    let finish_reason = serde_json::to_value(record.finish_reason)
        .ok()
        .and_then(|value| value.as_str().map(ToOwned::to_owned));
    leveler_storage::ModelRequestRecord {
        budget_scope: record.budget_scope.clone(),
        estimated_tokens: record.estimated_tokens,
        // The engine owns the row's identity; the provider's id rides
        // along as a diagnostic. Two calls that report the same id are
        // two rows, not a persistence failure that ends the turn.
        id: leveler_core::EventId::generate().into_inner(),
        provider_request_id: record.provider_request_id.clone(),
        session_id: session_id.clone(),
        provider: record.provider.clone(),
        model: record.model.clone(),
        input_tokens: record.usage.input_tokens,
        output_tokens: record.usage.output_tokens,
        // An attempt with no usage measurement does not establish zero cache use.
        cached_input_tokens: (record.usage.total() > 0).then_some(record.usage.cached_input_tokens),
        // Likewise recorded, never inferred: `None` here means the provider
        // reported no reasoning breakdown on this call.
        reasoning_tokens: record.usage.reasoning_tokens,
        cost_usd_micros: record.cost_usd_micros,
        projected_input_tokens: record.projected_input_tokens,
        projected_reasoning_tokens: record.projected_reasoning_tokens,
        agent_id: record.agent_id.clone(),
        finish_reason,
        error_kind: record.error_kind.clone(),
        error_detail: record.error_detail.clone(),
        turn_id: None,
        latency_ms: Some(record.latency_ms),
        attempt_ms: record.attempt_ms,
        connect_ms: record.connect_ms,
        ttft_ms: record.ttft_ms,
        max_event_gap_ms: record.max_event_gap_ms,
        retry_count: record.retry_count,
        kind: leveler_storage::ModelCallKind::from_stored(record.kind.as_str()),
        created_at: leveler_core::now(),
        reasoning_effort: record.reasoning_effort.clone(),
    }
}

/// The engine's [`ExecutionFence`]: before a tool dispatch,
/// re-read the task's current owner and compare it to this run's token.
/// Inherently check-then-dispatch (§ the fence guarantees a runtime already
/// known stale dispatches nothing new; it does not claim exactly-once).
pub(crate) struct OwnershipFence {
    ownership: Arc<dyn leveler_storage::OwnershipStore>,
    token: leveler_core::OwnershipToken,
}

#[async_trait::async_trait]
impl ExecutionFence for OwnershipFence {
    async fn ensure_current(&self) -> Result<(), String> {
        match self.ownership.current(&self.token.task_id).await {
            Ok(Some(owner))
                if owner.runtime.as_ref() == Some(&self.token.runtime_id)
                    && owner.epoch == self.token.owner_epoch =>
            {
                Ok(())
            }
            Ok(current) => Err(format!(
                "token {} is stale (current owner: {:?})",
                self.token,
                current.map(|o| (o.runtime, o.epoch))
            )),
            // A fence that cannot be verified must fail closed.
            Err(error) => Err(format!("ownership check failed: {error}")),
        }
    }
}

/// Everything a strategy needs to run persisted turns. Persistence enters
/// through the same narrow ports as the engine — never a concrete database.
pub struct TurnRunner<'a> {
    pub stores: &'a EngineStores,
    /// Proof of current task ownership; every authoritative write this
    /// runner performs is fenced on it.
    pub token: leveler_core::OwnershipToken,
    pub session_id: SessionId,
    pub log: &'a EventLog<'a>,
    pub approver: Arc<dyn Approver>,
    pub clarifier: Arc<dyn Clarifier>,
    /// Who speaks for a child this runtime lost. The engine detects the loss
    /// and writes the terminal either way; a harness supplies one so the
    /// terminal can also say what the child contributed (§F9.3). `None` is a
    /// harness with no child semantics at all — the engine's own tests, or
    /// another product on this kernel.
    pub lost_child_voice: Option<Arc<dyn crate::LostChildVoice>>,
}

/// The engine's [`crate::ports::GoalBinder`]: durable identity for a goal
/// declared inside a running Chat turn.
struct TurnGoalBinder {
    stores: EngineStores,
    token: leveler_core::OwnershipToken,
    session_id: SessionId,
    turn_id: TurnId,
    /// The budget owner this turn started under (its own id for a fresh Chat,
    /// the lineage root for a resumed one). The goal adopts it on bind.
    turn_budget_scope: String,
    bound: std::sync::Mutex<Option<GoalId>>,
}

fn binder_store_error(error: impl std::fmt::Display) -> PortError {
    PortError::Persistence(error.to_string())
}

fn binder_ownership_error(error: leveler_storage::OwnershipError) -> PortError {
    match error {
        leveler_storage::OwnershipError::Storage(inner) => {
            PortError::Persistence(inner.to_string())
        }
        other => PortError::StaleOwnership(other.to_string()),
    }
}

#[async_trait::async_trait]
impl crate::ports::GoalBinder for TurnGoalBinder {
    async fn bind(
        &self,
        objective: &str,
        acceptance: &[String],
        requirements: &[leveler_coding_workflow::RequirementSeed],
        relation: Option<crate::ports::TaskRelation>,
    ) -> Result<crate::ports::BoundGoal, PortError> {
        if let Some(bound) = self
            .bound
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return Ok(crate::ports::BoundGoal {
                goal: bound,
                opened: false,
            });
        }
        // The session's durable declaration wins: it was written atomically
        // with the Goal axis and may be the only surviving copy of the
        // objective after a crash.
        let pending = self
            .stores
            .sessions
            .pending_goal(&self.session_id)
            .await
            .map_err(binder_store_error)?;
        let objective = match &pending {
            // A stored declaration already went through the same projection.
            Some(text) => text.clone(),
            None => {
                // Goal identity is the durable (projected) objective. A raw
                // objective with a credential shape must match the sanitized
                // running-goal row instead of opening a duplicate identity.
                let (clean, found) = leveler_core::sanitize_model_visible(objective);
                if !found.is_empty() {
                    leveler_core::register_session_secrets(self.session_id.as_str(), &found);
                }
                leveler_core::scrub_registered_secrets(self.session_id.as_str(), &clean)
            }
        };
        let objective = objective.as_str();
        // Reopen a running goal for this exact objective if one exists —
        // a crash between `open` and the declaration clear leaves both facts
        // and must not create a duplicate identity.
        let running: Vec<leveler_storage::GoalRecord> = self
            .stores
            .goals
            .for_task(&self.token.task_id)
            .await
            .map_err(binder_store_error)?
            .into_iter()
            .filter(|goal| goal.state == leveler_storage::GoalState::Running)
            .collect();
        let same_objective = running.iter().find(|goal| goal.objective == objective);
        // A user declaration (`/goal`) is explicit intent: reuse the same
        // objective or open the declared goal. Without such a declaration, a
        // running goal may only be joined when the model explicitly says
        // `continue`. The old rule adopted the single running goal for any
        // restated objective, which silently merged an unrelated new task into
        // the old acceptance. `new` opens an independent goal; `None` refuses
        // to guess.
        let adopted = same_objective.is_none()
            && pending.is_none()
            && running.len() == 1
            && relation == Some(crate::ports::TaskRelation::Continue);
        if same_objective.is_none() && pending.is_none() && !running.is_empty() {
            match relation {
                Some(crate::ports::TaskRelation::Continue) if running.len() != 1 => {
                    return Err(PortError::Persistence(format!(
                        "task_relation_ambiguous: {} goals are running for this task; name the \
                         goal or declare task_relation \"new\"",
                        running.len()
                    )));
                }
                None => {
                    return Err(PortError::Persistence(format!(
                        "task_relation_required: this task already owes a running goal ({}). \
                         Set task_relation=\"continue\" to add this work to it, or \
                         task_relation=\"new\" to start an independent task with its own \
                         objective, acceptance and budget. The runtime will not guess.",
                        running
                            .first()
                            .map(|goal| goal.id.as_str())
                            .unwrap_or("<unknown>")
                    )));
                }
                _ => {}
            }
        }
        let existing = same_objective.or_else(|| adopted.then(|| &running[0]));
        let (goal, opened) = match existing {
            Some(goal) => (goal.id.clone(), false),
            None => (
                self.stores
                    .goals
                    .open_scoped(
                        &self.token,
                        objective,
                        acceptance,
                        requirements,
                        leveler_core::now(),
                    )
                    .await
                    .map_err(binder_ownership_error)?,
                true,
            ),
        };
        if adopted {
            // The user's instruction for this window is scope authority for the
            // goal it joined, exactly as a continuation message is: the
            // completion gate must cover what they asked for here, not only the
            // wording the goal was opened with.
            self.stores
                .goals
                .append_amendment(&self.token, &goal, objective)
                .await
                .map_err(binder_ownership_error)?;
        }
        self.attach(&goal).await?;
        if pending.is_some() {
            self.stores
                .sessions
                .clear_pending_goal(&self.session_id, objective)
                .await
                .map_err(binder_store_error)?;
        }
        Ok(crate::ports::BoundGoal { goal, opened })
    }

    async fn requirements(
        &self,
    ) -> Result<Vec<leveler_coding_workflow::RequirementItem>, PortError> {
        let Some(goal_id) = self.bound() else {
            return Ok(Vec::new());
        };
        self.stores
            .goals
            .requirements(&goal_id)
            .await
            .map_err(binder_store_error)
    }

    async fn requirement_history(&self) -> Result<Vec<crate::ports::RequirementEvent>, PortError> {
        let Some(goal_id) = self.bound() else {
            return Ok(Vec::new());
        };
        let records = self
            .stores
            .goals
            .requirement_log(&goal_id)
            .await
            .map_err(binder_store_error)?;
        Ok(records
            .into_iter()
            .map(|record| crate::ports::RequirementEvent {
                seq: record.seq,
                turn_id: record.turn_id,
                event: record.event,
            })
            .collect())
    }

    async fn record_scope(
        &self,
        declaration: &leveler_coding_workflow::ScopeDeclaration,
        evidenced: Option<&[String]>,
    ) -> Result<leveler_coding_workflow::ScopeProjection, PortError> {
        let Some(goal_id) = self.bound() else {
            return Err(PortError::Persistence(
                "no goal is bound to this turn; a scope declaration needs a target".to_string(),
            ));
        };
        self.stores
            .goals
            .record_scope(
                &self.token,
                &goal_id,
                &self.turn_id,
                declaration,
                evidenced,
                leveler_core::now(),
            )
            .await
            .map_err(|error| match error {
                leveler_storage::ScopeWriteError::Ownership(error) => binder_ownership_error(error),
                leveler_storage::ScopeWriteError::Scope(error) => {
                    PortError::Invalid(error.to_string())
                }
            })
    }

    fn bound(&self) -> Option<GoalId> {
        self.bound
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    async fn scope(&self) -> Result<Option<crate::ports::GoalScope>, PortError> {
        let Some(goal_id) = self.bound() else {
            return Ok(None);
        };
        let Some(record) = self
            .stores
            .goals
            .get(&goal_id)
            .await
            .map_err(binder_store_error)?
        else {
            return Err(PortError::Persistence(format!(
                "bound goal {goal_id} has no durable row"
            )));
        };
        Ok(Some(crate::ports::GoalScope {
            goal_id: record.id,
            objective: record.objective,
            acceptance: record.acceptance,
            amendments: record.amendments,
            user_paused_at: record.user_paused_at,
            pause_boundary: record.pause_boundary,
        }))
    }

    async fn adopt(&self, goal: &GoalId) -> Result<(), PortError> {
        if let Some(bound) = self
            .bound
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return if &bound == goal {
                Ok(())
            } else {
                Err(PortError::Persistence(format!(
                    "this turn already serves goal {bound}; it cannot also adopt {goal}. \
                     Finish or resolve the current goal before acting on another one."
                )))
            };
        }
        let Some(record) = self
            .stores
            .goals
            .get(goal)
            .await
            .map_err(binder_store_error)?
        else {
            return Err(PortError::Persistence(format!(
                "goal {goal} does not exist; an intent declaration cannot create one. \
                 Call commit_task to start a task."
            )));
        };
        if record.task_id != self.token.task_id {
            return Err(PortError::StaleOwnership(format!(
                "goal {goal} belongs to another task"
            )));
        }
        if record.state != leveler_storage::GoalState::Running {
            return Err(PortError::Persistence(format!(
                "goal {goal} is settled; a settled goal accepts no continuation. \
                 Call commit_task if the user asked for new work."
            )));
        }
        self.attach(goal).await
    }

    async fn running_goals(&self) -> Result<Vec<crate::ports::GoalScope>, PortError> {
        let records = self
            .stores
            .goals
            .for_task(&self.token.task_id)
            .await
            .map_err(binder_store_error)?;
        Ok(records
            .into_iter()
            .filter(|record| record.state == leveler_storage::GoalState::Running)
            .map(|record| crate::ports::GoalScope {
                goal_id: record.id,
                objective: record.objective,
                acceptance: record.acceptance,
                amendments: record.amendments,
                user_paused_at: record.user_paused_at,
                pause_boundary: record.pause_boundary,
            })
            .collect())
    }

    async fn record_intent(
        &self,
        declaration: &leveler_coding_workflow::UserIntentDeclaration,
        projection: &leveler_coding_workflow::IntentProjection,
    ) -> Result<(), PortError> {
        let Some(goal_id) = self.bound() else {
            return Err(PortError::Persistence(
                "no goal is bound to this turn; an intent declaration needs a target".to_string(),
            ));
        };
        self.stores
            .goals
            .record_intent(
                &self.token,
                &goal_id,
                &self.turn_id,
                declaration,
                projection,
                leveler_core::now(),
            )
            .await
            .map_err(binder_ownership_error)
    }

    async fn append_amendment(&self, amendment: &str) -> Result<(), PortError> {
        let Some(goal_id) = self.bound() else {
            return Ok(());
        };
        self.stores
            .goals
            .append_amendment(&self.token, &goal_id, amendment)
            .await
            .map_err(binder_ownership_error)
    }

    async fn discard_declaration(&self, declaration: &str) -> Result<(), PortError> {
        // CAS on the text: a newer declaration written in between stays.
        self.stores
            .sessions
            .clear_pending_goal(&self.session_id, declaration)
            .await
            .map_err(binder_store_error)?;
        Ok(())
    }
}

impl TurnGoalBinder {
    /// Make `goal` the durable goal of this running turn.
    ///
    /// The turn's lineage is what a resume or blocked-retry reads to return to
    /// THIS goal, so it is written before the in-memory binding. Budget rows
    /// already spent by this window move to the goal: the goal owns the work
    /// now, and a cap that did not own its spend would be a second ledger.
    async fn attach(&self, goal: &GoalId) -> Result<(), PortError> {
        self.stores
            .turns
            .bind_goal(&self.token, &self.turn_id, goal)
            .await
            .map_err(binder_ownership_error)?;
        if self.turn_budget_scope != goal.as_str() {
            self.stores
                .model_requests
                .reassign_budget_scope(&self.session_id, &self.turn_budget_scope, goal.as_str())
                .await
                .map_err(binder_store_error)?;
        }
        *self
            .bound
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(goal.clone());
        Ok(())
    }
}

impl TurnRunner<'_> {
    /// The ownership fence for this runner's task, for a harness that runs an
    /// execution outside [`Self::run_turn`] — a closure-boundary child, say.
    /// Fenced the same way: a stale runtime dispatches nothing new.
    pub fn ownership_fence(&self) -> Arc<dyn ExecutionFence> {
        Arc::new(OwnershipFence {
            ownership: self.stores.ownership.clone(),
            token: self.token.clone(),
        })
    }

    /// Aggregate this turn's persisted model requests for its terminal.
    ///
    /// The rows are the runtime's own accounting authority. A failed read
    /// leaves the projection absent rather than fabricating a zero or blocking
    /// the terminal commit; clients then fall back to their live snapshot.
    async fn turn_usage_for_terminal(&self, turn_id: &TurnId) -> Option<TurnUsage> {
        match self
            .stores
            .model_requests
            .load_for_turn(&self.session_id, turn_id)
            .await
        {
            Ok(rows) => Some(TurnUsage::from_records(&rows)),
            Err(error) => {
                tracing::warn!(
                    %error,
                    turn_id = %turn_id,
                    "could not load persisted turn usage; terminal carries no usage projection"
                );
                None
            }
        }
    }

    /// Run one fully-persisted turn.
    ///
    /// The engine opens the turn, hands the harness its [`TurnPorts`], pumps
    /// every event it emits into the log, and stamps the terminal row. What
    /// runs inside `execute` is the harness's business: the engine sees only
    /// the [`TurnFacts`] it reports, or the [`TurnFailure`] it ended on.
    ///
    /// On success the turn row is terminal (`completed`); a reported failure
    /// marks it `failed` (or `interrupted` when the harness says it was
    /// cancelled) before the error propagates.
    pub async fn run_turn<T, F, Fut>(
        &self,
        kind: TurnKind,
        start: TurnStart,
        observer: &mut (dyn FnMut(EngineEvent) + Send),
        cancellation: CancellationToken,
        execute: F,
    ) -> Result<TurnRecordedOutcome<T>, EngineError>
    where
        F: FnOnce(TurnPorts) -> Fut,
        Fut: std::future::Future<Output = Result<TurnFacts<T>, TurnFailure>>,
    {
        let declaration = match &start {
            TurnStart::Anchored { declaration, .. } | TurnStart::Continue { declaration, .. } => {
                declaration.clone()
            }
            _ => None,
        };
        // A turn that starts inside a goal already owns that identity; the
        // binder records it so `scope()` can read the durable contract even
        // when no mid-turn declaration was needed.
        let starting_goal = match &start {
            TurnStart::Anchored { goal_id, .. }
            | TurnStart::Continue { goal_id, .. }
            | TurnStart::InternalLineage { goal_id, .. } => goal_id.clone(),
            _ => None,
        };
        let budget_scope = match &start {
            TurnStart::Anchored { goal_id, .. } => goal_id.as_ref().map(ToString::to_string),
            TurnStart::Continue {
                root_turn_id,
                goal_id,
                ..
            }
            | TurnStart::InternalLineage {
                root_turn_id,
                goal_id,
                ..
            } => Some(
                goal_id
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_else(|| root_turn_id.to_string()),
            ),
            _ => None,
        };
        let payload = match (&kind, start) {
            (TurnKind::User | TurnKind::Chat, TurnStart::Fresh(message)) => {
                Some(TurnInitiationPayload::encode(message)?)
            }
            (
                TurnKind::User | TurnKind::Chat,
                TurnStart::Anchored {
                    message,
                    objective,
                    goal_id,
                    ..
                },
            ) => Some(encode_anchored(Some(message), objective, None, goal_id)?),
            (
                TurnKind::User | TurnKind::Chat,
                TurnStart::Continue {
                    message,
                    objective,
                    root_turn_id,
                    goal_id,
                    ..
                },
            ) => Some(encode_anchored(
                message,
                objective,
                Some(root_turn_id),
                goal_id,
            )?),
            (TurnKind::User | TurnKind::Chat, TurnStart::Resume) => None,
            (TurnKind::User | TurnKind::Chat, TurnStart::Internal) => {
                return Err(EngineError::Config(
                    "a user turn requires a fresh message or resume start".to_string(),
                ));
            }
            (TurnKind::User | TurnKind::Chat, TurnStart::InternalLineage { .. }) => {
                return Err(EngineError::Config(
                    "a user turn cannot use an internal lineage start".to_string(),
                ));
            }
            (TurnKind::Node { .. }, TurnStart::Internal) => {
                return Err(EngineError::Config(
                    "internal turns require an explicit continuation lineage".to_string(),
                ));
            }
            (
                internal_kind @ TurnKind::Node { .. },
                TurnStart::InternalLineage {
                    objective,
                    root_turn_id,
                    goal_id,
                },
            ) => Some(encode_internal_lineage(
                internal_kind,
                objective,
                root_turn_id,
                goal_id,
            )?),
            (TurnKind::Node { .. }, _) => {
                return Err(EngineError::Config(
                    "internal turns require an internal start".to_string(),
                ));
            }
        };
        // Reap zombies left by kill -9 / unclean TUI exit so a new turn never
        // coexists with a permanent `running` sibling on the same session.
        let reaped_events = crate::reap_running_turns_owned(
            self.stores.turns.as_ref(),
            self.stores.messages.as_ref(),
            self.stores.terminal.as_ref(),
            &self.token,
            Some(&self.session_id),
        )
        .await?;
        let reaped = reaped_events.len();
        for event in reaped_events {
            observer(event);
        }
        if reaped > 0 {
            tracing::warn!(
                session_id = %self.session_id.as_str(),
                reaped,
                "reaped zombie running turns before starting a new turn"
            );
        }
        let turn = match declaration.as_deref() {
            // The declaration and the turn that binds it are one durable
            // fact. Splitting them would let a crash leave the text for a
            // later turn to adopt as its own objective.
            Some(declaration) => {
                self.stores
                    .turns
                    .start_owned_consuming_declaration(
                        &self.token,
                        &self.session_id,
                        kind.as_str(),
                        payload.as_deref(),
                        leveler_core::now(),
                        declaration,
                    )
                    .await?
            }
            None => {
                self.stores
                    .turns
                    .start_owned(
                        &self.token,
                        &self.session_id,
                        kind.as_str(),
                        payload.as_deref(),
                        leveler_core::now(),
                    )
                    .await?
            }
        };
        let turn_id = TurnId::new(turn.id.clone());
        let budget_scope = budget_scope.unwrap_or_else(|| turn_id.to_string());
        self.log
            .append(
                Some(&turn_id),
                EngineEvent::TurnStarted {
                    turn_id: turn_id.clone(),
                    kind,
                },
                observer,
            )
            .await?;

        // MA-RT-2: durable ghosts — children a dead window STARTED and never
        // finished — are reconciled into truthful terminal debt BEFORE this
        // turn seeds its state, so both completion gates see the debt instead
        // of an empty outstanding list. Hard error on purpose: running a turn
        // past an unreconciled ghost Worker is exactly the false-Verified path
        // this exists to close. The finished facts feed the settlement
        // re-delivery during seeding below.
        //
        // At a turn start no activation of this session can be live, so every
        // open child is a dead activation: it is marked interrupted, then the
        // harness says which it continues. Those are recorded as resumed and
        // handed over; the rest settle as lost here, before anything runs.
        let (open, finished_children) = self.log.interrupt_open_children(observer).await?;
        let continued = match &self.lost_child_voice {
            Some(voice) if !open.is_empty() => voice.continues(&lost_view(&open)).await,
            _ => Vec::new(),
        };
        let (wanted, lost): (Vec<_>, Vec<_>) = open
            .into_iter()
            .partition(|child| continued.contains(&child.id));
        let (resumable, exhausted): (Vec<_>, Vec<_>) = wanted
            .into_iter()
            .partition(|child| child.resumes < MAX_CHILD_RESUMES);
        let lost_children = lost_view(&lost)
            .into_iter()
            .chain(lost_view(&exhausted))
            .collect();
        self.settle_ghost_children(
            lost,
            "was lost when its previous runtime window ended before it reported",
            leveler_lifecycle::ChildStop::Lost,
            &turn_id,
            observer,
        )
        .await?;
        self.settle_ghost_children(
            exhausted,
            &format!(
                "was interrupted again after {MAX_CHILD_RESUMES} resumes and is not continued"
            ),
            leveler_lifecycle::ChildStop::Lost,
            &turn_id,
            observer,
        )
        .await?;
        let mut resumed_children = Vec::with_capacity(resumable.len());
        for child in resumable {
            let attempt = child.resumes + 1;
            self.log
                .append(
                    Some(&turn_id),
                    EngineEvent::SubAgentResumed {
                        id: child.id.clone(),
                        attempt,
                    },
                    observer,
                )
                .await?;
            resumed_children.push(crate::ResumedChild {
                id: child.id,
                nickname: child.nickname,
                role: child.role,
                attempt,
            });
        }

        // Margin, not the fix. The fix is the batching pump below: raising this
        // alone only moves the cliff, and a wider fan-out would walk straight
        // back off it. Sized so a burst from several agents has somewhere to sit
        // while a batch commits.
        const EVENT_BUFFER_CAPACITY: usize = 4096;
        let (events, mut rx, pump_state) =
            EventEmitter::channel(EVENT_BUFFER_CAPACITY, cancellation.clone());
        let sink = TurnSink {
            events: self.stores.events.clone(),
            budget_scope: budget_scope.clone(),
            messages: self.stores.messages.clone(),
            model_requests: self.stores.model_requests.clone(),
            token: self.token.clone(),
            session_id: self.session_id.clone(),
            turn_id: turn_id.clone(),
        };

        // The harness block OWNS the emitter (its ports and observer closure);
        // when it ends, every sender is dropped and the pump drains to close.
        let exec = async {
            let ports = TurnPorts {
                turn_id: turn_id.clone(),
                emitter: events.clone(),
                sink,
                model_requests: self.stores.model_requests.clone(),
                budget_scope: budget_scope.clone(),
                finished_children,
                resumed_children,
                lost_children,
                barrier: Arc::new(crate::recorders::PumpBarrier {
                    events: events.clone(),
                }),
                fence: Arc::new(OwnershipFence {
                    ownership: self.stores.ownership.clone(),
                    token: self.token.clone(),
                }),
                goals: Arc::new(TurnGoalBinder {
                    stores: self.stores.clone(),
                    token: self.token.clone(),
                    session_id: self.session_id.clone(),
                    turn_id: turn_id.clone(),
                    turn_budget_scope: budget_scope.clone(),
                    bound: std::sync::Mutex::new(starting_goal),
                }),
                approver: Arc::new(RecordingApprover {
                    inner: self.approver.clone(),
                    events: events.clone(),
                    turn_id: turn_id.clone(),
                }),
                clarifier: Arc::new(RecordingClarifier {
                    inner: self.clarifier.clone(),
                    events: events.clone(),
                    turn_id: turn_id.clone(),
                }),
            };
            let result = execute(ports).await;
            let settling_started = result.as_ref().ok().map(|_| {
                events.emit(EngineEvent::FinalizationPhaseStarted {
                    phase: "settling_turn".to_string(),
                    at: leveler_core::now(),
                });
                std::time::Instant::now()
            });
            drop(events);
            (result, settling_started)
        };

        // Persist-then-forward each pumped event, in emission order. A
        // persistence failure stops persisting but keeps draining so the
        // harness never blocks; the error aborts the turn afterwards. Flush
        // markers (the side-effect barrier) are acknowledged with the current
        // persistence state: after a failed append the barrier reports the
        // failure, so the harness refuses to run the tool it was announcing.
        // Drain in batches. One `append` per event costs two database
        // round-trips, and a Multi-Agent turn out-produces that: parent plus
        // children plus background tasks all emit into this one channel, and a
        // canonical event arriving at a full channel cancels the run. Batching
        // raises the drain rate; the buffer's own size is only margin on top.
        //
        // A flush marker ends the batch it lands in. The side-effect barrier
        // must resolve only after everything emitted BEFORE it is durable, so
        // the marker cannot be acknowledged while its predecessors are still
        // sitting in the batch.
        const MAX_DRAIN_BATCH: usize = 64;
        let pump = async {
            let mut result: Result<(), EngineError> = Ok(());
            let mut batch: Vec<EngineEvent> = Vec::with_capacity(MAX_DRAIN_BATCH);
            while let Some(item) = rx.recv().await {
                let mut pending_ack = None;
                match item {
                    crate::recorders::PumpItem::Event(event) => batch.push(event),
                    crate::recorders::PumpItem::Flush(ack) => pending_ack = Some(ack),
                }
                // Opportunistically take whatever else is already queued, up to
                // the batch bound, stopping at a flush marker.
                while pending_ack.is_none() && batch.len() < MAX_DRAIN_BATCH {
                    match rx.try_recv() {
                        Ok(crate::recorders::PumpItem::Event(event)) => batch.push(event),
                        Ok(crate::recorders::PumpItem::Flush(ack)) => pending_ack = Some(ack),
                        Err(_) => break,
                    }
                }
                if !batch.is_empty() {
                    let drained = std::mem::take(&mut batch);
                    if result.is_ok() {
                        result = self
                            .log
                            .append_batch(Some(&turn_id), drained, observer)
                            .await;
                    }
                }
                if let Some(ack) = pending_ack {
                    let _ = ack.send(match &result {
                        Ok(()) => Ok(()),
                        Err(error) => Err(error.to_string()),
                    });
                }
            }
            // The one canonical event that could not be queued is still
            // persisted — it is why the run is failing, so losing it would be
            // the worst possible moment to lose an event. Its identity is also
            // what the diagnostic needs, so read that off before it moves.
            let mut overflow_diagnostic = None;
            if let Some(event) = pump_state.take_overflow() {
                overflow_diagnostic = Some((
                    event
                        .to_row()
                        .map(|(tag, _)| tag)
                        .unwrap_or_else(|_| "unknown".to_string()),
                    event.producer().to_string(),
                ));
                if result.is_ok() {
                    result = self.log.append(Some(&turn_id), event, observer).await;
                }
            }
            if result.is_ok() && pump_state.is_overloaded() {
                let (event_type, producer) = overflow_diagnostic
                    .unwrap_or_else(|| ("unknown".to_string(), "unknown".to_string()));
                result = Err(EngineError::EventBufferOverloaded {
                    event_type,
                    producer,
                    capacity: EVENT_BUFFER_CAPACITY,
                    turn_id: turn_id.as_str().to_string(),
                });
            }
            result
        };

        let ((exec_result, settling_started), pump_result) = futures::join!(exec, pump);
        // A pump failure outranks whatever the harness reported: losing
        // canonical history is the more serious fact, and the harness's
        // outcome was computed against a log that is now incomplete.
        //
        // The harness may report a failure that still proved something: how
        // many model rounds it started and which files it changed. Those
        // travel with the failure so the terminal row can record them instead
        // of erasing a turn's real work (R012).
        let (run_result, aborted_model_steps, aborted_files): (
            Result<TurnFacts<T>, EngineError>,
            u32,
            Vec<String>,
        ) = match pump_result {
            Ok(()) => match exec_result {
                Ok(facts) => (Ok(facts), 0, Vec::new()),
                Err(failure) => {
                    let model_steps = failure.model_steps;
                    let files = failure.modified_files.clone();
                    (Err(EngineError::from(failure)), model_steps, files)
                }
            },
            Err(error) => (Err(error), 0, Vec::new()),
        };
        // Every activation announced by this turn must have a durable ending
        // before the turn itself closes. This is lifecycle settlement, not
        // advisory cleanup: leaving an open child behind would make the next
        // turn infer a crash that did not happen.
        let child_stop = if matches!(run_result, Err(EngineError::Cancelled)) {
            leveler_lifecycle::ChildStop::Cancelled
        } else {
            leveler_lifecycle::ChildStop::Lost
        };
        self.reconcile_terminal_children(child_stop, observer)
            .await
            .map_err(|error| {
                EngineError::UnclosedTerminalBoundary(format!(
                    "could not settle terminal-dependent children: {error}"
                ))
            })?;
        // The terminal event and query projection commit atomically. Forwarding
        // happens only after commit, so observers never see an uncommitted fact.
        let (terminal, stop_reason, stop, model_steps, modified_files) = match &run_result {
            Ok(facts) => (
                TurnOutcome::Completed,
                format!("{:?}", facts.stop),
                Some(facts.stop),
                facts.model_steps,
                facts.modified_files.clone(),
            ),
            Err(EngineError::Cancelled) => (
                TurnOutcome::Interrupted,
                "cancelled".to_string(),
                None,
                aborted_model_steps,
                aborted_files.clone(),
            ),
            Err(error) => (
                TurnOutcome::Failed,
                error.to_string(),
                None,
                aborted_model_steps,
                aborted_files.clone(),
            ),
        };
        let event = EngineEvent::TurnFinished {
            turn_id: turn_id.clone(),
            outcome: terminal,
            stop_reason,
            stop,
            model_steps,
            modified_files,
            usage: self.turn_usage_for_terminal(&turn_id).await,
        };
        let (event_type, payload) = event.to_row().map_err(|error| {
            EngineError::UnclosedTerminalBoundary(format!(
                "could not serialize the turn terminal: {error}"
            ))
        })?;
        self.stores
            .terminal
            .finish_turn_owned(
                &self.token,
                &self.session_id,
                &turn_id,
                &event_type,
                &payload,
                terminal,
                leveler_core::now(),
            )
            .await
            .map_err(|error| {
                EngineError::UnclosedTerminalBoundary(format!(
                    "could not commit the turn terminal: {error}"
                ))
            })?;
        leveler_core::test_crash::point("after_turn_terminal");
        observer(event);
        if let Some(settling_started) = settling_started {
            tracing::debug!(
                phase = "settling_turn",
                elapsed_ms = settling_started.elapsed().as_millis(),
                "finalization phase finished"
            );
        }

        let facts = run_result?;

        Ok(TurnRecordedOutcome {
            turn_id,
            outcome: facts.outcome,
        })
    }

    /// Close child activations that did not report before their owning turn
    /// ended. This runs before `TurnFinished`; callers outside `run_turn` must
    /// likewise invoke it only while they still own the turn boundary.
    pub async fn reconcile_terminal_children(
        &self,
        stop: leveler_lifecycle::ChildStop,
        observer: &mut (dyn FnMut(EngineEvent) + Send),
    ) -> Result<(), EngineError> {
        let open = self.log.unfinished_children().await?;
        for child in open {
            let event = EngineEvent::SubAgentFinished {
                id: child.id.clone(),
                nickname: child.nickname.clone(),
                ok: false,
                contribution: None,
                summary: format!(
                    "[sub-agent {}] did not report before the task reached its terminal",
                    child.nickname
                ),
                outcome: None,
                stop: Some(stop),
                limit: None,
            };
            let origin = child.turn_id.as_deref().map(TurnId::new);
            self.log.append(origin.as_ref(), event, observer).await?;
        }
        Ok(())
    }
}

/// The harness-facing view of children read off the log.
fn lost_view(children: &[crate::log::UnfinishedChild]) -> Vec<crate::LostChild> {
    children
        .iter()
        .map(|child| crate::LostChild {
            id: child.id.clone(),
            nickname: child.nickname.clone(),
            role: child.role.clone(),
        })
        .collect()
}

impl TurnRunner<'_> {
    /// Settle durable ghosts — children with a persisted `SubAgentStarted` and
    /// no terminal — into truthful terminal facts under CURRENT lost-child
    /// semantics: the activation is gone, the work is not done, the child is
    /// NOT resumed.
    ///
    /// The engine owns every mechanical part of that and delegates none of it:
    ///
    /// - the terminal says `ok: false` — the mechanical fact that this child
    ///   started and never reported. It used to also write a host-authored
    ///   BLOCKING finding so a completion could be refused over it; a lost
    ///   child is a fact to report, not a gate to hold;
    /// - the terminal is attributed to the turn the child STARTED in;
    /// - it is appended through the same persist-before-forward log, fenced on
    ///   this runtime's ownership like every other authoritative write.
    ///
    /// What the child CONTRIBUTED is the one thing the engine cannot know: it
    /// would have to read the harness's role vocabulary and its evidence
    /// record. That answer comes from [`LostChildVoice`], and a runner without
    /// one still settles every ghost — its terminals just say less.
    ///
    /// `desc` finishes the sentence "[sub-agent {nickname}] …" on the terminal
    /// event; a harness note extends it after "; ".
    async fn settle_ghost_children(
        &self,
        open: Vec<crate::log::UnfinishedChild>,
        desc: &str,
        stop: leveler_lifecycle::ChildStop,
        current_turn: &TurnId,
        observer: &mut (dyn FnMut(EngineEvent) + Send),
    ) -> Result<(), EngineError> {
        if open.is_empty() {
            return Ok(());
        }
        let notes = match &self.lost_child_voice {
            Some(voice) => {
                let lost: Vec<crate::LostChild> = open
                    .iter()
                    .map(|child| crate::LostChild {
                        id: child.id.clone(),
                        nickname: child.nickname.clone(),
                        role: child.role.clone(),
                    })
                    .collect();
                voice.speak_for(&lost).await
            }
            None => Vec::new(),
        };
        for child in open {
            let note = notes.iter().find(|(id, _)| *id == child.id).map(|(_, n)| n);
            let summary = match note.and_then(|note| note.detail.as_deref()) {
                Some(detail) => format!("[sub-agent {}] {desc}; {detail}", child.nickname),
                None => format!("[sub-agent {}] {desc}", child.nickname),
            };
            let event = EngineEvent::SubAgentFinished {
                id: child.id.clone(),
                nickname: child.nickname.clone(),
                // Never negotiable: a child that started and never reported did
                // not succeed, whatever a harness says about it.
                ok: false,
                contribution: note.and_then(|note| note.contribution.clone()),
                summary,
                outcome: note.and_then(|note| note.outcome),
                stop: Some(stop),
                limit: None,
            };
            let origin = child.turn_id.clone().map(TurnId::new);
            let attribute_to = origin.as_ref().unwrap_or(current_turn);
            self.log.append(Some(attribute_to), event, observer).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod lineage_tests {
    use super::*;
    use leveler_coding_workflow::ObjectiveSource;

    #[test]
    fn v1_initiating_payload_remains_readable() {
        let payload = serde_json::json!({
            "version": 1,
            "initiating_message": Message::text(Role::User, "legacy chat")
        })
        .to_string();
        assert_eq!(
            decode_turn_initiating_message(&payload)
                .unwrap()
                .text_content(),
            "legacy chat"
        );
    }

    #[test]
    fn v2_payload_round_trips_objective_and_root() {
        let root = TurnId::new("turn-root");
        let goal = GoalId::new("goal-ark");
        let payload = encode_anchored(
            Some(Message::text(Role::User, "继续")),
            ObjectiveAnchor::from_user_message("configure Ark"),
            Some(root.clone()),
            Some(goal.clone()),
        )
        .unwrap();
        let decoded = decode_turn_continuation(&payload).unwrap();
        assert_eq!(decoded.objective.text(), "configure Ark");
        assert_eq!(decoded.objective.source, ObjectiveSource::ThisTurnUser);
        assert_eq!(decoded.root_turn_id, Some(root));
        assert_eq!(decoded.goal_id, Some(goal));
        assert_eq!(
            decode_turn_initiating_message(&payload)
                .unwrap()
                .text_content(),
            "继续"
        );
    }

    #[test]
    fn internal_turn_payload_keeps_mechanical_identity_and_lineage() {
        let root = TurnId::new("turn-root");
        let goal = GoalId::new("goal-ark");
        let payload = encode_internal_lineage(
            &TurnKind::Node {
                node_id: "repair-3".into(),
            },
            ObjectiveAnchor::from_session_goal("configure Ark"),
            root.clone(),
            Some(goal.clone()),
        )
        .unwrap();

        let value: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(value["node_id"], "repair-3");
        let decoded = decode_turn_continuation(&payload).unwrap();
        assert_eq!(decoded.root_turn_id, Some(root));
        assert_eq!(decoded.goal_id, Some(goal));
    }
}
