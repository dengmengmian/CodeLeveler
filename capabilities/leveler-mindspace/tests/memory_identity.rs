//! A3: stable memory note + fact identity across external rename/move,
//! metadata loss, duplicate copies, split/merge and correction races.
//!
//! Safety rule under test: when identity cannot be proven, user bytes are kept,
//! nothing is guessed or overwritten, and conflicts are surfaced.

use std::fs;

use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note, recall_memory,
    update_memory_fact,
};
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, SpaceKind, init_space};

fn now() -> &'static str {
    "2026-12-31T00:00:00Z"
}

fn service() -> (tempfile::TempDir, MindSpaceConfig, MindSpaceService) {
    let root = tempfile::tempdir().unwrap();
    let config = MindSpaceConfig::for_paths(root.path().join("vault"), root.path().join("state"));
    let space = init_space(&config, "Identity", SpaceKind::Personal).unwrap();
    let service = MindSpaceService::open_existing(&config, Some(&space.space_id)).unwrap();
    (root, config, service)
}

fn recall(service: &MindSpaceService, query: &str, scope: MemoryScope) -> Vec<String> {
    recall_memory(service, query, &[scope], 5, 512, 4096)
        .unwrap()
        .items
        .into_iter()
        .map(|item| item.title)
        .collect()
}

fn split_frontmatter(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("---\n")?;
    let end = rest.find("\n---\n")?;
    Some(&rest[end + "\n---\n".len()..])
}

#[test]
fn external_move_across_scopes_rebinds_scope_and_keeps_note_and_revision_identity() {
    let (_root, config, service) = service();
    let outcome = create_memory_note(
        &service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "cobalt preference",
            "- cobaltwhale is the preferred codeword.\n- second fact stays.",
        ),
        &MemoryActor::user(),
        now(),
        false,
    )
    .unwrap();
    let node_id = outcome.node_id.clone().unwrap();
    let revision_id = outcome.revision_id.clone().unwrap();
    let old_abs = config.vault_path.join(&outcome.path);
    let filename = old_abs.file_name().unwrap().to_str().unwrap();
    let new_rel = format!("06-Memory/Projects/proj-a/Preferences/{filename}");
    let new_abs = config.vault_path.join(&new_rel);
    fs::create_dir_all(new_abs.parent().unwrap()).unwrap();
    fs::rename(&old_abs, &new_abs).unwrap();

    let report = service.reconcile().unwrap();
    assert_eq!(report.moves + report.renames, 1, "{report:?}");

    let node = service.get_node(&node_id).unwrap();
    assert_eq!(node.node_id, node_id);
    assert_eq!(node.path, new_rel);
    assert_eq!(node.current_revision_id, revision_id);
    assert_eq!(node.content_hash, outcome.content_hash.clone().unwrap());

    // Scope is path-derived: the old Global scope no longer sees the fact.
    assert!(
        recall(&service, "cobaltwhale", MemoryScope::Global).is_empty(),
        "moved note still recalled in Global scope"
    );
    assert_eq!(
        recall(
            &service,
            "cobaltwhale",
            MemoryScope::Project {
                project_key: "proj-a".to_owned()
            }
        )
        .len(),
        1,
        "moved note not recalled in its new Project scope"
    );
}

#[test]
fn removing_internal_frontmatter_keeps_bytes_and_binding_without_guessing() {
    let (_root, config, service) = service();
    let outcome = create_memory_note(
        &service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "frontmatter loss",
            "- keepmesafe fact is unchanged.",
        ),
        &MemoryActor::user(),
        now(),
        false,
    )
    .unwrap();
    let node_id = outcome.node_id.clone().unwrap();
    let absolute = config.vault_path.join(&outcome.path);
    let original = fs::read_to_string(&absolute).unwrap();
    let body = split_frontmatter(&original)
        .expect("created note has frontmatter")
        .to_owned();
    assert!(body.contains("keepmesafe"));
    fs::write(&absolute, &body).unwrap();

    let report = service.reconcile().unwrap();
    assert_eq!(report.identity_conflicts, 0, "{report:?}");
    assert_eq!(
        fs::read_to_string(&absolute).unwrap(),
        body,
        "reconcile rewrote a user file whose mkp_node was removed"
    );
    let node = service.get_node(&node_id).unwrap();
    assert_eq!(node.path, outcome.path);
    assert_eq!(recall(&service, "keepmesafe", MemoryScope::Global).len(), 1);
    let health = service.health().unwrap();
    assert!(
        health
            .issues
            .iter()
            .any(|issue| issue.kind == "identity_missing"),
        "metadata loss was not surfaced: {:?}",
        health.issues
    );
}

#[test]
fn duplicate_byte_copy_of_a_memory_note_is_reported_and_both_files_stay_untouched() {
    let (_root, config, service) = service();
    let outcome = create_memory_note(
        &service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "copy source",
            "- unique copied fact marker duplcopy.",
        ),
        &MemoryActor::user(),
        now(),
        false,
    )
    .unwrap();
    let original_abs = config.vault_path.join(&outcome.path);
    // Sibling duplicate in the same directory keeps the same mkp_node.
    let copy_abs = original_abs.with_file_name("copy-of-note.md");
    fs::copy(&original_abs, &copy_abs).unwrap();
    let original_bytes = fs::read(&original_abs).unwrap();
    let copy_bytes = fs::read(&copy_abs).unwrap();

    let report = service.reconcile().unwrap();
    assert!(report.identity_conflicts >= 1, "{report:?}");
    assert_eq!(fs::read(&original_abs).unwrap(), original_bytes);
    assert_eq!(fs::read(&copy_abs).unwrap(), copy_bytes);
    let sibling = copy_abs
        .strip_prefix(&config.vault_path)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    assert!(
        service
            .list_nodes(false)
            .unwrap()
            .iter()
            .all(|n| n.path != sibling)
    );
}

#[test]
fn split_and_merge_preserve_note_identity_revisions_and_recall_without_duplicates() {
    let (_root, config, service) = service();
    let outcome = create_memory_note(
        &service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "split merge",
            "- firstfact alpha stays here.\n- secondfact beta moves out.",
        ),
        &MemoryActor::user(),
        now(),
        false,
    )
    .unwrap();
    let node_id = outcome.node_id.clone().unwrap();
    let original_abs = config.vault_path.join(&outcome.path);
    let original = fs::read_to_string(&original_abs).unwrap();
    assert!(split_frontmatter(&original).is_some());

    // External split: beta moves to a new unmanaged file (no mkp_node);
    // original note keeps only alpha and keeps its frontmatter/identity.
    fs::write(
        &original_abs,
        original.replace("- secondfact beta moves out.", ""),
    )
    .unwrap();
    let part_rel = "06-Memory/Preferences/split-part.md";
    let part_abs = config.vault_path.join(part_rel);
    fs::write(&part_abs, "- secondfact beta moves out.\n").unwrap();
    let report = service.reconcile().unwrap();
    assert!(report.external_edits >= 1, "{report:?}");
    assert!(report.adopted >= 1, "{report:?}");

    let original_node = service.get_node(&node_id).unwrap();
    assert_eq!(original_node.path, outcome.path);
    assert_ne!(
        original_node.current_revision_id,
        outcome.revision_id.clone().unwrap()
    );
    let split_node = service
        .list_nodes(false)
        .unwrap()
        .into_iter()
        .find(|node| node.path == part_rel)
        .expect("split file adopted as its own node");
    assert_ne!(split_node.node_id, node_id);
    assert_eq!(recall(&service, "firstfact", MemoryScope::Global).len(), 1);
    assert_eq!(recall(&service, "secondfact", MemoryScope::Global).len(), 1);

    // External merge: beta's line is appended back into the original note and
    // the split file is deleted.
    let current = fs::read_to_string(&original_abs).unwrap();
    let merged_body = format!(
        "{}\n- secondfact beta moves out.\n",
        split_frontmatter(&current).unwrap().trim_end()
    );
    fs::write(
        &original_abs,
        format!(
            "{}{}",
            current
                .strip_suffix(split_frontmatter(&current).unwrap())
                .unwrap(),
            merged_body
        ),
    )
    .unwrap();
    fs::remove_file(&part_abs).unwrap();
    service.reconcile().unwrap();

    let merged = service.get_node(&node_id).unwrap();
    assert_eq!(merged.path, outcome.path);
    let hits = recall_memory(&service, "secondfact", &[MemoryScope::Global], 5, 512, 4096).unwrap();
    assert_eq!(
        hits.items.len(),
        1,
        "merged fact recalled more than once: {hits:?}"
    );
    assert_eq!(hits.items[0].title, merged.title);
    let revisions = service
        .state()
        .list_revisions_for_node(&service.space().space_id, &node_id)
        .unwrap();
    assert!(
        revisions.len() >= 3,
        "split/merge revisions lost: {revisions:?}"
    );
}

#[test]
fn correction_after_external_rename_uses_new_path_and_never_recreates_the_old_file() {
    let (_root, config, service) = service();
    let outcome = create_memory_note(
        &service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "rename race",
            "- racefact original value.\n- stable fact.",
        ),
        &MemoryActor::user(),
        now(),
        false,
    )
    .unwrap();
    let node_id = outcome.node_id.clone().unwrap();
    let old_abs = config.vault_path.join(&outcome.path);
    let new_abs = old_abs.with_file_name("renamed-during-correction.md");
    let new_rel = new_abs
        .strip_prefix(&config.vault_path)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    fs::rename(&old_abs, &new_abs).unwrap();
    let renamed_bytes = fs::read(&new_abs).unwrap();

    // The caller's stale path must not write or recreate anything.
    let stale = update_memory_fact(
        &service,
        &outcome.path,
        "racefact original value",
        "racefact corrected value",
        &MemoryActor::user(),
        now(),
    );
    assert!(
        stale.is_err(),
        "stale path unexpectedly committed: {stale:?}"
    );
    assert!(!old_abs.exists(), "stale path recreated a second file");
    assert_eq!(fs::read(&new_abs).unwrap(), renamed_bytes);

    // After reconcile the update applies through the new path.
    service.reconcile().unwrap();
    let applied = update_memory_fact(
        &service,
        &new_rel,
        "racefact original value",
        "racefact corrected value",
        &MemoryActor::user(),
        now(),
    )
    .unwrap();
    assert_eq!(applied.status, "applied", "{applied:?}");
    assert_eq!(applied.node_id.as_deref(), Some(node_id.as_str()));
    assert!(
        !old_abs.exists(),
        "correction created a file at the old path"
    );
    let text = fs::read_to_string(&new_abs).unwrap();
    assert!(text.contains("racefact corrected value"), "{text}");
    assert!(text.contains("stable fact."), "{text}");
}
