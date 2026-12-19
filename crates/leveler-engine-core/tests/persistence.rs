use leveler_engine_core::{
    EngineError, ExecutionFence, PersistentEngine, TaskOutcome,
    envelope::{EventPayload, MechanicalEvent},
};
use leveler_model::{Message, Role};
use leveler_storage::SessionInputState;

#[tokio::test]
async fn durable_input_survives_an_abandoned_turn_and_live_owners_exclude_siblings() {
    let dir = tempfile::tempdir().unwrap();
    let first = PersistentEngine::open(dir.path()).await.unwrap();
    let session = first.create().await.unwrap();
    let user = |s: &str| Message::text(Role::User, s);
    let turn = first.start(&session, user("first")).await.unwrap();
    let other = PersistentEngine::open(dir.path()).await.unwrap();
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
async fn cancellation_is_durable_and_cannot_be_overridden_by_success() {
    let dir = tempfile::tempdir().unwrap();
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
    assert!(engine.resume(&session).await.is_err());
    assert!(
        engine
            .start(&session, Message::text(Role::User, "retry"))
            .await
            .is_err()
    );
    assert_eq!(engine.events(&session).await.unwrap().len(), 7);
}
