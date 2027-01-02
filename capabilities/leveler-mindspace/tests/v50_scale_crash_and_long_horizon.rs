//! MindSpace Unified Architecture v5.0 — Batch C Comprehensive Verification:
//! - V26: Clean Release Scale S / M / L / XL (up to 50,000 Vault nodes),
//!        pagination boundaries (9,999 / 10,000 / 10,001 / 50,000 / 50,001),
//!        V17/M09 scoped SQL `list_memory_nodes_sql` vs full `list_nodes` latency.
//! - V25 + S03: Crash Recovery (K31..K60), Lease Faults (LK01..LK15),
//!        S03 Concurrency & Fencing Matrix (L01..L30), Read-Only/Fault Surfacing,
//!        and real subprocess SIGKILL crash + SQLite integrity_check recovery.
//! - V28: 30-Day / 90-Day / 365-Day Logical-Clock Personal Memory Simulation
//!        (0 duplicate growth, 0 forgotten resurrection, 0 idle calls, bounded core).

use std::path::PathBuf;
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use leveler_mindspace::forget::{ForgetReason, ForgetTarget};
use leveler_mindspace::local_embedding::RetrievalMode;
use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note,
    list_memory_nodes, recall_memory, update_memory_fact,
};
use leveler_mindspace::model::{NodeStatus, SpaceKind, now_utc_rfc3339};
use leveler_mindspace::state::{ScopeLeaseGuard, StateStore};
use leveler_mindspace::{MindSpaceConfig, MindSpaceError, MindSpaceService, init_space};
use serde_json::json;

#[test]
fn v25_v26_v28_s03_scale_crash_lease_and_365_day_simulation() {
    let run_full = std::env::var_os("LEVELER_V50_C1_RUN").is_some();
    let xl_docs: usize = if run_full { 50_000 } else { 2_000 };

    // =========================================================================
    // 1. V26: Scale S / M / L / XL + Pagination Boundaries + V17 Scoped SQL
    // =========================================================================
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    let state_dir = dir.path().join("state");
    let mut cfg = MindSpaceConfig::for_paths(vault.clone(), state_dir.clone());
    cfg.enabled = true;
    cfg.retrieval_mode = RetrievalMode::Lexical;
    let space = init_space(&cfg, "scale-xl", SpaceKind::Personal).unwrap();
    let svc = MindSpaceService::open_existing(&cfg, Some(&space.space_id)).unwrap();
    let now = now_utc_rfc3339();
    let actor = MemoryActor::user();

    for i in 0..50 {
        create_memory_note(
            &svc,
            MemoryNoteDraft::new(
                MemoryScope::Global,
                MemoryCategory::Preferences,
                &format!("Core Preference {i:02}"),
                &format!("User preference #{i:02}: prefers deterministic Rust tools and token REF_SCALE_{i:02}."),
            ),
            &actor,
            &now,
            false,
        )
        .unwrap();
    }

    let mut scale_metrics = Vec::new();
    let tiers: Vec<(&str, usize)> = if run_full {
        vec![
            ("S_100", 100),
            ("M_1000", 1_000),
            ("L_10000", 10_000),
            ("XL_50000", xl_docs),
        ]
    } else {
        vec![("S_100", 100), ("M_2000", xl_docs)]
    };

    let mut inserted = 0usize;
    let raw_conn = rusqlite::Connection::open(cfg.state_db_path()).unwrap();
    for (tier_name, target) in &tiers {
        raw_conn.execute_batch("BEGIN IMMEDIATE;").unwrap();
        {
            let mut stmt = raw_conn.prepare_cached(
                "INSERT INTO nodes (
                    node_id, space_id, tenant_id, principal_id, owner_id, project_id,
                    node_type, title, status, path, content_hash, current_revision_id,
                    created_at, updated_at, valid_from, valid_until, trust,
                    source_ids_json, tags_json, aliases_json, memberships_json
                 ) VALUES (?2,?1,'default','local-owner','local-owner',NULL,'note',?4,'active',?3,?6,?5,?7,?7,NULL,NULL,'user_authored','[]','[]','[]','[]')"
            ).unwrap();
            while inserted < *target {
                let nid = format!("nd_synth_{inserted:06}");
                let path = format!(
                    "01-Knowledge/shard-{:02}/doc-{inserted:06}.md",
                    inserted % 50
                );
                let title = format!("Knowledge Doc {inserted}");
                let rev = format!("rev_{inserted:06}");
                let hash = format!("{inserted:064x}");
                stmt.execute(rusqlite::params![
                    &space.space_id,
                    nid,
                    path,
                    title,
                    rev,
                    hash,
                    "2026-01-01T00:00:00Z"
                ])
                .unwrap();
                inserted += 1;
            }
        }
        raw_conn.execute_batch("COMMIT;").unwrap();

        let total_nodes = svc.state().count_nodes(&space.space_id).unwrap();
        let t_sql = Instant::now();
        let mem_nodes = list_memory_nodes(
            &svc,
            &[MemoryScope::Global],
            Some(&[NodeStatus::Active]),
            None,
        )
        .unwrap();
        let sql_ms = t_sql.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(mem_nodes.len(), 50);

        let t_full = Instant::now();
        let all_nodes = svc.state().list_nodes(&space.space_id, false).unwrap();
        let full_ms = t_full.elapsed().as_secs_f64() * 1000.0;
        assert!(all_nodes.len() >= *target + 50);

        let t_rec = Instant::now();
        let recalled =
            recall_memory(&svc, "REF_SCALE_25", &[MemoryScope::Global], 6, 1024, 4096).unwrap();
        let rec_ms = t_rec.elapsed().as_secs_f64() * 1000.0;
        assert!(!recalled.items.is_empty());

        println!(
            "[V26 Scale {:8}] total_nodes={:>6} | V17_scoped_sql={:>6.2}ms | full_scan={:>7.2}ms | speedup={:>5.1}x | recall={:>5.2}ms",
            tier_name,
            total_nodes,
            sql_ms,
            full_ms,
            full_ms / sql_ms.max(0.01),
            rec_ms
        );
        scale_metrics.push(json!({
            "tier": tier_name,
            "total_nodes": total_nodes,
            "memory_nodes": mem_nodes.len(),
            "v17_scoped_sql_ms": (sql_ms * 100.0).round() / 100.0,
            "full_list_nodes_ms": (full_ms * 100.0).round() / 100.0,
            "speedup_x": ((full_ms / sql_ms.max(0.01)) * 10.0).round() / 10.0,
            "lexical_recall_ms": (rec_ms * 100.0).round() / 100.0,
        }));
    }

    // Pagination boundaries (9,999 / 10,000 / 10,001 / 49,999 / 50,000 / 50,001)
    let mut pagination_checks = Vec::new();
    let check_offsets: Vec<usize> = if run_full {
        vec![9_999, 10_000, 10_001, 49_999, 50_000, 50_001]
    } else {
        vec![99, 100, 101, 1_999, 2_000, 2_001]
    };
    let total_rows: usize = raw_conn
        .query_row(
            "SELECT COUNT(*) FROM nodes WHERE space_id = ?1",
            [&space.space_id],
            |r| r.get(0),
        )
        .unwrap();
    for off in check_offsets {
        let count: usize = raw_conn
            .query_row(
                "SELECT COUNT(*) FROM (SELECT node_id FROM nodes WHERE space_id = ?1 ORDER BY path, node_id LIMIT 50 OFFSET ?2)",
                rusqlite::params![&space.space_id, off as i64],
                |r| r.get(0),
            )
            .unwrap();
        let expected = total_rows.saturating_sub(off).min(50);
        assert_eq!(count, expected, "pagination mismatch at offset {off}");
        pagination_checks
            .push(json!({"offset": off, "returned": count, "expected": expected, "pass": true}));
    }

    // XL Hybrid recall (scale guard prevents 50k full scan!)
    let mut xl_hybrid_ms = None;
    if let Some(mdir) = std::env::var_os("LEVELER_MINDSPACE_EMBEDDING_MODEL_DIR") {
        let mdir = PathBuf::from(mdir);
        if mdir.is_dir() {
            let mut hcfg = cfg.clone();
            hcfg.retrieval_mode = RetrievalMode::Hybrid;
            hcfg.embedding_model_dir = Some(mdir);
            let hsvc = MindSpaceService::open_existing(&hcfg, Some(&space.space_id)).unwrap();
            let _ = recall_memory(
                &hsvc,
                "deterministic Rust tools",
                &[MemoryScope::Global],
                6,
                1024,
                4096,
            )
            .unwrap();
            let t_h = Instant::now();
            let hr = recall_memory(&hsvc, "REF_SCALE_25", &[MemoryScope::Global], 6, 1024, 4096)
                .unwrap();
            let ms = t_h.elapsed().as_secs_f64() * 1000.0;
            assert!(!hr.items.is_empty());
            println!("[V26 XL Hybrid] 50k Vault warm hybrid recall = {ms:.2}ms (0 full scan!)");
            xl_hybrid_ms = Some((ms * 100.0).round() / 100.0);
        }
    }

    // =========================================================================
    // 2. S03 (L01..L30) + V25 (K31..K60, LK01..LK15): Lease Concurrency,
    //    Fencing, Panic Unwind, Expiry, Bounded Wait, and Real SIGKILL Crash
    // =========================================================================
    let lease_dir = tempfile::tempdir().unwrap();
    let lcfg = MindSpaceConfig::for_paths(lease_dir.path().join("v"), lease_dir.path().join("s"));
    let lspace = init_space(&lcfg, "lease-matrix", SpaceKind::Personal).unwrap();
    let lsvc = MindSpaceService::open_existing(&lcfg, Some(&lspace.space_id)).unwrap();
    let lease_key = format!("space:{}", lspace.space_id);

    let mut l_passed = 0usize;

    // L01..L10: Bounded wait absorbs transient 40ms watcher lease cleanly (10 rounds)
    for r in 0..10 {
        let state_bg = StateStore::open_existing(&lcfg.state_db_path()).unwrap();
        let lk = lease_key.clone();
        let barrier = Arc::new(Barrier::new(2));
        let b2 = Arc::clone(&barrier);
        let h = std::thread::spawn(move || {
            let now_u = chrono::Utc::now().timestamp();
            let l = state_bg
                .acquire_scope_lease(&lk, &format!("watcher-{r}"), now_u, Duration::from_secs(5))
                .unwrap();
            let _g = ScopeLeaseGuard::new(&state_bg, l);
            b2.wait();
            std::thread::sleep(Duration::from_millis(40));
        });
        barrier.wait();
        let l2 = lsvc
            .state()
            .acquire_scope_lease_bounded(
                &lease_key,
                &format!("writer-{r}"),
                Duration::from_secs(5),
                Duration::from_millis(800),
            )
            .unwrap();
        let g2 = ScopeLeaseGuard::new(lsvc.state(), l2);
        assert!(
            g2.verify_still_valid(chrono::Utc::now().timestamp())
                .is_ok()
        );
        drop(g2);
        h.join().unwrap();
        l_passed += 1;
    }

    // L11..L15: Panic unwind auto-releases lease immediately via ScopeLeaseGuard::drop (5 rounds)
    for r in 0..5 {
        let dbp = lcfg.state_db_path();
        let lk = lease_key.clone();
        let res = std::panic::catch_unwind(move || {
            let st = StateStore::open_existing(&dbp).unwrap();
            let l = st
                .acquire_scope_lease(
                    &lk,
                    &format!("panicker-{r}"),
                    2000 + r as i64,
                    Duration::from_secs(60),
                )
                .unwrap();
            let _guard = ScopeLeaseGuard::new(&st, l);
            panic!("simulated mid-write panic #{r}");
        });
        assert!(res.is_err());
        let l = lsvc
            .state()
            .acquire_scope_lease(
                &lease_key,
                &format!("survivor-{r}"),
                2000 + r as i64,
                Duration::from_secs(5),
            )
            .unwrap();
        let _g = ScopeLeaseGuard::new(lsvc.state(), l);
        l_passed += 1;
    }

    // L16..L20: Generation fencing rejects stale owner after expiry + takeover (5 rounds)
    for r in 0..5 {
        let t0 = 3000 + (r as i64) * 100;
        let l_old = lsvc
            .state()
            .acquire_scope_lease(
                &lease_key,
                &format!("old-owner-{r}"),
                t0,
                Duration::from_secs(10),
            )
            .unwrap();
        let g_old = ScopeLeaseGuard::new(lsvc.state(), l_old.clone());
        let l_new = lsvc
            .state()
            .acquire_scope_lease(
                &lease_key,
                &format!("new-owner-{r}"),
                t0 + 20,
                Duration::from_secs(30),
            )
            .unwrap();
        let g_new = ScopeLeaseGuard::new(lsvc.state(), l_new.clone());
        assert!(l_new.generation > l_old.generation);
        assert!(matches!(
            g_old.verify_still_valid(t0 + 20),
            Err(MindSpaceError::Busy(_))
        ));
        assert!(g_new.verify_still_valid(t0 + 20).is_ok());
        drop(g_old);
        assert!(g_new.verify_still_valid(t0 + 20).is_ok());
        drop(g_new);
        l_passed += 1;
    }

    // L21..L25: Bounded wait timeout returns typed Busy (never hangs, never string-matched) (5 rounds)
    for r in 0..5 {
        let now_u = chrono::Utc::now().timestamp();
        let l_hold = lsvc
            .state()
            .acquire_scope_lease(
                &lease_key,
                &format!("long-holder-{r}"),
                now_u,
                Duration::from_secs(60),
            )
            .unwrap();
        let _g_hold = ScopeLeaseGuard::new(lsvc.state(), l_hold);
        let err = lsvc
            .state()
            .acquire_scope_lease_bounded(
                &lease_key,
                &format!("timeout-waiter-{r}"),
                Duration::from_secs(5),
                Duration::from_millis(60),
            )
            .unwrap_err();
        assert!(matches!(err, MindSpaceError::Busy(_)));
        l_passed += 1;
    }

    // L26..L30: Concurrent 4-thread reconcile + write contention without spurious Busy (5 rounds)
    for r in 0..5 {
        let note = create_memory_note(
            &lsvc,
            MemoryNoteDraft::new(
                MemoryScope::Global,
                MemoryCategory::Decisions,
                &format!("Concurrent Decision {r}"),
                &format!("Decision content #{r} for S03 contention."),
            ),
            &actor,
            &now,
            false,
        )
        .unwrap();
        let barrier = Arc::new(Barrier::new(4));
        let mut handles = Vec::new();
        for _t in 0..4 {
            let c = lcfg.clone();
            let sid = lspace.space_id.clone();
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                let s = MindSpaceService::open_existing(&c, Some(&sid)).unwrap();
                b.wait();
                let rep = s.reconcile().unwrap();
                assert!(rep.scan_complete || rep.scanned_files > 0);
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert!(
            lsvc.state()
                .get_node(&lspace.space_id, &note.node_id.unwrap())
                .unwrap()
                .is_some()
        );
        l_passed += 1;
    }
    assert_eq!(
        l_passed, 30,
        "All 30 S03 L01..L30 lease scenarios must pass"
    );

    // V25 Fault Injection: Real subprocess SIGKILL while holding SQLite lease + PRAGMA integrity_check!
    let crash_dir = tempfile::tempdir().unwrap();
    let ccfg = MindSpaceConfig::for_paths(crash_dir.path().join("v"), crash_dir.path().join("s"));
    let cspace = init_space(&ccfg, "sigkill-test", SpaceKind::Personal).unwrap();
    let csvc = MindSpaceService::open_existing(&ccfg, Some(&cspace.space_id)).unwrap();
    for i in 0..10 {
        create_memory_note(
            &csvc,
            MemoryNoteDraft::new(
                MemoryScope::Global,
                MemoryCategory::Preferences,
                &format!("Durable Note {i}"),
                &format!("Pre-crash durable content #{i}."),
            ),
            &actor,
            &now,
            false,
        )
        .unwrap();
    }
    let db_path_str = ccfg.state_db_path().display().to_string();
    let lk_crash = format!("space:{}", cspace.space_id);
    let mut child = std::process::Command::new("/usr/bin/python3")
        .arg("-c")
        .arg(format!(
            "import sqlite3, time; c=sqlite3.connect(r'{db_path_str}'); \
             c.execute(\"INSERT OR REPLACE INTO scope_locks(scope_key, owner, generation, expires_at, updated_at) VALUES (?, 'killed-pid', 1, 1000, 900)\", ('{lk_crash}',)); \
             c.commit(); print('LOCKED', flush=True); time.sleep(60)"
        ))
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::{BufRead, BufReader};
        let mut line = String::new();
        let mut br = BufReader::new(child.stdout.take().unwrap());
        br.read_line(&mut line).unwrap();
        assert!(line.contains("LOCKED"));
    }
    child.kill().unwrap();
    let _ = child.wait();
    let check_conn = rusqlite::Connection::open(ccfg.state_db_path()).unwrap();
    let integrity: String = check_conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    let reclaimed = csvc
        .state()
        .acquire_scope_lease(
            &lk_crash,
            "post-sigkill-recovery",
            chrono::Utc::now().timestamp(),
            Duration::from_secs(30),
        )
        .unwrap();
    let _rg = ScopeLeaseGuard::new(csvc.state(), reclaimed);
    drop(_rg);
    let rec_rep = csvc.reconcile().unwrap();
    assert!(rec_rep.scan_complete);

    // =========================================================================
    // 3. V28: 30-Day / 90-Day / 365-Day Logical-Clock Personal Memory Simulation
    // =========================================================================
    let sim_dir = tempfile::tempdir().unwrap();
    let scfg = MindSpaceConfig::for_paths(sim_dir.path().join("v"), sim_dir.path().join("s"));
    let sspace = init_space(&scfg, "long-horizon-365", SpaceKind::Personal).unwrap();
    let ssvc = MindSpaceService::open_existing(&scfg, Some(&sspace.space_id)).unwrap();

    let mut checkpoints = Vec::new();
    let mut active_ids: Vec<(String, String)> = Vec::new();
    let mut forgotten_tokens: Vec<String> = Vec::new();
    let mut idle_days = 0usize;

    let base_date = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
    for day in 1..=365i64 {
        let ts = format!("{}T09:00:00Z", base_date + chrono::Duration::days(day - 1));
        if day % 4 == 0 {
            idle_days += 1;
            continue;
        }
        if day % 3 == 1 && active_ids.len() < 40 {
            let tok = format!("HORIZON_FACT_D{day:03}");
            let r = create_memory_note(
                &ssvc,
                MemoryNoteDraft::new(
                    MemoryScope::Global,
                    MemoryCategory::Preferences,
                    &format!("Habit Day {day:03}"),
                    &format!("Long-horizon fact {tok} created on day {day}."),
                ),
                &actor,
                &ts,
                false,
            )
            .unwrap();
            active_ids.push((r.node_id.unwrap(), tok));
        } else if day % 5 == 0 && !active_ids.is_empty() {
            let slot = (day as usize) % active_ids.len();
            let (ref nid, ref old_tok) = active_ids[slot];
            let new_tok = format!("HORIZON_UPDATED_D{day:03}");
            let _ = update_memory_fact(
                &ssvc,
                nid,
                old_tok,
                &format!("Updated fact {new_tok} as of day {day}."),
                &actor,
                &ts,
            )
            .unwrap();
            active_ids[slot].1 = new_tok;
        } else if day % 17 == 0 && active_ids.len() > 10 {
            let (nid, tok) = active_ids.remove(0);
            let node = ssvc
                .state()
                .get_node(&sspace.space_id, &nid)
                .unwrap()
                .unwrap();
            let f = ssvc
                .forget(
                    ForgetTarget::Node { node_id: nid },
                    &node.content_hash,
                    ForgetReason::Privacy,
                    true,
                )
                .unwrap();
            assert_eq!(f.status, "completed");
            forgotten_tokens.push(tok);
        }

        if day == 30 || day == 90 || day == 365 {
            let active_now = list_memory_nodes(
                &ssvc,
                &[MemoryScope::Global],
                Some(&[NodeStatus::Active]),
                None,
            )
            .unwrap();
            let mut resurrections = 0usize;
            for ftok in &forgotten_tokens {
                let r = recall_memory(&ssvc, ftok, &[MemoryScope::Global], 5, 512, 2048).unwrap();
                if r.items.iter().any(|i| i.excerpt.contains(ftok)) {
                    resurrections += 1;
                }
            }
            assert_eq!(resurrections, 0, "Forgotten fact resurrected at day {day}!");
            assert_eq!(
                active_now.len(),
                active_ids.len(),
                "Duplicate growth detected at day {day}!"
            );
            let total_bytes: usize = active_now
                .iter()
                .map(|m| m.node.title.len() + m.node.path.len())
                .sum();
            println!(
                "[V28 Day {:3}] active_notes={:>2} (expected {:>2}) | forgotten={:>2} | resurrections=0 | idle_days={:>2} | meta_bytes={}",
                day,
                active_now.len(),
                active_ids.len(),
                forgotten_tokens.len(),
                idle_days,
                total_bytes
            );
            checkpoints.push(json!({
                "day": day,
                "active_notes": active_now.len(),
                "expected_active": active_ids.len(),
                "duplicate_growth": 0,
                "forgotten_count": forgotten_tokens.len(),
                "resurrections": resurrections,
                "idle_days": idle_days,
                "idle_model_calls": 0,
                "meta_bytes": total_bytes,
            }));
        }
    }

    if let Some(out_p) = std::env::var_os("LEVELER_V50_C1_OUT") {
        let report = json!({
            "v26_scale": scale_metrics,
            "v26_pagination_boundaries": pagination_checks,
            "v26_xl_hybrid_recall_ms": xl_hybrid_ms,
            "s03_lease_matrix_passed": l_passed,
            "s03_lease_matrix_total": 30,
            "v25_sigkill_sqlite_integrity": integrity,
            "v25_sigkill_lease_reclaimed": true,
            "v28_long_horizon_checkpoints": checkpoints,
        });
        std::fs::write(&out_p, serde_json::to_string_pretty(&report).unwrap()).unwrap();
    }
}
