//! MindSpace Unified Architecture v5.0 — Batch A & S03 deterministic invariants:
//! - M02 / V06 / V12: managed forget atomically purges residual SQLite
//!   `observations` rows alongside tombstones and normalized-text fingerprints.
//! - S03 / L01–L30: `ScopeLeaseGuard` RAII release (normal, error, panic),
//!   generation fencing (`renew_scope_lease` / `verify_still_valid`), stale-owner
//!   commit rejection, and 50-round concurrent lease contention.

use std::sync::{Arc, Barrier};
use std::time::Duration;

use leveler_mindspace::forget::{ForgetReason, ForgetTarget, forget};
use leveler_mindspace::ids::new_id;
use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note,
};
use leveler_mindspace::model::{
    Observation, ObservationKind, ObservationStatus, SpaceKind, now_utc_rfc3339,
};
use leveler_mindspace::state::ScopeLeaseGuard;
use leveler_mindspace::{MindSpaceConfig, MindSpaceError, MindSpaceService, init_space};

fn init_test_space(dir: &tempfile::TempDir) -> (MindSpaceConfig, MindSpaceService) {
    let config = MindSpaceConfig::for_paths(dir.path().join("vault"), dir.path().join("state"));
    let report = init_space(&config, "v5-test", SpaceKind::Personal).expect("init space");
    let service =
        MindSpaceService::open_existing(&config, Some(&report.space_id)).expect("open space");
    (config, service)
}

#[test]
fn m02_forget_purges_residual_sqlite_observations_atomically() {
    let dir = tempfile::tempdir().unwrap();
    let (_config, service) = init_test_space(&dir);
    let space_id = service.space().space_id.clone();
    let now = now_utc_rfc3339();
    let actor = MemoryActor::user();

    let secret_fact = "User private medical reminder: clinic appointment on Tuesday at 14:30";
    let draft = MemoryNoteDraft::new(
        MemoryScope::Global,
        MemoryCategory::General,
        "Medical reminder",
        secret_fact,
    );
    let created = create_memory_note(&service, draft, &actor, &now, false).unwrap();
    assert_eq!(created.status, "applied");
    let node_id = created.node_id.expect("node_id");
    let node = service
        .state()
        .get_node(&space_id, &node_id)
        .unwrap()
        .unwrap();

    // Seed a legacy residual SQLite observation holding the same plaintext.
    let obs = Observation {
        schema_version: 1,
        observation_id: new_id("obs").unwrap(),
        space_id: space_id.clone(),
        source_id: None,
        kind: ObservationKind::User,
        statement: secret_fact.to_owned(),
        body: Some(secret_fact.to_owned()),
        topic_hint: Some("Health".to_owned()),
        keywords: vec!["clinic".to_owned()],
        aliases: vec![],
        status: ObservationStatus::Pending,
        content_hash: leveler_mindspace::exchange::hash_bytes(secret_fact.as_bytes()),
        created_at: now.clone(),
        consumed_by_operation: None,
        origin: serde_json::json!({"legacy": true}),
    };
    service.state().insert_observation(&obs).unwrap();
    assert_eq!(
        service
            .state()
            .list_observations(&space_id, None)
            .unwrap()
            .len(),
        1
    );

    // Forget the Vault note: Vault file AND residual SQLite observation must both vanish.
    let outcome = forget(
        service.state(),
        service.vault(),
        service.blobs(),
        None,
        &space_id,
        ForgetTarget::Node {
            node_id: node.node_id.clone(),
        },
        &node.content_hash,
        ForgetReason::Privacy,
        true,
        "test-owner",
        Duration::from_secs(30),
        chrono::Utc::now().timestamp(),
        &now,
    )
    .unwrap();
    assert_eq!(outcome.status, "completed");
    assert!(
        service
            .state()
            .list_observations(&space_id, None)
            .unwrap()
            .is_empty(),
        "managed forget must leave zero plaintext SQLite observations behind (M02)"
    );
    assert!(
        service
            .state()
            .get_node(&space_id, &node_id)
            .unwrap()
            .is_none()
    );
}

#[test]
fn s03_scope_lease_guard_fencing_stale_owner_and_panic_release() {
    let dir = tempfile::tempdir().unwrap();
    let (_config, service) = init_test_space(&dir);
    let state = service.state();
    let key = "space:fencing-test";

    // 1. Panic unwind must release lease via ScopeLeaseGuard::drop (no orphan lease).
    let state_path = dir.path().join("state/state.db");
    let panic_res = std::panic::catch_unwind(|| {
        let s = leveler_mindspace::StateStore::open_existing(&state_path).unwrap();
        let lease = s
            .acquire_scope_lease(key, "owner-panic", 1000, Duration::from_secs(60))
            .unwrap();
        let _guard = ScopeLeaseGuard::new(&s, lease);
        panic!("simulated crash before release");
    });
    assert!(panic_res.is_err());

    // Immediately acquirable by a new owner without waiting for TTL!
    let l1 = state
        .acquire_scope_lease(key, "owner-1", 1001, Duration::from_secs(10))
        .unwrap();
    assert!(
        state
            .renew_scope_lease(key, "owner-1", l1.generation, 1005, Duration::from_secs(10))
            .unwrap()
    );

    // 2. After expiry at t=1020, owner-2 takes over with generation+1; stale owner-1 is fenced!
    let l2 = state
        .acquire_scope_lease(key, "owner-2", 1020, Duration::from_secs(30))
        .unwrap();
    assert!(l2.generation > l1.generation);
    assert!(
        !state
            .renew_scope_lease(key, "owner-1", l1.generation, 1021, Duration::from_secs(30))
            .unwrap()
    );
    let g1 = ScopeLeaseGuard::new(state, l1);
    assert!(
        matches!(g1.verify_still_valid(1021), Err(MindSpaceError::Busy(_))),
        "stale owner must fail fencing check after takeover"
    );
    drop(g1); // must NOT release owner-2's newer generation!
    assert!(
        state
            .validate_scope_lease(key, "owner-2", l2.generation, 1022)
            .unwrap()
    );
    let _ = state.release_scope_lease(key, "owner-2", l2.generation);
}

#[test]
fn s03_concurrent_reconcile_and_lease_contention_50_rounds() {
    let dir = tempfile::tempdir().unwrap();
    let (config, _service) = init_test_space(&dir);
    let cfg = Arc::new(config);

    // 50 concurrent barrier-synchronized rounds across 2 threads calling service.reconcile()
    // simultaneously on the same Space — bounded contention wait guarantees 0 spurious Busy!
    for round in 0..50 {
        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let b = Arc::clone(&barrier);
            let c = Arc::clone(&cfg);
            handles.push(std::thread::spawn(move || {
                let svc = MindSpaceService::open_existing(&c, None).unwrap();
                b.wait();
                svc.reconcile()
            }));
        }
        for h in handles {
            let res = h.join().expect("thread join");
            assert!(res.is_ok(), "round {round} hit unexpected error: {res:?}");
        }
    }
}
