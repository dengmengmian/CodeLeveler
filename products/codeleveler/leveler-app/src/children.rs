//! A session's delegated children, projected from the durable record.
//!
//! Read-only over the event log and `model_requests`: the same facts every
//! other reader uses, so a client that reconnects renders exactly what the
//! runtime recorded rather than what a live stream it missed would have said.

use std::collections::{HashMap, HashSet};

use leveler_client_protocol::{UiChildAgent, UiChildHistoryEntry, UiChildState};
use leveler_core::SessionId;
use leveler_engine::EngineEvent;
use leveler_model::{ContentPart, Message, Role};
use leveler_storage::{Database, EventStore, ModelRequestStore};

use crate::AppError;

/// Durable facts about one delegated child needed to show its history and
/// start a follow-up turn in the same child identity.
pub(crate) struct ChildSessionRecord {
    pub(crate) role: String,
    pub(crate) spec: Option<leveler_coding_workflow::ChildSpawnSpec>,
    pub(crate) prior: Vec<Message>,
    /// The child has no resumable session identity/history (legacy row).
    pub(crate) read_only: bool,
    /// The `read_only` flag recorded at spawn, checked against role/spec.
    pub(crate) declared_read_only: bool,
    /// Last activation is still open (started/interrupted without finish).
    pub(crate) original_open: bool,
    /// A follow-up activation started without a terminal.
    pub(crate) followup_open: bool,
}

/// Load one child's durable session record, scoped to `session_id`.
/// Returns `None` when the session has no such child: ownership is checked
/// against the durable `SubAgentStarted` record, never against a client claim.
pub(crate) async fn load_child_session(
    db: &Database,
    session_id: &SessionId,
    child_id: &str,
) -> Result<Option<ChildSessionRecord>, AppError> {
    let rows = db
        .load_by_types(
            session_id,
            &[
                "sub_agent_started",
                "sub_agent_finished",
                "sub_agent_transcript_appended",
                "sub_agent_followup_started",
                "sub_agent_followup_finished",
            ],
        )
        .await
        .map_err(AppError::from)?;
    let mut record: Option<ChildSessionRecord> = None;
    for row in &rows {
        let event =
            EngineEvent::from_payload(&row.payload).map_err(|e| AppError::Engine(e.to_string()))?;
        match event {
            EngineEvent::SubAgentStarted {
                id,
                role,
                spec,
                read_only,
                ..
            } if id == child_id => {
                record = Some(ChildSessionRecord {
                    role,
                    spec,
                    prior: Vec::new(),
                    read_only: false,
                    declared_read_only: read_only,
                    original_open: true,
                    followup_open: false,
                });
            }
            EngineEvent::SubAgentFinished { id, .. } if id == child_id => {
                if let Some(child) = record.as_mut() {
                    child.original_open = false;
                }
            }
            EngineEvent::SubAgentTranscriptAppended { id, messages } if id == child_id => {
                if let Some(child) = record.as_mut() {
                    child.prior.extend(messages);
                }
            }
            EngineEvent::SubAgentFollowupStarted { id } if id == child_id => {
                if let Some(child) = record.as_mut() {
                    child.followup_open = true;
                }
            }
            EngineEvent::SubAgentFollowupFinished { id, .. } if id == child_id => {
                if let Some(child) = record.as_mut() {
                    child.followup_open = false;
                }
            }
            _ => {}
        }
    }
    if let Some(child) = record.as_mut() {
        child.read_only = child.spec.is_none() || child.prior.is_empty();
    }
    Ok(record)
}

/// Project a child's persisted transcript into display entries, oldest first.
/// System context is never projected, and text/tool fields pass through the
/// same model-visible secret redaction as the parent transcript.
pub(crate) fn history_entries(
    session_id: &SessionId,
    messages: &[Message],
) -> Vec<UiChildHistoryEntry> {
    let sanitize = |text: &str| {
        let (sanitized, _) = leveler_core::sanitize_model_visible(text);
        leveler_core::scrub_registered_secrets(session_id.as_str(), &sanitized)
    };
    let mut entries = Vec::new();
    for message in messages {
        if message.role == Role::System {
            continue;
        }
        let role = match message.role {
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
            Role::System => unreachable!("system messages are not projected"),
        };
        for part in &message.content {
            match part {
                ContentPart::Text { text } => {
                    if !text.is_empty() {
                        entries.push(UiChildHistoryEntry {
                            ordinal: entries.len() as u64,
                            role: role.to_string(),
                            text: sanitize(text),
                            tool_name: None,
                            is_error: None,
                        });
                    }
                }
                ContentPart::ToolCall { call } => {
                    let raw = serde_json::to_string(&call.arguments)
                        .unwrap_or_else(|_| call.arguments.to_string());
                    entries.push(UiChildHistoryEntry {
                        ordinal: entries.len() as u64,
                        role: "assistant".to_string(),
                        text: sanitize(&raw),
                        tool_name: Some(call.name.clone()),
                        is_error: None,
                    });
                }
                ContentPart::ToolResult { result } => {
                    entries.push(UiChildHistoryEntry {
                        ordinal: entries.len() as u64,
                        role: "tool".to_string(),
                        text: sanitize(&result.content),
                        tool_name: None,
                        is_error: Some(result.is_error),
                    });
                }
                _ => {}
            }
        }
    }
    entries
}

/// Every child of `session_id`, oldest first. `turn_live` says whether this
/// runtime holds a live turn for the session: without one, no activation can
/// be running, and a child the log still shows as running is reported as
/// interrupted — the state the next turn will record for it.
#[cfg(test)]
pub(crate) async fn project_children(
    db: &Database,
    session_id: &SessionId,
    turn_live: bool,
) -> Result<Vec<UiChildAgent>, AppError> {
    project_children_with_live(db, session_id, turn_live, &HashSet::new()).await
}

/// [`project_children`] with the set of children whose follow-up activation
/// is live in this process (a follow-up is not tied to a parent turn).
pub(crate) async fn project_children_with_live(
    db: &Database,
    session_id: &SessionId,
    turn_live: bool,
    live_followups: &HashSet<String>,
) -> Result<Vec<UiChildAgent>, AppError> {
    let rows = db
        .load_by_types(
            session_id,
            &[
                "sub_agent_started",
                "sub_agent_finished",
                "sub_agent_interrupted",
                "sub_agent_resumed",
                "sub_agent_followup_started",
                "sub_agent_followup_finished",
            ],
        )
        .await
        .map_err(AppError::from)?;
    let mut children: Vec<UiChildAgent> = Vec::new();
    for row in &rows {
        let event =
            EngineEvent::from_payload(&row.payload).map_err(|e| AppError::Engine(e.to_string()))?;
        match event {
            EngineEvent::SubAgentStarted {
                id,
                nickname,
                role,
                task,
                profile_id,
                read_only,
                spec,
                ..
            } => {
                let spec = spec.unwrap_or_default();
                children.push(UiChildAgent {
                    id,
                    nickname,
                    role,
                    profile_id,
                    read_only,
                    title: spec.title.clone(),
                    purpose: task,
                    state: UiChildState::Running,
                    ok: false,
                    background: spec.background,
                    scope: spec.files,
                    resumes: 0,
                    outcome: None,
                    stop: None,
                    // No bound has fired while the child is unstarted/resumed.
                    limit: None,
                    summary: None,
                    input_tokens: 0,
                    output_tokens: 0,
                    cost_usd_micros: None,
                });
            }
            EngineEvent::SubAgentFinished {
                id,
                ok,
                summary,
                outcome,
                stop,
                limit,
                ..
            } => {
                if let Some(child) = children.iter_mut().find(|c| c.id == id)
                    && child.state != UiChildState::Settled
                {
                    child.state = UiChildState::Settled;
                    child.ok = ok;
                    child.summary = Some(summary);
                    child.outcome = outcome.map(crate::event_bridge::project_child_outcome);
                    child.stop = stop.map(crate::event_bridge::project_child_stop);
                    child.limit = limit.map(crate::event_bridge::project_child_limit);
                }
            }
            EngineEvent::SubAgentInterrupted { id } => {
                if let Some(child) = children.iter_mut().find(|c| c.id == id)
                    && child.state == UiChildState::Running
                {
                    child.state = UiChildState::Interrupted;
                }
            }
            EngineEvent::SubAgentResumed { id, attempt } => {
                if let Some(child) = children.iter_mut().find(|c| c.id == id)
                    && child.state == UiChildState::Interrupted
                {
                    child.state = UiChildState::Running;
                    child.resumes = child.resumes.max(attempt);
                }
            }
            EngineEvent::SubAgentFollowupStarted { id } => {
                if let Some(child) = children.iter_mut().find(|c| c.id == id) {
                    child.state = UiChildState::Running;
                    child.ok = false;
                }
            }
            EngineEvent::SubAgentFollowupFinished {
                id,
                ok,
                summary,
                stop,
            } => {
                if let Some(child) = children.iter_mut().find(|c| c.id == id) {
                    child.state = UiChildState::Settled;
                    child.ok = ok;
                    child.summary = Some(summary);
                    child.stop = stop.map(crate::event_bridge::project_child_stop);
                }
            }
            _ => {}
        }
    }
    if !turn_live {
        for child in children
            .iter_mut()
            .filter(|c| c.state == UiChildState::Running && !live_followups.contains(&c.id))
        {
            child.state = UiChildState::Interrupted;
        }
    }
    if !children.is_empty() {
        let mut usage: HashMap<String, (u64, u64, Option<u64>)> = HashMap::new();
        for record in db
            .load_for_session(session_id)
            .await
            .map_err(AppError::from)?
        {
            let Some(agent) = record.agent_id else {
                continue;
            };
            let entry = usage.entry(agent).or_insert((0, 0, None));
            entry.0 = entry.0.saturating_add(record.input_tokens);
            entry.1 = entry.1.saturating_add(record.output_tokens);
            if let Some(cost) = record.cost_usd_micros {
                entry.2 = Some(entry.2.unwrap_or(0).saturating_add(cost));
            }
        }
        for child in &mut children {
            if let Some((input, output, cost)) = usage.get(&child.id) {
                child.input_tokens = *input;
                child.output_tokens = *output;
                child.cost_usd_micros = *cost;
            }
        }
    }
    Ok(children)
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_client_protocol::{ChildLimit, ChildOutcome, ChildStop};
    use leveler_core::now;
    use leveler_storage::{ModelRequestRecord, SessionRecord, SessionRepository};

    async fn persist(db: &Database, sid: &SessionId, ev: EngineEvent) {
        let (ty, payload) = ev.to_row().unwrap();
        db.append(sid, None, &ty, &payload, now()).await.unwrap();
    }

    fn started(id: &str, nickname: &str, background: bool, files: &[&str]) -> EngineEvent {
        EngineEvent::SubAgentStarted {
            id: id.into(),
            nickname: nickname.into(),
            role: if files.is_empty() {
                "explorer"
            } else {
                "worker"
            }
            .into(),
            task: format!("task of {nickname}"),
            profile_id: Some(
                if files.is_empty() {
                    "explorer"
                } else {
                    "worker"
                }
                .into(),
            ),
            profile_role: None,
            read_only: files.is_empty(),
            spec: Some(leveler_coding_workflow::ChildSpawnSpec {
                files: files.iter().map(|f| f.to_string()).collect(),
                background,
                ..Default::default()
            }),
        }
    }

    async fn usage(db: &Database, sid: &SessionId, agent: &str, input: u64, cost: Option<u64>) {
        db.insert(&ModelRequestRecord {
            budget_scope: None,
            error_detail: None,
            turn_id: None,
            estimated_tokens: None,
            id: leveler_core::new_uuid_string(),
            provider_request_id: None,
            session_id: sid.clone(),
            provider: "mock".into(),
            model: "m".into(),
            input_tokens: input,
            output_tokens: 10,
            cached_input_tokens: Some(0),
            projected_input_tokens: None,
            projected_reasoning_tokens: None,
            cost_usd_micros: cost,
            agent_id: Some(agent.into()),
            finish_reason: Some("stop".into()),
            error_kind: None,
            latency_ms: Some(1),
            attempt_ms: None,
            connect_ms: None,
            ttft_ms: None,
            max_event_gap_ms: None,
            retry_count: 0,
            kind: leveler_storage::ModelCallKind::Round,
            created_at: now(),
            reasoning_effort: None,
            reasoning_tokens: None,
        })
        .await
        .unwrap();
    }
    /// The child's short task title is spawn-time identity, persisted with the
    /// spawn record and projected read-only. A child recorded before titles
    /// existed projects with none, and the client falls back to its purpose.
    #[tokio::test]
    async fn a_childs_task_title_projects_and_old_rows_have_none() {
        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "children", "mock/m", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();
        let mut titled = started("c1", "Euclid", true, &[]);
        if let EngineEvent::SubAgentStarted {
            spec: Some(spec), ..
        } = &mut titled
        {
            spec.title = Some("调查 Windows CI 两个 flaky tests".into());
        }
        persist(&db, &sid, titled).await;
        persist(&db, &sid, started("c2", "Newton", true, &[])).await;
        let children = project_children(&db, &sid, true).await.unwrap();
        let euclid = children.iter().find(|c| c.id == "c1").unwrap();
        assert_eq!(
            euclid.title.as_deref(),
            Some("调查 Windows CI 两个 flaky tests")
        );
        assert_eq!(euclid.purpose, "task of Euclid", "the full task is kept");
        assert!(
            children
                .iter()
                .find(|c| c.id == "c2")
                .unwrap()
                .title
                .is_none()
        );
    }

    /// Settled, interrupted-then-resumed and still-open children project from
    /// the log alone, with their typed terminal and their own usage.
    #[tokio::test]
    async fn children_project_from_the_durable_record() {
        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "children", "mock/m", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();

        persist(&db, &sid, started("c1", "Euclid", true, &[])).await;
        persist(
            &db,
            &sid,
            EngineEvent::SubAgentFinished {
                id: "c1".into(),
                nickname: "Euclid".into(),
                ok: false,
                summary: "stopped at its cap".into(),
                contribution: None,
                outcome: Some(leveler_coding_workflow::ChildStatus::IncompletePartial),
                stop: Some(leveler_lifecycle::ChildStop::Budget),
                limit: Some(leveler_lifecycle::ChildLimit::Duration),
            },
        )
        .await;
        persist(&db, &sid, started("c2", "Newton", true, &["src/a.rs"])).await;
        persist(
            &db,
            &sid,
            EngineEvent::SubAgentInterrupted { id: "c2".into() },
        )
        .await;
        persist(
            &db,
            &sid,
            EngineEvent::SubAgentResumed {
                id: "c2".into(),
                attempt: 1,
            },
        )
        .await;
        persist(&db, &sid, started("c3", "Curie", false, &[])).await;
        usage(&db, &sid, "c1", 100, Some(5)).await;
        usage(&db, &sid, "c1", 50, None).await;

        let live = project_children(&db, &sid, true).await.unwrap();
        assert_eq!(
            live.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            ["c1", "c2", "c3"]
        );
        let c1 = &live[0];
        assert_eq!(c1.state, UiChildState::Settled);
        assert_eq!(c1.outcome, Some(ChildOutcome::IncompletePartial));
        assert_eq!(c1.stop, Some(ChildStop::Budget));
        assert_eq!(
            c1.limit,
            Some(ChildLimit::Duration),
            "the bound is projected from the durable terminal, not dropped"
        );
        assert_eq!(c1.summary.as_deref(), Some("stopped at its cap"));
        assert_eq!((c1.input_tokens, c1.output_tokens), (150, 20));
        assert_eq!(
            c1.cost_usd_micros,
            Some(5),
            "unpriced rows add nothing, priced ones do"
        );
        assert!(c1.background && c1.read_only);
        let c2 = &live[1];
        assert_eq!(c2.state, UiChildState::Running, "resumed and live");
        assert_eq!(c2.resumes, 1);
        assert_eq!(c2.scope, vec!["src/a.rs".to_string()]);
        assert_eq!(
            c2.cost_usd_micros, None,
            "no priced call: unknown, not zero"
        );
        assert_eq!(live[2].purpose, "task of Curie");

        let dead = project_children(&db, &sid, false).await.unwrap();
        assert_eq!(dead[0].state, UiChildState::Settled);
        assert_eq!(
            dead[1].state,
            UiChildState::Interrupted,
            "no live turn: an open child cannot be running"
        );
        assert_eq!(dead[2].state, UiChildState::Interrupted);
    }

    #[tokio::test]
    async fn a_child_followup_projects_activity_without_re_settling_the_delegation() {
        let db = Database::connect_in_memory().await.unwrap();
        let rec = SessionRecord::new("/repo", "children", "mock/m", now());
        let sid = SessionId::new(rec.id.clone());
        SessionRepository::new(&db).create(&rec).await.unwrap();
        persist(&db, &sid, started("c1", "Euclid", false, &[])).await;
        persist(
            &db,
            &sid,
            EngineEvent::SubAgentFinished {
                id: "c1".into(),
                nickname: "Euclid".into(),
                ok: true,
                summary: "done".into(),
                contribution: None,
                outcome: None,
                stop: Some(leveler_lifecycle::ChildStop::Completed),
                limit: None,
            },
        )
        .await;
        persist(
            &db,
            &sid,
            EngineEvent::SubAgentFollowupStarted { id: "c1".into() },
        )
        .await;
        let live: HashSet<String> = ["c1".to_string()].into_iter().collect();
        let running = project_children_with_live(&db, &sid, false, &live)
            .await
            .unwrap();
        assert_eq!(running[0].state, UiChildState::Running);
        let stale = project_children(&db, &sid, false).await.unwrap();
        assert_eq!(stale[0].state, UiChildState::Interrupted);
        persist(
            &db,
            &sid,
            EngineEvent::SubAgentFollowupFinished {
                id: "c1".into(),
                ok: false,
                summary: "follow-up failed".into(),
                stop: Some(leveler_lifecycle::ChildStop::Failed),
            },
        )
        .await;
        let settled = project_children(&db, &sid, false).await.unwrap();
        assert_eq!(settled[0].state, UiChildState::Settled);
        assert_eq!(settled[0].ok, false);
        assert_eq!(settled[0].summary.as_deref(), Some("follow-up failed"));
        // The original delegation terminal is still the only one in the log.
        let finished = db
            .load_by_types(&sid, &["sub_agent_finished"])
            .await
            .unwrap();
        assert_eq!(finished.len(), 1);
    }

    #[tokio::test]
    async fn child_history_hides_system_messages_and_redacts_sensitive_tool_arguments() {
        let sid = SessionId::new("history-owner");
        leveler_core::register_session_secrets(
            sid.as_str(),
            &[leveler_core::DetectedSecret {
                value: "registeredsecretvalue123".into(),
                key: "captured".into(),
            }],
        );
        let messages = vec![
            Message::text(Role::System, "internal system prompt"),
            Message::from_parts(
                Role::Assistant,
                vec![ContentPart::ToolCall {
                    call: leveler_model::ToolCall {
                        id: leveler_core::ToolCallId::new("c1"),
                        name: "write".into(),
                        arguments: serde_json::json!({
                            "api_key": "supersecretvalue99",
                            "content": "token=registeredsecretvalue123"
                        }),
                    },
                }],
                None,
            ),
            Message::from_parts(
                Role::Tool,
                vec![ContentPart::ToolResult {
                    result: leveler_model::ToolResultContent {
                        call_id: leveler_core::ToolCallId::new("c1"),
                        content: "api_key=supersecretvalue99 value=registeredsecretvalue123".into(),
                        is_error: false,
                    },
                }],
                None,
            ),
        ];
        let entries = history_entries(&sid, &messages);
        assert!(
            entries.iter().all(|entry| entry.role != "system"),
            "system context must never leak into child history: {entries:?}"
        );
        for entry in &entries {
            assert!(!entry.text.contains("internal system prompt"), "{entry:?}");
            assert!(!entry.text.contains("supersecretvalue99"), "{entry:?}");
            assert!(
                !entry.text.contains("registeredsecretvalue123"),
                "{entry:?}"
            );
        }
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].ordinal, 0);
        assert_eq!(entries[1].ordinal, 1);
    }

    #[tokio::test]
    async fn child_history_is_scoped_to_the_owning_session_and_legacy_children_are_read_only() {
        let db = Database::connect_in_memory().await.unwrap();
        let owner = SessionRecord::new("/repo", "owner", "mock/m", now());
        let other = SessionRecord::new("/repo", "other", "mock/m", now());
        let owner_id = SessionId::new(owner.id.clone());
        let other_id = SessionId::new(other.id.clone());
        SessionRepository::new(&db).create(&owner).await.unwrap();
        SessionRepository::new(&db).create(&other).await.unwrap();
        persist(&db, &owner_id, started("c1", "Euclid", false, &[])).await;
        persist(
            &db,
            &owner_id,
            EngineEvent::SubAgentFinished {
                id: "c1".into(),
                nickname: "Euclid".into(),
                ok: true,
                summary: "done".into(),
                contribution: None,
                outcome: None,
                stop: Some(leveler_lifecycle::ChildStop::Completed),
                limit: None,
            },
        )
        .await;
        persist(
            &db,
            &owner_id,
            EngineEvent::SubAgentTranscriptAppended {
                id: "c1".into(),
                messages: vec![
                    Message::user_input("look here"),
                    Message::text(Role::Assistant, "found it"),
                ],
            },
        )
        .await;
        assert!(
            load_child_session(&db, &other_id, "c1")
                .await
                .unwrap()
                .is_none(),
            "another session cannot read a child it does not own"
        );
        let record = load_child_session(&db, &owner_id, "c1")
            .await
            .unwrap()
            .unwrap();
        assert!(!record.read_only);
        assert!(!record.original_open);
        assert_eq!(record.prior.len(), 2);
        let entries = history_entries(&owner_id, &record.prior);
        assert_eq!(entries[0].role, "user");
        assert_eq!(entries[0].text, "look here");
        assert_eq!(entries[1].role, "assistant");

        // A legacy child with no spec/history is explicitly read-only.
        persist(
            &db,
            &owner_id,
            EngineEvent::SubAgentStarted {
                id: "legacy".into(),
                nickname: "Old".into(),
                role: "explorer".into(),
                task: "legacy task".into(),
                profile_id: None,
                profile_role: None,
                read_only: true,
                spec: None,
            },
        )
        .await;
        let legacy = load_child_session(&db, &owner_id, "legacy")
            .await
            .unwrap()
            .unwrap();
        assert!(legacy.read_only);
    }
}
