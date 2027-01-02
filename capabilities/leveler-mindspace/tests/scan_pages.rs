//! R09: a bounded per-reconcile scan page never caps the supported Vault.
//! Repeated reconciles resume from a persisted cursor until every Markdown
//! file is adopted/indexed, and a deferred page is never mistaken for deleted.

mod common;

use leveler_mindspace::SearchOptions;

fn note(title: &str, body: &str) -> String {
    format!(
        "---\nmkp_version: 1\nmkp_type: memory\nmkp_title: {title}\nmkp_status: active\nmkp_trust: user_authored\n---\n# {title}\n\n{body}\n"
    )
}

fn path(i: usize) -> String {
    format!("06-Memory/Preferences/page-{i:02}.md")
}

#[test]
fn default_page_budget_resumes_until_every_file_is_indexed() {
    let mut fx = common::fixture();
    fx.config.max_scan_files = 3;
    fx.config.max_scan_entries = 1_000;
    for i in 0..8 {
        common::write_vault(
            &fx,
            &path(i),
            &note(
                &format!("Page note {i}"),
                &format!("durable fact marker{i}."),
            ),
        );
    }
    let service = common::service(&fx);

    // Reconcile #1 reads the first page only and persists its cursor.
    let first = service.reconcile().unwrap();
    assert_eq!(first.scanned_files, 3, "{first:?}");
    assert!(first.truncated);
    assert!(!first.scan_complete);
    assert_eq!(first.remaining_unscanned, 5);
    assert_eq!(first.scan_cursor.as_deref(), Some(path(2).as_str()));
    assert_eq!(first.deleted, 0);
    assert_eq!(
        service.state().count_nodes(&fx.space.space_id).unwrap(),
        3,
        "{first:?}"
    );

    // Reconcile #2 continues after the cursor instead of restarting.
    let second = service.reconcile().unwrap();
    assert_eq!(second.scanned_files, 3, "{second:?}");
    assert_eq!(second.remaining_unscanned, 2);
    assert_eq!(second.scan_cursor.as_deref(), Some(path(5).as_str()));
    assert_eq!(second.deleted, 0);
    assert_eq!(service.state().count_nodes(&fx.space.space_id).unwrap(), 6);

    // Reconcile #3 finishes the pass and clears the cursor.
    let third = service.reconcile().unwrap();
    assert_eq!(third.scanned_files, 2, "{third:?}");
    assert!(!third.truncated);
    assert!(third.scan_complete);
    assert_eq!(third.remaining_unscanned, 0);
    assert!(third.scan_cursor.is_none());
    assert_eq!(third.deleted, 0);
    assert_eq!(service.state().count_nodes(&fx.space.space_id).unwrap(), 8);

    // Every file, including the tail deferred by the first two pages, is
    // searchable and no node is marked deleted.
    for i in 0..8 {
        let hits = service
            .search(
                &format!("marker{i}"),
                &SearchOptions {
                    limit: 5,
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(
            hits.results.iter().any(|hit| hit.path == path(i)),
            "tail file {i} missing from index: {hits:?}"
        );
    }
}

#[test]
fn a_deferred_page_is_not_deleted_when_a_new_pass_starts() {
    let mut fx = common::fixture();
    fx.config.max_scan_files = 3;
    fx.config.max_scan_entries = 1_000;
    for i in 0..8 {
        common::write_vault(
            &fx,
            &path(i),
            &note(
                &format!("Page note {i}"),
                &format!("durable fact marker{i}."),
            ),
        );
    }
    let service = common::service(&fx);
    for _ in 0..8 {
        let report = service.reconcile().unwrap();
        if report.scan_complete {
            break;
        }
    }
    assert_eq!(service.state().count_nodes(&fx.space.space_id).unwrap(), 8);

    // A fresh pass starts at the beginning; the files on later pages still
    // exist in the complete listing and must not be marked externally deleted.
    let restart = service.reconcile().unwrap();
    assert_eq!(restart.scanned_files, 3, "{restart:?}");
    assert_eq!(restart.deleted, 0, "deferred files were falsely deleted");
    assert_eq!(restart.remaining_unscanned, 5);
    assert!(
        !service
            .state()
            .list_nodes(&fx.space.space_id, true)
            .unwrap()
            .iter()
            .any(|node| node.status.as_str() == "deleted")
    );
}

#[test]
fn external_deletion_is_detected_once_the_listing_is_complete() {
    let mut fx = common::fixture();
    fx.config.max_scan_files = 3;
    fx.config.max_scan_entries = 1_000;
    for i in 0..5 {
        common::write_vault(
            &fx,
            &path(i),
            &note(
                &format!("Page note {i}"),
                &format!("durable fact marker{i}."),
            ),
        );
    }
    let service = common::service(&fx);
    while !service.reconcile().unwrap().scan_complete {}

    std::fs::remove_file(fx.config.vault_path.join(path(4))).unwrap();
    // The deletion may be inferred on the first page because the directory
    // listing (which proves absence) is complete.
    let report = service.reconcile().unwrap();
    assert!(report.deleted >= 1, "{report:?}");
    let nodes = service
        .state()
        .list_nodes(&fx.space.space_id, true)
        .unwrap();
    let deleted: Vec<_> = nodes
        .iter()
        .filter(|node| node.status.as_str() == "deleted")
        .map(|node| node.path.as_str())
        .collect();
    assert_eq!(deleted, vec![path(4).as_str()]);
}

#[test]
fn an_incomplete_listing_never_infers_deletion() {
    let mut fx = common::fixture();
    fx.config.max_scan_files = 100;
    fx.config.max_scan_entries = 2;
    for i in 0..4 {
        common::write_vault(
            &fx,
            &path(i),
            &note(
                &format!("Page note {i}"),
                &format!("durable fact marker{i}."),
            ),
        );
    }
    let service = common::service(&fx);
    let report = service.reconcile().unwrap();
    assert!(!report.scan_complete, "{report:?}");
    assert_eq!(report.deleted, 0, "entry-truncated listing must not delete");
}
