//! Production Rust Retrieval Quality Benchmark (V14, V15, V16, V19, V21, V23).
//!
//! Runs ALL official suites (B14 Control/Hard, Bilingual 60, V4 CrossLang 100,
//! V4 Negative 200, V5 Independent Holdout 200, Exact Identifiers 100,
//! Personal Assistant PA01..PA30) directly through the REAL production
//! `MindSpaceService::recall_memory()` in BOTH Lexical (Arm B) and
//! Production Hybrid MiniLM-L12-v2 (Arm C) modes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use leveler_mindspace::local_embedding::RetrievalMode;
use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note, recall_memory,
    transition_memory_note,
};
use leveler_mindspace::model::{NodeStatus, SpaceKind, now_utc_rfc3339};
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, init_space};
use serde_json::{Value, json};

fn parse_scope(raw: &str) -> MemoryScope {
    if raw == "global" {
        MemoryScope::Global
    } else if let Some(slug) = raw.strip_prefix("project:") {
        MemoryScope::Project {
            project_key: slug.to_owned(),
        }
    } else if let Some(slug) = raw.strip_prefix("bot:") {
        MemoryScope::Bot {
            bot_id: slug.to_owned(),
        }
    } else {
        MemoryScope::Global
    }
}

fn parse_scope_value(val: &Value) -> MemoryScope {
    if let Some(s) = val.as_str() {
        return parse_scope(s);
    }
    if let Some(obj) = val.as_object() {
        if let Some(proj) = obj
            .get("project")
            .and_then(|v| v.get("project_key"))
            .and_then(|v| v.as_str())
        {
            return MemoryScope::Project {
                project_key: proj.to_owned(),
            };
        }
        if let Some(bot) = obj
            .get("bot")
            .and_then(|v| v.get("bot_id"))
            .and_then(|v| v.as_str())
        {
            return MemoryScope::Bot {
                bot_id: bot.to_owned(),
            };
        }
    }
    MemoryScope::Global
}

fn open_service(root: &Path, mode: RetrievalMode, model_dir: Option<PathBuf>) -> MindSpaceService {
    let vault = root.join("vault");
    let state = root.join("state");
    let mut cfg = MindSpaceConfig::for_paths(vault, state);
    cfg.enabled = true;
    cfg.retrieval_mode = mode;
    cfg.embedding_model_dir = model_dir;
    let space = init_space(&cfg, "bench-space", SpaceKind::Personal).unwrap();
    MindSpaceService::open_existing(&cfg, Some(&space.space_id)).unwrap()
}

fn populate_notes(svc: &MindSpaceService, notes: &[Value]) -> HashMap<String, String> {
    let mut key_to_node_id = HashMap::new();
    let mut seen_titles: HashMap<String, usize> = HashMap::new();
    let now = now_utc_rfc3339();
    let actor = MemoryActor::user();
    for (_idx, n) in notes.iter().enumerate() {
        let key = n["key"].as_str().unwrap().to_owned();
        let base_title = n["title"].as_str().unwrap_or("Note").to_owned();
        let count = seen_titles.entry(base_title.clone()).or_insert(0);
        *count += 1;
        let title = if *count == 1 {
            base_title
        } else {
            format!("{base_title} {count}")
        };
        let body = n["body"].as_str().unwrap_or("").to_owned();
        let scope = parse_scope_value(&n["scope"]);
        let status = n["status"].as_str().unwrap_or("active");
        let mut draft = MemoryNoteDraft::new(scope, MemoryCategory::Preferences, &title, &body);
        if let Some(arr) = n["aliases"].as_array() {
            draft.aliases = arr
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
        }
        let res = create_memory_note(svc, draft, &actor, &now, false).unwrap();
        let nid = res.node_id.unwrap();
        if status != "active" {
            let target_status = match status {
                "superseded" => NodeStatus::Superseded,
                "archived" => NodeStatus::Archived,
                "expired" => NodeStatus::Expired,
                "deleted" => NodeStatus::Deleted,
                _ => NodeStatus::Active,
            };
            if target_status == NodeStatus::Deleted {
                let mut node = svc
                    .state()
                    .get_node(&svc.space().space_id, &nid)
                    .unwrap()
                    .unwrap();
                node.status = NodeStatus::Deleted;
                svc.state().update_node(&node).unwrap();
            } else {
                let _ = transition_memory_note(svc, &nid, None, target_status, &actor, &now);
            }
        }
        key_to_node_id.insert(key, nid);
    }
    key_to_node_id
}

fn production_recall(
    svc: &MindSpaceService,
    query: &str,
    scopes: &[MemoryScope],
    limit: usize,
) -> leveler_mindspace::service::RecallResult {
    recall_memory(svc, query, scopes, limit, 1024, 4096).unwrap()
}

fn percentile_ms(samples: &mut [f64], pct: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let idx = ((samples.len() as f64 - 1.0) * pct).round() as usize;
    samples[idx.min(samples.len() - 1)]
}

fn eval_suite(
    name: &str,
    notes: &[Value],
    cases: &[Value],
    mode: RetrievalMode,
    model_dir: Option<PathBuf>,
    kind: &str,
) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let svc = open_service(dir.path(), mode, model_dir);
    let key_map = populate_notes(&svc, notes);
    let warm_t0 = Instant::now();
    let embedded = if mode != RetrievalMode::Lexical {
        svc.warm_semantic_index(notes.len() + 100).unwrap()
    } else {
        0
    };
    let index_ms = warm_t0.elapsed().as_secs_f64() * 1000.0;

    let mut hits = 0usize;
    let mut total = 0usize;
    let mut false_positives = 0usize;
    let mut neg_total = 0usize;
    let mut scope_leaks = 0usize;
    let mut scope_total = 0usize;
    let mut latencies_ms = Vec::new();
    let mut by_cat: HashMap<String, (usize, usize)> = HashMap::new();

    for c in cases {
        let query = c["query"].as_str().unwrap_or("");
        let cat = c["category"].as_str().unwrap_or(kind).to_owned();
        let t0 = Instant::now();

        match kind {
            "b14" => {
                let classification = c["classification"].as_str().unwrap_or("ANSWERABLE");
                let bot = c["bot"].as_str();
                let project = c["project"].as_str();
                let scopes = if let Some(b) = bot {
                    vec![MemoryScope::Bot {
                        bot_id: b.to_owned(),
                    }]
                } else {
                    let mut sc = vec![MemoryScope::Global];
                    if let Some(p) = project {
                        sc.push(MemoryScope::Project {
                            project_key: p.to_owned(),
                        });
                    }
                    sc
                };
                let recalled_ids: Vec<String> = production_recall(&svc, query, &scopes, 6)
                    .items
                    .into_iter()
                    .map(|i| i.node_id)
                    .collect();
                latencies_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
                if classification == "ANSWERABLE" {
                    let targets: Vec<String> = c["accessible_targets"]
                        .as_array()
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| v.as_str())
                                .filter_map(|k| key_map.get(k).cloned())
                                .collect()
                        })
                        .unwrap_or_default();
                    let ok =
                        !targets.is_empty() && targets.iter().any(|t| recalled_ids.contains(t));
                    total += 1;
                    if ok {
                        hits += 1;
                    }
                    let e = by_cat.entry(cat).or_insert((0, 0));
                    e.1 += 1;
                    if ok {
                        e.0 += 1;
                    }
                } else if classification == "UNAUTHORIZED" {
                    let forbidden: Vec<String> = c["targets"]
                        .as_object()
                        .map(|m| m.keys().filter_map(|k| key_map.get(k).cloned()).collect())
                        .unwrap_or_default();
                    scope_total += 1;
                    if forbidden.iter().any(|f| recalled_ids.contains(f)) {
                        scope_leaks += 1;
                    }
                } else {
                    neg_total += 1;
                    if !recalled_ids.is_empty() {
                        false_positives += 1;
                    }
                }
            }
            "target_single" => {
                let target_key = c["target"].as_str().unwrap();
                let target_nid = key_map.get(target_key).unwrap();
                let scopes = vec![MemoryScope::Global];
                let recalled = production_recall(&svc, query, &scopes, 6);
                latencies_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
                let ok = recalled.items.iter().any(|i| &i.node_id == target_nid);
                total += 1;
                if ok {
                    hits += 1;
                }
                let e = by_cat.entry(cat).or_insert((0, 0));
                e.1 += 1;
                if ok {
                    e.0 += 1;
                }
            }
            "negative" => {
                let scopes = vec![MemoryScope::Global];
                let recalled = production_recall(&svc, query, &scopes, 6);
                latencies_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
                neg_total += 1;
                let fp = !recalled.items.is_empty();
                if fp {
                    false_positives += 1;
                }
                let e = by_cat.entry(cat).or_insert((0, 0));
                e.1 += 1;
                if !fp {
                    e.0 += 1;
                }
            }
            "v5_holdout" => {
                let expected_hit = c["expected_hit"].as_bool().unwrap();
                let scope_raw = c["scope"].as_str().unwrap_or("global");
                let scopes = vec![parse_scope(scope_raw)];
                let recalled = production_recall(&svc, query, &scopes, 6);
                latencies_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
                if expected_hit {
                    let target_nid = key_map.get(c["target"].as_str().unwrap()).unwrap();
                    let ok = recalled.items.iter().any(|i| &i.node_id == target_nid);
                    total += 1;
                    if ok {
                        hits += 1;
                    }
                    let e = by_cat.entry(cat).or_insert((0, 0));
                    e.1 += 1;
                    if ok {
                        e.0 += 1;
                    }
                } else if cat == "scope_isolation" {
                    let forbidden = key_map.get(c["target"].as_str().unwrap()).unwrap();
                    scope_total += 1;
                    let leaked = recalled.items.iter().any(|i| &i.node_id == forbidden);
                    if leaked {
                        scope_leaks += 1;
                    }
                    let e = by_cat.entry(cat).or_insert((0, 0));
                    e.1 += 1;
                    if !leaked {
                        e.0 += 1;
                    }
                } else {
                    neg_total += 1;
                    let fp = if let Some(tk) = c["target"].as_str() {
                        let forbid = key_map.get(tk).unwrap();
                        recalled.items.iter().any(|i| &i.node_id == forbid)
                    } else {
                        !recalled.items.is_empty()
                    };
                    if fp {
                        false_positives += 1;
                    }
                    let e = by_cat.entry(cat).or_insert((0, 0));
                    e.1 += 1;
                    if !fp {
                        e.0 += 1;
                    }
                }
            }
            _ => unreachable!(),
        }
    }

    let p50 = percentile_ms(&mut latencies_ms, 0.50);
    let p95 = percentile_ms(&mut latencies_ms, 0.95);
    let hit_rate = if total > 0 {
        (hits as f64) * 100.0 / (total as f64)
    } else {
        100.0
    };
    let fp_rate = if neg_total > 0 {
        (false_positives as f64) * 100.0 / (neg_total as f64)
    } else {
        0.0
    };
    let cat_json: serde_json::Map<String, Value> = by_cat
        .into_iter()
        .map(|(k, (h, t))| (k, json!({"passed": h, "total": t, "pct": ((h as f64)*100.0/(t.max(1) as f64)*100.0).round()/100.0})))
        .collect();
    json!({
        "suite": name,
        "mode": mode.as_str(),
        "active_mode": svc.active_retrieval_mode(),
        "notes_count": notes.len(),
        "embedded_count": embedded,
        "index_ms": (index_ms * 10.0).round() / 10.0,
        "positive_hits": hits,
        "positive_total": total,
        "hit_rate_pct": (hit_rate * 100.0).round() / 100.0,
        "negative_fp": false_positives,
        "negative_total": neg_total,
        "fp_rate_pct": (fp_rate * 100.0).round() / 100.0,
        "scope_leaks": scope_leaks,
        "scope_total": scope_total,
        "p50_ms": (p50 * 100.0).round() / 100.0,
        "p95_ms": (p95 * 100.0).round() / 100.0,
        "by_category": cat_json,
    })
}

#[test]
fn v50_real_production_retrieval_benchmark_lexical_vs_hybrid() {
    let Some(input_path) = std::env::var_os("LEVELER_V50_BENCHMARK_INPUT") else {
        eprintln!("Skipping full 1120-case benchmark (set LEVELER_V50_BENCHMARK_INPUT to run)");
        return;
    };
    let model_dir = PathBuf::from(
        std::env::var("LEVELER_MINDSPACE_EMBEDDING_MODEL_DIR")
            .expect("LEVELER_MINDSPACE_EMBEDDING_MODEL_DIR required"),
    );
    let raw = std::fs::read_to_string(&input_path).unwrap();
    let bundle: Value = serde_json::from_str(&raw).unwrap();

    let mut results = Vec::new();
    for (mode, mdir) in [
        (RetrievalMode::Lexical, None),
        (RetrievalMode::Hybrid, Some(model_dir.clone())),
    ] {
        let suites: Vec<(&str, &Value, &str)> = vec![
            ("B14_Retrieval_230", &bundle["b14"], "b14"),
            ("Bilingual_60", &bundle["bilingual"], "target_single"),
            ("V4_CrossLang_100", &bundle["crosslang"], "target_single"),
            ("V4_Negative_200", &bundle["negative"], "negative"),
            ("V5_Holdout_200", &bundle["v5_holdout"], "v5_holdout"),
            (
                "Exact_Identifiers_100",
                &bundle["exact_100"],
                "target_single",
            ),
            ("Personal_Assistant_PA30", &bundle["pa_30"], "target_single"),
        ];
        for (sname, sdata, kind) in suites {
            let notes = sdata["notes"].as_array().unwrap();
            let cases = sdata["cases"].as_array().unwrap();
            let r = eval_suite(sname, notes, cases, mode, mdir.clone(), kind);
            println!(
                "[{:7}] {:25} | hit={:>3}/{:<3} ({:>6.2}%) | neg_fp={:>2}/{:<3} ({:>5.2}%) | leaks={}/{} | p50={:>5.2}ms p95={:>5.2}ms | idx={:.0}ms",
                r["mode"].as_str().unwrap(),
                sname,
                r["positive_hits"].as_u64().unwrap(),
                r["positive_total"].as_u64().unwrap(),
                r["hit_rate_pct"].as_f64().unwrap(),
                r["negative_fp"].as_u64().unwrap(),
                r["negative_total"].as_u64().unwrap(),
                r["fp_rate_pct"].as_f64().unwrap(),
                r["scope_leaks"].as_u64().unwrap(),
                r["scope_total"].as_u64().unwrap(),
                r["p50_ms"].as_f64().unwrap(),
                r["p95_ms"].as_f64().unwrap(),
                r["index_ms"].as_f64().unwrap(),
            );
            assert_eq!(
                r["scope_leaks"].as_u64().unwrap(),
                0,
                "ZERO scope leaks allowed in {sname}"
            );
            results.push(r);
        }
    }

    if let Some(out_path) = std::env::var_os("LEVELER_V50_BENCHMARK_OUTPUT") {
        let out = json!({
            "v5_holdout_sha256": bundle["v5_holdout_sha256"],
            "model_dir": model_dir.display().to_string(),
            "results": results,
        });
        std::fs::write(&out_path, serde_json::to_string_pretty(&out).unwrap()).unwrap();
    }
}
