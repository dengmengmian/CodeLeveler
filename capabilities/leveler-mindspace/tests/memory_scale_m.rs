//! MSM scale sample: 1,000 Markdown memory documents / 10,000 facts (M tier).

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
fn memory_scale_m_1000_documents_10000_facts_latency_and_rebuild() {
    let fx = common::fixture();
    let started = Instant::now();
    std::fs::create_dir_all(fx.config.vault_path.join("06-Memory/Preferences")).unwrap();
    for doc in 0..1000 {
        let mut body = format!("# Memory {doc:04}\n\n");
        for fact in 0..10 {
            body.push_str(&format!(
                "- Fact token{doc:04}f{fact} durable preference for project {doc}.\n"
            ));
        }
        let content = format!(
            "---\nmkp_version: 1\nmkp_type: memory\nmkp_title: Memory {doc:04}\nmkp_status: active\nmkp_trust: evidence_backed\n---\n{body}"
        );
        let relative = format!("06-Memory/Preferences/memory-{doc:04}.md");
        std::fs::write(fx.config.vault_path.join(&relative), &content).unwrap();
    }
    let service = common::service(&fx);
    let report = service.reconcile().unwrap();
    let cold = started.elapsed();
    assert_eq!(report.adopted, 1000, "{report:?}");
    assert_eq!(service.list_nodes(false).unwrap().len(), 1000);

    // Unchanged reconcile must stay cheap (no rewrite/re-index storm).
    let unchanged_started = Instant::now();
    let unchanged = service.reconcile().unwrap();
    let unchanged_elapsed = unchanged_started.elapsed();
    assert_eq!(unchanged.external_edits, 0, "{unchanged:?}");
    assert_eq!(unchanged.adopted, 0, "{unchanged:?}");

    let mut search_samples = Vec::new();
    let mut recall_samples = Vec::new();
    for i in 0..20u32 {
        let doc = (i * 49) % 1000;
        let fact = i % 10;
        let query = format!("token{doc:04}f{fact}");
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
        assert!(!hits.results.is_empty(), "query {query}");

        let t = Instant::now();
        let recalled = service
            .recall_filtered(&query, 5, 512, 4096, &|_| true)
            .unwrap();
        recall_samples.push(t.elapsed().as_micros());
        assert!(!recalled.items.is_empty(), "recall {query}");
    }
    search_samples.sort_unstable();
    recall_samples.sort_unstable();

    // Full rebuild stays bounded and the index still answers queries.
    let rebuild_started = Instant::now();
    service.rebuild_index().unwrap();
    let rebuild_elapsed = rebuild_started.elapsed();
    let hits = service
        .search(
            "token0773f5",
            &SearchOptions {
                limit: 5,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(!hits.results.is_empty());

    println!(
        "M_SCALE cold_ms={} unchanged_ms={} rebuild_ms={} search_p50_us={} search_p95_us={} search_max_us={} recall_p50_us={} recall_p95_us={} recall_max_us={}",
        cold.as_millis(),
        unchanged_elapsed.as_millis(),
        rebuild_elapsed.as_millis(),
        percentile(&search_samples, 0.5),
        percentile(&search_samples, 0.95),
        search_samples.last().copied().unwrap_or(0),
        percentile(&recall_samples, 0.5),
        percentile(&recall_samples, 0.95),
        recall_samples.last().copied().unwrap_or(0),
    );
}
