//! 待发送: the explicit "process after the running task" lane. A message typed
//! while a turn runs goes to that turn on Enter; Tab is what holds it here.
//! Held items are sent one at a time on the user's say-so. Once the running turn
//! reaches its terminal event and the runtime is ready, the FIFO head advances
//! on its own.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use leveler_client_protocol::{
    ClientCommand, CommandId, MessageId, RuntimeEvent, RuntimeStatus, SessionId,
};

use super::reduce;
use crate::action::{Action, Effect, EffectCompletion};
use crate::pending_inputs::PendingInputState;
use crate::state::{AppState, Boot, WorkbenchFocus};
use crate::transcript::TranscriptItem;

fn state() -> AppState {
    let mut s = AppState::new(
        crate::theme::Theme::no_color(),
        Boot {
            session_id: SessionId::new("s1"),
            user: "u".into(),
            version: "0.1.0".into(),
            show_welcome: false,
            draft_path: None,
            history_path: None,
            context_window: 200_000,
            locale: crate::i18n::Locale::Zh,
            untrusted_config: Vec::new(),
            model_notice: None,
            thinking: None,
        },
    );
    s.status = RuntimeStatus::Busy;
    s
}

fn key(s: &mut AppState, code: KeyCode) -> Vec<Effect> {
    reduce(s, Action::Key(KeyEvent::new(code, KeyModifiers::empty())))
}

fn type_and_enter(s: &mut AppState, text: &str) -> Vec<Effect> {
    s.composer.replace(text.to_string());
    key(s, KeyCode::Enter)
}

/// The explicit after-turn lane: a typed message plus Tab.
fn type_and_tab(s: &mut AppState, text: &str) -> Vec<Effect> {
    s.composer.replace(text.to_string());
    key(s, KeyCode::Tab)
}

fn user_messages(s: &AppState) -> Vec<String> {
    s.transcript
        .items()
        .iter()
        .filter_map(|i| match i {
            TranscriptItem::User(t) => Some(t.clone()),
            _ => None,
        })
        .chain(s.transcript.inputs().map(|block| block.text.clone()))
        .collect()
}

/// Admission and consumption can be emitted by different runtime threads.
/// A late admission must not erase the terminal fact already displayed.
#[test]
fn a_late_input_admission_preserves_its_terminal_state() {
    use crate::transcript::InputDelivery;
    use leveler_client_protocol::{UiInputState, UiMessage, UiMessageKind, UiRole};

    for (settled, expected) in [
        (UiInputState::Delivered, InputDelivery::Delivered),
        (
            UiInputState::Cancelled,
            InputDelivery::Cancelled("task cancelled".into()),
        ),
    ] {
        let mut s = state();
        let id = MessageId::new("late-admission");
        let message = UiMessage {
            id: id.clone(),
            role: UiRole::User,
            text: "one instruction".into(),
            ordinal: None,
            kind: Some(UiMessageKind::PendingInput),
            images: 0,
            image_refs: Vec::new(),
        };
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::InputAdmitted {
                message: message.clone(),
            }),
        );
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::InputSettled {
                message_id: id.clone(),
                state: settled,
                reason: "task cancelled".into(),
                ordinal: Some(1),
            }),
        );
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::InputAdmitted { message }),
        );

        assert_eq!(s.transcript.input_state(&id), Some(&expected));
        assert_eq!(s.transcript.inputs().count(), 1);
    }
}

#[test]
fn an_input_admission_resolves_an_unknown_submission() {
    use crate::transcript::InputDelivery;
    use leveler_client_protocol::{UiMessage, UiMessageKind, UiRole};

    let mut s = state();
    let id = MessageId::new("unknown-submission");
    s.transcript
        .push_input(id.clone(), "one instruction".into(), InputDelivery::Unknown);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::InputAdmitted {
            message: UiMessage {
                id: id.clone(),
                role: UiRole::User,
                text: "one instruction".into(),
                ordinal: None,
                kind: Some(UiMessageKind::PendingInput),
                images: 0,
                image_refs: Vec::new(),
            },
        }),
    );
    assert_eq!(s.transcript.input_state(&id), Some(&InputDelivery::Pending));
    assert_eq!(s.transcript.inputs().count(), 1);
}

#[test]
fn pending_steer_detail_can_be_opened_without_changing_the_draft() {
    let mut s = state();
    s.composer.replace("unsent main draft");
    s.transcript.push_input(
        MessageId::new("waiting-runtime-input"),
        "existing steer".into(),
        crate::transcript::InputDelivery::Pending,
    );
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::ALT)),
    );
    assert_ne!(s.active_screen, crate::screen::Screen::Conversation);
    assert_eq!(s.composer.text(), "unsent main draft");
    key(&mut s, KeyCode::Esc);
    assert_eq!(s.active_screen, crate::screen::Screen::Conversation);
    assert_eq!(s.composer.text(), "unsent main draft");
}

#[test]
fn clicking_a_pending_steer_control_sends_only_that_action() {
    use leveler_client_protocol::SteerAction;
    let mut s = state();
    s.transcript.push_input(
        MessageId::new("click-me"),
        "点击这条追加".into(),
        crate::transcript::InputDelivery::Pending,
    );
    let lines = render(&mut s, 120, 40);
    let row = row_of(&lines, "立即发送").expect("send control is painted");
    let column =
        unicode_width::UnicodeWidthStr::width(lines[row].split("立即发送").next().unwrap_or(""))
            as u16;
    let effects = reduce(
        &mut s,
        Action::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row: row as u16,
            modifiers: KeyModifiers::empty(),
        }),
    );
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::ManageSteer {
                action: SteerAction::Prioritize { message_id, revision: 0 },
                ..
            })] if message_id.as_str() == "click-me"
        ),
        "{effects:?}"
    );
}

#[test]
fn accepted_edit_reuses_the_composer_and_restores_the_previous_draft() {
    use leveler_client_protocol::SteerAction;
    let mut s = state();
    s.composer.replace("draft\nsecond line");
    key(&mut s, KeyCode::Left);
    let cursor = s.composer.text_before_cursor().to_owned();
    s.transcript.push_input(
        MessageId::new("editable"),
        "initial instruction".into(),
        crate::transcript::InputDelivery::Pending,
    );
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::ALT)),
    );
    let begin = key(&mut s, KeyCode::Char('e'));
    let [
        Effect::Send(
            command @ ClientCommand::ManageSteer {
                action: SteerAction::BeginEdit { .. },
                ..
            },
        ),
    ] = begin.as_slice()
    else {
        panic!("expected a Runtime edit reservation: {begin:?}");
    };
    assert_eq!(s.composer.text(), "draft\nsecond line");
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SteerCommandDelivered(command.clone())),
    );
    assert_eq!(s.composer.text(), "initial instruction");
    s.composer.replace("保存这两行\n✅");
    let save = key(&mut s, KeyCode::Enter);
    let [
        Effect::Send(
            command @ ClientCommand::ManageSteer {
                action:
                    SteerAction::SaveEdit {
                        content,
                        revision: 1,
                        ..
                    },
                ..
            },
        ),
    ] = save.as_slice()
    else {
        panic!("expected a Runtime save: {save:?}");
    };
    assert_eq!(content, "保存这两行\n✅");
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SteerCommandDelivered(command.clone())),
    );
    assert_eq!(s.composer.text(), "draft\nsecond line");
    assert_eq!(s.composer.text_before_cursor(), cursor);
}

#[test]
fn a_rejected_command_from_another_session_does_not_steal_the_draft() {
    let mut s = state();
    s.composer.replace("keep-a");
    let mut other = idle_snapshot();
    other.id = SessionId::new("other");
    other.branch = Some("stolen".into());
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::CommandRejected {
            command_id: CommandId::generate(),
            command: ClientCommand::QueryDiagnostics {
                requester_session_id: SessionId::new("other"),
                query_id: CommandId::generate(),
                locale: None,
            },
            message: "no".into(),
            snapshot: Some(Box::new(other)),
            code: None,
        }),
    );
    assert_eq!(s.session_id.as_str(), "s1");
    assert_eq!(s.composer.text(), "keep-a");
    assert_ne!(s.branch.as_deref(), Some("stolen"));
}

#[test]
fn a_same_session_id_in_another_repository_does_not_steal_the_draft() {
    let mut s = state();
    s.repository = Some("/repo".into());
    s.composer.replace("keep-a");
    let mut other = idle_snapshot();
    other.repository = Some("/other".into());
    other.branch = Some("stolen".into());
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::CommandRejected {
            command_id: CommandId::generate(),
            command: ClientCommand::QueryDiagnostics {
                requester_session_id: SessionId::new("s1"),
                query_id: CommandId::generate(),
                locale: None,
            },
            message: "no".into(),
            snapshot: Some(Box::new(other)),
            code: None,
        }),
    );
    assert_eq!(s.session_id.as_str(), "s1");
    assert_eq!(s.repository.as_deref(), Some("/repo"));
    assert_eq!(s.composer.text(), "keep-a");
    assert_ne!(s.branch.as_deref(), Some("stolen"));
}

#[test]
fn a_same_session_rejection_still_applies_its_snapshot() {
    let mut s = state();
    s.composer.replace("keep-a");
    let mut same = idle_snapshot();
    same.branch = Some("topic".into());
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::CommandRejected {
            command_id: CommandId::generate(),
            command: ClientCommand::QueryDiagnostics {
                requester_session_id: SessionId::new("s1"),
                query_id: CommandId::generate(),
                locale: None,
            },
            message: "no".into(),
            snapshot: Some(Box::new(same)),
            code: None,
        }),
    );
    assert_eq!(s.session_id.as_str(), "s1");
    assert_eq!(s.composer.text(), "keep-a");
    assert_eq!(s.branch.as_deref(), Some("topic"));
}

#[test]
fn an_uncertain_command_from_another_session_does_not_steal_the_draft() {
    let mut s = state();
    s.composer.replace("keep-a");
    let mut other = idle_snapshot();
    other.id = SessionId::new("other");
    other.branch = Some("stolen".into());
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::CommandUncertain {
            command_id: CommandId::generate(),
            command: ClientCommand::QueryDiagnostics {
                requester_session_id: SessionId::new("other"),
                query_id: CommandId::generate(),
                locale: None,
            },
            snapshot: Some(Box::new(other)),
        }),
    );
    assert_eq!(s.session_id.as_str(), "s1");
    assert_eq!(s.composer.text(), "keep-a");
    assert_ne!(s.branch.as_deref(), Some("stolen"));
}

#[test]
fn saving_a_steer_edit_sends_the_pasted_text_not_its_chip() {
    use leveler_client_protocol::SteerAction;
    let mut s = state();
    s.transcript.push_input(
        MessageId::new("editable"),
        "initial".into(),
        crate::transcript::InputDelivery::Pending,
    );
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::ALT)),
    );
    let begin = key(&mut s, KeyCode::Char('e'));
    let [Effect::Send(command)] = begin.as_slice() else {
        panic!("expected a Runtime edit reservation: {begin:?}");
    };
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SteerCommandDelivered(command.clone())),
    );
    let pasted = "one\ntwo\nthree\nfour\nfive";
    s.composer.insert_paste(pasted);
    let save = key(&mut s, KeyCode::Enter);
    let [
        Effect::Send(ClientCommand::ManageSteer {
            action: SteerAction::SaveEdit { content, .. },
            ..
        }),
    ] = save.as_slice()
    else {
        panic!("expected a Runtime save: {save:?}");
    };
    assert_eq!(content, &format!("initial{pasted}"));
    assert!(!content.contains("[Pasted:"));
}

fn texts(s: &AppState) -> Vec<String> {
    s.pending_inputs.iter().map(|p| p.text.clone()).collect()
}

/// A turn blocked on a background wait cannot reach its terminal event by
/// itself, so Enter must steer rather than extend the queue.
#[test]
fn enter_during_a_background_wait_steers_the_running_turn() {
    let mut s = state();
    s.background_task_labels.insert(
        "bg-a".into(),
        crate::state::BackgroundTaskChrome::running("make up", 0),
    );
    s.transcript.push_tool_started(
        leveler_client_protocol::ToolCallId::new("w1"),
        "wait_task".into(),
        serde_json::json!({ "task_id": "bg-a", "timeout_seconds": 600 }).to_string(),
        false,
        2,
        None,
        None,
    );
    let effects = type_and_enter(&mut s, "现在进展怎么样了？");
    let (command, _) = submitted(&effects);
    assert!(
        matches!(command, ClientCommand::SteerCurrentTurn { ref content, .. } if content == "现在进展怎么样了？"),
        "{command:?}"
    );
    assert!(texts(&s).is_empty(), "a steer is not a queued draft");
    assert_eq!(user_messages(&s), vec!["现在进展怎么样了？"]);
}

/// The ordinary busy default is a steer, whatever the turn is doing.
#[test]
fn enter_during_an_ordinary_busy_turn_steers() {
    let mut s = state();
    s.transcript.push_tool_started(
        leveler_client_protocol::ToolCallId::new("c1"),
        "shell_command".into(),
        serde_json::json!({ "cmd": "sleep 30" }).to_string(),
        false,
        2,
        None,
        None,
    );
    let effects = type_and_enter(&mut s, "顺便加一句");
    let (command, _) = submitted(&effects);
    assert!(
        matches!(
            command,
            ClientCommand::SteerCurrentTurn {
                ref content,
                message_id: Some(_),
                ..
            } if content == "顺便加一句"
        ),
        "{command:?}"
    );
    assert!(texts(&s).is_empty(), "a steer is not a queued draft");
    assert_eq!(user_messages(&s), vec!["顺便加一句"]);
}

/// Identity, never text, is what deduplicates. The same sentence sent twice
/// while a turn runs is two independent instructions, each with its own id.
#[test]
fn two_identical_steers_are_two_rows() {
    let mut s = state();
    let first = type_and_enter(&mut s, "再检查一次。");
    let (first_command, _) = submitted(&first);
    let first_id = match &first_command {
        ClientCommand::SteerCurrentTurn {
            message_id: Some(id),
            ..
        } => id.clone(),
        other => panic!("{other:?}"),
    };
    let second = type_and_enter(&mut s, "再检查一次。");
    let (second_command, _) = submitted(&second);
    let second_id = match &second_command {
        ClientCommand::SteerCurrentTurn {
            message_id: Some(id),
            ..
        } => id.clone(),
        other => panic!("{other:?}"),
    };
    assert_ne!(first_id, second_id, "each send gets its own identity");
    let ids: Vec<MessageId> = s
        .transcript
        .inputs()
        .map(|input| input.id.clone())
        .collect();
    assert_eq!(ids, vec![first_id, second_id]);
    assert_eq!(user_messages(&s), vec!["再检查一次。", "再检查一次。"]);
}

fn submitted(effects: &[Effect]) -> (ClientCommand, CommandId) {
    match effects {
        [
            Effect::Submit {
                command,
                command_id,
            },
        ] => (command.clone(), command_id.clone()),
        other => panic!("expected one submission: {other:?}"),
    }
}

fn stage_three(s: &mut AppState) {
    for text in ["结果如何？", "如果失败先不要修改配置", "先别继续了"] {
        assert!(type_and_tab(s, text).is_empty(), "staging sends nothing");
    }
}

/// Send item `index` from the keyboard: focus the list, select, Enter.
fn send_from_keyboard(s: &mut AppState, index: usize) -> Vec<Effect> {
    s.workbench_focus = WorkbenchFocus::Pending;
    s.pending_selected = index;
    key(s, KeyCode::Enter)
}

#[test]
fn tab_while_a_turn_runs_holds_the_input_for_after_it() {
    let mut s = state();
    stage_three(&mut s);
    assert_eq!(
        texts(&s),
        vec!["结果如何？", "如果失败先不要修改配置", "先别继续了"]
    );
    assert!(s.composer.is_empty());
    assert!(
        user_messages(&s).is_empty(),
        "nothing unsent is conversation"
    );
    assert!(s.pending_submissions.is_empty());
}

#[test]
fn enter_while_idle_still_sends_at_once() {
    let mut s = state();
    s.status = RuntimeStatus::Idle;
    let (command, _) = submitted(&type_and_enter(&mut s, "你好"));
    assert!(matches!(command, ClientCommand::SubmitMessage { content, .. } if content == "你好"));
    assert!(s.pending_inputs.is_empty());
}

/// Any item can be sent first — the list is not a FIFO queue.
#[test]
fn any_item_can_be_sent_and_it_stays_until_the_runtime_admits_it() {
    let mut s = state();
    stage_three(&mut s);
    let (command, id) = submitted(&send_from_keyboard(&mut s, 2));
    assert!(
        matches!(
            command,
            ClientCommand::SteerCurrentTurn {
                ref content,
                message_id: Some(_),
                ..
            } if content == "先别继续了"
        ),
        "{command:?}"
    );
    let message_id = match &command {
        ClientCommand::SteerCurrentTurn {
            message_id: Some(id),
            ..
        } => id.clone(),
        other => panic!("a busy send must carry its identity: {other:?}"),
    };
    assert_eq!(
        s.pending_inputs[2].state,
        PendingInputState::Submitting(id.clone())
    );
    assert!(user_messages(&s).is_empty(), "sent is not admitted");

    // The runtime's admission adds the text to the pending projection under
    // the identity the client sent.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::InputAdmitted {
            message: leveler_client_protocol::UiMessage {
                id: message_id,
                role: leveler_client_protocol::UiRole::User,
                text: "先别继续了".into(),
                ordinal: None,
                kind: Some(leveler_client_protocol::UiMessageKind::PendingInput),
                images: 0,
                image_refs: Vec::new(),
            },
        }),
    );
    assert_eq!(user_messages(&s), vec!["先别继续了"]);

    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionDelivered {
            command_id: id,
            snapshot: None,
        }),
    );
    assert_eq!(texts(&s), vec!["结果如何？", "如果失败先不要修改配置"]);
    assert_eq!(
        user_messages(&s),
        vec!["先别继续了"],
        "the command answer must not add a second row"
    );
}

/// The turn a steer aimed at can end first; the runtime then starts a turn
/// with it and announces the message itself under the SAME identity. Admission
/// must not add it twice.
#[test]
fn a_steer_that_became_a_new_turn_is_shown_once() {
    let mut s = state();
    stage_three(&mut s);
    let (command, id) = submitted(&send_from_keyboard(&mut s, 0));
    let message_id = match &command {
        ClientCommand::SteerCurrentTurn {
            message_id: Some(id),
            ..
        } => id.clone(),
        other => panic!("a busy send must carry its identity: {other:?}"),
    };
    reduce(
        &mut s,
        Action::Runtime(leveler_client_protocol::RuntimeEvent::UserMessageAdded {
            message: leveler_client_protocol::UiMessage {
                id: message_id.clone(),
                role: leveler_client_protocol::UiRole::User,
                text: "结果如何？".into(),
                ordinal: None,
                kind: Some(leveler_client_protocol::UiMessageKind::PendingInput),
                images: 0,
                image_refs: Vec::new(),
            },
        }),
    );
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionDelivered {
            command_id: id,
            snapshot: None,
        }),
    );
    assert_eq!(user_messages(&s), vec!["结果如何？"]);
}

#[test]
fn an_unanswered_send_stays_and_says_its_outcome_is_unknown() {
    let mut s = state();
    stage_three(&mut s);
    let (command, id) = submitted(&send_from_keyboard(&mut s, 0));
    let message_id = match &command {
        ClientCommand::SteerCurrentTurn {
            message_id: Some(id),
            ..
        } => id.clone(),
        other => panic!("a busy send must carry its identity: {other:?}"),
    };
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::InputAdmitted {
            message: leveler_client_protocol::UiMessage {
                id: message_id,
                role: leveler_client_protocol::UiRole::User,
                text: "结果如何？".into(),
                ordinal: None,
                kind: Some(leveler_client_protocol::UiMessageKind::PendingInput),
                images: 0,
                image_refs: Vec::new(),
            },
        }),
    );
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionUnconfirmed {
            command_id: id.clone(),
        }),
    );
    assert_eq!(
        s.pending_inputs[0].state,
        PendingInputState::DeliveryUnknown(id.clone())
    );
    // It may already be in the runtime: it can be neither deleted nor resent.
    s.workbench_focus = WorkbenchFocus::Pending;
    s.pending_selected = 0;
    key(&mut s, KeyCode::Delete);
    assert_eq!(s.pending_inputs.len(), 3);
    assert!(key(&mut s, KeyCode::Enter).is_empty());

    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionDelivered {
            command_id: id,
            snapshot: None,
        }),
    );
    assert_eq!(s.pending_inputs.len(), 2);
    assert_eq!(user_messages(&s), vec!["结果如何？"]);
}

/// An answer that is only late is not a lost connection: while the runtime has
/// not answered, and once it has, the notice claims no disconnect or reconnect
/// that nobody observed.
#[test]
fn a_late_answer_claims_no_disconnect() {
    let mut s = state();
    stage_three(&mut s);
    let (_, id) = submitted(&send_from_keyboard(&mut s, 0));
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionUnconfirmed {
            command_id: id.clone(),
        }),
    );
    let waiting = s.notification.as_ref().unwrap().message.clone();
    assert!(!waiting.contains("中断"), "{waiting}");
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionDelivered {
            command_id: id,
            snapshot: None,
        }),
    );
    let settled = s.notification.as_ref().unwrap().message.clone();
    assert!(!settled.contains("重新连接"), "{settled}");
    assert!(settled.contains("已送达"), "{settled}");
}

#[test]
fn a_refused_send_stays_in_the_list_marked_failed_and_the_composer_is_untouched() {
    let mut s = state();
    stage_three(&mut s);
    s.composer.replace("正在写的草稿".to_string());
    let (_, id) = submitted(&send_from_keyboard(&mut s, 1));
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionRejected {
            command_id: id,
            message: "session busy".into(),
            recovery: false,
            snapshot: None,
        }),
    );
    assert!(matches!(
        s.pending_inputs[1].state,
        PendingInputState::Failed(_)
    ));
    assert_eq!(s.composer.text(), "正在写的草稿");
    assert!(user_messages(&s).is_empty());
    // Still unsent: it can be sent again.
    assert!(!send_from_keyboard(&mut s, 1).is_empty());
}

/// A recovery stop refuses the turn, not the user's text. The draft stays in
/// the composer, and the only way forward must be reachable without destroying
/// it: `/recover` is a local command and only parses at the start of the
/// composer, so a message telling the user to type it next to their preserved
/// draft is a dead end. The refusal presents the same explicit acknowledgement
/// `/recover` opens; cancel remains the default.
#[test]
fn a_recovery_refusal_keeps_the_draft_and_opens_the_acknowledgement() {
    let mut s = state();
    s.status = RuntimeStatus::Idle;
    s.interrupted_tool_calls = vec![leveler_client_protocol::UiInterruptedToolCall {
        call_id: "call-1".into(),
        tool: "shell_command".into(),
        pending_approval: false,
        state: leveler_client_protocol::UiInterruptedCallState::Unknown,
    }];
    let (_, id) = submitted(&type_and_enter(&mut s, "等一下再做"));
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionRejected {
            command_id: id,
            message: "recovery".into(),
            recovery: true,
            snapshot: None,
        }),
    );
    assert_eq!(s.composer.text(), "等一下再做");
    assert!(
        matches!(s.overlay, Some(crate::overlay::Overlay::ConfirmRecovery(_))),
        "the only way forward must not require clearing the preserved draft"
    );
}

/// A refused head pauses the FIFO queue instead of being skipped: retrying it
/// automatically would loop, and jumping over it would reorder the user's own
/// messages. Deleting it lets the next queued item advance.
#[test]
fn a_refused_head_pauses_the_queue_until_the_user_decides() {
    let mut s = state();
    type_and_tab(&mut s, "A");
    type_and_tab(&mut s, "B");
    let (_, id) = submitted(&send_from_keyboard(&mut s, 0));
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionRejected {
            command_id: id,
            message: "session busy".into(),
            recovery: false,
            snapshot: None,
        }),
    );
    assert!(matches!(
        s.pending_inputs[0].state,
        PendingInputState::Failed(_)
    ));

    // The runtime is ready and B is queued, but A is the head and is the
    // user's to decide on.
    let effects = reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    assert!(
        submits(&effects).is_empty(),
        "B must not jump A: {effects:?}"
    );
    assert!(matches!(
        s.pending_inputs[1].state,
        PendingInputState::Queued
    ));

    // Deleting the refused head lets B advance.
    let effects = key(&mut s, KeyCode::Delete);
    let commands = submits(&effects);
    assert_eq!(commands.len(), 1, "B advances after A is gone: {effects:?}");
    assert!(
        matches!(&commands[0], ClientCommand::SubmitMessage { content, .. } if content == "B"),
        "{commands:?}"
    );
}

#[test]
fn deleting_removes_only_that_unsent_item_and_sends_nothing() {
    let mut s = state();
    stage_three(&mut s);
    s.workbench_focus = WorkbenchFocus::Pending;
    s.pending_selected = 1;
    assert!(key(&mut s, KeyCode::Delete).is_empty());
    assert_eq!(texts(&s), vec!["结果如何？", "先别继续了"]);
}

// ---- The bottom control area ----

fn render(s: &mut AppState, width: u16, height: u16) -> Vec<String> {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| crate::render::render(frame, s))
        .unwrap();
    let buf = terminal.backend().buffer().clone();
    // A wide glyph owns two cells; its trailing cell is padding, not text.
    (0..buf.area.height)
        .map(|y| {
            let mut line = String::new();
            let mut x = 0;
            while x < buf.area.width {
                let symbol = buf.cell((x, y)).map(|c| c.symbol()).unwrap_or(" ");
                line.push_str(symbol);
                x += unicode_width::UnicodeWidthStr::width(symbol).max(1) as u16;
            }
            line
        })
        .collect()
}

fn row_of(lines: &[String], needle: &str) -> Option<usize> {
    lines.iter().position(|l| l.contains(needle))
}

#[test]
fn pending_inputs_sit_above_the_composer_and_never_in_the_conversation() {
    let mut s = state();
    s.transcript.push_user("验证续期".into());
    stage_three(&mut s);
    let lines = render(&mut s, 100, 40);
    let header = row_of(&lines, "待发送 · 3").expect("the 待发送 header");
    let item = row_of(&lines, "› 结果如何？").expect("an item row");
    let composer = lines
        .iter()
        .rposition(|l| l.contains('╭'))
        .expect("the composer box");
    assert!(header < item && item < composer, "{lines:#?}");
    let width = s.conv.rect.unwrap().2 as usize;
    assert!(
        !s.conversation_lines(width)
            .iter()
            .map(crate::selection::line_to_plain)
            .any(|l| l.contains("结果如何")),
        "unsent input is not conversation content"
    );
}

#[test]
fn with_nothing_pending_the_area_is_absent() {
    let mut s = state();
    let lines = render(&mut s, 100, 40);
    assert!(row_of(&lines, "待发送").is_none(), "{lines:#?}");
}

#[test]
fn hovering_an_item_offers_send_and_delete_and_clicking_send_sends_that_item() {
    let mut s = state();
    stage_three(&mut s);
    let lines = render(&mut s, 100, 40);
    assert!(
        row_of(&lines, "发送 · 编辑 · 删除").is_none(),
        "clean by default"
    );
    let row = row_of(&lines, "› 如果失败先不要修改配置").unwrap() as u16;
    reduce(
        &mut s,
        Action::Mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column: 10,
            row,
            modifiers: KeyModifiers::empty(),
        }),
    );
    let lines = render(&mut s, 100, 40);
    let hovered = &lines[row as usize];
    assert!(hovered.contains("发送 · 编辑 · 删除"), "{hovered:?}");
    let col = unicode_width::UnicodeWidthStr::width(
        &hovered[..hovered.find("发送 · 编辑 · 删除").unwrap()],
    ) as u16;
    let effects = reduce(
        &mut s,
        Action::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: col,
            row,
            modifiers: KeyModifiers::empty(),
        }),
    );
    let (command, _) = submitted(&effects);
    assert!(
        matches!(command, ClientCommand::SteerCurrentTurn { content, .. } if content == "如果失败先不要修改配置")
    );
}

#[test]
fn clicking_delete_removes_that_item() {
    let mut s = state();
    stage_three(&mut s);
    render(&mut s, 100, 40);
    let lines = render(&mut s, 100, 40);
    let row = row_of(&lines, "› 结果如何？").unwrap() as u16;
    reduce(
        &mut s,
        Action::Mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column: 10,
            row,
            modifiers: KeyModifiers::empty(),
        }),
    );
    let lines = render(&mut s, 100, 40);
    let hovered = &lines[row as usize];
    let at = hovered.find("删除").unwrap();
    let col = unicode_width::UnicodeWidthStr::width(&hovered[..at]) as u16;
    let effects = reduce(
        &mut s,
        Action::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: col,
            row,
            modifiers: KeyModifiers::empty(),
        }),
    );
    assert!(effects.is_empty());
    assert_eq!(texts(&s), vec!["如果失败先不要修改配置", "先别继续了"]);
}

#[test]
fn an_unknown_send_is_labelled_in_its_row() {
    let mut s = state();
    stage_three(&mut s);
    let (_, id) = submitted(&send_from_keyboard(&mut s, 0));
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionUnconfirmed { command_id: id }),
    );
    let lines = render(&mut s, 100, 40);
    let row = row_of(&lines, "› 结果如何？").unwrap();
    assert!(lines[row].contains("状态未知"), "{:?}", lines[row]);
}

/// Many items never push the composer off screen or eat the conversation.
#[test]
fn a_long_list_is_bounded_and_names_what_it_hides() {
    let mut s = state();
    for i in 1..=9 {
        type_and_tab(&mut s, &format!("第 {i} 条"));
    }
    let lines = render(&mut s, 100, 30);
    assert!(row_of(&lines, "待发送 · 9").is_some(), "{lines:#?}");
    let shown = lines.iter().filter(|l| l.contains("› 第 ")).count();
    assert!((1..9).contains(&shown), "{lines:#?}");
    assert!(
        row_of(&lines, &format!("还有 {} 条", 9 - shown)).is_some(),
        "{lines:#?}"
    );
    assert!(
        lines.iter().any(|l| l.contains('╭')),
        "composer stays visible"
    );
    assert!(s.conv.rect.unwrap().3 >= 3, "conversation keeps its floor");
}

// ---- Automatic continuation -------------------------------------------------

/// How many turn-input submissions an effect batch carries. The drain must add
/// at most one, and the same item at most once.
fn submits(effects: &[Effect]) -> Vec<ClientCommand> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Submit { command, .. } => Some(command.clone()),
            _ => None,
        })
        .collect()
}

fn idle_snapshot() -> leveler_client_protocol::UiSessionSnapshot {
    leveler_client_protocol::UiSessionSnapshot {
        identity: None,
        history: None,
        id: SessionId::new("s1"),
        execution_workspace: None,
        repository: Some("/repo".into()),
        task_status: None,
        task_terminal: None,
        goal: "interactive session".into(),
        title: None,
        model: leveler_client_protocol::ModelRef::parse("deepseek/v3"),
        configured_model: None,
        model_switch: None,
        mode: leveler_client_protocol::PermissionProfile::Assisted,
        permission_contract: leveler_client_protocol::PermissionContract::V1,
        branch: Some("main".into()),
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
    }
}

fn admitted_message(text: &str) -> RuntimeEvent {
    RuntimeEvent::UserMessageAdded {
        message: leveler_client_protocol::UiMessage {
            id: leveler_client_protocol::MessageId::new("u1"),
            role: leveler_client_protocol::UiRole::User,
            text: text.into(),
            ordinal: None,
            kind: None,
            images: 0,
            image_refs: Vec::new(),
        },
    }
}

/// Case A — the core lifecycle: a queued input becomes the next user turn as
/// soon as the running turn reaches its terminal event, with no keystroke.
#[test]
fn a_completed_turn_advances_the_queue_as_the_next_user_turn() {
    let mut s = state();
    type_and_tab(&mut s, "完事之后提交远端。");
    assert_eq!(s.pending_inputs.len(), 1, "queued, not sent");
    assert!(s.pending_submissions.is_empty());

    let effects = reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    let (command, id) = submitted(&effects);
    assert!(
        matches!(&command, ClientCommand::SubmitMessage { content, .. } if content == "完事之后提交远端。"),
        "the queued item starts the next turn, not a steer: {command:?}"
    );
    assert_eq!(
        s.pending_inputs.len(),
        1,
        "shown until the runtime admits it"
    );
    assert!(matches!(
        s.pending_inputs[0].state,
        PendingInputState::Submitting(_)
    ));
    assert!(s.is_busy(), "the new turn is optimistically busy");

    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionDelivered {
            command_id: id,
            snapshot: None,
        }),
    );
    assert!(s.pending_inputs.is_empty(), "accepted leaves 待发送");
    reduce(
        &mut s,
        Action::Runtime(admitted_message("完事之后提交远端。")),
    );
    assert_eq!(user_messages(&s), vec!["完事之后提交远端。"]);
}

/// Case B — a running turn is never interrupted by the drain: the item waits,
/// and no second turn input is sent while the first is active.
#[test]
fn a_queued_input_is_not_sent_while_a_turn_is_still_running() {
    let mut s = state();
    type_and_tab(&mut s, "别急");
    assert!(reduce(&mut s, Action::Resize(120, 40)).is_empty());
    assert!(matches!(
        s.pending_inputs[0].state,
        PendingInputState::Queued
    ));
    assert!(s.pending_inputs[0].is_queued());
    assert!(s.pending_submissions.is_empty());
}

/// Case C — the turn is terminal, but an earlier turn input is still in flight,
/// so the runtime is not ready: the queue must not advance. Once that input
/// settles and the head is still queued, it advances.
#[test]
fn a_terminal_turn_does_not_advance_the_queue_while_input_is_in_flight() {
    let mut s = state();
    type_and_tab(&mut s, "先改模块");
    // A steer is in flight and unanswered. It becomes item 0 (`Submitting`).
    let (_, steer_id) = submitted(&send_from_keyboard(&mut s, 0));
    // Back to the composer to write the follow-up.
    s.workbench_focus = WorkbenchFocus::Input;
    type_and_tab(&mut s, "完事之后提交远端。");
    assert_eq!(texts(&s), vec!["先改模块", "完事之后提交远端。"]);

    // Terminal event, but the in-flight submission keeps the runtime busy.
    let effects = reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    assert!(
        submits(&effects).is_empty(),
        "nothing new may be sent: {effects:?}"
    );
    assert!(matches!(
        s.pending_inputs[1].state,
        PendingInputState::Queued
    ));

    // The first attempt got no answer: still not ready, still no advance.
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionUnconfirmed {
            command_id: steer_id.clone(),
        }),
    );
    assert!(submits(&reduce(&mut s, Action::Resize(120, 40))).is_empty());
    assert!(matches!(
        s.pending_inputs[1].state,
        PendingInputState::Queued
    ));

    // Answered: the in-flight input settles, the runtime is ready, and the
    // still-queued head advances.
    let effects = reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionDelivered {
            command_id: steer_id,
            snapshot: None,
        }),
    );
    let commands = submits(&effects);
    assert_eq!(commands.len(), 1, "exactly the queued head: {effects:?}");
    assert!(
        matches!(&commands[0], ClientCommand::SubmitMessage { content, .. } if content == "完事之后提交远端。"),
        "{commands:?}"
    );
}

/// Case D — completion, a duplicate idle event, a refresh and a reconnect all
/// observe the same ready state; the item is still submitted exactly once.
#[test]
fn the_same_ready_window_submits_a_queued_input_only_once() {
    let mut s = state();
    type_and_tab(&mut s, "A");
    let mut submitted_ids = Vec::new();

    submitted_ids.extend(submits(&reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnCompleted),
    )));
    // Duplicate terminal / idle transitions.
    submitted_ids.extend(submits(&reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnCompleted),
    )));
    submitted_ids.extend(submits(&reduce(&mut s, Action::Resize(120, 40))));
    // A reconnect snapshot reporting the runtime idle.
    submitted_ids.extend(submits(&reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: idle_snapshot(),
        }),
    )));

    assert_eq!(
        submitted_ids.len(),
        1,
        "one queued input, one submission: {submitted_ids:?}"
    );
}

/// Case E — the queue drains in FIFO order, one turn at a time: A waits for its
/// own turn to end before B, and B before C.
#[test]
fn the_queue_advances_strictly_fifo() {
    let mut s = state();
    for text in ["A", "B", "C"] {
        type_and_tab(&mut s, text);
    }
    for text in ["A", "B", "C"] {
        let effects = reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
        let commands = submits(&effects);
        assert_eq!(commands.len(), 1, "one turn at a time: {effects:?}");
        assert!(
            matches!(&commands[0], ClientCommand::SubmitMessage { content, .. } if content == text),
            "expected {text}, got {commands:?}"
        );
        // After A is admitted, B must wait for A's own turn to end.
        assert!(submits(&reduce(&mut s, Action::Resize(120, 40))).is_empty());
        let id = match effects.as_slice() {
            [Effect::Submit { command_id, .. }] => command_id.clone(),
            other => panic!("expected one submission: {other:?}"),
        };
        reduce(
            &mut s,
            Action::EffectCompleted(EffectCompletion::SubmissionDelivered {
                command_id: id,
                snapshot: None,
            }),
        );
    }
    assert!(s.pending_inputs.is_empty());
}

/// Case F — a queued item is a known state, not an unknown one.
#[test]
fn a_queued_item_is_not_labelled_unknown() {
    let mut s = state();
    type_and_tab(&mut s, "完事之后提交远端。");
    assert!(s.pending_inputs[0].is_queued());
    let lines = render(&mut s, 100, 40);
    let row = row_of(&lines, "› 完事之后提交远端。").expect("the queued row");
    assert!(!lines[row].contains("状态未知"), "{:?}", lines[row]);
    assert!(!lines[row].contains("发送中"), "{:?}", lines[row]);
}

/// Case G — `状态未知` is reserved for a delivery that was actually attempted
/// and could not be resolved. A queue that never sent is not that case.
#[test]
fn only_an_attempted_delivery_reads_as_unknown() {
    let mut s = state();
    type_and_tab(&mut s, "A");
    let queued = render(&mut s, 100, 40);
    let row = row_of(&queued, "› A").unwrap();
    assert!(!queued[row].contains("状态未知"));

    let (_, id) = submitted(&send_from_keyboard(&mut s, 0));
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionUnconfirmed {
            command_id: id.clone(),
        }),
    );
    assert_eq!(
        s.pending_inputs[0].state,
        PendingInputState::DeliveryUnknown(id)
    );
    let unknown = render(&mut s, 100, 40);
    let row = row_of(&unknown, "› A").unwrap();
    assert!(unknown[row].contains("状态未知"), "{:?}", unknown[row]);
}

/// A queued item belongs to the session it was written for: switching the
/// view to another idle session must not auto-send it there.
#[test]
fn a_queued_input_is_not_sent_into_another_session() {
    let mut s = state();
    type_and_tab(&mut s, "A");
    assert_eq!(s.pending_inputs[0].session_id, SessionId::new("s1"));

    // The user opens another idle session. The queue is shared bottom-control
    // state, so the item is still listed — but it is not that session's to run.
    s.session_id = SessionId::new("s2");
    s.status = RuntimeStatus::Idle;
    assert!(reduce(&mut s, Action::Resize(120, 40)).is_empty());
    assert!(matches!(
        s.pending_inputs[0].state,
        PendingInputState::Queued
    ));
    // Nor may it be sent by hand into the wrong session.
    s.workbench_focus = WorkbenchFocus::Pending;
    s.pending_selected = 0;
    assert!(key(&mut s, KeyCode::Enter).is_empty());

    // Back on its own session, it advances as usual.
    s.session_id = SessionId::new("s1");
    let effects = reduce(&mut s, Action::Resize(120, 40));
    let commands = submits(&effects);
    assert_eq!(commands.len(), 1, "{effects:?}");
    assert!(
        matches!(&commands[0], ClientCommand::SubmitMessage { content, .. } if content == "A"),
        "{commands:?}"
    );
}

/// Case H — a reconnect does not resend what the runtime already accepted.
#[test]
fn a_reconnect_does_not_resend_an_admitted_input() {
    let mut s = state();
    type_and_tab(&mut s, "A");
    let (_, id) = submitted(&reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnCompleted),
    ));
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionDelivered {
            command_id: id,
            snapshot: None,
        }),
    );
    assert!(s.pending_inputs.is_empty(), "admitted, out of the queue");

    let effects = reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: idle_snapshot(),
        }),
    );
    assert!(submits(&effects).is_empty(), "must not resend: {effects:?}");
    assert!(s.pending_inputs.is_empty(), "replay must not resurrect it");
}

/// A reopened client sees accepted-but-undelivered input even though the
/// event history cannot contain it: the journal row has no transcript event,
/// so rebuilding from history must not erase the snapshot's journal projection.
#[test]
fn a_snapshot_keeps_its_pending_input_across_history_replacement() {
    let mut s = state();
    let message =
        |id: &str, text: &str, ordinal: Option<u64>, kind| leveler_client_protocol::UiMessage {
            id: MessageId::new(id),
            role: leveler_client_protocol::UiRole::User,
            text: text.into(),
            ordinal,
            kind,
            images: 0,
            image_refs: Vec::new(),
        };
    let mut snapshot = idle_snapshot();
    snapshot.messages = vec![
        message("m0", "原来的任务", Some(0), None),
        message(
            "pending-1",
            "增加管理员管理。",
            None,
            Some(leveler_client_protocol::UiMessageKind::PendingInput),
        ),
    ];
    // The event history is non-empty, so the snapshot path replaces the
    // message-built transcript with the replayed one.
    snapshot.history = Some(leveler_client_protocol::UiSessionHistory {
        entries: vec![leveler_client_protocol::UiHistoryEntry {
            at: None,
            turn_elapsed_ms: 0,
            turn_start: true,
            event: RuntimeEvent::UserMessageAdded {
                message: message("m0", "原来的任务", Some(0), None),
            },
        }],
        omitted_turns: 0,
    });
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snapshot }),
    );
    assert!(
        user_messages(&s).contains(&"增加管理员管理。".to_string()),
        "the journal row must survive history replacement: {:?}",
        user_messages(&s)
    );
}

/// The history answer is a snapshot taken before it arrives. A journal input
/// this client already drew is newer than that answer; replacing the
/// transcript with the replay must not erase it.
#[test]
fn a_history_answer_does_not_erase_a_newer_pending_input() {
    let mut s = state();
    s.status = RuntimeStatus::Idle;
    let mut snapshot = idle_snapshot();
    snapshot.messages = vec![leveler_client_protocol::UiMessage {
        id: MessageId::new("pending-1"),
        role: leveler_client_protocol::UiRole::User,
        text: "增加管理员管理。".into(),
        ordinal: None,
        kind: Some(leveler_client_protocol::UiMessageKind::PendingInput),
        images: 0,
        image_refs: Vec::new(),
    }];
    let effects = reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snapshot }),
    );
    assert!(
        user_messages(&s).contains(&"增加管理员管理。".to_string()),
        "the snapshot paints the accepted input"
    );
    let query_id = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Send(ClientCommand::QuerySessionHistory {
                query_id: Some(query_id),
                ..
            }) => Some(query_id.clone()),
            _ => None,
        })
        .expect("opening an idle session asks for its history");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: Some(query_id),
            session_id: SessionId::new("s1"),
            entries: vec![leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 0,
                turn_start: true,
                event: RuntimeEvent::UserMessageAdded {
                    message: leveler_client_protocol::UiMessage {
                        id: MessageId::new("m0"),
                        role: leveler_client_protocol::UiRole::User,
                        text: "原来的任务".into(),
                        ordinal: Some(0),
                        kind: None,
                        images: 0,
                        image_refs: Vec::new(),
                    },
                },
            }],
            omitted_turns: 0,
        }),
    );
    assert!(
        user_messages(&s).contains(&"增加管理员管理。".to_string()),
        "a stale history answer must not erase the accepted input: {:?}",
        user_messages(&s)
    );
}

/// Esc stops the turn while keeping the accepted append: the runtime reserves
/// it, starts the next turn from it, and announces that turn's opening message
/// under the SAME identity. The client must paint one row that moves from the
/// pending area into the conversation — never a duplicate, never a vanishing
/// message.
#[test]
fn a_promoted_steer_moves_into_the_next_turn_under_one_identity() {
    let mut s = state();
    let id = MessageId::new("promoted-steer");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SteerUpdated {
            steer: leveler_client_protocol::UiPendingSteer {
                message_id: id.clone(),
                text: "有一个快速发版的 skill".into(),
                attachments: Vec::new(),
                revision: 1,
                edit_expires_ms: None,
                priority: false,
                promoted: true,
            },
        }),
    );
    let promoted = s
        .transcript
        .inputs()
        .find(|row| row.id == id)
        .expect("the carried row stays visible");
    assert!(promoted.promoted);
    assert_eq!(s.transcript.inputs().filter(|row| row.id == id).count(), 1);

    // The runtime starts the next turn from this row: it is that turn's
    // opening user message, announced with the same id.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserMessageAdded {
            message: leveler_client_protocol::UiMessage {
                id: id.clone(),
                role: leveler_client_protocol::UiRole::User,
                text: "有一个快速发版的 skill".into(),
                ordinal: None,
                kind: Some(leveler_client_protocol::UiMessageKind::PendingInput),
                images: 0,
                image_refs: Vec::new(),
            },
        }),
    );
    assert_eq!(
        s.transcript.inputs().filter(|row| row.id == id).count(),
        1,
        "the opening-message announcement must not add a second row"
    );

    // The seed append settles it: one conversation row, same identity, no
    // pending copy left behind.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::InputSettled {
            message_id: id.clone(),
            state: leveler_client_protocol::UiInputState::Delivered,
            reason: String::new(),
            ordinal: Some(4),
        }),
    );
    assert_eq!(
        s.transcript.input_state(&id),
        Some(&crate::transcript::InputDelivery::Delivered)
    );
    let conversation_rows = s
        .transcript
        .items()
        .iter()
        .filter(|item| matches!(item, TranscriptItem::UserInput(block) if block.id == id))
        .count();
    assert_eq!(conversation_rows, 1);
    assert_eq!(
        user_messages(&s)
            .iter()
            .filter(|text| text.as_str() == "有一个快速发版的 skill")
            .count(),
        1
    );
}

fn with_promoted_steer(terminal: RuntimeEvent) -> (AppState, leveler_client_protocol::UiMessage) {
    let mut s = state();
    type_and_tab(&mut s, "queued later");
    let message = leveler_client_protocol::UiMessage {
        id: MessageId::new("reserved"),
        role: leveler_client_protocol::UiRole::User,
        text: "promoted first".into(),
        ordinal: None,
        kind: Some(leveler_client_protocol::UiMessageKind::PendingInput),
        images: 0,
        image_refs: vec![],
    };
    for event in [
        RuntimeEvent::SteerUpdated {
            steer: leveler_client_protocol::UiPendingSteer {
                message_id: message.id.clone(),
                text: message.text.clone(),
                attachments: vec![],
                revision: 1,
                edit_expires_ms: None,
                priority: false,
                promoted: true,
            },
        },
        terminal,
    ] {
        let effects = reduce(&mut s, Action::Runtime(event));
        assert!(submits(&effects).is_empty(), "Tab raced the promoted turn");
        assert!(s.pending_inputs[0].is_queued());
    }
    (s, message)
}

#[test]
fn session_rebuild_keeps_the_promoted_turn_reserved() {
    let (mut s, mut message) = with_promoted_steer(RuntimeEvent::TurnInterrupted);
    let mut session = idle_snapshot();
    message.text = "newer snapshot".into();
    session.messages.push(message);
    let effects = reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session }),
    );
    assert!(submits(&effects).is_empty(), "snapshot released Tab");
    assert_eq!(s.transcript.journal_inputs()[0].text, "newer snapshot");
    assert!(s.transcript.journal_inputs()[0].promoted);
    assert!(s.pending_inputs[0].is_queued());
}

#[test]
fn a_different_pending_id_waits_for_settlement_without_inheriting_promotion() {
    let (mut s, mut message) = with_promoted_steer(RuntimeEvent::TurnInterrupted);
    let mut session = idle_snapshot();
    message.id = MessageId::new("different");
    session.messages.push(message.clone());
    let effects = reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session }),
    );
    assert!(submits(&effects).is_empty());
    assert!(!s.transcript.journal_inputs()[0].promoted);
    let effects = reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::InputSettled {
            message_id: message.id,
            state: leveler_client_protocol::UiInputState::Cancelled,
            reason: String::new(),
            ordinal: None,
        }),
    );
    assert!(matches!(submits(&effects).as_slice(),
        [ClientCommand::SubmitMessage { content, .. }] if content == "queued later"));
}

#[test]
fn a_reconnected_seed_can_arrive_before_the_steer_list() {
    let (mut s, mut message) = with_promoted_steer(RuntimeEvent::TurnInterrupted);
    let mut session = idle_snapshot();
    message.id = MessageId::new("missed-promotion");
    session.messages.push(message.clone());
    let id = message.id.clone();
    for event in [
        RuntimeEvent::SessionOpened { session },
        RuntimeEvent::UserMessageAdded { message },
        RuntimeEvent::InputSettled {
            message_id: id,
            state: leveler_client_protocol::UiInputState::Delivered,
            reason: String::new(),
            ordinal: Some(2),
        },
    ] {
        let effects = reduce(&mut s, Action::Runtime(event));
        assert!(submits(&effects).is_empty(), "Tab raced an opening seed");
    }
    assert!(s.is_busy());
    let effects = reduce(&mut s, Action::Runtime(RuntimeEvent::TurnAnswered));
    assert_eq!(submits(&effects).len(), 1);
}

#[test]
fn history_rebuild_keeps_the_promoted_turn_reserved() {
    let (mut s, _) = with_promoted_steer(RuntimeEvent::TurnInterrupted);
    let query_id = CommandId::generate();
    s.history_query = Some(query_id.clone());
    let effects = reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            session_id: SessionId::new("s1"),
            query_id: Some(query_id),
            entries: vec![leveler_client_protocol::UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 0,
                turn_start: false,
                event: RuntimeEvent::TurnInterrupted,
            }],
            omitted_turns: 0,
        }),
    );
    assert!(submits(&effects).is_empty(), "history released Tab");
    assert!(s.transcript.journal_inputs()[0].promoted);
    assert!(s.pending_inputs[0].is_queued());
}

/// A promoted steer reserves the next window before that window is visible
/// in a snapshot. The terminal ending the old window must not drain Tab.
#[test]
fn tab_waits_for_the_promoted_turn_to_finish() {
    use leveler_client_protocol::UiInputState;

    for (terminal, settlement) in [
        (RuntimeEvent::TurnCancelled, UiInputState::Delivered),
        (RuntimeEvent::TurnInterrupted, UiInputState::Delivered),
        (RuntimeEvent::TurnInterrupted, UiInputState::Cancelled),
    ] {
        let (mut s, message) = with_promoted_steer(terminal);
        let id = message.id.clone();
        let effects = reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::UserMessageAdded { message }),
        );
        assert!(submits(&effects).is_empty(), "Tab raced the promoted turn");
        assert!(s.pending_inputs[0].is_queued());
        let effects = reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::InputSettled {
                message_id: id,
                state: settlement,
                reason: String::new(),
                ordinal: Some(2),
            }),
        );
        let effects = match settlement {
            UiInputState::Delivered => {
                assert!(
                    submits(&effects).is_empty(),
                    "delivery is not turn completion"
                );
                assert!(s.is_busy());
                reduce(&mut s, Action::Runtime(RuntimeEvent::TurnAnswered))
            }
            UiInputState::Cancelled => effects,
        };
        assert!(matches!(submits(&effects).as_slice(),
            [ClientCommand::SubmitMessage { content, .. }] if content == "queued later"));
        assert!(submits(&reduce(&mut s, Action::Resize(100, 50))).is_empty());
    }
}
