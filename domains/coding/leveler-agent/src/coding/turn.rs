//! Driving one engine turn with a coding executor.
//!
//! The engine opens the turn and hands over [`TurnPorts`]; everything here is
//! the harness's half — which executor to build, what to seed it with, how its
//! events map onto the engine's vocabulary, and which entry point a given
//! input calls.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use leveler_coding_workflow::{EvidenceLedger, ObjectiveAnchor, PlanState, ProgressLedger};
use leveler_core::SessionId;
use leveler_engine::{
    EngineError, EngineEvent, LostChild, LostChildNote, LostChildVoice, TranscriptSink, TurnFacts,
    TurnFailure, TurnPorts,
};
use leveler_model::{ContentPart, Message, TranscriptOrigin};
use leveler_storage::EventStore;

use crate::coding::checkpoint::{CodingCheckpointContext, CodingCompactionCheckpoint};
use crate::coding::factory::{ExecutorFactory, TurnProfile};
use crate::executor::goal_verification::{
    PendingCommand, RegisteredCheckStart, VerificationFacts, VerificationRun, command_identity,
};
use crate::sub_agent::SettledChildNotice;
use crate::{AgentError, AgentEvent, AgentOutcome, DriveAborted, Executor};

/// What the executor starts from this turn.
pub enum TurnInput {
    /// A fresh goal (seeds system + user messages). Optional `prior` is the
    /// bounded session history so multi-turn Goal can refer to earlier turns.
    Goal {
        goal: String,
        /// Original user content, preserved in both WAL and transcript.
        content: Vec<ContentPart>,
        /// Recorded on the transcript row. Not inferred from `Role::User`.
        origin: TranscriptOrigin,
        prior: Vec<Message>,
        goal_id: leveler_core::GoalId,
        /// Commands this goal already ran in earlier windows, rebuilt from
        /// its durable events. The completion gate judges the task, not just
        /// the window that happens to be open.
        verification: VerificationFacts,
        /// This turn continues a goal that already ran windows, rather than
        /// opening one. The goal's plan belongs to the same goal, so it is the
        /// active declaration again: a new window must see the steps it
        /// already completed instead of re-planning from nothing.
        continuing: bool,
    },
    /// A resumed transcript (drive continues mid-conversation).
    ///
    /// `instruction` is the continuation message the user just sent (a bare
    /// `继续` or an amendment such as `继续，但是先不要跑测试`). It is already
    /// persisted by the caller; the driver appends it after the seeded prior
    /// so the model reads it in context, and the original objective stays the
    /// first user message rather than the continuation phrase.
    Resume {
        prior: Vec<Message>,
        instruction: Option<Message>,
        /// Host-resolved from the interrupted turn payload. Context assembly
        /// and the executor consume this same value.
        objective: ObjectiveAnchor,
        /// Root plus every persisted continuation turn in this lineage. State
        /// seeds must never escape this set into an older session epoch.
        lineage_turn_ids: Vec<leveler_core::TurnId>,
        root_turn_id: leveler_core::TurnId,
        goal_id: Option<leveler_core::GoalId>,
        /// See [`TurnInput::Goal::verification`].
        verification: VerificationFacts,
    },
    /// A conversational turn: prior transcript + new content parts.
    Content {
        prior: Vec<Message>,
        content: Vec<ContentPart>,
        /// Recorded on the transcript row. Not inferred from `Role::User`.
        origin: TranscriptOrigin,
    },
}

/// Join the text parts of a multimodal user message (objective anchors and
/// task-text both read the request through this one view).
pub(crate) fn content_text(content: &[ContentPart]) -> String {
    content
        .iter()
        .filter_map(|part| match part {
            ContentPart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Durable objective text for multimodal user input. Images are represented
/// without persisting base64 bytes or remote URLs into prompt-facing text.
pub(crate) fn content_objective_text(content: &[ContentPart]) -> String {
    let text = content_text(content);
    let images = content
        .iter()
        .filter(|part| matches!(part, ContentPart::Image { .. }))
        .count();
    match (text.trim().is_empty(), images) {
        (false, 0) => text,
        (false, count) => format!("{text}\n[{count} image attachment(s)]"),
        (true, count) if count > 0 => format!("[{count} image attachment(s)]"),
        _ => "[non-text user request]".to_string(),
    }
}

/// Whether this turn starts without the file observations an earlier turn
/// made. A later turn either continues prior assistant work (Content), continues
/// a goal that already ran windows, or is an explicit Resume. Within one
/// process the observations are shared, so the flag is harmless there; after a
/// restart it is the only thing that keeps an overwrite of an unread file from
/// succeeding.
///
/// A Content turn's `prior` also carries this turn's user message (and may
/// carry a system notice), so a non-empty list is not evidence of earlier
/// work. An assistant message is: it is what any earlier turn that could have
/// read a file produced.
fn requires_file_observation(input: &TurnInput) -> bool {
    fn prior_work(prior: &[Message]) -> bool {
        prior
            .iter()
            .any(|message| message.role == leveler_model::Role::Assistant)
    }
    match input {
        TurnInput::Resume { .. } => true,
        TurnInput::Goal {
            prior, continuing, ..
        } => *continuing || prior_work(prior),
        TurnInput::Content { prior, .. } => prior_work(prior),
    }
}

/// Build the turn's executor, run it, and report the facts the engine records.
///
/// Every durable side of the turn arrives through `ports`: the executor never
/// touches storage itself, and the engine never sees the executor.
pub async fn drive_turn(
    factory: &ExecutorFactory,
    profile: TurnProfile,
    input: TurnInput,
    seed_task_state: bool,
    session_id: SessionId,
    events: Arc<dyn EventStore>,
    goal_verification: Option<Arc<dyn crate::executor::GoalVerificationSource>>,
    checkpoint_context: Option<CodingCheckpointContext>,
    ports: TurnPorts,
    cancellation: CancellationToken,
) -> Result<TurnFacts<AgentOutcome>, TurnFailure> {
    // Only a turn that continues the prior task epoch's work continues its
    // active Plan: an explicit resume, or a Goal turn that continues the
    // goal which declared the plan. Fresh Goal/Content turns still seed
    // runtime truth such as ledger, progress and running children, but a
    // terminal historical Plan must not become active merely because its
    // final declaration retained open rows.
    let resumes_task_epoch = matches!(&input, TurnInput::Resume { .. });
    let continues_goal = matches!(
        &input,
        TurnInput::Goal {
            continuing: true,
            ..
        }
    );
    let continues_epoch = resumes_task_epoch || continues_goal;
    let seed_scope = match &input {
        TurnInput::Resume {
            lineage_turn_ids, ..
        } => Some(lineage_turn_ids.as_slice()),
        _ => None,
    };
    let TurnPorts {
        turn_id,
        emitter,
        mut sink,
        model_requests,
        budget_scope,
        finished_children,
        resumed_children,
        lost_children,
        barrier,
        operations,
        fence,
        goals,
        approver,
        clarifier,
    } = ports;
    let checkpoint_scope = match &input {
        TurnInput::Goal { goal_id, .. } => {
            Some(crate::coding::checkpoint::GoalCheckpointScope::new(
                goal_id.clone(),
                turn_id.clone(),
                vec![turn_id.clone()],
            ))
        }
        TurnInput::Resume {
            root_turn_id,
            lineage_turn_ids,
            goal_id: Some(goal_id),
            ..
        } => {
            let mut turn_ids = lineage_turn_ids.clone();
            turn_ids.push(turn_id.clone());
            Some(crate::coding::checkpoint::GoalCheckpointScope::new(
                goal_id.clone(),
                root_turn_id.clone(),
                turn_ids,
            ))
        }
        _ => None,
    };
    let seeds = if seed_task_state {
        Some(
            load_coding_seeds(events.as_ref(), &session_id, seed_scope)
                .await
                .map_err(seed_failure)?,
        )
    } else {
        None
    };
    let is_goal_profile = matches!(profile, TurnProfile::Goal { .. });
    // The user's answers to this session's questions survive a resume, a
    // replay or a compaction. The transcript cannot stand in for them: an
    // answer reaches the model as a tool result, and a tool result is not
    // user authority. The durable request/answered pair is where the person's
    // own words are recorded once.
    let clarification_answers = load_clarification_answers(events.as_ref(), &session_id)
        .await
        .map_err(seed_failure)?;
    // The raw request text, when the caller has one. Resume turns carry no
    // new request, so they stay unclassified.
    let task_text: Option<String> = match &input {
        TurnInput::Goal { goal, .. } => Some(goal.clone()),
        TurnInput::Content { content, .. } => {
            let text = content_text(content);
            (!text.is_empty()).then_some(text)
        }
        TurnInput::Resume { .. } => None,
    };
    // A goal's earlier windows are this window's requirement authority too.
    // The turn boundary is a runtime fact, not the person withdrawing what
    // they asked for; only the SAME goal's delivered text is included, and the
    // loader reads durable journal/payload facts rather than the compactable
    // transcript. `declare_intent` deliberately keeps using this window only.
    let goal_lineage_inputs = match (&input, checkpoint_context.as_ref()) {
        (TurnInput::Goal { goal_id, .. }, Some(context)) => {
            crate::coding::goal_authority::goal_lineage_inputs(
                &context.engine.stores,
                &session_id,
                goal_id,
            )
            .await
            .map_err(seed_failure)?
        }
        (
            TurnInput::Resume {
                goal_id: Some(goal_id),
                ..
            },
            Some(context),
        ) => crate::coding::goal_authority::goal_lineage_inputs(
            &context.engine.stores,
            &session_id,
            goal_id,
        )
        .await
        .map_err(seed_failure)?,
        _ => Vec::new(),
    };

    // Whether this turn's user message can change an EXISTING goal's
    // lifecycle. A fresh Goal turn opens one, so it has nothing to declare;
    // a continuation, a resume that carries a new instruction, or a Chat
    // message while a goal is running does. This is a typed fact from the
    // input variant and the durable goal store, never a reading of the text.
    let lifecycle_message = match &input {
        TurnInput::Goal { continuing, .. } => *continuing,
        TurnInput::Resume {
            instruction,
            goal_id,
            ..
        } => instruction.is_some() && goal_id.is_some(),
        TurnInput::Content { .. } => !goals
            .running_goals()
            .await
            .map_err(|error| match error {
                leveler_engine::PortError::StaleOwnership(detail) => {
                    seed_failure(EngineError::StaleOwnership(detail))
                }
                other => seed_failure(EngineError::Execution {
                    detail: other.to_string(),
                    model: None,
                }),
            })?
            .is_empty(),
    };

    let mut executor: Executor = factory
        .build(profile, task_text.as_deref())
        .await
        .map_err(|error| TurnFailure {
            cancelled: false,
            detail: error.to_string(),
            stale_ownership: false,
            model: None,
            model_steps: 0,
            modified_files: Vec::new(),
        })?
        .with_turn_id(turn_id.clone())
        .with_live_model_switch(factory.model_switch.clone())
        .with_approver(approver)
        .with_clarifier(clarifier)
        // Side-effect barrier: tool dispatch waits until the announcing
        // canonical events are durable in this turn's event log.
        .with_event_barrier(barrier)
        .with_model_request_store(model_requests.clone(), session_id.clone())
        .with_budget_scope(budget_scope.clone())
        // Ownership fence: after the barriers, before dispatch, the host
        // re-proves this runtime still owns the task. Inherited by delegated
        // child executors.
        .with_operations(operations)
        .with_execution_fence(fence)
        // Durable identity for a `/goal` declared while this Chat turn runs.
        .with_goal_binder(goals.clone())
        .with_lifecycle_message(lifecycle_message)
        // What this goal already proved in earlier windows (resume / retry).
        .with_verification_facts(match &input {
            TurnInput::Goal { verification, .. } | TurnInput::Resume { verification, .. } => {
                verification.clone()
            }
            TurnInput::Content { .. } => VerificationFacts::default(),
        })
        .with_clarification_answers(clarification_answers)
        .with_goal_lineage_inputs(goal_lineage_inputs);
    // The first request's tool surface must know whether the bound goal owes
    // an `effect` before the drive starts. A Goal/Resume drive seeds its
    // verification goal up front, so waiting for the drive's request hook
    // would hide `effect_id` on exactly the window that needs to bind it.
    if let Ok(items) = goals.requirements().await {
        executor.set_goal_has_effect(items.iter().any(|item| {
            item.kind == leveler_coding_workflow::RequirementKind::Effect && item.is_owed()
        }));
    }
    if let Some(source) = goal_verification {
        executor = executor.with_goal_verification_source(source);
    }

    // A turn that continues earlier work has no file observations of its own
    // after a restart. Existing files it wants to overwrite are unknown
    // versions: require a fresh read first. This covers an explicit Resume, a
    // continued goal window, and an ordinary `--session` reopen (a Content
    // turn carrying prior messages). New files remain creatable; the first
    // turn of a fresh session keeps the old behavior.
    if requires_file_observation(&input) {
        executor.set_require_file_observation(true);
    }

    if let (Some(context), Some(scope)) = (checkpoint_context, checkpoint_scope) {
        executor = executor.with_compaction_checkpoint(Arc::new(CodingCompactionCheckpoint::new(
            context.engine,
            session_id.clone(),
            scope,
            context.workspace,
            emitter.clone(),
        )));
    }

    // Open task state keeps ledger/progress (including running-child truth)
    // across boundaries. Plan is narrower: only a turn that continues the
    // prior epoch's work makes the prior declaration active again; fresh
    // inputs retain it as history.
    if let Some(seeds) = seeds {
        if continues_epoch && let Some(plan) = seeds.plan {
            executor = executor.with_seeded_plan(plan);
        }
        if let Some(ledger) = seeds.ledger {
            executor = executor.with_seeded_ledger(ledger);
        }
        if let Some(mut progress) = seeds.progress {
            // F9.2: the `outstanding_children` encoding is THIS crate's, so the
            // reconciliation against the engine's durable terminal facts
            // happens here. The engine carries the facts; it does not decode
            // them.
            let settled = reconcile_outstanding_children(
                &mut progress.outstanding_children,
                &finished_children,
            );
            // A resumed child is relaunched (and re-listed) by the drive; a
            // lost one must be named even when its outstanding entry never
            // became durable before the window died.
            progress.outstanding_children.retain(|entry| {
                let id = entry.split('|').next().unwrap_or("");
                !resumed_children.iter().any(|child| child.id == id)
            });
            for child in &lost_children {
                if !progress
                    .outstanding_children
                    .iter()
                    .any(|entry| entry.split('|').next() == Some(child.id.as_str()))
                {
                    progress
                        .outstanding_children
                        .push(format!("{}|{}|{}|", child.id, child.nickname, child.role));
                }
            }
            executor = executor.with_seeded_progress(progress);
            if !settled.is_empty() {
                executor = executor.with_restart_settled_children(settled);
            }
        }
    }

    let inherited = executor.seeded_progress_for_budget();
    let scoped_progress = persisted_budget_progress(events.as_ref(), &session_id, &budget_scope)
        .await
        .map_err(seed_failure)?;
    if resumes_task_epoch
        && scoped_progress.is_none()
        && inherited.budget_scope.is_none()
        && (inherited.cumulative_model_tokens > 0 || inherited.cumulative_cost_usd_micros > 0)
        && (executor.budget_limits().max_model_tokens.is_some()
            || executor.budget_limits().max_cost_usd_micros.is_some())
    {
        return Err(seed_failure(EngineError::Config("cannot reconstruct capped legacy task budget: request scope attribution is unavailable".into())));
    }
    let progress = reconcile_model_spend(
        scoped_progress.unwrap_or_else(|| inherited.clone()),
        model_requests.as_ref(),
        &session_id,
        &budget_scope,
    )
    .await
    .map_err(seed_failure)?;
    executor = executor.with_seeded_progress(progress);

    let resumable = crate::coding::child_session::load_resumable_children(
        events.as_ref(),
        &session_id,
        &resumed_children,
    )
    .await
    .map_err(seed_failure)?;
    if !resumable.is_empty() {
        executor = executor.with_resumed_children(resumable);
    }

    let registry = factory.registry.clone();
    let mut forward = |event: AgentEvent| {
        let mut event = EngineEvent::from(event);
        // The harness owns the registry, so it stamps the tool's declared
        // risk before the fact leaves for the log. Crash recovery reads this
        // to decide whether replaying the call unattended is safe, so a
        // `ToolCallStarted` that reaches the log without it is not recoverable.
        if let EngineEvent::ToolCallStarted { name, risk, .. } = &mut event {
            *risk = registry.get(name).map(|tool| tool.risk());
        }
        emitter.emit(event);
    };
    let result = match input {
        TurnInput::Goal {
            goal,
            content,
            origin,
            prior,
            goal_id: _,
            verification: _,
            continuing: _,
        } => {
            let objective =
                leveler_coding_workflow::ObjectiveAnchor::from_session_goal(goal.as_str());
            executor
                .with_objective(objective)
                .run_conversation_tracked(
                    prior,
                    content,
                    origin,
                    &mut forward,
                    &mut sink,
                    cancellation.clone(),
                )
                .await
        }
        TurnInput::Resume {
            mut prior,
            instruction,
            objective,
            lineage_turn_ids: _,
            root_turn_id: _,
            goal_id: _,
            verification: _,
        } => {
            // Persist the continuation message before running: it is this
            // turn's user input, and the transcript must match what the user
            // sent (the engine's write-ahead payload already names it for
            // crash recovery).
            let continuation_request = instruction.as_ref().map(Message::text_content);
            if let Some(message) = instruction {
                if let Err(error) =
                    TranscriptSink::append(&mut sink, std::slice::from_ref(&message)).await
                {
                    return Err(unstarted_failure(AgentError::from(error)));
                }
                prior.push(message);
                // Resume rebuilds its control contract separately. The user's
                // continuation remains the only new conversation message.
            }
            executor
                .with_objective(objective)
                .resume_tracked_with_instruction(
                    prior,
                    continuation_request.as_deref(),
                    &mut forward,
                    &mut sink,
                    cancellation.clone(),
                )
                .await
        }
        TurnInput::Content {
            prior,
            content,
            origin,
        } => {
            let text = content_objective_text(&content);
            let objective = if is_goal_profile {
                leveler_coding_workflow::ObjectiveAnchor::from_session_goal(text)
            } else {
                leveler_coding_workflow::ObjectiveAnchor::from_user_message(text)
            };
            executor
                .with_objective(objective)
                .run_conversation_tracked(
                    prior,
                    content,
                    origin,
                    &mut forward,
                    &mut sink,
                    cancellation.clone(),
                )
                .await
        }
    };
    // Every sender this turn handed out goes with it: the engine's pump
    // drains to close only once the last one is gone.
    drop(emitter);
    let mut result = result;
    // A Chat turn upgraded by `/goal` bound a durable goal mid-flight. The
    // terminal for this turn must name it, or a completed upgrade would leave
    // a running goal row with no run that ever settles it.
    if let Ok(outcome) = result.as_mut() {
        outcome.bound_goal = goals.bound();
    }
    match result {
        Ok(outcome) => Ok(TurnFacts {
            stop: outcome.stop_reason,
            model_steps: outcome.model_steps,
            modified_files: outcome.modified_files.clone(),
            outcome,
        }),
        Err(error) => Err(failure(error)),
    }
}

/// Rebuild the mechanical verification facts a goal already produced.
///
/// The live gate records each command execution in memory for the window it
/// runs in. A resumed goal — or a retry after `blocked` — starts a new window,
/// and judging it on that window alone would answer "that command never ran in
/// this task" about a command the task actually ran. Facts are rebuilt from the
/// goal's own durable events, scoped by turn lineage so an unrelated goal's
/// commands cannot vouch for this one.
///
/// Only observed facts are reconstructed: the command text, whether it
/// succeeded, the model step that ran it, and the ledger's mutation count at
/// that point (which is what "after the last file change" compares).
pub(crate) async fn load_goal_verification(
    stores: &leveler_storage::EngineStores,
    session_id: &SessionId,
    goal_id: &leveler_core::GoalId,
) -> Result<VerificationFacts, EngineError> {
    let mut facts = collect_goal_verification(stores, session_id, goal_id).await?;
    let items = stores.goals.requirements(goal_id).await?;
    crate::executor::goal_verification::retain_verification_runs(
        &mut facts.runs,
        &items,
        &Default::default(),
    );
    Ok(facts)
}

/// Resolve cited call ids that are outside the live/bounded record.
///
/// The rebuilt facts are the same authority the live window uses; this lookup
/// only answers "what does the durable record say about THIS call id", so a
/// citation older than the retained window is not turned into "never ran". The
/// returned classification distinguishes another lineage from a genuinely
/// missing call: those are different facts and must not share a message.
pub(crate) async fn load_goal_verification_calls(
    stores: &leveler_storage::EngineStores,
    session_id: &SessionId,
    goal_id: &leveler_core::GoalId,
    call_ids: &[String],
) -> Result<crate::executor::DurableCalls, EngineError> {
    use crate::executor::DurableCall;
    let wanted: std::collections::HashSet<&str> = call_ids.iter().map(String::as_str).collect();
    let mut calls = crate::executor::DurableCalls::default();
    if wanted.is_empty() {
        return Ok(calls);
    }
    let facts = collect_goal_verification(stores, session_id, goal_id).await?;
    for id in call_ids {
        if let Some(run) = facts
            .runs
            .iter()
            .rev()
            .find(|run| run.call_id.as_deref() == Some(id.as_str()))
        {
            calls
                .resolved
                .insert(id.clone(), DurableCall::Run(run.clone()));
        } else if let Some(pending) = facts
            .pending
            .iter()
            .find(|pending| pending.call_id.as_deref() == Some(id.as_str()))
        {
            calls
                .resolved
                .insert(id.clone(), DurableCall::Pending(pending.clone()));
        }
    }
    // The gate also asks "did this command fail later?". Carry every durable
    // run of a resolved command so that check sees history older than the
    // bounded live window, in durable order.
    let labels: std::collections::HashSet<&str> = calls
        .resolved
        .values()
        .filter_map(|call| match call {
            DurableCall::Run(run) => Some(run.label.as_str()),
            _ => None,
        })
        .collect();
    calls.related_runs = facts
        .runs
        .iter()
        .filter(|run| labels.contains(run.label.as_str()))
        .cloned()
        .collect();
    let unresolved: Vec<&String> = call_ids
        .iter()
        .filter(|id| !calls.resolved.contains_key(*id))
        .collect();
    if unresolved.is_empty() {
        return Ok(calls);
    }
    // Not evidence for this goal. Distinguish "the call never existed" from
    // "it exists under another lineage" from the same durable event log.
    let turns = stores.turns.list_for_session(session_id).await?;
    let goal_turns: std::collections::HashSet<&str> = turns
        .iter()
        .filter(|turn| {
            turn.payload
                .as_deref()
                .and_then(|payload| leveler_engine::decode_turn_continuation(payload).ok())
                .and_then(|lineage| lineage.goal_id)
                .is_some_and(|id| &id == goal_id)
        })
        .map(|turn| turn.id.as_str())
        .collect();
    let mut seen: std::collections::HashMap<String, bool> = std::collections::HashMap::new();
    let rows = stores.events.load(session_id).await?;
    for row in &rows {
        let Ok(event) = EngineEvent::from_payload(&row.payload) else {
            continue;
        };
        let call_id = match &event {
            EngineEvent::ToolCallStarted { call_id, .. }
            | EngineEvent::ToolCallFinished { call_id, .. } => call_id,
            _ => continue,
        };
        if !wanted.contains(call_id.as_str()) || calls.resolved.contains_key(call_id) {
            continue;
        }
        let in_goal = row
            .turn_id
            .as_deref()
            .is_some_and(|turn| goal_turns.contains(turn));
        let entry = seen.entry(call_id.clone()).or_insert(false);
        *entry |= in_goal;
    }
    for id in unresolved {
        let in_goal = seen.get(id).copied().unwrap_or(false);
        calls.resolved.insert(
            id.clone(),
            if in_goal {
                // It ran in this goal but produced no citable execution fact
                // (not a command, or only a start that was already reported).
                DurableCall::Missing
            } else if seen.contains_key(id) {
                DurableCall::OtherLineage
            } else {
                DurableCall::Missing
            },
        );
    }
    Ok(calls)
}

/// The built-in serial command increments its scoped command budget before
/// dispatch, then publishes its execution window before the terminal. A
/// refusal goes straight from announcement to result without spending a
/// command. Require both budget observations and consult the exact journal
/// key so a partially recorded execution cannot be mistaken for a refusal.
async fn confirmed_effect_refusal(
    stores: &leveler_storage::EngineStores,
    session: &SessionId,
    goal: &leveler_core::GoalId,
    rows: &[leveler_storage::EventRecord],
    finish_index: usize,
    call_id: &str,
    arguments: &serde_json::Value,
) -> Result<bool, EngineError> {
    use leveler_engine_core::tool_host::OperationScope;
    let finish = &rows[finish_index];
    let (Some(store), Some(turn), Some(start)) = (
        &stores.operations,
        &finish.turn_id,
        rows[..finish_index].last(),
    ) else {
        return Ok(false);
    };
    if start.turn_id != finish.turn_id || start.sequence.checked_add(1) != Some(finish.sequence) {
        return Ok(false);
    }
    let Ok(EngineEvent::ToolCallStarted {
        call_id: id,
        name,
        parallel: false,
        risk: Some(_),
        agent_id: None,
        model_step: Some(step),
        ..
    }) = EngineEvent::from_payload(&start.payload)
    else {
        return Ok(false);
    };
    if id != call_id || name != "command" || step == 0 {
        return Ok(false);
    }
    let progress = |row: &&leveler_storage::EventRecord| {
        row.turn_id == finish.turn_id && row.event_type == "progress_updated"
    };
    let spend = |row: &leveler_storage::EventRecord| {
        // Older ledgers default omitted counters to zero when deserialized.
        // A default is not an observation.
        let event: serde_json::Value = serde_json::from_str(&row.payload).ok()?;
        if event.get("type")?.as_str()? != "progress_updated" {
            return None;
        }
        let ledger = event.get("payload")?.get("ledger")?;
        if ledger.get("budget_scope")?.as_str()? != goal.as_str() {
            return None;
        }
        Some((
            u32::try_from(ledger.get("cumulative_rounds")?.as_u64()?).ok()?,
            u32::try_from(ledger.get("cumulative_commands")?.as_u64()?).ok()?,
        ))
    };
    let before = rows[..finish_index]
        .iter()
        .rev()
        .find(progress)
        .and_then(spend);
    let after = rows[finish_index + 1..]
        .iter()
        .find(progress)
        .and_then(spend);
    let (Some((round, count)), Some((next_round, next_count))) = (before, after) else {
        return Ok(false);
    };
    if round < step || next_round < round || count != next_count || count == u32::MAX {
        return Ok(false);
    }
    // Mirror the two effect admission paths. Ordinary verification failures
    // still belong in the history, even if they have no process exit code.
    if arguments.get("effect_id").is_none() {
        let Some(line) = arguments.get("command").and_then(serde_json::Value::as_str) else {
            return Ok(false);
        };
        if !stores.goals.requirements(goal).await?.iter().any(|item| {
            item.kind == leveler_coding_workflow::RequirementKind::Effect
                && item.target.as_deref().is_some_and(|target| {
                    crate::executor::goal_verification::command_line_requires_binding(line, target)
                })
        }) {
            return Ok(false);
        }
    }
    let command = OperationScope::command_id(
        &leveler_core::TurnId::new(turn.clone()),
        "main",
        step,
        call_id,
    );
    let id = OperationScope::operation_id(session, &command);
    Ok(store.get(session, &id).await?.is_none())
}

/// Rebuild the goal's complete execution record from its durable events.
async fn collect_goal_verification(
    stores: &leveler_storage::EngineStores,
    session_id: &SessionId,
    goal_id: &leveler_core::GoalId,
) -> Result<VerificationFacts, EngineError> {
    let turns = stores.turns.list_for_session(session_id).await?;
    let turn_ids: std::collections::HashSet<&str> = turns
        .iter()
        .filter(|turn| {
            turn.payload
                .as_deref()
                .and_then(|payload| leveler_engine::decode_turn_continuation(payload).ok())
                .and_then(|lineage| lineage.goal_id)
                .is_some_and(|id| &id == goal_id)
        })
        .map(|turn| turn.id.as_str())
        .collect();
    if turn_ids.is_empty() {
        return Ok(VerificationFacts::default());
    }
    let rows = stores.events.load(session_id).await?;
    // A count belongs to an open top-level call in this turn. Consuming the
    // call also consumes the count, even if a later call reuses its id.
    struct OpenCall {
        name: String,
        arguments: serde_json::Value,
        model_step: u32,
        test_turn: Option<String>,
        executed_tests: Option<u64>,
    }
    let mut calls = std::collections::HashMap::<String, OpenCall>::new();
    // The starting call of every command in this goal, kept for the goal's
    // whole window: a background task's RESULT arrives later, keyed by that
    // call, and must be labelled by the call rather than by the process.
    let mut started: std::collections::HashMap<String, (String, serde_json::Value, u32)> =
        std::collections::HashMap::new();
    let mut pending: std::collections::HashMap<String, PendingCommand> =
        std::collections::HashMap::new();
    // The durable dispatch-boundary window of every command call. A run
    // rebuilt from this log carries the same start/finish versions the live
    // window recorded instead of re-dating the execution to its result.
    let mut windows: std::collections::HashMap<String, (u64, u64)> =
        std::collections::HashMap::new();
    let mut task_by_call: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    let mut mutation_ops = 0u64;
    let mut unknown_mutations: std::collections::HashMap<String, u64> =
        std::collections::HashMap::new();
    let mut runs = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let Ok(event) = EngineEvent::from_payload(&row.payload) else {
            continue;
        };
        // A background task's RESULT is written when it exits, which can be
        // long after its turn closed and under no turn at all. It is attributed
        // by its Goal and the call that started it, never the row's own turn.
        // Legacy records only carry the call.
        if let EngineEvent::BackgroundTaskFinished {
            call_id,
            task_id,
            goal_id: owner_goal,
            is_error,
            exit_code,
            status,
            modified,
            ..
        } = &event
        {
            if owner_goal.as_ref().is_none_or(|owner| owner == goal_id)
                && let Some(mut run) =
                    background_result_run(&started, call_id, *is_error, *exit_code, mutation_ops)
            {
                started.remove(call_id);
                let start = pending.remove(call_id);
                run.check_start = start.as_ref().and_then(|start| start.check_start.clone());
                // The result closes the window the launch opened. The launch
                // version is never replaced by this newer observation. The
                // durable window row also covers a crash between the launch
                // and its `ToolCallFinished` row, which leaves no pending.
                run.started_mutation_ops = start
                    .as_ref()
                    .and_then(|start| start.started_mutation_ops)
                    .or_else(|| windows.get(call_id).map(|(start, _)| *start));
                run.finished_mutation_ops = Some(mutation_ops);
                // A terminal with no observed change set contributed an
                // unknown mutation recorded under its task identity. That
                // settlement is the execution's own one operation: the run
                // keeps its durable start, closes just before the settlement,
                // and is credited with the settlement version. A change that
                // was already in the ledger before the settlement therefore
                // stays in the window and still expires the result.
                if modified.is_none()
                    && let Some(settled) = unknown_mutations
                        .get(&format!("background:{task_id}"))
                        .copied()
                {
                    let finished = run
                        .finished_mutation_ops
                        .filter(|finished| *finished < settled)
                        .unwrap_or_else(|| settled.saturating_sub(1));
                    run.finished_mutation_ops = Some(finished);
                    run.mutation_ops = finished.saturating_add(1);
                }
                let exited = status
                    .is_none_or(|status| status == leveler_execution::BackgroundTaskStatus::Exited);
                if exited || run.check_start.is_some() {
                    run.ok &= exited;
                    runs.push(run);
                }
            }
            continue;
        }
        if !row
            .turn_id
            .as_deref()
            .is_some_and(|turn| turn_ids.contains(turn))
        {
            continue;
        }
        match event {
            EngineEvent::ToolCallStarted {
                call_id,
                name,
                arguments,
                model_step,
                agent_id,
                ..
            } => {
                calls.remove(&call_id);
                if let Ok(arguments) = serde_json::from_str::<serde_json::Value>(&arguments) {
                    let step = model_step.unwrap_or(0);
                    started.insert(call_id.clone(), (name.clone(), arguments.clone(), step));
                    let test_turn = if agent_id.is_none()
                        && name == "command"
                        && arguments
                            .get("background")
                            .and_then(serde_json::Value::as_bool)
                            != Some(true)
                    {
                        row.turn_id.clone()
                    } else {
                        None
                    };
                    calls.insert(
                        call_id,
                        OpenCall {
                            name,
                            arguments,
                            model_step: step,
                            test_turn,
                            executed_tests: None,
                        },
                    );
                }
            }
            EngineEvent::RegisteredCheckStarted {
                call_id,
                fingerprint,
                registrations,
                order,
                mutation_ops: started_mutation_ops,
            } => {
                if let Some(OpenCall {
                    name, arguments, ..
                }) = calls.get(&call_id)
                    && let Some(identity) = command_identity(name, arguments)
                {
                    pending.insert(
                        call_id.clone(),
                        PendingCommand {
                            bound_effect: crate::executor::goal_verification::bound_effect_id(
                                arguments,
                            )
                            .map(str::to_string),
                            label: identity.label,
                            argv: Some(identity.argv),
                            shell: Some(name == "command"),
                            cwd: identity.cwd,
                            task_id: None,
                            call_id: Some(call_id),
                            started_mutation_ops: Some(started_mutation_ops),
                            outcome_unknown: false,
                            check_start: Some(RegisteredCheckStart {
                                fingerprint,
                                registrations,
                                order,
                                mutation_ops: started_mutation_ops,
                            }),
                        },
                    );
                }
            }
            EngineEvent::CommandExecutionVersions {
                call_id,
                started_mutation_ops,
                returned_mutation_ops,
                executed_tests,
            } => {
                if let Some(call) = calls.get_mut(&call_id)
                    && call.test_turn == row.turn_id
                {
                    call.executed_tests = executed_tests;
                }
                windows.insert(call_id, (started_mutation_ops, returned_mutation_ops));
            }
            EngineEvent::BackgroundTaskStarted {
                call_id, task_id, ..
            } => {
                if let Some(call) = calls.get_mut(&call_id) {
                    call.test_turn = None;
                    call.executed_tests = None;
                }
                task_by_call.insert(call_id.clone(), task_id.clone());
                if let Some(start) = pending.get_mut(&call_id) {
                    start.task_id = Some(task_id);
                }
            }
            EngineEvent::ToolCallFinished {
                call_id,
                is_error,
                exit_code,
                preview,
                name: finished_name,
                agent_id,
                stop,
                ..
            } => {
                // A user-acknowledged crash-window marker is recovery
                // control, not a tool terminal. Its `is_error: true` exists
                // only for compatibility with older histories; replaying it
                // would turn an Unknown outcome into failed evidence.
                if leveler_engine::is_user_acknowledged_crash_marker(&preview, is_error) {
                    // The marker closes control flow, not the question of what
                    // the call did. A command bound to a one-time effect may
                    // already have taken effect: keep it as an unknown-outcome
                    // start so the goal gate refuses both a retry and a
                    // success claim for that effect after the crash.
                    if let Some(OpenCall {
                        name, arguments, ..
                    }) = calls.remove(&call_id)
                        && let Some(bound) =
                            crate::executor::goal_verification::bound_effect_id(&arguments)
                                .map(str::to_string)
                        && let Some(identity) =
                            crate::executor::goal_verification::command_identity(&name, &arguments)
                    {
                        let window = windows.get(&call_id).copied();
                        pending.insert(
                            call_id.clone(),
                            PendingCommand {
                                bound_effect: Some(bound),
                                label: identity.label,
                                argv: Some(identity.argv),
                                shell: Some(name == "command"),
                                cwd: identity.cwd,
                                task_id: None,
                                call_id: Some(call_id.clone()),
                                started_mutation_ops: window.map(|(start, _)| start),
                                outcome_unknown: true,
                                check_start: None,
                            },
                        );
                    }
                    continue;
                }
                let Some(OpenCall {
                    name,
                    arguments,
                    model_step,
                    test_turn,
                    executed_tests,
                }) = calls.remove(&call_id)
                else {
                    continue;
                };
                let Some(identity) =
                    crate::executor::goal_verification::command_identity(&name, &arguments)
                else {
                    continue;
                };
                if is_error
                    && exit_code.is_none()
                    && stop.is_none()
                    && agent_id.is_none()
                    && finished_name == name
                    && confirmed_effect_refusal(
                        stores, session_id, goal_id, &rows, index, &call_id, &arguments,
                    )
                    .await?
                {
                    started.remove(&call_id);
                    continue;
                }
                // A successful result with no exit code is a command that only
                // STARTED (a background task, or a foreground run handed to the
                // background). The live collector skips the same shape
                // (`execution_status` absent); a resumed window must not turn
                // that start into a pass. A failed start stays a failed run —
                // it really did fail.
                if is_error || exit_code.is_some() {
                    let window = windows.get(&call_id).copied();
                    let check_start = pending.remove(&call_id).and_then(|start| start.check_start);
                    runs.push(VerificationRun {
                        label: identity.label,
                        argv: Some(identity.argv),
                        shell: Some(name == "command"),
                        cwd: identity.cwd,
                        ok: !is_error,
                        exit_code,
                        executed_tests: if !is_error
                            && exit_code == Some(0)
                            && stop.is_none()
                            && agent_id.is_none()
                            && finished_name == name
                            && test_turn == row.turn_id
                        {
                            executed_tests
                        } else {
                            None
                        },
                        model_step,
                        mutation_ops,
                        started_mutation_ops: window.map(|(start, _)| start),
                        finished_mutation_ops: window.map(|(_, end)| end),
                        call_id: Some(call_id),
                        bound_effect: crate::executor::goal_verification::bound_effect_id(
                            &arguments,
                        )
                        .map(str::to_string),
                        check_start,
                    });
                } else {
                    // The start of a background task is a pending fact after a
                    // restart too: its citation must say "running or unknown",
                    // not "never ran", and its launch version is the window
                    // start when the result later arrives.
                    let existing = pending.remove(&call_id);
                    let existing_started = existing
                        .as_ref()
                        .and_then(|start| start.started_mutation_ops);
                    let existing_task = existing.as_ref().and_then(|start| start.task_id.clone());
                    let existing_cwd = existing.as_ref().and_then(|start| start.cwd.clone());
                    let check_start = existing.and_then(|start| start.check_start);
                    pending.insert(
                        call_id.clone(),
                        PendingCommand {
                            bound_effect: crate::executor::goal_verification::bound_effect_id(
                                &arguments,
                            )
                            .map(str::to_string),
                            label: identity.label,
                            argv: Some(identity.argv),
                            shell: Some(name == "command"),
                            cwd: identity.cwd.or(existing_cwd),
                            task_id: task_by_call.get(&call_id).cloned().or(existing_task),
                            call_id: Some(call_id.clone()),
                            started_mutation_ops: windows
                                .get(&call_id)
                                .map(|(start, _)| *start)
                                .or(existing_started),
                            outcome_unknown: false,
                            check_start,
                        },
                    );
                }
            }
            EngineEvent::EvidenceLedgerUpdated { ledger } => {
                mutation_ops = ledger.total_mutation_ops;
                for record in &ledger.mutations {
                    if record.scope == leveler_coding_workflow::MutationScope::Unknown {
                        unknown_mutations.insert(record.tool_call_id.clone(), record.mutation_ops);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(VerificationFacts {
        runs,
        pending: pending.into_values().collect(),
    })
}

/// The production [`crate::executor::GoalVerificationSource`]: rebuild a
/// goal's record from the same durable stores the rest of the turn uses.
pub(crate) struct StoredGoalVerification {
    stores: leveler_storage::EngineStores,
    session_id: SessionId,
}

impl StoredGoalVerification {
    pub(crate) fn source(
        stores: leveler_storage::EngineStores,
        session_id: SessionId,
    ) -> Arc<dyn crate::executor::GoalVerificationSource> {
        Arc::new(Self { stores, session_id })
    }
}

#[async_trait::async_trait]
impl crate::executor::GoalVerificationSource for StoredGoalVerification {
    async fn load(&self, goal: &leveler_core::GoalId) -> Result<VerificationFacts, String> {
        load_goal_verification(&self.stores, &self.session_id, goal)
            .await
            .map_err(|error| error.to_string())
    }

    async fn load_calls(
        &self,
        goal: &leveler_core::GoalId,
        call_ids: &[String],
    ) -> Result<crate::executor::DurableCalls, String> {
        load_goal_verification_calls(&self.stores, &self.session_id, goal, call_ids)
            .await
            .map_err(|error| error.to_string())
    }
}

/// Attribute a durable background result to the call that started it.
fn background_result_run(
    started: &std::collections::HashMap<String, (String, serde_json::Value, u32)>,
    call_id: &str,
    is_error: bool,
    exit_code: Option<i32>,
    mutation_ops: u64,
) -> Option<VerificationRun> {
    let (name, arguments, model_step) = started.get(call_id)?;
    let identity = command_identity(name, arguments)?;
    Some(VerificationRun {
        label: identity.label,
        argv: Some(identity.argv),
        shell: Some(name == "command"),
        cwd: identity.cwd,
        ok: !is_error,
        exit_code,
        executed_tests: None,
        model_step: *model_step,
        mutation_ops,
        // The caller attaches the launch window from the pending start; the
        // result observation alone never dates the execution backwards.
        started_mutation_ops: None,
        finished_mutation_ops: None,
        call_id: Some(call_id.to_string()),
        bound_effect: crate::executor::goal_verification::bound_effect_id(arguments)
            .map(str::to_string),
        check_start: None,
    })
}

struct CodingTurnSeeds {
    plan: Option<PlanState>,
    ledger: Option<EvidenceLedger>,
    progress: Option<ProgressLedger>,
}

/// Rebuild model spend from durable invocation facts after a crash. Other
/// mechanical counters remain owned by their existing progress events.
pub(crate) async fn reconcile_model_spend(
    mut progress: ProgressLedger,
    store: &dyn leveler_storage::ModelRequestStore,
    session_id: &SessionId,
    scope: &str,
) -> Result<ProgressLedger, EngineError> {
    if progress.budget_scope.as_deref() != Some(scope) {
        // A different scope is a different task epoch. Model totals belong to
        // one scope's request facts and are rebuilt below; the task-epoch
        // counters must start at zero too. Otherwise a new task after
        // Interrupted/BudgetLimited/Blocked inherits the previous task's
        // duration, commands, model steps and modified-file count, and can
        // exhaust a budget it never spent (F-11/F-12).
        progress.cumulative_model_tokens = 0;
        progress.cumulative_estimated_model_tokens = 0;
        progress.cumulative_cost_usd_micros = 0;
        progress.has_unpriced_model_attempt = false;
        progress.cumulative_model_steps = 0;
        progress.cumulative_commands = 0;
        progress.cumulative_duration_ms = 0;
        progress.cumulative_modified_files = 0;
        progress.cumulative_modified_paths.clear();
    }
    progress.budget_scope = Some(scope.to_string());
    let records = store.load_for_budget_scope(session_id, scope).await?;
    if records.is_empty() {
        return Ok(progress);
    }
    progress.cumulative_model_tokens = 0;
    progress.cumulative_estimated_model_tokens = 0;
    progress.cumulative_cost_usd_micros = 0;
    progress.has_unpriced_model_attempt = false;
    for record in records {
        progress.absorb_request_spend(
            record.input_tokens.saturating_add(record.output_tokens),
            record.estimated_tokens.unwrap_or(0),
            record.cost_usd_micros.unwrap_or(0),
        );
        progress.has_unpriced_model_attempt |= record.cost_usd_micros.is_none();
    }
    Ok(progress)
}

async fn load_coding_seeds(
    events: &dyn EventStore,
    session_id: &SessionId,
    turn_ids: Option<&[leveler_core::TurnId]>,
) -> Result<CodingTurnSeeds, EngineError> {
    Ok(CodingTurnSeeds {
        plan: persisted_plan(events, session_id, turn_ids).await?,
        ledger: persisted_ledger(events, session_id, turn_ids).await?,
        progress: persisted_progress(events, session_id, turn_ids).await?,
    })
}

/// Every clarification answer the user actually gave in this session, in the
/// order they gave it.
///
/// Only an `answered` terminal with non-empty text qualifies. A skipped,
/// unattended, timed-out or cancelled request is the absence of a user reply,
/// not an empty one, and becomes no authority at all. Rows written before the
/// request carried its call identity stay usable — the person's text is still
/// theirs — with the provenance left unbound.
async fn load_clarification_answers(
    events: &dyn EventStore,
    session_id: &SessionId,
) -> Result<Vec<crate::executor::ClarificationAnswer>, EngineError> {
    use std::collections::{HashMap, HashSet};

    let rows = events
        .load_by_types(
            session_id,
            &["clarification_requested", "clarification_answered"],
        )
        .await?;
    let mut requests: HashMap<String, (String, Option<String>)> = HashMap::new();
    let mut terminals: HashSet<String> = HashSet::new();
    let mut answers = Vec::new();
    for row in rows {
        match EngineEvent::from_payload(&row.payload)? {
            EngineEvent::ClarificationRequested { id, call_id, .. } => {
                requests.insert(id.into_inner(), (call_id, row.turn_id.clone()));
            }
            EngineEvent::ClarificationAnswered {
                id,
                answer,
                outcome,
                ..
            } => {
                let id = id.into_inner();
                // First terminal wins, matching the durable settle path: a
                // second terminal for one request is a retry, not a second
                // answer.
                if !terminals.insert(id.clone()) {
                    continue;
                }
                if outcome != "answered" || answer.trim().is_empty() {
                    continue;
                }
                let (call_id, request_turn) = requests.get(&id).cloned().unwrap_or_default();
                answers.push(crate::executor::ClarificationAnswer {
                    id: leveler_core::ClarificationId::new(id),
                    call_id,
                    turn_id: row.turn_id.clone().or(request_turn),
                    text: answer,
                });
            }
            _ => {}
        }
    }
    Ok(answers)
}

pub(crate) fn seed_failure(error: EngineError) -> TurnFailure {
    TurnFailure {
        cancelled: false,
        stale_ownership: matches!(
            error,
            EngineError::StaleOwnership(_) | EngineError::Ownership(_)
        ),
        detail: error.to_string(),
        model: None,
        model_steps: 0,
        modified_files: Vec::new(),
    }
}

async fn last_event_of_type(
    events: &dyn EventStore,
    session_id: &SessionId,
    event_type: &str,
    turn_ids: Option<&[leveler_core::TurnId]>,
) -> Result<Option<EngineEvent>, EngineError> {
    let row = if let Some(turn_ids) = turn_ids {
        let mut newest = None;
        for turn_id in turn_ids {
            if let Some(candidate) = events
                .load_last_by_type(session_id, event_type, Some(turn_id))
                .await?
                && newest
                    .as_ref()
                    .is_none_or(|row: &leveler_storage::EventRecord| {
                        candidate.sequence > row.sequence
                    })
            {
                newest = Some(candidate);
            }
        }
        newest
    } else {
        events
            .load_last_by_type(session_id, event_type, None)
            .await?
    };
    match row {
        Some(row) => Ok(Some(EngineEvent::from_payload(&row.payload)?)),
        None => Ok(None),
    }
}

pub(crate) async fn last_persisted_plan(
    events: &dyn EventStore,
    session_id: &SessionId,
) -> Result<Option<PlanState>, EngineError> {
    Ok(
        match last_event_of_type(events, session_id, "plan_updated", None).await? {
            Some(EngineEvent::PlanUpdated { steps, .. }) => Some(PlanState { steps }),
            _ => None,
        },
    )
}

async fn persisted_plan(
    events: &dyn EventStore,
    session_id: &SessionId,
    turn_ids: Option<&[leveler_core::TurnId]>,
) -> Result<Option<PlanState>, EngineError> {
    Ok(
        match last_event_of_type(events, session_id, "plan_updated", turn_ids).await? {
            Some(EngineEvent::PlanUpdated { steps, .. }) => Some(PlanState { steps }),
            _ => None,
        },
    )
}

pub(crate) async fn last_persisted_ledger(
    events: &dyn EventStore,
    session_id: &SessionId,
) -> Result<Option<EvidenceLedger>, EngineError> {
    Ok(
        match last_event_of_type(events, session_id, "evidence_ledger_updated", None).await? {
            Some(EngineEvent::EvidenceLedgerUpdated { ledger }) => Some(ledger),
            _ => None,
        },
    )
}

async fn persisted_ledger(
    events: &dyn EventStore,
    session_id: &SessionId,
    turn_ids: Option<&[leveler_core::TurnId]>,
) -> Result<Option<EvidenceLedger>, EngineError> {
    Ok(
        match last_event_of_type(events, session_id, "evidence_ledger_updated", turn_ids).await? {
            Some(EngineEvent::EvidenceLedgerUpdated { ledger }) => Some(ledger),
            _ => None,
        },
    )
}

/// Rebuild the most recently scoped task budget for a host auxiliary call.
/// Context-epoch resets carry no scope and do not erase task resource spend.
pub async fn load_auxiliary_budget_progress(
    turns: &dyn leveler_storage::TurnStore,
    events: &dyn EventStore,
    requests: &dyn leveler_storage::ModelRequestStore,
    session: &SessionId,
) -> Result<ProgressLedger, EngineError> {
    let turns = turns.list_for_session(session).await?;
    let Some(turn) = turns.last() else {
        return Ok(ProgressLedger::default());
    };
    let continuation = turn
        .payload
        .as_deref()
        .map(leveler_engine::decode_turn_continuation)
        .transpose()?;
    let scope = continuation
        .as_ref()
        .and_then(|c| c.goal_id.as_ref().map(ToString::to_string))
        .or_else(|| {
            continuation
                .as_ref()
                .and_then(|c| c.root_turn_id.as_ref().map(ToString::to_string))
        })
        .unwrap_or_else(|| turn.id.to_string());
    let progress = persisted_budget_progress(events, session, &scope).await?;
    if progress.is_none() {
        // A new scoped row cannot replace known legacy spend from this same
        // lineage. Unrelated older chats must not donate their debt, either.
        let lineage: Vec<_> = turns
            .iter()
            .filter(|candidate| {
                candidate.id == turn.id
                    || candidate.id == scope
                    || candidate
                        .payload
                        .as_deref()
                        .and_then(|payload| leveler_engine::decode_turn_continuation(payload).ok())
                        .is_some_and(|c| {
                            c.goal_id.as_ref().is_some_and(|id| id.as_str() == scope)
                                || c.root_turn_id
                                    .as_ref()
                                    .is_some_and(|id| id.as_str() == scope)
                        })
            })
            .map(|turn| turn.id.as_str())
            .collect();
        for row in events.load(session).await? {
            if row.event_type == "progress_updated"
                && row
                    .turn_id
                    .as_deref()
                    .is_some_and(|id| lineage.contains(&id))
                && let EngineEvent::ProgressUpdated { ledger } =
                    EngineEvent::from_payload(&row.payload)?
                && ledger.budget_scope.is_none()
                && (ledger.cumulative_model_tokens > 0
                    || ledger.cumulative_cost_usd_micros > 0
                    || ledger.cumulative_estimated_model_tokens > 0
                    || ledger.has_unpriced_model_attempt
                    || ledger.cumulative_duration_ms > 0)
            {
                return Err(EngineError::Config("cannot reconstruct legacy task budget: request scope attribution is unavailable".into()));
            }
        }
    }
    let progress = progress.unwrap_or_default();
    reconcile_model_spend(progress, requests, session, &scope).await
}

pub(crate) async fn persisted_budget_progress(
    events: &dyn EventStore,
    session_id: &SessionId,
    scope: &str,
) -> Result<Option<ProgressLedger>, EngineError> {
    for row in events.load(session_id).await?.into_iter().rev() {
        if row.event_type == "progress_updated"
            && let EngineEvent::ProgressUpdated { ledger } =
                EngineEvent::from_payload(&row.payload)?
            && ledger.budget_scope.as_deref() == Some(scope)
        {
            return Ok(Some(ledger));
        }
    }
    Ok(None)
}

/// Whether this session persisted model spend WITHOUT a budget scope. Such a
/// row cannot be attributed to a scope, so a capped resume must fail closed
/// instead of rebuilding the cap from zero. Scanning every row matters: the
/// old guard looked only at the last progress row, so a scoped row after
/// legacy spend hid the legacy spend entirely.
pub(crate) async fn has_unscoped_model_spend(
    events: &dyn EventStore,
    session_id: &SessionId,
) -> Result<bool, EngineError> {
    for row in events.load(session_id).await? {
        if row.event_type != "progress_updated" {
            continue;
        }
        if let EngineEvent::ProgressUpdated { ledger } = EngineEvent::from_payload(&row.payload)?
            && ledger.budget_scope.is_none()
            && (ledger.cumulative_model_tokens > 0
                || ledger.cumulative_estimated_model_tokens > 0
                || ledger.cumulative_cost_usd_micros > 0)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) async fn last_persisted_progress(
    events: &dyn EventStore,
    session_id: &SessionId,
) -> Result<Option<ProgressLedger>, EngineError> {
    Ok(
        match last_event_of_type(events, session_id, "progress_updated", None).await? {
            Some(EngineEvent::ProgressUpdated { ledger }) => Some(ledger),
            _ => None,
        },
    )
}

async fn persisted_progress(
    events: &dyn EventStore,
    session_id: &SessionId,
    turn_ids: Option<&[leveler_core::TurnId]>,
) -> Result<Option<ProgressLedger>, EngineError> {
    Ok(
        match last_event_of_type(events, session_id, "progress_updated", turn_ids).await? {
            Some(EngineEvent::ProgressUpdated { ledger }) => Some(ledger),
            _ => None,
        },
    )
}

/// Report an executor error to the engine. Cancellation is called out so the
/// turn is recorded as `interrupted` rather than `failed`: the run was
/// stopped, it did not break.
fn failure(aborted: DriveAborted) -> TurnFailure {
    let error = aborted.error;
    TurnFailure {
        cancelled: matches!(error, AgentError::Cancelled),
        stale_ownership: matches!(error, AgentError::StaleOwnership(_)),
        detail: error.to_string(),
        // Carried, not re-derived: eval classifies a provider fault off the
        // typed error, and flattening it to text here would lose that.
        model: match error {
            AgentError::Model(error) => Some(error),
            _ => None,
        },
        // The loop's proven work before it aborted: a failed turn that ran
        // model steps and changed files must not record none of that.
        model_steps: aborted.facts.model_steps,
        modified_files: aborted.facts.modified_files,
    }
}

/// Refuse before the loop starts: no round ran, no file changed.
fn unstarted_failure(error: AgentError) -> TurnFailure {
    TurnFailure {
        cancelled: matches!(error, AgentError::Cancelled),
        stale_ownership: matches!(error, AgentError::StaleOwnership(_)),
        detail: error.to_string(),
        model: match error {
            AgentError::Model(error) => Some(error),
            _ => None,
        },
        model_steps: 0,
        modified_files: Vec::new(),
    }
}

/// Reconcile the harness's own outstanding-child record against the engine's
/// durable terminal facts: a child that durably FINISHED is not lost — the
/// settlement raced the window's end.
///
/// The entry encoding (`id|nickname|role|files`, written where the child is
/// spawned) belongs to THIS crate; the engine carries only the terminal fact,
/// so both the decode and the prune live here.
///
/// Returns the settlements to re-deliver. A child with no terminal fact is left
/// listed untouched: it is a ghost, and calling it settled would be false.
pub(crate) fn reconcile_outstanding_children(
    outstanding: &mut Vec<String>,
    finished: &[leveler_engine::FinishedChildFact],
) -> Vec<SettledChildNotice> {
    let mut settled = Vec::new();
    outstanding.retain(|entry| {
        let id = entry.split('|').next().unwrap_or("");
        let role = entry.split('|').nth(2).unwrap_or("?");
        match finished.iter().find(|fact| fact.id == id) {
            Some(fact) => {
                settled.push(SettledChildNotice {
                    id: fact.id.clone(),
                    nickname: fact.nickname.clone(),
                    role: role.to_string(),
                    ok: fact.ok,
                    summary: fact.summary.clone(),
                });
                false
            }
            None => true,
        }
    });
    settled
}

/// The Coding harness's answer to "what did this lost child contribute?".
///
/// The engine finds the ghost, orders the terminal, attributes it to the turn
/// the child started in and stamps `ok: false`. It cannot say what the child
/// contributed: that means reading a Coding role label against the Coding
/// evidence ledger, which is this crate's vocabulary and this crate's record
/// (§F9.3). So it asks here.
///
/// Findings a child durably reported before it was lost stay adopted, and the
/// synthetic terminal carries a projection over them — the terminal must not
/// contradict durable evidence (C9).
pub(crate) struct CodingLostChildVoice {
    pub events: Arc<dyn EventStore>,
    pub session_id: SessionId,
}

#[async_trait::async_trait]
impl LostChildVoice for CodingLostChildVoice {
    async fn speak_for(&self, lost: &[LostChild]) -> Vec<(String, LostChildNote)> {
        // One ledger read for the whole batch. On failure the harness says
        // nothing and the engine still settles every ghost truthfully — a
        // ghost left running is the failure this whole path exists to prevent.
        let ledger = match last_persisted_ledger(self.events.as_ref(), &self.session_id).await {
            Ok(ledger) => ledger.unwrap_or_default(),
            Err(error) => {
                tracing::warn!(
                    session_id = %self.session_id.as_str(),
                    %error,
                    "could not read the evidence ledger to speak for a lost child; \
                     its terminal will carry the lifecycle fact only"
                );
                return Vec::new();
            }
        };
        lost.iter()
            .map(|child| {
                let projection = leveler_coding_workflow::ChildResultProjection::from_findings(
                    &child.id,
                    &child.role,
                    &ledger.findings,
                );
                let preserved = projection.findings_total;
                // Nothing to add to the sentence for a child that reported
                // nothing — the engine's own words are the whole truth — but
                // the reading is still this crate's to give.
                let note = if preserved > 0 {
                    LostChildNote {
                        detail: Some(format!(
                            "{preserved} finding(s) on its ledger record remain adopted"
                        )),
                        contribution: Some(projection),
                        outcome: Some(leveler_coding_workflow::ChildStatus::IncompletePartial),
                    }
                } else {
                    LostChildNote {
                        detail: None,
                        contribution: None,
                        outcome: Some(leveler_coding_workflow::ChildStatus::IncompleteNoResult),
                    }
                };
                (child.id.clone(), note)
            })
            .collect()
    }

    async fn continues(&self, interrupted: &[LostChild]) -> Vec<String> {
        // Infallible like `speak_for`: a harness that cannot read its own
        // record continues nothing, and the engine settles the child as lost —
        // a truthful terminal, never a child left running.
        match crate::coding::child_session::continuable_children(
            self.events.as_ref(),
            &self.session_id,
            interrupted,
        )
        .await
        {
            Ok(ids) => ids,
            Err(error) => {
                tracing::warn!(
                    session_id = %self.session_id.as_str(),
                    %error,
                    "could not read the child sessions to continue them; they settle as lost"
                );
                Vec::new()
            }
        }
    }
}

#[cfg(test)]
mod outstanding_child_tests {
    use super::*;

    fn fact(id: &str, ok: bool) -> leveler_engine::FinishedChildFact {
        leveler_engine::FinishedChildFact {
            id: id.to_string(),
            nickname: format!("nick-{id}"),
            ok,
            summary: format!("summary-{id}"),
        }
    }

    #[test]
    fn a_finished_child_is_pruned_and_re_delivered() {
        let mut outstanding = vec![
            "c1|Explorer|explorer|src/a.rs".to_string(),
            "c2|Worker|worker|src/b.rs".to_string(),
        ];
        let settled = reconcile_outstanding_children(&mut outstanding, &[fact("c1", true)]);
        assert_eq!(outstanding, vec!["c2|Worker|worker|src/b.rs".to_string()]);
        assert_eq!(settled.len(), 1);
        assert_eq!(settled[0].id, "c1");
        assert_eq!(settled[0].role, "explorer");
        assert!(settled[0].ok);
        assert_eq!(settled[0].summary, "summary-c1");
    }

    #[test]
    fn an_open_child_with_no_terminal_fact_is_never_touched() {
        let mut outstanding = vec!["c1|Explorer|explorer|".to_string()];
        let settled = reconcile_outstanding_children(&mut outstanding, &[]);
        assert!(settled.is_empty());
        assert_eq!(
            outstanding,
            vec!["c1|Explorer|explorer|".to_string()],
            "a ghost is not a settlement"
        );
    }

    #[test]
    fn a_terminal_fact_for_another_child_settles_nothing() {
        let mut outstanding = vec!["c1|Worker|worker|".to_string()];
        let settled = reconcile_outstanding_children(&mut outstanding, &[fact("c9", true)]);
        assert!(settled.is_empty());
        assert_eq!(outstanding, vec!["c1|Worker|worker|".to_string()]);
    }
}

#[cfg(test)]
mod background_result_run_tests {
    use super::*;

    fn started(
        entries: &[(&str, &str, serde_json::Value, u32)],
    ) -> std::collections::HashMap<String, (String, serde_json::Value, u32)> {
        entries
            .iter()
            .map(|(call, name, arguments, step)| {
                (
                    call.to_string(),
                    (name.to_string(), arguments.clone(), *step),
                )
            })
            .collect()
    }

    /// A test that was moved to the background and then passed appears in the
    /// goal's runs, so citing it can close the goal.
    #[test]
    fn a_background_result_for_this_goals_call_becomes_a_run() {
        let calls = started(&[(
            "call-1",
            "command",
            serde_json::json!({"command":"cargo test"}),
            7,
        )]);
        let run = background_result_run(&calls, "call-1", false, Some(0), 3).expect("run");
        assert_eq!(run.label, "cargo test");
        assert!(run.ok);
        assert_eq!(run.model_step, 7);
        assert_eq!(run.mutation_ops, 3);
    }

    /// A failed background command is a failed run, so the gate can refuse a
    /// completion that leans on it.
    #[test]
    fn a_failed_background_result_is_a_failed_run() {
        let calls = started(&[(
            "call-1",
            "command",
            serde_json::json!({"command":"make e2e"}),
            2,
        )]);
        let run = background_result_run(&calls, "call-1", true, Some(1), 0).expect("run");
        assert_eq!(run.label, "make e2e");
        assert!(!run.ok);
    }

    /// A result belonging to another goal's call is not this goal's evidence.
    #[test]
    fn another_goals_background_result_is_not_evidence() {
        let calls = started(&[(
            "call-1",
            "command",
            serde_json::json!({"command":"cargo test"}),
            1,
        )]);
        assert!(background_result_run(&calls, "call-other", false, None, 0).is_none());
    }

    /// A non-command call has no command label, so a result attributed to it
    /// cannot enter the command evidence.
    #[test]
    fn a_non_command_call_has_no_run() {
        let calls = started(&[("call-1", "read", serde_json::json!({"path":"a"}), 1)]);
        assert!(background_result_run(&calls, "call-1", false, None, 0).is_none());
    }
}

#[cfg(test)]
mod goal_verification_replay_tests {
    use super::*;
    use crate::executor::goal_verification::MAX_VERIFICATION_RUNS;
    use leveler_storage::{Database, EngineStores, SessionRecord, SessionRepository};

    /// One goal window whose only command call ended with `finished`.
    async fn goal_with_one_call(
        is_error: bool,
        exit_code: Option<i32>,
        preview: &str,
    ) -> (EngineStores, SessionId, leveler_core::GoalId) {
        let db = Database::connect_in_memory().await.unwrap();
        let record = SessionRecord::new("repo", "goal", "mock/m", leveler_core::now());
        SessionRepository::new(&db).create(&record).await.unwrap();
        let session = SessionId::new(record.id);
        let stores = EngineStores::from_database(&db);
        let goal = leveler_core::GoalId::new("goal-replay");
        append_command_call(
            &stores,
            &session,
            &goal,
            "call-1",
            "cargo test",
            is_error,
            exit_code,
            preview,
        )
        .await;
        (stores, session, goal)
    }

    /// Append one goal turn whose only command call ended with `finished`.
    async fn append_command_call(
        stores: &EngineStores,
        session: &SessionId,
        goal: &leveler_core::GoalId,
        call_id: &str,
        command: &str,
        is_error: bool,
        exit_code: Option<i32>,
        preview: &str,
    ) {
        let payload = serde_json::json!({
            "version": 2,
            "initiating_message": null,
            "objective": ObjectiveAnchor::from_user_message("verify"),
            "continuation_root_turn_id": null,
            "goal_id": goal,
        })
        .to_string();
        let turn = stores
            .turns
            .start(session, "goal", Some(&payload), leveler_core::now())
            .await
            .unwrap();
        let turn_id = leveler_core::TurnId::new(turn.id);
        let started = EngineEvent::ToolCallStarted {
            call_id: call_id.into(),
            name: "command".into(),
            arguments: serde_json::json!({"command": command}).to_string(),
            parallel: false,
            risk: None,
            agent_id: None,
            model_step: Some(3),
        };
        stores
            .events
            .append(
                session,
                Some(&turn_id),
                "tool_call_started",
                &serde_json::to_string(&started).unwrap(),
                leveler_core::now(),
            )
            .await
            .unwrap();
        let finished = EngineEvent::ToolCallFinished {
            call_id: call_id.into(),
            name: "command".into(),
            is_error,
            preview: preview.into(),
            agent_id: None,
            applied_diff: None,
            exit_code,
            stop: None,
        };
        stores
            .events
            .append(
                session,
                Some(&turn_id),
                "tool_call_finished",
                &serde_json::to_string(&finished).unwrap(),
                leveler_core::now(),
            )
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_refused_effect_is_not_an_execution_when_replaying_the_goal() {
        let (stores, session, goal) = goal_with_one_call(false, Some(0), "ok").await;
        let turn = leveler_core::TurnId::new(
            stores.turns.list_for_session(&session).await.unwrap()[0]
                .id
                .clone(),
        );
        let progress = |step, count| EngineEvent::ProgressUpdated {
            ledger: ProgressLedger {
                budget_scope: Some(goal.as_str().into()),
                cumulative_model_steps: step,
                cumulative_commands: count,
                ..Default::default()
            },
        };
        let start = |id: &str, step| EngineEvent::ToolCallStarted {
            call_id: id.into(),
            name: "command".into(),
            arguments:
                serde_json::json!({"command":"echo RUN-742 >> audit.log","effect_id":" R1 "})
                    .to_string(),
            parallel: false,
            risk: Some(leveler_execution::RiskLevel::WorkspaceWrite),
            agent_id: None,
            model_step: Some(step),
        };
        let finish = |id: &str, exit_code| EngineEvent::ToolCallFinished {
            call_id: id.into(),
            name: "command".into(),
            is_error: exit_code != Some(0),
            preview: "same preview".into(),
            agent_id: None,
            applied_diff: None,
            exit_code,
            stop: None,
        };
        let window = |id: &str| EngineEvent::CommandExecutionVersions {
            call_id: id.into(),
            started_mutation_ops: 0,
            returned_mutation_ops: 0,
            executed_tests: None,
        };
        for event in [
            progress(4, 1),
            start("refused", 4),
            finish("refused", None),
            progress(4, 1),
            progress(5, 1),
            start("real", 5),
            window("real"),
            finish("real", Some(0)),
            progress(5, 2),
            // Reusing a call id in a later step must not erase the real run.
            progress(6, 2),
            start("real", 6),
            finish("real", None),
            progress(6, 2),
            // Preserve failed dispatches, including old data without a
            // version window and a last call missing its budget flush.
            progress(7, 2),
            start("failed", 7),
            window("failed"),
            finish("failed", None),
            progress(7, 3),
            progress(8, 3),
            start("spent", 8),
            finish("spent", None),
            progress(8, 4),
            progress(9, 4),
            start("incomplete", 9),
            finish("incomplete", None),
        ] {
            let (tag, payload) = event.to_row().unwrap();
            stores
                .events
                .append(&session, Some(&turn), &tag, &payload, leveler_core::now())
                .await
                .unwrap();
        }
        let facts = load_goal_verification(&stores, &session, &goal)
            .await
            .unwrap();
        let matching: Vec<_> = facts
            .runs
            .iter()
            .filter(|run| run.bound_effect.as_deref() == Some("R1"))
            .map(|run| (run.call_id.as_deref().unwrap(), run.ok))
            .collect();
        assert_eq!(
            matching,
            [
                ("real", true),
                ("failed", false),
                ("spent", false),
                ("incomplete", false)
            ]
        );
        let mut legacy = stores.clone();
        legacy.operations = None;
        let legacy_facts = load_goal_verification(&legacy, &session, &goal)
            .await
            .unwrap();
        assert_eq!(
            legacy_facts
                .runs
                .iter()
                .filter(|run| run.bound_effect.as_deref() == Some("R1"))
                .count(),
            6
        );
        let durable = load_goal_verification_calls(&stores, &session, &goal, &["refused".into()])
            .await
            .unwrap();
        assert!(matches!(
            durable.resolved.get("refused"),
            Some(crate::executor::DurableCall::Missing)
        ));
    }

    #[tokio::test]
    async fn executed_tests_replay_only_with_their_successful_foreground_call() {
        let (stores, session, goal) =
            goal_with_one_call(false, Some(0), "executed_tests: 99").await;
        let turn_id = leveler_core::TurnId::new(
            stores.turns.list_for_session(&session).await.unwrap()[0]
                .id
                .clone(),
        );
        let start = |id: &str| EngineEvent::ToolCallStarted {
            call_id: id.into(),
            name: "command".into(),
            arguments:
                serde_json::json!({"command":"go test -json -count=1 ./...", "executed_tests":99})
                    .to_string(),
            parallel: false,
            risk: None,
            agent_id: None,
            model_step: Some(3),
        };
        let result = |id: &str, is_error| EngineEvent::ToolCallFinished {
            call_id: id.into(),
            name: "command".into(),
            is_error,
            preview: "executed_tests: 99".into(),
            agent_id: None,
            applied_diff: None,
            exit_code: Some(0),
            stop: None,
        };
        let window = |id: &str, count| {
            EngineEvent::from(AgentEvent::CommandExecutionVersions {
                call_id: id.into(),
                started_mutation_ops: 0,
                returned_mutation_ops: 0,
                executed_tests: Some(count),
            })
        };
        for event in [
            start("one"),
            start("two"),
            window("one", 7),
            window("two", 0),
            result("two", false),
            result("one", false),
            // A late row cannot supply a future invocation of the same id.
            window("one", 42),
            start("one"),
            result("one", false),
            start("rejected"),
            window("rejected", 7),
            result("rejected", true),
            start("unsettled"),
            window("unsettled", 5),
        ] {
            stores
                .events
                .append(
                    &session,
                    Some(&turn_id),
                    "event",
                    &serde_json::to_string(&event).unwrap(),
                    leveler_core::now(),
                )
                .await
                .unwrap();
        }
        // A terminal in a different turn cannot settle the open count.
        append_command_call(
            &stores,
            &session,
            &goal,
            "next",
            "go test -json -count=1 ./...",
            false,
            Some(0),
            "ok",
        )
        .await;
        let next_turn = stores
            .turns
            .list_for_session(&session)
            .await
            .unwrap()
            .into_iter()
            .find(|row| row.id != turn_id.as_str())
            .unwrap();
        stores
            .events
            .append(
                &session,
                Some(&leveler_core::TurnId::new(next_turn.id)),
                "event",
                &serde_json::to_string(&result("unsettled", false)).unwrap(),
                leveler_core::now(),
            )
            .await
            .unwrap();
        let runs = load_goal_verification(&stores, &session, &goal)
            .await
            .unwrap()
            .runs;
        assert_eq!(
            runs.iter()
                .map(|run| (run.call_id.as_deref().unwrap(), run.executed_tests))
                .collect::<Vec<_>>(),
            [
                ("call-1", None),
                ("two", Some(0)),
                ("one", Some(7)),
                ("one", None),
                ("rejected", None),
                ("next", None),
                ("unsettled", None),
            ]
        );
    }

    /// Runs are rebuilt from the events of the requested goal's lineage only.
    /// The same command under another goal is that goal's evidence; it cannot
    /// vouch for this one, regardless of the command text being equal.
    #[tokio::test]
    async fn another_goals_command_is_not_this_goals_evidence() {
        let db = Database::connect_in_memory().await.unwrap();
        let record = SessionRecord::new("repo", "goal", "mock/m", leveler_core::now());
        SessionRepository::new(&db).create(&record).await.unwrap();
        let session = SessionId::new(record.id);
        let stores = EngineStores::from_database(&db);
        let this_goal = leveler_core::GoalId::new("goal-this");
        let other_goal = leveler_core::GoalId::new("goal-other");
        append_command_call(
            &stores,
            &session,
            &this_goal,
            "call-this",
            "cargo test",
            false,
            Some(0),
            "ok",
        )
        .await;
        append_command_call(
            &stores,
            &session,
            &other_goal,
            "call-other",
            "cargo test",
            false,
            Some(0),
            "ok",
        )
        .await;

        let runs = load_goal_verification(&stores, &session, &this_goal)
            .await
            .unwrap()
            .runs;
        assert_eq!(runs.len(), 1, "{runs:?}");
        assert_eq!(runs[0].call_id.as_deref(), Some("call-this"));
    }

    /// A citation older than the bounded live window is still a real
    /// execution. The durable lookup must resolve it — and must distinguish a
    /// call from another lineage from one that never existed — instead of
    /// telling a long goal its own check "does not exist".
    #[tokio::test]
    async fn a_citation_beyond_the_bounded_window_resolves_from_the_durable_log() {
        let db = Database::connect_in_memory().await.unwrap();
        let record = SessionRecord::new("repo", "goal", "mock/m", leveler_core::now());
        SessionRepository::new(&db).create(&record).await.unwrap();
        let session = SessionId::new(record.id);
        let stores = EngineStores::from_database(&db);
        let goal = leveler_core::GoalId::new("goal-long");
        let other = leveler_core::GoalId::new("goal-other");
        append_command_call(
            &stores,
            &session,
            &goal,
            "call-early",
            "cargo test",
            false,
            Some(0),
            "ok",
        )
        .await;
        for index in 0..70 {
            append_command_call(
                &stores,
                &session,
                &goal,
                &format!("call-{index}"),
                "cargo test",
                false,
                Some(0),
                "ok",
            )
            .await;
        }
        append_command_call(
            &stores,
            &session,
            &other,
            "call-foreign",
            "cargo test",
            false,
            Some(0),
            "ok",
        )
        .await;

        let bounded = load_goal_verification(&stores, &session, &goal)
            .await
            .unwrap();
        assert_eq!(bounded.runs.len(), MAX_VERIFICATION_RUNS);
        assert!(
            !bounded
                .runs
                .iter()
                .any(|run| run.call_id.as_deref() == Some("call-early")),
            "the early run is outside the bounded window"
        );

        let ids = vec![
            "call-early".to_string(),
            "call-foreign".to_string(),
            "call-missing".to_string(),
        ];
        let durable = load_goal_verification_calls(&stores, &session, &goal, &ids)
            .await
            .unwrap();
        assert!(
            matches!(
                durable.resolved.get("call-early"),
                Some(crate::executor::DurableCall::Run(run))
                    if run.call_id.as_deref() == Some("call-early")
            ),
            "a real execution outside the window must resolve: {:?}",
            durable.resolved
        );
        assert!(
            durable
                .related_runs
                .iter()
                .any(|run| run.call_id.as_deref() == Some("call-early")),
            "the cited run travels with its durable command history"
        );
        assert!(matches!(
            durable.resolved.get("call-foreign"),
            Some(crate::executor::DurableCall::OtherLineage)
        ));
        assert!(matches!(
            durable.resolved.get("call-missing"),
            Some(crate::executor::DurableCall::Missing)
        ));
    }

    /// The gate's "the same command failed later" check must still see a
    /// failure that lies outside the bounded window.
    #[tokio::test]
    async fn a_later_failure_outside_the_window_travels_with_the_citation() {
        let db = Database::connect_in_memory().await.unwrap();
        let record = SessionRecord::new("repo", "goal", "mock/m", leveler_core::now());
        SessionRepository::new(&db).create(&record).await.unwrap();
        let session = SessionId::new(record.id);
        let stores = EngineStores::from_database(&db);
        let goal = leveler_core::GoalId::new("goal-history");
        append_command_call(
            &stores,
            &session,
            &goal,
            "call-pass",
            "cargo test",
            false,
            Some(0),
            "ok",
        )
        .await;
        for index in 0..70 {
            append_command_call(
                &stores,
                &session,
                &goal,
                &format!("filler-{index}"),
                "echo filler",
                false,
                Some(0),
                "ok",
            )
            .await;
        }
        append_command_call(
            &stores,
            &session,
            &goal,
            "call-fail",
            "cargo test",
            true,
            Some(1),
            "failed",
        )
        .await;

        let durable =
            load_goal_verification_calls(&stores, &session, &goal, &["call-pass".to_string()])
                .await
                .unwrap();
        let failure = durable
            .related_runs
            .iter()
            .find(|run| run.call_id.as_deref() == Some("call-fail"));
        assert!(
            failure.is_some_and(|run| !run.ok),
            "the later failure must be in the cited command's history: {:?}",
            durable.related_runs
        );
    }

    /// A crash-window acknowledgement is recovery control, not a tool result:
    /// replaying it as a failed verification run would tell a resumed goal its
    /// last command failed when its outcome is unknown.
    #[tokio::test]
    async fn an_acknowledged_unknown_outcome_is_not_a_failed_verification_run() {
        let (stores, session, goal) =
            goal_with_one_call(true, None, leveler_engine::USER_ACKNOWLEDGED_CRASH_PREVIEW).await;
        let runs = load_goal_verification(&stores, &session, &goal)
            .await
            .unwrap()
            .runs;
        assert!(
            runs.is_empty(),
            "an unknown outcome is not verification evidence, got {runs:?}"
        );
    }

    /// F-07: the production order is EvidenceLedgerUpdated then
    /// ToolCallFinished, so replay samples the post-call count. A run before
    /// the update keeps the earlier count; a run after it sees the new one.
    #[tokio::test]
    async fn a_run_after_a_ledger_update_samples_the_new_mutation_count() {
        let (stores, session, goal) = goal_with_one_call(false, Some(0), "ok").await;
        let turn_id = leveler_core::TurnId::new(
            stores.turns.list_for_session(&session).await.unwrap()[0]
                .id
                .clone(),
        );
        let ledger = leveler_coding_workflow::EvidenceLedger {
            total_mutation_ops: 4,
            ..Default::default()
        };
        let updated = EngineEvent::EvidenceLedgerUpdated { ledger };
        stores
            .events
            .append(
                &session,
                Some(&turn_id),
                "evidence_ledger_updated",
                &serde_json::to_string(&updated).unwrap(),
                leveler_core::now(),
            )
            .await
            .unwrap();
        // A second command after the update is sampled at 4.
        let started = EngineEvent::ToolCallStarted {
            call_id: "call-2".into(),
            name: "command".into(),
            arguments: serde_json::json!({"command": "cargo build"}).to_string(),
            parallel: false,
            risk: None,
            agent_id: None,
            model_step: Some(4),
        };
        stores
            .events
            .append(
                &session,
                Some(&turn_id),
                "tool_call_started",
                &serde_json::to_string(&started).unwrap(),
                leveler_core::now(),
            )
            .await
            .unwrap();
        let finished = EngineEvent::ToolCallFinished {
            call_id: "call-2".into(),
            name: "command".into(),
            is_error: false,
            preview: "ok".into(),
            agent_id: None,
            applied_diff: None,
            exit_code: Some(0),
            stop: None,
        };
        stores
            .events
            .append(
                &session,
                Some(&turn_id),
                "tool_call_finished",
                &serde_json::to_string(&finished).unwrap(),
                leveler_core::now(),
            )
            .await
            .unwrap();
        let runs = load_goal_verification(&stores, &session, &goal)
            .await
            .unwrap()
            .runs;
        assert_eq!(runs.len(), 2, "{runs:?}");
        assert_eq!(runs[0].mutation_ops, 0);
        assert_eq!(
            runs[1].mutation_ops, 4,
            "a finished command after the ledger update sees the new count"
        );
    }

    /// The control: a command that really failed is still a failed run, so
    /// the fix above cannot silently drop real evidence.
    #[tokio::test]
    async fn a_real_failed_command_is_still_a_failed_verification_run() {
        let (stores, session, goal) = goal_with_one_call(true, Some(1), "boom").await;
        let runs = load_goal_verification(&stores, &session, &goal)
            .await
            .unwrap()
            .runs;
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].label, "cargo test");
        assert!(!runs[0].ok);
    }

    /// Replay must rebuild a background run with the launch version the
    /// dispatch boundary recorded, not re-date it to the version current when
    /// its result arrived after a resume.
    #[tokio::test]
    async fn a_background_result_replays_with_its_launch_version() {
        let (stores, session, goal) = goal_with_background_call("call-bg", true, None).await;
        let facts = load_goal_verification(&stores, &session, &goal)
            .await
            .unwrap();
        assert_eq!(facts.runs.len(), 1, "{:?}", facts.runs);
        let run = &facts.runs[0];
        assert_eq!(run.executed_tests, None);
        assert_eq!(run.started_mutation_ops, Some(0));
        assert_eq!(run.finished_mutation_ops, Some(2));
        assert_eq!(run.mutation_ops, 2);
        assert!(
            facts.pending.is_empty(),
            "the terminal result retires its start"
        );
        assert!(matches!(
            crate::executor::goal_verification::version_applicability(run, 2),
            crate::executor::goal_verification::VersionApplicability::ChangedDuringRun {
                started: 0,
                finished: 2
            }
        ));
    }

    /// A legacy record without the launch row keeps the real exit status but
    /// leaves the start version unknown; it must not be upgraded into a
    /// consistency claim.
    #[tokio::test]
    async fn a_legacy_background_result_replays_with_an_unknown_start_version() {
        let (stores, session, goal) = goal_with_background_call("call-legacy", false, None).await;
        let facts = load_goal_verification(&stores, &session, &goal)
            .await
            .unwrap();
        assert_eq!(facts.runs.len(), 1);
        let run = &facts.runs[0];
        assert_eq!(run.started_mutation_ops, None);
        assert!(run.ok, "a real zero exit stays a real exit");
        assert!(matches!(
            crate::executor::goal_verification::version_applicability(run, 2),
            crate::executor::goal_verification::VersionApplicability::UnknownStart
        ));
    }

    /// A background terminal with no observed change set contributed an
    /// unknown mutation of its own. Replay credits that settlement to the
    /// execution: its own op is not "changed during the run", and no other op
    /// preceded it here, so the result is current at the settlement version.
    /// A later change must still expire it.
    #[tokio::test]
    async fn an_unknown_background_settlement_is_credited_to_its_own_run() {
        let (stores, session, goal) =
            goal_with_background_call("call-unknown", true, Some(1)).await;
        let facts = load_goal_verification(&stores, &session, &goal)
            .await
            .unwrap();
        assert_eq!(facts.runs.len(), 1);
        let run = &facts.runs[0];
        assert!(run.ok);
        assert_eq!(run.started_mutation_ops, Some(0));
        assert_eq!(run.finished_mutation_ops, Some(0));
        assert_eq!(run.mutation_ops, 1);
        assert!(matches!(
            crate::executor::goal_verification::version_applicability(run, 1),
            crate::executor::goal_verification::VersionApplicability::Current
        ));
        assert!(matches!(
            crate::executor::goal_verification::version_applicability(run, 2),
            crate::executor::goal_verification::VersionApplicability::Stale
        ));
    }

    /// The settlement is the execution's own one operation, not an eraser for
    /// an edit that was already in the ledger. Replay keeps the real window:
    /// the run started at 0, the edit moved the tree to 1, and the settlement
    /// (version 2) credits only itself.
    #[tokio::test]
    async fn an_unknown_settlement_does_not_hide_a_prior_edit_on_replay() {
        let (stores, session, goal) =
            goal_with_background_call("call-unknown", true, Some(2)).await;
        let facts = load_goal_verification(&stores, &session, &goal)
            .await
            .unwrap();
        assert_eq!(facts.runs.len(), 1);
        let run = &facts.runs[0];
        assert_eq!(run.started_mutation_ops, Some(0));
        assert_eq!(run.finished_mutation_ops, Some(1));
        assert_eq!(run.mutation_ops, 2);
        assert!(matches!(
            crate::executor::goal_verification::version_applicability(run, 2),
            crate::executor::goal_verification::VersionApplicability::ChangedDuringRun {
                started: 0,
                finished: 1
            }
        ));
    }

    /// One background command launched at version 0, its result arrives
    /// afterwards. `unknown_settlement` is the workspace version the missing
    /// change set settled at: `None` keeps the fixture's ledger
    /// total of two without a settlement record, `Some(v)` sets the total and
    /// adds the execution's own unknown record at `v` (so `v - 1` operations
    /// precede it).
    async fn goal_with_background_call(
        call_id: &str,
        with_launch_row: bool,
        unknown_settlement: Option<u64>,
    ) -> (EngineStores, SessionId, leveler_core::GoalId) {
        let db = Database::connect_in_memory().await.unwrap();
        let record = SessionRecord::new("repo", "goal", "mock/m", leveler_core::now());
        SessionRepository::new(&db).create(&record).await.unwrap();
        let session = SessionId::new(record.id);
        let stores = EngineStores::from_database(&db);
        let goal = leveler_core::GoalId::new("goal-background-replay");
        let payload = serde_json::json!({
            "version": 2,
            "initiating_message": null,
            "objective": ObjectiveAnchor::from_user_message("verify"),
            "continuation_root_turn_id": null,
            "goal_id": goal,
        })
        .to_string();
        let turn = stores
            .turns
            .start(&session, "goal", Some(&payload), leveler_core::now())
            .await
            .unwrap();
        let turn_id = leveler_core::TurnId::new(turn.id);
        let append = |event: EngineEvent| {
            let stores = &stores;
            let session = &session;
            let turn_id = &turn_id;
            async move {
                stores
                    .events
                    .append(
                        session,
                        Some(turn_id),
                        "event",
                        &serde_json::to_string(&event).unwrap(),
                        leveler_core::now(),
                    )
                    .await
                    .unwrap();
            }
        };
        append(EngineEvent::ToolCallStarted {
            call_id: call_id.into(),
            name: "command".into(),
            arguments: serde_json::json!({
                "command": "sh run-tests.sh", "background": true
            })
            .to_string(),
            parallel: false,
            risk: None,
            agent_id: None,
            model_step: Some(2),
        })
        .await;
        if with_launch_row {
            append(EngineEvent::CommandExecutionVersions {
                call_id: call_id.into(),
                started_mutation_ops: 0,
                returned_mutation_ops: 0,
                // Even an inconsistent launch row cannot attest a later task's cases.
                executed_tests: Some(7),
            })
            .await;
        }
        append(EngineEvent::BackgroundTaskStarted {
            call_id: call_id.into(),
            task_id: "task-bg".into(),
            program: "sh".into(),
            args: vec!["run-tests.sh".into()],
            lifetime: "goal".into(),
        })
        .await;
        append(EngineEvent::ToolCallFinished {
            call_id: call_id.into(),
            name: "command".into(),
            is_error: false,
            preview: "started".into(),
            agent_id: None,
            applied_diff: None,
            exit_code: None,
            stop: None,
        })
        .await;
        append(EngineEvent::EvidenceLedgerUpdated {
            ledger: leveler_coding_workflow::EvidenceLedger {
                total_mutation_ops: unknown_settlement.unwrap_or(2),
                mutations: unknown_settlement
                    .map(|settled| leveler_coding_workflow::MutationRecord {
                        seq: 1,
                        tool_call_id: "background:task-bg".into(),
                        tool: "background_task".into(),
                        paths: Vec::new(),
                        scope: leveler_coding_workflow::MutationScope::Unknown,
                        mutation_ops: settled,
                    })
                    .into_iter()
                    .collect(),
                ..Default::default()
            },
        })
        .await;
        append(EngineEvent::BackgroundTaskFinished {
            call_id: call_id.into(),
            task_id: "task-bg".into(),
            goal_id: Some(goal.clone()),
            program: "sh".into(),
            args: vec!["run-tests.sh".into()],
            is_error: false,
            exit_code: Some(0),
            status: Some(leveler_execution::BackgroundTaskStatus::Exited),
            output: String::new(),
            output_truncated: false,
            modified: None,
        })
        .await;
        (stores, session, goal)
    }
}

#[cfg(test)]
mod budget_legacy_tests {
    use super::*;
    use leveler_storage::{Database, EngineStores, SessionRecord, SessionRepository};

    /// A scoped row after legacy spend must not hide the legacy spend: the
    /// scan looks at every progress row, not just the last one.
    #[tokio::test]
    async fn legacy_unscoped_spend_is_detected_behind_a_later_scoped_row() {
        let db = Database::connect_in_memory().await.unwrap();
        let record = SessionRecord::new("repo", "goal", "mock/m", leveler_core::now());
        SessionRepository::new(&db).create(&record).await.unwrap();
        let session = SessionId::new(record.id);
        let stores = EngineStores::from_database(&db);
        let legacy = leveler_coding_workflow::ProgressLedger {
            budget_scope: None,
            cumulative_model_tokens: 10,
            ..Default::default()
        };
        let scoped = leveler_coding_workflow::ProgressLedger {
            budget_scope: Some("goal-scope".to_string()),
            ..Default::default()
        };
        for ledger in [legacy, scoped] {
            let event = EngineEvent::ProgressUpdated { ledger };
            stores
                .events
                .append(
                    &session,
                    None,
                    "progress_updated",
                    &serde_json::to_string(&event).unwrap(),
                    leveler_core::now(),
                )
                .await
                .unwrap();
        }
        assert!(
            has_unscoped_model_spend(stores.events.as_ref(), &session)
                .await
                .unwrap(),
            "the legacy row must stay visible behind the later scoped row"
        );
    }

    #[tokio::test]
    async fn a_purely_scoped_history_is_not_legacy() {
        let db = Database::connect_in_memory().await.unwrap();
        let record = SessionRecord::new("repo", "goal", "mock/m", leveler_core::now());
        SessionRepository::new(&db).create(&record).await.unwrap();
        let session = SessionId::new(record.id);
        let stores = EngineStores::from_database(&db);
        let scoped = leveler_coding_workflow::ProgressLedger {
            budget_scope: Some("goal-scope".to_string()),
            cumulative_model_tokens: 10,
            ..Default::default()
        };
        let event = EngineEvent::ProgressUpdated { ledger: scoped };
        stores
            .events
            .append(
                &session,
                None,
                "progress_updated",
                &serde_json::to_string(&event).unwrap(),
                leveler_core::now(),
            )
            .await
            .unwrap();
        assert!(
            !has_unscoped_model_spend(stores.events.as_ref(), &session)
                .await
                .unwrap()
        );
    }
}

#[cfg(test)]
mod cross_scope_budget_tests {
    use super::*;
    use leveler_storage::Database;

    /// A new scope starts with a clean task epoch: no inherited duration,
    /// commands, model steps or modified files. This is what keeps an
    /// independent task after Interrupted/BudgetLimited from exhausting a
    /// budget it never spent.
    #[tokio::test]
    async fn a_new_scope_resets_task_epoch_counters() {
        let db = Database::connect_in_memory().await.unwrap();
        let progress = leveler_coding_workflow::ProgressLedger {
            budget_scope: Some("old-task".to_string()),
            cumulative_model_tokens: 100,
            cumulative_estimated_model_tokens: 20,
            cumulative_cost_usd_micros: 5,
            cumulative_model_steps: 7,
            cumulative_commands: 4,
            cumulative_duration_ms: 9_000,
            cumulative_modified_files: 3,
            cumulative_modified_paths: vec!["a.rs".into(), "b.rs".into()],
            ..Default::default()
        };
        let reconciled =
            reconcile_model_spend(progress, &db, &SessionId::new("session"), "new-task")
                .await
                .unwrap();
        assert_eq!(reconciled.budget_scope.as_deref(), Some("new-task"));
        assert_eq!(reconciled.cumulative_model_tokens, 0);
        assert_eq!(reconciled.cumulative_model_steps, 0);
        assert_eq!(reconciled.cumulative_commands, 0);
        assert_eq!(reconciled.cumulative_duration_ms, 0);
        assert_eq!(reconciled.cumulative_modified_files, 0);
        assert!(reconciled.cumulative_modified_paths.is_empty());
    }

    /// The same scope (a Goal continuation) keeps its spend.
    #[tokio::test]
    async fn the_same_scope_keeps_its_counters() {
        let db = Database::connect_in_memory().await.unwrap();
        let progress = leveler_coding_workflow::ProgressLedger {
            budget_scope: Some("goal".to_string()),
            cumulative_commands: 4,
            cumulative_duration_ms: 9_000,
            cumulative_modified_files: 2,
            ..Default::default()
        };
        let reconciled = reconcile_model_spend(progress, &db, &SessionId::new("session"), "goal")
            .await
            .unwrap();
        assert_eq!(reconciled.cumulative_commands, 4);
        assert_eq!(reconciled.cumulative_duration_ms, 9_000);
        assert_eq!(reconciled.cumulative_modified_files, 2);
    }
}

#[cfg(test)]
mod clarification_answer_tests {
    use super::*;
    use leveler_core::ClarificationId;
    use leveler_storage::MemoryEventStore;

    async fn append(
        events: &MemoryEventStore,
        session: &SessionId,
        turn: &str,
        event: EngineEvent,
    ) {
        let (event_type, payload) = event.to_row().unwrap();
        events
            .append(
                session,
                Some(&leveler_core::TurnId::new(turn)),
                &event_type,
                &payload,
                leveler_core::now(),
            )
            .await
            .unwrap();
    }

    fn requested(id: &str, call_id: &str) -> EngineEvent {
        EngineEvent::ClarificationRequested {
            id: ClarificationId::new(id),
            question: "媒体来源怎么存？".into(),
            options: Vec::new(),
            call_id: call_id.into(),
            tool: "request_user_input".into(),
            questions: Vec::new(),
        }
    }

    fn answered(id: &str, answer: &str, outcome: &str) -> EngineEvent {
        EngineEvent::ClarificationAnswered {
            id: ClarificationId::new(id),
            answer: answer.into(),
            images: Vec::new(),
            outcome: outcome.into(),
        }
    }

    /// The person's answer is authority with the call that asked as its
    /// provenance; a skip and an unattended request are the absence of an
    /// answer, not an empty one.
    #[tokio::test]
    async fn only_an_answered_terminal_with_text_becomes_authority() {
        let events = MemoryEventStore::new();
        let session = SessionId::new("s1");
        append(&events, &session, "t1", requested("c1", "call-7")).await;
        append(
            &events,
            &session,
            "t1",
            answered("c1", "外链 URL 字段", "answered"),
        )
        .await;
        append(&events, &session, "t1", requested("c2", "call-8")).await;
        append(&events, &session, "t1", answered("c2", "", "skipped")).await;
        append(&events, &session, "t1", requested("c3", "call-9")).await;
        append(&events, &session, "t1", answered("c3", "", "unattended")).await;

        let answers = load_clarification_answers(&events, &session).await.unwrap();
        assert_eq!(answers.len(), 1, "{answers:?}");
        assert_eq!(answers[0].text, "外链 URL 字段");
        assert_eq!(answers[0].call_id, "call-7");
        assert_eq!(answers[0].turn_id.as_deref(), Some("t1"));
    }

    /// An answer recorded before requests carried their call identity is still
    /// the user's own text; only the provenance link is absent, never the
    /// authority.
    #[tokio::test]
    async fn a_legacy_answer_without_a_request_row_stays_the_users_words() {
        let events = MemoryEventStore::new();
        let session = SessionId::new("s1");
        append(
            &events,
            &session,
            "t2",
            answered("c1", "用外链", "answered"),
        )
        .await;

        let answers = load_clarification_answers(&events, &session).await.unwrap();
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0].text, "用外链");
        assert_eq!(answers[0].call_id, "");
        assert_eq!(answers[0].turn_id.as_deref(), Some("t2"));
    }

    /// A second terminal for one request is a retry of that answer, not a
    /// second thing the user said.
    #[tokio::test]
    async fn a_second_terminal_is_ignored() {
        let events = MemoryEventStore::new();
        let session = SessionId::new("s1");
        append(&events, &session, "t1", requested("c1", "call-7")).await;
        append(&events, &session, "t1", answered("c1", "外链", "answered")).await;
        append(&events, &session, "t1", answered("c1", "内网", "answered")).await;

        let answers = load_clarification_answers(&events, &session).await.unwrap();
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0].text, "外链");
    }

    /// Answers are scoped to the session that asked. Another session's user
    /// text is not authority here even though it is user-authored there.
    #[tokio::test]
    async fn another_sessions_answer_is_not_authority() {
        let events = MemoryEventStore::new();
        let asked = SessionId::new("s1");
        let other = SessionId::new("s2");
        append(&events, &asked, "t1", requested("c1", "call-7")).await;
        append(&events, &asked, "t1", answered("c1", "外链", "answered")).await;

        assert!(
            load_clarification_answers(&events, &other)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            load_clarification_answers(&events, &asked)
                .await
                .unwrap()
                .len(),
            1
        );
    }
}

#[cfg(test)]
mod file_observation_tests {
    use super::*;
    use leveler_model::{Message, Role, TranscriptOrigin};

    fn content(prior: Vec<Message>) -> TurnInput {
        TurnInput::Content {
            prior,
            content: vec![ContentPart::Text {
                text: "next".into(),
            }],
            origin: TranscriptOrigin::UserInput,
        }
    }

    fn goal(prior: Vec<Message>, continuing: bool) -> TurnInput {
        TurnInput::Goal {
            goal: "finish it".into(),
            content: vec![ContentPart::Text {
                text: "finish it".into(),
            }],
            origin: TranscriptOrigin::UserInput,
            prior,
            goal_id: leveler_core::GoalId::new("g1"),
            verification: VerificationFacts::default(),
            continuing,
        }
    }

    /// The first turn of a fresh session may create or replace a file without
    /// a prior read; that is the established behavior and not what changed.
    /// The turn's own user message is in `prior`, so a non-empty list alone
    /// must not switch the guard on.
    #[test]
    fn the_first_turn_of_a_fresh_session_needs_no_prior_read() {
        let own_message = vec![Message::text(Role::User, "this turn")];
        assert!(!requires_file_observation(&content(Vec::new())));
        assert!(!requires_file_observation(&content(own_message.clone())));
        assert!(!requires_file_observation(&goal(own_message, false)));
    }

    /// A `--session` reopen is an ordinary Content turn. It carries prior
    /// assistant work but no in-process observations, so an overwrite of an
    /// existing file must be preceded by a read.
    #[test]
    fn an_ordinary_session_reopen_requires_a_prior_read() {
        let prior = vec![
            Message::text(Role::User, "earlier request"),
            Message::text(Role::Assistant, "earlier answer"),
        ];
        assert!(requires_file_observation(&content(prior.clone())));
        assert!(requires_file_observation(&goal(prior, false)));
    }

    /// A goal window continues earlier work even when its own prior list is
    /// bounded away; the continuation flag is still a restart boundary.
    #[test]
    fn a_continued_goal_window_requires_a_prior_read() {
        assert!(requires_file_observation(&goal(Vec::new(), true)));
    }

    #[test]
    fn an_explicit_resume_requires_a_prior_read() {
        let resume = TurnInput::Resume {
            prior: Vec::new(),
            instruction: None,
            objective: leveler_coding_workflow::ObjectiveAnchor::new(
                "resume",
                leveler_coding_workflow::ObjectiveSource::ContinueActive,
            ),
            lineage_turn_ids: Vec::new(),
            root_turn_id: leveler_core::TurnId::new("t1"),
            goal_id: None,
            verification: VerificationFacts::default(),
        };
        assert!(requires_file_observation(&resume));
    }
}
