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

#[test]
fn fact_update_and_forget_work_on_table_rows_and_nested_lists() {
    use leveler_mindspace::memory::forget_memory_fact;

    let (_root, config, service, _space_id) = service();
    let body = "| 项目 | 值 |\n| --- | --- |\n| 预算 | 1000 元 |\n| 负责人 | 张三 |\n\n- 外层\n  - 子项一: A\n  - 子项二: B";
    let outcome = create_memory_note(
        &service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Decisions,
            "项目约定",
            body,
        ),
        &MemoryActor::user(),
        now(),
        false,
    )
    .unwrap();
    let path = outcome.path.clone();

    // Table row: replace only the value in the targeted row.
    update_memory_fact(
        &service,
        &path,
        "预算 | 1000 元",
        "预算 | 2000 元",
        &MemoryActor::user(),
        now(),
    )
    .unwrap();
    let text = fs::read_to_string(config.vault_path.join(&path)).unwrap();
    assert!(text.contains("| 预算 | 2000 元 |"), "{text}");
    assert!(
        text.contains("| 负责人 | 张三 |"),
        "other row lost:\n{text}"
    );
    assert!(text.contains("| 项目 | 值 |"), "table header lost:\n{text}");

    // Nested list item: replace the targeted child only.
    update_memory_fact(
        &service,
        &path,
        "子项一: A",
        "子项一: C",
        &MemoryActor::user(),
        now(),
    )
    .unwrap();
    let text = fs::read_to_string(config.vault_path.join(&path)).unwrap();
    assert!(text.contains("  - 子项一: C"), "{text}");
    assert!(text.contains("  - 子项二: B"), "sibling item lost:\n{text}");
    assert!(text.contains("- 外层"), "parent item lost:\n{text}");

    // Forget one table row: the rest of the note stays.
    forget_memory_fact(
        &service,
        &path,
        "| 负责人 | 张三 |",
        &MemoryActor::user(),
        now(),
    )
    .unwrap();
    let text = fs::read_to_string(config.vault_path.join(&path)).unwrap();
    assert!(!text.contains("张三"), "forgotten row remains:\n{text}");
    assert!(text.contains("| 预算 | 2000 元 |"), "{text}");
    assert!(text.contains("  - 子项一: C"), "{text}");
    assert!(text.contains("  - 子项二: B"), "{text}");
}

#[test]
fn duplicate_fact_lines_are_ambiguous_and_never_guess() {
    use leveler_mindspace::memory::forget_memory_fact;

    let (_root, config, service, _space_id) = service();
    let body = "重复的事实。\n其他事实保持有效。\n重复的事实。";
    let outcome = create_memory_note(
        &service,
        MemoryNoteDraft::new(MemoryScope::Global, MemoryCategory::General, "重复行", body),
        &MemoryActor::user(),
        now(),
        false,
    )
    .unwrap();
    let path = outcome.path.clone();
    let before = fs::read_to_string(config.vault_path.join(&path)).unwrap();

    let updated = update_memory_fact(
        &service,
        &path,
        "重复的事实。",
        "替换后的事实。",
        &MemoryActor::user(),
        now(),
    );
    assert!(
        matches!(updated, Err(MindSpaceError::Conflict(_))),
        "ambiguous duplicate lines must conflict: {updated:?}"
    );
    let forgotten =
        forget_memory_fact(&service, &path, "重复的事实。", &MemoryActor::user(), now());
    assert!(
        matches!(forgotten, Err(MindSpaceError::Conflict(_))),
        "ambiguous duplicate lines must not be forgotten by guess: {forgotten:?}"
    );
    let after = fs::read_to_string(config.vault_path.join(&path)).unwrap();
    assert_eq!(after, before, "no partial rewrite on ambiguous selector");
}

#[test]
fn fact_update_after_external_paragraph_reorder_targets_only_that_line() {
    let (_root, config, service, _space_id) = service();
    let body = "- 用户主要使用 Rust。\n- 用户偏好中文回答。\n- 用户主要使用 macOS。";
    let outcome = create_memory_note(
        &service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "段落顺序",
            body,
        ),
        &MemoryActor::user(),
        now(),
        false,
    )
    .unwrap();
    let path = outcome.path.clone();
    let file = config.vault_path.join(&path);
    let text = fs::read_to_string(&file).unwrap();
    // A person reorders the paragraphs in an external editor.
    let reordered = text.replace(
        "- 用户主要使用 Rust。\n- 用户偏好中文回答。\n- 用户主要使用 macOS。",
        "- 用户主要使用 macOS。\n- 用户主要使用 Rust。\n- 用户偏好中文回答。",
    );
    assert_ne!(reordered, text);
    fs::write(&file, &reordered).unwrap();
    service.reconcile().unwrap();

    let updated = update_memory_fact(
        &service,
        &path,
        "用户偏好中文回答。",
        "用户偏好英文回答。",
        &MemoryActor::user(),
        now(),
    )
    .unwrap();
    assert_eq!(updated.status, "applied", "{updated:?}");
    let after = fs::read_to_string(&file).unwrap();
    let body = after
        .splitn(3, "---\n")
        .nth(2)
        .expect("frontmatter delimiter")
        .trim();
    assert_eq!(
        body, "# 段落顺序\n\n- 用户主要使用 macOS。\n- 用户主要使用 Rust。\n- 用户偏好英文回答。",
        "the user's paragraph order is preserved and only the targeted fact changed:\n{after}"
    );
}

#[test]
fn fact_selector_does_not_count_a_derived_heading_twice() {
    let (_root, config, service, _) = service();
    let actor = MemoryActor::user();
    let title = "My delivery depot is Hazelridge.";
    let saved = create_memory_note(
        &service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            title,
            title,
        ),
        &actor,
        now(),
        false,
    )
    .unwrap();
    let path = &saved.path;
    let id = saved.node_id.unwrap();
    let change =
        update_memory_fact(&service, path, "Hazelridge", "Mallowford", &actor, now()).unwrap();
    assert!(change.applied());
    assert_eq!(
        service.get_node(&id).unwrap().title,
        "My delivery depot is Mallowford."
    );
    let body = fs::read_to_string(config.vault_path.join(path)).unwrap();
    assert!(
        body.ends_with("# My delivery depot is Mallowford.\n\nMy delivery depot is Mallowford.\n"),
        "{body}"
    );
    leveler_mindspace::memory::forget_memory_fact(&service, path, "Mallowford", &actor, now())
        .unwrap();
    assert!(!config.vault_path.join(path).exists());
}

#[test]
fn forgetting_a_title_fact_leaves_only_unrelated_content() {
    let (_root, config, service, _) = service();
    let actor = MemoryActor::user();
    let title = "My office is Alderhall.";
    let saved = create_memory_note(
        &service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Profile,
            title,
            &format!("{title}\nI use a standing desk."),
        ),
        &actor,
        now(),
        false,
    )
    .unwrap();
    leveler_mindspace::memory::forget_memory_fact(&service, &saved.path, title, &actor, now())
        .unwrap();
    let body = fs::read_to_string(config.vault_path.join(&saved.path)).unwrap();
    assert!(body.contains("standing desk"));
    assert!(!body.contains("Alderhall"), "{body}");
    assert!(
        !service
            .get_node(saved.node_id.as_deref().unwrap())
            .unwrap()
            .title
            .contains("Alderhall")
    );
}

#[test]
fn partial_line_forget_requires_replacement_and_preserves_unrelated_facts() {
    use leveler_mindspace::memory::forget_memory_fact_with_replacement;

    let (_root, config, service, _space_id) = service();
    let body = "- 我住在长沙，喜欢骑行，主要使用 Rust。";
    let outcome = create_memory_note(
        &service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Profile,
            "个人情况",
            body,
        ),
        &MemoryActor::user(),
        now(),
        false,
    )
    .unwrap();
    let path = outcome.path.clone();
    let file = config.vault_path.join(&path);
    let before = fs::read_to_string(&file).unwrap();

    // A vague substring selector on a shared line must not delete the whole line.
    let vague = leveler_mindspace::memory::forget_memory_fact(
        &service,
        &path,
        "我住在长沙",
        &MemoryActor::user(),
        now(),
    );
    assert!(
        matches!(vague, Err(MindSpaceError::InvalidModel(_))),
        "{vague:?}"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), before);

    // A replacement that drops unrelated facts is rejected without a rewrite.
    let drops = forget_memory_fact_with_replacement(
        &service,
        &path,
        "我住在长沙",
        Some("主要使用 Rust。"),
        &MemoryActor::user(),
        now(),
    );
    assert!(
        matches!(drops, Err(MindSpaceError::InvalidModel(_))),
        "{drops:?}"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), before);

    // The safe local edit removes only the address and keeps the other facts.
    let applied = forget_memory_fact_with_replacement(
        &service,
        &path,
        "我住在长沙",
        Some("- 喜欢骑行，主要使用 Rust。"),
        &MemoryActor::user(),
        now(),
    )
    .unwrap();
    assert!(applied.applied(), "{applied:?}");
    let after = fs::read_to_string(&file).unwrap();
    assert!(!after.contains("长沙"), "{after}");
    assert!(after.contains("喜欢骑行"), "{after}");
    assert!(after.contains("主要使用 Rust"), "{after}");
    assert!(after.contains("- "), "list marker survives: {after}");

    for kept in ["骑行", "Rust"] {
        let hits = recall_memory(&service, kept, &[MemoryScope::Global], 5, 512, 4096).unwrap();
        assert!(!hits.items.is_empty(), "kept fact {kept} not recallable");
    }
    let forgotten = recall_memory(&service, "长沙", &[MemoryScope::Global], 5, 512, 4096).unwrap();
    assert!(forgotten.items.is_empty(), "{forgotten:?}");
    // Only the removed span is suppressed, not the remaining facts.
    let state = service.state();
    let space_id = &service.space().space_id;
    assert!(leveler_mindspace::forget::is_text_suppressed(state, space_id, "我住在长沙").unwrap());
    assert!(
        !leveler_mindspace::forget::is_text_suppressed(
            state,
            space_id,
            "喜欢骑行，主要使用 Rust。"
        )
        .unwrap()
    );
}

#[test]
fn partial_line_correction_replaces_only_the_selected_span_and_keeps_other_facts() {
    let (_root, config, service, _space_id) = service();
    let body = "- 用户长期居住长沙，喜欢骑行，主要使用 Rust。";
    let outcome = create_memory_note(
        &service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Profile,
            "个人情况",
            body,
        ),
        &MemoryActor::user(),
        now(),
        false,
    )
    .unwrap();
    let path = outcome.path.clone();
    let updated = update_memory_fact(
        &service,
        &path,
        "用户长期居住长沙",
        "用户长期居住成都",
        &MemoryActor::user(),
        now(),
    )
    .unwrap();
    assert!(updated.applied(), "{updated:?}");
    let text = fs::read_to_string(config.vault_path.join(&path)).unwrap();
    assert!(text.contains("用户长期居住成都"), "{text}");
    assert!(!text.contains("长沙"), "{text}");
    assert!(text.contains("喜欢骑行"), "{text}");
    assert!(text.contains("主要使用 Rust"), "{text}");
    let state = service.state();
    let space_id = &service.space().space_id;
    assert!(
        leveler_mindspace::forget::is_text_suppressed(state, space_id, "用户长期居住长沙").unwrap(),
        "the replaced span is suppressed"
    );
    assert!(
        !leveler_mindspace::forget::is_text_suppressed(
            state,
            space_id,
            "喜欢骑行，主要使用 Rust。"
        )
        .unwrap(),
        "unrelated facts sharing the line are not suppressed"
    );
}

#[test]
fn repeated_span_inside_one_line_conflicts_instead_of_guessing() {
    let (_root, _config, service, _space_id) = service();
    let outcome = create_memory_note(
        &service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::General,
            "重复片段",
            "项目甲使用 Rust，项目乙也使用 Rust。",
        ),
        &MemoryActor::user(),
        now(),
        false,
    )
    .unwrap();
    let path = outcome.path.clone();
    let forgotten = leveler_mindspace::memory::forget_memory_fact_with_replacement(
        &service,
        &path,
        "使用 Rust",
        Some("项目甲，项目乙也使用 Rust。"),
        &MemoryActor::user(),
        now(),
    );
    assert!(
        matches!(forgotten, Err(MindSpaceError::Conflict(_))),
        "{forgotten:?}"
    );
    let updated = update_memory_fact(
        &service,
        &path,
        "使用 Rust",
        "使用 Go",
        &MemoryActor::user(),
        now(),
    );
    assert!(
        matches!(updated, Err(MindSpaceError::Conflict(_))),
        "{updated:?}"
    );
}

#[test]
fn whole_line_fact_update_keeps_previous_value_as_superseded_history() {
    let (_root, config, service, space_id) = service();
    let outcome = create_memory_note(
        &service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Profile,
            "Prior record",
            "我过去住在岚桥旧巷。",
        ),
        &MemoryActor::user(),
        now(),
        false,
    )
    .unwrap();
    let updated = update_memory_fact(
        &service,
        &outcome.path,
        "我过去住在岚桥旧巷。",
        "我后来搬到砚山新苑，现在一直住那里。",
        &MemoryActor::user(),
        now(),
    )
    .unwrap();
    assert!(updated.applied(), "{updated:?}");
    assert_eq!(updated.node_id.as_deref(), outcome.node_id.as_deref());
    let nodes = service.state().list_nodes(&space_id, true).unwrap();
    let history = nodes
        .iter()
        .filter(|node| {
            node.status == leveler_mindspace::model::NodeStatus::Superseded
                && node.node_type == "memory"
        })
        .collect::<Vec<_>>();
    assert_eq!(history.len(), 1, "{nodes:?}");
    let history_text = fs::read_to_string(config.vault_path.join(&history[0].path)).unwrap();
    assert!(
        history_text.contains("我过去住在岚桥旧巷。"),
        "{history_text}"
    );
    assert!(
        service.state().has_memory_history(&space_id).unwrap(),
        "history search must be offered after a corrected fact"
    );
    assert!(
        recall_memory(&service, "岚桥旧巷", &[MemoryScope::Global], 5, 1024, 4096)
            .unwrap()
            .items
            .is_empty(),
        "historical value must not enter ordinary active recall"
    );
    let active = nodes
        .iter()
        .filter(|node| {
            node.status == leveler_mindspace::model::NodeStatus::Active
                && node.node_type == "memory"
        })
        .collect::<Vec<_>>();
    assert_eq!(active.len(), 1, "{nodes:?}");
    let active_text = fs::read_to_string(config.vault_path.join(&active[0].path)).unwrap();
    assert!(active_text.contains("砚山新苑"), "{active_text}");
    assert!(!active_text.contains("岚桥旧巷"), "{active_text}");
}
