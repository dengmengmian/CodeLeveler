//! F5: fact-level memory update inside a topic note — one fact changes while
//! the note identity, other facts, history and human edits stay intact.

use std::fs;

use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note, recall_memory,
    update_memory_fact,
};
use leveler_mindspace::{MindSpaceConfig, MindSpaceError, MindSpaceService, SpaceKind, init_space};

fn now() -> &'static str {
    "2026-12-31T00:00:00Z"
}

fn service() -> (tempfile::TempDir, MindSpaceConfig, MindSpaceService, String) {
    let root = tempfile::tempdir().unwrap();
    let config = MindSpaceConfig::for_paths(root.path().join("vault"), root.path().join("state"));
    let space = init_space(&config, "Facts", SpaceKind::Personal).unwrap();
    let service = MindSpaceService::open_existing(&config, Some(&space.space_id)).unwrap();
    (root, config, service, space.space_id)
}

#[test]
fn update_one_fact_keeps_other_facts_identity_and_history() {
    let (_root, config, service, _space_id) = service();
    let body = "- 用户主要使用 Rust。\n- 用户偏好中文回答。\n- 用户希望直接收到 Markdown。\n- 用户主要使用 macOS。";
    let outcome = create_memory_note(
        &service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "用户偏好",
            body,
        ),
        &MemoryActor::user(),
        now(),
        false,
    )
    .unwrap();
    let node_id = outcome.node_id.clone().unwrap();
    let path = outcome.path.clone();
    let before = service.get_node(&node_id).unwrap();
    assert_eq!(
        before.current_revision_id,
        outcome.revision_id.clone().unwrap()
    );

    let updated = update_memory_fact(
        &service,
        &path,
        "中文回答",
        "英文回答",
        &MemoryActor::user(),
        now(),
    )
    .unwrap();
    assert_eq!(updated.status, "applied", "{updated:?}");
    assert_eq!(updated.node_id.as_deref(), Some(node_id.as_str()));
    assert_eq!(updated.path, path);

    let text = fs::read_to_string(config.vault_path.join(&path)).unwrap();
    assert!(text.contains("- 用户偏好英文回答。"), "{text}");
    assert!(!text.contains("中文回答"), "{text}");
    for kept in [
        "- 用户主要使用 Rust。",
        "- 用户希望直接收到 Markdown。",
        "- 用户主要使用 macOS。",
    ] {
        assert!(text.contains(kept), "other fact lost: {kept}\n{text}");
    }
    // Note identity and history are preserved: same node, new revision chained
    // to the old one.
    let after = service.get_node(&node_id).unwrap();
    assert_eq!(after.node_id, before.node_id);
    assert_eq!(after.path, before.path);
    assert_ne!(after.current_revision_id, before.current_revision_id);
    assert_eq!(after.content_hash, updated.content_hash.clone().unwrap());
    assert_eq!(
        service
            .state()
            .get_node(&service.space().space_id, &node_id)
            .unwrap()
            .unwrap()
            .node_id,
        node_id
    );
    let revisions = service
        .state()
        .list_revisions_for_node(&service.space().space_id, &node_id)
        .unwrap();
    assert!(revisions.len() >= 2, "{revisions:?}");

    // Recall finds the new fact and the other facts, never the replaced text.
    let hits = recall_memory(&service, "英文回答", &[MemoryScope::Global], 5, 512, 4096).unwrap();
    assert_eq!(hits.items.len(), 1, "{hits:?}");
    assert!(hits.items[0].excerpt.contains("英文回答"));
    let old = recall_memory(&service, "中文回答", &[MemoryScope::Global], 5, 512, 4096).unwrap();
    assert!(old.items.is_empty(), "stale fact still recalled: {old:?}");
    for kept in ["Rust", "Markdown", "macOS"] {
        let kept_hits =
            recall_memory(&service, kept, &[MemoryScope::Global], 5, 512, 4096).unwrap();
        assert!(!kept_hits.items.is_empty(), "kept fact {kept} not recalled");
    }
}

#[test]
fn update_fact_requires_a_unique_match_and_does_not_rewrite_frontmatter() {
    let (_root, config, service, _space_id) = service();
    let outcome = create_memory_note(
        &service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "偏好清单",
            "- 用户偏好中文回答。\n- 用户偏好简短回答。",
        ),
        &MemoryActor::user(),
        now(),
        false,
    )
    .unwrap();
    let path = outcome.path.clone();
    let before = fs::read_to_string(config.vault_path.join(&path)).unwrap();

    // Ambiguous selector is rejected without touching the file.
    let ambiguous = update_memory_fact(
        &service,
        &path,
        "用户偏好",
        "用户喜欢",
        &MemoryActor::user(),
        now(),
    );
    assert!(
        matches!(ambiguous, Err(MindSpaceError::Conflict(_))),
        "{ambiguous:?}"
    );
    assert_eq!(
        fs::read_to_string(config.vault_path.join(&path)).unwrap(),
        before
    );

    // A missing selector is NotFound and does not create a new note.
    let missing = update_memory_fact(
        &service,
        &path,
        "不存在的事实",
        "新事实",
        &MemoryActor::user(),
        now(),
    );
    assert!(
        matches!(missing, Err(MindSpaceError::NotFound(_))),
        "{missing:?}"
    );
    assert_eq!(
        fs::read_to_string(config.vault_path.join(&path)).unwrap(),
        before
    );

    // Replacing with identical text is rejected as a no-op.
    let noop = update_memory_fact(
        &service,
        &path,
        "中文回答",
        "中文回答",
        &MemoryActor::user(),
        now(),
    );
    assert!(
        matches!(noop, Err(MindSpaceError::InvalidModel(_))),
        "{noop:?}"
    );

    // Single-line facts only: a newline would smuggle in extra facts.
    let multiline = update_memory_fact(
        &service,
        &path,
        "中文回答",
        "英文回答\n- 用户偏好法语回答",
        &MemoryActor::user(),
        now(),
    );
    assert!(
        matches!(multiline, Err(MindSpaceError::InvalidModel(_))),
        "{multiline:?}"
    );
}

#[test]
fn fact_update_after_external_edit_conflicts_and_preserves_the_human_edit() {
    let (_root, config, service, _space_id) = service();
    let outcome = create_memory_note(
        &service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "偏好",
            "- 用户偏好中文回答。\n- 用户主要使用 macOS。",
        ),
        &MemoryActor::user(),
        now(),
        false,
    )
    .unwrap();
    let path = outcome.path.clone();
    let absolute = config.vault_path.join(&path);
    // External editor changes the file; state is intentionally NOT reconciled.
    let edited = fs::read_to_string(&absolute)
        .unwrap()
        .replace("用户偏好中文回答。", "用户偏好英文回答。");
    fs::write(&absolute, &edited).unwrap();

    // A stale in-memory/state base must conflict instead of overwriting the
    // external bytes with a rewrite built from the old hash.
    let result = update_memory_fact(
        &service,
        &path,
        "用户主要使用 macOS",
        "用户主要使用 Linux",
        &MemoryActor::user(),
        now(),
    )
    .unwrap();
    assert_eq!(result.status, "conflict", "{result:?}");
    assert_eq!(
        fs::read_to_string(&absolute).unwrap(),
        edited,
        "human edit was overwritten"
    );

    // After reconcile the same update applies on top of the human edit.
    service.reconcile().unwrap();
    let applied = update_memory_fact(
        &service,
        &path,
        "用户主要使用 macOS",
        "用户主要使用 Linux",
        &MemoryActor::user(),
        now(),
    )
    .unwrap();
    assert_eq!(applied.status, "applied", "{applied:?}");
    let text = fs::read_to_string(&absolute).unwrap();
    assert!(text.contains("用户偏好英文回答。"), "{text}");
    assert!(text.contains("用户主要使用 Linux。"), "{text}");
}

#[test]
fn content_change_with_unchanged_mtime_is_detected_by_reconcile() {
    use std::fs::FileTimes;

    let (_root, config, service, _space_id) = service();
    let outcome = create_memory_note(
        &service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::General,
            "时间戳陷阱",
            "原始内容 alpha。",
        ),
        &MemoryActor::user(),
        now(),
        false,
    )
    .unwrap();
    let absolute = config.vault_path.join(&outcome.path);
    let before = fs::metadata(&absolute).unwrap().modified().unwrap();
    let text = fs::read_to_string(&absolute)
        .unwrap()
        .replace("alpha", "omega");
    fs::write(&absolute, text).unwrap();
    let file = fs::OpenOptions::new().write(true).open(&absolute).unwrap();
    file.set_times(FileTimes::new().set_modified(before))
        .unwrap();
    assert_eq!(
        fs::metadata(&absolute).unwrap().modified().unwrap(),
        before,
        "fixture must keep mtime unchanged"
    );
    let report = service.reconcile().unwrap();
    assert!(
        report.external_edits >= 1,
        "mtime-equal content change was missed: {report:?}"
    );
    let recalled = recall_memory(&service, "omega", &[MemoryScope::Global], 5, 512, 4096).unwrap();
    assert_eq!(recalled.items.len(), 1, "{recalled:?}");
    let stale = recall_memory(&service, "alpha", &[MemoryScope::Global], 5, 512, 4096).unwrap();
    assert!(stale.items.is_empty(), "{stale:?}");
}
