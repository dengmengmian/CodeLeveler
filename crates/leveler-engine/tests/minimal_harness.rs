//! W4 — the second harness.
//!
//! `Engine != Coding Agent` is a claim about a dependency direction, and a
//! direction only stays true while something other than the coding harness
//! actually drives the engine. This file is that something: a harness small
//! enough to read in one sitting, whose payload is a string, which owns no
//! repository, runs no tool, and imports nothing from `leveler-agent`, its
//! tool surface, or its verification.
//!
//! It is a proof, not a product. Do not grow it into a framework, a plugin
//! system, or a public harness SDK — the moment it needs an abstraction the
//! coding harness does not, this stops proving anything.

use std::path::Path;
use std::sync::Arc;

use leveler_coding_workflow::AgentState;
use leveler_core::{RuntimeId, SessionId};
use leveler_engine::{
    EngineEvent, EventLog, ExecutionKind, NewSession, ReapScope, TaskEngine, TranscriptSink,
    TurnFacts, TurnFailure, TurnKind, TurnOutcome, TurnPorts, TurnRunner, TurnStart,
    reap_after_restart,
};
use leveler_execution::{ApprovalDecision, ApprovalRequest, Approver, AutoClarify};
use leveler_lifecycle::{SessionStatus, StopReason, TaskOutcome};
use leveler_model::{Message, Role};
use leveler_storage::{Database, EngineStores, SessionRepository, TurnRepository};
use tokio_util::sync::CancellationToken;

/// The second harness's own result type. Not a coding result, not a report,
/// not anything the engine has a name for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct MinimalResult {
    processed: String,
}

/// Nobody is attached; a non-coding harness still has to supply the ports.
struct NoHuman;

#[async_trait::async_trait]
impl Approver for NoHuman {
    async fn decide(&self, _request: &ApprovalRequest) -> ApprovalDecision {
        ApprovalDecision::Deny
    }
    fn has_human(&self) -> bool {
        false
    }
}

/// The entire second harness: one turn's worth of arbitrary work.
///
/// It uses exactly three things from the engine — emit an event, persist a
/// transcript, report facts — and nothing about what it computes is legible
/// to the engine.
async fn minimal_turn(
    input: String,
    mut ports: TurnPorts,
) -> Result<TurnFacts<MinimalResult>, TurnFailure> {
    let fail = |detail: String| TurnFailure {
        cancelled: false,
        detail,
        stale_ownership: false,
        model: None,
        model_steps: 0,
        modified_files: Vec::new(),
    };

    ports.emitter.emit(EngineEvent::AssistantMessage {
        text: format!("minimal harness accepted `{input}`"),
        reasoning: Vec::new(),
    });
    ports
        .sink
        .append(&[
            Message::text(Role::User, input.clone()),
            Message::text(Role::Assistant, "acknowledged"),
        ])
        .await
        .map_err(|e| fail(e.to_string()))?;
    ports.emitter.emit(EngineEvent::TokenUsage {
        input_tokens: 1,
        output_tokens: 1,
        cached_input_tokens: 0,
        reasoning_tokens: None,
    });

    Ok(TurnFacts {
        stop: StopReason::Answered,
        model_steps: 1,
        modified_files: Vec::new(),
        outcome: MinimalResult {
            processed: format!("processed:{input}"),
        },
    })
}

fn engine(db: &Database) -> TaskEngine {
    TaskEngine {
        stores: EngineStores::from_database(db),
        runtime_id: RuntimeId::new("rt-minimal-harness"),
        // Every call is a fresh boot, and the probe reports every other boot
        // ended: a second engine here is a restart, never a live sibling.
        boot: leveler_engine::EngineBoot {
            id: leveler_core::BootId::generate(),
            liveness: std::sync::Arc::new(leveler_test_support::TestBoots::new()),
        },
    }
}

async fn open_session(db: &Database) -> SessionId {
    engine(db)
        .create_task(&NewSession {
            // No repository: this harness has no workspace, and the engine
            // must not need one.
            workspace: Some("/nowhere".into()),
            goal: "process alpha".into(),
            model: Some("mock/minimal".into()),
            mode: "read-only".into(),
            permission_contract: 2,
            sandbox: false,
            kind: ExecutionKind::Direct,
            axes: None,
            model_pinned: true,
        })
        .await
        .expect("the engine creates a session for any harness")
}

/// Run one minimal turn end to end, returning the harness payload and every
/// event the engine forwarded.
async fn run_one(
    db: &Database,
    session: &SessionId,
    input: &str,
    resume: bool,
) -> (MinimalResult, Vec<EngineEvent>) {
    let engine = engine(db);
    let token = engine
        .mark_running(session, leveler_coding_workflow::AgentState::Understand)
        .await
        .expect("ownership is acquirable");
    let log = EventLog::new_owned(db, session.clone(), token.clone());
    let runner = TurnRunner {
        stores: &engine.stores,
        token,
        session_id: session.clone(),
        log: &log,
        approver: Arc::new(NoHuman),
        clarifier: Arc::new(AutoClarify),
        lost_child_voice: None,
    };
    let cancellation = CancellationToken::new();
    let mut events = Vec::new();
    let input = input.to_string();
    let start = if resume {
        TurnStart::Resume
    } else {
        TurnStart::Fresh(leveler_model::Message::text(
            leveler_model::Role::User,
            input.clone(),
        ))
    };
    let recorded = runner
        .run_turn(
            TurnKind::User,
            start,
            &mut |event| events.push(event),
            cancellation.clone(),
            |ports| minimal_turn(input, ports),
        )
        .await
        .expect("the engine runs a turn for a harness it knows nothing about");
    (recorded.outcome, events)
}

/// H1 + H2 + H3 + H5: a session and a turn become durable, the engine carries
/// a payload it cannot read, and generic lifecycle events land in the log.
#[tokio::test]
async fn the_engine_runs_a_turn_for_a_harness_that_is_not_the_coding_agent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("minimal.sqlite");
    let db = Database::connect(&path).await.unwrap();
    let session = open_session(&db).await;

    let (outcome, events) = run_one(&db, &session, "alpha", false).await;

    // H3: the harness's own type comes back untouched.
    assert_eq!(
        outcome,
        MinimalResult {
            processed: "processed:alpha".into()
        }
    );

    // H5: the turn's generic lifecycle events were forwarded, in order.
    let started = events
        .iter()
        .position(|e| matches!(e, EngineEvent::TurnStarted { .. }))
        .expect("the engine announces the turn it opened");
    let finished = events
        .iter()
        .position(|e| matches!(e, EngineEvent::TurnFinished { .. }))
        .expect("the engine announces the turn it closed");
    assert!(started < finished, "TurnStarted must precede TurnFinished");

    // H3 again, mechanically: nothing the engine persisted derives from the
    // harness's payload. It carried the value; it never read it.
    let rows = leveler_storage::EventStore::load(&db, &session)
        .await
        .unwrap();
    assert!(
        !rows.iter().any(|r| r.payload.contains("processed:")),
        "the engine persisted a projection of the harness's own result type; \
         `TurnFacts<T>` is carried, not interpreted"
    );

    // H1 + H2: reopen the database the way a restart would and read the
    // durable facts back.
    drop(db);
    let db = Database::connect(&path).await.unwrap();
    let reloaded = SessionRepository::new(&db)
        .get(&session)
        .await
        .unwrap()
        .expect("the session survives a reconnect");
    assert_eq!(reloaded.goal, "process alpha");
    let turns = TurnRepository::new(&db).list(&session).await.unwrap();
    assert_eq!(turns.len(), 1, "exactly one turn ran");
    assert_eq!(
        turns[0].status, "completed",
        "a turn whose harness reported facts is completed"
    );
}

/// A foreign Harness may share the durable event stream without inheriting
/// Coding's payload parser. Even malformed Coding rows are opaque to its turn.
#[tokio::test]
async fn a_non_coding_turn_does_not_parse_coding_seed_events() {
    let db = Database::connect_in_memory().await.unwrap();
    let session = open_session(&db).await;
    for event_type in [
        "plan_updated",
        "evidence_ledger_updated",
        "progress_updated",
    ] {
        leveler_storage::EventStore::append(
            &db,
            &session,
            None,
            event_type,
            "{}",
            leveler_core::now(),
        )
        .await
        .unwrap();
    }

    let (outcome, _) = run_one(&db, &session, "opaque", false).await;
    assert_eq!(outcome.processed, "processed:opaque");
}

/// H4: a turn the runtime never finished — kill -9, not a clean cancel — is
/// reaped into `interrupted` after a restart, stays visible, and the next
/// turn runs on the same session.
#[tokio::test]
async fn an_interrupted_turn_is_visible_after_restart_and_the_next_turn_runs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("minimal.sqlite");
    let db = Database::connect(&path).await.unwrap();
    let session = open_session(&db).await;

    run_one(&db, &session, "alpha", false).await;

    // The crash: a turn row opened by a runtime that never came back.
    let crashing = engine(&db);
    let token = crashing
        .mark_running(&session, leveler_coding_workflow::AgentState::Understand)
        .await
        .unwrap();
    let crash_payload = serde_json::json!({
        "version": 1,
        "initiating_message": Message::text(Role::User, "crash-marker"),
    })
    .to_string();
    crashing
        .stores
        .turns
        .start_owned(
            &token,
            &session,
            "user",
            Some(&crash_payload),
            leveler_core::now(),
        )
        .await
        .expect("a turn row opens");
    drop(crashing);
    drop(db);

    // The restart.
    let db = Database::connect(&path).await.unwrap();
    let restarted = engine(&db);
    let reaped = reap_after_restart(&restarted, Some(&session), ReapScope::EndedBoots)
        .await
        .expect("recovery reads its own history");
    assert!(
        reaped.conflicts.is_empty(),
        "the same runtime reclaims its own task"
    );

    let turns = TurnRepository::new(&db).list(&session).await.unwrap();
    assert_eq!(turns.len(), 2);
    assert_eq!(
        turns[1].status, "interrupted",
        "the lost turn is interrupted, not silently completed or still running"
    );
    let transcript = leveler_engine::RawTranscript::load_strict(
        restarted.stores.messages.as_ref(),
        &session,
        "recovered transcript",
    )
    .await
    .unwrap()
    .messages;
    assert_eq!(
        transcript
            .iter()
            .filter(|message| message.text_content() == "crash-marker")
            .count(),
        1,
        "restart must project the accepted input exactly once"
    );

    // The next turn resumes the same session.
    let (outcome, _) = run_one(&db, &session, "beta", true).await;
    assert_eq!(
        outcome,
        MinimalResult {
            processed: "processed:beta".into()
        }
    );
    let turns = TurnRepository::new(&db).list(&session).await.unwrap();
    assert_eq!(turns.len(), 3);
    assert_eq!(turns[2].status, "completed");

    // And the engine can close the task for this harness too.
    let token = restarted.acquire_ownership(&session).await.unwrap();
    let mut terminal_observations = 0;
    restarted
        .finish_task(
            &token,
            &session,
            leveler_engine::TaskTerminal {
                outcome: TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: Some(StopReason::Answered),
                status: SessionStatus::Completed,
                state: AgentState::Complete,
                goal: None,
                warnings: Vec::new(),
                verification: None,
            },
            &mut |_| terminal_observations += 1,
        )
        .await
        .expect("the engine stamps a terminal fact for any harness");
    restarted
        .finish_task(
            &token,
            &session,
            leveler_engine::TaskTerminal {
                outcome: TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: Some(StopReason::Answered),
                status: SessionStatus::Completed,
                state: AgentState::Complete,
                goal: None,
                warnings: Vec::new(),
                verification: None,
            },
            &mut |_| terminal_observations += 1,
        )
        .await
        .expect("retrying the same terminal epoch is idempotent");
    assert_eq!(
        terminal_observations, 1,
        "a replayed terminal fact must not be projected twice"
    );
}

/// A task terminal decides whether an open question can still be answered.
///
/// Cancellation is the user ending the task: the asking turn's waiter is
/// gone, so the question must not stay answerable. An interruption is the
/// process gap recovery exists for: the question must survive it, or a
/// client restart would silently discard the user's pending decision.
#[tokio::test]
async fn a_cancelled_task_closes_its_question_but_an_interrupted_one_keeps_it() {
    for (outcome, status, state) in [
        (
            TaskOutcome::Cancelled,
            SessionStatus::Cancelled,
            AgentState::Cancelled,
        ),
        (
            TaskOutcome::Interrupted,
            SessionStatus::Interrupted,
            AgentState::Execute,
        ),
    ] {
        let db = Database::connect_in_memory().await.unwrap();
        let session = open_session(&db).await;
        let engine = engine(&db);
        let token = engine.acquire_ownership(&session).await.unwrap();
        let turn = engine
            .stores
            .turns
            .start_owned(&token, &session, "user", None, leveler_core::now())
            .await
            .unwrap();
        let turn = leveler_core::TurnId::new(turn.id);
        EventLog::new_owned(
            engine.stores.events.as_ref(),
            session.clone(),
            token.clone(),
        )
        .append(
            Some(&turn),
            EngineEvent::ClarificationRequested {
                id: leveler_core::ClarificationId::new("c1"),
                question: "Which ledger?".into(),
                options: vec!["A".into()],
                call_id: "call-1".into(),
                tool: "request_user_input".into(),
                questions: Vec::new(),
            },
            &mut |_| {},
        )
        .await
        .unwrap();

        engine
            .finish_task(
                &token,
                &session,
                leveler_engine::TaskTerminal {
                    outcome,
                    reason: None,
                    failure: None,
                    stop: None,
                    status,
                    state,
                    goal: None,
                    warnings: Vec::new(),
                    verification: None,
                },
                &mut |_| {},
            )
            .await
            .unwrap();

        let pending = EventLog::new(engine.stores.events.as_ref(), session.clone())
            .pending_clarifications()
            .await
            .unwrap();
        if outcome == TaskOutcome::Cancelled {
            assert!(
                pending.is_empty(),
                "a cancelled task cannot keep a question open"
            );
            let settlement = EventLog::new(engine.stores.events.as_ref(), session.clone())
                .clarification_settlement(&leveler_core::ClarificationId::new("c1"))
                .await
                .unwrap()
                .expect("the cancelled question has a durable terminal");
            assert_eq!(settlement.outcome, "cancelled");
        } else {
            assert_eq!(
                pending.len(),
                1,
                "an interrupted task's question must survive recovery"
            );
        }
    }
}

/// H6: this proof is worthless if it quietly leans on the coding harness.
/// Read the file back and check.
#[test]
fn the_second_harness_does_not_reach_for_the_coding_harness() {
    let source = std::fs::read_to_string(Path::new(file!()))
        .or_else(|_| {
            std::fs::read_to_string(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests")
                    .join("minimal_harness.rs"),
            )
        })
        .expect("this test file is readable");
    for forbidden in ["leveler_agent", "leveler_tools", "leveler_verifier"] {
        assert!(
            !source
                .lines()
                .filter(|l| l.trim_start().starts_with("use ")
                    || l.trim_start().starts_with("leveler_"))
                .any(|l| l.contains(forbidden)),
            "the second harness imports `{forbidden}`; then it is not a second \
             harness, it is the coding harness wearing a smaller name"
        );
    }
}

/// H6 (F9.3): a harness with no child semantics still gets its ghosts closed.
///
/// The second harness has no roles, no findings and no `LostChildVoice`. A
/// child a dead window started and never finished must STILL receive a
/// truthful terminal — attributed to the turn it started in, `ok: false`, and
/// with no contribution, because nobody here can compute one.
///
/// This is the F9.3 proof read from the other side: settling a lost child is
/// engine mechanics, and only what the child CONTRIBUTED needs a harness.
#[tokio::test]
async fn the_engine_settles_a_ghost_child_for_a_harness_with_no_child_semantics() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::connect(&dir.path().join("minimal.sqlite"))
        .await
        .unwrap();
    let session = open_session(&db).await;

    // A dead window: a turn that opened a child and never reported it. Its
    // boot is gone, so the next boot may take the session over.
    let dead = engine(&db);
    let dead_token = dead.acquire_ownership(&session).await.unwrap();
    let lost_in = dead
        .stores
        .turns
        .start_owned(&dead_token, &session, "user", None, leveler_core::now())
        .await
        .unwrap();
    let lost_in = leveler_core::TurnId::new(lost_in.id);
    EventLog::new(&db, session.clone())
        .append(
            Some(&lost_in),
            EngineEvent::SubAgentStarted {
                id: "ghost-1".into(),
                nickname: "Helper".into(),
                // A role label this harness never assigns meaning to.
                role: "whatever".into(),
                task: "something".into(),
                profile_id: None,
                profile_role: None,
                read_only: false,
                spec: None,
            },
            &mut |_| {},
        )
        .await
        .unwrap();

    let (_, events) = run_one(&db, &session, "alpha", false).await;

    let settled = events
        .iter()
        .find_map(|e| match e {
            EngineEvent::SubAgentFinished {
                id,
                ok,
                contribution,
                summary,
                outcome,
                stop,
                ..
            } if id == "ghost-1" => {
                Some((*ok, contribution.clone(), summary.clone(), *outcome, *stop))
            }
            _ => None,
        })
        .expect("the engine settles a ghost with no harness help at all");
    assert!(!settled.0, "a child that never reported did not succeed");
    assert!(
        settled.1.is_none(),
        "no voice, no contribution: the engine must not invent one"
    );
    assert!(
        settled.3.is_none(),
        "no voice, no four-way reading: the engine must not invent one"
    );
    assert_eq!(
        settled.4,
        Some(leveler_lifecycle::ChildStop::Lost),
        "how the activation ended IS the engine's to say"
    );
    assert!(
        settled.2.contains("Helper") && settled.2.contains("lost"),
        "the terminal states the lifecycle fact: {}",
        settled.2
    );

    // R2: attributed to the turn the child STARTED in, not the turn that
    // happened to reconcile it.
    let rows = leveler_storage::EventStore::load(&db, &session)
        .await
        .unwrap();
    let attributed = rows
        .iter()
        .find(|r| r.payload.contains("ghost-1") && r.payload.contains("sub_agent_finished"))
        .expect("the terminal is durable");
    assert_eq!(
        attributed.turn_id.as_deref(),
        Some(lost_in.as_str()),
        "a recovered terminal belongs to the turn that lost the child"
    );

    // R1 + R3: reconciled once. A second turn finds no ghost and writes no
    // second terminal.
    let (_, again) = run_one(&db, &session, "beta", true).await;
    assert!(
        !again
            .iter()
            .any(|e| matches!(e, EngineEvent::SubAgentFinished { id, .. } if id == "ghost-1")),
        "the first terminal fact wins; the engine must not settle it twice"
    );
}

/// A turn that ends while a child it announced never reported: the engine's
/// turn-end reconciliation says HOW that activation ended, from the turn's own
/// terminal — a cancelled turn cancelled its child.
#[tokio::test]
async fn a_child_left_open_by_a_cancelled_turn_is_settled_as_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::connect(&dir.path().join("minimal.sqlite"))
        .await
        .unwrap();
    let session = open_session(&db).await;
    let engine = engine(&db);
    let token = engine
        .mark_running(&session, AgentState::Understand)
        .await
        .unwrap();
    let log = EventLog::new_owned(&db, session.clone(), token.clone());
    let runner = TurnRunner {
        stores: &engine.stores,
        token,
        session_id: session.clone(),
        log: &log,
        approver: Arc::new(NoHuman),
        clarifier: Arc::new(AutoClarify),
        lost_child_voice: None,
    };
    let mut events = Vec::new();
    let result = runner
        .run_turn(
            TurnKind::User,
            TurnStart::Fresh(Message::text(Role::User, "go")),
            &mut |event| events.push(event),
            CancellationToken::new(),
            |ports: TurnPorts| async move {
                ports.emitter.emit(EngineEvent::SubAgentStarted {
                    id: "open-1".into(),
                    nickname: "Helper".into(),
                    role: "whatever".into(),
                    task: "something".into(),
                    profile_id: None,
                    profile_role: None,
                    read_only: true,
                    spec: None,
                });
                Err::<TurnFacts<MinimalResult>, _>(TurnFailure {
                    cancelled: true,
                    detail: "stopped".into(),
                    stale_ownership: false,
                    model: None,
                    model_steps: 0,
                    modified_files: Vec::new(),
                })
            },
        )
        .await;
    assert!(result.is_err(), "a cancelled turn reports its cancellation");

    let stop = events.iter().find_map(|e| match e {
        EngineEvent::SubAgentFinished { id, stop, .. } if id == "open-1" => Some(*stop),
        _ => None,
    });
    assert_eq!(stop, Some(Some(leveler_lifecycle::ChildStop::Cancelled)));
}

/// An interrupted turn is not nothing: the terminal record keeps the rounds it
/// ran and the files it changed, so the next turn can see what already
/// happened instead of being handed a blank slate.
#[tokio::test]
async fn an_interrupted_turn_keeps_its_rounds_and_modified_files() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::connect(&dir.path().join("minimal.sqlite"))
        .await
        .unwrap();
    let session = open_session(&db).await;
    let engine = engine(&db);
    let token = engine
        .mark_running(&session, AgentState::Understand)
        .await
        .unwrap();
    let log = EventLog::new_owned(&db, session.clone(), token.clone());
    let runner = TurnRunner {
        stores: &engine.stores,
        token,
        session_id: session.clone(),
        log: &log,
        approver: Arc::new(NoHuman),
        clarifier: Arc::new(AutoClarify),
        lost_child_voice: None,
    };
    let mut events = Vec::new();
    let _ = runner
        .run_turn(
            TurnKind::User,
            TurnStart::Fresh(Message::text(Role::User, "go")),
            &mut |event| events.push(event),
            CancellationToken::new(),
            |_ports: TurnPorts| async move {
                Err::<TurnFacts<MinimalResult>, _>(TurnFailure {
                    cancelled: true,
                    detail: "esc".into(),
                    stale_ownership: false,
                    model: None,
                    model_steps: 7,
                    modified_files: vec!["inventory/core.py".into(), "inventory/storage.py".into()],
                })
            },
        )
        .await;
    let finished = events
        .iter()
        .find_map(|event| match event {
            EngineEvent::TurnFinished {
                outcome,
                model_steps,
                modified_files,
                ..
            } => Some((*outcome, *model_steps, modified_files.clone())),
            _ => None,
        })
        .expect("the interrupted turn still records a terminal");
    assert_eq!(finished.0, TurnOutcome::Interrupted);
    assert_eq!(
        finished.1, 7,
        "an interruption must not erase the rounds that actually ran"
    );
    assert_eq!(
        finished.2,
        vec![
            "inventory/core.py".to_string(),
            "inventory/storage.py".to_string()
        ],
        "an interruption must not erase the files that actually changed"
    );
}
