//! Reproducible R5 scale benchmark (1k/5k/10k nodes + relations, sources,
//! revisions, proposals, attention issues, assets/chunks and tombstones).
//!
//! Run explicitly with:
//!   R5_SCALE_NODES=1000 R5_SCALE_OUT=/path/out.json \
//!     cargo test -p leveler-mindspace --test r5_scale -- --ignored --nocapture
//!
//! Set `R5_SCALE_ROOT=/abs/path` to keep the generated Vault/state at that
//! new directory (for a real UI acceptance fixture) instead of deleting the
//! temporary dataset when the test exits.
//!
//! The dataset is deterministic (fixed seed and distribution) and every
//! latency figure is measured from the public `MindSpaceService` API used by
//! the product, not a private shortcut.

mod common;

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use leveler_mindspace::asset::{AssetChunk, ChunkOrigin, ParseStatus};
use leveler_mindspace::ids::new_id;
use leveler_mindspace::model::{
    BaseTarget, Change, DecisionAction, EvidenceLevel, Node, Observation, ObservationKind,
    ObservationStatus, ProposalKind, ProposalOrigin, ProposalRisk, Relation, RelationStatus,
    RelationType, Source, SourceKind, SourceStatus, now_utc_rfc3339,
};
use leveler_mindspace::proposal::{ProposalDraft, create_proposal, decide_proposal};
use leveler_mindspace::state::Tombstone;
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, SearchOptions, SpaceKind, init_space};

const SEED_LABEL: &str = "r5-scale-seed-20261223-v1";

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    let index = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[index]
}

fn ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

fn current_rss_mb() -> Option<f64> {
    let output = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()?;
    let rss_kb: f64 = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .ok()?;
    Some((rss_kb / 1024.0 * 100.0).round() / 100.0)
}

fn dir_size(path: &Path) -> (u64, usize) {
    let mut total = 0u64;
    let mut count = 0usize;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.is_dir() {
                stack.push(p);
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
                count += 1;
            }
        }
    }
    (total, count)
}

fn stats(mut samples: Vec<f64>) -> serde_json::Value {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p50 = percentile(&samples, 50.0);
    let p95 = percentile(&samples, 95.0);
    let p99 = percentile(&samples, 99.0);
    let mean = if samples.is_empty() {
        0.0
    } else {
        samples.iter().sum::<f64>() / samples.len() as f64
    };
    serde_json::json!({
        "samples": samples.len(),
        "p50_ms": (p50 * 1000.0).round() / 1000.0,
        "p95_ms": (p95 * 1000.0).round() / 1000.0,
        "p99_ms": (p99 * 1000.0).round() / 1000.0,
        "mean_ms": (mean * 1000.0).round() / 1000.0,
        "max_ms": samples.last().copied().unwrap_or(0.0) * 1000.0 / 1000.0,
    })
}

fn note_body(index: usize) -> String {
    format!(
        "# 知识节点 {index}\n\nuniqterm{index:05}token 共享标签 commontoken{:03}shared 中文检索词 知识域{} 内容。\n\n参见 [[node-{}]] 与 [[node-{}]]。\n",
        index % 50,
        index % 20,
        index.wrapping_add(1),
        index.wrapping_add(7),
    )
}

fn seed_non_node_state(
    service: &MindSpaceService,
    nodes: &[Node],
    node_count: usize,
    now: &str,
) -> BTreeMap<&'static str, usize> {
    let state = service.state();
    let space_id = &service.space().space_id;
    let mut counts = BTreeMap::new();

    let mut relations = 0usize;
    for pair in nodes.windows(2).take(node_count.saturating_sub(1)) {
        let relation = Relation {
            relation_id: new_id("rel").unwrap(),
            space_id: space_id.clone(),
            from_node_id: pair[0].node_id.clone(),
            to_node_id: pair[1].node_id.clone(),
            target_space_id: None,
            relation_type: RelationType::RelatedTo,
            status: RelationStatus::Active,
            sources: Vec::new(),
            created_at: now.to_owned(),
            updated_at: now.to_owned(),
            valid_from: None,
            valid_until: None,
            confidence: Some(EvidenceLevel::Claimed),
        };
        state.upsert_relation(&relation).unwrap();
        relations += 1;
    }
    counts.insert("relations", relations);

    let mut sources = 0usize;
    for index in 0..node_count.min(1_000) {
        let source_id = new_id("src").unwrap();
        state
            .insert_source(&Source {
                schema_version: 1,
                source_id,
                space_id: space_id.clone(),
                kind: SourceKind::AgentSessionTurn,
                locator: serde_json::json!({"synthetic_seed": SEED_LABEL, "index": index}),
                content_hash: Some(
                    blake3::hash(note_body(index).as_bytes())
                        .to_hex()
                        .to_string(),
                ),
                artifact_ref: None,
                captured_at: now.to_owned(),
                evidence_level: EvidenceLevel::Observed,
                verification_note: Some(format!("synthetic evidence {index}")),
                status: SourceStatus::Active,
            })
            .unwrap();
        sources += 1;
    }
    counts.insert("sources", sources);

    let mut observations = 0usize;
    let mut observation_ids = Vec::new();
    let mut source_ids_for_issues = Vec::new();
    for index in 0..node_count.min(200) {
        let source_id = new_id("src").unwrap();
        state
            .insert_source(&Source {
                schema_version: 1,
                source_id: source_id.clone(),
                space_id: space_id.clone(),
                kind: SourceKind::AgentSessionTurn,
                locator: serde_json::json!({"synthetic_seed": SEED_LABEL, "obs": index}),
                content_hash: None,
                artifact_ref: None,
                captured_at: now.to_owned(),
                evidence_level: EvidenceLevel::Observed,
                verification_note: None,
                status: SourceStatus::Active,
            })
            .unwrap();
        let statement = format!("synthetic durable observation {index}");
        let observation_id = new_id("obs").unwrap();
        state
            .insert_observation(&Observation {
                schema_version: 1,
                observation_id: observation_id.clone(),
                space_id: space_id.clone(),
                source_id: Some(source_id.clone()),
                kind: ObservationKind::Project,
                statement: statement.clone(),
                body: None,
                topic_hint: Some(format!("topic-{}", index % 10)),
                keywords: vec![format!("term-{index}")],
                aliases: Vec::new(),
                status: ObservationStatus::Pending,
                content_hash: blake3::hash(statement.as_bytes()).to_hex().to_string(),
                created_at: now.to_owned(),
                consumed_by_operation: None,
                origin: serde_json::json!({"synthetic_seed": SEED_LABEL}),
            })
            .unwrap();
        observations += 1;
        if observation_ids.len() < 40 {
            observation_ids.push(observation_id);
            source_ids_for_issues.push(source_id);
        }
    }
    counts.insert("observations", observations);

    let mut issues = 0usize;
    for index in 0..20.min(observation_ids.len()) {
        let issue_obs = vec![observation_ids[index].clone()];
        let issue_src = vec![source_ids_for_issues[index].clone()];
        state
            .record_knowledge_issue(
                space_id,
                leveler_mindspace::state::IssueKind::Defer,
                None,
                Some("synthetic attention evidence"),
                &issue_obs,
                &issue_src,
                &new_id("op").unwrap(),
                Some(&serde_json::json!({"synthetic_seed": SEED_LABEL})),
                "dream",
                now,
            )
            .unwrap();
        issues += 1;
    }
    counts.insert("attention_issues", issues);

    let evidence_source = state
        .list_observations(space_id, None)
        .unwrap()
        .first()
        .and_then(|obs| obs.source_id.clone())
        .or_else(|| source_ids_for_issues.first().cloned())
        .unwrap_or_else(|| {
            let sid = new_id("src").unwrap();
            state
                .insert_source(&Source {
                    schema_version: 1,
                    source_id: sid.clone(),
                    space_id: space_id.clone(),
                    kind: SourceKind::AgentSessionTurn,
                    locator: serde_json::json!({"synthetic_seed": SEED_LABEL, "proposal": true}),
                    content_hash: None,
                    artifact_ref: None,
                    captured_at: now.to_owned(),
                    evidence_level: EvidenceLevel::Observed,
                    verification_note: None,
                    status: SourceStatus::Active,
                })
                .unwrap();
            sid
        });
    let mut proposals = 0usize;
    for node in nodes.iter().take(20) {
        let draft = ProposalDraft {
            kind: ProposalKind::UpdateNode,
            origin: ProposalOrigin {
                actor: "dream".to_owned(),
                operation_id: Some(new_id("op").unwrap()),
                session_id: Some("synthetic-session".to_owned()),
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
                old_text: "共享标签".to_owned(),
                new_text: format!("共享标签 reviewed {}", proposals),
            }],
            evidence_observation_ids: Vec::new(),
            source_ids: vec![evidence_source.clone()],
            supersedes: None,
        };
        create_proposal(state, space_id, draft, now, false).unwrap();
        proposals += 1;
    }
    counts.insert("proposals", proposals);

    let mut tombstones = 0usize;
    for index in 0..10 {
        let tombstone_id = new_id("op").unwrap();
        let content_hash = blake3::hash(format!("synthetic-forgotten-{index}").as_bytes())
            .to_hex()
            .to_string();
        state
            .insert_tombstone(&Tombstone {
                tombstone_id: tombstone_id.clone(),
                space_id: space_id.clone(),
                target_kind: "node".to_owned(),
                target_id: new_id("nd").unwrap(),
                target_path: Some(format!("03-知识/forgotten-{index}.md")),
                content_hash: content_hash.clone(),
                reason: "privacy".to_owned(),
                purge_revisions: true,
                status: "completed".to_owned(),
                purge_blobs: Vec::new(),
                detail: Some(serde_json::json!({"synthetic_seed": SEED_LABEL})),
                created_at: now.to_owned(),
                updated_at: now.to_owned(),
            })
            .unwrap();
        state
            .add_suppressed_fingerprint(space_id, "content_hash", &content_hash, &tombstone_id, now)
            .unwrap();
        tombstones += 1;
    }
    counts.insert("tombstones", tombstones);

    // Assets: 10 synthetic text documents (chunked by the parser) plus one
    // asset carrying synthetic OCR/model-derived chunks in the shared index.
    let dir = tempfile::tempdir().unwrap();
    let mut assets = 0usize;
    let mut chunks = 0usize;
    for index in 0..10 {
        let path = dir.path().join(format!("synthetic-{index}.txt"));
        let mut file = std::fs::File::create(&path).unwrap();
        for line in 0..30 {
            writeln!(
                file,
                "Synthetic document {index} line {line} DOC_TOKEN_{index}_{line} 中文资料内容。"
            )
            .unwrap();
        }
        let outcome = service
            .import_asset_file(
                &path,
                leveler_mindspace::asset::AssetImportMode::Managed,
                now,
            )
            .unwrap();
        assets += 1;
        chunks += outcome.chunk_count;
    }
    counts.insert("assets", assets);
    counts.insert("extracted_chunks", chunks);
    let mut ocr_chunks = 0usize;
    if let Some(mut asset) = state
        .list_assets(space_id, false)
        .unwrap()
        .into_iter()
        .next()
    {
        let source_id = new_id("src").unwrap();
        let source = Source {
            schema_version: 1,
            source_id: source_id.clone(),
            space_id: space_id.clone(),
            kind: SourceKind::Image,
            locator: serde_json::json!({"kind": "synthetic_ocr", "seed": SEED_LABEL}),
            content_hash: None,
            artifact_ref: None,
            captured_at: now.to_owned(),
            evidence_level: EvidenceLevel::Claimed,
            verification_note: Some("model_derived synthetic".to_owned()),
            status: SourceStatus::Active,
        };
        let mut synthetic_chunks = Vec::new();
        for index in 0..20u32 {
            let text =
                format!("OCR_PAGE_{index} 合成扫描文本 SYNTHETIC_OCR_TOKEN_{index} 模型派生内容");
            synthetic_chunks.push(AssetChunk {
                schema_version: leveler_mindspace::asset::ASSET_SCHEMA_VERSION,
                chunk_id: new_id("chk").unwrap(),
                asset_id: asset.asset_id.clone(),
                space_id: space_id.clone(),
                chunk_index: index,
                page_number: Some(index + 1),
                paragraph_index: None,
                char_start: None,
                char_end: None,
                locator: serde_json::json!({
                    "kind": "model_derived",
                    "page_number": index + 1,
                    "seed": SEED_LABEL,
                }),
                text_hash: blake3::hash(text.as_bytes()).to_hex().to_string(),
                text,
                origin: ChunkOrigin::Ocr,
                source_id: source_id.clone(),
                created_at: now.to_owned(),
            });
            ocr_chunks += 1;
        }
        asset.parse_status = ParseStatus::Parsed;
        asset.parser_name = Some("synthetic-ocr".to_owned());
        asset.parser_version = Some("r5-scale".to_owned());
        asset.updated_at = now.to_owned();
        state
            .apply_asset_parse_result(&asset, &synthetic_chunks, &[source], &[], now)
            .unwrap();
    }
    counts.insert("visual_ocr_chunks", ocr_chunks);
    counts
}

#[test]
#[ignore]
fn r5_scale_benchmark() {
    let node_count: usize = std::env::var("R5_SCALE_NODES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1_000);
    let default_dir;
    let root = match std::env::var("R5_SCALE_ROOT") {
        Ok(raw) if !raw.trim().is_empty() => {
            let root = PathBuf::from(raw);
            assert!(
                !root.join("vault").exists() && !root.join("state").exists(),
                "R5_SCALE_ROOT must point at a new directory without vault/state: {}",
                root.display()
            );
            std::fs::create_dir_all(&root).unwrap();
            root
        }
        _ => {
            default_dir = tempfile::tempdir().unwrap();
            default_dir.path().to_path_buf()
        }
    };
    let mut config = MindSpaceConfig::for_paths(root.join("vault"), root.join("state"));
    config.enabled = true;
    // The product default scan guard is 10,000 files. A 20k stress probe can
    // explicitly raise the scan cap so the algorithmic scale result is
    // measured separately from the default bounded-truncation behavior.
    if let Ok(raw) = std::env::var("R5_SCALE_MAX_SCAN_FILES") {
        config.max_scan_files = raw
            .parse()
            .expect("R5_SCALE_MAX_SCAN_FILES must be a positive integer");
    }
    let space = init_space(&config, "R5 Scale", SpaceKind::Personal).unwrap();
    if config.vault_path.join("Home.md").exists() {
        std::fs::remove_file(config.vault_path.join("Home.md")).unwrap();
    }
    let now = now_utc_rfc3339();

    // Deterministic markdown corpus: 20 directories, CJK + ASCII terms, links.
    let gen_started = Instant::now();
    for index in 0..node_count {
        let dir_rel = format!("03-知识/set-{:02}", index % 20);
        let path = config
            .vault_path
            .join(&dir_rel)
            .join(format!("note-{index:05}.md"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, note_body(index)).unwrap();
    }
    let generate_ms = ms(gen_started);

    let open_started = Instant::now();
    let service = MindSpaceService::open_existing(&config, Some(&space.space_id)).unwrap();
    let open_ms = ms(open_started);

    let reconcile_started = Instant::now();
    let reconcile = service.reconcile().unwrap();
    let reconcile_ms = ms(reconcile_started);
    assert_eq!(reconcile.adopted, node_count, "{reconcile:?}");
    assert!(reconcile.index_synced, "{reconcile:?}");

    let mut nodes = service.list_nodes(false).unwrap();
    nodes.sort_by(|a, b| a.path.cmp(&b.path));
    assert_eq!(nodes.len(), node_count);

    // Add a second revision for 500 nodes (exercises revision/history scale).
    let revision_targets = node_count.min(500);
    for index in 0..revision_targets {
        let dir_rel = format!("03-知识/set-{:02}", index % 20);
        let path = config
            .vault_path
            .join(&dir_rel)
            .join(format!("note-{index:05}.md"));
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("\n续写 REVISION_TOKEN 第二版内容。\n");
        std::fs::write(&path, text).unwrap();
    }
    let revision_reconcile_started = Instant::now();
    let revision_reconcile = service.reconcile().unwrap();
    let revision_reconcile_ms = ms(revision_reconcile_started);
    assert_eq!(revision_reconcile.external_edits, revision_targets);
    // Refresh node revisions after the external edits so synthetic proposals
    // bind the current authoritative base revision.
    nodes = service.list_nodes(false).unwrap();
    nodes.sort_by(|a, b| a.path.cmp(&b.path));
    assert_eq!(nodes.len(), node_count);

    let seeded = seed_non_node_state(&service, &nodes, node_count, &now);

    let list_started = Instant::now();
    let listed = service.list_nodes(false).unwrap();
    let list_ms = ms(list_started);
    assert_eq!(listed.len(), node_count);

    // Search latency: unique terms, shared terms and CJK terms.
    let search_samples = node_count.min(200);
    let mut unique_latencies = Vec::new();
    for index in 0..search_samples {
        let query = format!("uniqterm{index:05}token");
        let started = Instant::now();
        let response = service.search(&query, &SearchOptions::default()).unwrap();
        unique_latencies.push(ms(started));
        assert_eq!(response.results.len(), 1, "query {query}");
    }
    let mut shared_latencies = Vec::new();
    for index in 0..search_samples.min(100) {
        let query = format!("commontoken{:03}shared", index % 50);
        let started = Instant::now();
        let response = service
            .search(
                &query,
                &SearchOptions {
                    limit: 20,
                    ..SearchOptions::default()
                },
            )
            .unwrap();
        shared_latencies.push(ms(started));
        assert_eq!(response.results.len(), 20);
    }
    let mut cjk_latencies = Vec::new();
    let mut cjk_correct = 0usize;
    for index in 0..20 {
        let query = format!("知识域{index}");
        let started = Instant::now();
        let response = service
            .search(
                &query,
                &SearchOptions {
                    limit: 50,
                    ..SearchOptions::default()
                },
            )
            .unwrap();
        cjk_latencies.push(ms(started));
        if !response.results.is_empty() {
            cjk_correct += 1;
        }
    }

    let mut recall_latencies = Vec::new();
    let mut recall_hits = 0usize;
    for index in 0..50.min(node_count) {
        let query = format!("uniqterm{index:05}token");
        let started = Instant::now();
        let result = service.recall(&query, 6, 4096, 8192).unwrap();
        recall_latencies.push(ms(started));
        if result
            .items
            .iter()
            .any(|item| item.path.contains(&format!("note-{index:05}")))
        {
            recall_hits += 1;
        }
    }
    assert_eq!(recall_hits, 50.min(node_count));

    let mut graph_latencies = Vec::new();
    for node in nodes.iter().take(20) {
        let started = Instant::now();
        let graph = service.graph(&node.node_id, 2).unwrap();
        graph_latencies.push(ms(started));
        assert!(!graph.nodes.is_empty());
    }

    // Proposal decision + commit latency on one prepared proposal.
    let pending = service
        .state()
        .list_proposals(
            &space.space_id,
            Some(leveler_mindspace::model::ProposalState::Pending),
        )
        .unwrap();
    assert!(!pending.is_empty());
    let proposal = pending[0].clone();
    let decide_started = Instant::now();
    decide_proposal(
        service.state(),
        &space.space_id,
        &proposal.proposal_id,
        &proposal.content_hash,
        DecisionAction::Approve,
        "usr_local",
        None,
        &now,
    )
    .unwrap();
    let decide_ms = ms(decide_started);
    let commit_started = Instant::now();
    let outcome = service.commit_proposal(&proposal.proposal_id).unwrap();
    let commit_ms = ms(commit_started);
    assert!(
        matches!(
            outcome,
            leveler_mindspace::proposal::CommitOutcome::Applied { .. }
        ),
        "{outcome:?}"
    );

    let unchanged_started = Instant::now();
    let unchanged = service.reconcile().unwrap();
    let unchanged_reconcile_ms = ms(unchanged_started);
    assert_eq!(unchanged.adopted, 0, "{unchanged:?}");

    let rebuild_started = Instant::now();
    let rebuild = service.rebuild_index().unwrap();
    let rebuild_ms = ms(rebuild_started);
    assert!(rebuild.indexed_nodes >= node_count);

    let file_len =
        |path: &std::path::Path| std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    let index_size =
        file_len(&config.index_db_path()) + file_len(&config.state_path.join("index.sqlite-wal"));
    let state_db_size = std::fs::metadata(config.state_db_path())
        .map(|meta| meta.len())
        .unwrap_or(0);
    let (vault_bytes, vault_files) = dir_size(&config.vault_path);
    let (state_bytes, state_files) = dir_size(&config.state_path);

    let report = serde_json::json!({
        "seed": SEED_LABEL,
        "space_id": space.space_id,
        "paths": {
            "vault": config.vault_path.display().to_string(),
            "state": config.state_path.display().to_string(),
            "index_db": config.index_db_path().display().to_string(),
        },
        "state_counts": {
            "nodes": service.state().count_nodes(&space.space_id).unwrap(),
            "relations": service.state().list_relations(&space.space_id).unwrap().len(),
            "sources": service.state().count_sources(&space.space_id).unwrap(),
            "revisions": service.state().count_revisions(&space.space_id).unwrap(),
        },
        "dataset": {
            "nodes": node_count,
            "relations": seeded.get("relations").copied().unwrap_or(0),
            "sources": seeded.get("sources").copied().unwrap_or(0),
            "revisions": service.state().count_revisions(&space.space_id).unwrap(),
            "observations": seeded.get("observations").copied().unwrap_or(0),
            "proposals": seeded.get("proposals").copied().unwrap_or(0),
            "attention_issues": seeded.get("attention_issues").copied().unwrap_or(0),
            "assets": seeded.get("assets").copied().unwrap_or(0),
            "extracted_chunks": seeded.get("extracted_chunks").copied().unwrap_or(0),
            "visual_ocr_chunks": seeded.get("visual_ocr_chunks").copied().unwrap_or(0),
            "tombstones": seeded.get("tombstones").copied().unwrap_or(0),
            "vault_files": vault_files,
        },
        "timings_ms": {
            "generate_corpus": generate_ms.round(),
            "open_existing": open_ms.round(),
            "initial_reconcile": reconcile_ms.round(),
            "incremental_100_edit_reconcile": revision_reconcile_ms.round(),
            "list_nodes": list_ms.round(),
            "unchanged_reconcile": unchanged_reconcile_ms.round(),
            "index_rebuild": rebuild_ms.round(),
            "proposal_decide": decide_ms.round(),
            "proposal_commit": commit_ms.round(),
        },
        "latency": {
            "search_unique": stats(unique_latencies),
            "search_shared": stats(shared_latencies),
            "search_cjk": stats(cjk_latencies),
            "recall": stats(recall_latencies),
            "graph_depth2": stats(graph_latencies),
        },
        "correctness": {
            "cjk_queries_nonempty": cjk_correct,
            "cjk_queries_total": 20,
            "recall_hits": recall_hits,
            "recall_queries": 50.min(node_count),
            "indexed_nodes_after_rebuild": rebuild.indexed_nodes,
        },
        "resources": {
            "current_rss_mb": current_rss_mb(),
            "state_db_bytes": state_db_size,
            "index_bytes": index_size,
            "vault_bytes": vault_bytes,
            "state_tree_bytes": state_bytes,
            "state_tree_files": state_files,
        },
        "environment": {
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "profile": if cfg!(debug_assertions) { "debug" } else { "release" },
            "code_version": env!("CARGO_PKG_VERSION"),
            "max_scan_files": config.max_scan_files,
        }
    });
    let text = serde_json::to_string_pretty(&report).unwrap();
    println!("{text}");
    if let Ok(out) = std::env::var("R5_SCALE_OUT") {
        if let Some(parent) = Path::new(&out).parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(out, text).unwrap();
    }
}
