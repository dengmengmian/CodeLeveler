//! Fenced-write contract: a stale OwnershipToken stores NOTHING through any
//! authoritative port (Scenarios D/E/F/G), a current token works normally
//! (Scenario I), and both adapters — SQLite (real conditional statements /
//! transactions) and memory (ownership lock held across check+write) — honor
//! the same observable semantics.

use std::sync::Arc;

use leveler_coding_workflow::AgentState;
use leveler_core::{OwnerEpoch, OwnershipToken, RuntimeId, SessionId, TaskId, TurnId};
use leveler_lifecycle::{SessionStatus, TaskOutcome, TurnOutcome};
use leveler_storage::{
    Database, EventStore, GoalState, GoalStore, GoalTerminalUpdate, MemoryEventStore,
    MemoryGoalStore, MemoryMessageStore, MemoryOwnershipState, MemoryOwnershipStore,
    MemorySessionStore, MemoryTerminalStore, MemoryTurnStore, MessageRepository, MessageStore,
    OwnershipError, OwnershipStore, SessionRecord, SessionStore, StorageError, TaskOwner,
    TerminalStore, TurnStore,
};

struct Ports<'a> {
    events: &'a dyn EventStore,
    turns: &'a dyn TurnStore,
    messages: &'a dyn MessageStore,
    sessions: &'a dyn SessionStore,
    goals: &'a dyn GoalStore,
    terminal: &'a dyn TerminalStore,
    ownership: &'a dyn OwnershipStore,
}

fn assert_stale<T: std::fmt::Debug>(result: Result<T, OwnershipError>, what: &str) {
    match result {
        Err(OwnershipError::Stale { .. }) => {}
        other => panic!("{what} with a stale token must be typed Stale, got {other:?}"),
    }
}

/// One contract: every fenced write refuses the stale token with nothing
/// stored, then succeeds with the current token.
async fn assert_fencing_contract(
    ports: Ports<'_>,
    session: &SessionId,
    stale: &OwnershipToken,
    current: &OwnershipToken,
) {
    let now = leveler_core::now;

    // Scenario D: stale canonical append → typed error, log untouched.
    assert_stale(
        ports
            .events
            .append_owned(stale, session, None, "task_started", "{}", now())
            .await,
        "event append",
    );
    assert!(
        ports.events.load(session).await.unwrap().is_empty(),
        "a stale append must store no event"
    );

    // Scenario D-batch: the batched canonical append is the production path
    // (the engine's EventLog is always `new_owned`, and the turn pump drains in
    // batches). A stale token must persist NOTHING — not "some of the burst".
    assert_stale(
        ports
            .events
            .append_batch_owned(
                stale,
                session,
                None,
                &[("task_started", "{}"), ("tool_call_started", "{}")],
                now(),
            )
            .await,
        "event batch append",
    );
    assert!(
        ports.events.load(session).await.unwrap().is_empty(),
        "a stale batch must store no event, including its first member"
    );

    // Scenario F: stale turn start → no turn row.
    assert_stale(
        ports
            .turns
            .start_owned(stale, session, "user", None, now())
            .await,
        "turn start",
    );
    assert!(
        ports
            .turns
            .list_running(Some(session))
            .await
            .unwrap()
            .is_empty()
    );

    // Scenario I: the current owner proceeds normally.
    let turn = ports
        .turns
        .start_owned(current, session, "user", None, now())
        .await
        .unwrap();
    let turn_id = TurnId::new(turn.id.clone());
    ports
        .events
        .append_owned(
            current,
            session,
            Some(&turn_id),
            "turn_started",
            "{}",
            now(),
        )
        .await
        .unwrap();
    // …and the current owner's batch lands whole, in order, continuing the
    // session's sequence without a gap.
    let batched = ports
        .events
        .append_batch_owned(
            current,
            session,
            Some(&turn_id),
            &[
                ("tool_call_started", r#"{"n":1}"#),
                ("tool_call_finished", r#"{"n":2}"#),
                ("tool_call_started", r#"{"n":3}"#),
            ],
            now(),
        )
        .await
        .unwrap();
    assert_eq!(batched.len(), 3, "the whole batch lands");
    let seqs: Vec<i64> = batched.iter().map(|r| r.sequence).collect();
    assert_eq!(
        seqs,
        vec![seqs[0], seqs[0] + 1, seqs[0] + 2],
        "a batch occupies one contiguous range: {seqs:?}"
    );
    let payloads: Vec<String> = ports
        .events
        .load(session)
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.event_type.starts_with("tool_call_"))
        .map(|e| e.payload)
        .collect();
    assert_eq!(
        payloads,
        vec![r#"{"n":1}"#, r#"{"n":2}"#, r#"{"n":3}"#],
        "emission order survives the batch"
    );
    ports
        .messages
        .append_in_turn_owned(
            current,
            session,
            &turn_id,
            &[r#""msg-1""#.to_string()],
            now(),
        )
        .await
        .unwrap();
    let recovered_user = r#"{"role":"user","content":[{"type":"text","text":"recovered-once"}]}"#;
    assert!(
        ports
            .messages
            .ensure_initiating_message_owned(current, session, &turn_id, recovered_user, now(),)
            .await
            .unwrap(),
        "the missing initiating projection is inserted"
    );
    assert!(
        !ports
            .messages
            .ensure_initiating_message_owned(current, session, &turn_id, recovered_user, now(),)
            .await
            .unwrap(),
        "the same turn identity cannot project twice"
    );

    // Scenario G: stale transcript append → nothing stored.
    assert_stale(
        ports
            .messages
            .append_in_turn_owned(
                stale,
                session,
                &turn_id,
                &[r#""SHOULD_NOT_LAND""#.to_string()],
                now(),
            )
            .await,
        "transcript append",
    );
    let transcript = ports.messages.load(session).await.unwrap();
    assert_eq!(transcript.len(), 2);
    assert_eq!(transcript[0], r#""msg-1""#);
    assert!(
        transcript[1].contains("recovered-once")
            && !transcript
                .iter()
                .any(|payload| payload.contains("SHOULD_NOT_LAND")),
        "stale transcript writes must not land and recovery must stay idempotent: {transcript:?}"
    );

    // Stale Running transition refused.
    assert_stale(
        ports
            .sessions
            .update_status_owned(
                stale,
                session,
                SessionStatus::Running,
                AgentState::Execute,
                now(),
            )
            .await,
        "status update",
    );
    assert_stale(
        ports
            .sessions
            .start_execution_owned(
                stale,
                session,
                "full_access",
                true,
                "parallel",
                AgentState::Execute,
                now(),
            )
            .await,
        "execution start",
    );
    assert_eq!(
        ports.sessions.execution(session).await.unwrap(),
        Some(("assisted".into(), false, "direct".into(), None)),
        "a stale execution start must change neither config nor lifecycle"
    );
    ports
        .sessions
        .start_execution_owned(
            current,
            session,
            "full_access",
            true,
            "parallel",
            AgentState::Execute,
            now(),
        )
        .await
        .unwrap();
    assert_eq!(
        ports.sessions.execution(session).await.unwrap(),
        Some(("full_access".into(), true, "parallel".into(), None))
    );
    ports
        .sessions
        .update_status_owned(
            current,
            session,
            SessionStatus::Running,
            AgentState::Execute,
            now(),
        )
        .await
        .unwrap();

    let goal = ports
        .goals
        .open(current, "fenced goal", now())
        .await
        .unwrap();

    // Every goal mutation is fenced, including the legacy granular write
    // surface. These calls must remain unusable as a bypass around the
    // Engine's atomic terminal commit.
    assert_stale(
        ports.goals.note_window(stale, &goal).await,
        "goal window update",
    );
    assert_stale(
        ports.goals.settle(stale, &goal, now()).await,
        "goal settlement",
    );
    let unchanged_goal = ports.goals.get(&goal).await.unwrap().unwrap();
    assert_eq!(unchanged_goal.windows_run, 0);
    assert_eq!(unchanged_goal.state, GoalState::Running);

    let goal_update = GoalTerminalUpdate {
        goal_id: goal.clone(),
        windows_delta: 1,
        settle: true,
        ends_session_goal: false,
    };

    // Scenario E: stale terminal commits roll back atomically — no event, no
    // projection mutation.
    let events_before = ports.events.load(session).await.unwrap().len();
    assert_stale(
        ports
            .terminal
            .finish_turn_owned(
                stale,
                session,
                &turn_id,
                "turn_finished",
                "{}",
                TurnOutcome::Interrupted,
                now(),
            )
            .await,
        "terminal turn commit",
    );
    assert_stale(
        ports
            .terminal
            .finish_task_owned(
                stale,
                session,
                "task_finished",
                "{}",
                TaskOutcome::Failed,
                SessionStatus::Failed,
                AgentState::Failed,
                Some(&goal_update),
                now(),
            )
            .await,
        "terminal task commit",
    );
    assert_eq!(
        ports.events.load(session).await.unwrap().len(),
        events_before
    );
    assert_eq!(
        ports.turns.list_running(Some(session)).await.unwrap().len(),
        1,
        "the turn must still be running after a stale terminal attempt"
    );
    let (_, _, _, outcome) = ports.sessions.execution(session).await.unwrap().unwrap();
    assert_eq!(outcome, None, "no outcome from a stale terminal attempt");
    let unchanged_goal = ports.goals.get(&goal).await.unwrap().unwrap();
    assert_eq!(unchanged_goal.windows_run, 0);
    assert_eq!(unchanged_goal.state, GoalState::Running);

    let other_record = SessionRecord::new("/repo", "other goal", "mock/m", now());
    let other_session = SessionId::new(&other_record.id);
    ports.sessions.create(&other_record).await.unwrap();
    let other_turn = ports
        .turns
        .start(&other_session, "user", None, now())
        .await
        .unwrap();
    assert!(
        matches!(
            ports
                .terminal
                .finish_turn_owned(
                    current,
                    session,
                    &TurnId::new(&other_turn.id),
                    "turn_finished",
                    "{}",
                    TurnOutcome::Failed,
                    now(),
                )
                .await,
            Err(OwnershipError::Storage(StorageError::InvalidData(_)))
        ),
        "the current owner may only finish turns in its session"
    );
    assert_eq!(
        ports.events.load(session).await.unwrap().len(),
        events_before
    );
    assert!(ports.events.load(&other_session).await.unwrap().is_empty());
    assert_eq!(
        ports
            .turns
            .list_running(Some(&other_session))
            .await
            .unwrap(),
        vec![other_turn]
    );

    // Scenario I (terminal): the current owner commits normally.
    let secret = "turn-terminal-fixture-secret";
    let (_, secrets) = leveler_core::sanitize_model_visible(&format!("API_PASSWORD={secret}"));
    leveler_core::register_session_secrets(session.as_str(), &secrets);
    let stop_reason = format!("Completed after handling {secret}");
    let terminal_payload = serde_json::json!({
        "type": "turn_finished",
        "payload": {
            "turn_id": turn_id.as_str(),
            "outcome": "completed",
            "stop_reason": stop_reason,
            "stop": null,
            "rounds": 0,
            "modified_files": [],
        },
    });
    let turn_event = ports
        .terminal
        .finish_turn_owned(
            current,
            session,
            &turn_id,
            "turn_finished",
            &terminal_payload.to_string(),
            TurnOutcome::Completed,
            now(),
        )
        .await
        .unwrap();
    assert!(turn_event.inserted);
    assert!(!turn_event.event.payload.contains(secret));
    // TERM-01/02: retrying the same fenced turn terminal returns the committed
    // row and appends nothing, even though the retry is a separate call.
    let repeated = ports
        .terminal
        .finish_turn_owned(
            current,
            session,
            &turn_id,
            "turn_finished",
            &terminal_payload.to_string(),
            TurnOutcome::Completed,
            now(),
        )
        .await
        .unwrap();
    assert!(!repeated.inserted);
    assert_eq!(repeated.event.id, turn_event.event.id);
    let legacy = serde_json::json!({"turn_id": turn_id.as_str(), "stop_reason": stop_reason});
    for payload in [
        legacy.clone(),
        serde_json::json!({"type": "turn_finished", "payload": legacy}),
    ] {
        let retry = ports
            .terminal
            .finish_turn_owned(
                current,
                session,
                &turn_id,
                "turn_finished",
                &payload.to_string(),
                TurnOutcome::Completed,
                now(),
            )
            .await
            .unwrap();
        assert!(!retry.inserted);
        assert_eq!(retry.event.id, turn_event.event.id);
    }
    // TERM-03: a different terminal for the same turn is refused, and the
    // original row survives.
    for (field, value, outcome) in [
        ("outcome", "failed", TurnOutcome::Failed),
        ("stop", "answered", TurnOutcome::Completed),
    ] {
        let mut conflict = terminal_payload.clone();
        conflict["payload"][field] = value.into();
        assert!(
            matches!(
                ports
                    .terminal
                    .finish_turn_owned(
                        current,
                        session,
                        &turn_id,
                        "turn_finished",
                        &conflict.to_string(),
                        outcome,
                        now(),
                    )
                    .await,
                Err(OwnershipError::Storage(StorageError::InvalidData(message)))
                    if message.contains("conflicting terminal for turn")
            ),
            "a change to {field} must be refused"
        );
    }
    leveler_core::clear_session_secrets(session.as_str());
    ports
        .terminal
        .finish_task_owned(
            current,
            session,
            "task_finished",
            "{}",
            TaskOutcome::Completed,
            SessionStatus::Completed,
            AgentState::Complete,
            Some(&goal_update),
            now(),
        )
        .await
        .unwrap();
    let (_, _, _, outcome) = ports.sessions.execution(session).await.unwrap().unwrap();
    assert_eq!(outcome, Some(TaskOutcome::Completed));
    let finished_goal = ports.goals.get(&goal).await.unwrap().unwrap();
    assert_eq!(finished_goal.windows_run, 1);
    assert_eq!(finished_goal.state, GoalState::Settled);

    // Scenario R: the committed task terminal ends the execution's ownership.
    // The task is unowned at the same generation, and the finished token
    // writes nothing more.
    let owner = || async {
        ports
            .ownership
            .current(&current.task_id)
            .await
            .unwrap()
            .unwrap()
    };
    assert_eq!(
        owner().await,
        TaskOwner {
            runtime: None,
            boot: None,
            epoch: current.owner_epoch,
        },
        "a task terminal releases the task without rewinding its generation"
    );
    assert_stale(
        ports
            .events
            .append_owned(current, session, None, "late_note", "{}", now())
            .await,
        "event append after release",
    );
    assert_stale(
        ports
            .turns
            .start_owned(current, session, "user", None, now())
            .await,
        "turn start after release",
    );

    // Replaying the same terminal is idempotent and a different one
    // conflicts; neither takes the task back.
    let finish = |outcome, status, state| {
        ports.terminal.finish_task_owned(
            current,
            session,
            "task_finished",
            "{}",
            outcome,
            status,
            state,
            Some(&goal_update),
            now(),
        )
    };
    let replay = finish(
        TaskOutcome::Completed,
        SessionStatus::Completed,
        AgentState::Complete,
    )
    .await
    .expect("a repeated terminal replays the recorded one");
    assert!(!replay.inserted);
    assert!(
        finish(
            TaskOutcome::Failed,
            SessionStatus::Failed,
            AgentState::Failed
        )
        .await
        .is_err(),
        "one generation has one terminal"
    );
    assert_eq!(owner().await.runtime, None);

    // A later generation is never released by the earlier one's terminal.
    let next = ports
        .ownership
        .acquire(
            &current.task_id,
            &current.runtime_id,
            &leveler_core::BootId::new("next-boot"),
            current.owner_epoch,
        )
        .await
        .expect("a released task is acquirable");
    assert_eq!(next.owner_epoch, current.owner_epoch.next().unwrap());
    assert_stale(
        finish(
            TaskOutcome::Completed,
            SessionStatus::Completed,
            AgentState::Complete,
        )
        .await,
        "late terminal replay under a new generation",
    );
    assert_eq!(
        owner().await,
        TaskOwner {
            runtime: Some(next.runtime_id.clone()),
            boot: Some(next.boot_id.clone()),
            epoch: next.owner_epoch,
        },
        "the new generation is untouched"
    );
    let events = ports.events.load(session).await.unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| event.event_type == "task_finished")
            .count(),
        1
    );
}

#[tokio::test]
async fn sqlite_fenced_writes_honor_the_contract() {
    let db = Database::connect_in_memory().await.unwrap();
    let record = SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now());
    let session = SessionId::new(record.id.clone());
    SessionStore::create(&db, &record).await.unwrap();
    let task = leveler_storage::TaskStore::ensure_for_session(&db, &session, leveler_core::now())
        .await
        .unwrap();
    let rt = RuntimeId::new("rt-a");
    // Epoch 1 then reacquire to epoch 2: the epoch-1 token is stale.
    let stale = OwnershipStore::acquire(
        &db,
        &task,
        &rt,
        &leveler_core::BootId::new("test-boot"),
        OwnerEpoch::UNOWNED,
    )
    .await
    .unwrap();
    let current = OwnershipStore::acquire(
        &db,
        &task,
        &rt,
        &leveler_core::BootId::new("test-boot"),
        stale.owner_epoch,
    )
    .await
    .unwrap();
    assert_fencing_contract(
        Ports {
            events: &db,
            turns: &db,
            messages: &db,
            sessions: &db,
            goals: &db,
            terminal: &db,
            ownership: &db,
        },
        &session,
        &stale,
        &current,
    )
    .await;
}

#[tokio::test]
async fn memory_fenced_writes_honor_the_contract() {
    let state = Arc::new(MemoryOwnershipState::new());
    // Memory task ids equal session ids by construction (MemoryTaskStore rule).
    let session = SessionId::new("session-1");
    let task = TaskId::new("session-1");
    state.register_task(&task);

    let sessions = Arc::new(MemorySessionStore::new().with_ownership(state.clone()));
    let turns = Arc::new(MemoryTurnStore::new().with_ownership(state.clone()));
    let events = Arc::new(MemoryEventStore::new().with_ownership(state.clone()));
    let goals = Arc::new(MemoryGoalStore::new().with_ownership(state.clone()));
    let messages = MemoryMessageStore::new().with_ownership(state.clone());
    let terminal = MemoryTerminalStore::new(sessions.clone(), turns.clone(), events.clone())
        .with_goals(goals.clone())
        .with_ownership(state.clone());

    let record = SessionRecord {
        id: session.as_str().to_string(),
        ..SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now())
    };
    SessionStore::create(sessions.as_ref(), &record)
        .await
        .unwrap();

    let ownership = MemoryOwnershipStore::new(state);
    let rt = RuntimeId::new("rt-a");
    let stale = ownership
        .acquire(
            &task,
            &rt,
            &leveler_core::BootId::new("test-boot"),
            OwnerEpoch::UNOWNED,
        )
        .await
        .unwrap();
    let current = ownership
        .acquire(
            &task,
            &rt,
            &leveler_core::BootId::new("test-boot"),
            stale.owner_epoch,
        )
        .await
        .unwrap();

    assert_fencing_contract(
        Ports {
            events: events.as_ref(),
            turns: turns.as_ref(),
            messages: &messages,
            sessions: sessions.as_ref(),
            goals: goals.as_ref(),
            terminal: &terminal,
            ownership: &ownership,
        },
        &session,
        &stale,
        &current,
    )
    .await;
}

/// F-24: `/compact` removes transcript rows but must not make the reaper
/// re-project an input the journal already consumed. The consume transaction
/// inserts the row and marks the journal in one commit, so a missing row plus
/// a consumed journal can only be an epoch cut.
#[tokio::test]
async fn a_consumed_input_is_not_reprojected_after_an_epoch_cut() {
    let db = Database::connect_in_memory().await.unwrap();
    let record = SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now());
    let session = SessionId::new(record.id.clone());
    SessionStore::create(&db, &record).await.unwrap();
    let task = leveler_storage::TaskStore::ensure_for_session(&db, &session, leveler_core::now())
        .await
        .unwrap();
    let token = OwnershipStore::acquire(
        &db,
        &task,
        &RuntimeId::new("rt-a"),
        &leveler_core::BootId::new("test-boot"),
        OwnerEpoch::UNOWNED,
    )
    .await
    .unwrap();
    let turn = TurnStore::start(&db, &session, "user", None, leveler_core::now())
        .await
        .unwrap();
    let turn_id = leveler_core::TurnId::new(turn.id);
    let user = r#"{"role":"user","content":[{"type":"text","text":"long task"}]}"#;
    leveler_storage::SessionInputRepository::new(&db)
        .admit(
            "in-1",
            &session,
            Some(&turn_id),
            "long task",
            leveler_core::now(),
        )
        .await
        .unwrap();
    db.append_input_in_turn_owned(
        &token,
        &session,
        &turn_id,
        "in-1",
        user,
        leveler_core::now(),
    )
    .await
    .unwrap();
    assert_eq!(MessageStore::count(&db, &session).await.unwrap(), 1);

    // `/compact`: the transcript is replaced by a summary row with no turn id.
    MessageRepository::new(&db)
        .truncate_after(&session, 0)
        .await
        .unwrap();
    assert_eq!(MessageStore::count(&db, &session).await.unwrap(), 0);

    let inserted = db
        .ensure_initiating_message_owned(&token, &session, &turn_id, user, leveler_core::now())
        .await
        .unwrap();
    assert!(
        !inserted,
        "a consumed journal row proves the projection existed; the epoch cut removed it"
    );
    assert_eq!(
        MessageStore::count(&db, &session).await.unwrap(),
        0,
        "the reaper must not resurrect compacted history"
    );
}

/// R3-0: a headless continuation has no `session_inputs` row; after an epoch
/// cut removes its transcript row the reaper repairs it exactly once. The
/// restoration is the current turn's request, not duplicated history, and a
/// second reaper is a no-op.
#[tokio::test]
async fn a_headless_continuation_is_repaired_once_after_an_epoch_cut() {
    let db = Database::connect_in_memory().await.unwrap();
    let record = SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now());
    let session = SessionId::new(record.id.clone());
    SessionStore::create(&db, &record).await.unwrap();
    let task = leveler_storage::TaskStore::ensure_for_session(&db, &session, leveler_core::now())
        .await
        .unwrap();
    let token = OwnershipStore::acquire(
        &db,
        &task,
        &RuntimeId::new("rt-a"),
        &leveler_core::BootId::new("test-boot"),
        OwnerEpoch::UNOWNED,
    )
    .await
    .unwrap();
    let turn = TurnStore::start(&db, &session, "user", None, leveler_core::now())
        .await
        .unwrap();
    let turn_id = leveler_core::TurnId::new(turn.id);
    let user = r#"{"role":"user","content":[{"type":"text","text":"headless instruction"}]}"#;
    db.append_in_turn_owned(
        &token,
        &session,
        &turn_id,
        &[user.to_string()],
        leveler_core::now(),
    )
    .await
    .unwrap();
    assert_eq!(MessageStore::count(&db, &session).await.unwrap(), 1);

    // `/compact` removed the projection; there is no input journal row.
    db.cut_context_epoch(
        &session,
        &[r#"{"role":"user","content":[{"type":"text","text":"summary"}]}"#.to_string()],
        &[],
        leveler_core::now(),
    )
    .await
    .unwrap();
    let inserted = db
        .ensure_initiating_message_owned(&token, &session, &turn_id, user, leveler_core::now())
        .await
        .unwrap();
    assert!(inserted, "the current turn's request is restored once");
    assert_eq!(MessageStore::count(&db, &session).await.unwrap(), 2);
    let again = db
        .ensure_initiating_message_owned(&token, &session, &turn_id, user, leveler_core::now())
        .await
        .unwrap();
    assert!(!again);
    assert_eq!(MessageStore::count(&db, &session).await.unwrap(), 2);
}
