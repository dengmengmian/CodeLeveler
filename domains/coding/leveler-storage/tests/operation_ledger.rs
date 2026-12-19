use leveler_core::{BootId, OwnerEpoch, OwnershipToken, RuntimeId, SessionId, TurnId, now};
use leveler_storage::{
    Database, OwnershipStore, TaskStore, TerminalRepository, TurnRepository, TurnStore,
    operation::{
        DispatchClaim, OperationError, OperationKey, OperationOutcome, OperationResult,
        OperationState, OperationStore,
    },
};

async fn operation_schema(path: &std::path::Path) -> String {
    let options = sqlx::sqlite::SqliteConnectOptions::new().filename(path);
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .connect_with(options)
        .await
        .unwrap();
    sqlx::query_scalar("SELECT sql FROM sqlite_master WHERE name='operations'")
        .fetch_optional(&pool)
        .await
        .unwrap()
        .expect("the operation ledger is durable schema")
}

#[tokio::test]
async fn runtime_opens_with_an_operation_ledger() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("runtime.sqlite");
    Database::connect_runtime(&path).await.unwrap();
    assert!(operation_schema(&path).await.contains("dispatched_at"));
}

#[cfg(feature = "coding")]
#[tokio::test]
async fn coding_and_runtime_share_the_operation_ledger_with_a_standalone_result_binding() {
    let dir = tempfile::tempdir().unwrap();
    let coding = dir.path().join("coding.sqlite");
    let runtime = dir.path().join("runtime.sqlite");
    let db = Database::connect(&coding).await.unwrap();
    Database::connect_runtime(&runtime).await.unwrap();
    let runtime_schema = operation_schema(&runtime).await;
    let result_binding = ", transcript_ordinal INTEGER\n    CHECK (transcript_ordinal IS NULL OR transcript_ordinal >= 0)";
    assert!(runtime_schema.contains(result_binding));
    assert_eq!(
        operation_schema(&coding).await,
        runtime_schema.replacen(result_binding, "", 1)
    );
    let record = leveler_storage::SessionRecord::new("/fixture", "goal", "fixture/model", now());
    leveler_storage::SessionRepository::new(&db)
        .create(&record)
        .await
        .unwrap();
    let session = SessionId::new(record.id);
    db.ensure_for_session(&session, now()).await.unwrap();
    let token = acquire(&db, &session, "coding-boot").await;
    let turn_id = turn(&db, &token, &session).await;
    let operation = key(&session, &turn_id, "coding-claim");
    db.prepare(&token, &operation).await.unwrap();
    let outcome = OperationResult {
        outcome: OperationOutcome::Executed,
        evidence: "process-exit:7".into(),
    };
    assert!(matches!(
        db.settle(&token, &operation, &outcome).await,
        Err(OperationError::InvalidTransition)
    ));
    assert_eq!(
        db.begin_dispatch(&token, &operation).await.unwrap(),
        DispatchClaim::Acquired
    );
    db.settle(&token, &operation, &outcome).await.unwrap();
    drop(db);

    let reopened = Database::connect(&coding).await.unwrap();
    let row = reopened
        .get(&session, &operation.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, OperationState::Settled(outcome));
}

async fn acquire(db: &Database, session: &SessionId, boot: &str) -> OwnershipToken {
    let task = db.task_for_session(session).await.unwrap().unwrap();
    let owner = db.current(&task).await.unwrap().unwrap();
    db.acquire(
        &task,
        &RuntimeId::new("test-runtime"),
        &BootId::new(boot),
        owner.epoch,
    )
    .await
    .unwrap()
}

async fn turn(db: &Database, token: &OwnershipToken, session: &SessionId) -> TurnId {
    TurnId::new(
        db.start_owned(token, session, "user", None, now())
            .await
            .unwrap()
            .id,
    )
}

fn key(session_id: &SessionId, turn_id: &TurnId, id: &str) -> OperationKey {
    OperationKey {
        id: id.into(),
        session_id: session_id.clone(),
        turn_id: turn_id.clone(),
        command_id: format!("command-{id}"),
        call_id: "reusable-provider-call-id".into(),
        actor: "assistant".into(),
        run_id: "run-1".into(),
        action: "append-fixture".into(),
        admission: "fixture:human".into(),
        fingerprint: "a".repeat(64),
        resource_hash: "b".repeat(64),
        generation: 1,
        attempt: 0,
    }
}

fn result(outcome: OperationOutcome) -> OperationResult {
    OperationResult {
        outcome,
        evidence: "authority:receipt-1".into(),
    }
}

async fn fixture() -> (
    tempfile::TempDir,
    Database,
    SessionId,
    OwnershipToken,
    OperationKey,
) {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::connect_runtime(&dir.path().join("state.sqlite"))
        .await
        .unwrap();
    let session = db.create_runtime_session().await.unwrap();
    let token = acquire(&db, &session, "boot-1").await;
    let turn_id = turn(&db, &token, &session).await;
    let operation = key(&session, &turn_id, "op");
    (dir, db, session, token, operation)
}

#[tokio::test]
async fn duplicate_preparation_and_dispatch_have_one_winner() {
    let (_dir, db, session, token, operation) = fixture().await;
    assert!(matches!(
        db.begin_dispatch(&token, &operation).await,
        Err(OperationError::NotPrepared)
    ));
    let (left, right) = tokio::join!(
        db.prepare(&token, &operation),
        db.prepare(&token, &operation)
    );
    assert!(matches!(
        (left, right),
        (Ok(_), Err(OperationError::AlreadyPrepared))
            | (Err(OperationError::AlreadyPrepared), Ok(_))
    ));
    let mut changed = operation.clone();
    changed.fingerprint = "c".repeat(64);
    assert!(matches!(
        db.begin_dispatch(&token, &changed).await,
        Err(OperationError::Conflict)
    ));
    changed.fingerprint.clone_from(&operation.fingerprint);
    changed.admission = "fixture:automatic".into();
    assert!(matches!(
        db.prepare(&token, &changed).await,
        Err(OperationError::Conflict)
    ));
    assert_eq!(
        db.get(&session, &operation.id).await.unwrap().unwrap().key,
        operation
    );
    let mut second_id = operation.clone();
    second_id.id = "same-command-another-operation".into();
    assert!(matches!(
        db.prepare(&token, &second_id).await,
        Err(OperationError::Conflict)
    ));
    assert!(db.get(&session, &second_id.id).await.unwrap().is_none());
    let other_operation = key(&session, &operation.turn_id, "another-logical-command");
    assert_eq!(other_operation.call_id, operation.call_id);
    db.prepare(&token, &other_operation).await.unwrap();
    let (left, right) = tokio::join!(
        db.begin_dispatch(&token, &operation),
        db.begin_dispatch(&token, &operation)
    );
    let existing = match (left.unwrap(), right.unwrap()) {
        (DispatchClaim::Acquired, DispatchClaim::Existing(row))
        | (DispatchClaim::Existing(row), DispatchClaim::Acquired) => row,
        other => panic!("one dispatch permit required: {other:?}"),
    };
    assert_eq!(existing.state, OperationState::Dispatching);
    assert!(existing.dispatched_at.is_some());
    let outcome = result(OperationOutcome::Applied);
    let settled = db.settle(&token, &operation, &outcome).await.unwrap();
    assert_eq!(settled.state, OperationState::Settled(outcome.clone()));
    assert_eq!(
        db.settle(&token, &operation, &outcome).await.unwrap(),
        settled
    );
    assert!(matches!(
        db.settle(&token, &operation, &result(OperationOutcome::NoEffect))
            .await,
        Err(OperationError::InvalidTransition)
    ));
    assert_eq!(
        db.begin_dispatch(&token, &operation).await.unwrap(),
        DispatchClaim::Existing(Box::new(settled))
    );
    let farther_turn = turn(&db, &token, &session).await;
    let mut reused = key(&session, &farther_turn, "reuse-in-later-turn");
    reused.command_id.clone_from(&operation.command_id);
    assert!(matches!(
        db.prepare(&token, &reused).await,
        Err(OperationError::Conflict)
    ));
}

#[tokio::test]
async fn cancellation_and_owner_checks_gate_new_dispatch_without_erasing_authority_evidence() {
    let (_dir, db, session, token, operation) = fixture().await;
    let wrong_session = db.create_runtime_session().await.unwrap();
    let wrong_token = acquire(&db, &wrong_session, "different-task-boot").await;
    let mut foreign = operation.clone();
    foreign.session_id.clone_from(&wrong_session);
    assert!(matches!(
        db.prepare(&wrong_token, &foreign).await,
        Err(OperationError::InvalidTurn)
    ));
    assert!(matches!(
        db.prepare(&wrong_token, &operation).await,
        Err(OperationError::StaleOwnership)
    ));
    let wrong_boot = OwnershipToken {
        boot_id: BootId::new("wrong-boot"),
        ..token.clone()
    };
    assert!(matches!(
        db.prepare(&wrong_boot, &operation).await,
        Err(OperationError::StaleOwnership)
    ));
    let pending = key(&session, &operation.turn_id, "pending");
    let refused = key(&session, &operation.turn_id, "refused");
    for item in [&operation, &pending, &refused] {
        db.prepare(&token, item).await.unwrap();
    }
    let refusal = db
        .settle(&token, &refused, &result(OperationOutcome::Denied))
        .await
        .unwrap();
    assert!(refusal.dispatched_at.is_none());
    assert!(matches!(
        db.begin_dispatch(&token, &refused).await.unwrap(),
        DispatchClaim::Existing(_)
    ));
    assert_eq!(
        db.begin_dispatch(&token, &operation).await.unwrap(),
        DispatchClaim::Acquired
    );
    assert!(
        TerminalRepository::new(&db)
            .request_task_cancel(&token, &session)
            .await
            .unwrap()
    );
    assert!(matches!(
        db.begin_dispatch(&token, &pending).await,
        Err(OperationError::Cancelled)
    ));
    assert!(matches!(
        db.prepare(&token, &key(&session, &operation.turn_id, "after-cancel"))
            .await,
        Err(OperationError::Cancelled)
    ));
    let before_dispatch = result(OperationOutcome::CancelledBeforeDispatch);
    let cancelled = db.settle(&token, &pending, &before_dispatch).await.unwrap();
    assert!(cancelled.dispatched_at.is_none());
    assert_eq!(cancelled.state, OperationState::Settled(before_dispatch));
    let applied = result(OperationOutcome::Applied);
    let settled = db.settle(&token, &operation, &applied).await.unwrap();
    assert_eq!(settled.state, OperationState::Settled(applied));
    assert!(
        db.get(&wrong_session, &operation.id)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn takeover_recovers_all_prior_dispatches_and_rejects_late_settlement() {
    let (_dir, db, session, old, first) = fixture().await;
    db.prepare(&old, &first).await.unwrap();
    assert_eq!(
        db.begin_dispatch(&old, &first).await.unwrap(),
        DispatchClaim::Acquired
    );
    let middle = acquire(&db, &session, "boot-2").await;
    let middle_turn = turn(&db, &middle, &session).await;
    let second = key(&session, &middle_turn, "second");
    db.prepare(&middle, &second).await.unwrap();
    assert_eq!(
        db.begin_dispatch(&middle, &second).await.unwrap(),
        DispatchClaim::Acquired
    );
    let latest = acquire(&db, &session, "boot-3").await;
    let latest_turn = turn(&db, &latest, &session).await;
    let current = key(&session, &latest_turn, "current");
    db.prepare(&latest, &current).await.unwrap();
    assert_eq!(
        db.begin_dispatch(&latest, &current).await.unwrap(),
        DispatchClaim::Acquired
    );
    assert!(matches!(
        db.recover(&middle, &session).await,
        Err(OperationError::StaleOwnership)
    ));
    let recovered = db.recover(&latest, &session).await.unwrap();
    assert_eq!(recovered.len(), 2);
    assert!(
        recovered
            .iter()
            .all(|row| row.state == OperationState::Unresolved)
    );
    assert!(
        recovered
            .iter()
            .any(|row| row.owner_epoch == OwnerEpoch::new(1))
    );
    assert!(
        recovered
            .iter()
            .any(|row| row.owner_epoch == OwnerEpoch::new(2))
    );
    assert!(db.recover(&latest, &session).await.unwrap().is_empty());
    assert!(matches!(
        db.settle(&old, &first, &result(OperationOutcome::Applied))
            .await,
        Err(OperationError::StaleOwnership)
    ));
    let current_row = db.get(&session, &current.id).await.unwrap().unwrap();
    assert_eq!(current_row.state, OperationState::Dispatching);
    let unresolved = db.mark_unknown(&latest, &current).await.unwrap();
    assert_eq!(unresolved.state, OperationState::Unresolved);
    assert_eq!(
        db.mark_unknown(&latest, &current).await.unwrap(),
        unresolved
    );
    assert!(matches!(
        db.settle(&latest, &current, &result(OperationOutcome::Applied))
            .await,
        Err(OperationError::InvalidTransition)
    ));
    assert_eq!(
        db.begin_dispatch(&latest, &current).await.unwrap(),
        DispatchClaim::Existing(Box::new(unresolved))
    );
}

#[tokio::test]
async fn database_write_failure_does_not_grant_dispatch() {
    let (dir, db, session, token, operation) = fixture().await;
    db.prepare(&token, &operation).await.unwrap();
    let options =
        sqlx::sqlite::SqliteConnectOptions::new().filename(dir.path().join("state.sqlite"));
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .connect_with(options)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TRIGGER reject_claim BEFORE UPDATE ON operations
         WHEN NEW.state='dispatching' BEGIN SELECT RAISE(ABORT, 'fixture'); END",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(matches!(
        db.begin_dispatch(&token, &operation).await,
        Err(OperationError::Storage(_))
    ));
    let row = db.get(&session, &operation.id).await.unwrap().unwrap();
    assert_eq!(row.state, OperationState::Prepared);
    assert!(row.dispatched_at.is_none());
}

#[tokio::test]
async fn turn_terminal_closes_its_ledger_and_rejects_late_authority_evidence() {
    use leveler_lifecycle::TurnOutcome;

    let (_dir, db, session, token, prepared) = fixture().await;
    let dispatched = key(&session, &prepared.turn_id, "dispatched");
    let settled = key(&session, &prepared.turn_id, "settled");
    let other_turn = turn(&db, &token, &session).await;
    let other = key(&session, &other_turn, "other-turn");
    for operation in [&prepared, &dispatched, &settled, &other] {
        db.prepare(&token, operation).await.unwrap();
    }
    assert_eq!(
        db.begin_dispatch(&token, &dispatched).await.unwrap(),
        DispatchClaim::Acquired
    );
    assert_eq!(
        db.begin_dispatch(&token, &settled).await.unwrap(),
        DispatchClaim::Acquired
    );
    let existing = db
        .settle(&token, &settled, &result(OperationOutcome::Executed))
        .await
        .unwrap();
    let repo = TerminalRepository::new(&db);
    let terminal = repo
        .finish_runtime_turn(
            &token,
            &session,
            &prepared.turn_id,
            None,
            TurnOutcome::Completed,
        )
        .await
        .unwrap();
    assert!(terminal.inserted);
    let closed = db.get(&session, &prepared.id).await.unwrap().unwrap();
    assert!(matches!(
        closed.state,
        OperationState::Settled(OperationResult {
            outcome: OperationOutcome::CancelledBeforeDispatch,
            ..
        })
    ));
    assert!(closed.dispatched_at.is_none());
    let unknown = db.get(&session, &dispatched.id).await.unwrap().unwrap();
    assert_eq!(unknown.state, OperationState::Unresolved);
    assert!(unknown.dispatched_at.is_some());
    assert_eq!(db.get(&session, &settled.id).await.unwrap(), Some(existing));
    assert_eq!(
        db.get(&session, &other.id).await.unwrap().unwrap().state,
        OperationState::Prepared
    );
    assert!(matches!(
        db.settle(&token, &dispatched, &result(OperationOutcome::Applied))
            .await,
        Err(OperationError::InvalidTurn)
    ));
    assert!(matches!(
        db.begin_dispatch(&token, &prepared).await,
        Err(OperationError::InvalidTurn)
    ));
    let replay = repo
        .finish_runtime_turn(
            &token,
            &session,
            &prepared.turn_id,
            None,
            TurnOutcome::Completed,
        )
        .await
        .unwrap();
    assert!(!replay.inserted);
    assert_eq!(replay.event.id, terminal.event.id);
    assert_eq!(
        db.get(&session, &dispatched.id).await.unwrap(),
        Some(unknown)
    );
}

#[tokio::test]
async fn ledger_write_failure_rolls_back_the_turn_terminal_and_projection() {
    use leveler_lifecycle::TurnOutcome;

    let (dir, db, session, token, operation) = fixture().await;
    db.prepare(&token, &operation).await.unwrap();
    let options =
        sqlx::sqlite::SqliteConnectOptions::new().filename(dir.path().join("state.sqlite"));
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .connect_with(options)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TRIGGER reject_operation_terminal BEFORE UPDATE ON operations
         WHEN NEW.state='settled' BEGIN SELECT RAISE(ABORT, 'fixture'); END",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        TerminalRepository::new(&db)
            .finish_runtime_turn(
                &token,
                &session,
                &operation.turn_id,
                None,
                TurnOutcome::Completed
            )
            .await
            .is_err()
    );
    let row = db.get(&session, &operation.id).await.unwrap().unwrap();
    assert_eq!(row.state, OperationState::Prepared);
    let turns = TurnRepository::new(&db).list(&session).await.unwrap();
    assert_eq!(turns[0].status, "running");
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(1) FROM events WHERE session_id=?1 AND type='turn_finished'",
    )
    .bind(session.as_str())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 0);
}

#[cfg(all(unix, debug_assertions))]
#[tokio::test]
#[ignore = "subprocess fixture; reached only by the crash matrix"]
async fn operation_crash_worker() {
    use std::{io::Write, path::PathBuf};

    let root = PathBuf::from(std::env::var_os("R5_OPERATION_CRASH_DIR").unwrap());
    let session = SessionId::new(std::env::var("R5_OPERATION_CRASH_SESSION").unwrap());
    let db = Database::connect_runtime(&root.join("state.sqlite"))
        .await
        .unwrap();
    let token = acquire(&db, &session, "crashed-boot").await;
    let turn_id = turn(&db, &token, &session).await;
    let operation = key(&session, &turn_id, "crash-op");
    leveler_core::test_crash::point("operation_before_prepare");
    db.prepare(&token, &operation).await.unwrap();
    leveler_core::test_crash::point("operation_after_prepare");
    assert_eq!(
        db.begin_dispatch(&token, &operation).await.unwrap(),
        DispatchClaim::Acquired
    );
    leveler_core::test_crash::point("operation_after_claim");
    let mut effect = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("effect.txt"))
        .unwrap();
    writeln!(effect, "authority-applied").unwrap();
    effect.sync_all().unwrap();
    leveler_core::test_crash::point("operation_after_effect");
    db.settle(&token, &operation, &result(OperationOutcome::Applied))
        .await
        .unwrap();
    leveler_core::test_crash::point("operation_after_settle");
    panic!("expected crash point did not fire");
}

#[cfg(all(unix, debug_assertions))]
#[tokio::test]
async fn real_process_crash_matrix_preserves_effect_counts_and_never_redispatches() {
    use std::{os::unix::process::ExitStatusExt, time::Duration};

    for (cut, before, expected_count) in [
        ("operation_before_prepare", None, 0),
        ("operation_after_prepare", Some(OperationState::Prepared), 0),
        (
            "operation_after_claim",
            Some(OperationState::Dispatching),
            0,
        ),
        (
            "operation_after_effect",
            Some(OperationState::Dispatching),
            1,
        ),
        (
            "operation_after_settle",
            Some(OperationState::Settled(result(OperationOutcome::Applied))),
            1,
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("state.sqlite");
        let db = Database::connect_runtime(&path).await.unwrap();
        let session = db.create_runtime_session().await.unwrap();
        drop(db);
        let marker = root.path().join("crash.marker");
        let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "operation_crash_worker",
                "--ignored",
                "--nocapture",
            ])
            .env("R5_OPERATION_CRASH_DIR", root.path())
            .env("R5_OPERATION_CRASH_SESSION", session.as_str())
            .env("LEVELER_TEST_CRASH_POINT", cut)
            .env("LEVELER_TEST_CRASH_MARKER", &marker)
            .kill_on_drop(true);
        let child = command.spawn().unwrap();
        let worker_pid = child.id().unwrap();
        let output = tokio::time::timeout(Duration::from_secs(10), child.wait_with_output())
            .await
            .expect("bounded crash subprocess")
            .unwrap();
        assert_eq!(
            output.status.signal(),
            Some(9),
            "{cut}: unexpected status {output:?}"
        );
        assert_eq!(
            std::fs::read_to_string(marker).unwrap().trim(),
            format!("{cut} pid={worker_pid}")
        );

        let effect_count = || match std::fs::read_to_string(root.path().join("effect.txt")) {
            Ok(log) => log.lines().count(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
            Err(error) => panic!("read external effect oracle: {error}"),
        };
        assert_eq!(effect_count(), expected_count, "{cut}");
        let db = Database::connect_runtime(&path).await.unwrap();
        let saved = db.get(&session, "crash-op").await.unwrap();
        assert_eq!(saved.as_ref().map(|row| row.state.clone()), before, "{cut}");
        let token = acquire(&db, &session, "new-boot").await;
        let recovered = db.recover(&token, &session).await.unwrap();
        assert_eq!(
            recovered.len(),
            usize::from(before == Some(OperationState::Dispatching)),
            "{cut}"
        );
        if let Some(saved) = saved {
            let expected_state = match saved.state {
                OperationState::Dispatching => OperationState::Unresolved,
                state => state,
            };
            assert_eq!(
                db.get(&session, "crash-op").await.unwrap().unwrap().state,
                expected_state
            );
            assert!(matches!(
                db.begin_dispatch(&token, &saved.key).await,
                Err(OperationError::InvalidTurn)
            ));
            TerminalRepository::new(&db)
                .finish_runtime_turn(
                    &token,
                    &session,
                    &saved.key.turn_id,
                    None,
                    leveler_lifecycle::TurnOutcome::Interrupted,
                )
                .await
                .unwrap();
            let after_turn = db.get(&session, "crash-op").await.unwrap().unwrap();
            match expected_state {
                OperationState::Prepared => assert!(matches!(
                    after_turn.state,
                    OperationState::Settled(OperationResult {
                        outcome: OperationOutcome::CancelledBeforeDispatch,
                        ..
                    })
                )),
                state => assert_eq!(after_turn.state, state),
            }
            let resumed = turn(&db, &token, &session).await;
            let mut reusable = key(&session, &resumed, "attempted-replay");
            reusable.command_id = saved.key.command_id;
            assert!(matches!(
                db.prepare(&token, &reusable).await,
                Err(OperationError::Conflict)
            ));
        }
        assert!(
            db.recover(&token, &session).await.unwrap().is_empty(),
            "{cut}"
        );
        assert_eq!(
            effect_count(),
            expected_count,
            "{cut}: recovery cannot repeat an external effect"
        );
        println!("{cut}: verified SIGKILL pid={worker_pid}, external effects={expected_count}");
    }
}
