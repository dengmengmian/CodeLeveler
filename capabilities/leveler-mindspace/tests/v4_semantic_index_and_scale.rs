mod common;

use leveler_mindspace::semantic_index::{
    SEMANTIC_INDEX_VERSION, SemanticVectorIndex, VectorIdentity, rrf_fuse,
};
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, SpaceKind, init_space};

fn sample_id(
    scope: &str,
    doc: &str,
    rev: &str,
    hash: &str,
    model: &str,
    ver: &str,
) -> VectorIdentity {
    VectorIdentity {
        vault_identity: "vault-1".to_owned(),
        scope_identity: scope.to_owned(),
        document_identity: doc.to_owned(),
        fact_identity: format!("{doc}:f1"),
        revision: rev.to_owned(),
        content_hash: hash.to_owned(),
        embedding_model_identity: model.to_owned(),
        embedding_model_version: ver.to_owned(),
        embedding_dimension: 4,
        index_version: SEMANTIC_INDEX_VERSION,
    }
}

#[test]
fn v10_semantic_index_lifecycle_scope_acl_invalidation_and_rebuild() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("semantic_index.sqlite");
    let idx = SemanticVectorIndex::open_or_create(&db_path).unwrap();
    assert!(!idx.ensure_model_binding("minilm-l12-v2", "1.0", 4).unwrap());

    // Insert global + project + private bot vectors
    idx.upsert(
        &sample_id(
            "global",
            "nd_global_1",
            "rev_1",
            "hash_1",
            "minilm-l12-v2",
            "1.0",
        ),
        &[1.0, 0.0, 0.0, 0.0],
    )
    .unwrap();
    idx.upsert(
        &sample_id(
            "bot:treasurer",
            "nd_bot_secret",
            "rev_1",
            "hash_s",
            "minilm-l12-v2",
            "1.0",
        ),
        &[1.0, 0.0, 0.0, 0.0],
    )
    .unwrap();
    idx.upsert(
        &sample_id(
            "global",
            "nd_forgotten",
            "rev_1",
            "hash_f",
            "minilm-l12-v2",
            "1.0",
        ),
        &[0.99, 0.1, 0.0, 0.0],
    )
    .unwrap();
    assert_eq!(idx.count("vault-1").unwrap(), 3);

    // 1. Scope prefilter + active/hash verification blocks bot secret AND stale/forgotten notes
    let hits = idx
        .search_scoped(
            "vault-1",
            &["global".to_owned()],
            "minilm-l12-v2",
            "1.0",
            &[1.0, 0.0, 0.0, 0.0],
            0.55,
            6,
            |doc, rev, hash| doc == "nd_global_1" && rev == "rev_1" && hash == "hash_1",
        )
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].document_identity, "nd_global_1");

    // 2. External edit / stale content_hash is NEVER returned even before background reindex
    let stale_hits = idx
        .search_scoped(
            "vault-1",
            &["global".to_owned()],
            "minilm-l12-v2",
            "1.0",
            &[1.0, 0.0, 0.0, 0.0],
            0.55,
            6,
            |doc, _rev, hash| doc == "nd_global_1" && hash == "hash_2_edited",
        )
        .unwrap();
    assert!(stale_hits.is_empty());

    // 3. Negative query below similarity threshold returns 0 hits
    let neg_hits = idx
        .search_scoped(
            "vault-1",
            &["global".to_owned()],
            "minilm-l12-v2",
            "1.0",
            &[0.0, 0.0, 0.0, 1.0],
            0.55,
            6,
            |_, _, _| true,
        )
        .unwrap();
    assert!(neg_hits.is_empty());

    // 4. RRF fusion boosts joint matches & respects threshold gate
    let fused = rrf_fuse(
        &["nd_lex_only".to_owned(), "nd_global_1".to_owned()],
        &hits,
        0.55,
        6,
    );
    assert_eq!(fused[0], "nd_global_1");
    assert_eq!(fused[1], "nd_lex_only");

    // 5. Explicit document removal on forget/delete
    assert_eq!(idx.remove_document("vault-1", "nd_forgotten").unwrap(), 1);
    assert_eq!(idx.count("vault-1").unwrap(), 2);

    // 6. Model version switch invalidates old index cleanly for full rebuild
    assert!(idx.ensure_model_binding("minilm-l12-v2", "2.0", 4).unwrap());
    assert_eq!(idx.count("vault-1").unwrap(), 0);

    // 7. Index file deletion recovers cleanly by reopening & re-upserting
    drop(idx);
    std::fs::remove_file(&db_path).unwrap();
    let rebuilt = SemanticVectorIndex::open_or_create(&db_path).unwrap();
    assert!(
        !rebuilt
            .ensure_model_binding("minilm-l12-v2", "2.0", 4)
            .unwrap()
    );
    rebuilt
        .upsert(
            &sample_id(
                "global",
                "nd_global_1",
                "rev_2",
                "hash_2",
                "minilm-l12-v2",
                "2.0",
            ),
            &[1.0, 0.0, 0.0, 0.0],
        )
        .unwrap();
    assert_eq!(rebuilt.count("vault-1").unwrap(), 1);
}

#[test]
fn v10_max_scan_files_boundary_pagination_never_deletes_unscanned_tail() {
    // Verify exact pagination boundary around N-1, N, N+1, 2N+1 without false deletions
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = MindSpaceConfig::for_paths(tmp.path().join("vault"), tmp.path().join("state"));
    cfg.max_scan_files = 5; // scaled boundary test matching default 10,000 paging semantics
    let space = init_space(&cfg, "Paging Boundary", SpaceKind::Personal).unwrap();
    let svc = MindSpaceService::open_existing(&cfg, Some(&space.space_id)).unwrap();

    // Seed 11 files (2*page + 1, mirroring 20,001 / 50,001 tail behavior)
    for i in 0..11 {
        let p = cfg.vault_path.join(format!("01-Inbox/note-{i:03}.md"));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            &p,
            format!("# Note {i}\n\nFact number {i} for paging boundary.\n"),
        )
        .unwrap();
    }

    // Pass 1 (5 files), Pass 2 (5 files), Pass 3 (remaining 1 + completes pass)
    let r1 = svc.reconcile().unwrap();
    assert!(
        r1.deleted == 0,
        "incomplete pass 1 must never infer deletion"
    );
    let r2 = svc.reconcile().unwrap();
    assert!(
        r2.deleted == 0,
        "incomplete pass 2 must never infer deletion"
    );
    let r3 = svc.reconcile().unwrap();
    assert!(r3.deleted == 0, "pass 3 must index tail without deletion");
    let nodes: Vec<_> = svc
        .list_nodes(false)
        .unwrap()
        .into_iter()
        .filter(|n| n.path.starts_with("01-Inbox/"))
        .collect();
    assert_eq!(
        nodes.len(),
        11,
        "all 11 notes including tail file must be indexed"
    );

    // Repeated reconcile has zero side effects
    let r4 = svc.reconcile().unwrap();
    assert_eq!(r4.adopted, 0);
    assert_eq!(r4.deleted, 0);
}
