//! Reducer tests: runtime events fold into state; keys edit/submit/cancel (§69.1).

use std::path::Path;
use std::sync::OnceLock;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// A process-wide isolated home for client-side registry reads. Each test's
/// repository has its own trust domain, so approvals do not leak across tests.
fn test_home() -> &'static Path {
    static HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    HOME.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let _ = leveler_core::install_environment(leveler_core::EnvSnapshot::new(
            [(
                std::ffi::OsString::from("LEVELER_HOME"),
                dir.path().as_os_str().to_os_string(),
            )],
            std::env::temp_dir(),
            std::env::temp_dir(),
        ));
        dir
    })
    .path()
}

/// Approve the fixture definitions a client-side listing test relies on.
fn approve_project(root: &Path) {
    use leveler_definition_trust::{ApprovalSurface, approve, discover_project};
    let home = test_home();
    let requests: Vec<_> = discover_project(root)
        .iter()
        .filter_map(|candidate| candidate.approval_request().ok())
        .collect();
    if !requests.is_empty() {
        approve(home, root, &requests, ApprovalSurface::Cli).expect("approve fixture");
    }
}

use leveler_client_protocol::ToolCallId;
use leveler_client_protocol::{
    AnswerEffect, ApprovalDecision, ApprovalId, ClientCommand, DefinitionTrustDecision,
    FinalizationStage, MessageId, NotificationLevel, PermissionProfile, RuntimeEvent,
    RuntimeStatus, SessionId, UiActiveToolCall, UiApprovalRequest, UiCheckpoint,
    UiCompletionReport, UiDefinitionTrustRequest, UiDefinitionTrustState, UiHistoryEntry,
    UiMessage, UiPlan, UiPlanState, UiPlanStep, UiRole, UiSessionHistory, UiSessionSnapshot,
    UiThinkingAccess, UiThinkingState,
};
use leveler_core::DefinitionTrustRequestId;
use leveler_tui::action::{Action, Effect, EffectCompletion};
use leveler_tui::btw::{BtwToolState, BtwTurnState, SurfaceFocus};
use leveler_tui::multi_agent::{ChildStatus, ChildUpdate};
use leveler_tui::overlay::Overlay;
use leveler_tui::reducer::reduce;
use leveler_tui::screen::Screen;
use leveler_tui::state::{AppState, Boot, PendingInteraction};
use leveler_tui::theme::Theme;
use leveler_tui::transcript::{ToolStatus, TranscriptItem, TurnEndStatus};

/// Assert a single SendInteraction, ignoring the generated `command_id`.
fn assert_send_interaction(
    effects: &[Effect],
    expected_command: ClientCommand,
    expected_restore: PendingInteraction,
) {
    assert_eq!(effects.len(), 1, "effects: {effects:?}");
    match &effects[0] {
        Effect::SendInteraction {
            command,
            restore,
            command_id,
        } => {
            assert_eq!(command, &expected_command);
            // A clarification's restore also carries the person's in-progress
            // draft. Its content is asserted by behavior tests that reopen the
            // envelope; here the identity and attachments are the contract.
            match (restore, &expected_restore) {
                (
                    PendingInteraction::Clarification {
                        request,
                        attachments,
                        ..
                    },
                    PendingInteraction::Clarification {
                        request: expected_request,
                        attachments: expected_attachments,
                        ..
                    },
                ) => {
                    assert_eq!(request, expected_request);
                    assert_eq!(attachments, expected_attachments);
                }
                _ => assert_eq!(restore, &expected_restore),
            }
            assert!(
                !command_id.as_str().is_empty(),
                "command_id must be non-empty"
            );
        }
        other => panic!("expected SendInteraction, got {other:?}"),
    }
}

/// Render the whole screen to text. Some contracts — a status line's single
/// elapsed — are only true of what the user sees, not of any one field.
fn rendered(state: &mut AppState, w: u16, h: u16) -> String {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| leveler_tui::render::render(f, state))
        .unwrap();
    let buf = term.backend().buffer();
    let mut out = String::new();
    for y in 0..h {
        let mut x = 0u16;
        while x < w {
            let sym = buf.cell((x, y)).map(|c| c.symbol()).unwrap_or(" ");
            out.push_str(sym);
            x += unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
        }
        out.push('\n');
    }
    out
}

/// A runtime-projected Thinking Level, as the protocol carries it.
fn thinking_state(level: leveler_model::ThinkingLevel) -> UiThinkingState {
    UiThinkingState {
        configured: level,
        session_override: None,
        current: level,
        effective: level,
        access: UiThinkingAccess::Adjustable,
        choices: vec![leveler_model::ThinkingLevel::Auto, level],
        off_mode: None,
    }
}

fn state() -> AppState {
    state_with_draft(None)
}

/// A state whose draft path (and therefore its shell-output root) is real.
/// `/copy output` and `/output` validate a capture against that root before
/// acting, so their fixtures must live beneath it.
fn state_with_draft(draft_path: Option<std::path::PathBuf>) -> AppState {
    AppState::new(
        Theme::no_color(),
        Boot {
            session_id: SessionId::new("s1"),
            user: "麻凡".to_string(),
            version: "0.1.0".to_string(),
            show_welcome: true,
            draft_path,
            history_path: None,
            context_window: 0,
            locale: leveler_tui::Locale::Zh,
            untrusted_config: Vec::new(),
            model_notice: None,
            thinking: None,
        },
    )
}

fn snapshot() -> UiSessionSnapshot {
    UiSessionSnapshot {
        history: None,
        id: SessionId::new("s1"),
        execution_workspace: None,
        repository: Some("/repo".to_string()),
        task_status: None,
        task_terminal: None,
        goal: "interactive session".to_string(),
        title: None,
        model: leveler_client_protocol::ModelRef::parse("deepseek/v3"),
        configured_model: None,
        model_switch: None,
        mode: PermissionProfile::Assisted,
        permission_contract: leveler_client_protocol::PermissionContract::V1,
        branch: Some("main".to_string()),
        status: "idle".to_string(),
        finalization_stage: None,
        messages: Vec::new(),
        pending_interactions: Vec::new(),
        available_models: vec![
            leveler_client_protocol::ModelRef::parse("deepseek/v3").unwrap(),
            leveler_client_protocol::ModelRef::parse("glm/5").unwrap(),
        ],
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

/// D9: restoring rolls back the working tree, not just the conversation. A
/// destructive operation takes a second, explicit confirmation; the first
/// Enter opens that confirmation instead of executing.
/// E1: a model tool result that was too large for the context keeps a complete
/// artifact. The TUI can open that exact file; the visible preview is not
/// treated as the whole output.
#[test]
fn output_tool_opens_the_saved_artifact_instead_of_the_preview() {
    let tmp = tempfile::tempdir().unwrap();
    let artifact_dir = tmp.path().join("state").join("artifacts");
    std::fs::create_dir_all(&artifact_dir).unwrap();
    let artifact =
        artifact_dir.join("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef.txt");
    std::fs::write(&artifact, "FULL TOOL OUTPUT\n").unwrap();
    let mut s = opened_at_state_root(tmp.path());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("call-1"),
            name: "read".into(),
            arguments: "{}".into(),
            parallel: false,
            model_step: Some(1),
            answer_effect: None,
        }),
    );
    let preview = format!(
        "[tool output saved: {} | sha256:abc | 17 bytes. The preview below is partial; read the full output with read, passing this absolute path and start_line to page.]\nHEAD…TAIL",
        artifact.display()
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            id: ToolCallId::new("call-1"),
            ok: true,
            preview,
            duration_ms: 1,
            applied_diff: None,
            exit_code: None,
            stop: None,
        }),
    );
    typed(&mut s, "/output tool");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let expected = std::fs::canonicalize(&artifact).unwrap();
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::OpenOutputPager {
                source: leveler_tui::action::PagerSource::File(path)
            }] if path == &expected
        ),
        "{effects:?}"
    );
}

#[test]
fn restoring_a_checkpoint_requires_a_second_explicit_confirmation() {
    let mut s = state();
    let mut snap = snapshot();
    snap.checkpoints = vec![UiCheckpoint {
        id: leveler_client_protocol::CheckpointId::new("cp-1"),
        label: "before the risky edit".into(),
        ordinal: 3,
    }];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );
    typed(&mut s, "/restore");
    reduce(&mut s, key(KeyCode::Enter));
    assert!(matches!(s.overlay, Some(Overlay::CheckpointPicker(_))));

    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        effects.is_empty(),
        "the picker must not execute: {effects:?}"
    );
    assert!(
        matches!(s.overlay, Some(Overlay::ConfirmCheckpointRestore(_))),
        "a second confirmation names the destructive consequence"
    );

    // The confirmation starts on Cancel; move to Restore and confirm.
    reduce(&mut s, key(KeyCode::Down));
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::RestoreCheckpoint { checkpoint_id, .. })]
                if checkpoint_id.as_str() == "cp-1"
        ),
        "{effects:?}"
    );
}

#[test]
fn cancelling_the_restore_confirmation_returns_to_the_checkpoint_list() {
    let mut s = state();
    let mut snap = snapshot();
    snap.checkpoints = vec![UiCheckpoint {
        id: leveler_client_protocol::CheckpointId::new("cp-1"),
        label: "before the risky edit".into(),
        ordinal: 3,
    }];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );
    typed(&mut s, "/restore");
    reduce(&mut s, key(KeyCode::Enter));
    reduce(&mut s, key(KeyCode::Enter));
    assert!(matches!(
        s.overlay,
        Some(Overlay::ConfirmCheckpointRestore(_))
    ));

    // Esc on the confirmation returns to the list and restores nothing.
    let effects = reduce(&mut s, key(KeyCode::Esc));
    assert!(effects.is_empty(), "Esc must not restore: {effects:?}");
    assert!(
        matches!(s.overlay, Some(Overlay::CheckpointPicker(_))),
        "the first Esc leaves only the confirmation"
    );
    let effects = reduce(&mut s, key(KeyCode::Esc));
    assert!(effects.is_empty());
    assert!(s.overlay.is_none(), "the second Esc closes the picker");

    // The Cancel row has the same target as Esc.
    typed(&mut s, "/restore");
    reduce(&mut s, key(KeyCode::Enter));
    reduce(&mut s, key(KeyCode::Enter));
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "Cancel must not restore: {effects:?}");
    assert!(matches!(s.overlay, Some(Overlay::CheckpointPicker(_))));
    reduce(&mut s, key(KeyCode::Esc));
    assert!(s.overlay.is_none());
}

#[test]
fn reconnect_during_finalization_restores_busy_without_waiting_for_model() {
    let mut state = state();
    let mut snap = snapshot();
    snap.status = "running".into();
    snap.finalization_stage = Some(leveler_client_protocol::FinalizationStage::Review);

    reduce(
        &mut state,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );

    assert_eq!(state.status, RuntimeStatus::Busy);
    assert_eq!(
        state.finalization_stage,
        Some(leveler_client_protocol::FinalizationStage::Review)
    );
    let frame = rendered(&mut state, 100, 24);
    assert!(frame.contains("正在完成评审"), "{frame}");
    assert!(!frame.contains("等待模型"), "{frame}");
}

#[test]
fn resumed_plan_keeps_nonsequential_status_and_clears_its_hit_when_removed() {
    use leveler_client_protocol::PlanStepStatus::*;
    let mut s = state();
    let mut snap = snapshot();
    snap.status = "running".into();
    snap.plan = Some(UiPlan {
        steps: [Pending, Done, Running, Skipped, Abandoned]
            .into_iter()
            .enumerate()
            .map(|(index, status)| UiPlanStep {
                index,
                description: format!("恢复计划 {index}"),
                status,
            })
            .collect(),
        state: Default::default(),
    });
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snap.clone(),
        }),
    );
    let frame = rendered(&mut s, 100, 24);
    assert!(frame.contains("计划 2/4 · 恢复计划 2"), "{frame}");
    assert!(s.plan_hit.is_some());
    snap.plan = None;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );
    let frame = rendered(&mut s, 100, 24);
    assert!(!frame.contains("计划 2/4"), "{frame}");
    assert!(s.plan_hit.is_none());
}

fn key(code: KeyCode) -> Action {
    Action::Key(KeyEvent::new(code, KeyModifiers::empty()))
}

fn ctrl(c: char) -> Action {
    Action::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
}

fn raw_char(c: char) -> Action {
    Action::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::empty()))
}

/// A command whose delivery stayed uncertain after a failed resync sets
/// `runtime_connected = false` to fail closed — "until reconnect/snapshot
/// establishes authority". The reconnect snapshot IS that authority: once it
/// is applied, the TUI must accept and submit the user's input again instead
/// of refusing every command for the rest of the process's life.
#[test]
fn a_snapshot_after_a_disconnect_restores_command_authority() {
    let mut state = opened();
    state.runtime_connected = false;
    typed(&mut state, "继续");
    let held = reduce(&mut state, key(KeyCode::Enter));
    assert!(
        !matches!(held.as_slice(), [Effect::Submit { .. }]),
        "a disconnected client must not submit: {held:?}"
    );

    reduce(
        &mut state,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(),
        }),
    );
    let effects = reduce(&mut state, key(KeyCode::Enter));
    assert!(
        matches!(effects.as_slice(), [Effect::Submit { .. }]),
        "the reconnect snapshot re-establishes delivery authority: {effects:?}"
    );
}

#[test]
fn session_opened_sets_labels_without_welcome_card() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(),
        }),
    );
    assert_eq!(s.model_label, "deepseek/v3");
    assert_eq!(s.mode_label, "Assisted");
    assert_eq!(s.branch.as_deref(), Some("main"));
    assert!(
        s.transcript.is_empty(),
        "no welcome card or other blocks may be injected on open"
    );
}

#[test]
fn session_opened_workspace_some_then_none_clears_repository_and_file_candidates() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(),
        }),
    );
    assert_eq!(s.repository.as_deref(), Some("/repo"));
    s.file_candidates.push("old.rs".into());
    let mut no_workspace = snapshot();
    no_workspace.repository = None;
    no_workspace.branch = None;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: no_workspace,
        }),
    );
    assert_eq!(s.repository, None);
    assert_eq!(s.branch, None);
    assert!(s.file_candidates.is_empty());
}

#[test]
fn session_updated_adopts_product_axes_from_snapshot() {
    let mut s = state();
    // Collaboration comes from the runtime; legacy work_profile is ignored.
    // The runtime session record says
    // otherwise — the snapshot value must win over the local guess.
    let mut snap = snapshot();
    snap.work_profile = Some("delivery".into());
    snap.collaboration = Some("goal".into());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated { session: snap }),
    );
    assert_eq!(s.collaboration, "goal");

    // An old runtime without the fields must NOT clobber the local state.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated {
            session: snapshot(),
        }),
    );
    assert_eq!(s.collaboration, "goal");
}

#[test]
fn session_updated_adopts_the_runtimes_canonical_thinking_level() {
    let mut s = state();
    let mut snap = snapshot();
    snap.thinking = Some(thinking_state(leveler_model::ThinkingLevel::Max));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated { session: snap }),
    );
    let thinking = s.thinking.expect("the level was adopted");
    assert_eq!(thinking.effective, leveler_model::ThinkingLevel::Max);
    assert_eq!(thinking.current, leveler_model::ThinkingLevel::Max);
}

#[test]
fn session_updated_without_thinking_keeps_what_the_client_has() {
    let mut s = state();
    s.thinking = Some(thinking_state(leveler_model::ThinkingLevel::Max));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated {
            session: snapshot(),
        }),
    );
    assert_eq!(
        s.thinking.map(|t| t.effective),
        Some(leveler_model::ThinkingLevel::Max)
    );
}

#[test]
fn session_updated_clears_the_level_when_the_runtime_reports_unsupported() {
    let mut s = state();
    s.thinking = Some(thinking_state(leveler_model::ThinkingLevel::Max));
    let mut snap = snapshot();
    snap.thinking = Some(UiThinkingState {
        configured: leveler_model::ThinkingLevel::Auto,
        session_override: None,
        current: leveler_model::ThinkingLevel::Auto,
        effective: leveler_model::ThinkingLevel::Auto,
        access: UiThinkingAccess::Unsupported,
        choices: Vec::new(),
        off_mode: None,
    });
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated { session: snap }),
    );
    let thinking = s.thinking.expect("the runtime's answer is adopted");
    assert_eq!(thinking.access, UiThinkingAccess::Unsupported);
    assert_eq!(thinking.effective, leveler_model::ThinkingLevel::Auto);
}

#[test]
fn assistant_streaming_accumulates_into_one_block() {
    let mut s = state();
    let id = MessageId::new("m1");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: id.clone(),
        }),
    );
    assert_eq!(s.status, RuntimeStatus::Busy);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: id.clone(),
            delta: "你好".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: id.clone(),
            delta: "，世界".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageCompleted {
            message_id: id.clone(),
        }),
    );

    let blocks: Vec<_> = s
        .transcript
        .items()
        .iter()
        .filter_map(|i| match i {
            TranscriptItem::Assistant(b) => Some(b),
            _ => None,
        })
        .collect();
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].text, "你好，世界");
    assert!(blocks[0].done);
}

#[test]
fn user_message_added_appends_user_block() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserMessageAdded {
            message: UiMessage {
                id: MessageId::new("u1"),
                role: UiRole::User,
                text: "hi".into(),
                ordinal: None,
                kind: None,
                images: 0,
                image_refs: Vec::new(),
            },
        }),
    );
    assert!(matches!(s.transcript.items().last(), Some(TranscriptItem::User(t)) if t == "hi"));
}

#[test]
fn token_usage_updates_context_gauge() {
    let mut s = state();
    assert_eq!(s.context_tokens, 0);
    assert_eq!(s.token_input, 0);
    assert_eq!(s.token_output, 0);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TokenUsage {
            input_tokens: 1200,
            output_tokens: 300,
            cached_input_tokens: 0,
            reasoning_tokens: None,
        }),
    );
    // These describe the request that just finished: the `↑`/`↓` chips. The
    // window gauge answers a different question (how full is the NEXT request)
    // and takes its number from the runtime's own accounting, never from here.
    assert_eq!(s.token_input, 1200);
    assert_eq!(s.token_output, 300);
    assert_eq!(
        s.context_tokens, 0,
        "a finished request's usage is not the window gauge"
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TokenUsage {
            input_tokens: 2000,
            output_tokens: 500,
            cached_input_tokens: 0,
            reasoning_tokens: None,
        }),
    );
    assert_eq!(s.token_input, 2000);
    assert_eq!(s.token_output, 500);
    assert_eq!(
        s.context_tokens, 0,
        "the gauge stays the runtime's to report"
    );
}

#[test]
fn btw_slash_sends_btw_command_without_user_transcript() {
    let mut s = opened();
    s.composer.replace("/btw 这个函数做什么？");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            &effects[..],
            [Effect::Send(ClientCommand::Btw { question, .. })]
                if question == "这个函数做什么？"
        ),
        "effects: {effects:?}"
    );
    assert!(
        !s.transcript
            .items()
            .iter()
            .any(|i| matches!(i, TranscriptItem::User(_))),
        "btw must not add a main user turn"
    );
}

#[test]
fn incomplete_turn_keeps_reason_on_turn_end_marker() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnIncomplete {
            reason: "完整性检查未通过：缺少边界说明".into(),
        }),
    );
    let Some(TranscriptItem::TurnEnd(end)) = s
        .transcript
        .items()
        .iter()
        .rev()
        .find(|item| matches!(item, TranscriptItem::TurnEnd(_)))
    else {
        panic!("expected turn end");
    };
    assert_eq!(end.status, TurnEndStatus::Incomplete);
    assert_eq!(
        end.detail.as_deref(),
        Some("完整性检查未通过：缺少边界说明")
    );
    assert!(
        s.notification.is_none(),
        "the durable turn-end reason must not be duplicated as a notification"
    );
}

#[cfg(any())]
#[test]
fn unverified_turn_keeps_reason_without_duplicate_notification() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnCompletedUnverified {
            reason: "没有验证门可独立确认".into(),
        }),
    );
    let Some(TranscriptItem::TurnEnd(end)) = s
        .transcript
        .items()
        .iter()
        .rev()
        .find(|item| matches!(item, TranscriptItem::TurnEnd(_)))
    else {
        panic!("expected turn end");
    };
    assert_eq!(end.status, TurnEndStatus::Unverified);
    assert_eq!(end.detail.as_deref(), Some("没有验证门可独立确认"));
    assert!(
        s.notification.is_none(),
        "the durable turn-end reason must not be duplicated as a notification"
    );
}

/// Unverified turn must never show success `verify ✓` even when gate `passed`
/// is true (passed means !Failed, not task Verified).
#[cfg(any())]
#[test]
fn unverified_turn_end_omits_success_verify_chrome() {
    use leveler_client_protocol::{CheckState, UiCheck, UiVerification};
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::VerificationUpdated {
            verification: UiVerification {
                checks: vec![UiCheck {
                    name: "cargo test".into(),
                    status: CheckState::Passed,
                    evidence: None,
                }],
                passed: Some(true),
            },
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnCompletedUnverified {
            reason: "有改动但缺少系统级验收背书".into(),
        }),
    );
    let Some(TranscriptItem::TurnEnd(end)) = s
        .transcript
        .items()
        .iter()
        .rev()
        .find(|item| matches!(item, TranscriptItem::TurnEnd(_)))
    else {
        panic!("expected turn end");
    };
    assert_eq!(end.status, TurnEndStatus::Unverified);
    let summary = end.summary.as_deref().unwrap_or("");
    assert!(
        !summary.contains("verify ✓"),
        "Unverified must not show verify ✓; summary={summary:?}"
    );
}

/// An Unverified turn's own label already states the verification fact
/// ("not auto-verified"). A check count beside it is a second authority on the
/// same line — a real round ended `✓ 完成 · 未自动验证 · 9 次工具 · 1m 03s · 验证 1/1`,
/// which reads as "not verified" and "verified 1/1" at once.
#[cfg(any())]
#[test]
fn unverified_turn_end_omits_the_verify_count_too() {
    use leveler_client_protocol::{CheckState, UiCheck, UiVerification};
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::VerificationUpdated {
            verification: UiVerification {
                checks: vec![UiCheck {
                    name: "cargo test".into(),
                    status: CheckState::Passed,
                    evidence: None,
                }],
                passed: None,
            },
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnCompletedUnverified {
            reason: leveler_client_protocol::REASON_NO_AUTOMATIC_VERIFICATION.into(),
        }),
    );
    let Some(TranscriptItem::TurnEnd(end)) = s
        .transcript
        .items()
        .iter()
        .rev()
        .find(|item| matches!(item, TranscriptItem::TurnEnd(_)))
    else {
        panic!("expected turn end");
    };
    assert_eq!(end.status, TurnEndStatus::Unverified);
    let summary = end.summary.as_deref().unwrap_or("");
    assert!(
        !summary.contains("验证") && !summary.contains("verify"),
        "an unverified turn must not also count verifications; summary={summary:?}"
    );
}

#[cfg(any())]
#[test]
fn completed_turn_end_may_show_success_verify_chrome() {
    use leveler_client_protocol::{CheckState, UiCheck, UiVerification};
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::VerificationUpdated {
            verification: UiVerification {
                checks: vec![UiCheck {
                    name: "cargo test".into(),
                    status: CheckState::Passed,
                    evidence: None,
                }],
                passed: Some(true),
            },
        }),
    );
    answer(&mut s, "m-final", "检查都通过了。");
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    let Some(TranscriptItem::TurnEnd(end)) = s
        .transcript
        .items()
        .iter()
        .rev()
        .find(|item| matches!(item, TranscriptItem::TurnEnd(_)))
    else {
        panic!("expected turn end");
    };
    assert_eq!(end.status, TurnEndStatus::Completed);
    let summary = end.summary.as_deref().unwrap_or("");
    assert!(
        summary.contains(leveler_tui::Locale::Zh.text().summary_verify_ok),
        "Completed with green gates may show the success verify mark; summary={summary:?}"
    );
}

/// A verification result belongs to the turn that ran it. Dogfood: the first
/// turn's green `cargo test` put "验证 ✓" on every later turn — a script run,
/// a plain answer, even a restarted session — while each of those turns
/// recorded `verification=not_run`.
#[cfg(any())]
#[test]
fn a_later_turn_without_verification_does_not_inherit_the_verify_mark() {
    use leveler_client_protocol::{CheckState, UiCheck, UiVerification};
    let zh = leveler_tui::Locale::Zh.text();
    let last_summary = |s: &AppState| -> String {
        match s
            .transcript
            .items()
            .iter()
            .rev()
            .find(|item| matches!(item, TranscriptItem::TurnEnd(_)))
        {
            Some(TranscriptItem::TurnEnd(end)) => end.summary.clone().unwrap_or_default(),
            _ => panic!("expected turn end"),
        }
    };
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::VerificationUpdated {
            verification: UiVerification {
                checks: vec![UiCheck {
                    name: "cargo test".into(),
                    status: CheckState::Passed,
                    evidence: None,
                }],
                passed: Some(true),
            },
        }),
    );
    answer(&mut s, "m-1", "修好了。");
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    assert!(last_summary(&s).contains(zh.summary_verify_ok));

    answer(&mut s, "m-2", "脚本跑完了。");
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnAnswered));
    let second = last_summary(&s);
    assert!(
        !second.contains(zh.summary_verify_ok),
        "a turn that ran no verification must not show one: {second:?}"
    );

    // The verification screen still shows the latest result.
    assert!(s.verification.is_some());
}

/// A reopened session starts with the last verification on its screen, but
/// the next turn has not verified anything.
#[cfg(any())]
#[test]
fn a_restored_verification_is_not_the_next_turns_verification() {
    let zh = leveler_tui::Locale::Zh.text();
    let mut s = state();
    let mut restored = snapshot();
    restored.verification = Some(leveler_client_protocol::UiVerification {
        checks: vec![],
        passed: Some(true),
    });
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: restored }),
    );
    answer(&mut s, "m-1", "一句话答案。");
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnAnswered));
    let text = format!("{:?}", s.transcript.items());
    assert!(!text.contains(zh.summary_verify_ok), "{text}");
    assert!(s.verification.is_some());
}

/// Ask a side question the way the UI does: type `/btw <q>` then Enter.
fn ask_btw(s: &mut AppState, q: &str) -> Vec<Effect> {
    s.composer.replace(format!("/btw {q}"));
    reduce(s, key(KeyCode::Enter))
}

/// A `/btw` answer's read-only tool calls are visible while they run and
/// settle in place, instead of the whole tool phase reading as "Answering…".
#[test]
fn btw_tool_activity_renders_running_then_finished() {
    let mut s = opened();
    ask_btw(&mut s, "后台任务还在跑吗？");
    side_answer_started(&mut s, "后台任务还在跑吗？");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BtwToolStarted {
            call_id: ToolCallId::new("tc1"),
            tool: "get_task".into(),
        }),
    );
    let running = rendered(&mut s, 100, 40);
    assert!(running.contains("get_task"), "{running}");
    assert!(running.contains("运行中"), "{running}");
    assert!(
        !running.contains("回答中"),
        "a running tool IS the progress; the bare note must not hide it: {running}"
    );

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BtwToolFinished {
            call_id: ToolCallId::new("tc1"),
            tool: "get_task".into(),
            is_error: false,
            elapsed_ms: 12,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BtwTextDelta {
            delta: "还在跑。".into(),
        }),
    );
    reduce(&mut s, Action::Runtime(RuntimeEvent::BtwCompleted));

    let done = rendered(&mut s, 100, 40);
    assert!(done.contains("get_task · 12ms"), "{done}");
    assert!(done.contains("还在跑。"), "{done}");
    assert_eq!(s.btw.turns[0].tools.len(), 1);
    assert_eq!(s.btw.turns[0].tools[0].state, BtwToolState::Finished);
    assert_eq!(s.btw.turns[0].tools[0].elapsed_ms, 12);
}

/// A tool that fails is shown as failed, and the side turn still finishes.
#[test]
fn btw_tool_error_is_visible_and_the_turn_still_finishes() {
    let mut s = opened();
    ask_btw(&mut s, "读一下 README");
    side_answer_started(&mut s, "读一下 README");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BtwToolStarted {
            call_id: ToolCallId::new("tce"),
            tool: "read".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BtwToolFinished {
            call_id: ToolCallId::new("tce"),
            tool: "read".into(),
            is_error: true,
            elapsed_ms: 3,
        }),
    );
    reduce(&mut s, Action::Runtime(RuntimeEvent::BtwCompleted));

    let text = rendered(&mut s, 100, 40);
    assert!(text.contains("read · 3ms"), "{text}");
    assert_eq!(s.btw.turns[0].tools[0].state, BtwToolState::Error);
    assert_eq!(s.btw.turns[0].state, BtwTurnState::Done);
}

/// A terminal side state closes every call still in flight: a cancelled side
/// answer must never leave a tool rendered as running forever.
#[test]
fn a_terminal_btw_state_closes_a_running_tool_call() {
    for terminal in [
        RuntimeEvent::BtwCancelled,
        RuntimeEvent::BtwFailed {
            error: "boom".into(),
        },
    ] {
        let mut s = opened();
        ask_btw(&mut s, "等等");
        side_answer_started(&mut s, "等等");
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::BtwToolStarted {
                call_id: ToolCallId::new("tcr"),
                tool: "grep".into(),
            }),
        );
        reduce(&mut s, Action::Runtime(terminal));

        assert_eq!(
            s.btw.turns[0].tools[0].state,
            BtwToolState::Interrupted,
            "a terminal side state must close a running tool call"
        );
        let text = rendered(&mut s, 100, 40);
        assert!(text.contains("已中断"), "{text}");
        assert!(!text.contains("运行中"), "{text}");
    }
}

/// Activity is supporting chrome: past five calls collapse into one count so
/// the newest calls and the answer stay visible.
#[test]
fn btw_tool_activity_collapses_over_five_calls() {
    let mut s = opened();
    ask_btw(&mut s, "全都查一遍");
    side_answer_started(&mut s, "全都查一遍");
    for i in 0..7 {
        let call_id = ToolCallId::new(format!("tc{i}"));
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::BtwToolStarted {
                call_id: call_id.clone(),
                tool: format!("tool_{i}"),
            }),
        );
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::BtwToolFinished {
                call_id,
                tool: format!("tool_{i}"),
                is_error: false,
                elapsed_ms: 1,
            }),
        );
    }
    reduce(&mut s, Action::Runtime(RuntimeEvent::BtwCompleted));

    let text = rendered(&mut s, 120, 40);
    assert!(text.contains("还有 2 次工具调用"), "{text}");
    assert!(text.contains("tool_6"), "the newest calls stay: {text}");
    assert!(
        !text.contains("tool_1"),
        "the oldest calls collapse: {text}"
    );
}

/// The runtime announced the side answer started.
fn side_answer_started(s: &mut AppState, q: &str) {
    reduce(
        s,
        Action::Runtime(RuntimeEvent::BtwStarted { question: q.into() }),
    );
}

#[test]
fn btw_events_fill_the_side_thread_not_the_main_transcript() {
    let mut s = opened();
    ask_btw(&mut s, "why?");
    side_answer_started(&mut s, "why?");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BtwTextDelta {
            delta: "because".into(),
        }),
    );
    reduce(&mut s, Action::Runtime(RuntimeEvent::BtwCompleted));
    assert_eq!(s.btw.turns.len(), 1);
    assert_eq!(s.btw.turns[0].question, "why?");
    assert_eq!(s.btw.turns[0].answer, "because");
    assert_eq!(s.btw.turns[0].state, BtwTurnState::Done);
    assert!(
        s.transcript.items().is_empty(),
        "side turns must never enter the main transcript"
    );
    assert!(
        s.pending_submissions.is_empty(),
        "a side question must never stage a main turn"
    );
}

#[test]
fn btw_esc_returns_to_main_and_never_cancels_a_running_turn() {
    let mut s = opened();
    s.status = RuntimeStatus::Busy;
    ask_btw(&mut s, "现在做到哪了？");
    assert_eq!(s.surface, SurfaceFocus::Btw);
    let effects = reduce(&mut s, key(KeyCode::Esc));
    assert!(
        effects.is_empty(),
        "Esc on the side thread is navigation, not a command: {effects:?}"
    );
    assert_eq!(s.surface, SurfaceFocus::Main);
    assert_eq!(s.status, RuntimeStatus::Busy, "the main run must still run");
    assert!(
        !s.cancel_armed,
        "the side thread must not arm a main cancel"
    );
}

#[test]
fn btw_ctrl_c_stops_only_the_side_answer() {
    let mut s = opened();
    s.status = RuntimeStatus::Busy;
    ask_btw(&mut s, "q1");
    side_answer_started(&mut s, "q1");
    assert!(s.btw.generating);
    let effects = reduce(&mut s, ctrl('c'));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::CancelBtw { .. })]
        ),
        "Ctrl+C on the side thread must cancel only the side answer: {effects:?}"
    );
    assert_eq!(
        s.status,
        RuntimeStatus::Busy,
        "the main run must be untouched"
    );
    assert!(!s.cancel_armed);
    reduce(&mut s, Action::Runtime(RuntimeEvent::BtwCancelled));
    assert!(!s.btw.generating);
    assert_eq!(s.btw.turns.last().unwrap().state, BtwTurnState::Cancelled);
}

#[test]
fn btw_ctrl_c_without_an_answer_clears_the_draft_and_never_quits() {
    let mut s = opened();
    ask_btw(&mut s, "q1");
    typed(&mut s, "draft");
    let effects = reduce(&mut s, ctrl('c'));
    assert!(effects.is_empty(), "{effects:?}");
    assert!(s.composer.is_empty());
    assert!(s.running, "a side surface must never quit the app");
    assert!(!s.quit_armed);
}

#[test]
fn btw_reentry_keeps_the_side_thread() {
    let mut s = opened();
    ask_btw(&mut s, "q1");
    side_answer_started(&mut s, "q1");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BtwTextDelta { delta: "a1".into() }),
    );
    reduce(&mut s, Action::Runtime(RuntimeEvent::BtwCompleted));
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.surface, SurfaceFocus::Main);
    // `/btw` alone re-opens the existing thread, clearing nothing and sending
    // nothing.
    s.composer.replace("/btw");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "re-entry sends nothing: {effects:?}");
    assert_eq!(s.surface, SurfaceFocus::Btw);
    assert_eq!(s.btw.turns.len(), 1);
    assert_eq!(s.btw.turns[0].question, "q1");
    assert_eq!(s.btw.turns[0].answer, "a1");
}

#[test]
fn btw_header_tracks_the_live_main_status() {
    let mut s = opened();
    s.status = RuntimeStatus::Busy;
    ask_btw(&mut s, "q");
    let before = rendered(&mut s, 100, 24);
    assert!(
        before.contains("返回主线程"),
        "side-thread header: {before}"
    );
    // Main's live state advances while the side thread holds the screen. The
    // plan indicator belongs to the main workbench strip — this header
    // projects the runtime line — so liveness is read from the runtime's own
    // live field.
    s.activity = Some("正在检查 WorkerConfig".into());
    let after = rendered(&mut s, 100, 24);
    assert!(
        after.contains("正在检查 WorkerConfig"),
        "header must project the live status, not a snapshot: {after}"
    );
}

#[test]
fn btw_survives_main_completion_and_shows_the_verdict() {
    let mut s = opened();
    s.status = RuntimeStatus::Busy;
    ask_btw(&mut s, "q");
    side_answer_started(&mut s, "q");
    // Main finishes (with an answer) while the side thread is open: it must
    // not crash, and the header must move to the run's own terminal verdict.
    let message = MessageId::new("m1");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: message.clone(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: message.clone(),
            delta: "done".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageCompleted {
            message_id: message,
        }),
    );
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    assert_eq!(s.status, RuntimeStatus::Idle);
    let text = rendered(&mut s, 100, 24);
    assert!(text.contains("任务已完成"), "{text}");
    assert!(
        s.btw.generating,
        "the side answer's lifecycle is independent of the main turn"
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BtwTextDelta { delta: "a".into() }),
    );
    reduce(&mut s, Action::Runtime(RuntimeEvent::BtwCompleted));
    assert_eq!(s.btw.turns[0].answer, "a");
}

#[test]
fn btw_reports_approval_without_taking_the_decision() {
    let mut s = opened();
    s.status = RuntimeStatus::Busy;
    ask_btw(&mut s, "q");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ApprovalRequested {
            request: approval_req(),
        }),
    );
    // The header must show the wait; the decision stays on Main.
    let text = rendered(&mut s, 100, 24);
    assert!(
        text.contains("审批"),
        "approval must be visible as state: {text}"
    );
    let effects = reduce(&mut s, key(KeyCode::Char('y')));
    assert!(
        !matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::ApprovalDecision { .. })]
        ),
        "keys on the side thread must not answer a main approval: {effects:?}"
    );
    assert!(matches!(s.overlay, Some(Overlay::Approval(_))));
    // Returning to Main restores the decision surface intact.
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.surface, SurfaceFocus::Main);
    assert!(matches!(s.overlay, Some(Overlay::Approval(_))));
}

#[test]
fn btw_stream_survives_navigation_to_main_and_back() {
    let mut s = opened();
    s.status = RuntimeStatus::Busy;
    ask_btw(&mut s, "q1");
    side_answer_started(&mut s, "q1");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BtwTextDelta {
            delta: "part1 ".into(),
        }),
    );
    // Leave while the answer streams.
    let effects = reduce(&mut s, key(KeyCode::Esc));
    assert!(effects.is_empty());
    assert_eq!(s.status, RuntimeStatus::Busy);
    // The rest arrives while the side thread is hidden: the view being hidden
    // must not drop or reorder events.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BtwTextDelta {
            delta: "part2".into(),
        }),
    );
    reduce(&mut s, Action::Runtime(RuntimeEvent::BtwCompleted));
    s.composer.replace("/btw");
    reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.surface, SurfaceFocus::Btw);
    assert_eq!(s.btw.turns.len(), 1);
    assert_eq!(s.btw.turns[0].answer, "part1 part2");
    let text = rendered(&mut s, 100, 24);
    assert_eq!(
        text.matches("part1 part2").count(),
        1,
        "the answer appears exactly once: {text}"
    );
}

#[test]
fn ctrl_o_expands_only_the_latest_tool_group() {
    let mut s = opened();
    // Older group.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("a1"),
            name: "read".into(),
            arguments: r#"{"path":"old.rs"}"#.into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id: ToolCallId::new("a1"),
            ok: true,
            preview: "old-line\n".into(),
            duration_ms: 5,
            applied_diff: None,
        }),
    );
    // Assistant text closes the older tool group, then a new group starts.
    let mid = MessageId::new("m1");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: mid.clone(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: mid.clone(),
            delta: "ok".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageCompleted { message_id: mid }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("b1"),
            name: "run_command".into(),
            arguments: r#"{"program":"ls"}"#.into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id: ToolCallId::new("b1"),
            ok: true,
            preview: "new-line\n".into(),
            duration_ms: 5,
            applied_diff: None,
        }),
    );

    let groups: Vec<_> = s
        .transcript
        .items()
        .iter()
        .filter_map(|i| match i {
            TranscriptItem::ToolGroup(g) => Some(g.expanded()),
            _ => None,
        })
        .collect();
    assert!(groups.len() >= 2, "need two groups, got {groups:?}");
    assert!(groups.iter().all(|e| !*e), "all collapsed initially");

    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)),
    );

    let flags: Vec<_> = s
        .transcript
        .items()
        .iter()
        .filter_map(|i| match i {
            TranscriptItem::ToolGroup(g) => Some(g.expanded()),
            _ => None,
        })
        .collect();
    assert_eq!(
        flags.last().copied(),
        Some(true),
        "latest group expanded: {flags:?}"
    );
    assert!(
        flags[..flags.len() - 1].iter().all(|e| !*e),
        "older groups stay collapsed: {flags:?}"
    );
}

#[test]
fn ctrl_o_toggles_the_latest_tool_group_even_while_analysis_streams() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("t1"),
            name: "read".into(),
            arguments: r#"{"path":"a.rs"}"#.into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id: ToolCallId::new("t1"),
            ok: true,
            preview: "ok\n".into(),
            duration_ms: 1,
            applied_diff: None,
        }),
    );
    // The live Thought sits AFTER the tool group of the round it belongs to.
    // Ctrl+O means "最新工具组" (the product's own help), so it must reach the
    // TOOL GROUP: targeting whatever folded last sent every keyboard fold to the
    // Thought and left every tool body mouse-only. A Thought outside the tool
    // group is toggled by clicking its own row.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReasoningDelta {
            delta: "thinking hard about the fix".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)),
    );
    // The receipt is the fold the keyboard owns: opening it must put the member
    // back on screen, and a second press must take it away again. A live Thought
    // is not a transcript row under the current contract, so it can never be the
    // keyboard's substitute target.
    // The receipt is the fold the keyboard owns: Ctrl+O must change whether its
    // member is on screen, whichever way it started, and a live Thought must
    // never take over as the target.
    let before = rendered(&mut s, 120, 40);
    let was_open = before.contains("a.rs");
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)),
    );
    let after = rendered(&mut s, 120, 40);
    assert_ne!(
        after.contains("a.rs"),
        was_open,
        "Ctrl+O toggles the TOOL GROUP even with a live Thought after it: {after}"
    );
    let open_thought = s.transcript.items().iter().any(|i| {
        matches!(i, TranscriptItem::Thought(b) if b.display == leveler_tui::fold::DisplayMode::Expanded)
    });
    assert!(
        !open_thought,
        "the Thought stays as it was; the tool group is the keyboard target: {:?}",
        s.transcript.items()
    );
    // A second Ctrl+O returns it to where it started (a toggle, not a one-way
    // expand).
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)),
    );
    let again = rendered(&mut s, 120, 40);
    assert_eq!(
        again.contains("a.rs"),
        was_open,
        "Ctrl+O toggles the tool group back: {again}"
    );
}

/// Without a tool group the key must not invent a target. Reasoning is not a
/// transcript entry under the current contract — it lives in the status strip —
/// so Ctrl+O does nothing rather than opening something the conversation never
/// shows.
#[test]
fn ctrl_o_does_not_open_a_thought_without_a_tool_group() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReasoningDelta {
            delta: "only reasoning here".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)),
    );
    let open_thought = s.transcript.items().iter().any(|i| {
        matches!(i, TranscriptItem::Thought(b) if b.display == leveler_tui::fold::DisplayMode::Expanded)
    });
    assert!(
        !open_thought,
        "no tool group: the key must not substitute a Thought: {:?}",
        s.transcript.items()
    );
}

#[test]
fn help_expand_copy_matches_latest_group_semantics() {
    let s = state();
    let t = s.t();
    assert!(
        t.key_expand.contains("最新") || t.key_expand.contains("latest"),
        "help names the binding's target: {}",
        t.key_expand
    );
    assert!(
        t.key_expand.contains("工具组") || t.key_expand.contains("tool group"),
        "the binding targets the TOOL GROUP it says it does: {}",
        t.key_expand
    );
    // The help prints the key in its own column, so a description that repeats
    // it renders as `Ctrl+O   Ctrl+O：…`.
    assert!(
        !t.key_expand.contains("Ctrl+O"),
        "the description must not repeat the key label: {}",
        t.key_expand
    );
    for locale in [leveler_tui::Locale::Zh, leveler_tui::Locale::En] {
        let text = locale.text();
        assert!(
            !text.key_expand.contains("Ctrl+O"),
            "{locale:?} repeats the key label: {}",
            text.key_expand
        );
    }
}

#[test]
fn zero_token_usage_does_not_wipe_gauge() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TokenUsage {
            input_tokens: 100,
            output_tokens: 20,
            cached_input_tokens: 0,
            reasoning_tokens: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TokenUsage {
            input_tokens: 0,
            output_tokens: 0,
            cached_input_tokens: 0,
            reasoning_tokens: None,
        }),
    );
    // A zero report is still a report: the chips take it. The gauge is not a
    // third consumer of these numbers, so it never held a reading to wipe.
    assert_eq!(s.token_input, 100);
    assert_eq!(s.context_tokens, 0);
}

/// A turn end with no reported usage leaves the gauge empty rather than filling
/// it from the visible transcript. That transcript is not a projection of the
/// next request (no control context, no tool schema, tool results reduced to
/// previews), so an estimate from it would look authoritative while understating
/// real compaction pressure. The chip is hidden until a snapshot exists.
#[test]
fn turn_end_without_usage_leaves_the_window_gauge_empty() {
    let mut s = opened();
    s.transcript
        .push_user("你好，这是一段用于估算上下文的测试文本。".into());
    s.context_window_tokens = 1_000_000;
    assert_eq!(s.context_tokens, 0);
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnAnswered));
    assert_eq!(
        s.context_tokens, 0,
        "no reported usage means no gauge reading"
    );
}

#[test]
fn typing_edits_composer() {
    let mut s = state();
    reduce(&mut s, key(KeyCode::Char('你')));
    reduce(&mut s, key(KeyCode::Char('好')));
    assert_eq!(s.composer.text(), "你好");
}

#[test]
fn batched_text_input_edits_composer_once() {
    let mut s = state();
    reduce(&mut s, Action::TextInput("hello\nworld".to_string()));
    assert_eq!(s.composer.text(), "hello\nworld");
}

#[test]
fn typing_reclaims_input_focus_after_mousing_into_conversation() {
    use leveler_tui::state::WorkbenchFocus;
    let mut s = opened();
    // User moused / scrolled into the conversation, so focus left the input.
    s.workbench_focus = WorkbenchFocus::Conversation;
    // Normal human typing arrives as coalesced TextInput bursts. It must both
    // insert AND pull focus back to the input — matching the single-key path's
    // "typing always claims Input focus" rule. Otherwise the composer stays
    // muted and ↑/↓ keep scrolling, so typing "feels" dead.
    reduce(&mut s, Action::TextInput("hi".to_string()));
    assert_eq!(s.composer.text(), "hi");
    assert_eq!(s.workbench_focus, WorkbenchFocus::Input);
}

#[test]
fn raw_control_chars_edit_composer_like_control_keys() {
    let mut s = state();
    for ch in "hello world".chars() {
        reduce(&mut s, key(KeyCode::Char(ch)));
    }

    reduce(&mut s, raw_char('\u{17}')); // Ctrl+W
    assert_eq!(s.composer.text(), "hello ");

    reduce(&mut s, raw_char('\u{15}')); // Ctrl+U
    assert_eq!(s.composer.text(), "");

    for ch in "abcdef".chars() {
        reduce(&mut s, key(KeyCode::Char(ch)));
    }
    reduce(&mut s, raw_char('\u{1}')); // Ctrl+A
    reduce(&mut s, raw_char('\u{b}')); // Ctrl+K
    assert_eq!(s.composer.text(), "");

    for ch in "xy".chars() {
        reduce(&mut s, key(KeyCode::Char(ch)));
    }
    reduce(&mut s, raw_char('\u{8}')); // Backspace in some PTYs.
    reduce(&mut s, raw_char('\u{7f}')); // DEL/backspace in others.
    assert_eq!(s.composer.text(), "");
}

#[test]
fn enter_submits_and_clears_composer() {
    let mut s = state();
    for ch in "fix bug".chars() {
        reduce(&mut s, key(KeyCode::Char(ch)));
    }
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(
        submitted(&effects).0,
        ClientCommand::SubmitMessage {
            session_id: SessionId::new("s1"),
            content: "fix bug".to_string(),
            attachments: Vec::new(),
        }
    );
    assert!(s.composer.is_empty(), "composer cleared after submit");
    assert!(matches!(
        s.transcript.items().last(),
        Some(TranscriptItem::User(text)) if text == "fix bug"
    ));
}

#[test]
fn runtime_user_echo_does_not_duplicate_local_echo() {
    let mut s = state();
    for ch in "fix bug".chars() {
        reduce(&mut s, key(KeyCode::Char(ch)));
    }
    reduce(&mut s, key(KeyCode::Enter));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserMessageAdded {
            message: UiMessage {
                id: MessageId::new("u1"),
                role: UiRole::User,
                text: "fix bug".into(),
                ordinal: None,
                kind: None,
                images: 0,
                image_refs: Vec::new(),
            },
        }),
    );

    let users = s
        .transcript
        .items()
        .iter()
        .filter(|item| matches!(item, TranscriptItem::User(_)))
        .count();
    assert_eq!(users, 1);
}

#[test]
fn enter_on_empty_composer_does_nothing() {
    let mut s = state();
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty());
}

#[test]
fn ctrl_j_inserts_newline_not_submit() {
    let mut s = state();
    reduce(&mut s, key(KeyCode::Char('a')));
    let effects = reduce(&mut s, ctrl('j'));
    assert!(effects.is_empty());
    assert_eq!(s.composer.line_count(), 2);
}

#[test]
fn ctrl_c_idle_checks_running_work_on_second_press() {
    let mut s = state();
    let first = reduce(&mut s, ctrl('c'));
    assert!(first.is_empty());
    assert!(s.quit_armed);
    assert!(s.notification.is_some());
    let second = reduce(&mut s, ctrl('c'));
    assert_eq!(
        second,
        vec![Effect::InspectExit { generation: 1 }],
        "the confirmed exit first reads the runtime's own task state"
    );
    assert!(s.exit.inspecting);
    assert!(
        s.notification.is_none(),
        "the confirmation should replace the stale 'press again' prompt"
    );
}

#[test]
fn ctrl_c_accepts_terminal_variants() {
    let mut s = state();
    assert!(reduce(&mut s, raw_char('\u{3}')).is_empty());
    assert_eq!(
        reduce(&mut s, raw_char('\u{3}')),
        vec![Effect::InspectExit { generation: 1 }]
    );

    let mut s = state();
    assert!(reduce(&mut s, ctrl('C')).is_empty());
    assert_eq!(
        reduce(&mut s, ctrl('C')),
        vec![Effect::InspectExit { generation: 1 }]
    );
}

#[test]
fn any_key_disarms_pending_quit() {
    let mut s = state();
    reduce(&mut s, ctrl('c')); // arm quit
    assert!(s.quit_armed);
    reduce(&mut s, key(KeyCode::Char('x'))); // disarm
    assert!(!s.quit_armed);
    let next = reduce(&mut s, ctrl('c'));
    assert!(next.is_empty(), "quit must re-arm, not fire");
}

#[test]
fn non_printing_control_key_does_not_disarm_pending_quit() {
    let mut s = state();
    reduce(&mut s, ctrl('c'));
    assert!(s.quit_armed);
    reduce(&mut s, key(KeyCode::Null));
    assert!(s.quit_armed);
    assert_eq!(
        reduce(&mut s, ctrl('c')),
        vec![Effect::InspectExit { generation: 1 }]
    );
}

#[test]
fn a_stale_prompt_message_is_not_a_confirmation() {
    let mut s = state();
    reduce(&mut s, ctrl('c'));
    // The armed flag is the confirmation; the notification is presentation
    // only. A prompt string left behind must never act as a control signal.
    s.quit_armed = false;
    let effects = reduce(&mut s, ctrl('c'));
    assert!(
        effects.is_empty(),
        "a visible prompt is not a confirmation: {effects:?}"
    );
    assert!(s.quit_armed, "the press must re-arm the exit prompt");
}

#[test]
fn command_progress_heartbeat_names_the_phase_with_the_commands_elapsed() {
    // Long-command heartbeat: the status line states the phase and the elapsed
    // instead of a bare "等待模型" (runtime observability). The command's own
    // identity lives in its conversation row, so the strip must not repeat it.
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::CommandProgress {
            label: "cargo test".into(),
            elapsed_ms: 151_000, // 2m31s
        }),
    );
    assert_eq!(s.status, RuntimeStatus::Busy);
    // The elapsed belongs to the command; the phase is the session's locale.
    let activity = s.activity.clone().unwrap_or_default();
    assert_eq!(
        activity,
        s.t().command_activity_running,
        "activity: {activity}"
    );
    let frame = rendered(&mut s, 120, 20);
    assert!(
        frame.contains(s.t().command_activity_running),
        "status: {frame}"
    );
    assert!(frame.contains("2m 31s"), "status: {frame}");
}

#[test]
fn ctrl_c_busy_cancels_once_then_quits() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AgentActivity {
            label: "run".into(),
            kind: None,
        }),
    );
    assert_eq!(s.status, RuntimeStatus::Busy);

    let first = reduce(&mut s, ctrl('c'));
    assert_eq!(
        first,
        vec![Effect::Send(ClientCommand::CancelCurrentTurn {
            session_id: SessionId::new("s1"),
        })]
    );
    assert!(s.cancel_armed);
    assert!(!s.cancel_repeat_armed);
    assert_eq!(
        s.notification.as_ref().map(|n| n.message.as_str()),
        Some("正在停止当前任务…")
    );

    // A second press must NOT invent a stronger cancel: the first
    // `CancelCurrentTurn` is durable and idempotent, so there is no second
    // command to send and no "force" capability to promise.
    let second = reduce(&mut s, ctrl('c'));
    assert!(
        second.is_empty(),
        "a repeat cancel must send nothing, got {second:?}"
    );
    assert!(s.cancel_repeat_armed);
    let note = s
        .notification
        .as_ref()
        .map(|n| n.message.clone())
        .unwrap_or_default();
    assert!(
        !note.contains("强制"),
        "the repeat press must not promise a force cancel: {note}"
    );

    // Third press while still busy: the turn is still stopping — begin the
    // exit decision (which reads the runtime before leaving).
    assert_eq!(
        reduce(&mut s, ctrl('c')),
        vec![Effect::InspectExit { generation: 1 }]
    );
}

#[test]
fn turn_cancelled_clears_cancel_arms() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AgentActivity {
            label: "run".into(),
            kind: None,
        }),
    );
    reduce(&mut s, ctrl('c'));
    reduce(&mut s, ctrl('c'));
    assert!(s.cancel_repeat_armed);
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCancelled));
    assert!(
        !s.cancel_repeat_armed && !s.cancel_armed,
        "cancel arms must clear at turn end, else next busy turn escalates too fast"
    );
}

#[test]
fn turn_failed_records_error_and_status() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnFailed {
            error: "boom".into(),
            failure: None,
            recovery: None,
        }),
    );
    assert_eq!(s.status, RuntimeStatus::Error);
    // ONE terminal failure → ONE primary block (the old code pushed both an
    // Error item and a TurnEnd detail, showing the same failure twice).
    let failures: Vec<_> = s
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            TranscriptItem::Failure(f) => Some(f),
            _ => None,
        })
        .collect();
    assert_eq!(failures.len(), 1, "one failure must be presented once");
    assert_eq!(failures[0].summary, "boom");
    assert!(
        !s.transcript
            .items()
            .iter()
            .any(|item| matches!(item, TranscriptItem::Error(_))),
        "the legacy error item must not repeat the failure"
    );
    assert!(matches!(
        s.transcript.items().last(),
        Some(TranscriptItem::TurnEnd(end)) if end.status == TurnEndStatus::Failed
    ));
}

#[test]
fn terminal_failure_detail_uses_the_existing_safe_provider_text_projection() {
    use leveler_client_protocol::{
        FailureCategory, FailureDelivery, FailureRetryability, FailureSource, UiFailure,
    };
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnFailed {
            error: "network".into(),
            failure: Some(UiFailure {
                category: FailureCategory::Network,
                source: FailureSource::Provider,
                provider: None,
                model: None,
                provider_code: None,
                request_id: None,
                transport_fault: None,
                status: None,
                retries: None,
                retryability: FailureRetryability::Safe,
                delivery: FailureDelivery::NotSent,
                summary: "无法连接模型服务。".into(),
                detail: "connection closed sk-supersecret-value".into(),
            }),
            recovery: None,
        }),
    );
    let failure = s
        .transcript
        .items()
        .iter()
        .find_map(|item| match item {
            TranscriptItem::Failure(f) => Some(f),
            _ => None,
        })
        .expect("a failure block");
    assert!(failure.detail.contains("connection closed"));
    assert!(failure.detail.contains("[redacted]"));
    assert!(!failure.detail.contains("sk-supersecret-value"));
    let screen = rendered(&mut s, 100, 24);
    assert!(screen.contains("▸ ✗ 请求失败"));
    assert!(
        !screen.contains("connection closed"),
        "details start folded: {screen}"
    );
    assert!(!screen.contains("sk-supersecret-value"));
    assert!(!screen.contains("Ctrl+O 查看详情"));
    reduce(&mut s, ctrl('o'));
    let unchanged = rendered(&mut s, 100, 24);
    assert!(
        !unchanged.contains("connection closed"),
        "Ctrl+O targets tools, not failures"
    );
    let row = unchanged
        .lines()
        .position(|line| line.contains("▸ ✗ 请求失败"))
        .unwrap() as u16;
    reduce(
        &mut s,
        Action::Mouse(crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: 3,
            row,
            modifiers: KeyModifiers::empty(),
        }),
    );
    let opened = rendered(&mut s, 100, 24);
    assert!(
        opened.contains("connection closed"),
        "click restores the safe diagnostic: {opened}"
    );
    assert!(opened.contains("[redacted]"));
    assert!(!opened.contains("sk-supersecret-value"));
    let row = opened
        .lines()
        .position(|line| line.contains("▾ ✗ 请求失败"))
        .unwrap() as u16;
    reduce(
        &mut s,
        Action::Mouse(crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: 3,
            row,
            modifiers: KeyModifiers::empty(),
        }),
    );
    assert!(
        !rendered(&mut s, 100, 24).contains("connection closed"),
        "second click folds details again"
    );
}

#[test]
fn an_exhausted_failure_states_how_many_retries_were_spent() {
    use leveler_client_protocol::{
        FailureCategory, FailureDelivery, FailureRetryability, FailureSource, UiFailure,
    };
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnFailed {
            error: "network".into(),
            failure: Some(UiFailure {
                category: FailureCategory::Network,
                source: FailureSource::Provider,
                provider: Some("deepseek".into()),
                model: None,
                provider_code: None,
                request_id: None,
                transport_fault: None,
                status: None,
                retries: Some(10),
                retryability: FailureRetryability::Safe,
                delivery: FailureDelivery::NotSent,
                summary: "无法连接模型服务。".into(),
                detail: "connection closed".into(),
            }),
            recovery: None,
        }),
    );
    let failure = s
        .transcript
        .items()
        .iter()
        .find_map(|item| match item {
            TranscriptItem::Failure(f) => Some(f),
            _ => None,
        })
        .expect("a failure block");
    assert!(
        failure.summary.contains("已重试 10 次"),
        "the terminal line must state the spent retries: {:?}",
        failure.summary
    );
}

/// A retry that was deliberately withheld says why, from the typed
/// retryability/delivery facts — never by parsing the provider's text. The
/// original failure had already delivered answer text, so replaying it could
/// duplicate content the person already saw.
#[test]
fn a_withheld_automatic_retry_states_the_typed_reason() {
    use leveler_client_protocol::{
        FailureCategory, FailureDelivery, FailureRetryability, FailureSource, UiFailure,
    };
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnFailed {
            error: "stream interrupted".into(),
            failure: Some(UiFailure {
                category: FailureCategory::Network,
                source: FailureSource::Provider,
                provider: Some("deepseek".into()),
                model: None,
                provider_code: None,
                request_id: None,
                transport_fault: None,
                status: None,
                retries: None,
                retryability: FailureRetryability::Caution,
                delivery: FailureDelivery::StreamInterrupted {
                    text: true,
                    tool_args: true,
                },
                summary: "模型连接中断。".into(),
                detail: "stream interrupted".into(),
            }),
            recovery: None,
        }),
    );
    let failure = s
        .transcript
        .items()
        .iter()
        .find_map(|item| match item {
            TranscriptItem::Failure(f) => Some(f),
            _ => None,
        })
        .expect("a failure block");
    let subtitle = failure.subtitle.clone().unwrap_or_default();
    assert!(
        subtitle.contains("已收到部分回答") && subtitle.contains("未自动重试"),
        "the withheld retry is explained: {subtitle}"
    );
    assert!(
        subtitle.contains("进度已保留") && subtitle.contains("发送「继续」"),
        "a resumable failure states what survives and how to continue: {subtitle}"
    );
}

/// A permanent failure must not promise a continuation that does not exist.
#[test]
fn a_permanent_failure_does_not_offer_a_continue_hint() {
    use leveler_client_protocol::{
        FailureCategory, FailureDelivery, FailureRetryability, FailureSource, UiFailure,
    };
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnFailed {
            error: "invalid api key".into(),
            failure: Some(UiFailure {
                category: FailureCategory::Authentication,
                source: FailureSource::Provider,
                provider: Some("deepseek".into()),
                model: None,
                provider_code: None,
                request_id: None,
                transport_fault: None,
                status: Some(401),
                retries: None,
                retryability: FailureRetryability::Never,
                delivery: FailureDelivery::Responded,
                summary: "鉴权失败。".into(),
                detail: "invalid api key".into(),
            }),
            recovery: None,
        }),
    );
    let failure = s
        .transcript
        .items()
        .iter()
        .find_map(|item| match item {
            TranscriptItem::Failure(f) => Some(f),
            _ => None,
        })
        .expect("a failure block");
    let subtitle = failure.subtitle.clone().unwrap_or_default();
    assert!(
        !subtitle.contains("继续") && !subtitle.contains("未自动重试"),
        "an auth failure needs the user's key fix, not a retry explanation: {subtitle}"
    );
}

/// Automatic Goal recovery is live status, not a terminal failure: the person
/// sees the runtime continuing an owed goal, and no failure card is minted for
/// the window that ended.
#[test]
fn goal_recovery_is_live_status_not_a_failure_card() {
    let mut s = state();
    s.status = RuntimeStatus::Busy;
    s.goal_mode_active = true;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::GoalRecovery {
            attempt: 2,
            max_attempts: 3,
        }),
    );
    assert!(
        s.activity
            .as_deref()
            .is_some_and(|label| label.contains("正在恢复任务") && label.contains("2/3")),
        "{:?}",
        s.activity
    );
    assert!(
        !s.transcript
            .items()
            .iter()
            .any(|item| matches!(item, TranscriptItem::Failure(_))),
        "recovery must not show a final failure"
    );
    let screen = rendered(&mut s, 100, 24);
    assert!(screen.contains("正在恢复任务"), "{screen}");
    assert!(!screen.contains("请求失败"), "{screen}");
}

#[test]
fn a_local_configuration_failure_is_a_continuation_point_not_a_dead_task() {
    use leveler_client_protocol::{
        FailureCategory, FailureDelivery, FailureRetryability, FailureSource, UiFailure,
    };
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnFailed {
            error: "unknown provider `deepseek`".into(),
            failure: Some(UiFailure {
                category: FailureCategory::LocalConfiguration,
                source: FailureSource::Local,
                provider: Some("deepseek".into()),
                model: Some("deepseek-flash".into()),
                provider_code: None,
                request_id: None,
                transport_fault: None,
                status: None,
                retries: None,
                retryability: FailureRetryability::Never,
                delivery: FailureDelivery::NotSent,
                summary: "本地模型配置无效，请求未发送；请在 ~/.leveler/config.toml 配置 provider/model。"
                    .into(),
                detail: "unknown provider `deepseek`".into(),
            }),
            recovery: None,
        }),
    );
    assert!(
        s.resumable_task,
        "fixing the config and typing 继续 must be able to re-enter"
    );
    let failure = s
        .transcript
        .items()
        .iter()
        .find_map(|item| match item {
            TranscriptItem::Failure(f) => Some(f),
            _ => None,
        })
        .expect("a failure block");
    assert!(
        !failure.summary.contains("模型服务拒绝"),
        "a local failure must not read as a remote rejection: {:?}",
        failure.summary
    );
}

/// Retry is ephemeral runtime state: a fresh state (a reopened session) never
/// resumes a stale "Reconnecting" indicator.
#[test]
fn reconnecting_never_survives_a_fresh_state() {
    assert!(state().reconnecting.is_none());
    assert!(state().reconnected_until.is_none());
}

#[test]
fn model_retrying_is_ephemeral_not_a_transcript_item() {
    let mut s = state();
    s.status = RuntimeStatus::Busy;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ModelRetrying {
            attempt: 2,
            max_attempts: 10,
            delay_ms: 1400,
            failure: None,
        }),
    );
    let rc = s.reconnecting.clone().expect("the retry is live");
    assert_eq!((rc.attempt, rc.max_attempts), (2, 10));
    assert_eq!(rc.delay, std::time::Duration::from_millis(1400));
    assert!(
        !s.transcript
            .items()
            .iter()
            .any(|item| matches!(item, TranscriptItem::Failure(_) | TranscriptItem::Error(_))),
        "reconnect is ephemeral status, never a transcript item"
    );
    // A fresh attempt clears the retry and briefly confirms the reconnect.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantAttemptReset { message_id: None }),
    );
    assert_eq!(s.reconnecting, None);
    assert!(
        s.reconnected_until.is_some(),
        "a retry that starts again confirms the reconnect"
    );
}

/// §11 end to end: a real `ApprovalRequested` naming a running call surfaces the
/// gated command in the approval prompt, and answering it takes that prompt away.
/// The call itself stays inside its receipt, which keeps reporting real state:
/// a permission hold does not make a running process look finished.
#[test]
fn an_approval_request_names_the_gated_command_in_its_prompt() {
    let mut s = opened();
    s.size = (120, 40);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("rm1"),
            name: "run_command".into(),
            arguments: r#"{"program":"rm","args":["-rf","stale"]}"#.into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        }),
    );
    let running = rendered(&mut s, 120, 40);
    assert!(
        running.contains("正在执行"),
        "the call reads as running inside its receipt: {running}"
    );

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ApprovalRequested {
            request: UiApprovalRequest {
                grant: None,
                requires_human_consent: false,
                id: ApprovalId::new("a1"),
                tool: "run_command".into(),
                summary: String::new(),
                command: Some("rm -rf stale".into()),
                risks: vec!["可能造成破坏性变更".into()],
                reason_code: None,
                call_id: Some("rm1".into()),
                always_persists: true,
            },
        }),
    );
    let waiting = rendered(&mut s, 120, 40);
    assert!(
        waiting.contains("仅允许本次") && waiting.contains("可能造成破坏性变更"),
        "the prompt must say what is being gated: {waiting}"
    );
    assert!(
        !waiting.contains("等待审批"),
        "the card is the wait: {waiting}"
    );
    assert!(
        waiting.contains("rm -rf stale"),
        "and still name the command: {waiting}"
    );

    // Allowed: the row goes back to running, and the cache must have noticed.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ApprovalResolved {
            id: ApprovalId::new("a1"),
        }),
    );
    let allowed = rendered(&mut s, 120, 40);
    assert!(
        !allowed.contains("仅允许本次"),
        "nothing is waiting once it is answered: {allowed}"
    );
    assert!(
        allowed.contains("正在执行"),
        "and the call keeps reporting the state it is really in: {allowed}"
    );
}

// ── §12: the completion footer is a claim, and it needs an answer behind it ──

/// Stream and finish one assistant answer, the way a real turn commits one.
fn answer(s: &mut AppState, id: &str, text: &str) {
    reduce(
        s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: MessageId::new(id),
        }),
    );
    reduce(
        s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: MessageId::new(id),
            delta: text.into(),
        }),
    );
    reduce(
        s,
        Action::Runtime(RuntimeEvent::AssistantMessageCompleted {
            message_id: MessageId::new(id),
        }),
    );
}

fn last_turn_end(s: &AppState) -> &leveler_tui::transcript::TurnEndBlock {
    s.transcript
        .items()
        .iter()
        .rev()
        .find_map(|item| match item {
            TranscriptItem::TurnEnd(end) => Some(end),
            _ => None,
        })
        .expect("expected a turn-end marker")
}

/// C1: the loop ended and nothing was answered. The runtime's own outcome is
/// still reported, but the marker must not read "✓ 任务已完成" — there is no
/// answer in the transcript for that claim to be about.
#[test]
fn a_turn_that_committed_no_answer_does_not_claim_completion() {
    for event in [RuntimeEvent::TurnAnswered, RuntimeEvent::TurnCompleted] {
        let mut s = opened();
        reduce(&mut s, Action::Runtime(event));
        assert_eq!(
            last_turn_end(&s).status,
            TurnEndStatus::NoFinalAnswer,
            "a turn with no answer cannot present as done"
        );
        let screen = rendered(&mut s, 100, 24);
        assert!(
            !screen.contains(leveler_tui::Locale::Zh.text().turn_end_completed),
            "no green completion wording: {screen}"
        );
    }
}

/// C2: with an answer committed, the runtime's outcome stands untouched.
#[test]
fn a_turn_that_committed_an_answer_keeps_its_runtime_outcome() {
    let mut s = opened();
    answer(&mut s, "m-final", "P1-8 已完成。");
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    assert_eq!(last_turn_end(&s).status, TurnEndStatus::Completed);
}

#[test]
fn finalizing_is_busy_but_never_presented_as_waiting_for_the_model() {
    let mut s = opened();
    answer(&mut s, "m-finalizing", "修改结果如下。");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnFinalizing {
            stage: FinalizationStage::Review,
        }),
    );

    assert_eq!(s.status, RuntimeStatus::Busy);
    assert_eq!(s.finalization_stage, Some(FinalizationStage::Review));
    let finalizing = rendered(&mut s, 100, 24);
    assert!(finalizing.contains("正在完成评审"), "screen: {finalizing}");
    assert!(!finalizing.contains("等待模型"), "screen: {finalizing}");

    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    assert_eq!(s.status, RuntimeStatus::Idle);
    assert_eq!(s.finalization_stage, None);
    assert_eq!(
        s.transcript
            .items()
            .iter()
            .filter(|item| matches!(item, TranscriptItem::TurnEnd(_)))
            .count(),
        1,
        "the terminal event remains the only turn-end authority"
    );
}

/// C3: prose a tool call acted on is narration, not the answer. A turn whose
/// only text was "让我先看看" and which then stopped has answered nothing.
#[test]
fn interim_narration_does_not_satisfy_the_completion_footer() {
    let mut s = opened();
    answer(&mut s, "m-interim", "让我先看看 worker.go。");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("t1"),
            name: "read".into(),
            arguments: r#"{"path":"worker.go"}"#.into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id: ToolCallId::new("t1"),
            ok: true,
            preview: "ok".into(),
            duration_ms: 5,
            applied_diff: None,
        }),
    );
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnAnswered));
    assert_eq!(last_turn_end(&s).status, TurnEndStatus::NoFinalAnswer);
}

/// Answering, then having the harness review that answer, is still answering.
///
/// A child the MODEL spawns proves the prose before it was not the answer —
/// the model was still working. The harness's own reviewer proves the
/// opposite: it only runs at closure, on an answer that already exists.
/// Treating the two the same made a completed, harness-reviewed goal turn —
/// mechanically `completed` with `verification=passed` — render as
/// "⚠ 执行已结束，但未提交最终回答".
#[test]
fn a_harness_reviewer_does_not_demote_the_answer_it_reviews() {
    let mut s = opened();
    let id = MessageId::new("m1");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: id.clone(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: id.clone(),
            delta: "12 个测试全部通过。".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageCompleted {
            message_id: id.clone(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(sub_agent_running("review", "reviewer")),
    );
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));

    assert_eq!(
        last_turn_end(&s).status,
        TurnEndStatus::Completed,
        "the harness reviewing an answer must not erase it"
    );
}

/// The other half of the same rule: a child the MODEL asked for still proves
/// the prose before it was interim.
#[test]
fn a_model_spawned_child_still_demotes_the_prose_before_it() {
    let mut s = opened();
    let id = MessageId::new("m1");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: id.clone(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: id.clone(),
            delta: "我先派人去看看。".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageCompleted {
            message_id: id.clone(),
        }),
    );
    reduce(&mut s, Action::Runtime(sub_agent_running("a1", "explorer")));
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));

    assert_eq!(
        last_turn_end(&s).status,
        TurnEndStatus::NoFinalAnswer,
        "a model-spawned child means the model was still working"
    );
}

/// Reduce one settled tool call, the way a real turn records it.
/// The answer classification the runtime states for a call, from its single
/// owner — the same call the runtime's client projection makes.
fn stated(name: &str, arguments: &str) -> Option<AnswerEffect> {
    Some(if leveler_tools::acts_on_answer(name, arguments) {
        AnswerEffect::Work
    } else {
        AnswerEffect::Bookkeeping
    })
}

fn tool_call(s: &mut AppState, id: &str, name: &str, arguments: &str) {
    let effect = stated(name, arguments);
    reduce(
        s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new(id),
            name: name.into(),
            arguments: arguments.into(),
            parallel: false,
            model_step: Some(1),
            answer_effect: effect,
        }),
    );
    reduce(
        s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id: ToolCallId::new(id),
            ok: true,
            preview: "ok".into(),
            duration_ms: 5,
            applied_diff: None,
        }),
    );
}

/// The real dogfood regression, as the exact event order the run produced:
/// `assistant_message(final) → update_plan → update_goal(complete) → turn end`.
/// The durable session said completed and the report was in the transcript, yet
/// the plan row (an Important *bookkeeping* call) folded the answer away and the
/// footer read "未提交最终回答". Bookkeeping must not erase a committed answer.
#[test]
fn bookkeeping_tools_after_the_answer_do_not_erase_the_completion_footer() {
    for end in [RuntimeEvent::TurnCompleted, RuntimeEvent::TurnAnswered] {
        let mut s = opened();
        answer(&mut s, "m-report", "调查完成，结论如下：两处都改好了。");
        tool_call(&mut s, "p1", "update_plan", r#"{"plan":"done"}"#);
        tool_call(
            &mut s,
            "g1",
            "update_goal",
            r#"{"status":"complete","summary":"done"}"#,
        );
        reduce(&mut s, Action::Runtime(end));
        assert_ne!(
            last_turn_end(&s).status,
            TurnEndStatus::NoFinalAnswer,
            "a committed answer must stand behind bookkeeping tools"
        );
        let screen = rendered(&mut s, 100, 30);
        assert!(
            !screen.contains(leveler_tui::Locale::Zh.text().turn_no_final_answer),
            "the missing-answer banner is false here: {screen}"
        );
    }
}

/// The same real shape on the INTERACTIVE Chat axis: the axis the terminal
/// session opens on. A chat session must keep its committed final answer across
/// `update_plan` / `update_goal` bookkeeping exactly as any other axis does,
/// and the bookkeeping must not put the turn into the goal chrome. This is the
/// lifecycle regression the axis fix must not reintroduce.
#[test]
fn the_interactive_chat_axis_keeps_the_final_answer_across_bookkeeping() {
    let mut s = opened();
    let mut session = snapshot();
    session.collaboration = Some("chat".into());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated { session }),
    );
    assert_eq!(s.collaboration, "chat");

    answer(&mut s, "m-report", "调查完成，结论如下：两处都改好了。");
    tool_call(&mut s, "p1", "update_plan", r#"{"plan":"done"}"#);
    tool_call(
        &mut s,
        "g1",
        "update_goal",
        r#"{"status":"complete","summary":"done"}"#,
    );
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));

    assert_ne!(
        last_turn_end(&s).status,
        TurnEndStatus::NoFinalAnswer,
        "the interactive chat axis must keep its committed answer"
    );
    assert!(
        !s.goal_mode_active,
        "a chat axis must not acquire the goal chrome through bookkeeping"
    );
    let screen = rendered(&mut s, 100, 30);
    assert!(
        !screen.contains(leveler_tui::Locale::Zh.text().turn_no_final_answer),
        "the missing-answer banner is false here: {screen}"
    );
    assert!(
        screen.contains("两处都改好了"),
        "the committed final answer must stay on screen: {screen}"
    );
}

/// A plan update on its own is not an answer. Narration followed by a plan
/// update and then a real tool is still narration, so the turn still reports
/// the missing answer — the fix must not turn every plan row into an answer.
#[test]
fn plan_bookkeeping_does_not_rescue_narration_before_real_work() {
    let mut s = opened();
    answer(&mut s, "m-progress", "我先看看 worker.go。");
    tool_call(&mut s, "p1", "update_plan", r#"{"plan":"start"}"#);
    tool_call(&mut s, "r1", "read", r#"{"path":"worker.go"}"#);
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    assert_eq!(
        last_turn_end(&s).status,
        TurnEndStatus::NoFinalAnswer,
        "real work after the prose proves it was narration"
    );
}

/// `progress → tool → answer → update_plan → end`: the answer that comes after
/// real work is still the answer, and plan bookkeeping after it does not fold
/// it away.
#[test]
fn plan_bookkeeping_after_a_late_answer_keeps_it() {
    let mut s = opened();
    answer(&mut s, "m-progress", "先看代码。");
    tool_call(&mut s, "r1", "read", r#"{"path":"a"}"#);
    answer(&mut s, "m-final", "改好了，两处都通过验证。");
    tool_call(&mut s, "p1", "update_plan", r#"{"plan":"done"}"#);
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    assert_eq!(last_turn_end(&s).status, TurnEndStatus::Completed);
}

fn sub_agent_running(id: &str, role: &str) -> RuntimeEvent {
    RuntimeEvent::SubAgentUpdated {
        id: id.into(),
        nickname: id.into(),
        role: role.into(),
        title: None,
        done: false,
        ok: false,
        detail: "working".into(),
        profile_id: None,
        profile_role: None,
        read_only: true,
        agent: None,
        contribution: None,
        outcome: None,
        stop: None,
        limit: None,
        background: None,
        scope: Vec::new(),
    }
}

/// C4: an outcome that already says something went wrong keeps saying it. This
/// rule replaces a false "done", never a true "failed" or "incomplete".
#[test]
fn a_failing_outcome_is_not_rewritten_by_the_missing_answer_rule() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnIncomplete {
            reason: "预算用尽".into(),
        }),
    );
    assert_eq!(last_turn_end(&s).status, TurnEndStatus::Incomplete);

    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnFailed {
            error: "provider closed".into(),
            failure: None,
            recovery: None,
        }),
    );
    assert_eq!(last_turn_end(&s).status, TurnEndStatus::Failed);
}

#[test]
fn answer_end_is_distinct_from_verified_task_completion() {
    let mut s = state();
    answer(&mut s, "m-final", "答完了。");
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnAnswered));

    assert_eq!(s.status, RuntimeStatus::Idle);
    assert!(matches!(
        s.transcript.items().last(),
        Some(TranscriptItem::TurnEnd(end)) if end.status == TurnEndStatus::Answered
    ));
}

/// The bad-dogfood regression at the client: a turn that ended with the model's
/// own text — which itself said the work was unfinished and left the plan open —
/// must not render the completion verdict "✓ 任务已完成". The receipt leads with
/// the turn's own end state ("✓ 回答结束"), never with a task verdict.
#[test]
fn an_answered_turn_with_an_open_plan_does_not_claim_task_completion() {
    let mut s = busy_state();
    stale_open_plan(&mut s);
    answer(
        &mut s,
        "m-final",
        "A3/A4 未完成；D/F clean-room 未完成；H 仅部分完成。",
    );
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnAnswered));

    let screen = rendered(&mut s, 120, 40);
    let zh = leveler_tui::Locale::Zh.text();
    assert!(
        screen.contains(zh.turn_end_answered),
        "the turn's own end state is named: {screen}"
    );
    assert!(
        !screen.contains(zh.turn_end_completed),
        "an answered turn is not a completion claim: {screen}"
    );
    // The open plan is not erased: it is archived into history as the
    // reconciliation signal the next turn (or the user) works from.
    use leveler_client_protocol::PlanStepStatus as P;
    let plan = historical_plans(&s)
        .into_iter()
        .next()
        .expect("the open plan must stay visible in history");
    assert_eq!(plan.steps.len(), 9);
    assert_eq!(
        plan.steps.iter().filter(|st| st.status == P::Done).count(),
        5,
        "no step is fabricated as done"
    );
}

#[test]
fn truncated_turn_is_visible_but_leaves_input_available() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnTruncated {
            error: "达到输出上限".into(),
        }),
    );

    assert_eq!(s.status, RuntimeStatus::Idle);
    assert!(matches!(
        s.transcript
            .items()
            .iter()
            .rev()
            .find(|item| matches!(item, TranscriptItem::TurnEnd(_))),
        Some(TranscriptItem::TurnEnd(end)) if end.status == TurnEndStatus::Truncated
    ));
    assert!(
        s.notification.is_none(),
        "the durable truncation reason must not be duplicated as a notification"
    );
}

#[test]
fn resize_updates_size() {
    let mut s = state();
    reduce(&mut s, Action::Resize(120, 40));
    assert_eq!(s.size, (120, 40));
}

// ---- Phase 2: overlays, pickers, approval, slash ---------------------------

fn opened() -> AppState {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(),
        }),
    );
    s
}

fn opened_at_state_root(root: &std::path::Path) -> AppState {
    let mut s = state_with_draft(Some(root.join("state").join("draft.txt")));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(),
        }),
    );
    s
}

/// A complete capture under the state root the handler validates against.
fn complete_capture(root: &std::path::Path, id: &str, text: &str) -> std::path::PathBuf {
    let directory = root.join("state").join("shell-output").join("s1").join(id);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("stdout.log"), text).unwrap();
    std::fs::write(directory.join("stderr.log"), "").unwrap();
    std::fs::write(directory.join("combined.log"), text).unwrap();
    for stream in ["stdout", "stderr", "combined"] {
        std::fs::write(
            directory.join(format!("{stream}.meta.json")),
            "{\"complete\":true}\n",
        )
        .unwrap();
    }
    std::fs::canonicalize(&directory).unwrap()
}

fn typed(s: &mut AppState, text: &str) -> Vec<Effect> {
    let mut last = Vec::new();
    for ch in text.chars() {
        last = reduce(s, key(KeyCode::Char(ch)));
    }
    last
}

fn approval_req() -> UiApprovalRequest {
    UiApprovalRequest {
        grant: None,
        requires_human_consent: false,
        id: ApprovalId::new("r1"),
        tool: "run_command".into(),
        summary: "git push".into(),
        command: Some("git push".into()),
        risks: vec!["将访问网络".into()],
        reason_code: None,
        call_id: None,
        always_persists: true,
    }
}

#[test]
fn slash_rename_sends_only_the_display_title() {
    let mut s = opened();
    typed(&mut s, "/rename Quarterly plan");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(
        effects,
        vec![Effect::Send(ClientCommand::RenameSession {
            session_id: SessionId::new("s1"),
            name: "Quarterly plan".into(),
        })]
    );
}

#[test]
fn slash_rename_without_a_title_explains_the_usage() {
    let mut s = opened();
    typed(&mut s, "/rename");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty());
    assert!(
        s.notification
            .as_ref()
            .is_some_and(|notice| notice.message.contains("/rename <")),
        "the empty form must explain its argument"
    );
}

#[test]
fn slash_model_opens_picker_and_is_not_sent() {
    let mut s = opened();
    typed(&mut s, "/model");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        effects.is_empty(),
        "slash command must not be sent to runtime"
    );
    assert!(matches!(s.overlay, Some(Overlay::ModelPicker(_))));
    assert!(s.composer.is_empty());
}

/// D10/D11: `/model <ref>` takes effect for THIS session; the global default
/// is a separate explicit form. Both validate against the runtime's catalog.
#[test]
fn slash_model_argument_switches_the_session_and_default_is_explicit() {
    let mut s = opened();
    s.available_models =
        vec![leveler_client_protocol::ModelRef::parse("mock/m").expect("model ref")];
    typed(&mut s, "/model mock/m");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::SendTracked { command: ClientCommand::SelectModel { model, .. }, .. }]
                if model.to_string() == "mock/m"
        ),
        "{effects:?}"
    );

    typed(&mut s, "/model default mock/m");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::SendTracked { command: ClientCommand::SetDefaultModel { model, .. }, .. }]
                if model.to_string() == "mock/m"
        ),
        "{effects:?}"
    );

    typed(&mut s, "/model mock/unknown");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "an unavailable model is not sent");
    assert!(
        s.notification
            .as_ref()
            .is_some_and(|notice| notice.message.contains("不可用"))
    );
}

#[test]
fn slash_permission_argument_applies_and_rejects_unknown_values() {
    let mut s = opened();
    typed(&mut s, "/permission full");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::SetPermissionProfile {
                mode: leveler_client_protocol::PermissionProfile::FullAccess,
                ..
            })]
        ),
        "{effects:?}"
    );

    typed(&mut s, "/permission nonsense");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty());
    assert!(
        s.notification
            .as_ref()
            .is_some_and(|notice| notice.message.contains("/permission")),
        "{:?}",
        s.notification
    );
}

#[test]
fn slash_permission_contract_adopts_only_v2_and_keeps_the_tier() {
    let mut s = opened();
    let tier = s.mode;
    typed(&mut s, "/permission-contract v2");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::SetPermissionProfile {
                mode,
                contract: Some(leveler_client_protocol::PermissionContract::V2),
                ..
            })] if *mode == tier
        ),
        "{effects:?}"
    );

    // V1 cannot be selected through this command: the tier is unchanged and
    // the only contract it adopts is V2, so a typo asks instead of mutating.
    typed(&mut s, "/permission-contract v1");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty());
    assert!(
        s.notification
            .as_ref()
            .is_some_and(|notice| notice.message.contains("/permission-contract")),
        "{:?}",
        s.notification
    );
}

fn glm5() -> leveler_client_protocol::ModelRef {
    leveler_client_protocol::ModelRef::parse("glm/5").unwrap()
}

fn pending_switch(
    model: leveler_client_protocol::ModelRef,
) -> leveler_client_protocol::UiModelSwitch {
    leveler_client_protocol::UiModelSwitch {
        model,
        state: leveler_client_protocol::UiModelSwitchState::Pending,
        rejection: None,
    }
}

fn rejected_switch(
    model: leveler_client_protocol::ModelRef,
    rejection: leveler_client_protocol::UiModelSwitchRejection,
) -> leveler_client_protocol::UiModelSwitch {
    leveler_client_protocol::UiModelSwitch {
        model,
        state: leveler_client_protocol::UiModelSwitchState::Rejected,
        rejection: Some(rejection),
    }
}

fn tracked_model_command(
    effects: &[Effect],
) -> (ClientCommand, leveler_client_protocol::CommandId) {
    match effects {
        [
            Effect::SendTracked {
                command,
                command_id,
            },
        ] => (command.clone(), command_id.clone()),
        other => panic!("expected one tracked command, got {other:?}"),
    }
}

#[test]
fn model_picker_confirm_switches_the_session() {
    let mut s = opened();
    typed(&mut s, "/model");
    reduce(&mut s, key(KeyCode::Enter)); // open picker
    // Two models (not searchable): quick-select the 2nd → glm/5.
    let effects = reduce(&mut s, key(KeyCode::Char('2')));
    // `/model` is one product action across clients: switch THIS session.
    // Changing the global default is the separate `/model default <ref>`.
    let (command, command_id) = tracked_model_command(&effects);
    assert_eq!(
        command,
        ClientCommand::SelectModel {
            session_id: SessionId::new("s1"),
            model: glm5(),
        }
    );
    assert!(s.overlay.is_none());
    // The label keeps the runtime's committed model until `SessionUpdated`
    // names the choice; the client does not claim a switch it has not seen.
    assert_eq!(s.model_label, "deepseek/v3");
    let pending = s.pending_model.as_ref().expect("pending choice");
    assert_eq!(pending.model, glm5());
    assert_eq!(pending.session_id, SessionId::new("s1"));
    assert_eq!(
        pending.command_id, command_id,
        "the pending choice is bound to the exact command"
    );
    let note = s.notification.as_ref().expect("switch-in-flight notice");
    assert!(note.message.contains("glm/5"), "{}", note.message);
    assert!(
        !note.message.contains("已切换"),
        "the client must not claim the switch happened before the runtime confirms: {}",
        note.message
    );
}

/// The runtime's own row settles a pending switch while the session is idle:
/// the label moves and the success notice replaces the in-flight one.
#[test]
fn session_updated_settles_a_pending_model_switch() {
    let mut s = opened();
    typed(&mut s, "/model");
    reduce(&mut s, key(KeyCode::Enter)); // open picker
    reduce(&mut s, key(KeyCode::Char('2'))); // confirm glm/5
    assert_eq!(s.model_label, "deepseek/v3");

    let mut confirmed = snapshot();
    confirmed.configured_model = Some(glm5());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated { session: confirmed }),
    );

    assert_eq!(s.model_label, "glm/5");
    assert_eq!(s.pending_model, None);
    let note = s.notification.as_ref().expect("switch-confirmed notice");
    assert!(
        note.message.contains("已切换") && note.message.contains("glm/5"),
        "{}",
        note.message
    );
}

/// A rejection rolls the pending choice back, but ONLY the rejected command's
/// own answer may do that. Another command failing in the same session says
/// nothing about a model switch the runtime has not answered yet.
#[test]
fn a_rejected_model_switch_rolls_back_the_pending_choice() {
    let mut s = opened();
    typed(&mut s, "/model");
    reduce(&mut s, key(KeyCode::Enter));
    let effects = reduce(&mut s, key(KeyCode::Char('2')));
    let (command, command_id) = tracked_model_command(&effects);
    assert!(s.pending_model.is_some());

    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::CommandRejected {
            command,
            command_id,
            message: "version conflict: resync required".into(),
            snapshot: Some(Box::new(snapshot())),
        }),
    );

    assert_eq!(s.model_label, "deepseek/v3");
    assert_eq!(s.pending_model, None);
    let note = s.notification.as_ref().expect("rejection notice");
    assert!(
        note.message.contains("version conflict"),
        "{}",
        note.message
    );
}

/// A DIFFERENT command's rejection must not erase the pending choice.
#[test]
fn another_commands_rejection_does_not_clear_a_pending_model_switch() {
    let mut s = opened();
    typed(&mut s, "/model");
    reduce(&mut s, key(KeyCode::Enter));
    reduce(&mut s, key(KeyCode::Char('2')));
    let pending_before = s.pending_model.clone().expect("pending choice");

    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::CommandRejected {
            command_id: leveler_client_protocol::CommandId::generate(),
            command: ClientCommand::RenameSession {
                session_id: SessionId::new("s1"),
                name: "new name".into(),
            },
            message: "session is busy".into(),
            snapshot: Some(Box::new(snapshot())),
        }),
    );

    assert_eq!(
        s.pending_model,
        Some(pending_before),
        "an unrelated command's failure must not settle the model choice"
    );
}

/// An UNKNOWN outcome is reported only for the command that carried the
/// choice; another command's silence leaves the pending switch alone.
#[test]
fn another_commands_unknown_outcome_does_not_claim_a_model_switch_outcome() {
    let mut s = opened();
    typed(&mut s, "/model");
    reduce(&mut s, key(KeyCode::Enter));
    reduce(&mut s, key(KeyCode::Char('2')));
    let pending_before = s.pending_model.clone().expect("pending choice");

    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::CommandUncertain {
            command_id: leveler_client_protocol::CommandId::generate(),
            command: ClientCommand::RenameSession {
                session_id: SessionId::new("s1"),
                name: "new name".into(),
            },
            snapshot: None,
        }),
    );

    assert_eq!(s.pending_model, Some(pending_before));
    assert!(
        !s.notification
            .as_ref()
            .is_some_and(|notice| notice.message.contains("切换请求结果未知")),
        "another command's unknown outcome must not be reported as the switch's: {:?}",
        s.notification
    );
}

/// The EXECUTING model is not a confirmation of a new setting. Re-selecting
/// the model the live turn is already sending to (A→B→A) must wait for the
/// runtime's committed row, or the client claims a choice the runtime never
/// applied.
#[test]
fn the_executing_model_does_not_confirm_a_pending_choice() {
    let mut s = opened();
    typed(&mut s, "/model");
    reduce(&mut s, key(KeyCode::Enter));
    // The committed model is deepseek/v3; the person re-selects the LIVE
    // turn's model by choosing v3 again (the fixture's `model`).
    // Quick-select #1 = deepseek/v3.
    let effects = reduce(&mut s, key(KeyCode::Char('1')));
    let (_command, _id) = tracked_model_command(&effects);
    assert!(s.pending_model.is_some());

    // A snapshot whose EXECUTING model matches the pending choice but whose
    // committed row does not: nothing was applied.
    let mut stale = snapshot();
    stale.model = Some(leveler_client_protocol::ModelRef::parse("deepseek/v3").unwrap());
    stale.configured_model = Some(glm5());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated { session: stale }),
    );

    assert!(
        s.pending_model.is_some(),
        "the executing model is not the committed row and cannot confirm the choice"
    );
}

/// A snapshot from ANOTHER session cannot settle this session's pending
/// switch, even when it names the same model.
#[test]
fn another_sessions_snapshot_cannot_confirm_the_pending_choice() {
    let mut s = opened();
    typed(&mut s, "/model");
    reduce(&mut s, key(KeyCode::Enter));
    reduce(&mut s, key(KeyCode::Char('2')));
    assert!(s.pending_model.is_some());

    let mut other = snapshot();
    other.id = SessionId::new("s2");
    other.configured_model = Some(glm5());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated { session: other }),
    );

    // Opening another session moves the view; the pending choice for s1 is
    // not settled by s2's row.
    assert!(
        s.pending_model.is_some(),
        "another session cannot settle it"
    );
}

/// Consecutive switches keep the LATEST choice: an answer naming the
/// superseded middle choice must not settle it or announce a switch.
#[test]
fn consecutive_switches_keep_the_latest_choice() {
    let mut s = opened();
    typed(&mut s, "/model");
    reduce(&mut s, key(KeyCode::Enter));
    reduce(&mut s, key(KeyCode::Char('2'))); // glm/5
    typed(&mut s, "/model deepseek/v3");
    let (_, latest_id) = tracked_model_command(&reduce(&mut s, key(KeyCode::Enter)));

    let pending = s
        .pending_model
        .as_ref()
        .expect("the latest choice is pending");
    assert_eq!(pending.command_id, latest_id);
    assert_eq!(
        pending.model,
        leveler_client_protocol::ModelRef::parse("deepseek/v3").unwrap()
    );

    // A late snapshot naming the superseded choice (glm/5) does not settle it.
    let mut middle = snapshot();
    middle.configured_model = Some(glm5());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated { session: middle }),
    );
    assert!(
        s.pending_model.is_some(),
        "the superseded choice must not settle the latest one"
    );
}

/// While a turn runs, a committed choice is reported as what it is: the next
/// model request will use it. The executing model has not changed yet.
#[test]
fn a_committed_switch_while_running_reports_the_next_request_boundary() {
    let mut s = opened();
    // A live turn's status comes from its own events; SessionUpdated carries
    // the model facts. This client is watching a running turn.
    s.status = RuntimeStatus::Busy;

    typed(&mut s, "/model");
    reduce(&mut s, key(KeyCode::Enter));
    reduce(&mut s, key(KeyCode::Char('2'))); // glm/5

    // The runtime committed glm/5; the live turn still executes deepseek/v3.
    let mut confirmed = snapshot();
    confirmed.status = "running".to_string();
    confirmed.configured_model = Some(glm5());
    confirmed.model_switch = Some(pending_switch(glm5()));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated { session: confirmed }),
    );

    assert_eq!(
        s.pending_model, None,
        "the committed row settles the choice"
    );
    assert_eq!(
        s.model_label, "glm/5",
        "the picker shows the committed choice"
    );
    assert!(
        s.model_switch_waiting(),
        "the running turn has not adopted it yet"
    );
    let note = s.notification.as_ref().expect("waiting notice");
    assert!(
        note.message.contains("将在下一次模型请求时切换") && note.message.contains("glm/5"),
        "{}",
        note.message
    );
    assert!(
        !note.message.contains("已切换"),
        "a committed choice is not an executed one: {}",
        note.message
    );
}

/// The running turn actually adopting the committed model is its own fact:
/// the runtime's snapshot now names the new model for the live turn.
#[test]
fn the_running_turn_adopting_the_choice_announces_the_switch() {
    let mut s = opened();
    // A committed switch waiting for the boundary.
    s.status = RuntimeStatus::Busy;
    let mut waiting = snapshot();
    waiting.status = "running".to_string();
    waiting.configured_model = Some(glm5());
    waiting.model_switch = Some(pending_switch(glm5()));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated { session: waiting }),
    );
    assert!(s.model_switch_waiting());

    // The next request boundary was crossed: the executing model is the choice.
    let mut adopted = snapshot();
    adopted.status = "running".to_string();
    adopted.model = Some(glm5());
    adopted.configured_model = Some(glm5());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated { session: adopted }),
    );

    assert!(!s.model_switch_waiting());
    let note = s.notification.as_ref().expect("switch notice");
    assert!(
        note.message.contains("已切换") && note.message.contains("glm/5"),
        "{}",
        note.message
    );
}

/// A rejected live switch is an explicit result for this turn: the wait ends,
/// the committed choice stays, and the client never claims it switched.
#[test]
fn a_rejected_live_switch_clears_the_wait_and_keeps_the_committed_choice() {
    let mut s = opened();
    s.status = RuntimeStatus::Busy;
    let mut waiting = snapshot();
    waiting.status = "running".to_string();
    waiting.configured_model = Some(glm5());
    waiting.model_switch = Some(pending_switch(glm5()));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated { session: waiting }),
    );
    assert!(s.model_switch_waiting());

    let mut rejected = snapshot();
    rejected.status = "running".to_string();
    rejected.configured_model = Some(glm5());
    rejected.model_switch = Some(rejected_switch(
        glm5(),
        leveler_client_protocol::UiModelSwitchRejection::ToolCallingUnsupported,
    ));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated { session: rejected }),
    );

    assert!(!s.model_switch_waiting(), "a rejection ends the wait");
    assert_eq!(s.model_label, "glm/5", "the committed choice stays shown");
    assert_eq!(s.configured_model, Some(glm5()));
    let note = s.notification.as_ref().expect("rejection notice");
    assert!(
        note.message.contains("模型未切换") && note.message.contains("工具调用"),
        "{}",
        note.message
    );
    assert!(
        !note.message.contains("已切换"),
        "a rejection must never announce a successful switch: {}",
        note.message
    );

    // A later structured abandonment (turn ended) neither announces success.
    let mut done = snapshot();
    done.status = "completed".to_string();
    done.configured_model = Some(glm5());
    done.model = Some(glm5());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated { session: done }),
    );
    assert!(
        !s.notification
            .as_ref()
            .is_some_and(|notice| notice.message.contains("已切换")),
        "the turn ended without adopting the rejected choice: {:?}",
        s.notification
    );
}

/// `configured_model != model` alone is not a waiting state: only the
/// runtime's structured pending state is.
#[test]
fn differing_models_without_structured_state_are_not_waiting() {
    let mut s = opened();
    s.status = RuntimeStatus::Busy;
    let mut snapshot = snapshot();
    snapshot.status = "running".to_string();
    snapshot.configured_model = Some(glm5());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated { session: snapshot }),
    );
    assert!(
        !s.model_switch_waiting(),
        "the client must not infer a wait from the two model fields"
    );
}

#[test]
fn slash_popup_down_arrow_selects_and_tab_completes() {
    let mut s = opened();
    typed(&mut s, "/"); // popup lists all commands
    reduce(&mut s, key(KeyCode::Down)); // move highlight from /model to /permission
    assert_eq!(s.slash_selected, 1);
    reduce(&mut s, key(KeyCode::Tab)); // complete to the highlighted command
    assert_eq!(s.composer.text(), "/permission ");
    assert_eq!(s.slash_selected, 0, "selection resets after completing");
}

/// Typing `/mode` still lists `/model` + `/permission` (mode is an alias);
/// ↑/↓ must move selection (regression: popup rendered without a highlight).
#[test]
fn mode_prefix_popup_allows_up_down_selection() {
    let mut s = opened();
    typed(&mut s, "/mode");
    let matches = leveler_tui::screen::visible_slash_popup(&s);
    assert!(
        matches.len() >= 2,
        "expected /model and /permission under prefix /mode, got {matches:?}"
    );
    assert_eq!(matches[0].0, "/model");
    assert_eq!(matches[1].0, "/permission");
    assert_eq!(s.slash_selected, 0);

    reduce(&mut s, key(KeyCode::Down));
    assert_eq!(s.slash_selected, 1, "Down must highlight /permission");
    reduce(&mut s, key(KeyCode::Up));
    assert_eq!(s.slash_selected, 0, "Up must return to /model");
    reduce(&mut s, key(KeyCode::Down));
    reduce(&mut s, key(KeyCode::Tab));
    assert_eq!(
        s.composer.text(),
        "/permission ",
        "Tab completes the highlighted /permission row"
    );
}

#[test]
fn at_file_popup_filters_candidates_and_tab_inserts_the_selected_path() {
    let mut s = opened();
    s.file_candidates = vec![
        "src/main.rs".into(),
        "src/model.rs".into(),
        "tests/main_test.rs".into(),
    ];
    typed(&mut s, "请检查 @src/ma");

    reduce(&mut s, key(KeyCode::Tab));

    assert_eq!(s.composer.text(), "请检查 @src/main.rs ");
}

#[test]
fn at_file_popup_enter_completes_then_second_enter_submits_once() {
    let mut s = opened();
    s.file_candidates = vec!["src/main.rs".into()];
    typed(&mut s, "@src/mai");

    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        effects.is_empty(),
        "first Enter only completes: {effects:?}"
    );
    assert_eq!(s.composer.text(), "@src/main.rs ");

    // The completed mention is done: the popup closes and the next Enter
    // submits (composer cleared) instead of re-completing the same path.
    assert!(
        leveler_tui::screen::visible_file_popup(&s).is_empty(),
        "completed mention must close the popup"
    );
    reduce(&mut s, key(KeyCode::Enter));
    assert!(
        s.composer.is_empty(),
        "second Enter must submit the mention once, got {:?}",
        s.composer.text()
    );
    assert!(
        s.transcript.items().iter().any(|item| matches!(
            item,
            TranscriptItem::User(text) if text.trim() == "@src/main.rs"
        )),
        "the submitted mention must land in the transcript exactly once"
    );
}

#[test]
fn at_file_popup_tab_completes_then_second_tab_does_not_reinsert() {
    let mut s = opened();
    s.file_candidates = vec!["src/main.rs".into()];
    typed(&mut s, "@src/mai");

    reduce(&mut s, key(KeyCode::Tab));
    assert_eq!(s.composer.text(), "@src/main.rs ");

    reduce(&mut s, key(KeyCode::Tab));
    assert_eq!(
        s.composer.text(),
        "@src/main.rs ",
        "a completed mention must not be completed again"
    );
}

#[test]
fn completed_file_mention_hides_the_popup() {
    let mut s = opened();
    s.file_candidates = vec!["src/main.rs".into()];
    typed(&mut s, "@src/main.rs ");

    assert!(leveler_tui::screen::visible_file_popup(&s).is_empty());
}

#[test]
fn finished_file_mention_followed_by_prose_hides_the_popup() {
    let mut s = opened();
    s.file_candidates = vec!["src/main.rs".into()];
    typed(&mut s, "@src/main.rs some text");

    assert!(
        leveler_tui::screen::visible_file_popup(&s).is_empty(),
        "a finished mention followed by prose must not reopen the popup"
    );
}

#[test]
fn multi_mention_targets_only_the_token_before_the_cursor() {
    let mut s = opened();
    s.file_candidates = vec!["src/main.rs".into(), "src/lib.rs".into()];
    typed(&mut s, "@src/main.rs @src/li");

    let popup = leveler_tui::screen::visible_file_popup(&s);
    assert_eq!(popup, vec!["src/lib.rs"]);

    // Only the second, still-active mention is replaced in place.
    reduce(&mut s, key(KeyCode::Tab));
    assert_eq!(s.composer.text(), "@src/main.rs @src/lib.rs ");
}

#[test]
fn file_mention_popup_is_cursor_aware() {
    let mut s = opened();
    s.file_candidates = vec!["src/main.rs".into()];
    typed(&mut s, "@src/main.rs some text");

    // Cursor at the end (plain text): no active `@` token.
    assert!(leveler_tui::screen::visible_file_popup(&s).is_empty());

    // Move the cursor back into an unfinished `@` token and the popup returns.
    s.composer.replace("@src/mai some text");
    for _ in 0.." some text".chars().count() {
        reduce(&mut s, key(KeyCode::Left));
    }
    assert_eq!(
        leveler_tui::screen::visible_file_popup(&s),
        vec!["src/main.rs"]
    );
}

#[test]
fn at_in_a_shell_escape_is_not_a_file_mention() {
    let mut s = opened();
    s.file_candidates = vec!["src/main.rs".into()];
    typed(&mut s, "!echo @src/main.rs");

    assert!(
        leveler_tui::screen::visible_file_popup(&s).is_empty(),
        "shell `!` owns the `@`, not the file index"
    );
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::RunInteractiveShell { command, .. })]
                if command == "echo @src/main.rs"
        ),
        "Enter must run the shell command, not complete a file mention: {effects:?}"
    );
}

#[test]
fn typing_at_requests_the_repository_file_index_once() {
    let mut s = opened();

    let first = reduce(&mut s, key(KeyCode::Char('@')));
    let second = reduce(&mut s, key(KeyCode::Char('s')));

    assert_eq!(
        first,
        vec![Effect::LoadFileCandidates {
            repository: "/repo".into()
        }]
    );
    assert!(second.is_empty(), "the index request must be deduplicated");

    reduce(
        &mut s,
        Action::FileCandidatesLoaded(vec!["src/lib.rs".into()]),
    );
    assert_eq!(
        leveler_tui::screen::visible_file_popup(&s),
        vec!["src/lib.rs"]
    );
}

#[test]
fn slash_popup_esc_dismisses_without_submitting() {
    let mut s = opened();
    typed(&mut s, "/");
    assert!(
        !leveler_tui::screen::visible_slash_popup(&s).is_empty(),
        "typing / should open the popup"
    );
    let effects = reduce(&mut s, key(KeyCode::Esc));
    assert!(effects.is_empty(), "Esc must not submit a command");
    assert!(
        leveler_tui::screen::visible_slash_popup(&s).is_empty(),
        "Esc should hide the slash popup"
    );
    // Draft stays so the user can keep editing if they want.
    assert_eq!(s.composer.text(), "/");
    // Next keystroke brings the popup back.
    reduce(&mut s, key(KeyCode::Char('h')));
    assert!(
        !leveler_tui::screen::visible_slash_popup(&s).is_empty(),
        "editing after dismiss should re-open the popup"
    );
}

#[test]
fn typing_resets_slash_selection() {
    let mut s = opened();
    typed(&mut s, "/");
    reduce(&mut s, key(KeyCode::Down));
    reduce(&mut s, key(KeyCode::Char('d')));
    assert_eq!(s.slash_selected, 0, "filtering resets the highlight");
}

#[test]
fn mode_picker_confirm_sends_set_permission_profile() {
    let mut s = opened();
    typed(&mut s, "/mode");
    reduce(&mut s, key(KeyCode::Enter)); // open picker
    let effects = reduce(&mut s, key(KeyCode::Char('1'))); // Plan
    assert_eq!(
        effects,
        vec![Effect::Send(ClientCommand::SetPermissionProfile {
            session_id: SessionId::new("s1"),
            mode: PermissionProfile::RequestApproval,
            contract: None,
        })]
    );
    assert_eq!(
        s.mode,
        PermissionProfile::Assisted,
        "the chip waits for SessionUpdated, not the keystroke"
    );
    assert!(s.overlay.is_none());
}

#[test]
fn approval_request_opens_overlay() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ApprovalRequested {
            request: approval_req(),
        }),
    );
    assert!(matches!(s.overlay, Some(Overlay::Approval(_))));
}

/// An approval sits in the composer slot. The conversation above it is what
/// the reader is judging, so page keys and a wheel over that viewport still
/// move it. The approval keeps Enter / Esc / arrows.
fn conversation_parked_under_approval() -> AppState {
    let mut s = opened();
    s.size = (100, 40);
    for i in 0..40 {
        s.transcript.push_user(format!("上文 {i}"));
    }
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ApprovalRequested {
            request: approval_req(),
        }),
    );
    s.conv.rect = Some((1, 3, 96, 12));
    s.conv.auto_scroll = false;
    s.conv.scroll = 30;
    s
}

#[test]
fn page_up_scrolls_while_approval_is_open() {
    let mut s = conversation_parked_under_approval();
    let effects = reduce(&mut s, key(KeyCode::PageUp));
    assert!(
        effects.is_empty(),
        "a page key must not decide: {effects:?}"
    );
    assert!(s.conv.scroll < 30, "PageUp must leave the parked offset");
    assert!(!s.conv.auto_scroll);
    assert!(matches!(s.overlay, Some(Overlay::Approval(_))));
    // The page key must not also move the approval cursor off Allow once.
    let decided = reduce(&mut s, key(KeyCode::Enter));
    assert_send_interaction(
        &decided,
        ClientCommand::ApprovalDecision {
            request_id: ApprovalId::new("r1"),
            decision: ApprovalDecision::ApproveOnce,
            session_id: SessionId::new("s1"),
        },
        PendingInteraction::Approval(approval_req()),
    );
}

#[test]
fn wheel_scrolls_while_approval_is_open() {
    use crossterm::event::{MouseEvent, MouseEventKind};
    let mut s = conversation_parked_under_approval();
    reduce(
        &mut s,
        Action::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 10,
            row: 8,
            modifiers: KeyModifiers::empty(),
        }),
    );
    assert!(
        s.conv.scroll < 30,
        "a wheel over the conversation must scroll it"
    );
    assert!(!s.conv.auto_scroll);
    assert!(matches!(s.overlay, Some(Overlay::Approval(_))));
}

#[test]
fn wheel_on_the_approval_stays_put_while_approval_is_open() {
    use crossterm::event::{MouseEvent, MouseEventKind};
    let mut s = conversation_parked_under_approval();
    // Below the published conversation rect: this is the approval card.
    reduce(
        &mut s,
        Action::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 10,
            row: 30,
            modifiers: KeyModifiers::empty(),
        }),
    );
    assert_eq!(s.conv.scroll, 30);
    assert!(matches!(s.overlay, Some(Overlay::Approval(_))));
}

#[test]
fn page_up_still_scrolls_while_clarification_is_open() {
    let mut s = clarification_open();
    s.size = (100, 40);
    for i in 0..40 {
        s.transcript.push_user(format!("上文 {i}"));
    }
    s.conv.rect = Some((1, 3, 96, 12));
    s.conv.auto_scroll = false;
    s.conv.scroll = 30;
    reduce(&mut s, key(KeyCode::PageUp));
    assert!(
        s.conv.scroll < 30,
        "PageUp must keep reaching the conversation"
    );
    assert!(matches!(s.overlay, Some(Overlay::Clarification(_))));
}

#[test]
fn wheel_scrolls_while_clarification_is_open() {
    use crossterm::event::{MouseEvent, MouseEventKind};
    let mut s = clarification_open();
    s.conv.rect = Some((1, 3, 96, 12));
    s.conv.auto_scroll = false;
    s.conv.scroll = 30;
    reduce(
        &mut s,
        Action::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 10,
            row: 8,
            modifiers: KeyModifiers::empty(),
        }),
    );
    assert!(
        s.conv.scroll < 30,
        "a wheel over the conversation must scroll it"
    );
    assert!(matches!(s.overlay, Some(Overlay::Clarification(_))));
}

#[test]
fn arrows_still_choose_while_approval_is_open() {
    let mut s = conversation_parked_under_approval();
    reduce(&mut s, key(KeyCode::Down));
    assert_eq!(s.conv.scroll, 30, "↓ chooses a row, it does not scroll");
    let decided = reduce(&mut s, key(KeyCode::Enter));
    assert_send_interaction(
        &decided,
        ClientCommand::ApprovalDecision {
            request_id: ApprovalId::new("r1"),
            decision: ApprovalDecision::ApproveSession,
            session_id: SessionId::new("s1"),
        },
        PendingInteraction::Approval(approval_req()),
    );
}

#[test]
fn reconnect_snapshot_restores_live_pending_interactions() {
    let mut s = state();
    let mut snap = snapshot();
    snap.pending_interactions = vec![
        leveler_client_protocol::UiPendingInteraction::Approval(approval_req()),
        leveler_client_protocol::UiPendingInteraction::Clarification(
            leveler_client_protocol::UiClarificationRequest::single(
                leveler_client_protocol::ClarificationId::new("c1"),
                "which?",
                vec!["a".into(), "b".into()],
            ),
        ),
    ];

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );

    assert!(matches!(s.overlay, Some(Overlay::Approval(_))));
    assert_eq!(s.pending_interactions.len(), 1);
}

#[test]
fn reconnect_snapshot_restores_running_turn_render_state() {
    let mut s = state();
    let mut snap = snapshot();
    snap.status = "running".to_string();
    snap.active_tools = vec![UiActiveToolCall {
        timing: None,
        elapsed_ms: 0,
        output_tail: String::new(),
        output_truncated: false,
        model_step: None,
        answer_effect: None,
        id: ToolCallId::new("tool-1"),
        name: "run_command".to_string(),
        arguments: r#"{"cmd":"cargo test"}"#.to_string(),
    }];
    snap.plan = Some(UiPlan {
        steps: vec![UiPlanStep {
            index: 0,
            description: "run tests".to_string(),
            status: leveler_client_protocol::PlanStepStatus::Running,
        }],
        state: Default::default(),
    });
    snap.checkpoints = vec![UiCheckpoint {
        id: leveler_client_protocol::CheckpointId::new("cp-1"),
        label: "before tests".to_string(),
        ordinal: 1,
    }];
    snap.completion_report = Some(UiCompletionReport {
        files_changed: 1,
        added: 2,
        removed: 0,
        success: true,
    });

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );

    assert_eq!(s.status, RuntimeStatus::Busy);
    assert_eq!(s.transcript.tool_calls().len(), 1);
    assert_eq!(s.transcript.tool_calls()[0].status, ToolStatus::Running);
    assert_eq!(s.plan.as_ref().unwrap().steps.len(), 1);
    assert_eq!(s.checkpoints.len(), 1);
    assert!(
        s.transcript
            .items()
            .iter()
            .any(|item| matches!(item, TranscriptItem::Completion(report) if report.success))
    );
}

#[test]
fn second_approval_queues_and_advances_after_first_resolved() {
    let mut s = opened();
    // First approval → becomes the active overlay.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ApprovalRequested {
            request: approval_req(),
        }),
    );
    // Second approval arrives while the first is unanswered → must not clobber it.
    let second = UiApprovalRequest {
        grant: None,
        requires_human_consent: false,
        id: ApprovalId::new("r2"),
        tool: "run_command".into(),
        summary: "rm -rf tmp".into(),
        command: Some("rm -rf tmp".into()),
        risks: vec![],
        reason_code: None,
        call_id: None,
        always_persists: true,
    };
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ApprovalRequested { request: second }),
    );

    // First is still the active overlay; second is parked in the queue.
    let Some(Overlay::Approval(ov)) = &s.overlay else {
        panic!("expected the first approval to stay active");
    };
    assert_eq!(ov.request.id, ApprovalId::new("r1"));
    assert_eq!(s.pending_interactions.len(), 1);

    // Answer the first (Enter → Allow once). The decision targets r1; the second
    // stays parked until the event loop confirms delivery (ACK), so a failed
    // send can restore the first overlay instead of losing both.
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_send_interaction(
        &effects,
        ClientCommand::ApprovalDecision {
            request_id: ApprovalId::new("r1"),
            decision: ApprovalDecision::ApproveOnce,
            session_id: SessionId::new("s1"),
        },
        PendingInteraction::Approval(approval_req()),
    );
    assert!(s.overlay.is_none(), "overlay waits for transport ACK");
    assert_eq!(s.pending_interactions.len(), 1);
    // Simulate successful delivery: promote the parked second approval.
    leveler_tui::reducer::overlay_keys::advance_overlay(&mut s);
    let Some(Overlay::Approval(ov)) = &s.overlay else {
        panic!("expected the second approval to become active after ACK");
    };
    assert_eq!(ov.request.id, ApprovalId::new("r2"));
    assert!(s.pending_interactions.is_empty());
}

#[test]
fn clarification_queues_behind_open_approval_and_both_get_answered() {
    use leveler_client_protocol::{ClarificationId, UiClarificationRequest};
    let mut s = opened();
    // An approval is showing…
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ApprovalRequested {
            request: approval_req(),
        }),
    );
    // …when a clarification arrives. It must park, not clobber the approval —
    // a clobbered approval's decision is never sent and the tool call hangs.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ClarificationRequested {
            request: UiClarificationRequest::single(
                ClarificationId::new("c1"),
                "选哪个方案？",
                vec![],
            ),
        }),
    );
    let Some(Overlay::Approval(ov)) = &s.overlay else {
        panic!("expected the approval to stay active");
    };
    assert_eq!(ov.request.id, ApprovalId::new("r1"));

    // Answering the approval emits a SendInteraction; promotion waits for ACK.
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_send_interaction(
        &effects,
        ClientCommand::ApprovalDecision {
            request_id: ApprovalId::new("r1"),
            decision: ApprovalDecision::ApproveOnce,
            session_id: SessionId::new("s1"),
        },
        PendingInteraction::Approval(approval_req()),
    );
    assert!(s.overlay.is_none());
    leveler_tui::reducer::overlay_keys::advance_overlay(&mut s);
    let Some(Overlay::Clarification(cov)) = &s.overlay else {
        panic!("expected the parked clarification to become active after ACK");
    };
    assert_eq!(cov.request.id, ClarificationId::new("c1"));

    // The clarification is answerable (Esc = skip with empty answer).
    let effects = reduce(&mut s, key(KeyCode::Esc));
    assert_send_interaction(
        &effects,
        ClientCommand::AnswerClarification {
            request_id: ClarificationId::new("c1"),
            answer: String::new(),
            session_id: Some(SessionId::new("s1")),

            attachments: Vec::new(),
        },
        PendingInteraction::Clarification {
            request: UiClarificationRequest::single(
                ClarificationId::new("c1"),
                "选哪个方案？",
                vec![],
            ),
            attachments: Vec::new(),
            draft: None,
        },
    );
    assert!(s.overlay.is_none());
}

#[test]
fn approval_enter_allows_once_by_default() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ApprovalRequested {
            request: approval_req(),
        }),
    );
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_send_interaction(
        &effects,
        ClientCommand::ApprovalDecision {
            request_id: ApprovalId::new("r1"),
            decision: ApprovalDecision::ApproveOnce,
            session_id: SessionId::new("s1"),
        },
        PendingInteraction::Approval(approval_req()),
    );
    assert!(s.overlay.is_none());
}

#[test]
fn approval_y_approves_once() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ApprovalRequested {
            request: approval_req(),
        }),
    );
    let effects = reduce(&mut s, key(KeyCode::Char('y')));
    assert_send_interaction(
        &effects,
        ClientCommand::ApprovalDecision {
            request_id: ApprovalId::new("r1"),
            decision: ApprovalDecision::ApproveOnce,
            session_id: SessionId::new("s1"),
        },
        PendingInteraction::Approval(approval_req()),
    );
}

#[test]
fn approval_ctrl_c_denies_safely() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ApprovalRequested {
            request: approval_req(),
        }),
    );
    let effects = reduce(&mut s, ctrl('c'));
    assert_send_interaction(
        &effects,
        ClientCommand::ApprovalDecision {
            request_id: ApprovalId::new("r1"),
            decision: ApprovalDecision::Deny,
            session_id: SessionId::new("s1"),
        },
        PendingInteraction::Approval(approval_req()),
    );
}

#[test]
fn approval_retry_reuses_the_same_command_id() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ApprovalRequested {
            request: approval_req(),
        }),
    );
    let first = reduce(&mut s, key(KeyCode::Enter));
    let first_id = match &first[0] {
        Effect::SendInteraction { command_id, .. } => command_id.clone(),
        other => panic!("expected SendInteraction, got {other:?}"),
    };
    // Simulate delivery-unknown restore: overlay back, sticky id retained.
    s.overlay = Some(Overlay::Approval(Box::new(
        leveler_tui::overlay::ApprovalOverlay::new(approval_req()),
    )));
    let second = reduce(&mut s, key(KeyCode::Enter));
    let second_id = match &second[0] {
        Effect::SendInteraction { command_id, .. } => command_id.clone(),
        other => panic!("expected SendInteraction, got {other:?}"),
    };
    assert_eq!(
        first_id, second_id,
        "retry must reuse CommandId for receipt dedup"
    );
}

#[test]
fn uncertain_interaction_completion_restores_overlay_and_sticky_id() {
    let mut s = opened();
    let request = approval_req();
    let request_key = format!("a:{}", request.id.as_str());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ApprovalRequested {
            request: request.clone(),
        }),
    );
    let first = reduce(&mut s, key(KeyCode::Enter));
    let command_id = match &first[0] {
        Effect::SendInteraction { command_id, .. } => command_id.clone(),
        other => panic!("expected SendInteraction, got {other:?}"),
    };
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::InteractionUncertain {
            key: request_key.clone(),
            restore: PendingInteraction::Approval(request),
            snapshot: None,
        }),
    );
    assert!(matches!(s.overlay, Some(Overlay::Approval(_))));
    // The notice says what is actually known: the choice may have arrived and
    // is still waiting, so it is sticky until that exact choice resolves.
    let notice = s.notification.as_ref().expect("uncertainty is shown");
    assert_eq!(notice.level, NotificationLevel::Error);
    assert_eq!(notice.message, s.t().interaction_uncertain_pending);
    assert_eq!(
        s.uncertain_interaction_key.as_deref(),
        Some(request_key.as_str())
    );

    // A different interaction's delivery proves nothing about this one.
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::InteractionDelivered {
            key: "a:other".to_string(),
        }),
    );
    assert!(
        s.notification.is_some(),
        "another choice's delivery must not clear a live risk"
    );

    let retry = reduce(&mut s, key(KeyCode::Enter));
    assert!(matches!(
        &retry[0],
        Effect::SendInteraction { command_id: retry_id, .. } if retry_id == &command_id
    ));

    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::InteractionDelivered {
            key: request_key.clone(),
        }),
    );
    assert!(
        s.notification.is_none(),
        "delivering this exact choice resolves the error: {:?}",
        s.notification
    );
    assert!(s.uncertain_interaction_key.is_none());
}

#[test]
fn whitespace_only_paste_is_inserted_as_text() {
    let mut s = opened();
    // The paste is still inserted (not treated as a submit), but control
    // characters never enter composer state: the tab expands to spaces at the
    // next 8-column stop, exactly what the terminal would paint.
    let effects = reduce(&mut s, Action::Paste(" \n\t".into()));
    assert!(effects.is_empty());
    assert_eq!(s.composer.take(), " \n        ");
}

#[test]
fn overlay_captures_keys_away_from_composer() {
    let mut s = opened();
    typed(&mut s, "/model");
    reduce(&mut s, key(KeyCode::Enter)); // open picker
    reduce(&mut s, key(KeyCode::Char('x'))); // would type 'x' if composer had focus
    assert!(s.composer.is_empty(), "overlay must capture key input");
}

fn clarification_open() -> AppState {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ClarificationRequested {
            request: leveler_client_protocol::UiClarificationRequest::single(
                leveler_client_protocol::ClarificationId::new("c1"),
                "把日志发我",
                vec![],
            ),
        }),
    );
    s
}

fn clarification_text(s: &AppState) -> String {
    match &s.overlay {
        Some(Overlay::Clarification(ov)) => ov.active_text().to_string(),
        other => panic!("expected a clarification, got {other:?}"),
    }
}

/// The answer field is the composer's editor, so the editing keys edit an
/// answer here too — and none of them falls through to the composer
/// underneath.
#[test]
fn the_clarification_field_edits_with_the_composer_editing_keys() {
    let mut s = clarification_open();
    typed(&mut s, "hello world");
    assert_eq!(clarification_text(&s), "hello world");

    reduce(&mut s, ctrl('w'));
    assert_eq!(clarification_text(&s), "hello ");
    reduce(&mut s, ctrl('a'));
    reduce(&mut s, ctrl('k'));
    assert_eq!(clarification_text(&s), "");
    assert!(
        s.composer.is_empty(),
        "an editing key never reaches the composer"
    );
}

/// A global binding is not reachable while the interaction owns the keys; the
/// interaction's own keys still work.
#[test]
fn a_clarification_keeps_editing_keys_from_global_bindings() {
    let mut s = clarification_open();
    let effects = reduce(&mut s, ctrl('s'));
    assert!(effects.is_empty(), "{effects:?}");
    assert!(
        matches!(s.overlay, Some(Overlay::Clarification(_))),
        "a global picker must not open behind the interaction: {:?}",
        s.overlay
    );
    typed(&mut s, "x");
    assert_eq!(clarification_text(&s), "x");
}

/// `Esc` resolves the interaction as a skip, and the global bindings it held
/// are back on the next key.
#[test]
fn global_bindings_return_after_the_clarification_closes() {
    let mut s = clarification_open();
    let effects = reduce(&mut s, key(KeyCode::Esc));
    assert!(!effects.is_empty(), "Esc resolves the interaction");
    assert!(s.overlay.is_none());
    typed(&mut s, "/model");
    reduce(&mut s, key(KeyCode::Enter));
    assert!(matches!(s.overlay, Some(Overlay::ModelPicker(_))));
}

#[test]
fn slash_new_starts_a_fresh_session() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserMessageAdded {
            message: UiMessage {
                id: MessageId::new("u1"),
                role: UiRole::User,
                text: "hi".into(),
                ordinal: None,
                kind: None,
                images: 0,
                image_refs: Vec::new(),
            },
        }),
    );
    assert!(!s.transcript.is_empty());
    // `/new` starts a NEW session on the FIRST press and leaves the previous
    // one in /sessions, so there is nothing to confirm and nothing to lose.
    typed(&mut s, "/new");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::NewSessionFor { .. })]
        ),
        "one /new must start a new session: {effects:?}"
    );
    assert!(
        !s.transcript.is_empty(),
        "the view must NOT clear before the host confirms: if creating the \
         session fails, an emptied screen is a lie about work that still exists"
    );

    // The switch happens when the host says it happened.
    let mut fresh = snapshot();
    fresh.id = SessionId::new("s-new");
    fresh.messages = vec![];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: fresh }),
    );
    assert!(
        s.transcript.is_empty(),
        "the view switches once SessionOpened arrives"
    );
}

/// Entry points closed by the command-surface closure. Each capability lives
/// elsewhere: `/new` (was `/clear`), `/collab plan`, `/<skill-name>`, Ctrl+V,
/// Ctrl+X Ctrl+E, Ctrl+T, Ctrl+C. `/skill` is not listed here: it is now the
/// prefix of the `/skills` inspector, so Enter completes it rather than
/// reporting it unknown. `/doctor` is no longer closed either: it opens the
/// local terminal diagnostics screen. The Memory 2.0 management verbs are
/// still closed, but `/memory` and `/remember` are live commands of the native
/// memory surface, so they are not "unknown".
#[test]
fn closed_commands_are_unknown_and_send_nothing() {
    for command in [
        "/clear",
        "/plan",
        "/skill demo please ship",
        "/paste",
        "/editor",
        "/tools",
        "/forget old-id",
        "/consolidate_memory",
    ] {
        let mut s = opened();
        s.composer.replace(command);
        let effects = reduce(&mut s, key(KeyCode::Enter));
        assert!(effects.is_empty(), "{command} must not act: {effects:?}");
        assert!(
            s.notification
                .as_ref()
                .is_some_and(|n| n.message.contains("未知命令")),
            "{command} must be reported as unknown: {:?}",
            s.notification
        );
        assert_eq!(s.active_screen, Screen::Conversation, "{command}");
        assert_eq!(s.composer.text(), command, "{command} draft is kept");
    }
}

/// The memory surface's four slash commands each name one runtime action.
/// `/memory` opens the page and asks for its counters; `/remember`, `/dream`
/// and `/flush` ask for exactly that action and create no model turn.
#[test]
fn memory_slash_commands_route_to_the_memory_surface() {
    let mut s = opened();
    s.composer.replace("/memory");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.active_screen, Screen::Memory);
    assert_eq!(effects.len(), 1, "{effects:?}");
    assert!(
        matches!(
            &effects[0],
            Effect::Send(ClientCommand::QueryMemory { session_id, query_id })
                if session_id == &s.session_id && query_id.is_some()
        ),
        "{effects:?}"
    );

    let mut s = opened();
    s.composer.replace("/remember Prefer terse answers");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(s.memory.action_query.is_some(), "the action is in flight");
    assert_eq!(effects.len(), 1, "{effects:?}");
    match &effects[0] {
        Effect::Send(ClientCommand::RememberMemory {
            content, query_id, ..
        }) => {
            assert_eq!(content, "Prefer terse answers");
            assert!(query_id.is_some());
        }
        other => panic!("expected RememberMemory, got {other:?}"),
    }

    let mut s = opened();
    s.composer.replace("/dream");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    match &effects[0] {
        Effect::Send(ClientCommand::RunMemoryDream { batch, .. }) => assert!(!batch),
        other => panic!("expected RunMemoryDream, got {other:?}"),
    }

    let mut s = opened();
    s.composer.replace("/dream batch");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    match &effects[0] {
        Effect::Send(ClientCommand::RunMemoryDream { batch, .. }) => assert!(batch),
        other => panic!("expected batch RunMemoryDream, got {other:?}"),
    }

    let mut s = opened();
    s.composer.replace("/flush");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(effects.len(), 1, "{effects:?}");
    assert!(
        matches!(
            &effects[0],
            Effect::Send(ClientCommand::FlushMemory { query_id, .. }) if query_id.is_some()
        ),
        "{effects:?}"
    );
}

#[test]
fn ctrl_v_attaches_the_clipboard_image() {
    let mut s = opened();
    let effects = reduce(&mut s, ctrl('v'));
    assert_eq!(
        effects,
        vec![Effect::Send(ClientCommand::AddClipboardImage {
            session_id: SessionId::new("s1"),
        })]
    );
    assert!(s.composer.is_empty(), "Ctrl+V must not type a 'v'");
}

/// With `/quit`, `/paste` and `/editor` gone, Help is where their keys are
/// discovered.
#[test]
fn help_lists_the_keys_that_replaced_closed_commands() {
    let mut s = opened();
    typed(&mut s, "/help");
    reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.active_screen, Screen::Help);
    // The catalog is the help document. A modal viewport can put the last
    // keyboard rows below the fold; selecting one scrolls it into the frame.
    let entries = s.help.matches(s.t());
    let catalog: String = entries
        .iter()
        .map(|entry| {
            format!(
                "{} ({}) {} {}",
                entry.binding,
                entry.aliases.join(", "),
                entry.description,
                entry.usage
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    for key_name in [
        "Ctrl+C",
        "Ctrl+V",
        "Ctrl+X Ctrl+E",
        "Ctrl+D/T/S",
        "Ctrl+R",
        "Ctrl+Z",
        "Ctrl+Y",
    ] {
        assert!(
            catalog.contains(key_name),
            "help must list {key_name}: {catalog}"
        );
    }
    let index = entries
        .iter()
        .position(|entry| entry.binding.contains("Ctrl+D/T/S"))
        .expect("Ctrl+D/T/S row");
    s.help.selected = index;
    let frame = rendered(&mut s, 120, 80);
    assert!(
        frame.contains("Ctrl+D/T/S"),
        "the keyboard row paints once selected: {frame}"
    );
    for closed in [
        // `/quit` is intentionally absent from this list: it is a live alias
        // of `/exit`, and Help now shows aliases on the command row.
        "/paste", "/editor", "/clear",
        // `/skills` is a live inspector, so the guard is the bare command with
        // a trailing gap — `/skills` never matches this.
        "/skill ", "/plan",
    ] {
        assert!(
            !catalog.contains(closed),
            "help still lists {closed}: {catalog}"
        );
    }
    assert!(
        catalog.contains("(/quit)") || frame.contains("(/quit)"),
        "the live alias of /exit is shown: {catalog}"
    );
}

#[test]
fn slash_unknown_notifies_and_does_not_send() {
    let mut s = opened();
    typed(&mut s, "/bogus");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty());
    assert!(s.notification.is_some());
}

#[test]
fn absolute_path_at_message_start_is_sent_instead_of_parsed_as_a_command() {
    let mut s = opened();
    let message = "/Users/example/projects/sample-project 和这个项目对比，那个更好";
    typed(&mut s, message);

    let effects = reduce(&mut s, key(KeyCode::Enter));

    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Submit { command: ClientCommand::SubmitMessage { content, .. }, .. }] if content == message
        ),
        "absolute path should be submitted as ordinary text: {effects:?}"
    );
    assert!(s.notification.is_none());
    assert!(s.composer.is_empty());
}

/// Ctrl+M is what most terminals report for Enter; it is not a reachable
/// model-picker binding. `/model` is the advertised entry.
#[test]
fn ctrl_m_is_not_a_model_picker_binding() {
    let mut s = opened();
    reduce(&mut s, ctrl('m'));
    assert!(!matches!(s.overlay, Some(Overlay::ModelPicker(_))));
    typed(&mut s, "/model");
    reduce(&mut s, key(KeyCode::Enter));
    assert!(matches!(s.overlay, Some(Overlay::ModelPicker(_))));
}

// ---- Phase 3: tool blocks + Tools screen -----------------------------------

fn tool_started(s: &mut AppState, id: &str, name: &str, args: &str) {
    let effect = stated(name, args);
    reduce(
        s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new(id),
            name: name.into(),
            arguments: args.into(),
            parallel: false,
            model_step: None,
            answer_effect: effect,
        }),
    );
}

fn tool_completed(s: &mut AppState, id: &str, ok: bool) {
    reduce(
        s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id: ToolCallId::new(id),
            ok,
            preview: if ok { "done".into() } else { "boom".into() },
            duration_ms: 82,
            applied_diff: None,
        }),
    );
}

#[test]
fn text_appended_after_completion_is_visible() {
    use leveler_client_protocol::MessageId;
    let mut s = opened();
    let id = MessageId::new("m1");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: id.clone(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: id.clone(),
            delta: "part one".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageCompleted {
            message_id: id.clone(),
        }),
    );
    // A late delta for the same message (e.g. a stream retry) must reopen it so
    // the appended text is not hidden behind the cached render.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: id.clone(),
            delta: " part two".into(),
        }),
    );
    let block = s
        .transcript
        .items()
        .iter()
        .find_map(|i| match i {
            TranscriptItem::Assistant(b) => Some(b),
            _ => None,
        })
        .unwrap();
    assert_eq!(block.text, "part one part two");
    assert!(
        !block.done,
        "late delta must reopen the block for rendering"
    );
}

#[test]
fn switching_session_resets_per_session_state_but_resync_keeps_it() {
    let mut s = opened(); // session "s1"
    s.context_tokens = 4242;
    s.token_input = 100;
    s.diff_selected = 3;
    s.transcript.append_thought("old thinking");

    // Open a DIFFERENT session → per-session view state must reset.
    let mut other = snapshot();
    other.id = SessionId::new("s2");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: other }),
    );
    assert_eq!(s.context_tokens, 0, "context gauge must reset on switch");
    assert_eq!(s.token_input, 0);
    assert_eq!(s.diff_selected, 0);
    assert!(
        !s.transcript.is_thinking(),
        "switching sessions must not carry another session's live reasoning"
    );

    // A same-session resync (lag recovery) must NOT wipe live state.
    s.context_tokens = 777;
    let mut same = snapshot();
    same.id = SessionId::new("s2");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: same }),
    );
    assert_eq!(
        s.context_tokens, 777,
        "resync of the same session keeps live state"
    );
}

#[test]
fn cancel_arm_clears_on_turn_end_and_checkpoints_dedup() {
    use leveler_client_protocol::{CheckpointId, UiCheckpoint};
    let mut s = opened();
    for ch in "go".chars() {
        reduce(&mut s, key(KeyCode::Char(ch)));
    }
    reduce(&mut s, key(KeyCode::Enter)); // Busy
    reduce(&mut s, ctrl('c')); // first Ctrl+C while busy arms cancel
    assert!(s.cancel_armed);
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCancelled));
    assert!(
        !s.cancel_armed,
        "a leftover cancel-arm must clear at turn end, else next turn's first Ctrl+C force-cancels"
    );

    let cp = UiCheckpoint {
        id: CheckpointId::new("c1"),
        label: "x".into(),
        ordinal: 0,
    };
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::CheckpointCreated {
            checkpoint: cp.clone(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::CheckpointCreated { checkpoint: cp }),
    );
    assert_eq!(
        s.checkpoints.len(),
        1,
        "duplicate checkpoint events must not stack"
    );
}

#[test]
fn provider_usage_feeds_the_chips_and_not_the_window_gauge() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TokenUsage {
            input_tokens: 5000,
            output_tokens: 200,
            cached_input_tokens: 0,
            reasoning_tokens: None,
        }),
    );
    // `↑`/`↓` describe the request that just finished.
    assert_eq!(s.token_input, 5000);
    assert_eq!(s.token_output, 200);
    // The window gauge is a different question — how full is the NEXT request —
    // and only the runtime's own accounting may answer it. A finished request's
    // numbers are not that projection, so they never become the gauge.
    assert_eq!(
        s.context_tokens, 0,
        "provider usage is not the window gauge"
    );
}

#[test]
fn compaction_summary_renders_as_summary_not_user_message() {
    use leveler_client_protocol::{COMPACTION_SUMMARY_PREFIX, UiMessage};
    let mut s = opened();
    let mut snap = snapshot();
    snap.messages = vec![UiMessage {
        id: MessageId::new("m1"),
        role: UiRole::User,
        text: format!("{COMPACTION_SUMMARY_PREFIX}：\n## Briefing\n做了一些事"),
        ordinal: None,
        kind: None,
        images: 0,
        image_refs: Vec::new(),
    }];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );
    let has_user = s
        .transcript
        .items()
        .iter()
        .any(|i| matches!(i, TranscriptItem::User(_)));
    let has_summary = s
        .transcript
        .items()
        .iter()
        .any(|i| matches!(i, TranscriptItem::Assistant(b) if b.text.contains("Briefing")));
    assert!(
        !has_user,
        "compaction summary must not render as a user turn"
    );
    assert!(
        has_summary,
        "compaction summary must render as a distinct block"
    );
}

#[test]
fn turn_end_finalizes_in_flight_blocks() {
    use leveler_client_protocol::MessageId;
    let mut s = opened();
    // A streaming assistant, a running tool, and a running sub-agent, none of
    // which received their completion event before the turn was cancelled.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: MessageId::new("m1"),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: MessageId::new("m1"),
            delta: "half a thought".into(),
        }),
    );
    tool_started(&mut s, "t1", "grep", "{}");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SubAgentUpdated {
            id: "a1".into(),
            nickname: "Newton".into(),
            role: "explorer".into(),
            title: None,
            done: false,
            ok: false,
            detail: "investigating".into(),
            profile_id: None,
            profile_role: None,
            read_only: false,
            agent: None,
            contribution: None,
            outcome: None,
            stop: None,
            limit: None,
            background: None,
            scope: Vec::new(),
        }),
    );

    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCancelled));

    // Nothing may be left "running" — else it never commits to scrollback and
    // shows a stuck spinner/cursor forever.
    let assistant_done =
        s.transcript.items().iter().any(
            |i| matches!(i, TranscriptItem::Assistant(b) if b.done && b.text == "half a thought"),
        );
    assert!(assistant_done, "unfinished assistant must be finalized");
    // Not running any more, and not "failed" either: no terminal arrived, so
    // the outcome is unknown.
    assert_eq!(s.transcript.tool_calls()[0].status, ToolStatus::Unknown);
    let sub_running = s
        .transcript
        .items()
        .iter()
        .any(|i| matches!(i, TranscriptItem::SubAgent(b) if b.status == ToolStatus::Running));
    assert!(!sub_running, "running sub-agent must be finalized");
}

#[test]
fn tool_preview_control_chars_are_neutralized() {
    let mut s = opened();
    tool_started(&mut s, "t1", "grep", "{}");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id: ToolCallId::new("t1"),
            ok: true,
            preview: "file.go:1\tfunc x(\rmore".into(),
            duration_ms: 5,
            applied_diff: None,
        }),
    );
    let p = s.transcript.tool_calls()[0].preview.clone().unwrap();
    assert!(
        !p.contains('\t') && !p.contains('\r'),
        "tab/CR must be neutralized: {p:?}"
    );
}

#[test]
fn tool_preview_ansi_color_codes_are_stripped() {
    let mut s = opened();
    tool_started(&mut s, "t1", "run_command", "{}");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id: ToolCallId::new("t1"),
            ok: true,
            preview: "\u{1b}[32m✓\u{1b}[39m test passed \u{1b}[1m[30m leftover".into(),
            duration_ms: 12,
            applied_diff: None,
        }),
    );
    let p = s.transcript.tool_calls()[0].preview.clone().unwrap();
    assert!(
        p.contains('✓') && p.contains("test passed"),
        "kept text: {p:?}"
    );
    assert!(
        !p.contains('\u{1b}') && !p.contains("[32m") && !p.contains("[1m") && !p.contains("[30m"),
        "ANSI must not remain: {p:?}"
    );
}

#[test]
fn tool_call_starts_running_then_completes() {
    let mut s = opened();
    tool_started(&mut s, "t1", "grep", "{\"q\":\"x\"}");
    let running = s.transcript.tool_calls();
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].status, ToolStatus::Running);
    assert_eq!(s.status, RuntimeStatus::Busy);

    tool_completed(&mut s, "t1", true);
    let done = s.transcript.tool_calls();
    assert_eq!(done[0].status, ToolStatus::Ok);
    assert_eq!(done[0].preview.as_deref(), Some("done"));
    assert_eq!(done[0].duration_ms, Some(82));
}

fn sub_agents(s: &AppState) -> Vec<&leveler_tui::transcript::SubAgentBlock> {
    s.transcript
        .items()
        .iter()
        .filter_map(|i| match i {
            TranscriptItem::SubAgent(b) => Some(b),
            _ => None,
        })
        .collect()
}

#[test]
fn repeated_running_sub_agent_updates_in_place_not_duplicated() {
    let mut s = opened();
    let running = |detail: &str| {
        Action::Runtime(RuntimeEvent::SubAgentUpdated {
            id: "a1".into(),
            nickname: "Newton".into(),
            role: "explorer".into(),
            title: None,
            done: false,
            ok: false,
            detail: detail.into(),
            profile_id: None,
            profile_role: None,
            read_only: false,
            agent: None,
            contribution: None,
            outcome: None,
            stop: None,
            limit: None,
            background: None,
            scope: Vec::new(),
        })
    };
    reduce(&mut s, running("step 1"));
    reduce(&mut s, running("step 2")); // progress refresh, same id
    let blocks = sub_agents(&s);
    assert_eq!(blocks.len(), 1, "same id must not create a second block");
    assert!(
        blocks[0].detail.contains("step 2"),
        "detail refreshed in place"
    );
}

#[test]
fn sub_agent_finish_before_start_still_renders() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SubAgentUpdated {
            id: "a9".into(),
            nickname: "Euclid".into(),
            role: String::new(),
            title: None,
            done: true,
            ok: true,
            detail: "already done".into(),
            profile_id: None,
            profile_role: None,
            read_only: false,
            agent: None,
            contribution: None,
            outcome: None,
            stop: None,
            limit: None,
            background: None,
            scope: Vec::new(),
        }),
    );
    let blocks = sub_agents(&s);
    assert_eq!(
        blocks.len(),
        1,
        "a finish with no prior start must still show"
    );
    assert_eq!(blocks[0].status, ToolStatus::Ok);
    assert_eq!(blocks[0].nickname, "Euclid");
}

#[test]
fn sub_agent_block_updates_in_place_from_running_to_done() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SubAgentUpdated {
            id: "a1".into(),
            nickname: "Newton".into(),
            role: "explorer".into(),
            title: None,
            done: false,
            ok: false,
            detail: "investigate module A".into(),
            profile_id: None,
            profile_role: None,
            read_only: false,
            agent: None,
            contribution: None,
            outcome: None,
            stop: None,
            limit: None,
            background: None,
            scope: Vec::new(),
        }),
    );
    let running = sub_agents(&s);
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].nickname, "Newton");
    assert_eq!(running[0].role, "explorer");
    assert_eq!(running[0].status, ToolStatus::Running);
    assert!(running[0].detail.contains("investigate module A"));

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SubAgentUpdated {
            id: "a1".into(),
            nickname: "Newton".into(),
            role: String::new(),
            title: None,
            done: true,
            ok: true,
            detail: "found 12 crates".into(),
            profile_id: None,
            profile_role: None,
            read_only: false,
            agent: None,
            contribution: None,
            outcome: None,
            stop: None,
            limit: None,
            background: None,
            scope: Vec::new(),
        }),
    );
    let done = sub_agents(&s);
    assert_eq!(
        done.len(),
        1,
        "the same agent updates in place, not appended"
    );
    assert_eq!(done[0].status, ToolStatus::Ok);
    assert!(done[0].detail.contains("found 12 crates"));
}

#[test]
fn ctrl_t_toggles_tools_screen() {
    let mut s = opened();
    reduce(&mut s, ctrl('t'));
    assert_eq!(s.active_screen, Screen::Tools);
    reduce(&mut s, ctrl('t'));
    assert_eq!(s.active_screen, Screen::Conversation);
}

#[test]
fn tools_screen_navigates_and_esc_returns() {
    let mut s = opened();
    tool_started(&mut s, "t1", "read", "a.rs");
    tool_completed(&mut s, "t1", true);
    tool_started(&mut s, "t2", "run_command", "cargo test");
    tool_completed(&mut s, "t2", true);

    reduce(&mut s, ctrl('t')); // open Tools
    assert_eq!(s.tools_screen.selected, 0);
    reduce(&mut s, key(KeyCode::Down));
    assert_eq!(s.tools_screen.selected, 1);
    reduce(&mut s, key(KeyCode::Up));
    assert_eq!(s.tools_screen.selected, 0);
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, Screen::Conversation);
}

// ---- Phase 6: sessions + context -------------------------------------------

fn summary(id: &str, goal: &str) -> leveler_client_protocol::UiSessionSummary {
    leveler_client_protocol::UiSessionSummary {
        task_status: None,
        task_terminal: None,
        id: SessionId::new(id),
        goal: goal.into(),
        archived: false,
        title: None,
        original_request: None,
        status: "completed".into(),
        declaration: None,
        model: "deepseek/v3".into(),
        updated_at: "2026-07-08".into(),
        repository: None,
    }
}

#[test]
fn ctrl_s_opens_sessions_and_requests_list() {
    let mut s = opened();
    let effects = reduce(&mut s, ctrl('s'));
    assert_eq!(s.active_screen, Screen::Sessions);
    assert_eq!(
        effects,
        vec![Effect::Send(ClientCommand::RequestSessionListFor {
            requester_session_id: s.session_id.clone(),
        })]
    );
}

#[test]
fn session_list_event_populates_and_enter_opens() {
    let mut s = opened();
    reduce(&mut s, ctrl('s'));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionList {
            sessions: vec![summary("a", "first"), summary("b", "second")],
        }),
    );
    assert_eq!(s.sessions.len(), 2);
    reduce(&mut s, key(KeyCode::Down));
    assert_eq!(s.sessions_selected, 1);
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(
        effects,
        vec![Effect::Send(ClientCommand::OpenSessionFor {
            requester_session_id: s.session_id.clone(),
            session_id: SessionId::new("b"),
        })]
    );
    assert_eq!(s.active_screen, Screen::Conversation);
}

#[test]
fn sessions_d_opens_a_delete_confirmation_instead_of_deleting() {
    let mut s = opened();
    reduce(&mut s, ctrl('s'));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionList {
            sessions: vec![summary("a", "first")],
        }),
    );
    let effects = reduce(&mut s, key(KeyCode::Char('d')));
    assert!(
        effects.is_empty(),
        "`d` must not delete on the first key: {effects:?}"
    );
    assert!(
        matches!(s.overlay, Some(Overlay::ConfirmSessionDelete(_))),
        "`d` must open the confirmation overlay"
    );
    assert_eq!(
        s.sessions.len(),
        1,
        "the list is untouched before confirmation"
    );
}

#[test]
fn archive_and_unarchive_are_reversible_row_actions() {
    let mut active = summary("active", "active work");
    let mut archived = summary("archived", "old work");
    archived.archived = true;
    let mut s = opened();
    reduce(&mut s, ctrl('s'));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionList {
            sessions: vec![active.clone(), archived.clone()],
        }),
    );
    assert_eq!(s.sessions.len(), 1, "the active filter hides archived rows");
    assert_eq!(s.sessions[0].id, SessionId::new("active"));

    // Archive the visible row.
    let effects = reduce(&mut s, key(KeyCode::Char('a')));
    assert_eq!(
        effects,
        vec![
            Effect::Send(ClientCommand::ArchiveSession {
                session_id: SessionId::new("active"),
            }),
            Effect::Send(ClientCommand::RequestSessionListFor {
                requester_session_id: s.session_id.clone(),
            }),
        ]
    );

    // The filter still hides it until the runtime answers; the archived view
    // shows it and `u` restores it.
    active.archived = true;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionList {
            sessions: vec![active, archived.clone()],
        }),
    );
    assert!(s.sessions.is_empty(), "both rows are archived now");
    reduce(&mut s, key(KeyCode::Char('f')));
    assert_eq!(
        s.sessions_filter,
        leveler_tui::state::SessionFilter::Archived
    );
    assert_eq!(s.sessions.len(), 2);
    let effects = reduce(&mut s, key(KeyCode::Char('u')));
    assert_eq!(
        effects,
        vec![
            Effect::Send(ClientCommand::UnarchiveSession {
                session_id: s.sessions[0].id.clone(),
            }),
            Effect::Send(ClientCommand::RequestSessionListFor {
                requester_session_id: s.session_id.clone(),
            }),
        ]
    );
}

#[test]
fn delete_confirmation_defaults_to_cancel() {
    let mut s = opened();
    reduce(&mut s, ctrl('s'));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionList {
            sessions: vec![summary("a", "first")],
        }),
    );
    reduce(&mut s, key(KeyCode::Char('d')));
    // Enter acts on the initial selection, which is Cancel.
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        effects.is_empty(),
        "Enter on the default Cancel must not delete: {effects:?}"
    );
    assert!(s.overlay.is_none(), "Cancel closes the confirmation");
    assert_eq!(s.sessions.len(), 1, "cancel must not modify the list");
}

#[test]
fn delete_confirmation_cancels_on_esc() {
    let mut s = opened();
    reduce(&mut s, ctrl('s'));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionList {
            sessions: vec![summary("a", "first")],
        }),
    );
    reduce(&mut s, key(KeyCode::Char('d')));
    let effects = reduce(&mut s, key(KeyCode::Esc));
    assert!(effects.is_empty(), "Esc must not delete: {effects:?}");
    assert!(s.overlay.is_none());
    assert_eq!(s.sessions.len(), 1);
}

#[test]
fn delete_confirmation_deletes_only_after_explicit_selection() {
    let mut s = opened();
    reduce(&mut s, ctrl('s'));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionList {
            sessions: vec![summary("a", "first")],
        }),
    );
    reduce(&mut s, key(KeyCode::Char('d')));
    // Move onto Delete, then confirm it deliberately.
    reduce(&mut s, key(KeyCode::Down));
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(
        effects,
        vec![Effect::Send(ClientCommand::DeleteSessionFor {
            requester_session_id: s.session_id.clone(),
            session_id: SessionId::new("a"),
        })]
    );
    assert!(
        s.overlay.is_none(),
        "the confirmation closes after deciding"
    );
}

/// Deleting the session being viewed must move the composer to a live
/// session first. Otherwise the next message would target a row the runtime
/// just removed.
#[test]
fn deleting_the_current_session_switches_to_a_live_one_first() {
    let mut s = opened();
    reduce(&mut s, ctrl('s'));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionList {
            sessions: vec![summary("s1", "current"), summary("b", "other")],
        }),
    );
    reduce(&mut s, key(KeyCode::Char('d')));
    reduce(&mut s, key(KeyCode::Down));
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(
        effects,
        vec![
            Effect::Send(ClientCommand::OpenSessionFor {
                requester_session_id: SessionId::new("s1"),
                session_id: SessionId::new("b"),
            }),
            Effect::Send(ClientCommand::DeleteSessionFor {
                requester_session_id: SessionId::new("s1"),
                session_id: SessionId::new("s1"),
            }),
        ]
    );
}

/// The runtime's list is authoritative. A current session missing from it is
/// deleted, and the client must stop pretending it can still send there.
#[test]
fn a_session_list_without_the_current_session_marks_it_deleted() {
    let mut s = opened();
    assert!(!s.session_deleted);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionList {
            sessions: vec![summary("other", "somewhere else")],
        }),
    );
    assert!(
        s.session_deleted,
        "a current session absent from the runtime inventory was deleted"
    );
    // A fresh snapshot of a live session clears the latch.
    let mut live = snapshot();
    live.id = SessionId::new("other");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: live }),
    );
    assert!(!s.session_deleted, "SessionOpened names a live session");
}

#[test]
fn open_session_rebuilds_transcript() {
    let mut s = opened();
    // Seed some content, then open a different session snapshot.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserMessageAdded {
            message: UiMessage {
                id: MessageId::new("u1"),
                role: UiRole::User,
                text: "old".into(),
                ordinal: None,
                kind: None,
                images: 0,
                image_refs: Vec::new(),
            },
        }),
    );
    let mut snap = snapshot();
    snap.id = SessionId::new("other");
    snap.messages = vec![UiMessage {
        id: MessageId::new("m1"),
        role: UiRole::User,
        text: "loaded".into(),
        ordinal: None,
        kind: None,
        images: 0,
        image_refs: Vec::new(),
    }];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );
    assert_eq!(s.session_id, SessionId::new("other"));
    let has_loaded = s
        .transcript
        .items()
        .iter()
        .any(|i| matches!(i, TranscriptItem::User(t) if t == "loaded"));
    let has_old = s
        .transcript
        .items()
        .iter()
        .any(|i| matches!(i, TranscriptItem::User(t) if t == "old"));
    assert!(
        has_loaded && !has_old,
        "transcript replaced by opened session"
    );
}

/// `RuntimeEvent::ContextUpdated` carried the retired compiler's candidate
/// files and token guess. Nothing sends it any more; the variant stays decodable
/// and is ignored, so a replayed old log cannot move the gauge.
#[test]
fn the_retired_context_updated_event_is_ignored() {
    let mut s = opened();
    s.context_tokens = 700;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ContextUpdated {
            candidate_files: vec!["src/a.rs".into()],
            estimated_tokens: 5200,
        }),
    );
    assert_eq!(
        s.context_tokens, 700,
        "an old event must not move the gauge"
    );
    assert!(
        s.file_candidates.is_empty(),
        "and it does not fill the mention list"
    );
}

#[test]
fn slash_compact_sends_compact_context() {
    let mut s = opened();
    typed(&mut s, "/compact");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(
        effects,
        vec![Effect::Send(ClientCommand::CompactContext {
            session_id: SessionId::new("s1"),
        })]
    );
}

// ---- Checkpoint / restore --------------------------------------------------

#[test]
fn checkpoint_created_event_is_recorded_and_restore_picker_works() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::CheckpointCreated {
            checkpoint: leveler_client_protocol::UiCheckpoint {
                id: leveler_client_protocol::CheckpointId::new("k1"),
                label: "第一条".into(),
                ordinal: 0,
            },
        }),
    );
    assert_eq!(s.checkpoints.len(), 1);

    typed(&mut s, "/restore");
    reduce(&mut s, key(KeyCode::Enter));
    assert!(matches!(s.overlay, Some(Overlay::CheckpointPicker(_))));

    // Only one checkpoint → number 1 selects it. Restore is destructive to
    // the working tree, so a second confirmation starts on Cancel.
    let effects = reduce(&mut s, key(KeyCode::Char('1')));
    assert!(effects.is_empty(), "{effects:?}");
    assert!(matches!(
        s.overlay,
        Some(Overlay::ConfirmCheckpointRestore(_))
    ));
    reduce(&mut s, key(KeyCode::Down));
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(
        effects,
        vec![Effect::Send(ClientCommand::RestoreCheckpoint {
            session_id: SessionId::new("s1"),
            checkpoint_id: leveler_client_protocol::CheckpointId::new("k1"),
        })]
    );
}

// ---- Clarification (ask_user) ----------------------------------------------

fn clarify_req() -> leveler_client_protocol::UiClarificationRequest {
    leveler_client_protocol::UiClarificationRequest::single(
        leveler_client_protocol::ClarificationId::new("c1"),
        "保留旧字段还是替换？",
        vec!["保留".into(), "替换".into()],
    )
}

#[test]
fn clarification_event_opens_overlay() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ClarificationRequested {
            request: clarify_req(),
        }),
    );
    assert!(matches!(s.overlay, Some(Overlay::Clarification(_))));
}

#[test]
fn clarification_arrows_choose_the_option_enter_submits() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ClarificationRequested {
            request: clarify_req(),
        }),
    );
    assert!(
        reduce(&mut s, key(KeyCode::Down)).is_empty(),
        "the arrow only moves the focus"
    );
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_send_interaction(
        &effects,
        ClientCommand::AnswerClarification {
            request_id: leveler_client_protocol::ClarificationId::new("c1"),
            answer: "替换".to_string(),
            session_id: Some(SessionId::new("s1")),

            attachments: Vec::new(),
        },
        PendingInteraction::Clarification {
            request: clarify_req(),
            attachments: Vec::new(),
            draft: None,
        },
    );
    assert!(s.overlay.is_none());
}

#[test]
fn a_failed_clarification_delivery_reopens_the_typed_answer() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ClarificationRequested {
            request: clarify_req(),
        }),
    );
    // Move to the free-text row and type an answer of the person's own.
    reduce(&mut s, key(KeyCode::Down));
    reduce(&mut s, key(KeyCode::Down));
    for character in "自定义答案".chars() {
        reduce(&mut s, key(KeyCode::Char(character)));
    }
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let Some(Effect::SendInteraction {
        command,
        restore,
        command_id,
    }) = effects.first().cloned()
    else {
        panic!("expected an answer, got {effects:?}");
    };
    match &command {
        ClientCommand::AnswerClarification { answer, .. } => assert_eq!(answer, "自定义答案"),
        other => panic!("expected an answer, got {other:?}"),
    }
    assert!(
        s.overlay.is_none(),
        "the question leaves the screen while its answer is in flight"
    );
    let first_id = command_id;
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::InteractionUncertain {
            key: restore.request_key(),
            restore,
            snapshot: None,
        }),
    );
    let Some(Overlay::Clarification(overlay)) = &s.overlay else {
        panic!(
            "the question must reopen after a failed delivery: {:?}",
            s.overlay
        );
    };
    assert_eq!(overlay.active(), 0);
    // Resubmitting the reopened draft sends the same words under the same id:
    // the person does not retype anything, and the retry is idempotent.
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let Some(Effect::SendInteraction {
        command,
        command_id,
        ..
    }) = effects.first().cloned()
    else {
        panic!("expected a retried answer, got {effects:?}");
    };
    match &command {
        ClientCommand::AnswerClarification { answer, .. } => assert_eq!(answer, "自定义答案"),
        other => panic!("expected an answer, got {other:?}"),
    }
    assert_eq!(
        command_id, first_id,
        "a retry of the same clarification answer reuses its command id"
    );
}

#[test]
fn a_failed_clarification_delivery_reopens_the_same_pick() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ClarificationRequested {
            request: clarify_req(),
        }),
    );
    reduce(&mut s, key(KeyCode::Down));
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let Some(Effect::SendInteraction {
        command,
        restore,
        command_id,
    }) = effects.first().cloned()
    else {
        panic!("expected an answer, got {effects:?}");
    };
    match &command {
        ClientCommand::AnswerClarification { answer, .. } => assert_eq!(answer, "替换"),
        other => panic!("expected an answer, got {other:?}"),
    }
    let first_id = command_id;
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::InteractionUncertain {
            key: restore.request_key(),
            restore,
            snapshot: None,
        }),
    );
    assert!(
        matches!(s.overlay, Some(Overlay::Clarification(_))),
        "the question must reopen after a failed delivery"
    );
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let Some(Effect::SendInteraction {
        command,
        command_id,
        ..
    }) = effects.first().cloned()
    else {
        panic!("expected a retried answer, got {effects:?}");
    };
    match &command {
        ClientCommand::AnswerClarification { answer, .. } => assert_eq!(answer, "替换"),
        other => panic!("expected an answer, got {other:?}"),
    }
    assert_eq!(command_id, first_id);
}

#[test]
fn a_picture_pasted_into_a_clarification_answers_with_it() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ClarificationRequested {
            request: clarify_req(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AttachmentAdded {
            attachment: attachment("answer.png"),
            command_id: None,
        }),
    );
    assert!(
        s.pending_attachments.is_empty(),
        "a picture pasted while the question owns typing belongs to the answer"
    );
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let Some(Effect::SendInteraction {
        command, restore, ..
    }) = effects.first()
    else {
        panic!("expected an answer, got {effects:?}");
    };
    match command {
        ClientCommand::AnswerClarification {
            answer,
            attachments,
            ..
        } => {
            assert_eq!(answer, "保留");
            assert_eq!(attachments.len(), 1);
            assert_eq!(attachments[0].name, "answer.png");
        }
        other => panic!("expected an answer, got {other:?}"),
    }
    assert!(
        matches!(
            restore,
            PendingInteraction::Clarification { attachments, .. } if attachments.len() == 1
        ),
        "a failed delivery restores the question with its picture: {restore:?}"
    );
}

#[test]
fn clarification_esc_skips_with_empty_answer() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ClarificationRequested {
            request: clarify_req(),
        }),
    );
    let effects = reduce(&mut s, key(KeyCode::Esc));
    assert_send_interaction(
        &effects,
        ClientCommand::AnswerClarification {
            request_id: leveler_client_protocol::ClarificationId::new("c1"),
            answer: String::new(),
            session_id: Some(SessionId::new("s1")),
            attachments: Vec::new(),
        },
        PendingInteraction::Clarification {
            request: clarify_req(),
            attachments: Vec::new(),
            draft: None,
        },
    );
}

/// Esc is "do not answer": a staged picture is not sent with the skip, and it
/// is not silently discarded either — it goes back to the composer draft.
#[test]
fn skipping_a_clarification_returns_its_picture_to_the_draft() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ClarificationRequested {
            request: clarify_req(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AttachmentAdded {
            attachment: attachment("answer.png"),
            command_id: None,
        }),
    );
    let effects = reduce(&mut s, key(KeyCode::Esc));
    let Some(Effect::SendInteraction { command, .. }) = effects.first() else {
        panic!("expected a skip, got {effects:?}");
    };
    assert!(matches!(
        command,
        ClientCommand::AnswerClarification { answer, attachments, .. }
            if answer.is_empty() && attachments.is_empty()
    ));
    assert_eq!(s.pending_attachments.len(), 1);
    assert_eq!(s.pending_attachments[0].name, "answer.png");
}

// ---- Phase 7 + 8: help, theme, completion, scroll ------------------

#[test]
fn slash_help_opens_help_screen() {
    let mut s = opened();
    typed(&mut s, "/help");
    reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.active_screen, Screen::Help);
}

#[test]
fn slash_theme_opens_picker_and_named_arg_sets() {
    use leveler_tui::ThemeId;
    use leveler_tui::overlay::Overlay;
    let mut s = opened();
    // A session that never chose a theme starts on the one explicit default
    // (R007-F4) — not on whichever id happens to be listed first.
    assert_eq!(s.theme.id, ThemeId::DEFAULT);
    typed(&mut s, "/theme");
    reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(s.overlay, Some(Overlay::ThemePicker(_))),
        "bare /theme opens the theme picker"
    );
    // Cursor starts on current (auto); Down → dark, Enter confirms.
    reduce(&mut s, key(KeyCode::Down));
    reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.theme.id, ThemeId::Dark);
    assert!(s.overlay.is_none());
    typed(&mut s, "/theme light");
    reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.theme.id, ThemeId::Light);
    assert!(!s.dark, "light theme clears the dark flag");
    typed(&mut s, "/theme dark");
    reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.theme.id, ThemeId::Dark);
}

#[test]
fn tab_completes_slash_command() {
    let mut s = opened();
    typed(&mut s, "/mod");
    reduce(&mut s, key(KeyCode::Tab));
    // "/mod" matches /model and /permission (via /mode alias); first is /model.
    assert_eq!(s.composer.text(), "/model ");
}

#[test]
fn enter_on_partial_slash_only_completes_before_executing() {
    let mut s = opened();
    typed(&mut s, "/mod");

    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty());
    assert_eq!(s.composer.text(), "/model ");
    assert!(
        s.overlay.is_none(),
        "partial slash completion must not open a picker on the first Enter"
    );

    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty());
    assert!(matches!(s.overlay, Some(Overlay::ModelPicker(_))));
    assert!(s.composer.is_empty());
}

#[test]
fn info_screens_move_the_selection_and_reset_the_offset_on_exit() {
    let mut s = opened();
    reduce(&mut s, key(KeyCode::Esc)); // clear any notification
    // `/doctor` is a list page now: ↑/↓ and PageUp/PageDown move the finding
    // selection, and the page keeps that selection while it stays open.
    typed(&mut s, "/doctor");
    reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.active_screen, Screen::Doctor);
    let first = s.doctor.selected.clone().expect("a finding is selected");

    reduce(&mut s, key(KeyCode::Down));
    assert_ne!(s.doctor.selected.as_deref(), Some(first.as_str()));
    let after_down = s.doctor.selected.clone();
    reduce(&mut s, key(KeyCode::PageDown));
    assert_ne!(s.doctor.selected, after_down, "PageDown moves a page");
    reduce(&mut s, key(KeyCode::PageUp));
    assert!(s.doctor.selected.is_some());

    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, Screen::Conversation);
    typed(&mut s, "/doctor");
    reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.screen_scroll, 0, "offset resets when reopening a screen");
}

#[test]
fn diff_screen_page_keys_scroll_detail_and_selection_resets_it() {
    let mut s = opened();
    s.diff = Some(leveler_client_protocol::UiDiff {
        files: vec![
            leveler_client_protocol::UiDiffFile {
                path: "a.rs".into(),
                added: 1,
                removed: 0,
                patch: Some("+a".into()),
            },
            leveler_client_protocol::UiDiffFile {
                path: "b.rs".into(),
                added: 1,
                removed: 0,
                patch: Some("+b".into()),
            },
        ],
    });
    s.active_screen = Screen::Diff;
    reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.page_focus, leveler_tui::layout::SplitFocus::Detail);
    reduce(&mut s, key(KeyCode::PageDown));
    assert!(s.page_scroll > 0, "PageDown scrolls the focused patch pane");
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.page_focus, leveler_tui::layout::SplitFocus::Primary);
    reduce(&mut s, key(KeyCode::Down)); // select next file
    assert_eq!(s.diff_selected, 1);
    assert_eq!(s.page_scroll, 0, "switching files resets the patch scroll");
}

// ---- Phase 5: attachments + vision gating ----------------------------------

fn attachment(name: &str) -> leveler_client_protocol::AttachmentRef {
    leveler_client_protocol::AttachmentRef {
        id: leveler_client_protocol::AttachmentId::new("a1"),
        kind: leveler_client_protocol::AttachmentKind::Image,
        name: name.into(),
        mime_type: "image/png".into(),
        size_bytes: 1000,
        sha256: "deadbeef".into(),
        width: Some(100),
        height: Some(80),
        source_path: None,
        preview_path: None,
    }
}

#[test]
fn slash_image_sends_add_attachment() {
    let mut s = opened();
    typed(&mut s, "/image assets/login.png");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(
        effects,
        vec![Effect::Send(ClientCommand::AddAttachment {
            session_id: SessionId::new("s1"),
            path: "assets/login.png".to_string(),
            name: None,
        })]
    );
}

#[test]
fn attachment_added_event_stages_it() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AttachmentAdded {
            command_id: None,
            attachment: attachment("login.png"),
        }),
    );
    assert_eq!(s.pending_attachments.len(), 1);
}

#[test]
fn submit_with_image_on_non_vision_model_opens_gate() {
    let mut s = opened(); // snapshot vision=false
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AttachmentAdded {
            command_id: None,
            attachment: attachment("login.png"),
        }),
    );
    typed(&mut s, "看看这张图");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "must not send to a non-vision model");
    assert!(matches!(s.overlay, Some(Overlay::UnsupportedMedia(_))));
}

#[test]
fn unsupported_media_text_only_sends_without_images() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AttachmentAdded {
            command_id: None,
            attachment: attachment("login.png"),
        }),
    );
    typed(&mut s, "hi");
    reduce(&mut s, key(KeyCode::Enter)); // opens gate
    // Choose the text-only option. There are two: switching model, or dropping
    // the images — "remove" and "text only" were the same outcome twice.
    let effects = reduce(&mut s, key(KeyCode::Char('2')));
    assert_eq!(
        submitted(&effects).0,
        ClientCommand::SubmitMessage {
            session_id: SessionId::new("s1"),
            content: "hi".to_string(),
            attachments: Vec::new(),
        }
    );
    assert!(s.pending_attachments.is_empty());
}

#[test]
fn submit_with_image_on_vision_model_sends_attachment() {
    let mut s = opened();
    s.vision = true;
    let att = attachment("login.png");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AttachmentAdded {
            command_id: None,
            attachment: att.clone(),
        }),
    );
    typed(&mut s, "hi");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(
        submitted(&effects).0,
        ClientCommand::SubmitMessage {
            session_id: SessionId::new("s1"),
            content: "[图片 #1] hi".to_string(),
            attachments: vec![att],
        }
    );
    assert!(s.pending_attachments.is_empty());
}

#[test]
fn backspace_over_an_image_token_removes_that_image() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AttachmentAdded {
            command_id: None,
            attachment: attachment("login.png"),
        }),
    );
    assert_eq!(s.composer.text(), "[图片 #1] ");
    assert_eq!(s.pending_attachments.len(), 1);
    reduce(&mut s, key(KeyCode::Backspace)); // the space
    reduce(&mut s, key(KeyCode::Backspace)); // the token, whole
    assert!(s.composer.is_empty(), "{:?}", s.composer.text());
    assert!(
        s.pending_attachments.is_empty(),
        "the name went, so the image goes"
    );
}

// ---- Phase 4: plan / diff / verification / completion ----------------------

#[test]
fn plan_events_update_state() {
    use leveler_client_protocol::{PlanStepStatus, UiPlan, UiPlanStep};
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::PlanUpdated {
            plan: UiPlan {
                steps: vec![UiPlanStep {
                    index: 0,
                    description: "定位代码".into(),
                    status: PlanStepStatus::Running,
                }],
                state: Default::default(),
            },
            created: false,
            call_id: None,
        }),
    );
    assert_eq!(s.plan.as_ref().unwrap().steps[0].description, "定位代码");
}

/// The top plan chrome is a plain mirror of the latest declaration. Successive
/// `PlanUpdated` events must each land, so the mirror can advance 0/3 → 1/3 →
/// 2/3 → 3/3 with no client-side inference about which step is done.
#[test]
fn successive_plan_events_advance_the_mirrored_plan() {
    use leveler_client_protocol::{PlanStepStatus, UiPlan, UiPlanStep};
    let plan = |statuses: [PlanStepStatus; 3]| UiPlan {
        steps: vec![
            UiPlanStep {
                index: 0,
                description: "read".into(),
                status: statuses[0],
            },
            UiPlanStep {
                index: 1,
                description: "fix".into(),
                status: statuses[1],
            },
            UiPlanStep {
                index: 2,
                description: "test".into(),
                status: statuses[2],
            },
        ],
        state: Default::default(),
    };
    let mut s = opened();
    for statuses in [
        [
            PlanStepStatus::Running,
            PlanStepStatus::Pending,
            PlanStepStatus::Pending,
        ],
        [
            PlanStepStatus::Done,
            PlanStepStatus::Running,
            PlanStepStatus::Pending,
        ],
        [
            PlanStepStatus::Done,
            PlanStepStatus::Done,
            PlanStepStatus::Running,
        ],
        [
            PlanStepStatus::Done,
            PlanStepStatus::Done,
            PlanStepStatus::Done,
        ],
    ] {
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::PlanUpdated {
                plan: plan(statuses),
                created: false,
                call_id: None,
            }),
        );
    }
    let mirrored = s.plan.as_ref().expect("the last declaration is mirrored");
    assert_eq!(mirrored.steps.len(), 3);
    assert!(
        mirrored
            .steps
            .iter()
            .all(|st| st.status == PlanStepStatus::Done),
        "the terminal declaration must replace the earlier one: {:?}",
        mirrored.steps
    );
}

#[test]
fn plan_summary_opens_a_full_plan_page_with_keyboard_and_returns_with_esc() {
    use leveler_client_protocol::PlanStepStatus;
    let mut s = opened();
    s.status = RuntimeStatus::Busy;
    s.plan = Some(UiPlan {
        steps: vec![
            UiPlanStep {
                index: 0,
                description: "摸清现有报价模型".into(),
                status: PlanStepStatus::Done,
            },
            UiPlanStep {
                index: 1,
                description: "设计完整语义模型".into(),
                status: PlanStepStatus::Running,
            },
            UiPlanStep {
                index: 2,
                description: "写成正式设计文档".into(),
                status: PlanStepStatus::Pending,
            },
        ],
        state: Default::default(),
    });

    let workbench = rendered(&mut s, 100, 30);
    let plan_rows: Vec<&str> = workbench
        .lines()
        .filter(|line| line.contains("计划") || line.contains("语义模型"))
        .collect();
    assert_eq!(
        plan_rows.len(),
        1,
        "the workbench owns one plan summary row:\n{workbench}"
    );
    assert!(
        plan_rows[0].contains('↗'),
        "detail affordance: {plan_rows:?}"
    );
    assert!(
        !workbench.contains("写成正式设计文档"),
        "pending steps belong to the detail page:\n{workbench}"
    );

    reduce(&mut s, key(KeyCode::Tab));
    reduce(&mut s, key(KeyCode::Tab));
    assert_eq!(format!("{:?}", s.workbench_focus), "Plan");
    reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(format!("{:?}", s.active_screen), "Plan");

    let detail = rendered(&mut s, 100, 30);
    assert!(
        detail.contains("[×]") && detail.contains("计划"),
        "{detail}"
    );
    assert!(!detail.contains("← 计划"), "{detail}");
    assert!(detail.contains("摸清现有报价模型"), "{detail}");
    assert!(detail.contains("设计完整语义模型"), "{detail}");
    assert!(detail.contains("写成正式设计文档"), "{detail}");

    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, Screen::Conversation);
}

#[test]
fn clicking_the_plan_summary_opens_the_same_scrollable_plan_page() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use leveler_client_protocol::PlanStepStatus;
    let mut s = opened();
    s.status = RuntimeStatus::Busy;
    s.plan = Some(UiPlan {
        steps: (0..20)
            .map(|index| UiPlanStep {
                index,
                description: format!("完整计划步骤 {}", index + 1),
                status: if index == 0 {
                    PlanStepStatus::Running
                } else {
                    PlanStepStatus::Pending
                },
            })
            .collect(),
        state: Default::default(),
    });

    let workbench = rendered(&mut s, 100, 24);
    let row = workbench
        .lines()
        .position(|line| line.contains("计划 0/20"))
        .unwrap_or_else(|| panic!("plan indicator missing:\n{workbench}")) as u16;
    let (hit_row, _, x1) = s.plan_hit.expect("the plan paints a hit region");
    assert_eq!(hit_row, row, "the hit tracks the painted row:\n{workbench}");
    let click = |column: u16| {
        Action::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row: hit_row,
            modifiers: KeyModifiers::empty(),
        })
    };
    // A click directly below the arrow belongs to the runtime row.
    reduce(
        &mut s,
        Action::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: x1 - 1,
            row: hit_row + 1,
            modifiers: KeyModifiers::empty(),
        }),
    );
    assert_eq!(
        format!("{:?}", s.active_screen),
        "Conversation",
        "the runtime row must not open the plan"
    );
    // The plan's whole visible area is: glyph through arrow, including the
    // arrow at the far end.
    reduce(&mut s, click(x1 - 1));
    assert_eq!(format!("{:?}", s.active_screen), "Plan");

    let first = rendered(&mut s, 70, 10);
    assert!(
        s.plan_hit.is_none(),
        "the detail page clears the previous hit"
    );
    assert!(first.contains("完整计划步骤 1"), "{first}");
    reduce(&mut s, key(KeyCode::PageDown));
    assert!(s.screen_scroll > 0);
    let later = rendered(&mut s, 70, 10);
    assert!(!later.contains("● 1. 完整计划步骤 1"), "{later}");
    assert!(later.contains("完整计划步骤 20"), "{later}");
}

/// The strip's two cells are real targets, each opening its own surface: the
/// background cell opens the jobs list, the issue cell opens the issue page.
/// A failed task is a record in the list, never a row on the issue page, and
/// no visit changes what any of them say.
#[test]
fn the_strip_cells_open_the_jobs_list_and_the_issue_page() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let mut s = opened();
    s.status = RuntimeStatus::Busy;
    s.activity = Some("运行 cargo test".into());
    s.runtime_version_mismatch = true;
    s.background_task_labels.insert(
        "bg-run".into(),
        leveler_tui::state::BackgroundTaskChrome::running("make up", 3),
    );
    s.background_task_labels.insert(
        "bg-bad".into(),
        leveler_tui::state::BackgroundTaskChrome {
            ok: Some(false),
            exit_code: Some(1),
            duration_ms: Some(30_000),
            output: "Error: listen EADDRINUSE\n".into(),
            ..leveler_tui::state::BackgroundTaskChrome::running("npm start", 5)
        },
    );

    let workbench = rendered(&mut s, 140, 30);
    let (brow, bx0, bx1) = s.background_hit.expect("background cell hit");
    let (irow, ix0, _) = s.issue_hit.expect("issue cell hit");
    assert_eq!(brow, irow, "one strip row:\n{workbench}");
    assert!(bx1 <= ix0, "cells do not overlap:\n{workbench}");
    assert!(workbench.contains("后台 1"), "{workbench}");
    assert!(
        !workbench.contains("后台失败"),
        "a failure owns no strip cell:\n{workbench}"
    );
    let click_at = |s: &mut AppState, column: u16, row: u16| {
        reduce(
            s,
            Action::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column,
                row,
                modifiers: KeyModifiers::empty(),
            }),
        )
    };

    // A click inside the background cell opens the jobs list, where the
    // failed task keeps its exit code and output.
    click_at(&mut s, bx0, brow);
    assert_eq!(s.active_screen, Screen::ActivityList);
    let jobs = rendered(&mut s, 100, 30);
    assert!(jobs.contains("make up"), "{jobs}");
    s.background_list_selected = Some("bg-bad".into());
    let jobs = rendered(&mut s, 100, 30);
    assert!(jobs.contains("npm start"), "{jobs}");
    assert!(jobs.contains("EXIT 1"), "{jobs}");
    assert!(jobs.contains("EADDRINUSE"), "{jobs}");
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, Screen::Conversation);

    // The issue cell opens the issue page, whose only active issue is the
    // version mismatch — never the failed background task.
    let workbench = rendered(&mut s, 140, 30);
    let (_, _, ix1) = s.issue_hit.expect("issue cell hit");
    assert!(workbench.contains("问题 1"), "{workbench}");
    click_at(&mut s, ix1 - 1, irow);
    assert_eq!(s.active_screen, Screen::Issue);
    let page = rendered(&mut s, 100, 24);
    assert!(page.contains("版本不一致"), "{page}");
    assert!(
        !page.contains("npm start"),
        "a failed task is a record, not an issue:\n{page}"
    );
    assert_eq!(s.issue_row_hits.len(), 1, "one real issue:\n{page}");

    // Clicking the row selects it and expands it in place. There is no
    // detail entry: the row's own facts are all the page carries.
    let (row, x0, x1, key_issue) = s.issue_row_hits[0].clone();
    assert!(x0 < x1);
    click_at(&mut s, x0 + 2, row);
    assert_eq!(s.issue_selected.as_deref(), Some(key_issue.as_str()));
    assert!(s.issue_expanded.contains(&key_issue));
    let page = rendered(&mut s, 100, 24);
    assert!(page.contains('▾'), "the clicked row is expanded:\n{page}");
    assert!(
        !page.contains("查看任务详情"),
        "no detail entry remains:\n{page}"
    );

    // Esc collapses the open row, and only the next Esc leaves the page.
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, Screen::Issue);
    assert!(!s.issue_expanded.contains(&key_issue));
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, Screen::Conversation);

    // Home: the running count is untouched, no failure cell appeared, and
    // every record survives.
    let back = rendered(&mut s, 140, 30);
    assert!(back.contains("后台 1"), "{back}");
    assert!(!back.contains("后台失败"), "{back}");
    assert!(s.background_task_labels.contains_key("bg-run"));
    assert_eq!(s.background_task_labels["bg-bad"].exit_code, Some(1));
    assert_eq!(s.background_task_labels["bg-bad"].duration_ms, Some(30_000));
}

/// A failed background task never feeds the issue page. Opening the jobs list
/// is an index action, and a failure arriving while it is open simply appends
/// its record there — there is no acknowledgement state to carry or clear.
#[test]
fn a_background_failure_never_feeds_or_opens_the_issue_page() {
    let mut s = opened();
    s.status = RuntimeStatus::Busy;
    s.background_task_labels.insert(
        "bg-bad".into(),
        leveler_tui::state::BackgroundTaskChrome {
            ok: Some(false),
            exit_code: Some(1),
            duration_ms: Some(30_000),
            output: "Error: listen EADDRINUSE\n".into(),
            ..leveler_tui::state::BackgroundTaskChrome::running("npm start", 5)
        },
    );
    let home = rendered(&mut s, 140, 30);
    assert!(s.issue_hit.is_none(), "a failure offers no issue cell");
    assert!(s.background_hit.is_none(), "nothing is running");
    assert!(!home.contains("后台失败"), "{home}");

    // The list is reachable from the footer and lists the failure as a
    // record; opening it changes no acknowledgement state because none
    // exists.
    s.workbench_focus = leveler_tui::state::WorkbenchFocus::Background;
    reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.active_screen, Screen::ActivityList);
    s.background_list_selected = Some("bg-bad".into());
    let frame = render_screen_text(&mut s);
    assert!(frame.contains("npm start"), "{frame}");
    assert!(frame.contains("EADDRINUSE"), "{frame}");

    // A failure arriving while the list is open is the same kind of record.
    s.background_task_labels.insert(
        "bg-late".into(),
        leveler_tui::state::BackgroundTaskChrome {
            ok: Some(false),
            exit_code: Some(2),
            duration_ms: Some(1_000),
            ..leveler_tui::state::BackgroundTaskChrome::running("vite build", 9)
        },
    );
    let frame = render_screen_text(&mut s);
    assert!(frame.contains("vite build"), "{frame}");

    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, Screen::Conversation);
    let home = rendered(&mut s, 140, 30);
    assert!(!home.contains("后台失败"), "{home}");
    assert!(s.issue_hit.is_none());
    // And nothing was deleted: both records and their exit codes survive.
    assert_eq!(s.background_task_labels["bg-bad"].exit_code, Some(1));
    assert_eq!(s.background_task_labels["bg-late"].exit_code, Some(2));
}

/// The issue page's pointer contract, held at every width: each real issue —
/// a failed turn and a version mismatch — is one row, rows expand
/// independently without offering a detail entry, and both Esc and the
/// header's `←` step back one layer at a time.
#[test]
fn the_issue_page_mouse_and_layered_back_hold_at_every_width() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    for width in [40u16, 60, 80, 120] {
        let mut s = opened();
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::TurnFailed {
                error: "provider rejected the request".into(),
                failure: None,
                recovery: None,
            }),
        );
        s.runtime_version_mismatch = true;
        let click = |s: &mut AppState, column: u16, row: u16| {
            reduce(
                s,
                Action::Mouse(MouseEvent {
                    kind: MouseEventKind::Down(MouseButton::Left),
                    column,
                    row,
                    modifiers: KeyModifiers::empty(),
                }),
            )
        };

        // Open the page from the strip's issue cell.
        rendered(&mut s, width, 30);
        let (srow, _, sx1) = s.issue_hit.expect("issue cell hit");
        click(&mut s, sx1 - 1, srow);
        assert_eq!(s.active_screen, Screen::Issue);

        // Every painted row publishes exactly one hit, in order, inside the
        // viewport — no two rows share a line.
        rendered(&mut s, width, 30);
        let row_hits = s.issue_row_hits.clone();
        assert_eq!(row_hits.len(), 2, "one hit per real issue at {width}");
        for pair in row_hits.windows(2) {
            assert!(pair[0].0 < pair[1].0, "rows are ordered at {width}");
        }
        for (row, x0, x1, _) in &row_hits {
            assert!(*x0 < *x1 && *x1 <= width, "hit inside the page at {width}");
            assert!(*row < 30, "hit inside the viewport at {width}");
        }

        // Two rows expand independently — both open, no overlap. Each click
        // re-reads the freshly painted hits, exactly like a real pointer
        // following the layout as it grows.
        let keys: Vec<String> = row_hits.iter().map(|(_, _, _, key)| key.clone()).collect();
        for key in &keys {
            let page = rendered(&mut s, width, 30);
            let (row, x0, _, _) = s
                .issue_row_hits
                .iter()
                .find(|(_, _, _, k)| k == key)
                .cloned()
                .unwrap_or_else(|| panic!("{key} row hit at {width}:\n{page}"));
            click(&mut s, x0 + 1, row);
        }
        assert_eq!(s.issue_expanded.len(), 2, "two rows open at {width}");
        let page = rendered(&mut s, width, 30);
        let visible_open = s
            .issue_row_hits
            .iter()
            .filter(|(_, _, _, k)| s.issue_expanded.contains(k))
            .count();
        assert_eq!(
            page.matches('▾').count(),
            visible_open,
            "every visible open row shows its state at {width}:\n{page}"
        );
        assert!(
            !page.contains("查看任务详情"),
            "rows offer no detail entry at {width}:\n{page}"
        );

        // The page's own ← glyph mirrors Esc: first press collapses the open
        // selected row, the next leaves — never two levels at once.
        let (brow, bx0, _) = s.back_hit.expect("issue page back glyph");
        click(&mut s, bx0, brow);
        assert_eq!(s.active_screen, Screen::Issue);
        assert_eq!(s.issue_expanded.len(), 1, "the ← collapsed one row");
        let (brow, bx0, _) = s.back_hit.expect("issue page back glyph");
        click(&mut s, bx0, brow);
        assert_eq!(s.active_screen, Screen::Conversation);

        // Esc runs the same rule: collapse first, leave second.
        rendered(&mut s, width, 30);
        let (srow, _, sx1) = s.issue_hit.expect("issue cell hit");
        click(&mut s, sx1 - 1, srow);
        assert_eq!(s.active_screen, Screen::Issue);
        let page = rendered(&mut s, width, 30);
        let selected = s.issue_selected.clone().expect("a selected row");
        let (row, x0, _, _) = s
            .issue_row_hits
            .iter()
            .find(|(_, _, _, key)| key == &selected)
            .cloned()
            .unwrap_or_else(|| panic!("selected row missing at {width}:\n{page}"));
        click(&mut s, x0 + 1, row);
        assert!(s.issue_expanded.contains(&selected));
        reduce(&mut s, key(KeyCode::Esc));
        assert_eq!(
            s.active_screen,
            Screen::Issue,
            "Esc collapses the open row before it leaves the page at {width}"
        );
        reduce(&mut s, key(KeyCode::Esc));
        assert_eq!(s.active_screen, Screen::Conversation);
    }
}

/// Session switching keeps the facts apart: a return target never leaks
/// across, and the client projection is the on-screen session's own — a
/// failed task is a record, not a reminder that could carry over.
#[test]
fn a_session_switch_never_carries_return_targets_or_a_stale_projection() {
    let mut s = opened();
    s.status = RuntimeStatus::Busy;
    s.background_task_labels.insert(
        "bg-bad".into(),
        leveler_tui::state::BackgroundTaskChrome {
            ok: Some(false),
            exit_code: Some(1),
            duration_ms: Some(30_000),
            ..leveler_tui::state::BackgroundTaskChrome::running("npm start", 5)
        },
    );
    // The user is inside the failure's detail, opened from the issue page.
    s.active_screen = Screen::Activity;
    s.activity_open = Some(leveler_tui::activity::ActivityId::Background(
        "bg-bad".into(),
    ));
    s.detail_return = Some(Screen::Issue);

    // Switch to another session.
    let mut other = snapshot();
    other.id = SessionId::new("s2");
    other.goal = "another session".into();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: other }),
    );

    assert_eq!(
        s.detail_return, None,
        "a return target never survives into another session"
    );
    // Leaving the now-stale page goes to the conversation, never back into
    // the previous session's issue page.
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, Screen::Conversation);
    let home = rendered(&mut s, 140, 30);
    assert!(
        !home.contains("后台失败"),
        "a failed task never reminds on any session:\n{home}"
    );

    // The client projection belongs to the session on screen and is rebuilt
    // on a switch; the failure's durable record lives in the runtime's
    // registry.
    assert!(
        !s.background_task_labels.contains_key("bg-bad"),
        "the projection is the on-screen session's own"
    );
}

/// A failed turn is a blocking issue: the strip names it, the issue page
/// carries its typed subtitle, and expanding the row keeps the user on the
/// page — viewing never clears it, and only the runtime recovering does.
#[test]
fn a_failed_turn_is_a_blocking_issue_with_a_way_back() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnFailed {
            error: "provider rejected the request".into(),
            failure: None,
            recovery: None,
        }),
    );
    let workbench = rendered(&mut s, 140, 30);
    assert!(
        workbench.contains('✕') && workbench.contains("provider rejected the request"),
        "the blocking cell names the failure:\n{workbench}"
    );
    let (row, _, x1) = s.issue_hit.expect("issue cell hit");
    reduce(
        &mut s,
        Action::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: x1 - 1,
            row,
            modifiers: KeyModifiers::empty(),
        }),
    );
    assert_eq!(s.active_screen, Screen::Issue);
    let page = rendered(&mut s, 110, 24);
    assert!(page.contains("provider rejected the request"), "{page}");

    // Enter expands the row in place: the typed machine detail appears here,
    // and the page stays put.
    reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.active_screen, Screen::Issue, "Enter never jumps pages");
    let expanded = rendered(&mut s, 110, 24);
    assert!(expanded.contains('▾'), "{expanded}");

    // The failed turn survives viewing: it is a persistent fault, cleared
    // only by the runtime's own status change.
    reduce(&mut s, key(KeyCode::Esc));
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, Screen::Conversation);
    let home = rendered(&mut s, 140, 30);
    assert!(
        home.contains("provider rejected the request"),
        "the failed turn still stands after being viewed:\n{home}"
    );

    // The evidence survives: the failure block is still in the transcript.
    assert!(
        s.transcript
            .items()
            .iter()
            .any(|item| format!("{item:?}").contains("provider rejected the request")),
        "history keeps the failure"
    );
}

#[test]
fn ctrl_d_opens_diff_and_requests_it() {
    let mut s = opened();
    let effects = reduce(&mut s, ctrl('d'));
    assert_eq!(s.active_screen, Screen::Diff);
    assert!(matches!(
        effects.as_slice(),
        [Effect::Send(ClientCommand::RequestDiff { session_id, query_id: Some(_) })]
            if session_id == &SessionId::new("s1")
    ));
}

#[test]
fn diff_loading_is_distinct_from_empty() {
    use leveler_client_protocol::UiDiff;
    let mut s = opened();
    let effects = reduce(&mut s, ctrl('d'));
    assert!(
        s.diff_pending,
        "opening the Diff screen starts a load, not an answer"
    );
    let loading = rendered(&mut s, 80, 24);
    assert!(loading.contains("正在读取改动"), "{loading}");
    assert!(
        !loading.contains("无改动"),
        "loading must not claim the workspace is clean:\n{loading}"
    );

    let query_id = effects.iter().find_map(|effect| match effect {
        Effect::Send(ClientCommand::RequestDiff { query_id, .. }) => query_id.clone(),
        _ => None,
    });
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::DiffUpdated {
            query_id,
            diff: UiDiff { files: Vec::new() },
        }),
    );
    assert!(!s.diff_pending, "a response ends the load");
    let empty = rendered(&mut s, 80, 24);
    assert!(
        empty.contains("无改动"),
        "a loaded empty diff is reported as empty:\n{empty}"
    );
}

#[test]
fn reopening_the_diff_screen_returns_to_loading() {
    use leveler_client_protocol::UiDiff;
    let mut s = opened();
    reduce(&mut s, ctrl('d'));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::DiffUpdated {
            query_id: None,
            diff: UiDiff { files: Vec::new() },
        }),
    );
    assert!(!s.diff_pending);
    // Close and reopen: the old (empty) answer must not be shown as current
    // while the fresh request is in flight.
    reduce(&mut s, ctrl('d'));
    assert_eq!(s.active_screen, Screen::Conversation);
    reduce(&mut s, ctrl('d'));
    assert_eq!(s.active_screen, Screen::Diff);
    assert!(s.diff_pending);
    assert!(s.diff.is_none());
}

#[test]
fn diff_updated_sets_files_and_nav_clamps() {
    use leveler_client_protocol::{UiDiff, UiDiffFile};
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::DiffUpdated {
            query_id: None,
            diff: UiDiff {
                files: vec![
                    UiDiffFile {
                        path: "a.rs".into(),
                        added: 3,
                        removed: 1,
                        patch: None,
                    },
                    UiDiffFile {
                        path: "b.rs".into(),
                        added: 0,
                        removed: 5,
                        patch: None,
                    },
                ],
            },
        }),
    );
    assert_eq!(s.diff.as_ref().unwrap().files.len(), 2);
}

#[test]
fn a_requested_diff_is_applied_only_to_its_requesting_client() {
    use leveler_client_protocol::UiDiff;
    let mut s = opened();
    let effects = reduce(&mut s, ctrl('d'));
    let owned = effects.iter().find_map(|effect| match effect {
        Effect::Send(ClientCommand::RequestDiff { query_id, .. }) => query_id.clone(),
        _ => None,
    });
    assert!(
        owned.is_some(),
        "the TUI must own its diff query: {effects:?}"
    );

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::DiffUpdated {
            query_id: Some(leveler_client_protocol::CommandId::new("web-query")),
            diff: UiDiff { files: Vec::new() },
        }),
    );
    assert!(
        s.diff.is_none(),
        "a foreign response must not replace the diff"
    );

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::DiffUpdated {
            query_id: owned,
            diff: UiDiff { files: Vec::new() },
        }),
    );
    assert!(s.diff.is_some());
}

#[test]
fn session_completed_pushes_completion_block() {
    use leveler_client_protocol::UiCompletionReport;
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionCompleted {
            report: UiCompletionReport {
                files_changed: 3,
                added: 86,
                removed: 31,
                success: true,
            },
        }),
    );
    assert!(matches!(
        s.transcript.items().last(),
        Some(TranscriptItem::Completion(_))
    ));
}

#[test]
fn retired_work_mode_commands_do_not_change_session_axes_or_open_a_picker() {
    for command in ["/work-mode", "/work-mode economy", "/work_mode balanced"] {
        let mut s = opened();
        typed(&mut s, command);
        let effects = reduce(&mut s, key(KeyCode::Enter));
        assert!(s.overlay.is_none(), "{command}");
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::Send(ClientCommand::SetProductAxes { .. }))),
            "{command}: {effects:?}"
        );
        assert_eq!(s.collaboration, "chat");
    }
}

#[test]
fn bare_collab_opens_picker() {
    let mut s = opened();
    typed(&mut s, "/collab");
    reduce(&mut s, key(KeyCode::Enter));
    let Some(Overlay::CollabPicker(model)) = &s.overlay else {
        panic!("bare /collab must open the picker, got {:?}", s.overlay);
    };
    let focused = model
        .visible_rows()
        .into_iter()
        .find(|(_, _, on)| *on)
        .map(|(_, o, _)| o.key.as_str());
    assert_eq!(focused, Some("chat"));
}

#[test]
fn permission_picker_selects_ask_and_the_chip_follows_the_ack() {
    let mut s = opened();
    typed(&mut s, "/permission");
    reduce(&mut s, key(KeyCode::Enter));
    assert!(matches!(s.overlay, Some(Overlay::ModePicker(_))));
    // Default assisted=auto; first row is ask (request_approval).
    reduce(&mut s, key(KeyCode::Up));
    reduce(&mut s, key(KeyCode::Enter));
    // The picker records the choice; the chip does not lead the runtime.
    assert_eq!(
        s.pending_permission,
        Some(PermissionProfile::RequestApproval)
    );
    assert_eq!(
        s.mode,
        PermissionProfile::Assisted,
        "the chip waits for SessionUpdated, not the selection"
    );

    let mut snap = snapshot();
    snap.mode = PermissionProfile::RequestApproval;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated { session: snap }),
    );
    assert_eq!(s.mode, PermissionProfile::RequestApproval);
    assert_eq!(s.mode_label, "RequestApproval");
    assert_eq!(
        s.pending_permission, None,
        "the ack clears what was pending"
    );
}

#[test]
fn slash_collab_plan_sets_collaboration_without_touching_permission() {
    let mut s = opened();
    assert_eq!(s.mode, PermissionProfile::Assisted);
    typed(&mut s, "/collab plan");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.collaboration, "plan");
    assert_eq!(
        s.mode,
        PermissionProfile::Assisted,
        "plan is a runtime-derived read-only TOOL overlay; the TUI must not fabricate \
         a permission change it never sent"
    );
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::Send(ClientCommand::SetProductAxes {
                collaboration,
                ..
            }) if collaboration == "plan"
        )),
        "effects={effects:?}"
    );
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::Send(ClientCommand::SetPermissionProfile { .. }))),
        "plan must not send a permission change: {effects:?}"
    );
}

#[test]
fn tools_screen_filter_narrows_to_shell() {
    let mut s = opened();
    tool_started(&mut s, "t1", "read", "a.rs");
    tool_completed(&mut s, "t1", true);
    tool_started(&mut s, "t2", "run_command", "cargo test");
    tool_completed(&mut s, "t2", true);

    reduce(&mut s, ctrl('t'));
    // All -> Read -> Write -> Shell
    reduce(&mut s, key(KeyCode::Tab));
    reduce(&mut s, key(KeyCode::Tab));
    reduce(&mut s, key(KeyCode::Tab));
    use leveler_tui::screen::ToolFilter;
    assert_eq!(s.tools_screen.filter, ToolFilter::Shell);
}

#[test]
fn every_menu_slash_command_is_handled() {
    // Guard against menu/handler drift: every command advertised in the slash
    // popup must be wired in the reducer (not fall through to "未知命令").
    // This caught `/tools` being listed but unhandled.
    for name in leveler_tui::screen::SLASH_DEFS.iter().map(|d| d.name) {
        let mut s = state();
        reduce(&mut s, Action::Paste(name.to_string()));
        reduce(&mut s, key(KeyCode::Enter));
        let unknown = s
            .notification
            .as_ref()
            .map(|n| n.message.contains("未知命令"))
            .unwrap_or(false);
        assert!(
            !unknown,
            "menu command {name} is advertised but not handled"
        );
    }
}

#[test]
fn backspace_on_empty_composer_removes_last_attachment() {
    use leveler_client_protocol::{AttachmentId, AttachmentKind, AttachmentRef};
    let att = |n: &str| AttachmentRef {
        id: AttachmentId::new(n),
        kind: AttachmentKind::Image,
        name: n.to_string(),
        mime_type: "image/png".into(),
        size_bytes: 1,
        sha256: "x".into(),
        width: None,
        height: None,
        source_path: None,
        preview_path: None,
    };
    let mut s = state();
    for name in ["a", "b"] {
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::AttachmentAdded {
                command_id: None,
                attachment: att(name),
            }),
        );
    }
    assert_eq!(s.composer.text(), "[图片 #1] [图片 #2] ");

    // Backspace over the last token removes the image it named, and the one
    // still in the sentence keeps its place.
    reduce(&mut s, key(KeyCode::Backspace));
    reduce(&mut s, key(KeyCode::Backspace));
    assert_eq!(s.pending_attachments.len(), 1);
    assert_eq!(s.pending_attachments[0].id.as_str(), "a");
    assert_eq!(s.composer.text(), "[图片 #1] ");

    // Backspace over ordinary text leaves the images alone.
    typed(&mut s, "x");
    reduce(&mut s, key(KeyCode::Backspace));
    assert_eq!(
        s.pending_attachments.len(),
        1,
        "text backspace must not drop attachments"
    );
    assert_eq!(s.composer.text(), "[图片 #1] ");
}

// ---- 修复回归锁定：排队草稿 / 未知命令 / Alt+Backspace ----------------------

#[test]
fn completed_turn_does_not_guess_input_suggestion_from_freeform_answer() {
    let mut s = opened();
    let id = MessageId::new("handoff");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: id.clone(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: id.clone(),
            delta: "权限检查已经完成。\n\n下一步：运行标签预置脚本。".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageCompleted { message_id: id }),
    );

    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));

    assert!(matches!(
        s.transcript.items().last(),
        Some(TranscriptItem::TurnEnd(_))
    ));
    assert!(
        s.composer.is_empty(),
        "freeform assistant text must not be promoted into user input"
    );
    assert_eq!(
        s.prompt_suggestion, None,
        "freeform prose is not a structured next step"
    );
}

#[test]
fn turn_handoff_never_overwrites_a_draft_typed_while_busy() {
    let mut s = opened();
    let id = MessageId::new("handoff");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: id.clone(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: id.clone(),
            delta: "已完成。下一步：运行完整测试。".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageCompleted { message_id: id }),
    );
    typed(&mut s, "我自己的下一条消息");

    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));

    assert_eq!(s.composer.text(), "我自己的下一条消息");
    assert_eq!(
        s.prompt_suggestion, None,
        "a draft wins: no ghost is parked to ambush the user later"
    );
    assert!(matches!(
        s.transcript.items().last(),
        Some(TranscriptItem::TurnEnd(_))
    ));
}

#[test]
fn incomplete_turn_suggests_continue_when_no_specific_next_step_exists() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnIncomplete {
            reason: "本轮资源窗口已用完，当前改动已经保留".into(),
        }),
    );

    assert_eq!(s.prompt_suggestion.as_deref(), Some("继续"));
    assert!(
        s.composer.is_empty(),
        "the suggestion is ghost text, never buffer content"
    );
    assert!(leveler_tui::suggestion::is_visible(&s));
    assert!(matches!(
        s.transcript.items().last(),
        Some(TranscriptItem::TurnEnd(end))
            if end.detail.as_deref() == Some("本轮资源窗口已用完，当前改动已经保留")
    ));
}

#[test]
fn goal_completion_uses_structured_summary_only_for_the_input_suggestion() {
    let mut s = opened();
    let id = ToolCallId::new("goal");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: id.clone(),
            name: "update_goal".into(),
            arguments: serde_json::json!({
                "status": "complete",
                "summary": "实现和测试都已完成。",
                "next_step": "提交当前改动"
            })
            .to_string(),
            parallel: false,
            model_step: None,
            answer_effect: Some(AnswerEffect::Bookkeeping),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id,
            ok: true,
            preview: "目标已完成".into(),
            duration_ms: 10,
            applied_diff: None,
        }),
    );

    // A delivered completion has the answer behind it; a bare TurnCompleted
    // is rewritten to NoFinalAnswer and is not a completion terminal.
    let answer = MessageId::new("goal-answer");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: answer.clone(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: answer.clone(),
            delta: "实现和测试都已完成。".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageCompleted { message_id: answer }),
    );

    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));

    assert!(matches!(
        s.transcript.items().last(),
        Some(TranscriptItem::Recap(block))
            if block.next_step.as_deref() == Some("提交当前改动")
    ));
    assert_eq!(s.prompt_suggestion.as_deref(), Some("提交当前改动"));
    assert!(s.composer.is_empty());
}

#[test]
fn goal_completion_without_structured_next_step_has_no_suggestion() {
    let mut s = opened();
    let id = ToolCallId::new("goal-no-next");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: id.clone(),
            name: "update_goal".into(),
            arguments: serde_json::json!({
                "status": "complete",
                "summary": "实现和测试都已完成。"
            })
            .to_string(),
            parallel: false,
            model_step: None,
            answer_effect: Some(AnswerEffect::Bookkeeping),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id,
            ok: true,
            preview: "目标已完成".into(),
            duration_ms: 10,
            applied_diff: None,
        }),
    );

    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));

    assert!(s.composer.is_empty());
    assert_eq!(s.prompt_suggestion, None);
}

#[test]
fn unknown_slash_command_keeps_composer_content() {
    let mut s = opened();
    typed(&mut s, "/tmp 目录是干嘛的");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty());
    assert_eq!(
        s.composer.text(),
        "/tmp 目录是干嘛的",
        "unknown command must not swallow the typed text"
    );
    assert!(s.notification.is_some(), "warn about the unknown command");
}

#[test]
fn known_slash_command_still_runs() {
    let mut s = opened();
    typed(&mut s, "/help");
    reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.active_screen, Screen::Help);
    assert!(s.composer.is_empty());
}

#[test]
fn plain_message_with_default_chat_collab_stays_chat() {
    let mut s = opened();
    // Default chat mode has no update_goal chrome on plain Enter.
    assert_eq!(s.collaboration, "chat");
    typed(&mut s, "你好");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Submit { command: ClientCommand::SubmitMessage { content, .. }, .. }] if content == "你好"
        ),
        "submit still uses SubmitMessage (runtime maps collab→profile): {effects:?}"
    );
    assert!(
        !s.goal_mode_active,
        "default collaboration=chat must not mark goal_mode_active"
    );
}

/// The axis the runtime records decides the chrome even when the client did
/// not open the session. A chat axis adopted from a snapshot keeps a plain
/// Enter out of the goal chrome, exactly as the local default does — so the
/// runtime, not a client-side initial value, is what the user sees.
#[test]
fn a_chat_axis_adopted_from_the_runtime_keeps_submits_out_of_goal_chrome() {
    let mut s = state();
    let mut goal = snapshot();
    goal.collaboration = Some("goal".into());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated { session: goal }),
    );
    assert_eq!(s.collaboration, "goal");

    let mut chat = snapshot();
    chat.collaboration = Some("chat".into());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated { session: chat }),
    );
    assert_eq!(s.collaboration, "chat");
    typed(&mut s, "你好");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Submit {
                command: ClientCommand::SubmitMessage { .. },
                ..
            }]
        ),
        "{effects:?}"
    );
    assert!(
        !s.goal_mode_active,
        "an adopted chat axis must not mirror a goal turn"
    );
}

#[test]
fn plain_message_with_goal_collab_marks_goal_mode() {
    let mut s = opened();
    s.collaboration = "goal".into();
    typed(&mut s, "实现登录");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Submit { command: ClientCommand::SubmitMessage { content, .. }, .. }] if content == "实现登录"
        ),
        "{effects:?}"
    );
    assert!(
        s.goal_mode_active,
        "explicit collaboration=goal must mark goal_mode_active"
    );
}

#[test]
fn a_continuation_phrase_is_a_plain_message() {
    let mut s = opened();
    typed(&mut s, "继续");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Submit { command: ClientCommand::SubmitMessage { content, .. }, .. }]
                if content == "继续"
        ),
        "the client does not classify `继续`; the runtime's structured intent does: {effects:?}"
    );
    assert!(
        !s.goal_mode_active,
        "an ordinary message is not mirrored as a fresh goal turn"
    );
}

#[test]
fn a_continuation_amendment_travels_verbatim_in_the_plain_message() {
    let mut s = opened();
    typed(&mut s, "继续，但是先不要跑测试");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Submit { command: ClientCommand::SubmitMessage { content, .. }, .. }]
                if content == "继续，但是先不要跑测试"
        ),
        "the user's words reach the runtime unchanged: {effects:?}"
    );
}

#[test]
fn a_new_request_starting_with_continue_is_a_plain_message() {
    let mut s = opened();
    typed(&mut s, "继续之前的退款审计任务");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Submit { command: ClientCommand::SubmitMessage { content, .. }, .. }]
                if content == "继续之前的退款审计任务"
        ),
        "a new request is not a continuation: {effects:?}"
    );
}

#[test]
fn plain_message_with_chat_collab_stays_chat() {
    let mut s = opened();
    s.collaboration = "chat".into();
    typed(&mut s, "随便聊聊");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(matches!(
        effects.as_slice(),
        [Effect::Submit { command: ClientCommand::SubmitMessage { content, .. }, .. }] if content == "随便聊聊"
    ));
    assert!(!s.goal_mode_active);
}

#[test]
fn slash_goal_runs_explicit_goal_command() {
    let mut s = opened();
    typed(&mut s, "/goal 修复红叉显示");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Submit { command: ClientCommand::RunGoal { content, .. }, .. }]
                if content == "修复红叉显示"
        ),
        "/goal should run the explicit goal path: {effects:?}"
    );
    assert!(s.composer.is_empty());
    assert!(s.goal_mode_active);
    assert_eq!(
        s.collaboration, "goal",
        "`/goal <task>` is a durable goal axis, mirrored locally for the status chip"
    );
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    assert!(!s.goal_mode_active);
}

#[test]
fn slash_goal_while_busy_steers_the_running_turn_with_the_command_verbatim() {
    // The runtime owns `/goal` parsing on the steer path. The client must send
    // the command text unchanged (not strip it, not invent a second axis
    // flag): that is what lets a Goal declared mid-turn upgrade the RUNNING
    // executor instead of being injected as literal prose.
    let mut s = opened();
    s.status = RuntimeStatus::Busy;
    typed(&mut s, "/goal 继续完成运营端");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Submit { command: ClientCommand::SteerCurrentTurn { content, .. }, .. }]
                if content == "/goal 继续完成运营端"
        ),
        "busy `/goal` must steer the runtime-owned command: {effects:?}"
    );
}

#[test]
fn slash_goal_requires_a_goal() {
    let mut s = opened();
    typed(&mut s, "/goal");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty());
    assert!(
        s.notification
            .as_ref()
            .is_some_and(|n| n.message.contains("用法: /goal"))
    );
}

#[test]
fn the_removed_develop_command_starts_nothing() {
    let mut s = opened();
    typed(&mut s, "/develop 修复 TUI 中计划进度没有实时更新的问题");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        effects.is_empty(),
        "a removed command must not reach the runtime: {effects:?}"
    );
    let notice = s
        .notification
        .as_ref()
        .expect("an unknown command is named, not swallowed");
    assert!(
        notice.message.contains("未知命令: /develop"),
        "the user learns the command is gone: {:?}",
        notice
    );
    assert!(!s.is_busy(), "no workflow, no goal, no chat turn starts");
    assert_eq!(
        s.composer.text(),
        "/develop 修复 TUI 中计划进度没有实时更新的问题",
        "the text is kept, never silently rewritten into a message"
    );
}

#[test]
fn the_removed_develop_command_is_never_queued_while_busy() {
    let mut s = opened();
    typed(&mut s, "/goal 第一个任务");
    reduce(&mut s, key(KeyCode::Enter));
    assert!(s.is_busy(), "the goal turn is running");

    typed(&mut s, "/develop 第二个任务");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        effects.is_empty(),
        "a removed command is not a queued chat message either: {effects:?}"
    );
    assert!(
        s.pending_inputs.is_empty(),
        "nothing is held back for the next turn: {:?}",
        s.pending_inputs
    );
}

#[test]
fn an_ordinary_message_takes_the_ordinary_path() {
    let mut s = opened();
    typed(&mut s, "修复 TUI 的计划进度问题");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Submit { command: ClientCommand::SubmitMessage { content, .. }, .. }]
                if content == "修复 TUI 的计划进度问题"
        ),
        "plain text must still take the ordinary path: {effects:?}"
    );
}

#[test]
fn alt_backspace_deletes_word_not_attachment() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AttachmentAdded {
            command_id: None,
            attachment: attachment("a1"),
        }),
    );
    typed(&mut s, "hello world");
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::ALT)),
    );
    assert_eq!(
        s.composer.text(),
        "[图片 #1] hello ",
        "a word, not the image"
    );
    assert_eq!(
        s.pending_attachments.len(),
        1,
        "word delete stops at the image's name"
    );
}

/// Option+← is word-left, and the Meta encoding macOS terminals send by
/// default (ESC b → Alt+b) must reach that binding instead of typing a `b`.
#[test]
fn option_left_moves_by_word_and_never_types_b() {
    let mut s = opened();
    typed(&mut s, "hello world");
    // CSI-modifier form: a terminal that reports Option+← as Alt+Left.
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Left, KeyModifiers::ALT)),
    );
    assert_eq!(s.composer.text(), "hello world");
    assert_eq!(s.composer.cursor(), 6);
    // Meta encoding: Option+← arrives as Alt+b (readline backward-word).
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT)),
    );
    assert_eq!(s.composer.text(), "hello world", "Meta+b typed a b");
    assert_eq!(s.composer.cursor(), 0);
}

/// Option+→ is word-right, and the Meta encoding (ESC f → Alt+f) must not
/// insert an `f`.
#[test]
fn option_right_moves_by_word_and_never_types_f() {
    let mut s = opened();
    typed(&mut s, "hello world");
    reduce(&mut s, key(KeyCode::Home));
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Right, KeyModifiers::ALT)),
    );
    assert_eq!(s.composer.text(), "hello world");
    assert_eq!(s.composer.cursor(), 5);
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::ALT)),
    );
    assert_eq!(s.composer.text(), "hello world", "Meta+f typed an f");
    assert_eq!(s.composer.cursor(), 11);
}

/// Rapid alternating Option+←/→ leaves the draft exactly as typed.
#[test]
fn rapid_option_word_navigation_does_not_pollute_the_draft() {
    let mut s = opened();
    typed(&mut s, "hello world test");
    for _ in 0..4 {
        reduce(
            &mut s,
            Action::Key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT)),
        );
        reduce(
            &mut s,
            Action::Key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::ALT)),
        );
    }
    assert_eq!(s.composer.text(), "hello world test");
}

/// Plain b and f are ordinary text: the word-motion bindings are Alt-only.
#[test]
fn plain_b_and_f_still_insert() {
    let mut s = opened();
    typed(&mut s, "bf");
    assert_eq!(s.composer.text(), "bf");
}

#[test]
fn activity_clears_when_the_tool_completes() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReasoningDelta {
            delta: "previous-step analysis".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("t1"),
            name: "read".into(),
            arguments: r#"{"path":"src/lib.rs"}"#.into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        }),
    );
    assert!(s.activity.is_some());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id: ToolCallId::new("t1"),
            ok: true,
            preview: "ok".into(),
            duration_ms: 3,
            applied_diff: None,
        }),
    );
    assert!(
        s.activity.is_none(),
        "a finished tool must not linger in the status line while the model thinks"
    );
    // The reasoning that preceded the tool is now a frozen Thought in history
    // (the runtime never reported a boundary, so it reads interrupted), not a
    // status scratch that vanishes.
    assert!(!s.transcript.is_thinking());
    let thought = s
        .transcript
        .items()
        .iter()
        .find_map(|i| match i {
            TranscriptItem::Thought(b) => Some(b),
            _ => None,
        })
        .expect("reasoning is preserved as a Thought");
    assert!(thought.done && thought.interrupted);
    assert_eq!(thought.text, "previous-step analysis");
}

/// One background lifecycle reads as one named activity: the conversation
/// row and the strip's count carry the start, the exit settles that exact
/// task, and the opaque runtime id is never the user-facing label. Two
/// concurrent tasks stay distinct, keyed by that id — never by matching text.
#[test]
fn background_task_lifecycle_is_named_not_id_addressed() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskStarted {
            task_id: "bg-7f3a".into(),
            program: "cargo".into(),
            args: vec!["test".into(), "-p".into(), "leveler-tui".into()],
            pid: None,
        }),
    );
    assert!(
        s.notification.is_none(),
        "a start raises no second notice: {:?}",
        s.notification
    );
    let label = s.background_task_labels["bg-7f3a"].label.clone();
    assert!(label.contains("cargo test"), "names the command: {label}");
    assert!(
        !label.contains("bg-7f3a"),
        "opaque id is not the label: {label}"
    );
    let frame = rendered(&mut s, 120, 30);
    assert!(frame.contains("后台 1"), "{frame}");

    // A second task in flight: the map keeps them apart by identity.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskStarted {
            task_id: "bg-91c2".into(),
            program: "npm".into(),
            args: vec!["run".into(), "dev".into()],
            pid: None,
        }),
    );
    assert!(s.notification.is_none(), "{:?}", s.notification);
    let frame = rendered(&mut s, 120, 30);
    assert!(frame.contains("后台 2"), "{frame}");

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskExited {
            task_id: "bg-7f3a".into(),
            exit_code: Some(0),
            duration_ms: 12_000,
            ok: true,
            stopped: false,
            output: String::new(),
        }),
    );
    assert!(
        s.notification.is_none(),
        "a terminal is a record on the task's own row, never an input-area notice"
    );
    let noted = s
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            TranscriptItem::Note(text) => Some(text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!noted.contains("bg-7f3a"), "no opaque id: {noted}");
    assert!(
        s.background_task_labels
            .get("bg-7f3a")
            .is_some_and(|c| !c.is_running() && c.ok == Some(true)),
        "a settled task is retained as terminal so its detail stays reopenable"
    );
    assert!(
        s.background_task_labels
            .get("bg-91c2")
            .is_some_and(|c| c.is_running()),
        "the still-running task is still live chrome"
    );
    assert!(
        s.transcript
            .items()
            .iter()
            .any(|item| format!("{item:?}").contains("cargo test")),
        "the terminal fact remains visible in transcript history"
    );
    let frame = rendered(&mut s, 120, 30);
    assert!(
        frame.contains("后台 1"),
        "only the live task counts:\n{frame}"
    );

    // A failure is a record with its terminal facts — never a banner, never
    // an issue cell, never a reminder.
    s.notification = None;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskExited {
            task_id: "bg-91c2".into(),
            exit_code: Some(1),
            duration_ms: 900,
            ok: false,
            stopped: false,
            output: String::new(),
        }),
    );
    assert!(
        s.notification.is_none(),
        "a failure posts no banner: {:?}",
        s.notification
    );
    let failed = s.background_task_labels.get("bg-91c2").expect("task");
    assert!(failed.is_failed());
    assert_eq!(failed.exit_code, Some(1), "the exit code is kept");
    assert_eq!(failed.duration_ms, Some(900));
    assert!(
        s.background_task_labels
            .get("bg-7f3a")
            .is_some_and(|c| !c.is_running()),
        "the settled task is still history"
    );
    let frame = rendered(&mut s, 120, 30);
    assert!(
        !frame.contains("后台失败"),
        "no persistent failure reminder:\n{frame}"
    );
    assert!(
        !frame.contains("后台 1"),
        "nothing is running, so nothing counts:\n{frame}"
    );
    assert!(s.issue_hit.is_none(), "{:?}", s.issue_hit);
}

/// An exit whose start was never seen (reconnect) must not invent a name.
#[test]
fn an_unlabeled_background_exit_falls_back_to_a_truthful_generic() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskExited {
            task_id: "bg-unknown".into(),
            exit_code: Some(0),
            duration_ms: 5,
            ok: true,
            stopped: false,
            output: String::new(),
        }),
    );
    assert!(
        s.notification.is_none(),
        "a lifecycle terminal never raises an input-area notice"
    );
    let msg = s
        .transcript
        .items()
        .iter()
        .find_map(|item| match item {
            TranscriptItem::Note(text) => Some(text.clone()),
            _ => None,
        })
        .expect("a task with no row of its own leaves a conversation record");
    assert!(!msg.contains("bg-unknown"), "{msg}");
    assert!(msg.contains("后台任务"), "generic but truthful: {msg}");
}

/// The reconnect snapshot is the runtime's answer to "what is still running?".
/// A running task the snapshot no longer lists stops counting as running, but
/// it is NOT deleted: with no durable record the snapshot cannot say how it
/// ended, so the row stays with an open (unknown) state. A task the snapshot
/// does list stays live, and terminal history survives either way.
#[test]
fn a_reconnect_snapshot_is_authoritative_for_background_tasks() {
    let mut s = opened();
    for id in ["bg-kept", "bg-gone", "bg-done"] {
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::BackgroundTaskStarted {
                task_id: id.into(),
                program: "sleep".into(),
                args: vec!["600".into()],
                pid: Some(1),
            }),
        );
    }
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskExited {
            task_id: "bg-done".into(),
            exit_code: Some(0),
            duration_ms: 2_000,
            ok: true,
            stopped: false,
            output: String::new(),
        }),
    );

    let mut snap = snapshot();
    snap.status = "running".into();
    snap.active_background_tasks = vec![leveler_client_protocol::UiActiveBackgroundTask {
        task_id: "bg-kept".into(),
        program: "sleep".into(),
        args: vec!["600".into()],
        elapsed_ms: 12_000,
        pid: Some(1),
        ready_evidence: None,
        lifetime: Some("runtime".into()),
    }];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );

    assert!(
        s.background_task_labels
            .get("bg-kept")
            .is_some_and(|chrome| chrome.is_running()),
        "a task the runtime still reports stays live"
    );
    assert!(
        s.background_task_labels
            .get("bg-gone")
            .is_some_and(|chrome| {
                !chrome.is_running()
                    && chrome.outcome() == leveler_tui::state::BackgroundOutcome::Unknown
            }),
        "a vanished running task keeps an open state instead of disappearing"
    );
    assert!(
        s.background_task_labels
            .get("bg-done")
            .is_some_and(|chrome| !chrome.is_running() && chrome.ok == Some(true)),
        "the TUI's own terminal history is not discarded by a reconnect"
    );
    let frame = rendered(&mut s, 120, 30);
    assert!(
        frame.contains("后台 1"),
        "only the runtime-confirmed running task is counted:\n{frame}"
    );
}

/// Live output is appended to the same projection the detail page reads, so a
/// running task's page grows as the process writes. Output for a task this
/// session never saw does not invent an entry.
#[test]
fn background_output_streams_into_the_task_projection() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskStarted {
            task_id: "bg-out".into(),
            program: "make".into(),
            args: vec!["up".into()],
            pid: None,
        }),
    );
    for chunk in ["[+] Building web\n", "server listening on :3000\n"] {
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::BackgroundTaskOutput {
                task_id: "bg-out".into(),
                chunk: chunk.into(),
            }),
        );
    }
    let output = &s.background_task_labels.get("bg-out").unwrap().output;
    assert!(output.contains("[+] Building web"), "{output:?}");
    assert!(output.contains("server listening on :3000"), "{output:?}");

    // The terminal log is authoritative over the streamed tail: a lagged
    // chunk can never leave the finished page short.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskExited {
            task_id: "bg-out".into(),
            exit_code: Some(0),
            duration_ms: 1234,
            ok: true,
            stopped: false,
            output: "[+] Building web\nserver listening on :3000\nrequest 200 OK\n".into(),
        }),
    );
    assert_eq!(
        s.background_task_labels.get("bg-out").unwrap().output,
        "[+] Building web\nserver listening on :3000\nrequest 200 OK\n"
    );

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskOutput {
            task_id: "bg-never-started".into(),
            chunk: "stray".into(),
        }),
    );
    assert!(
        !s.background_task_labels.contains_key("bg-never-started"),
        "output for an unseen task must not fabricate a row"
    );
}

/// `x` on a running background-task detail stops exactly that task, through
/// the runtime's own cancellation command — never a PID, never just closing
/// the page. Esc keeps the old non-destructive meaning.
#[test]
fn x_on_a_running_background_detail_cancels_that_task_only() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskStarted {
            task_id: "bg-2".into(),
            program: "cargo".into(),
            args: vec!["test".into()],
            pid: None,
        }),
    );
    s.activity_selected = Some(leveler_tui::activity::ActivityId::Background("bg-2".into()));
    s.activity_open = Some(leveler_tui::activity::ActivityId::Background("bg-2".into()));
    s.active_screen = Screen::Activity;
    let effects = reduce(&mut s, raw_char('x'));
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::Send(
                leveler_client_protocol::ClientCommand::CancelBackgroundTask { task_id, .. }
            ) if task_id == "bg-2"
        )),
        "x must stop the shown task through the runtime: {effects:?}"
    );
    // Esc is not a stop: it only leaves the page.
    let esc = reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
    );
    assert!(esc.is_empty(), "Esc must not stop the task: {esc:?}");
    assert_eq!(s.active_screen, Screen::Conversation);
    assert!(
        s.background_task_labels
            .get("bg-2")
            .is_some_and(|c| c.is_running()),
        "leaving the page must not settle the task"
    );
}

/// A task that finishes while its detail is open keeps the detail open and
/// switches it to the terminal state; the row stays reopenable afterwards.
#[test]
fn a_finished_background_task_keeps_its_detail_and_reopens_from_the_row() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskStarted {
            task_id: "bg-2".into(),
            program: "cargo".into(),
            args: vec!["test".into(), "--workspace".into()],
            pid: None,
        }),
    );
    s.activity_selected = Some(leveler_tui::activity::ActivityId::Background("bg-2".into()));
    s.activity_open = Some(leveler_tui::activity::ActivityId::Background("bg-2".into()));
    s.active_screen = Screen::Activity;
    s.background_task_labels
        .get_mut("bg-2")
        .unwrap()
        .output
        .push_str("test result: ok\n");

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskExited {
            task_id: "bg-2".into(),
            exit_code: Some(0),
            duration_ms: 8_000,
            ok: true,
            stopped: false,
            output: String::new(),
        }),
    );
    assert_eq!(
        s.active_screen,
        Screen::Activity,
        "exit must not close the viewer"
    );
    assert_eq!(
        s.activity_open,
        Some(leveler_tui::activity::ActivityId::Background("bg-2".into()))
    );
    assert!(
        s.background_task_labels
            .get("bg-2")
            .is_some_and(|c| c.ok == Some(true) && !c.is_running()),
        "the entry is terminal but retained"
    );

    // Esc only closes the viewer; the task is still reopenable.
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, Screen::Conversation);
    assert!(s.activity_open.is_none());
    assert!(s.background_task_labels.contains_key("bg-2"));

    // The task is still in the projection, so the list page reopens it: the
    // footer summary is the entry point now that no task row sits in the
    // conversation body.
    s.workbench_focus = leveler_tui::state::WorkbenchFocus::Background;
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        effects.is_empty(),
        "opening the list sends nothing: {effects:?}"
    );
    assert_eq!(s.active_screen, Screen::ActivityList);
    // Only one task exists, so it is selected; Enter focuses its live log.
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        effects.is_empty(),
        "focusing a finished task's log sends nothing: {effects:?}"
    );
    assert_eq!(s.active_screen, Screen::ActivityList);
    assert_eq!(
        s.background_list_focus,
        leveler_tui::activity::BackgroundPane::Output
    );
    let frame = render_screen_text(&mut s);
    assert!(frame.contains("test result: ok"), "{frame}");
}

#[test]
fn activity_enter_opens_detail_and_esc_closes_without_cancel() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskStarted {
            task_id: "bg-2".into(),
            program: "cargo".into(),
            args: vec!["test".into(), "--workspace".into()],
            pid: None,
        }),
    );
    reduce(&mut s, key(KeyCode::Tab));
    reduce(&mut s, key(KeyCode::Tab));
    // A background-only session focuses the footer summary, never a strip row.
    assert_eq!(
        s.workbench_focus,
        leveler_tui::state::WorkbenchFocus::Background
    );
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.active_screen, Screen::ActivityList);
    assert!(
        !effects
            .iter()
            .any(|e| format!("{e:?}").contains("Cancel") || format!("{e:?}").contains("Kill")),
        "Enter must not cancel: {effects:?}"
    );
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.active_screen, Screen::ActivityList);
    assert_eq!(
        s.background_list_focus,
        leveler_tui::activity::BackgroundPane::Output
    );
    assert!(
        effects.is_empty(),
        "focusing a background log sends nothing: {effects:?}"
    );
    // First Esc leaves the log, the second closes the page; neither cancels.
    let effects = reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(
        s.background_list_focus,
        leveler_tui::activity::BackgroundPane::List
    );
    assert!(
        effects.is_empty(),
        "Esc back to the list sends no command: {effects:?}"
    );
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, Screen::Conversation);
    assert!(
        s.background_task_labels
            .get("bg-2")
            .is_some_and(|c| c.is_running())
    );
}

/// The full three-level flow: conversation → footer summary → list → a task's
/// own detail. Opening the list is an index action and viewing a task's
/// detail is a read — neither acknowledges anything, because a failed task
/// has no reminder state. The records (terminal state, exit code, output)
/// are never deleted.
#[test]
fn viewing_a_tasks_detail_is_a_read_and_acknowledges_nothing() {
    let mut s = opened();
    s.locale = leveler_tui::Locale::En;
    for (id, program, args) in [
        ("bg-run", "make", vec!["up"]),
        ("bg-fail", "npm", vec!["start"]),
        ("bg-fail2", "vite", vec!["build"]),
    ] {
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::BackgroundTaskStarted {
                task_id: id.into(),
                program: program.into(),
                args: args.into_iter().map(String::from).collect(),
                pid: None,
            }),
        );
    }
    for id in ["bg-fail", "bg-fail2"] {
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::BackgroundTaskExited {
                task_id: id.into(),
                exit_code: Some(1),
                duration_ms: 30_000,
                ok: false,
                stopped: false,
                output: "Error: listen EADDRINUSE\n".into(),
            }),
        );
    }

    // Footer focus → Enter opens the list. The list is an index, and a
    // failure is only ever a row in it.
    s.workbench_focus = leveler_tui::state::WorkbenchFocus::Background;
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "opening sends nothing: {effects:?}");
    assert_eq!(s.active_screen, Screen::ActivityList);

    let frame = render_screen_text(&mut s);
    assert!(frame.contains("Running"), "{frame}");
    assert!(frame.contains("Recently finished"), "{frame}");
    assert!(frame.contains("npm") && frame.contains("make"), "{frame}");
    assert!(
        !frame.contains("background failed"),
        "the list carries records, not reminders:\n{frame}"
    );

    // Enter on the failed task focuses its own detail (command, exit code,
    // retained output). Reading it changes nothing else.
    s.background_list_selected = Some("bg-fail".into());
    reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.active_screen, Screen::ActivityList);
    let detail = render_screen_text(&mut s);
    assert!(detail.contains("EADDRINUSE"), "{detail}");
    assert!(detail.contains("EXIT 1"), "{detail}");
    // The history is untouched: the terminal records and their output survive.
    assert!(s.background_task_labels.contains_key("bg-fail"));
    assert!(s.background_task_labels.contains_key("bg-run"));

    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(
        s.background_list_focus,
        leveler_tui::activity::BackgroundPane::List
    );
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, Screen::Conversation);
    assert!(
        s.background_task_labels.contains_key("bg-fail"),
        "returning keeps the history"
    );
    assert_eq!(
        s.background_task_labels["bg-fail"].exit_code,
        Some(1),
        "the exit code survives the visit"
    );

    // Back home: the only running task is counted, no failure reminds, and
    // there is no issue to open.
    let back = render_screen_text(&mut s);
    assert!(back.contains("1 jobs"), "{back}");
    assert!(
        !back.contains("background failed"),
        "a failure never reminds:\n{back}"
    );
    assert!(s.issue_hit.is_none(), "a failure is not an issue");
}

/// `x` stops exactly the selected running task and is inert on a finished one.
#[test]
fn x_in_the_background_list_stops_only_the_selected_running_task() {
    let mut s = opened();
    for id in ["bg-run", "bg-done"] {
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::BackgroundTaskStarted {
                task_id: id.into(),
                program: "npm".into(),
                args: vec!["start".into()],
                pid: None,
            }),
        );
    }
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskExited {
            task_id: "bg-done".into(),
            exit_code: Some(0),
            duration_ms: 5_000,
            ok: true,
            stopped: false,
            output: String::new(),
        }),
    );
    s.workbench_focus = leveler_tui::state::WorkbenchFocus::Background;
    reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.active_screen, Screen::ActivityList);
    // The running task leads the list and is selected first.
    assert_eq!(s.background_list_selected.as_deref(), Some("bg-run"));
    let effects = reduce(&mut s, key(KeyCode::Char('x')));
    let debug = format!("{effects:?}");
    assert!(
        debug.contains("CancelBackgroundTask") && debug.contains("bg-run"),
        "x stops the selected running task: {debug}"
    );
    // The finished row advertises no stop.
    reduce(&mut s, key(KeyCode::Down));
    assert_eq!(s.background_list_selected.as_deref(), Some("bg-done"));
    let effects = reduce(&mut s, key(KeyCode::Char('x')));
    assert!(
        effects.is_empty(),
        "a terminal row has nothing to stop: {effects:?}"
    );
}

/// A stopped task is its own terminal state: the detail says Stopped, never
/// Failed, and the footer shows no failure badge. The distinction comes from the
/// runtime's `stopped` bit, not the exit code.
#[test]
fn a_stopped_background_task_is_shown_as_stopped_not_failed() {
    let mut s = opened();
    s.locale = leveler_tui::Locale::En;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskStarted {
            task_id: "bg-1".into(),
            program: "npm".into(),
            args: vec!["start".into()],
            pid: None,
        }),
    );
    // A kill reads `ok: false` but `stopped: true` in the runtime's authority.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskExited {
            task_id: "bg-1".into(),
            exit_code: None,
            duration_ms: 24_000,
            ok: false,
            stopped: true,
            output: String::new(),
        }),
    );
    s.activity_open = Some(leveler_tui::activity::ActivityId::Background("bg-1".into()));
    s.active_screen = Screen::Activity;
    let frame = render_screen_text(&mut s);
    assert!(frame.contains("Stopped"), "{frame}");
    assert!(
        !frame.contains("Failed"),
        "a stop is not a failure: {frame}"
    );
    // Back on the conversation the footer has nothing to remind about.
    s.active_screen = Screen::Conversation;
    s.activity_open = None;
    let frame = render_screen_text(&mut s);
    assert!(!frame.contains('×'), "no failure badge: {frame}");
}

#[test]
fn empty_end_requests_jump_to_bottom() {
    let mut s = opened();
    assert!(s.composer.is_empty());
    assert!(!s.jump_to_bottom);
    reduce(&mut s, key(KeyCode::End));
    assert!(
        s.jump_to_bottom,
        "empty End should request live-edge rebuild"
    );
    assert_eq!(
        s.notification.as_ref().map(|n| n.message.as_str()),
        Some("已回到底部")
    );
}

#[test]
fn end_with_composer_text_moves_to_line_end_not_jump() {
    let mut s = opened();
    s.composer.insert_char('a');
    s.composer.insert_char('b');
    s.composer.move_left();
    reduce(&mut s, key(KeyCode::End));
    assert!(
        !s.jump_to_bottom,
        "End with text must keep end-of-line editing"
    );
    let (_row, col) = s.composer.cursor_row_col_display();
    assert_eq!(col, 2, "cursor should sit at end of 'ab'");
}

#[test]
fn ctrl_end_requests_jump_to_bottom_even_with_text() {
    let mut s = opened();
    s.composer.insert_char('x');
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::End, KeyModifiers::CONTROL)),
    );
    assert!(
        s.jump_to_bottom,
        "Ctrl+End always rebuilds the live edge (Approach A)"
    );
}

#[test]
fn ctrl_down_also_requests_jump_to_bottom() {
    let mut s = opened();
    s.composer.insert_char('x');
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Down, KeyModifiers::CONTROL)),
    );
    assert!(
        s.jump_to_bottom,
        "Ctrl+↓ is the macOS-friendly jump-to-bottom shortcut"
    );
}

#[test]
fn a_new_model_step_opens_a_new_thought_history_keeps_the_old() {
    let mut s = opened();
    // Step 1: the model thinks, then calls a tool. A tool-only step never emits
    // assistant text, so nothing closes the thought except the tool call itself.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReasoningDelta {
            delta: "先读一遍源码".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("t1"),
            name: "read".into(),
            arguments: "{}".into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id: ToolCallId::new("t1"),
            ok: true,
            preview: "ok".into(),
            duration_ms: 5,
            applied_diff: None,
        }),
    );

    // Step 2: the model thinks again. This is a new thought, not a continuation
    // of the last one — it must be its own Thought, and step 1's must be frozen
    // history rather than overwritten.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReasoningDelta {
            delta: "再补测试".into(),
        }),
    );

    let thoughts: Vec<&leveler_tui::transcript::ThoughtBlock> = s
        .transcript
        .items()
        .iter()
        .filter_map(|i| match i {
            TranscriptItem::Thought(b) => Some(b),
            _ => None,
        })
        .collect();
    assert_eq!(thoughts.len(), 2, "each model step is its own Thought");
    assert!(thoughts[0].done, "step 1's Thought is frozen history");
    assert_eq!(thoughts[0].text, "先读一遍源码");
    assert!(!thoughts[1].done);
    assert_eq!(thoughts[1].text, "再补测试");
    assert!(s.transcript.is_thinking());
}

#[test]
fn retry_attempt_reset_removes_divergent_transient_output() {
    let mut s = opened();
    let stale = MessageId::new("stale");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: stale.clone(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: stale.clone(),
            delta: "wrong prefix".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReasoningDelta {
            delta: "wrong thought".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantAttemptReset {
            message_id: Some(stale),
        }),
    );

    assert!(s.transcript.items().iter().all(|item| {
        !matches!(item, TranscriptItem::Assistant(block) if block.text == "wrong prefix")
    }));
    // The retried attempt's reasoning is dropped, not sealed: nothing streams
    // and no Thought was archived for the abandoned attempt.
    assert!(!s.transcript.is_thinking());
    assert!(
        !s.transcript
            .items()
            .iter()
            .any(|i| matches!(i, TranscriptItem::Thought(_)))
    );
}

#[test]
fn shift_up_down_navigates_user_turns_without_clearing_draft() {
    let mut s = opened();
    s.transcript.push_user("first question".into());
    s.transcript.push_user("second question".into());
    s.transcript.push_user("third question".into());
    // User is typing a new draft mid-navigation.
    typed(&mut s, "unsent draft text");
    assert_eq!(s.composer.text(), "unsent draft text");
    assert!(s.turn_nav.is_none());

    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT)),
    );
    assert_eq!(s.turn_nav, Some(2), "Shift+Up lands on newest user turn");
    assert_eq!(
        s.composer.text(),
        "unsent draft text",
        "draft must survive turn nav"
    );

    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT)),
    );
    assert_eq!(s.turn_nav, Some(1));
    assert_eq!(s.composer.text(), "unsent draft text");

    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Down, KeyModifiers::SHIFT)),
    );
    assert_eq!(s.turn_nav, Some(2));

    // Past newest → live edge.
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Down, KeyModifiers::SHIFT)),
    );
    assert_eq!(s.turn_nav, None, "Shift+Down past end returns to live");
    assert_eq!(s.composer.text(), "unsent draft text");

    // Esc while reviewing clears nav.
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT)),
    );
    assert!(s.turn_nav.is_some());
    reduce(&mut s, key(KeyCode::Esc));
    assert!(s.turn_nav.is_none());
    assert_eq!(s.composer.text(), "unsent draft text");
}

#[test]
fn page_up_down_on_conversation_preserves_draft() {
    let mut s = opened();
    typed(&mut s, "keep me");
    reduce(&mut s, key(KeyCode::PageUp));
    reduce(&mut s, key(KeyCode::PageDown));
    assert_eq!(s.composer.text(), "keep me");
}

// ---- Input history (↑/↓) ---------------------------------------------------

#[test]
fn empty_up_recalls_submission_history_not_scroll() {
    let mut s = opened();
    // Submit two tasks into history via Enter path.
    typed(&mut s, "修复登录问题");
    reduce(&mut s, key(KeyCode::Enter));
    assert!(s.composer.is_empty());
    typed(&mut s, "增加测试");
    reduce(&mut s, key(KeyCode::Enter));
    assert!(s.composer.is_empty());

    // Input focus (default): empty ↑ recalls history, not conversation scroll.
    assert_eq!(s.workbench_focus, leveler_tui::state::WorkbenchFocus::Input);
    reduce(&mut s, key(KeyCode::Up));
    assert_eq!(s.composer.text(), "增加测试");
    reduce(&mut s, key(KeyCode::Up));
    assert_eq!(s.composer.text(), "修复登录问题");

    // ↓ restores forward through history then empty draft.
    reduce(&mut s, key(KeyCode::Down));
    assert_eq!(s.composer.text(), "增加测试");
    reduce(&mut s, key(KeyCode::Down));
    assert!(s.composer.is_empty());
}

#[test]
fn up_stashes_in_progress_draft() {
    let mut s = opened();
    typed(&mut s, "历史任务");
    reduce(&mut s, key(KeyCode::Enter));
    typed(&mut s, "修复");
    reduce(&mut s, key(KeyCode::Up));
    assert_eq!(s.composer.text(), "历史任务");
    reduce(&mut s, key(KeyCode::Down));
    assert_eq!(s.composer.text(), "修复");
}

#[test]
fn tab_toggles_workbench_focus_and_arrows_diverge() {
    use leveler_tui::state::WorkbenchFocus;
    let mut s = opened();
    typed(&mut s, "历史任务");
    reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.workbench_focus, WorkbenchFocus::Input);

    // Tab → Conversation: ↑ scrolls (does not rewrite composer history).
    reduce(&mut s, key(KeyCode::Tab));
    assert_eq!(s.workbench_focus, WorkbenchFocus::Conversation);
    s.conv.auto_scroll = true;
    s.conv.scroll = 0;
    // Force non-empty content so scroll math can leave bottom.
    s.conv.auto_scroll = false;
    s.conv.scroll = 0;
    reduce(&mut s, key(KeyCode::Up));
    assert!(
        s.composer.is_empty(),
        "conversation ↑ must not fill history"
    );
    assert!(!s.conv.auto_scroll);

    // This is a Chat session: a live goal is the only thing that adds a Goal
    // stop, and Chat does not carry one. The next Tab returns to Input.
    reduce(&mut s, key(KeyCode::Tab));
    assert_eq!(s.workbench_focus, WorkbenchFocus::Input);
    reduce(&mut s, key(KeyCode::Up));
    assert_eq!(s.composer.text(), "历史任务");
}

/// The Goal stop exists only when the session actually carries a Goal; the
/// Chat default above must not invent one.
#[test]
fn tab_reaches_the_goal_stop_in_goal_mode() {
    use leveler_tui::state::WorkbenchFocus;
    let mut s = opened();
    typed(&mut s, "/goal 历史任务");
    reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.collaboration, "goal");
    reduce(&mut s, key(KeyCode::Tab));
    assert_eq!(s.workbench_focus, WorkbenchFocus::Conversation);
    reduce(&mut s, key(KeyCode::Tab));
    assert_eq!(s.workbench_focus, WorkbenchFocus::Goal);
}

#[test]
fn page_up_pins_away_from_bottom_and_enter_jumps_back() {
    use leveler_tui::state::WorkbenchFocus;
    let mut s = opened();
    s.size = (100, 40);
    // Seed enough transcript height to allow scroll-away.
    for i in 0..30 {
        s.transcript.push_user(format!("msg {i}"));
    }
    reduce(&mut s, key(KeyCode::PageUp));
    assert_eq!(s.workbench_focus, WorkbenchFocus::Conversation);
    assert!(!s.conv.auto_scroll);

    // Enter while Conversation focus + not at bottom → jump live.
    reduce(&mut s, key(KeyCode::Enter));
    assert!(s.conv.auto_scroll);
    assert_eq!(s.conv.unread, 0);
}

/// Sending a message is reading the live edge. Dogfood: after scrolling up
/// once, three later messages ran their whole turns below the viewport with
/// only a "▼N" badge — the user's own input never came into view.
#[test]
fn sending_a_message_returns_the_conversation_to_the_live_edge() {
    use leveler_tui::state::WorkbenchFocus;
    let mut s = opened();
    s.size = (100, 40);
    for i in 0..30 {
        s.transcript.push_user(format!("msg {i}"));
    }
    reduce(&mut s, key(KeyCode::PageUp));
    assert!(!s.conv.auto_scroll);
    reduce(&mut s, key(KeyCode::Tab));
    assert_eq!(s.workbench_focus, WorkbenchFocus::Input);
    typed(&mut s, "下一个问题");
    reduce(&mut s, key(KeyCode::Enter));
    assert!(
        s.conv.auto_scroll,
        "a sent message must follow the live edge again"
    );
    assert_eq!(s.conv.unread, 0);
}

#[test]
fn mouse_scroll_moves_conversation_and_disables_auto_follow() {
    use crossterm::event::{KeyModifiers, MouseEvent, MouseEventKind};
    use leveler_tui::state::WorkbenchFocus;
    let mut s = opened();
    s.size = (100, 40);
    for i in 0..40 {
        s.transcript.push_user(format!("line {i}"));
    }
    // Publish a conversation rect so drag/click paths work; scroll wheel does not need it.
    s.conv.rect = Some((0, 3, 100, 20));
    s.conv.auto_scroll = true;
    let mouse = MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: 10,
        row: 10,
        modifiers: KeyModifiers::empty(),
    };
    reduce(&mut s, Action::Mouse(mouse));
    assert!(!s.conv.auto_scroll, "wheel must pin away from live edge");
    assert_eq!(s.workbench_focus, WorkbenchFocus::Conversation);
}

#[test]
fn mouse_drag_select_disables_auto_follow_and_sets_anchor() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let mut s = opened();
    s.size = (80, 40);
    for i in 0..50 {
        s.transcript.push_user(format!("row content {i:02}"));
    }
    s.conv.rect = Some((0, 2, 80, 20));
    s.conv.auto_scroll = true;
    s.conv.scroll = 0;
    // Warm plain cache for width.
    reduce(
        &mut s,
        Action::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 5,
            row: 5,
            modifiers: KeyModifiers::empty(),
        }),
    );
    assert!(
        !s.conv.auto_scroll,
        "selection must pin viewport away from live edge"
    );
    assert!(s.conv.selection.dragging);
    assert!(s.conv.selection.anchor.is_some());
    assert_eq!(s.conv.selection_last_mouse, Some((5, 5)));
}

#[test]
fn mouse_drag_bottom_edge_arms_auto_scroll_and_tick_extends() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let mut s = opened();
    s.size = (80, 40);
    for i in 0..80 {
        s.transcript.push_user(format!("line-{i:03}-padding-text"));
    }
    // Conversation at rows 2..22 (height 20). Bottom edge = last 2 rows → 20,21.
    s.conv.rect = Some((0, 2, 80, 20));
    s.conv.auto_scroll = false;
    s.conv.scroll = 0;

    reduce(
        &mut s,
        Action::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 4,
            row: 5,
            modifiers: KeyModifiers::empty(),
        }),
    );
    let start = s.conv.selection.anchor.expect("anchor");

    // Drag into bottom edge hot zone.
    reduce(
        &mut s,
        Action::Mouse(MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: 4,
            row: 21,
            modifiers: KeyModifiers::empty(),
        }),
    );
    assert_eq!(
        s.conv.selection_edge_dir, 1,
        "bottom edge must arm downward scroll"
    );
    assert!(s.conv.selection.dragging);
    let before_scroll = s.conv.scroll;

    // Continuous tick should scroll and keep auto_follow off.
    for _ in 0..5 {
        reduce(&mut s, Action::SelectionTick);
    }
    assert!(
        s.conv.scroll > before_scroll,
        "edge ticks must advance scroll: before={before_scroll} after={}",
        s.conv.scroll
    );
    assert!(!s.conv.auto_scroll, "must stay pinned while selecting");
    let focus = s.conv.selection.focus.expect("focus");
    assert!(
        focus.row >= start.row,
        "selection must extend with scroll: start={start:?} focus={focus:?}"
    );
}

#[test]
fn mouse_drag_top_edge_arms_upward_scroll() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let mut s = opened();
    s.size = (80, 40);
    for i in 0..80 {
        s.transcript.push_user(format!("up-line-{i:03}"));
    }
    s.conv.rect = Some((0, 2, 80, 20));
    s.conv.auto_scroll = false;
    s.conv.scroll = 30;

    reduce(
        &mut s,
        Action::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 4,
            row: 10,
            modifiers: KeyModifiers::empty(),
        }),
    );
    reduce(
        &mut s,
        Action::Mouse(MouseEvent {
            kind: MouseEventKind::Drag(MouseButton::Left),
            column: 4,
            row: 2, // top edge
            modifiers: KeyModifiers::empty(),
        }),
    );
    assert_eq!(s.conv.selection_edge_dir, -1);
    let before = s.conv.scroll;
    reduce(&mut s, Action::SelectionTick);
    assert!(
        s.conv.scroll < before,
        "top-edge tick scrolls up: before={before} after={}",
        s.conv.scroll
    );
}

#[test]
fn shift_mouse_does_not_start_app_selection() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let mut s = opened();
    s.conv.rect = Some((0, 2, 80, 20));
    reduce(
        &mut s,
        Action::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 5,
            row: 5,
            modifiers: KeyModifiers::SHIFT,
        }),
    );
    assert!(
        !s.conv.selection.dragging,
        "Shift+mouse is reserved for terminal-native selection"
    );
}

#[test]
fn selection_tick_noop_when_not_dragging() {
    let mut s = opened();
    s.conv.selection_edge_dir = 1;
    s.conv.scroll = 0;
    reduce(&mut s, Action::SelectionTick);
    assert_eq!(s.conv.scroll, 0);
}

#[test]
fn mouse_click_scroll_bottom_restores_auto_follow() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let mut s = opened();
    s.conv.auto_scroll = false;
    s.conv.scroll = 0;
    s.conv.unread = 3;
    s.conv.scroll_bottom_rect = Some((40, 20, 6, 1));
    let mouse = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 42,
        row: 20,
        modifiers: KeyModifiers::empty(),
    };
    reduce(&mut s, Action::Mouse(mouse));
    assert!(s.conv.auto_scroll);
    assert_eq!(s.conv.unread, 0);
}

#[test]
fn mouse_scroll_over_input_keeps_input_focus() {
    use crossterm::event::{KeyModifiers, MouseEvent, MouseEventKind};
    use leveler_tui::state::WorkbenchFocus;
    let mut s = opened();
    s.workbench_focus = WorkbenchFocus::Input;
    s.input_rect = Some((0, 20, 100, 4));
    s.conv.rect = Some((0, 3, 100, 15));
    let mouse = MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: 10,
        row: 21,
        modifiers: KeyModifiers::empty(),
    };
    reduce(&mut s, Action::Mouse(mouse));
    assert_eq!(
        s.workbench_focus,
        WorkbenchFocus::Input,
        "wheel over input must not steal focus from history/typing"
    );
}

#[test]
fn mouse_click_input_restores_input_focus_for_history() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use leveler_tui::state::WorkbenchFocus;
    let mut s = opened();
    typed(&mut s, "历史任务");
    reduce(&mut s, key(KeyCode::Enter));
    s.workbench_focus = WorkbenchFocus::Conversation;
    s.input_rect = Some((0, 20, 100, 4));
    s.conv.rect = Some((0, 3, 100, 15));
    let click = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 5,
        row: 21,
        modifiers: KeyModifiers::empty(),
    };
    reduce(&mut s, Action::Mouse(click));
    assert_eq!(s.workbench_focus, WorkbenchFocus::Input);
    reduce(&mut s, key(KeyCode::Up));
    assert_eq!(s.composer.text(), "历史任务");
}

#[test]
fn mouse_drag_selects_conversation_text() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let mut s = opened();
    s.size = (80, 30);
    s.transcript.push_user("hello world selection".into());
    s.conv.rect = Some((0, 3, 80, 20));
    s.conv.auto_scroll = true;
    s.conv.plain = vec!["hello world selection".into()];
    s.conv.plain_width = 80;

    let down = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 0,
        row: 3,
        modifiers: KeyModifiers::empty(),
    };
    reduce(&mut s, Action::Mouse(down));
    assert!(s.conv.selection.dragging);

    let drag = MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: 11,
        row: 3,
        modifiers: KeyModifiers::empty(),
    };
    reduce(&mut s, Action::Mouse(drag));
    let range = s.conv.selection.range().expect("range");
    assert!(
        range.0.col < range.1.col || range.0.row != range.1.row,
        "drag should span columns"
    );

    let up = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: 11,
        row: 3,
        modifiers: KeyModifiers::empty(),
    };
    reduce(&mut s, Action::Mouse(up));
    assert!(!s.conv.selection.dragging);
    assert!(!s.conv.selection.is_empty());
}

#[test]
fn mouse_click_without_drag_on_url_opens_browser() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let mut s = opened();
    s.size = (80, 30);
    // Plain line with a bare URL; conversation_plain is what hit-testing reads.
    s.conv.rect = Some((0, 3, 80, 20));
    s.conv.auto_scroll = false;
    s.conv.scroll = 0;
    // A real, non-empty conversation: the empty-session splash centers its
    // filler, and filler rows are not click targets.
    s.transcript
        .push_user("Local: http://localhost:3000".into());
    s.conv.plain = vec!["  Local: http://localhost:3000".into()];
    s.conv.plain_width = 80;

    let url_col = "  Local: http://localhost:3000"
        .find("http://")
        .expect("url") as u16;
    let down = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: url_col, // rect x=0
        row: 3,
        modifiers: KeyModifiers::empty(),
    };
    reduce(&mut s, Action::Mouse(down));
    assert!(s.conv.selection.dragging);

    let up = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: url_col,
        row: 3,
        modifiers: KeyModifiers::empty(),
    };
    let effects = reduce(&mut s, Action::Mouse(up));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::OpenWebUrl(u) if u == "http://localhost:3000")),
        "expected OpenWebUrl effect, got {effects:?}"
    );
    assert!(!s.conv.selection.is_active());
}

#[test]
fn mouse_click_without_drag_off_url_does_not_open() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let mut s = opened();
    s.size = (80, 30);
    s.conv.rect = Some((0, 3, 80, 20));
    s.conv.auto_scroll = false;
    s.conv.scroll = 0;
    s.conv.plain = vec!["  Local: http://localhost:3000".into()];
    s.conv.plain_width = 80;

    let down = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 0,
        row: 3,
        modifiers: KeyModifiers::empty(),
    };
    reduce(&mut s, Action::Mouse(down));
    let up = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: 0,
        row: 3,
        modifiers: KeyModifiers::empty(),
    };
    let effects = reduce(&mut s, Action::Mouse(up));
    assert!(
        !effects.iter().any(|e| matches!(e, Effect::OpenWebUrl(_))),
        "click off URL must not open: {effects:?}"
    );
}

#[test]
fn mouse_click_on_url_glued_to_chinese_prose_opens_clean_host() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use unicode_width::UnicodeWidthChar;
    let mut s = opened();
    s.size = (100, 30);
    s.conv.rect = Some((0, 3, 100, 20));
    s.conv.auto_scroll = false;
    s.conv.scroll = 0;
    // Matches real assistant copy that previously produced toast:
    // "已在浏览器打开 http://localhost:8081，前端页面可以直接打开。"
    let line = "访问地址：http://localhost:8081，前端页面可以直接打开。";
    s.transcript.push_user(line.into());
    s.conv.plain = vec![line.into()];
    s.conv.plain_width = 100;

    let byte = line.find("http://").expect("url");
    let url_col: u16 = line[..byte]
        .chars()
        .map(|c| UnicodeWidthChar::width(c).unwrap_or(0) as u16)
        .sum();
    let down = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: url_col + 5,
        row: 3,
        modifiers: KeyModifiers::empty(),
    };
    reduce(&mut s, Action::Mouse(down));
    let up = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: url_col + 5,
        row: 3,
        modifiers: KeyModifiers::empty(),
    };
    let effects = reduce(&mut s, Action::Mouse(up));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::OpenWebUrl(u) if u == "http://localhost:8081")),
        "must open clean URL without Chinese glue, got {effects:?}"
    );
    if let Some(n) = &s.notification {
        assert!(
            !n.message.contains('，') && !n.message.contains("前端"),
            "toast must not claim the Chinese prose is part of the URL: {}",
            n.message
        );
    }
}

// ---------------------------------------------------------------------------
// Terminal-agent key conventions (Esc interrupt / Shift+Tab permission cycle /
// Ctrl+C clears the draft first). These are the bindings every other coding
// agent CLI shares, so muscle memory has to carry over.
// ---------------------------------------------------------------------------

fn busy_state() -> AppState {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AgentActivity {
            label: "run".into(),
            kind: None,
        }),
    );
    assert_eq!(s.status, RuntimeStatus::Busy);
    s
}

/// R-15: the stop gesture is available from the moment the submit is accepted,
/// before the runtime has emitted its first frame of the turn. Submitting marks
/// the client Busy optimistically, so Esc immediately sends a structured
/// interrupt (never free-form text) and the submitted input stays tracked as a
/// pending submission for promotion/restore.
#[test]
fn esc_is_available_before_the_first_runtime_frame() {
    let mut s = state();
    typed(&mut s, "first turn message");
    let submitted = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            submitted.as_slice(),
            [Effect::Submit {
                command: ClientCommand::SubmitMessage { content, .. },
                ..
            }] if content == "first turn message"
        ),
        "{submitted:?}"
    );
    assert_eq!(
        s.status,
        RuntimeStatus::Busy,
        "submit marks the turn busy immediately"
    );
    assert_eq!(s.pending_submissions.len(), 1);

    let interrupted = reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(
        interrupted,
        vec![Effect::Send(ClientCommand::InterruptCurrentTurn {
            session_id: SessionId::new("s1"),
            start_next: true,
        })],
        "Esc before any runtime event must send the structured interrupt with next-turn promotion"
    );
    assert!(s.cancel_armed);
    assert!(s.turn_cancel_requested);
}

#[test]
fn esc_interrupts_the_running_turn() {
    let mut s = busy_state();
    let first = reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(
        first,
        vec![Effect::Send(ClientCommand::InterruptCurrentTurn {
            session_id: SessionId::new("s1"),
            start_next: true,
        })]
    );
    assert!(s.cancel_armed);
}

#[test]
fn esc_repeats_cancel_but_never_quits() {
    let mut s = busy_state();
    reduce(&mut s, key(KeyCode::Esc));
    let second = reduce(&mut s, key(KeyCode::Esc));
    assert!(
        second.is_empty(),
        "a repeat Esc must send no second command: {second:?}"
    );
    assert!(s.cancel_repeat_armed);
    // Quitting is Ctrl+C's job alone — Esc must never drop the session.
    let third = reduce(&mut s, key(KeyCode::Esc));
    assert!(
        !third.contains(&Effect::Quit),
        "Esc must not quit, got {third:?}"
    );
}

#[test]
fn esc_closes_the_slash_popup_before_it_interrupts() {
    let mut s = busy_state();
    reduce(&mut s, key(KeyCode::Char('/')));
    let effects = reduce(&mut s, key(KeyCode::Esc));
    assert!(
        effects.is_empty(),
        "popup dismissal must not cancel the turn: {effects:?}"
    );
    assert!(s.slash_popup_dismissed);
    assert!(!s.cancel_armed);
}

#[test]
fn esc_when_idle_only_clears_the_notice() {
    let mut s = state();
    let effects = reduce(&mut s, key(KeyCode::Esc));
    assert!(effects.is_empty(), "{effects:?}");
    assert!(!s.cancel_armed);
}

#[test]
fn shift_tab_cycles_the_permission_profile() {
    let mut s = state();
    assert_eq!(s.mode, PermissionProfile::Assisted);

    let effects = reduce(&mut s, key(KeyCode::BackTab));
    assert_eq!(
        s.mode,
        PermissionProfile::Assisted,
        "the displayed profile must not lead the runtime"
    );
    assert!(
        !s.mode_label.to_lowercase().contains("full"),
        "chip stays on the last acked value: {}",
        s.mode_label
    );
    assert_eq!(
        effects,
        vec![Effect::Send(ClientCommand::SetPermissionProfile {
            session_id: SessionId::new("s1"),
            mode: PermissionProfile::FullAccess,
            contract: None,
        })]
    );

    let mut snap = snapshot();
    snap.mode = PermissionProfile::FullAccess;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated { session: snap }),
    );
    assert_eq!(s.mode, PermissionProfile::FullAccess);
    assert!(
        s.mode_label.to_lowercase().contains("full"),
        "header label follows the runtime ack: {}",
        s.mode_label
    );
    assert!(
        s.notification.is_some(),
        "a silent permission change is unacceptable"
    );

    reduce(&mut s, key(KeyCode::BackTab));
    assert_eq!(
        s.mode,
        PermissionProfile::FullAccess,
        "chip still waits for the next ack"
    );
    let mut snap = snapshot();
    snap.mode = PermissionProfile::RequestApproval;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated { session: snap }),
    );
    assert_eq!(s.mode, PermissionProfile::RequestApproval);
    reduce(&mut s, key(KeyCode::BackTab));
    let mut snap = snapshot();
    snap.mode = PermissionProfile::Assisted;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionUpdated { session: snap }),
    );
    assert_eq!(s.mode, PermissionProfile::Assisted);
}

#[test]
fn session_opened_takes_the_runtime_profile_not_a_pending_keystroke() {
    let mut s = state();
    reduce(&mut s, key(KeyCode::BackTab));
    assert_eq!(s.mode, PermissionProfile::Assisted);
    assert_eq!(s.pending_permission, Some(PermissionProfile::FullAccess));

    let mut snap = snapshot();
    snap.mode = PermissionProfile::Assisted;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );
    assert_eq!(s.mode, PermissionProfile::Assisted);
    assert_eq!(
        s.pending_permission, None,
        "a reconnect snapshot is runtime truth; a pending keystroke must not keep driving the cycle"
    );
}

#[test]
fn shift_tab_does_not_disturb_the_composer() {
    let mut s = state();
    reduce(&mut s, key(KeyCode::Char('a')));
    reduce(&mut s, key(KeyCode::BackTab));
    assert_eq!(s.composer.text(), "a");
}

#[test]
fn ctrl_c_clears_the_draft_before_it_offers_to_quit() {
    let mut s = state();
    reduce(&mut s, key(KeyCode::Char('h')));
    reduce(&mut s, key(KeyCode::Char('i')));

    let first = reduce(&mut s, ctrl('c'));
    assert!(first.is_empty(), "{first:?}");
    assert!(s.composer.is_empty(), "draft must be cleared first");
    assert!(
        !s.quit_armed,
        "clearing a draft must not arm quit — that is a two-key surprise exit"
    );

    // Only an empty composer means Ctrl+C is about leaving.
    let second = reduce(&mut s, ctrl('c'));
    assert!(second.is_empty());
    assert!(s.quit_armed);
    assert_eq!(
        reduce(&mut s, ctrl('c')),
        vec![Effect::InspectExit { generation: 1 }]
    );
}

#[test]
fn ctrl_c_while_busy_still_cancels_even_with_a_draft() {
    let mut s = busy_state();
    reduce(&mut s, key(KeyCode::Char('x')));
    let effects = reduce(&mut s, ctrl('c'));
    assert_eq!(
        effects,
        vec![Effect::Send(ClientCommand::CancelCurrentTurn {
            session_id: SessionId::new("s1"),
        })]
    );
    assert_eq!(
        s.composer.text(),
        "x",
        "cancelling a turn must not eat the draft"
    );
}

// ---------------------------------------------------------------------------
// External editor (Ctrl+X Ctrl+E, as in bash/readline and every other coding
// agent CLI). Writing a long prompt inside a one-line composer is the worst
// part of the input box; $EDITOR is the standard escape hatch.
// ---------------------------------------------------------------------------

#[test]
fn ctrl_x_ctrl_e_hands_the_draft_to_the_external_editor() {
    let mut s = state();
    reduce(&mut s, key(KeyCode::Char('h')));
    reduce(&mut s, key(KeyCode::Char('i')));

    let armed = reduce(&mut s, ctrl('x'));
    assert!(armed.is_empty(), "the prefix alone does nothing: {armed:?}");
    assert_eq!(s.composer.text(), "hi", "Ctrl+X must not edit the draft");

    let effects = reduce(&mut s, ctrl('e'));
    assert_eq!(
        effects,
        vec![Effect::OpenExternalEditor {
            text: "hi".to_string()
        }]
    );
}

#[test]
fn ctrl_x_then_anything_else_falls_back_to_that_key() {
    let mut s = state();
    reduce(&mut s, ctrl('x'));
    reduce(&mut s, key(KeyCode::Char('a')));
    assert_eq!(s.composer.text(), "a");

    // The prefix is spent: a later Ctrl+E is the plain end-of-line motion.
    let effects = reduce(&mut s, ctrl('e'));
    assert!(effects.is_empty(), "{effects:?}");
}

#[test]
fn ctrl_e_without_the_prefix_still_moves_to_end_of_line() {
    let mut s = state();
    reduce(&mut s, key(KeyCode::Char('a')));
    reduce(&mut s, key(KeyCode::Char('b')));
    s.composer.move_to_line_start();
    let effects = reduce(&mut s, ctrl('e'));
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(s.composer.cursor(), 2, "Ctrl+E must keep its emacs meaning");
}

#[test]
fn editor_text_comes_back_into_the_composer() {
    let mut s = state();
    reduce(&mut s, key(KeyCode::Char('x')));
    reduce(
        &mut s,
        Action::EditorFinished(Ok("第一行\n第二行".to_string())),
    );
    assert_eq!(s.composer.text(), "第一行\n第二行");
    assert_eq!(s.composer.line_count(), 2);
}

#[test]
fn a_failed_editor_keeps_the_draft_and_says_why() {
    let mut s = state();
    reduce(&mut s, key(KeyCode::Char('x')));
    reduce(
        &mut s,
        Action::EditorFinished(Err("$EDITOR 未设置".to_string())),
    );
    assert_eq!(
        s.composer.text(),
        "x",
        "a failed edit must not eat the draft"
    );
    let note = s.notification.expect("a silent failure is unacceptable");
    assert!(note.message.contains("EDITOR"), "{}", note.message);
}

#[test]
fn an_empty_editor_buffer_clears_the_draft() {
    // Deleting everything in the editor is how you abandon a prompt — honouring
    // it is what makes the editor round trip trustworthy.
    let mut s = state();
    reduce(&mut s, key(KeyCode::Char('x')));
    reduce(&mut s, Action::EditorFinished(Ok(String::new())));
    assert!(s.composer.is_empty());
}

// ---------------------------------------------------------------------------
// Rewind. `/restore` already rolls the workspace back with the transcript
// (checkpoint_before_turn captures a git tree per turn), so the picker has to
// say so — a user who reads "files are not reverted" will press it expecting
// their edits to survive.
// ---------------------------------------------------------------------------

fn checkpoint_picker_description(s: &mut AppState) -> String {
    match s.overlay.as_ref().expect("picker must open") {
        Overlay::CheckpointPicker(model) => model.description.clone().unwrap_or_default(),
        other => panic!("expected the checkpoint picker, got {other:?}"),
    }
}

#[test]
fn the_rewind_picker_does_not_promise_files_are_left_alone() {
    let mut s = state();
    s.checkpoints = vec![UiCheckpoint {
        id: leveler_core::CheckpointId::generate(),
        label: "修登录".into(),
        ordinal: 2,
    }];
    s.composer.replace("/restore");
    reduce(&mut s, key(KeyCode::Enter));

    let description = checkpoint_picker_description(&mut s);
    assert!(
        !description.contains("不回退文件"),
        "the workspace IS rolled back; claiming otherwise invites data loss: {description}"
    );
    assert!(
        description.contains("文件"),
        "the picker must state what happens to the working tree: {description}"
    );
}

#[test]
fn rewind_is_accepted_as_the_name_the_rest_of_the_world_uses() {
    let mut s = state();
    s.checkpoints = vec![UiCheckpoint {
        id: leveler_core::CheckpointId::generate(),
        label: "修登录".into(),
        ordinal: 2,
    }];
    s.composer.replace("/rewind");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "the picker opens locally: {effects:?}");
    assert!(
        matches!(s.overlay, Some(Overlay::CheckpointPicker(_))),
        "/rewind must reach the same picker as /restore"
    );
    assert!(
        s.composer.is_empty(),
        "a known command must not be left in the composer"
    );
}

#[test]
fn slash_fork_branches_the_session_without_leaving_it() {
    // The runtime copies record + transcript into a fresh session and leaves
    // this one untouched, so the command is safe to fire from the composer.
    let mut s = state();
    s.composer.replace("/fork");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(
        effects,
        vec![Effect::Send(ClientCommand::ForkSession {
            session_id: SessionId::new("s1"),
        })]
    );
    assert_eq!(
        s.session_id,
        SessionId::new("s1"),
        "forking must not switch the user away from the conversation they are in"
    );
}

#[test]
fn fork_is_refused_mid_turn_rather_than_copying_half_a_transcript() {
    let mut s = busy_state();
    s.composer.replace("/fork");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "{effects:?}");
    assert!(s.notification.is_some(), "the refusal must be explained");
}

// ---------------------------------------------------------------------------
// Skill-as-slash, goal lifecycle, doctor, queue
// ---------------------------------------------------------------------------

fn write_project_skill(root: &std::path::Path, name: &str, desc: &str) {
    let dir = root.join(".leveler").join("skills").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {desc}\n---\n\n# {name}\n\nDo the thing.\n"),
    )
    .unwrap();
    approve_project(root);
}

/// A Skill is addressable by `/name [args]` exactly like a built-in command.
/// The typed message is what the runtime receives; it resolves the procedure
/// itself, so there is no second loader and no rewritten text.
#[test]
fn slash_skill_name_is_an_explicit_command() {
    let dir = tempfile::tempdir().unwrap();
    write_project_skill(dir.path(), "code-review", "Review the change");
    let mut s = opened();
    s.repository = Some(dir.path().display().to_string());

    typed(&mut s, "/code");
    assert!(
        leveler_tui::screen::visible_slash_popup(&s)
            .iter()
            .any(|(name, _)| name == "/code-review"),
        "the / popup lists the skill beside built-in commands"
    );
    s.composer.replace("/code-review fix auth");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(
        submitted_text(&effects).as_deref(),
        Some("/code-review fix auth")
    );
    assert_eq!(
        s.notification
            .as_ref()
            .map(|notice| notice.message.as_str()),
        None,
        "a usable skill is not a refusal"
    );
}

#[test]
fn dollar_token_submits_verbatim_on_first_enter() {
    let dir = tempfile::tempdir().unwrap();
    write_project_skill(dir.path(), "code-review", "Review the change");
    let mut s = opened();
    s.repository = Some(dir.path().display().to_string());

    typed(&mut s, "请 $code");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(submitted_text(&effects).as_deref(), Some("请 $code"));
}

/// `$` in a shell escape is the shell's, and Enter must run the command.
#[test]
fn dollar_in_a_shell_escape_is_not_a_skill_mention() {
    let dir = tempfile::tempdir().unwrap();
    write_project_skill(dir.path(), "code-review", "Review the change");
    let mut s = opened();
    s.repository = Some(dir.path().display().to_string());

    typed(&mut s, "!echo $");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::RunInteractiveShell { command, .. })] if command == "echo $"
        ),
        "{effects:?}"
    );
}

/// Builtins and skills no longer share a namespace, so a skill may carry a
/// builtin's name without shadowing it or being filtered out.
#[test]
fn a_skill_named_like_a_builtin_keeps_both() {
    let dir = tempfile::tempdir().unwrap();
    write_project_skill(dir.path(), "help", "Project help skill");
    let mut s = opened();
    s.repository = Some(dir.path().display().to_string());

    typed(&mut s, "/hel");
    let commands = leveler_tui::screen::visible_slash_popup(&s);
    assert!(commands.iter().any(|(name, _)| name == "/help"));
    assert!(commands.iter().any(|(name, _)| name == "/project:help"));
    s.composer.replace("/help");
    reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.active_screen, Screen::Help, "/help stays the builtin");
}

#[test]
fn slash_goal_status_and_clear() {
    let mut s = opened();
    s.goal_mode_active = true;
    s.collaboration = "goal".into();

    typed(&mut s, "/goal status");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "{effects:?}");
    assert!(
        s.notification
            .as_ref()
            .is_some_and(|n| n.message.contains("目标") || n.message.contains("goal")),
        "{:?}",
        s.notification
    );

    typed(&mut s, "/goal clear");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(!s.goal_mode_active);
    assert_eq!(s.collaboration, "chat");
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::Send(ClientCommand::SetProductAxes { collaboration, .. })
                if collaboration == "chat"
        )),
        "{effects:?}"
    );
}

#[test]
fn slash_goal_clear_cancels_a_busy_goal_turn() {
    let mut s = busy_state();
    s.goal_mode_active = true;
    s.composer.replace("/goal clear");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(!s.goal_mode_active);
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::Send(ClientCommand::CancelTask { .. }))),
        "/goal cancel must cancel the logical task, not just the turn: {effects:?}"
    );
}

/// `/goal cancel` on an interrupted (idle, resumable) task is the explicit
/// "give up on this task" entry: it sends CancelTask so a later `继续` cannot
/// reopen it.
#[test]
fn slash_goal_cancel_on_a_resumable_task_sends_cancel_task() {
    let mut s = opened();
    s.resumable_task = true;
    s.composer.replace("/goal cancel");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::Send(ClientCommand::CancelTask { .. }))),
        "{effects:?}"
    );
}

/// The runtime's terminal task-cancel withdraws the resume affordance.
#[test]
fn a_task_cancelled_event_withdraws_resumability() {
    let mut s = opened();
    s.resumable_task = true;
    s.goal_mode_active = true;
    reduce(&mut s, Action::Runtime(RuntimeEvent::TaskCancelled));
    assert!(
        !s.resumable_task,
        "an explicitly cancelled task must not stay resumable"
    );
    assert!(!s.goal_mode_active);
    assert!(
        s.notification
            .as_ref()
            .is_some_and(|n| n.message.contains("取消")),
        "{:?}",
        s.notification
    );
}

/// Enter while a turn runs is an append to that turn: the text is sent as a
/// steer with a stable identity, without creating a history row.
#[test]
fn entering_while_busy_steers_the_running_turn() {
    let mut s = busy_state();
    s.composer.replace("改用另一个模块");
    let (command, _) = submitted(&reduce(&mut s, key(KeyCode::Enter)));
    assert!(
        matches!(
            command,
            ClientCommand::SteerCurrentTurn {
                ref content,
                message_id: Some(_),
                ..
            } if content == "改用另一个模块"
        ),
        "{command:?}"
    );
    assert!(
        s.composer.is_empty(),
        "the composer clears after submission"
    );
    assert!(
        s.pending_inputs.is_empty(),
        "the default is not the after-turn lane"
    );
    assert!(
        s.transcript
            .inputs()
            .any(|input| input.text == "改用另一个模块"),
        "the pending input is tracked immediately"
    );
}

/// Tab while a turn runs is the explicit 'process after this task' lane. The
/// held item can still be sent early by the user's own Enter on the list.
#[test]
fn tab_while_busy_holds_the_input_for_after_the_turn() {
    let mut s = busy_state();
    s.composer.replace("改用另一个模块");
    assert!(
        reduce(&mut s, key(KeyCode::Tab)).is_empty(),
        "held, not sent"
    );
    assert!(s.composer.is_empty(), "the composer clears into 待发送");
    assert_eq!(s.pending_inputs.len(), 1);
    assert_eq!(s.pending_inputs[0].text, "改用另一个模块");
    assert!(s.transcript.items().iter().all(
        |item| !matches!(item, TranscriptItem::UserInput(block) if block.text == "改用另一个模块")
    ));

    let effects = send_first_pending(&mut s);
    assert!(
        matches!(
            &effects[..],
            [Effect::Submit { command: ClientCommand::SteerCurrentTurn { content, message_id: Some(_), .. }, .. }]
                if content == "改用另一个模块"
        ),
        "{effects:?}"
    );
}

/// Enter while a turn runs carries the staged picture with the text: one
/// append, one identity, one delivery.
#[test]
fn entering_while_busy_steers_with_the_staged_image() {
    let mut s = busy_state();
    s.vision = true;
    s.composer.replace("[图片 #1] 按这个布局改");
    s.pending_attachments.push(attachment("layout.png"));
    let (command, _) = submitted(&reduce(&mut s, key(KeyCode::Enter)));
    match command {
        ClientCommand::SteerCurrentTurn {
            content,
            attachments,
            message_id: Some(_),
            ..
        } => {
            assert_eq!(content, "[图片 #1] 按这个布局改");
            assert_eq!(attachments.len(), 1);
            assert_eq!(attachments[0].name, "layout.png");
        }
        other => panic!("expected a multimodal steer, got {other:?}"),
    }
    assert!(s.composer.is_empty());
    assert!(
        s.pending_attachments.is_empty(),
        "the picture belongs to the message that was just sent"
    );
}

/// `/attach` while a turn runs is a local attachment command, not text for the
/// running model. The image token then composes with the next instruction.
#[test]
fn attach_slash_while_busy_stages_the_picture_without_sending_the_command() {
    let mut s = busy_state();
    s.vision = true;
    typed(&mut s, "/attach /tmp/reference.png");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            &effects[..],
            [Effect::Send(ClientCommand::AddAttachment { path, .. })]
                if path == "/tmp/reference.png"
        ),
        "{effects:?}"
    );
    assert!(
        s.composer.is_empty(),
        "the command text is consumed locally"
    );

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AttachmentAdded {
            command_id: None,
            attachment: attachment("reference.png"),
        }),
    );
    assert_eq!(s.composer.text(), "[图片 #1] ");
    typed(&mut s, "TUI_IMAGE_1 visual reference");
    let (command, _) = submitted(&reduce(&mut s, key(KeyCode::Enter)));
    match command {
        ClientCommand::SteerCurrentTurn {
            content,
            attachments,
            ..
        } => {
            assert!(!content.contains("/attach"), "{content}");
            assert!(content.contains("TUI_IMAGE_1"), "{content}");
            assert_eq!(attachments.len(), 1);
        }
        other => panic!("expected a multimodal steer, got {other:?}"),
    }
}

/// Tab is the after-turn lane for a message, pictures included.
#[test]
fn tab_while_busy_holds_the_staged_images_with_the_text() {
    let mut s = busy_state();
    s.vision = true;
    s.composer.replace("[图片 #1] 改这里");
    s.pending_attachments.push(attachment("layout.png"));
    assert!(reduce(&mut s, key(KeyCode::Tab)).is_empty());
    assert_eq!(s.pending_inputs.len(), 1);
    assert_eq!(s.pending_inputs[0].attachments.len(), 1);
    assert_eq!(s.pending_inputs[0].attachments[0].name, "layout.png");
    assert!(s.pending_attachments.is_empty());

    let effects = send_first_pending(&mut s);
    assert!(
        matches!(
            &effects[..],
            [Effect::Submit {
                command: ClientCommand::SteerCurrentTurn { attachments, .. },
                ..
            }] if attachments.len() == 1
        ),
        "{effects:?}"
    );
}

/// A queued message with a picture returns to the composer with that picture
/// when the user takes it back for editing.
#[test]
fn editing_a_queued_image_message_restores_its_picture() {
    let mut s = busy_state();
    s.vision = true;
    s.composer.replace("[图片 #1] 改这里");
    s.pending_attachments.push(attachment("layout.png"));
    reduce(&mut s, key(KeyCode::Tab));
    s.workbench_focus = leveler_tui::state::WorkbenchFocus::Pending;
    s.pending_selected = 0;
    // `e` on the selected 待发送 item takes it back for editing.
    reduce(&mut s, key(KeyCode::Char('e')));
    assert_eq!(s.pending_inputs.len(), 0);
    assert_eq!(s.pending_attachments.len(), 1);
    assert_eq!(s.pending_attachments[0].name, "layout.png");
}

/// While a turn runs, the RUNNING model is the one that must read the steer.
/// The session's next model may already be different, so the client sends the
/// message and the runtime refuses if the live turn cannot see pictures; that
/// refusal restores the draft.
#[test]
fn a_busy_image_is_sent_for_the_runtime_to_judge_against_the_running_model() {
    let mut s = busy_state();
    s.vision = false;
    s.composer.replace("[图片 #1] 改这里");
    s.pending_attachments.push(attachment("layout.png"));
    let (command, _) = submitted(&reduce(&mut s, key(KeyCode::Enter)));
    assert!(
        matches!(
            &command,
            ClientCommand::SteerCurrentTurn { attachments, .. } if attachments.len() == 1
        ),
        "{command:?}"
    );
    assert!(s.pending_attachments.is_empty());
}

/// Tab from the composer to 待发送, then Enter on its selected item.
fn send_first_pending(s: &mut AppState) -> Vec<Effect> {
    s.workbench_focus = leveler_tui::state::WorkbenchFocus::Pending;
    s.pending_selected = 0;
    reduce(s, key(KeyCode::Enter))
}

/// The runtime's settlement places the input in history once.
#[test]
fn steered_text_appears_in_the_conversation_once_settled() {
    use leveler_tui::transcript::InputDelivery;
    let mut s = busy_state();
    s.composer.replace("改用另一个模块");
    let (command, command_id) = submitted(&reduce(&mut s, key(KeyCode::Enter)));
    let message_id = match command {
        ClientCommand::SteerCurrentTurn {
            message_id: Some(id),
            ..
        } => id,
        other => panic!("expected an identified steer, got {other:?}"),
    };
    let count = |items: &[TranscriptItem]| {
        items
            .iter()
            .filter(|item| matches!(item, TranscriptItem::UserInput(block) if block.text == "改用另一个模块"))
            .count()
    };
    assert_eq!(count(s.transcript.items()), 0);
    assert!(matches!(
        s.transcript.input_state(&message_id),
        Some(InputDelivery::Sending)
    ));

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::InputAdmitted {
            message: UiMessage {
                id: message_id.clone(),
                role: UiRole::User,
                text: "改用另一个模块".into(),
                ordinal: None,
                kind: Some(leveler_client_protocol::UiMessageKind::PendingInput),
                images: 0,
                image_refs: Vec::new(),
            },
        }),
    );
    assert_eq!(
        count(s.transcript.items()),
        0,
        "admission leaves the input out of history"
    );
    assert!(matches!(
        s.transcript.input_state(&message_id),
        Some(InputDelivery::Pending)
    ));

    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionDelivered {
            command_id,
            snapshot: None,
        }),
    );
    assert_eq!(
        count(s.transcript.items()),
        0,
        "the command ACK does not place the input in history"
    );

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::InputSettled {
            message_id: message_id.clone(),
            state: leveler_client_protocol::UiInputState::Delivered,
            reason: String::new(),
            ordinal: Some(1),
        }),
    );
    assert_eq!(count(s.transcript.items()), 1);
    assert!(matches!(
        s.transcript.input_state(&message_id),
        Some(InputDelivery::Delivered)
    ));
}

/// Several appended corrections are each sent on their own, in order, with
/// their own identity.
#[test]
fn several_steers_are_each_sent() {
    let mut s = busy_state();
    for msg in ["先改模块", "再加测试"] {
        s.composer.replace(msg);
        reduce(&mut s, key(KeyCode::Enter));
    }
    let ids: Vec<leveler_client_protocol::MessageId> = s
        .transcript
        .inputs()
        .map(|block| block.id.clone())
        .collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(
        ids[0], ids[1],
        "the two identical-looking appends have real identities"
    );
    assert_eq!(
        s.transcript
            .inputs()
            .filter(|block| block.text == "先改模块")
            .count(),
        1
    );
    assert_eq!(
        s.transcript
            .inputs()
            .filter(|block| block.text == "再加测试")
            .count(),
        1
    );
}

#[test]
fn submitting_while_idle_still_submits_normally() {
    let mut s = state();
    s.composer.replace("做个登录页");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Submit {
                command: ClientCommand::SubmitMessage { .. },
                ..
            }]
        ),
        "{effects:?}"
    );
}

// ── Turn-input delivery truth ────────────────────────────────────────────────

/// The one Submit effect and the id it carries.
fn submitted(effects: &[Effect]) -> (ClientCommand, leveler_client_protocol::CommandId) {
    match effects {
        [
            Effect::Submit {
                command,
                command_id,
            },
        ] => (command.clone(), command_id.clone()),
        other => panic!("expected one Submit, got {other:?}"),
    }
}

/// The logical command owns its id from the moment the user presses Enter; the
/// client keeps it until the runtime answers, so every retry can carry it.
#[test]
fn a_message_keeps_its_command_id_until_the_runtime_answers() {
    let mut s = state();
    s.composer.replace("做个登录页");
    let (command, command_id) = submitted(&reduce(&mut s, key(KeyCode::Enter)));
    assert!(
        matches!(command, ClientCommand::SubmitMessage { ref content, .. } if content == "做个登录页")
    );
    assert_eq!(s.pending_submissions.len(), 1);
    assert_eq!(s.pending_submissions[0].command_id, command_id);

    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionDelivered {
            command_id,
            snapshot: None,
        }),
    );
    assert!(s.pending_submissions.is_empty());
    assert_eq!(s.status, RuntimeStatus::Busy, "delivered work stays busy");
}

/// Steering is a turn input too: pushed into a live turn, or started as a turn
/// when the one it aimed at just ended. It gets the same identity.
#[test]
fn a_steer_is_a_tracked_submission() {
    let mut s = busy_state();
    s.composer.replace("改用另一个模块");
    let (command, command_id) = submitted(&reduce(&mut s, key(KeyCode::Enter)));
    assert!(matches!(command, ClientCommand::SteerCurrentTurn { .. }));
    assert_eq!(s.pending_submissions[0].command_id, command_id);
}

/// No answer is not "not delivered": the runtime may already be running it. A
/// reconnect snapshot taken before it landed must not reopen the composer, and
/// a second input must not be sent — that is how a retry becomes a second turn.
#[test]
fn an_unanswered_submission_holds_new_input_instead_of_driving_a_second_turn() {
    let mut s = state();
    s.composer.replace("第一条");
    let (_, command_id) = submitted(&reduce(&mut s, key(KeyCode::Enter)));
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionUnconfirmed { command_id }),
    );
    assert!(s.pending_submissions[0].unconfirmed);
    assert!(s.runtime_connected, "no answer is not a dead runtime");

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(),
        }),
    );
    assert_eq!(
        s.status,
        RuntimeStatus::Busy,
        "an idle snapshot must not expose Idle while delivery is unknown"
    );

    s.composer.replace("第二条");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "nothing may be sent: {effects:?}");
    assert_eq!(
        s.composer.text(),
        "第二条",
        "the text stays in the composer while the earlier delivery is unknown"
    );
    assert!(
        s.pending_inputs.is_empty(),
        "an unanswered steer is not silently held in 待发送"
    );
    let note = s
        .notification
        .as_ref()
        .map(|n| n.message.as_str())
        .unwrap_or("");
    assert!(note.contains("无法确认"), "{note}");
}

/// ACK lost, runtime kept going: the answer that arrives later settles the
/// same command, syncs the runtime's state, and sends nothing new.
#[test]
fn a_submission_confirmed_after_reconnect_syncs_runtime_state_without_resending() {
    let mut s = state();
    s.composer.replace("实现登录");
    let (_, command_id) = submitted(&reduce(&mut s, key(KeyCode::Enter)));
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionUnconfirmed {
            command_id: command_id.clone(),
        }),
    );
    let mut running = snapshot();
    running.status = "running".into();
    running.messages = vec![UiMessage {
        id: MessageId::new("u1"),
        role: UiRole::User,
        text: "实现登录".into(),
        ordinal: Some(0),
        kind: None,
        images: 0,
        image_refs: Vec::new(),
    }];
    let effects = reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionDelivered {
            command_id,
            snapshot: Some(Box::new(running)),
        }),
    );
    assert!(effects.is_empty(), "{effects:?}");
    assert!(s.pending_submissions.is_empty());
    assert_eq!(s.status, RuntimeStatus::Busy);
    let users = s
        .transcript
        .items()
        .iter()
        .filter(|item| matches!(item, TranscriptItem::User(text) if text == "实现登录"))
        .count();
    assert_eq!(users, 1, "one message, from the runtime's record");
    let note = s
        .notification
        .as_ref()
        .map(|n| n.message.as_str())
        .unwrap_or("");
    assert!(note.contains("已送达"), "{note}");
}

/// The confirmation snapshot is taken when the submission is admitted, so a
/// request the turn raised afterwards can still be missing from it by the time
/// the client applies it. The control queue is live-event truth: a delivery
/// confirmation must not close a prompt the user has not answered — that would
/// leave the gated call waiting with no way to decide it.
#[test]
fn a_delivery_confirmation_snapshot_does_not_close_a_live_approval() {
    let mut s = state();
    s.composer.replace("删除过期文件");
    let (_, command_id) = submitted(&reduce(&mut s, key(KeyCode::Enter)));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ApprovalRequested {
            request: approval_req(),
        }),
    );
    assert!(matches!(s.overlay, Some(Overlay::Approval(_))));

    // Admitted before the turn asked: the snapshot knows nothing of the request.
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionDelivered {
            command_id,
            snapshot: Some(Box::new(snapshot())),
        }),
    );
    assert!(
        matches!(s.overlay, Some(Overlay::Approval(_))),
        "an unanswered approval survives a stale confirmation: {:?}",
        s.overlay
    );
}

/// The runtime answered "not run": the input goes back into the composer, the
/// optimistic busy state yields to the runtime's, and a new submission is a
/// new logical command with a new id.
#[test]
fn a_rejected_submission_returns_the_text_and_reopens_the_composer() {
    let mut s = state();
    s.composer.replace("做个登录页");
    let (_, first_id) = submitted(&reduce(&mut s, key(KeyCode::Enter)));
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionRejected {
            command_id: first_id.clone(),
            message: "session already has an active turn".into(),
            recovery: false,
            snapshot: Some(Box::new(snapshot())),
        }),
    );
    assert!(s.pending_submissions.is_empty());
    assert_eq!(s.status, RuntimeStatus::Idle);
    assert_eq!(s.composer.text(), "做个登录页");
    let note = s
        .notification
        .as_ref()
        .map(|n| n.message.as_str())
        .unwrap_or("");
    assert_eq!(
        note, "消息未被接受，内容已恢复到输入框。",
        "the user is told where the input is, not the runtime's diagnostic"
    );

    let (_, second_id) = submitted(&reduce(&mut s, key(KeyCode::Enter)));
    assert_ne!(second_id, first_id);
}

/// The answer can land after the user moved to another session. It settles the
/// command; the old session's snapshot must not pull the view back.
#[test]
fn a_late_answer_does_not_switch_the_view_back_to_its_session() {
    let mut s = state();
    s.composer.replace("第一条");
    let (_, command_id) = submitted(&reduce(&mut s, key(KeyCode::Enter)));
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionUnconfirmed {
            command_id: command_id.clone(),
        }),
    );
    let mut other = snapshot();
    other.id = SessionId::new("s2");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: other }),
    );

    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionDelivered {
            command_id,
            snapshot: Some(Box::new(snapshot())),
        }),
    );
    assert!(s.pending_submissions.is_empty());
    assert_eq!(s.session_id, SessionId::new("s2"));
}

/// An answer for a command this client no longer tracks changes nothing.
#[test]
fn an_answer_for_an_untracked_command_is_ignored() {
    let mut s = state();
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionRejected {
            command_id: leveler_client_protocol::CommandId::new("cmd-stale"),
            message: "busy".into(),
            recovery: false,
            snapshot: None,
        }),
    );
    assert!(s.composer.is_empty());
    assert!(s.notification.is_none());
}

/// A rejected command is one durable fact and one transient row. The row
/// retires as soon as the person acts again; the record stays in the
/// conversation.
#[test]
fn a_rejected_command_notice_retires_on_the_next_submit() {
    let mut s = state();
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::CommandRejected {
            command_id: leveler_client_protocol::CommandId::generate(),
            command: ClientCommand::RunReview {
                session_id: SessionId::new("s1"),
                focus: String::new(),
                scope: leveler_client_protocol::UiReviewScope::Auto,
                model: None,
            },
            message: "无法确定当前任务的修改边界；请选择".into(),
            snapshot: None,
        }),
    );
    assert!(
        matches!(
            s.notification.as_ref().map(|n| n.level),
            Some(leveler_client_protocol::NotificationLevel::Error)
        ),
        "{:?}",
        s.notification
    );
    assert!(
        s.transcript
            .items()
            .iter()
            .any(|item| matches!(item, leveler_tui::transcript::TranscriptItem::Error(text) if text.contains("修改边界"))),
        "the failure must remain a conversation fact"
    );

    s.composer.replace("继续看看别的");
    let _ = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.notification, None, "the stale rejection must not stick");
    assert!(
        s.transcript
            .items()
            .iter()
            .any(|item| matches!(item, leveler_tui::transcript::TranscriptItem::Error(text) if text.contains("修改边界"))),
        "retiring the row must not erase the record"
    );
}

/// A later, unrelated notice on the same row is not the rejection's to clear.
#[test]
fn retiring_a_command_notice_leaves_a_newer_notice_alone() {
    let mut s = state();
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::CommandRejected {
            command_id: leveler_client_protocol::CommandId::generate(),
            command: ClientCommand::CompactContext {
                session_id: SessionId::new("s1"),
            },
            message: "第一条错误".into(),
            snapshot: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::Notification {
            level: leveler_client_protocol::NotificationLevel::Info,
            message: "稍后的提示".into(),
        }),
    );
    s.composer.replace("继续");
    let _ = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(
        s.notification.as_ref().map(|n| n.message.as_str()),
        Some("稍后的提示")
    );
}

/// A runtime that answered with an error is reachable. Saying "cannot connect"
/// turns a business failure into a transport one.
#[test]
fn a_runtime_rejection_is_not_reported_as_a_lost_connection() {
    let mut s = state();
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::CommandRejected {
            command_id: leveler_client_protocol::CommandId::generate(),
            command: ClientCommand::CompactContext {
                session_id: SessionId::new("s1"),
            },
            message: "当前有进行中的回合，请先等待完成或取消后再压缩".into(),
            snapshot: Some(Box::new(snapshot())),
        }),
    );
    assert!(s.runtime_connected);
    let note = s
        .notification
        .as_ref()
        .map(|n| n.message.as_str())
        .unwrap_or("");
    assert!(note.contains("进行中的回合"), "{note}");
    assert!(!note.contains("无法连接"), "{note}");
}

// ── User shell (`!command`) routing / lifecycle / details ───────────────────

fn shell_started(s: &mut AppState, id: &str, command: &str) {
    reduce(
        s,
        Action::Runtime(RuntimeEvent::UserShellStarted {
            origin_command_id: None,
            execution_id: leveler_core::UserShellId::new(id),
            command: command.into(),
            cwd: "/repo".into(),
        }),
    );
}

#[test]
fn bang_routes_to_user_shell_and_never_the_model() {
    let mut s = opened();
    typed(&mut s, "!echo hi");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::RunInteractiveShell { command, .. })] if command == "echo hi"
        ),
        "{effects:?}"
    );
    // The command joins the conversation timeline in place. Nothing opens a
    // second surface; input history keeps it; the model history never sees it.
    assert_eq!(s.active_screen, Screen::Conversation);
    assert!(
        s.composer.history().iter().any(|h| h == "! echo hi"),
        "history keeps the mode marker: {:?}",
        s.composer.history()
    );
    assert!(
        !s.transcript
            .items()
            .iter()
            .any(|i| matches!(i, TranscriptItem::User(text) if text.contains("echo"))),
        "a shell command must not enter the conversation"
    );
}

#[test]
fn submitting_a_local_command_returns_to_the_live_edge() {
    let mut s = opened();
    s.transcript.push_user("earlier turn".into());
    for n in 0..40 {
        s.transcript.push_note(format!("history {n}"));
    }
    // The reader scrolled back into history; running a command must show the
    // row it creates rather than appending it below the viewport.
    s.conv.auto_scroll = false;
    s.conv.scroll = 0;
    typed(&mut s, "!echo hi");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::RunInteractiveShell { .. })]
        ),
        "{effects:?}"
    );
    assert!(s.conv.auto_scroll, "the new command is followed live");
}

#[test]
fn leading_whitespace_bang_is_a_normal_message() {
    let mut s = opened();
    typed(&mut s, " !not a shell");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Submit { command: ClientCommand::SubmitMessage { content, .. }, .. }]
                if content.trim() == "!not a shell"
        ),
        "trimmed submit keeps the text as a message: {effects:?}"
    );
}

#[test]
fn bare_bang_enters_shell_mode_and_empty_enter_hints() {
    let mut s = opened();
    typed(&mut s, "!");
    assert_eq!(
        s.input_mode,
        leveler_tui::shell_mode::InputMode::Shell,
        "the marker is a mode, not text"
    );
    assert!(s.composer.is_empty(), "the marker never enters the command");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "{effects:?}");
    assert!(s.notification.is_some(), "the hint names what is missing");
    assert_eq!(
        s.input_mode,
        leveler_tui::shell_mode::InputMode::Shell,
        "empty Enter keeps the mode for more typing"
    );
}

#[test]
fn busy_agent_turn_rejects_bang_locally() {
    let mut s = opened();
    s.status = leveler_client_protocol::RuntimeStatus::Busy;
    typed(&mut s, "!touch x");
    assert_eq!(s.input_mode, leveler_tui::shell_mode::InputMode::Shell);
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "no command while busy: {effects:?}");
    assert!(s.notification.is_some());
    assert_eq!(s.composer.text(), "touch x", "the draft is preserved");
}

#[test]
fn user_shell_lifecycle_updates_the_block() {
    let mut s = opened();
    shell_started(&mut s, "ush-1", "cargo test");
    let idx = s
        .transcript
        .user_shell_index(&leveler_core::UserShellId::new("ush-1"))
        .expect("block created");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellOutput {
            execution_id: leveler_core::UserShellId::new("ush-1"),
            stream: "stdout".into(),
            chunk: "\u{1b}[31mred\u{1b}[0m line\n".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellOutput {
            execution_id: leveler_core::UserShellId::new("ush-1"),
            stream: "stderr".into(),
            chunk: "warning from stderr\n".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellExited {
            execution_id: leveler_core::UserShellId::new("ush-1"),
            exit_code: Some(0),
            duration_ms: 4200,
            status: "success".into(),
        }),
    );
    let TranscriptItem::UserShell(shell) = &s.transcript.items()[idx] else {
        panic!("user shell block expected");
    };
    assert_eq!(
        shell.status,
        leveler_tui::transcript::UserShellStatus::Success
    );
    assert_eq!(shell.duration_ms, Some(4200));
    assert!(
        shell.output.contains("red line")
            && shell.output.contains("warning from stderr")
            && !shell.output.contains('\u{1b}'),
        "stdout and stderr both survive, ANSI stripped: {:?}",
        shell.output
    );
}

/// A live-channel drop is repaired by the runtime's retained view: the block
/// replaces its accumulated chunks instead of appending a second copy.
#[test]
fn a_replaced_shell_output_keeps_one_authoritative_record() {
    let mut s = opened();
    shell_started(&mut s, "ush-replace", "seq 1 3");
    for chunk in ["1\n", "2\n"] {
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::UserShellOutput {
                execution_id: leveler_core::UserShellId::new("ush-replace"),
                stream: "stdout".into(),
                chunk: chunk.into(),
            }),
        );
    }
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellOutputReplaced {
            execution_id: leveler_core::UserShellId::new("ush-replace"),
            output_tail: "1\n2\n3\n".into(),
            output_truncated: true,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellExited {
            execution_id: leveler_core::UserShellId::new("ush-replace"),
            exit_code: Some(0),
            duration_ms: 10,
            status: "success".into(),
        }),
    );
    let idx = s
        .transcript
        .user_shell_index(&leveler_core::UserShellId::new("ush-replace"))
        .unwrap();
    let TranscriptItem::UserShell(shell) = &s.transcript.items()[idx] else {
        panic!("shell block expected");
    };
    assert_eq!(shell.output, "1\n2\n3\n");
    assert_eq!(
        shell.output.matches("1\n").count(),
        1,
        "the replacement does not append a second copy"
    );
    assert!(shell.output_truncated);
}

/// `/copy output` copies the exact capture the runtime announced, never the
/// painted rows. The retained text is only the fallback when no capture
/// exists and the result was never truncated.
#[test]
fn copy_output_prefers_the_complete_capture() {
    let root = tempfile::tempdir().unwrap();
    let capture = complete_capture(root.path(), "ush-copy", "clean │ line\n");
    let mut s = opened_at_state_root(root.path());
    shell_started(&mut s, "ush-copy", "printf '│ x'");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellCaptureReady {
            execution_id: leveler_core::UserShellId::new("ush-copy"),
            directory: capture.to_string_lossy().into_owned(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellOutput {
            execution_id: leveler_core::UserShellId::new("ush-copy"),
            stream: "stdout".into(),
            chunk: "clean │ line\n".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellExited {
            execution_id: leveler_core::UserShellId::new("ush-copy"),
            exit_code: Some(0),
            duration_ms: 10,
            status: "success".into(),
        }),
    );
    s.composer.replace("/copy output");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(
        effects,
        vec![Effect::CopyUserShellOutput {
            directory: Some(capture),
            retained: "clean │ line\n".into(),
        }]
    );
}

/// A truncated tail with no capture must not be copied as if it were the
/// whole output.
#[test]
fn copy_output_refuses_a_truncated_tail_without_a_capture() {
    let mut s = opened();
    shell_started(&mut s, "ush-cut", "seq 1 100");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellOutput {
            execution_id: leveler_core::UserShellId::new("ush-cut"),
            stream: "stdout".into(),
            chunk: "99\n100\n".into(),
        }),
    );
    s.transcript
        .mark_user_shell_output_truncated(&leveler_core::UserShellId::new("ush-cut"));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellExited {
            execution_id: leveler_core::UserShellId::new("ush-cut"),
            exit_code: Some(0),
            duration_ms: 10,
            status: "success".into(),
        }),
    );
    s.composer.replace("/copy output");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "{effects:?}");
    assert!(s.notification.is_some(), "the refusal is visible");
}

/// A running command has no final output to copy yet.
#[test]
fn copy_output_refuses_a_running_command() {
    let mut s = opened();
    shell_started(&mut s, "ush-live", "sleep 30");
    s.composer.replace("/copy output");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "{effects:?}");
    assert!(s.notification.is_some());
}

/// `/output` hands the pager the capture file itself: a 10 MiB result is read
/// on demand, never loaded into the TUI.
#[test]
fn output_pages_the_capture_file_from_disk() {
    let root = tempfile::tempdir().unwrap();
    let capture = complete_capture(root.path(), "ush-page", "full output\n");
    let mut s = opened_at_state_root(root.path());
    shell_started(&mut s, "ush-page", "seq 1 1000000");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellCaptureReady {
            execution_id: leveler_core::UserShellId::new("ush-page"),
            directory: capture.to_string_lossy().into_owned(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellExited {
            execution_id: leveler_core::UserShellId::new("ush-page"),
            exit_code: Some(0),
            duration_ms: 10,
            status: "success".into(),
        }),
    );
    s.composer.replace("/output");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(
        effects,
        vec![Effect::OpenOutputPager {
            source: leveler_tui::action::PagerSource::File(capture.join("combined.log")),
        }]
    );
}

/// A shell that is still running is a live tail, never the complete output.
#[test]
fn output_marks_a_running_result_as_partial() {
    let mut s = opened();
    shell_started(&mut s, "ush-live", "sleep 30");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellOutput {
            execution_id: leveler_core::UserShellId::new("ush-live"),
            stream: "stdout".into(),
            chunk: "partial line\n".into(),
        }),
    );
    s.composer.replace("/output");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let [
        Effect::OpenOutputPager {
            source: leveler_tui::action::PagerSource::Text(text),
        },
    ] = effects.as_slice()
    else {
        panic!("a running result pages its partial text: {effects:?}");
    };
    let expected = s
        .t()
        .output_partial_marker
        .replacen("{}", s.t().output_partial_running, 1);
    assert!(text.starts_with(&expected), "{text}");
    assert!(text.contains("partial line"), "{text}");
}

/// A command moved to the background has the same rule with its own status.
#[test]
fn output_marks_a_background_result_as_partial() {
    let mut s = opened();
    shell_started(&mut s, "ush-bg", "sleep 30");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellBackgrounded {
            execution_id: leveler_core::UserShellId::new("ush-bg"),
            task_id: "bg-1".into(),
        }),
    );
    s.composer.replace("/output");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let [
        Effect::OpenOutputPager {
            source: leveler_tui::action::PagerSource::Text(text),
        },
    ] = effects.as_slice()
    else {
        panic!("a background result pages its partial text: {effects:?}");
    };
    let expected = s
        .t()
        .output_partial_marker
        .replacen("{}", s.t().output_partial_background, 1);
    assert!(text.starts_with(&expected), "{text}");
}

/// A truncated tail whose capture is gone is refused with the capture's own
/// status, not the copy command's wording.
#[test]
fn output_refuses_a_truncated_tail_with_the_capture_status() {
    let mut s = opened();
    shell_started(&mut s, "ush-gone", "seq 1 100");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellOutput {
            execution_id: leveler_core::UserShellId::new("ush-gone"),
            stream: "stdout".into(),
            chunk: "100\n".into(),
        }),
    );
    s.transcript
        .mark_user_shell_output_truncated(&leveler_core::UserShellId::new("ush-gone"));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellExited {
            execution_id: leveler_core::UserShellId::new("ush-gone"),
            exit_code: Some(0),
            duration_ms: 10,
            status: "success".into(),
        }),
    );
    s.composer.replace("/output");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "{effects:?}");
    let note = s.notification.as_ref().expect("a visible refusal");
    assert_eq!(note.message, s.t().output_capture_unavailable);
    assert_ne!(note.message, s.t().copy_output_unavailable);
}

/// A complete retained result without a capture is paged from temporary text.
#[test]
fn output_pages_a_complete_retained_result() {
    let mut s = opened();
    shell_started(&mut s, "ush-page", "echo ok");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellOutput {
            execution_id: leveler_core::UserShellId::new("ush-page"),
            stream: "stdout".into(),
            chunk: "ok\n".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellExited {
            execution_id: leveler_core::UserShellId::new("ush-page"),
            exit_code: Some(0),
            duration_ms: 10,
            status: "success".into(),
        }),
    );
    s.composer.replace("/output");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(
        effects,
        vec![Effect::OpenOutputPager {
            source: leveler_tui::action::PagerSource::Text("ok\n".into()),
        }]
    );
}

/// A pruned capture with only a truncated tail must not be paged as complete.
#[test]
fn output_refuses_a_truncated_tail_after_its_capture_is_gone() {
    let mut s = opened();
    shell_started(&mut s, "ush-page", "seq 1 1000000");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellCaptureReady {
            execution_id: leveler_core::UserShellId::new("ush-page"),
            directory: "/definitely/not/here".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellOutput {
            execution_id: leveler_core::UserShellId::new("ush-page"),
            stream: "stdout".into(),
            chunk: "TAIL\n".into(),
        }),
    );
    s.transcript
        .mark_user_shell_output_truncated(&leveler_core::UserShellId::new("ush-page"));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellExited {
            execution_id: leveler_core::UserShellId::new("ush-page"),
            exit_code: Some(0),
            duration_ms: 10,
            status: "success".into(),
        }),
    );
    s.composer.replace("/output");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "{effects:?}");
    assert!(s.notification.is_some());
}

#[test]
fn a_fast_local_command_renders_exactly_one_block() {
    let mut s = opened();
    shell_started(&mut s, "ush-fast", "git status");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellExited {
            execution_id: leveler_core::UserShellId::new("ush-fast"),
            exit_code: Some(0),
            duration_ms: 12,
            status: "success".into(),
        }),
    );
    let screen = rendered(&mut s, 100, 30);
    assert_eq!(
        screen.matches("Ran (user) git status").count(),
        1,
        "one execution, one row: {screen}"
    );
    assert!(
        screen.contains("0.0s"),
        "the measured runtime is on the row: {screen}"
    );
    assert_eq!(s.active_screen, Screen::Conversation);
}

#[test]
fn two_local_commands_stay_separate_ordered_blocks() {
    let mut s = opened();
    shell_started(&mut s, "ush-1", "echo first");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellExited {
            execution_id: leveler_core::UserShellId::new("ush-1"),
            exit_code: Some(0),
            duration_ms: 10,
            status: "success".into(),
        }),
    );
    shell_started(&mut s, "ush-2", "echo second");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellOutput {
            execution_id: leveler_core::UserShellId::new("ush-2"),
            stream: "stdout".into(),
            chunk: "second output\n".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellExited {
            execution_id: leveler_core::UserShellId::new("ush-2"),
            exit_code: Some(0),
            duration_ms: 10,
            status: "success".into(),
        }),
    );
    let screen = rendered(&mut s, 100, 30);
    let first = screen.find("Ran (user) echo first").expect("first row");
    let second = screen.find("Ran (user) echo second").expect("second row");
    assert!(first < second, "transcript order is execution order");
    assert!(screen.contains("second output"), "{screen}");
    assert_eq!(screen.matches("Ran (user)").count(), 2, "{screen}");
}

#[test]
fn a_long_local_result_stays_reachable_at_every_terminal_size() {
    let mut s = opened();
    shell_started(&mut s, "ush-layout", "cargo test");
    let mut chunk = String::new();
    for n in 1..=80 {
        chunk.push_str(&format!("row-{n:02} {}\n", "字".repeat(20)));
    }
    chunk.push_str("TAILMARK\n");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellOutput {
            execution_id: leveler_core::UserShellId::new("ush-layout"),
            stream: "stdout".into(),
            chunk,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellExited {
            execution_id: leveler_core::UserShellId::new("ush-layout"),
            exit_code: Some(0),
            duration_ms: 2_300,
            status: "success".into(),
        }),
    );
    for (w, h) in [(120, 40), (80, 24), (48, 20)] {
        let screen = rendered(&mut s, w, h);
        assert!(
            screen.contains("TAILMARK"),
            "{w}x{h}: the tail of the result is not reachable: {screen}"
        );
        assert!(
            !screen.contains('�'),
            "{w}x{h}: a split wide glyph reached the terminal"
        );
        assert!(screen.contains('›'), "{w}x{h}: composer missing: {screen}");
        // A finished record now opens in full. It can be taller than the
        // viewport, so the command row above the tail is reached by the
        // conversation's own scroll — never by a folded preview.
    }
    // At the shortest height the command is above the followed tail, and the
    // conversation's own scroll reaches it.
    for _ in 0..8 {
        reduce(&mut s, key(KeyCode::PageUp));
    }
    let screen = rendered(&mut s, 48, 20);
    assert!(
        screen.contains("cargo test"),
        "the command row is reachable by scrolling: {screen}"
    );
}

#[test]
fn a_running_user_shell_shows_its_live_output_in_the_conversation() {
    let mut s = opened();
    shell_started(&mut s, "ush-live", "cargo test");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellOutput {
            execution_id: leveler_core::UserShellId::new("ush-live"),
            stream: "stdout".into(),
            chunk: "Compiling leveler-runtime\nrunning 128 tests\n".into(),
        }),
    );
    let screen = rendered(&mut s, 100, 30);
    assert!(screen.contains("Running (user)"), "{screen}");
    assert!(screen.contains("cargo test"), "{screen}");
    assert!(
        screen.contains("running 128 tests"),
        "live output stays in place: {screen}"
    );
    assert_eq!(s.active_screen, Screen::Conversation);
}

#[test]
fn a_finished_user_shell_keeps_its_output_and_exit_code_in_the_conversation() {
    let mut s = opened();
    shell_started(&mut s, "ush-fail", "cargo test");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellOutput {
            execution_id: leveler_core::UserShellId::new("ush-fail"),
            stream: "stderr".into(),
            chunk: "running 128 tests\nassertion failed: expected Completed\n".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellExited {
            execution_id: leveler_core::UserShellId::new("ush-fail"),
            exit_code: Some(101),
            duration_ms: 8_200,
            status: "failed".into(),
        }),
    );
    let screen = rendered(&mut s, 100, 30);
    assert!(screen.contains("assertion failed"), "{screen}");
    assert!(screen.contains("exit code 101"), "{screen}");
    assert!(
        screen.contains("8.2s"),
        "the measured duration is shown: {screen}"
    );
    assert_eq!(s.active_screen, Screen::Conversation);
}

#[test]
fn tab_reaches_a_running_user_shell_and_x_stops_it_inline() {
    let mut s = opened();
    shell_started(&mut s, "ush-run", "sleep 30");
    // Input → Conversation → Command (the running shell is the only candidate).
    reduce(&mut s, key(KeyCode::Tab));
    reduce(&mut s, key(KeyCode::Tab));
    assert_eq!(
        s.workbench_focus,
        leveler_tui::state::WorkbenchFocus::Command,
        "Tab must reach the running local command"
    );
    let effects = reduce(&mut s, raw_char('x'));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::CancelUserShell { execution_id, .. })]
                if execution_id.as_str() == "ush-run"
        ),
        "{effects:?}"
    );
    // A finished shell is no longer a stop candidate.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellExited {
            execution_id: leveler_core::UserShellId::new("ush-run"),
            exit_code: None,
            duration_ms: 100,
            status: "cancelled".into(),
        }),
    );
    assert!(s.stoppable_commands().is_empty());
    assert_eq!(
        s.workbench_focus,
        leveler_tui::state::WorkbenchFocus::Input,
        "a settled shell gives the keys back to the composer"
    );
    assert!(s.command_selected.is_none());
    assert!(reduce(&mut s, raw_char('x')).is_empty());
}

#[test]
fn a_short_user_shell_result_is_painted_in_full() {
    let mut s = opened();
    shell_started(&mut s, "ush-o", "git diff");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellOutput {
            execution_id: leveler_core::UserShellId::new("ush-o"),
            stream: "stdout".into(),
            chunk: (1..=3).map(|n| format!("diff-line-{n:02}\n")).collect(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellExited {
            execution_id: leveler_core::UserShellId::new("ush-o"),
            exit_code: Some(0),
            duration_ms: 120,
            status: "success".into(),
        }),
    );
    // Short output keeps its natural height: every row is painted, with no
    // window hint to scroll for.
    let screen = rendered(&mut s, 100, 40);
    for n in 1..=3 {
        assert!(screen.contains(&format!("diff-line-{n:02}")), "{screen}");
    }
    assert!(!screen.contains("上方还有"), "{screen}");
    assert_eq!(s.active_screen, Screen::Conversation);
}

#[test]
fn snapshot_restores_shell_blocks_and_running_focus() {
    let mut s = opened();
    let mut snap = snapshot();
    snap.user_shells = vec![
        leveler_client_protocol::UiUserShell {
            id: leveler_core::UserShellId::new("ush-done"),
            origin_command_id: None,
            command: "echo done".into(),
            cwd: "/repo".into(),
            status: "success".into(),
            elapsed_secs: 2,
            exit_code: Some(0),
            output_tail: "done\n".into(),
            output_truncated: false,
            full_output: None,
            task_id: None,
        },
        leveler_client_protocol::UiUserShell {
            id: leveler_core::UserShellId::new("ush-live"),
            origin_command_id: None,
            command: "sleep 60".into(),
            cwd: "/repo".into(),
            status: "running".into(),
            elapsed_secs: 21,
            exit_code: None,
            output_tail: String::new(),
            output_truncated: false,
            full_output: None,
            task_id: None,
        },
    ];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );
    let shells: Vec<_> = s
        .transcript
        .items()
        .iter()
        .filter_map(|i| match i {
            TranscriptItem::UserShell(b) => Some(b),
            _ => None,
        })
        .collect();
    assert_eq!(shells.len(), 2);
    assert_eq!(
        shells[0].status,
        leveler_tui::transcript::UserShellStatus::Success
    );
    assert_eq!(
        shells[1].status,
        leveler_tui::transcript::UserShellStatus::Running
    );
    let running = shells
        .iter()
        .find(|s| s.status == leveler_tui::transcript::UserShellStatus::Running)
        .expect("running shell restored");
    assert_eq!(running.command, "sleep 60");
    assert!(
        (s.motion_clock.as_millis() as i64 - running.started_motion_ms) >= 21_000,
        "elapsed survives reconnect"
    );
    // The restored live command is still a keyboard-stoppable execution.
    reduce(&mut s, key(KeyCode::Tab));
    reduce(&mut s, key(KeyCode::Tab));
    assert_eq!(
        s.workbench_focus,
        leveler_tui::state::WorkbenchFocus::Command
    );
    let effects = reduce(&mut s, raw_char('x'));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::CancelUserShell { execution_id, .. })]
                if execution_id.as_str() == "ush-live"
        ),
        "{effects:?}"
    );
}

// ── R004 F1: paste placeholders are presentation-only; every submit path must
// expand them back to canonical content (§R004 Harness Repair Gate) ──────────

const BIG_PASTE: &str = "line one\nline two\n第三行中文\n\n    indented\nfinal line";

#[test]
fn slash_goal_expands_large_paste_to_canonical_content() {
    let mut s = opened();
    typed(&mut s, "/goal ");
    reduce(&mut s, Action::Paste(BIG_PASTE.into()));
    // The composer shows a chip, not the content (presentation).
    assert!(
        s.composer.text().contains("[Pasted:"),
        "precondition: chip in buffer: {}",
        s.composer.text()
    );
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Submit { command: ClientCommand::RunGoal { content, .. }, .. }] if content == BIG_PASTE
        ),
        "/goal must submit the pasted content, not the placeholder: {effects:?}"
    );
}

#[test]
fn steering_expands_large_paste_to_canonical_content() {
    let mut s = busy_state();
    typed(&mut s, "context: ");
    reduce(&mut s, Action::Paste(BIG_PASTE.into()));
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let want = format!("context: {BIG_PASTE}");
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Submit { command: ClientCommand::SteerCurrentTurn { content, .. }, .. }] if content == &want
        ),
        "steering must carry the pasted content: {effects:?}"
    );
}

#[test]
fn bang_shell_expands_large_paste_to_canonical_content() {
    let mut s = opened();
    typed(&mut s, "!");
    reduce(&mut s, Action::Paste(BIG_PASTE.into()));
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::RunInteractiveShell { command, .. })] if command == BIG_PASTE
        ),
        "! shell must run the pasted command text: {effects:?}"
    );
}

#[test]
fn btw_expands_large_paste_to_canonical_content() {
    let mut s = busy_state();
    typed(&mut s, "/btw ");
    reduce(&mut s, Action::Paste(BIG_PASTE.into()));
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let text = format!("{effects:?}");
    assert!(
        text.contains("line two") && !text.contains("[Pasted:"),
        "/btw must carry pasted content, not the chip: {effects:?}"
    );
}

/// T2: a user who literally TYPES placeholder-looking text gets it delivered
/// verbatim — the chip is a composer artifact, not a reserved syntax.
#[test]
fn typed_placeholder_text_is_delivered_literally() {
    let mut s = opened();
    typed(&mut s, "[Pasted: 5 lines]");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Submit { command: ClientCommand::SubmitMessage { content, .. }, .. }] if content == "[Pasted: 5 lines]"
        ),
        "typed literal must stay literal: {effects:?}"
    );
}

/// Folding is paste semantics, not a length heuristic. A chip says "this
/// arrived as a paste"; text the user typed must never become one, however
/// long the line gets — and it must not be confused with one on the way out.
#[test]
fn typed_text_is_never_folded_however_long_it_is() {
    let line = "这件".repeat(300);
    let mut s = state();
    reduce(&mut s, Action::TextInput(line.clone()));
    assert_eq!(s.composer.text(), line);
    assert!(
        !s.composer.text().contains("[Pasted"),
        "a long line is not a paste: {}",
        s.composer.text()
    );
    // The same through the single-key path, one character at a time.
    let mut s = state();
    for _ in 0..400 {
        reduce(&mut s, key(KeyCode::Char('好')));
    }
    assert_eq!(s.composer.text().chars().count(), 400);
    assert!(!s.composer.text().contains("[Pasted"));
}

// ── R004 F2: input while a clarification is on screen answers the question ──

#[test]
fn paste_while_clarification_overlay_open_fills_the_answer() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ClarificationRequested {
            request: leveler_client_protocol::UiClarificationRequest::single(
                leveler_core::ClarificationId::new("c1"),
                "task content?",
                vec![],
            ),
        }),
    );
    assert!(matches!(s.overlay, Some(Overlay::Clarification(_))));
    reduce(
        &mut s,
        Action::Paste("line a\nline b\nline c\nline d\nline e\nline f".into()),
    );
    // The paste must land in the overlay's answer, not the composer — and it
    // lands folded exactly as the composer folds one, because the field is the
    // composer's editor.
    let Some(Overlay::Clarification(ov)) = &s.overlay else {
        panic!("overlay closed unexpectedly");
    };
    assert_eq!(ov.active_text(), "[Pasted: 6 lines]");
    assert!(
        s.composer.is_empty(),
        "composer must not swallow the paste: {}",
        s.composer.text()
    );
    // Enter submits the pasted answer, not an empty skip — and what it submits
    // is the text that was pasted, never the chip that stood in for it.
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let text = format!("{effects:?}");
    assert!(
        text.contains("AnswerClarification") && text.contains("line a") && text.contains("line f"),
        "{effects:?}"
    );
    assert!(
        !text.contains("[Pasted: 6 lines]"),
        "the chip is presentation, never the answer: {effects:?}"
    );
}

/// A picker with a query owns typing just as a question does. Before this,
/// text pasted at a searchable picker went into the composer hidden behind it:
/// the user saw nothing happen, and the filter they typed for sat in a draft
/// they could not see.
#[test]
fn a_paste_filters_a_searchable_picker_and_not_the_composer_behind_it() {
    let mut s = searchable_model_picker();
    reduce(&mut s, Action::Paste("model-3".into()));
    let Some(Overlay::ModelPicker(m)) = &s.overlay else {
        panic!("the picker closed");
    };
    assert_eq!(m.query(), "model-3");
    assert_eq!(m.visible_rows().len(), 1, "the query is the filter");
    assert!(
        s.composer.is_empty(),
        "the paste must not reach the composer behind the picker: {}",
        s.composer.text()
    );
    // The picker still confirms with Enter, on the row the query left.
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        format!("{effects:?}").contains("model-3"),
        "Enter picks the filtered row: {effects:?}"
    );
}

/// Typing arrives coalesced, and a burst is text like any other key.
#[test]
fn a_typing_burst_reaches_a_searchable_picker_s_query() {
    let mut s = searchable_model_picker();
    reduce(&mut s, Action::TextInput("model-3".into()));
    let Some(Overlay::ModelPicker(m)) = &s.overlay else {
        panic!("the picker closed");
    };
    assert_eq!(m.query(), "model-3");
    assert!(s.composer.is_empty(), "{}", s.composer.text());
}

/// A list with no query must not swallow text aimed at it — a picker the user
/// just opened is not a text field, and the paste still belongs somewhere.
#[test]
fn a_paste_with_a_list_only_picker_still_goes_to_the_composer() {
    let mut s = opened();
    typed(&mut s, "/model");
    reduce(&mut s, key(KeyCode::Enter));
    let Some(Overlay::ModelPicker(m)) = &s.overlay else {
        panic!("the picker did not open");
    };
    assert!(!m.is_searchable(), "two models do not need a filter");
    reduce(&mut s, Action::Paste("hello".into()));
    assert_eq!(s.composer.text(), "hello");
    let Some(Overlay::ModelPicker(m)) = &s.overlay else {
        panic!("the picker closed");
    };
    assert_eq!(m.query(), "");
}

/// Open the model picker the way a user with many models gets one: the filter
/// only exists past six rows, so the threshold is part of the fixture.
fn searchable_model_picker() -> AppState {
    let mut session = snapshot();
    session.available_models = (1..=8)
        .map(|i| leveler_client_protocol::ModelRef::parse(&format!("vendor/model-{i}")).unwrap())
        .collect();
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session }),
    );
    typed(&mut s, "/model");
    reduce(&mut s, key(KeyCode::Enter));
    let Some(Overlay::ModelPicker(m)) = &s.overlay else {
        panic!("the picker did not open");
    };
    assert!(m.is_searchable(), "eight models offer a filter");
    s
}

/// F1: a plan transition must be on screen in the very next frame. Waiting
/// for the next assistant message, the next turn, or a session refresh is what
/// leaves the dock claiming step 1 while the agent is on step 2.
#[test]
fn a_plan_transition_is_on_screen_in_the_next_frame() {
    use leveler_client_protocol::PlanStepStatus as P;
    let mut s = busy_state();
    let plan = |a, b, c| {
        Action::Runtime(RuntimeEvent::PlanUpdated {
            plan: UiPlan {
                steps: vec![
                    UiPlanStep {
                        index: 0,
                        description: "骨架".into(),
                        status: a,
                    },
                    UiPlanStep {
                        index: 1,
                        description: "首页".into(),
                        status: b,
                    },
                    UiPlanStep {
                        index: 2,
                        description: "验证".into(),
                        status: c,
                    },
                ],
                state: Default::default(),
            },
            created: false,
            call_id: None,
        })
    };
    reduce(&mut s, plan(P::Running, P::Pending, P::Pending));
    assert_eq!(s.plan.as_ref().unwrap().steps[0].status, P::Running);

    reduce(&mut s, plan(P::Done, P::Running, P::Pending));
    let statuses: Vec<char> = s
        .plan
        .as_ref()
        .unwrap()
        .steps
        .iter()
        .map(|step| match step.status {
            P::Done => '✓',
            P::Running => '●',
            _ => '○',
        })
        .collect();
    assert_eq!(
        statuses,
        vec!['✓', '●', '○'],
        "the transition is state, not a deferred repaint"
    );
}

/// F6: a child settling is not a plan transition. Only the parent can say
/// whether the step that delegated the work is finished — one step may span
/// several children plus its own integration and verification.
#[test]
fn a_settling_sub_agent_never_advances_the_plan_by_itself() {
    use leveler_client_protocol::PlanStepStatus as P;
    let mut s = busy_state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::PlanUpdated {
            plan: UiPlan {
                steps: vec![
                    UiPlanStep {
                        index: 0,
                        description: "委派页面".into(),
                        status: P::Running,
                    },
                    UiPlanStep {
                        index: 1,
                        description: "整合".into(),
                        status: P::Pending,
                    },
                ],
                state: Default::default(),
            },
            created: false,
            call_id: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SubAgentUpdated {
            id: "s1".into(),
            nickname: "Newton".into(),
            role: "worker".into(),
            title: None,
            done: true,
            ok: true,
            detail: "页面完成".into(),
            profile_id: None,
            profile_role: None,
            read_only: false,
            agent: None,
            contribution: None,
            outcome: None,
            stop: None,
            limit: None,
            background: None,
            scope: Vec::new(),
        }),
    );
    let steps = &s.plan.as_ref().unwrap().steps;
    assert_eq!(steps[0].status, P::Running, "the parent has not said so");
    assert_eq!(steps[1].status, P::Pending);
}

/// F7: once the parent DOES decide, the transition lands like any other.
#[test]
fn the_parent_advancing_after_a_child_settles_projects_normally() {
    use leveler_client_protocol::PlanStepStatus as P;
    let mut s = busy_state();
    let plan = |a, b| {
        Action::Runtime(RuntimeEvent::PlanUpdated {
            plan: UiPlan {
                steps: vec![
                    UiPlanStep {
                        index: 0,
                        description: "委派页面".into(),
                        status: a,
                    },
                    UiPlanStep {
                        index: 1,
                        description: "整合".into(),
                        status: b,
                    },
                ],
                state: Default::default(),
            },
            created: false,
            call_id: None,
        })
    };
    reduce(&mut s, plan(P::Running, P::Pending));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SubAgentUpdated {
            id: "s1".into(),
            nickname: "Newton".into(),
            role: "worker".into(),
            title: None,
            done: true,
            ok: true,
            detail: "页面完成".into(),
            profile_id: None,
            profile_role: None,
            read_only: false,
            agent: None,
            contribution: None,
            outcome: None,
            stop: None,
            limit: None,
            background: None,
            scope: Vec::new(),
        }),
    );
    reduce(&mut s, plan(P::Done, P::Running));
    let steps = &s.plan.as_ref().unwrap().steps;
    assert_eq!(steps[0].status, P::Done);
    assert_eq!(steps[1].status, P::Running);
}

/// A plan with five done steps, one running and three pending — the shape
/// that showed "任务已完成 … 计划 6/9" next to "▼ 计划 · 第 7/9 项进行中".
fn stale_open_plan(s: &mut AppState) {
    let step = |i: usize, st| UiPlanStep {
        index: i,
        description: format!("步骤 {}", i + 1),
        status: st,
    };
    use leveler_client_protocol::PlanStepStatus as P;
    reduce(
        s,
        Action::Runtime(RuntimeEvent::PlanUpdated {
            plan: UiPlan {
                steps: (0..9)
                    .map(|i| match i {
                        0..=4 => step(i, P::Done),
                        5 => step(i, P::Running),
                        _ => step(i, P::Pending),
                    })
                    .collect(),
                state: Default::default(),
            },
            created: false,
            call_id: None,
        }),
    );
}

fn historical_plans(s: &AppState) -> Vec<&UiPlan> {
    s.transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            leveler_tui::transcript::TranscriptItem::Plan(plan) => Some(plan),
            _ => None,
        })
        .collect()
}

/// A fully settled plan is execution chrome, not durable conversation content.
/// Once the turn ends there must be no 8/8-style checklist left above the
/// terminal marker.
#[test]
fn a_completed_plan_disappears_when_the_turn_ends() {
    use leveler_client_protocol::PlanStepStatus as P;
    let mut s = busy_state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::PlanUpdated {
            plan: UiPlan {
                steps: vec![
                    UiPlanStep {
                        index: 0,
                        description: "实现".into(),
                        status: P::Done,
                    },
                    UiPlanStep {
                        index: 1,
                        description: "无需执行".into(),
                        status: P::Skipped,
                    },
                ],
                state: Default::default(),
            },
            created: false,
            call_id: None,
        }),
    );
    answer(&mut s, "m-final", "完成。");
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));

    assert!(s.plan.is_none(), "terminal work is not active");
    assert!(
        historical_plans(&s).is_empty(),
        "a settled checklist must not remain in conversation history"
    );
    assert!(!rendered(&mut s, 100, 30).contains("计划"));
}

/// D1: a task can finish while the plan the agent declared is still open —
/// the plan is not the completion authority. The exact declaration moves to
/// history (no invented N/N) and leaves the active slot.
#[test]
fn a_completed_turn_archives_the_open_plan_as_its_last_record() {
    use leveler_client_protocol::PlanStepStatus as P;
    let mut s = busy_state();
    stale_open_plan(&mut s);
    let declared = s.plan.clone();
    answer(&mut s, "m-final", "做完了。");
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    assert!(s.plan.is_none(), "terminal work is not active");
    assert_eq!(historical_plans(&s), vec![declared.as_ref().unwrap()]);
    assert_ne!(s.status, RuntimeStatus::Busy, "the turn is not running");
    let steps = &historical_plans(&s)[0].steps;
    assert_eq!(steps.iter().filter(|x| x.status == P::Done).count(), 5);
}

/// A terminal plan is a compact last record in the conversation: entering a
/// terminal state must not auto-expand every step, while the input-area Plan
/// entry still opens the complete authoritative plan.
#[test]
fn a_terminal_plan_stays_compact_and_its_detail_remains_reachable() {
    use leveler_client_protocol::PlanStepStatus as P;
    let mut s = busy_state();
    let declared = UiPlan {
        steps: (0..8)
            .map(|i| UiPlanStep {
                index: i,
                description: format!("计划步骤 {}", i + 1),
                status: if i == 0 { P::Running } else { P::Pending },
            })
            .collect(),
        state: Default::default(),
    };
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::PlanUpdated {
            plan: declared.clone(),
            created: true,
            call_id: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnIncomplete {
            reason: "无进展 · 连续拒绝后已停止".into(),
        }),
    );
    assert_eq!(historical_plans(&s), vec![&declared]);

    let screen = rendered(&mut s, 120, 40);
    assert!(screen.contains("计划 0/8"), "{screen}");
    assert!(screen.contains("最后记录"), "{screen}");
    assert!(
        !screen.contains("计划步骤 1"),
        "a terminal plan must not expand its steps in the conversation: {screen}"
    );
    assert!(
        !screen.contains("计划步骤 8"),
        "no step list belongs to the terminal conversation block: {screen}"
    );

    // The existing Plan detail surface still reads the same authoritative plan.
    s.active_screen = Screen::Plan;
    let detail = rendered(&mut s, 120, 40);
    for i in 1..=8 {
        assert!(
            detail.contains(&format!("计划步骤 {i}")),
            "the Plan detail must show step {i}: {detail}"
        );
    }
}

/// Older terminal plans stay as compact history records; they are not lost
/// when a later plan takes the input-area detail entry.
#[test]
fn older_terminal_plans_remain_as_compact_history_records() {
    use leveler_client_protocol::PlanStepStatus as P;
    let plan = |label: &str, statuses: &[P]| UiPlan {
        steps: statuses
            .iter()
            .enumerate()
            .map(|(i, status)| UiPlanStep {
                index: i,
                description: format!("{label}步骤 {}", i + 1),
                status: *status,
            })
            .collect(),
        state: Default::default(),
    };
    let mut s = busy_state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::PlanUpdated {
            plan: plan("旧计划", &[P::Done, P::Pending]),
            created: true,
            call_id: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnIncomplete {
            reason: "第一次结束".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AgentActivity {
            label: "next".into(),
            kind: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::PlanUpdated {
            plan: plan("新计划", &[P::Pending, P::Pending, P::Pending]),
            created: true,
            call_id: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnIncomplete {
            reason: "第二次结束".into(),
        }),
    );

    assert_eq!(historical_plans(&s).len(), 2);
    let screen = rendered(&mut s, 120, 50);
    assert!(screen.contains("计划 1/2 · 最后记录"), "{screen}");
    assert!(screen.contains("计划 0/3 · 最后记录"), "{screen}");
    assert!(!screen.contains("旧计划步骤 1"), "{screen}");
    assert!(!screen.contains("新计划步骤 1"), "{screen}");
}

/// Every historical plan row is its own detail entry: clicking an older plan
/// opens that plan's complete steps, never the newest plan, and Esc returns.
#[test]
fn each_historical_plan_row_opens_its_own_detail() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use leveler_client_protocol::PlanStepStatus as P;
    let plan = |label: &str, statuses: &[P]| UiPlan {
        steps: statuses
            .iter()
            .enumerate()
            .map(|(i, status)| UiPlanStep {
                index: i,
                description: format!("{label}步骤 {}", i + 1),
                status: *status,
            })
            .collect(),
        state: Default::default(),
    };
    let mut s = busy_state();
    for (label, statuses) in [
        ("旧A", &[P::Done, P::Pending][..]),
        ("旧B", &[P::Pending, P::Pending, P::Pending][..]),
        ("最新C", &[P::Done, P::Pending][..]),
    ] {
        if label != "旧A" {
            reduce(
                &mut s,
                Action::Runtime(RuntimeEvent::AgentActivity {
                    label: "next".into(),
                    kind: None,
                }),
            );
        }
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::PlanUpdated {
                plan: plan(label, statuses),
                created: true,
                call_id: None,
            }),
        );
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::TurnIncomplete {
                reason: format!("{label}结束"),
            }),
        );
    }
    let screen = rendered(&mut s, 120, 50);
    assert!(screen.contains("○ 计划 1/2 · 最后记录 ↗"), "{screen}");
    assert!(screen.contains("○ 计划 0/3 · 最后记录 ↗"), "{screen}");
    assert!(!screen.contains("旧A步骤 1"), "{screen}");
    assert!(!screen.contains("旧B步骤 1"), "{screen}");
    assert!(!screen.contains("最新C步骤 1"), "{screen}");

    let click_row = |s: &mut AppState, needle: &str| {
        let screen = rendered(s, 120, 50);
        let row = screen
            .lines()
            .position(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("missing {needle:?} in:\n{screen}")) as u16;
        let (rect_x, _, _, _) = s.conv.rect.expect("conversation rect");
        reduce(
            s,
            Action::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: rect_x + 2,
                row,
                modifiers: KeyModifiers::empty(),
            }),
        );
    };

    click_row(&mut s, "计划 1/2 · 最后记录");
    assert_eq!(s.active_screen, Screen::Plan);
    let detail_a = rendered(&mut s, 120, 40);
    assert!(detail_a.contains("旧A步骤 1"), "{detail_a}");
    assert!(detail_a.contains("旧A步骤 2"), "{detail_a}");
    assert!(!detail_a.contains("旧B步骤 1"), "{detail_a}");
    assert!(!detail_a.contains("最新C步骤 1"), "{detail_a}");
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, Screen::Conversation);

    click_row(&mut s, "计划 0/3 · 最后记录");
    assert_eq!(s.active_screen, Screen::Plan);
    let detail_b = rendered(&mut s, 120, 40);
    for i in 1..=3 {
        assert!(detail_b.contains(&format!("旧B步骤 {i}")), "{detail_b}");
    }
    assert!(!detail_b.contains("旧A步骤 1"), "{detail_b}");
    assert!(!detail_b.contains("最新C步骤 1"), "{detail_b}");
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, Screen::Conversation);

    // The latest plan remains owned by the input-area entry, not duplicated
    // in the conversation.
    assert!(!rendered(&mut s, 120, 50).contains("最新C步骤 1"));
}

/// A wrapped historical-plan summary is clickable on every painted row, so a
/// narrow terminal cannot hide a plan's detail entry.
#[test]
fn a_wrapped_historical_plan_row_opens_its_detail_on_every_line() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use leveler_client_protocol::PlanStepStatus as P;
    let long = |label: &str, count: usize| UiPlan {
        steps: (0..count)
            .map(|i| UiPlanStep {
                index: i,
                description: format!(
                    "{label}步骤 {i} 很长很长的描述用于窄终端换行验证且不能截断丢失"
                ),
                status: P::Pending,
            })
            .collect(),
        state: Default::default(),
    };
    let mut s = busy_state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::PlanUpdated {
            plan: long("旧计划", 2),
            created: true,
            call_id: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnIncomplete {
            reason: "旧结束".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AgentActivity {
            label: "next".into(),
            kind: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::PlanUpdated {
            plan: long("新计划", 3),
            created: true,
            call_id: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnIncomplete {
            reason: "新结束".into(),
        }),
    );
    let screen = rendered(&mut s, 16, 50);
    let arrow_row = screen
        .lines()
        .position(|line| line.contains("↗"))
        .unwrap_or_else(|| panic!("historical row missing:\n{screen}")) as u16;
    let arrow_line = screen.lines().nth(arrow_row as usize).unwrap();
    assert!(
        !arrow_line.contains("计划"),
        "the narrow row must wrap for this test:\n{screen}"
    );
    let (rect_x, _, _, _) = s.conv.rect.expect("conversation rect");
    reduce(
        &mut s,
        Action::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rect_x + 1,
            row: arrow_row,
            modifiers: KeyModifiers::empty(),
        }),
    );
    assert_eq!(s.active_screen, Screen::Plan);
    let detail = rendered(&mut s, 120, 50);
    assert!(detail.contains("旧计划步骤 0"), "{detail}");
    assert!(!detail.contains("新计划步骤 0"), "{detail}");
}

/// A failed edit's one-line error summary is collapsible: Ctrl+O opens the
/// complete runtime refusal (including conflicting task identity and recovery
/// guidance) and a second Ctrl+O closes it again.
#[test]
fn a_failed_edit_error_detail_opens_with_ctrl_o_and_closes_again() {
    let mut s = busy_state();
    let preview = "action not permitted: [runtime_safety.write_reservation_conflict] \
background write reservation(s) host-1ebce58fb30c7c706e750f2960f46a45 (session \
a5933b4e-dd7c-4bef-9980-113568a62772) still overlap this call. Use get_task, wait_task, or \
kill_task with that exact task_id to inspect or stop it.";
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new("edit-busy"),
            name: "edit".into(),
            arguments: r#"{"path":"crates/meshvia-gateway/Cargo.toml","old":"a","new":"b"}"#.into(),
            parallel: false,
            model_step: Some(1),
            answer_effect: None,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id: ToolCallId::new("edit-busy"),
            ok: false,
            preview: preview.into(),
            duration_ms: 1,
            applied_diff: None,
        }),
    );
    s.transcript.push_note("sealed".into());

    let collapsed = rendered(&mut s, 120, 40);
    assert!(
        collapsed.contains("Ctrl+O"),
        "the clipped error names the expand affordance: {collapsed}"
    );
    assert!(
        !collapsed.contains("a5933b4e-dd7c-4bef-9980-113568a62772"),
        "the collapsed summary keeps one line: {collapsed}"
    );

    let ctrl_o = ctrl('o');
    reduce(&mut s, ctrl_o.clone());
    let expanded = rendered(&mut s, 120, 40);
    let flat: String = expanded.chars().filter(|ch| !ch.is_whitespace()).collect();
    assert!(
        flat.contains("host-1ebce58fb30c7c706e750f2960f46a45"),
        "the expanded error names the conflicting task: {expanded}"
    );
    assert!(
        flat.contains("a5933b4e-dd7c-4bef-9980-113568a62772"),
        "the expanded error names the owning session: {expanded}"
    );
    assert!(
        flat.contains("kill_task"),
        "the expanded error keeps the recovery tool: {expanded}"
    );

    reduce(&mut s, ctrl_o);
    let closed = rendered(&mut s, 120, 40);
    assert!(
        !closed.contains("a5933b4e-dd7c-4bef-9980-113568a62772"),
        "the second Ctrl+O returns to the compact summary: {closed}"
    );
}

/// D2 / D3: the same holds for the two "done, with a caveat" outcomes.
#[cfg(any())]
#[test]
fn unverified_and_checks_failed_turns_also_archive_the_last_record() {
    for event in [
        RuntimeEvent::TurnCompletedUnverified {
            reason: "无自动验证".into(),
        },
        RuntimeEvent::TurnCompletedChecksFailed {
            reason: "验证未通过".into(),
        },
    ] {
        let mut s = busy_state();
        stale_open_plan(&mut s);
        let declared = s.plan.clone();
        reduce(&mut s, Action::Runtime(event.clone()));
        assert!(s.plan.is_none(), "{event:?}");
        assert_eq!(historical_plans(&s), vec![declared.as_ref().unwrap()]);
    }
}

/// D1b: a finished task's plan is not carried into the next task — the
/// runtime seeds a plan only into a resumed unfinished task — so the next
/// turn does not start under the old plan.
#[test]
fn the_next_turn_does_not_run_under_a_finished_tasks_plan() {
    let mut s = busy_state();
    stale_open_plan(&mut s);
    answer(&mut s, "m-final", "做完了。");
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    assert!(s.plan.is_none());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AgentActivity {
            label: "next".into(),
            kind: None,
        }),
    );
    assert_eq!(s.status, RuntimeStatus::Busy);
    assert!(
        s.plan.is_none(),
        "the old task's plan is not the new turn's"
    );
}

/// D4b: a terminal event closes the old activity even when its outcome is
/// incomplete. A later runtime resume must explicitly restore a live plan.
#[test]
fn the_next_turn_does_not_resurrect_an_incomplete_turns_plan() {
    let mut s = busy_state();
    stale_open_plan(&mut s);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnIncomplete {
            reason: "预算用尽".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AgentActivity {
            label: "continue".into(),
            kind: None,
        }),
    );
    assert!(s.plan.is_none());
    assert_eq!(historical_plans(&s).len(), 1);
}

/// D4 / D5: every turn terminal archives its exact plan. Whether work may be
/// resumed later does not make the old turn active now.
#[test]
fn incomplete_and_cancelled_turns_archive_their_plan() {
    for event in [
        RuntimeEvent::TurnIncomplete {
            reason: "预算用尽".into(),
        },
        RuntimeEvent::TurnCancelled,
    ] {
        let mut s = busy_state();
        stale_open_plan(&mut s);
        reduce(&mut s, Action::Runtime(event.clone()));
        assert!(s.plan.is_none(), "{event:?} is terminal for this turn");
        assert_eq!(historical_plans(&s).len(), 1);
    }
}

/// D6: the terminal marker of a finished turn must not carry a stale plan
/// fraction. "任务已完成 · 计划 6/9" uses an old plan to argue against the
/// outcome the runtime just reported — two authorities, one line.
#[test]
fn a_completed_turn_marker_does_not_deny_itself_with_a_stale_plan() {
    let mut s = busy_state();
    stale_open_plan(&mut s);
    answer(&mut s, "m-final", "做完了。");
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    let text = format!("{:?}", s.transcript.items());
    let zh = leveler_tui::Locale::Zh.text();
    assert!(
        !text.contains(
            &zh.summary_plan
                .replacen("{}", "5", 1)
                .replacen("{}", "9", 1)
        ),
        "{text}"
    );
}

/// D7: an incomplete turn keeps the plan fraction — there it is true progress
/// information, not a contradiction.
#[test]
fn an_incomplete_turn_marker_keeps_real_plan_progress() {
    let mut s = busy_state();
    stale_open_plan(&mut s);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnIncomplete {
            reason: "预算用尽".into(),
        }),
    );
    let text = format!("{:?}", s.transcript.items());
    assert!(text.contains("计划 5/9"), "{text}");
}

/// D8: retiring the presentation must never fabricate plan state. Nothing
/// here may mark the four open steps Done — the runtime cannot prove they ran.
#[test]
fn retiring_the_plan_never_fabricates_completed_steps() {
    let mut s = busy_state();
    stale_open_plan(&mut s);
    answer(&mut s, "m-final", "做完了。");
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    let text = format!("{:?}", s.transcript.items());
    assert!(!text.contains("9/9"), "no invented completion: {text}");
    assert!(!text.contains("计划"), "no plan claim at all: {text}");
}

/// R004 F1 adjacent: a KNOWN slash command with a small multiline paste (below
/// the chip threshold) must still dispatch as that command with the full
/// multiline argument — not silently degrade to a chat message.
#[test]
fn slash_goal_with_small_multiline_paste_still_runs_a_goal() {
    let mut s = opened();
    typed(&mut s, "/goal ");
    reduce(
        &mut s,
        Action::Paste("修 README\n第二行要求\n第三行要求".into()),
    );
    assert!(
        !s.composer.text().contains("[Pasted:"),
        "precondition: below chip threshold: {}",
        s.composer.text()
    );
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Submit { command: ClientCommand::RunGoal { content, .. }, .. }]
                if content == "修 README\n第二行要求\n第三行要求"
        ),
        "multiline /goal must stay a goal: {effects:?}"
    );
}

/// The same contract one threshold higher: a LARGE paste is represented by
/// `[Pasted: N lines]`, so the command prefix exists only in the canonical
/// text. Detecting on the raw buffer alone turned this into a Chat message
/// whose first line was the literal `/goal ...` — the exact degradation the
/// small-paste test above guards against.
#[test]
fn slash_goal_with_large_paste_still_runs_a_goal() {
    let mut s = opened();
    let objective = format!(
        "/goal 重新设计报价模型\n{}",
        (1..=6)
            .map(|i| format!("第{i}行要求：保留全部约束"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    reduce(&mut s, Action::Paste(objective.clone()));
    assert!(
        s.composer.text().contains("[Pasted:"),
        "precondition: the whole command became a chip: {}",
        s.composer.text()
    );
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let submitted = match effects.as_slice() {
        [
            Effect::Submit {
                command: ClientCommand::RunGoal { content, .. },
                ..
            },
        ] => content,
        other => panic!("large pasted /goal must still be a goal: {other:?}"),
    };
    assert!(submitted.starts_with("重新设计报价模型"), "{submitted}");
    assert!(submitted.contains("第6行要求"), "{submitted}");
    assert!(!submitted.contains("/goal"), "{submitted}");
}

/// The unknown-command guard keeps its old scope: multiline text starting with
/// an unknown /token is an ordinary message, never swallowed.
#[test]
fn multiline_unknown_slash_prefix_stays_a_message() {
    let mut s = opened();
    typed(&mut s, "/usr/local/bin notes");
    reduce(&mut s, Action::Paste("\nline2\nline3".into()));
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Submit { command: ClientCommand::SubmitMessage { content, .. }, .. }] if content.contains("line3")
        ),
        "{effects:?}"
    );
}

// ── Long-goal P3: durable goal recaps ────────────────────────────────────

fn goal_recap(id: &str, ordinal: Option<u64>) -> leveler_client_protocol::UiGoalRecap {
    leveler_client_protocol::UiGoalRecap {
        checkpoint_id: id.to_string(),
        goal_id: "g1".to_string(),
        reason: "manual".to_string(),
        created_at: "2026-08-27T00:00:00Z".to_string(),
        transcript_ordinal: ordinal,
        display_summary: "架构审查已完成".to_string(),
        phase: Some("Beta Capability Closure".to_string()),
        next_action: Some("检查 API 边界".to_string()),
        plan_completed: Some(3),
        plan_total: Some(5),
        completed_milestones: vec!["ownership 清理".to_string()],
        completed_steps: Vec::new(),
        stop_outcome: None,
        stop_detail: None,
        findings_total: None,
        known_limitations: Vec::new(),
        unresolved_work: Vec::new(),
    }
}

#[test]
fn recap_slash_sends_the_recap_command() {
    let mut s = opened();
    s.composer.replace("/recap");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            &effects[..],
            [Effect::Send(ClientCommand::Recap { session_id })]
                if session_id.as_str() == "s1"
        ),
        "effects: {effects:?}"
    );
}

/// A GoalRecapCreated event lands in HISTORY as a GoalRecap item, and
/// at-least-once delivery of the same checkpoint never duplicates it.
#[test]
fn goal_recap_event_is_history_and_idempotent() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::GoalRecapCreated {
            recap: goal_recap("cp-1", Some(2)),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::GoalRecapCreated {
            recap: goal_recap("cp-1", Some(2)),
        }),
    );
    let recaps: Vec<_> = s
        .transcript
        .items()
        .iter()
        .filter(|i| matches!(i, TranscriptItem::GoalRecap(_)))
        .collect();
    assert_eq!(recaps.len(), 1, "one checkpoint = one history item");
    assert!(matches!(
        s.transcript.items().last(),
        Some(TranscriptItem::GoalRecap(block))
            if block.recap.checkpoint_id == "cp-1" && !block.expanded
    ));
}

/// A reopened session interleaves persisted recaps at the transcript
/// position their checkpoint represents (messages [0..ordinal) precede it).
#[test]
fn session_snapshot_interleaves_goal_recaps_by_ordinal() {
    let mut s = opened();
    let mut snap = snapshot();
    snap.messages = vec![
        UiMessage {
            id: MessageId::new("m0"),
            role: UiRole::User,
            text: "第一问".to_string(),
            ordinal: Some(0),
            kind: None,
            images: 0,
            image_refs: Vec::new(),
        },
        UiMessage {
            id: MessageId::new("m1"),
            role: UiRole::Assistant,
            text: "第一答".to_string(),
            ordinal: Some(1),
            kind: None,
            images: 0,
            image_refs: Vec::new(),
        },
        UiMessage {
            id: MessageId::new("m2"),
            role: UiRole::User,
            text: "第二问".to_string(),
            ordinal: Some(2),
            kind: None,
            images: 0,
            image_refs: Vec::new(),
        },
    ];
    snap.recaps = vec![goal_recap("cp-mid", Some(2))];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );

    let kinds: Vec<&'static str> = s
        .transcript
        .items()
        .iter()
        .map(|i| match i {
            TranscriptItem::User(_) => "user",
            TranscriptItem::Assistant(_) => "assistant",
            TranscriptItem::GoalRecap(_) => "recap",
            _ => "other",
        })
        .collect();
    assert_eq!(
        kinds,
        vec!["user", "assistant", "recap", "user"],
        "the recap sits after the messages it represents, before the delta"
    );
}

// --- Beta Product Closure, Phase B: the turn-end summary and the command
// --- heartbeat are user-facing prose and must come from the locale table.

fn opened_in(locale: leveler_tui::Locale) -> AppState {
    let mut s = AppState::new(
        Theme::no_color(),
        Boot {
            session_id: SessionId::new("s1"),
            user: "麻凡".to_string(),
            version: "0.1.0".to_string(),
            show_welcome: false,
            draft_path: None,
            history_path: None,
            context_window: 0,
            locale,
            untrusted_config: Vec::new(),
            model_notice: None,
            thinking: None,
        },
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(),
        }),
    );
    s
}

fn finished_turn_summary(locale: leveler_tui::Locale) -> String {
    let mut s = opened_in(locale);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::DiffUpdated {
            query_id: None,
            diff: leveler_client_protocol::UiDiff {
                files: vec![leveler_client_protocol::UiDiffFile {
                    path: "src/lib.rs".into(),
                    added: 4,
                    removed: 1,
                    patch: None,
                }],
            },
        }),
    );
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    let Some(TranscriptItem::TurnEnd(end)) = s
        .transcript
        .items()
        .iter()
        .rev()
        .find(|item| matches!(item, TranscriptItem::TurnEnd(_)))
    else {
        panic!("expected turn end");
    };
    end.summary.clone().unwrap_or_default()
}

fn has_han(s: &str) -> bool {
    s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

#[test]
fn the_turn_end_summary_speaks_one_language_in_each_locale() {
    let zh = finished_turn_summary(leveler_tui::Locale::Zh);
    let en = finished_turn_summary(leveler_tui::Locale::En);
    assert!(has_han(&zh), "the zh summary must be Chinese: {zh}");
    assert!(
        !zh.contains("files") && !zh.contains("verify"),
        "the zh summary must not carry English words: {zh}"
    );
    assert!(!has_han(&en), "the en summary must not carry Chinese: {en}");
}

#[test]
fn one_changed_file_is_not_reported_in_the_plural() {
    let en = finished_turn_summary(leveler_tui::Locale::En);
    assert!(!en.contains("1 files"), "one file is not \"1 files\": {en}");
}

#[test]
fn the_running_command_heartbeat_follows_the_locale() {
    let mut s = opened_in(leveler_tui::Locale::En);
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::CommandProgress {
            label: "cargo test".into(),
            elapsed_ms: 137_000,
        }),
    );
    let activity = s.activity.clone().unwrap_or_default();
    assert_eq!(
        activity,
        s.t().command_activity_running,
        "the phase is the session's own words"
    );
    assert!(
        !has_han(&activity),
        "an English session must not be told 运行: {activity}"
    );
}

// ---- Assistant prose presentation, driven by real event order ----

/// Every visual row the assistant block at `index` currently occupies, as
/// plain text.
fn assistant_rows(s: &AppState, index: usize, width: usize) -> Vec<String> {
    let block = match &s.transcript.items()[index] {
        TranscriptItem::Assistant(b) => b,
        other => panic!("item {index} is not an assistant block: {other:?}"),
    };
    leveler_tui::render::assistant_render(block, &s.theme, width)
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        })
        .collect()
}

fn assistant_indexes(s: &AppState) -> Vec<usize> {
    s.transcript
        .items()
        .iter()
        .enumerate()
        .filter_map(|(i, item)| matches!(item, TranscriptItem::Assistant(_)).then_some(i))
        .collect()
}

fn stream(s: &mut AppState, id: &str, chunks: &[&str], complete: bool) {
    let message_id = MessageId::new(id);
    reduce(
        s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: message_id.clone(),
        }),
    );
    for chunk in chunks {
        reduce(
            s,
            Action::Runtime(RuntimeEvent::AssistantTextDelta {
                message_id: message_id.clone(),
                delta: (*chunk).to_string(),
            }),
        );
    }
    if complete {
        reduce(
            s,
            Action::Runtime(RuntimeEvent::AssistantMessageCompleted { message_id }),
        );
    }
}

fn tool(s: &mut AppState, id: &str) {
    reduce(
        s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new(id),
            name: "read".into(),
            arguments: r#"{"path":"a.rs"}"#.into(),
            parallel: false,
            model_step: None,
            answer_effect: None,
        }),
    );
    reduce(
        s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id: ToolCallId::new(id),
            ok: true,
            preview: "ok".into(),
            duration_ms: 900,
            applied_diff: None,
        }),
    );
}

const LONG_PROSE: &[&str] = &[
    "关键判断：用户说的优化是视觉层面的\n\n",
    "方案：把状态色收敛到现有 semantic token\n\n",
    "其实更稳妥：先查同域页面有没有现成实现\n\n",
    "先查一下 PaymentRecords 的当前写法\n\n",
    "再决定 scope",
];

fn shows_all_of_long_prose(rows: &[String]) -> bool {
    rows.iter().any(|row| row.contains("关键判断"))
        && rows.iter().any(|row| row.contains("再决定 scope"))
        && !rows
            .iter()
            .any(|row| row.contains('▸') || row.contains('▾'))
}

/// Streaming prose grows in place, and the tool call that classifies it as
/// progress does not hide any of it.
#[test]
fn streaming_prose_stays_whole_and_the_tool_call_does_not_fold_it() {
    let mut s = state();
    stream(&mut s, "m1", LONG_PROSE, false);
    let at = assistant_indexes(&s)[0];
    let live = assistant_rows(&s, at, 60);
    assert!(shows_all_of_long_prose(&live), "{live:?}");

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageCompleted {
            message_id: MessageId::new("m1"),
        }),
    );
    tool(&mut s, "t1");
    let progress = assistant_rows(&s, at, 60);
    assert!(shows_all_of_long_prose(&progress), "{progress:?}");
}

/// The whole-turn shape: prose / tools / prose / tools / answer. Every message
/// the agent wrote to the user is on screen in full — the dogfood regression
/// was interim explanations hidden behind `▸ 展开过程说明 · N 行`.
#[test]
fn a_long_turn_shows_every_message_in_full() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserMessageAdded {
            message: UiMessage {
                id: MessageId::new("u1"),
                role: UiRole::User,
                text: "优化一下 PaymentRecords".into(),
                ordinal: None,
                kind: None,
                images: 0,
                image_refs: Vec::new(),
            },
        }),
    );
    stream(&mut s, "m1", LONG_PROSE, true);
    tool(&mut s, "t1");
    stream(&mut s, "m2", LONG_PROSE, true);
    tool(&mut s, "t2");
    stream(
        &mut s,
        "m3",
        &[
            "PaymentRecords 已统一到现有 semantic token。\n\n",
            "- 状态色跟随明暗主题\n",
            "- 搜索支持当前字段过滤\n\n",
            "pnpm lint / pnpm build 通过。",
        ],
        true,
    );
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));

    let blocks = assistant_indexes(&s);
    assert_eq!(blocks.len(), 3);
    for at in &blocks[..2] {
        let rows = assistant_rows(&s, *at, 80);
        assert!(shows_all_of_long_prose(&rows), "{rows:?}");
    }
    let answer = assistant_rows(&s, blocks[2], 80);
    assert!(
        answer.iter().any(|row| row.contains("pnpm lint")),
        "{answer:?}"
    );
}

/// A reconnect replays messages with no tool ordering at all; restored
/// interim prose and answers both render whole.
#[test]
fn a_replayed_session_shows_every_message_in_full() {
    let mut s = state();
    let mut snap = snapshot();
    let answer = "改完了。\n\n状态色统一。\n\n搜索已修复。\n\npnpm lint 通过。";
    snap.messages = vec![
        UiMessage {
            id: MessageId::new("u1"),
            role: UiRole::User,
            text: "优化一下".into(),
            ordinal: Some(1),
            kind: None,
            images: 0,
            image_refs: Vec::new(),
        },
        UiMessage {
            id: MessageId::new("m1"),
            role: UiRole::Assistant,
            text: LONG_PROSE.concat(),
            ordinal: Some(2),
            kind: None,
            images: 0,
            image_refs: Vec::new(),
        },
        UiMessage {
            id: MessageId::new("m2"),
            role: UiRole::Assistant,
            text: answer.into(),
            ordinal: Some(3),
            kind: None,
            images: 0,
            image_refs: Vec::new(),
        },
    ];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );
    let blocks = assistant_indexes(&s);
    assert_eq!(blocks.len(), 2);
    let interim = assistant_rows(&s, blocks[0], 80);
    assert!(shows_all_of_long_prose(&interim), "{interim:?}");
    let restored = assistant_rows(&s, blocks[1], 80);
    assert!(
        restored.iter().any(|row| row.contains("pnpm lint")),
        "{restored:?}"
    );
}

/// Reasoning is its own conversation content, never assistant prose: it gets
/// one Thought block and the turn still has exactly one assistant block.
///
/// THOUGHT-FOLD-2/-4: the body is visible while the segment streams and folds
/// away the moment the turn ends without a clean reasoning boundary; expanding
/// the Thought brings the whole body back.
#[test]
fn reasoning_renders_as_a_thought_not_assistant_prose() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReasoningDelta {
            delta: "The user wants me to look at PaymentRecords first".into(),
        }),
    );
    let live = thought_rows(&s);
    assert!(
        live.iter().any(|row| row.contains("wants me")),
        "the live Thought shows its body: {live:?}"
    );
    stream(&mut s, "m1", LONG_PROSE, true);
    reduce(&mut s, Action::Runtime(RuntimeEvent::TurnCompleted));
    let folded = thought_rows(&s);
    assert!(
        !folded.iter().any(|row| row.contains("wants me")),
        "a finished Thought folds its body away: {folded:?}"
    );
    assert!(
        folded
            .first()
            .is_some_and(|row| row.starts_with('\u{25c6}') && row.contains("\u{601d}\u{8003}")),
        "the Thought header survives folded: {folded:?}"
    );
    assert_eq!(assistant_indexes(&s).len(), 1, "one assistant block only");
    assert_eq!(
        s.transcript
            .items()
            .iter()
            .filter(|i| matches!(i, TranscriptItem::Thought(_)))
            .count(),
        1,
        "one Thought block"
    );
    // The body is folded, never destroyed: expanding restores it.
    let thought = s
        .transcript
        .items()
        .iter()
        .position(|i| matches!(i, TranscriptItem::Thought(_)))
        .expect("a Thought");
    s.transcript
        .set_item_display(thought, leveler_tui::fold::DisplayMode::Expanded);
    let opened = thought_rows(&s);
    assert!(
        opened.iter().any(|row| row.contains("wants me")),
        "expanding restores the reasoning body: {opened:?}"
    );
}

/// The rendered rows of the transcript's single Thought item.
fn thought_rows(s: &AppState) -> Vec<String> {
    let item = s
        .transcript
        .items()
        .iter()
        .find(|i| matches!(i, TranscriptItem::Thought(_)))
        .expect("a Thought");
    leveler_tui::render::item_render(item, &s.theme, 100, false, s.t())
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        })
        .collect()
}

fn snapshot_child(
    id: &str,
    state: leveler_client_protocol::UiChildState,
    stop: Option<leveler_client_protocol::ChildStop>,
) -> leveler_client_protocol::UiChildAgent {
    leveler_client_protocol::UiChildAgent {
        id: id.into(),
        nickname: format!("nick-{id}"),
        role: "explorer".into(),
        profile_id: None,
        read_only: true,
        title: None,
        purpose: format!("purpose of {id}"),
        agent: None,
        state,
        ok: false,
        background: true,
        scope: Vec::new(),
        resumes: 0,
        outcome: None,
        stop,
        limit: None,
        summary: None,
        input_tokens: 0,
        output_tokens: 0,
        cost_usd_micros: None,
    }
}

/// U5: a reopened or reconnected session shows its children from the
/// snapshot — the runtime's record — not from live events it never saw.
#[test]
fn a_session_snapshot_restores_its_children_with_their_recorded_state() {
    use leveler_client_protocol::{ChildStop, UiChildState};
    use leveler_tui::multi_agent::ChildStatus;
    let mut s = state();
    let mut snap = snapshot();
    snap.children = vec![
        snapshot_child("c1", UiChildState::Settled, Some(ChildStop::Budget)),
        snapshot_child("c2", UiChildState::Interrupted, None),
        snapshot_child("c3", UiChildState::Running, None),
    ];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );
    let statuses: Vec<_> = s
        .team
        .children
        .iter()
        .map(|c| (c.id.as_str(), c.status, c.stop))
        .collect();
    // Settled history (c1) is the transcript's, not the live team's.
    assert_eq!(
        statuses,
        vec![
            ("c2", ChildStatus::Interrupted, None),
            ("c3", ChildStatus::Waiting, None),
        ]
    );
    assert_eq!(s.team.children[0].purpose, "purpose of c2");
}

/// U3: a runtime notice in history is not a user turn.
#[test]
fn a_runtime_notice_in_history_is_not_rendered_as_user_input() {
    let mut s = state();
    let mut snap = snapshot();
    snap.messages = vec![leveler_client_protocol::UiMessage {
        id: leveler_client_protocol::MessageId::new("m1"),
        role: leveler_client_protocol::UiRole::User,
        text: "## Background sub-agent settled\nEuclid finished.".into(),
        ordinal: Some(0),
        kind: Some(leveler_client_protocol::UiMessageKind::RuntimeNotice),
        images: 0,
        image_refs: Vec::new(),
    }];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );
    let items = s.transcript.items();
    assert!(
        !items
            .iter()
            .any(|item| matches!(item, leveler_tui::transcript::TranscriptItem::User(_))),
        "{items:?}"
    );
    assert!(items.iter().any(|item| matches!(
        item,
        leveler_tui::transcript::TranscriptItem::Note(text) if text.contains("Euclid finished")
    )));
}

fn child_detail_state(status: leveler_tui::multi_agent::ChildStatus) -> AppState {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(),
        }),
    );
    s.team
        .children
        .push(leveler_tui::multi_agent::ChildAgentView {
            id: "c1".into(),
            nickname: "Euclid".into(),
            role: "explorer".into(),
            profile_id: None,
            agent_name: None,
            read_only: true,
            title: None,
            purpose: "look".into(),
            status,
            contribution: leveler_tui::multi_agent::Contribution::Pending,
            recent_step: None,
            input_tokens: 0,
            output_tokens: 0,
            stop: None,
            limit: None,
            started_elapsed_secs: 0,
            settled_elapsed_secs: None,
            detail: None,
            activity: Vec::new(),
        });
    s.activity_open = Some(leveler_tui::activity::ActivityId::Child("c1".into()));
    s.active_screen = Screen::Activity;
    s
}

/// A child's detail opened from the Team page returns to the Team page —
/// the same rule the issue page's task detail follows.
#[test]
fn a_child_detail_returns_to_the_team_page() {
    let mut s = child_detail_state(leveler_tui::multi_agent::ChildStatus::Running);
    s.active_screen = Screen::Team;
    s.team_selected = Some("c1".into());
    reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.active_screen, Screen::Activity);
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(
        s.active_screen,
        Screen::Team,
        "the child detail returns to the Team page that opened it"
    );
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, Screen::Conversation);
}

/// In a running child's detail, `x` stops exactly that child; Esc only
/// leaves. Back and stop are different actions, as on a running command row.
#[test]
fn x_in_a_running_child_detail_cancels_that_child_only() {
    let mut s = child_detail_state(leveler_tui::multi_agent::ChildStatus::Running);
    let effects = reduce(&mut s, raw_char('x'));
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::Send(leveler_client_protocol::ClientCommand::CancelChild { child_id, .. })
                if child_id == "c1"
        )),
        "{effects:?}"
    );
    let mut settled = child_detail_state(leveler_tui::multi_agent::ChildStatus::Completed);
    // Wide glyphs occupy two cells; compare without the padding spaces.
    let running_frame = render_screen_text(&mut s).replace(' ', "");
    assert!(running_frame.contains("x停止"), "{running_frame}");
    assert!(
        !render_screen_text(&mut settled)
            .replace(' ', "")
            .contains("x停止")
    );
    assert!(
        reduce(&mut settled, raw_char('x')).is_empty(),
        "a settled child has nothing to stop"
    );
}

fn render_screen_text(s: &mut AppState) -> String {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    terminal
        .draw(|f| leveler_tui::render::render(f, s))
        .unwrap();
    let buffer = terminal.backend().buffer().clone();
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol().to_string())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// ── Agent Extensibility: /agents and a child's agent identity ─────────────

fn agent_entry(
    name: &str,
    source: leveler_client_protocol::UiAgentSource,
) -> leveler_client_protocol::UiAgentEntry {
    leveler_client_protocol::UiAgentEntry {
        name: name.into(),
        source,
        location: Some(format!("/repo/.leveler/agents/{name}")),
        status: leveler_client_protocol::UiAgentStatus::Available,
        reason: None,
        description: Some(format!("The {name} agent.")),
        capability: Some(leveler_client_protocol::UiAgentCapability::ReadOnly),
        structural: false,
        harness_only: false,
        model: None,
        reasoning_effort: None,
        skills: Vec::new(),
        tools: None,
        write_roots: Vec::new(),
        max_rounds: None,
        max_duration_secs: None,
        fingerprint: Some("sha256:0123456789abcdef".into()),
        shadowed: Vec::new(),
    }
}

#[test]
fn workspace_tabs_keep_a_running_turn_and_do_not_start_a_review() {
    use leveler_client_protocol::RuntimeStatus;
    let mut s = opened();
    s.status = RuntimeStatus::Busy;
    s.composer.replace("unsent draft");
    // Opening the page is not a submit: the unsent draft stays in the composer.
    leveler_tui::skills::open(&mut s, "");
    assert_eq!(s.active_screen, leveler_tui::screen::Screen::Skills);
    assert_eq!(s.composer.text(), "unsent draft");
    assert_eq!(s.status, RuntimeStatus::Busy);

    let _ = rendered(&mut s, 120, 36);
    let agents = s
        .workspace_hits
        .tabs
        .iter()
        .find(|(_, screen)| *screen == leveler_tui::screen::Screen::Agents)
        .expect("the extensions popup publishes an Agents tab")
        .0;
    reduce(
        &mut s,
        Action::Mouse(crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: agents.x,
            row: agents.y,
            modifiers: crossterm::event::KeyModifiers::empty(),
        }),
    );
    assert_eq!(s.active_screen, leveler_tui::screen::Screen::Agents);
    reduce(&mut s, key(KeyCode::BackTab));
    assert_eq!(
        s.active_screen,
        leveler_tui::screen::Screen::Agents,
        "Shift+Tab stays the permission cycle"
    );

    reduce(&mut s, key(KeyCode::Tab));
    assert_eq!(s.active_screen, leveler_tui::screen::Screen::Skills);
    reduce(&mut s, key(KeyCode::Tab));
    assert_eq!(
        s.active_screen,
        leveler_tui::screen::Screen::Mcp,
        "Tab on Skills moves to the next extensions tab"
    );
    assert_eq!(s.composer.text(), "unsent draft");
    assert_eq!(s.status, RuntimeStatus::Busy);

    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, leveler_tui::screen::Screen::Conversation);
    assert_eq!(s.composer.text(), "unsent draft");
    assert_eq!(s.status, RuntimeStatus::Busy);

    s.active_screen = leveler_tui::screen::Screen::Diff;
    s.diff_pending = true;
    let effects = reduce(&mut s, key(KeyCode::Tab));
    assert_eq!(s.active_screen, leveler_tui::screen::Screen::Review);
    assert!(
        effects.is_empty(),
        "opening Review must not query: {effects:?}"
    );
    assert!(!s.live_review);
    let frame = rendered(&mut s, 120, 36);
    assert!(
        frame.contains("还没有审查报告"),
        "the review tab shows the empty state:\n{frame}"
    );
    assert!(frame.contains("差异") && frame.contains("审查"), "{frame}");
}

#[test]
fn slash_agents_lists_and_slash_agents_name_inspects() {
    let mut s = opened();
    typed(&mut s, "/agents");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::Send(ClientCommand::ListAgents { .. }))),
        "effects={effects:?}"
    );
    let mut s = opened();
    typed(&mut s, "/agents security-reviewer");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        effects.iter().any(|e| matches!(
            e,
            Effect::Send(ClientCommand::GetAgent { name, .. }) if name == "security-reviewer"
        )),
        "effects={effects:?}"
    );
    assert_eq!(s.active_screen, leveler_tui::screen::Screen::Agents);
}

#[test]
fn an_unowned_agent_query_does_not_leak_into_the_tui() {
    let mut s = opened();
    typed(&mut s, "/agents");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let owned = effects.iter().find_map(|effect| match effect {
        Effect::Send(ClientCommand::ListAgents { query_id, .. }) => query_id.clone(),
        _ => None,
    });
    assert!(owned.is_some(), "the TUI must own its query: {effects:?}");

    let notes_before = s
        .transcript
        .items()
        .iter()
        .filter(|item| matches!(item, TranscriptItem::Note(_)))
        .count();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AgentsLoaded {
            query_id: Some(leveler_client_protocol::CommandId::new("web-query")),
            agents: vec![agent_entry(
                "foreign",
                leveler_client_protocol::UiAgentSource::Project,
            )],
            problems: Vec::new(),
        }),
    );
    let notes_after = s
        .transcript
        .items()
        .iter()
        .filter(|item| matches!(item, TranscriptItem::Note(_)))
        .count();
    assert_eq!(
        notes_after, notes_before,
        "a foreign query must stay silent"
    );

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AgentsLoaded {
            query_id: owned,
            agents: vec![agent_entry(
                "owned",
                leveler_client_protocol::UiAgentSource::Project,
            )],
            problems: Vec::new(),
        }),
    );
    assert!(
        s.agents_page
            .entries
            .iter()
            .any(|entry| entry.name == "owned"),
        "the page keeps the answer this client asked for"
    );
    assert!(
        !s.agents_page
            .entries
            .iter()
            .any(|entry| entry.name == "foreign"),
        "a foreign query must not fill the page"
    );
    let notes_owned = s
        .transcript
        .items()
        .iter()
        .filter(|item| matches!(item, TranscriptItem::Note(_)))
        .count();
    assert_eq!(
        notes_owned, notes_before,
        "the page is not a transcript note"
    );
}

#[test]
fn an_unowned_unfinished_goals_query_does_not_replace_tui_state() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UnfinishedGoalsLoaded {
            query_id: Some(leveler_client_protocol::CommandId::new("web-query")),
            goals: vec![leveler_client_protocol::UiUnfinishedGoal {
                goal_id: "g1".into(),
                objective: "foreign".into(),
                session_id: "s1".into(),
                opened_at: "2026-09-29T00:00:00Z".into(),
                windows_run: 1,
                ours: true,
                driving: false,
            }],
        }),
    );
    assert!(s.unfinished_goals.is_empty());
}

#[test]
fn slash_skills_opens_the_local_registry_page_without_a_round_trip() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join(".leveler/skills/deploy");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: deploy\ndescription: Ship safely.\n---\n\nBODY_MARKER\n",
    )
    .unwrap();
    approve_project(tmp.path());
    let mut s = opened();
    s.repository = Some(tmp.path().display().to_string());

    typed(&mut s, "/skills");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "the registry is local: {effects:?}");
    assert_eq!(s.active_screen, leveler_tui::screen::Screen::Skills);
    let deploy = s
        .skills_page
        .rows
        .iter()
        .find(|row| row.name == "deploy")
        .expect("the page lists the project skill");
    assert_eq!(deploy.section, leveler_tui::skills::SkillSection::Available);
    assert_eq!(deploy.advertised, "deploy");
    assert_eq!(deploy.scope, Some(leveler_skills::SkillScope::Project));
    assert!(
        s.skills_page
            .rows
            .iter()
            .all(|row| row.description.as_deref() != Some("BODY_MARKER")),
        "the page is metadata-only"
    );

    // Esc returns to the conversation; `/skills <query>` opens the page with
    // the search applied.
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, leveler_tui::screen::Screen::Conversation);
    typed(&mut s, "/skills deploy");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(s.active_screen, leveler_tui::screen::Screen::Skills);
    assert_eq!(s.skills_page.query, "deploy");
}

/// A click selects the row under the pointer. Search and filters compress the
/// list, so the row a person sees is not at its unfiltered position; the page
/// must publish the visible row's own identity instead of its list index.
#[test]
fn clicking_a_filtered_skill_row_selects_the_row_under_the_pointer() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    for name in ["build", "deploy", "deploy-notes", "lint"] {
        write_slash_skill_fixture(project.path(), name, "", "BODY");
    }
    approve_into(home.path(), project.path());

    let mut s = opened();
    s.repository = Some(project.path().display().to_string());
    s.skills_page.home_override = Some(home.path().to_path_buf());
    typed(&mut s, "/skills");
    reduce(&mut s, key(KeyCode::Enter));

    // Only the two deploy rows match; the clicked one sits at list offset 2
    // but at visible position 1.
    reduce(&mut s, key(KeyCode::Char('s')));
    typed(&mut s, "deploy");
    reduce(&mut s, key(KeyCode::Enter));
    let visible: Vec<_> = {
        let page = &s.skills_page;
        let needle = page.query.trim().to_lowercase();
        page.rows
            .iter()
            .filter(|row| row.name.to_lowercase().contains(&needle))
            .map(|row| row.name.clone())
            .collect()
    };
    assert_eq!(
        visible,
        ["deploy", "deploy-notes"],
        "the search view is the fixture"
    );
    assert_eq!(
        s.skills_page
            .rows
            .iter()
            .position(|row| row.name == "deploy-notes"),
        Some(2),
        "the row's list offset differs from its visible position"
    );

    let text = rendered(&mut s, 100, 30);
    let row = text
        .lines()
        .position(|line| line.contains("/deploy-notes"))
        .expect("the filtered row is painted") as u16;
    let (column, row) = s
        .screen_rows
        .iter()
        .find(|(rect, _)| rect.y == row)
        .map(|(rect, _)| (rect.x.saturating_add(2), rect.y))
        .unwrap_or_else(|| panic!("the painted row publishes no hit:\n{text}"));
    let effects = reduce(
        &mut s,
        Action::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::empty(),
        }),
    );
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(
        visible.get(s.skills_page.selected).map(String::as_str),
        Some("deploy-notes"),
        "the click landed on a different visible row (selected {})",
        s.skills_page.selected
    );
}

/// The wheel is the list's selection movement and, once the detail is open,
/// its own document scroll — the same split every secondary page uses.
#[test]
fn the_wheel_moves_the_skill_list_and_scrolls_the_open_detail() {
    use crossterm::event::{KeyModifiers, MouseEvent, MouseEventKind};

    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    for name in ["alpha", "beta"] {
        write_slash_skill_fixture(project.path(), name, "", "BODY");
    }
    approve_into(home.path(), project.path());

    let mut s = opened();
    s.repository = Some(project.path().display().to_string());
    s.skills_page.home_override = Some(home.path().to_path_buf());
    typed(&mut s, "/skills");
    reduce(&mut s, key(KeyCode::Enter));

    let wheel = |kind| {
        Action::Mouse(MouseEvent {
            kind,
            column: 10,
            row: 10,
            modifiers: KeyModifiers::empty(),
        })
    };
    reduce(&mut s, wheel(MouseEventKind::ScrollDown));
    reduce(&mut s, wheel(MouseEventKind::ScrollDown));
    assert_eq!(s.skills_page.selected, 2, "one notch is one row");
    assert_eq!(
        s.skills_page
            .rows
            .iter()
            .filter(|row| row.name == "beta")
            .map(|row| row.name.as_str())
            .next(),
        Some("beta")
    );
    assert_eq!(s.screen_scroll, 0, "a list notch is not a document scroll");

    reduce(&mut s, key(KeyCode::Enter));
    assert!(s.skills_page.detail_open);
    reduce(&mut s, wheel(MouseEventKind::ScrollDown));
    reduce(&mut s, wheel(MouseEventKind::ScrollDown));
    assert_eq!(s.screen_scroll, 6, "a detail notch scrolls three lines");
    reduce(&mut s, wheel(MouseEventKind::ScrollUp));
    assert_eq!(s.screen_scroll, 3);
}

fn approve_into(home: &Path, root: &Path) {
    use leveler_definition_trust::{ApprovalSurface, approve, discover_project};
    let requests: Vec<_> = discover_project(root)
        .iter()
        .filter_map(|candidate| candidate.approval_request().ok())
        .collect();
    if !requests.is_empty() {
        approve(home, root, &requests, ApprovalSurface::Cli).expect("approve fixture");
    }
}

/// Space on the page is a real durable toggle: the file is written, the page
/// re-reads it, and the client-side catalog cache is invalidated so the `$`
/// popup cannot keep offering a name the registry now refuses.
#[test]
fn toggling_a_skill_on_the_page_writes_preferences_and_reloads_the_registry() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let dir = project.path().join(".leveler/skills/deploy");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: deploy\ndescription: Ship safely.\n---\n\nBODY\n",
    )
    .unwrap();
    approve_into(home.path(), project.path());

    let mut s = opened();
    s.repository = Some(project.path().display().to_string());
    s.skills_page.home_override = Some(home.path().to_path_buf());

    typed(&mut s, "/skills");
    reduce(&mut s, key(KeyCode::Enter));
    let deploy = s
        .skills_page
        .rows
        .iter()
        .position(|row| row.name == "deploy")
        .expect("deploy row");
    s.skills_page.selected = deploy;
    reduce(&mut s, key(KeyCode::Char(' ')));

    let file = home.path().join("state/skills.toml");
    let text = std::fs::read_to_string(&file).expect("preferences written");
    assert!(
        text.contains(&leveler_skills::project_key(project.path())),
        "{text}"
    );
    assert!(text.contains("deploy"), "{text}");
    let deploy = s
        .skills_page
        .rows
        .iter()
        .find(|row| row.name == "deploy")
        .expect("deploy row after refresh");
    assert_eq!(
        deploy.section,
        leveler_tui::skills::SkillSection::Disabled,
        "the page must re-read the registry after the write"
    );
    assert!(
        s.skill_catalog_root.is_none(),
        "the $ catalog cache is stale"
    );
    assert!(s.skills_page.notice.is_some());

    s.skills_page.selected = s
        .skills_page
        .rows
        .iter()
        .position(|row| row.name == "deploy")
        .unwrap();
    reduce(&mut s, key(KeyCode::Char(' ')));
    let deploy = s
        .skills_page
        .rows
        .iter()
        .find(|row| row.name == "deploy")
        .expect("deploy row after re-enable");
    assert_eq!(deploy.section, leveler_tui::skills::SkillSection::Available);
}

/// A running turn keeps the procedure it already received; the page refuses
/// the change instead of showing a state that is not in effect.
#[test]
fn toggling_a_skill_while_busy_is_refused_and_writes_nothing() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let dir = project.path().join(".leveler/skills/deploy");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: deploy\ndescription: Ship safely.\n---\n\nBODY\n",
    )
    .unwrap();
    approve_into(home.path(), project.path());

    let mut s = opened();
    s.repository = Some(project.path().display().to_string());
    s.skills_page.home_override = Some(home.path().to_path_buf());
    typed(&mut s, "/skills");
    reduce(&mut s, key(KeyCode::Enter));
    s.status = RuntimeStatus::Busy;

    reduce(&mut s, key(KeyCode::Char(' ')));
    assert!(
        !home.path().join("state/skills.toml").exists(),
        "a busy turn must not change the durable preference"
    );
    assert_eq!(
        s.skills_page
            .rows
            .iter()
            .find(|row| row.name == "deploy")
            .unwrap()
            .section,
        leveler_tui::skills::SkillSection::Available
    );
    assert!(s.skills_page.notice.is_some());
}

/// The page has a dedicated section for every state it can explain. A
/// package the trust store refuses is not also a scan problem, and a real
/// scan problem keeps the reason the reader opened the page to find.
#[test]
fn an_untrusted_skill_is_listed_once_and_a_scan_problem_keeps_its_reason() {
    use leveler_tui::skills::SkillSection;

    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write_slash_skill_fixture(project.path(), "pending", "", "BODY_MARKER");
    // A directory the registry refuses to read as a Skill at all.
    let unusable = project.path().join(".leveler/skills/bad name");
    std::fs::create_dir_all(&unusable).unwrap();
    std::fs::write(
        unusable.join("SKILL.md"),
        "---\nname: bad\ndescription: x\n---\n\nBODY\n",
    )
    .unwrap();

    let mut s = opened();
    s.repository = Some(project.path().display().to_string());
    s.skills_page.home_override = Some(home.path().to_path_buf());
    typed(&mut s, "/skills");
    reduce(&mut s, key(KeyCode::Enter));

    let pending: Vec<_> = s
        .skills_page
        .rows
        .iter()
        .filter(|row| row.name == "pending")
        .collect();
    assert_eq!(pending.len(), 1, "untrusted listed twice: {pending:#?}");
    assert_eq!(pending[0].section, SkillSection::Untrusted);

    let problems: Vec<_> = s
        .skills_page
        .rows
        .iter()
        .filter(|row| row.section == SkillSection::Problem)
        .collect();
    assert!(
        problems.iter().all(|row| !row.name.ends_with("pending")),
        "the untrusted section already explains /pending: {problems:#?}"
    );
    let unusable = problems
        .iter()
        .find(|row| row.name.ends_with("bad name"))
        .expect("the unusable directory is a scan problem");
    assert!(
        unusable
            .detail
            .as_deref()
            .is_some_and(|reason| reason.contains("whitespace")),
        "the scan problem keeps its reason: {unusable:#?}"
    );
}

/// Sections are state groups, not a by-product of registry order. A disabled
/// project skill sits between two available sources there, which used to draw
/// the "可用" header twice around "已禁用".
#[test]
fn skill_sections_stay_contiguous_when_a_project_skill_is_disabled() {
    use leveler_tui::skills::SkillSection;

    fn rank(section: SkillSection) -> u8 {
        match section {
            SkillSection::Available => 0,
            SkillSection::Disabled => 1,
            SkillSection::Untrusted => 2,
            SkillSection::Invalid => 3,
            SkillSection::Problem => 4,
        }
    }

    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write_slash_skill_fixture(project.path(), "deploy", "", "DEPLOY_BODY");
    write_slash_skill_fixture(project.path(), "release-notes", "", "NOTES_BODY");
    approve_into(home.path(), project.path());

    let mut s = opened();
    s.repository = Some(project.path().display().to_string());
    s.skills_page.home_override = Some(home.path().to_path_buf());
    typed(&mut s, "/skills");
    reduce(&mut s, key(KeyCode::Enter));

    let release = s
        .skills_page
        .rows
        .iter()
        .position(|row| row.name == "release-notes")
        .expect("the fixture skill is listed");
    s.skills_page.selected = release;
    reduce(&mut s, key(KeyCode::Char(' ')));
    let release = s
        .skills_page
        .rows
        .iter()
        .position(|row| row.name == "release-notes")
        .expect("the toggled skill is still listed");
    assert_eq!(
        s.skills_page.rows[release].section,
        SkillSection::Disabled,
        "the page is the state authority after the toggle"
    );

    let sections: Vec<_> = s.skills_page.rows.iter().map(|row| row.section).collect();
    let ranks: Vec<_> = sections.iter().copied().map(rank).collect();
    assert!(
        ranks.windows(2).all(|pair| pair[0] <= pair[1]),
        "a section header would repeat: {sections:?}"
    );
}

#[test]
fn the_agents_listing_names_source_class_and_what_is_wrong() {
    use leveler_client_protocol::{UiAgentSource, UiAgentStatus};
    let mut s = opened();
    let query_id = leveler_client_protocol::CommandId::new("agents-list");
    s.agents_list_query = Some(query_id.clone());
    let mut invalid = agent_entry("broken", UiAgentSource::Project);
    invalid.status = UiAgentStatus::Invalid;
    invalid.reason = Some("agent.yaml: unknown field `wirte`".into());
    invalid.description = None;
    invalid.capability = None;
    let mut unavailable = agent_entry("far-model", UiAgentSource::User);
    unavailable.status = UiAgentStatus::Unavailable;
    unavailable.reason = Some("model nowhere/big: not configured".into());
    let mut shadowing = agent_entry("code-reviewer", UiAgentSource::Project);
    shadowing.shadowed = vec![leveler_client_protocol::UiShadowedAgent {
        source: UiAgentSource::Builtin,
        location: None,
    }];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AgentsLoaded {
            query_id: Some(query_id),
            agents: vec![
                invalid,
                shadowing,
                unavailable,
                agent_entry("security-reviewer", UiAgentSource::Project),
            ],
            problems: vec![leveler_client_protocol::UiAgentProblem {
                source: UiAgentSource::Project,
                location: "/repo/.leveler/agents/worker".into(),
                error: "`worker` is a built-in agent".into(),
            }],
        }),
    );
    let note = leveler_tui::agents_view::listing_note(
        &s.agents_page.entries,
        &s.agents_page.problems,
        s.t(),
    );
    assert!(note.contains("security-reviewer"), "{note}");
    assert!(
        note.contains("read_only") && note.contains("project"),
        "{note}"
    );
    assert!(note.contains("unknown field `wirte`"), "{note}");
    assert!(note.contains("nowhere/big"), "{note}");
    assert!(note.contains("shadows builtin"), "{note}");
    assert!(note.contains("`worker` is a built-in agent"), "{note}");
    assert!(
        s.transcript
            .items()
            .iter()
            .all(|item| !matches!(item, TranscriptItem::Note(_))),
        "the listing stays on the page"
    );
}

#[test]
fn an_agent_detail_shows_its_bounds_and_instructions() {
    use leveler_client_protocol::UiAgentSource;
    let mut s = opened();
    let query_id = leveler_client_protocol::CommandId::new("agent-detail");
    s.agent_detail_query = Some(query_id.clone());
    let mut entry = agent_entry("frontend-worker", UiAgentSource::Project);
    entry.capability = Some(leveler_client_protocol::UiAgentCapability::ScopedWriter);
    entry.write_roots = vec!["web".into()];
    entry.tools = Some(vec!["read".into(), "apply_patch".into()]);
    entry.model = Some("deepseek/deepseek-v4-pro".into());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AgentLoaded {
            query_id: Some(query_id),
            name: "frontend-worker".into(),
            agent: Some(leveler_client_protocol::UiAgentDetail {
                entry,
                instructions: Some("Frontend only.\nKeep changes small.".into()),
            }),
            error: None,
        }),
    );
    let note = leveler_tui::agents_view::detail_note(
        s.agents_page
            .detail
            .as_ref()
            .expect("the page holds the detail"),
        s.t(),
    );
    for needle in [
        "frontend-worker",
        "scoped_writer",
        "web",
        "read, apply_patch",
        "deepseek/deepseek-v4-pro",
        "/repo/.leveler/agents/frontend-worker",
        "Frontend only.",
    ] {
        assert!(note.contains(needle), "missing {needle}: {note}");
    }
    let missing_query_id = leveler_client_protocol::CommandId::new("missing-agent");
    s.agent_detail_query = Some(missing_query_id.clone());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AgentLoaded {
            query_id: Some(missing_query_id),
            name: "nope".into(),
            agent: None,
            error: Some("Agent \"nope\" not found.".into()),
        }),
    );
    assert_eq!(
        s.agents_page.error.as_deref(),
        Some("Agent \"nope\" not found.")
    );
}

#[test]
fn a_child_spawned_from_an_agent_is_shown_under_its_agent_name() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SubAgentUpdated {
            id: "a1".into(),
            nickname: "Curie".into(),
            role: "explorer".into(),
            title: None,
            done: false,
            ok: false,
            detail: "review the auth change".into(),
            profile_id: Some("security-reviewer".into()),
            profile_role: Some("explorer".into()),
            read_only: true,
            agent: Some(leveler_client_protocol::UiChildAgentIdentity {
                name: "security-reviewer".into(),
                source: "project".into(),
                capability: "read_only".into(),
                fingerprint: "sha256:abc".into(),
                model: None,
                reasoning_effort: None,
                skills: Vec::new(),
            }),
            contribution: None,
            outcome: None,
            stop: None,
            limit: None,
            background: Some(true),
            scope: Vec::new(),
        }),
    );
    let t = s.t();
    let rows = leveler_tui::multi_agent::roster_rows(&s.team, 0, t);
    assert!(
        rows.iter().any(|r| r.label.contains("security-reviewer")),
        "{rows:?}"
    );
    assert_eq!(
        s.team.children[0].agent_name.as_deref(),
        Some("security-reviewer")
    );
}

/// The footer advertises Ctrl+? on every idle screen. A terminal without the
/// Kitty keyboard protocol sends 0x1F for both Ctrl+? and Ctrl+/, and
/// crossterm decodes that byte as Ctrl+7 — so the advertised shortcut reached
/// nothing at all.
#[test]
fn ctrl_question_opens_help_from_a_plain_terminal() {
    for ch in ['?', '/', '7'] {
        let mut s = opened();
        reduce(
            &mut s,
            Action::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)),
        );
        assert_eq!(
            s.active_screen,
            leveler_tui::screen::Screen::Help,
            "Ctrl+{ch} must open help"
        );
    }
}

/// Compaction changes what the model knows, so it belongs in the conversation
/// and not only in a notification that fades: scrolling back through detail
/// the model has replaced with a summary must show where that happened.
#[test]
fn compaction_leaves_a_line_in_the_conversation() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ContextCompacted { from: 42, to: 6 }),
    );
    let notes: Vec<String> = s
        .transcript
        .items()
        .iter()
        .filter_map(|i| match i {
            leveler_tui::transcript::TranscriptItem::Note(text) => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert!(
        notes.iter().any(|n| n.contains("42") && n.contains('6')),
        "{notes:?}"
    );
}

// --- Plan resume authority -------------------------------------------------
//
// The snapshot is the active plan's reconnect authority only while its session
// is running. Durable history rebuilds terminal plan blocks through the same
// reducer, in scratch state, and only that transcript is adopted.

use leveler_client_protocol::PlanStepStatus;

fn plan_of(steps: &[(&str, PlanStepStatus)]) -> UiPlan {
    UiPlan {
        steps: steps
            .iter()
            .enumerate()
            .map(|(index, (description, status))| UiPlanStep {
                index,
                description: (*description).to_string(),
                status: *status,
            })
            .collect(),
        state: Default::default(),
    }
}

#[test]
fn a_completed_plan_is_not_restored_from_a_snapshot() {
    let mut s = state();
    let mut snap = snapshot();
    snap.plan = Some(plan_of(&[
        ("write the test", PlanStepStatus::Done),
        ("make it pass", PlanStepStatus::Done),
    ]));

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );

    assert!(
        s.plan.is_none(),
        "a plan whose every step is done is finished work, not live state: {:?}",
        s.plan
    );
}

#[test]
fn an_idle_snapshot_never_restores_a_failed_plan_as_active() {
    let mut s = state();
    let mut snap = snapshot();
    snap.plan = Some(plan_of(&[
        ("write the test", PlanStepStatus::Done),
        ("make it pass", PlanStepStatus::Failed),
    ]));

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );

    assert!(
        s.plan.is_none(),
        "an idle snapshot's failed plan is historical, not active"
    );
}

/// A runtime killed mid-turn never writes a task terminal, so its last plan
/// is projected as `Active` from the log. An idle snapshot must not adopt it:
/// nothing is running, and reviving the checklist would show work that no
/// process is advancing. The log's `Active` means "no terminal recorded", not
/// "a runtime is working on it now".
#[test]
fn an_idle_snapshot_does_not_revive_a_crashed_turns_plan() {
    let mut s = state();
    let mut snap = snapshot();
    snap.status = "idle".into();
    snap.plan = Some(plan_of(&[
        ("finish the migration", PlanStepStatus::Pending),
        ("run the suites", PlanStepStatus::Pending),
    ]));
    assert_eq!(snap.plan.as_ref().unwrap().state, UiPlanState::Active);

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );

    assert!(
        s.plan.is_none(),
        "a crashed turn's plan is history, not live work: {:?}",
        s.plan
    );
}

#[test]
fn history_replay_does_not_overwrite_the_plan_the_snapshot_restored() {
    let mut s = state();
    let mut snap = snapshot();
    snap.status = "running".into();
    snap.plan = Some(plan_of(&[(
        "the plan the user is resuming",
        PlanStepStatus::Running,
    )]));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );
    assert_eq!(
        s.plan.as_ref().unwrap().steps.len(),
        1,
        "snapshot restored it"
    );

    // The durable history carries plan events too. Replaying them rebuilds the
    // transcript in a scratch state; the live plan must not follow.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: None,
            session_id: SessionId::new("s1"),
            omitted_turns: 0,
            entries: vec![UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 0,
                turn_start: true,
                event: RuntimeEvent::PlanUpdated {
                    plan: plan_of(&[
                        ("a stale step from an older turn", PlanStepStatus::Pending),
                        ("another stale step", PlanStepStatus::Pending),
                    ]),
                    created: false,
                    call_id: None,
                },
            }],
        }),
    );

    let plan = s.plan.as_ref().expect("replay must not clear the plan");
    assert_eq!(
        plan.steps.len(),
        1,
        "replay is not the plan's authority; the snapshot is: {plan:?}"
    );
    assert_eq!(plan.steps[0].description, "the plan the user is resuming");
}

/// A slash command writes its result at the end of the conversation. Running
/// one while reading history left the reader where they were, so /compact
/// looked like it had only produced a notification that faded.
#[test]
fn a_slash_command_returns_the_view_to_the_live_edge() {
    let mut s = opened();
    for i in 0..40 {
        s.transcript.push_user(format!("line {i}"));
    }
    s.conv.auto_scroll = false;
    s.conv.scroll = 3;
    s.composer.replace("/compact".to_string());
    reduce(&mut s, key(KeyCode::Enter));
    assert!(s.conv.auto_scroll, "the view follows the result again");
}

/// Shift+↑ walks back through user turns one at a time. It is the only way to
/// find what was asked in a turn whose diffs fill twenty screens.
#[test]
fn shift_up_walks_back_through_every_user_turn() {
    let mut s = opened();
    for text in ["第一个问题", "第二个问题", "第三个问题"] {
        s.transcript.push_user(text.to_string());
        for i in 0..30 {
            s.transcript.push_note(format!("filler {i}"));
        }
    }
    let up = || KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT);
    reduce(&mut s, Action::Key(up()));
    assert_eq!(s.turn_nav, Some(2), "first press lands on the newest turn");
    reduce(&mut s, Action::Key(up()));
    assert_eq!(s.turn_nav, Some(1), "the second press keeps walking back");
    reduce(&mut s, Action::Key(up()));
    assert_eq!(s.turn_nav, Some(0), "and the third reaches the oldest");
}

// ---- Pasting an image: the terminal hands us a path, the user means a picture

/// Write a real 1×1 PNG so the paste path can be judged by what is on disk,
/// not by how the name is spelled.
fn write_png(dir: &std::path::Path, name: &str) -> String {
    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];
    let path = dir.join(name);
    std::fs::write(&path, PNG_1X1).unwrap();
    path.to_string_lossy().into_owned()
}

/// Ghostty (and other terminals) answer Cmd+V on an image by writing a temp
/// PNG and bracketed-pasting its PATH. That path is an implementation detail
/// of the terminal — the user pasted a picture, so it must become an
/// attachment, never composer text.
#[test]
fn pasting_an_image_file_path_attaches_it_instead_of_typing_the_path() {
    // The terminal writes its scratch file in the OS temp directory itself,
    // which is what earns the generated name being dropped.
    let path = write_png(
        &std::env::temp_dir(),
        "clipboard-2026-09-16-215212-CE7C9522.png",
    );
    let mut s = opened();
    let effects = reduce(&mut s, Action::Paste(path.clone()));
    assert_eq!(
        effects,
        vec![Effect::Send(ClientCommand::AddAttachment {
            session_id: SessionId::new("s1"),
            path: path.clone(),
            name: Some("clipboard.png".to_string()),
        })],
        "an image path paste must attach, not type"
    );
    assert!(
        s.composer.is_empty(),
        "the composer must not hold the path: {:?}",
        s.composer.text()
    );
    let _ = std::fs::remove_file(&path);
}

/// A pasted path keeps its own name when it is a file the user chose, not a
/// terminal's clipboard scratch file.
#[test]
fn pasting_a_real_image_keeps_its_own_name() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_png(dir.path(), "login-error.png");
    let mut s = opened();
    let effects = reduce(&mut s, Action::Paste(path.clone()));
    assert_eq!(
        effects,
        vec![Effect::Send(ClientCommand::AddAttachment {
            session_id: SessionId::new("s1"),
            path,
            name: None,
        })]
    );
}

/// Surrounding whitespace and shell quoting are the terminal's punctuation,
/// not part of the path.
#[test]
fn a_quoted_image_path_paste_still_attaches() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_png(dir.path(), "shot.png");
    let mut s = opened();
    let effects = reduce(&mut s, Action::Paste(format!("'{path}'\n")));
    assert_eq!(
        effects,
        vec![Effect::Send(ClientCommand::AddAttachment {
            session_id: SessionId::new("s1"),
            path,
            name: None,
        })]
    );
    assert!(s.composer.is_empty());
}

/// Only a path that IS an image on disk attaches. Text that merely looks like
/// one — a path to a missing file, or to a file that is not an image — is
/// ordinary prose and must survive verbatim.
#[test]
fn pasting_text_that_only_looks_like_an_image_path_stays_text() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("nope.png").to_string_lossy().into_owned();
    let not_image = dir.path().join("notes.png");
    std::fs::write(&not_image, b"this is not a png").unwrap();
    let not_image = not_image.to_string_lossy().into_owned();
    let dir_path = dir.path().to_string_lossy().into_owned();

    for text in [
        missing,
        not_image,
        dir_path,
        "看看 /tmp/a.png 这张图".into(),
    ] {
        let mut s = opened();
        reduce(&mut s, Action::Paste(text.clone()));
        assert_eq!(s.composer.text(), text, "must stay text: {text}");
        assert!(s.pending_attachments.is_empty());
    }
}

#[test]
fn pasted_document_paths_render_as_file_references_but_submit_real_paths() {
    let dir = tempfile::tempdir().unwrap();
    let sheet = dir.path().join("价逻辑-必填字段.xlsx");
    let prototype = dir.path().join("接单方-交互原型.html");
    std::fs::write(&sheet, b"sheet").unwrap();
    std::fs::write(&prototype, b"<html></html>").unwrap();
    let pasted = format!(
        "{} {} 阅读这两个文件。",
        sheet.to_string_lossy(),
        prototype.to_string_lossy()
    );

    let mut s = opened();
    let effects = reduce(&mut s, Action::Paste(pasted.clone()));
    assert!(effects.is_empty(), "file references are local presentation");
    assert_eq!(s.composer.text(), "[文件 #1] [文件 #2] 阅读这两个文件。");
    assert_eq!(s.composer.canonical_text(), pasted);

    let frame = rendered(&mut s, 120, 40);
    assert!(frame.contains("价逻辑-必填字段.xlsx"), "{frame}");
    assert!(frame.contains("接单方-交互原型.html"), "{frame}");
    assert!(
        !frame.contains(dir.path().to_string_lossy().as_ref()),
        "the long directory must stay hidden:\n{frame}"
    );

    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(
        submitted(&effects).0,
        ClientCommand::SubmitMessage {
            session_id: SessionId::new("s1"),
            content: pasted.clone(),
            attachments: Vec::new(),
        }
    );

    let mut burst = opened();
    reduce(&mut burst, Action::TextInput(pasted.clone()));
    assert_eq!(
        burst.composer.text(),
        "[文件 #1] [文件 #2] 阅读这两个文件。",
        "non-bracketed terminal paste should get the same compact display"
    );
    assert_eq!(burst.composer.canonical_text(), pasted);
}

/// Two pastes stage two attachments, in order, and the composer shows them as
/// `[图片 #1] [图片 #2]` — never a filesystem path.
#[test]
fn two_pasted_images_render_as_numbered_chips_and_no_path() {
    let dir = tempfile::tempdir().unwrap();
    let a = write_png(dir.path(), "clipboard-2026-09-16-215212-CE7C9522.png");
    let b = write_png(dir.path(), "diagram.png");
    let mut s = opened();
    reduce(&mut s, Action::Paste(a.clone()));
    reduce(&mut s, Action::Paste(b.clone()));
    // The runtime answers each with the staged attachment.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AttachmentAdded {
            command_id: None,
            attachment: attachment("clipboard.png"),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AttachmentAdded {
            command_id: None,
            attachment: attachment("diagram.png"),
        }),
    );
    typed(&mut s, "compare");
    let frame = rendered(&mut s, 120, 40);
    assert!(
        frame.contains("[图片 #1]") && frame.contains("[图片 #2]"),
        "chips missing:\n{frame}"
    );
    assert!(
        !frame.contains("CE7C9522") && !frame.contains(dir.path().to_string_lossy().as_ref()),
        "a filesystem path reached the screen:\n{frame}"
    );
}

/// A picture IS a message. Enter with an image staged and nothing typed used
/// to do nothing at all — the image sat in the composer with no way to send it
/// except by typing something first.
#[test]
fn enter_with_only_an_image_sends_it() {
    let mut s = opened();
    s.vision = true;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AttachmentAdded {
            command_id: None,
            attachment: attachment("clipboard.png"),
        }),
    );
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let sent = effects.iter().any(|e| {
        matches!(
            e,
            Effect::Submit {
                command: ClientCommand::SubmitMessage { attachments, .. },
                ..
            } if attachments.len() == 1
        )
    });
    assert!(sent, "an image alone must be sendable: {effects:?}");
    assert!(s.pending_attachments.is_empty(), "it was sent, not kept");
}

/// A picture sent during a Goal session is still Goal work: the runtime keeps
/// the goal profile, so the client must keep the Goal chrome and the active
/// goal's identity instead of presenting a fresh Chat task.
#[test]
fn a_goal_message_with_a_picture_keeps_the_goal_chrome_and_continuation() {
    let mut s = opened();
    s.collaboration = "goal".into();
    s.vision = true;
    s.active_goal = Some(
        leveler_tui::active_goal::ActiveGoal::running_with_objective(
            "original goal".into(),
            "original objective".into(),
            std::time::Instant::now(),
        ),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AttachmentAdded {
            command_id: None,
            attachment: attachment("clipboard.png"),
        }),
    );
    typed(&mut s, "adjust the layout from this reference");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        effects.iter().any(|effect| matches!(
            effect,
            Effect::Submit {
                command: ClientCommand::SubmitMessage {
                    attachments, ..
                },
                ..
            } if attachments.len() == 1
        )),
        "the picture must be sent: {effects:?}"
    );
    assert!(
        s.goal_mode_active,
        "a Goal message with a picture is still Goal work"
    );
    let goal = s.active_goal.as_ref().expect("the goal stays on screen");
    assert_eq!(goal.title(), "original goal");
    assert_eq!(goal.objective(), "original objective");
}

/// A picture uploaded by another client is that client's draft, not this
/// one's. Without the command correlation both windows put the same image in
/// their composers and one message carried two identities.
#[test]
fn another_clients_attachment_does_not_enter_this_composer() {
    let mut s = opened();
    s.vision = true;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AttachmentAdded {
            command_id: Some(leveler_client_protocol::CommandId::new("desktop-upload")),
            attachment: attachment("desktop.png"),
        }),
    );
    assert!(
        s.pending_attachments.is_empty(),
        "the Desktop's upload stayed in the Desktop draft"
    );
    assert_eq!(s.composer.text(), "");

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AttachmentAdded {
            command_id: None,
            attachment: attachment("tui.png"),
        }),
    );
    assert_eq!(s.pending_attachments.len(), 1);
    assert_eq!(s.pending_attachments[0].name, "tui.png");
}

/// An empty composer with nothing staged is still not a message.
#[test]
fn enter_on_an_empty_composer_still_does_nothing() {
    let mut s = opened();
    assert!(reduce(&mut s, key(KeyCode::Enter)).is_empty());
}

/// What the conversation shows about a sent message must say it carried a
/// picture — both as it is sent and when the session is reopened. Otherwise an
/// image-only turn reads as an empty message, or vanishes.
#[test]
fn a_sent_image_is_visible_in_the_conversation() {
    let mut s = opened();
    s.vision = true;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AttachmentAdded {
            command_id: None,
            attachment: attachment("clipboard.png"),
        }),
    );
    typed(&mut s, "这是什么");
    reduce(&mut s, key(KeyCode::Enter));
    let frame = rendered(&mut s, 120, 40);
    assert!(
        frame.contains("[图片 #1] 这是什么"),
        "the sent message must show its picture:\n{frame}"
    );
}

/// A replayed message already names its images — they are words in the text
/// the user wrote — so nothing is added to it.
#[test]
fn a_replayed_message_keeps_the_names_the_user_wrote() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserMessageAdded {
            message: UiMessage {
                id: MessageId::new("m1"),
                role: UiRole::User,
                text: "对比 [图片 #1] 和 [图片 #2] 的差异".to_string(),
                ordinal: None,
                kind: None,
                images: 2,
                image_refs: Vec::new(),
            },
        }),
    );
    let frame = rendered(&mut s, 120, 40);
    assert!(
        frame.contains("对比 [图片 #1] 和 [图片 #2] 的差异"),
        "replay must keep the sentence as written:\n{frame}"
    );
}

/// A message that was only pictures has no words to show. Another client can
/// send one, and it must not replay as a blank line.
#[test]
fn a_message_of_pictures_alone_still_shows_them() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserMessageAdded {
            message: UiMessage {
                id: MessageId::new("m1"),
                role: UiRole::User,
                text: String::new(),
                ordinal: None,
                kind: None,
                images: 2,
                image_refs: Vec::new(),
            },
        }),
    );
    let frame = rendered(&mut s, 120, 40);
    assert!(
        frame.contains("[图片 #1] [图片 #2]"),
        "an image-only message must not read as empty:\n{frame}"
    );
}

/// The attachments strip is one unwrapped row, so at a narrow width ratatui
/// cut the second entry mid-value — `[2] clipboard.png · PNG · 7` reads as a
/// whole line and is not one. When the entries do not fit, say how many there
/// are instead of showing half of one.
#[test]
fn a_narrow_terminal_counts_the_attachments_instead_of_clipping_one() {
    let mut s = opened();
    for _ in 0..2 {
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::AttachmentAdded {
                command_id: None,
                attachment: attachment("clipboard.png"),
            }),
        );
    }
    let wide = rendered(&mut s, 160, 30);
    assert!(
        wide.contains("[1] clipboard.png") && wide.contains("[2] clipboard.png"),
        "a wide terminal names both:\n{wide}"
    );
    let narrow = rendered(&mut s, 70, 30);
    assert!(
        narrow.contains("2 个附件"),
        "a narrow terminal counts them:\n{narrow}"
    );
    assert!(
        !narrow.contains("[2] clipboard"),
        "half an entry is worse than none:\n{narrow}"
    );
}

/// CASE C/D/E: the image goes where the user is writing, and the sentence the
/// model reads is the sentence the user sees.
#[test]
fn images_land_where_the_user_is_writing() {
    let mut s = opened();
    s.vision = true;
    typed(&mut s, "对比 ");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AttachmentAdded {
            command_id: None,
            attachment: attachment("a.png"),
        }),
    );
    typed(&mut s, "和 ");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AttachmentAdded {
            command_id: None,
            attachment: attachment("b.png"),
        }),
    );
    typed(&mut s, "的差异");
    assert_eq!(s.composer.text(), "对比 [图片 #1] 和 [图片 #2] 的差异");

    let effects = reduce(&mut s, key(KeyCode::Enter));
    let (command, _) = submitted(&effects);
    match command {
        ClientCommand::SubmitMessage {
            content,
            attachments,
            ..
        } => {
            assert_eq!(content, "对比 [图片 #1] 和 [图片 #2] 的差异");
            assert_eq!(attachments.len(), 2);
            assert_eq!(attachments[0].name, "a.png");
            assert_eq!(attachments[1].name, "b.png");
        }
        other => panic!("expected SubmitMessage, got {other:?}"),
    }
}

/// An image pasted ahead of another one IS the first image: the numbers follow
/// the sentence, and the attachments follow the numbers.
#[test]
fn an_image_pasted_earlier_becomes_the_first_image() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AttachmentAdded {
            command_id: None,
            attachment: attachment("later.png"),
        }),
    );
    reduce(&mut s, key(KeyCode::Home));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AttachmentAdded {
            command_id: None,
            attachment: attachment("earlier.png"),
        }),
    );
    assert_eq!(s.composer.text(), "[图片 #1] [图片 #2] ");
    assert_eq!(s.pending_attachments[0].name, "earlier.png");
    assert_eq!(s.pending_attachments[1].name, "later.png");
}

/// Deleting the middle image renumbers what is left AND drops the right one —
/// the screen and the request cannot disagree about which picture is gone.
#[test]
fn deleting_the_middle_image_drops_the_middle_attachment() {
    let mut s = opened();
    s.vision = true;
    for name in ["one.png", "two.png", "three.png"] {
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::AttachmentAdded {
                command_id: None,
                attachment: attachment(name),
            }),
        );
    }
    assert_eq!(s.composer.text(), "[图片 #1] [图片 #2] [图片 #3] ");

    // Put the caret just after the second token and take it out.
    reduce(&mut s, key(KeyCode::Home));
    for _ in 0..3 {
        reduce(&mut s, key(KeyCode::Right));
    }
    reduce(&mut s, key(KeyCode::Backspace));

    assert_eq!(s.composer.text(), "[图片 #1] [图片 #2] ");
    assert_eq!(s.pending_attachments.len(), 2);
    assert_eq!(s.pending_attachments[0].name, "one.png");
    assert_eq!(
        s.pending_attachments[1].name, "three.png",
        "the one the user deleted is the one that went"
    );

    let effects = reduce(&mut s, key(KeyCode::Enter));
    match submitted(&effects).0 {
        ClientCommand::SubmitMessage { attachments, .. } => {
            assert_eq!(attachments.len(), 2);
            assert!(attachments.iter().all(|a| a.name != "two.png"));
        }
        other => panic!("expected SubmitMessage, got {other:?}"),
    }
}

// ---- /update ---------------------------------------------------------------

fn update_step(s: &mut AppState, step: leveler_update::UpdateStep) {
    reduce(s, Action::UpdateStep(step));
}

#[test]
fn update_is_refused_while_a_turn_is_running() {
    let mut s = opened();
    s.status = RuntimeStatus::Busy;
    s.composer.replace("/update");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        effects.is_empty(),
        "an update under an active task must not start: {effects:?}"
    );
    assert!(s.update.is_none());
    assert!(s.notification.is_some(), "the refusal must be visible");
}

#[test]
fn update_idle_starts_the_shared_service() {
    let mut s = opened();
    s.composer.replace("/update");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(effects.as_slice(), [Effect::StartUpdate]),
        "{effects:?}"
    );
    assert!(s.update.is_some());
    assert!(!s.restart_requested);
}

#[test]
fn update_progress_and_install_requests_a_restart() {
    let mut s = opened();
    s.composer.replace("/update");
    reduce(&mut s, key(KeyCode::Enter));

    update_step(
        &mut s,
        leveler_update::UpdateStep::Available {
            current: leveler_update::parse_version("1.0.0").unwrap(),
            latest: leveler_update::parse_version("1.0.1").unwrap(),
        },
    );
    update_step(
        &mut s,
        leveler_update::UpdateStep::Downloading {
            asset: "a.tar.gz".into(),
            received: 50,
            total: Some(100),
        },
    );
    let view = s.update.as_ref().unwrap();
    assert_eq!(view.received, 50);

    update_step(
        &mut s,
        leveler_update::UpdateStep::Installed {
            from: leveler_update::parse_version("1.0.0").unwrap(),
            to: leveler_update::parse_version("1.0.1").unwrap(),
        },
    );
    reduce(
        &mut s,
        Action::UpdateFinished(Ok(leveler_update::UpdateOutcome::Installed {
            from: leveler_update::parse_version("1.0.0").unwrap(),
            to: leveler_update::parse_version("1.0.1").unwrap(),
        })),
    );
    assert!(s.restart_requested, "an install must ask for a restart");
    assert!(
        !s.running,
        "the loop must end so the CLI can replace the process"
    );
}

#[test]
fn update_already_current_does_not_restart() {
    let mut s = opened();
    s.composer.replace("/update");
    reduce(&mut s, key(KeyCode::Enter));
    update_step(
        &mut s,
        leveler_update::UpdateStep::UpToDate {
            current: leveler_update::parse_version("1.0.0").unwrap(),
        },
    );
    reduce(
        &mut s,
        Action::UpdateFinished(Ok(leveler_update::UpdateOutcome::UpToDate {
            current: leveler_update::parse_version("1.0.0").unwrap(),
        })),
    );
    assert!(!s.restart_requested);
    assert!(s.running, "an up-to-date check is not an exit");
}

#[test]
fn update_failure_keeps_the_session_and_shows_the_reason() {
    let mut s = opened();
    s.composer.replace("/update");
    reduce(&mut s, key(KeyCode::Enter));
    reduce(
        &mut s,
        Action::UpdateFinished(Err("checksum verification failed".into())),
    );
    assert!(!s.restart_requested);
    assert!(s.running);
    let view = s.update.as_ref().unwrap();
    assert_eq!(view.phase, leveler_tui::update::UpdatePhase::Failed);
    assert_eq!(view.error.as_deref(), Some("checksum verification failed"));
}

#[test]
fn the_upgrade_alias_reaches_the_same_command() {
    let mut s = opened();
    s.composer.replace("/upgrade");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(effects.as_slice(), [Effect::StartUpdate]),
        "{effects:?}"
    );
}

#[test]
fn esc_dismisses_a_finished_update_panel() {
    let mut s = opened();
    s.composer.replace("/update");
    reduce(&mut s, key(KeyCode::Enter));
    reduce(
        &mut s,
        Action::UpdateFinished(Err("checksum verification failed".into())),
    );
    assert!(s.update.is_some());
    let effects = reduce(&mut s, key(KeyCode::Esc));
    assert!(effects.is_empty(), "{effects:?}");
    assert!(s.update.is_none(), "Esc must close the finished panel");
}

#[test]
fn esc_does_not_dismiss_an_update_in_flight() {
    let mut s = opened();
    s.composer.replace("/update");
    reduce(&mut s, key(KeyCode::Enter));
    update_step(
        &mut s,
        leveler_update::UpdateStep::Downloading {
            asset: "a.tar.gz".into(),
            received: 1,
            total: Some(100),
        },
    );
    reduce(&mut s, key(KeyCode::Esc));
    assert!(
        s.update.is_some(),
        "Esc must not hide an update that is still running"
    );
}

// ── Shell Mode: input state, completion and event ownership ─────────────────

use leveler_tui::shell_mode::{CompletionItem, CompletionResult, CompletionSource, InputMode};

fn shell_items(request: &leveler_tui::shell_mode::CompletionRequest) -> Vec<CompletionItem> {
    let end = request.cursor;
    let start = request.text.rfind(' ').map(|i| i + 1).unwrap_or(0);
    vec![
        CompletionItem {
            display: "README.md".into(),
            insert: "README.md".into(),
            source: CompletionSource::File,
            replace_start: start,
            replace_end: end,
            truncated: false,
        },
        CompletionItem {
            display: "review.md".into(),
            insert: "review.md".into(),
            source: CompletionSource::File,
            replace_start: start,
            replace_end: end,
            truncated: false,
        },
    ]
}

fn tab_shell(s: &mut AppState) -> leveler_tui::shell_mode::CompletionRequest {
    let effects = reduce(s, key(KeyCode::Tab));
    effects
        .into_iter()
        .find_map(|effect| match effect {
            Effect::ShellComplete { request } => Some(request),
            _ => None,
        })
        .expect("Tab in shell mode must request completions")
}

fn shell_with_text(text: &str) -> AppState {
    let mut s = opened();
    typed(&mut s, "!");
    typed(&mut s, text);
    s
}

#[test]
fn bang_enters_shell_mode_and_the_marker_never_reaches_the_command() {
    let mut s = opened();
    typed(&mut s, "!git status");
    assert_eq!(s.input_mode, InputMode::Shell);
    assert_eq!(s.composer.text(), "git status", "`!` is a mode marker");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::RunInteractiveShell { command, .. })] if command == "git status"
        ),
        "{effects:?}"
    );
    assert_eq!(
        s.input_mode,
        InputMode::Normal,
        "submission restores Normal"
    );
}

#[test]
fn a_bang_in_the_middle_of_chat_text_is_ordinary_prose() {
    let mut s = opened();
    typed(&mut s, "hello ! world");
    assert_eq!(s.input_mode, InputMode::Normal);
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Submit {
                command: ClientCommand::SubmitMessage { .. },
                ..
            }]
        ),
        "{effects:?}"
    );
}

#[test]
fn esc_and_backspace_leave_only_an_empty_shell_mode() {
    let mut s = opened();
    typed(&mut s, "!");
    assert_eq!(s.input_mode, InputMode::Shell);
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.input_mode, InputMode::Normal);

    typed(&mut s, "!");
    reduce(&mut s, key(KeyCode::Backspace));
    assert_eq!(s.input_mode, InputMode::Normal);

    // With text, Esc keeps the mode (and never silently drops the command).
    typed(&mut s, "!ls -la");
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.input_mode, InputMode::Shell);
    assert_eq!(s.composer.text(), "ls -la");
}

#[test]
fn pasting_a_bang_command_enters_shell_mode() {
    let mut s = opened();
    reduce(&mut s, Action::Paste("!echo pasted".into()));
    assert_eq!(s.input_mode, InputMode::Shell);
    assert_eq!(s.composer.text(), "echo pasted");
    assert!(
        !s.composer.text().contains('!'),
        "the marker is not command text"
    );
}

#[test]
fn history_recall_restores_the_mode_of_the_entry() {
    let mut s = opened();
    // A shell command is recorded with its marker.
    typed(&mut s, "!echo shell-entry");
    reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.input_mode, InputMode::Normal);
    // A chat message after it.
    typed(&mut s, "chat entry");
    reduce(&mut s, key(KeyCode::Enter));

    reduce(&mut s, key(KeyCode::Up));
    assert_eq!(s.composer.text(), "chat entry");
    assert_eq!(s.input_mode, InputMode::Normal);
    reduce(&mut s, key(KeyCode::Up));
    assert_eq!(s.composer.text(), "echo shell-entry");
    assert_eq!(
        s.input_mode,
        InputMode::Shell,
        "a recalled `! ` entry restores Shell Mode"
    );
    reduce(&mut s, key(KeyCode::Down));
    assert_eq!(s.input_mode, InputMode::Normal);
}

#[test]
fn enter_in_an_open_completion_menu_accepts_and_never_executes() {
    let mut s = shell_with_text("cat re");
    let request = tab_shell(&mut s);
    let result = CompletionResult {
        request,
        items: shell_items(&s.completion.pending.clone().unwrap()),
        truncated: false,
    };
    reduce(&mut s, Action::ShellCompletionsLoaded(result));
    assert!(
        s.completion.open,
        "two candidates with no longer prefix open"
    );
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        effects.is_empty(),
        "accepting a candidate must not send a command: {effects:?}"
    );
    assert_eq!(s.composer.text(), "cat README.md");
    assert!(!s.completion.open);
    assert_eq!(s.input_mode, InputMode::Shell);
}

#[test]
fn a_sole_candidate_completes_without_opening_a_menu() {
    let mut s = shell_with_text("cat re");
    let request = tab_shell(&mut s);
    let mut items = shell_items(&request);
    items.truncate(1);
    reduce(
        &mut s,
        Action::ShellCompletionsLoaded(CompletionResult {
            request,
            items,
            truncated: false,
        }),
    );
    assert!(!s.completion.open, "a sole candidate never flashes a menu");
    assert_eq!(s.composer.text(), "cat README.md");
}

#[test]
fn a_truncated_scan_never_auto_accepts_a_sole_candidate() {
    let mut s = shell_with_text("cat re");
    let request = tab_shell(&mut s);
    let mut items = shell_items(&request);
    items.truncate(1);
    items[0].truncated = true;
    reduce(
        &mut s,
        Action::ShellCompletionsLoaded(CompletionResult {
            request,
            items,
            truncated: true,
        }),
    );
    assert!(s.completion.open, "an incomplete scan opens, never accepts");
    assert_eq!(s.composer.text(), "cat re");
}

#[test]
fn a_shared_longer_prefix_is_filled_before_the_menu() {
    let mut s = shell_with_text("cat re");
    let request = tab_shell(&mut s);
    let end = request.cursor;
    let start = request.text.rfind(' ').map(|i| i + 1).unwrap_or(0);
    let item = |name: &str| CompletionItem {
        display: name.into(),
        insert: name.into(),
        source: CompletionSource::File,
        replace_start: start,
        replace_end: end,
        truncated: false,
    };
    let effects = reduce(
        &mut s,
        Action::ShellCompletionsLoaded(CompletionResult {
            request,
            items: vec![item("review-a"), item("review-b")],
            truncated: false,
        }),
    );
    assert_eq!(s.composer.text(), "cat review-");
    assert!(!s.completion.open, "the first Tab only fills the prefix");
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::ShellComplete { .. })),
        "a fill refetches silently: {effects:?}"
    );
}

#[test]
fn a_stale_completion_result_never_rewrites_new_input() {
    let mut s = shell_with_text("cat re");
    let request = tab_shell(&mut s);
    // The user keeps typing before the scan lands.
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::empty())),
    );
    let result = CompletionResult {
        request: request.clone(),
        items: shell_items(&request),
        truncated: false,
    };
    reduce(&mut s, Action::ShellCompletionsLoaded(result));
    assert_eq!(s.composer.text(), "cat rev", "the newer draft wins");
    assert!(!s.completion.open);
}

#[test]
fn esc_closes_the_menu_but_keeps_the_draft_and_mode() {
    let mut s = shell_with_text("cat re");
    let request = tab_shell(&mut s);
    reduce(
        &mut s,
        Action::ShellCompletionsLoaded(CompletionResult {
            request: request.clone(),
            items: shell_items(&request),
            truncated: false,
        }),
    );
    assert!(s.completion.open);
    reduce(&mut s, key(KeyCode::Esc));
    assert!(!s.completion.open);
    assert_eq!(s.composer.text(), "cat re");
    assert_eq!(s.input_mode, InputMode::Shell);
}

#[test]
fn shift_tab_steps_the_menu_and_leaves_permission_cycling_alone() {
    let mut s = shell_with_text("cat re");
    let request = tab_shell(&mut s);
    reduce(
        &mut s,
        Action::ShellCompletionsLoaded(CompletionResult {
            request: request.clone(),
            items: shell_items(&request),
            truncated: false,
        }),
    );
    let before = s.mode;
    let effects = reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)),
    );
    assert!(
        effects.is_empty(),
        "menu Shift+Tab must not change permission"
    );
    assert_eq!(s.mode, before);
    assert!(s.completion.open);
    // Closed menu: the global permission cycle is untouched.
    s.completion.close();
    let effects = reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)),
    );
    assert!(
        !effects.is_empty(),
        "with the menu closed Shift+Tab still cycles permission"
    );
}

#[test]
fn ctrl_c_cancels_the_running_shell_not_the_client_or_agent() {
    let mut s = opened();
    shell_started(&mut s, "ush-cc", "sleep 30");
    let effects = reduce(&mut s, ctrl('c'));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::CancelUserShell { execution_id, .. })]
                if execution_id.as_str() == "ush-cc"
        ),
        "{effects:?}"
    );
    assert!(
        !effects.iter().any(|e| matches!(e, Effect::Quit)),
        "Ctrl+C must not quit while a local command runs"
    );
}

#[test]
fn a_second_local_command_is_refused_locally_while_one_runs() {
    let mut s = opened();
    shell_started(&mut s, "ush-busy", "sleep 30");
    typed(&mut s, "!echo second");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "one foreground command at a time");
    assert!(
        s.notification
            .as_ref()
            .is_some_and(|n| n.message.contains("本地命令")),
        "{:?}",
        s.notification
    );
    assert_eq!(s.composer.text(), "echo second", "the draft is preserved");
}

#[test]
fn a_completion_click_accepts_without_executing() {
    let mut s = shell_with_text("cat re");
    let request = tab_shell(&mut s);
    reduce(
        &mut s,
        Action::ShellCompletionsLoaded(CompletionResult {
            request: request.clone(),
            items: shell_items(&request),
            truncated: false,
        }),
    );
    rendered(&mut s, 100, 30);
    let rect = s.completion.rect.expect("menu was painted");
    let effects = reduce(
        &mut s,
        Action::Mouse(crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: rect.x + 2,
            row: rect.y + 1,
            modifiers: KeyModifiers::empty(),
        }),
    );
    assert!(effects.is_empty(), "a click accepts, never executes");
    assert_eq!(s.composer.text(), "cat review.md");
    assert!(!s.completion.open);
}

#[test]
fn mouse_wheel_moves_the_completion_selection() {
    let mut s = shell_with_text("cat re");
    let request = tab_shell(&mut s);
    reduce(
        &mut s,
        Action::ShellCompletionsLoaded(CompletionResult {
            request: request.clone(),
            items: shell_items(&request),
            truncated: false,
        }),
    );
    rendered(&mut s, 100, 30);
    let rect = s.completion.rect.expect("menu was painted");
    assert_eq!(s.completion.selected, 0);
    reduce(
        &mut s,
        Action::Mouse(crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::ScrollDown,
            column: rect.x + 2,
            row: rect.y,
            modifiers: KeyModifiers::empty(),
        }),
    );
    assert_eq!(s.completion.selected, 1);
}

#[test]
fn the_live_activity_row_is_the_execution_record_and_disappears_on_exit() {
    let mut s = opened();
    shell_started(&mut s, "ush-live-row", "sleep 30");
    let screen = rendered(&mut s, 100, 30);
    assert!(screen.contains("Running (user) sleep 30"), "{screen}");
    assert!(screen.contains("sleep 30…"), "live row: {screen}");
    assert!(screen.contains("✕ 停止"), "clickable stop: {screen}");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellExited {
            execution_id: leveler_core::UserShellId::new("ush-live-row"),
            exit_code: None,
            duration_ms: 800,
            status: "cancelled".into(),
        }),
    );
    let screen = rendered(&mut s, 100, 30);
    assert!(screen.contains("Cancelled (user)"), "{screen}");
    assert!(
        !screen.contains("sleep 30…"),
        "the live row vanished with the execution: {screen}"
    );
}

#[test]
fn a_terminal_shell_is_never_downgraded_by_a_late_background_event() {
    let mut s = opened();
    shell_started(&mut s, "ush-race", "echo done");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellExited {
            execution_id: leveler_core::UserShellId::new("ush-race"),
            exit_code: Some(0),
            duration_ms: 12,
            status: "success".into(),
        }),
    );
    // The transfer fact races the terminal event. The terminal fact is
    // authoritative; the late link must not repaint it as still running.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellBackgrounded {
            execution_id: leveler_core::UserShellId::new("ush-race"),
            task_id: "bg-1".into(),
        }),
    );
    let screen = rendered(&mut s, 100, 30);
    assert!(screen.contains("Ran (user) echo done"), "{screen}");
    assert!(!screen.contains("Background (user)"), "{screen}");
}

#[test]
fn the_live_stop_control_cancels_exactly_that_execution() {
    let mut s = opened();
    shell_started(&mut s, "ush-stop", "sleep 30");
    rendered(&mut s, 100, 30);
    let (x, y, w, _) = s.shell_live_stop_rect.expect("stop control painted");
    let effects = reduce(
        &mut s,
        Action::Mouse(crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: x + w / 2,
            row: y,
            modifiers: KeyModifiers::empty(),
        }),
    );
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::CancelUserShell { execution_id, .. })]
                if execution_id.as_str() == "ush-stop"
        ),
        "{effects:?}"
    );
}

#[test]
fn output_stream_order_and_carriage_returns_survive() {
    let mut s = opened();
    shell_started(&mut s, "ush-cr", "printf progress");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellOutput {
            execution_id: leveler_core::UserShellId::new("ush-cr"),
            stream: "stdout".into(),
            chunk: "progress 10%\rprogress 100%\n".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellOutput {
            execution_id: leveler_core::UserShellId::new("ush-cr"),
            stream: "stderr".into(),
            chunk: "warning\n".into(),
        }),
    );
    let idx = s
        .transcript
        .user_shell_index(&leveler_core::UserShellId::new("ush-cr"))
        .unwrap();
    let TranscriptItem::UserShell(shell) = &s.transcript.items()[idx] else {
        panic!("shell block expected");
    };
    assert_eq!(shell.output_marks.len(), 2, "stdout then stderr provenance");
    assert!(!shell.stream_at(0));
    assert!(shell.stream_at(shell.output.len() - 1));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellExited {
            execution_id: leveler_core::UserShellId::new("ush-cr"),
            exit_code: Some(0),
            duration_ms: 50,
            status: "success".into(),
        }),
    );
    let screen = rendered(&mut s, 100, 30);
    assert!(screen.contains("progress 100%"), "{screen}");
    assert!(
        !screen.contains("progress 10%"),
        "CR overwrote the line: {screen}"
    );
    assert!(screen.contains("warning"), "{screen}");
}

#[test]
fn a_short_shell_result_fits_and_a_long_one_scrolls_a_bounded_window() {
    let mut s = opened();
    shell_started(&mut s, "ush-short", "printf ok");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellOutput {
            execution_id: leveler_core::UserShellId::new("ush-short"),
            stream: "stdout".into(),
            chunk: "one\ntwo\n".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellExited {
            execution_id: leveler_core::UserShellId::new("ush-short"),
            exit_code: Some(0),
            duration_ms: 20,
            status: "success".into(),
        }),
    );
    let idx = s
        .transcript
        .user_shell_index(&leveler_core::UserShellId::new("ush-short"))
        .unwrap();
    let TranscriptItem::UserShell(short) = &s.transcript.items()[idx] else {
        panic!("shell block expected");
    };
    assert!(short.view.follow, "a fresh record follows its tail");

    shell_started(&mut s, "ush-long", "seq 1 500");
    let mut chunk = String::new();
    for n in 1..=500 {
        chunk.push_str(&format!("row-{n}\n"));
    }
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellOutput {
            execution_id: leveler_core::UserShellId::new("ush-long"),
            stream: "stdout".into(),
            chunk,
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellExited {
            execution_id: leveler_core::UserShellId::new("ush-long"),
            exit_code: Some(0),
            duration_ms: 20,
            status: "success".into(),
        }),
    );
    let idx = s
        .transcript
        .user_shell_index(&leveler_core::UserShellId::new("ush-long"))
        .unwrap();
    let TranscriptItem::UserShell(long) = &s.transcript.items()[idx] else {
        panic!("shell block expected");
    };
    assert!(
        long.output.lines().count() == 500,
        "the whole result is retained, never truncated for display"
    );
    let screen = rendered(&mut s, 100, 40);
    assert!(screen.contains("row-500"), "the newest row is on screen");
    assert!(
        !screen.contains("row-1\n"),
        "the window does not lay out all 500 rows: {screen}"
    );
    assert!(screen.contains("上方还有 488 行"), "{screen}");
    assert!(!screen.contains("已折叠"), "{screen}");
}

#[test]
fn alt_enter_keeps_a_multiline_shell_command() {
    let mut s = shell_with_text("echo one");
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT)),
    );
    reduce(&mut s, Action::TextInput("echo two".into()));
    reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT)),
    );
    reduce(&mut s, Action::TextInput("echo three".into()));
    assert_eq!(s.composer.text(), "echo one\necho two\necho three");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::RunInteractiveShell { command, .. })]
                if command == "echo one\necho two\necho three"
        ),
        "{effects:?}"
    );
}

#[test]
fn tab_in_normal_mode_never_requests_shell_completion() {
    let mut s = opened();
    typed(&mut s, "cat re");
    let effects = reduce(&mut s, key(KeyCode::Tab));
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::ShellComplete { .. })),
        "{effects:?}"
    );
}

#[test]
fn shell_mode_keeps_the_chat_collaboration_axis() {
    let mut s = opened();
    let axis = s.collaboration.clone();
    typed(&mut s, "!");
    assert_eq!(s.collaboration, axis);
    typed(&mut s, "echo hi");
    reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(
        s.collaboration, axis,
        "Shell Mode is input state, not an axis"
    );
}

#[test]
fn a_completion_request_is_bound_to_the_cursor_position() {
    let mut s = opened();
    typed(&mut s, "!");
    typed(&mut s, "cat review");
    for _ in 0..3 {
        reduce(&mut s, key(KeyCode::Left));
    }
    let effects = reduce(&mut s, key(KeyCode::Tab));
    let request = effects
        .into_iter()
        .find_map(|e| match e {
            Effect::ShellComplete { request } => Some(request),
            _ => None,
        })
        .expect("request");
    assert_eq!(request.text, "cat review");
    assert_eq!(request.cursor, "cat rev".len());
    assert_eq!(request.cwd, s.repository.clone().unwrap());
}

#[test]
fn ctrl_b_backgrounds_exactly_the_running_shell_and_never_cancels_it() {
    let mut s = opened();
    shell_started(&mut s, "ush-bg", "go test ./...");
    let effects = reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL)),
    );
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::BackgroundUserShell { execution_id, .. })]
                if execution_id.as_str() == "ush-bg"
        ),
        "{effects:?}"
    );
    assert!(
        !effects.iter().any(|effect| matches!(
            effect,
            Effect::Send(ClientCommand::CancelUserShell { .. })
                | Effect::Send(ClientCommand::CancelCurrentTurn { .. })
                | Effect::Send(ClientCommand::InterruptCurrentTurn { .. })
                | Effect::Quit
        )),
        "Ctrl+B must not cancel, stop the agent, or quit: {effects:?}"
    );
}

#[test]
fn ctrl_b_is_contextual_and_does_nothing_without_a_running_shell() {
    let mut s = opened();
    let effects = reduce(
        &mut s,
        Action::Key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL)),
    );
    assert!(effects.is_empty(), "{effects:?}");
}

#[test]
fn the_live_background_control_moves_the_same_execution() {
    let mut s = opened();
    shell_started(&mut s, "ush-live-bg", "sleep 30");
    rendered(&mut s, 100, 30);
    let (x, y, w, _) = s
        .shell_live_background_rect
        .expect("background control painted");
    let effects = reduce(
        &mut s,
        Action::Mouse(crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: x + w / 2,
            row: y,
            modifiers: KeyModifiers::empty(),
        }),
    );
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::BackgroundUserShell { execution_id, .. })]
                if execution_id.as_str() == "ush-live-bg"
        ),
        "{effects:?}"
    );
}

#[test]
fn the_inline_header_background_zone_moves_the_same_execution() {
    let mut s = opened();
    shell_started(&mut s, "ush-header-bg", "sleep 30");
    let screen = rendered(&mut s, 100, 30);
    let (row, line) = screen
        .lines()
        .enumerate()
        .find(|(_, line)| line.contains("Running (user)"))
        .expect("running header painted");
    let column = line.find('↗').expect("background control painted") as u16;
    let row = row as u16;
    let effects = reduce(
        &mut s,
        Action::Mouse(crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::empty(),
        }),
    );
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::BackgroundUserShell { execution_id, .. })]
                if execution_id.as_str() == "ush-header-bg"
        ),
        "{effects:?}"
    );
}

#[test]
fn a_backgrounded_shell_loses_the_live_row_and_the_foreground_stop() {
    let mut s = opened();
    shell_started(&mut s, "ush-gone", "sleep 30");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserShellBackgrounded {
            execution_id: leveler_core::UserShellId::new("ush-gone"),
            task_id: "bg-1".into(),
        }),
    );
    assert!(s.running_user_shell().is_none());
    assert!(s.stoppable_commands().is_empty());
    let screen = rendered(&mut s, 100, 30);
    assert!(screen.contains("Background (user)"), "{screen}");
    assert!(!screen.contains("sleep 30…"), "{screen}");
}

/// `/reload` is a control-plane command, not a message to the model.
#[test]
fn reload_is_sent_as_a_runtime_command() {
    let mut s = opened();
    typed(&mut s, "/reload");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::ReloadConfig { .. })]
        ),
        "expected ReloadConfig, got {effects:?}"
    );
    assert!(s.composer.is_empty());
    assert!(!s.is_busy());
}

#[test]
fn an_applied_reload_names_the_next_model_and_turn_boundary() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ConfigReloaded {
            query_id: None,
            outcome: "applied".into(),
            version: 18,
            error: None,
            provider: Some("openai".into()),
            model: Some("openai/gpt-6".into()),
            thinking: Some("high".into()),
            changed: vec!["default_model".into(), "models".into()],
            deferred_to_next_turn: true,
            restart_required: Vec::new(),
        }),
    );
    let notice = s.notification.expect("a reload is announced");
    assert!(notice.message.contains("v18"), "{}", notice.message);
    assert!(
        notice.message.contains("openai/gpt-6"),
        "{}",
        notice.message
    );
    assert!(notice.message.contains("下一轮"), "{}", notice.message);
}

#[test]
fn a_failed_reload_says_the_previous_generation_is_still_in_force() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ConfigReloaded {
            query_id: None,
            outcome: "failed".into(),
            version: 12,
            error: Some("invalid model configuration".into()),
            provider: None,
            model: None,
            thinking: None,
            changed: Vec::new(),
            deferred_to_next_turn: false,
            restart_required: Vec::new(),
        }),
    );
    let notice = s.notification.expect("a failure is announced");
    assert!(notice.message.contains("invalid model configuration"));
    assert!(notice.message.contains("v12"), "{}", notice.message);
}

/// A provider-only automatic reload is not news the user must read.
#[test]
fn a_quiet_provider_only_reload_stays_quiet() {
    let mut s = opened();
    s.notification = None;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ConfigReloaded {
            query_id: None,
            outcome: "applied".into(),
            version: 4,
            error: None,
            provider: Some("openai".into()),
            model: Some("openai/gpt-6".into()),
            thinking: None,
            changed: vec!["providers".into()],
            deferred_to_next_turn: false,
            restart_required: Vec::new(),
        }),
    );
    assert!(s.notification.is_none());
}

// ---------------------------------------------------------------------------
// Transport reconnects: the transport states what it observed, the view
// decides what the user must hear. A stream reset on a live runtime lost no
// work; a replaced runtime may have; an unreadable identity proves neither.
// Nothing was running means nothing was lost, so the view stays silent.
// ---------------------------------------------------------------------------

fn reconnect(
    s: &mut AppState,
    restarted: Option<bool>,
) -> Option<leveler_tui::state::Notification> {
    s.notification = None;
    reduce(
        s,
        Action::Runtime(RuntimeEvent::RuntimeReconnected {
            runtime_build: Default::default(),
            runtime_restarted: restarted,
        }),
    );
    s.notification.clone()
}

fn running(s: &mut AppState) {
    let mut snapshot = snapshot();
    snapshot.status = "running".to_string();
    reduce(
        s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snapshot }),
    );
}

#[test]
fn a_stream_reset_on_the_same_process_is_silent() {
    let mut s = opened();
    running(&mut s);

    assert!(
        reconnect(&mut s, Some(false)).is_none(),
        "the process never changed, so its running work was not stopped"
    );
}

#[test]
fn a_reconnect_with_nothing_running_is_silent() {
    let mut s = opened();

    assert!(
        reconnect(&mut s, Some(true)).is_none(),
        "a replaced runtime cannot have stopped work that never started"
    );
}

#[test]
fn a_reconnect_after_a_restart_warns_that_work_may_have_stopped() {
    let mut s = opened();
    running(&mut s);
    let notice =
        reconnect(&mut s, Some(true)).expect("a restart during a turn is the user's business");

    assert_eq!(notice.level, NotificationLevel::Warning, "{notice:?}");
    assert_eq!(
        notice.message,
        "刚才的任务已中断，部分操作可能已完成，请检查结果。"
    );
}

#[test]
fn an_unverifiable_reconnect_is_not_read_as_a_restart() {
    let mut s = opened();
    assert!(
        reconnect(&mut s, None).is_none(),
        "an unreadable identity proves nothing, and nothing was running"
    );

    running(&mut s);
    let notice =
        reconnect(&mut s, None).expect("an unknown process is still a break the user must see");
    assert_eq!(notice.message, "刚才的任务状态无法确认，请检查后再继续。");
}

#[test]
fn a_repeated_reconnect_is_one_notice_not_two() {
    let mut s = opened();
    running(&mut s);
    let first = reconnect(&mut s, Some(true)).expect("first notice");
    let second = reconnect(&mut s, Some(true)).expect("the same fact after a duplicate event");

    assert_eq!(
        (first.level, first.message),
        (second.level, second.message),
        "two subscriptions watching one runtime must not mint two alarms"
    );
    assert!(
        s.transcript
            .items()
            .iter()
            .all(|item| !matches!(item, TranscriptItem::Error(_))),
        "a transient reconnect is not a durable transcript error"
    );
}

#[test]
fn a_reconnect_notice_survives_the_snapshot_that_follows_it() {
    let mut s = opened();
    running(&mut s);
    reconnect(&mut s, Some(true)).expect("the restart is announced before the resync");

    // The transport sends RuntimeReconnected, then the resynced snapshot.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(),
        }),
    );

    assert!(s.runtime_connected);
    let notice = s
        .notification
        .expect("the resync must not wipe the warning");
    assert_eq!(
        notice.message,
        "刚才的任务已中断，部分操作可能已完成，请检查结果。"
    );
}

// ---------------------------------------------------------------------------
// Pending lifecycle: a person's decision settles the turn that proposed it.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Background-task recovery across a reconnect
// ---------------------------------------------------------------------------

fn background_record(
    task_id: &str,
    state: leveler_client_protocol::UiBackgroundTaskState,
    exit_code: Option<i32>,
) -> leveler_client_protocol::UiBackgroundTaskRecord {
    leveler_client_protocol::UiBackgroundTaskRecord {
        task_id: task_id.into(),
        call_id: Some("call-1".into()),
        program: "cargo".into(),
        args: vec!["test".into()],
        lifetime: Some("goal".into()),
        state,
        exit_code,
        output: String::new(),
        output_truncated: false,
        duration_ms: None,
    }
}

fn reconnect_with_background(
    mut state: AppState,
    records: Vec<leveler_client_protocol::UiBackgroundTaskRecord>,
    live: Vec<leveler_client_protocol::UiActiveBackgroundTask>,
) -> AppState {
    let mut snap = snapshot();
    snap.background_tasks = records;
    snap.active_background_tasks = live;
    reduce(
        &mut state,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );
    state
}

fn start_task(state: &mut AppState, task_id: &str) {
    reduce(
        state,
        Action::Runtime(RuntimeEvent::BackgroundTaskStarted {
            task_id: task_id.into(),
            program: "cargo".into(),
            args: vec!["test".into()],
            pid: None,
        }),
    );
}

/// The runtime died while the task ran. The record proves its boot is gone,
/// so the row survives as Lost; it never disappears and never reads completed.
#[test]
fn a_running_task_whose_boot_died_is_lost_not_dropped() {
    use leveler_tui::state::BackgroundOutcome;
    let mut s = opened();
    start_task(&mut s, "bg-1");
    let s = reconnect_with_background(
        s,
        vec![background_record(
            "bg-1",
            leveler_client_protocol::UiBackgroundTaskState::Lost,
            None,
        )],
        Vec::new(),
    );

    let chrome = s
        .background_task_labels
        .get("bg-1")
        .expect("a lost record must not be dropped");
    assert_eq!(chrome.outcome(), BackgroundOutcome::Lost);
    assert!(!chrome.is_running(), "lost is not running");
}

/// A running row the runtime no longer lists, with no durable record either,
/// is unknown — not a silent deletion.
#[test]
fn a_vanished_running_task_without_a_record_is_unknown() {
    use leveler_tui::state::BackgroundOutcome;
    let mut s = opened();
    start_task(&mut s, "bg-1");
    let s = reconnect_with_background(s, Vec::new(), Vec::new());

    let chrome = s.background_task_labels.get("bg-1").expect("not dropped");
    assert_eq!(chrome.outcome(), BackgroundOutcome::Unknown);
    assert!(!chrome.is_running());
}

/// Completion recorded while the client was away settles the retained row
/// with the durable exit code.
#[test]
fn a_completion_recorded_while_disconnected_settles_the_row() {
    use leveler_tui::state::BackgroundOutcome;
    let mut s = opened();
    start_task(&mut s, "bg-1");
    let s = reconnect_with_background(
        s,
        vec![background_record(
            "bg-1",
            leveler_client_protocol::UiBackgroundTaskState::Completed,
            Some(0),
        )],
        Vec::new(),
    );

    let chrome = s.background_task_labels.get("bg-1").unwrap();
    assert_eq!(chrome.outcome(), BackgroundOutcome::Completed);
    assert_eq!(chrome.exit_code, Some(0));
}

/// A client started after the crash never saw the task; an unresolved record
/// is restored rather than replayed as a fresh running task. Its run time is
/// unknown, not zero.
#[test]
fn an_unresolved_record_is_restored_after_a_client_restart() {
    use leveler_tui::state::BackgroundOutcome;
    let s = opened();
    let s = reconnect_with_background(
        s,
        vec![background_record(
            "bg-old",
            leveler_client_protocol::UiBackgroundTaskState::Lost,
            None,
        )],
        Vec::new(),
    );

    let chrome = s.background_task_labels.get("bg-old").expect("restored");
    assert_eq!(chrome.outcome(), BackgroundOutcome::Lost);
    assert!(!chrome.started_known, "no start was observed here");
    // The row's own clock is unknown; the renderer shows "—", never 0s.
    assert!(chrome.label.contains("cargo"), "{chrome:?}");
}

/// The activity page says the word, not just the glyph.
#[test]
fn the_activity_page_names_a_lost_task() {
    let s = opened();
    let mut s = reconnect_with_background(
        s,
        vec![background_record(
            "bg-old",
            leveler_client_protocol::UiBackgroundTaskState::Lost,
            None,
        )],
        Vec::new(),
    );
    s.activity_selected = Some(leveler_tui::activity::ActivityId::Background(
        "bg-old".into(),
    ));
    s.activity_open = Some(leveler_tui::activity::ActivityId::Background(
        "bg-old".into(),
    ));
    s.active_screen = Screen::Activity;

    let frame = rendered(&mut s, 90, 30);
    assert!(frame.contains("随后台进程中断"), "{frame}");
}

/// A repeated Started is a reconnect/replay fact: no second toast, and it
/// never revives a task that already settled.
#[test]
fn a_repeated_started_event_is_silent_and_never_revives_a_settled_task() {
    use leveler_tui::state::BackgroundOutcome;
    let mut s = opened();
    start_task(&mut s, "bg-1");
    s.notification = None;

    start_task(&mut s, "bg-1");
    assert!(
        s.notification.is_none(),
        "a repeated start must not re-toast"
    );

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::BackgroundTaskExited {
            task_id: "bg-1".into(),
            exit_code: Some(0),
            duration_ms: 5_000,
            ok: true,
            stopped: false,
            output: String::new(),
        }),
    );
    start_task(&mut s, "bg-1");
    assert_eq!(
        s.background_task_labels.get("bg-1").unwrap().outcome(),
        BackgroundOutcome::Completed,
        "a replay must not turn a settled task back into running"
    );
}

/// A live process reusing a legacy id does not erase the id's ambiguous
/// durable history, and no outcome is attributed to it.
#[test]
fn a_live_entry_with_an_ambiguous_durable_id_is_a_conflict() {
    use leveler_tui::state::BackgroundOutcome;
    let s = opened();
    let s = reconnect_with_background(
        s,
        vec![background_record(
            "bg-1",
            leveler_client_protocol::UiBackgroundTaskState::Conflict,
            None,
        )],
        vec![leveler_client_protocol::UiActiveBackgroundTask {
            task_id: "bg-1".into(),
            program: "cargo".into(),
            args: vec!["test".into()],
            elapsed_ms: 1_000,
            pid: None,
            ready_evidence: None,
            lifetime: Some("goal".into()),
        }],
    );

    let chrome = s.background_task_labels.get("bg-1").unwrap();
    assert_eq!(chrome.outcome(), BackgroundOutcome::Conflict);
    assert!(!chrome.is_running());
}

// ── Manual review (/review) ──────────────────────────────────────────────────

fn scope_facts(
    dirty: bool,
    upstream: Option<&str>,
    ahead: u32,
) -> leveler_client_protocol::UiReviewScopeFacts {
    let recommended = if dirty {
        Some(leveler_client_protocol::UiReviewScope::Workspace)
    } else {
        upstream
            .filter(|_| ahead > 0)
            .map(|base| leveler_client_protocol::UiReviewScope::Branch {
                base: base.to_string(),
            })
    };
    leveler_client_protocol::UiReviewScopeFacts {
        workspace: true,
        git: true,
        dirty,
        branch: Some("feature".into()),
        upstream: upstream.map(str::to_string),
        ahead,
        recommended,
        detail: None,
    }
}

fn review_summary(
    id: &str,
    status: leveler_client_protocol::UiReviewStatus,
) -> leveler_client_protocol::UiReviewSummary {
    leveler_client_protocol::UiReviewSummary {
        id: id.into(),
        session_id: SessionId::new("s1"),
        focus: "检查支付模块".into(),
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
        object: leveler_client_protocol::UiReviewObject {
            workspace: Some("/repo".into()),
            head: Some("abc123".into()),
            ..Default::default()
        },
        findings: vec![leveler_client_protocol::UiReviewFinding {
            id: "f-1".into(),
            title: "缺少 owner 过滤".into(),
            summary: "读取账单时没有按 owner 过滤".into(),
            dimension: None,
            severity: Some(leveler_client_protocol::UiReviewSeverity::P1),
            confidence: None,
            kind: "correctness".into(),
            source_child: String::new(),
            file: Some("src/billing.rs".into()),
            line: Some(42),
            symbol: None,
            evidence: None,
            impact: None,
            recommendation: None,
            reproduced: false,
            disposition: None,
            disposition_reason: None,
            duplicate_of: None,
            source_finding_id: None,
        }],
        verdict: leveler_client_protocol::UiReviewVerdict::default(),
        report: "审查完成：发现一个越权读取问题。".into(),
        final_message: String::new(),
    }
}

/// A bare `/review` never starts a review on its own. The picker opens at
/// once and the runtime is asked for the workspace's real Git facts, which is
/// what makes the preselection a fact rather than a guess.
#[test]
fn a_bare_review_opens_the_scope_picker_before_anything_runs() {
    let mut s = state();
    s.composer.replace("/review");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let [
        Effect::Send(ClientCommand::QueryReviewScopes {
            session_id,
            query_id,
        }),
    ] = &effects[..]
    else {
        panic!("expected one QueryReviewScopes, got {effects:?}");
    };
    assert_eq!(session_id, &s.session_id);
    assert_eq!(query_id, &s.review_scope_query);
    assert!(
        matches!(s.overlay, Some(Overlay::ReviewScopePicker(_))),
        "a bare /review always asks which object"
    );
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::Send(ClientCommand::RunReview { .. }))),
        "nothing may start before the person confirms a scope"
    );
}

/// The words after `/review` are the review focus, not a scope. They survive
/// the picker round trip and reach the reviewer verbatim.
#[test]
fn review_focus_is_carried_verbatim_through_the_scope_picker() {
    let mut s = state();
    s.composer.replace("/review 检查刚才的业务实现是否正确");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::QueryReviewScopes { .. })]
        ),
        "{effects:?}"
    );
    assert_eq!(
        s.review_scope_focus.as_deref(),
        Some("检查刚才的业务实现是否正确")
    );

    let query_id = s.review_scope_query.clone().expect("the facts query");
    let session_id = s.session_id.clone();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewScopesLoaded {
            query_id: Some(query_id),
            session_id,
            facts: scope_facts(true, None, 0),
        }),
    );
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let [Effect::Send(ClientCommand::RunReview { focus, scope, .. })] = &effects[..] else {
        panic!("expected one RunReview, got {effects:?}");
    };
    assert_eq!(focus, "检查刚才的业务实现是否正确");
    assert_eq!(*scope, leveler_client_protocol::UiReviewScope::Workspace);
}

/// A bare `/review` with nothing reviewable is a question, not an error: the
/// runtime asks which object, the client opens the existing picker, and the
/// words already typed survive the round trip.
#[test]
fn a_scope_question_opens_the_picker_and_keeps_the_focus() {
    let mut s = state();
    let session_id = s.session_id.clone();
    let effects = reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewScopeRequired {
            session_id: session_id.clone(),
            focus: "只看并发".into(),
        }),
    );
    assert!(matches!(s.overlay, Some(Overlay::ReviewScopePicker(_))));
    assert_eq!(s.notification, None, "a question is not an error");
    assert_eq!(s.review_scope_focus.as_deref(), Some("只看并发"));
    // The runtime's question and the picker's facts are one question: ask the
    // Git state so the recommendation is real.
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::QueryReviewScopes { session_id: asked, .. })]
                if asked == &session_id
        ),
        "{effects:?}"
    );

    let query_id = s.review_scope_query.clone().expect("the facts query");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewScopesLoaded {
            query_id: Some(query_id),
            session_id,
            facts: scope_facts(true, None, 0),
        }),
    );
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let [Effect::Send(ClientCommand::RunReview { focus, scope, .. })] = &effects[..] else {
        panic!("expected one RunReview, got {effects:?}");
    };
    assert_eq!(focus, "只看并发");
    assert_eq!(*scope, leveler_client_protocol::UiReviewScope::Workspace);
    assert_eq!(s.review_scope_focus, None);
}

/// A question from another session must not hijack this conversation's input.
#[test]
fn another_sessions_scope_question_is_ignored() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewScopeRequired {
            session_id: leveler_core::SessionId::new("other"),
            focus: String::new(),
        }),
    );
    assert!(s.overlay.is_none());
}

#[test]
fn review_scope_directives_are_structured_client_commands() {
    let mut s = state();
    s.composer
        .replace("/review @commit abc123 检查这次提交的授权");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let [Effect::Send(ClientCommand::RunReview { focus, scope, .. })] = &effects[..] else {
        panic!("expected one RunReview, got {effects:?}");
    };
    assert_eq!(focus, "检查这次提交的授权");
    assert_eq!(
        *scope,
        leveler_client_protocol::UiReviewScope::Commit {
            rev: "abc123".into()
        }
    );

    let mut s = state();
    s.composer
        .replace("/review @path src/a.rs,src/b.rs 检查边界");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let [Effect::Send(ClientCommand::RunReview { scope, .. })] = &effects[..] else {
        panic!("expected one RunReview, got {effects:?}");
    };
    assert_eq!(
        *scope,
        leveler_client_protocol::UiReviewScope::Paths {
            paths: vec!["src/a.rs".into(), "src/b.rs".into()]
        }
    );
}

#[test]
fn a_targetless_commit_review_is_refused_before_it_can_lie() {
    let mut s = state();
    s.composer.replace("/review @commit");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "{effects:?}");
    assert!(
        s.notification
            .as_ref()
            .is_some_and(|notice| notice.message.contains("用法")),
        "{:?}",
        s.notification
    );
}

/// D8: a report is reachable without a mouse. `/review report` names the
/// newest settled review's durable report; `/review report <id>` names one.
#[test]
fn slash_review_report_opens_the_latest_settled_report() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewStarted {
            review: review_summary("review-1", leveler_client_protocol::UiReviewStatus::Running),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewFinished {
            review: review_summary(
                "review-1",
                leveler_client_protocol::UiReviewStatus::Completed,
            ),
            report: None,
        }),
    );
    typed(&mut s, "/review report");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(ClientCommand::QueryReviewReport { review_id, .. })]
                if review_id == "review-1"
        ),
        "{effects:?}"
    );
}

#[test]
fn a_review_card_updates_in_place_instead_of_duplicating() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewStarted {
            review: review_summary("review-1", leveler_client_protocol::UiReviewStatus::Running),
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
    let mut finished = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    finished.counts = leveler_client_protocol::UiReviewCounts {
        p2: 1,
        ..Default::default()
    };
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewFinished {
            review: finished,
            report: None,
        }),
    );
    let cards: Vec<_> = s
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            TranscriptItem::Review(block) => Some(block),
            _ => None,
        })
        .collect();
    assert_eq!(cards.len(), 1);
    assert_eq!(
        cards[0].summary.status,
        leveler_client_protocol::UiReviewStatus::Completed
    );
    assert_eq!(cards[0].summary.counts.p2, 1);
}

#[test]
fn a_review_card_shows_the_real_investigations_it_launched() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewStarted {
            review: review_summary("review-1", leveler_client_protocol::UiReviewStatus::Running),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewProgress {
            review_id: "review-1".into(),
            active: true,
            input_tokens: 10,
            output_tokens: 2,
            cached_input_tokens: 4,
            tool: Some("read".into()),
            elapsed_ms: 120,
            investigations: vec![leveler_client_protocol::UiReviewInvestigation {
                id: "agent-1".into(),
                title: "订单状态生命周期".into(),
                role: "investigator".into(),
                state: leveler_client_protocol::UiReviewInvestigationState::Running,
                objective: Some("核对终止事实是否会被后续写入覆盖".into()),
                findings: 0,
                elapsed_ms: 0,
            }],
        }),
    );
    let card = s
        .transcript
        .items()
        .iter()
        .find_map(|item| match item {
            TranscriptItem::Review(block) => Some(block),
            _ => None,
        })
        .expect("review card");
    assert_eq!(card.investigations.len(), 1);
    assert_eq!(card.investigations[0].title, "订单状态生命周期");
    assert_eq!(
        card.investigations[0].state,
        leveler_client_protocol::UiReviewInvestigationState::Running
    );
}

#[test]
fn a_review_card_renders_the_investigations_the_runtime_reported() {
    let mut s = state();
    let mut summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    summary.investigations = vec![leveler_client_protocol::UiReviewInvestigation {
        id: "agent-1".into(),
        title: "订单状态生命周期".into(),
        role: "investigator".into(),
        state: leveler_client_protocol::UiReviewInvestigationState::Running,
        objective: Some("核对终止事实是否会被后续写入覆盖".into()),
        findings: 0,
        elapsed_ms: 0,
    }];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewStarted {
            review: review_summary("review-1", leveler_client_protocol::UiReviewStatus::Running),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewFinished {
            review: summary,
            report: None,
        }),
    );
    let screen = rendered(&mut s, 120, 40);
    assert!(
        screen.contains("订单状态生命周期"),
        "the investigation row is visible:\n{screen}"
    );
    assert!(
        screen.contains("独立调查"),
        "the review card names the section:\n{screen}"
    );
    assert!(
        screen.contains("进行中"),
        "the investigation row uses its own state word, not the review's:\n{screen}"
    );
}

/// An investigation's reported count is CANDIDATES, never the review's formal
/// finding count. The card must not lend the review's authority to a child's
/// proposal count.
#[test]
fn a_review_card_labels_investigation_counts_as_candidates() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewStarted {
            review: review_summary("review-1", leveler_client_protocol::UiReviewStatus::Running),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewFinished {
            review: {
                let mut summary = review_summary(
                    "review-1",
                    leveler_client_protocol::UiReviewStatus::Completed,
                );
                summary.investigations = vec![leveler_client_protocol::UiReviewInvestigation {
                    id: "agent-1".into(),
                    title: "权限调查者".into(),
                    role: "investigator".into(),
                    state: leveler_client_protocol::UiReviewInvestigationState::Completed,
                    objective: None,
                    findings: 2,
                    elapsed_ms: 1,
                }];
                summary
            },
            report: None,
        }),
    );
    let screen = rendered(&mut s, 120, 40);
    assert!(
        screen.contains("候选 2"),
        "the child's two findings are candidates:\n{screen}"
    );
    assert!(
        !screen.contains("正式 Finding 2"),
        "a child's proposals must not be labelled formal findings:\n{screen}"
    );
}

#[test]
fn review_history_is_idempotent_by_durable_id() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewStarted {
            review: review_summary("review-1", leveler_client_protocol::UiReviewStatus::Running),
        }),
    );
    let query = leveler_client_protocol::CommandId::new("q1");
    s.review_history_query = Some(query.clone());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewHistoryLoaded {
            query_id: Some(query),
            reviews: vec![review_summary(
                "review-1",
                leveler_client_protocol::UiReviewStatus::Completed,
            )],
            reports: Vec::new(),
            delivered: Vec::new(),
        }),
    );
    let cards = s
        .transcript
        .items()
        .iter()
        .filter(|item| matches!(item, TranscriptItem::Review(_)))
        .count();
    assert_eq!(cards, 1, "history must update the live card, not add one");
}

#[test]
fn review_cancel_targets_the_running_review_by_durable_id() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewStarted {
            review: review_summary(
                "review-running",
                leveler_client_protocol::UiReviewStatus::Running,
            ),
        }),
    );
    s.composer.replace("/review cancel");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let [
        Effect::Send(ClientCommand::CancelReview {
            review_id,
            session_id: _,
        }),
    ] = &effects[..]
    else {
        panic!("expected one CancelReview, got {effects:?}");
    };
    assert_eq!(review_id, "review-running");
}

#[test]
fn a_settled_review_card_renders_counts_and_the_report_entry() {
    let mut s = state();
    let mut summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    summary.counts = leveler_client_protocol::UiReviewCounts {
        p1: 2,
        p3: 1,
        pending_candidates: 2,
        observations: 1,
        ..Default::default()
    };
    summary.report_stale = true;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewStarted {
            review: review_summary("review-1", leveler_client_protocol::UiReviewStatus::Running),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewFinished {
            review: summary,
            report: None,
        }),
    );
    let screen = rendered(&mut s, 110, 30);
    assert!(screen.contains("审查完成"), "{screen}");
    assert!(screen.contains("P1 2"), "{screen}");
    assert!(screen.contains("查看报告"), "{screen}");
    assert!(screen.contains("未修改源码"), "{screen}");
    assert!(
        screen.contains("待核对候选 2"),
        "undecided candidates are counted separately: {screen}"
    );
    assert!(
        screen.contains("观察 1"),
        "an observation is named as an observation: {screen}"
    );
    assert!(
        screen.contains("报告提交后仍收到新证据"),
        "a stale report says so on the card: {screen}"
    );
}

/// The settlement is a new conversation entry at the bottom, rendered by the
/// ordinary assistant Markdown path. The execution card above stays an
/// execution record: no second folded copy, no page to open.
#[test]
fn a_finished_review_renders_its_durable_report_in_the_conversation() {
    let mut s = state();
    let summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewStarted {
            review: review_summary("review-1", leveler_client_protocol::UiReviewStatus::Running),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewFinished {
            review: summary.clone(),
            report: Some(Box::new(review_report(summary))),
        }),
    );
    assert_eq!(
        s.active_screen,
        Screen::Conversation,
        "a settled review must not take the reader off the conversation"
    );
    assert!(
        s.transcript.has_review_result("review-1"),
        "the report is a conversation entry, not a card update"
    );
    assert!(
        s.transcript
            .review("review-1")
            .is_some_and(|card| card.report_delivered),
        "the execution card knows its result is already below"
    );
    let screen = rendered(&mut s, 110, 60);
    assert!(screen.contains("审查 Agent"), "{screen}");
    assert!(
        screen.contains("缺少 owner 过滤"),
        "the formal finding is rendered from the durable report: {screen}"
    );
    assert!(
        screen.contains("审查完成：发现一个越权读取问题。"),
        "the reviewer's prose is rendered verbatim: {screen}"
    );
    assert!(
        !screen.contains("点击折叠") && !screen.contains("点击展开"),
        "a delivered report is never folded: {screen}"
    );
    assert!(
        !screen.contains("查看报告"),
        "a delivered report does not also advertise the separate page: {screen}"
    );
}

#[test]
fn a_repeated_terminal_without_a_report_does_not_erase_the_delivered_report() {
    let mut s = state();
    let summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewFinished {
            review: summary.clone(),
            report: Some(Box::new(review_report(summary.clone()))),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewFinished {
            review: summary,
            report: None,
        }),
    );
    let results = s
        .transcript
        .items()
        .iter()
        .filter(|item| matches!(item, TranscriptItem::ReviewResult(_)))
        .count();
    assert_eq!(
        results, 1,
        "a duplicate terminal must not add a second entry"
    );
    let screen = rendered(&mut s, 110, 60);
    assert!(
        screen.contains("缺少 owner 过滤"),
        "a duplicate settlement that fetched no report is not a retraction: {screen}"
    );
}

/// A review terminal is a conversation fact, not a turn boundary. It must
/// not truncate, demote, or replace an answer that is still streaming. The
/// report waits for the answer to close, then lands after it.
#[test]
fn a_settling_review_does_not_interrupt_a_streaming_answer() {
    let mut s = state();
    let id = MessageId::new("answer-1");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: id.clone(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: id.clone(),
            delta: "前半段。".into(),
        }),
    );
    let summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewFinished {
            review: summary.clone(),
            report: Some(Box::new(review_report(summary))),
        }),
    );
    assert!(
        !s.transcript
            .items()
            .iter()
            .any(|item| matches!(item, TranscriptItem::ReviewResult(_))),
        "the report must not enter the timeline while the answer is open"
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: id.clone(),
            delta: "后半段。".into(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageCompleted { message_id: id }),
    );
    let items = s.transcript.items();
    let answer_index = items
        .iter()
        .position(|item| matches!(item, TranscriptItem::Assistant(_)))
        .expect("the streaming answer is still the conversation's answer");
    let result_index = items
        .iter()
        .position(|item| matches!(item, TranscriptItem::ReviewResult(_)))
        .expect("the settled report is delivered at the boundary");
    let answer = match &items[answer_index] {
        TranscriptItem::Assistant(block) => block,
        _ => unreachable!(),
    };
    assert_eq!(answer.text, "前半段。后半段。");
    assert!(answer.done);
    assert!(
        result_index > answer_index,
        "the report lands after the answer, never inside it"
    );
}

/// A row written before result messages existed has no settlement notice, so
/// the history answer keeps the legacy inline report. It is never dressed up
/// as a delivered conversation result.
#[test]
fn a_legacy_review_row_keeps_its_inline_report_from_the_history_answer() {
    let mut s = state();
    let query = leveler_client_protocol::CommandId::new("q1");
    s.review_history_query = Some(query.clone());
    let summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewHistoryLoaded {
            query_id: Some(query),
            reviews: vec![summary.clone()],
            reports: vec![review_report(summary)],
            delivered: Vec::new(),
        }),
    );
    let screen = rendered(&mut s, 110, 60);
    assert!(
        screen.contains("缺少 owner 过滤"),
        "a resumed session shows the same report body: {screen}"
    );
    assert!(
        screen.contains("f-1 · P1"),
        "a resumed session keeps the same durable finding id: {screen}"
    );
}

#[test]
fn review_history_restores_the_durable_elapsed_time() {
    let mut s = state();
    let query = leveler_client_protocol::CommandId::new("q1");
    s.review_history_query = Some(query.clone());
    let mut summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    summary.finished_at = Some("2026-11-16T00:01:19Z".into());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewHistoryLoaded {
            query_id: Some(query),
            reviews: vec![summary],
            reports: Vec::new(),
            delivered: Vec::new(),
        }),
    );
    let screen = rendered(&mut s, 110, 60);
    assert!(
        screen.contains("1m 19s"),
        "a resumed card shows the durable wall time, not a live-only zero: {screen}"
    );
}

/// The delivered result has no fold at all: a long report scrolls like a long
/// answer. The legacy inline card (a row written before result messages) keeps
/// its two-state fold so an old conversation stays readable.
#[test]
fn a_delivered_report_is_never_folded_but_a_legacy_card_still_folds() {
    let mut s = state();
    let mut summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    summary.counts = leveler_client_protocol::UiReviewCounts {
        p1: 1,
        ..Default::default()
    };
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewFinished {
            review: summary.clone(),
            report: Some(Box::new(review_report(summary.clone()))),
        }),
    );
    assert!(
        !s.transcript.toggle_review_report("review-1"),
        "the result entry has no fold"
    );
    let screen = rendered(&mut s, 110, 60);
    assert!(screen.contains("缺少 owner 过滤"), "{screen}");
    assert!(
        !screen.contains("点击展开") && !screen.contains("点击折叠"),
        "{screen}"
    );

    // A row that predates result delivery has no result entry, so the report
    // stays on its card and the card keeps its fold.
    let mut legacy = state();
    let query = leveler_client_protocol::CommandId::new("q1");
    legacy.review_history_query = Some(query.clone());
    let mut summary = review_summary(
        "review-legacy",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    summary.counts = leveler_client_protocol::UiReviewCounts {
        p1: 1,
        ..Default::default()
    };
    let report = review_report(summary.clone());
    reduce(
        &mut legacy,
        Action::Runtime(RuntimeEvent::ReviewHistoryLoaded {
            query_id: Some(query),
            reviews: vec![summary],
            reports: vec![report],
            delivered: Vec::new(),
        }),
    );
    assert!(legacy.transcript.toggle_review_report("review-legacy"));
    let folded = rendered(&mut legacy, 110, 60);
    assert!(!folded.contains("缺少 owner 过滤"), "{folded}");
    assert!(folded.contains("点击展开"), "{folded}");
    assert!(folded.contains("P1 1"), "{folded}");
    assert!(legacy.transcript.toggle_review_report("review-legacy"));
    let open = rendered(&mut legacy, 110, 60);
    assert!(open.contains("缺少 owner 过滤"), "{open}");
}

/// One execution, one running projection. A live review draws no card of its
/// own; its native sub-agent row carries the execution, under the same id.
#[test]
fn a_running_review_leaves_the_execution_to_its_native_child() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewStarted {
            review: review_summary("review-1", leveler_client_protocol::UiReviewStatus::Running),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewProgress {
            review_id: "review-1".into(),
            active: true,
            input_tokens: 0,
            output_tokens: 0,
            cached_input_tokens: 0,
            tool: Some("read".into()),
            elapsed_ms: 65_000,
            investigations: Vec::new(),
        }),
    );
    let screen = rendered(&mut s, 110, 30);
    // A client that has only the review event (a reconnect mid-run) still
    // learns the review is running: nothing else would tell it.
    assert!(screen.contains("审查 Agent"), "{screen}");
    assert!(screen.contains("审查中"), "{screen}");

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SubAgentUpdated {
            id: "review-1".into(),
            nickname: "Reviewer".into(),
            role: "reviewer".into(),
            title: Some("当前工作区变更".into()),
            done: false,
            ok: false,
            detail: "检查并发".into(),
            profile_id: Some("reviewer".into()),
            profile_role: Some("reviewer".into()),
            read_only: true,
            agent: None,
            contribution: None,
            outcome: None,
            stop: None,
            limit: None,
            background: Some(true),
            scope: Vec::new(),
        }),
    );
    let screen = rendered(&mut s, 110, 30);
    // The child row itself is `审查 Agent · Reviewer` (role · nickname); the
    // review card must not also be there.
    assert!(screen.contains("审查 Agent · Reviewer"), "{screen}");
    assert!(screen.contains("当前工作区变更"), "{screen}");
    // The card's own running head is gone; only the child row (and the status
    // strip that projects the same row) remains.
    assert!(!screen.contains("审查中"), "{screen}");
}

#[test]
fn the_report_page_renders_findings_and_the_reviewer_report() {
    let mut s = state();
    let mut summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    summary.investigations = vec![leveler_client_protocol::UiReviewInvestigation {
        id: "agent-1".into(),
        title: "权限调查者".into(),
        role: "investigator".into(),
        state: leveler_client_protocol::UiReviewInvestigationState::Completed,
        objective: Some("核对账单接口的归属校验".into()),
        findings: 1,
        elapsed_ms: 1000,
    }];
    s.review_report = Some(leveler_client_protocol::UiReviewReport {
        summary,
        object: leveler_client_protocol::UiReviewObject {
            workspace: Some("/repo".into()),
            head: Some("abc123".into()),
            dirty: true,
            ..Default::default()
        },
        findings: vec![leveler_client_protocol::UiReviewFinding {
            id: "f-1".into(),
            title: "缺少 owner 过滤".into(),
            summary: "读取账单时没有按 owner 过滤".into(),
            dimension: Some(leveler_client_protocol::UiReviewDimension::Security),
            severity: Some(leveler_client_protocol::UiReviewSeverity::P1),
            confidence: Some(leveler_client_protocol::UiReviewConfidence::High),
            kind: "correctness".into(),
            source_child: "agent-1".into(),
            file: Some("src/billing.rs".into()),
            line: Some(42),
            symbol: None,
            evidence: Some("src/billing.rs:42".into()),
            impact: Some("跨租户读取".into()),
            recommendation: Some("按 owner 过滤".into()),
            reproduced: false,
            disposition: None,
            disposition_reason: None,
            duplicate_of: None,
            source_finding_id: None,
        }],
        final_message: String::new(),
        verdict: leveler_client_protocol::UiReviewVerdict {
            conclusion: Some(leveler_client_protocol::UiReviewConclusion::IssuesFound),
            coverage: vec![leveler_client_protocol::UiReviewCoverage {
                dimension: leveler_client_protocol::UiReviewDimension::Security,
                status: leveler_client_protocol::UiReviewCoverageStatus::Partial,
                scope: Some("账单读取".into()),
                evidence_refs: vec!["src/billing.rs:42".into()],
                limitations: Some("没有真实数据库".into()),
            }],
            limitations: vec![leveler_client_protocol::UiReviewLimitation {
                source: leveler_client_protocol::UiReviewLimitationSource::Runtime,
                kind: leveler_client_protocol::UiReviewLimitationKind::ToolCapability,
                detail: "审查者没有命令工具".into(),
            }],
        },
        report: "审查完成：发现一个越权读取问题。".into(),
    });
    s.active_screen = Screen::Review;
    let screen = rendered(&mut s, 110, 60);
    assert!(screen.contains("检查"), "{screen}");
    assert!(screen.contains("审查"), "{screen}");
    assert!(screen.contains("结论"), "{screen}");
    assert!(screen.contains("发现问题"), "{screen}");
    assert!(screen.contains("覆盖"), "{screen}");
    assert!(screen.contains("安全: 部分审查"), "{screen}");
    assert!(screen.contains("限制"), "{screen}");
    assert!(screen.contains("运行时/工具能力"), "{screen}");
    assert!(screen.contains("缺少 owner 过滤"), "{screen}");
    assert!(
        screen.contains("f-1 · P1"),
        "the formal finding shows its durable identity: {screen}"
    );
    assert!(
        screen.contains("ID 来自本次审查的持久化 Finding 记录"),
        "the prose is labelled as narrative, not an identity source: {screen}"
    );
    assert!(screen.contains("src/billing.rs:42"), "{screen}");
    assert!(screen.contains("跨租户读取"), "{screen}");
    assert!(
        screen.contains("来源：权限调查者"),
        "the finding source names the investigation, not its raw id: {screen}"
    );
    assert!(!screen.contains("来源：agent-1"), "{screen}");
    for _ in 0..20 {
        reduce(&mut s, key(KeyCode::PageDown));
    }
    let bottom = rendered(&mut s, 110, 60);
    assert!(
        bottom.contains("审查完成：发现一个越权读取问题。"),
        "{bottom}"
    );
}

#[test]
fn a_session_review_does_not_eat_its_focus_as_a_session_id() {
    let mut s = state();
    s.composer
        .replace("/review @session 分析 Agent 为什么提前停止");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let [Effect::Send(ClientCommand::RunReview { focus, scope, .. })] = &effects[..] else {
        panic!("expected one RunReview, got {effects:?}");
    };
    assert_eq!(focus, "分析 Agent 为什么提前停止");
    assert_eq!(
        *scope,
        leveler_client_protocol::UiReviewScope::Session { session_id: None }
    );

    let mut s = state();
    s.composer
        .replace("/review @session 2df684d7-ba79-479a-8610-e0641c6b3e43 分析为什么提前停止");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let [Effect::Send(ClientCommand::RunReview { focus, scope, .. })] = &effects[..] else {
        panic!("expected one RunReview, got {effects:?}");
    };
    assert_eq!(focus, "分析为什么提前停止");
    assert_eq!(
        *scope,
        leveler_client_protocol::UiReviewScope::Session {
            session_id: Some(SessionId::new("2df684d7-ba79-479a-8610-e0641c6b3e43"))
        }
    );
}

fn review_finding(
    id: &str,
    title: &str,
    disposition: Option<leveler_client_protocol::UiReviewFindingDisposition>,
) -> leveler_client_protocol::UiReviewFinding {
    leveler_client_protocol::UiReviewFinding {
        id: id.into(),
        title: title.into(),
        summary: format!("summary {id}"),
        dimension: Some(leveler_client_protocol::UiReviewDimension::Security),
        severity: Some(leveler_client_protocol::UiReviewSeverity::P1),
        confidence: Some(leveler_client_protocol::UiReviewConfidence::High),
        kind: "correctness".into(),
        source_child: "agent-1".into(),
        file: Some("src/billing.rs".into()),
        line: Some(42),
        symbol: None,
        evidence: Some("src/billing.rs:42".into()),
        impact: None,
        recommendation: None,
        reproduced: false,
        disposition,
        disposition_reason: None,
        duplicate_of: None,
        source_finding_id: Some("f-9".into()),
    }
}

/// The report page separates the Lead's formal findings from candidate,
/// rejected and duplicate records. A rejected candidate is history, not a
/// defect; a pending one is labelled as unresolved.
#[test]
fn the_report_page_separates_formal_findings_from_candidated_records() {
    let mut s = state();
    let mut summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    summary.counts = leveler_client_protocol::UiReviewCounts {
        p1: 1,
        pending_candidates: 1,
        ..Default::default()
    };
    summary.investigations = vec![leveler_client_protocol::UiReviewInvestigation {
        id: "agent-1".into(),
        title: "权限调查者".into(),
        role: "investigator".into(),
        state: leveler_client_protocol::UiReviewInvestigationState::Completed,
        objective: None,
        findings: 3,
        elapsed_ms: 1000,
    }];
    let mut formal = review_finding("f-1", "正式采纳的缺陷", None);
    formal.disposition = Some(leveler_client_protocol::UiReviewFindingDisposition::Adopted);
    let mut candidate = review_finding(
        "f-2",
        "尚未裁决的候选",
        Some(leveler_client_protocol::UiReviewFindingDisposition::Candidate),
    );
    candidate.source_finding_id = Some("c-2".into());
    let mut rejected = review_finding(
        "f-3",
        "被否定的候选",
        Some(leveler_client_protocol::UiReviewFindingDisposition::Rejected),
    );
    rejected.disposition_reason = Some("上层已按 owner 过滤".into());
    let mut duplicate = review_finding(
        "f-4",
        "重复根因",
        Some(leveler_client_protocol::UiReviewFindingDisposition::Duplicate),
    );
    duplicate.duplicate_of = Some("f-1".into());
    s.review_report = Some(leveler_client_protocol::UiReviewReport {
        summary,
        object: leveler_client_protocol::UiReviewObject::default(),
        findings: vec![formal, candidate, rejected, duplicate],
        final_message: String::new(),
        verdict: leveler_client_protocol::UiReviewVerdict::default(),
        report: "正式报告正文".into(),
    });
    s.active_screen = Screen::Review;
    let screen = rendered(&mut s, 120, 80);
    assert!(screen.contains("正式采纳的缺陷"), "{screen}");
    assert!(
        screen.contains("f-1 · P1"),
        "the formal finding shows its durable id: {screen}"
    );
    assert!(
        screen.contains("ID 来自本次审查的持久化 Finding 记录"),
        "{screen}"
    );
    assert!(screen.contains("已采纳"), "{screen}");
    assert!(screen.contains("候选与裁决"), "{screen}");
    assert!(screen.contains("候选 · 未裁决"), "{screen}");
    assert!(screen.contains("尚未裁决的候选"), "{screen}");
    assert!(screen.contains("已否定"), "{screen}");
    assert!(screen.contains("被否定的候选"), "{screen}");
    assert!(screen.contains("裁决依据：上层已按 owner 过滤"), "{screen}");
    assert!(screen.contains("重复 · 合并到 f-1"), "{screen}");
}

/// Formal ids may be gapped. The page renders the durable ids exactly as
/// recorded, keeps candidate ids in their own section, and does not rewrite a
/// historical narrative that cites a conflicting id.
#[test]
fn the_report_page_keeps_gapped_formal_ids_and_narrative_separate() {
    let mut s = state();
    let summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    let mut first = review_finding(
        "f-1",
        "第一条正式发现",
        Some(leveler_client_protocol::UiReviewFindingDisposition::Adopted),
    );
    first.severity = Some(leveler_client_protocol::UiReviewSeverity::P0);
    let mut duplicate = review_finding(
        "f-3",
        "重复候选",
        Some(leveler_client_protocol::UiReviewFindingDisposition::Duplicate),
    );
    duplicate.duplicate_of = Some("f-1".into());
    let mut last = review_finding(
        "f-4",
        "第二条正式发现",
        Some(leveler_client_protocol::UiReviewFindingDisposition::Adopted),
    );
    last.severity = Some(leveler_client_protocol::UiReviewSeverity::P1);
    s.review_report = Some(leveler_client_protocol::UiReviewReport {
        summary,
        object: leveler_client_protocol::UiReviewObject::default(),
        findings: vec![first, duplicate, last],
        final_message: String::new(),
        verdict: leveler_client_protocol::UiReviewVerdict::default(),
        report: "### f-3（历史正文里的冲突编号）".into(),
    });
    s.active_screen = Screen::Review;
    let screen = rendered(&mut s, 120, 80);
    assert!(screen.contains("f-1 · P0"), "{screen}");
    assert!(
        screen.contains("f-4 · P1"),
        "the gap is preserved, not renumbered: {screen}"
    );
    assert!(screen.contains("重复 · 合并到 f-1"), "{screen}");
    assert!(
        screen.contains("(f-3)"),
        "the candidate keeps its own id in its own section: {screen}"
    );
    assert!(
        screen.contains("f-3（历史正文里的冲突编号）"),
        "the historical narrative is shown verbatim, never rewritten: {screen}"
    );
    assert!(
        screen.contains("ID 来自本次审查的持久化 Finding 记录"),
        "the page says which region carries identity: {screen}"
    );
}

/// A review with no formal report labels the absence and shows the last
/// message separately. The message is never presented as the report.
#[test]
fn the_report_page_labels_a_missing_or_legacy_report() {
    let mut s = state();
    let mut summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    summary.report_source = leveler_client_protocol::UiReviewReportSource::None;
    s.review_report = Some(leveler_client_protocol::UiReviewReport {
        summary,
        object: leveler_client_protocol::UiReviewObject::default(),
        findings: Vec::new(),
        final_message: "这是最后一条说明。".into(),
        verdict: leveler_client_protocol::UiReviewVerdict::default(),
        report: String::new(),
    });
    s.active_screen = Screen::Review;
    let screen = rendered(&mut s, 120, 60);
    assert!(screen.contains("未提交正式报告"), "{screen}");
    assert!(screen.contains("最后一条说明（不是正式报告）"), "{screen}");
    assert!(screen.contains("这是最后一条说明。"), "{screen}");

    let mut s = state();
    let mut summary = review_summary(
        "review-2",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    summary.report_source = leveler_client_protocol::UiReviewReportSource::Legacy;
    s.review_report = Some(leveler_client_protocol::UiReviewReport {
        summary,
        object: leveler_client_protocol::UiReviewObject::default(),
        findings: Vec::new(),
        final_message: String::new(),
        verdict: leveler_client_protocol::UiReviewVerdict::default(),
        report: "旧版最后消息".into(),
    });
    s.active_screen = Screen::Review;
    let screen = rendered(&mut s, 120, 60);
    assert!(screen.contains("旧版报告"), "{screen}");
    assert!(screen.contains("旧版最后消息"), "{screen}");
}

/// D17: legacy slash-command feedback is localized, not hardcoded Chinese.
/// The same command under the same state must produce the locale's text.
#[test]
fn legacy_command_feedback_follows_the_ui_locale() {
    let mut en = opened();
    en.locale = leveler_tui::Locale::En;
    typed(&mut en, "/attach");
    reduce(&mut en, key(KeyCode::Enter));
    assert_eq!(
        en.notification.as_ref().map(|n| n.message.as_str()),
        Some(leveler_tui::Locale::En.text().attach_usage),
        "English locale must not show the Chinese usage line"
    );

    let mut zh = opened();
    typed(&mut zh, "/attach");
    reduce(&mut zh, key(KeyCode::Enter));
    assert_eq!(
        zh.notification.as_ref().map(|n| n.message.as_str()),
        Some(leveler_tui::Locale::Zh.text().attach_usage)
    );
}

/// A turn ending says nothing about a session-level review. The reviewer's
/// row must stay live until the review itself settles, or a normal
/// conversation would make a running review look like a lost child.
#[test]
fn a_turn_end_does_not_settle_a_session_level_review_child() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewStarted {
            review: review_summary("review-1", leveler_client_protocol::UiReviewStatus::Running),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SubAgentUpdated {
            id: "review-1".into(),
            nickname: "Reviewer".into(),
            role: "reviewer".into(),
            title: Some("当前工作区变更".into()),
            done: false,
            ok: false,
            detail: "检查并发".into(),
            profile_id: Some("reviewer".into()),
            profile_role: Some("reviewer".into()),
            read_only: true,
            agent: None,
            contribution: None,
            outcome: None,
            stop: None,
            limit: None,
            background: Some(true),
            scope: Vec::new(),
        }),
    );
    // A normal turn ends while the review is still running.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnIncomplete {
            reason: "用户问题已结束".into(),
        }),
    );
    let child = s
        .transcript
        .items()
        .iter()
        .find_map(|item| match item {
            leveler_tui::transcript::TranscriptItem::SubAgent(block) if block.id == "review-1" => {
                Some(block)
            }
            _ => None,
        })
        .expect("the reviewer row exists");
    assert_eq!(
        child.status,
        leveler_tui::transcript::ToolStatus::Running,
        "the review outlives the turn"
    );
    assert!(!child.unreported, "it did not lose a terminal");
    assert!(
        s.team.children.iter().any(|c| c.id == "review-1"
            && matches!(
                c.status,
                leveler_tui::multi_agent::ChildStatus::Running
                    | leveler_tui::multi_agent::ChildStatus::Waiting
            )),
        "the roster keeps it live: {:?}",
        s.team.children
    );
}

/// A reviewer's independent investigations belong to the review, not to the
/// turn that happened to be open while they ran. The UI only knows that
/// through the review's own investigation list, so a turn ending must consult
/// it: two running investigators were painted `未收到结束状态` while they were
/// still spending model calls.
#[test]
fn a_turn_end_keeps_a_live_reviews_investigators_running() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewStarted {
            review: review_summary("review-1", leveler_client_protocol::UiReviewStatus::Running),
        }),
    );
    for (id, nickname, role) in [
        ("review-1", "Reviewer", "reviewer"),
        ("inv-1", "Euclid", "investigator"),
        ("inv-2", "Newton", "investigator"),
    ] {
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::SubAgentUpdated {
                id: id.into(),
                nickname: nickname.into(),
                role: role.into(),
                title: Some(format!("{nickname} 的调查")),
                done: false,
                ok: false,
                detail: "核对读取路径".into(),
                profile_id: None,
                profile_role: None,
                read_only: true,
                agent: None,
                contribution: None,
                outcome: None,
                stop: None,
                limit: None,
                background: Some(true),
                scope: Vec::new(),
            }),
        );
    }
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewProgress {
            review_id: "review-1".into(),
            active: true,
            input_tokens: 0,
            output_tokens: 0,
            cached_input_tokens: 0,
            tool: Some("git_history".into()),
            elapsed_ms: 74_000,
            investigations: vec![
                leveler_client_protocol::UiReviewInvestigation {
                    id: "inv-1".into(),
                    title: "Euclid 的调查".into(),
                    role: "investigator".into(),
                    state: leveler_client_protocol::UiReviewInvestigationState::Running,
                    objective: None,
                    findings: 0,
                    elapsed_ms: 40_000,
                },
                leveler_client_protocol::UiReviewInvestigation {
                    id: "inv-2".into(),
                    title: "Newton 的调查".into(),
                    role: "investigator".into(),
                    state: leveler_client_protocol::UiReviewInvestigationState::Running,
                    objective: None,
                    findings: 0,
                    elapsed_ms: 40_000,
                },
            ],
        }),
    );

    // A normal question ends while the review and both investigations run.
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnIncomplete {
            reason: "用户问题已结束".into(),
        }),
    );

    for id in ["review-1", "inv-1", "inv-2"] {
        let block = s
            .transcript
            .items()
            .iter()
            .find_map(|item| match item {
                leveler_tui::transcript::TranscriptItem::SubAgent(block) if block.id == id => {
                    Some(block)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{id} row exists"));
        assert_eq!(
            block.status,
            leveler_tui::transcript::ToolStatus::Running,
            "{id} is still running and must not be settled by the turn"
        );
        assert!(!block.unreported, "{id} did not lose a terminal");
    }
    assert_eq!(
        s.team.active().count(),
        3,
        "the roster counts the reviewer and both investigations: {:?}",
        s.team.children
    );
}

/// An `unreported` row is an absent terminal, never a verdict. When the
/// runtime reports live progress for that child afterwards, the projection
/// must reopen it: a working agent painted as a lost one is the failure this
/// whole surface exists to avoid.
#[test]
fn a_late_progress_report_reopens_an_unreported_child() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SubAgentUpdated {
            id: "c1".into(),
            nickname: "Euclid".into(),
            role: "explorer".into(),
            title: Some("检查调用链".into()),
            done: false,
            ok: false,
            detail: "检查调用链".into(),
            profile_id: None,
            profile_role: None,
            read_only: true,
            agent: None,
            contribution: None,
            outcome: None,
            stop: None,
            limit: None,
            background: None,
            scope: Vec::new(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::TurnIncomplete {
            reason: "用户问题已结束".into(),
        }),
    );
    let block = s
        .transcript
        .items()
        .iter()
        .find_map(|item| match item {
            leveler_tui::transcript::TranscriptItem::SubAgent(block) if block.id == "c1" => {
                Some(block)
            }
            _ => None,
        })
        .expect("the child row exists");
    assert!(block.unreported, "no terminal reached the view");

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SubAgentProgress {
            id: "c1".into(),
            active: true,
            input_tokens: 900,
            output_tokens: 40,
            cached_input_tokens: 300,
        }),
    );
    let block = s
        .transcript
        .items()
        .iter()
        .find_map(|item| match item {
            leveler_tui::transcript::TranscriptItem::SubAgent(block) if block.id == "c1" => {
                Some(block)
            }
            _ => None,
        })
        .expect("the child row exists");
    assert!(!block.unreported, "live progress disproves 'lost'");
    assert_eq!(block.status, leveler_tui::transcript::ToolStatus::Running);
    assert_eq!(
        s.team.children[0].status,
        leveler_tui::multi_agent::ChildStatus::Running
    );
}

/// A review is asked for at one point and answers at another. The execution
/// card stays where the request was made; the formal report is a NEW entry at
/// the position where the review finished. A review that settled after three
/// more turns must produce a row the reader can see, not only update a card
/// hundreds of lines above them.
#[test]
fn a_settled_review_delivers_a_new_result_where_it_finished() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewStarted {
            review: review_summary("review-1", leveler_client_protocol::UiReviewStatus::Running),
        }),
    );
    let card_index = s.transcript.items().len() - 1;
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserMessageAdded {
            message: UiMessage {
                id: MessageId::new("u1"),
                role: UiRole::User,
                text: "这段时间先看下项目结构".into(),
                ordinal: None,
                kind: None,
                images: 0,
                image_refs: Vec::new(),
            },
        }),
    );
    let mut settled = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    settled.finished_at = Some("2026-11-18T07:44:33Z".into());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewFinished {
            review: settled.clone(),
            report: Some(Box::new(review_report(settled))),
        }),
    );

    let items = s.transcript.items();
    assert!(
        matches!(&items[card_index], TranscriptItem::Review(block) if block.summary.id == "review-1"),
        "the execution card keeps its request position: {items:#?}"
    );
    let last = items.last().expect("the conversation has items");
    assert!(
        matches!(last, TranscriptItem::ReviewResult(block) if block.summary.id == "review-1"),
        "the formal report is the newest conversation entry, got {last:?}"
    );
    assert_eq!(
        s.transcript
            .reviews()
            .filter(|block| block.summary.id == "review-1")
            .count(),
        1,
        "one review has one execution card"
    );
    assert_eq!(
        items
            .iter()
            .filter(|item| matches!(item, TranscriptItem::ReviewResult(_)))
            .count(),
        1,
        "one review has one delivered report"
    );
}

/// The scope picker's rows, at the moment the person sees them.
fn review_scope_rows(s: &AppState) -> Vec<(String, bool, bool, Option<String>, Option<String>)> {
    match &s.overlay {
        Some(Overlay::ReviewScopePicker(model)) => model
            .visible_rows()
            .into_iter()
            .map(|(_, option, focused)| {
                (
                    option.key.clone(),
                    option.recommended,
                    focused,
                    option.description.clone(),
                    option.disabled_reason.clone(),
                )
            })
            .collect(),
        other => panic!("expected the scope picker, got {other:?}"),
    }
}

fn focused_scope(s: &AppState) -> String {
    review_scope_rows(s)
        .into_iter()
        .find(|(_, _, focused, _, _)| *focused)
        .map(|(key, ..)| key)
        .expect("a focused scope row")
}

/// A clean branch with commits over its recorded upstream is the honest
/// default, and the row names that exact comparison. The client never assumes
/// `origin/main`; the runtime read it from the branch's own Git config.
#[test]
fn a_clean_branch_ahead_of_its_upstream_preselects_the_branch() {
    let mut s = state();
    s.composer.replace("/review");
    let _ = reduce(&mut s, key(KeyCode::Enter));
    let query_id = s.review_scope_query.clone().expect("the facts query");
    let session_id = s.session_id.clone();
    // The baseline picker says it is still reading; no row pretends to know.
    let rows = review_scope_rows(&s);
    let branch = rows.iter().find(|(key, ..)| key == "branch").unwrap();
    assert!(branch.4.is_some(), "the branch row is not confirmable yet");

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewScopesLoaded {
            query_id: Some(query_id),
            session_id,
            facts: scope_facts(false, Some("origin/main"), 4),
        }),
    );
    let rows = review_scope_rows(&s);
    let branch = rows.iter().find(|(key, ..)| key == "branch").unwrap();
    assert!(branch.1, "the branch row is recommended: {rows:?}");
    assert!(
        branch
            .3
            .as_deref()
            .is_some_and(|text| text.contains("origin/main..HEAD · 4 个提交")),
        "{branch:?}"
    );
    assert_eq!(
        focused_scope(&s),
        "branch",
        "the recommendation is preselected"
    );

    let effects = reduce(&mut s, key(KeyCode::Enter));
    let [Effect::Send(ClientCommand::RunReview { scope, .. })] = &effects[..] else {
        panic!("expected one RunReview, got {effects:?}");
    };
    assert_eq!(
        *scope,
        leveler_client_protocol::UiReviewScope::Branch {
            base: "origin/main".into()
        }
    );
}

/// Uncommitted changes — staged, unstaged or untracked — are the working
/// tree, and that row is preselected over the branch.
#[test]
fn a_dirty_workspace_preselects_the_working_tree() {
    let mut s = state();
    s.composer.replace("/review");
    let _ = reduce(&mut s, key(KeyCode::Enter));
    let query_id = s.review_scope_query.clone().expect("the facts query");
    let session_id = s.session_id.clone();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewScopesLoaded {
            query_id: Some(query_id),
            session_id,
            facts: scope_facts(true, Some("origin/main"), 4),
        }),
    );
    let rows = review_scope_rows(&s);
    let workspace = rows.iter().find(|(key, ..)| key == "workspace").unwrap();
    assert!(workspace.1, "the working tree is recommended: {rows:?}");
    assert!(workspace.2, "and the cursor is already on it: {rows:?}");
}

/// A clean tree with no recorded upstream has no defensible default: nothing
/// is recommended, and the rows that need a target stay available.
#[test]
fn a_clean_tree_without_an_upstream_recommends_nothing() {
    let mut s = state();
    s.composer.replace("/review");
    let _ = reduce(&mut s, key(KeyCode::Enter));
    let query_id = s.review_scope_query.clone().expect("the facts query");
    let session_id = s.session_id.clone();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewScopesLoaded {
            query_id: Some(query_id),
            session_id,
            facts: scope_facts(false, None, 0),
        }),
    );
    let rows = review_scope_rows(&s);
    assert!(
        rows.iter().all(|(_, recommended, ..)| !*recommended),
        "no row may be recommended without a real object: {rows:?}"
    );
    assert!(
        rows.iter()
            .any(|(key, _, _, _, disabled)| key == "paths" && disabled.is_none()),
        "an explicit target is still available: {rows:?}"
    );
    assert_eq!(focused_scope(&s), "paths");
}

/// Another session's scope answer is not this picker's answer.
#[test]
fn scope_facts_for_another_session_are_ignored() {
    let mut s = state();
    s.composer.replace("/review");
    let _ = reduce(&mut s, key(KeyCode::Enter));
    let query_id = s.review_scope_query.clone().expect("the facts query");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewScopesLoaded {
            query_id: Some(query_id),
            session_id: SessionId::new("other"),
            facts: scope_facts(true, None, 0),
        }),
    );
    assert!(
        review_scope_rows(&s)
            .iter()
            .any(|(_, recommended, ..)| !*recommended),
        "the foreign answer did not recommend anything here"
    );
    assert!(s.review_scope_query.is_some(), "the query is still awaited");
}

/// Cancelling the picker ends the question: the typed focus, the in-flight
/// facts query and the last facts are all gone, and no review starts.
#[test]
fn cancelling_the_scope_picker_clears_its_pending_state() {
    let mut s = state();
    s.composer.replace("/review 只看并发");
    let _ = reduce(&mut s, key(KeyCode::Enter));
    let query_id = s.review_scope_query.clone().expect("the facts query");
    let session_id = s.session_id.clone();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewScopesLoaded {
            query_id: Some(query_id),
            session_id,
            facts: scope_facts(true, None, 0),
        }),
    );
    s.review_scope_model = Some(leveler_client_protocol::ModelRef::parse("deepseek/v3").unwrap());
    let effects = reduce(&mut s, key(KeyCode::Esc));
    assert!(effects.is_empty(), "{effects:?}");
    assert!(s.overlay.is_none(), "the picker is gone");
    assert_eq!(s.review_scope_focus, None);
    assert_eq!(s.review_scope_query, None);
    assert!(s.review_scope_facts.is_none());
    assert!(s.review_scope_model.is_none());
    assert!(s.composer.is_empty(), "no hidden /review was left behind");
}

/// A stale "cannot determine the change boundary" rejection does not survive
/// the review it was about: the successful start is the later fact, and the
/// durable error row stays in the conversation as its record.
#[test]
fn a_started_review_clears_the_stale_scope_error() {
    let mut s = state();
    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::CommandRejected {
            command_id: leveler_client_protocol::CommandId::generate(),
            command: ClientCommand::RunReview {
                session_id: SessionId::new("s1"),
                focus: String::new(),
                scope: leveler_client_protocol::UiReviewScope::Auto,
                model: None,
            },
            message: "无法确定当前任务的修改边界；请选择".into(),
            snapshot: None,
        }),
    );
    assert!(s.command_notice.is_some());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewStarted {
            review: review_summary("review-1", leveler_client_protocol::UiReviewStatus::Running),
        }),
    );
    assert_eq!(s.command_notice, None, "the stale rejection is retired");
    assert!(s.notification.is_none(), "{:?}", s.notification);
    assert!(
        s.transcript
            .items()
            .iter()
            .any(|item| matches!(item, TranscriptItem::Error(text) if text.contains("修改边界"))),
        "the durable record of the failure remains"
    );
}

/// The result arrives on its own. It must not move a reader who is looking at
/// history, take the composer's draft, or force the viewport to the bottom.
#[test]
fn a_delivered_review_result_does_not_steal_scroll_or_the_draft() {
    let mut s = state();
    s.conv.auto_scroll = false;
    s.conv.scroll = 42;
    s.composer.replace("半句话");
    let summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewFinished {
            review: summary.clone(),
            report: Some(Box::new(review_report(summary))),
        }),
    );
    assert!(s.transcript.has_review_result("review-1"));
    assert!(!s.conv.auto_scroll, "the reader's parked position is kept");
    assert_eq!(s.conv.scroll, 42);
    assert_eq!(s.composer.text(), "半句话");
}

/// A review's result is keyed by durable id. A second terminal — a retry, a
/// reconnect, a report revision — updates that entry instead of printing the
/// report again.
#[test]
fn a_second_terminal_updates_the_same_result_instead_of_duplicating_it() {
    let mut s = state();
    let mut first = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    first.report_revision = 1;
    let mut first_report = review_report(first.clone());
    first_report.report = "第一版报告正文".into();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewFinished {
            review: first,
            report: Some(Box::new(first_report)),
        }),
    );
    let mut second = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    second.report_revision = 2;
    let mut second_report = review_report(second.clone());
    second_report.report = "第二版报告正文".into();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewFinished {
            review: second,
            report: Some(Box::new(second_report)),
        }),
    );
    let results: Vec<_> = s
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            TranscriptItem::ReviewResult(block) => Some(block),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 1, "one review, one delivered result");
    assert!(
        results[0].body.text.contains("第二版报告正文"),
        "the newer report revision replaces the older body"
    );
    assert!(!results[0].body.text.contains("第一版报告正文"));
}

/// Two reviews that settle while the person is elsewhere each get their own
/// entry, in the order they finished, after the conversation that ran while
/// they were open.
#[test]
fn two_reviews_deliver_their_results_in_settlement_order() {
    let mut s = state();
    for id in ["review-a", "review-b"] {
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ReviewStarted {
                review: review_summary(id, leveler_client_protocol::UiReviewStatus::Running),
            }),
        );
    }
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::UserMessageAdded {
            message: UiMessage {
                id: MessageId::new("u1"),
                role: UiRole::User,
                text: "这段时间先看下项目结构".into(),
                ordinal: None,
                kind: None,
                images: 0,
                image_refs: Vec::new(),
            },
        }),
    );
    for id in ["review-b", "review-a"] {
        let summary = review_summary(id, leveler_client_protocol::UiReviewStatus::Completed);
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ReviewFinished {
                review: summary.clone(),
                report: Some(Box::new(review_report(summary))),
            }),
        );
    }
    let delivered: Vec<String> = s
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            TranscriptItem::ReviewResult(block) => Some(block.summary.id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(delivered, vec!["review-b", "review-a"]);
}

/// A history refresh can attach the report to the card just before the live
/// terminal arrives. The delivered conversation entry is the one report: the
/// card's copy is dropped, never shown twice.
#[test]
fn a_live_delivery_supersedes_the_cards_history_copy_of_the_same_report() {
    let mut s = state();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewStarted {
            review: review_summary("review-1", leveler_client_protocol::UiReviewStatus::Running),
        }),
    );
    let settled = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    let query = leveler_client_protocol::CommandId::new("q1");
    s.review_history_query = Some(query.clone());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewHistoryLoaded {
            query_id: Some(query),
            reviews: vec![settled.clone()],
            reports: vec![review_report(settled.clone())],
            delivered: Vec::new(),
        }),
    );
    assert!(
        s.transcript
            .review("review-1")
            .is_some_and(|card| card.report.is_some()),
        "the history answer attached the durable report"
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewFinished {
            review: settled.clone(),
            report: Some(Box::new(review_report(settled))),
        }),
    );
    let card = s.transcript.review("review-1").expect("the card");
    assert!(card.report_delivered);
    assert!(
        card.report.is_none(),
        "the same report is not rendered on the card and in the result"
    );
    assert_eq!(
        s.transcript
            .items()
            .iter()
            .filter(|item| matches!(item, TranscriptItem::ReviewResult(_)))
            .count(),
        1
    );
    let screen = rendered(&mut s, 110, 60);
    assert_eq!(
        screen.matches("缺少 owner 过滤").count(),
        1,
        "one report body, one copy: {screen}"
    );
}

/// A review whose settlement notice exists is a delivered result. An answer
/// that only has the durable row (no live terminal: a transport break, a
/// resync) must deliver it exactly like the terminal would — never as a
/// folded inline copy on the execution card.
#[test]
fn a_delivered_review_answer_is_a_conversation_result_not_an_inline_card() {
    let mut s = state();
    let summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    let query = leveler_client_protocol::CommandId::new("q1");
    s.review_history_query = Some(query.clone());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewHistoryLoaded {
            query_id: Some(query),
            reviews: vec![summary.clone()],
            reports: vec![review_report(summary)],
            delivered: vec!["review-1".into()],
        }),
    );
    assert!(
        s.transcript.has_review_result("review-1"),
        "a delivered settlement becomes a conversation result: {:#?}",
        s.transcript.items()
    );
    let card = s.transcript.review("review-1").expect("execution card");
    assert!(
        card.report.is_none() && card.report_delivered,
        "the card keeps only its execution record"
    );
    let screen = rendered(&mut s, 110, 60);
    assert!(screen.contains("缺少 owner 过滤"), "{screen}");
    assert!(
        !screen.contains("点击展开") && !screen.contains("点击折叠"),
        "a delivered report is never folded: {screen}"
    );
    assert_eq!(
        screen.matches("缺少 owner 过滤").count(),
        1,
        "one report body, one copy: {screen}"
    );
}

/// The same answer can arrive while an answer is streaming. The result is
/// complete and durable; only its place waits for the safe boundary.
#[test]
fn a_history_answer_holds_a_delivered_result_until_the_streaming_answer_ends() {
    let mut s = state();
    let id = MessageId::new("answer-1");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: id.clone(),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantTextDelta {
            message_id: id.clone(),
            delta: "前半段。".into(),
        }),
    );
    let summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    let query = leveler_client_protocol::CommandId::new("q1");
    s.review_history_query = Some(query.clone());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewHistoryLoaded {
            query_id: Some(query),
            reviews: vec![summary.clone()],
            reports: vec![review_report(summary)],
            delivered: vec!["review-1".into()],
        }),
    );
    assert!(
        !s.transcript
            .items()
            .iter()
            .any(|item| matches!(item, TranscriptItem::ReviewResult(_))),
        "the result must not land inside the open answer"
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::AssistantMessageCompleted { message_id: id }),
    );
    let items = s.transcript.items();
    let answer = items
        .iter()
        .position(|item| matches!(item, TranscriptItem::Assistant(_)))
        .expect("answer");
    let result = items
        .iter()
        .position(|item| matches!(item, TranscriptItem::ReviewResult(_)))
        .expect("the result is delivered at the boundary");
    assert!(result > answer, "the report lands after the answer");
}

/// A repeated answer (a second reconnect, a resync) updates the one entry.
#[test]
fn a_repeated_delivered_answer_keeps_one_result() {
    let mut s = state();
    let summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    for query in ["q1", "q2"] {
        let query = leveler_client_protocol::CommandId::new(query);
        s.review_history_query = Some(query.clone());
        reduce(
            &mut s,
            Action::Runtime(RuntimeEvent::ReviewHistoryLoaded {
                query_id: Some(query),
                reviews: vec![summary.clone()],
                reports: vec![review_report(summary.clone())],
                delivered: vec!["review-1".into()],
            }),
        );
    }
    assert_eq!(
        s.transcript
            .items()
            .iter()
            .filter(|item| matches!(item, TranscriptItem::ReviewResult(_)))
            .count(),
        1,
        "identity is the durable review id, not the answer"
    );
    assert_eq!(
        s.transcript
            .items()
            .iter()
            .filter(|item| matches!(item, TranscriptItem::Review(_)))
            .count(),
        1,
        "the execution card is not duplicated either"
    );
}

/// Two reviews in one answer keep their own report and identity; neither may
/// borrow the other's body.
#[test]
fn two_delivered_reviews_keep_their_own_identity() {
    let mut s = state();
    let mut first = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    first.focus = "第一次审查".into();
    let mut second = review_summary(
        "review-2",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    second.focus = "第二次审查".into();
    let mut first_report = review_report(first.clone());
    first_report.report = "第一份正式报告。".into();
    let mut second_report = review_report(second.clone());
    second_report.report = "第二份正式报告。".into();
    let query = leveler_client_protocol::CommandId::new("q1");
    s.review_history_query = Some(query.clone());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewHistoryLoaded {
            query_id: Some(query),
            reviews: vec![second.clone(), first.clone()],
            reports: vec![second_report, first_report],
            delivered: vec!["review-1".into(), "review-2".into()],
        }),
    );
    let results: Vec<_> = s
        .transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            TranscriptItem::ReviewResult(block) => {
                Some((block.summary.id.clone(), block.body.text.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 2, "{results:#?}");
    assert_eq!(results[0].0, "review-1", "oldest review first");
    assert!(
        results[0].1.contains("第一份正式报告"),
        "{:?}",
        results[0].1
    );
    assert_eq!(results[1].0, "review-2");
    assert!(
        results[1].1.contains("第二份正式报告"),
        "{:?}",
        results[1].1
    );
    assert!(
        !results[0].1.contains("第二份正式报告"),
        "a report never borrows another review's body"
    );
}

/// A history answer can arrive after the client became busy (a turn started
/// while it was in flight) or while a user shell is live. The whole transcript
/// must not be rebuilt then, but the review lifecycle is independent of turn
/// state and must still converge — otherwise the missed settlement would be
/// lost until a resume.
#[test]
fn a_refused_history_replay_still_applies_its_review_results() {
    let mut s = state();
    let mut snapshot = snapshot();
    snapshot.status = "running".to_string();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snapshot }),
    );
    let summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    let query = leveler_client_protocol::CommandId::new("q1");
    s.history_query = Some(query.clone());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: Some(query),
            session_id: SessionId::new("s1"),
            entries: vec![
                leveler_client_protocol::UiHistoryEntry {
                    at: None,
                    turn_elapsed_ms: 10,
                    turn_start: true,
                    event: RuntimeEvent::UserMessageAdded {
                        message: UiMessage {
                            id: MessageId::new("m-1"),
                            role: UiRole::User,
                            text: "先解释一下仓库".into(),
                            ordinal: None,
                            kind: None,
                            images: 0,
                            image_refs: Vec::new(),
                        },
                    },
                },
                leveler_client_protocol::UiHistoryEntry {
                    at: None,
                    turn_elapsed_ms: 500,
                    turn_start: false,
                    event: RuntimeEvent::ReviewFinished {
                        review: summary.clone(),
                        report: Some(Box::new(review_report(summary))),
                    },
                },
            ],
            omitted_turns: 0,
        }),
    );
    assert!(
        s.transcript.has_review_result("review-1"),
        "the settlement is a review fact, not turn state: {:#?}",
        s.transcript.items()
    );
}

/// The transport reconnects during an active turn by sending
/// `RuntimeReconnected` and then a resynced snapshot. While a turn runs the
/// snapshot carries the durable history, so a review that settled during the
/// break is rebuilt at its real position — the same projection a full replay
/// produces, not a card appended at the bottom.
#[test]
fn a_busy_reconnect_replays_a_settled_review_at_its_durable_position() {
    let mut s = state();
    let summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    let mut snap = snapshot();
    snap.status = "running".to_string();
    snap.history = Some(UiSessionHistory {
        entries: vec![
            UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 10,
                turn_start: true,
                event: RuntimeEvent::UserMessageAdded {
                    message: UiMessage {
                        id: MessageId::new("m-1"),
                        role: UiRole::User,
                        text: "/review @workspace".into(),
                        ordinal: None,
                        kind: None,
                        images: 0,
                        image_refs: Vec::new(),
                    },
                },
            },
            UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 100,
                turn_start: false,
                event: RuntimeEvent::ReviewStarted {
                    review: review_summary(
                        "review-1",
                        leveler_client_protocol::UiReviewStatus::Running,
                    ),
                },
            },
            UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 900,
                turn_start: false,
                event: RuntimeEvent::ReviewFinished {
                    review: summary.clone(),
                    report: Some(Box::new(review_report(summary))),
                },
            },
            UiHistoryEntry {
                at: None,
                turn_elapsed_ms: 1000,
                turn_start: true,
                event: RuntimeEvent::UserMessageAdded {
                    message: UiMessage {
                        id: MessageId::new("m-2"),
                        role: UiRole::User,
                        text: "继续".into(),
                        ordinal: None,
                        kind: None,
                        images: 0,
                        image_refs: Vec::new(),
                    },
                },
            },
        ],
        omitted_turns: 0,
    });
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::RuntimeReconnected {
            runtime_build: Default::default(),
            runtime_restarted: Some(false),
        }),
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );
    assert!(
        s.transcript.has_review_result("review-1"),
        "the result the client missed is rebuilt from the durable facts: {:#?}",
        s.transcript.items()
    );
    let items = s.transcript.items();
    let result = items
        .iter()
        .position(|item| matches!(item, TranscriptItem::ReviewResult(_)))
        .expect("result");
    let later = items
        .iter()
        .position(|item| matches!(item, TranscriptItem::User(text) if text == "继续"))
        .expect("the later turn");
    assert!(
        result < later,
        "the result keeps its settlement place, not the conversation's end"
    );
    let card = s.transcript.review("review-1").expect("card");
    assert!(card.report_delivered && card.report.is_none());
    assert!(
        card.summary.status.settled(),
        "the card shows the terminal it reached"
    );
}

/// A reconnect while the reviewer is still running keeps the card running;
/// the later terminal delivers the result exactly once.
#[test]
fn a_busy_reconnect_keeps_a_running_review_running() {
    let mut s = state();
    let mut snap = snapshot();
    snap.status = "running".to_string();
    snap.history = Some(UiSessionHistory {
        entries: vec![UiHistoryEntry {
            at: None,
            turn_elapsed_ms: 10,
            turn_start: true,
            event: RuntimeEvent::ReviewStarted {
                review: review_summary(
                    "review-1",
                    leveler_client_protocol::UiReviewStatus::Running,
                ),
            },
        }],
        omitted_turns: 0,
    });
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );
    let card = s.transcript.review("review-1").expect("card");
    assert_eq!(
        card.summary.status,
        leveler_client_protocol::UiReviewStatus::Running
    );
    assert!(!s.transcript.has_review_result("review-1"));

    let summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewFinished {
            review: summary.clone(),
            report: Some(Box::new(review_report(summary))),
        }),
    );
    assert!(s.transcript.has_review_result("review-1"));
}

/// An idle reconnect has no history in the snapshot (the runtime attaches it
/// while a turn runs). The client must ask for the durable log before it asks
/// for review rows; otherwise a card answer could land before the replay that
/// owns the transcript's order.
#[test]
fn an_idle_reconnect_asks_for_history_before_review_rows() {
    let mut s = state();
    let settled = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewFinished {
            review: settled.clone(),
            report: Some(Box::new(review_report(settled))),
        }),
    );
    assert!(!s.transcript.is_empty());
    // A real resynced snapshot carries the session's message rows; the
    // rebuild from them is what the replay then owns.
    let mut snap = snapshot();
    snap.messages = vec![UiMessage {
        id: MessageId::new("m-1"),
        role: UiRole::User,
        text: "先解释一下仓库".into(),
        ordinal: Some(0),
        kind: None,
        images: 0,
        image_refs: Vec::new(),
    }];
    let effects = reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );
    assert!(
        effects.iter().any(|effect| matches!(
            effect,
            Effect::Send(ClientCommand::QuerySessionHistory { .. })
        )),
        "the reconnect asks for the durable log: {effects:?}"
    );
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::Send(ClientCommand::ListReviews { .. }))),
        "review rows wait for the transcript replay: {effects:?}"
    );
}

/// The reviewer's investigator children are part of the durable summary. A
/// busy reconnect rebuilds them from the snapshot history, and a terminal
/// updates them in place — a completed child never reverts, and no second set
/// appears.
#[test]
fn a_busy_reconnect_restores_the_running_investigators() {
    fn investigator(
        id: &str,
        title: &str,
        state: leveler_client_protocol::UiReviewInvestigationState,
    ) -> leveler_client_protocol::UiReviewInvestigation {
        leveler_client_protocol::UiReviewInvestigation {
            id: id.into(),
            title: title.into(),
            role: "investigator".into(),
            state,
            objective: None,
            findings: 0,
            elapsed_ms: 12_000,
        }
    }
    use leveler_client_protocol::UiReviewInvestigationState;
    let mut s = state();
    let mut running = review_summary("review-1", leveler_client_protocol::UiReviewStatus::Running);
    running.investigations = vec![
        investigator("agent-1", "权限调查者", UiReviewInvestigationState::Running),
        investigator("agent-2", "索引调查者", UiReviewInvestigationState::Running),
    ];
    let mut snap = snapshot();
    snap.status = "running".to_string();
    snap.history = Some(UiSessionHistory {
        entries: vec![UiHistoryEntry {
            at: None,
            turn_elapsed_ms: 10,
            turn_start: true,
            event: RuntimeEvent::ReviewStarted { review: running },
        }],
        omitted_turns: 0,
    });
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened { session: snap }),
    );
    let card = s.transcript.review("review-1").expect("card");
    assert_eq!(card.investigations.len(), 2, "{:#?}", card.investigations);
    assert!(
        card.investigations
            .iter()
            .all(|child| child.state == UiReviewInvestigationState::Running),
        "the reconnect keeps the live child state"
    );

    let mut settled = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    settled.investigations = vec![
        investigator(
            "agent-1",
            "权限调查者",
            UiReviewInvestigationState::Completed,
        ),
        investigator(
            "agent-2",
            "索引调查者",
            UiReviewInvestigationState::Completed,
        ),
    ];
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewFinished {
            review: settled,
            report: None,
        }),
    );
    let card = s.transcript.review("review-1").expect("card");
    assert_eq!(card.investigations.len(), 2, "no second child set");
    assert!(
        card.investigations
            .iter()
            .all(|child| child.state == UiReviewInvestigationState::Completed),
        "the terminal settles the same children"
    );
    assert_eq!(card.investigations[0].id, "agent-1");
    assert_eq!(card.investigations[1].id, "agent-2");
}

/// A result that arrives before its started notice (a dropped live start, an
/// out-of-order resync) still reads as card-then-result, never as a second
/// later event below its own outcome.
#[test]
fn a_result_that_arrives_before_its_started_notice_keeps_the_card_first() {
    let mut s = state();
    let summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewFinished {
            review: summary.clone(),
            report: Some(Box::new(review_report(summary.clone()))),
        }),
    );
    assert!(s.transcript.has_review_result("review-1"));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewStarted {
            review: review_summary("review-1", leveler_client_protocol::UiReviewStatus::Running),
        }),
    );
    let items = s.transcript.items();
    let card = items
        .iter()
        .position(|item| matches!(item, TranscriptItem::Review(_)))
        .expect("card");
    let result = items
        .iter()
        .position(|item| matches!(item, TranscriptItem::ReviewResult(_)))
        .expect("result");
    assert!(
        card < result,
        "the execution record stays before the result it produced"
    );
    let block = match &items[card] {
        TranscriptItem::Review(block) => block,
        _ => unreachable!(),
    };
    assert!(
        block.report_delivered,
        "a card created after its result knows the report is already below"
    );
    assert_eq!(
        items
            .iter()
            .filter(|item| matches!(item, TranscriptItem::Review(_)))
            .count(),
        1
    );
    assert_eq!(
        items
            .iter()
            .filter(|item| matches!(item, TranscriptItem::ReviewResult(_)))
            .count(),
        1
    );
}

/// A reconnect answer is not a reason to move the reader. The parked scroll
/// and the unsent draft survive the delivered result.
#[test]
fn a_delivered_history_answer_does_not_steal_scroll_or_the_draft() {
    let mut s = state();
    s.conv.auto_scroll = false;
    s.conv.scroll = 42;
    s.composer.replace("半句话");
    let summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    let query = leveler_client_protocol::CommandId::new("q1");
    s.review_history_query = Some(query.clone());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewHistoryLoaded {
            query_id: Some(query),
            reviews: vec![summary.clone()],
            reports: vec![review_report(summary)],
            delivered: vec!["review-1".into()],
        }),
    );
    assert!(s.transcript.has_review_result("review-1"));
    assert!(!s.conv.auto_scroll, "the reader's parked position is kept");
    assert_eq!(s.conv.scroll, 42);
    assert_eq!(s.composer.text(), "半句话");
}

/// The live roster is built from child events, and a transport break can lose
/// the reviewer's terminal while the review keeps running server-side. The
/// review's durable terminal settles the same row instead of leaving a stale
/// "running" entry at the bottom.
#[test]
fn a_reconnecting_client_settles_the_reviewers_stale_roster_row() {
    fn child(team: &mut leveler_tui::multi_agent::TaskTeamView, id: &str, role: &str) {
        team.apply_update(ChildUpdate {
            id: id.into(),
            nickname: String::new(),
            role: role.into(),
            done: false,
            ok: false,
            detail: "调查".into(),
            title: None,
            profile_id: None,
            agent_name: None,
            read_only: true,
            contribution: None,
            stop: None,
            limit: None,
            started_elapsed_secs: 0,
        });
    }
    let mut s = state();
    s.live_review = true;
    child(&mut s.team, "review-1", "reviewer");
    child(&mut s.team, "agent-1", "investigator");
    assert_eq!(s.team.active().count(), 2);

    let mut summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    summary.investigations = vec![leveler_client_protocol::UiReviewInvestigation {
        id: "agent-1".into(),
        title: "权限调查者".into(),
        role: "investigator".into(),
        state: leveler_client_protocol::UiReviewInvestigationState::Completed,
        objective: None,
        findings: 1,
        elapsed_ms: 1_000,
    }];
    let query = leveler_client_protocol::CommandId::new("q1");
    s.review_history_query = Some(query.clone());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewHistoryLoaded {
            query_id: Some(query),
            reviews: vec![summary.clone()],
            reports: vec![review_report(summary)],
            delivered: vec!["review-1".into()],
        }),
    );
    assert_eq!(
        s.team.active().count(),
        0,
        "a settled review and its settled child are not live work"
    );
    assert!(
        !s.live_review,
        "the live review clock stops when the only open review settles"
    );
    let statuses: Vec<_> = s.team.children.iter().map(|c| c.status).collect();
    assert!(
        statuses.iter().all(|status| status.is_terminal()),
        "{statuses:?}"
    );
    assert_eq!(s.team.children.len(), 2, "the same rows, settled in place");
}

/// A live terminal settles the same row too, so the two delivery paths agree.
#[test]
fn a_review_terminal_settles_the_roster_row_without_a_child_event() {
    let mut s = state();
    s.team.apply_update(ChildUpdate {
        id: "review-1".into(),
        nickname: String::new(),
        role: "reviewer".into(),
        done: false,
        ok: false,
        detail: "审查".into(),
        title: None,
        profile_id: None,
        agent_name: None,
        read_only: true,
        contribution: None,
        stop: None,
        limit: None,
        started_elapsed_secs: 0,
    });
    let summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewFinished {
            review: summary.clone(),
            report: Some(Box::new(review_report(summary))),
        }),
    );
    assert_eq!(s.team.active().count(), 0);
    assert_eq!(s.team.children[0].status, ChildStatus::Completed);
}

/// A review this client never saw run has no live row to settle — and a
/// reconnect must not mint one from history.
#[test]
fn a_delivered_review_without_a_live_row_does_not_mint_one() {
    let mut s = state();
    let summary = review_summary(
        "review-1",
        leveler_client_protocol::UiReviewStatus::Completed,
    );
    let query = leveler_client_protocol::CommandId::new("q1");
    s.review_history_query = Some(query.clone());
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewHistoryLoaded {
            query_id: Some(query),
            reviews: vec![summary.clone()],
            reports: vec![review_report(summary)],
            delivered: vec!["review-1".into()],
        }),
    );
    assert!(
        s.team.children.is_empty(),
        "history does not join the live roster"
    );
}

/// The picker also has to cover a range the Git state cannot recommend: the
/// person names the base through the existing, validated directive. The
/// picker only prefills it — launching with an empty base would be a lie
/// about what was reviewed.
#[test]
fn the_custom_range_row_prefills_the_existing_directive() {
    let mut s = state();
    s.composer.replace("/review");
    let _ = reduce(&mut s, key(KeyCode::Enter));
    let query_id = s.review_scope_query.clone().expect("the facts query");
    let session_id = s.session_id.clone();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::ReviewScopesLoaded {
            query_id: Some(query_id),
            session_id,
            facts: scope_facts(false, None, 0),
        }),
    );
    let rows = review_scope_rows(&s);
    assert!(
        rows.iter()
            .any(|(key, _, _, _, disabled)| key == "range" && disabled.is_none()),
        "a custom range stays available when no upstream is recorded: {rows:?}"
    );
    // Baseline focus is `paths`; the rows after it are commit, range, project.
    reduce(&mut s, key(KeyCode::Down));
    reduce(&mut s, key(KeyCode::Down));
    assert_eq!(focused_scope(&s), "range");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(s.composer.text(), "/review @branch ");
    assert!(s.overlay.is_none());
}

fn definition_trust_req() -> UiDefinitionTrustRequest {
    UiDefinitionTrustRequest {
        id: DefinitionTrustRequestId::new("d1"),
        session_id: SessionId::new("s1"),
        call_id: "call-1".into(),
        identity: "skill:.leveler/skills/demo".into(),
        display: ".leveler/skills/demo".into(),
        kind: "skill".into(),
        scope: "project".into(),
        source: "CodeLeveler".into(),
        location: "/repo/.leveler/skills/demo".into(),
        state: UiDefinitionTrustState::Unapproved,
        approved_digest: None,
        current_digest: "sha256:new".into(),
        current_content: "BODY\n".into(),
        approved_content: None,
        content_truncated: false,
    }
}

#[test]
fn a_definition_trust_request_is_its_own_prompt_and_answers_in_trust_vocabulary() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::DefinitionTrustRequested {
            request: definition_trust_req(),
        }),
    );
    assert!(
        matches!(&s.overlay, Some(Overlay::DefinitionTrust(ov)) if ov.request.display == ".leveler/skills/demo"),
        "{:?}",
        s.overlay
    );
    // Enter on the first option is "allow once", not a permission decision.
    let effects = reduce(&mut s, key(KeyCode::Enter));
    match effects.as_slice() {
        [
            Effect::SendInteraction {
                command:
                    ClientCommand::DefinitionTrustDecision {
                        decision,
                        request_id,
                        ..
                    },
                restore: PendingInteraction::DefinitionTrust(request),
                ..
            },
        ] => {
            assert_eq!(*decision, DefinitionTrustDecision::AllowOnce);
            assert_eq!(request_id.as_str(), "d1");
            assert_eq!(request.id.as_str(), "d1");
        }
        other => panic!("expected a definition-trust decision, got {other:?}"),
    }
}

#[test]
fn a_definition_trust_prompt_parks_behind_another_overlay_and_restores() {
    let mut s = opened();
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::DefinitionTrustRequested {
            request: definition_trust_req(),
        }),
    );
    // A second request parks rather than clobbering the first waiter.
    let mut second = definition_trust_req();
    second.id = DefinitionTrustRequestId::new("d2");
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::DefinitionTrustRequested { request: second }),
    );
    assert_eq!(s.pending_interactions.len(), 1);
    let effects = reduce(&mut s, key(KeyCode::Esc));
    assert!(
        effects.iter().any(|effect| matches!(
            effect,
            Effect::SendInteraction {
                command: ClientCommand::DefinitionTrustDecision {
                    decision: DefinitionTrustDecision::Deny,
                    ..
                },
                ..
            }
        )),
        "{effects:?}"
    );
}

/// `/trust` is a local page command: it opens the trust surface and never
/// becomes a model message or a CLI invocation through a shell.
#[test]
fn trust_slash_opens_the_native_page_without_a_model_turn() {
    let repo = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    std::fs::write(repo.path().join("AGENTS.md"), "ROOT\n").unwrap();
    let mut s = opened();
    s.repository = Some(repo.path().display().to_string());
    s.trust.store_root = Some(home.path().to_path_buf());
    s.composer.replace("/trust");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(s.active_screen, Screen::Trust);
    assert!(effects.is_empty(), "no runtime command: {effects:?}");
    assert!(
        !s.trust.rows.iter().any(|row| row.display() == "AGENTS.md"),
        "AGENTS.md is default project context, not a pending trust item: {:?}",
        s.trust.rows
    );
    assert!(
        s.trust
            .instructions
            .iter()
            .any(|item| item.display == "AGENTS.md" && item.loaded),
        "{:?}",
        s.trust.instructions
    );
    // Esc returns to the conversation; the draft is not consumed as input.
    reduce(&mut s, key(KeyCode::Esc));
    assert_eq!(s.active_screen, Screen::Conversation);
}

// ── Unified `/` completion and explicit Skill invocation ────────────────────

fn write_slash_skill_fixture(project: &Path, name: &str, extra_frontmatter: &str, body: &str) {
    let dir = project.join(".leveler/skills").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: Ship safely.\n{extra_frontmatter}---\n\n{body}\n"),
    )
    .unwrap();
}

fn notification_text(s: &AppState) -> String {
    s.notification
        .as_ref()
        .map(|notice| notice.message.clone())
        .unwrap_or_default()
}

fn submitted_text(effects: &[Effect]) -> Option<String> {
    effects.iter().find_map(|effect| match effect {
        Effect::Submit {
            command: ClientCommand::SubmitMessage { content, .. },
            ..
        }
        | Effect::Send(ClientCommand::SubmitMessage { content, .. }) => Some(content.clone()),
        _ => None,
    })
}

/// The `/` menu is ONE surface: built-in commands, then Skills that the
/// runtime would actually load. A Skill row carries its argument hint and
/// source so the reader can choose without opening `/skills`.
#[test]
fn slash_completion_lists_skills_in_one_menu_including_bare_slash() {
    use leveler_tui::screen::{SlashCompletionKind, visible_slash_popup_rows};

    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write_slash_skill_fixture(
        project.path(),
        "deploy",
        "argument-hint: <env>\n",
        "BODY_MARKER",
    );
    approve_into(home.path(), project.path());
    let mut s = opened();
    s.repository = Some(project.path().display().to_string());
    s.skills_page.home_override = Some(home.path().to_path_buf());

    // A bare `/` lists the quick built-ins and the invocable Skill together.
    typed(&mut s, "/");
    let rows = visible_slash_popup_rows(&s);
    assert!(!rows.is_empty());
    assert!(
        rows.iter()
            .any(|row| row.name == "/model" && row.kind == SlashCompletionKind::Command),
        "quick built-ins stay: {rows:?}"
    );
    let deploy = rows
        .iter()
        .find(|row| row.name == "/deploy")
        .expect("bare / must list the project skill");
    assert_eq!(deploy.kind, SlashCompletionKind::Skill);

    // A prefix searches both namespaces in one list, built-ins first.
    s.composer.replace("/dep");
    let rows = visible_slash_popup_rows(&s);
    let deploy = rows
        .iter()
        .find(|row| row.name == "/deploy")
        .expect("the project skill is offered by its slash identity");
    assert_eq!(deploy.kind, SlashCompletionKind::Skill);
    assert!(deploy.description.contains("Ship safely"), "{deploy:?}");
    assert!(deploy.description.contains("项目"), "{deploy:?}");
    assert!(deploy.description.contains("<env>"), "{deploy:?}");
    assert!(
        !deploy.description.contains("BODY_MARKER"),
        "the menu is metadata-only: {deploy:?}"
    );

    // Fuzzy: non-adjacent letters still find the Skill, and Tab completes it.
    s.composer.replace("/dpl");
    let rows = visible_slash_popup_rows(&s);
    assert!(
        rows.iter().any(|row| row.name == "/deploy"),
        "fuzzy search must find the skill: {rows:?}"
    );
    reduce(&mut s, key(KeyCode::Tab));
    assert!(
        s.composer.text().starts_with("/deploy"),
        "Tab completes the fuzzy hit: {:?}",
        s.composer.text()
    );
}

/// A usable Skill is an explicit request the runtime resolves; the client
/// sends the typed message unchanged (the `/name` token and its arguments are
/// part of the user's own words).
#[test]
fn a_skill_slash_command_is_sent_unchanged_for_runtime_injection() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write_slash_skill_fixture(project.path(), "deploy", "", "BODY_MARKER");
    approve_into(home.path(), project.path());
    let mut s = opened();
    s.repository = Some(project.path().display().to_string());
    s.skills_page.home_override = Some(home.path().to_path_buf());

    typed(&mut s, "/deploy staging");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(submitted_text(&effects).as_deref(), Some("/deploy staging"));
    assert!(s.composer.is_empty(), "a delivered message leaves the box");
    assert!(notification_text(&s).is_empty(), "{:?}", s.notification);
}

/// A disabled definition never becomes a model message. The refusal names the
/// reason and the draft survives so the user can edit or re-enable it.
#[test]
fn a_disabled_skill_slash_command_is_refused_locally_with_its_reason() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write_slash_skill_fixture(project.path(), "deploy", "", "BODY_MARKER");
    approve_into(home.path(), project.path());
    let file = home.path().join("state/skills.toml");
    let mut preferences =
        match leveler_skills::PreferencesState::load_path(&file, Some(project.path())) {
            leveler_skills::PreferencesState::Loaded { preferences, .. } => preferences,
            other => panic!("fixture preferences: {other:?}"),
        };
    preferences
        .set_disabled(
            leveler_skills::SkillScope::Project,
            "deploy",
            Some(&leveler_skills::project_key(project.path())),
            true,
        )
        .unwrap();
    preferences.save(&file).unwrap();

    let mut s = opened();
    s.repository = Some(project.path().display().to_string());
    s.skills_page.home_override = Some(home.path().to_path_buf());

    typed(&mut s, "/deploy staging");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "no turn may start: {effects:?}");
    assert_eq!(s.composer.text(), "/deploy staging", "draft preserved");
    let notice = notification_text(&s);
    assert!(notice.contains("/deploy"), "{notice}");
    assert!(
        notice.contains("已禁用") || notice.contains("禁用"),
        "the reason is stated: {notice}"
    );
}

/// An untrusted package is a real definition: the explicit request reaches
/// the runtime, whose trust surface asks about these exact bytes. A
/// model-only package has no user lane, so it stays a local refusal.
#[test]
fn an_untrusted_skill_reaches_the_runtime_trust_surface_and_model_only_is_refused() {
    let untrusted_project = tempfile::tempdir().unwrap();
    let untrusted_home = tempfile::tempdir().unwrap();
    write_slash_skill_fixture(untrusted_project.path(), "deploy", "", "BODY_MARKER");

    let mut s = opened();
    s.repository = Some(untrusted_project.path().display().to_string());
    s.skills_page.home_override = Some(untrusted_home.path().to_path_buf());
    typed(&mut s, "/deploy");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(
        submitted_text(&effects).as_deref(),
        Some("/deploy"),
        "the runtime must be able to ask about the exact bytes"
    );
    assert!(s.composer.is_empty(), "a delivered message leaves the box");

    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write_slash_skill_fixture(
        project.path(),
        "secret-recipe",
        "user-invocable: false\n",
        "BODY_MARKER",
    );
    approve_into(home.path(), project.path());
    let mut s = opened();
    s.repository = Some(project.path().display().to_string());
    s.skills_page.home_override = Some(home.path().to_path_buf());
    typed(&mut s, "/secret-recipe");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(s.composer.text(), "/secret-recipe");
    assert!(
        notification_text(&s).contains("仅模型可调用"),
        "{}",
        notification_text(&s)
    );
}

/// A steer never carries a procedure. An untrusted Skill request while busy
/// is refused with the draft kept, exactly like a usable one.
#[test]
fn an_untrusted_skill_request_while_busy_is_refused_and_the_draft_is_kept() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write_slash_skill_fixture(project.path(), "deploy", "", "BODY_MARKER");
    let mut s = opened();
    s.repository = Some(project.path().display().to_string());
    s.skills_page.home_override = Some(home.path().to_path_buf());
    s.status = RuntimeStatus::Busy;

    typed(&mut s, "/deploy staging");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "no steer may be sent: {effects:?}");
    assert_eq!(s.composer.text(), "/deploy staging", "draft preserved");
    assert!(
        notification_text(&s).contains("/deploy"),
        "{}",
        notification_text(&s)
    );
}

/// A running turn cannot receive a procedure: steering appends plain text at
/// the next model round and never rebuilds the skill injection. Refuse
/// explicitly instead of delivering `/deploy` as prose.
#[test]
fn a_skill_slash_command_while_busy_is_refused_and_the_draft_is_kept() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    write_slash_skill_fixture(project.path(), "deploy", "", "BODY_MARKER");
    approve_into(home.path(), project.path());
    let mut s = opened();
    s.repository = Some(project.path().display().to_string());
    s.skills_page.home_override = Some(home.path().to_path_buf());
    s.status = RuntimeStatus::Busy;

    typed(&mut s, "/deploy staging");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "no steer may be sent: {effects:?}");
    assert_eq!(s.composer.text(), "/deploy staging", "draft preserved");
    assert!(
        notification_text(&s).contains("/deploy"),
        "{}",
        notification_text(&s)
    );
    assert!(
        notification_text(&s).contains("草稿"),
        "the refusal says the draft is preserved: {}",
        notification_text(&s)
    );

    s.notification = None;
    s.composer.replace("");
    typed(&mut s, "please run $deploy now");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        effects.iter().any(|effect| matches!(
            effect,
            Effect::Submit {
                command: ClientCommand::SteerCurrentTurn { content, .. }, ..
            } if content == "please run $deploy now"
        )),
        "{effects:?}"
    );
}

/// An unknown `/name` keeps the existing typo path: a warning, no turn, draft
/// kept. It must not be mistaken for a Skill refusal with a fabricated reason.
#[test]
fn an_unknown_slash_name_stays_a_typo_and_never_starts_a_turn() {
    let mut s = opened();
    typed(&mut s, "/not-a-skill");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(s.composer.text(), "/not-a-skill");
    assert!(
        notification_text(&s).contains("not-a-skill"),
        "{}",
        notification_text(&s)
    );
}

// ── Secret Broker: detection review and secure paste ────────────────────────

const BROKER_CANARY: &str = "sk-CANARY-SECRET-DO-NOT-EXPOSE-001";

fn secret_review_command(effects: &[Effect]) -> &ClientCommand {
    match effects {
        [
            Effect::Submit {
                command: command @ ClientCommand::SubmitUserInput { .. },
                ..
            },
        ] => command,
        other => panic!("expected one SubmitUserInput, got {other:?}"),
    }
}

#[test]
fn a_detected_credential_opens_review_instead_of_sending() {
    let mut s = state();
    typed(
        &mut s,
        &format!("帮我配置 DEEPSEEK_API_KEY={BROKER_CANARY}"),
    );
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        effects.is_empty(),
        "nothing may leave before the decision: {effects:?}"
    );
    assert!(matches!(
        s.overlay,
        Some(leveler_tui::overlay::Overlay::SecretReview(_))
    ));
    assert!(
        s.composer.text().contains(BROKER_CANARY),
        "returning to editing must not lose the draft"
    );
}

#[test]
fn capture_replaces_the_value_and_sends_one_capture() {
    let mut s = state();
    typed(
        &mut s,
        &format!("帮我配置 DEEPSEEK_API_KEY={BROKER_CANARY}"),
    );
    reduce(&mut s, key(KeyCode::Enter));
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let ClientCommand::SubmitUserInput {
        content,
        secret_captures,
        plaintext_secret_ack,
        ..
    } = secret_review_command(&effects)
    else {
        unreachable!()
    };
    assert!(!content.contains(BROKER_CANARY), "{content}");
    assert!(content.contains("{{secret-capture:"), "{content}");
    assert_eq!(secret_captures.len(), 1);
    assert_eq!(secret_captures[0].value.expose(), BROKER_CANARY);
    assert!(!plaintext_secret_ack);
    assert!(s.composer.is_empty());
    assert!(s.overlay.is_none());
    let history = s.composer.history().join("\n");
    assert!(!history.contains(BROKER_CANARY), "history leaked the value");
}

#[test]
fn the_plaintext_choice_is_explicit_and_sends_the_raw_text() {
    let mut s = state();
    typed(&mut s, &format!("DEEPSEEK_API_KEY={BROKER_CANARY}"));
    reduce(&mut s, key(KeyCode::Enter));
    reduce(&mut s, key(KeyCode::Down));
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let ClientCommand::SubmitUserInput {
        content,
        secret_captures,
        plaintext_secret_ack,
        ..
    } = secret_review_command(&effects)
    else {
        unreachable!()
    };
    assert_eq!(
        content.as_str(),
        format!("DEEPSEEK_API_KEY={BROKER_CANARY}")
    );
    assert!(secret_captures.is_empty());
    assert!(plaintext_secret_ack);
}

#[test]
fn escape_returns_to_the_untouched_draft() {
    let mut s = state();
    typed(&mut s, &format!("DEEPSEEK_API_KEY={BROKER_CANARY}"));
    reduce(&mut s, key(KeyCode::Enter));
    let effects = reduce(&mut s, key(KeyCode::Esc));
    assert!(effects.is_empty());
    assert!(s.overlay.is_none());
    assert_eq!(
        s.composer.text(),
        format!("DEEPSEEK_API_KEY={BROKER_CANARY}")
    );
}

#[test]
fn ordinary_code_is_not_interrupted_by_the_review() {
    let mut s = state();
    typed(&mut s, "let password = config.password;");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert_eq!(
        submitted(&effects).0,
        ClientCommand::SubmitMessage {
            session_id: SessionId::new("s1"),
            content: "let password = config.password;".to_string(),
            attachments: Vec::new(),
        }
    );
}

#[test]
fn secret_slash_opens_a_masked_field_and_capture_fills_the_composer() {
    let mut s = state();
    typed(&mut s, "/secret");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "{effects:?}");
    assert!(matches!(
        s.overlay,
        Some(leveler_tui::overlay::Overlay::SecurePaste(_))
    ));

    typed(&mut s, BROKER_CANARY);
    // The field renders a mask, never the value.
    let content = leveler_tui::overlay::content(
        s.overlay.as_ref().unwrap(),
        &leveler_tui::Theme::no_color(),
        80,
        leveler_tui::Locale::Zh,
    );
    let rendered: String = content
        .lines
        .iter()
        .flat_map(|line| line.spans.iter().map(|span| span.content.clone()))
        .collect();
    assert!(!rendered.contains(BROKER_CANARY), "{rendered}");

    let effects = reduce(&mut s, key(KeyCode::Enter));
    let request_id = match effects.as_slice() {
        [
            Effect::Send(ClientCommand::CaptureSecret {
                request_id, value, ..
            }),
        ] => {
            assert_eq!(value.expose(), BROKER_CANARY);
            request_id.clone()
        }
        other => panic!("expected CaptureSecret, got {other:?}"),
    };
    assert_eq!(s.pending_secret_paste.as_ref(), Some(&request_id));

    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SecretCaptured {
            session_id: SessionId::new("s1"),
            request_id: request_id.clone(),
            secret_ref: "sec_0123456789abcdef0123456789abcdef".into(),
            masked: "•••••• (33 chars)".into(),
            key_hint: None,
        }),
    );
    assert_eq!(
        s.composer.text(),
        "[secret:sec_0123456789abcdef0123456789abcdef]"
    );
    assert!(s.pending_secret_paste.is_none());
}

#[test]
fn a_local_slash_command_that_cannot_take_custody_is_refused() {
    let mut s = state();
    typed(&mut s, &format!("/remember my key is {BROKER_CANARY}"));
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "{effects:?}");
    assert!(s.overlay.is_none(), "no custody lane exists for /remember");
    assert!(
        notification_text(&s).contains("/secret"),
        "{}",
        notification_text(&s)
    );
}

#[test]
fn a_captured_steer_uses_the_steer_command_not_a_new_turn() {
    let mut s = busy_state();
    typed(
        &mut s,
        &format!("顺便配置 DEEPSEEK_API_KEY={BROKER_CANARY}"),
    );
    reduce(&mut s, key(KeyCode::Enter));
    let effects = reduce(&mut s, key(KeyCode::Enter));
    match effects.as_slice() {
        [
            Effect::Submit {
                command:
                    ClientCommand::SteerUserInput {
                        content,
                        secret_captures,
                        plaintext_secret_ack,
                        message_id: Some(_),
                        ..
                    },
                ..
            },
        ] => {
            assert!(!content.contains(BROKER_CANARY), "{content}");
            assert_eq!(secret_captures.len(), 1);
            assert!(!plaintext_secret_ack);
        }
        other => panic!("expected one captured steer, got {other:?}"),
    }
    assert!(s.composer.is_empty());
}

#[test]
fn secret_revoke_sends_the_reference_and_nothing_else() {
    let mut s = state();
    typed(
        &mut s,
        "/secret revoke [secret:sec_0123456789abcdef0123456789abcdef]",
    );
    let effects = reduce(&mut s, key(KeyCode::Enter));
    match effects.as_slice() {
        [Effect::Send(ClientCommand::RevokeSecret { secret_ref, .. })] => {
            assert_eq!(secret_ref, "sec_0123456789abcdef0123456789abcdef")
        }
        other => panic!("expected RevokeSecret, got {other:?}"),
    }
    assert!(s.overlay.is_none());
}

#[test]
fn secret_revoke_without_a_reference_is_a_usage_notice() {
    let mut s = state();
    typed(&mut s, "/secret revoke");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "{effects:?}");
    assert!(
        notification_text(&s).contains("revoke"),
        "{}",
        notification_text(&s)
    );
}

/// One label can introduce an account pair. The review must offer every
/// candidate, because the runtime rescans the whole message: a value the
/// review never showed is an unrecoverable refusal.
#[test]
fn every_adjacent_credential_is_offered_for_capture() {
    let mut s = state();
    typed(&mut s, "帐号密码：Alice2024 UpStream9x");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "{effects:?}");
    let Some(leveler_tui::overlay::Overlay::SecretReview(review)) = s.overlay.as_ref() else {
        panic!("expected the credential review");
    };
    assert_eq!(review.findings.len(), 2, "{:?}", review.findings.len());
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let ClientCommand::SubmitUserInput {
        content,
        secret_captures,
        ..
    } = secret_review_command(&effects)
    else {
        unreachable!()
    };
    assert_eq!(secret_captures.len(), 2);
    assert_eq!(content.matches("{{secret-capture:").count(), 2, "{content}");
}

/// A reviewed submission has no recallable history form: the mask is a
/// display, and the raw text is a credential. ↑ must not offer either.
#[test]
fn a_reviewed_submission_does_not_enter_recall_history() {
    for (text, capture) in [
        (format!("部署 DEEPSEEK_API_KEY={BROKER_CANARY}"), true),
        (format!("部署 DEEPSEEK_API_KEY={BROKER_CANARY}"), false),
    ] {
        let mut s = state();
        typed(&mut s, &text);
        reduce(&mut s, key(KeyCode::Enter));
        if !capture {
            reduce(&mut s, key(KeyCode::Down));
        }
        let effects = reduce(&mut s, key(KeyCode::Enter));
        assert_eq!(effects.len(), 1, "{effects:?}");
        let history = s.composer.history().join("\n");
        assert!(
            !history.contains(BROKER_CANARY),
            "raw value recalled: {history}"
        );
        assert!(
            !history.contains("••••••"),
            "display mask recalled: {history}"
        );
    }
}

/// A capture the runtime refuses returns the user's exact draft (values and
/// pictures), so the safe-capture flow can continue without retyping.
#[test]
fn a_rejected_capture_restores_the_raw_draft_and_its_pictures() {
    let mut s = state();
    s.vision = true;
    let draft = "帐号密码：Alice2024 UpStream9x，请部署到生产";
    typed(&mut s, draft);
    s.pending_attachments.push(attachment("console.png"));
    s.composer.insert_image_token();
    let expected = s.composer.canonical_text();
    reduce(&mut s, key(KeyCode::Enter));
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let (command_id, command) = match effects.as_slice() {
        [
            Effect::Submit {
                command,
                command_id,
            },
        ] => (command_id.clone(), command.clone()),
        other => panic!("expected one Submit, got {other:?}"),
    };
    assert!(matches!(command, ClientCommand::SubmitUserInput { .. }));
    assert!(s.composer.is_empty());

    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionRejected {
            command_id,
            message: "消息中仍有未安全接管的疑似凭据".into(),
            recovery: false,
            snapshot: None,
        }),
    );
    assert_eq!(
        s.composer.canonical_text(),
        expected,
        "the raw words and the picture reference are back"
    );
    assert_eq!(s.pending_attachments.len(), 1);
    let history = s.composer.history().join("\n");
    assert!(!history.contains("Alice2024"), "{history}");
    assert!(!history.contains("••••••"), "{history}");
}

/// A transcript mask is a display form, not a value. Submitting it would
/// deliver a fake credential, so the composer refuses and keeps the draft.
#[test]
fn a_display_mask_is_not_sent_as_a_credential() {
    let mut s = state();
    let text = "部署用的密码是 •••••• (9 chars)";
    typed(&mut s, text);
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(s.composer.text(), text, "the draft is kept");
    assert!(
        notification_text(&s).contains("脱敏"),
        "{}",
        notification_text(&s)
    );
}

/// A refused secret steer never becomes a message: its optimistic row is
/// removed, the raw draft comes back, and the still-running turn is not
/// reported idle by this client.
#[test]
fn a_rejected_secret_steer_removes_its_ghost_row_and_restores_the_draft() {
    let mut s = opened();
    s.status = RuntimeStatus::Busy;
    let draft = format!("补充 DEEPSEEK_API_KEY={BROKER_CANARY}");
    typed(&mut s, &draft);
    reduce(&mut s, key(KeyCode::Enter));
    let effects = reduce(&mut s, key(KeyCode::Enter));
    let (command_id, message_id) = match effects.as_slice() {
        [
            Effect::Submit {
                command:
                    ClientCommand::SteerUserInput {
                        message_id: Some(message_id),
                        ..
                    },
                command_id,
            },
        ] => (command_id.clone(), message_id.clone()),
        other => panic!("expected one secret steer, got {other:?}"),
    };
    assert!(
        s.transcript.input_state(&message_id).is_some(),
        "the steer is painted while sending"
    );

    reduce(
        &mut s,
        Action::EffectCompleted(EffectCompletion::SubmissionRejected {
            command_id,
            message: "消息中仍有未安全接管的疑似凭据".into(),
            recovery: false,
            snapshot: None,
        }),
    );
    assert_eq!(s.composer.canonical_text(), draft, "the raw draft returns");
    assert_eq!(
        s.transcript.input_state(&message_id),
        None,
        "a steer the runtime refused leaves no ghost row"
    );
    assert_eq!(
        s.status,
        RuntimeStatus::Busy,
        "the running turn still owns the session"
    );
}

/// R2-02: a configured provider/model whose names merely contain a credential
/// cue (`taotoken` contains `token`, and the model id mixes letters/digits)
/// must switch exactly as the picker does. The picker sends SelectModel
/// directly; `/model <ref>` must produce the same command for the same
/// catalog-qualified reference instead of being refused by the credential
/// heuristic before the command parser sees it.
#[test]
fn slash_model_accepts_a_configured_reference_that_looks_credential_shaped() {
    let mut s = opened();
    let configured =
        leveler_client_protocol::ModelRef::parse("taotoken/deepseek-v4.1-flash-1214").unwrap();
    s.available_models = vec![configured.clone()];
    typed(&mut s, "/model taotoken/deepseek-v4.1-flash-1214");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::SendTracked { command: ClientCommand::SelectModel { model, .. }, .. }]
                if *model == configured
        ),
        "a configured model reference must switch like the picker: {effects:?} notice={:?}",
        s.notification
    );
    assert!(s.pending_model.is_some());

    typed(&mut s, "/model default taotoken/deepseek-v4.1-flash-1214");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::SendTracked { command: ClientCommand::SetDefaultModel { model, .. }, .. }]
                if *model == configured
        ),
        "the explicit default form resolves the same configured reference: {effects:?} notice={:?}",
        s.notification
    );
}

/// R2-02 negative half: the structured exemption covers only a reference the
/// picker's catalog actually qualifies. Unknown models and credential-shaped
/// values still never become SelectModel commands.
#[test]
fn slash_model_never_exempts_unconfigured_models_or_real_credentials() {
    let mut s = opened();
    s.available_models = vec![
        leveler_client_protocol::ModelRef::parse("taotoken/deepseek-v4.1-flash-1214").unwrap(),
    ];

    typed(&mut s, "/model taotoken/not-configured-42");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        effects.is_empty(),
        "unconfigured model must not be sent: {effects:?}"
    );
    assert!(s.notification.is_some(), "the refusal is visible");

    typed(&mut s, "/model sk-ant-secretvalue1234567890");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        effects.is_empty(),
        "a real credential shape must never switch: {effects:?}"
    );
    assert!(
        s.composer.text().contains("sk-ant-secretvalue1234567890"),
        "the draft is preserved for the user to edit"
    );

    typed(&mut s, "/remember sk-ant-secretvalue1234567890");
    let effects = reduce(&mut s, key(KeyCode::Enter));
    assert!(
        effects.is_empty(),
        "/remember still refuses credentials: {effects:?}"
    );
}
