//! A reopened session reads the way it ran: the TUI asks the runtime for the
//! session's durable history and rebuilds its transcript from it — tool rows
//! and how they ended, the turn terminals — instead of the snapshot's text.

use leveler_client_protocol::{
    AnswerEffect, ClientCommand, CommandId, MessageId, PermissionProfile, RuntimeEvent,
    RuntimeStatus, SessionId, ToolCallId, UiCommandStop, UiHistoryEntry, UiMessage, UiMessageKind,
    UiRole, UiSessionSnapshot,
};

use super::reduce;
use crate::action::{Action, Effect};
use crate::state::{AppState, Boot};
use crate::transcript::{ToolStatus, TranscriptItem, TurnEndStatus};

fn state() -> AppState {
    state_with_draft(None)
}
fn state_with_draft(draft_path: Option<std::path::PathBuf>) -> AppState {
    let mut s = AppState::new(
        crate::theme::Theme::no_color(),
        Boot {
            session_id: SessionId::new("s1"),
            user: "u".into(),
            version: "0.1.0".into(),
            show_welcome: false,
            draft_path,
            history_path: None,
            context_window: 200_000,
            locale: crate::i18n::Locale::Zh,
            untrusted_config: Vec::new(),
            model_notice: None,
            thinking: None,
        },
    );
    s.size = (120, 40);
    s.conv.rect = Some((0, 2, 120, 30));
    s
}

fn message(role: UiRole, text: &str) -> UiMessage {
    UiMessage {
        id: MessageId::new(format!("m-{text}")),
        role,
        text: text.into(),
        ordinal: None,
        kind: None,
        images: 0,
        image_refs: Vec::new(),
    }
}

fn snapshot(messages: Vec<UiMessage>) -> UiSessionSnapshot {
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
        messages,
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

fn open(s: &mut AppState, messages: Vec<UiMessage>) -> Vec<Effect> {
    reduce(
        s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(messages),
        }),
    )
}

#[test]
fn a_snapshot_only_image_prompt_uses_the_same_label_as_live() {
    for kind in [None, Some(UiMessageKind::DeliveredInput)] {
        let message = UiMessage {
            images: 1,
            kind,
            ..message(UiRole::User, "")
        };
        let mut live = state();
        reduce(
            &mut live,
            Action::Runtime(RuntimeEvent::UserMessageAdded {
                message: message.clone(),
            }),
        );

        let mut restored = state();
        open(&mut restored, vec![message]);
        assert_eq!(restored.transcript.items(), live.transcript.items());
    }
}

fn entry(ms: u64, start: bool, event: RuntimeEvent) -> UiHistoryEntry {
    UiHistoryEntry {
        at: None,
        turn_elapsed_ms: ms,
        turn_start: start,
        event,
    }
}

fn stopped_turn() -> Vec<UiHistoryEntry> {
    let answer = MessageId::new("a1");
    vec![
        entry(
            10,
            true,
            RuntimeEvent::UserMessageAdded {
                message: message(UiRole::User, "运行 soak"),
            },
        ),
        entry(
            1000,
            false,
            RuntimeEvent::ToolCallStarted {
                id: ToolCallId::new("c1"),
                name: "run_command".into(),
                arguments: r#"{"program":"./scripts/soak.sh"}"#.into(),
                parallel: false,
                model_step: None,
                answer_effect: None,
            },
        ),
        entry(
            4000,
            false,
            RuntimeEvent::ToolCallCompleted {
                id: ToolCallId::new("c1"),
                ok: false,
                preview: "tool error: command was cancelled".into(),
                duration_ms: 3000,
                applied_diff: None,
                exit_code: None,
                stop: Some(UiCommandStop::Confirmed),
            },
        ),
        entry(
            5000,
            false,
            RuntimeEvent::AssistantMessageStarted {
                message_id: answer.clone(),
            },
        ),
        entry(
            5000,
            false,
            RuntimeEvent::AssistantTextDelta {
                message_id: answer.clone(),
                delta: "停在第 3 个 tick。".into(),
            },
        ),
        entry(
            5000,
            false,
            RuntimeEvent::AssistantMessageCompleted { message_id: answer },
        ),
        entry(6000, false, RuntimeEvent::TurnAnswered),
    ]
}

fn history_query(effects: &[Effect]) -> Option<CommandId> {
    effects.iter().find_map(|e| match e {
        Effect::Send(ClientCommand::QuerySessionHistory {
            session_id,
            query_id,
        }) if session_id.as_str() == "s1" => query_id.clone(),
        _ => None,
    })
}

#[test]
fn reopening_a_session_with_a_conversation_asks_for_its_history() {
    let mut s = state();
    let effects = open(
        &mut s,
        vec![
            message(UiRole::User, "运行 soak"),
            message(UiRole::Assistant, "停在第 3 个 tick。"),
        ],
    );
    assert!(history_query(&effects).is_some(), "{effects:?}");

    let mut fresh = state();
    assert!(history_query(&open(&mut fresh, Vec::new())).is_none());
}

#[test]
fn the_history_replaces_the_text_only_view_with_what_ran() {
    let mut s = state();
    let effects = open(
        &mut s,
        vec![
            message(UiRole::User, "运行 soak"),
            message(UiRole::Assistant, "停在第 3 个 tick。"),
        ],
    );
    let query_id = history_query(&effects);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id,
            session_id: SessionId::new("s1"),
            entries: stopped_turn(),
            omitted_turns: 0,
        }),
    );

    let items = s.transcript.items();
    assert!(
        matches!(&items[0], TranscriptItem::User(text) if text == "运行 soak"),
        "{items:#?}"
    );
    let call = items
        .iter()
        .find_map(|i| match i {
            TranscriptItem::ToolGroup(g) => g.calls.first(),
            _ => None,
        })
        .expect("a tool row");
    assert_eq!(call.status, ToolStatus::Cancelled);
    assert_eq!(call.duration_ms, Some(3000));
    let end = items
        .iter()
        .find_map(|i| match i {
            TranscriptItem::TurnEnd(end) => Some(end),
            _ => None,
        })
        .expect("a turn end");
    assert_eq!(end.status, TurnEndStatus::Answered);
    assert_eq!(end.elapsed_secs, 6);
    assert_eq!(end.tool_calls, 1);
    // A replay is history: the live session stays as the snapshot left it.
    assert_eq!(s.status, RuntimeStatus::Idle);
    assert!(s.notification.is_none(), "{:?}", s.notification);
}

#[test]
fn replayed_background_lifecycle_is_history_and_cannot_replace_live_activity() {
    let mut s = state();
    let effects = open(&mut s, vec![message(UiRole::User, "继续")]);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskStarted {
            task_id: "live-now".into(),
            program: "cargo".into(),
            args: vec!["test".into()],
            pid: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            omitted_turns: 0,
            entries: vec![
                leveler_client_protocol::UiHistoryEntry {
                    at: None,
                    turn_elapsed_ms: 0,
                    turn_start: true,
                    event: RuntimeEvent::BackgroundTaskStarted {
                        task_id: "old".into(),
                        program: "false".into(),
                        args: vec![],
                        pid: None,
                    },
                },
                leveler_client_protocol::UiHistoryEntry {
                    at: None,
                    turn_elapsed_ms: 10,
                    turn_start: false,
                    event: RuntimeEvent::BackgroundTaskExited {
                        task_id: "old".into(),
                        exit_code: Some(1),
                        duration_ms: 10,
                        ok: false,
                        stopped: false,
                        output: String::new(),
                    },
                },
            ],
        }),
    );

    assert!(s.background_task_labels.contains_key("live-now"));
    assert!(!s.background_task_labels.contains_key("old"));
    assert!(
        s.transcript
            .items()
            .iter()
            .any(|item| matches!(item, TranscriptItem::Note(note) if note.contains("后台任务")))
    );
}

/// A reopened session must not resurrect the runtime's wait/poll rows. They
/// are hidden by the same taxonomy the live view uses: durable history keeps
/// the wait calls, the conversation does not show them — nor does it lose the
/// background task entry they manage.
#[test]
fn a_replayed_session_hides_background_wait_polls() {
    let events = vec![
        RuntimeEvent::UserMessageAdded {
            message: message(UiRole::User, "重跑 make up"),
        },
        RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("bg"),
            name: "run_command".into(),
            arguments: r#"{"program":"make","args":["up"],"background":true}"#.into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        },
        RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("bg"),
            ok: true,
            preview: "background task started\ntask_id: t-1\nstatus: running".into(),
            duration_ms: 12,
            applied_diff: None,
            exit_code: Some(0),
            stop: None,
        },
        RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("w1"),
            name: "wait_task".into(),
            arguments: r#"{"task_id":"t-1","timeout_seconds":120}"#.into(),
            parallel: false,
            model_step: None,
            answer_effect: Some(AnswerEffect::Bookkeeping),
        },
        RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("w1"),
            ok: true,
            preview: "task_id: t-1\nstatus: running".into(),
            duration_ms: 120_000,
            applied_diff: None,
            exit_code: None,
            stop: None,
        },
        RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("w2"),
            name: "get_task".into(),
            arguments: r#"{"task_id":"t-1"}"#.into(),
            parallel: false,
            model_step: None,
            answer_effect: Some(AnswerEffect::Bookkeeping),
        },
        RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("w2"),
            ok: true,
            preview: "task_id: t-1\nstatus: running".into(),
            duration_ms: 5,
            applied_diff: None,
            exit_code: None,
            stop: None,
        },
        RuntimeEvent::TurnAnswered,
    ];

    let mut live = state();
    open(&mut live, Vec::new());
    for event in events.clone() {
        reduce(&mut live, Action::Runtime(event));
    }

    let mut replayed = state();
    let effects = open(&mut replayed, vec![message(UiRole::User, "重跑 make up")]);
    let entries: Vec<UiHistoryEntry> = events
        .into_iter()
        .enumerate()
        .map(|(i, event)| entry(i as u64 * 100, i == 0, event))
        .collect();
    reduce(
        &mut replayed,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            entries,
            omitted_turns: 0,
        }),
    );

    let rows = |s: &AppState| -> Vec<String> {
        crate::conversation::build::build_conversation_lines(s, 100)
            .iter()
            .map(crate::selection::line_to_plain)
            .map(|l| l.trim_end().to_string())
            .collect()
    };
    for (name, s) in [("live", &mut live), ("replayed", &mut replayed)] {
        open_process_receipts(s);
        let lines = rows(s);
        assert!(
            lines
                .iter()
                .any(|l| l.contains("make up") && l.contains("后台运行")),
            "{name} keeps the background start entry: {lines:#?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains("等待后台任务")),
            "{name} shows no wait/poll rows: {lines:#?}"
        );
        // Hidden is presentation only: the durable transcript still has all
        // three calls, so nothing was dropped from persistence/replay.
        assert_eq!(s.transcript.tool_calls().len(), 3, "{name}");
    }
}

#[test]
fn a_wait_task_outcome_survives_history_replay() {
    use leveler_client_protocol::UiBackgroundTaskState;
    let mut s = state();
    let effects = open(&mut s, vec![message(UiRole::User, "等待任务")]);
    let query_id = history_query(&effects).expect("history query");
    let entries = vec![
        entry(
            10,
            true,
            RuntimeEvent::UserMessageAdded {
                message: message(UiRole::User, "等待任务"),
            },
        ),
        entry(
            20,
            false,
            RuntimeEvent::ToolCallStarted {
                id: ToolCallId::new("w1"),
                name: "wait_task".into(),
                arguments: r#"{"task_id":"bg-1"}"#.into(),
                parallel: false,
                model_step: None,
                answer_effect: None,
            },
        ),
        entry(
            30,
            false,
            RuntimeEvent::ToolTaskOutcome {
                id: ToolCallId::new("w1"),
                outcome: UiBackgroundTaskState::Cancelled,
            },
        ),
        entry(
            40,
            false,
            RuntimeEvent::ToolCallCompleted {
                id: ToolCallId::new("w1"),
                ok: true,
                preview: "status: killed\ntask_outcome: stopped".into(),
                duration_ms: 20,
                applied_diff: None,
                exit_code: None,
                stop: None,
            },
        ),
        entry(50, false, RuntimeEvent::TurnAnswered),
    ];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: Some(query_id),
            session_id: SessionId::new("s1"),
            entries,
            omitted_turns: 0,
        }),
    );
    let call = s
        .transcript
        .tool_calls()
        .into_iter()
        .find(|c| c.id.as_str() == "w1")
        .expect("replayed wait_task");
    assert_eq!(call.status, crate::transcript::ToolStatus::Cancelled);
}

#[test]
fn a_stale_or_foreign_history_answer_is_ignored() {
    let mut s = state();
    open(&mut s, vec![message(UiRole::User, "运行 soak")]);
    let before = format!("{:?}", s.transcript.items());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: Some(CommandId::new("someone-else")),
            session_id: SessionId::new("s1"),
            entries: stopped_turn(),
            omitted_turns: 0,
        }),
    );
    assert_eq!(format!("{:?}", s.transcript.items()), before);
}

#[test]
fn a_history_reply_from_before_an_empty_restore_cannot_reopen_the_old_turn() {
    let mut s = state();
    let effects = open(&mut s, vec![message(UiRole::User, "运行 soak")]);
    let obsolete = history_query(&effects).expect("original history query");
    let effects = open(&mut s, Vec::new());
    assert!(history_query(&effects).is_none());
    assert!(s.transcript.is_empty());
    let restored_session = s.session_id.clone();

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: Some(obsolete),
            session_id: restored_session,
            entries: stopped_turn(),
            omitted_turns: 0,
        }),
    );
    assert!(s.transcript.is_empty(), "{:?}", s.transcript.items());
}

#[test]
fn a_busy_session_keeps_its_live_view() {
    let mut s = state();
    let effects = open(&mut s, vec![message(UiRole::User, "运行 soak")]);
    let query_id = history_query(&effects);
    s.status = RuntimeStatus::Busy;
    let before = format!("{:?}", s.transcript.items());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id,
            session_id: SessionId::new("s1"),
            entries: stopped_turn(),
            omitted_turns: 0,
        }),
    );
    assert_eq!(format!("{:?}", s.transcript.items()), before);
}

#[test]
fn omitted_older_turns_are_said() {
    let mut s = state();
    let effects = open(&mut s, vec![message(UiRole::User, "运行 soak")]);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            entries: stopped_turn(),
            omitted_turns: 3,
        }),
    );
    assert!(
        matches!(&s.transcript.items()[0], TranscriptItem::Note(note) if note.contains('3')),
        "{:#?}",
        s.transcript.items()
    );
}

/// Every send is confirmed with a session snapshot, and a snapshot carries the
/// conversation text only. Adopting one must not erase the tool rows the live
/// session already showed: otherwise each new message wipes the record of
/// everything that ran before it.
#[test]
fn a_delivery_snapshot_keeps_the_tool_rows_already_on_screen() {
    let mut s = state();
    open(&mut s, vec![message(UiRole::User, "运行 soak")]);
    for event in [
        RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("c1"),
            name: "run_command".into(),
            arguments: r#"{"program":"./scripts/soak.sh"}"#.into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        },
        RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("c1"),
            ok: true,
            preview: "ok".into(),
            duration_ms: 3000,
            applied_diff: None,
            exit_code: Some(0),
            stop: None,
        },
    ] {
        reduce(&mut s, Action::Runtime(event));
    }
    assert!(tool_rows(&s) == 1, "{:#?}", s.transcript.items());

    s.status = RuntimeStatus::Idle;
    s.composer.replace("再跑一次".to_string());
    let effects = reduce(
        &mut s,
        Action::Key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Enter,
            crossterm::event::KeyModifiers::empty(),
        )),
    );
    let command_id = effects
        .iter()
        .find_map(|e| match e {
            Effect::Submit { command_id, .. } => Some(command_id.clone()),
            _ => None,
        })
        .expect("a submission");
    reduce(
        &mut s,
        Action::EffectCompleted(crate::action::EffectCompletion::SubmissionDelivered {
            command_id,
            snapshot: Some(Box::new(snapshot(vec![
                message(UiRole::User, "运行 soak"),
                message(UiRole::Assistant, "跑完了。"),
                message(UiRole::User, "再跑一次"),
            ]))),
        }),
    );
    assert_eq!(tool_rows(&s), 1, "{:#?}", s.transcript.items());
}

/// The conversation is rebuilt from the durable log on a reopen and after a
/// /compact pushes its snapshot. A compaction recorded in that log has to
/// survive the rebuild — it is the only thing left saying the detail above it
/// is no longer what the model holds.
#[test]
fn a_replayed_compaction_keeps_its_line() {
    let mut s = state();
    let effects = open(&mut s, vec![message(UiRole::User, "运行 soak")]);
    let mut entries = stopped_turn();
    entries.insert(
        1,
        entry(
            20,
            false,
            RuntimeEvent::ContextCompacted { from: 42, to: 1 },
        ),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            entries,
            omitted_turns: 0,
        }),
    );
    let notes: Vec<String> = s
        .transcript
        .items()
        .iter()
        .filter_map(|i| match i {
            TranscriptItem::Note(text) => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert!(
        notes.iter().any(|n| n.contains("42")),
        "a replayed compaction is still on screen: {notes:#?}"
    );
}

fn open_process_receipts(s: &mut AppState) {
    let groups: Vec<(usize, ToolCallId)> = s
        .transcript
        .items()
        .iter()
        .enumerate()
        .filter_map(|(i, item)| match item {
            TranscriptItem::ToolGroup(g) => g.calls.first().map(|c| (i, c.id.clone())),
            _ => None,
        })
        .collect();
    for (item, id) in groups {
        // Ensure OPEN: a live background run is already open by default, so a
        // blind toggle would close the very run this helper exists to reveal.
        let open = crate::conversation::build::process_run_open(s, item)
            .unwrap_or_else(|| s.conv.process_fold_expanded(&id));
        if !open {
            crate::conversation::interaction::toggle_fold(s, item);
        }
    }
}

fn tool_rows(s: &AppState) -> usize {
    s.transcript
        .items()
        .iter()
        .filter(|i| matches!(i, TranscriptItem::ToolGroup(_)))
        .count()
}

/// A tool run is how a burst READS, so it cannot be a shape that only live
/// rendering knows: reopening the session must give back the same transcript.
/// Both paths run the same events through the same reducer, and this is the
/// test that keeps it that way.
#[test]
fn a_tool_run_reads_the_same_live_and_replayed() {
    let narration = MessageId::new("a1");
    let events = vec![
        RuntimeEvent::UserMessageAdded {
            message: message(UiRole::User, "看看 app"),
        },
        read_started("c1", "crates/leveler-app/src/lib.rs"),
        read_done("c1"),
        read_started("c2", "crates/leveler-app/src/session.rs"),
        read_done("c2"),
        RuntimeEvent::AssistantMessageStarted {
            message_id: narration.clone(),
        },
        RuntimeEvent::AssistantTextDelta {
            message_id: narration.clone(),
            delta: "再看一个模块：".into(),
        },
        RuntimeEvent::AssistantMessageCompleted {
            message_id: narration,
        },
        read_started("c3", "crates/leveler-app/src/doctor.rs"),
        read_done("c3"),
        RuntimeEvent::TurnAnswered,
    ];

    // Live: the events arrive one by one as the turn runs.
    let mut live = state();
    open(&mut live, Vec::new());
    for event in events.clone() {
        reduce(&mut live, Action::Runtime(event));
    }

    // Replayed: the same events come back as the session's durable history.
    let mut replayed = state();
    let effects = open(
        &mut replayed,
        vec![
            message(UiRole::User, "看看 app"),
            message(UiRole::Assistant, "再看一个模块："),
        ],
    );
    let entries: Vec<UiHistoryEntry> = events
        .into_iter()
        .enumerate()
        .map(|(i, event)| entry(i as u64 * 100, i == 0, event))
        .collect();
    reduce(
        &mut replayed,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            entries,
            omitted_turns: 0,
        }),
    );

    // The turn terminal carries a wall-clock the two paths time differently;
    // everything above it is the presentation under test.
    let shape = |s: &AppState| -> Vec<String> {
        crate::conversation::build::build_conversation_lines(s, 100)
            .iter()
            .map(crate::selection::line_to_plain)
            .map(|l| l.trim_end().to_string())
            // The turn receipt is the terminal row: its wall clock and its
            // elapsed are timed by the two paths differently (live reads the
            // running clock, a replay reads the log). Everything above it is
            // the presentation under test.
            .filter(|l| !l.starts_with("* "))
            .collect()
    };
    let live_lines = shape(&live);
    let replayed_lines = shape(&replayed);
    assert!(
        live_lines.iter().any(|l| l.contains("● 读取 2 次")),
        "the two consecutive reads are one compact receipt: {live_lines:#?}"
    );
    assert!(
        live_lines.iter().any(|l| l.contains("● 读取 1 次")),
        "a lone read after narration retains its own folded receipt: {live_lines:#?}"
    );
    assert_eq!(
        replayed_lines, live_lines,
        "history must read exactly as it ran"
    );
    // Grouping is presentation: the turn still counts three tool calls.
    for s in [&live, &replayed] {
        assert_eq!(
            s.transcript.tool_calls().len(),
            3,
            "{:#?}",
            s.transcript.items()
        );
    }
}

/// The dogfood terminal sequence must read the same after a reopen:
/// `answer → update_plan → update_goal(complete) → turn end` has a committed
/// answer behind it, live and replayed. If the paths disagreed, resuming a
/// completed session would flip it back to "未提交最终回答".
#[test]
fn bookkeeping_after_the_answer_reads_the_same_live_and_replayed() {
    let bookkeeping = |id: &str, name: &str, arguments: &str| -> [RuntimeEvent; 2] {
        // The runtime states the classification; the owner decides it.
        let effect = if leveler_tools::acts_on_answer(name, arguments) {
            AnswerEffect::Work
        } else {
            AnswerEffect::Bookkeeping
        };
        [
            RuntimeEvent::ToolCallStarted {
                id: ToolCallId::new(id),
                name: name.into(),
                arguments: arguments.into(),
                parallel: false,
                model_step: Some(2),
                answer_effect: Some(effect),
            },
            RuntimeEvent::ToolCallCompleted {
                id: ToolCallId::new(id),
                ok: true,
                preview: "ok".into(),
                duration_ms: 4,
                applied_diff: None,
                exit_code: None,
                stop: None,
            },
        ]
    };
    let report = "调查完成，结论如下：两处都改好了。";
    let answer = MessageId::new("a1");
    let mut events = vec![
        RuntimeEvent::UserMessageAdded {
            message: message(UiRole::User, "修一下终态"),
        },
        RuntimeEvent::AssistantMessageStarted {
            message_id: answer.clone(),
        },
        RuntimeEvent::AssistantTextDelta {
            message_id: answer.clone(),
            delta: report.into(),
        },
        RuntimeEvent::AssistantMessageCompleted {
            message_id: answer.clone(),
        },
    ];
    events.extend(bookkeeping("p1", "update_plan", r#"{"plan":"done"}"#));
    events.extend(bookkeeping(
        "g1",
        "update_goal",
        r#"{"status":"complete","summary":"done"}"#,
    ));
    events.push(RuntimeEvent::TurnCompleted);

    let mut live = state();
    open(&mut live, Vec::new());
    for event in events.clone() {
        reduce(&mut live, Action::Runtime(event));
    }

    let mut replayed = state();
    let effects = open(
        &mut replayed,
        vec![
            message(UiRole::User, "修一下终态"),
            message(UiRole::Assistant, report),
        ],
    );
    let entries: Vec<UiHistoryEntry> = events
        .into_iter()
        .enumerate()
        .map(|(i, event)| entry(i as u64 * 100, i == 0, event))
        .collect();
    reduce(
        &mut replayed,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            entries,
            omitted_turns: 0,
        }),
    );

    for (label, s) in [("live", &live), ("replayed", &replayed)] {
        let end = s
            .transcript
            .items()
            .iter()
            .rev()
            .find_map(|item| match item {
                TranscriptItem::TurnEnd(end) => Some(end.status),
                _ => None,
            });
        assert_eq!(end, Some(TurnEndStatus::Completed), "{label}");
        assert_eq!(
            s.transcript
                .items()
                .iter()
                .filter(|item| matches!(
                    item,
                    TranscriptItem::Assistant(b)
                        if b.kind == crate::transcript::AssistantKind::Final
                ))
                .count(),
            1,
            "{label}: the report is the committed answer"
        );
    }
}

/// The real session `9a1230c9` shape: the model's first closeout was refused,
/// then accepted. Both attempts stay durable, but neither is a conversation
/// row: the goal's terminal is the user-facing fact. Live and replay must
/// agree on that.
#[test]
fn a_closeout_accepted_after_a_refusal_is_internal_in_live_and_replay() {
    let goal = |id: &str, ok: bool, preview: &str, summary: &str| -> [RuntimeEvent; 2] {
        [
            RuntimeEvent::ToolCallStarted {
                id: ToolCallId::new(id),
                name: "update_goal".into(),
                arguments: serde_json::json!({"status": "complete", "summary": summary})
                    .to_string(),
                parallel: false,
                model_step: Some(2),
                answer_effect: Some(AnswerEffect::Bookkeeping),
            },
            RuntimeEvent::ToolCallCompleted {
                id: ToolCallId::new(id),
                ok,
                preview: preview.into(),
                duration_ms: 4,
                applied_diff: None,
                exit_code: None,
                stop: None,
            },
        ]
    };
    let mut events = vec![RuntimeEvent::UserMessageAdded {
        message: message(UiRole::User, "在 README.md 末尾追加一行 Verified."),
    }];
    events.extend(goal(
        "g1",
        false,
        "[goal_refused:requirements_refused]\nruntime account",
        "测试运行完成",
    ));
    events.extend(goal(
        "g2",
        true,
        "Goal completed.",
        "README 追加 Verified.，测试实跑 2 个",
    ));
    events.push(RuntimeEvent::TurnCompleted);

    let mut live = state();
    open(&mut live, Vec::new());
    for event in events.clone() {
        reduce(&mut live, Action::Runtime(event));
    }

    let mut replayed = state();
    let effects = open(
        &mut replayed,
        vec![message(UiRole::User, "在 README.md 末尾追加一行 Verified.")],
    );
    let entries: Vec<UiHistoryEntry> = events
        .into_iter()
        .enumerate()
        .map(|(i, event)| entry(i as u64 * 100, i == 0, event))
        .collect();
    reduce(
        &mut replayed,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            entries,
            omitted_turns: 0,
        }),
    );

    for (label, s) in [("live", &live), ("replayed", &replayed)] {
        let lines: Vec<String> = crate::conversation::build::build_conversation_lines(s, 120)
            .iter()
            .map(crate::selection::line_to_plain)
            .collect();
        assert!(
            !lines.iter().any(|line| line.contains("目标未更新")
                || line.contains("目标收尾")
                || line.contains("完成：README 追加 Verified.")),
            "{label}: no goal control row may reach the conversation: {lines:#?}"
        );
    }
}

/// Browser parity: the per-call action label (`打开页面`, `读取页面`) is
/// presentation derived from the call's own arguments, so history must rebuild
/// it exactly as the live turn showed it. A real dogfood caught the live run
/// printing `├─ · 7.8s · 4 行`; this keeps the fix on both paths.
#[test]
fn a_browser_run_reads_the_same_live_and_replayed() {
    let events = vec![
        RuntimeEvent::UserMessageAdded {
            message: message(UiRole::User, "确认真实页面"),
        },
        RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("b1"),
            name: "browser_tab".into(),
            arguments: r#"{"action":"navigate","url":"http://localhost:3000"}"#.into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        },
        RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("b1"),
            ok: true,
            preview: "navigated: true\n".into(),
            duration_ms: 7800,
            applied_diff: None,
            exit_code: None,
            stop: None,
        },
        RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("b2"),
            name: "browser_tab".into(),
            arguments: r#"{"action":"snapshot"}"#.into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        },
        RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("b2"),
            ok: true,
            preview: "heading: Hello\nbutton: Submit\n".into(),
            duration_ms: 40,
            applied_diff: None,
            exit_code: None,
            stop: None,
        },
        RuntimeEvent::TurnAnswered,
    ];

    let mut live = state();
    open(&mut live, Vec::new());
    for event in events.clone() {
        reduce(&mut live, Action::Runtime(event));
    }

    let mut replayed = state();
    let effects = open(&mut replayed, vec![message(UiRole::User, "确认真实页面")]);
    let entries: Vec<UiHistoryEntry> = events
        .into_iter()
        .enumerate()
        .map(|(i, event)| entry(i as u64 * 100, i == 0, event))
        .collect();
    reduce(
        &mut replayed,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            entries,
            omitted_turns: 0,
        }),
    );

    let shape = |s: &AppState| -> Vec<String> {
        crate::conversation::build::build_conversation_lines(s, 100)
            .iter()
            .map(crate::selection::line_to_plain)
            .map(|l| l.trim_end().to_string())
            .filter(|l| !l.starts_with("\u{2500}\u{2500}"))
            .collect()
    };
    let live_lines = shape(&live);
    let replayed_lines = shape(&replayed);
    assert_eq!(
        replayed_lines, live_lines,
        "the default folded history matches live state"
    );
    for s in [&mut live, &mut replayed] {
        let target = crate::conversation::build::keyboard_expand_target(s).unwrap();
        crate::conversation::interaction::toggle_fold(s, target);
    }
    let live_lines = shape(&live);
    let replayed_lines = shape(&replayed);
    assert!(
        live_lines
            .iter()
            .any(|l| l.contains("打开页面") && l.contains("http://localhost:3000")),
        "the navigate child names its action and target: {live_lines:#?}"
    );
    assert!(
        live_lines.iter().any(|l| l.contains("读取页面")),
        "the snapshot child names its action: {live_lines:#?}"
    );
    for l in &live_lines {
        let t = l.trim_start();
        let is_run_child = t.starts_with("\u{251c}\u{2500}") || t.starts_with("\u{2514}\u{2500}");
        assert!(
            !is_run_child || t.contains("打开页面") || t.contains("读取页面"),
            "a browser child is never bare metadata: {l:?}"
        );
    }
    assert_eq!(
        replayed_lines, live_lines,
        "history must read exactly as it ran"
    );
}

fn read_started(id: &str, path: &str) -> RuntimeEvent {
    RuntimeEvent::ToolCallStarted {
        id: ToolCallId::new(id),
        name: "read".into(),
        arguments: serde_json::json!({ "path": path }).to_string(),
        parallel: false,
        model_step: None,
        answer_effect: None,
    }
}

fn read_done(id: &str) -> RuntimeEvent {
    RuntimeEvent::ToolCallCompleted {
        id: ToolCallId::new(id),
        ok: true,
        preview: "fn main() {}\n".into(),
        duration_ms: 12,
        applied_diff: None,
        exit_code: None,
        stop: None,
    }
}

/// The same parity the runs have, for a MIXED stretch: a group whose header
/// was dropped must be dropped on both paths, or reopening a session would
/// rewrite what the user saw while it ran.
#[test]
fn a_mixed_group_reads_the_same_live_and_replayed() {
    let narration = MessageId::new("a1");
    let events = vec![
        RuntimeEvent::UserMessageAdded {
            message: message(UiRole::User, "看看状态问题"),
        },
        RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("c1"),
            name: "grep".into(),
            arguments: r#"{"pattern":"TaskStatus"}"#.into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        },
        RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("c1"),
            ok: true,
            preview: "src/app.rs:320\n".into(),
            duration_ms: 9,
            applied_diff: None,
            exit_code: None,
            stop: None,
        },
        read_started("c2", "src/app.rs"),
        read_done("c2"),
        RuntimeEvent::AssistantMessageStarted {
            message_id: narration.clone(),
        },
        RuntimeEvent::AssistantTextDelta {
            message_id: narration.clone(),
            delta: "找到了。".into(),
        },
        RuntimeEvent::AssistantMessageCompleted {
            message_id: narration,
        },
        RuntimeEvent::TurnAnswered,
    ];

    let mut live = state();
    open(&mut live, Vec::new());
    for event in events.clone() {
        reduce(&mut live, Action::Runtime(event));
    }

    let mut replayed = state();
    let effects = open(
        &mut replayed,
        vec![
            message(UiRole::User, "看看状态问题"),
            message(UiRole::Assistant, "找到了。"),
        ],
    );
    let entries: Vec<UiHistoryEntry> = events
        .into_iter()
        .enumerate()
        .map(|(i, event)| entry(i as u64 * 100, i == 0, event))
        .collect();
    reduce(
        &mut replayed,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            entries,
            omitted_turns: 0,
        }),
    );

    let shape = |s: &AppState| -> Vec<String> {
        crate::conversation::build::build_conversation_lines(s, 100)
            .iter()
            .map(crate::selection::line_to_plain)
            .map(|l| l.trim_end().to_string())
            .filter(|l| !l.starts_with("\u{2500}\u{2500}"))
            .collect()
    };
    let live_lines = shape(&live);
    assert!(
        live_lines
            .iter()
            .any(|l| l.contains("● 读取 1 次") && l.contains("搜索 1 次")),
        "a read and a search are one compact receipt: {live_lines:#?}"
    );
    assert_eq!(
        shape(&replayed),
        live_lines,
        "history must read exactly as it ran"
    );
    for s in [&live, &replayed] {
        assert_eq!(s.transcript.tool_calls().len(), 2);
    }
}

/// A command that streamed output while it ran settles into ONE compact row,
/// live and replayed alike: the live tail was process, not history, and the
/// same logical call never comes back as two blocks.
#[test]
fn a_settled_command_reads_as_one_row_live_and_replayed() {
    let events = vec![
        RuntimeEvent::UserMessageAdded {
            message: message(UiRole::User, "跑测试"),
        },
        RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("t1"),
            name: "run_command".into(),
            arguments: r#"{"program":"cargo","args":["test","-p","leveler-update"]}"#.into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        },
        RuntimeEvent::ToolCallOutput {
            id: ToolCallId::new("t1"),
            stream: "stdout".into(),
            chunk: "running 27 tests\ntest select_latest_stable ... ok\n".into(),
        },
        RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("t1"),
            ok: true,
            preview: "exit: 0\n--- stdout ---\nrunning 27 tests\ntest select_latest_stable ... ok"
                .into(),
            duration_ms: 14_200,
            applied_diff: None,
            exit_code: Some(0),
            stop: None,
        },
        RuntimeEvent::TurnAnswered,
    ];
    let mut live = state();
    open(&mut live, Vec::new());
    for event in events.clone() {
        reduce(&mut live, Action::Runtime(event));
    }
    let mut replayed = state();
    let effects = open(&mut replayed, vec![message(UiRole::User, "跑测试")]);
    reduce(
        &mut replayed,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            entries: events
                .into_iter()
                .enumerate()
                .map(|(i, event)| entry(i as u64 * 100, i == 0, event))
                .collect(),
            omitted_turns: 0,
        }),
    );
    let shape = |s: &AppState| -> Vec<String> {
        crate::conversation::build::build_conversation_lines(s, 100)
            .iter()
            .map(crate::selection::line_to_plain)
            .map(|l| l.trim_end().to_string())
            .filter(|l| !l.starts_with("\u{2500}\u{2500}"))
            .collect()
    };
    open_process_receipts(&mut live);
    open_process_receipts(&mut replayed);
    let live_lines = shape(&live);
    let rows: Vec<&String> = live_lines
        .iter()
        .filter(|l| l.contains("$ cargo test"))
        .collect();
    assert_eq!(rows.len(), 1, "{live_lines:#?}");
    assert!(
        rows[0].contains("● $ cargo test -p leveler-update · 14.2s"),
        "{live_lines:#?}"
    );
    assert!(
        !live_lines.iter().any(|l| l.contains("running 27 tests")),
        "{live_lines:#?}"
    );
    assert_eq!(
        shape(&replayed),
        live_lines,
        "history must read exactly as it ran"
    );
}

#[test]
fn resumed_history_preserves_full_code_visibility_matrix() {
    for case in crate::code_block::visibility_fixtures::cases() {
        let mut s = state();
        let effects = open(
            &mut s,
            vec![
                message(UiRole::User, "OTHER-MESSAGE-BEFORE"),
                message(UiRole::Assistant, &case.markdown),
                message(UiRole::User, "OTHER-MESSAGE-AFTER"),
            ],
        );
        // First verify the reopened text-only snapshot, then the authoritative
        // history replacement uses exactly the same visible paging contract.
        crate::code_block::visibility_fixtures::assert_paging(&mut s, case.name);
        let answer = MessageId::new("code-answer");
        let history = vec![
            entry(
                0,
                true,
                RuntimeEvent::UserMessageAdded {
                    message: message(UiRole::User, "OTHER-MESSAGE-BEFORE"),
                },
            ),
            entry(
                1,
                false,
                RuntimeEvent::AssistantMessageStarted {
                    message_id: answer.clone(),
                },
            ),
            entry(
                2,
                false,
                RuntimeEvent::AssistantTextDelta {
                    message_id: answer.clone(),
                    delta: case.markdown.clone(),
                },
            ),
            entry(
                3,
                false,
                RuntimeEvent::AssistantMessageCompleted { message_id: answer },
            ),
            entry(4, false, RuntimeEvent::TurnCompleted),
            entry(
                5,
                true,
                RuntimeEvent::UserMessageAdded {
                    message: message(UiRole::User, "OTHER-MESSAGE-AFTER"),
                },
            ),
        ];
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
                query_id: history_query(&effects),
                session_id: SessionId::new("s1"),
                entries: history,
                omitted_turns: 0,
            }),
        );
        assert!(
            s.transcript.items().iter().any(|item| matches!(item,
            TranscriptItem::Assistant(block) if block.text == case.markdown)),
            "{} replay must preserve the original Markdown",
            case.name
        );
        crate::code_block::visibility_fixtures::assert_paging(&mut s, case.name);
        let projected: String = s
            .conversation_lines(44)
            .iter()
            .map(crate::selection::line_to_plain)
            .collect();
        assert!(projected.contains("OTHER-MESSAGE-BEFORE"));
        assert!(projected.contains("OTHER-MESSAGE-AFTER"));
    }
}

fn conversation_rows(s: &AppState) -> Vec<String> {
    crate::conversation::build::build_conversation_lines(s, 120)
        .iter()
        .map(crate::selection::line_to_plain)
        .map(|line| line.trim_end().to_string())
        .collect()
}

/// The shell row records that a process was detached. Once that process
/// exits, the same row has to say how it ended. `↗ 后台运行` is only true
/// while it is still running.
#[test]
fn a_background_command_row_settles_when_the_process_exits() {
    let cases = [
        ("ok", true, false, Some(0), "●", "25.0s"),
        ("failed", false, false, Some(1), "●", "exit 1"),
        ("stopped", false, true, Some(143), "●", "已停止"),
    ];
    for (name, ok, stopped, exit_code, glyph, fact) in cases {
        let mut live = state();
        for event in background_sleep_events(name) {
            reduce(&mut live, Action::Runtime(event));
        }
        open_process_receipts(&mut live);
        let running = conversation_rows(&live);
        let row = running
            .iter()
            .find(|line| line.contains("sleep 25"))
            .unwrap_or_else(|| panic!("{name} start row missing: {running:#?}"));
        assert!(
            row.contains("后台运行") && row.contains('\u{2197}'),
            "{name} should still be running: {row}"
        );

        reduce(
            &mut live,
            Action::Runtime(RuntimeEvent::BackgroundTaskExited {
                task_id: format!("t-{name}"),
                exit_code,
                duration_ms: 25_000,
                ok,
                stopped,
                output: String::new(),
            }),
        );
        // A settled run collapses back to its receipt by default; the reader
        // opens it to read how it ended. That is the same drawer the user has
        // after a finished command.
        open_process_receipts(&mut live);
        let settled = conversation_rows(&live);
        let row = settled
            .iter()
            .find(|line| line.contains("sleep 25"))
            .unwrap_or_else(|| panic!("{name} settled row missing: {settled:#?}"));
        assert!(
            !row.contains("后台运行") && !row.contains('\u{2197}'),
            "{name} still looks running: {row}"
        );
        assert!(row.contains(glyph), "{name} glyph: {row}");
        assert!(row.contains(fact), "{name} fact: {row}");
    }

    let mut replayed = state();
    let effects = open(&mut replayed, vec![message(UiRole::User, "后台睡一下")]);
    let mut entries: Vec<_> = background_sleep_events("ok")
        .into_iter()
        .enumerate()
        .map(|(i, event)| entry(i as u64 * 100, i == 0, event))
        .collect();
    entries.push(entry(
        9_000,
        false,
        RuntimeEvent::BackgroundTaskExited {
            task_id: "t-ok".into(),
            exit_code: Some(0),
            duration_ms: 25_000,
            ok: true,
            stopped: false,
            output: String::new(),
        },
    ));
    reduce(
        &mut replayed,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            entries,
            omitted_turns: 0,
        }),
    );
    open_process_receipts(&mut replayed);
    let row = conversation_rows(&replayed)
        .into_iter()
        .find(|line| line.contains("sleep 25"))
        .expect("replayed row");
    assert!(
        !row.contains("后台运行") && row.contains("● ") && row.contains("25.0s"),
        "replay keeps the running mark: {row}"
    );
}

/// A task whose owning runtime died has no terminal event to replay. The
/// snapshot's Lost record is the only fact that can settle its starter row;
/// without it the row keeps its last live wording forever.
#[test]
fn a_replayed_task_whose_owner_died_never_reads_as_running() {
    let mut s = state();
    let mut session = snapshot(vec![message(UiRole::User, "后台睡一下")]);
    session.background_tasks = vec![leveler_client_protocol::UiBackgroundTaskRecord {
        task_id: "t-lost".into(),
        call_id: Some("c-lost".into()),
        program: "sleep".into(),
        args: vec!["25".into()],
        lifetime: Some("goal".into()),
        state: leveler_client_protocol::UiBackgroundTaskState::Lost,
        exit_code: None,
        output: String::new(),
        output_truncated: false,
        duration_ms: Some(25_000),
    }];
    let effects = reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session }),
    );
    let entries: Vec<_> = background_sleep_events("lost")
        .into_iter()
        .enumerate()
        .map(|(i, event)| entry(i as u64 * 100, i == 0, event))
        .collect();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            entries,
            omitted_turns: 0,
        }),
    );
    open_process_receipts(&mut s);
    let row = conversation_rows(&s)
        .into_iter()
        .find(|line| line.contains("sleep 25"))
        .expect("replayed row");
    assert!(
        !row.contains("后台运行") && !row.contains('\u{2197}'),
        "a lost task's row still reads as running: {row}"
    );
    assert!(
        row.contains("状态未知"),
        "a lost task's row must say the outcome is unknown: {row}"
    );
}

/// The live unknown event is the same honesty boundary as a Lost record: the
/// process's state cannot be proven, so the starter row may not keep saying it
/// is running.
#[test]
fn a_background_task_with_no_provable_outcome_settles_its_command_row() {
    let mut s = state();
    for event in background_sleep_events("unknown") {
        reduce(&mut s, Action::Runtime(event));
    }
    open_process_receipts(&mut s);
    assert!(
        conversation_rows(&s)
            .iter()
            .any(|line| line.contains("sleep 25") && line.contains("后台运行")),
        "the task starts out running"
    );

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskUnknown {
            task_id: "t-unknown".into(),
            duration_ms: 5_000,
            output: String::new(),
        }),
    );
    open_process_receipts(&mut s);
    let row = conversation_rows(&s)
        .into_iter()
        .find(|line| line.contains("sleep 25"))
        .expect("row");
    assert!(
        !row.contains("后台运行") && !row.contains('\u{2197}'),
        "an unknown outcome still reads as running: {row}"
    );
    assert!(
        row.contains("状态未知"),
        "an unknown outcome must be named as unknown: {row}"
    );
}

fn background_sleep_events(name: &str) -> Vec<RuntimeEvent> {
    let task_id = format!("t-{name}");
    vec![
        RuntimeEvent::UserMessageAdded {
            message: message(UiRole::User, "后台睡一下"),
        },
        RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new(format!("c-{name}")),
            name: "run_command".into(),
            arguments: r#"{"program":"sleep","args":["25"],"background":true}"#.into(),
            parallel: false,
            model_step: Some(1),
            answer_effect: None,
        },
        RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new(format!("c-{name}")),
            ok: true,
            preview: format!(
                "background task started\ntask_id: {task_id}\nprogram: sleep\nstatus: running\n"
            ),
            duration_ms: 40,
            applied_diff: None,
            exit_code: Some(0),
            stop: None,
        },
        RuntimeEvent::BackgroundTaskStarted {
            task_id,
            program: "sleep".into(),
            args: vec!["25".into()],
            pid: Some(9),
        },
        RuntimeEvent::TurnAnswered,
    ]
}

#[test]
fn background_completion_updates_the_starter_without_a_duplicate_transcript_notice() {
    let mut s = state();
    for event in background_sleep_events("receipt") {
        reduce(&mut s, Action::Runtime(event));
    }
    let exit = RuntimeEvent::BackgroundTaskExited {
        task_id: "t-receipt".into(),
        exit_code: Some(0),
        duration_ms: 25_000,
        ok: true,
        stopped: false,
        output: "finished".into(),
    };
    reduce(&mut s, Action::Runtime(exit.clone()));
    reduce(&mut s, Action::Runtime(exit));
    open_process_receipts(&mut s);
    let rows = conversation_rows(&s);
    assert!(
        rows.iter()
            .any(|r| r.contains("sleep 25") && r.contains("25.0s")),
        "{rows:#?}"
    );
    assert!(
        !rows.iter().any(|r| r.contains("后台任务已完成")),
        "the starter already owns the outcome: {rows:#?}"
    );
    assert!(
        s.notification.is_none(),
        "lifecycle is not an input-area notice: the starter row and the strip state it"
    );

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskExited {
            task_id: "unseen".into(),
            exit_code: Some(2),
            duration_ms: 10,
            ok: false,
            stopped: false,
            output: String::new(),
        }),
    );
    assert!(
        conversation_rows(&s)
            .iter()
            .any(|r| r.contains("后台任务失败")),
        "an outcome with no starter must remain visible"
    );
}

/// A replayed session must describe a goal declaration the same way the live
/// turn did, and must not call it a delegation. The label comes from the tool
/// identity plus the runtime's own refusal tag, never from the prose of a
/// recorded message — a record that lacks the tag degrades to the generic
/// "commit failed" instead of being guessed into a scope refusal.
#[test]
fn a_replayed_goal_declaration_reads_the_same_as_the_live_one() {
    let events = vec![
        RuntimeEvent::UserMessageAdded {
            message: message(UiRole::User, "实现 Phase 3C 内容社区"),
        },
        RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("c1"),
            name: "commit_task".into(),
            arguments: r#"{"objective":"Phase 3C 内容社区","acceptance":["文章发布可访问"]}"#
                .into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        },
        RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("c1"),
            ok: false,
            preview: "commit_task refused [acceptance_missing_deliverables]: 1 of 2 \
                      explicit user deliverables have no covering `acceptance` check."
                .into(),
            duration_ms: 200,
            applied_diff: None,
            exit_code: None,
            stop: None,
        },
    ];

    let mut live = state();
    open(&mut live, Vec::new());
    for event in events.clone() {
        reduce(&mut live, Action::Runtime(event));
    }

    let mut replayed = state();
    let effects = open(
        &mut replayed,
        vec![message(UiRole::User, "实现 Phase 3C 内容社区")],
    );
    let entries: Vec<UiHistoryEntry> = events
        .into_iter()
        .enumerate()
        .map(|(i, event)| entry(i as u64 * 100, i == 0, event))
        .collect();
    reduce(
        &mut replayed,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            entries,
            omitted_turns: 0,
        }),
    );

    let rows = |s: &AppState| conversation_rows(s);
    let live_rows = rows(&live);
    assert_eq!(
        live_rows,
        rows(&replayed),
        "a restored session must not describe the same fact differently"
    );
    assert!(
        live_rows.iter().any(|row| row.contains("目标未提交")),
        "{live_rows:#?}"
    );
    assert!(
        !live_rows.iter().any(|row| row.contains("委托")),
        "committing a goal is never delegation: {live_rows:#?}"
    );
}

/// A refused closeout carries its gate in the result preview, but the preview
/// is model-facing control data. A restored session must not turn it into a
/// conversation row that the live turn never showed.
#[test]
fn a_replayed_closeout_refusal_stays_internal() {
    let events = vec![
        RuntimeEvent::UserMessageAdded {
            message: message(UiRole::User, "把 DevOrder 全套服务起来并跑完回归"),
        },
        RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("g1"),
            name: "update_goal".into(),
            arguments: r#"{"status":"complete","summary":"全部完成"}"#.into(),
            parallel: false,
            model_step: Some(9),
            answer_effect: None,
        },
        RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("g1"),
            ok: false,
            preview: "[goal_refused:requirements_refused]\nupdate_goal(complete) was refused: \
                      the user's stated scope is not fully accounted for.\n- `b.txt` is named in \
                      the user's request, but your completion did not account for it"
                .into(),
            duration_ms: 40,
            applied_diff: None,
            exit_code: None,
            stop: None,
        },
    ];

    let mut live = state();
    open(&mut live, Vec::new());
    for event in events.clone() {
        reduce(&mut live, Action::Runtime(event));
    }

    let mut replayed = state();
    let effects = open(
        &mut replayed,
        vec![message(UiRole::User, "把 DevOrder 全套服务起来并跑完回归")],
    );
    let entries: Vec<UiHistoryEntry> = events
        .into_iter()
        .enumerate()
        .map(|(i, event)| entry(i as u64 * 100, i == 0, event))
        .collect();
    reduce(
        &mut replayed,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            entries,
            omitted_turns: 0,
        }),
    );

    let live_rows = conversation_rows(&live);
    assert_eq!(
        live_rows,
        conversation_rows(&replayed),
        "a restored session must not describe the same refusal differently"
    );
    assert!(
        !live_rows.iter().any(|row| row.contains("目标未更新")
            || row.contains("用户要求的条件尚未全部满足")
            || row.contains("not fully accounted for")
            || row.contains("[goal_refused:")),
        "goal control and its model-facing prose stay out of the conversation: {live_rows:#?}"
    );
}

/// A call whose turn ended without any terminal fact — the runtime died and
/// the user acknowledged the crash window, so nothing was replayed — is
/// history with an unknown outcome. It must stay unknown on replay: neither
/// a success nor a failure was observed, and the summary must not count it
/// as one.
#[test]
fn a_replayed_call_without_a_terminal_fact_stays_unknown() {
    let mut s = state();
    let effects = open(&mut s, vec![message(UiRole::User, "运行 probe")]);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            entries: vec![
                entry(
                    0,
                    true,
                    RuntimeEvent::UserMessageAdded {
                        message: message(UiRole::User, "运行 probe"),
                    },
                ),
                entry(
                    10,
                    false,
                    RuntimeEvent::ToolCallStarted {
                        id: ToolCallId::new("c1"),
                        name: "run_command".into(),
                        arguments: "{\"command\":\"touch ran.txt\"}".into(),
                        parallel: false,
                        model_step: None,
                        answer_effect: None,
                    },
                ),
            ],
            omitted_turns: 0,
        }),
    );

    let items = s.transcript.items();
    let call = items
        .iter()
        .find_map(|i| match i {
            TranscriptItem::ToolGroup(g) => g.calls.first(),
            _ => None,
        })
        .expect("the interrupted call is history, not dropped");
    assert_eq!(call.status, ToolStatus::Unknown);
    let rows = conversation_rows(&s);
    assert!(
        !rows.iter().any(|row| row.contains("个失败")),
        "an unobserved outcome is not a failure: {rows:#?}"
    );
}

/// The runtime's plan operation and stored step count ride the event, so a
/// reopened session labels each declaration the way it ran: the first one
/// created the plan, the second replaced it. Replay must not infer this from
/// transcript order, and must not duplicate plan rows.
#[test]
fn plan_operation_and_step_count_survive_a_reopen() {
    use leveler_client_protocol::{PlanStepStatus, UiPlan, UiPlanStep};

    let plan = |count: usize| UiPlan {
        steps: (0..count)
            .map(|index| UiPlanStep {
                index,
                description: format!("step {index}"),
                status: PlanStepStatus::Pending,
            })
            .collect(),
        state: Default::default(),
    };
    let declare = |id: &str, count: usize, created: bool| -> [RuntimeEvent; 2] {
        [
            RuntimeEvent::ToolCallStarted {
                id: ToolCallId::new(id),
                name: "update_plan".into(),
                arguments: "{}".into(),
                parallel: false,
                model_step: Some(1),
                answer_effect: Some(AnswerEffect::Bookkeeping),
            },
            RuntimeEvent::PlanUpdated {
                plan: plan(count),
                created,
                call_id: Some(id.to_string()),
            },
        ]
    };
    let events = vec![
        RuntimeEvent::UserMessageAdded {
            message: message(UiRole::User, "做三件事"),
        },
        declare("p1", 3, true)[0].clone(),
        declare("p1", 3, true)[1].clone(),
        declare("p2", 2, false)[0].clone(),
        declare("p2", 2, false)[1].clone(),
    ];

    let mut live = state();
    open(&mut live, Vec::new());
    for event in events.clone() {
        reduce(&mut live, Action::Runtime(event));
    }

    let mut replayed = state();
    let effects = open(&mut replayed, vec![message(UiRole::User, "做三件事")]);
    let entries: Vec<UiHistoryEntry> = events
        .into_iter()
        .enumerate()
        .map(|(i, event)| entry(i as u64 * 100, i == 0, event))
        .collect();
    reduce(
        &mut replayed,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            entries,
            omitted_turns: 0,
        }),
    );

    for (label, s) in [("live", &live), ("replayed", &replayed)] {
        let plans: Vec<_> = s
            .transcript
            .tool_calls()
            .into_iter()
            .filter(|call| call.name == "update_plan")
            .collect();
        assert_eq!(plans.len(), 2, "{label}: one row per declaration");
        assert_eq!(plans[0].plan_created, Some(true), "{label}");
        assert_eq!(plans[0].plan_steps, Some(3), "{label}");
        assert_eq!(plans[1].plan_created, Some(false), "{label}");
        assert_eq!(plans[1].plan_steps, Some(2), "{label}");
    }
}

/// Events recorded before the operation fact existed carry no `call_id`.
/// Replay must attach nothing and keep the historical label instead of
/// inventing a creation or an update.
#[test]
fn a_legacy_plan_event_does_not_invent_an_operation() {
    let mut s = state();
    let effects = open(&mut s, vec![message(UiRole::User, "旧会话")]);
    let entries = vec![
        entry(
            0,
            true,
            RuntimeEvent::UserMessageAdded {
                message: message(UiRole::User, "旧会话"),
            },
        ),
        entry(
            10,
            false,
            RuntimeEvent::ToolCallStarted {
                id: ToolCallId::new("p1"),
                name: "update_plan".into(),
                arguments: "{}".into(),
                parallel: false,
                model_step: None,
                answer_effect: None,
            },
        ),
        entry(
            10,
            false,
            RuntimeEvent::PlanUpdated {
                plan: leveler_client_protocol::UiPlan {
                    steps: vec![leveler_client_protocol::UiPlanStep {
                        index: 0,
                        description: "old step".into(),
                        status: leveler_client_protocol::PlanStepStatus::Pending,
                    }],
                    state: Default::default(),
                },
                created: false,
                call_id: None,
            },
        ),
    ];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            entries,
            omitted_turns: 0,
        }),
    );

    let call = s
        .transcript
        .tool_calls()
        .into_iter()
        .find(|call| call.name == "update_plan")
        .expect("the row is still history");
    assert_eq!(call.plan_created, None);
    assert_eq!(call.plan_steps, None);
}

#[test]
fn a_replayed_turn_reaches_the_same_booked_token_receipt() {
    let mut s = state();
    let effects = open(&mut s, vec![message(UiRole::User, "审计")]);
    let entries = vec![
        entry(
            10,
            true,
            RuntimeEvent::UserMessageAdded {
                message: message(UiRole::User, "审计"),
            },
        ),
        entry(
            1_000,
            false,
            RuntimeEvent::TokenUsage {
                input_tokens: 1_000,
                output_tokens: 100,
                cached_input_tokens: 900,
                reasoning_tokens: None,
            },
        ),
        entry(
            2_000,
            false,
            RuntimeEvent::TokenUsage {
                input_tokens: 2_000,
                output_tokens: 200,
                cached_input_tokens: 1_800,
                reasoning_tokens: None,
            },
        ),
        entry(3_000, false, RuntimeEvent::TurnCompleted),
        // The durable ledger projection follows the display terminal in the
        // recorded log, exactly as it does live.
        entry(
            3_000,
            false,
            RuntimeEvent::TurnUsage {
                usage: leveler_client_protocol::UiTurnUsage {
                    requests: 2,
                    unmeasured_requests: 0,
                    input_tokens: 45_491_035,
                    output_tokens: 141_675,
                    cached_input_tokens: Some(44_829_952),
                },
            },
        ),
    ];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            entries,
            omitted_turns: 0,
        }),
    );

    let end = s
        .transcript
        .last_turn_end()
        .expect("the replayed terminal is on the transcript");
    assert_eq!(end.input_tokens, 45_491_035);
    assert_eq!(end.output_tokens, 141_675);
    assert_eq!(end.cached_tokens, 44_829_952);
    assert_eq!(end.input_tokens + end.output_tokens, 45_632_710);
}

#[test]
fn a_replayed_blocked_turn_keeps_its_typed_panel_and_continuation() {
    let mut s = state();
    let effects = open(&mut s, vec![message(UiRole::User, "审计")]);
    let goal = ToolCallId::new("goal-1");
    let entries = vec![
        entry(
            10,
            true,
            RuntimeEvent::UserMessageAdded {
                message: message(UiRole::User, "审计"),
            },
        ),
        entry(
            20,
            false,
            RuntimeEvent::ToolCallStarted {
                id: goal.clone(),
                name: "update_goal".into(),
                arguments: serde_json::json!({
                    "status": "blocked",
                    "summary": "环境数据缺失",
                })
                .to_string(),
                parallel: false,
                model_step: None,
                answer_effect: Some(AnswerEffect::Bookkeeping),
            },
        ),
        entry(
            30,
            false,
            RuntimeEvent::ToolCallCompleted {
                exit_code: None,
                stop: None,
                id: goal,
                ok: true,
                preview: "目标已更新".into(),
                duration_ms: 10,
                applied_diff: None,
            },
        ),
        entry(
            40,
            false,
            RuntimeEvent::TurnBlocked {
                reason: "环境数据缺失".into(),
            },
        ),
    ];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            entries,
            omitted_turns: 0,
        }),
    );

    let end = s
        .transcript
        .last_turn_end()
        .expect("the replayed blocked terminal is on the transcript");
    assert_eq!(
        end.status,
        TurnEndStatus::Blocked,
        "a replay reaches the same typed terminal the live client showed"
    );
    assert_eq!(
        end.detail.as_deref(),
        Some("环境数据缺失"),
        "the model-declared reason survives replay"
    );
}

fn review_summary(
    id: &str,
    status: leveler_client_protocol::UiReviewStatus,
) -> leveler_client_protocol::UiReviewSummary {
    leveler_client_protocol::UiReviewSummary {
        id: id.into(),
        session_id: SessionId::new("s1"),
        focus: "检查账单授权边界".into(),
        scope: leveler_client_protocol::UiReviewScope::Workspace,
        model: "mock/m".into(),
        status,
        created_at: "2026-11-16T00:00:00Z".into(),
        finished_at: None,
        counts: leveler_client_protocol::UiReviewCounts::default(),
        conclusion: None,
        object_changed: false,
        modified_source: false,
        failure: None,
        stop_detail: None,
        usage: leveler_client_protocol::UiReviewUsage::default(),
        investigations: Vec::new(),
        report_source: leveler_client_protocol::UiReviewReportSource::Submitted,
        report_evidence_revision: 0,
        evidence_revision: 0,
        report_revision: 1,
        report_stale: false,
    }
}

fn review_report(
    summary: leveler_client_protocol::UiReviewSummary,
) -> leveler_client_protocol::UiReviewReport {
    leveler_client_protocol::UiReviewReport {
        summary,
        object: leveler_client_protocol::UiReviewObject::default(),
        findings: Vec::new(),
        verdict: leveler_client_protocol::UiReviewVerdict::default(),
        report: "审查完成：发现一个越权读取问题。".into(),
        final_message: String::new(),
    }
}

/// The replay owns conversation order. A review event sitting between two
/// turns must render there — not appended after the last answer because the
/// review row was fetched separately.
#[test]
fn a_replayed_review_keeps_its_conversation_position() {
    let mut s = state();
    let effects = open(
        &mut s,
        vec![
            message(UiRole::User, "先看账单"),
            message(UiRole::Assistant, "看完了"),
        ],
    );
    let answer = MessageId::new("a1");
    let entries = vec![
        entry(
            0,
            true,
            RuntimeEvent::UserMessageAdded {
                message: message(UiRole::User, "先看账单"),
            },
        ),
        entry(
            1000,
            false,
            RuntimeEvent::AssistantMessageStarted {
                message_id: answer.clone(),
            },
        ),
        entry(
            1000,
            false,
            RuntimeEvent::AssistantTextDelta {
                message_id: answer.clone(),
                delta: "看完了".into(),
            },
        ),
        entry(
            1000,
            false,
            RuntimeEvent::AssistantMessageCompleted { message_id: answer },
        ),
        entry(1500, false, RuntimeEvent::TurnAnswered),
        entry(
            5000,
            false,
            RuntimeEvent::ReviewStarted {
                review: review_summary(
                    "review-1",
                    leveler_client_protocol::UiReviewStatus::Running,
                ),
            },
        ),
        entry(
            9000,
            true,
            RuntimeEvent::UserMessageAdded {
                message: message(UiRole::User, "第二个问题"),
            },
        ),
        entry(9500, false, RuntimeEvent::TurnAnswered),
    ];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            entries,
            omitted_turns: 0,
        }),
    );

    let items = s.transcript.items();
    let review = items
        .iter()
        .position(
            |item| matches!(item, TranscriptItem::Review(block) if block.summary.id == "review-1"),
        )
        .expect("review card");
    let second = items
        .iter()
        .position(|item| matches!(item, TranscriptItem::User(text) if text == "第二个问题"))
        .expect("the second turn's question");
    assert!(
        review < second,
        "the review card stays between the turns:\n{items:#?}"
    );
}

/// The durable review response fills the card the replay placed; it must not
/// append a second copy after the newest answer.
#[test]
fn review_history_attaches_to_the_replayed_card_in_place() {
    let mut s = state();
    let effects = open(
        &mut s,
        vec![
            message(UiRole::User, "先看账单"),
            message(UiRole::Assistant, "看完了"),
        ],
    );
    let summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            entries: vec![
                entry(
                    0,
                    true,
                    RuntimeEvent::UserMessageAdded {
                        message: message(UiRole::User, "先看账单"),
                    },
                ),
                entry(1000, false, RuntimeEvent::TurnAnswered),
                entry(
                    5000,
                    false,
                    RuntimeEvent::ReviewStarted {
                        review: review_summary(
                            "review-1",
                            leveler_client_protocol::UiReviewStatus::Running,
                        ),
                    },
                ),
                entry(
                    9000,
                    true,
                    RuntimeEvent::UserMessageAdded {
                        message: message(UiRole::User, "继续"),
                    },
                ),
            ],
            omitted_turns: 0,
        }),
    );
    let before = s
        .transcript
        .items()
        .iter()
        .position(|item| matches!(item, TranscriptItem::Review(_)))
        .expect("replayed card");

    let query = leveler_client_protocol::CommandId::new("q1");
    s.review_history_query = Some(query.clone());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewHistoryLoaded {
            query_id: Some(query),
            reviews: vec![summary.clone()],
            reports: vec![review_report(summary)],
            delivered: Vec::new(),
        }),
    );
    let cards: Vec<_> = s
        .transcript
        .items()
        .iter()
        .enumerate()
        .filter(|(_, item)| matches!(item, TranscriptItem::Review(_)))
        .collect();
    assert_eq!(cards.len(), 1, "one durable review, one card");
    assert_eq!(cards[0].0, before, "the card must not move");
    let TranscriptItem::Review(block) = cards[0].1 else {
        unreachable!()
    };
    assert!(
        block.report.is_some(),
        "the durable report fills the replayed card"
    );
}

/// The transcript replay replaces the whole transcript. Asking for review
/// rows at the same moment would let an earlier answer be thrown away by the
/// rebuild, so the request waits for the replay to land.
#[test]
fn the_review_request_waits_for_the_transcript_replay() {
    let mut s = state();
    let effects = open(
        &mut s,
        vec![
            message(UiRole::User, "运行 soak"),
            message(UiRole::Assistant, "停在第 3 个 tick。"),
        ],
    );
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::Send(ClientCommand::ListReviews { .. }))),
        "the review rows must not race the replay: {effects:?}"
    );
    let query = history_query(&effects);
    let effects = reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: query,
            session_id: SessionId::new("s1"),
            entries: stopped_turn(),
            omitted_turns: 0,
        }),
    );
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::Send(ClientCommand::ListReviews { .. }))),
        "the replay's answer chains the review request: {effects:?}"
    );
}

/// A session that had no transcript to replay still asks for its review rows
/// immediately. Reviews are not turns and do not depend on the turn log.
#[test]
fn an_empty_conversation_still_asks_for_its_review_rows() {
    let mut s = state();
    let effects = open(&mut s, Vec::new());
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::Send(ClientCommand::ListReviews { .. }))),
        "{effects:?}"
    );
    assert!(history_query(&effects).is_none());
}

/// Loading the same session history twice must not grow a second card.
#[test]
fn replaying_the_same_history_twice_keeps_one_review_card() {
    let mut s = state();
    let effects = open(
        &mut s,
        vec![
            message(UiRole::User, "先看账单"),
            message(UiRole::Assistant, "看完了"),
        ],
    );
    let entries = || {
        vec![
            entry(
                0,
                true,
                RuntimeEvent::UserMessageAdded {
                    message: message(UiRole::User, "先看账单"),
                },
            ),
            entry(1000, false, RuntimeEvent::TurnAnswered),
            entry(
                5000,
                false,
                RuntimeEvent::ReviewStarted {
                    review: review_summary(
                        "review-1",
                        leveler_client_protocol::UiReviewStatus::Completed,
                    ),
                },
            ),
        ]
    };
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: history_query(&effects),
            session_id: SessionId::new("s1"),
            entries: entries(),
            omitted_turns: 0,
        }),
    );
    let query = leveler_client_protocol::CommandId::new("again");
    s.history_query = Some(query.clone());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: Some(query),
            session_id: SessionId::new("s1"),
            entries: entries(),
            omitted_turns: 0,
        }),
    );
    assert_eq!(
        s.transcript
            .items()
            .iter()
            .filter(|item| matches!(item, TranscriptItem::Review(_)))
            .count(),
        1
    );
}

#[test]
fn tool_images_survive_fold_and_history_replay() {
    let mut entries = stopped_turn();
    entries.insert(
        2,
        entry(
            2000,
            false,
            RuntimeEvent::ToolCallImages {
                id: ToolCallId::new("c1"),
                images: vec![
                    leveler_model::StoredImageRef {
                        sha256: "ab".repeat(32),
                        mime_type: "image/png".into(),
                        width: Some(640),
                        height: Some(480),
                        name: None,
                    };
                    5
                ],
                error: None,
            },
        ),
    );
    let mut live = state();
    for e in &entries {
        reduce(&mut live, Action::Runtime(e.event.clone()));
    }
    let mut replay = state();
    let query_id = history_query(&open(&mut replay, vec![message(UiRole::User, "运行 soak")]));
    reduce(
        &mut replay,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id,
            session_id: SessionId::new("s1"),
            entries,
            omitted_turns: 0,
        }),
    );
    for s in [live, replay] {
        let lines = s.conversation_build(120).0;
        let text = lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(text.matches("5 张图片").count(), 1, "{text}");
        assert!(!text.contains(&"ab".repeat(32)));
    }
}

#[test]
fn tool_images_archive_failure_is_visible_without_leaking_host_details() {
    let mut s = state();
    for e in stopped_turn().into_iter().take(2) {
        reduce(&mut s, Action::Runtime(e.event));
    }
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallImages {
            id: ToolCallId::new("c1"),
            images: vec![],
            error: Some("disk failure /private/secret".into()),
        }),
    );
    let text = s
        .conversation_lines(80)
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("图片保存失败"), "{text}");
    assert!(!text.contains("/private/secret"));
}

#[test]
fn tool_images_are_bound_to_the_result_even_after_completion() {
    for name in ["browser_tab", "read_file", "edit_file", "custom_image_tool"] {
        let mut s = state();
        let mut entries = stopped_turn();
        if let RuntimeEvent::ToolCallStarted { name: tool, .. } = &mut entries[1].event {
            *tool = name.into();
        }
        if let RuntimeEvent::ToolCallCompleted {
            ok, stop, preview, ..
        } = &mut entries[2].event
        {
            *ok = true;
            *stop = None;
            *preview = "done".into();
        }
        for e in entries.into_iter().take(3) {
            reduce(&mut s, Action::Runtime(e.event));
        }
        let _ = s.conversation_lines(80);
        for id in ["unknown", "c1", "c1"] {
            reduce(
                &mut s,
                Action::Runtime(RuntimeEvent::ToolCallImages {
                    id: ToolCallId::new(id),
                    images: vec![leveler_model::StoredImageRef {
                        sha256: "cd".repeat(32),
                        mime_type: "image/png".into(),
                        width: Some(800),
                        height: Some(600),
                        name: None,
                    }],
                    error: None,
                }),
            );
        }
        let lines = s.conversation_lines(80);
        let text = lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(text.matches("1 张图片").count(), 1, "{name}: {text}");
        assert_eq!(lines.len(), s.conversation_build(80).6.len());
    }
}

#[test]
fn tool_images_paint_pixels_only_for_capable_terminals() {
    use crate::image_preview::PreviewProtocol;
    let dir = tempfile::tempdir().unwrap();
    let store = leveler_media::MediaStore::new(dir.path().join("media"));
    let images = (1..=5)
        .map(|i| {
            let image = store
                .import_rgba(32, 16, &[i, 180, 51, 255].repeat(512))
                .unwrap();
            leveler_model::StoredImageRef {
                sha256: image.sha256,
                mime_type: image.mime_type,
                width: Some(32),
                height: Some(16),
                name: None,
            }
        })
        .collect::<Vec<_>>();
    for (protocol, prefix) in [
        (PreviewProtocol::None, ""),
        (PreviewProtocol::Kitty, "\x1b_G"),
        (PreviewProtocol::ITerm2, "\x1b]1337;"),
    ] {
        let mut s = state_with_draft(Some(dir.path().join("draft.txt")));
        s.tool_gallery.protocol = protocol;
        for e in stopped_turn().into_iter().take(2) {
            reduce(&mut s, Action::Runtime(e.event));
        }
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ToolCallImages {
                id: ToolCallId::new("c1"),
                images: images.clone(),
                error: None,
            }),
        );
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
        let mut draw = |s: &mut AppState| {
            let mut pixels = Vec::new();
            term.draw(|f| {
                crate::conversation::viewport::render(f, f.area(), s);
                crate::image_preview::paint(f, s);
                for (i, cell) in f.buffer_mut().content.iter().enumerate() {
                    if prefix.is_empty() {
                        assert!(!cell.symbol().contains('\x1b'));
                    } else if cell.symbol().contains(prefix) {
                        pixels.push((i % 120, i / 120));
                    }
                }
            })
            .unwrap();
            pixels
        };
        let mut pixels = draw(&mut s);
        for _ in 0..3 {
            s.tool_gallery.finish();
            let next = draw(&mut s);
            if protocol == PreviewProtocol::Kitty {
                pixels.extend(next);
            } else {
                pixels = next;
            }
        }
        if prefix.is_empty() {
            assert!(pixels.is_empty());
            assert!(
                s.conversation_lines(80)
                    .iter()
                    .any(|l| l.to_string().contains("32×16"))
            );
            continue;
        }
        assert_eq!(pixels.len(), 3, "{protocol:?}");
        assert!(pixels.windows(2).all(|pair| pair[0].1 == pair[1].1));
        assert!(
            s.conversation_lines(80)
                .iter()
                .any(|l| l.to_string().contains("+2"))
        );
        let (x, y) = pixels[2];
        let mouse = |kind| {
            Action::Mouse(crossterm::event::MouseEvent {
                kind,
                column: x as u16,
                row: y as u16,
                modifiers: crossterm::event::KeyModifiers::NONE,
            })
        };
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEventKind};
        let mut title = |s: &mut AppState| {
            let mut text = String::new();
            term.draw(|f| {
                crate::conversation::viewport::render(f, f.area(), s);
                crate::image_preview::paint(f, s);
                for c in &f.buffer_mut().content {
                    text.push_str(c.symbol());
                }
            })
            .unwrap();
            text
        };
        reduce(&mut s, mouse(MouseEventKind::Moved));
        assert!(!title(&mut s).contains("3/5"));
        reduce(&mut s, mouse(MouseEventKind::Down(MouseButton::Left)));
        assert!(title(&mut s).contains("3/5"));
        reduce(&mut s, mouse(MouseEventKind::Down(MouseButton::Left)));
        assert!(!title(&mut s).contains("3/5"));
        reduce(&mut s, mouse(MouseEventKind::Moved));
        assert!(!title(&mut s).contains("3/5"));
        reduce(&mut s, mouse(MouseEventKind::Down(MouseButton::Left)));
        assert!(title(&mut s).contains("3/5"));
        reduce(
            &mut s,
            Action::Key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE)),
        );
        assert!(title(&mut s).contains("4/5"));
        reduce(
            &mut s,
            Action::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
        );
        assert!(!title(&mut s).contains("4/5"));
        assert!(
            s.conversation_lines(16)
                .iter()
                .any(|l| l.to_string().contains("32×16"))
        );
        let _ = crate::image_preview::take_cleanup(&mut s);
        s.transcript.push_note("later output\n".repeat(60));
        s.conv.auto_scroll = true;
        assert!(!title(&mut s).contains("5 张图片"));
        let deletes = crate::image_preview::take_cleanup(&mut s);
        assert_eq!(
            deletes.len(),
            if protocol == PreviewProtocol::Kitty {
                3
            } else {
                0
            }
        );
        crate::image_preview::retire(&mut s);
        assert!(crate::image_preview::take_cleanup(&mut s).is_empty());
    }
}

#[test]
fn maintenance_events_leave_the_tui_mindspace_state_untouched() {
    let mut s = state();
    let pending = CommandId::new("pending-status");
    s.mindspace.status_query = Some(pending.clone());
    let events = [
        RuntimeEvent::MindSpaceBackupsLoaded {
            query_id: Some(CommandId::new("backups")),
            list: None,
            error: Some("maintenance unavailable".into()),
        },
        RuntimeEvent::MindSpaceBackupFinished {
            query_id: Some(CommandId::new("backup")),
            result: None,
            error: Some("maintenance unavailable".into()),
        },
        RuntimeEvent::MindSpaceBackupVerifyFinished {
            query_id: Some(CommandId::new("verify")),
            report: None,
            error: Some("maintenance unavailable".into()),
        },
        RuntimeEvent::MindSpaceRestorePreflightLoaded {
            query_id: Some(CommandId::new("preflight")),
            preflight: None,
            error: Some("maintenance unavailable".into()),
        },
        RuntimeEvent::MindSpaceRestoreFinished {
            query_id: Some(CommandId::new("restore")),
            outcome: None,
            error: Some("maintenance unavailable".into()),
        },
        RuntimeEvent::MindSpaceCutoverLoaded {
            query_id: Some(CommandId::new("cutover")),
            view: None,
            error: Some("maintenance unavailable".into()),
        },
        RuntimeEvent::MindSpaceCutoverFinished {
            query_id: Some(CommandId::new("cutover-apply")),
            outcome: None,
            error: Some("maintenance unavailable".into()),
        },
        RuntimeEvent::MindSpaceUsageLoaded {
            query_id: Some(CommandId::new("usage")),
            usage: None,
            error: Some("maintenance unavailable".into()),
        },
    ];
    for event in events {
        reduce(&mut s, Action::Runtime(event));
    }
    assert_eq!(s.mindspace.status_query, Some(pending));
    assert!(s.transcript.items().is_empty());
    assert!(s.notification.is_none());
}
