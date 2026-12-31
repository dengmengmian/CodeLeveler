//! Trusted-local Bot commands served by the persistent runtime host.
//!
//! The host owns Bot configuration, SOUL, lifecycle, session association and
//! projection. It calls the existing Runtime session creation, cancellation
//! and recovery paths; it never implements a second agent loop or approval
//! decision.

use leveler_model::ModelRuntime;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use leveler_client_protocol::bot::{
    BotConfig, BotCreate, BotDefaultWorkspaceChange, BotId, BotInteractionKind,
    BotInteractionState, BotInteractionView, BotLifecycle, BotMemoryResult, BotRequest,
    BotResponse, BotRuntimeState, BotSessionPlacement, BotSessionView, BotUpdate, BotView,
    BotWorkspaceKind,
};
use leveler_client_protocol::{CommandId, PermissionProfile as WireMode, RuntimeEvent, SessionId};
use leveler_local_transport::{CollaborationMode, CreateSessionRequest, CreateWorkspaceSelection};
use leveler_model::{ModelRef, ThinkingLevel};
use leveler_storage::{SessionAutomaticBehavior, SessionIdentity, SessionRepository};
use sha2::{Digest, Sha256};

use crate::bot::BotError;
use crate::bot::policy::BotRuntimeContext;
use crate::bot::store::{BotCommandClaim, BotRecord, BotStore};

use super::InProcessRuntimeClient;

const BOT_IDENTITY_KIND: &str = "bot";

impl InProcessRuntimeClient {
    pub(crate) async fn bot_tool_turn(&self, session: &SessionId) -> Result<String, BotError> {
        let db = self
            .app
            .open_database()
            .await
            .map_err(|e| BotError::internal(e.to_string()))?;
        let turns = leveler_storage::TurnRepository::new(&db)
            .list_running(Some(session))
            .await
            .map_err(|e| BotError::internal(e.to_string()))?;
        match turns.as_slice() {
            [turn] => Ok(turn.id.clone()),
            _ => Err(BotError::blocked("missing or ambiguous active Bot turn")),
        }
    }

    pub(crate) async fn inspect_group(
        &self,
        session: &SessionId,
        scope: &crate::bot::tools::GroupInspectTool,
        member: Option<&str>,
        history: bool,
    ) -> Result<serde_json::Value, BotError> {
        let sender = self
            .app
            .session_bot_record(session)
            .await
            .map_err(|_| BotError::blocked("group session unavailable"))?
            .filter(|s| s.id == scope.bot_id && s.lifecycle == BotLifecycle::Active)
            .ok_or_else(|| BotError::blocked("group identity unavailable"))?;
        let store = self.bot_store()?;
        let (group_id, conversation_id, _) = store
            .conversation_for_session(session)?
            .ok_or_else(|| BotError::blocked("group session changed"))?;
        if group_id != scope.group_id {
            return Err(BotError::blocked("group session changed"));
        }
        let group = self
            .app
            .local_group_conversation(&group_id, &conversation_id)?;
        if group.version != scope.version || group.sessions.get(&sender.id) != Some(session) {
            return Err(BotError::blocked("group session changed"));
        }
        let (mut value, _) = store.group_roster(&group, &sender, &scope.registered)?;
        if let Some(id) = member {
            let members = value["members"].as_array_mut().expect("roster array");
            members.retain(|m| m["id"] == id);
            if members.is_empty() {
                return Err(BotError::not_found("member unavailable"));
            }
            value["eligible_targets"]
                .as_array_mut()
                .expect("target array")
                .retain(|m| m == id);
        }
        if history {
            let mut rows = Vec::new();
            let mut remaining = 12_000;
            for msg in self
                .app
                .group_messages(&group)
                .await?
                .into_iter()
                .rev()
                .filter(|m| member.is_none_or(|id| id == m.member.as_str()))
                .take(16)
            {
                let row = serde_json::json!(msg);
                let size = row.to_string().len();
                if size > remaining {
                    break;
                }
                remaining -= size;
                rows.push(row);
            }
            rows.reverse();
            value["history"] = rows.into();
        }
        Ok(value)
    }

    pub(super) fn notify_bot_projection(&self) {
        // The driver and the initiating command may observe the same commit.
        // Coalesce on this host, without suppressing events on other hosts.
        let mut previous = self
            .bot_projection_version
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match self
            .bot_store()
            .and_then(|store| store.projection_version())
        {
            Ok(version) if *previous == Some(version) => return,
            Ok(version) => *previous = Some(version),
            Err(error) => tracing::warn!(%error, "Bot projection change check failed"),
        }
        drop(previous);
        let session_id = SessionId::new(leveler_client_protocol::bot::WORKSPACE_CHANNEL);
        let _ = self
            .events_for(&session_id)
            .send(RuntimeEvent::BotProjectionChanged { session_id });
    }

    pub(super) async fn handle_manage_bots(
        &self,
        requester_session_id: SessionId,
        query_id: CommandId,
        request: BotRequest,
    ) -> Result<(), leveler_client_protocol::ClientError> {
        // Query replies share this stream with invalidations. Never let a
        // snapshot read trigger a new snapshot on every connected client.
        let read = matches!(
            &request,
            BotRequest::List
                | BotRequest::GroupList
                | BotRequest::GroupGet { .. }
                | BotRequest::GroupConversationGet { .. }
                | BotRequest::Get { .. }
                | BotRequest::TaskSearch { .. }
                | BotRequest::TaskList { .. }
                | BotRequest::TaskGet { .. }
                | BotRequest::WorkerList { .. }
                | BotRequest::WorkerGet { .. }
                | BotRequest::WorkerWait { .. }
                | BotRequest::WorkerResult { .. }
                | BotRequest::AutomationList { .. }
                | BotRequest::AutomationGet { .. }
                | BotRequest::AutomationRuns { .. }
                | BotRequest::AutomationRunGet { .. }
                | BotRequest::AutomationEvents { .. }
        );
        let response = match self.handle_bot_request_as("user:local", request).await {
            Ok(response) => {
                if !read {
                    self.notify_bot_projection();
                }
                response
            }
            Err(error) => error.into_response(),
        };
        let _ = self
            .events_for(&requester_session_id)
            .send(RuntimeEvent::BotManaged {
                requester_session_id,
                query_id,
                response: Box::new(response),
            });
        Ok(())
    }

    async fn handle_bot_request_as(
        &self,
        actor: &str,
        request: BotRequest,
    ) -> Result<BotResponse, BotError> {
        if matches!(
            &request,
            BotRequest::AutomationCreate { .. }
                | BotRequest::AutomationUpdate { .. }
                | BotRequest::AutomationList { .. }
                | BotRequest::AutomationGet { .. }
                | BotRequest::AutomationSetEnabled { .. }
                | BotRequest::AutomationGrant { .. }
                | BotRequest::AutomationDelete { .. }
                | BotRequest::AutomationTrigger { .. }
                | BotRequest::AutomationRuns { .. }
                | BotRequest::AutomationRunGet { .. }
                | BotRequest::AutomationCancelRun { .. }
                | BotRequest::AutomationEvents { .. }
        ) {
            return self.handle_bot_automation_request(actor, request).await;
        }
        if matches!(
            &request,
            BotRequest::TaskCreate { .. }
                | BotRequest::TaskList { .. }
                | BotRequest::TaskGet { .. }
                | BotRequest::TaskUpdate { .. }
                | BotRequest::TaskStart { .. }
                | BotRequest::TaskSetState { .. }
                | BotRequest::TaskComplete { .. }
                | BotRequest::TaskCancel { .. }
                | BotRequest::TaskReopen { .. }
                | BotRequest::WorkerCreate { .. }
                | BotRequest::WorkerList { .. }
                | BotRequest::WorkerGet { .. }
                | BotRequest::WorkerResult { .. }
                | BotRequest::WorkerContinue { .. }
                | BotRequest::WorkerCancel { .. }
                | BotRequest::WorkerWait { .. }
                | BotRequest::WorkerTakeover { .. }
                | BotRequest::WorkerDismiss { .. }
                | BotRequest::WorkerCleanup { .. }
                | BotRequest::TaskBudgetUpdate { .. }
                | BotRequest::WorkerDeliver { .. }
        ) {
            return self.handle_bot_work_request(actor, request).await;
        }
        match request {
            BotRequest::GroupList => {
                let groups = self.bot_store()?.groups(None)?;
                Ok(BotResponse::Groups { groups })
            }
            BotRequest::GroupCreate {
                request_id,
                name,
                members,
            } => {
                let id = self
                    .bot_store()?
                    .create_group(&request_id, &name, &members)?;
                Ok(BotResponse::Group {
                    group: self.app.local_group(&id)?,
                })
            }
            BotRequest::GroupUpdate {
                group_id,
                budget,
                clear_budget,
                expected_version,
                name,
                members,
                roles,
                mode,
                leader,
            } => {
                if clear_budget && budget.is_some() {
                    return Err(BotError::invalid(
                        "GroupUpdate cannot both set and clear the group budget",
                    ));
                }
                let mut group = self.app.local_group(&group_id)?;
                group.version = expected_version;
                if clear_budget {
                    group.budget = None;
                } else if let Some(budget) = budget {
                    group.budget =
                        Some(super::bot_automation_host::validate_group_budget(&budget)?);
                }
                group.name = name;
                group.members = members;
                group.roles = roles;
                group.mode = mode;
                group.leader = leader;
                self.bot_store()?.update_group(&mut group)?;
                Ok(BotResponse::Group {
                    group: self.app.local_group(&group_id)?,
                })
            }
            BotRequest::GroupDissolve {
                group_id,
                expected_version,
            } => {
                let mut group = self.app.local_group(&group_id)?;
                group.version = expected_version;
                group.dissolved = true;
                self.bot_store()?.update_group(&mut group)?;
                Ok(BotResponse::Group { group })
            }
            BotRequest::GroupConversationGet {
                group_id,
                conversation_id,
            } => {
                if actor != "user:local" {
                    return Err(BotError::invalid(
                        "conversation lookup requires the local user",
                    ));
                }
                let mut group = self
                    .app
                    .local_group_conversation(&group_id, &conversation_id)?;
                let (workspace, kind) = self.app.host_execution_context();
                if !group.conversations.first().is_some_and(|c| {
                    c.id == conversation_id
                        && c.source_id == self.app.host_source_id()
                        && c.workspace == workspace
                        && c.workspace_kind == kind
                }) {
                    return Err(BotError::blocked(
                        "conversation is unavailable on this Host",
                    ));
                }
                self.app.project_group(&mut group).await?;
                Ok(BotResponse::Group { group })
            }
            BotRequest::GroupGet { group_id } => {
                let mut group = self.app.local_group(&group_id)?;
                self.app.project_group(&mut group).await?;
                Ok(BotResponse::Group { group })
            }
            BotRequest::GroupOpen {
                group_id,
                member,
                conversation_id,
                placement,
                new_conversation,
            } => {
                let mut group = self.app.local_group(&group_id)?;
                let store = self.bot_store()?;
                if !group.members.contains(&member) {
                    return Err(BotError::not_found("not a group member"));
                }
                let record = store
                    .get(&member)?
                    .ok_or_else(|| BotError::not_found("member unavailable"))?;
                if record.lifecycle != BotLifecycle::Active {
                    return Err(BotError::blocked(
                        "resume this Bot before opening a group conversation",
                    ));
                }
                store.read_soul(&record)?;
                let source_id = self.app.host_source_id();
                let selected = if let Some(conversation_id) = conversation_id {
                    if new_conversation {
                        return Err(BotError::invalid(
                            "cannot combine an existing conversation id with new_conversation",
                        ));
                    }
                    let conversation = store
                        .group_conversation(&conversation_id)?
                        .filter(|item| item.group_id == group.id)
                        .ok_or_else(|| BotError::not_found("group conversation unavailable"))?;
                    if let Some(placement) = placement.as_ref() {
                        let target = self.resolve_placement_target_no_host(&record, placement)?;
                        if target.workspace != conversation.workspace
                            || target.kind != conversation.workspace_kind
                        {
                            return Err(BotError::invalid(
                                "the requested placement does not match this conversation's execution context",
                            ));
                        }
                        self.require_host_target(
                            &format!("Group {}", group.id),
                            &target.workspace,
                            target.kind,
                        )?;
                    }
                    self.require_host_target(
                        &group.id,
                        &conversation.workspace,
                        conversation.workspace_kind,
                    )?;
                    conversation
                } else {
                    let placement = placement.unwrap_or(BotSessionPlacement::Default);
                    if matches!(placement, BotSessionPlacement::SessionWorkspace { .. }) {
                        return Err(BotError::invalid(
                            "group conversations support an explicit project or projectless context, not a managed session directory",
                        ));
                    }
                    let target = self.resolve_placement_target_no_host(&record, &placement)?;
                    self.require_host_target(
                        &format!("Group {}", group.id),
                        &target.workspace,
                        target.kind,
                    )?;
                    if new_conversation {
                        store.create_group_conversation(
                            &group.id,
                            target.workspace.as_deref(),
                            target.kind,
                            &source_id,
                        )?
                    } else if let Some(existing) = store.latest_group_conversation(
                        &group.id,
                        target.workspace.as_deref(),
                        target.kind,
                    )? {
                        existing
                    } else {
                        store.create_group_conversation(
                            &group.id,
                            target.workspace.as_deref(),
                            target.kind,
                            &source_id,
                        )?
                    }
                };
                super::bot_work_host::hit_worker_crash_barrier(
                    "LEVELER_TEST_AFTER_GROUP_CONVERSATION_BARRIER",
                    b"after_group_conversation\n",
                );
                let creation =
                    store.conversation_member_creation_or_reserve(&selected.id, &member)?;
                let ready = match selected.member_sessions.get(&member) {
                    Some(sid) => self.session_belongs_to_bot(sid, &member, &store).await?,
                    None => false,
                };
                if !ready {
                    let placement = match (selected.workspace.as_deref(), selected.workspace_kind) {
                        (Some(path), _) => BotSessionPlacement::Project {
                            path: path.to_owned(),
                        },
                        (None, BotWorkspaceKind::Projectless) => BotSessionPlacement::Projectless,
                        _ => {
                            return Err(BotError::blocked(
                                "group conversation execution context cannot be served by this runtime",
                            ));
                        }
                    };
                    self.create_bot_session_for_placement(
                        &record,
                        Some(&creation),
                        placement,
                        Some((&selected.id, &creation)),
                        BotSessionRole::GroupMember,
                    )
                    .await?;
                }
                group = self.app.local_group_conversation(&group_id, &selected.id)?;
                self.app.project_group(&mut group).await?;
                Ok(BotResponse::Group { group })
            }
            BotRequest::TaskSearch { query } => {
                if actor != "user:local" {
                    return Err(BotError::invalid("task search requires the local user"));
                }
                Ok(BotResponse::TaskSearch {
                    tasks: self.bot_store()?.search_tasks(&query)?,
                })
            }
            BotRequest::List => {
                let store = self.bot_store()?;
                let records = store.list()?;
                let mut bots = Vec::with_capacity(records.len());
                if !records.is_empty() {
                    let (mut history, errors) =
                        crate::global_task_index::query_bot_history(self.app.layout.home(), None)
                            .await;
                    if !errors.is_empty() {
                        tracing::warn!(stores = errors.len(), "incomplete Bot history directory");
                    }
                    for record in &records {
                        let refs = history.remove(record.id.as_str()).unwrap_or_default();
                        bots.push(self.bot_view_with_history(&store, record, refs).await?);
                    }
                }
                if actor == "user:local" {
                    let workspace = self.app.bot_workspace_key();
                    let rules = store.project_attention(
                        &mut bots,
                        &self.app.host_source_id(),
                        workspace.as_deref(),
                    )?;
                    self.project_grants(&records, &mut bots, rules).await?;
                    for items in bots.iter_mut().filter_map(|b| b.attention.as_mut()) {
                        items.sort_by(|a, b| {
                            b.created_at
                                .cmp(&a.created_at)
                                .then_with(|| a.key.cmp(&b.key))
                        });
                    }
                }
                Ok(BotResponse::List { bots })
            }
            BotRequest::Get { bot_ref } => {
                let store = self.bot_store()?;
                let record = resolve_bot(&store, &bot_ref)?;
                Ok(BotResponse::Bot {
                    bot: Box::new(self.bot_view(&store, &record).await?),
                })
            }
            BotRequest::Create { request_id, create } => {
                let store = self.bot_store()?;
                let record = self.create_bot(&store, create, request_id.as_ref()).await?;
                Ok(BotResponse::Bot {
                    bot: Box::new(self.bot_view(&store, &record).await?),
                })
            }
            BotRequest::Update {
                bot_ref,
                expected_version,
                update,
            } => {
                let store = self.bot_store()?;
                let record = resolve_bot(&store, &bot_ref)?;
                let update = self.validate_update(&record, update).await?;
                let record = store.update(&record.id, expected_version, &update, "user:local")?;
                super::bot_work_host::hit_worker_crash_barrier(
                    "LEVELER_TEST_AFTER_BOT_CONFIG_UPDATE_BARRIER",
                    b"after_bot_config_update\n",
                );
                Ok(BotResponse::Bot {
                    bot: Box::new(self.bot_view(&store, &record).await?),
                })
            }
            BotRequest::SetSoul {
                bot_ref,
                expected_version,
                expected_soul_sha256,
                soul,
            } => {
                let store = self.bot_store()?;
                let record = resolve_bot(&store, &bot_ref)?;
                let record = store.set_soul(
                    &record.id,
                    expected_version,
                    expected_soul_sha256.as_deref(),
                    &soul,
                    "user:local",
                )?;
                Ok(BotResponse::Bot {
                    bot: Box::new(self.bot_view(&store, &record).await?),
                })
            }
            BotRequest::Pause {
                bot_ref,
                cancel_active,
            } => {
                let store = self.bot_store()?;
                let record = resolve_bot(&store, &bot_ref)?;
                let record = store.set_lifecycle_with_cancel(
                    &record.id,
                    BotLifecycle::Paused,
                    "user:local",
                    cancel_active,
                )?;
                super::bot_work_host::hit_worker_crash_barrier(
                    "LEVELER_TEST_AFTER_BOT_PAUSE_BARRIER",
                    b"after_bot_pause\n",
                );
                if cancel_active {
                    self.cancel_bot_workers_for_pause(&record)
                        .await
                        .map_err(|error| BotError::internal(error.to_string()))?;
                    self.cancel_bot_automation_runs_for_pause(&store, &record)
                        .await?;
                    self.cancel_bot_turns(&record.id).await?;
                }
                self.app.bot_work_notify().notify_one();
                Ok(BotResponse::Bot {
                    bot: Box::new(self.bot_view(&store, &record).await?),
                })
            }
            BotRequest::Resume { bot_ref } => {
                let store = self.bot_store()?;
                let record = resolve_bot(&store, &bot_ref)?;
                // Resuming restores execution admission only. It must not
                // require the (optional, mutable) default project to exist:
                // existing sessions/tasks keep their own fixed contexts.
                let record = store.set_lifecycle(&record.id, BotLifecycle::Active, "user:local")?;
                self.app.bot_work_notify().notify_one();
                Ok(BotResponse::Bot {
                    bot: Box::new(self.bot_view(&store, &record).await?),
                })
            }
            BotRequest::Archive { bot_ref } => {
                let store = self.bot_store()?;
                let record = resolve_bot(&store, &bot_ref)?;
                self.require_no_live_sessions(&store, &record, "archive")
                    .await?;
                let record =
                    store.set_lifecycle(&record.id, BotLifecycle::Archived, "user:local")?;
                super::bot_work_host::hit_worker_crash_barrier(
                    "LEVELER_TEST_AFTER_BOT_ARCHIVE_BARRIER",
                    b"after_bot_archive\n",
                );
                Ok(BotResponse::Bot {
                    bot: Box::new(self.bot_view(&store, &record).await?),
                })
            }
            BotRequest::Delete { bot_ref } => {
                let store = self.bot_store()?;
                let record = resolve_bot(&store, &bot_ref)?;
                self.require_no_live_sessions(&store, &record, "delete")
                    .await?;
                let identity = SessionIdentity {
                    kind: BOT_IDENTITY_KIND.to_owned(),
                    id: record.id.to_string(),
                };
                let (paths, errors) =
                    crate::global_task_index::discover_session_stores(self.app.layout.home());
                if !errors.is_empty() {
                    return Err(BotError::blocked(format!(
                        "cannot delete Bot {}: {} Runtime store(s) could not be inventoried",
                        record.name,
                        errors.len()
                    )));
                }
                let local_db_path = self.app.layout.database_path();
                // Clear this Host's own store first: custom state directories
                // are not necessarily part of the home-level store discovery.
                let local_db = self
                    .app
                    .open_database()
                    .await
                    .map_err(|error| BotError::internal(error.to_string()))?;
                store.begin_delete(&record.id, "user:local")?;
                SessionRepository::new(&local_db)
                    .clear_identities_for(&identity)
                    .await
                    .map_err(|error| BotError::internal(error.to_string()))?;
                super::bot_work_host::hit_worker_crash_barrier(
                    "LEVELER_TEST_AFTER_BOT_LOCAL_IDENTITY_CLEAR_BARRIER",
                    b"after_bot_local_identity_clear\n",
                );
                for path in paths {
                    if path == local_db_path {
                        continue;
                    }
                    let db = leveler_storage::Database::connect(&path)
                        .await
                        .map_err(|error| BotError::internal(error.to_string()))?;
                    SessionRepository::new(&db)
                        .clear_identities_for(&identity)
                        .await
                        .map_err(|error| BotError::internal(error.to_string()))?;
                }
                {
                    let mut sessions = self.bot_sessions.lock().unwrap();
                    sessions.retain(|_, bot_id| bot_id != &record.id);
                }
                store.delete_row(&record.id, "user:local")?;
                if let Err(error) = store.remove_home_files(&record.id) {
                    tracing::warn!(%error, bot = %record.id, "Bot record deleted, but its home cleanup needs attention");
                }
                Ok(BotResponse::Deleted { bot_id: record.id })
            }
            BotRequest::OpenChat {
                bot_ref,
                session_id,
                new_session,
                placement,
                request_id,
            } => {
                let store = self.bot_store()?;
                let record = resolve_bot(&store, &bot_ref)?;
                // Verify the identity authority before any session side effect:
                // a tampered SOUL must never leave a created session behind.
                store.read_soul(&record)?;
                if let Some(session_id) = session_id.as_ref() {
                    if !self
                        .session_belongs_to_bot(session_id, &record.id, &store)
                        .await?
                    {
                        return Err(BotError::not_found(format!(
                            "session {session_id} is not a conversation of Bot {} in this runtime store",
                            record.name
                        )));
                    }
                    if !matches!(placement, BotSessionPlacement::Default) {
                        let target = self.resolve_placement_target_no_host(&record, &placement)?;
                        let session_context = self.session_context_of(session_id).await?;
                        if session_context.0 != target.workspace || session_context.1 != target.kind
                        {
                            return Err(BotError::invalid(
                                "an existing session keeps its durable execution context; open a new session for a different placement",
                            ));
                        }
                    }
                }
                // Resolve a creation placement before any side effect. An
                // existing session ignores placement and is routed by its own
                // durable context stored in the owning Host database.
                let target = if session_id.is_none() {
                    Some(self.resolve_placement_target_no_host(&record, &placement)?)
                } else {
                    None
                };
                if let Some(target) = &target {
                    self.require_host_target("the Bot", &target.workspace, target.kind)?;
                }
                let actor = "user:local";
                let fingerprint = if request_id.is_some() {
                    Some(command_fingerprint(&serde_json::json!({
                        "action": "open_chat",
                        "bot_id": record.id,
                        "session_id": session_id.as_ref().map(ToString::to_string),
                        "new_session": new_session,
                        "placement": placement,
                    }))?)
                } else {
                    None
                };
                if let (Some(request_id), Some(fingerprint)) =
                    (request_id.as_ref(), fingerprint.as_deref())
                {
                    match store.begin_command(
                        request_id.as_str(),
                        actor,
                        "open_chat",
                        fingerprint,
                    )? {
                        BotCommandClaim::Completed(result) => {
                            let stored = result
                                .get("session_id")
                                .and_then(serde_json::Value::as_str)
                                .ok_or_else(|| {
                                    BotError::internal(
                                        "corrupt open_chat receipt: missing session_id",
                                    )
                                })?;
                            let session_id = SessionId::new(stored.to_owned());
                            if !self
                                .session_belongs_to_bot(&session_id, &record.id, &store)
                                .await?
                            {
                                return Err(BotError::not_found(format!(
                                    "session {session_id} from the recorded open no longer belongs to Bot {}",
                                    record.name
                                )));
                            }
                            self.mark_bot_session(&session_id, &record.id);
                            return Ok(BotResponse::Chat {
                                bot_id: record.id.clone(),
                                session_id,
                                created: false,
                                bot: Box::new(self.bot_view(&store, &record).await?),
                            });
                        }
                        BotCommandClaim::Pending | BotCommandClaim::Fresh => {}
                    }
                }
                let outcome: Result<(SessionId, bool), BotError> = async {
                    if let Some(session_id) = session_id {
                        Ok((session_id, false))
                    } else if !new_session {
                        match self
                            .default_bot_session(&record.id, target.as_ref())
                            .await?
                        {
                            Some(session_id) => Ok((session_id, false)),
                            None => {
                                self.create_bound_bot_session_with_target(
                                    &record,
                                    request_id.as_ref(),
                                    target.as_ref().expect("resolved for new session"),
                                    None,
                                    BotSessionRole::Main,
                                )
                                .await
                            }
                        }
                    } else {
                        self.create_bound_bot_session_with_target(
                            &record,
                            request_id.as_ref(),
                            target.as_ref().expect("resolved for new session"),
                            None,
                            BotSessionRole::Main,
                        )
                        .await
                    }
                }
                .await;
                let (session_id, created) = match outcome {
                    Ok(outcome) => outcome,
                    Err(error) => {
                        // The runtime rejected/failed the open before attaching
                        // this command's outcome; release the pending claim so
                        // the caller can retry safely after resolving the cause.
                        if let (Some(request_id), Some(fingerprint)) =
                            (request_id.as_ref(), fingerprint.as_deref())
                        {
                            let _ = store.abort_pending_command(
                                request_id.as_str(),
                                actor,
                                "open_chat",
                                fingerprint,
                            );
                        }
                        return Err(error);
                    }
                };
                self.mark_bot_session(&session_id, &record.id);
                self.app.bot_work_notify().notify_one();
                if let (Some(request_id), Some(fingerprint)) =
                    (request_id.as_ref(), fingerprint.as_deref())
                {
                    store.complete_command(
                        request_id.as_str(),
                        Some(&record.id),
                        actor,
                        "open_chat",
                        fingerprint,
                        &serde_json::json!({"session_id": session_id, "created": created}),
                    )?;
                }
                Ok(BotResponse::Chat {
                    bot_id: record.id.clone(),
                    session_id,
                    created,
                    bot: Box::new(self.bot_view(&store, &record).await?),
                })
            }
            BotRequest::Remember { bot_ref, content } => {
                let store = self.bot_store()?;
                let record = resolve_bot(&store, &bot_ref)?;
                if record.lifecycle != BotLifecycle::Active {
                    return Err(BotError::blocked(format!(
                        "Bot {} is {}; resume it before contributing knowledge",
                        record.name,
                        record.lifecycle.as_str()
                    )));
                }
                // Contributions act as the persistent identity, so their
                // authority file must pass its integrity check first. The note
                // uses the ordinary Agent knowledge authority: the shared
                // MindSpace while it is the active backend, otherwise the same
                // legacy global memory the ordinary `/remember` path uses. The
                // Bot principal stays the audit source recorded below.
                store.read_soul(&record)?;
                let principal = BotRuntimeContext::principal_id(&record);
                let result = match self
                    .app
                    .memory()
                    .remember_for_bot(record.id.as_str(), &content)
                    .await
                {
                    Ok(Some(outcome)) => BotMemoryResult {
                        ok: true,
                        message: format!("Saved to Bot memory: {}", outcome.path),
                        path: Some(outcome.path.clone()),
                        node_id: outcome.node_id.clone(),
                        revision_id: outcome.revision_id.clone(),
                    },
                    Ok(None) => BotMemoryResult {
                        ok: false,
                        message: "Nothing to remember: the note was empty.".to_owned(),
                        path: None,
                        node_id: None,
                        revision_id: None,
                    },
                    Err(error) => BotMemoryResult {
                        ok: false,
                        message: format!("Could not save the note: {error}"),
                        path: None,
                        node_id: None,
                        revision_id: None,
                    },
                };
                store.audit(
                    &record.id,
                    &principal,
                    "knowledge_remember",
                    serde_json::json!({
                        "ok": result.ok,
                        "path": result.path,
                        "node_id": result.node_id,
                    }),
                )?;
                Ok(BotResponse::Memory {
                    bot_id: record.id.clone(),
                    result,
                })
            }
            _ => Err(BotError::invalid("unsupported Bot request")),
        }
    }

    pub(super) fn bot_store(&self) -> Result<std::sync::Arc<BotStore>, BotError> {
        self.app.bot_store()
    }

    pub(super) fn mark_bot_session(&self, session_id: &SessionId, bot_id: &BotId) {
        self.bot_sessions
            .lock()
            .unwrap()
            .insert(session_id.clone(), bot_id.clone());
    }

    /// Whether this Host serves the Bot's optional default placement. It is
    /// a navigation hint only: management commands are global and execution
    /// is routed by the explicit session/task/rule context.
    pub(super) fn bot_accessible(&self, record: &BotRecord) -> bool {
        match self.app.layout.primary_workspace() {
            Some(primary) => {
                let Some(default) = record.config.default_workspace.as_deref() else {
                    return false;
                };
                let left = dunce::canonicalize(primary).unwrap_or_else(|_| primary.to_path_buf());
                let right = dunce::canonicalize(default).unwrap_or_else(|_| PathBuf::from(default));
                left == right
            }
            None => record.config.default_workspace.is_none(),
        }
    }

    /// Resolve a placement against the Bot and filesystem without comparing
    /// it to this Host yet. `Default` reads only the optional default project;
    /// it never falls back to the process cwd, HOME or a recent project.
    pub(super) fn resolve_placement_target_no_host(
        &self,
        record: &BotRecord,
        placement: &BotSessionPlacement,
    ) -> Result<BotSessionTarget, BotError> {
        let app_home = self.app.layout.home().root();
        match placement {
            BotSessionPlacement::Default => match record.config.default_workspace.as_deref() {
                Some(path) => {
                    let canonical = canonical_workspace(Path::new(path), app_home)?;
                    let text = canonical.to_string_lossy().into_owned();
                    Ok(BotSessionTarget {
                        workspace: Some(text.clone()),
                        kind: BotWorkspaceKind::Project,
                        selection: CreateWorkspaceSelection::Workspace { path: text },
                    })
                }
                None => Ok(BotSessionTarget {
                    workspace: None,
                    kind: BotWorkspaceKind::Projectless,
                    selection: CreateWorkspaceSelection::None,
                }),
            },
            BotSessionPlacement::Project { path } => {
                let canonical = canonical_workspace(Path::new(path), app_home)?;
                let text = canonical.to_string_lossy().into_owned();
                Ok(BotSessionTarget {
                    workspace: Some(text.clone()),
                    kind: BotWorkspaceKind::Project,
                    selection: CreateWorkspaceSelection::Workspace { path: text },
                })
            }
            BotSessionPlacement::Projectless => Ok(BotSessionTarget {
                workspace: None,
                kind: BotWorkspaceKind::Projectless,
                selection: CreateWorkspaceSelection::None,
            }),
            BotSessionPlacement::SessionWorkspace { base } => {
                let canonical = canonical_workspace(Path::new(base), app_home)?;
                Ok(BotSessionTarget {
                    workspace: None,
                    kind: BotWorkspaceKind::Managed,
                    selection: CreateWorkspaceSelection::Managed {
                        base: canonical.to_string_lossy().into_owned(),
                    },
                })
            }
        }
    }

    /// Fail closed before side effects when the resolved target is not this
    /// Host's execution context. The client routes to the owning Host.
    pub(super) fn require_host_target(
        &self,
        subject: &str,
        workspace: &Option<String>,
        kind: BotWorkspaceKind,
    ) -> Result<(), BotError> {
        match (self.app.layout.primary_workspace(), workspace) {
            (Some(primary), Some(target)) => {
                let primary =
                    dunce::canonicalize(primary).unwrap_or_else(|_| primary.to_path_buf());
                let target = dunce::canonicalize(target).unwrap_or_else(|_| PathBuf::from(target));
                if kind != BotWorkspaceKind::Project || primary != target {
                    return Err(BotError::wrong_workspace(format!(
                        "{subject} targets project {}, but this runtime serves {}; open the project runtime for that target",
                        target.display(),
                        primary.display()
                    )));
                }
            }
            (None, None)
                if matches!(
                    kind,
                    BotWorkspaceKind::Projectless | BotWorkspaceKind::Managed
                ) => {}
            (None, Some(target)) => {
                return Err(BotError::wrong_workspace(format!(
                    "{subject} targets project {target}, but this runtime has no project; connect to that project's runtime"
                )));
            }
            (Some(primary), None) => {
                return Err(BotError::wrong_workspace(format!(
                    "{subject} is projectless and must run on the no-project runtime, but this runtime serves {}",
                    primary.display()
                )));
            }
            _ => {
                return Err(BotError::wrong_workspace(format!(
                    "{subject} targets an unsupported execution context for this runtime"
                )));
            }
        }
        Ok(())
    }

    /// Durable execution context of a session in this Host store.
    pub(super) async fn session_context_of(
        &self,
        session_id: &SessionId,
    ) -> Result<(Option<String>, BotWorkspaceKind), BotError> {
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| BotError::internal(error.to_string()))?;
        if db
            .session_execution_workspace(session_id)
            .await
            .map_err(|error| BotError::internal(error.to_string()))?
            .is_some()
        {
            return Ok((None, BotWorkspaceKind::Managed));
        }
        let session = SessionRepository::new(&db)
            .get(session_id)
            .await
            .map_err(|error| BotError::internal(error.to_string()))?
            .ok_or_else(|| BotError::not_found(format!("session {session_id} not found")))?;
        Ok(match session.repository {
            Some(repository) => (
                Some(
                    dunce::canonicalize(&repository)
                        .unwrap_or_else(|_| PathBuf::from(repository))
                        .to_string_lossy()
                        .into_owned(),
                ),
                BotWorkspaceKind::Project,
            ),
            None => (None, BotWorkspaceKind::Projectless),
        })
    }

    async fn session_belongs_to_bot(
        &self,
        session_id: &SessionId,
        bot_id: &BotId,
        _store: &BotStore,
    ) -> Result<bool, BotError> {
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| BotError::internal(error.to_string()))?;
        let Some(identity) = SessionRepository::new(&db)
            .identity(session_id)
            .await
            .map_err(|error| BotError::internal(error.to_string()))?
        else {
            return Ok(false);
        };
        Ok(identity.kind == BOT_IDENTITY_KIND && identity.id == bot_id.as_str())
    }

    pub(super) async fn default_bot_session(
        &self,
        bot_id: &BotId,
        target: Option<&BotSessionTarget>,
    ) -> Result<Option<SessionId>, BotError> {
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| BotError::internal(error.to_string()))?;
        let identity = SessionIdentity {
            kind: BOT_IDENTITY_KIND.to_owned(),
            id: bot_id.to_string(),
        };
        let sessions = SessionRepository::new(&db)
            .list_all_by_identity(&identity)
            .await
            .map_err(|error| BotError::internal(error.to_string()))?;
        let store = self.bot_store()?;
        let mut background_sessions: HashSet<SessionId> = store.local_worker_sessions(bot_id)?;
        background_sessions.extend(
            store
                .run_sessions_for_bot(bot_id)
                .map_err(|error| BotError::internal(error.to_string()))?,
        );
        for linked in sessions {
            let sid = SessionId::new(linked.session.id);
            if linked.archived
                || background_sessions.contains(&sid)
                || store.group_for_session(&sid)?.is_some()
            {
                continue;
            }
            if let Some(target) = target {
                let (workspace, kind) = self.session_context_of(&sid).await?;
                if workspace != target.workspace || kind != target.kind {
                    continue;
                }
            }
            return Ok(Some(sid));
        }
        Ok(None)
    }

    pub(super) async fn create_bot_session_for_placement(
        &self,
        record: &BotRecord,
        request_id: Option<&CommandId>,
        placement: BotSessionPlacement,
        group: Option<(&str, &CommandId)>,
        role: BotSessionRole,
    ) -> Result<(SessionId, bool), BotError> {
        let target = self.resolve_placement_target_no_host(record, &placement)?;
        self.require_host_target(
            &format!("Bot {}", record.name),
            &target.workspace,
            target.kind,
        )?;
        self.create_bound_bot_session_with_target(record, request_id, &target, group, role)
            .await
    }

    pub(super) async fn create_bound_bot_session_with_target(
        &self,
        record: &BotRecord,
        request_id: Option<&CommandId>,
        target: &BotSessionTarget,
        group: Option<(&str, &CommandId)>,
        role: BotSessionRole,
    ) -> Result<(SessionId, bool), BotError> {
        if record.lifecycle != BotLifecycle::Active {
            return Err(BotError::blocked(format!(
                "Bot {} is {}; resume it before starting a new conversation",
                record.name,
                record.lifecycle.as_str()
            )));
        }
        // Reuse the caller's logical command identity for the Runtime's own
        // identified session creation. A crash after the session row commits
        // therefore replays the same session instead of creating another one.
        let had_creation_receipt = if let Some(request_id) = request_id {
            let db = self
                .app
                .open_database()
                .await
                .map_err(|error| BotError::internal(error.to_string()))?;
            leveler_storage::CommandReceiptRepository::new(&db)
                .receipt_exists(request_id)
                .await
                .map_err(|error| BotError::internal(error.to_string()))?
        } else {
            false
        };
        let session_request_id = request_id.cloned().unwrap_or_else(CommandId::generate);
        // Resolve the Bot's model for this placement BEFORE creating anything.
        // An explicit Bot model wins; otherwise the target project's default
        // model wins; the host's configured global default is left to the
        // ordinary session creator (reusing its single authority).
        let request_model = self.bot_session_request_model(record, target)?;
        // A creation-receipt replay returns the existing session. Its stored
        // model and Thinking choice belong to that session and must not be
        // validated or overwritten from the Bot's current configuration.
        if !had_creation_receipt {
            let effective_model = self.effective_model_for_thinking(request_model.as_ref());
            self.validate_thinking_for_model(
                record.config.thinking,
                effective_model.as_ref(),
                &format!("Bot {}", record.name),
            )
            .await?;
        }
        let request = CreateSessionRequest {
            request_id: Some(session_request_id),
            workspace: target.selection.clone(),
            goal: "interactive session".to_owned(),
            model: request_model,
            mode: record.config.permission_mode,
            permission_contract: Some(leveler_client_protocol::PermissionContract::V2),
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            collaboration: CollaborationMode::Chat,
        };
        let bootstrap = self
            .create_session_with_thinking(request, record.config.thinking)
            .await
            .map_err(|error| {
                BotError::internal(format!("could not create Bot session: {error}"))
            })?;
        let session_id = bootstrap.session.id;
        // The initial override committed with the creation receipt. A replay
        // must preserve later user edits, including a reset to inheritance.
        if !had_creation_receipt
            && let Err(error) = self
                .validate_thinking_for_model(
                    record.config.thinking,
                    bootstrap.session.model.as_ref(),
                    &format!("Bot {}", record.name),
                )
                .await
        {
            self.discard_session(&session_id).await;
            return Err(error);
        }
        super::bot_work_host::hit_worker_crash_barrier(
            "LEVELER_TEST_AFTER_BOT_SESSION_CREATE_BARRIER",
            b"after_bot_session_create\n",
        );
        if let Some((conversation_id, creation_id)) = group
            && let Err(error) = self.bot_store()?.bind_group_conversation_session(
                conversation_id,
                &record.id,
                &session_id,
                &self.app.host_source_id(),
                creation_id,
            )
        {
            if !had_creation_receipt {
                self.discard_session(&session_id).await;
            }
            return Err(error);
        }
        let attached = self
            .attach_bot_identity(&session_id, &record.id, role)
            .await;
        if let Err(error) = attached {
            if group.is_none() && !matches!(error, BotError::Blocked(_)) {
                self.discard_session(&session_id).await;
            }
            return Err(error);
        }
        self.mark_bot_session(&session_id, &record.id);
        let _ = self.runtime_config(&session_id).await;
        if let Ok(store) = self.bot_store() {
            let _ = store.audit(
                &record.id,
                "user:local",
                "session_created",
                serde_json::json!({
                    "session_id": session_id,
                    "workspace": target.workspace,
                    "workspace_kind": target.kind.as_str(),
                    "source_id": self.app.host_source_id(),
                }),
            );
        }
        Ok((session_id, !had_creation_receipt))
    }

    /// Attach the durable Bot identity and disabled automatic-behavior policy
    /// to a fresh session. Repeating the same association is idempotent; a
    /// different identity is refused without touching the existing owner.
    pub(super) async fn attach_bot_identity(
        &self,
        session_id: &SessionId,
        bot_id: &BotId,
        role: BotSessionRole,
    ) -> Result<(), BotError> {
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| BotError::internal(error.to_string()))?;
        let repository = SessionRepository::new(&db);
        let identity = SessionIdentity {
            kind: BOT_IDENTITY_KIND.to_owned(),
            id: bot_id.to_string(),
        };
        match repository
            .set_identity_with_automatic_behavior(
                session_id,
                &identity,
                role.automatic_behavior(),
                leveler_core::now(),
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(leveler_storage::StorageError::InvalidData(message)) => {
                // The session already belongs to another identity. Never
                // delete it; refuse and leave the other owner untouched.
                Err(BotError::blocked(message))
            }
            Err(error) => Err(BotError::internal(error.to_string())),
        }
    }

    pub(super) async fn cancel_bot_turns(&self, bot_id: &BotId) -> Result<(), BotError> {
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| BotError::internal(error.to_string()))?;
        let identity = SessionIdentity {
            kind: BOT_IDENTITY_KIND.to_owned(),
            id: bot_id.to_string(),
        };
        let sessions = SessionRepository::new(&db)
            .list_all_by_identity(&identity)
            .await
            .map_err(|error| BotError::internal(error.to_string()))?;
        for linked in sessions {
            let session_id = SessionId::new(linked.session.id);
            self.cancel_pending_inputs(&session_id, "Bot paused: active task cancelled")
                .await;
            if !self.cancel_active(&session_id)
                && let Err(error) = self.cancel_orphaned(&session_id).await
            {
                tracing::warn!(%error, session = %session_id, "could not settle orphan during Bot pause");
            }
        }
        Ok(())
    }

    async fn require_no_live_sessions(
        &self,
        store: &BotStore,
        record: &BotRecord,
        action: &str,
    ) -> Result<(), BotError> {
        let linked = self.linked_sessions(record).await?;
        let mut live_set = HashSet::new();
        for (session_id, runtime_state) in &linked {
            // Unknown is an unconcluded durable running row after a restart;
            // archiving/deleting it would orphan recovery facts.
            if matches!(
                runtime_state,
                BotRuntimeState::Running | BotRuntimeState::Unknown
            ) || self.active.is_running(session_id)
            {
                return Err(BotError::blocked(format!(
                    "cannot {action} Bot {}: session {session_id} is still running or awaiting recovery; cancel it or wait for it to settle",
                    record.name
                )));
            }
        }
        let mut live_pending = HashSet::new();
        for (session_id, _) in &linked {
            for item in self.live_session_pending(session_id).await? {
                live_set.insert((item.kind, item.request_id.clone()));
                live_pending.insert(session_id.clone());
            }
        }
        // Reconcile stale durable rows owned by THIS Host before deciding;
        // rows owned by another Host keep their persistent state.
        store.invalidate_missing(&record.id, &self.app.host_source_id(), &live_set)?;
        for (session_id, _) in &linked {
            if live_pending.contains(session_id) {
                return Err(BotError::blocked(format!(
                    "cannot {action} Bot {}: session {session_id} has a pending approval or question; resolve it first",
                    record.name
                )));
            }
        }
        // Another Host may own running sessions or still-pending interactions.
        // Do not archive/delete from a local-only view: inspect every known
        // Runtime store and fail closed when inspection is incomplete.
        match crate::global_task_index::query_bot_sessions(
            self.app.layout.home(),
            record.id.as_str(),
        )
        .await
        {
            Ok((refs, errors)) => {
                if !errors.is_empty() {
                    return Err(BotError::blocked(format!(
                        "cannot {action} Bot {}: {} Runtime store(s) holding Bot history could not be inspected; restore access or retry after the other Host is reachable",
                        record.name,
                        errors.len()
                    )));
                }
                let local_source = self.app.host_source_id();
                for reference in refs {
                    if reference.source_id == local_source {
                        continue;
                    }
                    if reference.status == "running" {
                        return Err(BotError::blocked(format!(
                            "cannot {action} Bot {}: session {} in project {} is still running on another runtime; cancel it or wait for it to settle",
                            record.name,
                            reference.session_id,
                            reference.workspace.as_deref().unwrap_or("(no project)")
                        )));
                    }
                }
            }
            Err(error) => {
                return Err(BotError::blocked(format!(
                    "cannot {action} Bot {}: global session index is unavailable ({error}); refusing a local-only safety decision",
                    record.name
                )));
            }
        }
        // Any durable pending interaction whose owner has not settled blocks
        // archival/deletion. Local stale rows were invalidated above; rows
        // owned by an unreachable Host remain pending and fail closed here.
        if let Some(pending) = store
            .list_interactions(&record.id)?
            .into_iter()
            .find(|item| item.state == BotInteractionState::Pending)
        {
            return Err(BotError::blocked(format!(
                "cannot {action} Bot {}: interaction {} from {} is still pending; the owning runtime must resolve or invalidate it first",
                record.name,
                pending.interaction_id,
                if pending.source_id.is_empty() {
                    "an unknown runtime"
                } else {
                    pending.source_id.as_str()
                }
            )));
        }
        if let Ok(runs) = store.non_terminal_runs_for_bot(&record.id)
            && let Some(run) = runs.first()
        {
            return Err(BotError::blocked(format!(
                "cannot {action} Bot {}: automation run {} is {}; wait for it to settle or cancel it first",
                record.name,
                run.id,
                run.state.as_str()
            )));
        }
        if let Ok(active) = store.active_workers_for_bot(&record.id)
            && let Some(worker) = active.first()
        {
            return Err(BotError::blocked(format!(
                "cannot {action} Bot {}: Worker {} is {}; cancel it or wait for it to settle",
                record.name,
                worker.id,
                worker.state.as_str()
            )));
        }
        if let Ok(tasks) = store.tasks_for_bot(&record.id, true)
            && let Some(task) = tasks.iter().find(|task| {
                task.state == leveler_client_protocol::bot_work::BotTaskState::Cancelling
            })
        {
            return Err(BotError::blocked(format!(
                "cannot {action} Bot {}: task {} is still cancelling its Workers; wait for them to settle",
                record.name, task.id
            )));
        }
        Ok(())
    }

    async fn linked_sessions(
        &self,
        record: &BotRecord,
    ) -> Result<Vec<(SessionId, BotRuntimeState)>, BotError> {
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| BotError::internal(error.to_string()))?;
        let identity = SessionIdentity {
            kind: BOT_IDENTITY_KIND.to_owned(),
            id: record.id.to_string(),
        };
        let sessions = SessionRepository::new(&db)
            .list_all_by_identity(&identity)
            .await
            .map_err(|error| BotError::internal(error.to_string()))?;
        let mut out = Vec::new();
        for linked in sessions {
            let sid = SessionId::new(linked.session.id.clone());
            let running = self.active.is_running(&sid);
            let pending = !self.live_session_pending(&sid).await?.is_empty();
            let state = if pending {
                BotRuntimeState::NeedsUser
            } else if running {
                BotRuntimeState::Running
            } else if linked.session.status == leveler_lifecycle::SessionStatus::Running {
                BotRuntimeState::Unknown
            } else {
                BotRuntimeState::Idle
            };
            out.push((sid, state));
        }
        Ok(out)
    }

    /// Live pending approvals/clarifications for one session (including durable
    /// clarifications the Runtime restores after a restart).
    pub(super) async fn session_pending_kinds(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<BotInteractionKind>, BotError> {
        Ok(self
            .live_session_pending(session_id)
            .await?
            .into_iter()
            .map(|pending| pending.kind)
            .collect())
    }

    async fn live_session_pending(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<LivePending>, BotError> {
        let mut out = Vec::new();
        if let Ok(pending) = self.pending.lock() {
            for entry in pending.values() {
                if &entry.binding.session_id == session_id {
                    out.push(LivePending {
                        kind: BotInteractionKind::Approval,
                        request_id: entry.request.id.as_str().to_owned(),
                    });
                }
            }
        }
        if let Ok(pending) = self.pending_clarify.lock() {
            for entry in pending.values() {
                if &entry.binding.session_id == session_id {
                    out.push(LivePending {
                        kind: BotInteractionKind::Clarification,
                        request_id: entry.request.id.as_str().to_owned(),
                    });
                }
            }
        }
        if out.is_empty() && !self.active.is_running(session_id) {
            let db = self
                .app
                .open_database()
                .await
                .map_err(|error| BotError::internal(error.to_string()))?;
            let stores = leveler_storage::EngineStores::from_database(&db);
            let log = leveler_engine::EventLog::new(stores.events.as_ref(), session_id.clone());
            if let Ok(pending) = log.pending_clarifications().await {
                for request in pending
                    .into_iter()
                    .filter(|request| request.is_actionable())
                {
                    out.push(LivePending {
                        kind: BotInteractionKind::Clarification,
                        request_id: request.id.as_str().to_owned(),
                    });
                }
            }
        }
        Ok(out)
    }

    pub(super) async fn session_live_pending_count(
        &self,
        session_id: &SessionId,
    ) -> Result<usize, BotError> {
        Ok(self.live_session_pending(session_id).await?.len())
    }

    pub(super) async fn bot_view(
        &self,
        store: &BotStore,
        record: &BotRecord,
    ) -> Result<BotView, BotError> {
        let (mut history, errors) = crate::global_task_index::query_bot_history(
            self.app.layout.home(),
            Some(record.id.as_str()),
        )
        .await;
        if !errors.is_empty() {
            tracing::warn!(bot = %record.id, stores = errors.len(), "incomplete Bot history directory");
        }
        let refs = history.remove(record.id.as_str()).unwrap_or_default();
        self.bot_view_with_history(store, record, refs).await
    }

    async fn bot_view_with_history(
        &self,
        store: &BotStore,
        record: &BotRecord,
        refs: Vec<crate::global_task_index::BotSessionReference>,
    ) -> Result<BotView, BotError> {
        let (soul, soul_error) = match store.read_soul(record) {
            Ok(soul) => (soul, None),
            Err(error) => {
                // Integrity failure remains fail-closed for every execution
                // path; projection keeps the Bot visible so the owner can
                // repair it through the explicit SetSoul CAS API.
                (String::new(), Some(error.to_string()))
            }
        };
        let accessible = self.bot_accessible(record);
        let local_source = self.app.host_source_id();
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| BotError::internal(error.to_string()))?;
        // Every Host projects the interactions and sessions it owns. Rows
        // from another source stay in their persistent state and are never
        // invalidated by a Host that does not own their live waiter.
        let interactions = store.list_interactions(&record.id)?;
        let identity = SessionIdentity {
            kind: BOT_IDENTITY_KIND.to_owned(),
            id: record.id.to_string(),
        };
        let sessions = SessionRepository::new(&db)
            .list_all_by_identity(&identity)
            .await
            .map_err(|error| BotError::internal(error.to_string()))?;
        let mut session_views = Vec::with_capacity(sessions.len());
        let mut live_set = HashSet::new();
        let mut aggregate = BotRuntimeState::Idle;
        let mut any_unknown = false;
        for linked in sessions {
            let sid = SessionId::new(linked.session.id.clone());
            self.mark_bot_session(&sid, &record.id);
            let pending = self.live_session_pending(&sid).await?;
            for item in &pending {
                live_set.insert((sid.clone(), item.kind, item.request_id.clone()));
            }
            let running = self.active.is_running(&sid);
            let runtime_state = if !pending.is_empty() {
                BotRuntimeState::NeedsUser
            } else if running {
                BotRuntimeState::Running
            } else if linked.session.status == leveler_lifecycle::SessionStatus::Running {
                any_unknown = true;
                BotRuntimeState::Unknown
            } else {
                BotRuntimeState::Idle
            };
            if runtime_state == BotRuntimeState::NeedsUser {
                aggregate = BotRuntimeState::NeedsUser;
            } else if runtime_state == BotRuntimeState::Running
                && aggregate != BotRuntimeState::NeedsUser
            {
                aggregate = BotRuntimeState::Running;
            }
            let worker = store
                .worker_for_session(&sid)
                .map_err(|error| BotError::internal(error.to_string()))?;
            let (workspace_kind, workspace) = if db
                .session_execution_workspace(&sid)
                .await
                .map_err(|error| BotError::internal(error.to_string()))?
                .is_some()
            {
                (BotWorkspaceKind::Managed, None)
            } else {
                match linked.session.repository.as_deref() {
                    Some(repository) => (
                        BotWorkspaceKind::Project,
                        Some(
                            dunce::canonicalize(repository)
                                .unwrap_or_else(|_| PathBuf::from(repository))
                                .to_string_lossy()
                                .into_owned(),
                        ),
                    ),
                    None => (BotWorkspaceKind::Projectless, None),
                }
            };
            let title = linked.session.title.clone().or_else(|| {
                (linked.session.goal == "interactive session")
                    .then(|| format!("{} chat", record.name))
            });
            session_views.push(BotSessionView {
                session_id: sid,
                workspace,
                workspace_kind,
                source_id: local_source.clone(),
                title,
                goal: linked.session.goal,
                status: linked.session.status.as_str().to_owned(),
                model: linked
                    .session
                    .model
                    .as_deref()
                    .and_then(leveler_model::ModelRef::parse),
                runtime_state,
                pending_count: pending.len() as u32,
                updated_at: linked.session.updated_at,
                archived: linked.archived,
                worker_id: worker.as_ref().map(|item| item.id.clone()),
                worker_title: worker.as_ref().map(|item| item.title.clone()),
            });
        }
        // Merge read-only references from other Runtime stores so history and
        // attention are complete without starting those Hosts. Diagnostics of
        // another source can never claim actionable live state here.
        for reference in refs {
            if reference.source_id == local_source {
                continue;
            }
            let remote_pending_count = interactions
                .iter()
                .filter(|item| {
                    item.session_id == reference.session_id
                        && item.source_id == reference.source_id
                        && item.state == BotInteractionState::Pending
                })
                .count() as u32;
            let worker = store
                .worker_for_session_at(
                    &reference.session_id,
                    &reference.source_id,
                    reference.workspace.as_deref(),
                )
                .map_err(|error| BotError::internal(error.to_string()))?;
            let runtime_state = if remote_pending_count > 0 {
                BotRuntimeState::NeedsUser
            } else if reference.status == "running" {
                BotRuntimeState::Unknown
            } else {
                BotRuntimeState::Idle
            };
            if runtime_state == BotRuntimeState::NeedsUser && aggregate != BotRuntimeState::Running
            {
                aggregate = BotRuntimeState::NeedsUser;
            } else if runtime_state == BotRuntimeState::Unknown
                && aggregate == BotRuntimeState::Idle
            {
                aggregate = BotRuntimeState::Unknown;
            }
            let title = reference.title.or_else(|| {
                (reference.goal == "interactive session").then(|| format!("{} chat", record.name))
            });
            session_views.push(BotSessionView {
                session_id: reference.session_id,
                workspace: reference.workspace,
                workspace_kind: reference.workspace_kind,
                source_id: reference.source_id,
                title,
                goal: reference.goal,
                status: reference.status,
                model: reference
                    .model
                    .as_deref()
                    .and_then(leveler_model::ModelRef::parse),
                runtime_state,
                pending_count: remote_pending_count,
                updated_at: reference.updated_at,
                archived: reference.archived,
                worker_id: worker.as_ref().map(|item| item.id.clone()),
                worker_title: worker.as_ref().map(|item| item.title.clone()),
            });
        }
        session_views.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        if aggregate == BotRuntimeState::Idle && any_unknown {
            aggregate = BotRuntimeState::Unknown;
        }
        if session_views.is_empty() && !accessible {
            aggregate = BotRuntimeState::Unknown;
        }
        let pending = interactions
            .into_iter()
            .map(|item| {
                let mut state = item.state;
                let remote_source = !item.source_id.is_empty() && item.source_id != local_source;
                if state == BotInteractionState::Pending
                    && !remote_source
                    && !live_set.contains(&(
                        item.session_id.clone(),
                        item.kind,
                        item.request_id.clone(),
                    ))
                {
                    state = BotInteractionState::Invalidated;
                } else if remote_source && state == BotInteractionState::Pending {
                    // Another Host owns liveness; never claim its pending row
                    // is still actionable or stale from here. The client sees
                    // its exact source and must route to that Host.
                    state = BotInteractionState::Pending;
                }
                BotInteractionView {
                    interaction_id: item.interaction_id,
                    bot_id: item.bot_id,
                    session_id: item.session_id,
                    workspace: item.workspace,
                    workspace_kind: item.workspace_kind,
                    source_id: item.source_id,
                    kind: item.kind,
                    request_id: item.request_id,
                    tool: item.tool,
                    summary: item.summary,
                    state,
                    created_at: item.created_at,
                    updated_at: item.updated_at,
                    resolved_at: item.resolved_at,
                }
            })
            .collect();
        Ok(BotView {
            id: record.id.clone(),
            name: record.name.clone(),
            description: record.description.clone(),
            lifecycle: record.lifecycle,
            config: record.config.clone(),
            config_version: record.config_version,
            soul,
            soul_error,
            soul_version: record.soul_version,
            soul_sha256: record.soul_sha256.clone(),
            accessible_here: accessible,
            runtime_state: aggregate,
            sessions: session_views,
            pending,
            attention: None,
            created_at: record.created_at.clone(),
            updated_at: record.updated_at.clone(),
            archived_at: record.archived_at.clone(),
        })
    }

    async fn create_bot(
        &self,
        store: &BotStore,
        create: BotCreate,
        request_id: Option<&CommandId>,
    ) -> Result<BotRecord, BotError> {
        let app_home = self.app.layout.home().root();
        // Zero-required-field creation: no project, no default project and
        // no workspace are all legal. A supplied default project is validated
        // as a directory but confers no execution authority.
        let default_workspace = match create.default_workspace.as_deref() {
            Some(raw) => Some(
                canonical_workspace(Path::new(raw), app_home)?
                    .to_string_lossy()
                    .into_owned(),
            ),
            None => None,
        };
        let permission_mode = create.permission_mode.unwrap_or(WireMode::RequestApproval);
        let config = BotConfig {
            model: create.model,
            thinking: create.thinking,
            default_workspace,
            permission_mode,
        };
        self.validate_config_for_environment(&config).await?;
        let fingerprint = if request_id.is_some() {
            Some(command_fingerprint(&serde_json::json!({
                "action": "create",
                "name": &create.name,
                "description": &create.description,
                "soul": create.soul.as_deref(),
                "config": &config,
            }))?)
        } else {
            None
        };
        let actor = "user:local";
        let (record, _created) = store.create_with_receipt(
            &create.name,
            &create.description,
            config,
            create.soul.as_deref(),
            actor,
            request_id
                .zip(fingerprint.as_deref())
                .map(|(id, fingerprint)| (id.as_str(), fingerprint)),
        )?;
        let _ = (actor, fingerprint);
        Ok(record)
    }

    /// Reject a Bot configuration whose model is not configured here or whose
    /// explicit Thinking choice the model cannot express. A Bot with no
    /// resolvable default model is still saveable; execution reports the
    /// missing model instead of inventing one.
    async fn validate_config_for_environment(&self, config: &BotConfig) -> Result<(), BotError> {
        if let Some(model) = &config.model
            && !self.app.model_refs().contains(model)
        {
            return Err(BotError::invalid(format!(
                "model `{model}` is not configured in this environment"
            )));
        }
        let effective_model = if let Some(model) = &config.model {
            Some(model.clone())
        } else if config.thinking.is_some() {
            match self
                .app
                .config_snapshot()
                .project_default_model(config.default_workspace.as_deref().map(Path::new))
                .map_err(BotError::invalid)?
            {
                Some(project_model) => Some(project_model),
                None => self.ordinary_default_model(),
            }
        } else {
            None
        };
        self.validate_thinking_for_model(
            config.thinking,
            effective_model.as_ref(),
            "Bot configuration",
        )
        .await
    }

    async fn validate_update(
        &self,
        existing: &BotRecord,
        update: BotUpdate,
    ) -> Result<BotUpdate, BotError> {
        let mut update = update;
        if update.clear_thinking && update.config.thinking.is_some() {
            return Err(BotError::invalid(
                "BotUpdate cannot both set and clear thinking",
            ));
        }
        // Older clients replace the full config without a thinking field; an
        // omitted value keeps the committed override unless explicitly cleared.
        if update.clear_thinking {
            update.config.thinking = None;
        } else if update.config.thinking.is_none() {
            update.config.thinking = existing.config.thinking;
        }
        update.config.default_workspace = match &update.default_workspace_change {
            BotDefaultWorkspaceChange::Keep => existing.config.default_workspace.clone(),
            BotDefaultWorkspaceChange::Set { path } => Some(
                canonical_workspace(Path::new(path), self.app.layout.home().root())?
                    .to_string_lossy()
                    .into_owned(),
            ),
            BotDefaultWorkspaceChange::Clear => None,
        };
        update.config = crate::bot::store::validate_config(update.config)?;
        self.validate_config_for_environment(&update.config).await?;
        Ok(update)
    }

    /// Validate an explicit Thinking Level against the resolved capabilities of
    /// the model that will actually serve the request. `None` inherits; `Auto`
    /// is always expressible as "no override".
    pub(super) async fn validate_thinking_for_model(
        &self,
        thinking: Option<ThinkingLevel>,
        model: Option<&ModelRef>,
        subject: &str,
    ) -> Result<(), BotError> {
        let Some(level) = thinking else {
            return Ok(());
        };
        if level == ThinkingLevel::Auto {
            return Ok(());
        }
        let Some(model) = model else {
            // No model resolves here: creation/configuration is allowed, and
            // execution reports the missing model before sending a request.
            return Ok(());
        };
        let profile = self.app.registry().profile(model).await.map_err(|error| {
            BotError::invalid(format!(
                "{subject}: model `{model}` cannot be resolved in this environment: {error}"
            ))
        })?;
        crate::model_resolver::validate_thinking_level(&model.to_string(), &profile, level)
            .map_err(|error| BotError::invalid(format!("{subject}: {error}")))
    }

    fn bot_session_request_model(
        &self,
        record: &BotRecord,
        target: &BotSessionTarget,
    ) -> Result<Option<ModelRef>, BotError> {
        if let Some(model) = &record.config.model {
            if !self.app.model_refs().contains(model) {
                return Err(BotError::invalid(format!(
                    "Bot {} uses model `{model}`, which is not configured in this environment",
                    record.name
                )));
            }
            return Ok(Some(model.clone()));
        }
        if target.kind == BotWorkspaceKind::Project
            && let Some(project_model) = self
                .app
                .config_snapshot()
                .project_default_model(target.workspace.as_deref().map(Path::new))
                .map_err(BotError::invalid)?
        {
            return Ok(Some(project_model));
        }
        Ok(None)
    }

    /// The default model an ordinary session creator would start a new session
    /// on, kept in one place so Bot Thinking validation never invents a model
    /// the ordinary session path would not use.
    pub(super) fn ordinary_default_model(&self) -> Option<ModelRef> {
        let preferred = self
            .app
            .configured_default_model()
            .or_else(|| self.default_runtime.model.clone());
        match preferred {
            Some(model) if self.app.model_refs().contains(&model) => Some(model),
            Some(_) => self.app.fallback_default_model(),
            None => None,
        }
    }

    fn effective_model_for_thinking(&self, request_model: Option<&ModelRef>) -> Option<ModelRef> {
        if let Some(model) = request_model {
            return Some(model.clone());
        }
        self.ordinary_default_model()
    }
}

#[derive(Debug, Clone)]
pub(super) struct BotSessionTarget {
    pub(super) workspace: Option<String>,
    pub(super) kind: BotWorkspaceKind,
    pub(super) selection: CreateWorkspaceSelection,
}

/// Execution role of a Bot-owned session, fixed at creation. It decides only
/// which ordinary automatic background behaviors apply — never the tool
/// surface or permission mode. An interactive main conversation mirrors an
/// ordinary interactive Chat; a group member keeps assists but not automatic
/// memory capture (one shared conversation must not write duplicate
/// captures); Workers and unattended Automation runs suppress both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BotSessionRole {
    Main,
    GroupMember,
    AutomationRun,
    Worker,
}

impl BotSessionRole {
    fn automatic_behavior(self) -> SessionAutomaticBehavior {
        match self {
            Self::Main => SessionAutomaticBehavior::default(),
            Self::GroupMember => SessionAutomaticBehavior {
                assists: true,
                memory_capture: false,
            },
            Self::AutomationRun | Self::Worker => SessionAutomaticBehavior::disabled(),
        }
    }
}

struct LivePending {
    kind: BotInteractionKind,
    request_id: String,
}

pub(super) fn command_fingerprint(payload: &serde_json::Value) -> Result<String, BotError> {
    let bytes = serde_json::to_vec(payload)
        .map_err(|error| BotError::internal(format!("serialize Bot command: {error}")))?;
    Ok(format!("{:x}", Sha256::digest(&bytes)))
}

pub(super) fn resolve_bot(store: &BotStore, bot_ref: &str) -> Result<BotRecord, BotError> {
    let reference = bot_ref.trim();
    if reference.is_empty() {
        return Err(BotError::invalid("Bot reference must not be empty"));
    }
    let direct = BotId::new(reference);
    if let Some(record) = store.get(&direct)? {
        return Ok(record);
    }
    let matches = store.find_by_name(reference)?;
    match matches.len() {
        0 => Err(BotError::not_found(format!("Bot `{reference}` not found"))),
        1 => Ok(matches.into_iter().next().expect("len checked")),
        _ => {
            let candidates = matches
                .iter()
                .map(|record| leveler_client_protocol::bot::BotCandidate {
                    id: record.id.clone(),
                    name: record.name.clone(),
                    lifecycle: record.lifecycle,
                    default_workspace: record.config.default_workspace.clone(),
                })
                .collect();
            Err(BotError::Ambiguous {
                message: format!(
                    "multiple Bots named `{reference}`; choose by id: {}",
                    matches
                        .iter()
                        .map(|record| record.id.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                candidates,
            })
        }
    }
}

fn canonical_workspace(path: &Path, app_home: &Path) -> Result<PathBuf, BotError> {
    if !path.is_absolute() {
        return Err(BotError::invalid(format!(
            "Bot workspace must be an absolute directory path (got {})",
            path.display()
        )));
    }
    let canonical = dunce::canonicalize(path).map_err(|error| {
        BotError::invalid(format!(
            "Bot workspace {} is not accessible: {error}",
            path.display()
        ))
    })?;
    if !canonical.is_dir() {
        return Err(BotError::invalid(format!(
            "Bot workspace {} is not a directory",
            canonical.display()
        )));
    }
    if canonical.parent().is_none() {
        return Err(BotError::invalid(
            "Bot workspace must not be the filesystem root",
        ));
    }
    let app_home = dunce::canonicalize(app_home).unwrap_or_else(|_| app_home.to_path_buf());
    if canonical.starts_with(&app_home) {
        return Err(BotError::invalid(format!(
            "Bot workspace {} must be outside CodeLeveler's application data ({})",
            canonical.display(),
            app_home.display()
        )));
    }
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::BotSessionRole;
    use leveler_storage::SessionAutomaticBehavior;

    #[test]
    fn bot_session_roles_keep_one_capture_authority_and_suppress_unattended_duplicates() {
        assert_eq!(
            BotSessionRole::Main.automatic_behavior(),
            SessionAutomaticBehavior::default(),
            "a Bot's main conversation keeps the generic automatic behavior"
        );
        let group = BotSessionRole::GroupMember.automatic_behavior();
        assert!(group.assists);
        assert!(
            !group.memory_capture,
            "group members share one conversation; a member must not run a duplicate capture"
        );
        for role in [BotSessionRole::AutomationRun, BotSessionRole::Worker] {
            let behavior = role.automatic_behavior();
            assert_eq!(behavior, SessionAutomaticBehavior::disabled(), "{role:?}");
            assert!(!behavior.memory_capture, "{role:?}");
        }
    }
}
