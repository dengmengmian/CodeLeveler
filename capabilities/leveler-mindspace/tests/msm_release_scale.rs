//! Run with scripts/msm_batch/resilience.py. Each tier gets its own release
//! process and Vault. Preserve the raw samples, not just the percentiles.
mod common;

use std::collections::BTreeMap;
use std::ffi::{c_char, c_int, c_uint, c_void};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use leveler_mindspace::files::{move_node, rename_node};
use leveler_mindspace::ids::deterministic_id;
use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note,
    forget_memory_note, recall_memory, transition_memory_note, update_memory_fact,
};
use leveler_mindspace::{ForgetReason, NodeStatus, SearchOptions, now_utc_rfc3339};
use rusqlite::{auto_extension, ffi};
use serde_json::{Value, json};

// Observe SQL in all service connections, including short-lived search handles.
// The callback never records SQL or bound data.
static READ: AtomicU64 = AtomicU64::new(0);
static WRITE: AtomicU64 = AtomicU64::new(0);
unsafe extern "C" fn count_sql(
    event: c_uint,
    _: *mut c_void,
    stmt: *mut c_void,
    _: *mut c_void,
) -> c_int {
    if event == ffi::SQLITE_TRACE_STMT as u32 && !stmt.is_null() {
        // SAFETY: SQLITE_TRACE_STMT supplies a live sqlite3_stmt for this callback.
        let counter = if unsafe { ffi::sqlite3_stmt_readonly(stmt.cast()) } != 0 {
            &READ
        } else {
            &WRITE
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }
    0
}

unsafe extern "C" fn install_trace(
    db: *mut ffi::sqlite3,
    _: *mut *mut c_char,
    _: *const ffi::sqlite3_api_routines,
) -> c_int {
    // SAFETY: SQLite invokes this on a live database and owns its lifetime.
    unsafe {
        ffi::sqlite3_trace_v2(
            db,
            ffi::SQLITE_TRACE_STMT as u32,
            Some(count_sql),
            std::ptr::null_mut(),
        )
    }
}

#[derive(Default)]
struct Metrics {
    times: BTreeMap<&'static str, Vec<f64>>,
    sql: BTreeMap<&'static str, [u64; 2]>,
}

impl Metrics {
    fn sample<R>(&mut self, name: &'static str, f: impl FnOnce() -> R) -> R {
        let read = READ.load(Ordering::Relaxed);
        let write = WRITE.load(Ordering::Relaxed);
        let start = Instant::now();
        let value = f();
        self.times
            .entry(name)
            .or_default()
            .push(start.elapsed().as_secs_f64() * 1000.);
        let sql = self.sql.entry(name).or_default();
        sql[0] += READ.load(Ordering::Relaxed) - read;
        sql[1] += WRITE.load(Ordering::Relaxed) - write;
        value
    }

    fn summary(&self) -> BTreeMap<&'static str, Value> {
        self.times
            .iter()
            .map(|(&name, samples)| {
                let mut values = samples.clone();
                values.sort_by(f64::total_cmp);
                let n = values.len();
                let nth = |p: usize| values[(n * p).div_ceil(100) - 1];
                let [reads, writes] = self.sql[name];
                (
                    name,
                    json!({"count":n,"min_ms":values[0],"max_ms":values[n-1],
                "mean_ms":values.iter().sum::<f64>() / n as f64,
                "p50_ms":nth(50),"p95_ms":nth(95),"p99_ms":nth(99),
                "sql_statements":reads+writes,"sql_readonly":reads,"sql_write_capable":writes}),
                )
            })
            .collect()
    }
}

fn size(path: &Path) -> u64 {
    if path.is_file() {
        return path.metadata().unwrap().len();
    }
    fs::read_dir(path)
        .unwrap()
        .map(|e| size(&e.unwrap().path()))
        .sum()
}

fn rel(i: usize) -> String {
    format!("06-Memory/Preferences/memory-{i:05}.md")
}

fn seed(fx: &common::Fixture, docs: usize) {
    fs::create_dir_all(fx.config.vault_path.join("06-Memory/Preferences")).unwrap();
    for i in 0..docs {
        let id = deterministic_id("nd", "msm-scale-v1", &(i as u64).to_le_bytes()).unwrap();
        // Only two evidence-backed notes are eligible for the incremental
        // Dream pass. The rest model a large user-maintained vault.
        let trust = if i < 2 {
            "evidence_backed"
        } else {
            "user_authored"
        };
        let sid = &fx.space.space_id;
        let mut text = format!(
            "---\nmkp_version: 1\nmkp_space: {sid}\nmkp_node: {id}\nmkp_type: memory\nmkp_title: Dataset{i:05}\nmkp_status: active\nmkp_trust: {trust}\n---\n# Ledger\n\n"
        );
        for f in 0..10 {
            text.push_str(&format!(
                "- Account{i:05}line{f} 记录 project{i:05} durable preference shared{}\n",
                i % 10
            ));
        }
        fs::write(fx.config.vault_path.join(rel(i)), text).unwrap();
    }
}

#[test]
#[ignore = "release benchmark, up to 50k files"]
fn measure_vault() {
    assert!(
        !std::hint::black_box(cfg!(debug_assertions)),
        "requires --release"
    );
    let tier = std::env::var("MSM_SCALE_TIER").unwrap();
    let docs = match tier.as_str() {
        "S" => 100,
        "M" => 1_000,
        "L" => 10_000,
        "XL" => 50_000,
        _ => panic!("invalid tier"),
    };
    // SAFETY: the test process only opens synthetic databases. The initializer
    // attaches a counter, never closes a database or opens another connection.
    unsafe { auto_extension::register_auto_extension(install_trace).unwrap() };
    let mut fx = common::fixture();
    fx.config.max_scan_files = fx.config.max_scan_files.max(docs + 32);
    fx.config.max_scan_entries = fx.config.max_scan_entries.max(2 * docs + 128);
    let mut m = Metrics::default();
    m.sample("generate", || seed(&fx, docs));
    let service = m.sample("cold_open", || common::service(&fx));
    let first = m.sample("first_reconcile", || service.reconcile().unwrap());
    assert_eq!(first.adopted_existing_identity, docs, "{first:?}");
    assert!(!first.truncated && first.index_synced);
    assert_eq!(
        service.state().count_nodes(&fx.space.space_id).unwrap(),
        docs
    );
    eprintln!("MSM_TIER {tier} indexed {docs} files");
    drop(service);
    let s = m.sample("warm_open", || common::service(&fx));
    let same = m.sample("unchanged_reconcile", || s.reconcile().unwrap());
    assert_eq!(same.unchanged, docs);
    assert_eq!(same.external_edits, 0);
    assert!(same.index_synced);
    // No per-document SQL maintenance for an unchanged, edge-free Vault.
    let [reads, writes] = m.sql["unchanged_reconcile"];
    assert!(
        reads + writes < 100,
        "unbounded SQL count: {reads} + {writes}"
    );
    let unchanged_event = m.sample("watcher_unchanged", || {
        s.try_reconcile_changed_path(&rel(0)).unwrap().unwrap()
    });
    assert_eq!(
        (unchanged_event.scanned_files, unchanged_event.unchanged),
        (1, 1)
    );
    let search = |q: &str| {
        s.search(
            q,
            &SearchOptions {
                limit: 5,
                ..Default::default()
            },
        )
        .unwrap()
    };
    let recall = |q: &str| recall_memory(&s, q, &[MemoryScope::Global], 5, 1024, 4096).unwrap();
    for j in 0..30 {
        let i = (docs - 1) * j / 29;
        let q = format!("Account{i:05}line{}", j % 10);
        let path = rel(i);
        let hits = m.sample("title_search", || search(&format!("Dataset{i:05}")));
        assert!(hits.results.iter().any(|h| h.path == path));
        let hits = m.sample("fulltext_search", || search(&q));
        assert!(hits.results.iter().any(|h| h.path == path));
        let hits = m.sample("long_query", || {
            search(&format!(
                "{q} project{i:05} durable preference shared{}",
                i % 10
            ))
        });
        assert!(hits.results.iter().any(|h| h.path == path));
        let hits = m.sample("multilingual", || search(&format!("{q} 记录")));
        assert!(hits.results.iter().any(|h| h.path == path));
        assert!(
            m.sample("negative", || search(&format!("Absent{i:05}")))
                .results
                .is_empty()
        );
        let page = m.sample("pagination", || {
            s.search(
                &format!("shared{}", i % 10),
                &SearchOptions {
                    limit: 3,
                    offset: 4,
                    ..Default::default()
                },
            )
            .unwrap()
        });
        assert_eq!(page.results.len(), 3);
        let candidates = m.sample("candidate_rank", || {
            s.retrieve_candidates(&q, 5, &|_| true).unwrap()
        });
        assert!(candidates.iter().any(|h| h.path == path));
        let result = m.sample("recall", || recall(&q));
        assert!(result.total_bytes <= 4096 && result.items.iter().any(|h| h.path == path));
        let denied = m.sample("scope_filter", || {
            recall_memory(
                &s,
                &q,
                &[MemoryScope::Project {
                    project_key: "foreign".into(),
                }],
                5,
                512,
                4096,
            )
            .unwrap()
        });
        assert!(denied.items.is_empty());
        let (bytes, hash) = m.sample("detail", || {
            let n = s.get_node(&path).unwrap();
            let detail = s.vault().read_node_file(&n.path).unwrap();
            assert_eq!(n.content_hash, detail.1);
            detail
        });
        assert!(!hash.is_empty());
        let content = std::str::from_utf8(&bytes).unwrap();
        let fact = m.sample("fact_lookup", || {
            let result = recall(&q);
            result.items.into_iter().find_map(|item| {
                item.excerpt
                    .lines()
                    .find(|line| line.contains(&q))
                    .map(str::to_owned)
            })
        });
        assert!(content.lines().any(|line| Some(line) == fact.as_deref()));
    }
    let metrics = m.summary();
    eprintln!(
        "MSM_TIER {tier} search p95 {} recall p95 {}",
        metrics["fulltext_search"]["p95_ms"], metrics["recall"]["p95_ms"]
    );
    let mut scanned = BTreeMap::new();
    for (label, count) in [("external_single", 1), ("external_batch", 16)] {
        m.sample("external_edit", || {
            for i in 0..count {
                let path = fx.config.vault_path.join(rel(i));
                let mut text = fs::read_to_string(&path).unwrap();
                text.push_str(&format!("\n{label}{i}\n"));
                fs::write(path, text).unwrap();
            }
        });
        let changes = m.sample(label, || {
            if count == 1 {
                s.try_reconcile_changed_path(&rel(0)).unwrap().unwrap()
            } else {
                s.reconcile().unwrap()
            }
        });
        scanned.insert(label, changes.scanned_files);
        assert_eq!(changes.scanned_files, if count == 1 { 1 } else { docs });
        assert_eq!(changes.external_edits, count);
        assert!(changes.index_synced);
        assert!(
            search(&format!("{label}0"))
                .results
                .iter()
                .any(|h| h.path == rel(0))
        );
    }

    let actor = MemoryActor::user();
    let now = now_utc_rfc3339();
    let note = m.sample("remember", || {
        create_memory_note(
            &s,
            MemoryNoteDraft::new(
                MemoryScope::Global,
                MemoryCategory::General,
                "Benchmark note",
                "- copperhat\n- bluebox",
            ),
            &actor,
            &now,
            false,
        )
        .unwrap()
    });
    assert!(note.applied());
    let id = note.node_id.unwrap();
    let update = m.sample("correct", || {
        update_memory_fact(&s, &id, "copperhat", "silverhat", &actor, &now).unwrap()
    });
    assert!(update.applied() && recall("copperhat").items.is_empty());
    for (name, status) in [
        ("archive", NodeStatus::Archived),
        ("restore", NodeStatus::Active),
    ] {
        let moved = m.sample(name, || {
            transition_memory_note(&s, &id, None, status, &actor, &now).unwrap()
        });
        assert!(moved.applied());
        assert_eq!(s.get_node(&id).unwrap().status, status);
        assert_eq!(
            recall("silverhat").items.is_empty(),
            status == NodeStatus::Archived
        );
    }
    let principal = s.principal_id();
    let rename = m.sample("rename", || {
        rename_node(&s, &id, "Ledger sample", None, None, principal, None).unwrap()
    });
    assert_eq!(rename.status, "applied");
    let mv = m.sample("move", || {
        move_node(
            &s,
            &id,
            "06-Memory/Preferences",
            None,
            None,
            principal,
            None,
        )
        .unwrap()
    });
    assert_eq!(mv.status, "applied");
    assert!(
        s.get_node(&id)
            .unwrap()
            .path
            .starts_with("06-Memory/Preferences/")
    );
    m.sample("forget", || {
        forget_memory_note(&s, &id, None, &actor, ForgetReason::UserRequest).unwrap()
    });
    assert!(recall("silverhat").items.is_empty());
    let rebuilt = m.sample("full_rebuild", || s.rebuild_index().unwrap());
    assert_eq!(rebuilt.indexed_nodes, docs);
    drop(s);
    let recovered = m.sample("recovery_open", || common::service(&fx));
    let reply = recovered
        .recall("Account00000line0", 5, 1024, 4096)
        .unwrap();
    assert!(reply.items.iter().any(|h| h.path == rel(0)));
    assert!(
        recovered
            .recall("silverhat", 5, 1024, 4096)
            .unwrap()
            .items
            .is_empty()
    );
    let db = rusqlite::Connection::open_with_flags(
        fx.config.state_db_path(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let events: u64 = db
        .query_row("SELECT count(*) FROM audit_log", [], |r| r.get(0))
        .unwrap();
    assert!(events > 0 && READ.load(Ordering::Relaxed) > 0 && WRITE.load(Ordering::Relaxed) > 0);
    let mut result = json!({
        "tier":tier, "documents":docs, "facts":docs*10, "max_scan_files":fx.config.max_scan_files,
        "summary":m.summary(),"samples_ms":m.times,"events":events,
        "vault_bytes":size(&fx.config.vault_path), "index_bytes":size(&fx.config.index_db_path()),
        "state_bytes":size(&fx.config.state_path),"fixture_bytes":size(fx.dir.path()),
        "ipc":"in_process", "unchanged_files":same.unchanged, "unchanged_scanned":same.scanned_files,
        "watcher_unchanged_scanned": unchanged_event.scanned_files, "external_scanned":scanned
    });
    drop(db);
    drop(recovered);
    if let Some(root) = std::env::var_os("MSM_SCALE_RETAIN_FOR_DREAM") {
        let root = Path::new(&root).canonicalize().unwrap();
        assert_eq!(
            fx.dir.path().canonicalize().unwrap().parent(),
            Some(root.as_path())
        );
        result["fixture_name"] = json!(fx.dir.path().file_name().unwrap().to_str().unwrap());
        result["space_id"] = json!(fx.space.space_id);
        // Ownership passes to the Python runner's enclosing TemporaryDirectory.
        let _ = fx.dir.keep();
    }
    println!("MSM_SCALE {result}");
    assert!(auto_extension::cancel_auto_extension(install_trace));
}

/// R09: the shipped default configuration must fully index Vaults larger than
/// the 10,000-file per-reconcile page budget without losing or deleting files.
#[test]
#[ignore = "release scale benchmark; set MSM_SCAN_DOCS to 10001, 50000 or 50001"]
fn default_config_scan_completeness() {
    assert!(
        !std::hint::black_box(cfg!(debug_assertions)),
        "requires --release"
    );
    let docs: usize = std::env::var("MSM_SCAN_DOCS")
        .expect("MSM_SCAN_DOCS")
        .parse()
        .unwrap();
    let mut fx = common::fixture();
    assert_eq!(
        fx.config.max_scan_files, 10_000,
        "shipped default page budget"
    );
    assert_eq!(fx.config.max_scan_entries, 100_000);
    seed(&fx, docs);
    let service = common::service(&fx);

    let mut pages = 0usize;
    let mut total_scanned = 0usize;
    let mut completed = false;
    let mut m = Metrics::default();
    loop {
        pages += 1;
        let report = m.sample("reconcile_page", || service.reconcile().unwrap());
        total_scanned += report.scanned_files;
        assert_eq!(
            report.deleted, 0,
            "no false deletion during paging: {report:?}"
        );
        if report.scan_complete {
            completed = true;
            break;
        }
        assert!(pages <= 12, "pagination did not converge: {report:?}");
    }
    assert!(completed, "default config never completed the scan");
    assert_eq!(
        service.state().count_nodes(&fx.space.space_id).unwrap(),
        docs,
        "every file adopted exactly once (pages={pages}, scanned={total_scanned})"
    );
    let tail = rel(docs - 1);
    let hits = m.sample("tail_search", || {
        service
            .search(
                &format!("Account{:05}line0", docs - 1),
                &SearchOptions {
                    limit: 5,
                    ..Default::default()
                },
            )
            .unwrap()
    });
    assert!(
        hits.results.iter().any(|hit| hit.path == tail),
        "tail file beyond the default page budget missing from the index"
    );
    let recalled = recall_memory(
        &service,
        &format!("Account{:05}line0", docs - 1),
        &[MemoryScope::Global],
        5,
        1024,
        4096,
    )
    .unwrap();
    assert!(
        recalled.items.iter().any(|item| item.path == tail),
        "tail file not recallable: {recalled:?}"
    );
    // A second full pass is unchanged and does not delete anything either.
    let mut pass = 0usize;
    loop {
        pass += 1;
        let report = service.reconcile().unwrap();
        assert_eq!(report.deleted, 0, "{report:?}");
        if report.scan_complete {
            break;
        }
        assert!(pass <= 12, "second pass did not converge");
    }
    assert_eq!(
        service.state().count_nodes(&fx.space.space_id).unwrap(),
        docs
    );
    eprintln!(
        "MSM_SCAN {}",
        json!({
            "documents": docs,
            "pages": pages,
            "scanned": total_scanned,
            "max_scan_files": fx.config.max_scan_files,
            "metrics": m.summary(),
        })
    );
}
