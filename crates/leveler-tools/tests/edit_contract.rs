//! The exact-text edit contract: one match by default, no partial writes, and
//! byte-faithful replacements.

use leveler_execution::{PermissionProfile, Workspace};
use leveler_tools::{ToolContext, default_registry};
use tokio_util::sync::CancellationToken;

fn workspace(name: &str, files: &[(&str, &str)]) -> (tempfile::TempDir, ToolContext) {
    let dir = tempfile::Builder::new()
        .prefix(&format!("leveler-edit-contract-{name}-"))
        .tempdir()
        .unwrap();
    for (path, content) in files {
        let full = dir.path().join(path);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(full, content).unwrap();
    }
    let ws = Workspace::new(dir.path()).unwrap();
    let ctx = ToolContext::new(ws, PermissionProfile::FullAccess);
    (dir, ctx)
}

async fn call(ctx: &ToolContext, args: serde_json::Value) -> (bool, String) {
    let out = default_registry()
        .execute("edit_file", args, ctx.clone(), CancellationToken::new())
        .await
        .expect("edit_file is registered");
    (out.is_error, out.content)
}

#[tokio::test]
async fn an_exact_unique_replacement_is_written() {
    let (dir, ctx) = workspace("exact", &[("a.txt", "alpha\nbeta\ngamma\n")]);
    let (is_error, content) = call(
        &ctx,
        serde_json::json!({"path": "a.txt", "old_text": "beta", "new_text": "BETA"}),
    )
    .await;
    assert!(!is_error, "{content}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "alpha\nBETA\ngamma\n"
    );
}

#[tokio::test]
async fn an_ambiguous_match_is_refused_and_writes_nothing() {
    let (dir, ctx) = workspace("ambiguous", &[("a.txt", "same\nsame\n")]);
    let (is_error, content) = call(
        &ctx,
        serde_json::json!({"path": "a.txt", "old_text": "same", "new_text": "changed"}),
    )
    .await;
    assert!(is_error, "{content}");
    assert!(content.contains("2 times"), "{content}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "same\nsame\n"
    );
}

#[tokio::test]
async fn an_absent_match_is_refused_with_the_read_repair() {
    let (dir, ctx) = workspace("absent", &[("a.txt", "actual\n")]);
    let (is_error, content) = call(
        &ctx,
        serde_json::json!({"path": "a.txt", "old_text": "invented", "new_text": "claimed"}),
    )
    .await;
    assert!(is_error, "{content}");
    assert!(content.contains("not found"), "{content}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "actual\n"
    );
}

#[tokio::test]
async fn replace_all_changes_every_occurrence() {
    let (dir, ctx) = workspace("all", &[("a.txt", "x\nx\nx\n")]);
    let (is_error, content) = call(
        &ctx,
        serde_json::json!({
            "path": "a.txt",
            "old_text": "x",
            "new_text": "y",
            "replace_all": true,
        }),
    )
    .await;
    assert!(!is_error, "{content}");
    assert!(content.contains("3 replacements"), "{content}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "y\ny\ny\n"
    );
}

#[tokio::test]
async fn typographic_punctuation_and_spacing_are_not_folded() {
    let (dir, ctx) = workspace("exact-bytes", &[("a.txt", "say \"hi\" now\n")]);
    let (is_error, content) = call(
        &ctx,
        serde_json::json!({
            "path": "a.txt",
            "old_text": "say \"hello\" now",
            "new_text": "say \"bye\" now",
        }),
    )
    .await;
    assert!(is_error, "{content}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "say \"hi\" now\n"
    );
}

#[tokio::test]
async fn a_crlf_file_accepts_the_lf_spelling_and_keeps_its_ending() {
    let (dir, ctx) = workspace("crlf", &[("a.txt", "first\r\nsecond\r\nthird\r\n")]);
    let (is_error, content) = call(
        &ctx,
        serde_json::json!({
            "path": "a.txt",
            "old_text": "first\nsecond",
            "new_text": "first\nSECOND",
        }),
    )
    .await;
    assert!(!is_error, "{content}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "first\r\nSECOND\r\nthird\r\n"
    );
}

#[tokio::test]
async fn unicode_text_round_trips_byte_faithfully() {
    let (dir, ctx) = workspace("unicode", &[("a.txt", "前\n中间\n后\n")]);
    let (is_error, content) = call(
        &ctx,
        serde_json::json!({"path": "a.txt", "old_text": "中间", "new_text": "中段"}),
    )
    .await;
    assert!(!is_error, "{content}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "前\n中段\n后\n"
    );
}
