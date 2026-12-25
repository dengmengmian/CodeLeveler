//! Write/edit title rows: one shared head carries the path and the +/− stats,
//! no separate change-count row is painted, zero values use secondary ink,
//! and only trusted applied diffs produce stats.

use leveler_client_protocol::{
    MessageId, PermissionContract, PermissionProfile, RuntimeEvent, SessionId, ToolCallId,
    UiSessionSnapshot,
};
use leveler_tui::action::Action;
use leveler_tui::conversation::build::build_conversation_lines_with_hits;
use leveler_tui::reducer::reduce;
use leveler_tui::state::{AppState, Boot};
use leveler_tui::theme::Theme;
use leveler_tui::transcript::TranscriptItem;
use ratatui::style::Color;
use ratatui::text::Line;
use unicode_width::UnicodeWidthStr;

fn snapshot(repo: Option<&str>) -> UiSessionSnapshot {
    UiSessionSnapshot {
        identity: None,
        history: None,
        id: SessionId::new("s1"),
        execution_workspace: None,
        repository: repo.map(str::to_string),
        task_status: None,
        task_terminal: None,
        goal: "g".into(),
        title: None,
        model: None,
        configured_model: None,
        model_switch: None,
        mode: PermissionProfile::Assisted,
        permission_contract: PermissionContract::V1,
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
    }
}

fn state() -> AppState {
    let mut s = AppState::new(
        Theme::dark(),
        Boot {
            session_id: SessionId::new("s1"),
            user: "u".into(),
            version: "test".into(),
            show_welcome: false,
            draft_path: None,
            history_path: None,
            context_window: 200_000,
            locale: leveler_tui::Locale::Zh,
            untrusted_config: Vec::new(),
            model_notice: None,
            thinking: None,
        },
    );
    s.size = (120, 40);
    s.conv.rect = Some((0, 2, 120, 30));
    reduce(
        &mut s,
        Action::Runtime(RuntimeEvent::SessionOpened {
            session: snapshot(Some("/work/acme")),
        }),
    );
    s
}

fn start(s: &mut AppState, id: &str, name: &str, args: &str) {
    reduce(
        s,
        Action::Runtime(RuntimeEvent::ToolCallStarted {
            id: ToolCallId::new(id),
            name: name.into(),
            arguments: args.into(),
            parallel: false,
            model_step: Some(1),
            answer_effect: None,
        }),
    );
}

fn complete(s: &mut AppState, id: &str, preview: &str, diff: Option<&str>) {
    reduce(
        s,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id: ToolCallId::new(id),
            ok: true,
            preview: preview.into(),
            duration_ms: 100,
            applied_diff: diff.map(str::to_string),
        }),
    );
}

fn close_group(s: &mut AppState, id: &str) {
    reduce(
        s,
        Action::Runtime(RuntimeEvent::AssistantMessageStarted {
            message_id: MessageId::new(id),
        }),
    );
}

fn text(line: &Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

fn lines(s: &AppState, width: usize) -> Vec<Line<'static>> {
    build_conversation_lines_with_hits(s, width).0
}

fn head<'a>(lines: &'a [Line<'static>], needle: &str) -> &'a Line<'static> {
    lines
        .iter()
        .find(|line| text(line).contains(needle))
        .unwrap_or_else(|| panic!("no line containing {needle:?}"))
}

fn fg_of(line: &Line<'_>, needle: &str) -> Option<Color> {
    line.spans
        .iter()
        .find(|span| span.content.contains(needle))
        .and_then(|span| span.style.fg)
}

fn write_diff(path: &str) -> String {
    let mut diff = format!("--- a/{path}\n+++ b/{path}\n@@ -0,0 +1,9 @@\n");
    for i in 1..=9 {
        diff.push_str(&format!("+line{i}\n"));
    }
    diff
}

fn edit_diff(path: &str) -> String {
    let mut diff = format!("--- a/{path}\n+++ b/{path}\n@@ -1,2 +1,6 @@\n");
    diff.push_str("-old1\n-old2\n");
    for i in 1..=6 {
        diff.push_str(&format!("+new{i}\n"));
    }
    diff
}

#[test]
fn write_and_edit_titles_put_path_and_stats_on_the_same_row() {
    let mut s = state();
    let wdiff = write_diff("src/main.rs");
    start(
        &mut s,
        "w1",
        "write",
        r#"{"path":"/work/acme/src/main.rs","content":"x"}"#,
    );
    complete(&mut s, "w1", "ok", Some(&wdiff));
    close_group(&mut s, "a1");

    let ediff = edit_diff("Cargo.toml");
    start(
        &mut s,
        "e1",
        "edit",
        r#"{"path":"/work/acme/Cargo.toml","old_text":"old","new_text":"new"}"#,
    );
    complete(&mut s, "e1", "ok", Some(&ediff));
    close_group(&mut s, "a2");

    let out = lines(&s, 100);
    let all = out.iter().map(text).collect::<Vec<_>>().join("\n");
    assert!(!all.contains("处修改"), "no redundant change count:\n{all}");
    assert!(
        !all.contains("changes"),
        "no redundant change count:\n{all}"
    );

    let write_head = head(&out, "写入文件");
    let write_text = text(write_head);
    assert!(
        write_text.contains("src/main.rs") && write_text.contains("+9 −0"),
        "write title carries path and stats on one row: {write_text:?}"
    );
    let edit_head = head(&out, "编辑文件");
    let edit_text = text(edit_head);
    assert!(
        edit_text.contains("Cargo.toml") && edit_text.contains("+6 −2"),
        "edit title carries path and stats on one row: {edit_text:?}"
    );
    // The complete applied diff still paints below the title rows.
    assert!(all.contains("line9"), "write body diff painted:\n{all}");
    assert!(all.contains("new6"), "edit body diff painted:\n{all}");
    assert!(
        edit_text.find("Cargo.toml").unwrap() < edit_text.find("+6 −2").unwrap(),
        "stats trail the path: {edit_text:?}"
    );
}

#[test]
fn nonzero_stats_use_direction_ink_and_zero_uses_secondary_gray() {
    let mut s = state();
    let wdiff = write_diff("src/main.rs");
    start(
        &mut s,
        "w1",
        "write",
        r#"{"path":"/work/acme/src/main.rs","content":"x"}"#,
    );
    complete(&mut s, "w1", "ok", Some(&wdiff));
    close_group(&mut s, "a1");
    let ediff = edit_diff("Cargo.toml");
    start(
        &mut s,
        "e1",
        "edit",
        r#"{"path":"/work/acme/Cargo.toml","old_text":"old","new_text":"new"}"#,
    );
    complete(&mut s, "e1", "ok", Some(&ediff));
    close_group(&mut s, "a2");

    let theme = Theme::dark();
    let out = lines(&s, 100);
    let write_head = head(&out, "写入文件");
    assert_eq!(
        fg_of(write_head, "+9"),
        Some(theme.diff.added),
        "nonzero addition is green"
    );
    assert_eq!(
        fg_of(write_head, "−0"),
        Some(theme.text.secondary),
        "zero removal uses secondary gray"
    );
    let edit_head = head(&out, "编辑文件");
    assert_eq!(fg_of(edit_head, "+6"), Some(theme.diff.added));
    assert_eq!(fg_of(edit_head, "−2"), Some(theme.diff.removed));
}

#[test]
fn long_path_keeps_its_stats_on_one_row_within_the_width() {
    let mut s = state();
    let path = "/work/acme/backend/internal/httpapi/cookies_test.go";
    let diff = edit_diff("backend/internal/httpapi/cookies_test.go");
    start(
        &mut s,
        "e1",
        "edit",
        &serde_json::json!({
            "path": path,
            "old_text": "old",
            "new_text": "new"
        })
        .to_string(),
    );
    complete(&mut s, "e1", "ok", Some(&diff));
    close_group(&mut s, "a1");

    let out = lines(&s, 40);
    let row = head(&out, "编辑文件");
    let row_text = text(row);
    assert!(row_text.contains("+6 −2"), "stats survive: {row_text:?}");
    assert!(
        row_text.contains("cookies_test.go"),
        "name survives: {row_text:?}"
    );
    assert!(row_text.contains('…'), "long path is elided: {row_text:?}");
    assert!(
        UnicodeWidthStr::width(row_text.as_str()) <= 40,
        "overflow: {row_text:?}"
    );
}

#[test]
fn missing_or_untrusted_diff_never_forges_stats() {
    let mut s = state();
    start(
        &mut s,
        "w1",
        "write",
        r#"{"path":"/work/acme/src/main.rs","content":"x"}"#,
    );
    complete(&mut s, "w1", "ok", None);
    close_group(&mut s, "a1");
    start(
        &mut s,
        "e1",
        "edit",
        r#"{"path":"/work/acme/src/lib.rs","old_text":"old","new_text":"new"}"#,
    );
    // Still running: the request is only a preview, not an applied diff.
    close_group(&mut s, "a2");
    let running = s
        .transcript
        .items()
        .iter()
        .position(|item| {
            matches!(item, TranscriptItem::ToolGroup(g)
                if g.calls.iter().any(|c| c.id == ToolCallId::new("e1")))
        })
        .expect("the running edit group");
    assert!(
        s.transcript.set_call_expanded(running, 0, false),
        "collapse the running edit to its title row"
    );

    let out = lines(&s, 120);
    for needle in ["写入文件", "编辑文件"] {
        let row = head(&out, needle);
        let row_text = text(row);
        assert!(
            !row_text.contains("+") && !row_text.contains('−'),
            "{needle} without a trusted diff must carry no stats: {row_text:?}"
        );
    }
    let all = out.iter().map(text).collect::<Vec<_>>().join("\n");
    assert!(!all.contains("处修改"), "{all}");
    assert!(
        all.contains("无可用 diff"),
        "the write states the diff is unavailable:\n{all}"
    );

    // A failed edit never presents its request as applied statistics.
    let mut failed = state();
    start(
        &mut failed,
        "f1",
        "apply_patch",
        r#"{"patch":"*** Begin Patch\n*** Update File: src/worker.rs\n@@ -41,2 +41,3 @@\n sem chan\n+lightSem chan\n*** End Patch"}"#,
    );
    reduce(
        &mut failed,
        Action::Runtime(RuntimeEvent::ToolCallCompleted {
            exit_code: None,
            stop: None,
            id: ToolCallId::new("f1"),
            ok: false,
            preview: "failed to apply hunk to src/worker.rs: context not found".into(),
            duration_ms: 100,
            applied_diff: None,
        }),
    );
    close_group(&mut failed, "a3");
    let failed_text = lines(&failed, 120)
        .iter()
        .map(text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !failed_text.contains("处修改") && !failed_text.contains("+1"),
        "failed edit shows no forged stats:\n{failed_text}"
    );
    assert!(
        failed_text.contains("context not found"),
        "the failure reason stays visible:\n{failed_text}"
    );
}
