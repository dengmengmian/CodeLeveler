use leveler_core::{BootId, OwnerEpoch, OwnershipToken, RuntimeId, SessionId, TurnId, now};
use leveler_runtime_storage::{
    Database, MessageRepository, OwnershipStore, TaskStore, TurnStore,
    operation::{DispatchClaim, OperationKey, OperationOutcome, OperationResult, OperationStore},
};

async fn begin(db: &Database) -> (SessionId, TurnId, OwnershipToken) {
    let session = db.create_runtime_session().await.unwrap();
    let task = db.ensure_for_session(&session, now()).await.unwrap();
    let owner = db
        .acquire(
            &task,
            &RuntimeId::new("runtime"),
            &BootId::new("boot"),
            OwnerEpoch::UNOWNED,
        )
        .await
        .unwrap();
    let turn = db
        .start_owned(&owner, &session, "user", None, now())
        .await
        .unwrap();
    (session, TurnId::new(turn.id), owner)
}

async fn settle(
    db: &Database,
    session: &SessionId,
    turn: &TurnId,
    owner: &OwnershipToken,
    id: &str,
    outcome: OperationOutcome,
) -> OperationKey {
    let key = OperationKey {
        id: format!("op-{id}"),
        session_id: session.clone(),
        turn_id: turn.clone(),
        command_id: id.into(),
        call_id: format!("call-{id}"),
        actor: "agent".into(),
        run_id: "run".into(),
        action: "example".into(),
        admission: "test:assisted".into(),
        resource_hash: "1".repeat(64),
        fingerprint: "2".repeat(64),
        generation: 1,
        attempt: 0,
    };
    db.prepare(owner, &key).await.unwrap();
    assert_eq!(
        db.begin_dispatch(owner, &key).await.unwrap(),
        DispatchClaim::Acquired
    );
    db.settle(
        owner,
        &key,
        &OperationResult {
            outcome,
            evidence: "fact".into(),
        },
    )
    .await
    .unwrap();
    key
}

async fn result_ordinal(db: &Database, operation_id: &str) -> Option<i64> {
    sqlx::query_scalar("SELECT transcript_ordinal FROM operations WHERE id=?1")
        .bind(operation_id)
        .fetch_one(db.pool())
        .await
        .unwrap()
}

fn exchange() -> [String; 2] {
    [
        r#"{"content":[],"role":"assistant"}"#.into(),
        r#"{"content":[],"role":"tool"}"#.into(),
    ]
}

#[tokio::test]
async fn exchange_atomically_binds_confirmed_operations_to_the_result_row() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("state.db");
    let db = Database::connect_runtime(&path).await.unwrap();
    let (session, turn, owner) = begin(&db).await;
    let applied = settle(
        &db,
        &session,
        &turn,
        &owner,
        "applied",
        OperationOutcome::Applied,
    )
    .await;
    let executed = settle(
        &db,
        &session,
        &turn,
        &owner,
        "executed",
        OperationOutcome::Executed,
    )
    .await;
    let no_effect = settle(
        &db,
        &session,
        &turn,
        &owner,
        "no-effect",
        OperationOutcome::NoEffect,
    )
    .await;
    let unreported = settle(
        &db,
        &session,
        &turn,
        &owner,
        "other-applied",
        OperationOutcome::Applied,
    )
    .await;
    assert!(db.has_unprojected_effects(&session).await.unwrap());
    let messages = MessageRepository::new(&db);
    messages
        .append_in_turn_owned(
            &owner,
            &session,
            &turn,
            &[r#"{"role":"user","content":[]}"#.into()],
            now(),
        )
        .await
        .unwrap();
    assert_eq!(result_ordinal(&db, &applied.id).await, None);
    messages
        .append_runtime_exchange_owned(
            &owner,
            &session,
            &turn,
            &exchange(),
            now(),
            &[
                applied.command_id,
                executed.command_id,
                no_effect.command_id,
                "already-denied-without-operation".into(),
            ],
        )
        .await
        .unwrap();
    for operation in [applied.id, executed.id, no_effect.id] {
        assert_eq!(result_ordinal(&db, &operation).await, Some(2));
    }
    assert_eq!(result_ordinal(&db, &unreported.id).await, None);
    assert!(db.has_unprojected_effects(&session).await.unwrap());
    db.pool().close().await;
    let db = Database::connect_runtime(&path).await.unwrap();
    assert!(db.has_unprojected_effects(&session).await.unwrap());
    MessageRepository::new(&db)
        .append_runtime_exchange_owned(
            &owner,
            &session,
            &turn,
            &exchange(),
            now(),
            &[unreported.command_id],
        )
        .await
        .unwrap();
    assert_eq!(result_ordinal(&db, &unreported.id).await, Some(4));
    assert!(!db.has_unprojected_effects(&session).await.unwrap());
}

#[tokio::test]
async fn failed_projection_leaves_neither_a_partial_exchange_nor_a_marker() {
    let root = tempfile::tempdir().unwrap();
    let db = Database::connect_runtime(&root.path().join("state.db"))
        .await
        .unwrap();
    let (session, turn, owner) = begin(&db).await;
    let key = settle(
        &db,
        &session,
        &turn,
        &owner,
        "controlled",
        OperationOutcome::Applied,
    )
    .await;
    let ids = [key.command_id.clone()];
    let repo = MessageRepository::new(&db);

    // Fail the update after the transaction inserted both transcript rows.
    sqlx::raw_sql(
        "CREATE TRIGGER fail_projection BEFORE UPDATE OF transcript_ordinal ON operations
         BEGIN SELECT RAISE(ABORT, 'fixture rejected binding'); END",
    )
    .execute(db.pool())
    .await
    .unwrap();
    assert!(
        repo.append_runtime_exchange_owned(&owner, &session, &turn, &exchange(), now(), &ids)
            .await
            .is_err()
    );
    assert!(repo.load(&session).await.unwrap().is_empty());
    assert_eq!(result_ordinal(&db, &key.id).await, None);
    assert!(db.has_unprojected_effects(&session).await.unwrap());
    sqlx::query("DROP TRIGGER fail_projection")
        .execute(db.pool())
        .await
        .unwrap();

    let (other_session, other_turn, other_owner) = begin(&db).await;
    assert!(
        repo.append_runtime_exchange_owned(
            &other_owner,
            &other_session,
            &turn,
            &exchange(),
            now(),
            &ids
        )
        .await
        .is_err()
    );
    repo.append_runtime_exchange_owned(
        &other_owner,
        &other_session,
        &other_turn,
        &exchange(),
        now(),
        &ids,
    )
    .await
    .unwrap();
    assert!(repo.load(&session).await.unwrap().is_empty());
    assert_eq!(result_ordinal(&db, &key.id).await, None);

    let mut wrong_boot = owner.clone();
    wrong_boot.boot_id = BootId::new("wrong-boot");
    assert!(
        repo.append_runtime_exchange_owned(&wrong_boot, &session, &turn, &exchange(), now(), &ids)
            .await
            .is_err()
    );
    repo.append_runtime_exchange_owned(&owner, &session, &turn, &exchange(), now(), &ids)
        .await
        .unwrap();
    assert_eq!(repo.load(&session).await.unwrap(), exchange());
    assert_eq!(result_ordinal(&db, &key.id).await, Some(1));
    assert!(!db.has_unprojected_effects(&session).await.unwrap());
}
