//! Unified file-path presentation.
//!
//! Tool rows show workspace-relative paths inside the session's own workspace,
//! `~/` for other files under HOME, and absolute paths for everything else.
//! Long paths middle-elide to the row's width; details keep the complete path.
//! The path is presentation only and never changes the tool call itself.

use leveler_client_protocol::{
    MessageId, PermissionProfile, RuntimeEvent, SessionId, ToolCallId, UiSessionSnapshot,
};
use leveler_tui::action::Action;
use leveler_tui::conversation::build::build_conversation_lines_with_hits;
use leveler_tui::conversation::interaction::toggle_fold;
use leveler_tui::reducer::reduce;
use leveler_tui::state::{AppState, Boot};
use leveler_tui::theme::Theme;
use leveler_tui::transcript::TranscriptItem;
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
        permission_contract: leveler_client_protocol::PermissionContract::V1,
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

fn state(repo: Option<&str>) -> AppState {
    let mut s = AppState::new(
        Theme::no_color(),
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
            session: snapshot(repo),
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

fn tool(s: &mut AppState, id: &str, name: &str, args: &str, preview: &str, diff: Option<&str>) {
    start(s, id, name, args);
    complete(s, id, preview, diff);
}

fn lines_at(s: &AppState, width: usize) -> Vec<String> {
    build_conversation_lines_with_hits(s, width)
        .0
        .into_iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        })
        .collect()
}

fn find_line<'a>(lines: &'a [String], needle: &str) -> &'a str {
    lines
        .iter()
        .find(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("no line containing {needle:?}: {lines:#?}"))
}

fn open_process_fold(s: &mut AppState) {
    let item = first_group_item(s);
    toggle_fold(s, item);
}

fn first_group_item(s: &AppState) -> usize {
    s.transcript
        .items()
        .iter()
        .position(|item| matches!(item, TranscriptItem::ToolGroup(_)))
        .expect("a tool group")
}

#[test]
fn workspace_file_shows_workspace_relative_path() {
    let mut s = state(Some("/work/acme"));
    tool(
        &mut s,
        "t1",
        "read",
        r#"{"path":"/work/acme/src/main.rs"}"#,
        "fn main() {}",
        None,
    );
    close_group(&mut s, "a1");
    open_process_fold(&mut s);
    let lines = lines_at(&s, 100);
    let row = find_line(&lines, "src/main.rs");
    assert!(!row.contains("/work/acme"), "root not repeated: {row:?}");
    assert!(row.trim_start().starts_with('●'), "{row:?}");
}

#[test]
fn outside_workspace_file_stays_absolute() {
    let mut s = state(Some("/work/acme"));
    tool(
        &mut s,
        "t1",
        "read",
        r#"{"path":"/other/project/src/main.rs"}"#,
        "fn main() {}",
        None,
    );
    close_group(&mut s, "a1");
    open_process_fold(&mut s);
    let lines = lines_at(&s, 100);
    let row = find_line(&lines, "/other/project/src/main.rs");
    assert!(row.contains("/other/project/src/main.rs"), "{row:?}");
}

#[test]
fn home_file_uses_tilde_shorthand() {
    let home = std::env::var("HOME").expect("HOME");
    let mut s = state(Some("/work/acme"));
    let path = std::path::Path::new(&home)
        .join(".leveler")
        .join("config.yaml")
        .to_string_lossy()
        .into_owned();
    tool(
        &mut s,
        "t1",
        "read",
        &serde_json::json!({ "path": path }).to_string(),
        "key: value",
        None,
    );
    close_group(&mut s, "a1");
    open_process_fold(&mut s);
    let lines = lines_at(&s, 100);
    let expected = if cfg!(windows) {
        r"~\.leveler\config.yaml"
    } else {
        "~/.leveler/config.yaml"
    };
    let row = find_line(&lines, expected);
    assert!(row.contains(expected), "{row:?}");
    assert!(!row.contains(&home), "home prefix collapsed: {row:?}");
}

#[test]
fn same_name_in_different_dirs_stays_distinguishable() {
    let mut s = state(Some("/work/acme"));
    tool(
        &mut s,
        "t1",
        "read",
        r#"{"path":"/work/acme/a/mod.rs"}"#,
        "a",
        None,
    );
    complete(&mut s, "t1", "a", None);
    close_group(&mut s, "a1");
    open_process_fold(&mut s);
    let lines = lines_at(&s, 100);
    assert!(lines.iter().any(|l| l.contains("a/mod.rs")), "{lines:#?}");
    assert!(
        !lines
            .iter()
            .any(|l| l.trim_end().ends_with("mod.rs") && !l.contains("a/mod.rs")),
        "never basename-only: {lines:#?}"
    );

    let mut s2 = state(Some("/work/acme"));
    tool(
        &mut s2,
        "t1",
        "read",
        r#"{"path":"/work/acme/b/mod.rs"}"#,
        "b",
        None,
    );
    close_group(&mut s2, "a1");
    open_process_fold(&mut s2);
    let lines = lines_at(&s2, 100);
    assert!(lines.iter().any(|l| l.contains("b/mod.rs")), "{lines:#?}");
}

#[test]
fn long_path_middle_elides_but_keeps_name_and_stats() {
    let path = "/work/acme/backend/internal/httpapi/cookies_test.go";
    let diff = "--- a/backend/internal/httpapi/cookies_test.go\n\
+++ b/backend/internal/httpapi/cookies_test.go\n\
@@ -0,0 +1,3 @@\n+line 0\n+line 1\n+line 2\n";
    let mut s = state(Some("/work/acme"));
    let args = serde_json::json!({ "path": path, "old": "", "new": "x" }).to_string();
    start(&mut s, "t1", "edit", &args);
    complete(&mut s, "t1", "ok", Some(diff));
    close_group(&mut s, "a1");
    // Collapse the edit so the row carries the stats.
    let item = first_group_item(&s);
    let _ = s.transcript.set_call_expanded(item, 0, false);
    let width = 40;
    let lines = lines_at(&s, width);
    let row = find_line(&lines, "编辑文件");
    assert!(row.contains('…'), "middle elision expected: {row:?}");
    assert!(row.contains("cookies_test.go"), "filename kept: {row:?}");
    assert!(!row.contains("httpapi"), "middle omitted: {row:?}");
    assert!(row.contains("+3"), "added stat kept: {row:?}");
    assert!(row.contains("−0"), "removed stat kept: {row:?}");
    assert!(
        UnicodeWidthStr::width(row) <= width,
        "row exceeds {width}: {row:?} ({})",
        UnicodeWidthStr::width(row)
    );
    // The full width shows the complete workspace-relative path.
    let wide = lines_at(&s, 120);
    let wide_row = find_line(&wide, "编辑文件");
    assert!(
        wide_row.contains("backend/internal/httpapi/cookies_test.go"),
        "{wide_row:?}"
    );
}

#[test]
fn unicode_and_spaces_are_measured_by_display_width() {
    let path = "/work/acme/文档 资料/设计稿/最终版本 报告.md";
    let mut s = state(Some("/work/acme"));
    tool(
        &mut s,
        "t1",
        "read",
        &serde_json::json!({ "path": path }).to_string(),
        "content",
        None,
    );
    close_group(&mut s, "a1");
    open_process_fold(&mut s);
    for width in [24usize, 30, 40, 60] {
        let lines = lines_at(&s, width);
        let row = lines
            .iter()
            .find(|line| line.contains("1 行"))
            .unwrap_or_else(|| panic!("no read row at width {width}: {lines:#?}"));
        assert!(
            UnicodeWidthStr::width(row.as_str()) <= width,
            "width {width}: {row:?} ({})",
            UnicodeWidthStr::width(row.as_str())
        );
    }
    for width in [40usize, 60] {
        let lines = lines_at(&s, width);
        let row = find_line(&lines, "报告");
        assert!(
            row.contains("报告"),
            "width {width}: filename kept: {row:?}"
        );
    }
    let lines = lines_at(&s, 100);
    assert!(
        lines
            .iter()
            .any(|l| l.contains("文档 资料/设计稿/最终版本 报告.md")),
        "{lines:#?}"
    );
}

#[test]
fn windows_drive_and_separators_relativize_against_workspace() {
    let mut s = state(Some(r"C:\work\acme"));
    tool(
        &mut s,
        "t1",
        "read",
        r#"{"path":"C:\\work\\acme\\src\\main.rs"}"#,
        "fn main() {}",
        None,
    );
    close_group(&mut s, "a1");
    open_process_fold(&mut s);
    let lines = lines_at(&s, 100);
    let row = find_line(&lines, "src\\main.rs");
    assert!(row.contains(r"src\main.rs"), "{row:?}");
    assert!(!row.contains(r"work\acme"), "root not repeated: {row:?}");
}

#[test]
fn details_reveal_the_complete_path_when_row_was_elided() {
    let path = "/work/acme/crates/leveler-agent/src/executor/host.rs";
    let mut s = state(Some("/work/acme"));
    tool(
        &mut s,
        "t1",
        "read",
        &serde_json::json!({ "path": path }).to_string(),
        "fn host() {}",
        None,
    );
    close_group(&mut s, "a1");
    open_process_fold(&mut s);
    let narrow = lines_at(&s, 32);
    let row = find_line(&narrow, "host.rs");
    assert!(row.contains('…'), "row is elided at narrow width: {row:?}");
    assert!(
        !row.contains("crates/leveler-agent/src/executor"),
        "{row:?}"
    );

    let item = first_group_item(&s);
    s.transcript.set_call_expanded(item, 0, true);
    let expanded = lines_at(&s, 80);
    assert!(
        expanded.iter().any(|l| l.contains(path)),
        "expanded detail shows the complete path: {expanded:#?}"
    );
    assert!(
        expanded
            .iter()
            .any(|l| l.contains("crates/leveler-agent/src/executor/host.rs")),
        "{expanded:#?}"
    );
}

#[test]
fn edit_details_reveal_complete_path() {
    let path = "/work/acme/crates/leveler-agent/src/executor/host.rs";
    let diff = "--- a/crates/leveler-agent/src/executor/host.rs\n\
+++ b/crates/leveler-agent/src/executor/host.rs\n\
@@ -1 +1 @@\n-old\n+new\n";
    let mut s = state(Some("/work/acme"));
    let args = serde_json::json!({
        "path": path,
        "old_text": "old",
        "new_text": "new"
    })
    .to_string();
    start(&mut s, "t1", "edit", &args);
    complete(&mut s, "t1", "ok", Some(diff));
    close_group(&mut s, "a1");
    let lines = lines_at(&s, 100);
    assert!(
        lines
            .iter()
            .any(|l| l.contains("crates/leveler-agent/src/executor/host.rs")),
        "{lines:#?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains("+ new") || l.contains("new")),
        "{lines:#?}"
    );
}

#[test]
fn resize_recomputes_path_display_without_stale_elision() {
    let path = "/work/acme/backend/internal/httpapi/cookies_test.go";
    let mut s = state(Some("/work/acme"));
    tool(
        &mut s,
        "t1",
        "read",
        &serde_json::json!({ "path": path }).to_string(),
        "package httpapi",
        None,
    );
    close_group(&mut s, "a1");
    open_process_fold(&mut s);
    let wide = lines_at(&s, 120);
    assert!(
        wide.iter()
            .any(|l| l.contains("backend/internal/httpapi/cookies_test.go")),
        "{wide:#?}"
    );
    let narrow = lines_at(&s, 36);
    let row = find_line(&narrow, "cookies_test.go");
    assert!(UnicodeWidthStr::width(row) <= 36, "{row:?}");
    let wide_again = lines_at(&s, 120);
    assert!(
        wide_again
            .iter()
            .any(|l| l.contains("backend/internal/httpapi/cookies_test.go")),
        "resize back restores full path: {wide_again:#?}"
    );
}

#[test]
fn historical_session_uses_its_own_workspace_not_the_current_one() {
    // Session A ran in /old/repo; replaying it keeps A's paths relative to A.
    let mut old = state(Some("/old/repo"));
    tool(
        &mut old,
        "t1",
        "read",
        r#"{"path":"/old/repo/src/history.rs"}"#,
        "fn history() {}",
        None,
    );
    close_group(&mut old, "a1");
    open_process_fold(&mut old);
    let old_lines = lines_at(&old, 100);
    let row = find_line(&old_lines, "src/history.rs");
    assert!(!row.contains("/old/repo"), "{row:?}");

    // The same historical record opened while the current session belongs to
    // /new/repo is NOT reinterpreted relative to /new/repo.
    let mut current = state(Some("/new/repo"));
    reduce(
        &mut current,
        Action::Runtime(RuntimeEvent::SessionHistoryLoaded {
            query_id: Some(leveler_client_protocol::CommandId::new("q")),
            session_id: SessionId::new("s1"),
            entries: Vec::new(),
            omitted_turns: 0,
        }),
    );
    // Directly replaying the old absolute path under the new workspace still
    // keeps it absolute (outside the new workspace).
    tool(
        &mut current,
        "t1",
        "read",
        r#"{"path":"/old/repo/src/history.rs"}"#,
        "fn history() {}",
        None,
    );
    close_group(&mut current, "a1");
    open_process_fold(&mut current);
    let current_lines = lines_at(&current, 100);
    let row = find_line(&current_lines, "/old/repo/src/history.rs");
    assert!(row.contains("/old/repo/src/history.rs"), "{row:?}");
    assert!(!row.contains("  src/history.rs"), "{row:?}");
}
