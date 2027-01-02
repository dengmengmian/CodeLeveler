mod common;

use leveler_mindspace::blob_store::BlobStore;
use leveler_mindspace::index::SearchIndex;
use leveler_mindspace::model::{
    AuthorActor, EvidenceLevel, RevisionAuthor, RevisionReason, Source, SourceKind, SourceStatus,
    now_utc_rfc3339,
};
use leveler_mindspace::{ForgetReason, ForgetTarget, SearchOptions, ids::new_id};

fn adopt_with_two_revisions(
    fx: &common::Fixture,
    rel: &str,
) -> (leveler_mindspace::MindSpaceService, String, String) {
    let path = common::write_vault(fx, rel, "# Forget Me\n\nsecret original body\n");
    let service = common::service(fx);
    service.reconcile().unwrap();
    let node = service.get_node(rel).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        text.replace("secret original body", "secret updated body"),
    )
    .unwrap();
    service.reconcile().unwrap();
    let updated = service.get_node(rel).unwrap();
    assert_ne!(updated.current_revision_id, node.current_revision_id);
    let node_id = updated.node_id.clone();
    let hash = updated.content_hash.clone();
    (service, node_id, hash)
}

#[test]
fn forget_requires_matching_hash_and_is_idempotent() {
    let fx = common::fixture();
    let (service, node_id, hash) = adopt_with_two_revisions(&fx, "03-知识/forget.md");
    let path = fx.config.vault_path.join("03-知识/forget.md");
    let error = service
        .forget(
            ForgetTarget::Node {
                node_id: node_id.clone(),
            },
            &"0".repeat(64),
            ForgetReason::Privacy,
            true,
        )
        .expect_err("wrong hash must fail");
    assert!(error.to_string().contains("hash"), "{error}");
    assert!(path.exists());
    assert!(service.get_node(&node_id).is_ok());

    let outcome = service
        .forget(
            ForgetTarget::Node {
                node_id: node_id.clone(),
            },
            &hash,
            ForgetReason::Privacy,
            true,
        )
        .unwrap();
    assert!(!outcome.already_forgotten);
    assert_eq!(outcome.status, "completed");
    assert!(!path.exists());
    assert!(service.get_node(&node_id).is_err());

    let repeated = service
        .forget(
            ForgetTarget::Node {
                node_id: node_id.clone(),
            },
            &hash,
            ForgetReason::Privacy,
            true,
        )
        .unwrap();
    assert!(repeated.already_forgotten);
    assert_eq!(repeated.status, "completed");
}

#[test]
fn privacy_forget_purges_revisions_blobs_index_and_blocks_recreation() {
    let fx = common::fixture();
    let (service, node_id, hash) = adopt_with_two_revisions(&fx, "03-知识/private.md");
    let state = service.state();
    let revisions = state
        .list_revisions_for_node(&fx.space.space_id, &node_id)
        .unwrap();
    assert_eq!(revisions.len(), 2);
    let hashes: Vec<String> = revisions
        .iter()
        .map(|revision| revision.content_hash.clone())
        .collect();
    let blobs = BlobStore::new(&fx.config.revisions_dir());
    for content_hash in &hashes {
        assert!(blobs.exists(content_hash));
    }
    let before = service
        .search("secret updated", &SearchOptions::default())
        .unwrap();
    assert_eq!(before.results.len(), 1);

    let outcome = service
        .forget(
            ForgetTarget::Node {
                node_id: node_id.clone(),
            },
            &hash,
            ForgetReason::Privacy,
            true,
        )
        .unwrap();
    assert!(!outcome.already_forgotten);
    assert_eq!(outcome.files_removed, vec!["03-知识/private.md".to_owned()]);
    for content_hash in &hashes {
        assert!(
            !blobs.exists(content_hash),
            "blob {content_hash} should be purged"
        );
    }
    assert!(
        state
            .list_revisions_for_node(&fx.space.space_id, &node_id)
            .unwrap()
            .is_empty()
    );
    assert!(
        service
            .search("secret updated", &SearchOptions::default())
            .unwrap()
            .results
            .is_empty()
    );
    // Rebuilding the index from Vault + state cannot resurrect the node.
    service.rebuild_index().unwrap();
    assert!(
        service
            .search("secret updated", &SearchOptions::default())
            .unwrap()
            .results
            .is_empty()
    );
    assert!(service.get_node(&node_id).is_err());

    // Recreating the identical bytes at the same path is suppressed.
    let tombstone = state
        .find_tombstone_by_target(&fx.space.space_id, "node", &node_id)
        .unwrap()
        .expect("tombstone");
    let original_bytes = blobs.get(&tombstone.content_hash);
    assert!(
        original_bytes.is_err(),
        "tombstoned content blob was purged"
    );
    common::write_vault(
        &fx,
        "03-知识/private.md",
        "# Forget Me\n\nsecret updated body is back\n",
    );
    let report = service.reconcile().unwrap();
    assert_eq!(report.adopted, 0, "{report:?}");
    assert!(service.list_nodes(false).unwrap().is_empty());
    assert!(
        service
            .search("secret updated body", &SearchOptions::default())
            .unwrap()
            .results
            .is_empty()
    );
    let health = service.health().unwrap();
    assert!(
        health
            .issues
            .iter()
            .any(|issue| issue.kind == "suppressed_content"),
        "{health:?}"
    );
}

#[cfg(unix)]
#[test]
fn tombstone_is_durable_before_unlink_and_recovery_completes_deletion() {
    let fx = common::fixture();
    common::write_vault(&fx, "03-知识/crash.md", "# Crash\n\nremove me\n");
    let service = common::service(&fx);
    service.reconcile().unwrap();
    let node = service.get_node("03-知识/crash.md").unwrap();
    let file_dir = fx.config.vault_path.join("03-知识");
    let path = file_dir.join("crash.md");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let original_perms = std::fs::metadata(&file_dir).unwrap().permissions();
        std::fs::set_permissions(&file_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let result = service.forget(
            ForgetTarget::Node {
                node_id: node.node_id.clone(),
            },
            &node.content_hash,
            ForgetReason::Privacy,
            true,
        );
        std::fs::set_permissions(&file_dir, original_perms).unwrap();
        if result.is_ok() {
            eprintln!(
                "skip crash-window assertion: read-only directory still allowed unlink (root?)"
            );
            return;
        }
        let tombstones = service.state().list_tombstones(&fx.space.space_id).unwrap();
        assert_eq!(tombstones.len(), 1);
        assert_eq!(tombstones[0].status, "pending");
        assert!(
            path.exists(),
            "file must remain until recovery completes the unlink"
        );

        let report = service.reconcile().unwrap();
        assert!(!report.forget_recovery.completed.is_empty(), "{report:?}");
        assert!(!path.exists());
        let tombstone = service
            .state()
            .get_tombstone(&fx.space.space_id, &tombstones[0].tombstone_id)
            .unwrap()
            .unwrap();
        assert_eq!(tombstone.status, "completed");
    }
}

#[test]
fn shared_blob_is_kept_when_still_referenced() {
    let fx = common::fixture();
    let (service, node_id, hash) = adopt_with_two_revisions(&fx, "03-知识/shared.md");
    let state = service.state();
    let blobs = BlobStore::new(&fx.config.revisions_dir());
    let other_revision_id = new_id("rev").unwrap();
    state
        .insert_revision(&leveler_mindspace::model::Revision {
            revision_id: other_revision_id.clone(),
            space_id: fx.space.space_id.clone(),
            node_id: new_id("nd").unwrap(),
            parent_revision_id: None,
            content_hash: hash.clone(),
            blob_ref: BlobStore::blob_ref(&hash),
            author: RevisionAuthor {
                principal_id: "usr_local".to_owned(),
                actor: AuthorActor::System,
                session_id: None,
                proposal_id: None,
            },
            reason: RevisionReason::Repair,
            source_ids: Vec::new(),
            created_at: now_utc_rfc3339(),
            diff_summary: None,
        })
        .unwrap();
    let outcome = service
        .forget(
            ForgetTarget::Node { node_id },
            &hash,
            ForgetReason::Privacy,
            true,
        )
        .unwrap();
    assert_eq!(outcome.status, "completed");
    assert!(!outcome.blobs_removed.contains(&hash), "{outcome:?}");
    assert!(
        blobs.exists(&hash),
        "shared blob must be retained while referenced"
    );
    let _ = other_revision_id;
}

#[test]
fn source_and_revision_forget_have_distinct_semantics() {
    let fx = common::fixture();
    let state = common::state(&fx);
    let source_id = new_id("src").unwrap();
    let source_hash = blake3::hash(b"evidence bytes").to_hex().to_string();
    state
        .insert_source(&Source {
            schema_version: 1,
            source_id: source_id.clone(),
            space_id: fx.space.space_id.clone(),
            kind: SourceKind::UserNote,
            locator: serde_json::json!({"note": "sensitive"}),
            content_hash: Some(source_hash.clone()),
            artifact_ref: None,
            captured_at: now_utc_rfc3339(),
            evidence_level: EvidenceLevel::Observed,
            verification_note: None,
            status: SourceStatus::Active,
        })
        .unwrap();
    let content = format!(
        "---\nmkp_version: 1\nmkp_space: {}\nmkp_node: nd_0123456789abcdefghjkmnpqrs\nmkp_title: \"Source Ref\"\nmkp_type: knowledge\nmkp_status: active\nmkp_sources:\n  - {source_id}\n---\n# Source Ref\n\nbody\n",
        fx.space.space_id
    );
    let path = common::write_vault(&fx, "03-知识/source-ref.md", &content);
    let service = common::service(&fx);
    service.reconcile().unwrap();
    let node = service.get_node("03-知识/source-ref.md").unwrap();
    assert_eq!(node.source_ids, vec![source_id.clone()]);
    assert!(
        service
            .forget(
                ForgetTarget::Source {
                    source_id: source_id.clone()
                },
                &"1".repeat(64),
                ForgetReason::Privacy,
                true,
            )
            .is_err()
    );
    let outcome = service
        .forget(
            ForgetTarget::Source {
                source_id: source_id.clone(),
            },
            &source_hash,
            ForgetReason::Privacy,
            true,
        )
        .unwrap();
    assert_eq!(outcome.status, "completed");
    assert!(
        state
            .get_source(&fx.space.space_id, &source_id)
            .unwrap()
            .is_none()
    );
    let updated = service.get_node("03-知识/source-ref.md").unwrap();
    assert!(updated.source_ids.is_empty());
    let index = SearchIndex::open_existing(&fx.config.index_db_path()).unwrap();
    assert_eq!(
        index
            .source_reference_count(&fx.space.space_id, &source_id)
            .unwrap(),
        0
    );

    // Revision forget: create a second revision, forget the old one, keep current.
    let edited = std::fs::read_to_string(&path)
        .unwrap()
        .replace("body\n", "body version two\n");
    std::fs::write(&path, edited).unwrap();
    service.reconcile().unwrap();
    let parse =
        leveler_mindspace::markdown::parse_document(&std::fs::read_to_string(&path).unwrap())
            .unwrap();
    let node_id = parse.parse_mkp().unwrap().node_id.unwrap();
    let revisions = state
        .list_revisions_for_node(&fx.space.space_id, &node_id)
        .unwrap();
    assert_eq!(revisions.len(), 2);
    let first = revisions[0].clone();
    let blobs = BlobStore::new(&fx.config.revisions_dir());
    assert!(blobs.exists(&first.content_hash));
    let outcome = service
        .forget(
            ForgetTarget::Revision {
                revision_id: first.revision_id.clone(),
            },
            &first.content_hash,
            ForgetReason::Privacy,
            true,
        )
        .unwrap();
    assert_eq!(outcome.status, "completed");
    assert!(!blobs.exists(&first.content_hash));
    let current = state
        .get_node(&fx.space.space_id, &node_id)
        .unwrap()
        .unwrap();
    assert!(
        service
            .forget(
                ForgetTarget::Revision {
                    revision_id: current.current_revision_id.clone()
                },
                &current.content_hash,
                ForgetReason::UserRequest,
                true,
            )
            .is_err()
    );
}

#[test]
fn pending_tombstone_with_changed_file_is_quarantined_not_deleted() {
    let fx = common::fixture();
    let (service, node_id, hash) = adopt_with_two_revisions(&fx, "03-知识/quarantine.md");
    let path = fx.config.vault_path.join("03-知识/quarantine.md");
    // Simulate a tombstone committed then a third-party edit before unlink.
    let state = service.state();
    let tombstone_id = new_id("op").unwrap();
    state
        .insert_tombstone(&leveler_mindspace::state::Tombstone {
            tombstone_id: tombstone_id.clone(),
            space_id: fx.space.space_id.clone(),
            target_kind: "node".to_owned(),
            target_id: node_id.clone(),
            target_path: Some("03-知识/quarantine.md".to_owned()),
            content_hash: hash.clone(),
            reason: "privacy".to_owned(),
            purge_revisions: true,
            status: "pending".to_owned(),
            purge_blobs: vec![hash.clone()],
            detail: None,
            created_at: now_utc_rfc3339(),
            updated_at: now_utc_rfc3339(),
        })
        .unwrap();
    state
        .add_suppressed_fingerprint(
            &fx.space.space_id,
            "path",
            "03-知识/quarantine.md",
            &tombstone_id,
            &now_utc_rfc3339(),
        )
        .unwrap();
    state
        .add_suppressed_fingerprint(
            &fx.space.space_id,
            "content_hash",
            &hash,
            &tombstone_id,
            &now_utc_rfc3339(),
        )
        .unwrap();
    state.delete_node(&fx.space.space_id, &node_id).unwrap();
    let changed = "---\nnote: rewritten by user\n---\n# User newer content\n";
    std::fs::write(&path, changed).unwrap();
    service.reconcile().unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        changed,
        "quarantined file must not be deleted"
    );
    let tombstone = state
        .get_tombstone(&fx.space.space_id, &tombstone_id)
        .unwrap()
        .unwrap();
    assert_eq!(tombstone.status, "quarantined");
    let health = service.health().unwrap();
    assert_eq!(health.quarantine.len(), 1, "{health:?}");
    assert!(service.list_nodes(false).unwrap().is_empty());
}
