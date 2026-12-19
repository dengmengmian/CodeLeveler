use leveler_core::{BootId, CommandId};
use leveler_runtime_storage::{
    Database, RuntimeCommandClaim, RuntimeCommandRepository, RuntimeCommandState,
};
use serde_json::json;

#[tokio::test]
async fn one_claim_and_durable_reply_across_connections_and_reopen() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("state.db");
    let first = Database::connect_runtime(&path).await.unwrap();
    let second = Database::connect_runtime(&path).await.unwrap();
    let one = RuntimeCommandRepository::new(&first);
    let two = RuntimeCommandRepository::new(&second);
    let command = CommandId::new("one");
    let boot = BootId::new("first");
    let fingerprint = "a".repeat(64);

    let (left, right) = tokio::join!(
        one.claim(&command, &fingerprint, &boot),
        two.claim(&command, &fingerprint, &boot)
    );
    match (left.unwrap(), right.unwrap()) {
        (RuntimeCommandClaim::Claimed, RuntimeCommandClaim::Existing(record))
        | (RuntimeCommandClaim::Existing(record), RuntimeCommandClaim::Claimed) => {
            assert_eq!(record.state, RuntimeCommandState::Pending);
        }
        claims => panic!("expected one durable claim, got {claims:?}"),
    }
    assert_eq!(
        two.claim(&command, &"b".repeat(64), &boot).await.unwrap(),
        RuntimeCommandClaim::Conflict
    );
    assert!(
        two.settle(&command, &fingerprint, &BootId::new("other"), &json!(0))
            .await
            .is_err()
    );
    let reply = json!({"status":"accepted"});
    let saved = one
        .settle(&command, &fingerprint, &boot, &reply)
        .await
        .unwrap();
    assert_eq!(saved.state, RuntimeCommandState::Settled(reply.clone()));
    assert_eq!(
        two.settle(&command, &fingerprint, &boot, &reply)
            .await
            .unwrap(),
        saved,
    );
    assert!(
        two.settle(&command, &fingerprint, &boot, &json!({"status":"other"}))
            .await
            .is_err()
    );

    first.pool().close().await;
    second.pool().close().await;
    let reopened = Database::connect_runtime(&path).await.unwrap();
    assert_eq!(
        RuntimeCommandRepository::new(&reopened)
            .claim(&command, &fingerprint, &BootId::new("next"))
            .await
            .unwrap(),
        RuntimeCommandClaim::Existing(saved),
    );
}

#[tokio::test]
async fn recovery_fences_older_pending_commands_and_isolates_runtime_roots() {
    let roots = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let old_path = roots[0].path().join("state.db");
    let db = Database::connect_runtime(&old_path).await.unwrap();
    let other = Database::connect_runtime(&roots[1].path().join("state.db"))
        .await
        .unwrap();
    let command = CommandId::new("shared-text-id");
    let new_command = CommandId::new("new-command");
    let old_boot = BootId::new("old");
    let new_boot = BootId::new("new");
    let fingerprint = "c".repeat(64);
    let old = RuntimeCommandRepository::new(&db);
    let isolated = RuntimeCommandRepository::new(&other);

    assert!(
        old.claim(&command, "invalid-hash", &old_boot)
            .await
            .is_err()
    );
    assert_eq!(old.get(&command).await.unwrap(), None);
    assert_eq!(
        old.claim(&command, &fingerprint, &old_boot).await.unwrap(),
        RuntimeCommandClaim::Claimed,
    );
    assert_eq!(isolated.get(&command).await.unwrap(), None);
    assert_eq!(
        isolated
            .claim(&command, &fingerprint, &old_boot)
            .await
            .unwrap(),
        RuntimeCommandClaim::Claimed,
    );
    db.pool().close().await;
    let after = Database::connect_runtime(&old_path).await.unwrap();
    let journal = RuntimeCommandRepository::new(&after);
    assert_eq!(
        journal
            .claim(&new_command, &fingerprint, &new_boot)
            .await
            .unwrap(),
        RuntimeCommandClaim::Claimed,
    );
    assert_eq!(journal.recover(&new_boot).await.unwrap(), 1);
    assert_eq!(journal.recover(&new_boot).await.unwrap(), 0);
    assert_eq!(
        journal.get(&new_command).await.unwrap().unwrap().state,
        RuntimeCommandState::Pending,
    );
    let existing = journal.get(&command).await.unwrap().unwrap();
    assert_eq!(existing.state, RuntimeCommandState::Unknown);
    assert_eq!(existing.owner_boot_id, old_boot);
    assert_eq!(
        journal
            .claim(&command, &fingerprint, &new_boot)
            .await
            .unwrap(),
        RuntimeCommandClaim::Existing(existing),
    );
    assert!(
        journal
            .settle(&command, &fingerprint, &old_boot, &json!(0))
            .await
            .is_err()
    );
    assert_eq!(
        isolated.get(&command).await.unwrap().unwrap().state,
        RuntimeCommandState::Pending,
    );
    let session = after.create_runtime_session().await.unwrap();
    assert!(
        after
            .runtime_session_status(&session)
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(other.runtime_session_status(&session).await.unwrap(), None);
}

#[cfg(unix)]
#[tokio::test]
async fn sqlite_path_delimiters_are_literal_and_keep_runtime_roots_isolated() {
    let root = tempfile::tempdir().unwrap();
    let paths = [
        root.path().join("state.db"),
        root.path().join("state.db?mode=rwc"),
        root.path().join("state.db#literal"),
    ];
    let mut sessions = Vec::new();
    for path in &paths {
        let db = Database::connect_runtime(path).await.unwrap();
        assert!(
            path.is_file(),
            "database did not use the exact path {path:?}"
        );
        sessions.push(db.create_runtime_session().await.unwrap());
        db.pool().close().await;
    }
    for (path, session) in paths.iter().zip(sessions) {
        let db = Database::connect_runtime(path).await.unwrap();
        let persisted = db.list_runtime_sessions().await.unwrap();
        assert_eq!(persisted.len(), 1);
        assert_eq!(persisted[0].0, session);
    }
}
