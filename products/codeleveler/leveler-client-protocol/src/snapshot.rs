//! UI-facing snapshot types: the runtime's state rendered for a client.
//!
//! These are deliberately lossy projections of the real domain (they carry
//! display strings, not live handles) so a client can render without reaching
//! into the runtime. Large payloads (full tool output, image bytes) never live
//! here — they stay in the artifact store and are referenced by id .

use serde::{Deserialize, Serialize};

use crate::PermissionProfile;
use crate::wire_types::AnswerEffect;
use leveler_core::{SessionId, ToolCallId};
use leveler_model::{ModelRef, ThinkingLevel};

use crate::{UiCompletionReport, UiDiff, UiPlan};

/// One tool's timing on a shared, turn-local runtime timeline. Live sources
/// and replay sources use the same persisted monotonic execution facts.
/// Wall-clock timestamps never stand in for missing execution boundaries.
/// Absence means unknown, never an assumed zero. The start coordinate lets
/// clients measure overlapping calls as a span instead of adding durations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiToolTiming {
    /// Only coordinates with this exact clock identity can form one span.
    pub clock_id: String,
    pub started_ms: u64,
    pub elapsed_ms: u64,
    pub finished: bool,
}

/// The existing bounded history projection, captured with an in-flight
/// snapshot so a reconnect preserves completed members and real group boundaries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiSessionHistory {
    pub entries: Vec<crate::UiHistoryEntry>,
    pub omitted_turns: u32,
}

/// Identifies a single assistant/user message in the transcript.
///
/// A protocol-level id (the runtime persists messages as an ordered log, not by
/// id); it lets streaming deltas target the right in-flight message.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct MessageId(String);

impl MessageId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for MessageId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_idle_telemetry_is_optional_and_round_trips() {
        let legacy = serde_json::json!({"runtime_id": "legacy"});
        let mut decoded: RuntimeInfo = serde_json::from_value(legacy).unwrap();
        assert_eq!(decoded.idle_eviction, None);
        assert!(
            serde_json::to_value(&decoded)
                .unwrap()
                .get("idle_eviction")
                .is_none()
        );
        decoded.idle_eviction = Some(RuntimeIdleEviction {
            effective_idle_timeout_secs: 1800,
            idle_for_ms: Some(20),
            state: RuntimeIdleEvictionState::Counting,
            last_error: Some(RuntimeIdleEvictionError::BlockerObservationFailed),
        });
        let encoded = serde_json::to_value(&decoded).unwrap();
        assert_eq!(encoded["idle_eviction"]["state"], "counting");
        assert_eq!(
            serde_json::from_value::<RuntimeInfo>(encoded).unwrap(),
            decoded
        );
    }

    #[test]
    fn session_summary_preserves_declaration_and_accepts_legacy_rows() {
        let legacy = serde_json::json!({"id":"s", "goal":"g", "status":"completed", "model":"m", "updated_at":"now"});
        let row: UiSessionSummary = serde_json::from_value(legacy.clone()).unwrap();
        assert!(
            serde_json::to_value(row)
                .unwrap()
                .get("declaration")
                .is_none()
        );
        for declaration in ["answered", "completed"] {
            let mut wire = legacy.clone();
            wire["declaration"] = declaration.into();
            let row: UiSessionSummary = serde_json::from_value(wire).unwrap();
            assert_eq!(
                serde_json::to_value(row).unwrap()["declaration"],
                declaration
            );
        }
    }

    #[test]
    fn workspace_snapshot_distinguishes_none_from_legacy_repository() {
        let legacy = serde_json::json!({"id":"s", "repository":"/repo", "goal":"g", "model":null, "mode":"assisted", "branch":null, "status":"idle", "messages":[]});
        let snapshot: UiSessionSnapshot = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(
            serde_json::to_value(snapshot).unwrap()["repository"],
            "/repo"
        );
        let mut absent = legacy;
        absent["repository"] = serde_json::Value::Null;
        let snapshot: UiSessionSnapshot = serde_json::from_value(absent)
            .expect("No Workspace must decode without a fake repository");
        assert!(serde_json::to_value(snapshot).unwrap()["repository"].is_null());
    }

    #[test]
    fn message_id_roundtrips_as_str() {
        let id = MessageId::new("msg-42");
        assert_eq!(id.as_str(), "msg-42");
    }

    #[test]
    fn message_id_display_writes_value() {
        let id = MessageId::new("msg-42");
        assert_eq!(id.to_string(), "msg-42");
    }

    #[test]
    fn old_snapshot_json_without_thinking_stays_compatible() {
        let json = serde_json::json!({
            "id": "s1",
            "repository": "/repo",
            "goal": "g",
            "model": null,
            "mode": "assisted",
            "branch": null,
            "status": "idle",
            "messages": []
        });
        let snap: UiSessionSnapshot = serde_json::from_value(json).unwrap();
        assert_eq!(snap.thinking, None);
    }

    #[test]
    fn old_snapshot_json_without_axes_stays_compatible() {
        let json = serde_json::json!({
            "id": "s1",
            "repository": "/repo",
            "goal": "g",
            "model": null,
            "mode": "assisted",
            "branch": null,
            "status": "idle",
            "messages": []
        });
        let snap: UiSessionSnapshot = serde_json::from_value(json).unwrap();
        assert_eq!(snap.work_profile, None);
        assert_eq!(snap.collaboration, None);
    }

    #[test]
    fn snapshot_carries_product_axes_when_set() {
        let mut snap = UiSessionSnapshot {
            identity: None,
            history: None,
            id: crate::SessionId::new("s1"),
            execution_workspace: None,
            repository: Some("/repo".into()),
            task_status: None,
            task_terminal: None,
            goal: "g".into(),
            title: None,
            model: None,
            configured_model: None,
            model_switch: None,
            mode: crate::PermissionProfile::Assisted,
            permission_contract: crate::PermissionContract::V1,
            branch: None,
            status: "idle".into(),
            finalization_stage: None,
            messages: Vec::new(),
            pending_interactions: Vec::new(),
            available_models: Vec::new(),
            vision: false,
            last_sequence: None,
            latest_turn_ordinal: None,
            active_tools: Vec::new(),
            interrupted_tool_calls: Vec::new(),
            active_background_tasks: Vec::new(),
            background_tasks: Vec::new(),
            plan: None,
            diff: None,
            checkpoints: Vec::new(),
            recaps: Vec::new(),
            user_shells: Vec::new(),
            completion_report: None,
            thinking: None,
            work_profile: None,
            collaboration: None,
            execution_task: None,
            children: Vec::new(),
            foreign_origin: None,
            startup_recovery: None,
        };
        // Unset axes stay off the wire (old-client compatibility).
        let value = serde_json::to_value(&snap).unwrap();
        assert!(value.get("work_profile").is_none(), "{value}");
        assert!(value.get("collaboration").is_none(), "{value}");

        snap.work_profile = Some("delivery".into());
        snap.collaboration = Some("goal".into());
        let value = serde_json::to_value(&snap).unwrap();
        assert_eq!(value["work_profile"], "delivery");
        assert_eq!(value["collaboration"], "goal");
        let back: UiSessionSnapshot = serde_json::from_value(value).unwrap();
        assert_eq!(back, snap);
    }

    #[test]
    fn the_thinking_state_is_canonical_and_carries_no_provider_parameter() {
        let state = crate::UiThinkingState {
            configured: leveler_model::ThinkingLevel::High,
            session_override: Some(leveler_model::ThinkingLevel::Max),
            current: leveler_model::ThinkingLevel::Max,
            effective: leveler_model::ThinkingLevel::Max,
            access: crate::UiThinkingAccess::Adjustable,
            choices: vec![
                leveler_model::ThinkingLevel::Auto,
                leveler_model::ThinkingLevel::Low,
                leveler_model::ThinkingLevel::High,
                leveler_model::ThinkingLevel::Max,
            ],
            off_mode: None,
        };
        let json = serde_json::to_value(&state).unwrap();
        let text = json.to_string();
        assert!(text.contains("\"max\""), "{text}");
        // The provider's own vocabulary has no way in.
        for native in ["xhigh", "reasoning_effort", "budget_tokens", "enabled"] {
            assert!(!text.contains(native), "{native} in {text}");
        }
        // ...and it survives a round trip unchanged.
        let back: crate::UiThinkingState = serde_json::from_value(json).unwrap();
        assert_eq!(back, state);
    }

    #[test]
    fn snapshot_omits_thinking_when_unset() {
        let snap = UiSessionSnapshot {
            identity: None,
            history: None,
            id: crate::SessionId::new("s1"),
            execution_workspace: None,
            repository: Some("/repo".into()),
            task_status: None,
            task_terminal: None,
            goal: "g".into(),
            title: None,
            model: None,
            configured_model: None,
            model_switch: None,
            mode: crate::PermissionProfile::Assisted,
            permission_contract: crate::PermissionContract::V1,
            branch: None,
            status: "idle".into(),
            finalization_stage: None,
            messages: Vec::new(),
            pending_interactions: Vec::new(),
            available_models: Vec::new(),
            vision: false,
            last_sequence: None,
            latest_turn_ordinal: None,
            active_tools: Vec::new(),
            interrupted_tool_calls: Vec::new(),
            active_background_tasks: Vec::new(),
            background_tasks: Vec::new(),
            plan: None,
            diff: None,
            checkpoints: Vec::new(),
            recaps: Vec::new(),
            user_shells: Vec::new(),
            completion_report: None,
            thinking: None,
            work_profile: None,
            collaboration: None,
            execution_task: None,
            children: Vec::new(),
            foreign_origin: None,
            startup_recovery: None,
        };
        let value = serde_json::to_value(&snap).unwrap();
        assert!(value.get("thinking").is_none(), "{value}");
    }
}

/// Who authored a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum UiRole {
    User,
    Assistant,
    System,
    Tool,
}

/// A rendered message in the transcript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiMessage {
    pub id: MessageId,
    pub role: UiRole,
    pub text: String,
    /// Persisted transcript ordinal (append order in the message log), when
    /// known. Lets a client interleave durable goal recaps at the position
    /// their checkpoint represents. Additive: absent on live-stream messages
    /// and old runtimes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ordinal: Option<u64>,
    /// What kind of message this is when its role alone would mislead.
    /// `None` is an ordinary message of its role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<UiMessageKind>,
    /// How many images this message carried. A client renders them its own
    /// way — the text never holds a file path, and a message that was only a
    /// picture would otherwise read as an empty one. Additive: 0 on old
    /// runtimes and on every message that carried none.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub images: usize,
    /// The stored images this message carried, in send order. Each ref names a
    /// content-addressed object in the runtime's media store; a client asks the
    /// runtime for the bytes and never receives a path or an encoded copy.
    /// Additive: empty on old runtimes and on messages without images, while
    /// `images` stays the count older clients understand.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub image_refs: Vec<leveler_model::StoredImageRef>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// A message whose role does not say who wrote it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum UiMessageKind {
    /// Written by the runtime into the model's context as a user-role turn —
    /// a child's settlement, a lost or resumed delegation — not typed by the
    /// user. Render it as a runtime notice, never as user input.
    RuntimeNotice,
    /// Typed by the user while a turn ran, accepted durably, and not yet in
    /// any model request. Joins the running turn at its next round.
    PendingInput,
    /// Typed by the user while a turn ran, accepted durably, and now part of
    /// the transcript and a model request.
    DeliveredInput,
    /// Accepted, then settled without delivery because the user cancelled the
    /// task. It must stay visible as such and must never run later.
    CancelledInput,
}

/// The terminal state of an accepted mid-turn input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum UiInputState {
    /// The input's transcript row is durable and was part of a model request.
    Delivered,
    /// The task was cancelled before the input was delivered.
    Cancelled,
}

/// The runtime's self-description, served to clients for identity
/// verification, diagnostics, and reconnect checks.
///
/// `runtime_id` is the durable identity (stable across daemon restarts);
/// `pid` and `version` are diagnostics about the *current process* serving
/// that identity — never identity themselves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RuntimeInfo {
    pub runtime_id: leveler_core::RuntimeId,
    /// The serving binary's version (diagnostics).
    #[serde(default)]
    pub version: String,
    /// WHICH build is serving — version plus the revision it came from.
    ///
    /// `version` alone cannot answer that: a replaced binary on disk leaves
    /// the running daemon on its original image, and both report the same
    /// version while behaving differently. A runtime built before this field
    /// existed reports the default, which `BuildIdentity::is_known` rejects
    /// rather than reading as agreement.
    #[serde(default)]
    pub build: leveler_core::BuildIdentity,
    /// The protocol the serving process speaks, when it reports one. A peer
    /// that predates the field reports `None`; the envelope major is still
    /// enforced on every frame, so absence is diagnostic only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<crate::ProtocolVersion>,
    /// Capabilities the serving process announced for itself. Additive
    /// features are optional; a client must require only what it truly needs.
    #[serde(default)]
    pub capabilities: Vec<crate::ProtocolCapability>,
    /// Digest of the global, project and repository model/provider sources
    /// loaded by this process. Clients compare it with their current files so
    /// a same-build daemon never serves a stale configuration generation.
    #[serde(default)]
    pub config_fingerprint: Option<String>,
    /// The serving process id (diagnostics; changes on restart).
    #[serde(default)]
    pub pid: u32,
    /// Minimal health (all additive; old daemons deserialize as defaults).
    ///
    /// Health is NOT ownership: a reachable, accepting runtime still proves
    /// task authority only through its current OwnershipToken — this block
    /// never bypasses fencing. Reachability itself is the request having
    /// succeeded; a timeout/decode failure means "unreachable", never a
    /// healthy-shaped default.
    #[serde(default)]
    pub health: RuntimeHealth,
    /// Idle-eviction observations are unavailable on runtimes predating them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_eviction: Option<RuntimeIdleEviction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RuntimeIdleEviction {
    pub effective_idle_timeout_secs: u64,
    /// Time since the first successful idle observation in the current window.
    pub idle_for_ms: Option<u64>,
    /// The supervisor's last observation. Live counts may change between polls.
    pub state: RuntimeIdleEvictionState,
    pub last_error: Option<RuntimeIdleEvictionError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum RuntimeIdleEvictionState {
    Observing,
    Busy,
    Counting,
    ObservationFailed,
    Retiring,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum RuntimeIdleEvictionError {
    BlockerObservationFailed,
    SupervisorPanicked,
}

/// The runtime's admission/lifecycle health at answer time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RuntimeHealth {
    /// Whether the runtime will admit new main turns right now (false while
    /// shutting down or at capacity). Old daemons report the default
    /// `false` — callers treat "unknown" conservatively.
    #[serde(default)]
    pub accepting_work: bool,
    /// Main turns currently executing.
    #[serde(default)]
    pub active_turns: u32,
    /// Background tasks (dev servers, builds) still alive across the whole
    /// runtime. `active_turns == 0` alone is NOT idle: a `cargo check` can
    /// outlive its turn, and a retire that ignored this would throw that work
    /// away. Reported so a client can see WHY a retiring runtime has not gone.
    #[serde(default)]
    pub active_background_tasks: u32,
    /// The Execution Host could not be observed for this reading. The counts
    /// above then cover only work this process already knows; they are a lower
    /// bound, never a proven zero, and `quiescent` stays false.
    #[serde(default)]
    pub background_tasks_unknown: bool,
    /// The runtime can exit now: no main turn and no background task left.
    /// Computed by the runtime from the SAME two counters, so a client can
    /// never be told "idle" by an accounting the drain disagrees with.
    #[serde(default)]
    pub quiescent: bool,
    /// The concurrent main-turn admission limit, when one exists. This is
    /// the real ActiveTurns capacity, not an invented number.
    #[serde(default)]
    pub turn_capacity: Option<u32>,
    /// The runtime has begun shutdown due to an explicit `Quit`, idle
    /// eviction, or a generation handover. Handover carries `retiring_reason`.
    #[serde(default)]
    pub shutting_down: bool,
    /// Why the runtime is retiring, when it is doing so for a generation
    /// handover (`BuildMismatch` / `ConfigChanged`). `None` for a plain
    /// `Quit` and for a runtime that is still serving.
    #[serde(default)]
    pub retiring_reason: Option<crate::RestartReason>,
    /// The live tasks behind `active_background_tasks`, oldest first. Empty on
    /// an idle runtime and on every runtime older than this field; additive so
    /// an old client still decodes. Read-only: see [`UiBackgroundTaskBlocker`].
    #[serde(default)]
    pub blockers: Vec<UiBackgroundTaskBlocker>,
    /// The live MAIN turns behind `active_turns`, oldest first. Empty on an
    /// idle runtime and on every runtime older than this field; additive so an
    /// old client still decodes. Read-only: see [`UiTurnBlocker`].
    #[serde(default)]
    pub turn_blockers: Vec<UiTurnBlocker>,
}

/// How long a main turn may show no observable activity before a handover
/// labels it "no observable progress".
///
/// This is a HINT threshold, never a verdict: crossing it changes only how the
/// blocker is described. Nothing here — and nothing downstream of it — may
/// auto-cancel, auto-kill, or force-retire a turn. A real long task that keeps
/// emitting events never reaches it.
pub const STALE_TURN_WARN_AFTER: std::time::Duration = std::time::Duration::from_secs(15 * 60);

/// One main turn still running in a runtime, as observed at answer time.
///
/// Facts a handover wait can show: which session, how long the turn has run,
/// and how long since it last did anything observable. Deliberately carries no
/// generation id, lock state, or other implementation detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiTurnBlocker {
    pub session_id: SessionId,
    /// Runtime-observed age at answer time.
    pub elapsed_ms: u64,
    /// Time since the last observable activity signal for this turn.
    pub idle_ms: u64,
}

impl UiTurnBlocker {
    /// Whether this turn has shown no observable activity for at least
    /// `threshold`. A description, not a decision: the caller (a human, via
    /// the handover UI) decides whether to interrupt or force-retire.
    pub fn suspected_stalled_after(&self, threshold: std::time::Duration) -> bool {
        self.idle_ms >= threshold.as_millis() as u64
    }
}

impl RuntimeHealth {
    /// Whether the runtime may exit now. The one predicate shared by the
    /// client-side handover wait and the runtime's own drain.
    pub fn quiescent(&self) -> bool {
        self.active_turns == 0
            && self.active_background_tasks == 0
            && !self.background_tasks_unknown
    }

    /// Whether the runtime is retiring for a generation handover (as opposed
    /// to an explicit `Quit`).
    pub fn retiring(&self) -> bool {
        self.shutting_down && self.retiring_reason.is_some()
    }
}

/// Coarse runtime state, surfaced in the status line .
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum RuntimeStatus {
    /// Ready for input.
    Idle,
    /// A turn is running.
    Busy,
    /// A turn ended in error.
    Error,
}

/// A conversation restore point (spec §68).
///
/// Restoring truncates the transcript back to `ordinal` AND (for a git
/// workspace) rolls the working tree back to the checkpoint's captured tree,
/// including deleting files created after it. Clients must say so before
/// executing it; see the two-step confirmation in the TUI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiCheckpoint {
    pub id: leveler_core::CheckpointId,
    pub label: String,
    /// The persisted-message count to truncate back to.
    pub ordinal: u32,
}

/// A tool invocation that was still running when a client took its snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiActiveToolCall {
    /// Runtime timeline and elapsed at the snapshot boundary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timing: Option<UiToolTiming>,
    pub id: ToolCallId,
    pub name: String,
    pub arguments: String,
    /// How long the call had been running when the snapshot was taken, by the
    /// runtime's clock, so a reconnecting client does not restart it at zero.
    #[serde(default)]
    pub elapsed_ms: u64,
    /// The bounded end of the command's live output so far.
    #[serde(default)]
    pub output_tail: String,
    /// True when `output_tail` dropped earlier output.
    #[serde(default)]
    pub output_truncated: bool,
    /// The 1-based model step whose response requested this call — the same
    /// execution-round identity [`RuntimeEvent::ToolCallStarted`] carries.
    ///
    /// A reconnect must not re-guess the round from the tools' types or
    /// timing: the runtime already knows it, so the snapshot states it. Every
    /// call from one model response shares the value, so a reconnecting client
    /// rebuilds the same rounds it would have seen live. Legacy snapshots omit
    /// the field; a client then falls back to its old grouping rather than
    /// inventing a boundary.
    ///
    /// [`RuntimeEvent::ToolCallStarted`]: crate::RuntimeEvent::ToolCallStarted
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_step: Option<u32>,
    /// Whether this call acts on the turn's answer — carried so a reconnected
    /// client decides the `FinalAnswer` boundary exactly as the live one did,
    /// instead of re-classifying the tool name (see the same field on
    /// [`RuntimeEvent::ToolCallStarted`]). A snapshot from a peer that omits it
    /// is read as [`AnswerEffect::unstated`].
    ///
    /// [`RuntimeEvent::ToolCallStarted`]: crate::RuntimeEvent::ToolCallStarted
    /// [`AnswerEffect::unstated`]: crate::AnswerEffect::unstated
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_effect: Option<AnswerEffect>,
}

/// How much the runtime can prove about an interrupted tool call's owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum UiInterruptedCallState {
    /// The runtime that owned the turn is provably gone, so the call is no
    /// longer executing here. Its side effect may still have completed, or
    /// left an orphaned process; the outcome is unknown either way.
    Interrupted,
    /// The owning turn still exists, but its runtime cannot be proven dead or
    /// alive. The call may still be executing. Never shown as interrupted,
    /// completed, or failed.
    #[default]
    Unknown,
}

/// A tool call that started but never recorded an outcome.
///
/// This is the crash window's evidence: a `tool_call_started` without a
/// matching `tool_call_finished`. The next turn is refused until the user
/// acknowledges it, because the call may already have produced its side
/// effect and replaying it would duplicate that effect. The snapshot carries
/// the list so a client that just reconnected can show the problem without
/// first attempting a turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiInterruptedToolCall {
    pub call_id: String,
    pub tool: String,
    /// The call was still waiting for an approval when the runtime died. Its
    /// side effect had not started; the user still has to acknowledge that the
    /// recovery decision is theirs.
    #[serde(default)]
    pub pending_approval: bool,
    #[serde(default)]
    pub state: UiInterruptedCallState,
}

/// One user shell execution (`!command`) as the reconnect snapshot carries
/// it: the active one plus a bounded recent history. `output_tail` is the
/// bounded end of the combined output (never the full log).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiUserShell {
    pub id: leveler_core::UserShellId,
    /// The delivery identity of the command that produced this execution, when
    /// it arrived through a `CommandEnvelope`. It is the runtime's record of
    /// *which request* this execution answers, so a caller that owns the
    /// command id can find its own execution without matching command text.
    /// Absent for a raw `send` and for executions recorded before the field
    /// existed; never inferred from the command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_command_id: Option<leveler_core::CommandId>,
    pub command: String,
    pub cwd: String,
    /// `running | background | success | failed | cancelled | unknown`.
    pub status: String,
    /// Seconds elapsed at snapshot time (running/background) or total runtime
    /// (done).
    pub elapsed_secs: u64,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub output_tail: String,
    /// True when `output_tail` dropped earlier output.
    #[serde(default)]
    pub output_truncated: bool,
    /// The directory holding this execution's complete raw capture
    /// (`stdout.log`, `stderr.log`, `combined.log`) once the copy finished.
    /// A client reads the copy for "Copy Output"; it never parses display
    /// text to find it. `None` while the execution runs (the capture is still
    /// being written) or when the host could not complete one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_output: Option<String>,
    /// The registry task id when this execution runs in the background. The
    /// same execution id and process remain; this is the link to the background
    /// task list, not a second execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
}

/// A task's own terminal declaration, projected from its durable TaskFinished stop.
/// This is not verification evidence and does not replace session lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum UiTaskDeclaration {
    Answered,
    Completed,
}

/// A one-line session summary for the Sessions screen (spec §52).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiSessionSummary {
    pub id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_status: Option<crate::UiTaskStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_terminal: Option<crate::UiTaskTerminal>,
    pub goal: String,
    /// Display title (rename / first-message naming), if one is stored.
    ///
    /// Additive: older runtimes omit it and clients fall back to `goal`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The user's original request, verbatim. Rename never changes this.
    ///
    /// Additive: `goal` remains the derived display value for old clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_request: Option<String>,
    pub status: String,
    /// Latest durable task declaration; absent for legacy or non-declaration endings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declaration: Option<UiTaskDeclaration>,
    pub model: String,
    pub updated_at: String,
    /// Repository root the session belongs to. Filled by the runtime that
    /// owns the session; omitted on the wire when unknown so old fixtures and
    /// clients keep parsing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    /// Whether this session is archived. Additive: an older runtime omits it
    /// and clients treat the row as active. Archive never deletes data.
    #[serde(default)]
    pub archived: bool,
}

/// One background process that is still lifecycle-active in the runtime.
///
/// This is a reconnect projection, not history. Terminal tasks never appear
/// here even though the execution registry may retain their records for
/// `get`/`wait`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiActiveBackgroundTask {
    pub task_id: String,
    pub program: String,
    pub args: Vec<String>,
    /// Runtime-observed age at snapshot time.
    pub elapsed_ms: u64,
    /// The process-group leader's OS pid, when known. Additive; older clients
    /// decode it as absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Readiness evidence observed for this still-running task, when a caller
    /// waited for a real signal in its output. Additive; absent means no signal
    /// has been observed, never that the service is not ready.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready_evidence: Option<String>,
    /// The task's lifetime (`goal`, `session`, `runtime`, `persistent`). A
    /// client exit owns only `goal`: the others survive it by contract.
    /// Additive; absent is a runtime that predates the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifetime: Option<String>,
}

/// The lifecycle state of a background task, as the runtime can establish it
/// from durable facts.
///
/// This is deliberately not the process registry's status: a task that the
/// registry no longer holds may have completed, been cancelled, or died with
/// the runtime that hosted it. `Lost` and `Unknown` keep those apart instead
/// of rewriting an absent record as success or failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum UiBackgroundTaskState {
    /// The live registry still holds the process.
    Running,
    /// A durable terminal record says it exited zero.
    Completed,
    /// A durable terminal record says it exited non-zero, or exited without a
    /// code.
    Failed,
    /// A durable terminal record says it was stopped by a user/agent cancel or
    /// session cleanup.
    Cancelled,
    /// The task started, but the boot that hosted it is gone and no terminal
    /// record exists. The process may have died with that runtime; nothing here
    /// claims either completion or failure.
    Lost,
    /// No live entry and no terminal record, and the owning boot cannot be
    /// proven gone (or the start carries no attribution). State unknown.
    Unknown,
    /// Two durable starts share one task id. Neither the live process nor a
    /// terminal record can be attributed to one of them safely, so both stay
    /// unclassified rather than guessing.
    Conflict,
}

/// One background task as the snapshot reconciles it: durable start, durable
/// terminal record, and the live registry, never a fabricated outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiBackgroundTaskRecord {
    pub task_id: String,
    /// The tool call that started the task, when the start was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// The lifetime the spawn promised (`goal`, `runtime`, `session`,
    /// `persistent`). Absent on a terminal-only record written before starts
    /// were recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifetime: Option<String>,
    pub state: UiBackgroundTaskState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// The bounded output tail retained with the terminal fact. Empty when no
    /// terminal record exists; a live task's output is still a live event.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
    #[serde(default)]
    pub output_truncated: bool,
    /// How long the task's execution was observed, when a fact establishes it.
    ///
    /// A lost task's duration ends at the proven loss, not at the moment a
    /// client happens to read the record: work whose owner is gone must not
    /// appear to keep growing. Absent when no observed start or end exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

/// One live background task that is keeping a runtime from becoming idle.
///
/// Read-only status detail: a publishing runtime names the real blocker
/// instead of a bare count, so a client waiting on a handover can show what is
/// owed. It carries no authority — stopping the task still goes through the
/// session-scoped `CancelBackgroundTask` command, never a raw signal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiBackgroundTaskBlocker {
    pub task_id: String,
    pub program: String,
    pub args: Vec<String>,
    /// Runtime-observed age at answer time.
    pub elapsed_ms: u64,
    /// The session that owns the task, when known. `CancelBackgroundTask` is
    /// session-scoped, so this is what makes the blocker stoppable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// Bounded tail of the task's combined output, for a read-only view that
    /// does not need the interactive UI.
    #[serde(default)]
    pub log_tail: String,
}

/// Why a committed live model switch could not take effect in the running
/// turn. Structured so clients decide presentation from a typed fact rather
/// than from notification text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum UiModelSwitchRejection {
    /// The target model cannot call tools and this turn advertises tools.
    ToolCallingUnsupported,
    /// The target model cannot receive images the conversation already holds.
    ImagesUnsupported,
    /// The runtime could not resolve the target model's profile.
    ProfileUnavailable,
    /// The host could not resolve the model-scoped execution overrides.
    ExecutionOverridesUnavailable,
    /// The target model's context window cannot safely host the next request,
    /// even after the normal compaction mechanism considered it.
    ContextWindowInsufficient,
}

/// One live model switch's state in a running turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum UiModelSwitchState {
    /// Committed and waiting for the live turn's next model request boundary.
    Pending,
    /// The running turn cannot apply this committed selection; it continues on
    /// its executing model and later turns use the committed choice.
    Rejected,
}

/// The running turn's model-switch state for the current committed selection.
///
/// Present only while a turn is running and the selection has a live state:
/// a committed switch waiting for the next request boundary (`pending`), or a
/// selection this turn rejected (`rejected`). Absence means there is nothing
/// waiting — clients must not infer waiting from `configured_model != model`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiModelSwitch {
    /// The committed selection this state describes.
    pub model: ModelRef,
    pub state: UiModelSwitchState,
    /// Present exactly when `state` is `rejected`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection: Option<UiModelSwitchRejection>,
}

/// Everything a client needs to render a session's header and transcript.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiSessionSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<UiSessionHistory>,
    pub id: SessionId,
    pub repository: Option<String>,
    /// A provisioned chat-owned execution directory, independent of project identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_workspace: Option<String>,
    /// Durable product identity attached to this session (a Bot, when any).
    /// The Runtime owns execution; this field only names who the session
    /// belongs to so clients can distinguish Bot conversations from Chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<crate::bot::UiSessionIdentity>,
    pub goal: String,
    /// Display title (rename / first-message naming). Additive: an older
    /// runtime omits it and clients fall back to `goal`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_status: Option<crate::UiTaskStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_terminal: Option<crate::UiTaskTerminal>,
    pub model: Option<ModelRef>,
    /// The model the session's NEXT turn will use — the persisted choice,
    /// independent of the model a live turn is already sending to. A switch
    /// made during a running turn moves this value while `model` keeps naming
    /// the executing turn's model, so a client can show the user's choice
    /// without claiming the running turn switched. Additive: an older runtime
    /// omits it and clients fall back to `model`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_model: Option<ModelRef>,
    /// The live turn's model-switch state for the committed selection, when
    /// one exists. Additive: an older runtime omits it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_switch: Option<UiModelSwitch>,
    pub mode: PermissionProfile,
    /// The contract the session runs under. An older runtime omits it and the
    /// client treats the omission as V1 — never as V2.
    #[serde(default)]
    pub permission_contract: crate::PermissionContract,
    /// VCS branch, if the repository is a git repo.
    pub branch: Option<String>,
    /// Persisted status string (e.g. "running", "completed").
    pub status: String,
    /// Typed in-flight terminalization stage. Present only while the runtime
    /// still owns an active turn after the final assistant message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finalization_stage: Option<crate::FinalizationStage>,
    pub messages: Vec<UiMessage>,
    /// Live approval/clarification waiters for reconnect/resync.
    #[serde(default)]
    pub pending_interactions: Vec<crate::UiPendingInteraction>,
    /// Models the user can switch to (for the model picker, ).
    #[serde(default)]
    pub available_models: Vec<ModelRef>,
    /// Whether the current model accepts image input (spec §42).
    #[serde(default)]
    pub vision: bool,
    /// The event-log sequence this snapshot reflects — the resync anchor. A
    /// client that fell behind (broadcast lag, reconnect) takes a fresh snapshot
    /// and resumes the event stream *after* this sequence, so it neither
    /// double-applies nor misses a canonical event. `None` when unknown (e.g. a
    /// brand-new session with no events yet).
    #[serde(default)]
    pub last_sequence: Option<i64>,
    /// Ordinal of the newest durable turn in this session. A client that
    /// submitted work and later correlates its terminal compares this value:
    /// the projected terminal always belongs to the newest turn, so an
    /// ordinal that moved on means a different turn now owns the terminal.
    /// Additive: an older runtime reports `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_turn_ordinal: Option<i64>,
    /// Live render state needed to reconnect while a long turn is still
    /// running. All fields are additive/defaulted for protocol compatibility.
    #[serde(default)]
    pub active_tools: Vec<UiActiveToolCall>,
    /// Tool calls whose outcome a crash left unknown. Non-empty means the
    /// next turn is blocked behind the crash-recovery gate until the user
    /// acknowledges it; nothing is replayed by that acknowledgement. Additive:
    /// an older runtime reports none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interrupted_tool_calls: Vec<UiInterruptedToolCall>,
    /// Registry-backed background processes still active for this session.
    /// Additive/defaulted so older runtimes decode as no known live process.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_background_tasks: Vec<UiActiveBackgroundTask>,
    /// Every background task the durable log knows for this session, including
    /// the ones the live registry no longer holds. A task that vanished with a
    /// crashed runtime appears as `lost`, never as completed and never as a
    /// silently dropped record. Additive: an older runtime reports none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub background_tasks: Vec<UiBackgroundTaskRecord>,
    #[serde(default)]
    pub plan: Option<UiPlan>,
    #[serde(default)]
    pub diff: Option<UiDiff>,
    #[serde(default)]
    pub checkpoints: Vec<UiCheckpoint>,
    /// Durable goal recaps for this session's goals (long-goal P3), oldest
    /// first. Each maps to one persisted GoalCheckpoint; a reopened client
    /// interleaves them into history by `transcript_ordinal`. Additive.
    #[serde(default)]
    pub recaps: Vec<crate::UiGoalRecap>,
    /// User shell executions: the active one (if any) plus a bounded recent
    /// history, newest last. Additive/defaulted like the rest of this block.
    #[serde(default)]
    pub user_shells: Vec<UiUserShell>,
    #[serde(default)]
    pub completion_report: Option<UiCompletionReport>,
    /// Runtime-projected Thinking Level state, in the user's own vocabulary.
    /// Absent on old runtimes so a new client keeps its boot-time value; a
    /// present value with `access: unsupported` means the model cannot be
    /// asked, which the client says rather than inventing a level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<UiThinkingState>,
    /// Deprecated compatibility field. New runtimes emit `single`; historical
    /// values never control tool exposure. Clients must not display a selector.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_profile: Option<String>,
    /// Product collaboration axis (`chat | plan | goal`). The runtime routes
    /// submissions and applies the read-only planning overlay from this value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collaboration: Option<String>,
    /// A durable task committed from a Chat turn that still owes work.
    /// Additive: absent when no goal is running. The session's collaboration
    /// axis says the interaction mode, not whether work is owed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_task: Option<UiExecutionTask>,
    /// Every delegated child of this session, oldest first, from durable storage.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<crate::UiChildAgent>,
    /// Where this session came from when it was created by importing another
    /// agent's session. Additive: absent on an ordinary native session and on
    /// runtimes that predate import.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreign_origin: Option<crate::UiForeignOrigin>,
    /// Recovery work the runtime does AFTER it can serve clients. Absent on a
    /// runtime that never started one (headless, tests, an older peer). While
    /// `running` is true, facts that only the Execution Host can answer are not
    /// yet refreshed; a client must not present them as settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_recovery: Option<UiStartupRecovery>,
}

/// Runtime recovery that must never delay the first client frame.
///
/// The runtime binds its endpoint and serves canonical durable state first, then
/// reconciles background services and owed continuations. This projection is
/// the authority for whether that work finished, is still running, or failed:
/// a failed stage is a real, typed fact (not a silent absence of tasks), and a
/// client shows it instead of claiming the runtime is healthy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiStartupRecovery {
    /// At least one recovery stage is still in flight.
    #[serde(default)]
    pub running: bool,
    /// Stages that failed. The runtime keeps serving; their facts stay unknown
    /// until the underlying problem is resolved.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<UiStartupRecoveryFailure>,
    /// Background tasks whose controlling Execution Host was already gone and
    /// that recovery converged on OS evidence. Never a success claim: the task
    /// is not running under this runtime and its exit may be unrecorded.
    #[serde(default, skip_serializing_if = "crate::is_zero_u32")]
    pub recovered_tasks: u32,
    /// Spawn intents whose launch could not be proven. Records are kept.
    #[serde(default, skip_serializing_if = "crate::is_zero_u32")]
    pub unresolved_intents: u32,
}

/// One recovery stage that failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiStartupRecoveryFailure {
    /// Stable stage name (`execution_services`, `owed_continuations`).
    pub stage: String,
    /// The runtime's own error text. Diagnostics only; never an authority.
    pub message: String,
}

/// The durable task a Chat session owes, as projected for a client that is
/// reconnecting. `objective` is the goal's text, never the session title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiExecutionTask {
    pub goal_id: String,
    pub objective: String,
    /// A live turn is executing it. False means the work is owed but no
    /// window is running; the user can resume it.
    #[serde(default)]
    pub running: bool,
    /// The user's own stop directive is still in force: the durable
    /// `goals.user_paused_at` column, not a client-side reading of the
    /// transcript. A paused goal owes work and withholds it at the same time,
    /// which `running` alone cannot express while an unrelated turn runs.
    #[serde(default)]
    pub user_paused: bool,
}

/// How a model's thinking can be controlled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum UiThinkingAccess {
    /// The model does not reason.
    Unsupported,
    /// The model reasons, but nobody can ask for a different amount.
    Fixed,
    /// The caller can choose a level.
    #[default]
    Adjustable,
}

/// The session's Thinking Level, in CodeLeveler's own vocabulary.
///
/// Every field is a canonical level (`auto`, `off`, `minimal`, `low`, `medium`,
/// `high`, `max`). A client renders these and offers `choices`; it must not
/// derive a level from a model name, from a provider's parameter, or from any
/// other field on the wire — the runtime is the only place that knows what a
/// level means for a model, and it answers here in the user's words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UiThinkingState {
    /// The configured level for this model: its own `[models.<id>] thinking`,
    /// else the global `thinking`.
    pub configured: ThinkingLevel,
    /// The session's explicit override. `None` means the session inherits
    /// `configured` — which is not the same as `Some(Auto)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_override: Option<ThinkingLevel>,
    /// What the user asked for: `session_override` when set, else `configured`.
    pub current: ThinkingLevel,
    /// What is actually in effect for this model right now.
    ///
    /// Equal to `current` when this model can express it. Otherwise `auto`: the
    /// request carries no reasoning override at all, and the provider's own
    /// default applies. A client that showed `current` as if it were running
    /// would be reporting a setting that is not in use.
    pub effective: ThinkingLevel,
    /// Whether this model's thinking can be controlled at all.
    pub access: UiThinkingAccess,
    /// The levels worth offering on this model: one entry per level that
    /// actually differs, `auto` first. Empty when `access` is not adjustable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<ThinkingLevel>,
    /// How this route expresses the `off` level. `disabled` is a true off;
    /// `between_tools` (Claude Sonnet 5.5) only turns off up-front thinking
    /// while thinking between tool calls stays available. Clients label the
    /// off row from this fact instead of claiming true thinking-off everywhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off_mode: Option<leveler_model::ThinkingOffMode>,
}
