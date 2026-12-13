//! P1 gate for the Core Primitive Foundation: `read`.
//!
//! `ls`, `find` and `grep` are retired: search and listing are ordinary
//! `command` lines. This file keeps the read-side contract that remains. Every assertion here is mechanical: bounded output,
//! deterministic semantics that do not change with the machine, honest UTF-8,
//! and a stale-write guarantee that survives the refactor.

use leveler_execution::{PermissionProfile, Workspace};
use leveler_tools::ToolContext;
use leveler_tools::default_registry;
use tokio_util::sync::CancellationToken;

fn workspace(name: &str) -> (tempfile::TempDir, ToolContext) {
    let dir = tempfile::Builder::new()
        .prefix(&format!("leveler-p1-{name}-"))
        .tempdir()
        .unwrap();
    let ws = Workspace::new(dir.path()).unwrap();
    let ctx = ToolContext::new(ws, PermissionProfile::RequestApproval);
    (dir, ctx)
}

async fn call(ctx: &ToolContext, tool: &str, args: serde_json::Value) -> (bool, String) {
    let out = default_registry()
        .execute(tool, args, ctx.clone(), CancellationToken::new())
        .await
        .unwrap_or_else(|e| panic!("{tool} failed: {e}"));
    (out.is_error, out.content)
}

// ---------------------------------------------------------------- READ

/// A 100 MB file must still support a bounded window read. Refusing on size
/// and pointing the model at `sed`/`head`/`tail` is an incomplete primitive,
/// not a limit (§1.1, §18.3 A).
#[tokio::test]
async fn read_serves_a_bounded_window_of_a_very_large_file() {
    let (dir, ctx) = workspace("read-large");
    let path = dir.path().join("huge.txt");
    let line = "x".repeat(99);
    let mut body = String::with_capacity(12 * 1024 * 1024);
    for i in 0..120_000 {
        body.push_str(&format!("{i:06}{line}\n"));
    }
    assert!(
        body.len() > 10 * 1024 * 1024,
        "fixture must exceed the old cap"
    );
    std::fs::write(&path, &body).unwrap();

    let (is_error, content) = call(
        &ctx,
        "read",
        serde_json::json!({"path": "huge.txt", "start_line": 119_990, "end_line": 119_995}),
    )
    .await;
    assert!(
        !is_error,
        "a bounded window of a large file must succeed: {content}"
    );
    assert!(
        content.contains("119989"),
        "window content missing: {content}"
    );
    assert!(
        !content.contains("sed") && !content.contains("head") && !content.contains("tail"),
        "read must not push the model to a shell to page a large file: {content}"
    );
}

/// Invalid UTF-8 is reported, never silently rewritten into U+FFFD text that
/// the model would then treat as the file's contents (§1.1, §18.3 A).
#[tokio::test]
async fn read_reports_invalid_utf8_instead_of_inventing_text() {
    let (dir, ctx) = workspace("read-utf8");
    // Valid ASCII first line, then a lone continuation byte: no NUL anywhere,
    // so the old 8 KB NUL scan let this through the lossy path.
    std::fs::write(dir.path().join("bad.txt"), b"ok\nbad: \xC3\x28 tail\n").unwrap();

    let (is_error, content) = call(&ctx, "read", serde_json::json!({"path": "bad.txt"})).await;
    assert!(
        is_error,
        "invalid UTF-8 must be an explicit error: {content}"
    );
    assert!(
        content.to_lowercase().contains("utf-8"),
        "the error must name the constraint that was violated: {content}"
    );
    assert!(
        !content.contains('\u{FFFD}'),
        "replacement characters must not be presented as file truth: {content}"
    );
}

/// Reading the same unchanged range repeatedly is the model's business. The
/// filesystem reader does not annotate it (§1.1, §25).
#[tokio::test]
async fn read_does_not_nudge_the_model_about_repeated_reads() {
    let (dir, ctx) = workspace("read-repeat");
    std::fs::write(dir.path().join("a.txt"), "one\ntwo\n").unwrap();
    for _ in 0..6 {
        let (is_error, content) = call(&ctx, "read", serde_json::json!({"path": "a.txt"})).await;
        assert!(!is_error, "{content}");
        assert!(
            !content.contains("read multiple times"),
            "read must not editorialize about how often the model reads: {content}"
        );
    }
}

/// The stale-write guarantee is unchanged: a read observes a version, and an
/// edit built on that observation is refused once something else rewrites the
/// file underneath it.
#[tokio::test]
async fn read_still_observes_the_version_that_guards_a_later_edit() {
    let (dir, ctx) = workspace("read-stale");
    let path = dir.path().join("a.txt");
    std::fs::write(&path, "alpha\n").unwrap();

    let (is_error, _) = call(&ctx, "read", serde_json::json!({"path": "a.txt"})).await;
    assert!(!is_error);

    std::fs::write(&path, "rewritten by someone else\n").unwrap();

    let (is_error, content) = call(
        &ctx,
        "edit",
        serde_json::json!({"path": "a.txt", "old_text": "alpha\n", "new_text": "beta\n"}),
    )
    .await;
    assert!(
        is_error,
        "an edit built on a stale observation must be refused: {content}"
    );
}
