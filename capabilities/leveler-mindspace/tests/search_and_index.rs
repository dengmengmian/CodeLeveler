mod common;

use leveler_mindspace::index::SearchIndex;
use leveler_mindspace::model::{
    EvidenceLevel, NodeStatus, Source, SourceKind, SourceStatus, now_utc_rfc3339,
};
use leveler_mindspace::{MindSpaceConfig, SearchOptions, SpaceKind, ids::new_id, init_space};

#[test]
fn production_search_handles_cjk_mixed_title_path_and_lifecycle() {
    let fx = common::fixture();
    common::write_vault(
        &fx,
        "03-知识/订单结算规则.md",
        "# 订单结算规则\n\n每个自然月按订单结算规则生成账单；例外情况需要人工复核。\n",
    );
    common::write_vault(
        &fx,
        "03-知识/rust-async.md",
        "# Rust 异步运行时\n\nCodeLeveler 使用 tokio 运行时执行后台 worker。async_trait 用于抽象。\n",
    );
    common::write_vault(
        &fx,
        "03-知识/archived.md",
        "---\nmkp_version: 1\nmkp_space: PLACEHOLDER\nmkp_node: nd_0123456789abcdefghjkmnpqrs\nmkp_title: \"旧方案归档\"\nmkp_type: adr\nmkp_status: archived\n---\n# 旧方案归档\n\n订单结算规则的旧方案。\n",
    );
    // Replace placeholder space with the real space id before reconcile.
    let archived_path = fx.config.vault_path.join("03-知识/archived.md");
    let raw = std::fs::read_to_string(&archived_path).unwrap();
    std::fs::write(
        &archived_path,
        raw.replace("PLACEHOLDER", &fx.space.space_id),
    )
    .unwrap();

    let service = common::service(&fx);
    let report = service.reconcile().unwrap();
    assert_eq!(report.adopted, 2, "{report:?}");
    assert_eq!(report.adopted_existing_identity, 1, "{report:?}");

    for query in ["订单", "订单结算规则", "结算规则", "账单"] {
        let response = service.search(query, &SearchOptions::default()).unwrap();
        assert!(
            response
                .results
                .iter()
                .any(|hit| hit.path == "03-知识/订单结算规则.md"),
            "query {query} -> {response:?}"
        );
        // Archived node is excluded by default lifecycle filtering.
        assert!(
            response
                .results
                .iter()
                .all(|hit| hit.path != "03-知识/archived.md"),
            "query {query} default included archived: {response:?}"
        );
    }
    let mixed = service
        .search("Rust 异步", &SearchOptions::default())
        .unwrap();
    assert_eq!(mixed.results.len(), 1);
    assert_eq!(mixed.results[0].path, "03-知识/rust-async.md");
    let mixed2 = service
        .search("async_trait 运行时", &SearchOptions::default())
        .unwrap();
    assert_eq!(mixed2.results.len(), 1);
    assert_eq!(mixed2.results[0].title, "Rust 异步运行时");

    // Path and title queries.
    let path_hit = service
        .search("03-知识", &SearchOptions::default())
        .unwrap();
    assert!(path_hit.results.len() >= 2);
    let title_hit = service
        .search("订单结算规则", &SearchOptions::default())
        .unwrap();
    assert_eq!(title_hit.results[0].title, "订单结算规则");

    // Archived is reachable only when explicitly requested.
    let archived_opts = SearchOptions {
        include_archived: true,
        ..SearchOptions::default()
    };
    let archived = service.search("订单", &archived_opts).unwrap();
    assert!(
        archived
            .results
            .iter()
            .any(|hit| hit.path == "03-知识/archived.md")
    );
    let status_opts = SearchOptions {
        statuses: Some(vec![NodeStatus::Archived]),
        ..SearchOptions::default()
    };
    let only_archived = service.search("订单", &status_opts).unwrap();
    assert_eq!(only_archived.results.len(), 1);
    assert_eq!(only_archived.results[0].path, "03-知识/archived.md");
}

#[test]
fn index_missing_or_corrupt_is_explicitly_not_ready_then_rebuilds() {
    let fx = common::fixture();
    common::write_vault(
        &fx,
        "03-知识/rebuild.md",
        "# Rebuild 笔记\n\n索引可以从 Vault 与状态库重建；中文检索必须恢复。\n",
    );
    let service = common::service(&fx);
    service.reconcile().unwrap();
    let before = service
        .search("中文检索", &SearchOptions::default())
        .unwrap();
    assert_eq!(before.results.len(), 1);
    let node_id = before.results[0].node_id.clone();
    let index_path = fx.config.index_db_path();

    std::fs::remove_file(&index_path).unwrap();
    let error = service
        .search("中文检索", &SearchOptions::default())
        .err()
        .unwrap();
    assert!(
        matches!(error, leveler_mindspace::MindSpaceError::IndexNotReady(_)),
        "{error}"
    );
    let health = service.health().unwrap();
    assert_eq!(health.index.status, "not_ready", "{health:?}");

    let rebuilt = service.rebuild_index().unwrap();
    assert_eq!(rebuilt.indexed_nodes, 1, "{rebuilt:?}");
    let after = service
        .search("中文检索", &SearchOptions::default())
        .unwrap();
    assert_eq!(after.results.len(), 1);
    assert_eq!(after.results[0].node_id, node_id);

    // Corrupt bytes are also reported, never treated as an empty result set.
    std::fs::write(&index_path, b"this is not a sqlite database").unwrap();
    assert!(
        service
            .search("中文检索", &SearchOptions::default())
            .is_err()
    );
    service.rebuild_index().unwrap();
    assert_eq!(
        service
            .search("中文检索", &SearchOptions::default())
            .unwrap()
            .results
            .len(),
        1
    );
}

#[test]
fn spaces_are_query_and_relation_isolated_in_shared_state() {
    let dir = tempfile::tempdir().unwrap();
    let shared_state = dir.path().join("state");
    let config_a = MindSpaceConfig::for_paths(dir.path().join("vault-a"), shared_state.clone());
    let config_b = MindSpaceConfig::for_paths(dir.path().join("vault-b"), shared_state);
    let space_a = init_space(&config_a, "Space A", SpaceKind::Personal).unwrap();
    let space_b = init_space(&config_b, "Space B", SpaceKind::Project).unwrap();
    assert_ne!(space_a.space_id, space_b.space_id);

    for (config, body) in [
        (&config_a, "Space A 的订单结算内容。"),
        (&config_b, "Space B 的订单结算内容。"),
    ] {
        let path = config.vault_path.join("03-知识/shared-title.md");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!("# 订单结算规则\n\n{body}\n")).unwrap();
    }
    let service_a = leveler_mindspace::MindSpaceService::open_existing(&config_a, None).unwrap();
    let service_b = leveler_mindspace::MindSpaceService::open_existing(&config_b, None).unwrap();
    service_a.reconcile().unwrap();
    service_b.reconcile().unwrap();
    let hits_a = service_a
        .search("订单结算", &SearchOptions::default())
        .unwrap();
    let hits_b = service_b
        .search("订单结算", &SearchOptions::default())
        .unwrap();
    assert_eq!(hits_a.results.len(), 1);
    assert_eq!(hits_b.results.len(), 1);
    assert_ne!(hits_a.results[0].node_id, hits_b.results[0].node_id);
    assert!(
        service_a
            .search("Space B", &SearchOptions::default())
            .unwrap()
            .results
            .is_empty()
    );
    assert_eq!(
        service_a.list_nodes(false).unwrap()[0].space_id,
        space_a.space_id
    );
    assert_eq!(
        service_b.list_nodes(false).unwrap()[0].space_id,
        space_b.space_id
    );
}

#[test]
fn source_references_are_projected_and_removed_on_rewrite() {
    let fx = common::fixture();
    let state = common::state(&fx);
    let source_id = new_id("src").unwrap();
    let source_bytes = b"tool receipt output";
    let source_hash = blake3::hash(source_bytes).to_hex().to_string();
    state
        .insert_source(&Source {
            schema_version: 1,
            source_id: source_id.clone(),
            space_id: fx.space.space_id.clone(),
            kind: SourceKind::ToolReceipt,
            locator: serde_json::json!({"tool_call_id": "call_1", "exit_code": 0}),
            content_hash: Some(source_hash.clone()),
            artifact_ref: None,
            captured_at: now_utc_rfc3339(),
            evidence_level: EvidenceLevel::Observed,
            verification_note: Some("exit 0".to_owned()),
            status: SourceStatus::Active,
        })
        .unwrap();
    let content = format!(
        "---\nmkp_version: 1\nmkp_space: {}\nmkp_node: nd_0123456789abcdefghjkmnpqrs\nmkp_title: \"来源节点\"\nmkp_type: knowledge\nmkp_status: active\nmkp_sources:\n  - {}\n---\n# 来源节点\n\nbody\n",
        fx.space.space_id, source_id
    );
    common::write_vault(&fx, "03-知识/source-node.md", &content);
    let service = common::service(&fx);
    service.reconcile().unwrap();
    let node = service.get_node("03-知识/source-node.md").unwrap();
    assert_eq!(node.source_ids, vec![source_id.clone()]);
    let index = SearchIndex::open_existing(&fx.config.index_db_path()).unwrap();
    assert_eq!(
        index
            .source_reference_count(&fx.space.space_id, &source_id)
            .unwrap(),
        1
    );

    // Rewrite without the source reference; projection converges.
    let removed = content.replace(&format!("  - {}\n", source_id), "");
    std::fs::write(fx.config.vault_path.join("03-知识/source-node.md"), removed).unwrap();
    service.reconcile().unwrap();
    assert_eq!(
        index
            .source_reference_count(&fx.space.space_id, &source_id)
            .unwrap(),
        0
    );
}

#[test]
fn rare_token_weighting_ranks_unique_subject_above_common_template_matches() {
    use leveler_mindspace::memory::{
        MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note,
    };

    let fx = common::fixture();
    let service = common::service(&fx);
    let now = "2026-12-30T00:00:00Z";
    // Target note is created FIRST (oldest); every distractor is created after
    // it and matches the common topic + value tokens of the query. Plain BM25
    // with recency tie-breaks puts the distractors first.
    let target = create_memory_note(
        &service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "负责开发 星云005805 Python",
            "负责开发 星云005805 Python。",
        ),
        &MemoryActor::user(),
        now,
        false,
    )
    .unwrap();
    for index in 0..80 {
        let title = format!("template note {index:03}");
        let body = format!("负责开发{index:03} 周一上午九点。");
        create_memory_note(
            &service,
            MemoryNoteDraft::new(
                MemoryScope::Global,
                MemoryCategory::Preferences,
                &title,
                &body,
            ),
            &MemoryActor::user(),
            now,
            false,
        )
        .unwrap();
    }

    let query = "user message about 负责开发 星云005805 周一上午九点";
    let candidates = service.retrieve_candidates(query, 24, &|_| true).unwrap();
    let paths: Vec<&str> = candidates.iter().map(|node| node.path.as_str()).collect();
    assert_eq!(
        paths.first().copied(),
        Some(target.path.as_str()),
        "rare subject token must outrank common-topic distractors: {paths:?}"
    );
    assert_eq!(
        target.node_id.as_deref(),
        Some(candidates[0].node_id.as_str())
    );
}
