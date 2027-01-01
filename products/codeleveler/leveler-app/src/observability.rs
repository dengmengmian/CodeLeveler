//! Durable observatory query: read EventLog + model_requests, project DTOs.
//! Not a second log. Fail-closed on corrupt canonical rows.

use std::collections::HashMap;

use leveler_client_protocol::{
    OBSERVABILITY_REQUESTS_MAX, OBSERVABILITY_WINDOW_MAX, ObservationClass, UiAgentObservation,
    UiEventRelation, UiLaneAccounting, UiObservabilityLoaded, UiObservationField, UiObservationRow,
    UiRecoveryObservation, UiRequestObservation, UiSessionObservation, UiToolAggregate,
    classify_tool,
};
use leveler_core::SessionId;
use leveler_engine::EngineEvent;
use leveler_storage::{
    Database, EventRecord, EventStore, ModelRequestStore, SessionRepository, TurnRepository,
};

use crate::AppError;

const DEFAULT_BEFORE: u32 = 20;
const DEFAULT_AFTER: u32 = 80;

/// Record one auxiliary, session-attributed model call in the model-call
/// ledger.
///
/// Prompt suggestions, away summaries, semantic recaps and `/btw` answers are
/// real provider calls the runtime makes on the user's behalf. Without this
/// they were invisible in a session's cost, so "why did that take five
/// minutes?" had no lane to read. Records only the shape of the exchange:
/// tokens, timing, finish reason — never prompt or response text.
///
/// A failed row is recorded too (with `error_kind`), because a call that cost
/// a round trip and failed still cost the user time.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn record_auxiliary_call(
    app: &crate::Application,
    db: &Database,
    session_id: &SessionId,
    kind: leveler_storage::ModelCallKind,
    provider: &str,
    model: &str,
    reasoning_effort: Option<&str>,
    request_id: &str,
    outcome: &Result<leveler_model::ModelResponse, leveler_model::ModelError>,
    latency_ms: u64,
    budget_scope: Option<&str>,
    estimated_tokens: Option<u64>,
) -> Result<(), leveler_storage::StorageError> {
    record_auxiliary_call_in_registry(
        &app.registry(),
        db,
        session_id,
        kind,
        provider,
        model,
        reasoning_effort,
        request_id,
        outcome,
        latency_ms,
        budget_scope,
        estimated_tokens,
    )
    .await
}

/// The same ledger row, for a caller that owns a pinned registry generation
/// but not the `Application` (memory workers outlive one turn).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn record_auxiliary_call_in_registry(
    registry: &leveler_provider::ProviderRegistry,
    db: &Database,
    session_id: &SessionId,
    kind: leveler_storage::ModelCallKind,
    provider: &str,
    model: &str,
    reasoning_effort: Option<&str>,
    request_id: &str,
    outcome: &Result<leveler_model::ModelResponse, leveler_model::ModelError>,
    latency_ms: u64,
    budget_scope: Option<&str>,
    estimated_tokens: Option<u64>,
) -> Result<(), leveler_storage::StorageError> {
    let (usage, finish_reason, error_kind, error_detail) = match outcome {
        Ok(response) => (
            response.usage,
            serde_json::to_value(response.finish_reason)
                .ok()
                .and_then(|value| value.as_str().map(ToOwned::to_owned)),
            None,
            None,
        ),
        Err(error) => (
            error.reported_usage().unwrap_or_default(),
            None,
            Some(auxiliary_error_kind(error)),
            error.transport_observation_json(),
        ),
    };
    use leveler_model::ModelRuntime;
    let profile = registry
        .profile(&leveler_model::ModelRef::new(provider, model))
        .await
        .ok();
    let not_sent = outcome
        .as_ref()
        .is_err_and(|error| error.delivery_state == leveler_model::DeliveryState::NotSent);
    let cost_usd_micros = if not_sent {
        Some(0)
    } else {
        profile
            .as_ref()
            .and_then(|p| p.pricing.as_ref())
            .filter(|_| usage.total() > 0)
            .and_then(|p| p.cost_for_usage(&usage))
    };
    let estimated_tokens = if not_sent || usage.total() > 0 {
        None
    } else {
        estimated_tokens.map(|input| {
            input.saturating_add(
                outcome
                    .as_ref()
                    .ok()
                    .map(|response| {
                        leveler_model::estimate_tokens(std::slice::from_ref(&response.message))
                    })
                    .unwrap_or(0),
            )
        })
    };
    let record = leveler_storage::ModelRequestRecord {
        budget_scope: budget_scope.map(str::to_string),
        estimated_tokens,
        id: leveler_core::EventId::generate().into_inner(),
        // Match the main loop's local correlation ID even if transport
        // cancelled or failed before returning a response.
        provider_request_id: Some(request_id.to_owned()),
        session_id: session_id.clone(),
        provider: provider.to_string(),
        model: profile
            .as_ref()
            .map(|p| p.model_id.clone())
            .unwrap_or_else(|| model.to_string()),
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        cached_input_tokens: (usage.total() > 0 && usage.cached_input_tokens_reported)
            .then_some(usage.cached_input_tokens),
        reasoning_tokens: usage.reasoning_tokens,
        projected_input_tokens: None,
        projected_reasoning_tokens: None,
        cost_usd_micros,
        agent_id: None,
        finish_reason,
        error_kind,
        error_detail,
        turn_id: None,
        latency_ms: Some(latency_ms),
        attempt_ms: None,
        connect_ms: None,
        ttft_ms: None,
        max_event_gap_ms: None,
        retry_count: 0,
        kind,
        created_at: leveler_core::now(),
        reasoning_effort: reasoning_effort.map(ToOwned::to_owned),
    };
    let ledger = leveler_storage::ModelRequestRepository::new(db);
    if crate::mindspace::r3::chat_origin(session_id.as_str()).is_some() {
        ledger.insert(&record).await
    } else {
        ledger.insert_without_session(&record).await
    }
}

/// Channel label used only to scrub shared secrets on ownerless probe rows.
/// It is not a session row: rows are inserted without a session owner.
const PROVIDER_PROBE_CHANNEL: &str = "provider-probe";

/// Record a health/qualification probe's provider exchanges in the unified
/// model-request ledger. Probe requests can be billed, so each exchange gets
/// its own ownerless row with its real source kind (`provider_probe`,
/// `provider_connection_test`, `catalog_qualification`); no user session is
/// created or impersonated. Usage, finish/error facts and cost come from the
/// provider response; a failed exchange with no usage keeps the conservative
/// pre-send input estimate unless the request was never sent.
pub async fn record_provider_probe_attempts(
    db: &Database,
    model: &leveler_model::ModelRef,
    profile: Option<&leveler_model::ModelProfile>,
    kind: leveler_storage::ModelCallKind,
    attempts: &[leveler_provider::ProbedAttempt],
) -> Result<usize, leveler_storage::StorageError> {
    debug_assert!(
        kind.is_provider_probe(),
        "record_provider_probe_attempts only accepts provider-probe kinds"
    );
    let ledger = leveler_storage::ModelRequestRepository::new(db);
    for attempt in attempts {
        let usage = attempt.usage;
        let not_sent = attempt
            .error
            .as_ref()
            .is_some_and(|error| error.delivery_state == leveler_model::DeliveryState::NotSent);
        let finish_reason = attempt
            .finish_reason
            .and_then(|reason| serde_json::to_value(reason).ok())
            .and_then(|value| value.as_str().map(ToOwned::to_owned));
        let error_kind = attempt
            .error
            .as_ref()
            .map(|error| format!("{:?}", error.kind).to_ascii_lowercase());
        let error_detail = attempt
            .error
            .as_ref()
            .and_then(leveler_model::ModelError::transport_observation_json);
        let cost_usd_micros = if not_sent {
            Some(0)
        } else {
            profile
                .and_then(|profile| profile.pricing.as_ref())
                .filter(|_| usage.total() > 0)
                .and_then(|pricing| pricing.cost_for_usage(&usage))
        };
        let estimated_tokens = if not_sent || usage.total() > 0 {
            None
        } else {
            Some(attempt.estimated_input_tokens).filter(|tokens| *tokens > 0)
        };
        let record = leveler_storage::ModelRequestRecord {
            budget_scope: None,
            estimated_tokens,
            id: leveler_core::EventId::generate().into_inner(),
            provider_request_id: attempt.provider_request_id.clone(),
            session_id: SessionId::new(PROVIDER_PROBE_CHANNEL),
            provider: model.provider.clone(),
            model: profile
                .map(|profile| profile.model_id.clone())
                .unwrap_or_else(|| model.model.clone()),
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cached_input_tokens: (usage.total() > 0 && usage.cached_input_tokens_reported)
                .then_some(usage.cached_input_tokens),
            reasoning_tokens: usage.reasoning_tokens,
            projected_input_tokens: None,
            projected_reasoning_tokens: None,
            cost_usd_micros,
            agent_id: None,
            finish_reason,
            error_kind,
            error_detail,
            turn_id: None,
            latency_ms: Some(attempt.latency_ms),
            attempt_ms: None,
            connect_ms: None,
            ttft_ms: None,
            max_event_gap_ms: None,
            retry_count: 0,
            kind,
            created_at: leveler_core::now(),
            reasoning_effort: Some("low".to_owned()),
        };
        ledger.insert_without_session(&record).await?;
    }
    Ok(attempts.len())
}

/// Conservative request-size estimate for an auxiliary call whose provider
/// usage never arrived (cancelled in flight, timed out, transport failure).
/// Same estimator the model round uses for pre-send accounting; the ledger
/// marks it `estimated_tokens`, never provider-reported usage.
pub(crate) fn estimate_request_tokens(request: &leveler_model::ModelRequest) -> u64 {
    leveler_model::estimate_tokens(&request.messages)
        + leveler_model::estimate_text(&request.control_context.text())
        + leveler_model::estimate_tool_definitions(&request.tools)
}

/// A stable class for an auxiliary call failure: never the provider's raw
/// message, which can carry request details.
fn auxiliary_error_kind(error: &leveler_model::ModelError) -> String {
    format!("{:?}", error.kind).to_ascii_lowercase()
}

/// Query a session's durable observation. `center_seq = None` uses the latest
/// sequence. Window sizes are capped at [`OBSERVABILITY_WINDOW_MAX`].
pub async fn query_observability(
    db: &Database,
    session_id: &SessionId,
    center_seq: Option<i64>,
    before: u32,
    after: u32,
) -> Result<UiObservabilityLoaded, AppError> {
    let session = SessionRepository::new(db)
        .get(session_id)
        .await
        .map_err(AppError::from)?
        .ok_or_else(|| AppError::NotFound(format!("session {}", session_id.as_str())))?;

    let latest = db
        .latest_sequence(session_id)
        .await
        .map_err(AppError::from)?;
    let latest_seq = latest.unwrap_or(0);
    let after = if after == 0 {
        DEFAULT_AFTER
    } else {
        after.min(OBSERVABILITY_WINDOW_MAX)
    };
    let (from_seq, to_seq) = if let Some(center) = center_seq {
        let before = if before == 0 {
            DEFAULT_BEFORE
        } else {
            before.min(OBSERVABILITY_WINDOW_MAX)
        };
        (
            center.saturating_sub(i64::from(before)),
            center.saturating_add(i64::from(after)),
        )
    } else {
        // Tail: last `after` durable sequences, not a range past the tip.
        let from = latest_seq.saturating_sub(i64::from(after.saturating_sub(1)));
        (from.max(1), latest_seq.max(1))
    };

    let records = db
        .load_window(session_id, from_seq, to_seq)
        .await
        .map_err(AppError::from)?;
    let decoded = decode_records(&records)?;

    let counts = db.count_by_type(session_id).await.map_err(AppError::from)?;
    let count = |t: &str| -> u32 {
        counts
            .iter()
            .find(|(k, _)| k == t)
            .map(|(_, n)| *n as u32)
            .unwrap_or(0)
    };

    // Whole-session `model_requests` (not the event window). The DISPLAY list
    // is capped; the accounting is not — a session past the cap used to report
    // the token total of its last 200 calls as if it were the whole session.
    let requests = db
        .load_for_session(session_id)
        .await
        .map_err(AppError::from)?;
    let (avg_latency_ms, last_latency_ms, request_failures, request_retries, in_tok, out_tok) =
        request_stats(&requests);
    let request_count = requests.len() as u32;
    let lanes = lanes_for(&requests);
    let cached_input_tokens = lanes
        .iter()
        .find(|l| l.lane == "total")
        .and_then(|l| l.cached_input_tokens);
    let reasoning_tokens = lanes
        .iter()
        .find(|l| l.lane == "total")
        .and_then(|l| l.reasoning_tokens);
    let cost_usd_micros = lanes
        .iter()
        .find(|l| l.lane == "total")
        .and_then(|l| l.cost_usd_micros);
    let shown = if requests.len() > OBSERVABILITY_REQUESTS_MAX {
        &requests[requests.len() - OBSERVABILITY_REQUESTS_MAX..]
    } else {
        &requests[..]
    };
    let request_views: Vec<UiRequestObservation> = shown.iter().map(request_view).collect();

    let turns = TurnRepository::new(db)
        .list(session_id)
        .await
        .map_err(AppError::from)?;
    let interrupted_turns = turns
        .iter()
        .filter(|t| t.status == "interrupted" || (t.status == "running" && t.finished_at.is_none()))
        .count() as u32;

    let session_duration_ms = parse_millis(&session.created_at)
        .zip(parse_millis(&session.updated_at))
        .and_then(|(a, b)| u64::try_from(b - a).ok());

    let window = project_window(&decoded);
    // Session-wide: tool lifecycle rows only. Never the event window, never
    // the full log into the TUI.
    let tool_rows = db
        .load_by_types(
            session_id,
            &[
                "tool_call_started",
                "tool_task_outcome",
                "tool_call_finished",
            ],
        )
        .await
        .map_err(AppError::from)?;
    let tools = aggregate_tools(&decode_records(&tool_rows)?);
    // Session-wide: sub-agent start/finish only. Same class of bug Tools had
    // when `collect_agents` read the event window.
    let agent_rows = db
        .load_by_types(
            session_id,
            &[
                "sub_agent_started",
                "sub_agent_finished",
                "sub_agent_interrupted",
                "sub_agent_resumed",
            ],
        )
        .await
        .map_err(AppError::from)?;
    let agents = collect_agents(&decode_records(&agent_rows)?);
    let review_stages = collect_review_stages(&decoded);
    let relations = if let Some(seq) = center_seq {
        relations_for(&decoded, seq)
    } else {
        Vec::new()
    };

    Ok(UiObservabilityLoaded {
        session: UiSessionObservation {
            session_id: session_id.clone(),
            goal: session.goal,
            repository: session.repository,
            created_at: session.created_at,
            updated_at: session.updated_at,
            status: session.status.as_str().to_string(),
            // A deterministic-only session has no model; the observability row
            // shows that as empty rather than naming one it never used.
            model: session.model.unwrap_or_default(),
            work_profile: crate::canonical_work_profile(&session.work_profile),
            collaboration: session.collaboration,
            last_sequence: latest,
            request_count,
            input_tokens: in_tok,
            output_tokens: out_tok,
            avg_latency_ms,
            last_latency_ms,
            request_failures,
            request_retries,
            tool_started: count("tool_call_started"),
            tool_finished: count("tool_call_finished"),
            compact_count: count("compacted"),
            subagent_started: count("sub_agent_started"),
            duration_ms: session_duration_ms,
            cached_input_tokens,
            reasoning_tokens,
            cost_usd_micros,
            lanes,
        },
        window,
        window_from: from_seq,
        window_to: to_seq,
        requests: request_views,
        tools,
        agents,
        recovery: UiRecoveryObservation {
            interrupted_turns,
            workspace_snapshots: count("workspace_snapshot_created"),
            review_stages,
        },
        relations,
    })
}

fn decode_records(records: &[EventRecord]) -> Result<Vec<(EventRecord, EngineEvent)>, AppError> {
    let mut out = Vec::with_capacity(records.len());
    for rec in records {
        let event = EngineEvent::from_payload(&rec.payload).map_err(|e| {
            AppError::Engine(format!(
                "corrupt authoritative event: session {} sequence {} type '{}': {e}",
                rec.session_id, rec.sequence, rec.event_type
            ))
        })?;
        out.push((rec.clone(), event));
    }
    Ok(out)
}

fn project_window(decoded: &[(EventRecord, EngineEvent)]) -> Vec<UiObservationRow> {
    let mut open: HashMap<String, (usize, i64)> = HashMap::new();
    let mut rows: Vec<UiObservationRow> = Vec::new();
    for (rec, ev) in decoded {
        if let Some(mut row) = project_event(rec, ev) {
            if let EngineEvent::ToolCallStarted { call_id, .. } = ev {
                open.insert(call_id.clone(), (rows.len(), rec.sequence));
            }
            if let EngineEvent::ToolCallFinished { call_id, .. } = ev
                && let Some((idx, start_seq)) = open.remove(call_id)
                // An acknowledged unknown outcome has no observed end: the
                // marker was written after a restart. Pairing it with the
                // start would fabricate a duration the runtime never saw.
                && !ev.is_user_acknowledged_crash_marker()
                && let (Some(start_ms), Some(end_ms)) = (
                    parse_millis(&decoded[idx].0.created_at),
                    parse_millis(&rec.created_at),
                )
            {
                row.duration_ms = Some(end_ms.saturating_sub(start_ms) as u64);
                row.fields.push(UiObservationField {
                    key: "PairedStart".into(),
                    value: start_seq.to_string(),
                });
            }
            rows.push(row);
        }
    }
    rows
}

fn project_event(rec: &EventRecord, ev: &EngineEvent) -> Option<UiObservationRow> {
    let (class, title, target, status, fields) = match ev {
        EngineEvent::ToolCallStarted {
            call_id,
            name,
            arguments,
            agent_id,
            ..
        } => (
            classify_tool(name),
            name.clone(),
            safe_target(arguments),
            "running".into(),
            vec![
                ("Call".into(), call_id.clone()),
                ("Tool".into(), name.clone()),
                (
                    "Agent".into(),
                    agent_id.clone().unwrap_or_else(|| "main".into()),
                ),
            ],
        ),
        EngineEvent::ToolTaskOutcome {
            call_id, outcome, ..
        } => (
            ObservationClass::Tool,
            "task outcome".into(),
            call_id.clone(),
            outcome.as_str().into(),
            vec![("Outcome".into(), outcome.as_str().into())],
        ),
        EngineEvent::ToolCallFinished {
            call_id,
            name,
            is_error,
            preview,
            agent_id,
            ..
        } => (
            classify_tool(name),
            name.clone(),
            String::new(),
            if leveler_engine::is_user_acknowledged_crash_marker(preview, *is_error) {
                "unknown"
            } else if *is_error {
                "fail"
            } else {
                "ok"
            }
            .into(),
            vec![
                ("Call".into(), call_id.clone()),
                ("Tool".into(), name.clone()),
                (
                    "Agent".into(),
                    agent_id.clone().unwrap_or_else(|| "main".into()),
                ),
            ],
        ),
        EngineEvent::TurnStarted { turn_id, kind } => (
            ObservationClass::Terminal,
            "turn started".into(),
            kind.as_str().to_string(),
            "info".into(),
            vec![("Turn".into(), turn_id.as_str().to_string())],
        ),
        EngineEvent::FinalizationStarted { at } => (
            ObservationClass::Terminal,
            "finalization started".into(),
            at.to_rfc3339(),
            "running".into(),
            vec![("At".into(), at.to_rfc3339())],
        ),
        EngineEvent::FinalizationPhaseStarted { phase, at } => (
            ObservationClass::Terminal,
            format!("finalization {phase}"),
            at.to_rfc3339(),
            "running".into(),
            vec![
                ("Phase".into(), phase.clone()),
                ("At".into(), at.to_rfc3339()),
            ],
        ),
        EngineEvent::FinalizationPhaseFinished {
            phase,
            at,
            elapsed_ms,
        } => (
            ObservationClass::Terminal,
            format!("finalization {phase}"),
            format!("{elapsed_ms} ms"),
            "ok".into(),
            vec![
                ("Phase".into(), phase.clone()),
                ("At".into(), at.to_rfc3339()),
                ("Elapsed".into(), format!("{elapsed_ms} ms")),
            ],
        ),
        EngineEvent::TurnFinished {
            turn_id,
            outcome,
            stop_reason,
            model_steps,
            ..
        } => (
            ObservationClass::Terminal,
            format!("turn {outcome:?}"),
            stop_reason.clone(),
            match outcome {
                leveler_lifecycle::TurnOutcome::Failed => "fail",
                _ => "ok",
            }
            .into(),
            vec![
                ("Turn".into(), turn_id.as_str().to_string()),
                ("Model steps".into(), model_steps.to_string()),
                ("Outcome".into(), format!("{outcome:?}")),
            ],
        ),
        EngineEvent::TaskFinished {
            outcome,
            reason,
            verification,
            ..
        } => (
            ObservationClass::Terminal,
            format!("task {outcome:?}"),
            reason.clone().unwrap_or_default(),
            "info".into(),
            {
                let mut fields = vec![("Outcome".into(), format!("{outcome:?}"))];
                if let Some(report) = verification {
                    fields.push(("Verification".into(), format!("{:?}", report.status)));
                    fields.extend(report.records.iter().map(|record| {
                        let title = record
                            .requirement_text
                            .as_deref()
                            .unwrap_or(&record.requirement_id);
                        (
                            record.requirement_id.clone(),
                            format!("{title} · {:?}", record.state),
                        )
                    }));
                }
                fields
            },
        ),
        EngineEvent::SubAgentStarted {
            id,
            nickname,
            role,
            task,
            profile_id,
            read_only,
            ..
        } => (
            ObservationClass::Agent,
            format!("{nickname} started"),
            role.clone(),
            "running".into(),
            {
                let mut fields = vec![
                    ("Id".into(), id.clone()),
                    ("Task".into(), truncate(task, 64)),
                ];
                if let Some(pid) = profile_id {
                    fields.push(("Profile".into(), pid.clone()));
                }
                fields.push((
                    "Access".into(),
                    if *read_only { "read-only" } else { "can write" }.into(),
                ));
                fields
            },
        ),
        EngineEvent::SubAgentFinished {
            id,
            nickname,
            ok,
            summary,
            contribution,
            ..
        } => (
            ObservationClass::Agent,
            format!("{nickname} done"),
            String::new(),
            if *ok { "ok" } else { "fail" }.into(),
            {
                let mut fields = vec![
                    ("Id".into(), id.clone()),
                    ("Summary".into(), truncate(summary, 64)),
                ];
                // What makes a child's contribution readable without joining
                // the ledger by hand. Absent for children that never reported
                // and for events written before contribution tracing.
                if let Some(c) = contribution {
                    if let Some(pid) = &c.profile_id {
                        fields.push(("Profile".into(), pid.clone()));
                    }
                    fields.push((
                        "Access".into(),
                        if c.read_only {
                            "read-only"
                        } else {
                            "can write"
                        }
                        .into(),
                    ));
                    fields.push(("Findings".into(), format!("{} reported", c.findings_total)));
                }
                fields
            },
        ),
        EngineEvent::ReviewStage { action, detail, .. } => (
            ObservationClass::Agent,
            format!("review {action}"),
            truncate(detail, 64),
            "info".into(),
            vec![("Action".into(), action.clone())],
        ),
        EngineEvent::WorkspaceSnapshotCreated { call_id, .. } => (
            ObservationClass::Recovery,
            "workspace snapshot".into(),
            String::new(),
            "info".into(),
            vec![("Call".into(), call_id.clone())],
        ),
        EngineEvent::Compacted { from, to } => (
            ObservationClass::System,
            "compact".into(),
            format!("{from} → {to}"),
            "info".into(),
            vec![],
        ),
        EngineEvent::ContextCompaction { ledger } => (
            ObservationClass::System,
            "compaction ledger".into(),
            format!(
                "{} → {} ({} reclaimed, {})",
                ledger.before_tokens_estimated,
                ledger.after_tokens_estimated,
                ledger.reclaimed_tokens_estimated,
                ledger.trigger.as_str()
            ),
            "info".into(),
            vec![("Compaction".into(), ledger.compaction_id.clone())],
        ),
        EngineEvent::UserShellStarted { command, .. } => (
            ObservationClass::Shell,
            "user shell".into(),
            truncate(command, 64),
            "running".into(),
            vec![],
        ),
        EngineEvent::UserShellFinished {
            status,
            duration_ms,
            ..
        } => (
            ObservationClass::Shell,
            "user shell".into(),
            status.clone(),
            if status == "failed" { "fail" } else { "ok" }.into(),
            vec![("Duration".into(), duration_ms.to_string())],
        ),
        EngineEvent::DelegationStage { action, .. } => (
            ObservationClass::Agent,
            format!("delegation {action}"),
            String::new(),
            "info".into(),
            vec![],
        ),
        EngineEvent::GoalIntercepted { kind, detail } => (
            ObservationClass::System,
            format!("goal intercept {kind}"),
            truncate(detail, 64),
            "info".into(),
            vec![],
        ),
        // Prompt-like or high-volume rows stay out of the default trace.
        EngineEvent::ContextSnapshot { .. }
        | EngineEvent::SubAgentTranscriptAppended { .. }
        | EngineEvent::AssistantMessage { .. }
        | EngineEvent::AssistantDelta { .. }
        | EngineEvent::ReasoningStarted
        | EngineEvent::ReasoningDelta { .. }
        | EngineEvent::ReasoningCompleted { .. }
        | EngineEvent::EvidenceLedgerUpdated { .. }
        | EngineEvent::RegisteredCheckStarted { .. }
        | EngineEvent::ProgressUpdated { .. }
        | EngineEvent::TokenUsage { .. } => return None,
        _ => (
            ObservationClass::System,
            rec.event_type.clone(),
            String::new(),
            "info".into(),
            vec![],
        ),
    };
    Some(UiObservationRow {
        sequence: rec.sequence,
        created_at: rec.created_at.clone(),
        turn_id: rec.turn_id.clone(),
        class,
        title,
        target,
        status,
        duration_ms: None,
        event_type: rec.event_type.clone(),
        fields: fields
            .into_iter()
            .map(|(key, value)| UiObservationField { key, value })
            .collect(),
    })
}

fn aggregate_tools(decoded: &[(EventRecord, EngineEvent)]) -> Vec<UiToolAggregate> {
    #[derive(Default)]
    struct Acc {
        calls: u32,
        succeeded: u32,
        failed: u32,
        unknown: u32,
        cancelled: u32,
        unfinished: u32,
        total_ms: u64,
        timed: u32,
    }
    // Same identity EventLog uses for dangling calls: (call_id, agent_id).
    let mut open: HashMap<(String, Option<String>), (String, Option<i64>)> = HashMap::new();
    let mut task_outcomes: HashMap<
        (String, Option<String>),
        leveler_execution::BackgroundTaskOutcome,
    > = HashMap::new();
    let mut by_name: HashMap<String, Acc> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for (rec, ev) in decoded {
        match ev {
            EngineEvent::ToolTaskOutcome {
                call_id,
                outcome,
                agent_id,
            } => {
                task_outcomes.insert((call_id.clone(), agent_id.clone()), *outcome);
            }
            EngineEvent::ToolCallStarted {
                call_id,
                name,
                agent_id,
                ..
            } => {
                open.insert(
                    (call_id.clone(), agent_id.clone()),
                    (name.clone(), parse_millis(&rec.created_at)),
                );
                let acc = by_name.entry(name.clone()).or_insert_with(|| {
                    order.push(name.clone());
                    Acc::default()
                });
                acc.calls += 1;
            }
            EngineEvent::ToolCallFinished {
                call_id,
                name,
                is_error,
                preview,
                agent_id,
                ..
            } => {
                let known = !leveler_engine::is_user_acknowledged_crash_marker(preview, *is_error);
                let key = (call_id.clone(), agent_id.clone());
                let task_outcome = task_outcomes.remove(&key);
                if let Some((start_name, start_ms)) = open.remove(&key) {
                    let acc = by_name.entry(start_name.clone()).or_insert_with(|| {
                        order.push(start_name.clone());
                        Acc::default()
                    });
                    if !known {
                        acc.unknown += 1;
                    } else {
                        use leveler_execution::BackgroundTaskOutcome as Outcome;
                        match task_outcome {
                            Some(Outcome::Failed) => acc.failed += 1,
                            Some(Outcome::Stopped) => acc.cancelled += 1,
                            Some(Outcome::Unknown) => acc.unknown += 1,
                            Some(Outcome::Completed | Outcome::Running) => acc.succeeded += 1,
                            None if *is_error => acc.failed += 1,
                            None => acc.succeeded += 1,
                        }
                    }
                    if known
                        && let (Some(start), Some(end)) = (start_ms, parse_millis(&rec.created_at))
                    {
                        acc.total_ms += end.saturating_sub(start) as u64;
                        acc.timed += 1;
                    }
                } else {
                    let acc = by_name.entry(name.clone()).or_insert_with(|| {
                        order.push(name.clone());
                        Acc::default()
                    });
                    acc.calls += 1;
                    if !known {
                        acc.unknown += 1;
                    } else {
                        use leveler_execution::BackgroundTaskOutcome as Outcome;
                        match task_outcome {
                            Some(Outcome::Failed) => acc.failed += 1,
                            Some(Outcome::Stopped) => acc.cancelled += 1,
                            Some(Outcome::Unknown) => acc.unknown += 1,
                            Some(Outcome::Completed | Outcome::Running) => acc.succeeded += 1,
                            None if *is_error => acc.failed += 1,
                            None => acc.succeeded += 1,
                        }
                    }
                }
            }
            _ => {}
        }
    }
    for (_, (name, _)) in open {
        let acc = by_name.entry(name.clone()).or_insert_with(|| {
            order.push(name.clone());
            Acc::default()
        });
        acc.unfinished += 1;
    }
    order
        .into_iter()
        .map(|name| {
            let acc = &by_name[&name];
            let avg = if acc.timed > 0 {
                Some(acc.total_ms / u64::from(acc.timed))
            } else {
                None
            };
            UiToolAggregate {
                class: classify_tool(&name),
                name,
                calls: acc.calls,
                succeeded: acc.succeeded,
                failed: acc.failed,
                unknown: acc.unknown,
                cancelled: acc.cancelled,
                unfinished: acc.unfinished,
                total_ms: if acc.timed > 0 {
                    Some(acc.total_ms)
                } else {
                    None
                },
                avg_ms: avg,
            }
        })
        .collect()
}

fn collect_agents(decoded: &[(EventRecord, EngineEvent)]) -> Vec<UiAgentObservation> {
    let mut by_id: HashMap<String, UiAgentObservation> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for (_, ev) in decoded {
        match ev {
            EngineEvent::SubAgentStarted {
                id,
                nickname,
                role,
                task,
                ..
            } => {
                if !by_id.contains_key(id) {
                    order.push(id.clone());
                }
                by_id.insert(
                    id.clone(),
                    UiAgentObservation {
                        id: id.clone(),
                        nickname: nickname.clone(),
                        role: role.clone(),
                        status: "running".into(),
                        summary: truncate(task, 64),
                    },
                );
            }
            // Not folded into `UiAgentObservation`: that type lives in the
            // client protocol, and widening it pulls in schema regeneration and
            // generated TS — UX-phase work. Contribution is already readable
            // through `leveler trace` (the Findings field above), which is what
            // traceability required.
            EngineEvent::SubAgentFinished {
                id,
                nickname,
                ok,
                summary,
                ..
            } => {
                let row = by_id.entry(id.clone()).or_insert_with(|| {
                    order.push(id.clone());
                    UiAgentObservation {
                        id: id.clone(),
                        nickname: nickname.clone(),
                        role: String::new(),
                        status: String::new(),
                        summary: String::new(),
                    }
                });
                row.nickname = nickname.clone();
                row.status = if *ok { "ok" } else { "fail" }.into();
                row.summary = truncate(summary, 64);
            }
            // Only a child still open changes state here: a terminal stands.
            EngineEvent::SubAgentInterrupted { id } => {
                if let Some(row) = by_id.get_mut(id)
                    && row.status == "running"
                {
                    row.status = "interrupted".into();
                }
            }
            EngineEvent::SubAgentResumed { id, .. } => {
                if let Some(row) = by_id.get_mut(id)
                    && row.status == "interrupted"
                {
                    row.status = "running".into();
                }
            }
            _ => {}
        }
    }
    order
        .into_iter()
        .filter_map(|id| by_id.remove(&id))
        .collect()
}

fn collect_review_stages(decoded: &[(EventRecord, EngineEvent)]) -> Vec<String> {
    decoded
        .iter()
        .filter_map(|(_, ev)| match ev {
            EngineEvent::ReviewStage { action, .. } => Some(action.clone()),
            _ => None,
        })
        .collect()
}

fn relations_for(decoded: &[(EventRecord, EngineEvent)], seq: i64) -> Vec<UiEventRelation> {
    let Some((_, focus)) = decoded.iter().find(|(r, _)| r.sequence == seq) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    match focus {
        EngineEvent::ToolCallStarted { call_id, .. }
        | EngineEvent::ToolCallFinished { call_id, .. } => {
            for (rec, ev) in decoded {
                match ev {
                    EngineEvent::ToolCallStarted { call_id: id, .. }
                        if id == call_id && rec.sequence != seq =>
                    {
                        out.push(rel(rec.sequence, "pair_start", "tool started"));
                    }
                    EngineEvent::ToolCallFinished {
                        call_id: id,
                        is_error,
                        preview,
                        ..
                    } if id == call_id && rec.sequence != seq => {
                        out.push(rel(
                            rec.sequence,
                            "pair_end",
                            if leveler_engine::is_user_acknowledged_crash_marker(preview, *is_error)
                            {
                                "outcome unknown"
                            } else {
                                "tool finished"
                            },
                        ));
                    }
                    _ => {}
                }
            }
        }
        EngineEvent::SubAgentStarted { id, .. } | EngineEvent::SubAgentFinished { id, .. } => {
            for (rec, ev) in decoded {
                match ev {
                    EngineEvent::SubAgentStarted { id: other, .. }
                    | EngineEvent::SubAgentFinished { id: other, .. }
                        if other == id && rec.sequence != seq =>
                    {
                        out.push(rel(rec.sequence, "same_agent", "same sub-agent"));
                    }
                    EngineEvent::ToolCallStarted {
                        agent_id: Some(a), ..
                    }
                    | EngineEvent::ToolCallFinished {
                        agent_id: Some(a), ..
                    } if a == id => {
                        out.push(rel(rec.sequence, "same_agent", "tool by this agent"));
                    }
                    _ => {}
                }
            }
        }
        _ => {
            if let Some(turn) = decoded
                .iter()
                .find(|(r, _)| r.sequence == seq)
                .and_then(|(r, _)| r.turn_id.clone())
            {
                for (rec, _) in decoded {
                    if rec.turn_id.as_deref() == Some(turn.as_str()) && rec.sequence != seq {
                        out.push(rel(rec.sequence, "same_turn", "same turn"));
                    }
                }
            }
        }
    }
    out.truncate(24);
    out
}

fn rel(sequence: i64, kind: &str, label: &str) -> UiEventRelation {
    UiEventRelation {
        sequence,
        kind: kind.into(),
        label: label.into(),
    }
}

fn request_view(r: &leveler_storage::ModelRequestRecord) -> UiRequestObservation {
    UiRequestObservation {
        id: r.id.clone(),
        provider: r.provider.clone(),
        model: r.model.clone(),
        input_tokens: r.input_tokens,
        output_tokens: r.output_tokens,
        finish_reason: r.finish_reason.clone(),
        error_kind: r.error_kind.clone(),
        error_detail: r.error_detail.clone(),
        latency_ms: r.latency_ms,
        retry_count: r.retry_count,
        cached_input_tokens: r.cached_input_tokens,
        reasoning_tokens: r.reasoning_tokens,
        // Recorded, not inferred: the runtime's own estimate for this call, or
        // `None` for an auxiliary call that never projected one.
        projected_input_tokens: r.projected_input_tokens,
        projected_reasoning_tokens: r.projected_reasoning_tokens,
        cost_usd_micros: r.cost_usd_micros,
        agent_id: r.agent_id.clone(),
        created_at: r.created_at.to_rfc3339(),
    }
}

/// Sum one lane's spend. `cached`, `reasoning` and `cost` stay `None` unless
/// at least one row carried the figure — an unmeasured column is not a zero.
fn lane(name: &str, rows: &[&leveler_storage::ModelRequestRecord]) -> UiLaneAccounting {
    let sum_opt = |pick: fn(&leveler_storage::ModelRequestRecord) -> Option<u64>| {
        rows.iter()
            .filter_map(|r| pick(r))
            .fold(None, |acc: Option<u64>, v| Some(acc.unwrap_or(0) + v))
    };
    UiLaneAccounting {
        lane: name.to_string(),
        requests: rows.len() as u32,
        input_tokens: rows.iter().map(|r| r.input_tokens).sum(),
        output_tokens: rows.iter().map(|r| r.output_tokens).sum(),
        cached_input_tokens: sum_opt(|r| r.cached_input_tokens),
        reasoning_tokens: sum_opt(|r| r.reasoning_tokens),
        projected_input_tokens: sum_opt(|r| r.projected_input_tokens),
        projected_reasoning_tokens: sum_opt(|r| r.projected_reasoning_tokens),
        cost_usd_micros: sum_opt(|r| r.cost_usd_micros),
    }
}

/// Split spend by who did it. Empty when there is nothing to attribute.
fn lanes_for(rows: &[leveler_storage::ModelRequestRecord]) -> Vec<UiLaneAccounting> {
    if rows.is_empty() {
        return Vec::new();
    }
    let main: Vec<&_> = rows.iter().filter(|r| r.agent_id.is_none()).collect();
    let children: Vec<&_> = rows.iter().filter(|r| r.agent_id.is_some()).collect();
    let all: Vec<&_> = rows.iter().collect();
    vec![
        lane("main", &main),
        lane("children", &children),
        lane("total", &all),
    ]
}

fn request_stats(
    rows: &[leveler_storage::ModelRequestRecord],
) -> (Option<u64>, Option<u64>, u32, u32, u64, u64) {
    let mut lat_sum = 0u64;
    let mut lat_n = 0u32;
    let mut last = None;
    let mut failures = 0u32;
    let mut retries = 0u32;
    let mut input = 0u64;
    let mut output = 0u64;
    for r in rows {
        input += r.input_tokens;
        output += r.output_tokens;
        retries += r.retry_count;
        if r.error_kind.is_some() {
            failures += 1;
        }
        if let Some(ms) = r.latency_ms {
            lat_sum += ms;
            lat_n += 1;
            last = Some(ms);
        }
    }
    let avg = if lat_n > 0 {
        Some(lat_sum / u64::from(lat_n))
    } else {
        None
    };
    (avg, last, failures, retries, input, output)
}

fn safe_target(arguments: &str) -> String {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(arguments) else {
        return String::new();
    };
    let Some(obj) = v.as_object() else {
        return String::new();
    };
    for key in [
        "path", "file", "pattern", "query", "program", "command", "cmd",
    ] {
        let lk = key.to_ascii_lowercase();
        if lk.contains("token") || lk.contains("secret") || lk.contains("password") {
            continue;
        }
        if let Some(s) = obj.get(key).and_then(|x| x.as_str()) {
            return truncate(s, 64);
        }
    }
    String::new()
}

fn truncate(s: &str, max: usize) -> String {
    let t = s.trim();
    if t.chars().count() <= max {
        return t.to_string();
    }
    let mut out: String = t.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn parse_millis(rfc3339: &str) -> Option<i64> {
    rfc3339
        .parse::<leveler_core::Timestamp>()
        .ok()
        .map(|t| t.timestamp_millis())
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_core::now;
    use leveler_engine::EngineEvent;
    use leveler_storage::{
        EventStore, ModelRequestRecord, ModelRequestStore, SessionRecord, SessionRepository,
    };

    async fn persist(db: &Database, sid: &SessionId, ev: EngineEvent) {
        let (ty, payload) = ev.to_row().unwrap();
        db.append(sid, None, &ty, &payload, now()).await.unwrap();
    }

    #[tokio::test]
    async fn failed_capture_keeps_reported_usage_instead_of_the_input_estimate() {
        let registry =
            leveler_provider::ProviderRegistry::build(leveler_provider::RegistryInputs {
                providers: vec![],
                models: vec![],
            })
            .unwrap();
        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "capture", "test/model", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();
        let error = leveler_model::ModelError::new(
            leveler_model::ModelErrorKind::Decode,
            "invalid arguments",
        );
        let usage = leveler_model::TokenUsage {
            input_tokens: 1285,
            output_tokens: 159,
            cached_input_tokens: 1152,
            cached_input_tokens_reported: true,
            ..Default::default()
        };
        for (id, failure) in [
            ("measured", error.clone().with_reported_usage(usage)),
            ("missing", error),
        ] {
            record_auxiliary_call_in_registry(
                &registry,
                &db,
                &sid,
                leveler_storage::ModelCallKind::MemoryCapture,
                "test",
                "model",
                None,
                id,
                &Err(failure),
                10,
                None,
                Some(1044),
            )
            .await
            .unwrap();
        }
        let rows = leveler_storage::ModelRequestRepository::new(&db)
            .load_for_session(&sid)
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);
        for row in rows {
            assert_eq!(row.error_kind.as_deref(), Some("decode"));
            match row.provider_request_id.as_deref() {
                Some("measured") => {
                    assert_eq!((row.input_tokens, row.output_tokens), (1285, 159));
                    assert_eq!(row.cached_input_tokens, Some(1152));
                    assert_eq!(row.estimated_tokens, None);
                }
                Some("missing") => {
                    assert_eq!((row.input_tokens, row.output_tokens), (0, 0));
                    assert_eq!(row.estimated_tokens, Some(1044));
                }
                other => panic!("unknown request {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn task_trace_lists_each_assessed_requirement() {
        use leveler_coding_workflow::{
            VerificationRecord, VerificationRecordState, VerificationReport, VerificationStatus,
        };
        use leveler_lifecycle::{StopReason, TaskOutcome};

        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "verify connection", "glm/5", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();
        persist(
            &db,
            &sid,
            EngineEvent::TaskFinished {
                outcome: TaskOutcome::Completed,
                reason: None,
                failure: None,
                stop: Some(StopReason::Completed),
                warnings: Vec::new(),
                verification: Some(VerificationReport::new(
                    VerificationStatus::Unverified,
                    vec![VerificationRecord {
                        requirement_id: "R2".into(),
                        requirement_text: Some("Database connection".into()),
                        kind: "deliverable".into(),
                        state: VerificationRecordState::Unverified,
                        detail: "Internal diagnostic".into(),
                        call_id: None,
                        command: None,
                        exit_code: None,
                        workspace_version: 0,
                        started_workspace_version: None,
                        finished_workspace_version: None,
                        current_workspace_version: None,
                        model_step: 0,
                    }],
                )),
            },
        )
        .await;
        let row = db
            .load_last_by_type(&sid, "task_finished", None)
            .await
            .unwrap()
            .unwrap();
        let event = EngineEvent::from_payload(&row.payload).unwrap();
        let trace = project_event(&row, &event).unwrap();
        assert!(trace.fields.iter().any(|field| {
            field.key == "R2" && field.value == "Database connection · Unverified"
        }));
    }

    #[tokio::test]
    async fn reconstructs_after_restart_from_durable_facts() {
        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "fix auth", "glm/5", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();

        persist(
            &db,
            &sid,
            EngineEvent::ToolCallStarted {
                call_id: "c1".into(),
                name: "read".into(),
                arguments: r#"{"path":"src/lib.rs","token":"SECRET"}"#.into(),
                parallel: false,
                risk: None,
                agent_id: None,
                model_step: None,
            },
        )
        .await;
        persist(
            &db,
            &sid,
            EngineEvent::ToolCallFinished {
                exit_code: None,
                stop: None,
                call_id: "c1".into(),
                name: "read".into(),
                is_error: false,
                preview: "FILE BODY MUST NOT LEAK".into(),
                agent_id: None,
                applied_diff: None,
            },
        )
        .await;
        persist(
            &db,
            &sid,
            EngineEvent::SubAgentStarted {
                id: "ag1".into(),
                nickname: "Reviewer".into(),
                role: "reviewer".into(),
                task: "review patch".into(),
                profile_id: Some("reviewer".into()),
                profile_role: Some("reviewer".into()),
                read_only: true,
                spec: None,
            },
        )
        .await;
        persist(
            &db,
            &sid,
            EngineEvent::SubAgentFinished {
                id: "ag1".into(),
                nickname: "Reviewer".into(),
                ok: true,
                summary: "ok".into(),
                contribution: Some(leveler_coding_workflow::ChildResultProjection {
                    child_id: "ag1".into(),
                    role: "reviewer".into(),
                    findings_total: 3,
                    ..Default::default()
                }),
                outcome: None,
                stop: None,
                limit: None,
            },
        )
        .await;
        db.insert(&ModelRequestRecord {
            budget_scope: None,
            error_detail: None,
            turn_id: None,
            estimated_tokens: None,
            id: "req-1".into(),
            provider_request_id: None,
            session_id: sid.clone(),
            provider: "glm".into(),
            model: "glm-5.2".into(),
            input_tokens: 1200,
            output_tokens: 80,
            finish_reason: Some("stop".into()),
            error_kind: None,
            latency_ms: Some(7100),
            attempt_ms: Some(7000),
            connect_ms: Some(120),
            ttft_ms: Some(340),
            max_event_gap_ms: Some(900),
            retry_count: 0,
            kind: leveler_storage::ModelCallKind::Round,
            cached_input_tokens: None,
            projected_input_tokens: None,
            projected_reasoning_tokens: None,
            cost_usd_micros: None,
            agent_id: None,
            created_at: now(),
            reasoning_effort: None,
            reasoning_tokens: None,
        })
        .await
        .unwrap();

        // Simulate a new process: query the same durable stores with no TUI state.
        let loaded = query_observability(&db, &sid, None, 0, 80).await.unwrap();
        assert_eq!(loaded.session.goal, "fix auth");
        assert_eq!(loaded.session.request_count, 1);
        assert_eq!(loaded.session.input_tokens, 1200);
        assert_eq!(loaded.session.last_latency_ms, Some(7100));
        assert!(
            loaded
                .window
                .iter()
                .any(|r| r.class == ObservationClass::Read),
            "read must classify as READ: {:?}",
            loaded.window
        );
        // Contribution has to reach the trace, not merely compile. Without
        // this, a child's findings stay joinable only by hand — which is the
        // state MA-VALUE-A was measured in.
        let findings_field = loaded
            .window
            .iter()
            .filter(|r| r.class == ObservationClass::Agent)
            .flat_map(|r| r.fields.iter())
            .find(|f| f.key == "Findings")
            .map(|f| f.value.clone());
        assert_eq!(
            findings_field.as_deref(),
            Some("3 reported"),
            "the child's contribution must be readable from the trace: {:?}",
            loaded.window
        );
        assert_eq!(loaded.agents.len(), 1);
        assert_eq!(loaded.agents[0].nickname, "Reviewer");
        assert!(
            loaded.window.iter().all(|r| !r.target.contains("SECRET")
                && !format!("{:?}", r.fields).contains("FILE BODY")),
            "secrets and raw tool bodies must stay out"
        );
        let rel = query_observability(&db, &sid, Some(1), 10, 10)
            .await
            .unwrap()
            .relations;
        assert!(
            rel.iter()
                .any(|r| r.kind == "pair_end" || r.kind == "pair_start"),
            "call_id pair must be identity-linked: {rel:?}"
        );
    }

    fn tool_start(id: &str, name: &str) -> EngineEvent {
        EngineEvent::ToolCallStarted {
            call_id: id.into(),
            name: name.into(),
            arguments: "{}".into(),
            parallel: false,
            risk: None,
            agent_id: None,
            model_step: None,
        }
    }

    fn tool_end(id: &str, name: &str, is_error: bool) -> EngineEvent {
        EngineEvent::ToolCallFinished {
            exit_code: None,
            stop: None,
            call_id: id.into(),
            name: name.into(),
            is_error,
            preview: String::new(),
            agent_id: None,
            applied_diff: None,
        }
    }

    fn add_ms(t: leveler_core::Timestamp, ms: i64) -> leveler_core::Timestamp {
        leveler_core::Timestamp::from_timestamp_millis(t.timestamp_millis() + ms)
            .expect("timestamp in range")
    }

    fn by_name<'a>(tools: &'a [UiToolAggregate], name: &str) -> &'a UiToolAggregate {
        tools
            .iter()
            .find(|t| t.name == name)
            .unwrap_or_else(|| panic!("missing tool {name} in {tools:?}"))
    }

    #[tokio::test]
    async fn tool_summary_is_session_wide_not_window() {
        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "wide tools", "glm/5", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();

        // 40+20+10+8 pairs plus 10 progress markers keeps the trace window busy.
        for i in 0..40 {
            persist(&db, &sid, tool_start(&format!("r{i}"), "read")).await;
            persist(&db, &sid, tool_end(&format!("r{i}"), "read", false)).await;
        }
        for i in 0..20 {
            persist(&db, &sid, tool_start(&format!("s{i}"), "grep")).await;
            persist(&db, &sid, tool_end(&format!("s{i}"), "grep", false)).await;
        }
        for i in 0..10 {
            persist(&db, &sid, tool_start(&format!("e{i}"), "apply_patch")).await;
            persist(&db, &sid, tool_end(&format!("e{i}"), "apply_patch", false)).await;
        }
        for i in 0..8 {
            persist(&db, &sid, tool_start(&format!("h{i}"), "run_command")).await;
            persist(&db, &sid, tool_end(&format!("h{i}"), "run_command", false)).await;
        }
        for _ in 0..10 {
            persist(
                &db,
                &sid,
                EngineEvent::AssistantDelta {
                    text: "progress".into(),
                },
            )
            .await;
        }

        let loaded = query_observability(&db, &sid, None, 0, 20).await.unwrap();
        assert!(
            loaded.window.len() <= 20,
            "trace window must stay bounded: {}",
            loaded.window.len()
        );
        assert_eq!(by_name(&loaded.tools, "read").calls, 40);
        assert_eq!(by_name(&loaded.tools, "grep").calls, 20);
        assert_eq!(by_name(&loaded.tools, "apply_patch").calls, 10);
        assert_eq!(by_name(&loaded.tools, "run_command").calls, 8);
        let window_reads = loaded.window.iter().filter(|r| r.title == "read").count();
        assert!(
            window_reads < 40,
            "window must not contain every read: {window_reads}"
        );
    }

    #[tokio::test]
    async fn tool_task_outcomes_count_apart_from_operation_errors() {
        use leveler_execution::BackgroundTaskOutcome as Outcome;
        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "wait-sensitive", "glm/5", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();

        persist(&db, &sid, tool_start("w1", "wait_task")).await;
        persist(
            &db,
            &sid,
            EngineEvent::ToolTaskOutcome {
                call_id: "w1".into(),
                outcome: Outcome::Stopped,
                agent_id: None,
            },
        )
        .await;
        persist(&db, &sid, tool_end("w1", "wait_task", false)).await;

        persist(&db, &sid, tool_start("w2", "wait_task")).await;
        persist(
            &db,
            &sid,
            EngineEvent::ToolTaskOutcome {
                call_id: "w2".into(),
                outcome: Outcome::Failed,
                agent_id: None,
            },
        )
        .await;
        persist(&db, &sid, tool_end("w2", "wait_task", false)).await;

        persist(&db, &sid, tool_start("w3", "wait_task")).await;
        persist(
            &db,
            &sid,
            EngineEvent::ToolTaskOutcome {
                call_id: "w3".into(),
                outcome: Outcome::Completed,
                agent_id: None,
            },
        )
        .await;
        persist(&db, &sid, tool_end("w3", "wait_task", false)).await;

        // An operation error (missing task) has no task_outcome and is a
        // failed tool call.
        persist(&db, &sid, tool_start("w4", "wait_task")).await;
        persist(&db, &sid, tool_end("w4", "wait_task", true)).await;

        let loaded = query_observability(&db, &sid, None, 0, 80).await.unwrap();
        let wait = by_name(&loaded.tools, "wait_task");
        assert_eq!(wait.calls, 4);
        assert_eq!(wait.succeeded, 1);
        assert_eq!(wait.failed, 2);
        assert_eq!(wait.cancelled, 1);
        assert_eq!(wait.unknown, 0);
    }

    #[tokio::test]
    async fn tool_duration_pairs_by_call_id_only() {
        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "dur", "glm/5", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();
        let t0 = now();
        let (ty, payload) = tool_start("a1", "read").to_row().unwrap();
        db.append(&sid, None, &ty, &payload, t0).await.unwrap();
        let (ty, payload) = tool_end("a1", "read", false).to_row().unwrap();
        db.append(&sid, None, &ty, &payload, add_ms(t0, 50))
            .await
            .unwrap();
        let (ty, payload) = tool_start("a2", "read").to_row().unwrap();
        db.append(&sid, None, &ty, &payload, add_ms(t0, 100))
            .await
            .unwrap();
        let (ty, payload) = tool_end("a2", "read", false).to_row().unwrap();
        db.append(&sid, None, &ty, &payload, add_ms(t0, 200))
            .await
            .unwrap();

        let loaded = query_observability(&db, &sid, None, 0, 80).await.unwrap();
        let read = by_name(&loaded.tools, "read");
        assert_eq!(read.calls, 2);
        assert_eq!(read.total_ms, Some(150));
        assert_eq!(read.avg_ms, Some(75));
        assert_eq!(read.failed, 0);
        assert_eq!(read.succeeded, 2);
        assert_eq!(read.unfinished, 0);
    }

    #[tokio::test]
    async fn tool_failures_count_finished_errors_only() {
        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "fail", "glm/5", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();
        for i in 0..3 {
            persist(&db, &sid, tool_start(&format!("ok{i}"), "run_command")).await;
            persist(&db, &sid, tool_end(&format!("ok{i}"), "run_command", false)).await;
        }
        for i in 0..2 {
            persist(&db, &sid, tool_start(&format!("bad{i}"), "run_command")).await;
            persist(&db, &sid, tool_end(&format!("bad{i}"), "run_command", true)).await;
        }
        let loaded = query_observability(&db, &sid, None, 0, 80).await.unwrap();
        let shell = by_name(&loaded.tools, "run_command");
        assert_eq!(shell.calls, 5);
        assert_eq!(shell.failed, 2);
        assert_eq!(shell.succeeded, 3);
        assert_eq!(shell.unfinished, 0);
    }

    #[tokio::test]
    async fn unfinished_tool_is_not_success_and_has_no_duration() {
        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "open", "glm/5", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();
        persist(&db, &sid, tool_start("open1", "read")).await;
        let loaded = query_observability(&db, &sid, None, 0, 80).await.unwrap();
        let read = by_name(&loaded.tools, "read");
        assert_eq!(read.calls, 1);
        assert_eq!(read.succeeded, 0);
        assert_eq!(read.failed, 0);
        assert_eq!(read.unfinished, 1);
        assert_eq!(read.total_ms, None);
        assert_eq!(read.avg_ms, None);
    }

    fn acknowledged_tool_end(id: &str, name: &str) -> EngineEvent {
        EngineEvent::ToolCallFinished {
            exit_code: None,
            stop: None,
            call_id: id.into(),
            name: name.into(),
            is_error: true,
            preview: leveler_engine::USER_ACKNOWLEDGED_CRASH_PREVIEW.into(),
            agent_id: None,
            applied_diff: None,
        }
    }

    /// The user's recovery acknowledgement is a control fact, not a tool
    /// result. The raw row is encoded with `is_error = true` for backward
    /// compatibility, so a projection that reads the flag alone reports a
    /// failure the runtime never observed. The trace must say UNKNOWN, and the
    /// aggregate must count it in neither `failed` nor `succeeded`.
    #[tokio::test]
    async fn an_acknowledged_unknown_call_is_not_a_failure() {
        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "recover", "glm/5", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();
        persist(&db, &sid, tool_start("c1", "apply_patch")).await;
        persist(&db, &sid, acknowledged_tool_end("c1", "apply_patch")).await;

        let loaded = query_observability(&db, &sid, None, 0, 80).await.unwrap();
        let finished = loaded
            .window
            .iter()
            .find(|row| row.event_type == "tool_call_finished")
            .expect("the marker row is part of the durable window");
        assert_eq!(
            finished.status, "unknown",
            "an acknowledged unknown outcome is not a failure: {finished:?}"
        );
        assert_eq!(
            finished.duration_ms, None,
            "time until acknowledgement is not tool execution time"
        );

        let edit = by_name(&loaded.tools, "apply_patch");
        assert_eq!(edit.calls, 1);
        assert_eq!(edit.succeeded, 0);
        assert_eq!(edit.failed, 0, "unknown must not be counted as failed");
        assert_eq!(edit.unknown, 1, "the projection reports the unknown count");
        assert_eq!(
            edit.unfinished, 0,
            "the recovery window is closed; the call is not dangling"
        );
        assert_eq!(edit.total_ms, None);
        assert_eq!(edit.avg_ms, None);
    }

    /// A REAL failed tool result keeps its failure semantics next to the
    /// unknown one — the distinction is between the two rows, not a blanket
    /// reinterpretation of errors.
    #[tokio::test]
    async fn a_real_failure_next_to_an_acknowledged_call_stays_a_failure() {
        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "mixed", "glm/5", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();
        persist(&db, &sid, tool_start("c1", "apply_patch")).await;
        persist(&db, &sid, acknowledged_tool_end("c1", "apply_patch")).await;
        persist(&db, &sid, tool_start("c2", "apply_patch")).await;
        persist(&db, &sid, tool_end("c2", "apply_patch", true)).await;

        let loaded = query_observability(&db, &sid, None, 0, 80).await.unwrap();
        let edit = by_name(&loaded.tools, "apply_patch");
        assert_eq!(edit.calls, 2);
        assert_eq!(edit.failed, 1);
        assert_eq!(edit.unknown, 1);
        assert_eq!(edit.succeeded, 0);
    }

    fn agent_start(id: &str, nickname: &str, role: &str, task: &str) -> EngineEvent {
        EngineEvent::SubAgentStarted {
            id: id.into(),
            nickname: nickname.into(),
            role: role.into(),
            task: task.into(),
            profile_id: None,
            profile_role: None,
            read_only: false,
            spec: None,
        }
    }

    fn agent_end(id: &str, nickname: &str, ok: bool, summary: &str) -> EngineEvent {
        EngineEvent::SubAgentFinished {
            id: id.into(),
            nickname: nickname.into(),
            ok,
            summary: summary.into(),
            contribution: None,
            outcome: None,
            stop: None,
            limit: None,
        }
    }

    fn by_agent<'a>(agents: &'a [UiAgentObservation], id: &str) -> &'a UiAgentObservation {
        agents
            .iter()
            .find(|a| a.id == id)
            .unwrap_or_else(|| panic!("missing agent {id} in {agents:?}"))
    }

    /// A child whose activation died is not running. The list reads the
    /// durable lifecycle, so an interrupted child says so, and a resumed one
    /// is running again.
    #[tokio::test]
    async fn an_interrupted_child_is_not_listed_as_running() {
        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "interrupted agents", "glm/5", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();
        for id in ["agent-1", "agent-2"] {
            persist(
                &db,
                &sid,
                agent_start(id, "Explorer", "explorer", "Inspect"),
            )
            .await;
            persist(
                &db,
                &sid,
                EngineEvent::SubAgentInterrupted { id: id.into() },
            )
            .await;
        }
        persist(
            &db,
            &sid,
            EngineEvent::SubAgentResumed {
                id: "agent-2".into(),
                attempt: 1,
            },
        )
        .await;

        let loaded = query_observability(&db, &sid, None, 0, 20).await.unwrap();
        assert_eq!(by_agent(&loaded.agents, "agent-1").status, "interrupted");
        assert_eq!(by_agent(&loaded.agents, "agent-2").status, "running");
    }
    #[tokio::test]
    async fn agent_list_is_session_wide_not_window() {
        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "wide agents", "glm/5", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();

        persist(
            &db,
            &sid,
            agent_start(
                "agent-1",
                "Explorer",
                "explorer",
                "Inspect authentication flow",
            ),
        )
        .await;
        persist(
            &db,
            &sid,
            agent_end("agent-1", "Explorer", true, "auth flow mapped"),
        )
        .await;
        persist(
            &db,
            &sid,
            agent_start("agent-2", "Worker", "worker", "Add tests"),
        )
        .await;

        for i in 0..40 {
            persist(&db, &sid, tool_start(&format!("r{i}"), "read")).await;
            persist(&db, &sid, tool_end(&format!("r{i}"), "read", false)).await;
        }

        persist(
            &db,
            &sid,
            agent_end("agent-2", "Worker", false, "tests still failing"),
        )
        .await;

        let loaded = query_observability(&db, &sid, None, 0, 20).await.unwrap();
        assert!(
            loaded.window.len() <= 20,
            "trace window must stay bounded: {}",
            loaded.window.len()
        );
        let window_agent_rows = loaded
            .window
            .iter()
            .filter(|r| r.class == ObservationClass::Agent)
            .count();
        assert!(
            window_agent_rows < 4,
            "window must not contain every agent lifecycle row: {window_agent_rows}"
        );

        assert_eq!(
            loaded.agents.len(),
            2,
            "agents must be session-wide: {:?}",
            loaded.agents
        );
        let explorer = by_agent(&loaded.agents, "agent-1");
        assert_eq!(explorer.nickname, "Explorer");
        assert_eq!(explorer.role, "explorer");
        assert_eq!(explorer.status, "ok");
        assert_eq!(explorer.summary, "auth flow mapped");

        let worker = by_agent(&loaded.agents, "agent-2");
        assert_eq!(worker.nickname, "Worker");
        assert_eq!(worker.role, "worker");
        assert_eq!(worker.status, "fail");
        assert_eq!(worker.summary, "tests still failing");
    }

    #[tokio::test]
    async fn running_agent_outside_window_still_listed() {
        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "open agent", "glm/5", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();

        persist(
            &db,
            &sid,
            agent_start(
                "agent-1",
                "Explorer",
                "explorer",
                "Inspect authentication flow",
            ),
        )
        .await;
        for _ in 0..30 {
            persist(
                &db,
                &sid,
                EngineEvent::AssistantDelta {
                    text: "progress".into(),
                },
            )
            .await;
        }

        let loaded = query_observability(&db, &sid, None, 0, 20).await.unwrap();
        assert!(
            loaded
                .window
                .iter()
                .all(|r| r.class != ObservationClass::Agent),
            "started agent must sit outside the event window: {:?}",
            loaded.window
        );
        assert_eq!(loaded.agents.len(), 1);
        let explorer = by_agent(&loaded.agents, "agent-1");
        assert_eq!(explorer.role, "explorer");
        assert_eq!(explorer.status, "running");
        assert_eq!(explorer.summary, "Inspect authentication flow");
    }

    #[tokio::test]
    async fn first_spawn_of_each_turn_is_a_distinct_session_agent() {
        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "cross-turn agents", "glm/5", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();

        let turn_a = leveler_core::AgentId::generate().into_inner();
        let turn_b = leveler_core::AgentId::generate().into_inner();
        assert_ne!(turn_a, turn_b);

        persist(
            &db,
            &sid,
            agent_start(
                &turn_a,
                "Explorer",
                "explorer",
                "Inspect authentication flow",
            ),
        )
        .await;
        persist(
            &db,
            &sid,
            agent_end(&turn_a, "Explorer", true, "auth flow mapped"),
        )
        .await;
        persist(
            &db,
            &sid,
            agent_start(&turn_b, "Worker", "worker", "Add tests"),
        )
        .await;
        persist(&db, &sid, agent_end(&turn_b, "Worker", true, "tests added")).await;

        let loaded = query_observability(&db, &sid, None, 0, 80).await.unwrap();
        assert_eq!(loaded.agents.len(), 2, "{:?}", loaded.agents);
        let explorer = by_agent(&loaded.agents, &turn_a);
        let worker = by_agent(&loaded.agents, &turn_b);
        assert_eq!(explorer.nickname, "Explorer");
        assert_eq!(explorer.role, "explorer");
        assert_eq!(explorer.status, "ok");
        assert_eq!(explorer.summary, "auth flow mapped");
        assert_eq!(worker.nickname, "Worker");
        assert_eq!(worker.role, "worker");
        assert_eq!(worker.status, "ok");
        assert_eq!(worker.summary, "tests added");
    }

    fn tool_start_by(id: &str, name: &str, agent: &str) -> EngineEvent {
        EngineEvent::ToolCallStarted {
            call_id: id.into(),
            name: name.into(),
            arguments: "{}".into(),
            parallel: false,
            risk: None,
            agent_id: Some(agent.into()),
            model_step: None,
        }
    }

    fn tool_end_by(id: &str, name: &str, agent: &str) -> EngineEvent {
        EngineEvent::ToolCallFinished {
            exit_code: None,
            stop: None,
            call_id: id.into(),
            name: name.into(),
            is_error: false,
            preview: String::new(),
            agent_id: Some(agent.into()),
            applied_diff: None,
        }
    }

    #[tokio::test]
    async fn relations_do_not_cross_distinct_delegated_agents() {
        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "rel", "glm/5", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();

        let explorer = leveler_core::AgentId::generate().into_inner();
        let worker = leveler_core::AgentId::generate().into_inner();
        persist(
            &db,
            &sid,
            agent_start(&explorer, "Explorer", "explorer", "inspect"),
        )
        .await;
        persist(&db, &sid, tool_start_by("e1", "read", &explorer)).await;
        persist(&db, &sid, tool_end_by("e1", "read", &explorer)).await;
        persist(&db, &sid, agent_end(&explorer, "Explorer", true, "mapped")).await;
        persist(&db, &sid, tool_start("m1", "run_command")).await;
        persist(&db, &sid, tool_end("m1", "run_command", false)).await;
        persist(&db, &sid, agent_start(&worker, "Worker", "worker", "tests")).await;
        persist(&db, &sid, tool_start_by("w1", "run_command", &worker)).await;
        persist(&db, &sid, tool_end_by("w1", "run_command", &worker)).await;
        persist(&db, &sid, agent_end(&worker, "Worker", true, "ok")).await;

        let focused = query_observability(&db, &sid, Some(1), 20, 20)
            .await
            .unwrap();
        assert!(
            focused
                .relations
                .iter()
                .any(|r| r.kind == "same_agent" && r.label == "same sub-agent"),
            "{:?}",
            focused.relations
        );
        assert!(
            focused
                .relations
                .iter()
                .any(|r| r.kind == "same_agent" && r.label == "tool by this agent"),
            "{:?}",
            focused.relations
        );
        let related: std::collections::HashSet<i64> =
            focused.relations.iter().map(|r| r.sequence).collect();
        // Worker start is sequence 7 (1 start, 2-3 tools, 4 finish, 5-6 main tools).
        assert!(
            !related.contains(&7),
            "worker start must not relate to explorer: {:?}",
            focused.relations
        );
        assert!(
            !related.contains(&8) && !related.contains(&9),
            "worker tools must not relate to explorer: {:?}",
            focused.relations
        );
        assert!(
            !related.contains(&5) && !related.contains(&6),
            "main tools must not relate to explorer: {:?}",
            focused.relations
        );
    }

    #[tokio::test]
    async fn session_wide_tool_aggregates_survive_file_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("obs.sqlite");
        let sid = {
            let db = Database::connect(&path).await.unwrap();
            let rec = SessionRecord::new("/repo", "reopen", "glm/5", now());
            let sid = SessionId::new(rec.id.clone());
            SessionRepository::new(&db).create(&rec).await.unwrap();
            for i in 0..6 {
                persist(&db, &sid, tool_start(&format!("r{i}"), "read")).await;
                persist(&db, &sid, tool_end(&format!("r{i}"), "read", false)).await;
            }
            persist(&db, &sid, tool_start("open", "grep")).await;
            sid
        };
        let db = Database::connect(&path).await.unwrap();
        let loaded = query_observability(&db, &sid, None, 0, 20).await.unwrap();
        assert_eq!(by_name(&loaded.tools, "read").calls, 6);
        assert_eq!(by_name(&loaded.tools, "grep").unfinished, 1);
        assert_eq!(by_name(&loaded.tools, "grep").succeeded, 0);
        assert_eq!(by_name(&loaded.tools, "grep").total_ms, None);
    }
}

#[cfg(test)]
mod accounting_tests {
    //! Beta Product Closure, Phase D. The durable stores already carry cached
    //! tokens, cost and the sub-agent that spent them; the session projection
    //! did not report any of it, so a user could see a token total but never
    //! what it cost or which lane spent it.
    use super::*;
    use leveler_core::now;
    use leveler_storage::{
        ModelRequestRecord, ModelRequestStore, SessionRecord, SessionRepository,
    };

    fn req(
        id: &str,
        agent: Option<&str>,
        input: u64,
        cached: Option<u64>,
        output: u64,
        cost: Option<u64>,
        reasoning: Option<u64>,
        sid: &SessionId,
    ) -> ModelRequestRecord {
        ModelRequestRecord {
            budget_scope: None,
            error_detail: None,
            turn_id: None,
            estimated_tokens: None,
            id: id.into(),
            provider_request_id: None,
            session_id: sid.clone(),
            provider: "deepseek".into(),
            model: "deepseek-v4-flash".into(),
            input_tokens: input,
            output_tokens: output,
            finish_reason: Some("stop".into()),
            error_kind: None,
            latency_ms: Some(4200),
            attempt_ms: Some(4200),
            connect_ms: Some(90),
            ttft_ms: Some(210),
            max_event_gap_ms: Some(400),
            retry_count: 0,
            kind: leveler_storage::ModelCallKind::Round,
            cached_input_tokens: cached,
            projected_input_tokens: None,
            projected_reasoning_tokens: None,
            cost_usd_micros: cost,
            agent_id: agent.map(str::to_string),
            created_at: now(),
            reasoning_effort: None,
            reasoning_tokens: reasoning,
        }
    }

    async fn seeded() -> (Database, SessionId) {
        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "count the docs", "deepseek/v4", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();
        // Two root calls and one a reviewer child made.
        for r in [
            req("r1", None, 1000, Some(900), 50, Some(1200), Some(10), &sid),
            req("r2", None, 2000, Some(1800), 70, Some(2300), Some(60), &sid),
            req(
                "c1",
                Some("ag1"),
                500,
                Some(400),
                30,
                Some(600),
                Some(5),
                &sid,
            ),
        ] {
            db.insert(&r).await.unwrap();
        }
        (db, sid)
    }

    #[tokio::test]
    async fn the_session_reports_reasoning_tokens_per_request_and_in_total() {
        let (db, sid) = seeded().await;
        let loaded = query_observability(&db, &sid, None, 0, 80).await.unwrap();
        let s = &loaded.session;
        assert_eq!(s.reasoning_tokens, Some(75), "10 + 60 + 5");
        assert_eq!(
            s.output_tokens, 150,
            "the completion total is unchanged by the breakdown"
        );
        let main = s.lanes.iter().find(|l| l.lane == "main").unwrap();
        let children = s.lanes.iter().find(|l| l.lane == "children").unwrap();
        assert_eq!(main.reasoning_tokens, Some(70));
        assert_eq!(children.reasoning_tokens, Some(5));
        let r1 = loaded
            .requests
            .iter()
            .find(|r| r.id == "r1")
            .expect("per-request view");
        assert_eq!(r1.reasoning_tokens, Some(10));
        assert_eq!(r1.output_tokens, 50);
    }

    /// The projected pair sits beside the provider's own prompt count, so the
    /// ledger — not an offline recount — answers "how big was the request,
    /// and how much of it was replayed reasoning?".
    #[tokio::test]
    async fn the_session_reports_projected_input_and_reasoning() {
        let (db, sid) = seeded().await;
        let mut measured = req("r9", None, 66_282, Some(51_000), 40, None, None, &sid);
        measured.projected_input_tokens = Some(65_900);
        measured.projected_reasoning_tokens = Some(17_100);
        db.insert(&measured).await.unwrap();
        let loaded = query_observability(&db, &sid, None, 0, 80).await.unwrap();
        let r9 = loaded
            .requests
            .iter()
            .find(|r| r.id == "r9")
            .expect("per-request view");
        assert_eq!(r9.projected_input_tokens, Some(65_900));
        assert_eq!(r9.projected_reasoning_tokens, Some(17_100));
        assert_eq!(r9.uncached_input_tokens(), Some(66_282 - 51_000));
        let main = loaded
            .session
            .lanes
            .iter()
            .find(|l| l.lane == "main")
            .unwrap();
        // The seeded rows projected nothing, so the lane sum is this row's
        // number — an unmeasured column never contributes a zero.
        assert_eq!(main.projected_input_tokens, Some(65_900));
        assert_eq!(main.projected_reasoning_tokens, Some(17_100));
    }

    #[tokio::test]
    async fn the_session_reports_cached_tokens_and_cost() {
        let (db, sid) = seeded().await;
        let loaded = query_observability(&db, &sid, None, 0, 80).await.unwrap();
        let s = &loaded.session;
        assert_eq!(s.input_tokens, 3500);
        assert_eq!(s.cached_input_tokens, Some(3100));
        assert_eq!(s.cost_usd_micros, Some(4100));
        assert!(s.duration_ms.is_some(), "a session has a duration");
    }

    /// A row written before the cache column existed is an absence of
    /// measurement. Summing it as zero would report a cache miss that was
    /// never observed.
    #[tokio::test]
    async fn unmeasured_cache_and_cost_read_as_unavailable_not_zero() {
        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "g", "deepseek/v4", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();
        db.insert(&req("r1", None, 1000, None, 50, None, None, &sid))
            .await
            .unwrap();
        let loaded = query_observability(&db, &sid, None, 0, 80).await.unwrap();
        assert_eq!(loaded.session.cached_input_tokens, None);
        assert_eq!(loaded.session.cost_usd_micros, None);
        assert_eq!(
            loaded.session.reasoning_tokens, None,
            "a provider that reported no breakdown is unmeasured, not zero"
        );
    }

    #[tokio::test]
    async fn spend_is_split_between_the_root_session_and_its_children() {
        let (db, sid) = seeded().await;
        let loaded = query_observability(&db, &sid, None, 0, 80).await.unwrap();
        let lanes = &loaded.session.lanes;
        let main = lanes.iter().find(|l| l.lane == "main").expect("main lane");
        let children = lanes
            .iter()
            .find(|l| l.lane == "children")
            .expect("children lane");
        assert_eq!(
            (main.requests, main.input_tokens, main.output_tokens),
            (2, 3000, 120)
        );
        assert_eq!(main.cost_usd_micros, Some(3500));
        assert_eq!(
            (
                children.requests,
                children.input_tokens,
                children.output_tokens
            ),
            (1, 500, 30)
        );
        assert_eq!(children.cost_usd_micros, Some(600));
    }

    /// The display list is capped at 200 rows. The accounting must not be:
    /// a long session used to report the token total of its last 200 calls as
    /// if it were the whole session.
    #[tokio::test]
    async fn accounting_covers_every_request_even_past_the_display_cap() {
        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "long", "deepseek/v4", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();
        let n = leveler_client_protocol::OBSERVABILITY_REQUESTS_MAX + 50;
        for i in 0..n {
            db.insert(&req(
                &format!("r{i}"),
                None,
                10,
                Some(4),
                1,
                Some(2),
                Some(1),
                &sid,
            ))
            .await
            .unwrap();
        }
        let loaded = query_observability(&db, &sid, None, 0, 80).await.unwrap();
        assert_eq!(loaded.session.request_count, n as u32);
        assert_eq!(loaded.session.input_tokens, (n as u64) * 10);
        assert_eq!(loaded.session.cached_input_tokens, Some((n as u64) * 4));
        assert_eq!(loaded.session.reasoning_tokens, Some(n as u64));
        assert_eq!(loaded.session.cost_usd_micros, Some((n as u64) * 2));
        assert_eq!(
            loaded.requests.len(),
            leveler_client_protocol::OBSERVABILITY_REQUESTS_MAX,
            "the display list stays capped"
        );
    }
}
