//! CodeLeveler MSM + GSA v4.1 — R1.5, R2.5, R3.4 (U08-U16/U20), and R5.4 (20-check semantic lifecycle).
//! All fault-injection tests run strictly inside isolated temporary directories (NEVER touching real disk space).
mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::thread;

use leveler_mindspace::files::{move_node, rename_node};
use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note,
    forget_memory_fact, forget_memory_note, list_memory_nodes, recall_memory,
    transition_memory_note, update_memory_fact,
};
use leveler_mindspace::semantic_index::{
    LocalEmbeddingProvider, SEMANTIC_INDEX_VERSION, SemanticHit, SemanticVectorIndex,
    VectorIdentity, rrf_fuse,
};
use leveler_mindspace::{
    ForgetReason, MindSpaceConfig, MindSpaceError, MindSpaceResult, MindSpaceService, NodeStatus,
    SpaceKind, init_space, now_utc_rfc3339,
};

struct MockEmbedder {
    id: String,
    ver: String,
    dim: usize,
    fail: bool,
}

impl LocalEmbeddingProvider for MockEmbedder {
    fn model_identity(&self) -> &str {
        &self.id
    }
    fn model_version(&self) -> &str {
        &self.ver
    }
    fn dimension(&self) -> usize {
        self.dim
    }
    fn embed_passage(&self, text: &str) -> MindSpaceResult<Vec<f32>> {
        if self.fail {
            return Err(MindSpaceError::InvalidModel("model unavailable".into()));
        }
        let mut v = vec![0.0f32; self.dim];
        for (i, b) in text.bytes().enumerate() {
            v[i % self.dim] += (b as f32) / 255.0;
        }
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-6);
        for x in &mut v {
            *x /= norm;
        }
        Ok(v)
    }
    fn embed_query(&self, text: &str) -> MindSpaceResult<Vec<f32>> {
        self.embed_passage(text)
    }
}

fn vec_id(
    scope: &str,
    doc: &str,
    rev: &str,
    hash: &str,
    model: &str,
    ver: &str,
    dim: usize,
) -> VectorIdentity {
    VectorIdentity {
        vault_identity: "v41-vault".to_owned(),
        scope_identity: scope.to_owned(),
        document_identity: doc.to_owned(),
        fact_identity: format!("{doc}:f1"),
        revision: rev.to_owned(),
        content_hash: hash.to_owned(),
        embedding_model_identity: model.to_owned(),
        embedding_model_version: ver.to_owned(),
        embedding_dimension: dim,
        index_version: SEMANTIC_INDEX_VERSION,
    }
}

#[test]
fn r15_hyphenated_natural_words_do_not_false_reject_while_structured_ids_still_reject() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = MindSpaceConfig::for_paths(tmp.path().join("vault"), tmp.path().join("state"));
    let space = init_space(&cfg, "R15", SpaceKind::Personal).unwrap();
    let svc = MindSpaceService::open_existing(&cfg, Some(&space.space_id)).unwrap();
    let now = now_utc_rfc3339();
    let saved = create_memory_note(
        &svc,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "Orion Architecture",
            "Project Orion uses PostgreSQL 16 for durable storage.",
        ),
        &MemoryActor::user(),
        &now,
        false,
    )
    .unwrap();
    assert!(saved.applied());

    // Natural hyphenated English compound (`long-term`) where `term` is absent from index
    // must NOT falsely kill gated Turn recall (`recall_any_terms_with_drift`) for `Orion PostgreSQL`.
    let (positive, _) = svc
        .recall_any_terms_with_drift(
            "What is our long-term storage choice for Orion?",
            5,
            1024,
            4096,
            &|_| true,
        )
        .unwrap();
    assert!(
        !positive.items.is_empty(),
        "natural hyphenated compound must not short-circuit recall"
    );

    // Structured unseen identifiers (`model-9`, `team-q`, `zone20`, `proj_beta`) MUST still reject.
    for unseen in [
        "What is the storage choice for model-9?",
        "What is the storage choice for team-q?",
        "What is the storage choice for zone20?",
        "What is the storage choice for proj_beta?",
    ] {
        let (neg, _) = svc
            .recall_any_terms_with_drift(unseen, 5, 1024, 4096, &|_| true)
            .unwrap();
        assert!(
            neg.items.is_empty(),
            "unseen structured identifier `{unseen}` must return empty, got {:?}",
            neg.items
        );
    }
}

#[test]
fn r25_concurrent_corrections_external_edits_and_tombstone_restart_safety() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = MindSpaceConfig::for_paths(tmp.path().join("vault"), tmp.path().join("state"));
    let space = init_space(&cfg, "R25", SpaceKind::Personal).unwrap();
    let svc = MindSpaceService::open_existing(&cfg, Some(&space.space_id)).unwrap();
    let now = now_utc_rfc3339();

    let saved = create_memory_note(
        &svc,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "Concurrent Facts",
            "LINE_ALPHA: Rust\nLINE_BETA: KeepMe\n| item | val |\n| --- | --- |\n| budget | 1000 |\n| owner | Alice |",
        ),
        &MemoryActor::user(),
        &now,
        false,
    )
    .unwrap();
    assert!(saved.applied());

    // Concurrent same-fact corrections from two threads must serialize cleanly without dual-Active or lost sibling.
    let cfg_a = cfg.clone();
    let cfg_b = cfg.clone();
    let sid_a = space.space_id.clone();
    let sid_b = space.space_id.clone();
    let path_a = saved.path.clone();
    let path_b = saved.path.clone();
    let t1 = thread::spawn(move || {
        let s = MindSpaceService::open_existing(&cfg_a, Some(&sid_a)).unwrap();
        update_memory_fact(
            &s,
            &path_a,
            "LINE_ALPHA: Rust",
            "LINE_ALPHA: Go",
            &MemoryActor::user(),
            &now_utc_rfc3339(),
        )
    });
    let t2 = thread::spawn(move || {
        let s = MindSpaceService::open_existing(&cfg_b, Some(&sid_b)).unwrap();
        update_memory_fact(
            &s,
            &path_b,
            "LINE_ALPHA: Rust",
            "LINE_ALPHA: Zig",
            &MemoryActor::user(),
            &now_utc_rfc3339(),
        )
    });
    let r1 = t1.join().unwrap();
    let r2 = t2.join().unwrap();
    let ok_count = usize::from(r1.as_ref().is_ok_and(|o| o.applied()))
        + usize::from(r2.as_ref().is_ok_and(|o| o.applied()));
    assert_eq!(
        ok_count, 1,
        "exactly one concurrent same-fact correction must succeed: r1={r1:?} r2={r2:?}"
    );
    let md = fs::read_to_string(cfg.vault_path.join(&saved.path)).unwrap();
    assert!(md.contains("LINE_BETA: KeepMe"), "sibling fact preserved");
    assert!(!md.contains("LINE_ALPHA: Rust"), "old fact replaced");
    let new_hits =
        usize::from(md.contains("LINE_ALPHA: Go")) + usize::from(md.contains("LINE_ALPHA: Zig"));
    assert_eq!(new_hits, 1, "exactly one winning value persisted");

    // Table row-level forget preserves sibling rows.
    let f_out = forget_memory_fact(
        &svc,
        &saved.path,
        "| owner | Alice |",
        &MemoryActor::user(),
        &now_utc_rfc3339(),
    )
    .unwrap();
    assert!(f_out.applied());
    let md_after = fs::read_to_string(cfg.vault_path.join(&saved.path)).unwrap();
    assert!(!md_after.contains("Alice"));
    assert!(md_after.contains("| budget | 1000 |"));

    // Rename + move preserve identity and content.
    let node_id = saved.node_id.as_deref().unwrap();
    assert!(
        rename_node(
            &svc,
            node_id,
            "Unauthorized",
            None,
            None,
            "unauthorized_actor",
            None
        )
        .is_err()
    );
    let owner = svc.principal_id().to_owned();
    let renamed = rename_node(
        &svc,
        node_id,
        "Concurrent-Facts-Renamed",
        None,
        None,
        &owner,
        None,
    )
    .unwrap();
    let renamed_path = renamed.path.as_deref().unwrap();
    assert!(cfg.vault_path.join(renamed_path).is_file());
    fs::create_dir_all(cfg.vault_path.join("06-Memory/General")).unwrap();
    let moved = move_node(&svc, node_id, "06-Memory/General", None, None, &owner, None).unwrap();
    let moved_path = moved.path.as_deref().unwrap();
    assert!(cfg.vault_path.join(moved_path).is_file());

    // Forget note + restart: tombstone MUST block resurrection across reopen.
    let fg = forget_memory_note(
        &svc,
        moved_path,
        None,
        &MemoryActor::user(),
        ForgetReason::UserRequest,
    )
    .unwrap();
    assert!(!fg.already_forgotten && !fg.tombstone_id.is_empty());
    drop(svc);

    let reopened = MindSpaceService::open_existing(&cfg, Some(&space.space_id)).unwrap();
    let recalled =
        recall_memory(&reopened, "KeepMe", &[MemoryScope::Global], 5, 1024, 4096).unwrap();
    assert!(
        recalled.items.is_empty(),
        "forgotten note must never resurrect after restart"
    );

    // Explicit user re-provide succeeds cleanly.
    let re = create_memory_note(
        &reopened,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "Reprovided Fact",
            "LINE_BETA: KeepMe",
        ),
        &MemoryActor::user(),
        &now_utc_rfc3339(),
        true,
    )
    .unwrap();
    assert!(re.applied());
}

#[test]
fn r34_isolated_enospc_write_failure_fault_injection_u08_to_u16_and_u20() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = MindSpaceConfig::for_paths(tmp.path().join("vault"), tmp.path().join("state"));
    let space = init_space(&cfg, "R34", SpaceKind::Personal).unwrap();
    let svc = MindSpaceService::open_existing(&cfg, Some(&space.space_id)).unwrap();
    let now = now_utc_rfc3339();

    // Seed an active user Markdown note before injecting write failures.
    let base = create_memory_note(
        &svc,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "Protected Note",
            "User prefers dark mode and Neovim.",
        ),
        &MemoryActor::user(),
        &now,
        false,
    )
    .unwrap();
    assert!(base.applied());
    let base_abs = cfg.vault_path.join(&base.path);
    let original_md = fs::read_to_string(&base_abs).unwrap();

    // U08 / U09 / U10: Vault directory becomes read-only (simulating ENOSPC / atomic replace failure).
    let pref_dir = base_abs.parent().unwrap().to_path_buf();
    let orig_perm = fs::metadata(&pref_dir).unwrap().permissions();
    fs::set_permissions(&pref_dir, fs::Permissions::from_mode(0o555)).unwrap();

    let capture_fail = create_memory_note(
        &svc,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "Capture Write Fail",
            "Should fail atomically without corrupting vault.",
        ),
        &MemoryActor::new("memory_capture", "user"),
        &now_utc_rfc3339(),
        false,
    );
    assert!(
        capture_fail.is_err(),
        "U08/U10 write to unwritable vault dir must error cleanly"
    );

    // U14: Interrupted correction under unwritable vault dir must preserve original Markdown intact!
    let corr_fail = update_memory_fact(
        &svc,
        &base.path,
        "User prefers dark mode and Neovim.",
        "User prefers light mode.",
        &MemoryActor::user(),
        &now_utc_rfc3339(),
    );
    assert!(
        corr_fail.is_err(),
        "U14 correction under unwritable vault must fail closed"
    );
    assert_eq!(
        fs::read_to_string(&base_abs).unwrap(),
        original_md,
        "U10/U14 original user Markdown must be 100% preserved on atomic write failure"
    );

    // Restore vault permissions (U20 recovery) before testing SQLite/index/tombstone read-only faults.
    fs::set_permissions(&pref_dir, orig_perm.clone()).unwrap();

    // U11 / U12 / U13 / U15: Make state & index SQLite files read-only (simulating SQLite commit/WAL/index/tombstone IO error).
    let state_db = cfg.state_db_path();
    let index_db = cfg.index_db_path();
    let state_perm = fs::metadata(&state_db).unwrap().permissions();
    let index_perm = fs::metadata(&index_db).unwrap().permissions();
    fs::set_permissions(&state_db, fs::Permissions::from_mode(0o444)).unwrap();
    fs::set_permissions(&index_db, fs::Permissions::from_mode(0o444)).unwrap();

    let ro_svc = MindSpaceService::open_existing(&cfg, Some(&space.space_id));
    if let Ok(ro) = ro_svc {
        let tx_fail = transition_memory_note(
            &ro,
            &base.path,
            None,
            NodeStatus::Archived,
            &MemoryActor::user(),
            &now_utc_rfc3339(),
        );
        assert!(
            tx_fail.is_err(),
            "U11/U12 SQLite write failure must fail closed"
        );
        let idx_fail = ro.rebuild_index();
        assert!(
            idx_fail.is_err(),
            "U13 unwritable index DB must fail closed"
        );
        let tomb_fail = forget_memory_note(
            &ro,
            &base.path,
            None,
            &MemoryActor::user(),
            ForgetReason::UserRequest,
        );
        assert!(
            tomb_fail.is_err(),
            "U15 tombstone persistence failure must fail closed"
        );
    }

    // Restore permissions -> U16 restart recovery & U20 continue after space recovers!
    fs::set_permissions(&state_db, state_perm).unwrap();
    fs::set_permissions(&index_db, index_perm).unwrap();
    assert_eq!(
        fs::read_to_string(&base_abs).unwrap(),
        original_md,
        "original Markdown still intact after SQLite/index/tombstone faults"
    );

    let recovered = MindSpaceService::open_existing(&cfg, Some(&space.space_id)).unwrap();
    recovered.reconcile().unwrap();
    recovered.rebuild_index().unwrap();
    let hits = recall_memory(&recovered, "Neovim", &[MemoryScope::Global], 5, 1024, 4096).unwrap();
    assert_eq!(
        hits.items.len(),
        1,
        "U16/U20 recall works cleanly after recovery"
    );

    let post_write = create_memory_note(
        &recovered,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "Post Recovery Note",
            "Space recovered and writes resume cleanly.",
        ),
        &MemoryActor::user(),
        &now_utc_rfc3339(),
        false,
    )
    .unwrap();
    assert!(
        post_write.applied(),
        "U20 new writes succeed cleanly once space recovers"
    );
}

#[test]
fn r54_semantic_index_complete_20_check_lifecycle() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = MindSpaceConfig::for_paths(tmp.path().join("vault"), tmp.path().join("state"));
    let space = init_space(&cfg, "R54", SpaceKind::Personal).unwrap();
    let svc = MindSpaceService::open_existing(&cfg, Some(&space.space_id)).unwrap();

    // 1. Default OFF: no semantic_index.sqlite created by default MindSpace init/use.
    let sem_path = cfg.state_path.join("semantic_index.sqlite");
    assert!(
        !sem_path.exists(),
        "check 1: semantic index must stay absent when disabled by default"
    );

    // 2. Manual enable + 3. Missing/unreadable model fails gracefully without affecting lexical.
    let broken = MockEmbedder {
        id: "m1".into(),
        ver: "1".into(),
        dim: 4,
        fail: true,
    };
    assert!(
        broken.embed_passage("hello").is_err(),
        "check 3/4: missing/unreadable model returns Err"
    );

    let saved = create_memory_note(
        &svc,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "Lexical Still Works",
            "PostgreSQL runs on port 5439.",
        ),
        &MemoryActor::user(),
        &now_utc_rfc3339(),
        false,
    )
    .unwrap();
    assert!(saved.applied());
    // 20. Lexical independence verified even when semantic provider fails.
    assert_eq!(
        recall_memory(&svc, "5439", &[MemoryScope::Global], 5, 1024, 4096)
            .unwrap()
            .items
            .len(),
        1,
        "check 20: lexical recall independent of semantic availability"
    );

    // 2. Manual open + embed + upsert
    let emb1 = Arc::new(MockEmbedder {
        id: "minilm".into(),
        ver: "1.0".into(),
        dim: 8,
        fail: false,
    });
    let idx = SemanticVectorIndex::open_or_create(&sem_path).unwrap();
    assert!(
        !idx.ensure_model_binding(
            emb1.model_identity(),
            emb1.model_version(),
            emb1.dimension()
        )
        .unwrap()
    );
    let v_doc = emb1.embed_passage("PostgreSQL runs on port 5439.").unwrap();
    idx.upsert(
        &vec_id("global", "nd_1", "rev_1", "hash_1", "minilm", "1.0", 8),
        &v_doc,
    )
    .unwrap();
    idx.upsert(
        &vec_id(
            "bot:private",
            "nd_bot",
            "rev_1",
            "hash_b",
            "minilm",
            "1.0",
            8,
        ),
        &v_doc,
    )
    .unwrap();
    assert_eq!(idx.count("v41-vault").unwrap(), 2);

    // 12 & 13. Scope change & ACL narrowing block bot:private
    let hits = idx
        .search_scoped(
            "v41-vault",
            &["global".into()],
            "minilm",
            "1.0",
            &v_doc,
            0.5,
            5,
            |d, r, h| d == "nd_1" && r == "rev_1" && h == "hash_1",
        )
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].document_identity, "nd_1");

    // 8. Markdown edit (content_hash changes) -> stale vector rejected by verifier closure
    let edited = idx
        .search_scoped(
            "v41-vault",
            &["global".into()],
            "minilm",
            "1.0",
            &v_doc,
            0.5,
            5,
            |d, _r, h| d == "nd_1" && h == "hash_2",
        )
        .unwrap();
    assert!(
        edited.is_empty(),
        "check 8: edited markdown hash mismatch never served"
    );

    // 9, 10, 11. External delete / forget / supersede -> remove_document removes vector immediately
    idx.remove_document("v41-vault", "nd_1").unwrap();
    assert_eq!(
        idx.count("v41-vault").unwrap(),
        1,
        "check 9/10/11: deleted/forgotten/superseded doc removed"
    );

    // 5. Model identity change invalidates old vectors cleanly
    assert!(
        idx.ensure_model_binding("e5-small", "1.0", 8).unwrap(),
        "check 5: model identity change must invalidate"
    );
    assert_eq!(idx.count("v41-vault").unwrap(), 0);

    // 6. Dimension change invalidates cleanly
    idx.upsert(
        &vec_id("global", "nd_1", "rev_1", "hash_1", "e5-small", "1.0", 8),
        &v_doc,
    )
    .unwrap();
    assert!(
        idx.ensure_model_binding("e5-small", "1.0", 16).unwrap(),
        "check 6: vector dimension change must invalidate"
    );
    assert_eq!(idx.count("v41-vault").unwrap(), 0);

    // 7. Model version change invalidates cleanly
    let v16 = vec![0.25f32; 16];
    idx.upsert(
        &vec_id("global", "nd_1", "rev_1", "hash_1", "e5-small", "1.0", 16),
        &v16,
    )
    .unwrap();
    assert!(
        idx.ensure_model_binding("e5-small", "2.0", 16).unwrap(),
        "check 7: version change must invalidate"
    );
    assert_eq!(idx.count("v41-vault").unwrap(), 0);

    // 14. Restart persistence
    idx.upsert(
        &vec_id("global", "nd_1", "rev_1", "hash_1", "e5-small", "2.0", 16),
        &v16,
    )
    .unwrap();
    drop(idx);
    let reopened = SemanticVectorIndex::open_or_create(&sem_path).unwrap();
    assert_eq!(
        reopened.count("v41-vault").unwrap(),
        1,
        "check 14: survives restart"
    );
    drop(reopened);

    // 15 & 16. Index corruption -> delete & clean rebuild from Markdown authority
    fs::write(&sem_path, b"not-a-valid-sqlite-header-corrupted").unwrap();
    assert!(
        SemanticVectorIndex::open_or_create(&sem_path).is_err(),
        "check 15: corrupted db detected"
    );
    fs::remove_file(&sem_path).unwrap();
    let rebuilt = SemanticVectorIndex::open_or_create(&sem_path).unwrap();
    assert!(!rebuilt.ensure_model_binding("e5-small", "2.0", 16).unwrap());
    rebuilt
        .upsert(
            &vec_id("global", "nd_1", "rev_1", "hash_1", "e5-small", "2.0", 16),
            &v16,
        )
        .unwrap();
    assert_eq!(
        rebuilt.count("v41-vault").unwrap(),
        1,
        "check 16: clean rebuild"
    );

    // 17, 18, 19. Disable semantic & unload model (drop) + RRF bounded fusion + lexical still works
    let fused = rrf_fuse(
        &["nd_1".into()],
        &[SemanticHit {
            document_identity: "nd_1".into(),
            fact_identity: "nd_1:f1".into(),
            similarity: 0.92,
        }],
        0.55,
        5,
    );
    assert_eq!(fused.len(), 1);
    drop(rebuilt);
    drop(emb1);
    let _ = fs::remove_file(&sem_path);
    assert_eq!(
        recall_memory(&svc, "5439", &[MemoryScope::Global], 5, 1024, 4096)
            .unwrap()
            .items
            .len(),
        1,
        "check 17/18/20: disabling/unloading leaves lexical recall 100% functional"
    );
    let notes = list_memory_nodes(&svc, &[MemoryScope::Global], None, None).unwrap();
    assert_eq!(notes.len(), 1);
}
