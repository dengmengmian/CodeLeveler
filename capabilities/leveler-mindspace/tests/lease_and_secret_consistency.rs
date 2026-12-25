mod common;

use std::time::Duration;

use leveler_mindspace::error::MindSpaceError;
use leveler_mindspace::files::{
    create_directory, delete_directory, delete_node, rename_node,
};
use leveler_mindspace::user::{UserNoteDraft, create_user_note};
use leveler_mindspace::{SearchOptions, model::now_utc_rfc3339};

fn create_note(
    service: &leveler_mindspace::MindSpaceService,
    directory: &str,
    filename: &str,
    content: &str,
) -> (String, String) {
    let principal = service.space().principal_id.clone();
    let outcome = create_user_note(
        service,
        UserNoteDraft {
            directory: Some(directory.to_owned()),
            filename: Some(filename.to_owned()),
            title: filename.to_owned(),
            content: content.to_owned(),
        },
        &principal,
        Some("session-lease"),
        &now_utc_rfc3339(),
    )
    .unwrap();
    assert_eq!(outcome.status, "applied", "{outcome:?}");
    (outcome.node_id.unwrap(), outcome.path)
}

/// Every Vault-mutating file operation must serialize on the same per-Space
/// scope lease as proposal commit and reconcile. While another owner holds the
/// lease, a rename or delete must be refused before touching any bytes.
#[test]
fn file_operations_respect_a_held_scope_lease() {
    let fx = common::fixture();
    let service = common::service(&fx);
    let principal = service.space().principal_id.clone();
    let (node_id, path) = create_note(&service, "03-Knowledge", "Leased", "Lease body");
    let file = fx.config.vault_path.join(&path);
    assert!(file.is_file());
    create_directory(&service, Some("03-Knowledge"), "LeasedDir", &principal).unwrap();

    let scope = service.scope_key();
    let lease = service
        .state()
        .acquire_scope_lease(
            &scope,
            "another-writer",
            chrono::Utc::now().timestamp(),
            Duration::from_secs(60),
        )
        .unwrap();

    let delete = delete_node(&service, &node_id, None, None, &principal, None);
    assert!(
        matches!(delete, Err(MindSpaceError::Busy(_))),
        "delete_node must refuse while the scope lease is held: {delete:?}"
    );
    assert!(file.is_file(), "the file was moved despite the held lease");

    let rename = rename_node(
        &service,
        &node_id,
        "Renamed",
        None,
        None,
        &principal,
        None,
    );
    assert!(
        matches!(rename, Err(MindSpaceError::Busy(_))),
        "rename_node must refuse while the scope lease is held: {rename:?}"
    );
    assert!(file.is_file(), "the file was renamed despite the held lease");
    assert!(
        !fx.config.vault_path.join("03-Knowledge/Renamed.md").exists(),
        "a renamed file appeared despite the held lease"
    );

    let delete_dir = delete_directory(&service, "03-Knowledge/LeasedDir", &principal, None);
    assert!(
        matches!(delete_dir, Err(MindSpaceError::Busy(_))),
        "delete_directory must refuse while the scope lease is held: {delete_dir:?}"
    );
    assert!(fx.config.vault_path.join("03-Knowledge/LeasedDir").is_dir());

    service
        .state()
        .release_scope_lease(&scope, "another-writer", lease.generation)
        .unwrap();

    // Once the lease is released the same operation proceeds normally.
    let applied = delete_node(&service, &node_id, None, None, &principal, None).unwrap();
    assert_eq!(applied.status, "applied", "{applied:?}");
    assert!(!file.exists());
}

/// A bound node edited externally to contain a credential shape is not
/// admitted: state, revisions and the search index keep the last clean
/// version, the Vault bytes are preserved, and the refusal is observable.
#[test]
fn external_edit_with_secret_shape_is_not_stored_or_indexed() {
    let fx = common::fixture();
    let service = common::service(&fx);
    common::write_vault(&fx, "03-Knowledge/note.md", "# Note\n\noriginal body\n");
    service.reconcile().unwrap();
    let node = service.get_node("03-Knowledge/note.md").unwrap();
    let before_hash = node.content_hash.clone();
    let before_revision = node.current_revision_id.clone();
    let file = fx.config.vault_path.join("03-Knowledge/note.md");
    let secret_value = "s3cr3tVALUE12345";
    let external = std::fs::read_to_string(&file)
        .unwrap()
        .replace("original body", &format!("api_key = \"{secret_value}\""));
    std::fs::write(&file, &external).unwrap();

    service.reconcile().unwrap();

    let after = service.get_node(&node.node_id).unwrap();
    assert_eq!(
        after.content_hash, before_hash,
        "state admitted a secret-bearing external edit"
    );
    assert_eq!(
        after.current_revision_id, before_revision,
        "a new revision was recorded for a secret-bearing external edit"
    );
    assert_eq!(
        service
            .state()
            .list_revisions_for_node(&fx.space.space_id, &node.node_id)
            .unwrap()
            .len(),
        1
    );
    let issues = service
        .state()
        .list_vault_issues(&fx.space.space_id)
        .unwrap();
    assert!(
        issues
            .iter()
            .any(|issue| issue.path == "03-Knowledge/note.md" && issue.kind == "secret_detected"),
        "the refused external edit must be reported as a vault issue: {issues:?}"
    );
    assert!(
        service
            .search(secret_value, &SearchOptions::default())
            .unwrap()
            .results
            .is_empty(),
        "the secret-bearing bytes reached the search index"
    );
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .contains(secret_value),
        "user-owned Vault bytes must be preserved, not rewritten"
    );
}
