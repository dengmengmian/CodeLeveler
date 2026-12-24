mod common;

use leveler_mindspace::files::{
    create_directory, delete_directory, delete_node, move_directory, move_node, rename_directory,
    rename_node, restore_trash,
};
use leveler_mindspace::model::NodeStatus;
use leveler_mindspace::user::{UserNoteDraft, create_user_note};

fn create(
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
        Some("session-files"),
        &leveler_mindspace::model::now_utc_rfc3339(),
    )
    .unwrap();
    assert_eq!(outcome.status, "applied", "{outcome:?}");
    (outcome.node_id.unwrap(), outcome.path)
}

#[test]
fn directory_and_note_operations_preserve_identity_links_and_cas() {
    let fx = common::fixture();
    let service = common::service(&fx);
    let principal = service.space().principal_id.clone();

    let (b_id, b_path) = create(&service, "03-Knowledge/Sub", "B", "Body B");
    assert_eq!(b_path, "03-Knowledge/Sub/B.md");
    let link_path = create(
        &service,
        "03-Knowledge",
        "C",
        "Links: [to](Sub/B.md) and [[Sub/B]] and [[03-Knowledge/Sub/B|alias]]",
    )
    .1;
    let (_, d_path) = create(
        &service,
        "03-Knowledge/Sub",
        "D",
        "Outside link [c](../C.md), inside [[03-Knowledge/Sub/B]] and [b](./B.md)",
    );
    assert_eq!(d_path, "03-Knowledge/Sub/D.md");

    // Empty directory is created on disk and listed.
    let made = create_directory(&service, Some("03-Knowledge"), "Empty Fold", &principal).unwrap();
    assert_eq!(made.status, "applied", "{made:?}");
    assert!(
        fx.config
            .vault_path
            .join("03-Knowledge/Empty Fold")
            .is_dir()
    );
    assert!(
        service
            .vault()
            .list_directories()
            .unwrap()
            .iter()
            .any(|dir| dir == "03-Knowledge/Empty Fold")
    );
    assert!(
        create_directory(&service, Some("03-Knowledge"), "Empty Fold", &principal)
            .unwrap()
            .status
            == "conflicted"
    );
    assert!(create_directory(&service, Some("03-Knowledge"), "../escape", &principal).is_err());

    // Folder rename migrates relative links, wikilinks, and filesystem paths.
    let renamed = rename_directory(
        &service,
        "03-Knowledge/Sub",
        "Renamed",
        &principal,
        Some("session-files"),
    )
    .unwrap();
    assert_eq!(renamed.status, "applied", "{renamed:?}");
    assert_eq!(renamed.path.as_deref(), Some("03-Knowledge/Renamed"));
    assert!(
        fx.config
            .vault_path
            .join("03-Knowledge/Renamed/B.md")
            .is_file()
    );
    let c_text = std::fs::read_to_string(fx.config.vault_path.join(&link_path)).unwrap();
    assert!(c_text.contains("[to](Renamed/B.md)"), "{c_text}");
    assert!(c_text.contains("[[Renamed/B]]"), "{c_text}");
    assert!(
        c_text.contains("[[03-Knowledge/Renamed/B|alias]]"),
        "{c_text}"
    );
    let d_text =
        std::fs::read_to_string(fx.config.vault_path.join("03-Knowledge/Renamed/D.md")).unwrap();
    assert!(d_text.contains("[c](../C.md)"), "{d_text}");
    assert!(d_text.contains("[[03-Knowledge/Renamed/B]]"), "{d_text}");
    assert!(d_text.contains("[b](./B.md)"), "{d_text}");
    let b_node = service.get_node(&b_id).unwrap();
    assert_eq!(b_node.path, "03-Knowledge/Renamed/B.md");
    assert_eq!(b_node.node_id, b_id);

    // Rename note updates H1 + mkp_title and preserves node identity/revision chain.
    let stale = rename_node(
        &service,
        &b_id,
        "ShouldNotApply",
        Some(&"0".repeat(64)),
        Some(&b_node.current_revision_id),
        &principal,
        Some("session-files"),
    )
    .unwrap();
    assert_eq!(stale.status, "conflicted", "{stale:?}");
    let renamed_note = rename_node(
        &service,
        &b_id,
        "Bottom",
        Some(&b_node.content_hash),
        Some(&b_node.current_revision_id),
        &principal,
        Some("session-files"),
    )
    .unwrap();
    assert_eq!(renamed_note.status, "applied", "{renamed_note:?}");
    assert_eq!(
        renamed_note.path.as_deref(),
        Some("03-Knowledge/Renamed/Bottom.md")
    );
    let bottom =
        std::fs::read_to_string(fx.config.vault_path.join("03-Knowledge/Renamed/Bottom.md"))
            .unwrap();
    assert!(bottom.contains("# Bottom"), "{bottom}");
    assert!(
        bottom.contains("mkp_title: Bottom") || bottom.contains("mkp_title: \"Bottom\""),
        "{bottom}"
    );
    assert!(bottom.contains("mkp_node:"), "{bottom}");
    assert!(
        !fx.config
            .vault_path
            .join("03-Knowledge/Renamed/B.md")
            .exists()
    );

    // Move note into another directory.
    let moved = move_node(
        &service,
        &b_id,
        "01-Projects",
        None,
        None,
        &principal,
        Some("session-files"),
    )
    .unwrap();
    assert_eq!(moved.status, "applied", "{moved:?}");
    assert_eq!(moved.path.as_deref(), Some("01-Projects/Bottom.md"));
    assert!(fx.config.vault_path.join("01-Projects/Bottom.md").is_file());
    assert!(move_node(&service, &b_id, "No/Such/Dir", None, None, &principal, None).is_err());

    // Delete moves to trash; restore brings it back with the same identity.
    let node_now = service.get_node(&b_id).unwrap();
    let deleted = delete_node(
        &service,
        &b_id,
        Some(&node_now.content_hash),
        Some(&node_now.current_revision_id),
        &principal,
        Some("session-files"),
    )
    .unwrap();
    assert_eq!(deleted.status, "applied", "{deleted:?}");
    let trash_id = deleted.trash_id.clone().expect("trash id");
    assert!(!fx.config.vault_path.join("01-Projects/Bottom.md").exists());
    assert_eq!(service.get_node(&b_id).unwrap().status, NodeStatus::Deleted);
    let restored = restore_trash(&service, &trash_id, &principal).unwrap();
    assert_eq!(restored.status, "applied", "{restored:?}");
    assert!(fx.config.vault_path.join("01-Projects/Bottom.md").is_file());
    assert_eq!(service.get_node(&b_id).unwrap().status, NodeStatus::Active);
    assert!(restore_trash(&service, &trash_id, &principal).is_err());

    // Directory delete/restore.
    let trashed_dir =
        delete_directory(&service, "03-Knowledge/Empty Fold", &principal, Some("s")).unwrap();
    assert_eq!(trashed_dir.status, "applied");
    assert!(
        !fx.config
            .vault_path
            .join("03-Knowledge/Empty Fold")
            .exists()
    );
    let dir_trash = trashed_dir.trash_id.unwrap();
    let restored_dir = restore_trash(&service, &dir_trash, &principal).unwrap();
    assert_eq!(restored_dir.status, "applied");
    assert!(
        fx.config
            .vault_path
            .join("03-Knowledge/Empty Fold")
            .is_dir()
    );
}

#[test]
fn moving_a_folder_updates_depth_relative_links() {
    let fx = common::fixture();
    let service = common::service(&fx);
    let principal = service.space().principal_id.clone();
    create(&service, "03-Knowledge", "Outside", "outside body");
    create(
        &service,
        "03-Knowledge/Deep/Nested",
        "Inner",
        "Back to [outside](../../Outside.md) and root [c](../../../01-Projects/Target.md)",
    );
    create(&service, "01-Projects", "Target", "target body");
    // Move Nested up one level: ../../Outside.md must become ../Outside.md.
    let moved = move_directory(
        &service,
        "03-Knowledge/Deep/Nested",
        "03-Knowledge",
        &principal,
        Some("s"),
    )
    .unwrap();
    assert_eq!(moved.status, "applied", "{moved:?}");
    assert_eq!(moved.path.as_deref(), Some("03-Knowledge/Nested"));
    let inner =
        std::fs::read_to_string(fx.config.vault_path.join("03-Knowledge/Nested/Inner.md")).unwrap();
    assert!(inner.contains("[outside](../Outside.md)"), "{inner}");
    assert!(
        inner.contains("[c](../../01-Projects/Target.md)"),
        "{inner}"
    );
    // Move to a different top-level parent with same depth: links stay valid.
    let moved2 = move_directory(
        &service,
        "03-Knowledge/Nested",
        "01-Projects",
        &principal,
        Some("s"),
    )
    .unwrap();
    assert_eq!(moved2.status, "applied");
    let inner2 =
        std::fs::read_to_string(fx.config.vault_path.join("01-Projects/Nested/Inner.md")).unwrap();
    assert!(
        inner2.contains("[outside](../../03-Knowledge/Outside.md)"),
        "{inner2}"
    );
    assert!(inner2.contains("[c](../Target.md)"), "{inner2}");
    // Moving into itself is rejected.
    assert!(
        move_directory(
            &service,
            "01-Projects/Nested",
            "01-Projects/Nested",
            &principal,
            None
        )
        .is_err()
    );
}

#[test]
fn file_operations_enforce_runtime_write_authorization_not_only_ui_checks() {
    let fx = common::fixture();
    let service = common::service(&fx);
    let principal = service.space().principal_id.clone();
    let (node_id, path) = create(&service, "03-Knowledge", "Guarded", "Guarded body");
    let node = service.get_node(&node_id).unwrap();

    let policy_id = service.space().default_policy_id.clone().unwrap();
    let mut policy = service
        .state()
        .get_access_policy(&policy_id)
        .unwrap()
        .unwrap();
    policy.default_effect = "deny_owner".to_owned();
    policy.rules.clear();
    service
        .state()
        .insert_access_policy(&leveler_mindspace::model::now_utc_rfc3339(), &policy)
        .unwrap();

    assert!(create_directory(&service, Some("03-Knowledge"), "DeniedDir", &principal).is_err());
    assert!(!fx.config.vault_path.join("03-Knowledge/DeniedDir").exists());
    assert!(
        rename_node(
            &service,
            &node_id,
            "DeniedRename",
            Some(&node.content_hash),
            Some(&node.current_revision_id),
            &principal,
            None,
        )
        .is_err()
    );
    assert!(
        move_node(
            &service,
            &node_id,
            "01-Projects",
            Some(&node.content_hash),
            Some(&node.current_revision_id),
            &principal,
            None,
        )
        .is_err()
    );
    assert!(
        delete_node(
            &service,
            &node_id,
            Some(&node.content_hash),
            Some(&node.current_revision_id),
            &principal,
            None,
        )
        .is_err()
    );
    assert!(rename_directory(&service, "03-Knowledge", "Denied", &principal, None).is_err());
    assert!(delete_directory(&service, "03-Knowledge", &principal, None).is_err());
    assert!(fx.config.vault_path.join(&path).is_file());
    assert!(fx.config.vault_path.join("03-Knowledge").is_dir());

    // Restoring the owner policy allows the same operation through the same API.
    policy.default_effect = "allow".to_owned();
    service
        .state()
        .insert_access_policy(&leveler_mindspace::model::now_utc_rfc3339(), &policy)
        .unwrap();
    let renamed = rename_node(
        &service,
        &node_id,
        "AllowedRename",
        Some(&node.content_hash),
        Some(&node.current_revision_id),
        &principal,
        None,
    )
    .unwrap();
    assert_eq!(renamed.status, "applied", "{renamed:?}");
}
