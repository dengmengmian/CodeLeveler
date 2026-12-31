//! F2: Markdown-only recovery — a full Space rebuilt from Vault Markdown with
//! no state database, SQLite index, sessions, cache or model requests.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use leveler_mindspace::forget::ForgetReason;
use leveler_mindspace::markdown::parse_document;
use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note,
    forget_memory_note, recall_memory, transition_memory_note,
};
use leveler_mindspace::model::{NodeStatus, NodeTrust, RelationType};
use leveler_mindspace::{
    MindSpaceConfig, MindSpaceError, MindSpaceService, SpaceKind, init_space, recover_markdown_only,
};

fn project(key: &str) -> MemoryScope {
    MemoryScope::Project {
        project_key: key.to_owned(),
    }
}

fn bot(id: &str) -> MemoryScope {
    MemoryScope::Bot {
        bot_id: id.to_owned(),
    }
}

fn bot_project(id: &str, key: &str) -> MemoryScope {
    MemoryScope::BotProject {
        bot_id: id.to_owned(),
        project_key: key.to_owned(),
    }
}

fn now() -> &'static str {
    "2026-12-31T00:00:00Z"
}

fn create(
    service: &MindSpaceService,
    draft: MemoryNoteDraft,
) -> leveler_mindspace::memory::MemoryNoteOutcome {
    create_memory_note(service, draft, &MemoryActor::user(), now(), false).unwrap()
}

fn collect_markdown(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else if path.extension().is_some_and(|ext| ext == "md") {
                let relative = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(relative, fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn copy_markdown_only(_from: &Path, to: &Path, files: &BTreeMap<String, Vec<u8>>) {
    for (relative, bytes) in files {
        let target = to.join(relative);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, bytes).unwrap();
    }
}

#[test]
fn markdown_only_recovery_restores_lifecycle_scope_and_supersede_without_state() {
    let root_a = tempfile::tempdir().unwrap();
    let config_a =
        MindSpaceConfig::for_paths(root_a.path().join("vault"), root_a.path().join("state"));
    let space_a = init_space(&config_a, "Source", SpaceKind::Personal).unwrap();
    let service_a = MindSpaceService::open_existing(&config_a, Some(&space_a.space_id)).unwrap();

    // Explicit user-authored notes across every scope.
    let old = create(
        &service_a,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "旧语言偏好",
            "用户偏好默认使用 Rust。",
        ),
    );
    let mut replacement = MemoryNoteDraft::new(
        MemoryScope::Global,
        MemoryCategory::Preferences,
        "新语言偏好",
        "用户偏好默认使用 Go。",
    );
    replacement.supersedes = old.node_id.clone();
    let new = create(&service_a, replacement);
    assert_eq!(new.status, "applied", "{new:?}");

    let project_key = "repo-a-12345678";
    let project_note = create(
        &service_a,
        MemoryNoteDraft::new(
            project(project_key),
            MemoryCategory::Decisions,
            "项目决策",
            "项目决定使用统一 Runtime。",
        ),
    );
    let bot_note = create(
        &service_a,
        MemoryNoteDraft::new(
            bot("bot-alpha"),
            MemoryCategory::Preferences,
            "Bot 偏好",
            "Bot ALPHA 私有偏好：简短回答。",
        ),
    );
    let bot_project_note = create(
        &service_a,
        MemoryNoteDraft::new(
            bot_project("bot-alpha", project_key),
            MemoryCategory::General,
            "Bot 项目事实",
            "Bot ALPHA 在本项目里使用测试夹具。",
        ),
    );
    let archived = create(
        &service_a,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::General,
            "归档事项",
            "已归档的历史事项。",
        ),
    );
    transition_memory_note(
        &service_a,
        &archived.node_id.clone().unwrap(),
        None,
        NodeStatus::Archived,
        &MemoryActor::user(),
        now(),
    )
    .unwrap();
    let mut draft_input = MemoryNoteDraft::new(
        MemoryScope::Global,
        MemoryCategory::Preferences,
        "候选偏好",
        "模型推断的候选偏好。",
    );
    draft_input.status = NodeStatus::Draft;
    draft_input.trust = NodeTrust::Claimed;
    let draft_note = create(&service_a, draft_input);

    let forgotten = create(
        &service_a,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Profile,
            "旧住址",
            "用户住在杭州。",
        ),
    );
    forget_memory_note(
        &service_a,
        forgotten.node_id.as_deref().unwrap(),
        None,
        &MemoryActor::user(),
        ForgetReason::UserRequest,
    )
    .unwrap();

    // Human edit in a Vault note, reconciled before the copy.
    let edited_path = config_a.vault_path.join(&project_note.path);
    let edited = fs::read_to_string(&edited_path).unwrap().replacen(
        "项目决定使用统一 Runtime。",
        "项目决定使用统一 Runtime，并由人工补充说明。",
        1,
    );
    fs::write(&edited_path, &edited).unwrap();
    service_a.reconcile().unwrap();

    let nodes_before: BTreeMap<
        String,
        (
            String,
            NodeStatus,
            NodeTrust,
            Option<String>,
            Option<String>,
        ),
    > = service_a
        .list_nodes(true)
        .unwrap()
        .into_iter()
        .map(|node| {
            (
                node.node_id.clone(),
                (
                    node.path.clone(),
                    node.status,
                    node.trust,
                    node.valid_from.clone(),
                    node.valid_until.clone(),
                ),
            )
        })
        .collect();
    let markdown_before = collect_markdown(&config_a.vault_path);
    let forgotten_relative = forgotten.path.clone();
    assert!(
        !markdown_before.contains_key(&forgotten_relative),
        "forgotten note must not remain in Markdown: {forgotten_relative}"
    );

    // Environment B: a new isolated root containing only the Markdown files.
    let root_b = tempfile::tempdir().unwrap();
    let config_b =
        MindSpaceConfig::for_paths(root_b.path().join("vault"), root_b.path().join("state"));
    copy_markdown_only(&config_a.vault_path, &config_b.vault_path, &markdown_before);
    assert!(!config_b.state_db_path().exists());
    assert!(!config_b.index_db_path().exists());

    let report = recover_markdown_only(&config_b, "Recovered", SpaceKind::Personal)
        .expect("markdown-only recovery");
    assert!(!report.governance_state_restored);
    assert!(report.reused_space_id, "{report:?}");
    assert_eq!(report.space_id, space_a.space_id);
    let expected_memory_notes = nodes_before
        .values()
        .filter(|(path, ..)| path.starts_with("06-Memory/"))
        .count();
    assert_eq!(report.memory_notes, expected_memory_notes);
    assert!(report.scanned_files >= report.memory_notes, "{report:?}");
    assert!(
        report
            .automatic_notes
            .iter()
            .any(|path| path == &draft_note.path),
        "{report:?}"
    );

    // Markdown content is preserved byte for byte; recovery never rewrites it.
    let markdown_after = collect_markdown(&config_b.vault_path);
    for (relative, bytes) in &markdown_before {
        assert_eq!(
            markdown_after.get(relative),
            Some(bytes),
            "recovery rewrote Markdown {relative}"
        );
    }

    let service_b = MindSpaceService::open_existing(&config_b, Some(&report.space_id)).unwrap();
    let nodes_after: BTreeMap<
        String,
        (
            String,
            NodeStatus,
            NodeTrust,
            Option<String>,
            Option<String>,
        ),
    > = service_b
        .list_nodes(true)
        .unwrap()
        .into_iter()
        .map(|node| {
            (
                node.node_id.clone(),
                (
                    node.path.clone(),
                    node.status,
                    node.trust,
                    node.valid_from.clone(),
                    node.valid_until.clone(),
                ),
            )
        })
        .collect();
    assert_eq!(
        nodes_before, nodes_after,
        "recovered lifecycle/scope/trust drifted"
    );
    assert!(
        !nodes_after.contains_key(forgotten.node_id.as_deref().unwrap()),
        "forgotten note was recreated from nowhere"
    );

    // Recall: only the current replacement fact is active; superseded, draft
    // and archived notes never enter ordinary recall.
    let global_hits =
        recall_memory(&service_b, "默认", &[MemoryScope::Global], 10, 512, 4096).unwrap();
    assert_eq!(global_hits.items.len(), 1, "{global_hits:?}");
    assert!(
        global_hits.items[0].path.ends_with("新语言偏好.md"),
        "{global_hits:?}"
    );
    assert!(
        recall_memory(&service_b, "归档", &[MemoryScope::Global], 10, 512, 4096)
            .unwrap()
            .items
            .is_empty()
    );
    assert!(
        recall_memory(&service_b, "候选", &[MemoryScope::Global], 10, 512, 4096)
            .unwrap()
            .items
            .is_empty()
    );
    // Forgotten fact never returns.
    assert!(
        recall_memory(&service_b, "杭州", &[MemoryScope::Global], 10, 512, 4096)
            .unwrap()
            .items
            .is_empty()
    );

    // Supersede relation is in Markdown and in the rebuilt state.
    let new_node = service_b.get_node(&new.node_id.clone().unwrap()).unwrap();
    let text = fs::read_to_string(config_b.vault_path.join(&new_node.path)).unwrap();
    let document = parse_document(&text).unwrap();
    assert!(
        document
            .mapping
            .get(serde_yaml::Value::String("mkp_relations".to_owned()))
            .is_some(),
        "supersede relation was not persisted in Markdown"
    );
    let relations = service_b.state().list_relations(&report.space_id).unwrap();
    assert!(
        relations.iter().any(|relation| {
            relation.from_node_id == new_node.node_id
                && relation.to_node_id == old.node_id.clone().unwrap()
                && relation.relation_type == RelationType::Supersedes
        }),
        "{relations:?}"
    );

    // Scope remains path-derived and filtered; nothing became global.
    let scoped = recall_memory(
        &service_b,
        "统一 Runtime",
        &[MemoryScope::Global, project(project_key)],
        10,
        512,
        4096,
    )
    .unwrap();
    assert_eq!(scoped.items.len(), 1, "{scoped:?}");
    assert!(scoped.items[0].path.starts_with("06-Memory/Projects/"));
    let project_only =
        recall_memory(&service_b, "ALPHA", &[project(project_key)], 10, 512, 4096).unwrap();
    assert!(
        project_only
            .items
            .iter()
            .all(|hit| !hit.path.starts_with("06-Memory/Bots/")),
        "{project_only:?}"
    );
    let bot_hits = recall_memory(&service_b, "ALPHA", &[bot("bot-alpha")], 10, 512, 4096).unwrap();
    assert!(
        bot_hits
            .items
            .iter()
            .any(|hit| Some(&hit.node_id) == bot_note.node_id.as_ref()),
        "{bot_hits:?}"
    );
    let bot_project_hits = recall_memory(
        &service_b,
        "ALPHA",
        &[bot_project("bot-alpha", project_key)],
        10,
        512,
        4096,
    )
    .unwrap();
    assert!(
        bot_project_hits
            .items
            .iter()
            .any(|hit| Some(&hit.node_id) == bot_project_note.node_id.as_ref()),
        "{bot_project_hits:?}"
    );

    // Unknown principals fail closed against the freshly created owner-only policy.
    let bot_principal =
        MindSpaceService::open_existing_as(&config_b, Some(&report.space_id), Some("bot:bot-beta"))
            .unwrap();
    let denied = bot_principal.get_node(&bot_note.node_id.clone().unwrap());
    assert!(
        matches!(denied, Err(MindSpaceError::Forbidden(_))),
        "unknown principal gained access after recovery: {denied:?}"
    );

    // A second restart/reconcile is stable and the index remains searchable.
    service_b.reconcile().unwrap();
    service_b.rebuild_index().unwrap();
    let after_restart = service_b.list_nodes(true).unwrap().len();
    assert_eq!(after_restart, nodes_before.len());

    // Recovery refuses to overwrite an existing state database.
    let refused = recover_markdown_only(&config_b, "Again", SpaceKind::Personal);
    assert!(
        matches!(refused, Err(MindSpaceError::Conflict(_))),
        "{refused:?}"
    );
}

#[test]
fn markdown_only_recovery_rejects_a_vault_mixing_space_ids() {
    fn note_in_new_space(root: &Path, body: &str) -> (String, String) {
        let config = MindSpaceConfig::for_paths(root.join("vault"), root.join("state"));
        let space = init_space(&config, "Mixed", SpaceKind::Personal).unwrap();
        let service = MindSpaceService::open_existing(&config, Some(&space.space_id)).unwrap();
        let note = create(
            &service,
            MemoryNoteDraft::new(MemoryScope::Global, MemoryCategory::General, "事实", body),
        );
        std::fs::remove_dir_all(root.join("state")).unwrap();
        let text = std::fs::read_to_string(config.vault_path.join(&note.path)).unwrap();
        (space.space_id, text)
    }
    let first_root = tempfile::tempdir().unwrap();
    let second_root = tempfile::tempdir().unwrap();
    let (space_one, first) = note_in_new_space(first_root.path(), "第一条事实。");
    let (space_two, _second) = note_in_new_space(second_root.path(), "第二条事实。");
    assert_ne!(space_one, space_two);
    let target_root = tempfile::tempdir().unwrap();
    let config = MindSpaceConfig::for_paths(
        target_root.path().join("vault"),
        target_root.path().join("state"),
    );
    let first_path = config.vault_path.join("06-Memory/General/first.md");
    let second_path = config.vault_path.join("06-Memory/General/second.md");
    std::fs::create_dir_all(first_path.parent().unwrap()).unwrap();
    std::fs::write(&first_path, first).unwrap();
    // Take the second note's Markdown, which carries a different mkp_space.
    let second_files = collect_markdown(&second_root.path().join("vault"));
    let (_, second_bytes) = second_files
        .iter()
        .find(|(path, _)| path.starts_with("06-Memory/"))
        .expect("second note");
    std::fs::write(&second_path, second_bytes).unwrap();
    let refused = recover_markdown_only(&config, "Mixed", SpaceKind::Personal);
    assert!(
        matches!(refused, Err(MindSpaceError::Conflict(_))),
        "mixed space ids must fail closed: {refused:?}"
    );
    assert!(
        !config.state_db_path().exists(),
        "refusal must not leave a state database"
    );
}
