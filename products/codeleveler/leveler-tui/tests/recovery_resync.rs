//! Recovery-confirmation convergence at the client boundary.
//!
//! The runtime owns the crash-window gate. These tests pin the client contract
//! around that authority: a rejection snapshot's evidence survives a turn that
//! settled while the command was in flight, the typed `RecoveryStop` is enough
//! to open `/recover`, `/recover` re-reads the runtime when the client holds no
//! evidence, and acknowledged evidence is never resurrected by a late event or
//! an older snapshot.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use leveler_client_protocol::{
    ClientCommand, CommandId, PermissionProfile, RecoveryStop, RuntimeEvent, SessionId,
    UiInterruptedCallState, UiInterruptedToolCall, UiSessionSnapshot,
};
use leveler_tui::Locale;
use leveler_tui::action::{Action, Effect, EffectCompletion};
use leveler_tui::overlay::Overlay;
use leveler_tui::reducer::reduce;
use leveler_tui::state::{AppState, Boot};
use leveler_tui::theme::Theme;

fn state() -> AppState {
    AppState::new(
        Theme::no_color(),
        Boot {
            session_id: SessionId::new("s1"),
            user: "tester".into(),
            version: "1.0.30".into(),
            show_welcome: false,
            draft_path: None,
            history_path: None,
            context_window: 200_000,
            locale: Locale::Zh,
            untrusted_config: Vec::new(),
            model_notice: None,
            thinking: None,
        },
    )
}

fn snapshot(calls: Vec<UiInterruptedToolCall>, last_sequence: Option<i64>) -> UiSessionSnapshot {
    UiSessionSnapshot {
        identity: None,
        history: None,
        id: SessionId::new("s1"),
        execution_workspace: None,
        repository: Some("/repo".into()),
        task_status: None,
        task_terminal: None,
        goal: "g".into(),
        title: None,
        model: None,
        configured_model: None,
        model_switch: None,
        mode: PermissionProfile::Assisted,
        permission_contract: leveler_client_protocol::PermissionContract::V1,
        branch: None,
        status: "idle".into(),
        finalization_stage: None,
        messages: Vec::new(),
        pending_interactions: Vec::new(),
        available_models: Vec::new(),
        vision: false,
        last_sequence,
        latest_turn_ordinal: None,
        active_tools: Vec::new(),
        interrupted_tool_calls: calls,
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
    }
}

fn key(code: KeyCode) -> Action {
    Action::Key(KeyEvent::new(code, KeyModifiers::empty()))
}

fn typed(s: &mut AppState, text: &str) {
    for ch in text.chars() {
        reduce(s, key(KeyCode::Char(ch)));
    }
}

fn interrupted(call_id: &str, tool: &str) -> UiInterruptedToolCall {
    UiInterruptedToolCall {
        call_id: call_id.into(),
        tool: tool.into(),
        pending_approval: false,
        state: UiInterruptedCallState::Interrupted,
    }
}

fn submit(s: &mut AppState, text: &str) -> CommandId {
    s.composer.replace(text);
    let effects = reduce(s, key(KeyCode::Enter));
    match effects.as_slice() {
        [Effect::Submit { command_id, .. }] => command_id.clone(),
        other => panic!("expected one Submit, got {other:?}"),
    }
}

fn fail_turn(s: &mut AppState, recovery: Option<RecoveryStop>) {
    reduce(
        s,
        Action::Runtime(RuntimeEvent::TurnFailed {
            error: "the previous call was interrupted".into(),
            failure: None,
            recovery,
        }),
    );
}

/// The exact production sequence: the user submits while a turn is still
/// running; that turn settles; the submission is then refused by the recovery
/// gate. The rejection's snapshot is the only source of the interrupted call,
/// so dropping it leaves the person with "type /recover" and nothing to
/// acknowledge.
#[test]
fn a_rejection_snapshot_keeps_its_evidence_across_a_settled_turn() {
    let mut s = state();
    let command_id = submit(&mut s, "继续");
    fail_turn(&mut s, None);

    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionRejected {
            command_id,
            message: "The previous shell_command call was interrupted".into(),
            recovery: true,
            snapshot: Some(Box::new(snapshot(
                vec![interrupted("call-x", "shell_command")],
                Some(5),
            ))),
        }),
    );

    assert_eq!(s.interrupted_tool_calls.len(), 1);
    assert_eq!(s.interrupted_tool_calls[0].call_id, "call-x");
    assert!(
        matches!(s.overlay, Some(Overlay::ConfirmRecovery(_))),
        "the acknowledgement surface must open, got {:?}",
        s.overlay
    );
}

/// The runtime's typed `RecoveryStop` is evidence in its own right. Even when
/// the rejection's snapshot never reaches this client, the call it names is
/// enough for `/recover` to ask the one question that releases the gate.
#[test]
fn a_typed_recovery_stop_enables_recover_without_a_snapshot() {
    let mut s = state();
    fail_turn(
        &mut s,
        Some(RecoveryStop {
            call_id: "call-y".into(),
            tool: "run_command".into(),
        }),
    );
    assert_eq!(s.interrupted_tool_calls.len(), 1);

    typed(&mut s, "/recover");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "the overlay is local: {effects:?}");
    assert!(
        matches!(s.overlay, Some(Overlay::ConfirmRecovery(_))),
        "typed evidence must open the confirmation, got {:?}",
        s.overlay
    );
}

/// With no local evidence, `/recover` must re-read the runtime instead of
/// answering from a stale view. The runtime is the authority for the gate.
#[test]
fn recover_without_local_evidence_asks_the_runtime() {
    let mut s = state();
    typed(&mut s, "/recover");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(
        effects,
        vec![Effect::Send(ClientCommand::OpenSession {
            session_id: SessionId::new("s1"),
        })]
    );
    assert!(s.recovery_resync_pending);
    assert!(
        s.notification.is_none(),
        "no verdict before the runtime answers: {:?}",
        s.notification
    );
}

/// The resync answer decides: evidence opens the confirmation, an empty answer
/// says so truthfully, and the pending latch clears either way.
#[test]
fn a_resync_answer_settles_the_recover_request() {
    let mut s = state();
    typed(&mut s, "/recover");
    reduce(&mut s, key(KeyCode::Enter));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(vec![interrupted("call-z", "shell_command")], Some(8)),
        }),
    );
    assert!(!s.recovery_resync_pending);
    assert_eq!(s.interrupted_tool_calls.len(), 1);
    assert!(matches!(s.overlay, Some(Overlay::ConfirmRecovery(_))));
}

/// A late duplicate of the stop that was already acknowledged must not put the
/// client back in the gate.
#[test]
fn an_acknowledged_stop_is_not_reactivated_by_a_late_event() {
    let mut s = state();
    let stop = RecoveryStop {
        call_id: "call-y".into(),
        tool: "run_command".into(),
    };
    fail_turn(&mut s, Some(stop.clone()));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::CrashWindowAcknowledged {
            session_id: SessionId::new("s1"),
            closed: 1,
        }),
    );
    assert!(s.interrupted_tool_calls.is_empty());

    fail_turn(&mut s, Some(stop));
    assert!(
        s.interrupted_tool_calls.is_empty(),
        "an acknowledged call stays closed"
    );
}

/// A snapshot that could not have observed the rejection must not erase the
/// typed evidence. Once the runtime's sequence moves past the observation
/// point, an empty answer is authoritative again.
#[test]
fn a_stale_snapshot_cannot_clear_provisional_evidence() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(Vec::new(), Some(10)),
        }),
    );
    fail_turn(
        &mut s,
        Some(RecoveryStop {
            call_id: "call-y".into(),
            tool: "run_command".into(),
        }),
    );
    assert_eq!(s.interrupted_tool_calls.len(), 1);

    // Same version: taken before the rejection was delivered.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(Vec::new(), Some(10)),
        }),
    );
    assert_eq!(
        s.interrupted_tool_calls.len(),
        1,
        "stale snapshot cleared it"
    );

    // A later version is the runtime's newer answer.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(Vec::new(), Some(11)),
        }),
    );
    assert!(s.interrupted_tool_calls.is_empty());
}

/// A snapshot that still lists an acknowledged call stays filtered: closing is
/// a fact this client already observed.
#[test]
fn an_acknowledged_call_is_filtered_from_a_later_snapshot() {
    let mut s = state();
    fail_turn(
        &mut s,
        Some(RecoveryStop {
            call_id: "call-y".into(),
            tool: "run_command".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::CrashWindowAcknowledged {
            session_id: SessionId::new("s1"),
            closed: 1,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(vec![interrupted("call-y", "run_command")], Some(20)),
        }),
    );
    assert!(s.interrupted_tool_calls.is_empty());
}

/// A resync with no definite answer must not leave `/recover` latched forever.
/// It is a read, so the client settles the request and tells the person to
/// retry once the connection is back.
#[test]
fn an_unanswered_resync_settles_the_recover_request() {
    let mut s = state();
    typed(&mut s, "/recover");
    reduce(&mut s, key(KeyCode::Enter));
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::CommandUncertain {
            command_id: leveler_client_protocol::CommandId::generate(),
            command: ClientCommand::OpenSession {
                session_id: SessionId::new("s1"),
            },
            snapshot: None,
        }),
    );
    assert!(!s.recovery_resync_pending);
    assert!(s.overlay.is_none());
    assert_eq!(
        s.notification.as_ref().map(|n| n.message.as_str()),
        Some("无法从运行时读取恢复状态；连接恢复后请重试 /recover。")
    );
}

/// An uncertain resync that still produced a snapshot uses it: evidence opens
/// the confirmation rather than reporting an unreadable state.
#[test]
fn an_uncertain_resync_uses_whatever_evidence_arrived() {
    let mut s = state();
    typed(&mut s, "/recover");
    reduce(&mut s, key(KeyCode::Enter));
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::CommandUncertain {
            command_id: leveler_client_protocol::CommandId::generate(),
            command: ClientCommand::OpenSession {
                session_id: SessionId::new("s1"),
            },
            snapshot: Some(Box::new(snapshot(
                vec![interrupted("call-q", "shell_command")],
                Some(9),
            ))),
        }),
    );
    assert!(!s.recovery_resync_pending);
    assert_eq!(s.interrupted_tool_calls.len(), 1);
    assert!(matches!(s.overlay, Some(Overlay::ConfirmRecovery(_))));
}
