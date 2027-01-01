//! Extra portability cases beyond markdown_recovery, vault_consistency and
//! search_and_index. No state database or ACL is copied between the two homes.
mod common;

use leveler_mindspace::{
    MindSpaceConfig, MindSpaceService, SpaceKind,
    memory::{
        MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note,
        recall_memory, update_memory_fact,
    },
    now_utc_rfc3339, recover_markdown_only,
};
use std::fs;

#[test]
fn tables_lists_and_wikilinks_survive_markdown_only_adoption_and_edits() {
    let source = common::fixture();
    let s = common::service(&source);
    let actor = MemoryActor::user();
    let now = now_utc_rfc3339();
    let body = "- oldmarker\n- [[Manual]]\n\n| item | value |\n| --- | --- |\n| one | α |";
    let note = create_memory_note(
        &s,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Decisions,
            "Guide",
            body,
        ),
        &actor,
        &now,
        false,
    )
    .unwrap();
    common::write_vault(
        &source,
        "03-Knowledge/Manual.md",
        "# Manual\n\nReference.\n",
    );
    s.reconcile().unwrap();
    let fresh = tempfile::tempdir().unwrap();
    let cfg = MindSpaceConfig::for_paths(fresh.path().join("vault"), fresh.path().join("state"));
    for name in [&*note.path, "03-Knowledge/Manual.md"] {
        let dst = cfg.vault_path.join(name);
        fs::create_dir_all(dst.parent().unwrap()).unwrap();
        fs::copy(source.config.vault_path.join(name), dst).unwrap();
    }
    assert!(!cfg.state_path.exists());
    let report = recover_markdown_only(&cfg, "Destination", SpaceKind::Personal).unwrap();
    assert!(report.reused_space_id && !report.governance_state_restored);
    let recovered = MindSpaceService::open_existing(&cfg, Some(&report.space_id)).unwrap();
    recovered.rebuild_index().unwrap();
    let id = note.node_id.unwrap();
    let rel = recovered.get_node(&id).unwrap().path;
    assert_eq!(rel, note.path);
    let file = cfg.vault_path.join(&rel);
    assert_eq!(
        fs::read(&file).unwrap(),
        fs::read(source.config.vault_path.join(&rel)).unwrap()
    );
    let recall =
        |q: &str| recall_memory(&recovered, q, &[MemoryScope::Global], 5, 1024, 4096).unwrap();
    assert_eq!(recall("oldmarker").items.len(), 1);
    let historical = recovered.get_node(&id).unwrap().source_ids;
    assert!(!historical.is_empty());
    for kind in ["agent", "bot:other", "capture", "dream"] {
        let actor = MemoryActor::new(kind, "usr_local");
        assert!(
            update_memory_fact(&recovered, &id, "oldmarker", "notallowed", &actor, &now).is_err()
        );
    }
    assert_eq!(
        recovered.state().count_sources(&report.space_id).unwrap(),
        0
    );
    assert!(
        update_memory_fact(&recovered, &id, "oldmarker", "newmarker", &actor, &now)
            .unwrap()
            .applied()
    );
    let content = fs::read_to_string(file).unwrap();
    assert!(
        content.contains("| one | α |")
            && content.contains("[[Manual]]")
            && content.contains("newmarker")
    );
    for source in historical {
        assert!(content.contains(&source));
        assert!(
            recovered
                .state()
                .get_source(&report.space_id, &source)
                .unwrap()
                .is_none()
        );
    }
    assert_eq!(
        recovered.state().count_sources(&report.space_id).unwrap(),
        1
    );
    assert!(recall("oldmarker").items.is_empty());
    assert_eq!(recall("newmarker").items.len(), 1);
    let index = rusqlite::Connection::open_with_flags(
        cfg.index_db_path(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let count: usize = index
        .query_row(
            "SELECT COUNT(*) FROM wikilinks WHERE space_id=?1 AND from_node_id=?2 AND resolved=1",
            rusqlite::params![report.space_id, id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn oversized_or_invalid_files_are_never_partially_adopted() {
    let fx = common::fixture();
    let bytes = vec![b'a'; fx.config.max_markdown_bytes as usize + 1];
    let big = common::write_vault_bytes(&fx, "Large.md", &bytes);
    let bad = common::write_vault_bytes(&fx, "Invalid.md", &[0xff, 0xfe]);
    let s = common::service(&fx);
    let report = s.reconcile().unwrap();
    assert_eq!(report.adopted, 0);
    assert!(s.list_nodes(false).unwrap().is_empty());
    assert_eq!(fs::read(big).unwrap(), bytes);
    assert_eq!(fs::read(bad).unwrap(), [0xff, 0xfe]);
}

#[cfg(unix)]
#[test]
fn permission_loss_and_recovery_preserve_user_bytes() {
    use std::os::unix::fs::PermissionsExt;
    let fx = common::fixture();
    let file = common::write_vault(&fx, "Access.md", "# Access\n\nIndependent user text.\n");
    let s = common::service(&fx);
    s.reconcile().unwrap();
    let bytes = fs::read(&file).unwrap();
    let mode = file.metadata().unwrap().permissions();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
    let denied = fs::read(&file).is_err();
    let result = s.reconcile();
    fs::set_permissions(&file, mode).unwrap();
    assert!(denied, "test requires a non-privileged user");
    assert_eq!(fs::read(&file).unwrap(), bytes);
    if let Ok(report) = result {
        assert_eq!(report.deleted, 0, "{report:?}");
    }
    s.reconcile().unwrap();
    assert_eq!(s.list_nodes(false).unwrap().len(), 1);
    assert_eq!(fs::read(file).unwrap(), bytes);
}

#[test]
fn watcher_refreshes_only_the_named_file_even_for_unchanged_mtime() {
    let fx = common::fixture();
    let service = common::service(&fx);
    let a = common::write_vault(&fx, "One.md", "# One\n\noldone\n");
    let b = common::write_vault(&fx, "Two.md", "# Two\n\noldtwo\n");
    service.reconcile().unwrap();
    let old_b = service.get_node("Two.md").unwrap();
    let mtime = a.metadata().unwrap().modified().unwrap();
    for (path, before, after) in [(&a, "oldone", "newone"), (&b, "oldtwo", "newtwo")] {
        fs::write(
            path,
            fs::read_to_string(path).unwrap().replace(before, after),
        )
        .unwrap();
    }
    fs::File::options()
        .write(true)
        .open(&a)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    assert_eq!(a.metadata().unwrap().modified().unwrap(), mtime);
    let report = service
        .try_reconcile_changed_path("One.md")
        .unwrap()
        .unwrap();
    assert_eq!((report.scanned_files, report.external_edits), (1, 1));
    assert!(report.index_synced);
    assert_eq!(
        service.get_node("Two.md").unwrap().current_revision_id,
        old_b.current_revision_id
    );
    assert_eq!(
        service
            .search("newone", &Default::default())
            .unwrap()
            .results
            .len(),
        1
    );
    assert!(
        service
            .search("oldone", &Default::default())
            .unwrap()
            .results
            .is_empty()
    );
}

#[test]
fn watcher_requires_a_complete_scan_for_a_rename_or_lost_index() {
    let fx = common::fixture();
    let service = common::service(&fx);
    let old = common::write_vault(&fx, "One.md", "# One\n\nfirst\n");
    service.reconcile().unwrap();
    let id = service.get_node("One.md").unwrap().node_id;
    let new = old.with_file_name("Two.md");
    fs::rename(old, &new).unwrap();
    for path in ["One.md", "Two.md"] {
        assert!(service.try_reconcile_changed_path(path).unwrap().is_none());
    }
    assert_eq!(service.reconcile().unwrap().renames, 1);
    assert_eq!(service.get_node("Two.md").unwrap().node_id, id);
    fs::remove_file(fx.config.index_db_path()).unwrap();
    fs::write(
        &new,
        fs::read_to_string(&new).unwrap().replace("first", "second"),
    )
    .unwrap();
    assert!(
        service
            .try_reconcile_changed_path("Two.md")
            .unwrap()
            .is_none()
    );
    assert!(service.reconcile().unwrap().index_synced);
    assert_eq!(
        service
            .search("second", &Default::default())
            .unwrap()
            .results
            .len(),
        1
    );
}

#[test]
fn watcher_rechecks_latest_bytes_after_a_competing_host_releases_its_lease() {
    use std::time::Duration;
    let fx = common::fixture();
    let owner = common::service(&fx);
    let path = common::write_vault(&fx, "One.md", "# One\n\nfirst\n");
    owner.reconcile().unwrap();
    let contender = common::service(&fx);
    let key = leveler_mindspace::proposal::scope_key(&fx.space.space_id);
    let lease = owner
        .state()
        .acquire_scope_lease(
            &key,
            &format!("{}-fixture", std::process::id()),
            chrono::Utc::now().timestamp(),
            Duration::from_secs(60),
        )
        .unwrap();
    let original = fs::read_to_string(&path).unwrap();
    fs::write(&path, original.replace("first", "intermediate")).unwrap();
    assert!(matches!(
        contender.try_reconcile_changed_path("One.md"),
        Err(leveler_mindspace::MindSpaceError::Busy(_))
    ));
    fs::write(&path, original.replace("first", "finalcontent")).unwrap();
    owner
        .state()
        .release_scope_lease(&key, &lease.owner, lease.generation)
        .unwrap();
    assert_eq!(
        contender
            .try_reconcile_changed_path("One.md")
            .unwrap()
            .unwrap()
            .external_edits,
        1
    );
    assert_eq!(
        contender
            .try_reconcile_changed_path("One.md")
            .unwrap()
            .unwrap()
            .unchanged,
        1
    );
    assert_eq!(
        owner
            .search("finalcontent", &Default::default())
            .unwrap()
            .results
            .len(),
        1
    );
    assert!(
        owner
            .search("intermediate", &Default::default())
            .unwrap()
            .results
            .is_empty()
    );
    let id = owner.get_node("One.md").unwrap().node_id;
    assert_eq!(
        owner
            .state()
            .list_revisions_for_node(&fx.space.space_id, &id)
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn watcher_filters_unchanged_draft_but_checks_external_edits() {
    use leveler_mindspace::model::{NodeStatus, NodeTrust};
    let fx = common::fixture();
    let service = common::service(&fx);
    let mut draft = MemoryNoteDraft::new(
        MemoryScope::Global,
        MemoryCategory::Profile,
        "Candidate",
        "First version",
    );
    draft.status = NodeStatus::Draft;
    draft.trust = NodeTrust::Claimed;
    let outcome = create_memory_note(
        &service,
        draft,
        &MemoryActor::user(),
        &now_utc_rfc3339(),
        false,
    )
    .unwrap();
    let node = service.get_node(&outcome.node_id.unwrap()).unwrap();
    assert_eq!(node.status, NodeStatus::Draft);
    service.rebuild_index().unwrap();
    let report = service
        .try_reconcile_changed_path(&node.path)
        .unwrap()
        .expect("a committed, indexed draft should not trigger a full reconcile");
    assert_eq!((report.scanned_files, report.unchanged), (1, 1));
    let path = fx.config.vault_path.join(&node.path);
    let before = fs::read_to_string(&path).unwrap();
    fs::write(path, format!("{before}\nEdited outside the app.\n")).unwrap();
    assert!(
        service
            .try_reconcile_changed_path(&node.path)
            .unwrap()
            .is_none()
    );
    let after = service.get_node(&node.node_id).unwrap();
    assert_eq!(after.current_revision_id, node.current_revision_id);
    assert_eq!(after.status, NodeStatus::Draft);
}

#[test]
fn watcher_filters_indexed_history_but_requires_full_checks_for_external_edits() {
    use leveler_mindspace::{NodeStatus, SearchOptions, memory::transition_memory_note};
    let mut full_scans = Vec::new();
    for status in [
        NodeStatus::Archived,
        NodeStatus::Superseded,
        NodeStatus::Expired,
        NodeStatus::Rejected,
    ] {
        let fx = common::fixture();
        let service = common::service(&fx);
        let user = MemoryActor::user();
        let now = now_utc_rfc3339();
        let note = create_memory_note(
            &service,
            MemoryNoteDraft::new(
                MemoryScope::Global,
                MemoryCategory::Profile,
                "History",
                "Keep the rhododendron marker.",
            ),
            &user,
            &now,
            false,
        )
        .unwrap();
        // Establish a healthy index before the transition, never repair it afterward.
        service.rebuild_index().unwrap();
        let id = note.node_id.unwrap();
        let old = service.get_node(&id).unwrap();
        let change = transition_memory_note(
            &service,
            &id,
            Some(&old.current_revision_id),
            status,
            &user,
            &now,
        )
        .unwrap();
        assert_eq!(change.status, "applied", "{status:?}");
        let node = service.get_node(&id).unwrap();
        assert_eq!(node.status, status);
        assert_eq!(node.path, old.path);
        assert_ne!(node.content_hash, old.content_hash);
        let (bytes, hash) = service.vault().read_node_file(&node.path).unwrap();
        assert_eq!(hash, node.content_hash);
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("rhododendron"));
        let doc = leveler_mindspace::markdown::parse_document(&text).unwrap();
        assert_eq!(doc.parse_mkp().unwrap().status, status);
        let page = service
            .search(
                "rhododendron",
                &SearchOptions {
                    include_archived: true,
                    statuses: Some(vec![status]),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(page.results.len(), 1, "{status:?}");
        let hit = &page.results[0];
        assert_eq!(hit.node_id, id);
        assert_eq!(hit.path, node.path);
        assert_eq!(hit.content_hash, hash);
        let recall = recall_memory(
            &service,
            "rhododendron",
            &[MemoryScope::Global],
            5,
            512,
            4096,
        )
        .unwrap();
        assert!(recall.items.is_empty(), "{status:?}");
        match service.try_reconcile_changed_path(&node.path).unwrap() {
            Some(report) => assert_eq!((report.scanned_files, report.unchanged), (1, 1)),
            None => full_scans.push(status),
        }
        let path = fx.config.vault_path.join(&node.path);
        let edited = format!("{text}\nEdited outside the app.\n");
        fs::write(&path, &edited).unwrap();
        assert!(
            service
                .try_reconcile_changed_path(&node.path)
                .unwrap()
                .is_none()
        );
        assert_eq!(fs::read_to_string(path).unwrap(), edited);
        let after = service.get_node(&id).unwrap();
        assert_eq!(after.status, status);
        assert_eq!(after.current_revision_id, node.current_revision_id);
    }
    assert!(
        full_scans.is_empty(),
        "unnecessary full scans: {full_scans:?}"
    );
}
