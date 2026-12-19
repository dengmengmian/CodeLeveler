use leveler_engine_core::{
    EngineError, ExecutionFence, PersistentEngine, TaskOutcome,
    envelope::{EventPayload, MechanicalEvent},
};
use leveler_model::{Message, Role};
use leveler_storage::{Database, OwnershipStore, SessionInputState, TaskOwner, TaskStore};
use std::{future, task::Poll, time::Duration};

async fn task_owner(db: &Database, session: &leveler_core::SessionId) -> TaskOwner {
    let task = db.task_for_session(session).await.unwrap().unwrap();
    db.current(&task).await.unwrap().unwrap()
}

#[tokio::test]
async fn durable_input_survives_an_abandoned_turn_and_live_owners_exclude_siblings() {
    let dir = tempfile::tempdir().unwrap();
    leveler_core::private_fs::restrict_dir(dir.path()).unwrap();
    let first = PersistentEngine::open(dir.path()).await.unwrap();
    let session = first.create().await.unwrap();
    let user = |s: &str| Message::text(Role::User, s);
    let turn = first.start(&session, user("first")).await.unwrap();
    let other = PersistentEngine::open(dir.path()).await.unwrap();
    let db = Database::connect_runtime(&dir.path().join("runtime.sqlite"))
        .await
        .unwrap();
    let before = task_owner(&db, &session).await;
    assert!(matches!(
        other.start(&session, user("race")).await,
        Err(EngineError::OwnedByLiveBoot { .. })
    ));
    let old_fence = turn.ownership_fence();
    old_fence.ensure_current().await.unwrap();
    let cancellation = turn.cancellation();
    let receipt = turn.steer("one", "carry forward").await.unwrap();
    assert_eq!(receipt.id, "one");
    assert_eq!(receipt.session_id, session);
    assert_eq!(receipt.origin_turn_id.as_ref(), Some(turn.id()));
    assert_eq!(receipt.state, SessionInputState::Pending);
    assert_eq!(turn.steer("one", "changed retry").await.unwrap(), receipt);
    drop(turn);
    assert!(cancellation.is_cancelled());
    assert!(old_fence.ensure_current().await.is_err());
    assert!(matches!(
        other
            .start(&session, user("blocked by abandoned turn"))
            .await,
        Err(EngineError::UnclosedTerminalBoundary(_))
    ));
    assert_eq!(task_owner(&db, &session).await, before);
    drop(first);
    assert!(other.recover(&session).await.unwrap());
    assert!(old_fence.ensure_current().await.is_err());
    assert!(!other.recover(&session).await.unwrap());
    let next = other.start(&session, user("next")).await.unwrap();
    assert_eq!(
        other.history(&session).await.unwrap(),
        vec![
            user("first"),
            Message::user_input("carry forward"),
            user("next")
        ]
    );
    next.finish(TaskOutcome::Completed).await.unwrap();
    let rows = other.events(&session).await.unwrap();
    let outcomes: Vec<_> = rows
        .iter()
        .filter_map(|r| match &r.payload {
            EventPayload::Mechanical(MechanicalEvent::TaskFinished { outcome }) => Some(*outcome),
            _ => None,
        })
        .collect();
    assert_eq!(outcomes, [TaskOutcome::Interrupted, TaskOutcome::Completed]);
    assert!(
        rows.iter()
            .enumerate()
            .all(|(i, r)| r.sequence == i as i64 + 1)
    );
}

#[tokio::test]
async fn committed_cancellation_propagates_after_the_request_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    leveler_core::private_fs::restrict_dir(dir.path()).unwrap();
    let engine = PersistentEngine::open(dir.path()).await.unwrap();
    let session = engine.create().await.unwrap();
    let turn = engine
        .start(&session, Message::user_input("start"))
        .await
        .unwrap();
    let signal = turn.cancellation();
    let mut request = Box::pin(turn.cancel());
    let poll = future::poll_fn(|cx| Poll::Ready(request.as_mut().poll(cx))).await;
    assert!(poll.is_pending());
    drop(request);

    tokio::time::timeout(Duration::from_secs(5), signal.cancelled())
        .await
        .expect("a durable cancel must wake in-flight work even without its caller");
    assert!(engine.events(&session).await.unwrap().iter().any(|event| {
        matches!(
            event.payload,
            EventPayload::Mechanical(MechanicalEvent::TaskCancelRequested { .. })
        )
    }));
    turn.finish(TaskOutcome::Cancelled).await.unwrap();
}

#[tokio::test]
async fn invalid_resume_leaves_the_task_unclaimed() {
    let dir = tempfile::tempdir().unwrap();
    leveler_core::private_fs::restrict_dir(dir.path()).unwrap();
    let engine = PersistentEngine::open(dir.path()).await.unwrap();
    let session = engine.create().await.unwrap();
    let db = Database::connect_runtime(&dir.path().join("runtime.sqlite"))
        .await
        .unwrap();
    let before = task_owner(&db, &session).await;
    assert!(matches!(
        engine.resume(&session).await,
        Err(EngineError::Config(_))
    ));
    assert_eq!(task_owner(&db, &session).await, before);
}

#[tokio::test]
async fn concurrent_starts_advance_the_epoch_only_for_the_live_owner() {
    let dir = tempfile::tempdir().unwrap();
    leveler_core::private_fs::restrict_dir(dir.path()).unwrap();
    let first = PersistentEngine::open(dir.path()).await.unwrap();
    let second = PersistentEngine::open(dir.path()).await.unwrap();
    let session = first.create().await.unwrap();
    let db = Database::connect_runtime(&dir.path().join("runtime.sqlite"))
        .await
        .unwrap();
    let before = task_owner(&db, &session).await;
    let (first, second) = tokio::join!(
        first.start(&session, Message::user_input("first")),
        second.start(&session, Message::user_input("second"))
    );
    let winner = match (first, second) {
        (Ok(turn), Err(EngineError::OwnedByLiveBoot { .. }))
        | (Err(EngineError::OwnedByLiveBoot { .. }), Ok(turn)) => turn,
        _ => panic!("exactly one live boot must win"),
    };
    let after = task_owner(&db, &session).await;
    assert_eq!(after.epoch.get(), before.epoch.get() + 1);
    assert!(after.boot.is_some());
    winner.finish(TaskOutcome::Completed).await.unwrap();
}

#[tokio::test]
async fn cancellation_is_durable_and_cannot_be_overridden_by_success() {
    let dir = tempfile::tempdir().unwrap();
    leveler_core::private_fs::restrict_dir(dir.path()).unwrap();
    let engine = PersistentEngine::open(dir.path()).await.unwrap();
    let session = engine.create().await.unwrap();
    let turn = engine
        .start(&session, Message::text(Role::User, "stop"))
        .await
        .unwrap();
    let cancellation = turn.cancellation();
    let independent = turn.cancellation();
    independent.cancel();
    assert!(!cancellation.is_cancelled());
    assert!(turn.cancel().await.unwrap());
    assert!(turn.ownership_fence().ensure_current().await.is_err());
    assert!(cancellation.is_cancelled());
    assert!(turn.cancel().await.unwrap());
    turn.finish(TaskOutcome::Completed).await.unwrap();
    let rows = engine.events(&session).await.unwrap();
    assert_eq!(rows.len(), 4);
    assert!(matches!(
        rows[2].payload,
        EventPayload::Mechanical(MechanicalEvent::TurnFinished {
            outcome: leveler_engine_core::TurnOutcome::Interrupted,
            ..
        })
    ));
    assert!(matches!(
        rows.last().unwrap().payload,
        EventPayload::Mechanical(MechanicalEvent::TaskFinished {
            outcome: TaskOutcome::Cancelled
        })
    ));
}

#[tokio::test]
async fn resume_does_not_repeat_the_seed_or_reopen_a_cancelled_task() {
    let dir = tempfile::tempdir().unwrap();
    leveler_core::private_fs::restrict_dir(dir.path()).unwrap();
    let engine = PersistentEngine::open(dir.path()).await.unwrap();
    let session = engine.create().await.unwrap();
    let user = Message::text(Role::User, "initial");
    let turn = engine.start(&session, user.clone()).await.unwrap();
    let cursor = engine
        .events(&session)
        .await
        .unwrap()
        .last()
        .unwrap()
        .sequence;
    turn.finish(TaskOutcome::Yielded).await.unwrap();
    let after = engine.attach(&session, cursor).await.unwrap();
    assert_eq!(after.len(), 2);
    assert_eq!(after[0].sequence, cursor + 1);
    let turn = engine.resume(&session).await.unwrap();
    assert_eq!(engine.history(&session).await.unwrap(), [user]);
    assert!(turn.cancel().await.unwrap());
    turn.finish(TaskOutcome::Interrupted).await.unwrap();
    let db = Database::connect_runtime(&dir.path().join("runtime.sqlite"))
        .await
        .unwrap();
    let before = task_owner(&db, &session).await;
    assert!(matches!(
        engine.resume(&session).await,
        Err(EngineError::Cancelled)
    ));
    assert!(matches!(
        engine
            .start(&session, Message::text(Role::User, "retry"))
            .await,
        Err(EngineError::Cancelled)
    ));
    assert_eq!(task_owner(&db, &session).await, before);
    assert_eq!(engine.events(&session).await.unwrap().len(), 7);
}

#[cfg(unix)]
#[tokio::test]
async fn a_shared_root_is_refused_before_creating_user_data() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(PersistentEngine::open(root.path()).await.is_err());
    assert!(root.path().read_dir().unwrap().next().is_none());
}
