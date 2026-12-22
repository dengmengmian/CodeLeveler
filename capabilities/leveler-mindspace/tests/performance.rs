mod common;

use std::time::Instant;

use leveler_mindspace::SearchOptions;

#[test]
fn thousand_nodes_reconcile_search_and_rebuild_are_bounded() {
    let fx = common::fixture();
    for index in 0..1000 {
        let dir = format!("03-知识/set-{:02}", index % 10);
        common::write_vault(
            &fx,
            &format!("{dir}/note-{index:04}.md"),
            &format!("# 节点 {index}\n\n唯一检索词 token{index:04} 与共享内容。\n"),
        );
    }
    let service = common::service(&fx);
    let started = Instant::now();
    let report = service.reconcile().unwrap();
    let reconcile_elapsed = started.elapsed();
    assert_eq!(report.adopted, 1000, "{report:?}");
    assert_eq!(service.list_nodes(false).unwrap().len(), 1000);
    eprintln!("1000 nodes reconcile: {reconcile_elapsed:?}");
    assert!(
        reconcile_elapsed.as_secs() < 120,
        "reconcile exceeded bound: {reconcile_elapsed:?}"
    );

    let started = Instant::now();
    let response = service
        .search("token0999", &SearchOptions::default())
        .unwrap();
    let search_elapsed = started.elapsed();
    assert_eq!(response.results.len(), 1, "{response:?}");
    assert_eq!(response.results[0].path, "03-知识/set-09/note-0999.md");
    eprintln!("1000 nodes search: {search_elapsed:?}");
    assert!(search_elapsed.as_secs() < 5);

    // Pagination and limits are explicit.
    let limited = service
        .search(
            "共享内容",
            &SearchOptions {
                limit: 5,
                ..SearchOptions::default()
            },
        )
        .unwrap();
    assert_eq!(limited.results.len(), 5);
    assert!(limited.truncated);

    let started = Instant::now();
    let rebuilt = service.rebuild_index().unwrap();
    let rebuild_elapsed = started.elapsed();
    assert_eq!(rebuilt.indexed_nodes, 1000, "{rebuilt:?}");
    eprintln!("1000 nodes index rebuild: {rebuild_elapsed:?}");
    assert!(rebuild_elapsed.as_secs() < 60);

    // A second unchanged reconcile avoids rewriting revisions/blobs.
    let started = Instant::now();
    let second = service.reconcile().unwrap();
    let second_elapsed = started.elapsed();
    assert_eq!(second.adopted, 0, "{second:?}");
    assert_eq!(second.external_edits, 0, "{second:?}");
    assert_eq!(second.unchanged, 1000, "{second:?}");
    eprintln!("1000 nodes unchanged reconcile: {second_elapsed:?}");
    assert!(second_elapsed.as_secs() < 30);
}
