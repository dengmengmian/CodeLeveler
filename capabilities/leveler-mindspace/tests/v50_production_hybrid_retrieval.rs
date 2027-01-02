//! MindSpace Unified Architecture v5.0 — Batch B (V13–V17) Production Hybrid Retrieval Test.

use std::path::PathBuf;

use leveler_mindspace::forget::{ForgetReason, ForgetTarget};
use leveler_mindspace::local_embedding::{
    RetrievalMode, cached_model_count, inspect_local_model_dir, unload_cached_models,
};
use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note,
    list_memory_nodes, recall_memory, update_memory_fact,
};
use leveler_mindspace::model::{NodeStatus, SpaceKind, now_utc_rfc3339};
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, init_space};

fn model_dir() -> PathBuf {
    PathBuf::from("/tmp/v5-models/paraphrase-multilingual-MiniLM-L12-v2")
}

#[test]
fn v14_v15_v16_v17_production_hybrid_recall_cross_lang_scope_forget_and_fallback() {
    let mdir = model_dir();
    assert!(
        mdir.join("model.safetensors").is_file(),
        "isolated test model required at {}",
        mdir.display()
    );

    unload_cached_models();
    assert_eq!(cached_model_count(), 0);
    let identity = inspect_local_model_dir(&mdir).expect("inspect model dir");
    assert_eq!(identity.dimension, 384);
    assert_eq!(identity.license, "Apache-2.0");
    assert_eq!(identity.model_sha256.len(), 64);
    assert_eq!(identity.tokenizer_sha256.len(), 64);
    assert_eq!(
        cached_model_count(),
        0,
        "inspect must not load model weights into RAM"
    );

    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    let state = dir.path().join("state");

    let mut lex_cfg = MindSpaceConfig::for_paths(vault.clone(), state.clone());
    lex_cfg.retrieval_mode = RetrievalMode::Lexical;
    lex_cfg.embedding_model_dir = Some(mdir.clone());
    let space = init_space(&lex_cfg, "v5-hybrid", SpaceKind::Personal).unwrap();
    let lex_svc = MindSpaceService::open_existing(&lex_cfg, Some(&space.space_id)).unwrap();
    assert_eq!(lex_svc.active_retrieval_mode(), "lexical");

    let now = now_utc_rfc3339();
    let actor = MemoryActor::user();

    let en_note = create_memory_note(
        &lex_svc,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "Coffee Habit",
            "The user drinks dark roast espresso every morning without sugar.",
        ),
        &actor,
        &now,
        false,
    )
    .unwrap();
    let zh_note = create_memory_note(
        &lex_svc,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "编辑器偏好",
            "用户日常写代码喜欢用深色主题和等宽字体。",
        ),
        &actor,
        &now,
        false,
    )
    .unwrap();
    let code_note = create_memory_note(
        &lex_svc,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Decisions,
            "Lease Error Code",
            "Production gateway returns ERR_LEASE_4092 when fencing token is stale.",
        ),
        &actor,
        &now,
        false,
    )
    .unwrap();
    let proj_a_note = create_memory_note(
        &lex_svc,
        MemoryNoteDraft::new(
            MemoryScope::Project {
                project_key: "proj-alpha".to_owned(),
            },
            MemoryCategory::Decisions,
            "Alpha Database",
            "Project Alpha stores financial ledger records in PostgreSQL cluster omega.",
        ),
        &actor,
        &now,
        false,
    )
    .unwrap();
    let bot_a_note = create_memory_note(
        &lex_svc,
        MemoryNoteDraft::new(
            MemoryScope::Bot {
                bot_id: "bot-alpha".to_owned(),
            },
            MemoryCategory::General,
            "Bot Alpha Secret",
            "Bot Alpha coordinates weekend bicycle cycling routes in Kyoto.",
        ),
        &MemoryActor::new("bot:bot-alpha", "usr_local"),
        &now,
        false,
    )
    .unwrap();

    // Lexical mode: CN->EN zero-overlap does not match AND loads 0 embedding models
    let lex_cn_to_en = recall_memory(
        &lex_svc,
        "早上喝什么咖啡？",
        &[MemoryScope::Global],
        5,
        1024,
        4096,
    )
    .unwrap();
    assert_eq!(
        cached_model_count(),
        0,
        "Lexical mode must load 0 embedding models"
    );
    assert!(
        !lex_cn_to_en
            .items
            .iter()
            .any(|i| i.node_id == en_note.node_id.clone().unwrap())
    );

    // Switch to production Auto/Hybrid mode with verified local model
    let mut hyb_cfg = MindSpaceConfig::for_paths(vault.clone(), state.clone());
    hyb_cfg.retrieval_mode = RetrievalMode::Auto;
    hyb_cfg.embedding_model_dir = Some(mdir.clone());
    let hyb_svc = MindSpaceService::open_existing(&hyb_cfg, Some(&space.space_id)).unwrap();
    assert_eq!(hyb_svc.active_retrieval_mode(), "hybrid");

    // 3a. CN -> EN cross-language recall via REAL production MindSpaceService::recall_memory
    let t0 = std::time::Instant::now();
    let cn_to_en = recall_memory(
        &hyb_svc,
        "早上喝什么咖啡？",
        &[MemoryScope::Global],
        5,
        1024,
        4096,
    )
    .unwrap();
    let cold_ms = t0.elapsed().as_millis();
    assert_eq!(
        cached_model_count(),
        1,
        "model lazily loaded once and cached"
    );
    assert!(
        cn_to_en
            .items
            .iter()
            .any(|i| i.node_id == en_note.node_id.clone().unwrap()),
        "production Hybrid Recall must match CN->EN coffee note, got: {:?}",
        cn_to_en.items.iter().map(|i| &i.title).collect::<Vec<_>>()
    );

    // 3b. EN -> CN cross-language recall via REAL production MindSpaceService::recall_memory (warm!)
    let t1 = std::time::Instant::now();
    let en_to_zh = recall_memory(
        &hyb_svc,
        "What color theme and font does the user prefer when coding?",
        &[MemoryScope::Global],
        5,
        1024,
        4096,
    )
    .unwrap();
    let warm_ms = t1.elapsed().as_millis();
    eprintln!(
        "Production MiniLM-L12-v2 Hybrid Recall: cold_load+index+query={cold_ms}ms, warm_query={warm_ms}ms"
    );
    assert!(
        en_to_zh
            .items
            .iter()
            .any(|i| i.node_id == zh_note.node_id.clone().unwrap()),
        "production Hybrid Recall must match EN->CN editor theme note, got: {:?}",
        en_to_zh.items.iter().map(|i| &i.title).collect::<Vec<_>>()
    );

    // 3c. Exact structured identifier preserved at rank 1
    let exact_id = recall_memory(
        &hyb_svc,
        "ERR_LEASE_4092",
        &[MemoryScope::Global],
        5,
        1024,
        4096,
    )
    .unwrap();
    assert_eq!(
        exact_id.items.first().map(|i| i.node_id.as_str()),
        code_note.node_id.as_deref(),
        "exact code identifier must rank #1 in Hybrid Recall"
    );

    // 3d. Negative unrelated query returns EMPTY (0 irrelevant injection)
    let unrelated = recall_memory(
        &hyb_svc,
        "quantum entanglement superconductivity superconductors in cryogenic physics",
        &[MemoryScope::Global],
        5,
        1024,
        4096,
    )
    .unwrap();
    assert!(
        unrelated.items.is_empty(),
        "completely unrelated negative query must return 0 hits, got: {:?}",
        unrelated.items.iter().map(|i| &i.title).collect::<Vec<_>>()
    );

    // 3e. Scope isolation (V16 + S02): Project B & Bot B blocked semantically
    let cross_proj = recall_memory(
        &hyb_svc,
        "financial ledger PostgreSQL database",
        &[
            MemoryScope::Global,
            MemoryScope::Project {
                project_key: "proj-beta".to_owned(),
            },
        ],
        5,
        1024,
        4096,
    )
    .unwrap();
    assert!(
        !cross_proj
            .items
            .iter()
            .any(|i| i.node_id == proj_a_note.node_id.clone().unwrap())
    );

    let cross_bot = recall_memory(
        &hyb_svc,
        "Kyoto weekend bicycle cycling route",
        &[
            MemoryScope::Global,
            MemoryScope::Bot {
                bot_id: "bot-beta".to_owned(),
            },
        ],
        5,
        1024,
        4096,
    )
    .unwrap();
    assert!(
        !cross_bot
            .items
            .iter()
            .any(|i| i.node_id == bot_a_note.node_id.clone().unwrap())
    );

    // 3f. Supersede invalidation: updating coffee preference replaces old fact & invalidates stale vector
    let en_path = en_note.path.clone();
    let upd = update_memory_fact(
        &hyb_svc,
        &en_path,
        "The user drinks dark roast espresso every morning without sugar.",
        "The user switched to green tea every morning and stopped drinking coffee.",
        &actor,
        &now,
    )
    .unwrap();
    assert!(upd.applied());
    let after_update = recall_memory(
        &hyb_svc,
        "早上喝什么茶？",
        &[MemoryScope::Global],
        5,
        1024,
        4096,
    )
    .unwrap();
    assert!(
        after_update
            .items
            .iter()
            .any(|i| i.excerpt.contains("green tea"))
    );
    assert!(
        !after_update
            .items
            .iter()
            .any(|i| i.excerpt.contains("dark roast espresso"))
    );

    // 3g. Forget invalidation (V16): forgotten note disappears IMMEDIATELY from semantic recall
    let zh_nid = zh_note.node_id.clone().unwrap();
    let zh_node = hyb_svc
        .state()
        .get_node(&space.space_id, &zh_nid)
        .unwrap()
        .unwrap();
    let fgt = hyb_svc
        .forget(
            ForgetTarget::Node {
                node_id: zh_nid.clone(),
            },
            &zh_node.content_hash,
            ForgetReason::Privacy,
            true,
        )
        .unwrap();
    assert_eq!(fgt.status, "completed");
    let after_forget = recall_memory(
        &hyb_svc,
        "What color theme and font does the user prefer when coding?",
        &[MemoryScope::Global],
        5,
        1024,
        4096,
    )
    .unwrap();
    assert!(!after_forget.items.iter().any(|i| i.node_id == zh_nid));

    // 3h. V17 scoped SQL memory listing check
    let active_global = list_memory_nodes(
        &hyb_svc,
        &[MemoryScope::Global],
        Some(&[NodeStatus::Active]),
        None,
    )
    .unwrap();
    assert!(!active_global.iter().any(|m| m.node.node_id == zh_nid));

    // 3i. Explicit model unload releases cached memory cleanly
    assert_eq!(unload_cached_models(), 1);
    assert_eq!(cached_model_count(), 0);
}
