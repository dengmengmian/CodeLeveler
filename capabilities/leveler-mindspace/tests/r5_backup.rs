mod common;

use leveler_mindspace::ForgetReason;
use leveler_mindspace::ForgetTarget;
use leveler_mindspace::backup::{
    BACKUP_FORMAT_VERSION, BackupManifest, RestoreOptions, create_backup, list_backups,
    restore_backup, restore_preflight, verify_backup,
};
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, SearchOptions};

#[test]
fn backup_captures_vault_state_and_is_verifiable() {
    let fx = common::fixture();
    common::write_vault(&fx, "03-知识/alpha.md", "# Alpha\n\nunique-alpha-token\n");
    common::write_vault(&fx, "04-兴趣/beta.md", "# Beta\n\nunique-beta-token\n");
    let service = common::service(&fx);
    service.reconcile().unwrap();
    let created = create_backup(&fx.config, None).unwrap();
    assert_eq!(created.manifest.space_id, fx.space.space_id);
    assert_eq!(created.manifest.format_version, BACKUP_FORMAT_VERSION);
    assert!(
        created.manifest.file_count >= 3,
        "{:?}",
        created.manifest.files
    );
    assert!(
        created
            .manifest
            .files
            .iter()
            .any(|file| file.area == "state"
                && file.path == "state.sqlite"
                && file.capture == "sqlite_snapshot")
    );
    assert!(
        created
            .manifest
            .files
            .iter()
            .any(|file| file.area == "vault" && file.path == "03-知识/alpha.md")
    );
    assert!(created.manifest.state_summary.nodes_active >= 2);
    let verified = verify_backup(&fx.config.backup_dir(), &created.backup_id).unwrap();
    assert!(verified.valid, "{verified:?}");
    assert!(verified.checksum_ok && verified.state_db_ok && verified.state_space_present);

    let listed = list_backups(&fx.config.backup_dir()).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].backup_id, created.backup_id);
}

#[test]
fn verify_detects_payload_and_manifest_tampering() {
    let fx = common::fixture();
    common::write_vault(&fx, "03-知识/tamper.md", "# Tamper\n\nbody\n");
    common::service(&fx).reconcile().unwrap();
    let created = create_backup(&fx.config, None).unwrap();
    let root = fx.config.backup_dir();
    let payload = std::path::PathBuf::from(&created.backup_path);
    let note = std::path::Path::new(&payload).join("payload/vault/03-知识/tamper.md");
    let original_payload = std::fs::read(&note).unwrap();
    std::fs::write(&note, b"# Tamper\n\nchanged\n").unwrap();
    let verified = verify_backup(&root, &created.backup_id).unwrap();
    assert!(!verified.valid);
    assert!(
        verified
            .errors
            .iter()
            .any(|error| error.contains("mismatch"))
    );

    // Restore original payload, then tamper the manifest checksum field.
    std::fs::write(&note, &original_payload).unwrap();
    assert!(verify_backup(&root, &created.backup_id).unwrap().valid);
    let manifest_path = std::path::Path::new(&payload).join("manifest.json");
    let mut manifest: BackupManifest =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    manifest.space_id = "sp_00000000000000000000000000".to_owned();
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    let verified = verify_backup(&root, &created.backup_id).unwrap();
    assert!(!verified.valid);
    assert!(
        verified
            .errors
            .iter()
            .any(|error| error.contains("checksum"))
    );
}

#[test]
fn restore_into_isolated_home_recovers_nodes_sources_and_index_is_rebuilt() {
    let fx = common::fixture();
    common::write_vault(&fx, "03-知识/alpha.md", "# Alpha\n\nrestore-unique-token\n");
    let service = common::service(&fx);
    service.reconcile().unwrap();
    let node = service.get_node("03-知识/alpha.md").unwrap();
    let created = create_backup(&fx.config, None).unwrap();

    let target_dir = tempfile::tempdir().unwrap();
    let target = MindSpaceConfig::for_paths(
        target_dir.path().join("restored-vault"),
        target_dir.path().join("restored-state"),
    );
    let preflight = restore_preflight(
        &target,
        &fx.config.backup_dir(),
        &created.backup_id,
        &RestoreOptions::default(),
    )
    .unwrap();
    assert!(preflight.ok, "{preflight:?}");
    assert!(!preflight.target_vault_nonempty);
    assert!(preflight.post_backup_forget_unknown);
    let outcome = restore_backup(
        &target,
        &fx.config.backup_dir(),
        &created.backup_id,
        &RestoreOptions::default(),
    )
    .unwrap();
    assert_eq!(outcome.space_id, fx.space.space_id);
    assert!(outcome.restored_files >= 3);
    assert!(outcome.displaced_vault.is_none());
    assert!(
        !target.index_db_path().exists(),
        "derived index must not be restored"
    );

    let restored = MindSpaceService::open_existing(&target, Some(&fx.space.space_id)).unwrap();
    let restored_node = restored.get_node(&node.node_id).unwrap();
    assert_eq!(restored_node.content_hash, node.content_hash);
    let revisions = restored
        .state()
        .list_revisions_for_node(&fx.space.space_id, &node.node_id)
        .unwrap();
    assert_eq!(revisions.len(), 1);
    assert!(restored.blobs().exists(&revisions[0].content_hash));
    let report = restored.reconcile().unwrap();
    assert_eq!(report.unchanged, 1, "{report:?}");
    assert!(report.index_synced, "{report:?}");
    let search = restored
        .search("restore-unique-token", &SearchOptions::default())
        .unwrap();
    assert_eq!(search.results.len(), 1);
    assert_eq!(search.results[0].node_id, node.node_id);
}

#[test]
fn restore_refuses_to_overwrite_without_replace_and_keeps_displaced_data() {
    let fx = common::fixture();
    common::write_vault(&fx, "03-知识/old.md", "# Old\n\nold-backup-body\n");
    common::service(&fx).reconcile().unwrap();
    let created = create_backup(&fx.config, None).unwrap();
    // Target already has different user data.
    common::write_vault(&fx, "03-知识/new.md", "# New\n\nnewer-user-data\n");
    common::service(&fx).reconcile().unwrap();
    let err = restore_preflight(
        &fx.config,
        &fx.config.backup_dir(),
        &created.backup_id,
        &RestoreOptions::default(),
    )
    .unwrap();
    assert!(!err.ok);
    assert!(
        err.blockers
            .iter()
            .any(|block| block.contains("existing data"))
    );

    let outcome = restore_backup(
        &fx.config,
        &fx.config.backup_dir(),
        &created.backup_id,
        &RestoreOptions {
            replace_existing: true,
            allow_forget_revival: false,
        },
    )
    .unwrap();
    let displaced_vault = outcome.displaced_vault.expect("displaced vault retained");
    let retained = std::path::Path::new(&displaced_vault).join("03-知识/new.md");
    assert!(
        retained.is_file(),
        "newer user file must be preserved aside"
    );
    assert!(
        std::fs::read_to_string(&retained)
            .unwrap()
            .contains("newer-user-data")
    );
    // Restored state shows the backup content and not the newer note.
    let restored = MindSpaceService::open_existing(&fx.config, Some(&fx.space.space_id)).unwrap();
    restored.reconcile().unwrap();
    assert!(restored.get_node("03-知识/old.md").is_ok());
    let hits = restored
        .search("newer-user-data", &SearchOptions::default())
        .unwrap();
    assert!(hits.results.is_empty());
    // The backup store survived the state displacement (default same-state restore).
    assert!(
        fx.config
            .backup_dir()
            .join(&created.backup_id)
            .join("manifest.json")
            .is_file()
    );
}

#[test]
fn restore_blocks_or_explicitly_overrides_forget_revival() {
    let fx = common::fixture();
    common::write_vault(
        &fx,
        "03-知识/secret.md",
        "# Secret\n\nforgotten-secret-token\n",
    );
    let service = common::service(&fx);
    service.reconcile().unwrap();
    let node = service.get_node("03-知识/secret.md").unwrap();
    let created = create_backup(&fx.config, None).unwrap();
    // Forget after the backup was taken.
    service
        .forget(
            ForgetTarget::Node {
                node_id: node.node_id.clone(),
            },
            &node.content_hash,
            ForgetReason::Privacy,
            true,
        )
        .unwrap();
    assert!(!fx.config.vault_path.join("03-知识/secret.md").exists());

    let options = RestoreOptions {
        replace_existing: true,
        allow_forget_revival: false,
    };
    let preflight = restore_preflight(
        &fx.config,
        &fx.config.backup_dir(),
        &created.backup_id,
        &options,
    )
    .unwrap();
    assert!(!preflight.ok);
    assert!(!preflight.forget_revival_risks.is_empty());
    assert!(
        preflight
            .blockers
            .iter()
            .any(|block| block.contains("revive")),
        "{preflight:?}"
    );
    let blocked = restore_backup(
        &fx.config,
        &fx.config.backup_dir(),
        &created.backup_id,
        &options,
    );
    assert!(blocked.is_err());
    // Default refusal leaves the forget intact.
    assert!(!fx.config.vault_path.join("03-知识/secret.md").exists());
    assert!(service.get_node(&node.node_id).is_err());

    // Explicit override proceeds and is reported.
    let outcome = restore_backup(
        &fx.config,
        &fx.config.backup_dir(),
        &created.backup_id,
        &RestoreOptions {
            replace_existing: true,
            allow_forget_revival: true,
        },
    )
    .unwrap();
    assert!(outcome.forget_revival_overridden);
    let restored = MindSpaceService::open_existing(&fx.config, Some(&fx.space.space_id)).unwrap();
    assert!(restored.get_node(&node.node_id).is_ok());
}

#[test]
fn preflight_rejects_unsupported_backup_version_and_different_target_space() {
    let fx = common::fixture();
    common::write_vault(&fx, "03-知识/v.md", "# V\n\nversion\n");
    common::service(&fx).reconcile().unwrap();
    let created = create_backup(&fx.config, None).unwrap();
    let manifest_path = std::path::Path::new(&created.backup_path).join("manifest.json");
    let mut manifest: BackupManifest =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    manifest.state_schema_version = 999;
    manifest.manifest_checksum = manifest.compute_checksum();
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    let target_dir = tempfile::tempdir().unwrap();
    let target =
        MindSpaceConfig::for_paths(target_dir.path().join("v"), target_dir.path().join("s"));
    let preflight = restore_preflight(
        &target,
        &fx.config.backup_dir(),
        &created.backup_id,
        &RestoreOptions::default(),
    )
    .unwrap();
    assert!(!preflight.ok);
    assert!(
        preflight
            .blockers
            .iter()
            .any(|block| block.contains("schema"))
    );
}

#[test]
fn active_commit_lease_blocks_backup_until_released() {
    let fx = common::fixture();
    common::write_vault(&fx, "03-知识/lease.md", "# Lease\n\nbody\n");
    let service = common::service(&fx);
    service.reconcile().unwrap();
    let now = chrono::Utc::now().timestamp();
    let lease = service
        .state()
        .acquire_scope_lease(
            &service.scope_key(),
            "test-holder",
            now,
            std::time::Duration::from_secs(60),
        )
        .unwrap();
    let blocked = create_backup(&fx.config, None);
    assert!(blocked.is_err(), "backup must not cross an active lease");
    assert!(blocked.unwrap_err().to_string().contains("leased"));
    service
        .state()
        .release_scope_lease(&service.scope_key(), "test-holder", lease.generation)
        .unwrap();
    let created = create_backup(&fx.config, None).unwrap();
    assert!(
        verify_backup(&fx.config.backup_dir(), &created.backup_id)
            .unwrap()
            .valid
    );
}

#[test]
fn backup_records_external_reference_without_copying_it() {
    use leveler_mindspace::asset::AssetImportMode;
    let fx = common::fixture();
    let src = tempfile::tempdir().unwrap();
    let ext_path = src.path().join("external.txt");
    std::fs::write(&ext_path, "EXTERNAL_UNCOPIED_TOKEN\n").unwrap();
    let service = common::service(&fx);
    let now = leveler_mindspace::model::now_utc_rfc3339();
    let outcome = service
        .import_asset_file(&ext_path, AssetImportMode::ExternalReference, &now)
        .unwrap();
    let created = create_backup(&fx.config, None).unwrap();
    let refs = &created.manifest.external_references;
    assert_eq!(refs.len(), 1, "{refs:?}");
    assert_eq!(refs[0].asset_id, outcome.asset.asset_id);
    assert_eq!(refs[0].availability, "available_not_copied");
    assert!(
        created
            .manifest
            .files
            .iter()
            .all(|file| !file.path.contains("external.txt")),
        "external reference must not be copied into the backup payload"
    );
    assert!(
        verify_backup(&fx.config.backup_dir(), &created.backup_id)
            .unwrap()
            .valid
    );
}

#[test]
fn restore_rejects_target_state_owning_a_different_space() {
    let fx = common::fixture();
    common::write_vault(&fx, "03-知识/a.md", "# A\n\nbody\n");
    common::service(&fx).reconcile().unwrap();
    let created = create_backup(&fx.config, None).unwrap();
    let other = common::fixture();
    common::write_vault(&other, "03-知识/b.md", "# B\n\nother\n");
    common::service(&other).reconcile().unwrap();
    let preflight = restore_preflight(
        &other.config,
        &fx.config.backup_dir(),
        &created.backup_id,
        &RestoreOptions {
            replace_existing: true,
            allow_forget_revival: false,
        },
    )
    .unwrap();
    assert!(!preflight.ok);
    assert!(
        preflight
            .blockers
            .iter()
            .any(|block| block.contains("different Space")),
        "{preflight:?}"
    );
}

#[test]
fn manifest_records_hashes_and_metadata_but_never_file_bodies() {
    let fx = common::fixture();
    common::write_vault(
        &fx,
        "03-知识/private.md",
        "# Private\n\nMANIFEST_SECRET_BODY_TOKEN\n",
    );
    common::service(&fx).reconcile().unwrap();
    let created = create_backup(&fx.config, None).unwrap();
    let manifest_path = std::path::Path::new(&created.backup_path).join("manifest.json");
    let manifest_text = std::fs::read_to_string(&manifest_path).unwrap();
    assert!(!manifest_text.contains("MANIFEST_SECRET_BODY_TOKEN"));
    assert!(manifest_text.contains("content_hash"));
    assert!(manifest_text.contains(&fx.space.space_id));
}

#[test]
fn verify_detects_missing_payload_file_and_preflight_blocks() {
    let fx = common::fixture();
    common::write_vault(&fx, "03-知识/missing-payload.md", "# Missing\n\nbody\n");
    let service = common::service(&fx);
    service.reconcile().unwrap();
    let created = create_backup(&fx.config, None).unwrap();
    let target =
        std::path::Path::new(&created.backup_path).join("payload/vault/03-知识/missing-payload.md");
    std::fs::remove_file(&target).unwrap();
    let verified = verify_backup(&fx.config.backup_dir(), &created.backup_id).unwrap();
    assert!(!verified.valid);
    assert!(
        verified
            .errors
            .iter()
            .any(|error| error.contains("missing")),
        "{verified:?}"
    );
    let options = RestoreOptions {
        replace_existing: true,
        allow_forget_revival: false,
    };
    let preflight = restore_preflight(
        &fx.config,
        &fx.config.backup_dir(),
        &created.backup_id,
        &options,
    )
    .unwrap();
    assert!(!preflight.ok);
    assert!(
        preflight
            .blockers
            .iter()
            .any(|block| block.contains("missing")),
        "{preflight:?}"
    );
    assert!(
        restore_backup(
            &fx.config,
            &fx.config.backup_dir(),
            &created.backup_id,
            &options
        )
        .is_err()
    );
    // Failed preflight leaves the original target bytes untouched.
    assert!(
        fx.config
            .vault_path
            .join("03-知识/missing-payload.md")
            .is_file()
    );
}

#[test]
fn active_scope_lease_blocks_restore_until_released_and_restore_clears_ghosts() {
    let fx = common::fixture();
    common::write_vault(&fx, "03-知识/lease-restore.md", "# Lease\n\nbefore\n");
    let service = common::service(&fx);
    service.reconcile().unwrap();
    let created = create_backup(&fx.config, None).unwrap();
    common::write_vault(&fx, "03-知识/after.md", "# After\n\nafter backup\n");
    service.reconcile().unwrap();
    let now = chrono::Utc::now().timestamp();
    let lease = service
        .state()
        .acquire_scope_lease(
            &service.scope_key(),
            "test-restore-holder",
            now,
            std::time::Duration::from_secs(60),
        )
        .unwrap();
    let options = RestoreOptions {
        replace_existing: true,
        allow_forget_revival: false,
    };
    let preflight = restore_preflight(
        &fx.config,
        &fx.config.backup_dir(),
        &created.backup_id,
        &options,
    )
    .unwrap();
    assert!(!preflight.ok);
    assert!(
        preflight
            .blockers
            .iter()
            .any(|block| block.contains("active MindSpace scope lease")),
        "{preflight:?}"
    );
    assert!(
        restore_backup(
            &fx.config,
            &fx.config.backup_dir(),
            &created.backup_id,
            &options
        )
        .is_err()
    );
    assert!(fx.config.vault_path.join("03-知识/after.md").is_file());
    service
        .state()
        .release_scope_lease(
            &service.scope_key(),
            "test-restore-holder",
            lease.generation,
        )
        .unwrap();
    let outcome = restore_backup(
        &fx.config,
        &fx.config.backup_dir(),
        &created.backup_id,
        &options,
    )
    .unwrap();
    assert!(outcome.state_db_ok);
    let restored = MindSpaceService::open_existing(&fx.config, Some(&fx.space.space_id)).unwrap();
    assert!(
        restored
            .state()
            .list_active_scope_leases(chrono::Utc::now().timestamp())
            .unwrap()
            .is_empty(),
        "restore must not leave captured or own scope leases active"
    );
}

#[test]
fn forget_revival_preflight_detects_forgotten_assets_sources_and_revisions() {
    use leveler_mindspace::asset::AssetImportMode;

    let fx = common::fixture();
    let service = common::service(&fx);
    let now = leveler_mindspace::model::now_utc_rfc3339();

    // External-reference asset: no Vault file exists, only state identity.
    let source_dir = tempfile::tempdir().unwrap();
    let external = source_dir.path().join("external-note.txt");
    std::fs::write(&external, "EXTERNAL_REVIVE_GUARD_TOKEN\n").unwrap();
    let imported_external = service
        .import_asset_file(&external, AssetImportMode::ExternalReference, &now)
        .unwrap();
    // Managed document with derived chunk sources.
    let doc = source_dir.path().join("managed-doc.txt");
    std::fs::write(&doc, "MANAGED_SOURCE_REVIVE_GUARD_TOKEN\n").unwrap();
    let imported_managed = service
        .import_asset_file(&doc, AssetImportMode::Managed, &now)
        .unwrap();
    // Node with two revisions; the older non-current revision is forgettable.
    let note_path = common::write_vault(&fx, "03-知识/history.md", "# History\n\nrevision one\n");
    service.reconcile().unwrap();
    let node = service.get_node("03-知识/history.md").unwrap();
    std::fs::write(
        &note_path,
        std::fs::read_to_string(&note_path)
            .unwrap()
            .replace("revision one", "revision two"),
    )
    .unwrap();
    service.reconcile().unwrap();
    let revisions = service
        .state()
        .list_revisions_for_node(&fx.space.space_id, &node.node_id)
        .unwrap();
    assert_eq!(revisions.len(), 2, "{revisions:?}");
    let forgotten_revision = revisions[0].clone();

    let created = create_backup(&fx.config, None).unwrap();

    service
        .forget_asset(
            &imported_external.asset.asset_id,
            &imported_external.asset.content_hash,
            ForgetReason::Privacy,
            false,
            &now,
        )
        .unwrap();
    let chunks = service
        .state()
        .list_asset_chunks(&fx.space.space_id, &imported_managed.asset.asset_id)
        .unwrap();
    assert!(!chunks.is_empty(), "managed doc must have extracted chunks");
    let source_id = chunks[0].source_id.clone();
    let source = service
        .state()
        .get_source(&fx.space.space_id, &source_id)
        .unwrap()
        .expect("chunk source");
    let source_hash = source.content_hash.clone().unwrap();
    service
        .forget(
            ForgetTarget::Source { source_id },
            &source_hash,
            ForgetReason::Privacy,
            true,
        )
        .unwrap();
    service
        .forget(
            ForgetTarget::Revision {
                revision_id: forgotten_revision.revision_id.clone(),
            },
            &forgotten_revision.content_hash,
            ForgetReason::Privacy,
            true,
        )
        .unwrap();

    let options = RestoreOptions {
        replace_existing: true,
        allow_forget_revival: false,
    };
    let preflight = restore_preflight(
        &fx.config,
        &fx.config.backup_dir(),
        &created.backup_id,
        &options,
    )
    .unwrap();
    assert!(!preflight.ok, "{preflight:?}");
    let kinds: Vec<&str> = preflight
        .forget_revival_risks
        .iter()
        .map(|risk| risk.target_kind.as_str())
        .collect();
    assert!(
        kinds.contains(&"asset"),
        "forgotten external asset must be detected: {preflight:?}"
    );
    assert!(
        kinds.contains(&"source"),
        "forgotten chunk source must be detected: {preflight:?}"
    );
    assert!(
        kinds.contains(&"revision"),
        "forgotten revision must be detected: {preflight:?}"
    );
    assert!(
        restore_backup(
            &fx.config,
            &fx.config.backup_dir(),
            &created.backup_id,
            &options
        )
        .is_err()
    );
}

#[cfg(unix)]
#[test]
fn backup_payload_is_owner_only() {
    use std::os::unix::fs::PermissionsExt as _;

    let fx = common::fixture();
    common::write_vault(&fx, "03-知识/private.md", "# Private\n\nPRIVATE_BODY\n");
    let service = common::service(&fx);
    service.reconcile().unwrap();
    let created = create_backup(&fx.config, None).unwrap();
    let backup_dir = std::path::Path::new(&created.backup_path);
    let mode = |path: &std::path::Path| {
        std::fs::symlink_metadata(path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(mode(backup_dir), 0o700, "backup directory must be private");
    assert_eq!(mode(&backup_dir.join("payload")), 0o700);
    assert_eq!(
        mode(&backup_dir.join("payload/vault/03-知识/private.md")),
        0o600
    );
    assert_eq!(mode(&backup_dir.join("manifest.json")), 0o600);
    assert_eq!(mode(&backup_dir.join("payload/state/state.sqlite")), 0o600);
}

#[test]
fn commit_and_forget_are_busy_while_backup_holds_scope_lease() {
    use leveler_mindspace::model::{
        BaseTarget, Change, DecisionAction, EvidenceLevel, ProposalKind, ProposalOrigin,
        ProposalRisk, ProposalState, Source, SourceKind, SourceStatus, now_utc_rfc3339,
    };
    use leveler_mindspace::proposal::{
        CommitOutcome, ProposalDraft, create_proposal, decide_proposal,
    };

    let fx = common::fixture();
    common::write_vault(&fx, "03-知识/locked.md", "# Locked\n\noriginal body\n");
    let service = common::service(&fx);
    service.reconcile().unwrap();
    let node = service.get_node("03-知识/locked.md").unwrap();
    let source_id = leveler_mindspace::ids::new_id("src").unwrap();
    service
        .state()
        .insert_source(&Source {
            schema_version: 1,
            source_id: source_id.clone(),
            space_id: fx.space.space_id.clone(),
            kind: SourceKind::UserNote,
            locator: serde_json::json!({"note": "lease test evidence"}),
            content_hash: Some(blake3::hash(b"evidence").to_hex().to_string()),
            artifact_ref: None,
            captured_at: now_utc_rfc3339(),
            evidence_level: EvidenceLevel::Observed,
            verification_note: None,
            status: SourceStatus::Active,
        })
        .unwrap();
    let proposal = create_proposal(
        service.state(),
        &fx.space.space_id,
        ProposalDraft {
            kind: ProposalKind::UpdateNode,
            origin: ProposalOrigin {
                actor: "dream".to_owned(),
                operation_id: Some(leveler_mindspace::ids::new_id("op").unwrap()),
                session_id: Some("s1".to_owned()),
                model: Some("synthetic/model".to_owned()),
            },
            risk: ProposalRisk::RequiresApproval,
            base_targets: vec![BaseTarget {
                node_id: Some(node.node_id.clone()),
                path: Some(node.path.clone()),
                base_revision_id: Some(node.current_revision_id.clone()),
                base_content_hash: Some(node.content_hash.clone()),
            }],
            changes: vec![Change::PatchNode {
                node_id: node.node_id.clone(),
                base_revision: Some(node.current_revision_id.clone()),
                old_text: "original body".to_owned(),
                new_text: "proposed body".to_owned(),
            }],
            evidence_observation_ids: Vec::new(),
            source_ids: vec![source_id],
            supersedes: None,
        },
        &now_utc_rfc3339(),
        false,
    )
    .unwrap();
    assert_eq!(proposal.state, ProposalState::Pending);
    decide_proposal(
        service.state(),
        &fx.space.space_id,
        &proposal.proposal_id,
        &proposal.content_hash,
        DecisionAction::Approve,
        "usr_local",
        None,
        &now_utc_rfc3339(),
    )
    .unwrap();

    // Simulate a backup holding the Space commit lease.
    let now = chrono::Utc::now().timestamp();
    let lease = service
        .state()
        .acquire_scope_lease(
            &service.scope_key(),
            "backup-test-holder",
            now,
            std::time::Duration::from_secs(60),
        )
        .unwrap();
    let commit = service.commit_proposal(&proposal.proposal_id);
    assert!(
        commit.is_err(),
        "commit must be blocked during backup: {commit:?}"
    );
    assert!(
        commit.unwrap_err().to_string().contains("leased"),
        "blocked commit must report the active backup lease"
    );
    let forget = service.forget(
        ForgetTarget::Node {
            node_id: node.node_id.clone(),
        },
        &node.content_hash,
        ForgetReason::Privacy,
        true,
    );
    assert!(
        forget.is_err(),
        "forget must be blocked during backup: {forget:?}"
    );
    assert!(
        forget.unwrap_err().to_string().contains("leased"),
        "blocked forget must report the active backup lease"
    );
    // Neither mutation touched the Vault while the lease was held.
    assert!(
        std::fs::read_to_string(fx.config.vault_path.join("03-知识/locked.md"))
            .unwrap()
            .contains("original body")
    );
    service
        .state()
        .release_scope_lease(&service.scope_key(), "backup-test-holder", lease.generation)
        .unwrap();
    let applied = service.commit_proposal(&proposal.proposal_id).unwrap();
    assert!(
        matches!(applied, CommitOutcome::Applied { .. }),
        "{applied:?}"
    );
    assert!(
        std::fs::read_to_string(fx.config.vault_path.join("03-知识/locked.md"))
            .unwrap()
            .contains("proposed body")
    );
}

#[test]
fn backup_while_vault_is_edited_stays_verifiable_and_restorable() {
    let fx = common::fixture();
    for index in 0..24 {
        common::write_vault(
            &fx,
            &format!("03-知识/edit-{index:02}.md"),
            &format!("# Edit {index}\n\nexternal-edit-token-{index}\n"),
        );
    }
    let service = common::service(&fx);
    service.reconcile().unwrap();
    let hot = fx.config.vault_path.join("03-知识/edit-00.md");
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_writer = stop.clone();
    let hot_writer = hot.clone();
    let writer = std::thread::spawn(move || {
        let mut generation = 0u64;
        while !stop_writer.load(std::sync::atomic::Ordering::Relaxed) {
            generation += 1;
            let temporary = hot_writer.with_extension(format!("editing-{generation}"));
            std::fs::write(
                &temporary,
                format!("# Edit 0\n\nexternal-edit-token-0 generation-{generation}\n"),
            )
            .unwrap();
            std::fs::rename(&temporary, &hot_writer).unwrap();
        }
    });
    let created = create_backup(&fx.config, None).unwrap();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    writer.join().unwrap();
    let verified = verify_backup(&fx.config.backup_dir(), &created.backup_id).unwrap();
    assert!(verified.valid, "{verified:?}");

    let target_dir = tempfile::tempdir().unwrap();
    let target = MindSpaceConfig::for_paths(
        target_dir.path().join("restored-vault"),
        target_dir.path().join("restored-state"),
    );
    let outcome = restore_backup(
        &target,
        &fx.config.backup_dir(),
        &created.backup_id,
        &RestoreOptions::default(),
    )
    .unwrap();
    assert!(outcome.state_db_ok);
    // The restored bytes must match the manifest hash that verify checked,
    // even though the live Vault kept changing while the copy ran.
    let manifest_entry = created
        .manifest
        .files
        .iter()
        .find(|entry| entry.area == "vault" && entry.path == "03-知识/edit-00.md")
        .expect("backed-up edited note");
    let restored_bytes = std::fs::read(target.vault_path.join("03-知识/edit-00.md")).unwrap();
    assert_eq!(
        leveler_mindspace::exchange::hash_bytes(&restored_bytes),
        manifest_entry.content_hash
    );
    let restored = MindSpaceService::open_existing(&target, Some(&fx.space.space_id)).unwrap();
    let report = restored.reconcile().unwrap();
    assert!(report.index_synced, "{report:?}");
    assert!(report.adopted + report.external_edits >= 1, "{report:?}");
}
