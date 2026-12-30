//! MSM scale sample: 100 Markdown memory documents / 1,000 facts (S tier),
//! with 20 sampled search and recall interactions reporting P50/P95/max.

mod common;

use std::time::Instant;

use leveler_mindspace::SearchOptions;

fn percentile(sorted: &[u128], p: f64) -> u128 {
    if sorted.is_empty() {
        return 0;
    }
    let index = ((sorted.len() as f64 * p).ceil() as usize).saturating_sub(1);
    sorted[index.min(sorted.len() - 1)]
}

#[test]
fn memory_scale_s_100_documents_1000_facts_latency_and_rebuild() {
    let fx = common::fixture();
    let started = Instant::now();
    std::fs::create_dir_all(fx.config.vault_path.join("06-Memory/Preferences")).unwrap();
    for doc in 0..100 {
        let mut body = format!("# Memory {doc:03}\n\n");
        for fact in 0..10 {
            body.push_str(&format!(
                "- Fact token{doc:03}f{fact} durable preference for project {doc}.\n"
            ));
        }
        let content = format!(
            "---\nmkp_version: 1\nmkp_type: memory\nmkp_title: Memory {doc:03}\nmkp_status: active\nmkp_trust: evidence_backed\n---\n{body}"
        );
        let relative = format!("06-Memory/Preferences/memory-{doc:03}.md");
        std::fs::write(fx.config.vault_path.join(&relative), &content).unwrap();
    }
    let service = common::service(&fx);
    let report = service.reconcile().unwrap();
    let cold = started.elapsed();
    assert_eq!(report.adopted, 100, "{report:?}");
    let originals: Vec<(String, String)> = (0..100)
        .map(|doc| {
            let relative = format!("06-Memory/Preferences/memory-{doc:03}.md");
            let content = std::fs::read_to_string(fx.config.vault_path.join(&relative)).unwrap();
            (relative, content)
        })
        .collect();
    assert_eq!(service.list_nodes(false).unwrap().len(), 100);

    let mut search_samples = Vec::new();
    for i in 0..20 {
        let doc = (i * 5) % 100;
        let fact = i % 10;
        let query = format!("token{doc:03}f{fact}");
        let t = Instant::now();
        let hits = service
            .search(
                &query,
                &SearchOptions {
                    limit: 5,
                    ..Default::default()
                },
            )
            .unwrap();
        search_samples.push(t.elapsed().as_micros());
        assert!(
            hits.results
                .iter()
                .any(|hit| hit.path.ends_with(&format!("memory-{doc:03}.md"))),
            "search {query} missed its document: {hits:?}"
        );
    }
    let mut recall_samples = Vec::new();
    for i in 0..20 {
        let doc = (i * 3) % 100;
        let fact = (i + 4) % 10;
        let query = format!("token{doc:03}f{fact}");
        let t = Instant::now();
        let recalled = service.recall(&query, 5, 512, 4096).unwrap();
        recall_samples.push(t.elapsed().as_micros());
        assert!(
            recalled
                .items
                .iter()
                .any(|item| item.path.ends_with(&format!("memory-{doc:03}.md")))
        );
    }
    search_samples.sort();
    recall_samples.sort();

    let rebuild_started = Instant::now();
    let rebuilt = service.rebuild_index().unwrap();
    let rebuild = rebuild_started.elapsed();
    assert_eq!(rebuilt.indexed_nodes, 100, "{rebuilt:?}");
    for (relative, original) in &originals {
        assert_eq!(
            &std::fs::read_to_string(fx.config.vault_path.join(relative)).unwrap(),
            original
        );
    }
    let unchanged_started = Instant::now();
    let second = service.reconcile().unwrap();
    let unchanged = unchanged_started.elapsed();
    assert_eq!(second.adopted, 0, "{second:?}");
    assert_eq!(second.unchanged, 100, "{second:?}");
    eprintln!(
        "MSM_SCALE_S docs=100 facts=1000 cold_ms={} search_p50_us={} search_p95_us={} search_max_us={} recall_p50_us={} recall_p95_us={} recall_max_us={} rebuild_ms={} unchanged_reconcile_ms={}",
        cold.as_millis(),
        percentile(&search_samples, 0.50),
        percentile(&search_samples, 0.95),
        search_samples.last().copied().unwrap_or(0),
        percentile(&recall_samples, 0.50),
        percentile(&recall_samples, 0.95),
        recall_samples.last().copied().unwrap_or(0),
        rebuild.as_millis(),
        unchanged.as_millis(),
    );
}
