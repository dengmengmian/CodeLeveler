//! Durable Bot business-task, Worker, attempt and internal-event records.
//!
//! These rows live in the single Bot domain store (`<home>/bots/bots.db`).
//! They own business identity, intent and the durability ledger only; Runtime
//! session state, turn outcomes and approvals are always read back from the
//! Runtime's own authority.

use rusqlite::{OptionalExtension, params};
use serde_json::Value;

use leveler_client_protocol::PermissionProfile;
use leveler_client_protocol::bot::{
    BotConfig, BotId, BotTaskSearchHit, BotWorkspaceKind, GroupBudgetDimension, GroupBudgetLimits,
};
use leveler_client_protocol::bot_automation::BotAutomationUsage;
use leveler_client_protocol::bot_work::{
    BotTaskAcceptance, BotTaskCompletionView, BotTaskId, BotTaskState, BotTaskUpdate, BotWorkerId,
    BotWorkerState, BotWorkerWorkspaceKind,
};
use leveler_core::SessionId;
use leveler_model::ModelRef;

use super::BotError;
use super::store::{BotStore, now_rfc3339};

#[derive(Debug, Clone)]
pub struct BotTaskRecord {
    pub id: BotTaskId,
    pub bot_id: BotId,
    pub title: String,
    pub description: String,
    pub acceptance: Vec<BotTaskAcceptance>,
    pub state: BotTaskState,
    pub version: u64,
    pub cancel_requested: bool,
    pub reason: Option<String>,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub workspace: Option<String>,
    /// Explicit kind so projectless is a positive durable fact, not an
    /// ambiguous NULL resolved from current configuration.
    pub workspace_kind: BotWorkspaceKind,
    pub execution_session_source: Option<String>,
    pub completion: Option<BotTaskCompletionView>,
    /// R3 automation provenance: the run and rule that created this task, and
    /// the causal automation chain used for loop prevention.
    pub origin_run_id: Option<String>,
    pub origin_automation_id: Option<String>,
    /// Bound Bot main session authorized to submit direct-workspace evidence.
    pub execution_session_id: Option<SessionId>,
    /// Explicit group budget snapshot; `None` means no Group business budget.
    pub group_budget: Option<GroupBudgetLimits>,
    /// Durable exhaustion timestamp, if the budget was ever exhausted.
    pub group_exhausted_at: Option<String>,
    /// Structured dimensions recorded at exhaustion.
    pub group_exhausted_dimensions: Vec<GroupBudgetDimension>,
    /// Earliest task version before a chain of Host-only state projections.
    /// Present only while no explicit user/model task mutation has happened
    /// since; lets Host-projection bumps avoid false CAS conflicts without
    /// hiding real external edits.
    pub host_projection_base: Option<u64>,
}

impl BotTaskRecord {
    /// Resolve a caller's expected version against this task. A stale version
    /// produced by a chain of Host-only projections is adopted at the current
    /// version; anything older than that chain, or newer than current, is a
    /// real CAS conflict.
    pub fn resolve_expected_version(&self, expected_version: u64) -> Result<u64, BotError> {
        if expected_version == self.version {
            return Ok(self.version);
        }
        if let Some(base) = self.host_projection_base
            && expected_version >= base
            && expected_version < self.version
        {
            return Ok(self.version);
        }
        Err(BotError::conflict(
            format!(
                "task {} changed concurrently (expected version {expected_version}, current {})",
                self.id, self.version
            ),
            Some(self.version),
        ))
    }
}

#[derive(Debug, Clone)]
pub struct BotWorkerRecord {
    pub id: BotWorkerId,
    pub bot_id: BotId,
    pub task_id: BotTaskId,
    pub title: String,
    pub brief: String,
    pub session_id: Option<SessionId>,
    pub session_source: Option<String>,
    pub session_request_id: String,
    pub workspace_kind: BotWorkerWorkspaceKind,
    pub workspace_path: String,
    pub workspace_branch: Option<String>,
    pub workspace_base_ref: Option<String>,
    pub workspace_base_commit: Option<String>,
    pub workspace_repo: Option<String>,
    pub workspace_state: String,
    pub workspace_managed: bool,
    pub workspace_released_at: Option<String>,
    pub model: Option<ModelRef>,
    pub permission_mode: PermissionProfile,
    pub config_snapshot: BotConfig,
    pub read_only: bool,
    pub timeout_secs: Option<u64>,
    pub state: BotWorkerState,
    pub version: u64,
    pub attempt: u32,
    pub cancel_requested: bool,
    pub cancel_reason: Option<String>,
    pub takeover_by: Option<String>,
    pub taken_over_at: Option<String>,
    pub dismissed: bool,
    pub dismissed_reason: Option<String>,
    pub result: Option<Value>,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub create_request_id: Option<String>,
    pub create_fingerprint: Option<String>,
}

impl BotWorkerRecord {
    pub fn controlled_by(&self) -> String {
        self.takeover_by.clone().unwrap_or_else(|| "bot".to_owned())
    }
}

#[derive(Debug, Clone)]
pub struct BotWorkerAttemptRecord {
    pub attempt_id: String,
    pub worker_id: BotWorkerId,
    pub attempt: u32,
    pub request_id: String,
    /// `prepared | delivering | running | settled | delivery_unknown`.
    pub state: String,
    pub baseline_sequence: Option<i64>,
    pub baseline_turn_ordinal: Option<i64>,
    pub turn_ordinal: Option<i64>,
    pub baseline_message_count: Option<u64>,
    /// Per-attempt continuation instruction (None for the initial attempt;
    /// durable so a deferred/retried delivery keeps the caller's text).
    pub instruction: Option<String>,
    pub submitted_at: Option<String>,
}

#[derive(Debug, Clone)]
pub struct BotEventRecord {
    pub id: String,
    pub task_id: BotTaskId,
    pub worker_id: Option<BotWorkerId>,
    pub kind: String,
    pub payload: Value,
    /// `pending | delivering | delivered | ignored`.
    pub state: String,
    pub delivery_request_id: Option<String>,
}

/// All insert-time facts for a new Worker intent.
#[derive(Debug, Clone)]
pub struct NewBotWorker {
    pub id: BotWorkerId,
    pub bot_id: BotId,
    pub task_id: BotTaskId,
    pub title: String,
    pub brief: String,
    pub session_request_id: String,
    pub workspace_kind: BotWorkerWorkspaceKind,
    pub workspace_path: String,
    pub workspace_managed: bool,
    pub workspace_branch: Option<String>,
    pub workspace_base_ref: Option<String>,
    pub workspace_base_commit: Option<String>,
    pub workspace_repo: Option<String>,
    pub model: Option<ModelRef>,
    pub permission_mode: PermissionProfile,
    pub config_snapshot: BotConfig,
    pub read_only: bool,
    pub timeout_secs: Option<u64>,
    pub created_by: String,
    pub create_request_id: Option<String>,
    pub create_fingerprint: Option<String>,
}

fn optional_usize(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

impl BotStore {
    // ---- Tasks ----

    fn task_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<BotTaskRecord> {
        let acceptance_json: String = row.get(4)?;
        let state: String = row.get(5)?;
        let completion_json: Option<String> = row.get(15)?;
        let acceptance = serde_json::from_str(&acceptance_json).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                acceptance_json.len(),
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?;
        let parsed_state = BotTaskState::parse(&state).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                state.len(),
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::other("unknown task state")),
            )
        })?;
        let completion = completion_json
            .as_deref()
            .map(serde_json::from_str::<BotTaskCompletionView>)
            .transpose()
            .map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    state.len(),
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
        let raw_budget: Option<String> = row.get(20)?;
        let group_budget =
            super::groups::parse_group_budget_json(raw_budget.as_deref()).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    raw_budget.as_ref().map_or(0, String::len),
                    rusqlite::types::Type::Text,
                    Box::new(std::io::Error::other(error.to_string())),
                )
            })?;
        let dims_json: Option<String> = row.get(21)?;
        let group_exhausted_dimensions: Vec<GroupBudgetDimension> = dims_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
            .map(|names| {
                names
                    .iter()
                    .filter_map(|name| GroupBudgetDimension::parse(name))
                    .collect()
            })
            .unwrap_or_default();
        Ok(BotTaskRecord {
            id: BotTaskId::new(row.get::<_, String>(0)?),
            bot_id: BotId::new(row.get::<_, String>(1)?),
            title: row.get(2)?,
            description: row.get(3)?,
            acceptance,
            state: parsed_state,
            version: row.get::<_, i64>(6)? as u64,
            cancel_requested: row.get::<_, i64>(7)? != 0,
            reason: row.get(8)?,
            created_by: row.get(9)?,
            created_at: row.get(10)?,
            updated_at: row.get(11)?,
            started_at: row.get(12)?,
            completed_at: row.get(13)?,
            workspace: row.get(14)?,
            workspace_kind: parse_workspace_kind(&row.get::<_, String>(23)?),
            execution_session_source: row.get(24)?,
            completion,
            origin_run_id: row.get(16)?,
            origin_automation_id: row.get(17)?,
            execution_session_id: row.get::<_, Option<String>>(18)?.map(SessionId::new),
            group_budget,
            group_exhausted_at: row.get(19)?,
            group_exhausted_dimensions,
            host_projection_base: row.get::<_, Option<i64>>(22)?.map(|v| v.max(0) as u64),
        })
    }

    const TASK_COLUMNS: &'static str = "id, bot_id, title, description, acceptance_json, state, \
        version, cancel_requested, reason, created_by, created_at, updated_at, started_at, \
        completed_at, workspace, completion_json, origin_run_id, origin_automation_id, \
        execution_session_id, group_exhausted_at, group_budget_json, \
        group_exhausted_dimensions_json, host_projection_base, workspace_kind, \
        execution_session_source";

    pub fn task(&self, id: &BotTaskId) -> Result<Option<BotTaskRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!("SELECT {} FROM bot_tasks WHERE id = ?1", Self::TASK_COLUMNS);
        conn.query_row(&sql, params![id.as_str()], Self::task_from_row)
            .optional()
            .map_err(BotError::from)
    }

    /// Keep directory and task ordering. Filter with Unicode lowercasing as in
    /// the renderer (SQLite NOCASE is ASCII-only). No Worker or evidence joins.
    pub(crate) fn search_tasks(&self, query: &str) -> Result<Vec<BotTaskSearchHit>, BotError> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare(
            "SELECT t.id,t.bot_id,t.title,t.description,t.workspace,t.workspace_kind,
                    t.execution_session_source,t.execution_session_id
             FROM bots b JOIN bot_tasks t ON t.bot_id=b.id
             ORDER BY b.updated_at DESC,b.name COLLATE NOCASE ASC,b.id,
                      t.updated_at DESC,t.created_at DESC,t.id",
        )?;
        let mut rows = stmt.query([])?;
        let mut hits = Vec::new();
        while let Some(row) = rows.next()? {
            let title: String = row.get(2)?;
            let description: String = row.get(3)?;
            if format!("{title} {description}")
                .to_lowercase()
                .contains(&query)
            {
                hits.push(BotTaskSearchHit {
                    id: BotTaskId::new(row.get::<_, String>(0)?),
                    bot_id: BotId::new(row.get::<_, String>(1)?),
                    title,
                    workspace: row.get(4)?,
                    workspace_kind: parse_workspace_kind(&row.get::<_, String>(5)?),
                    execution_session_source: row.get(6)?,
                    execution_session_id: row.get::<_, Option<String>>(7)?.map(SessionId::new),
                });
            }
        }
        Ok(hits)
    }

    pub fn tasks_for_bot(
        &self,
        bot_id: &BotId,
        include_closed: bool,
    ) -> Result<Vec<BotTaskRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!(
            "SELECT {} FROM bot_tasks WHERE bot_id = ?1 \
             AND (?2 OR state NOT IN ('done', 'failed', 'cancelled')) \
             ORDER BY updated_at DESC, created_at DESC, id",
            Self::TASK_COLUMNS
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            params![bot_id.as_str(), include_closed],
            Self::task_from_row,
        )?;
        rows.collect::<Result<Vec<_>, _>>().map_err(BotError::from)
    }

    /// Insert a task and its idempotency receipt in one transaction. A replay
    /// of the same command identity returns the original task.
    #[allow(clippy::too_many_arguments)]
    pub fn insert_task_with_receipt(
        &self,
        bot_id: &BotId,
        title: &str,
        description: &str,
        acceptance: &[BotTaskAcceptance],
        workspace: Option<&str>,
        workspace_kind: BotWorkspaceKind,
        execution_session_source: Option<&str>,
        execution_session_id: Option<&SessionId>,
        actor: &str,
        receipt: Option<(&str, &str)>,
    ) -> Result<(BotTaskRecord, bool), BotError> {
        let id = BotTaskId::generate();
        let now = now_rfc3339();
        let acceptance_json = serde_json::to_string(acceptance)
            .map_err(|error| BotError::internal(format!("serialize task acceptance: {error}")))?;
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some((request_id, fingerprint)) = receipt {
            let existing: Option<(String, Option<String>, Option<String>, String, String)> = tx
                .query_row(
                    "SELECT action, request_fingerprint, actor, state, result_json \
                     FROM bot_commands WHERE request_id = ?1",
                    params![request_id],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                        ))
                    },
                )
                .optional()?;
            if let Some((action, stored_fingerprint, stored_actor, _state, result_json)) = existing
            {
                if action != "task_create"
                    || stored_fingerprint.as_deref() != Some(fingerprint)
                    || stored_actor.as_deref() != Some(actor)
                {
                    return Err(BotError::conflict(
                        format!(
                            "command id {request_id} is already bound to a different Bot operation or payload"
                        ),
                        None,
                    ));
                }
                let value: Value = serde_json::from_str(&result_json).map_err(|error| {
                    BotError::internal(format!("corrupt task_create receipt: {error}"))
                })?;
                let task_id = value
                    .get("task_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        BotError::internal("corrupt task_create receipt: missing task_id")
                    })?;
                let sql = format!("SELECT {} FROM bot_tasks WHERE id = ?1", Self::TASK_COLUMNS);
                let record = tx
                    .query_row(&sql, params![task_id], Self::task_from_row)
                    .optional()?
                    .ok_or_else(|| {
                        BotError::not_found(format!(
                            "task {task_id} from the recorded create no longer exists"
                        ))
                    })?;
                tx.commit()?;
                return Ok((record, false));
            }
        }
        tx.execute(
            "INSERT INTO bot_tasks(id, bot_id, title, description, acceptance_json, state, \
             version, cancel_requested, reason, created_by, created_at, updated_at, started_at, \
             completed_at, workspace, workspace_kind, execution_session_source, \
             completion_json, execution_session_id) \
             VALUES (?1, ?2, ?3, ?4, ?5, 'planned', 1, 0, NULL, ?6, ?7, ?7, NULL, NULL, ?8, \
             ?9, ?10, NULL, ?11)",
            params![
                id.as_str(),
                bot_id.as_str(),
                title,
                description,
                acceptance_json,
                actor,
                now,
                workspace,
                workspace_kind.as_str(),
                execution_session_source,
                execution_session_id.map(SessionId::as_str)
            ],
        )?;
        if let Some(session) = execution_session_id {
            tx.execute(
                "UPDATE bot_tasks SET group_budget_json=(
                  SELECT s.budget_json FROM bot_group_conversation_members m
                  JOIN bot_group_conversations c ON c.id=m.conversation_id
                  JOIN bot_group_members gm ON gm.group_id=c.group_id AND gm.bot_id=m.bot_id AND gm.position>=0
                  LEFT JOIN bot_group_settings s ON s.group_id=c.group_id
                  WHERE m.session_id=?2 AND m.bot_id=?3 AND m.source_id=?4)
                WHERE id=?1",
                params![id.as_str(), session.as_str(), bot_id.as_str(),execution_session_source],
            )?;
            let (chain, depth, origin, automation) = super::automation_store::session_chain(
                &tx,
                session,
                execution_session_source,
                bot_id,
            )?;
            if let Some(run_id) = origin {
                tx.execute(
                    "UPDATE bot_tasks SET origin_run_id = ?2, origin_automation_id = ?3,
                     chain_json = ?4, chain_depth = ?5 WHERE id = ?1",
                    params![
                        id.as_str(),
                        run_id,
                        automation,
                        serde_json::json!(chain).to_string(),
                        depth
                    ],
                )?;
            }
        }
        tx.execute(
            "INSERT INTO bot_audit(bot_id, actor, action, detail_json, at) \
             VALUES (?1, ?2, 'task_created', ?3, ?4)",
            params![
                bot_id.as_str(),
                actor,
                serde_json::json!({"task_id": id, "title": title}).to_string(),
                now
            ],
        )?;
        if let Some((request_id, fingerprint)) = receipt {
            tx.execute(
                "INSERT INTO bot_commands(request_id, bot_id, action, request_fingerprint, \
                 actor, state, result_json, created_at, updated_at) \
                 VALUES (?1, ?2, 'task_create', ?3, ?4, 'completed', ?5, ?6, ?6)",
                params![
                    request_id,
                    bot_id.as_str(),
                    fingerprint,
                    actor,
                    serde_json::json!({"task_id": id}).to_string(),
                    now
                ],
            )?;
        }
        tx.commit()?;
        drop(conn);
        let record = self
            .task(&id)?
            .ok_or_else(|| BotError::internal("created task row disappeared"))?;
        Ok((record, true))
    }

    pub fn start_task(
        &self,
        id: &BotTaskId,
        expected_version: u64,
        session: Option<&SessionId>,
        actor: &str,
    ) -> Result<BotTaskRecord, BotError> {
        self.transition_task_with_session(
            id,
            expected_version,
            BotTaskState::Working,
            None,
            None,
            None,
            actor,
            "task_started",
            session,
        )
    }

    pub fn update_task(
        &self,
        id: &BotTaskId,
        expected_version: u64,
        update: &BotTaskUpdate,
        actor: &str,
    ) -> Result<BotTaskRecord, BotError> {
        let now = now_rfc3339();
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let current: Option<(i64, String, String, String)> = tx
            .query_row(
                "SELECT version, state, title, description FROM bot_tasks WHERE id = ?1",
                params![id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let Some((version, state, old_title, old_description)) = current else {
            return Err(BotError::not_found(format!("task {id} not found")));
        };
        if version as u64 != expected_version {
            return Err(BotError::conflict(
                format!(
                    "task {id} changed concurrently (expected version {expected_version}, current {version})"
                ),
                Some(version as u64),
            ));
        }
        if BotTaskState::parse(&state).is_some_and(BotTaskState::is_terminal) {
            return Err(BotError::blocked(format!(
                "task {id} is {state}; reopen it before editing"
            )));
        }
        let title = update.title.as_deref().unwrap_or(&old_title);
        let description = update.description.as_deref().unwrap_or(&old_description);
        let acceptance_json = match &update.acceptance {
            Some(acceptance) => serde_json::to_string(acceptance).map_err(|error| {
                BotError::internal(format!("serialize task acceptance: {error}"))
            })?,
            None => tx.query_row(
                "SELECT acceptance_json FROM bot_tasks WHERE id = ?1",
                params![id.as_str()],
                |row| row.get::<_, String>(0),
            )?,
        };
        tx.execute(
            "UPDATE bot_tasks SET title = ?2, description = ?3, acceptance_json = ?4, \
             version = version + 1, host_projection_base = NULL, updated_at = ?5 \
             WHERE id = ?1 AND version = ?6",
            params![
                id.as_str(),
                title,
                description,
                acceptance_json,
                now,
                version
            ],
        )?;
        tx.execute(
            "INSERT INTO bot_audit(bot_id, actor, action, detail_json, at) \
             SELECT bot_id, ?2, 'task_updated', ?3, ?4 FROM bot_tasks WHERE id = ?1",
            params![
                id.as_str(),
                actor,
                serde_json::json!({"task_id": id, "version": version + 1}).to_string(),
                now
            ],
        )?;
        tx.commit()?;
        drop(conn);
        self.task(id)?
            .ok_or_else(|| BotError::internal("updated task row disappeared"))
    }

    /// Compare-and-set a task state under an explicit expected version.
    #[allow(clippy::too_many_arguments)]
    pub fn transition_task(
        &self,
        id: &BotTaskId,
        expected_version: u64,
        to: BotTaskState,
        reason: Option<&str>,
        cancel_requested: Option<bool>,
        completion: Option<&BotTaskCompletionView>,
        actor: &str,
        action: &str,
    ) -> Result<BotTaskRecord, BotError> {
        self.transition_task_with_session(
            id,
            expected_version,
            to,
            reason,
            cancel_requested,
            completion,
            actor,
            action,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn transition_task_with_session(
        &self,
        id: &BotTaskId,
        expected_version: u64,
        to: BotTaskState,
        reason: Option<&str>,
        cancel_requested: Option<bool>,
        completion: Option<&BotTaskCompletionView>,
        actor: &str,
        action: &str,
        execution_session: Option<&SessionId>,
    ) -> Result<BotTaskRecord, BotError> {
        let now = now_rfc3339();
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let current: Option<(i64, String, Option<String>, Option<String>)> = tx
            .query_row(
                "SELECT version, state, started_at, completed_at FROM bot_tasks WHERE id = ?1",
                params![id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let Some((version, state, started_at, _completed_at)) = current else {
            return Err(BotError::not_found(format!("task {id} not found")));
        };
        if version as u64 != expected_version {
            return Err(BotError::conflict(
                format!(
                    "task {id} changed concurrently (expected version {expected_version}, current {version})"
                ),
                Some(version as u64),
            ));
        }
        let old_state = BotTaskState::parse(&state)
            .ok_or_else(|| BotError::internal(format!("task {id} has invalid state `{state}`")))?;
        if let Some(session) = execution_session {
            let claimed = tx.execute(
                "UPDATE bot_tasks SET execution_session_id = ?2, execution_session_source=?3 WHERE id = ?1 AND (execution_session_source IS NULL OR execution_session_source=?3)
                 AND (execution_session_id IS NULL OR execution_session_id = ?2)
                 AND (origin_run_id IS NULL OR EXISTS (
                    SELECT 1 FROM bot_automation_runs WHERE id = bot_tasks.origin_run_id AND session_id = ?2 AND session_source=?3
                 ))",
                params![id.as_str(), session.as_str(), self.source_id],
            )?;
            if claimed != 1 {
                return Err(BotError::conflict(
                    "task is owned by a different execution session",
                    Some(expected_version),
                ));
            }
        }
        let started =
            started_at.or_else(|| matches!(to, BotTaskState::Working).then(|| now.clone()));
        let completed = to.is_terminal().then(|| now.clone());
        let completion_json = match completion {
            Some(completion) => {
                let mut completion = completion.clone();
                completion.completed_at = now.clone();
                Some(serde_json::to_string(&completion).map_err(|error| {
                    BotError::internal(format!("serialize completion: {error}"))
                })?)
            }
            None => None,
        };
        tx.execute(
            "UPDATE bot_tasks SET state = ?2, reason = ?3, cancel_requested = \
             COALESCE(?4, cancel_requested), started_at = ?5, completed_at = ?6, \
             completion_json = ?7, version = version + 1, host_projection_base = NULL, \
             updated_at = ?8 WHERE id = ?1 AND version = ?9",
            params![
                id.as_str(),
                to.as_str(),
                reason,
                cancel_requested.map(i64::from),
                started,
                completed,
                completion_json,
                now,
                version
            ],
        )?;
        tx.execute(
            "INSERT INTO bot_audit(bot_id, actor, action, detail_json, at) \
             SELECT bot_id, ?2, ?3, ?4, ?5 FROM bot_tasks WHERE id = ?1",
            params![
                id.as_str(),
                actor,
                action,
                serde_json::json!({
                    "task_id": id,
                    "from": old_state.as_str(),
                    "to": to.as_str(),
                    "reason": reason,
                })
                .to_string(),
                now
            ],
        )?;
        if old_state != to {
            let bot_id: String = tx.query_row(
                "SELECT bot_id FROM bot_tasks WHERE id = ?1",
                params![id.as_str()],
                |row| row.get(0),
            )?;
            super::automation_store::append_task_state_event(
                &tx,
                id,
                &BotId::new(bot_id),
                old_state,
                to,
                reason,
                version as u64 + 1,
                &now,
            )?;
        }
        tx.commit()?;
        drop(conn);
        self.task(id)?
            .ok_or_else(|| BotError::internal("transitioned task row disappeared"))
    }

    /// Host-driven mechanical projection (worker presence changed). Never
    /// overrides a closed task; callers pass the already-validated target
    /// state. Returns the updated record when it actually changed.
    pub fn project_task_state(
        &self,
        id: &BotTaskId,
        to: BotTaskState,
        reason: Option<&str>,
    ) -> Result<Option<BotTaskRecord>, BotError> {
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let available = Self::project_task_in_transaction(&tx, id, |_| Some((to, reason)))?;
        tx.commit()?;
        drop(conn);
        if available { self.task(id) } else { Ok(None) }
    }

    /// Select the target under the same write lock as its triggering event.
    pub(super) fn project_task_in_transaction<'a>(
        tx: &rusqlite::Transaction<'_>,
        id: &BotTaskId,
        target: impl FnOnce(BotTaskState) -> Option<(BotTaskState, Option<&'a str>)>,
    ) -> Result<bool, BotError> {
        let now = now_rfc3339();
        let current: Option<(i64, String, Option<String>)> = tx
            .query_row(
                "SELECT version, state, started_at FROM bot_tasks WHERE id = ?1",
                params![id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((version, state, started_at)) = current else {
            return Ok(false);
        };
        let old_state = BotTaskState::parse(&state)
            .ok_or_else(|| BotError::internal(format!("task {id} has invalid state `{state}`")))?;
        let Some((to, reason)) = target(old_state) else {
            return Ok(false);
        };
        if old_state != to {
            if old_state.is_terminal() && to != BotTaskState::Done {
                return Ok(false);
            }
            let started =
                started_at.or_else(|| matches!(to, BotTaskState::Working).then(|| now.clone()));
            let completed = to.is_terminal().then(|| now.clone());
            tx.execute(
                "UPDATE bot_tasks SET state = ?2, reason = COALESCE(?3, reason), started_at = ?4, \
                 completed_at = COALESCE(?5, completed_at), version = version + 1, \
                 host_projection_base = COALESCE(host_projection_base, ?7), \
                 updated_at = ?6 WHERE id = ?1 AND version = ?7",
                params![
                    id.as_str(),
                    to.as_str(),
                    reason,
                    started,
                    completed,
                    now,
                    version
                ],
            )?;
            tx.execute(
                "INSERT INTO bot_audit(bot_id, actor, action, detail_json, at) \
                 SELECT bot_id, 'host', 'task_projected', ?2, ?3 FROM bot_tasks WHERE id = ?1",
                params![
                    id.as_str(),
                    serde_json::json!({
                        "task_id": id,
                        "from": old_state.as_str(),
                        "to": to.as_str(),
                        "reason": reason,
                    })
                    .to_string(),
                    now
                ],
            )?;
            let bot_id: String = tx.query_row(
                "SELECT bot_id FROM bot_tasks WHERE id = ?1",
                params![id.as_str()],
                |row| row.get(0),
            )?;
            super::automation_store::append_task_state_event(
                tx,
                id,
                &BotId::new(bot_id),
                old_state,
                to,
                reason,
                version as u64 + 1,
                &now,
            )?;
        }
        Ok(true)
    }

    // ---- Workers ----

    const WORKER_COLUMNS: &'static str = "id, bot_id, task_id, title, brief, session_id, \
        session_request_id, workspace_kind, workspace_path, workspace_branch, workspace_base_ref, \
        workspace_base_commit, workspace_repo, workspace_state, workspace_managed, \
        workspace_released_at, model, permission_mode, config_snapshot_json, read_only, \
        timeout_secs, state, version, attempt, cancel_requested, cancel_reason, takeover_by, \
        taken_over_at, dismissed, dismissed_reason, result_json, created_by, created_at, \
        updated_at, started_at, finished_at, create_request_id, create_fingerprint, session_source";

    fn worker_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<BotWorkerRecord> {
        let kind: String = row.get(7)?;
        let state: String = row.get(21)?;
        let mode: String = row.get(17)?;
        let config_json: String = row.get(18)?;
        let workspace_kind = BotWorkerWorkspaceKind::parse(&kind).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                kind.len(),
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::other("unknown worker workspace kind")),
            )
        })?;
        let state = BotWorkerState::parse(&state).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                state.len(),
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::other("unknown worker state")),
            )
        })?;
        let permission_mode = PermissionProfile::parse(&mode).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                mode.len(),
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::other("unknown permission mode")),
            )
        })?;
        let config_snapshot: BotConfig = serde_json::from_str(&config_json).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                config_json.len(),
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?;
        let result_json: Option<String> = row.get(30)?;
        let result = result_json
            .as_deref()
            .map(serde_json::from_str::<Value>)
            .transpose()
            .map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    kind.len(),
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
        let model: Option<String> = row.get(16)?;
        Ok(BotWorkerRecord {
            id: BotWorkerId::new(row.get::<_, String>(0)?),
            bot_id: BotId::new(row.get::<_, String>(1)?),
            task_id: BotTaskId::new(row.get::<_, String>(2)?),
            title: row.get(3)?,
            brief: row.get(4)?,
            session_id: row.get::<_, Option<String>>(5)?.map(SessionId::new),
            session_request_id: row.get(6)?,
            workspace_kind,
            workspace_path: row.get(8)?,
            workspace_branch: row.get(9)?,
            workspace_base_ref: row.get(10)?,
            workspace_base_commit: row.get(11)?,
            workspace_repo: row.get(12)?,
            workspace_state: row.get(13)?,
            workspace_managed: row.get::<_, i64>(14)? != 0,
            workspace_released_at: row.get(15)?,
            model: model.as_deref().and_then(ModelRef::parse),
            permission_mode,
            config_snapshot,
            read_only: row.get::<_, i64>(19)? != 0,
            timeout_secs: row.get::<_, Option<i64>>(20)?.map(|v| v.max(0) as u64),
            state,
            version: row.get::<_, i64>(22)? as u64,
            attempt: row.get::<_, i64>(23)? as u32,
            cancel_requested: row.get::<_, i64>(24)? != 0,
            cancel_reason: row.get(25)?,
            takeover_by: row.get(26)?,
            taken_over_at: row.get(27)?,
            dismissed: row.get::<_, i64>(28)? != 0,
            dismissed_reason: row.get(29)?,
            result,
            created_by: row.get(31)?,
            created_at: row.get(32)?,
            updated_at: row.get(33)?,
            started_at: row.get(34)?,
            finished_at: row.get(35)?,
            create_request_id: row.get(36)?,
            create_fingerprint: row.get(37)?,
            session_source: row.get(38)?,
        })
    }

    pub fn worker(&self, id: &BotWorkerId) -> Result<Option<BotWorkerRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!(
            "SELECT {} FROM bot_workers WHERE id = ?1",
            Self::WORKER_COLUMNS
        );
        conn.query_row(&sql, params![id.as_str()], Self::worker_from_row)
            .optional()
            .map_err(BotError::from)
    }

    // Older v3 rows can inherit the Task's durable source. Only if both
    // are absent can its fixed execution target resolve a local owner.
    const WORKER_SOURCE: &str = "AND (session_source=?2 OR (session_source IS NULL AND EXISTS (
        SELECT 1 FROM bot_tasks t WHERE t.id=bot_workers.task_id AND t.bot_id=bot_workers.bot_id
         AND (t.execution_session_source=?2 OR (t.execution_session_source IS NULL AND t.workspace IS ?3
          AND ((?3 IS NULL AND t.workspace_kind='projectless') OR (?3 IS NOT NULL AND t.workspace_kind='project')))))))";

    /// Only a local session can supply live interactions, tool results,
    /// cancellation targets or request ledger entries for this Worker.
    pub(crate) fn local_worker_session<'a>(
        &self,
        worker: &'a BotWorkerRecord,
    ) -> Result<Option<&'a SessionId>, BotError> {
        let Some(session) = worker.session_id.as_ref() else {
            return Ok(None);
        };
        let owned = match worker.session_source.as_deref() {
            Some(source) => source == self.source_id,
            None => self
                .worker_for_session(session)?
                .is_some_and(|local| local.id == worker.id),
        };
        Ok(owned.then_some(session))
    }

    pub fn worker_for_session(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<BotWorkerRecord>, BotError> {
        self.worker_for_session_at(session_id, &self.source_id, self.host_workspace.as_deref())
    }

    pub(crate) fn local_worker_sessions(
        &self,
        bot_id: &BotId,
    ) -> Result<std::collections::HashSet<SessionId>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare(&format!(
            "SELECT session_id FROM bot_workers WHERE bot_id=?1 AND session_id IS NOT NULL {}",
            Self::WORKER_SOURCE
        ))?;
        let rows = stmt.query_map(
            params![bot_id.as_str(), self.source_id, self.host_workspace],
            |row| row.get::<_, String>(0).map(SessionId::new),
        )?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub(crate) fn worker_for_session_at(
        &self,
        session_id: &SessionId,
        source: &str,
        workspace: Option<&str>,
    ) -> Result<Option<BotWorkerRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!(
            "SELECT {} FROM bot_workers WHERE session_id = ?1 {}",
            Self::WORKER_COLUMNS,
            Self::WORKER_SOURCE
        );
        conn.query_row(
            &sql,
            params![session_id.as_str(), source, workspace],
            Self::worker_from_row,
        )
        .optional()
        .map_err(BotError::from)
    }

    pub fn workers_for_bot(
        &self,
        bot_id: &BotId,
        task_id: Option<&BotTaskId>,
        include_closed: bool,
    ) -> Result<Vec<BotWorkerRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!(
            "SELECT {} FROM bot_workers WHERE bot_id = ?1 AND (?2 IS NULL OR task_id = ?2) \
             AND (?3 OR state IN ('created', 'preparing', 'running', 'waiting_user')) \
             ORDER BY created_at DESC, id",
            Self::WORKER_COLUMNS
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            params![
                bot_id.as_str(),
                task_id.map(BotTaskId::as_str),
                include_closed
            ],
            Self::worker_from_row,
        )?;
        rows.collect::<Result<Vec<_>, _>>().map_err(BotError::from)
    }

    /// Workers whose task was originated by one automation run. These
    /// sessions stay inside that run's budget until an explicit user takeover
    /// freezes their observed usage snapshot.
    pub fn automation_workers_for_run(
        &self,
        run_id: &str,
    ) -> Result<Vec<BotWorkerRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!(
            "SELECT {} FROM bot_workers w JOIN bot_tasks t ON w.task_id = t.id \
             WHERE t.origin_run_id = ?1 \
             ORDER BY w.created_at ASC, w.id ASC",
            Self::WORKER_COLUMNS
                .split(", ")
                .map(|column| format!("w.{column}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![run_id], Self::worker_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(BotError::from)
    }

    // Admission and insertion share the immediate transaction. Completed
    // receipts must be checked first, including when the last slot was used.
    fn check_run_capacity(conn: &rusqlite::Connection, task: &BotTaskId) -> Result<(), BotError> {
        let origin: Option<String> = conn.query_row(
            "SELECT origin_run_id FROM bot_tasks WHERE id = ?1",
            params![task.as_str()],
            |row| row.get(0),
        )?;
        let Some(run) = origin else { return Ok(()) };
        let active: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM bot_automation_runs WHERE id = ?1 AND cancel_requested = 0
             AND state IN ('running', 'waiting_approval', 'waiting_clarification', 'waiting_workers'))",
            params![run], |row| row.get(0))?;
        if !active {
            return Err(BotError::blocked(
                "automation is cancelled or no longer active",
            ));
        }
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM bot_workers w JOIN bot_tasks t ON w.task_id = t.id WHERE t.origin_run_id = ?1",
            params![run], |row| row.get(0))?;
        let limit = leveler_client_protocol::bot_automation::BOT_AUTOMATION_MAX_WORKERS_PER_RUN;
        if count as usize >= limit {
            return Err(BotError::blocked(format!(
                "automation run reached its cumulative Worker limit ({limit})"
            )));
        }
        Ok(())
    }

    pub fn automation_worker_usage_snapshot(
        &self,
        worker_id: &BotWorkerId,
    ) -> Result<Option<BotAutomationUsage>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.query_row(
            "SELECT requests, input_tokens, cached_input_tokens, output_tokens, reasoning_tokens, \
             estimated_tokens, unmeasured_requests, unknown_requests \
             FROM bot_automation_worker_usage WHERE worker_id = ?1",
            params![worker_id.as_str()],
            |row| {
                Ok(BotAutomationUsage {
                    requests: row.get::<_, i64>(0)?.max(0) as u64,
                    input_tokens: row.get::<_, i64>(1)?.max(0) as u64,
                    cached_input_tokens: row.get::<_, i64>(2)?.max(0) as u64,
                    output_tokens: row.get::<_, i64>(3)?.max(0) as u64,
                    reasoning_tokens: row.get::<_, i64>(4)?.max(0) as u64,
                    estimated_tokens: row.get::<_, i64>(5)?.max(0) as u64,
                    unmeasured_requests: row.get::<_, i64>(6)?.max(0) as u64,
                    unknown_requests: row.get::<_, i64>(7)?.max(0) as u64,
                })
            },
        )
        .optional()
        .map_err(BotError::from)
    }

    /// Attempts of this Worker that settled as `interrupted` or `unknown`: an
    /// in-flight model request may have been lost at the process boundary, so
    /// its token usage is unknown rather than zero. `until` excludes attempts
    /// after a frozen handoff boundary.
    pub fn worker_unknown_requests(
        &self,
        worker_id: &BotWorkerId,
        until: Option<&str>,
    ) -> Result<u64, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM bot_worker_attempts WHERE worker_id = ?1 \
             AND result_json IS NOT NULL \
             AND json_extract(result_json, '$.state') IN ('interrupted', 'unknown') \
             AND (?2 IS NULL OR settled_at IS NULL OR settled_at <= ?2)",
            params![worker_id.as_str(), until],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as u64)
    }

    /// Freeze the observed usage of a user-taken-over Worker at handoff. This
    /// is an attribution snapshot derived once from Runtime usage, not a
    /// second token ledger; earlier consumption stays attributed to the run
    /// and later consumption belongs to the user.
    pub fn record_automation_worker_usage_snapshot(
        &self,
        worker_id: &BotWorkerId,
        run_id: &str,
        usage: &BotAutomationUsage,
    ) -> Result<(), BotError> {
        let now = now_rfc3339();
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Usage is read from another database. A peer may have completed
        // deletion in the meantime, so bind this write to a surviving run.
        conn.execute(
            "INSERT INTO bot_automation_worker_usage(worker_id, run_id, requests, \
             input_tokens, cached_input_tokens, output_tokens, reasoning_tokens, \
             estimated_tokens, unmeasured_requests, unknown_requests, frozen_at) \
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11 \
             WHERE EXISTS (SELECT 1 FROM bot_automation_runs WHERE id = ?2) \
             ON CONFLICT(worker_id) DO NOTHING",
            params![
                worker_id.as_str(),
                run_id,
                usage.requests.min(i64::MAX as u64) as i64,
                usage.input_tokens.min(i64::MAX as u64) as i64,
                usage.cached_input_tokens.min(i64::MAX as u64) as i64,
                usage.output_tokens.min(i64::MAX as u64) as i64,
                usage.reasoning_tokens.min(i64::MAX as u64) as i64,
                usage.estimated_tokens.min(i64::MAX as u64) as i64,
                usage.unmeasured_requests.min(i64::MAX as u64) as i64,
                usage.unknown_requests.min(i64::MAX as u64) as i64,
                now,
            ],
        )?;
        Ok(())
    }

    pub fn workers_for_task(&self, task_id: &BotTaskId) -> Result<Vec<BotWorkerRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!(
            "SELECT {} FROM bot_workers WHERE task_id = ?1 ORDER BY created_at ASC, id",
            Self::WORKER_COLUMNS
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![task_id.as_str()], Self::worker_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(BotError::from)
    }

    pub fn active_workers_for_bot(&self, bot_id: &BotId) -> Result<Vec<BotWorkerRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!(
            "SELECT {} FROM bot_workers WHERE bot_id = ?1 \
             AND state IN ('created', 'preparing', 'running', 'waiting_user')",
            Self::WORKER_COLUMNS
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![bot_id.as_str()], Self::worker_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(BotError::from)
    }

    fn check_worker_concurrency(
        conn: &rusqlite::Connection,
        bot: &BotId,
        task: &BotTaskId,
    ) -> Result<(), BotError> {
        use leveler_client_protocol::bot_work::{
            BOT_WORKER_MAX_ACTIVE_GLOBAL, BOT_WORKER_MAX_ACTIVE_PER_BOT,
            BOT_WORKER_MAX_ACTIVE_PER_TASK,
        };
        let (global, owner, root): (usize, usize, usize) = conn.query_row(
            "SELECT count(*),count(*) FILTER(WHERE bot_id=?1),count(*) FILTER(WHERE task_id=?2)
               FROM bot_workers WHERE state IN ('created','preparing','running','waiting_user')",
            params![bot.as_str(), task.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if global >= BOT_WORKER_MAX_ACTIVE_GLOBAL
            || owner >= BOT_WORKER_MAX_ACTIVE_PER_BOT
            || root >= BOT_WORKER_MAX_ACTIVE_PER_TASK
        {
            return Err(BotError::blocked(format!(
                "Worker concurrency limit reached (Bot {owner}/{BOT_WORKER_MAX_ACTIVE_PER_BOT}, task {root}/{BOT_WORKER_MAX_ACTIVE_PER_TASK}, host {global}/{BOT_WORKER_MAX_ACTIVE_GLOBAL}); wait for a Worker to settle or cancel one first"
            )));
        }
        Ok(())
    }

    pub fn has_active_shared_worker(&self, bot_id: &BotId) -> Result<bool, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM bot_workers WHERE bot_id = ?1 AND workspace_kind = 'shared' \
             AND state IN ('created', 'preparing', 'running', 'waiting_user')",
            params![bot_id.as_str()],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    /// Look up a Worker create receipt without side effects. Validates the
    /// same action/actor/payload binding as the transactional insert.
    pub fn lookup_worker_create_receipt(
        &self,
        request_id: &str,
        actor: &str,
        fingerprint: &str,
    ) -> Result<Option<(BotWorkerRecord, bool)>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let existing: Option<(String, Option<String>, Option<String>, String, String)> = conn
            .query_row(
                "SELECT action, request_fingerprint, actor, state, result_json \
                 FROM bot_commands WHERE request_id = ?1",
                params![request_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((action, stored_fingerprint, stored_actor, state, result_json)) = existing else {
            return Ok(None);
        };
        if action != "worker_create"
            || stored_fingerprint.as_deref() != Some(fingerprint)
            || stored_actor.as_deref() != Some(actor)
        {
            return Err(BotError::conflict(
                format!(
                    "command id {request_id} is already bound to a different Bot operation or payload"
                ),
                None,
            ));
        }
        let value: Value = serde_json::from_str(&result_json).map_err(|error| {
            BotError::internal(format!("corrupt worker_create receipt: {error}"))
        })?;
        let worker_id = value
            .get("worker_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                BotError::internal("corrupt worker_create receipt: missing worker_id")
            })?;
        drop(conn);
        let record = self.worker(&BotWorkerId::new(worker_id))?.ok_or_else(|| {
            BotError::not_found(format!(
                "worker {worker_id} from the recorded create no longer exists"
            ))
        })?;
        Ok(Some((record, state == "completed")))
    }

    /// Insert a Worker intent and bind `request_id` to its id in the same
    /// transaction. On replay, validate the binding and return the recorded
    /// Worker (its durable state tells the caller which recovery step runs).
    pub(crate) fn insert_worker_with_receipt(
        &self,
        new: &NewBotWorker,
        delegation: Option<&super::groups::Delegation>,
        receipt: Option<(&str, &str)>,
    ) -> Result<(BotWorkerRecord, bool), BotError> {
        let now = now_rfc3339();
        let config_json = serde_json::to_string(&new.config_snapshot)
            .map_err(|error| BotError::internal(format!("serialize worker config: {error}")))?;
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some((request_id, fingerprint)) = receipt {
            let existing: Option<(String, Option<String>, Option<String>, String)> = tx
                .query_row(
                    "SELECT action, request_fingerprint, actor, result_json \
                     FROM bot_commands WHERE request_id = ?1",
                    params![request_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()?;
            if let Some((action, stored_fingerprint, stored_actor, result_json)) = existing {
                if action != "worker_create"
                    || stored_fingerprint.as_deref() != Some(fingerprint)
                    || stored_actor.as_deref() != Some(new.created_by.as_str())
                {
                    return Err(BotError::conflict(
                        format!(
                            "command id {request_id} is already bound to a different Bot operation or payload"
                        ),
                        None,
                    ));
                }
                let value: Value = serde_json::from_str(&result_json).map_err(|error| {
                    BotError::internal(format!("corrupt worker_create receipt: {error}"))
                })?;
                let worker_id =
                    value
                        .get("worker_id")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            BotError::internal("corrupt worker_create receipt: missing worker_id")
                        })?;
                let sql = format!(
                    "SELECT {} FROM bot_workers WHERE id = ?1",
                    Self::WORKER_COLUMNS
                );
                let record = tx
                    .query_row(&sql, params![worker_id], Self::worker_from_row)
                    .optional()?
                    .ok_or_else(|| {
                        BotError::not_found(format!(
                            "worker {worker_id} from the recorded create no longer exists"
                        ))
                    })?;
                tx.commit()?;
                return Ok((record, false));
            }
        }
        Self::check_run_capacity(&tx, &new.task_id)?;
        Self::check_group_capacity(&tx, &new.task_id, None)?;
        Self::check_worker_concurrency(&tx, &new.bot_id, &new.task_id)?;
        tx.execute(
            "INSERT INTO bot_workers(id, bot_id, task_id, title, brief, session_id, \
             session_request_id, workspace_kind, workspace_path, workspace_branch, \
             workspace_base_ref, workspace_base_commit, workspace_repo, workspace_state, \
             workspace_managed, workspace_released_at, model, permission_mode, \
             config_snapshot_json, read_only, timeout_secs, state, version, attempt, \
             cancel_requested, cancel_reason, takeover_by, taken_over_at, dismissed, \
             dismissed_reason, result_json, created_by, created_at, updated_at, started_at, \
             finished_at, create_request_id, create_fingerprint) \
             VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 'pending', ?13, NULL, \
             ?14, ?15, ?16, ?17, ?18, 'created', 1, 0, 0, NULL, NULL, NULL, 0, NULL, NULL, ?19, \
             ?20, ?20, NULL, NULL, ?21, ?22)",
            params![
                new.id.as_str(),
                new.bot_id.as_str(),
                new.task_id.as_str(),
                new.title,
                new.brief,
                new.session_request_id,
                new.workspace_kind.as_str(),
                new.workspace_path,
                new.workspace_branch,
                new.workspace_base_ref,
                new.workspace_base_commit,
                new.workspace_repo,
                i64::from(new.workspace_managed),
                new.model.as_ref().map(ToString::to_string),
                new.permission_mode.as_str(),
                config_json,
                i64::from(new.read_only),
                new.timeout_secs.map(optional_usize),
                new.created_by,
                now,
                new.create_request_id,
                new.create_fingerprint
            ],
        )?;
        if let Some(delegation) = delegation {
            delegation.record(&tx, new)?;
        }
        tx.execute(
            "INSERT INTO bot_audit(bot_id, actor, action, detail_json, at) \
             VALUES (?1, ?2, 'worker_created', ?3, ?4)",
            params![
                new.bot_id.as_str(),
                new.created_by,
                serde_json::json!({
                    "worker_id": new.id,
                    "task_id": new.task_id,
                    "workspace_kind": new.workspace_kind.as_str(),
                    "workspace_path": new.workspace_path,
                })
                .to_string(),
                now
            ],
        )?;
        if let Some((request_id, fingerprint)) = receipt {
            tx.execute(
                "INSERT INTO bot_commands(request_id, bot_id, action, request_fingerprint, \
                 actor, state, result_json, created_at, updated_at) \
                 VALUES (?1, ?2, 'worker_create', ?3, ?4, 'pending', ?5, ?6, ?6)",
                params![
                    request_id,
                    new.bot_id.as_str(),
                    fingerprint,
                    new.created_by,
                    serde_json::json!({"worker_id": new.id}).to_string(),
                    now
                ],
            )?;
        }
        tx.commit()?;
        drop(conn);
        let record = self
            .worker(&new.id)?
            .ok_or_else(|| BotError::internal("created worker row disappeared"))?;
        Ok((record, true))
    }

    /// Mark the Worker create command complete once creation reached a
    /// durable outcome (running or terminal).
    pub fn complete_worker_create_command(
        &self,
        request_id: &str,
        actor: &str,
        fingerprint: &str,
        worker_id: &BotWorkerId,
        outcome: &str,
    ) -> Result<(), BotError> {
        let now = now_rfc3339();
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed = conn.execute(
            "UPDATE bot_commands SET state = 'completed', result_json = ?2, updated_at = ?3 \
             WHERE request_id = ?1 AND action = 'worker_create' AND actor = ?4 \
             AND request_fingerprint = ?5",
            params![
                request_id,
                serde_json::json!({"worker_id": worker_id, "outcome": outcome}).to_string(),
                now,
                actor,
                fingerprint
            ],
        )?;
        if changed == 0 {
            return Err(BotError::conflict(
                format!("worker create command {request_id} changed before completion"),
                None,
            ));
        }
        Ok(())
    }

    /// Generic guarded field update used by creation/recovery/completion
    /// steps. `expected_states` are the stored states the caller accepts; a
    /// mismatch refuses instead of silently overwriting a concurrent or
    /// already-settled transition.
    pub fn update_worker(
        &self,
        id: &BotWorkerId,
        expected_version: Option<u64>,
        guard_visible: bool,
        patch: &WorkerPatch,
        audit: Option<(&str, &str, &str)>,
    ) -> Result<BotWorkerRecord, BotError> {
        let now = now_rfc3339();
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let current: Option<(i64, String, Option<String>, Option<String>, u32, i64)> = tx
            .query_row(
                "SELECT version, state, started_at, finished_at, attempt, cancel_requested \
                 FROM bot_workers WHERE id = ?1",
                params![id.as_str()],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((version, state, started_at, finished_at, attempt, cancel_requested)) = current
        else {
            return Err(BotError::not_found(format!("worker {id} not found")));
        };
        if let Some(expected) = expected_version
            && version as u64 != expected
        {
            return Err(BotError::conflict(
                format!(
                    "worker {id} changed concurrently (expected version {expected}, current {version})"
                ),
                Some(version as u64),
            ));
        }
        let old_state = BotWorkerState::parse(&state).ok_or_else(|| {
            BotError::internal(format!("worker {id} has invalid state `{state}`"))
        })?;
        if guard_visible
            && !patch
                .expected_states
                .as_ref()
                .is_some_and(|states| states.contains(&old_state))
        {
            return Err(BotError::conflict(
                format!(
                    "worker {id} is {} (version {version}); this transition is no longer valid",
                    old_state.as_str()
                ),
                Some(version as u64),
            ));
        }
        let next_state = patch.state.unwrap_or(old_state);
        if old_state.is_settled() && next_state.is_active() {
            let (bot, task): (String, String) = tx.query_row(
                "SELECT bot_id,task_id FROM bot_workers WHERE id=?1",
                [id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            Self::check_worker_concurrency(&tx, &BotId::new(bot), &BotTaskId::new(task))?;
        }
        let next_started = patch
            .started
            .then(|| started_at.clone().unwrap_or_else(|| now.clone()))
            .or(started_at);
        let next_finished = if patch.clear_finished {
            None
        } else if patch.finished {
            Some(now.clone())
        } else {
            finished_at
        };
        let next_attempt = if let Some(intent) = &patch.attempt {
            let next = attempt
                .checked_add(1)
                .ok_or_else(|| BotError::blocked("Worker attempt count exhausted"))?;
            Self::prepare_worker_attempt(&tx, id, next, intent)?;
            next
        } else {
            attempt
        };
        let next_cancel = patch
            .cancel_requested
            .map(i64::from)
            .unwrap_or(cancel_requested);
        let next_takeover = match &patch.takeover {
            Some(Some(value)) => Some(value.clone()),
            Some(None) => None,
            None => tx.query_row(
                "SELECT takeover_by FROM bot_workers WHERE id = ?1",
                params![id.as_str()],
                |row| row.get::<_, Option<String>>(0),
            )?,
        };
        let next_taken_over_at = match &patch.takeover {
            Some(Some(_)) => Some(now.clone()),
            Some(None) => None,
            None => tx.query_row(
                "SELECT taken_over_at FROM bot_workers WHERE id = ?1",
                params![id.as_str()],
                |row| row.get::<_, Option<String>>(0),
            )?,
        };
        tx.execute(
            "UPDATE bot_workers SET state = ?2, version = version + 1, updated_at = ?3, \
             started_at = ?4, finished_at = ?5, attempt = ?6, cancel_requested = ?7, \
             cancel_reason = CASE WHEN ?22 THEN NULL ELSE COALESCE(?8, cancel_reason) END, \
             takeover_by = ?9, taken_over_at = ?10, dismissed = COALESCE(?11, dismissed), \
             dismissed_reason = COALESCE(?12, dismissed_reason), \
             result_json = COALESCE(?13, result_json), \
             workspace_state = COALESCE(?14, workspace_state), \
             workspace_released_at = COALESCE(?15, workspace_released_at), \
             session_id = COALESCE(?16, session_id), session_source=CASE WHEN ?16 IS NOT NULL THEN ?23 ELSE session_source END, \
             workspace_branch = COALESCE(?17, workspace_branch), \
             workspace_base_commit = COALESCE(?18, workspace_base_commit), \
             workspace_repo = COALESCE(?19, workspace_repo), \
             workspace_managed = COALESCE(?21, workspace_managed) \
             WHERE id = ?1 AND version = ?20",
            params![
                id.as_str(),
                next_state.as_str(),
                now,
                next_started,
                next_finished,
                i64::from(next_attempt),
                next_cancel,
                patch.cancel_reason,
                next_takeover,
                next_taken_over_at,
                patch.dismissed.map(i64::from),
                patch.dismissed_reason,
                patch.result_json,
                patch.workspace_state,
                patch.workspace_released_at,
                patch.session_id.as_ref().map(SessionId::as_str),
                patch.workspace_branch,
                patch.workspace_base_commit,
                patch.workspace_repo,
                version,
                patch.workspace_managed.map(i64::from),
                i64::from(patch.clear_cancel_reason),self.source_id,
            ],
        )?;
        if patch.takeover.as_ref().is_some_and(Option::is_some) && old_state.is_settled() {
            tx.execute("UPDATE bot_workers SET group_usage_until=coalesce(group_usage_until,?2) WHERE id=?1
             AND task_id IN (SELECT id FROM bot_tasks WHERE group_budget_json IS NOT NULL)",params![id.as_str(),now])?;
        }
        if let Some((actor, action, detail)) = audit {
            tx.execute(
                "INSERT INTO bot_audit(bot_id, actor, action, detail_json, at) \
                 SELECT bot_id, ?2, ?3, ?4, ?5 FROM bot_workers WHERE id = ?1",
                params![
                    id.as_str(),
                    actor,
                    action,
                    serde_json::json!({
                        "worker_id": id,
                        "from": old_state.as_str(),
                        "to": next_state.as_str(),
                        "detail": detail,
                    })
                    .to_string(),
                    now
                ],
            )?;
        }
        tx.commit()?;
        drop(conn);
        self.worker(id)?
            .ok_or_else(|| BotError::internal("updated worker row disappeared"))
    }

    /// Record a settled Worker state exactly once. A duplicate settlement for
    /// the same Worker/attempt returns the stored record unchanged so repeated
    /// events or reconciliation passes never advance it again.
    pub fn settle_worker(
        &self,
        id: &BotWorkerId,
        attempt: u32,
        state: BotWorkerState,
        result_json: &Value,
        error: Option<&str>,
    ) -> Result<(BotWorkerRecord, bool), BotError> {
        let now = now_rfc3339();
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let current: Option<(i64, String, u32, bool)> = tx
            .query_row(
                "SELECT version, state, attempt, dismissed FROM bot_workers WHERE id = ?1",
                params![id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let Some((version, stored_state, stored_attempt, _dismissed)) = current else {
            return Err(BotError::not_found(format!("worker {id} not found")));
        };
        let old_state = BotWorkerState::parse(&stored_state).ok_or_else(|| {
            BotError::internal(format!("worker {id} has invalid state `{stored_state}`"))
        })?;
        if old_state.is_settled() && stored_attempt == attempt {
            tx.commit()?;
            drop(conn);
            let record = self
                .worker(id)?
                .ok_or_else(|| BotError::internal("worker row disappeared"))?;
            return Ok((record, false));
        }
        if stored_attempt != attempt {
            return Err(BotError::conflict(
                format!(
                    "worker {id} attempt changed concurrently (settling attempt {attempt}, stored {stored_attempt})"
                ),
                Some(version as u64),
            ));
        }
        tx.execute(
            "UPDATE bot_workers SET state = ?2, result_json = ?3, version = version + 1, \
             group_usage_until = CASE WHEN takeover_by IS NOT NULL AND task_id IN
                (SELECT id FROM bot_tasks WHERE group_budget_json IS NOT NULL) THEN coalesce(group_usage_until,?4)
                ELSE group_usage_until END,
             updated_at = ?4, started_at = COALESCE(started_at, ?4), finished_at = ?4 \
             WHERE id = ?1 AND version = ?5",
            params![
                id.as_str(),
                state.as_str(),
                result_json.to_string(),
                now,
                version
            ],
        )?;
        tx.execute(
            "INSERT INTO bot_audit(bot_id, actor, action, detail_json, at) \
             SELECT bot_id, 'host', 'worker_settled', ?2, ?3 FROM bot_workers WHERE id = ?1",
            params![
                id.as_str(),
                serde_json::json!({
                    "worker_id": id,
                    "attempt": attempt,
                    "from": old_state.as_str(),
                    "to": state.as_str(),
                    "error": error,
                })
                .to_string(),
                now
            ],
        )?;
        tx.commit()?;
        drop(conn);
        let record = self
            .worker(id)?
            .ok_or_else(|| BotError::internal("settled worker row disappeared"))?;
        Ok((record, true))
    }

    // ---- Attempts ----

    fn attempt_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<BotWorkerAttemptRecord> {
        Ok(BotWorkerAttemptRecord {
            attempt_id: row.get(0)?,
            worker_id: BotWorkerId::new(row.get::<_, String>(1)?),
            attempt: row.get::<_, i64>(2)? as u32,
            request_id: row.get(3)?,
            state: row.get(4)?,
            baseline_sequence: row.get(6)?,
            baseline_turn_ordinal: row.get(7)?,
            turn_ordinal: row.get(8)?,
            baseline_message_count: row.get::<_, Option<i64>>(9)?.map(|v| v.max(0) as u64),
            instruction: row.get(10)?,
            submitted_at: row.get(11)?,
        })
    }

    pub fn worker_attempt(
        &self,
        attempt_id: &str,
    ) -> Result<Option<BotWorkerAttemptRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.query_row(
            "SELECT attempt_id, worker_id, attempt, request_id, state, outcome, baseline_sequence, \
             baseline_turn_ordinal, turn_ordinal, baseline_message_count, instruction, \
             submitted_at, settled_at, error, result_json \
             FROM bot_worker_attempts WHERE attempt_id = ?1",
            params![attempt_id],
            Self::attempt_from_row,
        )
        .optional()
        .map_err(BotError::from)
    }
    /// Commit the instruction and Worker transition in one transaction.
    /// A prepared row left by an older build can only be adopted by the
    /// original request. An unrelated continuation must not inherit it.
    fn prepare_worker_attempt(
        tx: &rusqlite::Transaction<'_>,
        worker_id: &BotWorkerId,
        attempt: u32,
        intent: &WorkerAttemptIntent,
    ) -> Result<(), BotError> {
        let attempt_id = format!("{worker_id}-a{attempt}");
        let request_id = format!("bot-worker-submit-{attempt_id}");
        let existing: Option<bool> = tx
            .query_row(
                "SELECT worker_id=?2 AND attempt=?3 AND request_id=?4 AND state='prepared'
                        AND instruction IS ?5 AND command_request_id IS ?6
                 FROM bot_worker_attempts WHERE attempt_id=?1",
                params![
                    attempt_id,
                    worker_id.as_str(),
                    attempt,
                    request_id,
                    intent.instruction,
                    intent.command_request_id
                ],
                |row| row.get(0),
            )
            .optional()?;
        match existing {
            Some(true) => return Ok(()),
            Some(false) => {
                return Err(BotError::conflict(
                    "a different request already reserved this Worker attempt",
                    None,
                ));
            }
            None => {}
        }
        if attempt > 1 {
            let (task, controlled): (String, bool) = tx.query_row(
                "SELECT task_id,takeover_by IS NOT NULL FROM bot_workers WHERE id=?1",
                params![worker_id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            if !controlled {
                Self::check_group_capacity(tx, &BotTaskId::new(task), Some(worker_id))?;
            }
        }
        tx.execute(
            "INSERT INTO bot_worker_attempts(attempt_id, worker_id, attempt, request_id, state,
             baseline_message_count, instruction, command_request_id)
             VALUES (?1, ?2, ?3, ?4, 'prepared', ?5, ?6, ?7)",
            params![
                attempt_id,
                worker_id.as_str(),
                attempt,
                request_id,
                i64::try_from(intent.baseline_message_count).unwrap_or(i64::MAX),
                intent.instruction,
                intent.command_request_id,
            ],
        )?;
        Ok(())
    }

    pub fn worker_attempt_for_command(
        &self,
        worker_id: &BotWorkerId,
        command_request_id: &str,
    ) -> Result<Option<BotWorkerAttemptRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.query_row(
            "SELECT attempt_id, worker_id, attempt, request_id, state, outcome, baseline_sequence, \
             baseline_turn_ordinal, turn_ordinal, baseline_message_count, instruction, \
             submitted_at, settled_at, error, result_json \
             FROM bot_worker_attempts WHERE worker_id = ?1 AND command_request_id = ?2 \
             ORDER BY attempt ASC LIMIT 1",
            params![worker_id.as_str(), command_request_id],
            Self::attempt_from_row,
        )
        .optional()
        .map_err(BotError::from)
    }

    pub fn update_worker_attempt(
        &self,
        attempt_id: &str,
        state: &str,
        baseline_sequence: Option<i64>,
        turn_ordinal: Option<i64>,
        submitted: bool,
        error: Option<&str>,
    ) -> Result<BotWorkerAttemptRecord, BotError> {
        let now = now_rfc3339();
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute(
            "UPDATE bot_worker_attempts SET state = ?2, \
             baseline_sequence = COALESCE(?3, baseline_sequence), \
             turn_ordinal = COALESCE(?4, turn_ordinal), \
             submitted_at = CASE WHEN ?5 THEN COALESCE(submitted_at, ?6) ELSE submitted_at END, \
             error = COALESCE(?7, error) \
             WHERE attempt_id = ?1",
            params![
                attempt_id,
                state,
                baseline_sequence,
                turn_ordinal,
                submitted,
                now,
                error
            ],
        )?;
        drop(conn);
        self.worker_attempt(attempt_id)?
            .ok_or_else(|| BotError::not_found(format!("attempt {attempt_id} not found")))
    }

    /// Persist delivery baselines before any turn-submission side effect.
    pub fn record_worker_attempt_baseline(
        &self,
        attempt_id: &str,
        baseline_sequence: i64,
        baseline_turn_ordinal: Option<i64>,
        baseline_message_count: u64,
    ) -> Result<BotWorkerAttemptRecord, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute(
            "UPDATE bot_worker_attempts SET baseline_sequence = ?2, \
             baseline_turn_ordinal = ?3, baseline_message_count = ?4 \
             WHERE attempt_id = ?1 AND state = 'prepared'",
            params![
                attempt_id,
                baseline_sequence,
                baseline_turn_ordinal,
                i64::try_from(baseline_message_count).unwrap_or(i64::MAX)
            ],
        )?;
        drop(conn);
        self.worker_attempt(attempt_id)?
            .ok_or_else(|| BotError::not_found(format!("attempt {attempt_id} not found")))
    }

    /// Mark an admitted attempt running with the turn ordinal it owns.
    pub fn mark_worker_attempt_running(
        &self,
        attempt_id: &str,
        turn_ordinal: i64,
    ) -> Result<BotWorkerAttemptRecord, BotError> {
        let now = now_rfc3339();
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute(
            "UPDATE bot_worker_attempts SET state = 'running', turn_ordinal = ?2, \
             submitted_at = COALESCE(submitted_at, ?3) WHERE attempt_id = ?1",
            params![attempt_id, turn_ordinal, now],
        )?;
        drop(conn);
        self.worker_attempt(attempt_id)?
            .ok_or_else(|| BotError::not_found(format!("attempt {attempt_id} not found")))
    }

    /// Settle one attempt exactly once. A repeated settlement leaves the
    /// first record untouched.
    pub fn settle_worker_attempt(
        &self,
        attempt_id: &str,
        state: &str,
        outcome: Option<&str>,
        error: Option<&str>,
        result: Option<&Value>,
    ) -> Result<Option<BotWorkerAttemptRecord>, BotError> {
        let now = now_rfc3339();
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute(
            "UPDATE bot_worker_attempts SET state = ?2, outcome = COALESCE(?3, outcome), \
             error = COALESCE(?4, error), result_json = COALESCE(?5, result_json), \
             settled_at = COALESCE(settled_at, ?6) \
             WHERE attempt_id = ?1",
            params![
                attempt_id,
                state,
                outcome,
                error,
                result.map(Value::to_string),
                now
            ],
        )?;
        drop(conn);
        self.worker_attempt(attempt_id)
    }

    // ---- Internal events ----

    pub fn enqueue_event(
        &self,
        id: &str,
        bot_id: &BotId,
        task_id: &BotTaskId,
        worker_id: Option<&BotWorkerId>,
        attempt_id: Option<&str>,
        kind: &str,
        payload: &Value,
    ) -> Result<bool, BotError> {
        let now = now_rfc3339();
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let inserted = conn.execute(
            "INSERT INTO bot_events(id, bot_id, task_id, worker_id, attempt_id, kind, \
             payload_json, state, delivery_request_id, created_at, updated_at, delivered_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'pending', NULL, ?8, ?8, NULL) \
             ON CONFLICT(id) DO NOTHING",
            params![
                id,
                bot_id.as_str(),
                task_id.as_str(),
                worker_id.map(BotWorkerId::as_str),
                attempt_id,
                kind,
                payload.to_string(),
                now
            ],
        )?;
        // The same event fact enters the R3 inbox. A failure to mirror must
        // not undo the wake queue row, but it is logged rather than hidden.
        if let Err(error) = super::automation_store::append_wake_event_mirror(
            &conn, id, bot_id, task_id, worker_id, kind, payload,
        ) {
            tracing::warn!(%error, event = %id, "could not mirror Bot event into the event inbox");
        }
        Ok(inserted > 0)
    }

    /// The task's immutable target also scopes model tools and wake delivery.
    /// SQL callers bind this Host's workspace and source as ?1 and ?2.
    pub(super) const LOCAL_TASK_TARGET: &str = "
        t.workspace IS ?1
        AND t.workspace_kind=CASE WHEN ?1 IS NULL THEN 'projectless' ELSE 'project' END
        AND (t.execution_session_source IS NULL OR t.execution_session_source=?2)";

    /// Older Hosts may have grouped events from several projects in one
    /// delivery. Apply the same check at discovery, claim and settlement.
    fn local_wake_target() -> String {
        format!(
            "EXISTS (SELECT 1 FROM bot_tasks t
            WHERE t.id=bot_events.task_id AND t.bot_id=bot_events.bot_id AND {})",
            Self::LOCAL_TASK_TARGET
        )
    }

    /// A Bot can have simultaneous work on several Hosts. Filter each event
    /// before selecting a wake session or recovering a previous delivery.
    /// CLI tasks without a bound session still have a fixed execution target.
    pub fn pending_events_for_bot(&self, bot_id: &BotId) -> Result<Vec<BotEventRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = now_rfc3339();
        let mut stmt = conn.prepare(&format!(
            "SELECT id, bot_id, task_id, worker_id, attempt_id, kind, payload_json, state,
             delivery_request_id, created_at, updated_at, delivered_at
             FROM bot_events WHERE {} AND bot_id = ?3 AND state IN ('pending', 'delivering')
             AND (next_attempt_at IS NULL OR next_attempt_at <= ?4)
             ORDER BY created_at ASC, id",
            Self::local_wake_target()
        ))?;
        let rows = stmt.query_map(
            params![self.host_workspace, self.source_id, bot_id.as_str(), now],
            Self::event_from_row,
        )?;
        rows.collect::<Result<Vec<_>, _>>().map_err(BotError::from)
    }

    /// Active non-automation group tasks that carry an explicit business
    /// budget. The work driver observes these continuously (even without any
    /// Worker) and installs a session watcher for their bound group session.
    pub fn active_group_budget_tasks(&self) -> Result<Vec<BotTaskRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!(
            "SELECT {} FROM bot_tasks WHERE origin_run_id IS NULL \
             AND group_budget_json IS NOT NULL AND execution_session_id IS NOT NULL \
             AND state NOT IN ('done','failed','cancelled') ORDER BY created_at, id",
            Self::TASK_COLUMNS
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], Self::task_from_row)?;
        let mut tasks = Vec::new();
        for row in rows {
            tasks.push(row?);
        }
        Ok(tasks)
    }

    pub fn pending_event_bots(&self) -> Result<Vec<BotId>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = now_rfc3339();
        let mut stmt = conn.prepare(&format!(
            "SELECT DISTINCT bot_id FROM bot_events WHERE {}
             AND state IN ('pending', 'delivering')
             AND (next_attempt_at IS NULL OR next_attempt_at <= ?3)",
            Self::local_wake_target()
        ))?;
        let rows = stmt.query_map(params![self.host_workspace, self.source_id, now], |row| {
            row.get::<_, String>(0)
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(BotId::new(row?));
        }
        Ok(out)
    }

    fn event_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<BotEventRecord> {
        let payload_json: String = row.get(6)?;
        let payload: Value = serde_json::from_str(&payload_json).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                payload_json.len(),
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?;
        Ok(BotEventRecord {
            id: row.get(0)?,
            task_id: BotTaskId::new(row.get::<_, String>(2)?),
            worker_id: row.get::<_, Option<String>>(3)?.map(BotWorkerId::new),
            kind: row.get(5)?,
            payload,
            state: row.get(7)?,
            delivery_request_id: row.get(8)?,
        })
    }

    /// Move pending events to `delivering` under one delivery request identity.
    /// Returns false when another delivery already owns any of them.
    pub fn claim_event_delivery(&self, ids: &[String], request_id: &str) -> Result<bool, BotError> {
        if ids.is_empty() {
            return Ok(false);
        }
        let now = now_rfc3339();
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut changed = 0usize;
        let sql = format!(
                "UPDATE bot_events SET state = 'delivering', delivery_request_id = ?4,
                 updated_at = ?5 WHERE {} AND id = ?3 AND state = 'pending' AND NOT EXISTS (
                  SELECT 1 FROM bot_workers w JOIN bot_tasks t ON t.id=w.task_id
                  JOIN bot_group_conversation_members cm ON cm.session_id=t.execution_session_id AND cm.source_id=t.execution_session_source AND cm.bot_id=t.bot_id
                  JOIN bot_group_conversations c ON c.id=cm.conversation_id
                  JOIN bot_group_members m ON m.group_id=c.group_id AND m.bot_id=cm.bot_id
                  WHERE w.id=bot_events.worker_id AND (w.takeover_by IS NOT NULL
                  OR t.cancel_requested=1 OR t.group_exhausted_at IS NOT NULL OR m.position<0))",
                Self::local_wake_target()
        );
        for id in ids {
            changed += tx.execute(
                &sql,
                params![self.host_workspace, self.source_id, id, request_id, now],
            )?;
        }
        if changed != ids.len() {
            tx.rollback()?;
            return Ok(false);
        }
        tx.commit()?;
        Ok(true)
    }

    pub fn mark_events_delivered(&self, request_id: &str) -> Result<usize, BotError> {
        let now = now_rfc3339();
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed = conn.execute(
            &format!(
                "UPDATE bot_events SET state = 'delivered', delivered_at = ?4, updated_at = ?4
                 WHERE {} AND delivery_request_id = ?3 AND state = 'delivering'",
                Self::local_wake_target()
            ),
            params![self.host_workspace, self.source_id, request_id, now],
        )?;
        Ok(changed)
    }

    pub fn reset_events_pending(
        &self,
        ids: &[String],
        request_id: &str,
    ) -> Result<usize, BotError> {
        let now = now_rfc3339();
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut changed = 0;
        for id in ids {
            changed += conn.execute(
                "UPDATE bot_events SET state = 'pending', delivery_request_id = NULL, \
                 updated_at = ?3 WHERE id = ?1 AND delivery_request_id = ?2 AND state = 'delivering'",
                params![id, request_id, now],
            )?;
        }
        Ok(changed)
    }
    pub fn ignore_events_for_task(&self, task_id: &BotTaskId) -> Result<usize, BotError> {
        let now = now_rfc3339();
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed = conn.execute(
            "UPDATE bot_events SET state = 'ignored', updated_at = ?2 \
             WHERE task_id = ?1 AND state IN ('pending', 'delivering')",
            params![task_id.as_str(), now],
        )?;
        Ok(changed)
    }
    /// Drive Workers strictly by their Task's fixed project target, never by
    /// the Bot's mutable default project or the Worker's private directory.
    pub fn active_workers(&self, workspace: &str) -> Result<Vec<BotWorkerRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!(
            "SELECT {} FROM bot_workers WHERE state IN \
             ('created', 'preparing', 'running', 'waiting_user') \
             AND EXISTS (SELECT 1 FROM bot_tasks t WHERE t.id = bot_workers.task_id \
                         AND t.workspace = ?1 AND t.workspace_kind = 'project') \
             ORDER BY created_at ASC, id",
            Self::WORKER_COLUMNS
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([workspace], Self::worker_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(BotError::from)
    }
}

#[derive(Debug, Clone)]
pub struct WorkerAttemptIntent {
    pub baseline_message_count: u64,
    pub instruction: Option<String>,
    pub command_request_id: Option<String>,
}

/// Patch applied by [`BotStore::update_worker`]. `None` fields keep the stored
/// value; explicit transitions are expressed by setting `state` plus
/// [`WorkerPatch::expected_states`] when the caller needs a stale-write guard.
#[derive(Debug, Clone, Default)]
pub struct WorkerPatch {
    pub state: Option<BotWorkerState>,
    pub expected_states: Option<Vec<BotWorkerState>>,
    pub started: bool,
    pub finished: bool,
    pub clear_finished: bool,
    pub attempt: Option<WorkerAttemptIntent>,
    pub cancel_requested: Option<bool>,
    pub cancel_reason: Option<String>,
    pub takeover: Option<Option<String>>,
    pub dismissed: Option<bool>,
    pub dismissed_reason: Option<String>,
    pub result_json: Option<String>,
    pub workspace_state: Option<String>,
    pub workspace_released_at: Option<String>,
    pub session_id: Option<SessionId>,
    pub workspace_branch: Option<String>,
    pub workspace_base_commit: Option<String>,
    pub workspace_repo: Option<String>,
    pub workspace_managed: Option<bool>,
    pub clear_cancel_reason: bool,
}

pub(super) fn parse_workspace_kind(raw: &str) -> BotWorkspaceKind {
    match raw {
        "project" => BotWorkspaceKind::Project,
        "projectless" => BotWorkspaceKind::Projectless,
        "managed" => BotWorkspaceKind::Managed,
        _ => BotWorkspaceKind::Unknown,
    }
}
