//! Durable R3 Bot automation records: rules, runs and the event inbox.
//!
//! These rows live in the same Bot domain store (`<home>/bots/bots.db`) as R2
//! tasks and Workers. They own rule identity, the run intent/settlement ledger
//! and the typed event inbox only. Runtime session state, turn outcomes and
//! approvals are always read back from the Runtime's own authority.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use leveler_client_protocol::bot::{
    BotExecutionTarget, BotId, BotInteractionKind, BotInteractionState, BotWorkspaceKind,
};
use leveler_client_protocol::bot_automation::{
    BOT_AUTOMATION_MAX_PER_BOT, BotAutomationBudget, BotAutomationId, BotAutomationRunId,
    BotAutomationRunState, BotAutomationSource, BotAutomationTrigger, BotAutomationUsage,
    BotEventKind,
};
use leveler_client_protocol::bot_work::{
    BOT_EVENT_MAX_DELIVERY_ATTEMPTS, BotTaskAcceptance, BotTaskId, BotTaskState, BotWorkerId,
    event_delivery_backoff_secs,
};
use leveler_core::SessionId;

use super::BotError;
use super::store::{BotStore, now_rfc3339};

/// Task reason written by the host so the same NeedsUser projection can be
/// recognized and reverted when the human interaction resolves.
pub(crate) const PENDING_TASK_REASON: &str =
    "automation run waiting for a human approval or clarification";

/// Upper bound of one stored event payload. Events are facts, not documents;
/// a larger payload is clipped before persistence so the inbox stays bounded.
const EVENT_PAYLOAD_MAX_BYTES: usize = 8 * 1024;
/// Event inbox rows kept per Bot; the oldest processed rows are pruned by the
/// driver so long-lived Bots do not grow their store without bound.
pub const BOT_EVENT_LOG_RETENTION: usize = 500;

#[derive(Debug, Clone)]
pub struct BotAutomationRecord {
    pub id: BotAutomationId,
    pub bot_id: BotId,
    /// Fixed execution target selected at creation; immutable thereafter.
    pub target: BotExecutionTarget,
    pub name: String,
    pub description: String,
    pub trigger: BotAutomationTrigger,
    pub prompt: String,
    pub task_title: String,
    pub create_task: bool,
    pub budget: BotAutomationBudget,
    pub enabled: bool,
    pub schedule_id: Option<String>,
    pub definition_hash: String,
    pub failure_streak: u32,
    pub last_failure_at: Option<String>,
    pub last_error: Option<String>,
    pub last_run_at: Option<String>,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
    pub version: u64,
}

/// All insert-time facts for one rule.
#[derive(Debug, Clone)]
pub struct NewAutomation {
    pub id: BotAutomationId,
    pub bot_id: BotId,
    pub target: BotExecutionTarget,
    pub name: String,
    pub description: String,
    pub trigger: BotAutomationTrigger,
    pub prompt: String,
    pub task_title: String,
    pub create_task: bool,
    pub budget: BotAutomationBudget,
    pub enabled: bool,
    pub definition_hash: String,
    pub created_by: String,
    pub create_request_id: Option<String>,
    pub create_fingerprint: Option<String>,
}

/// Partial replacement fields applied by `update_automation`. `None` keeps the
/// stored value.
#[derive(Debug, Clone, Default)]
pub struct AutomationUpdateFields {
    pub name: Option<String>,
    pub description: Option<String>,
    pub trigger: Option<BotAutomationTrigger>,
    pub prompt: Option<String>,
    pub task_title: Option<String>,
    pub create_task: Option<bool>,
    pub budget: Option<BotAutomationBudget>,
    pub enabled: Option<bool>,
    pub schedule_id: Option<Option<String>>,
    pub definition_hash: Option<String>,
}

#[derive(Debug, Clone)]
pub struct BotAutomationRunRecord {
    pub id: BotAutomationRunId,
    pub bot_id: BotId,
    pub automation_id: BotAutomationId,
    pub automation_name: String,
    pub grant_revision: Option<String>,
    /// Snapshot of the rule's fixed target at run creation.
    pub target: BotExecutionTarget,
    pub session_source: Option<String>,
    pub task_id: Option<BotTaskId>,
    pub source: BotAutomationSource,
    /// Durable idempotency key of the trigger; the row's UNIQUE index is what
    /// prevents a second run for the same trigger.
    #[allow(dead_code)]
    pub source_key: String,
    pub trigger_detail: Option<String>,
    pub chain: Vec<String>,
    pub chain_depth: u32,
    pub state: BotAutomationRunState,
    pub outcome: Option<String>,
    pub stop: Option<String>,
    pub reason: Option<String>,
    pub error: Option<String>,
    pub cancel_requested: bool,
    pub cancel_reason: Option<String>,
    pub cancel_origin: Option<String>,
    pub budget: BotAutomationBudget,
    pub usage: Option<BotAutomationUsage>,
    pub session_id: Option<SessionId>,
    pub session_request_id: String,
    pub prompt_text: String,
    pub marker: String,
    pub baseline_sequence: Option<i64>,
    pub baseline_turn_ordinal: Option<i64>,
    pub turn_ordinal: Option<i64>,
    pub baseline_message_count: Option<i64>,
    pub baseline_requests: u64,
    pub baseline_input_tokens: u64,
    pub baseline_output_tokens: u64,
    /// Latest turn admitted for new Worker results. A prior wake never suppresses a new attempt.
    pub worker_wake_turn: Option<i64>,
    /// Boot owning the intent to submit the next continuation, until confirmed.
    pub worker_wake_boot: Option<String>,
    pub attempt: u32,
    pub retry_at: Option<String>,
    pub submitted_at: Option<String>,
    /// When the run entered a human-wait state, and the accumulated time
    /// already spent waiting. Human decision time does not consume the
    /// mechanical duration budget.
    pub waited_secs: u64,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Insert-time facts for one run. `source_key` is the deterministic idempotency
/// key: the same trigger (manual request id, schedule occurrence or event id)
/// can only ever produce one run per rule.
#[derive(Debug, Clone)]
pub struct NewAutomationRun {
    pub id: BotAutomationRunId,
    pub bot_id: BotId,
    pub automation_id: BotAutomationId,
    pub automation_name: String,
    pub grant_revision: String,
    pub target: BotExecutionTarget,
    pub source: BotAutomationSource,
    pub source_key: String,
    pub trigger_detail: Option<String>,
    pub chain: Vec<String>,
    pub chain_depth: u32,
    pub initial_state: BotAutomationRunState,
    pub budget: BotAutomationBudget,
    pub session_request_id: String,
    pub prompt_text: String,
    pub marker: String,
}

/// Optional BotTask created atomically with an accepted run.
#[derive(Debug, Clone)]
pub struct NewRunTask {
    /// Explicit fixed target: `None` is projectless, never Bot default.
    pub workspace: Option<String>,
    pub workspace_kind: BotWorkspaceKind,
    pub id: BotTaskId,
    pub title: String,
    pub description: String,
}

#[derive(Debug, Clone)]
pub struct EnqueueRunOutcome {
    pub run: BotAutomationRunRecord,
    pub created: bool,
    pub queue_full: bool,
}

#[derive(Debug, Clone)]
pub struct BotEventLogRecord {
    pub id: String,
    pub bot_id: BotId,
    pub task_id: Option<BotTaskId>,
    pub worker_id: Option<BotWorkerId>,
    pub run_id: Option<BotAutomationRunId>,
    pub kind: BotEventKind,
    pub source: String,
    pub payload: Value,
    pub origin_run_id: Option<String>,
    pub origin_automation_id: Option<String>,
    pub chain: Vec<String>,
    pub chain_depth: u32,
    /// `pending | held | processed | suppressed | failed | expired`.
    pub state: String,
    pub reason: Option<String>,
    pub matched_runs: u32,
    pub attempts: u32,
    pub next_attempt_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Insert-time facts for one event-inbox row.
#[derive(Debug, Clone)]
pub struct NewBotEvent {
    pub id: String,
    pub bot_id: BotId,
    pub task_id: Option<BotTaskId>,
    pub worker_id: Option<BotWorkerId>,
    pub run_id: Option<BotAutomationRunId>,
    pub kind: BotEventKind,
    pub source: String,
    pub payload: Value,
    pub origin_run_id: Option<String>,
    pub origin_automation_id: Option<String>,
    pub chain: Vec<String>,
    pub chain_depth: u32,
}

fn clip_payload(payload: &Value) -> String {
    let text = payload.to_string();
    if text.len() <= EVENT_PAYLOAD_MAX_BYTES {
        return text;
    }
    let mut clipped: String = text.chars().take(EVENT_PAYLOAD_MAX_BYTES / 4).collect();
    clipped.push_str("…(truncated)");
    serde_json::json!({"truncated": true, "preview": clipped}).to_string()
}

fn parse_chain(raw: &str) -> Result<Vec<String>, rusqlite::Error> {
    serde_json::from_str(raw).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            raw.len(),
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

fn chain_json(chain: &[String]) -> String {
    serde_json::to_string(chain).unwrap_or_else(|_| "[]".into())
}

fn target_from_columns(
    workspace: Option<String>,
    kind: &str,
) -> Result<BotExecutionTarget, rusqlite::Error> {
    match kind {
        "project" => workspace
            .filter(|path| !path.is_empty())
            .map(|path| BotExecutionTarget::Project { path })
            .ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(std::io::Error::other(
                        "stored project automation target has no workspace",
                    )),
                )
            }),
        "projectless" => Ok(BotExecutionTarget::Projectless),
        _ => Err(rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::other(
                "stored automation target kind is unknown",
            )),
        )),
    }
}

pub(super) const AUTOMATION_COLUMNS: &str = "id, bot_id, name, description, trigger_json, prompt, \
    task_title, create_task, max_duration_secs, max_model_requests, max_model_tokens, enabled, \
    schedule_id, definition_hash, failure_streak, last_failure_at, last_error, last_run_at, \
    created_by, created_at, updated_at, version, target_workspace, target_kind";

const RUN_COLUMNS: &str = "id, bot_id, automation_id, automation_name, task_id, source_kind, \
    source_key, source_json, trigger_detail, chain_json, chain_depth, state, outcome, stop, \
    reason, error, cancel_requested, cancel_reason, cancel_origin, budget_json, usage_json, \
    session_id, session_request_id, prompt_text, marker, baseline_sequence, \
    baseline_turn_ordinal, turn_ordinal, baseline_message_count, baseline_requests, \
    baseline_input_tokens, baseline_output_tokens, attempt, retry_at, submitted_at, \
    started_at, finished_at, created_at, updated_at, waited_secs, target_workspace, target_kind, \
    session_source, worker_wake_turn, worker_wake_boot, grant_revision";

const EVENT_COLUMNS: &str = "id, bot_id, task_id, worker_id, run_id, kind, source, payload_json, \
    origin_run_id, origin_automation_id, chain_json, chain_depth, state, reason, matched_runs, \
    attempts, next_attempt_at, created_at, updated_at";

fn source_from_json(raw: &str) -> Result<BotAutomationSource, rusqlite::Error> {
    serde_json::from_str(raw).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            raw.len(),
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

impl BotAutomationRunRecord {
    pub fn check_trigger_owner(
        &self,
        bot_id: &BotId,
        automation_id: &BotAutomationId,
    ) -> Result<(), BotError> {
        if self.bot_id != *bot_id || self.automation_id != *automation_id {
            return Err(BotError::conflict(
                "trigger identity is already bound to a different Bot or automation",
                None,
            ));
        }
        Ok(())
    }
}

impl BotStore {
    pub(super) fn automation_from_row(
        row: &rusqlite::Row<'_>,
    ) -> rusqlite::Result<BotAutomationRecord> {
        let trigger_json: String = row.get(4)?;
        let trigger: BotAutomationTrigger =
            serde_json::from_str(&trigger_json).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    trigger_json.len(),
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
        Ok(BotAutomationRecord {
            id: BotAutomationId::new(row.get::<_, String>(0)?),
            bot_id: BotId::new(row.get::<_, String>(1)?),
            name: row.get(2)?,
            description: row.get(3)?,
            trigger,
            prompt: row.get(5)?,
            task_title: row.get(6)?,
            create_task: row.get::<_, i64>(7)? != 0,
            budget: BotAutomationBudget {
                max_duration_secs: row.get::<_, i64>(8)? as u64,
                max_model_requests: row.get::<_, i64>(9)? as u32,
                max_model_tokens: row.get::<_, i64>(10)? as u64,
            },
            enabled: row.get::<_, i64>(11)? != 0,
            schedule_id: row.get(12)?,
            definition_hash: row.get(13)?,
            failure_streak: row.get::<_, i64>(14)? as u32,
            last_failure_at: row.get(15)?,
            last_error: row.get(16)?,
            last_run_at: row.get(17)?,
            created_by: row.get(18)?,
            created_at: row.get(19)?,
            updated_at: row.get(20)?,
            version: row.get::<_, i64>(21)? as u64,
            target: target_from_columns(row.get(22)?, &row.get::<_, String>(23)?)?,
        })
    }

    fn run_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<BotAutomationRunRecord> {
        let source_json: String = row.get(7)?;
        let chain_json_text: String = row.get(9)?;
        let state_raw: String = row.get(11)?;
        let state = BotAutomationRunState::parse(&state_raw).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                state_raw.len(),
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::other("unknown automation run state")),
            )
        })?;
        let budget_json: String = row.get(19)?;
        let budget: BotAutomationBudget = serde_json::from_str(&budget_json).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                budget_json.len(),
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?;
        let usage_json: Option<String> = row.get(20)?;
        let usage = usage_json
            .as_deref()
            .map(serde_json::from_str::<BotAutomationUsage>)
            .transpose()
            .map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    usage_json.as_ref().map(String::len).unwrap_or(0),
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
        let session: Option<String> = row.get(21)?;
        Ok(BotAutomationRunRecord {
            target: target_from_columns(row.get(40)?, &row.get::<_, String>(41)?)?,
            session_source: row.get(42)?,
            id: BotAutomationRunId::new(row.get::<_, String>(0)?),
            bot_id: BotId::new(row.get::<_, String>(1)?),
            automation_id: BotAutomationId::new(row.get::<_, String>(2)?),
            automation_name: row.get(3)?,
            task_id: row.get::<_, Option<String>>(4)?.map(BotTaskId::new),
            source: source_from_json(&source_json)?,
            source_key: row.get(6)?,
            trigger_detail: row.get(8)?,
            chain: parse_chain(&chain_json_text)?,
            chain_depth: row.get::<_, i64>(10)? as u32,
            state,
            outcome: row.get(12)?,
            stop: row.get(13)?,
            reason: row.get(14)?,
            error: row.get(15)?,
            cancel_requested: row.get::<_, i64>(16)? != 0,
            cancel_reason: row.get(17)?,
            cancel_origin: row.get(18)?,
            budget,
            usage,
            session_id: session.map(SessionId::new),
            session_request_id: row.get(22)?,
            prompt_text: row.get(23)?,
            marker: row.get(24)?,
            baseline_sequence: row.get(25)?,
            baseline_turn_ordinal: row.get(26)?,
            turn_ordinal: row.get(27)?,
            baseline_message_count: row.get(28)?,
            baseline_requests: row.get::<_, i64>(29)?.max(0) as u64,
            baseline_input_tokens: row.get::<_, i64>(30)?.max(0) as u64,
            baseline_output_tokens: row.get::<_, i64>(31)?.max(0) as u64,
            attempt: row.get::<_, i64>(32)? as u32,
            retry_at: row.get(33)?,
            submitted_at: row.get(34)?,
            started_at: row.get(35)?,
            finished_at: row.get(36)?,
            created_at: row.get(37)?,
            updated_at: row.get(38)?,
            waited_secs: row.get::<_, i64>(39)?.max(0) as u64,
            grant_revision: row.get("grant_revision")?,
            worker_wake_turn: row.get("worker_wake_turn")?,
            worker_wake_boot: row.get("worker_wake_boot")?,
        })
    }

    fn event_log_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<BotEventLogRecord> {
        let kind_raw: String = row.get(5)?;
        let kind = BotEventKind::parse(&kind_raw).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                kind_raw.len(),
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::other("unknown bot event kind")),
            )
        })?;
        let payload_json: String = row.get(7)?;
        let payload: Value = serde_json::from_str(&payload_json).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                payload_json.len(),
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?;
        let chain_json_text: String = row.get(10)?;
        Ok(BotEventLogRecord {
            id: row.get(0)?,
            bot_id: BotId::new(row.get::<_, String>(1)?),
            task_id: row.get::<_, Option<String>>(2)?.map(BotTaskId::new),
            worker_id: row.get::<_, Option<String>>(3)?.map(BotWorkerId::new),
            run_id: row
                .get::<_, Option<String>>(4)?
                .map(BotAutomationRunId::new),
            kind,
            source: row.get(6)?,
            payload,
            origin_run_id: row.get(8)?,
            origin_automation_id: row.get(9)?,
            chain: parse_chain(&chain_json_text)?,
            chain_depth: row.get::<_, i64>(11)? as u32,
            state: row.get(12)?,
            reason: row.get(13)?,
            matched_runs: row.get::<_, i64>(14)? as u32,
            attempts: row.get::<_, i64>(15)? as u32,
            next_attempt_at: row.get(16)?,
            created_at: row.get(17)?,
            updated_at: row.get(18)?,
        })
    }

    // ---- Automation rules ----

    pub fn automations_for_bot(
        &self,
        bot_id: &BotId,
    ) -> Result<Vec<BotAutomationRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!(
            "SELECT {AUTOMATION_COLUMNS} FROM bot_automations WHERE bot_id = ?1 \
             ORDER BY created_at ASC, id ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![bot_id.as_str()], Self::automation_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(BotError::from)
    }

    pub fn automation(
        &self,
        id: &BotAutomationId,
    ) -> Result<Option<BotAutomationRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!("SELECT {AUTOMATION_COLUMNS} FROM bot_automations WHERE id = ?1");
        conn.query_row(&sql, params![id.as_str()], Self::automation_from_row)
            .optional()
            .map_err(BotError::from)
    }

    pub fn insert_automation_with_receipt(
        &self,
        new: &NewAutomation,
        receipt: Option<(&str, &str)>,
    ) -> Result<(BotAutomationRecord, bool), BotError> {
        let now = now_rfc3339();
        let trigger_json = serde_json::to_string(&new.trigger)
            .map_err(|error| BotError::internal(format!("serialize trigger: {error}")))?;
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some((request_id, fingerprint)) = receipt {
            let existing: Option<(String, Option<String>, Option<String>, String)> = tx
                .query_row(
                    "SELECT action, request_fingerprint, actor, result_json FROM bot_commands \
                     WHERE request_id = ?1",
                    params![request_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()?;
            if let Some((action, stored_fingerprint, stored_actor, result_json)) = existing {
                if action != "automation_create"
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
                    BotError::internal(format!("corrupt automation_create receipt: {error}"))
                })?;
                let automation_id = value
                    .get("automation_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        BotError::internal("corrupt automation_create receipt: missing id")
                    })?;
                let sql = format!("SELECT {AUTOMATION_COLUMNS} FROM bot_automations WHERE id = ?1");
                let record = tx
                    .query_row(&sql, params![automation_id], Self::automation_from_row)
                    .optional()?
                    .ok_or_else(|| {
                        BotError::not_found(format!(
                            "automation {automation_id} from the recorded create no longer exists"
                        ))
                    })?;
                tx.commit()?;
                return Ok((record, false));
            }
        }
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM bot_automations WHERE bot_id = ?1",
            params![new.bot_id.as_str()],
            |row| row.get(0),
        )?;
        if count as usize >= BOT_AUTOMATION_MAX_PER_BOT {
            return Err(BotError::blocked(format!(
                "Bot {} already owns {BOT_AUTOMATION_MAX_PER_BOT} automation rules; remove one before creating another",
                new.bot_id
            )));
        }
        tx.execute(
            "INSERT INTO bot_automations(id, bot_id, name, description, trigger_kind, \
             trigger_json, prompt, task_title, create_task, max_duration_secs, \
             max_model_requests, max_model_tokens, enabled, schedule_id, definition_hash, \
             failure_streak, last_failure_at, last_error, last_run_at, created_by, created_at, \
             updated_at, version, create_request_id, create_fingerprint, target_workspace, \
             target_kind) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, NULL, ?14, 0, NULL, \
             NULL, NULL, ?15, ?16, ?16, 1, ?17, ?18, ?19, ?20)",
            params![
                new.id.as_str(),
                new.bot_id.as_str(),
                new.name,
                new.description,
                trigger_kind(new),
                trigger_json,
                new.prompt,
                new.task_title,
                i64::from(new.create_task),
                new.budget.max_duration_secs.min(i64::MAX as u64) as i64,
                new.budget.max_model_requests as i64,
                new.budget.max_model_tokens.min(i64::MAX as u64) as i64,
                i64::from(new.enabled),
                new.definition_hash,
                new.created_by,
                now,
                new.create_request_id,
                new.create_fingerprint,
                new.target.workspace_key(),
                match new.target {
                    BotExecutionTarget::Project { .. } => "project",
                    BotExecutionTarget::Projectless => "projectless",
                },
            ],
        )?;
        tx.execute(
            "INSERT INTO bot_audit(bot_id, actor, action, detail_json, at) \
             VALUES (?1, ?2, 'automation_created', ?3, ?4)",
            params![
                new.bot_id.as_str(),
                new.created_by,
                serde_json::json!({
                    "automation_id": new.id,
                    "name": new.name,
                    "trigger": trigger_kind(new),
                    "enabled": new.enabled,
                })
                .to_string(),
                now
            ],
        )?;
        if let Some((request_id, fingerprint)) = receipt {
            tx.execute(
                "INSERT INTO bot_commands(request_id, bot_id, action, request_fingerprint, \
                 actor, state, result_json, created_at, updated_at) \
                 VALUES (?1, ?2, 'automation_create', ?3, ?4, 'completed', ?5, ?6, ?6)",
                params![
                    request_id,
                    new.bot_id.as_str(),
                    fingerprint,
                    new.created_by,
                    serde_json::json!({"automation_id": new.id}).to_string(),
                    now
                ],
            )?;
        }
        tx.commit()?;
        drop(conn);
        self.signal_change();
        let record = self
            .automation(&new.id)?
            .ok_or_else(|| BotError::internal("created automation row disappeared"))?;
        Ok((record, true))
    }

    /// Check an existing `automation_create` command receipt before any side
    /// effect. Returns the original rule for a matching replay, refuses a
    /// conflicting reuse of the command id, and `None` when the id is unused.
    pub fn lookup_automation_create_receipt(
        &self,
        request_id: &str,
        actor: &str,
        fingerprint: &str,
    ) -> Result<Option<BotAutomationRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let existing: Option<(String, Option<String>, Option<String>, String)> = conn
            .query_row(
                "SELECT action, request_fingerprint, actor, result_json FROM bot_commands \
                 WHERE request_id = ?1",
                params![request_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let Some((action, stored_fingerprint, stored_actor, result_json)) = existing else {
            return Ok(None);
        };
        if action != "automation_create"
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
            BotError::internal(format!("corrupt automation_create receipt: {error}"))
        })?;
        let automation_id = value
            .get("automation_id")
            .and_then(Value::as_str)
            .ok_or_else(|| BotError::internal("corrupt automation_create receipt: missing id"))?;
        let sql = format!("SELECT {AUTOMATION_COLUMNS} FROM bot_automations WHERE id = ?1");
        conn.query_row(&sql, params![automation_id], Self::automation_from_row)
            .optional()
            .map_err(BotError::from)
    }

    pub fn update_automation(
        &self,
        id: &BotAutomationId,
        expected_version: u64,
        fields: &AutomationUpdateFields,
        actor: &str,
    ) -> Result<BotAutomationRecord, BotError> {
        let now = now_rfc3339();
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let current: Option<(i64, String)> = tx
            .query_row(
                "SELECT version, bot_id FROM bot_automations WHERE id = ?1",
                params![id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((version, bot_id)) = current else {
            return Err(BotError::not_found(format!("automation {id} not found")));
        };
        if version as u64 != expected_version {
            return Err(BotError::conflict(
                format!(
                    "automation {id} changed concurrently (expected version {expected_version}, current {version})"
                ),
                Some(version as u64),
            ));
        }
        let sql = format!("SELECT {AUTOMATION_COLUMNS} FROM bot_automations WHERE id = ?1");
        let existing = tx.query_row(&sql, params![id.as_str()], Self::automation_from_row)?;
        let name = fields.name.clone().unwrap_or(existing.name);
        let description = fields.description.clone().unwrap_or(existing.description);
        let trigger = fields.trigger.clone().unwrap_or(existing.trigger);
        let prompt = fields.prompt.clone().unwrap_or(existing.prompt);
        let task_title = fields.task_title.clone().unwrap_or(existing.task_title);
        let create_task = fields.create_task.unwrap_or(existing.create_task);
        let budget = fields.budget.clone().unwrap_or(existing.budget);
        let enabled = fields.enabled.unwrap_or(existing.enabled);
        let schedule_id = match &fields.schedule_id {
            Some(value) => value.clone(),
            None => existing.schedule_id,
        };
        let definition_hash = fields
            .definition_hash
            .clone()
            .unwrap_or(existing.definition_hash);
        let trigger_json = serde_json::to_string(&trigger)
            .map_err(|error| BotError::internal(format!("serialize trigger: {error}")))?;
        tx.execute(
            "UPDATE bot_automations SET name = ?2, description = ?3, trigger_kind = ?4, \
             trigger_json = ?5, prompt = ?6, task_title = ?7, create_task = ?8, \
             max_duration_secs = ?9, max_model_requests = ?10, max_model_tokens = ?11, \
             enabled = ?12, schedule_id = ?13, definition_hash = ?14, version = version + 1, \
             updated_at = ?15 WHERE id = ?1 AND version = ?16",
            params![
                id.as_str(),
                name,
                description,
                trigger_kind_value(&trigger),
                trigger_json,
                prompt,
                task_title,
                i64::from(create_task),
                budget.max_duration_secs.min(i64::MAX as u64) as i64,
                budget.max_model_requests as i64,
                budget.max_model_tokens.min(i64::MAX as u64) as i64,
                i64::from(enabled),
                schedule_id,
                definition_hash,
                now,
                version,
            ],
        )?;
        tx.execute(
            "INSERT INTO bot_audit(bot_id, actor, action, detail_json, at) \
             VALUES (?1, ?2, 'automation_updated', ?3, ?4)",
            params![
                bot_id,
                actor,
                serde_json::json!({
                    "automation_id": id,
                    "version": version + 1,
                    "enabled": enabled,
                })
                .to_string(),
                now
            ],
        )?;
        tx.commit()?;
        drop(conn);
        self.signal_change();
        self.automation(id)?
            .ok_or_else(|| BotError::internal("updated automation row disappeared"))
    }

    pub fn set_automation_schedule(
        &self,
        id: &BotAutomationId,
        schedule_id: Option<&str>,
    ) -> Result<(), BotError> {
        let now = now_rfc3339();
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute(
            "UPDATE bot_automations SET schedule_id = ?2, updated_at = ?3 WHERE id = ?1",
            params![id.as_str(), schedule_id, now],
        )?;
        drop(conn);
        self.signal_change();
        Ok(())
    }

    pub fn delete_automation(
        &self,
        id: &BotAutomationId,
        expected_version: u64,
        actor: &str,
    ) -> Result<BotAutomationRecord, BotError> {
        let now = now_rfc3339();
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let sql = format!("SELECT {AUTOMATION_COLUMNS} FROM bot_automations WHERE id = ?1");
        let existing = tx
            .query_row(&sql, params![id.as_str()], Self::automation_from_row)
            .optional()?
            .ok_or_else(|| BotError::not_found(format!("automation {id} not found")))?;
        if existing.version != expected_version {
            return Err(BotError::conflict(
                format!(
                    "automation {id} changed concurrently (expected version {expected_version}, current {})",
                    existing.version
                ),
                Some(existing.version),
            ));
        }
        tx.execute(
            "DELETE FROM bot_automations WHERE id = ?1",
            params![id.as_str()],
        )?;
        tx.execute(
            "INSERT INTO bot_audit(bot_id, actor, action, detail_json, at) \
             VALUES (?1, ?2, 'automation_deleted', ?3, ?4)",
            params![
                existing.bot_id.as_str(),
                actor,
                serde_json::json!({"automation_id": id, "name": existing.name}).to_string(),
                now
            ],
        )?;
        tx.commit()?;
        drop(conn);
        self.signal_change();
        Ok(existing)
    }

    /// Record the outcome of one finished run on the rule row. `Success`
    /// clears the failure streak; `Failure` increments it and records the
    /// error for backoff; `Neutral` (cancelled/interrupted) only updates the
    /// last-run timestamp.
    fn record_automation_result(
        conn: &Connection,
        run: &BotAutomationRunRecord,
    ) -> Result<(), BotError> {
        let automation_id = &run.automation_id;
        let now = &run.updated_at;
        let outcome = match run.state {
            BotAutomationRunState::Completed => Some(true),
            BotAutomationRunState::Failed | BotAutomationRunState::Unknown => Some(false),
            _ => None,
        };
        let error = run.error.as_deref().or(run.reason.as_deref());
        match outcome {
            Some(true) => {
                conn.execute(
                    "UPDATE bot_automations SET failure_streak = 0, last_error = NULL, \
                     last_run_at = ?2 WHERE id = ?1",
                    params![automation_id.as_str(), now],
                )?;
            }
            Some(false) => {
                conn.execute(
                    "UPDATE bot_automations SET failure_streak = failure_streak + 1, \
                     last_failure_at = ?2, last_error = COALESCE(?3, last_error), \
                     last_run_at = ?2 WHERE id = ?1",
                    params![automation_id.as_str(), now, error],
                )?;
            }
            None => {
                conn.execute(
                    "UPDATE bot_automations SET last_run_at = ?2 WHERE id = ?1",
                    params![automation_id.as_str(), now],
                )?;
            }
        }
        Ok(())
    }

    /// Failure backoff: a rule that failed recently is held back for
    /// `base * 2^(streak-1)` seconds up to the cap. Returns `Some(until)` when
    /// a trigger must wait.
    pub fn automation_backoff_until(
        &self,
        automation: &BotAutomationRecord,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Option<String> {
        let streak = automation.failure_streak;
        if streak == 0 {
            return None;
        }
        let raw = automation.last_failure_at.as_deref()?;
        let failed_at = chrono::DateTime::parse_from_rfc3339(raw)
            .ok()?
            .with_timezone(&chrono::Utc);
        let shift = streak.saturating_sub(1).min(16);
        let secs = leveler_client_protocol::bot_automation::BOT_AUTOMATION_FAILURE_BACKOFF_BASE_SECS
            .saturating_mul(1u64 << shift)
            .min(leveler_client_protocol::bot_automation::BOT_AUTOMATION_FAILURE_BACKOFF_MAX_SECS);
        let until = failed_at + chrono::Duration::seconds(secs.min(i64::MAX as u64) as i64);
        (now < until).then(|| leveler_schedule_timestamp(until))
    }

    // ---- Automation runs ----

    /// Insert one trigger's run atomically with its optional task. A replay
    /// of the same deterministic `source_key` returns the existing run and
    /// never starts a second one. A queue-full rejection is still recorded
    /// (as a failed run with `queue_full`) so the trigger is visible.
    pub fn enqueue_automation_run(
        &self,
        new: &NewAutomationRun,
        task: Option<&NewRunTask>,
        max_queued: usize,
    ) -> Result<EnqueueRunOutcome, BotError> {
        let now = now_rfc3339();
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let existing_sql =
            format!("SELECT {RUN_COLUMNS} FROM bot_automation_runs WHERE source_key = ?1");
        if let Some(existing) = tx
            .query_row(&existing_sql, params![new.source_key], Self::run_from_row)
            .optional()?
        {
            existing.check_trigger_owner(&new.bot_id, &new.automation_id)?;
            tx.commit()?;
            return Ok(EnqueueRunOutcome {
                run: existing,
                created: false,
                queue_full: false,
            });
        }
        let queued: i64 = tx.query_row(
            "SELECT COUNT(*) FROM bot_automation_runs WHERE bot_id = ?1 \
             AND state IN ('queued', 'paused')",
            params![new.bot_id.as_str()],
            |row| row.get(0),
        )?;
        let queue_full = queued as usize >= max_queued;
        let source_json = serde_json::to_string(&new.source)
            .map_err(|error| BotError::internal(format!("serialize run source: {error}")))?;
        let budget_json = serde_json::to_string(&new.budget)
            .map_err(|error| BotError::internal(format!("serialize run budget: {error}")))?;
        let chain = chain_json(&new.chain);
        let state = if queue_full {
            BotAutomationRunState::Failed
        } else {
            new.initial_state
        };
        let mut task_id = None;
        if !queue_full && let Some(task) = task {
            let id = task.id.clone();
            let acceptance: Vec<BotTaskAcceptance> = Vec::new();
            let acceptance_json = serde_json::to_string(&acceptance)
                .map_err(|error| BotError::internal(format!("serialize acceptance: {error}")))?;
            let mut task_chain = new.chain.clone();
            task_chain.push(new.automation_id.to_string());
            tx.execute(
                "INSERT INTO bot_tasks(id, bot_id, title, description, acceptance_json, state, \
                 version, cancel_requested, reason, created_by, created_at, updated_at, \
                 started_at, completed_at, workspace, workspace_kind, completion_json, \
                 origin_run_id, origin_automation_id, chain_json, chain_depth) \
                 VALUES (?1, ?2, ?3, ?4, ?5, 'planned', 1, 0, NULL, 'host', ?6, ?6, NULL, NULL, \
                 ?11, ?12, NULL, ?7, ?8, ?9, ?10)",
                params![
                    id.as_str(),
                    new.bot_id.as_str(),
                    task.title,
                    task.description,
                    acceptance_json,
                    now,
                    new.id.as_str(),
                    new.automation_id.as_str(),
                    chain_json(&task_chain),
                    task_chain.len() as i64,
                    task.workspace,
                    task.workspace_kind.as_str(),
                ],
            )?;
            tx.execute(
                "INSERT INTO bot_audit(bot_id, actor, action, detail_json, at) \
                 VALUES (?1, 'host', 'task_created', ?2, ?3)",
                params![
                    new.bot_id.as_str(),
                    serde_json::json!({
                        "task_id": id,
                        "title": task.title,
                        "automation_id": new.automation_id,
                        "run_id": new.id,
                    })
                    .to_string(),
                    now,
                ],
            )?;
            task_id = Some(id);
        }
        let outcome = queue_full.then_some("rejected");
        let reason = queue_full.then(|| {
            format!(
                "queue_full: Bot {} already has {max_queued} queued automation runs",
                new.bot_id
            )
        });
        let finished_at = queue_full.then_some(now.as_str());
        tx.execute(
            "INSERT INTO bot_automation_runs(id, bot_id, automation_id, automation_name, \
             task_id, source_kind, source_key, source_json, trigger_detail, chain_json, \
             chain_depth, state, outcome, stop, reason, error, cancel_requested, cancel_reason, \
             cancel_origin, budget_json, usage_json, session_id, session_request_id, \
             prompt_text, marker, attempt, retry_at, submitted_at, started_at, finished_at, \
             created_at, updated_at, target_workspace, target_kind, grant_revision) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, NULL, ?14, NULL, \
             0, NULL, NULL, ?15, NULL, NULL, ?16, ?17, ?18, 1, NULL, NULL, NULL, ?19, ?20, ?20, \
             ?21, ?22, ?23)",
            params![
                new.id.as_str(),
                new.bot_id.as_str(),
                new.automation_id.as_str(),
                new.automation_name,
                task_id.as_ref().map(BotTaskId::as_str),
                source_kind(&new.source),
                new.source_key,
                source_json,
                new.trigger_detail,
                chain,
                new.chain_depth as i64,
                state.as_str(),
                outcome,
                reason.as_deref(),
                budget_json,
                new.session_request_id,
                new.prompt_text,
                new.marker,
                finished_at,
                now,
                new.target.workspace_key(),
                match new.target {
                    BotExecutionTarget::Project { .. } => "project",
                    BotExecutionTarget::Projectless => "projectless",
                },
                new.grant_revision,
            ],
        )?;
        tx.execute(
            "INSERT INTO bot_audit(bot_id, actor, action, detail_json, at) \
             VALUES (?1, 'host', 'automation_run_created', ?2, ?3)",
            params![
                new.bot_id.as_str(),
                serde_json::json!({
                    "run_id": new.id,
                    "automation_id": new.automation_id,
                    "source": source_kind(&new.source),
                    "state": state.as_str(),
                    "task_id": task_id,
                })
                .to_string(),
                now,
            ],
        )?;
        tx.commit()?;
        drop(conn);
        self.signal_change();
        let run = self
            .automation_run(&new.id)?
            .ok_or_else(|| BotError::internal("created automation run row disappeared"))?;
        Ok(EnqueueRunOutcome {
            run,
            created: true,
            queue_full,
        })
    }

    pub fn automation_run(
        &self,
        id: &BotAutomationRunId,
    ) -> Result<Option<BotAutomationRunRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!("SELECT {RUN_COLUMNS} FROM bot_automation_runs WHERE id = ?1");
        conn.query_row(&sql, params![id.as_str()], Self::run_from_row)
            .optional()
            .map_err(BotError::from)
    }

    pub(crate) fn owns_run_session(&self, run: &BotAutomationRunRecord) -> bool {
        match run.session_source.as_deref() {
            Some(source) => source == self.source_id,
            None => run.target.workspace_key() == self.host_workspace.as_deref(),
        }
    }

    const RUN_SOURCE:&str="AND (session_source=?2 OR (session_source IS NULL AND target_workspace IS ?3
        AND ((?3 IS NULL AND target_kind='projectless') OR (?3 IS NOT NULL AND target_kind='project'))))";

    pub fn automation_for_session(
        &self,
        session: &SessionId,
    ) -> Result<Option<BotAutomationRunRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!(
            "SELECT {RUN_COLUMNS} FROM bot_automation_runs WHERE session_id = ?1 {}",
            Self::RUN_SOURCE
        );
        conn.query_row(
            &sql,
            params![session.as_str(), self.source_id, self.host_workspace],
            Self::run_from_row,
        )
        .optional()
        .map_err(BotError::from)
    }

    pub fn automation_run_by_source_key(
        &self,
        source_key: &str,
    ) -> Result<Option<BotAutomationRunRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!("SELECT {RUN_COLUMNS} FROM bot_automation_runs WHERE source_key = ?1");
        conn.query_row(&sql, params![source_key], Self::run_from_row)
            .optional()
            .map_err(BotError::from)
    }

    pub fn automation_runs_for_bot(
        &self,
        bot_id: &BotId,
        automation_id: Option<&BotAutomationId>,
        limit: u32,
    ) -> Result<Vec<BotAutomationRunRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!(
            "SELECT {RUN_COLUMNS} FROM bot_automation_runs WHERE bot_id = ?1 \
             AND (?2 IS NULL OR automation_id = ?2) \
             ORDER BY created_at DESC, id DESC LIMIT ?3"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            params![
                bot_id.as_str(),
                automation_id.map(BotAutomationId::as_str),
                i64::from(limit.max(1))
            ],
            Self::run_from_row,
        )?;
        rows.collect::<Result<Vec<_>, _>>().map_err(BotError::from)
    }

    pub fn latest_run_for_automation(
        &self,
        automation_id: &BotAutomationId,
    ) -> Result<Option<BotAutomationRunRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!(
            "SELECT {RUN_COLUMNS} FROM bot_automation_runs WHERE automation_id = ?1 \
             ORDER BY created_at DESC, id DESC LIMIT 1"
        );
        conn.query_row(&sql, params![automation_id.as_str()], Self::run_from_row)
            .optional()
            .map_err(BotError::from)
    }

    /// Runs whose Runtime session may still own work: queued/paused rows not
    /// yet delivered plus every active row. Used by the driver and recovery.
    pub fn pending_automation_runs(
        &self,
        workspace: Option<&str>,
    ) -> Result<Vec<BotAutomationRunRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!(
            "SELECT {RUN_COLUMNS} FROM bot_automation_runs WHERE state IN \
             ('queued', 'paused', 'running', 'waiting_approval', 'waiting_clarification', 'waiting_workers') \
             AND ((?1 IS NULL AND target_kind = 'projectless') OR target_workspace = ?1) \
             ORDER BY created_at ASC, id ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([workspace], Self::run_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(BotError::from)
    }

    /// Every non-terminal run of one Bot (queued/paused/active). Archive and
    /// delete refuse while one exists, so no session or trigger is orphaned.
    pub fn non_terminal_runs_for_bot(
        &self,
        bot_id: &BotId,
    ) -> Result<Vec<BotAutomationRunRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!(
            "SELECT {RUN_COLUMNS} FROM bot_automation_runs WHERE bot_id = ?1              AND state NOT IN ('completed', 'failed', 'cancelled', 'interrupted', 'unknown')              ORDER BY created_at ASC, id ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![bot_id.as_str()], Self::run_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(BotError::from)
    }

    /// Sessions owned by automation runs of one Bot. The Bot's Home
    /// conversation projection must exclude them: a background run session
    /// never becomes the destination of a wake message.
    pub fn run_sessions_for_bot(&self, bot_id: &BotId) -> Result<Vec<SessionId>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare(&format!(
            "SELECT session_id FROM bot_automation_runs WHERE bot_id = ?1 AND session_id IS NOT NULL {}",Self::RUN_SOURCE
        ))?;
        let rows = stmt.query_map(
            params![bot_id.as_str(), self.source_id, self.host_workspace],
            |row| row.get::<_, String>(0),
        )?;
        let mut out = Vec::new();
        for row in rows {
            out.push(SessionId::new(row?));
        }
        Ok(out)
    }

    /// Bots that currently hold at least one paused event.
    pub fn held_event_bots(&self, workspace: Option<&str>) -> Result<Vec<BotId>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare(
            "SELECT DISTINCT bot_id FROM bot_event_log WHERE state = 'held' \
             AND EXISTS (SELECT 1 FROM bot_automations a WHERE a.bot_id = bot_event_log.bot_id \
                         AND ((?1 IS NULL AND a.target_kind = 'projectless') \
                              OR a.target_workspace = ?1)) ORDER BY bot_id",
        )?;
        let rows = stmt.query_map([workspace], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(BotId::new(row?));
        }
        Ok(out)
    }

    pub fn queued_automation_runs_for_bot(
        &self,
        bot_id: &BotId,
    ) -> Result<Vec<BotAutomationRunRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!(
            "SELECT {RUN_COLUMNS} FROM bot_automation_runs WHERE bot_id = ?1 \
             AND state = 'queued' AND (retry_at IS NULL OR retry_at <= ?2) \
             ORDER BY created_at ASC, id ASC"
        );
        let now = now_rfc3339();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![bot_id.as_str(), now], Self::run_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(BotError::from)
    }

    /// (active, queued) counts for one Bot. Active means a live Runtime
    /// session is owned or waiting; queued means waiting for a slot.
    pub fn automation_run_counts(&self, bot_id: &BotId) -> Result<(usize, usize), BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active: i64 = conn.query_row(
            "SELECT COUNT(*) FROM bot_automation_runs WHERE bot_id = ?1 \
             AND state IN ('running', 'waiting_approval', 'waiting_clarification', 'waiting_workers')",
            params![bot_id.as_str()],
            |row| row.get(0),
        )?;
        let queued: i64 = conn.query_row(
            "SELECT COUNT(*) FROM bot_automation_runs WHERE bot_id = ?1 \
             AND state IN ('queued', 'paused')",
            params![bot_id.as_str()],
            |row| row.get(0),
        )?;
        Ok((active.max(0) as usize, queued.max(0) as usize))
    }

    pub fn attach_run_session(
        &self,
        id: &BotAutomationRunId,
        session_id: &SessionId,
        session_source: Option<&str>,
    ) -> Result<bool, BotError> {
        let now = now_rfc3339();
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed = conn.execute(
            "UPDATE bot_automation_runs SET session_id = ?2, session_source = ?4, updated_at = ?3 \
             WHERE id = ?1 AND (session_id IS NULL OR session_id = ?2) AND (session_source IS NULL OR session_source=?4)",
            params![id.as_str(), session_id.as_str(), now, session_source],
        )?;
        Ok(changed > 0)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_run_baseline(
        &self,
        id: &BotAutomationRunId,
        baseline_sequence: i64,
        baseline_turn_ordinal: Option<i64>,
        baseline_message_count: i64,
        baseline_requests: u64,
        baseline_input_tokens: u64,
        baseline_output_tokens: u64,
        submitted_at: &str,
    ) -> Result<(), BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute(
            "UPDATE bot_automation_runs SET baseline_sequence = ?2, \
             baseline_turn_ordinal = ?3, baseline_message_count = ?4, baseline_requests = ?5, \
             baseline_input_tokens = ?6, baseline_output_tokens = ?7, submitted_at = ?8, \
             updated_at = ?8 WHERE id = ?1",
            params![
                id.as_str(),
                baseline_sequence,
                baseline_turn_ordinal,
                baseline_message_count,
                baseline_requests.min(i64::MAX as u64) as i64,
                baseline_input_tokens.min(i64::MAX as u64) as i64,
                baseline_output_tokens.min(i64::MAX as u64) as i64,
                submitted_at,
            ],
        )?;
        Ok(())
    }

    pub fn mark_run_running(
        &self,
        id: &BotAutomationRunId,
        turn_ordinal: i64,
        started_at: &str,
    ) -> Result<bool, BotError> {
        let now = now_rfc3339();
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE bot_automation_runs SET state = 'running', \
             turn_ordinal = COALESCE(turn_ordinal, ?2), \
             started_at = COALESCE(started_at, ?3), updated_at = ?4 \
             WHERE id = ?1 AND state IN ('queued', 'paused', 'running')",
            params![id.as_str(), turn_ordinal, started_at, now],
        )?;
        if changed > 0 {
            tx.execute(
                "UPDATE bot_tasks SET execution_session_id = (SELECT session_id FROM bot_automation_runs WHERE id = ?1), execution_session_source=(SELECT session_source FROM bot_automation_runs WHERE id=?1)
                 WHERE origin_run_id = ?1 AND execution_session_id IS NULL",
                params![id.as_str()],
            )?;
        }
        tx.commit()?;
        Ok(changed > 0)
    }

    /// Fence peer Hosts at the exact parent turn. An existing intent may
    /// be taken over only after its owner boot is proven dead and the
    /// Runtime has been checked for a prior admission. The second CAS
    /// by the same boot also fences revocation during async grant checks.
    pub fn claim_worker_wake(
        &self,
        run: &BotAutomationRunRecord,
        boot: &leveler_core::BootId,
        task_version: u64,
        bot_version: u64,
        batch: &[(&str, u32, u64)],
    ) -> Result<bool, BotError> {
        if batch.is_empty() {
            return Ok(false);
        }
        // Taking over or dismissing a settled Worker can leave the Task
        // version unchanged. Fence every result in the notice atomically.
        let batch = serde_json::to_string(batch)
            .map_err(|error| BotError::internal(format!("serialize wake batch: {error}")))?;
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed = conn.execute(
            "UPDATE bot_automation_runs SET worker_wake_boot=?1, updated_at=?2
             WHERE id=?3 AND state='waiting_workers' AND turn_ordinal=?4
               AND worker_wake_boot IS ?5 AND cancel_requested=0
               AND (worker_wake_boot IS NOT ?1 OR EXISTS (
                    SELECT 1 FROM bot_automations a WHERE a.id=bot_automation_runs.automation_id
                    AND a.bot_id=bot_automation_runs.bot_id AND a.enabled=1
                    AND a.definition_hash=bot_automation_runs.grant_revision))
               AND EXISTS (SELECT 1 FROM bots b WHERE b.id=bot_automation_runs.bot_id
                    AND b.lifecycle='active' AND b.config_version=?6)
               AND EXISTS (SELECT 1 FROM bot_tasks t WHERE t.id=bot_automation_runs.task_id
                    AND t.origin_run_id=?3 AND t.version=?7 AND t.cancel_requested=0
                    AND t.state IN ('working','waiting','planned','needs_user'))
               AND NOT EXISTS (SELECT 1 FROM json_each(?8) item WHERE NOT EXISTS (
                    SELECT 1 FROM bot_workers w WHERE w.id=json_extract(item.value, '$[0]')
                    AND w.bot_id=bot_automation_runs.bot_id AND w.task_id=bot_automation_runs.task_id
                    AND w.attempt=json_extract(item.value, '$[1]')
                    AND w.version=json_extract(item.value, '$[2]')
                    AND w.state IN ('completed','failed') AND w.dismissed=0 AND w.takeover_by IS NULL
                    AND NOT EXISTS (SELECT 1 FROM bot_automation_worker_usage u WHERE u.worker_id=w.id)))
               AND NOT EXISTS (SELECT 1 FROM bot_workers w WHERE w.task_id=bot_automation_runs.task_id
                    AND w.state IN ('created','preparing','running','waiting_user')
                    AND NOT EXISTS (SELECT 1 FROM bot_automation_worker_usage u WHERE u.worker_id=w.id))",
            params![
                boot.as_str(), now_rfc3339(), run.id.as_str(),
                run.turn_ordinal, run.worker_wake_boot, bot_version, task_version, batch
            ],
        )?;
        Ok(changed == 1)
    }

    /// Confirm the exact next turn, including after a lost acknowledgement.
    /// A concurrent cancellation must remain visible to the new turn.
    pub fn mark_run_woken(
        &self,
        run: &BotAutomationRunRecord,
        turn_ordinal: i64,
    ) -> Result<bool, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed = conn.execute(
            "UPDATE bot_automation_runs SET state='running', outcome=NULL, stop=NULL,
             reason=NULL, error=NULL, turn_ordinal=?2, worker_wake_turn=?2,
             worker_wake_boot=NULL, updated_at=?3
             WHERE id=?1 AND state='waiting_workers' AND turn_ordinal=?2-1
             AND worker_wake_boot=?4",
            params![
                run.id.as_str(),
                turn_ordinal,
                now_rfc3339(),
                run.worker_wake_boot
            ],
        )?;
        drop(conn);
        if changed > 0 {
            self.signal_change();
        }
        Ok(changed == 1)
    }

    pub fn mark_run_waiting(
        &self,
        run: &BotAutomationRunRecord,
        state: BotAutomationRunState,
    ) -> Result<bool, BotError> {
        debug_assert!(matches!(
            state,
            BotAutomationRunState::Running
                | BotAutomationRunState::WaitingApproval
                | BotAutomationRunState::WaitingClarification
        ));
        let now = now_rfc3339();
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed = conn.execute(
            "UPDATE bot_automation_runs SET state = ?2, updated_at = ?3 \
             WHERE id = ?1 AND turn_ordinal IS ?4 AND state IN ('running', 'waiting_approval', 'waiting_clarification')",
            params![run.id.as_str(), state.as_str(), now, run.turn_ordinal],
        )?;
        Ok(changed > 0)
    }

    /// Move an active or queued run into a new state. Only rows currently in
    /// one of `from` change; `None` means another reconciler already settled
    /// or advanced it.
    #[allow(clippy::too_many_arguments)]
    pub fn set_run_state(
        &self,
        id: &BotAutomationRunId,
        from: &[BotAutomationRunState],
        expected_turn: Option<i64>,
        to: BotAutomationRunState,
        outcome: Option<&str>,
        stop: Option<&str>,
        reason: Option<&str>,
        error: Option<&str>,
        finished: bool,
    ) -> Result<Option<BotAutomationRunRecord>, BotError> {
        let now = now_rfc3339();
        let placeholders = from
            .iter()
            .map(|state| format!("'{}'", state.as_str()))
            .collect::<Vec<_>>()
            .join(", ");
        if placeholders.is_empty() {
            return Err(BotError::internal(
                "set_run_state requires at least one expected state",
            ));
        }
        let sql = format!(
            "UPDATE bot_automation_runs SET state = ?2, outcome = COALESCE(?3, outcome), \
             stop = COALESCE(?4, stop), reason = COALESCE(?5, reason), \
             error = COALESCE(?6, error), \
             finished_at = CASE WHEN ?7 THEN COALESCE(finished_at, ?8) ELSE finished_at END, \
             updated_at = ?8 WHERE id = ?1 AND turn_ordinal IS ?9 AND state IN ({placeholders})"
        );
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed = conn.execute(
            &sql,
            params![
                id.as_str(),
                to.as_str(),
                outcome,
                stop,
                reason,
                error,
                finished,
                now,
                expected_turn
            ],
        )?;
        drop(conn);
        if changed == 0 {
            return Ok(None);
        }
        self.signal_change();
        self.automation_run(id)
    }

    /// Settle a run into a terminal state and append its
    /// `automation_run_terminal` event in one transaction, so a crash can
    /// never leave a terminal run whose terminal event is missing.
    #[allow(clippy::too_many_arguments)]
    pub fn settle_automation_run(
        &self,
        id: &BotAutomationRunId,
        from: &[BotAutomationRunState],
        expected_turn: Option<i64>,
        to: BotAutomationRunState,
        outcome: Option<&str>,
        stop: Option<&str>,
        reason: Option<&str>,
        error: Option<&str>,
        usage: Option<&BotAutomationUsage>,
    ) -> Result<Option<BotAutomationRunRecord>, BotError> {
        if !to.is_terminal() {
            return Err(BotError::internal(
                "settle_automation_run requires a terminal state",
            ));
        }
        let now = now_rfc3339();
        let placeholders = from
            .iter()
            .map(|state| format!("'{}'", state.as_str()))
            .collect::<Vec<_>>()
            .join(", ");
        if placeholders.is_empty() {
            return Err(BotError::internal(
                "settle_automation_run requires at least one expected state",
            ));
        }
        let usage_json = match usage {
            Some(usage) => Some(
                serde_json::to_string(usage)
                    .map_err(|error| BotError::internal(format!("serialize run usage: {error}")))?,
            ),
            None => None,
        };
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let sql = format!(
            "UPDATE bot_automation_runs SET state = ?2, outcome = COALESCE(?3, outcome), \
             stop = COALESCE(?4, stop), reason = COALESCE(?5, reason), \
             error = COALESCE(?6, error), usage_json = COALESCE(?7, usage_json), \
             finished_at = COALESCE(finished_at, ?8), updated_at = ?8, worker_wake_boot = NULL \
             WHERE id = ?1 AND turn_ordinal IS ?9 AND state IN ({placeholders})
             AND (state != 'waiting_workers' OR (
                (?2 != 'completed' OR EXISTS (
                    SELECT 1 FROM bot_tasks t WHERE t.id = bot_automation_runs.task_id
                    AND t.state = 'done' AND t.completion_json IS NOT NULL
                ))
                AND (?3 IS NOT 'task_incomplete' OR NOT EXISTS (
                    SELECT 1 FROM bot_tasks t WHERE t.id = bot_automation_runs.task_id AND t.state = 'done'
                ))
             ))
             AND NOT EXISTS (
                SELECT 1 FROM bot_workers w JOIN bot_tasks t ON t.id = w.task_id
                WHERE t.origin_run_id = ?1 AND w.state IN ('created','preparing','running','waiting_user')
                AND NOT EXISTS (SELECT 1 FROM bot_automation_worker_usage u WHERE u.worker_id = w.id)
             )"
        );
        let changed = tx.execute(
            &sql,
            params![
                id.as_str(),
                to.as_str(),
                outcome,
                stop,
                reason,
                error,
                usage_json,
                now,
                expected_turn
            ],
        )?;
        if changed == 0 {
            tx.commit()?;
            return Ok(None);
        }
        let select = format!("SELECT {RUN_COLUMNS} FROM bot_automation_runs WHERE id = ?1");
        let settled = tx.query_row(&select, params![id.as_str()], Self::run_from_row)?;
        append_run_terminal_event(&tx, &settled, &now)?;
        // A terminal run drops out of the recovery queue. Its backoff and
        // task projections must be durable before that can happen.
        Self::record_automation_result(&tx, &settled)?;
        if let Some(task_id) = &settled.task_id {
            Self::project_task_in_transaction(&tx, task_id, |state| {
                use BotAutomationRunState as Run;
                use BotTaskState as Task;
                match (settled.state, state) {
                    (Run::Completed, Task::Working) => Some((
                        Task::Waiting,
                        Some("automation run completed; review results"),
                    )),
                    (Run::Failed, Task::Planned | Task::Working)
                        if settled.outcome.as_deref() == Some("task_incomplete") =>
                    {
                        Some((
                            Task::Waiting,
                            Some("Worker results require review and verified acceptance"),
                        ))
                    }
                    (Run::Failed, Task::Waiting)
                        if settled.outcome.as_deref() == Some("task_incomplete") =>
                    {
                        None
                    }
                    (Run::Failed, Task::Planned | Task::Working | Task::Waiting) => {
                        Some((Task::Failed, Some("automation run failed")))
                    }
                    (
                        Run::Cancelled,
                        Task::Planned | Task::Working | Task::Waiting | Task::NeedsUser,
                    ) => Some((Task::Cancelled, Some("automation run cancelled"))),
                    (
                        Run::Interrupted | Run::Unknown,
                        Task::Planned | Task::Working | Task::Waiting,
                    ) => Some((
                        Task::NeedsUser,
                        Some("automation run outcome unknown; review and retry or cancel"),
                    )),
                    _ => None,
                }
            })?;
        }

        tx.execute(
            "INSERT INTO bot_audit(bot_id, actor, action, detail_json, at) \
             VALUES (?1, 'host', 'automation_run_settled', ?2, ?3)",
            params![
                settled.bot_id.as_str(),
                serde_json::json!({
                    "run_id": settled.id,
                    "automation_id": settled.automation_id,
                    "state": settled.state.as_str(),
                    "outcome": settled.outcome,
                    "reason": settled.reason,
                })
                .to_string(),
                now,
            ],
        )?;
        tx.commit()?;
        drop(conn);
        self.signal_change();
        self.automation_run(id)
    }

    /// Track time spent waiting for a human decision so it does not consume
    /// the mechanical duration budget. Repeated calls while already waiting
    /// or not waiting are idempotent.
    pub fn note_run_waiting(
        &self,
        id: &BotAutomationRunId,
        waiting: bool,
        now: &str,
    ) -> Result<(), BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if waiting {
            conn.execute(
                "UPDATE bot_automation_runs SET waiting_since = COALESCE(waiting_since, ?2), \
                 updated_at = ?2 WHERE id = ?1 AND waiting_since IS NULL",
                params![id.as_str(), now],
            )?;
        } else {
            let since: Option<Option<String>> = conn
                .query_row(
                    "SELECT waiting_since FROM bot_automation_runs WHERE id = ?1",
                    params![id.as_str()],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(Some(since)) = since {
                let waited = chrono::DateTime::parse_from_rfc3339(&since)
                    .ok()
                    .and_then(|started| {
                        chrono::DateTime::parse_from_rfc3339(now)
                            .ok()
                            .map(|now| now.signed_duration_since(started))
                    })
                    .map(|duration| duration.num_seconds().max(0))
                    .unwrap_or(0);
                conn.execute(
                    "UPDATE bot_automation_runs SET waited_secs = waited_secs + ?2, \
                     waiting_since = NULL, updated_at = ?3 WHERE id = ?1 AND waiting_since = ?4",
                    params![id.as_str(), waited, now, since],
                )?;
            }
        }
        Ok(())
    }

    pub fn request_run_cancel(
        &self,
        id: &BotAutomationRunId,
        reason: &str,
        origin: &str,
    ) -> Result<Option<BotAutomationRunRecord>, BotError> {
        let now = now_rfc3339();
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute(
            "UPDATE bot_automation_runs SET cancel_requested = 1, \
             cancel_reason = COALESCE(cancel_reason, ?2), \
             cancel_origin = COALESCE(cancel_origin, ?3), updated_at = ?4 \
             WHERE id = ?1 AND cancel_requested = 0 \
             AND state IN ('queued', 'paused', 'running', 'waiting_approval', 'waiting_clarification', 'waiting_workers')",
            params![id.as_str(), reason, origin, now],
        )?;
        drop(conn);
        self.signal_change();
        self.automation_run(id)
    }

    /// Bounded retry for a run whose submission was definitely refused before
    /// admission. Only the current expected state changes; the next attempt
    /// keeps the same run id, session id and command identity.
    pub fn schedule_run_retry(
        &self,
        id: &BotAutomationRunId,
        from: BotAutomationRunState,
        attempt: u32,
        retry_at: &str,
        error: &str,
    ) -> Result<Option<BotAutomationRunRecord>, BotError> {
        let now = now_rfc3339();
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed = conn.execute(
            "UPDATE bot_automation_runs SET state = 'queued', attempt = ?2, retry_at = ?3, \
             error = ?4, updated_at = ?5 WHERE id = ?1 AND state = ?6",
            params![id.as_str(), attempt, retry_at, error, now, from.as_str()],
        )?;
        drop(conn);
        if changed == 0 {
            return Ok(None);
        }
        self.signal_change();
        self.automation_run(id)
    }

    // ---- Event inbox ----

    pub fn event_log_for_bot(
        &self,
        bot_id: &BotId,
        limit: u32,
    ) -> Result<Vec<BotEventLogRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!(
            "SELECT {EVENT_COLUMNS} FROM bot_event_log WHERE bot_id = ?1 \
             ORDER BY created_at DESC, id DESC LIMIT ?2"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            params![bot_id.as_str(), i64::from(limit.max(1))],
            Self::event_log_from_row,
        )?;
        rows.collect::<Result<Vec<_>, _>>().map_err(BotError::from)
    }

    /// Pending inbox rows that are due for evaluation. A row in retry
    /// backoff is skipped until its `next_attempt_at`.
    pub fn pending_event_log(
        &self,
        workspace: Option<&str>,
        limit: usize,
    ) -> Result<Vec<BotEventLogRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = now_rfc3339();
        let sql = format!(
            "SELECT {EVENT_COLUMNS} FROM bot_event_log WHERE state = 'pending' \
             AND (next_attempt_at IS NULL OR next_attempt_at <= ?1) \
             AND EXISTS (SELECT 1 FROM bot_automations a WHERE a.bot_id = bot_event_log.bot_id \
                         AND ((?3 IS NULL AND a.target_kind = 'projectless') \
                              OR a.target_workspace = ?3)) \
             ORDER BY created_at ASC, id ASC LIMIT ?2"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            params![now, limit as i64, workspace],
            Self::event_log_from_row,
        )?;
        rows.collect::<Result<Vec<_>, _>>().map_err(BotError::from)
    }

    /// Resume held events for one Bot: fresh events return to `pending`, and
    /// events older than the hold grace are `expired` instead of executing
    /// late. Returns `(released, expired)`.
    pub fn release_held_events(
        &self,
        bot_id: &BotId,
        now: chrono::DateTime<chrono::Utc>,
        max_age_secs: i64,
    ) -> Result<(usize, usize), BotError> {
        let now_text = leveler_schedule_timestamp(now);
        let threshold = now - chrono::Duration::seconds(max_age_secs.max(0));
        let threshold_text = leveler_schedule_timestamp(threshold);
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let expired = tx.execute(
            "UPDATE bot_event_log SET state = 'expired', \
             reason = 'held_expired: the event outlived the hold grace', updated_at = ?3 \
             WHERE bot_id = ?1 AND state = 'held' AND created_at < ?2",
            params![bot_id.as_str(), threshold_text, now_text],
        )?;
        let released = tx.execute(
            "UPDATE bot_event_log SET state = 'pending', reason = NULL, updated_at = ?2 \
             WHERE bot_id = ?1 AND state = 'held'",
            params![bot_id.as_str(), now_text],
        )?;
        tx.commit()?;
        Ok((released, expired))
    }

    pub fn set_event_state(
        &self,
        id: &str,
        state: &str,
        reason: Option<&str>,
        matched_runs: Option<u32>,
    ) -> Result<bool, BotError> {
        let now = now_rfc3339();
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed = conn.execute(
            "UPDATE bot_event_log SET state = ?2, reason = COALESCE(?3, reason), \
             matched_runs = COALESCE(?4, matched_runs), updated_at = ?5 WHERE id = ?1",
            params![id, state, reason, matched_runs.map(i64::from), now],
        )?;
        Ok(changed > 0)
    }

    /// Record one failed inbox processing attempt. Retryable failures stay
    /// `pending` with an exponential `next_attempt_at`; the final attempt
    /// dead-letters the row as `failed` with its error.
    pub fn fail_event_processing(
        &self,
        id: &str,
        attempts: u32,
        next_attempt_at: Option<&str>,
        error: &str,
    ) -> Result<bool, BotError> {
        let now = now_rfc3339();
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let final_attempt = next_attempt_at.is_none();
        let changed = conn.execute(
            "UPDATE bot_event_log SET attempts = ?2, \
             state = CASE WHEN ?3 THEN 'failed' ELSE 'pending' END, \
             reason = ?4, next_attempt_at = ?5, updated_at = ?6 WHERE id = ?1",
            params![
                id,
                i64::from(attempts),
                final_attempt,
                error,
                next_attempt_at,
                now
            ],
        )?;
        Ok(changed > 0)
    }

    /// Prune the oldest handled inbox rows beyond the retention bound.
    pub fn prune_event_log(&self, bot_id: &BotId) -> Result<usize, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed = conn.execute(
            "DELETE FROM bot_event_log WHERE bot_id = ?1 AND state IN \
             ('processed', 'suppressed', 'expired') AND id NOT IN (\
               SELECT id FROM bot_event_log WHERE bot_id = ?1 \
               ORDER BY created_at DESC, id DESC LIMIT ?2)",
            params![bot_id.as_str(), BOT_EVENT_LOG_RETENTION as i64],
        )?;
        Ok(changed)
    }

    // ---- Wake-event bounded retry (R2 bot_events) ----

    /// Record a failed wake admission. The event returns to `pending` with
    /// backoff until the attempt bound, then becomes `failed` with its error.
    pub fn defer_events_after_failure(
        &self,
        ids: &[String],
        request_id: &str,
        error: &str,
    ) -> Result<(usize, usize), BotError> {
        let now = leveler_core::now();
        let now_text = leveler_schedule_timestamp(now);
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut deferred = 0usize;
        let mut failed = 0usize;
        for id in ids {
            let attempts: Option<i64> = conn
                .query_row(
                    "SELECT attempts FROM bot_events WHERE id = ?1 AND delivery_request_id = ?2 \
                     AND state = 'delivering'",
                    params![id, request_id],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(attempts) = attempts else {
                continue;
            };
            let attempts = attempts.max(0) as u32 + 1;
            if attempts >= BOT_EVENT_MAX_DELIVERY_ATTEMPTS {
                conn.execute(
                    "UPDATE bot_events SET state = 'failed', delivery_request_id = NULL, \
                     attempts = ?2, error = ?3, next_attempt_at = NULL, updated_at = ?4 \
                     WHERE id = ?1",
                    params![id, i64::from(attempts), error, now_text],
                )?;
                failed += 1;
            } else {
                let retry_at = now
                    + chrono::Duration::seconds(
                        event_delivery_backoff_secs(attempts).min(i64::MAX as u64) as i64,
                    );
                conn.execute(
                    "UPDATE bot_events SET state = 'pending', delivery_request_id = NULL, \
                     attempts = ?2, error = ?3, next_attempt_at = ?4, updated_at = ?5 \
                     WHERE id = ?1",
                    params![
                        id,
                        i64::from(attempts),
                        error,
                        leveler_schedule_timestamp(retry_at),
                        now_text
                    ],
                )?;
                deferred += 1;
            }
        }
        Ok((deferred, failed))
    }
}

fn leveler_schedule_timestamp(value: chrono::DateTime<chrono::Utc>) -> String {
    value.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn trigger_kind(new: &NewAutomation) -> &'static str {
    trigger_kind_value(&new.trigger)
}

fn trigger_kind_value(trigger: &BotAutomationTrigger) -> &'static str {
    match trigger {
        BotAutomationTrigger::Schedule { .. } => "schedule",
        BotAutomationTrigger::Event { .. } => "event",
    }
}

fn source_kind(source: &BotAutomationSource) -> &'static str {
    match source {
        BotAutomationSource::Manual => "manual",
        BotAutomationSource::Schedule { .. } => "schedule",
        BotAutomationSource::Event { .. } => "event",
    }
}

/// Append one event-inbox row. `INSERT OR IGNORE` on the event id makes
/// duplicate delivery of the same event a no-op (returning `false`).
pub(super) fn append_event_log(conn: &Connection, event: &NewBotEvent) -> Result<bool, BotError> {
    let now = now_rfc3339();
    let inserted = conn.execute(
        "INSERT INTO bot_event_log(id, bot_id, task_id, worker_id, run_id, kind, source, \
         payload_json, origin_run_id, origin_automation_id, chain_json, chain_depth, state, \
         reason, matched_runs, attempts, next_attempt_at, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 'pending', NULL, 0, 0, NULL, \
         ?13, ?13) ON CONFLICT(id) DO NOTHING",
        params![
            event.id,
            event.bot_id.as_str(),
            event.task_id.as_ref().map(BotTaskId::as_str),
            event.worker_id.as_ref().map(BotWorkerId::as_str),
            event.run_id.as_ref().map(BotAutomationRunId::as_str),
            event.kind.as_str(),
            event.source,
            clip_payload(&event.payload),
            event.origin_run_id,
            event.origin_automation_id,
            chain_json(&event.chain),
            event.chain_depth as i64,
            now,
        ],
    )?;
    Ok(inserted > 0)
}

/// Append a `task_state_changed` event inside the task transition
/// transaction. The event id is derived from the new task version, so the
/// same transition version can never emit two distinct events.
#[allow(clippy::too_many_arguments)]
pub(super) fn append_task_state_event(
    conn: &Connection,
    task_id: &BotTaskId,
    bot_id: &BotId,
    from: BotTaskState,
    to: BotTaskState,
    reason: Option<&str>,
    new_version: u64,
    now: &str,
) -> Result<bool, BotError> {
    let origin: Option<(Option<String>, Option<String>, String, i64)> = conn
        .query_row(
            "SELECT origin_run_id, origin_automation_id, chain_json, chain_depth \
             FROM bot_tasks WHERE id = ?1",
            params![task_id.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    let (origin_run_id, origin_automation_id, chain, chain_depth) = match origin {
        Some((run, automation, chain, depth)) => {
            (run, automation, parse_chain(&chain)?, depth.max(0) as u32)
        }
        None => (None, None, Vec::new(), 0),
    };
    let payload = serde_json::json!({
        "task_id": task_id,
        "from": from.as_str(),
        "to": to.as_str(),
        "reason": reason,
        "version": new_version,
    });
    let id = format!("task_state:{}:{}:{}", task_id, new_version, to.as_str());
    let inserted = conn.execute(
        "INSERT INTO bot_event_log(id, bot_id, task_id, worker_id, run_id, kind, source, \
         payload_json, origin_run_id, origin_automation_id, chain_json, chain_depth, state, \
         reason, matched_runs, attempts, next_attempt_at, created_at, updated_at) \
         VALUES (?1, ?2, ?3, NULL, NULL, 'task_state_changed', 'task', ?4, ?5, ?6, ?7, ?8, \
         'pending', NULL, 0, 0, NULL, ?9, ?9) ON CONFLICT(id) DO NOTHING",
        params![
            id,
            bot_id.as_str(),
            task_id.as_str(),
            clip_payload(&payload),
            origin_run_id,
            origin_automation_id,
            chain_json(&chain),
            chain_depth as i64,
            now,
        ],
    )?;
    Ok(inserted > 0)
}

/// Append an `interaction_resolved` event for one human-side Runtime
/// resolution. The causal chain is looked up from the run or Worker session
/// that owns the interaction's session.
#[allow(clippy::too_many_arguments)]
pub(super) fn append_interaction_event(
    conn: &Connection,
    bot_id: &BotId,
    session_id: &SessionId,
    source_id: &str,
    kind: BotInteractionKind,
    request_id: &str,
    state: BotInteractionState,
    now: &str,
) -> Result<bool, BotError> {
    let (chain, chain_depth, origin_run_id, origin_automation_id) =
        session_chain(conn, session_id, Some(source_id), bot_id)?;
    let payload = serde_json::json!({
        "session_id": session_id,
        "kind": kind,
        "request_id": request_id,
        "state": state.as_str(),
    });
    let id = format!(
        "interaction:{}:{}:{}:{}",
        session_id,
        kind.as_str(),
        request_id,
        state.as_str()
    );
    let inserted = conn.execute(
        "INSERT INTO bot_event_log(id, bot_id, task_id, worker_id, run_id, kind, source, \
         payload_json, origin_run_id, origin_automation_id, chain_json, chain_depth, state, \
         reason, matched_runs, attempts, next_attempt_at, created_at, updated_at) \
         VALUES (?1, ?2, NULL, NULL, NULL, 'interaction_resolved', 'interaction', ?3, ?4, ?5, ?6, \
         ?7, 'pending', NULL, 0, 0, NULL, ?8, ?8) ON CONFLICT(id) DO NOTHING",
        params![
            id,
            bot_id.as_str(),
            clip_payload(&payload),
            origin_run_id,
            origin_automation_id,
            chain_json(&chain),
            chain_depth as i64,
            now,
        ],
    )?;
    Ok(inserted > 0)
}

/// Causal chain of events produced by work inside `session_id`: an automation
/// run's session adds that rule to its chain; a Worker session inherits its
/// task's chain. Unknown sessions have an empty chain.
pub(super) fn session_chain(
    conn: &Connection,
    session_id: &SessionId,
    source_id: Option<&str>,
    bot_id: &BotId,
) -> Result<(Vec<String>, u32, Option<String>, Option<String>), BotError> {
    if let Some((chain_text, _depth, run_id, automation_id)) = conn
        .query_row(
            "SELECT chain_json, chain_depth, id, automation_id FROM bot_automation_runs \
             WHERE session_id = ?1 AND session_source=?2 AND bot_id=?3 ORDER BY created_at DESC, id DESC LIMIT 1",
            params![session_id.as_str(),source_id,bot_id.as_str()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .optional()?
    {
        let mut chain = parse_chain(&chain_text)?;
        chain.push(automation_id.clone());
        let depth = chain.len() as u32;
        return Ok((chain, depth, Some(run_id), Some(automation_id)));
    }
    if let Some((chain_text, depth, run_id, automation_id)) = conn
        .query_row(
            "SELECT t.chain_json, t.chain_depth, t.origin_run_id, t.origin_automation_id \
             FROM bot_workers w JOIN bot_tasks t ON t.id = w.task_id \
             WHERE w.session_id = ?1 AND coalesce(w.session_source,t.execution_session_source)=?2 AND w.bot_id=?3",
            params![session_id.as_str(),source_id,bot_id.as_str()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()?
    {
        let chain = parse_chain(&chain_text)?;
        let depth = depth.max(0) as u32;
        return Ok((chain, depth, run_id, automation_id));
    }
    Ok((Vec::new(), 0, None, None))
}

/// Append the `automation_run_terminal` event for a settled run. The event's
/// chain includes the run's own rule, so a rule can never be re-triggered by
/// its own terminal event.
pub(super) fn append_run_terminal_event(
    conn: &Connection,
    run: &BotAutomationRunRecord,
    now: &str,
) -> Result<bool, BotError> {
    let mut chain = run.chain.clone();
    chain.push(run.automation_id.to_string());
    let depth = chain.len() as u32;
    let payload = serde_json::json!({
        "run_id": run.id,
        "automation_id": run.automation_id,
        "automation_name": run.automation_name,
        "task_id": run.task_id,
        "state": run.state.as_str(),
        "outcome": run.outcome,
        "reason": run.reason,
    });
    let id = format!("automation_run_terminal:{}", run.id);
    let inserted = conn.execute(
        "INSERT INTO bot_event_log(id, bot_id, task_id, worker_id, run_id, kind, source, \
         payload_json, origin_run_id, origin_automation_id, chain_json, chain_depth, state, \
         reason, matched_runs, attempts, next_attempt_at, created_at, updated_at) \
         VALUES (?1, ?2, ?3, NULL, ?4, 'automation_run_terminal', 'automation', ?5, ?4, ?6, ?7, \
         ?8, 'pending', NULL, 0, 0, NULL, ?9, ?9) ON CONFLICT(id) DO NOTHING",
        params![
            id,
            run.bot_id.as_str(),
            run.task_id.as_ref().map(BotTaskId::as_str),
            run.id.as_str(),
            clip_payload(&payload),
            run.automation_id.as_str(),
            chain_json(&chain),
            depth as i64,
            now,
        ],
    )?;
    Ok(inserted > 0)
}

/// Insert-time helper for the wake queue (`bot_events`) to mirror an event
/// into the unified event inbox. Existing worker events become triggerable
/// facts without changing the wake queue contract.
pub(super) fn append_wake_event_mirror(
    conn: &Connection,
    event_id: &str,
    bot_id: &BotId,
    task_id: &BotTaskId,
    worker_id: Option<&BotWorkerId>,
    kind: &str,
    payload: &Value,
) -> Result<bool, BotError> {
    let Some(event_kind) = BotEventKind::parse(kind) else {
        return Ok(false);
    };
    let origin: Option<(Option<String>, Option<String>, String, i64)> = conn
        .query_row(
            "SELECT origin_run_id, origin_automation_id, chain_json, chain_depth \
             FROM bot_tasks WHERE id = ?1",
            params![task_id.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    let (origin_run_id, origin_automation_id, chain, chain_depth) = match origin {
        Some((run, automation, chain, depth)) => {
            (run, automation, parse_chain(&chain)?, depth.max(0) as u32)
        }
        None => (None, None, Vec::new(), 0),
    };
    let source = if kind.starts_with("worker_") {
        "worker"
    } else {
        "system"
    };
    append_event_log(
        conn,
        &NewBotEvent {
            id: event_id.to_owned(),
            bot_id: bot_id.clone(),
            task_id: Some(task_id.clone()),
            worker_id: worker_id.cloned(),
            run_id: None,
            kind: event_kind,
            source: source.to_owned(),
            payload: payload.clone(),
            origin_run_id,
            origin_automation_id,
            chain,
            chain_depth,
        },
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    use leveler_client_protocol::bot_automation::{
        BotAutomationBudget, BotAutomationRunState, BotAutomationSource, BotEventKind,
    };
    use leveler_client_protocol::bot_work::event_delivery_backoff_secs;

    fn new_store() -> (tempfile::TempDir, BotStore) {
        let tmp = tempfile::tempdir().unwrap();
        let store = BotStore::open(tmp.path(), "test".into(), None).unwrap();
        (tmp, store)
    }

    fn event(id: &str) -> NewBotEvent {
        NewBotEvent {
            id: id.to_owned(),
            bot_id: BotId::new("bot_test"),
            task_id: Some(BotTaskId::new("btask_1")),
            worker_id: None,
            run_id: None,
            kind: BotEventKind::TaskStateChanged,
            source: "task".into(),
            payload: serde_json::json!({"to": "waiting"}),
            origin_run_id: None,
            origin_automation_id: None,
            chain: Vec::new(),
            chain_depth: 0,
        }
    }

    fn run(id: &str, key: &str, state: BotAutomationRunState) -> NewAutomationRun {
        NewAutomationRun {
            id: BotAutomationRunId::new(id),
            bot_id: BotId::new("bot_test"),
            automation_id: BotAutomationId::new("bauto_1"),
            automation_name: "Rule".into(),
            grant_revision: "test".into(),
            target: BotExecutionTarget::Project {
                path: "/fixture".into(),
            },
            source: BotAutomationSource::Manual,
            source_key: key.into(),
            trigger_detail: Some("manual".into()),
            chain: Vec::new(),
            chain_depth: 0,
            initial_state: state,
            budget: BotAutomationBudget::default(),
            session_request_id: format!("automation-run-session-{id}"),
            prompt_text: "[automation-run] do it".into(),
            marker: format!("[automation-run:{id}]"),
        }
    }

    #[test]
    fn delete_removes_only_its_own_frozen_worker_usage() {
        use leveler_client_protocol::bot::BotConfig;
        let (_home, store) = new_store();
        let setup = |name: &str| {
            let (bot, _) = store
                .create_with_receipt(
                    name,
                    "",
                    BotConfig {
                        default_workspace: None,
                        model: None,
                        thinking: None,
                        permission_mode: leveler_client_protocol::PermissionProfile::Assisted,
                    },
                    None,
                    "user:local",
                    None,
                )
                .unwrap();
            let mut scheduled = run(name, name, BotAutomationRunState::Queued);
            scheduled.bot_id = bot.id.clone();
            store.enqueue_automation_run(&scheduled, None, 2).unwrap();
            let worker = BotWorkerId::new(format!("worker_{name}"));
            store
                .record_automation_worker_usage_snapshot(
                    &worker,
                    scheduled.id.as_str(),
                    &BotAutomationUsage {
                        requests: 3,
                        ..Default::default()
                    },
                )
                .unwrap();
            (bot.id, worker)
        };
        let (deleted, worker) = setup("deleted");
        let (_, retained) = setup("retained");
        store.begin_delete(&deleted, "user:local").unwrap();
        let usage = |worker| store.automation_worker_usage_snapshot(worker).unwrap();
        assert_eq!(usage(&worker).unwrap().requests, 3);
        store.delete_row(&deleted, "user:local").unwrap();
        let after_delete = usage(&worker);
        // A concurrent Host may already have read the old Worker and
        // fetched its usage, but not yet written the attribution snapshot.
        store
            .record_automation_worker_usage_snapshot(
                &worker,
                "deleted",
                &BotAutomationUsage::default(),
            )
            .unwrap();
        assert_eq!((after_delete, usage(&worker)), (None, None));
        assert_eq!(usage(&retained).unwrap().requests, 3);
    }

    #[test]
    fn run_session_authority_never_follows_a_collision_in_a_peer_store() {
        let home = tempfile::tempdir().unwrap();
        let owner = BotStore::open(home.path(), "A".into(), Some("/fixture".into())).unwrap();
        let peer = BotStore::open(home.path(), "B".into(), Some("/peer".into())).unwrap();
        let queued = run("brun_local", "manual:local", BotAutomationRunState::Queued);
        owner.enqueue_automation_run(&queued, None, 2).unwrap();
        let sid = SessionId::generate();
        // An older v3 binding has a fixed target, but no explicit source yet.
        assert!(owner.attach_run_session(&queued.id, &sid, None).unwrap());
        for source in [None, Some("A")] {
            assert!(owner.attach_run_session(&queued.id, &sid, source).unwrap());
            let current = owner.automation_for_session(&sid).unwrap().unwrap();
            assert_eq!(current.id, queued.id);
            assert!(owner.owns_run_session(&current));
            assert!(!peer.owns_run_session(&current));
            assert!(peer.automation_for_session(&sid).unwrap().is_none());
            assert!(
                peer.run_sessions_for_bot(&queued.bot_id)
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(
                owner.run_sessions_for_bot(&queued.bot_id).unwrap(),
                std::slice::from_ref(&sid)
            );
        }
        assert!(
            !peer
                .attach_run_session(&queued.id, &sid, Some("B"))
                .unwrap()
        );
        assert_eq!(
            owner
                .automation_for_session(&sid)
                .unwrap()
                .unwrap()
                .session_source
                .as_deref(),
            Some("A")
        );
    }

    #[test]
    fn duplicate_event_ids_are_ignored_once() {
        let (_tmp, store) = new_store();
        let conn = store.inner.conn.lock().unwrap();
        assert!(append_event_log(&conn, &event("event-1")).unwrap());
        assert!(!append_event_log(&conn, &event("event-1")).unwrap());
        drop(conn);
        let events = store
            .event_log_for_bot(&BotId::new("bot_test"), 10)
            .unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].state, "pending");
        assert_eq!(events[0].matched_runs, 0);
    }

    #[test]
    fn cancelled_run_commits_task_projection_before_host_acknowledgement() {
        let (_tmp, store) = new_store();
        let task = NewRunTask {
            workspace: Some("/fixture".into()),
            workspace_kind: BotWorkspaceKind::Project,
            id: BotTaskId::new("btask_cancel"),
            title: "Task".into(),
            description: "work".into(),
        };
        let queued = run(
            "brun_cancel",
            "manual:cancel",
            BotAutomationRunState::Queued,
        );
        store
            .enqueue_automation_run(&queued, Some(&task), 2)
            .unwrap();
        store
            .request_run_cancel(&queued.id, "stop", "user")
            .unwrap();
        let settle = || {
            store
                .settle_automation_run(
                    &queued.id,
                    &[BotAutomationRunState::Queued],
                    None,
                    BotAutomationRunState::Cancelled,
                    Some("cancelled"),
                    Some("cancelled"),
                    Some("stop"),
                    None,
                    None,
                )
                .unwrap()
        };
        assert!(settle().is_some());
        let projected = store.task(&task.id).unwrap().unwrap();
        assert_eq!(projected.state, BotTaskState::Cancelled);
        assert!(settle().is_none());
        assert_eq!(
            store.task(&task.id).unwrap().unwrap().version,
            projected.version
        );
    }

    #[test]
    fn run_source_key_is_idempotent_and_queue_overflow_is_recorded() {
        let (_tmp, store) = new_store();
        let task = |id: &str| NewRunTask {
            workspace: Some("/fixture".into()),
            workspace_kind: BotWorkspaceKind::Project,
            id: BotTaskId::new(id),
            title: "Task".into(),
            description: "work".into(),
        };
        let first = store
            .enqueue_automation_run(
                &run("brun_1", "manual:req-1", BotAutomationRunState::Queued),
                Some(&task("btask_run_1")),
                2,
            )
            .unwrap();
        assert!(first.created);
        assert!(!first.queue_full);
        assert_eq!(
            first.run.task_id.as_ref().map(BotTaskId::as_str),
            Some("btask_run_1")
        );
        // Same deterministic trigger key returns the same row, never a second.
        let replay = store
            .enqueue_automation_run(
                &run("brun_other", "manual:req-1", BotAutomationRunState::Queued),
                Some(&task("btask_other")),
                2,
            )
            .unwrap();
        assert!(!replay.created);
        assert_eq!(replay.run.id, first.run.id);
        assert_eq!(
            store
                .automation_runs_for_bot(&BotId::new("bot_test"), None, 20)
                .unwrap()
                .len(),
            1
        );
        // Fill the queue bound (2) and overflow the next trigger.
        store
            .enqueue_automation_run(
                &run("brun_2", "manual:req-2", BotAutomationRunState::Queued),
                None,
                2,
            )
            .unwrap();
        let overflow = store
            .enqueue_automation_run(
                &run("brun_3", "manual:req-3", BotAutomationRunState::Queued),
                Some(&task("btask_run_3")),
                2,
            )
            .unwrap();
        assert!(overflow.created);
        assert!(overflow.queue_full);
        assert_eq!(overflow.run.state, BotAutomationRunState::Failed);
        assert_eq!(overflow.run.outcome.as_deref(), Some("rejected"));
        assert!(overflow.run.reason.unwrap().contains("queue_full"));
        assert!(overflow.run.task_id.is_none(), "overflow creates no task");
        assert!(
            store
                .task(&BotTaskId::new("btask_run_3"))
                .unwrap()
                .is_none()
        );
        let counts = store
            .automation_run_counts(&BotId::new("bot_test"))
            .unwrap();
        assert_eq!(counts, (0, 2));
    }

    #[test]
    fn stale_held_events_expire_and_fresh_ones_release() {
        let (_tmp, store) = new_store();
        let conn = store.inner.conn.lock().unwrap();
        append_event_log(&conn, &event("fresh")).unwrap();
        append_event_log(&conn, &event("stale")).unwrap();
        drop(conn);
        store
            .set_event_state("fresh", "held", Some("bot_paused"), None)
            .unwrap();
        store
            .set_event_state("stale", "held", Some("bot_paused"), None)
            .unwrap();
        let old = "2000-01-01T00:00:00.000Z";
        {
            let conn = store.inner.conn.lock().unwrap();
            conn.execute(
                "UPDATE bot_event_log SET created_at = ?2 WHERE id = ?1",
                params!["stale", old],
            )
            .unwrap();
        }
        let (released, expired) = store
            .release_held_events(&BotId::new("bot_test"), leveler_core::now(), 3_600)
            .unwrap();
        assert_eq!((released, expired), (1, 1));
        let events = store
            .event_log_for_bot(&BotId::new("bot_test"), 10)
            .unwrap();
        let find = |id: &str| events.iter().find(|event| event.id == id).unwrap();
        assert_eq!(find("fresh").state, "pending");
        let stale = find("stale");
        assert_eq!(stale.state, "expired");
        assert!(
            stale
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("held_expired")
        );
    }

    fn enqueue_wake(store: &BotStore, event: &str, binding: Option<&SessionId>) -> BotTaskId {
        let bot = BotId::new("bot_test");
        let kind = if store.host_workspace.is_some() {
            BotWorkspaceKind::Project
        } else {
            BotWorkspaceKind::Projectless
        };
        let (task, _) = store
            .insert_task_with_receipt(
                &bot,
                event,
                "",
                &[],
                store.host_workspace.as_deref(),
                kind,
                binding.map(|_| store.source_id.as_str()),
                binding,
                "user:local",
                None,
            )
            .unwrap();
        store
            .enqueue_event(
                event,
                &bot,
                &task.id,
                None,
                None,
                "worker_terminal",
                &serde_json::json!({"state": "completed"}),
            )
            .unwrap();
        task.id
    }

    #[test]
    fn model_work_visibility_is_limited_to_its_execution_target() {
        use leveler_client_protocol::bot::BotRequest;
        let (home, projectless) = new_store();
        let a = BotStore::open(home.path(), "A".into(), Some("/fixture".into())).unwrap();
        let b = BotStore::open(home.path(), "B".into(), Some("/peer".into())).unwrap();
        let targets = [&a, &b, &projectless];
        let tasks = targets.map(|store| enqueue_wake(store, &store.source_id, None));
        let bot = BotId::new("bot_test");
        for (i, store) in targets.into_iter().enumerate() {
            let session = SessionId::generate();
            let list = BotRequest::TaskList {
                bot_ref: bot.to_string(),
                include_closed: true,
            };
            let visible = store.visible_work(&bot, &session, &list).unwrap();
            assert_eq!(visible.len(), 1);
            assert!(visible.contains(&tasks[i]));
            for (j, task_id) in tasks.iter().enumerate() {
                let get = BotRequest::TaskGet {
                    bot_ref: bot.to_string(),
                    task_id: task_id.clone(),
                };
                assert_eq!(store.visible_work(&bot, &session, &get).is_ok(), i == j);
            }
        }
    }

    #[test]
    fn pending_worker_wakes_are_scoped_before_delivery_and_recovery() {
        let (home, projectless) = new_store();
        let a = BotStore::open(home.path(), "A".into(), Some("/fixture".into())).unwrap();
        let b = BotStore::open(home.path(), "B".into(), Some("/peer".into())).unwrap();
        let bot = BotId::new("bot_test");
        let pending = |store: &BotStore| {
            store
                .pending_events_for_bot(&bot)
                .unwrap()
                .into_iter()
                .map(|event| event.id)
                .collect::<Vec<_>>()
        };
        for (store, id) in [(&a, "A"), (&b, "B"), (&projectless, "none")] {
            enqueue_wake(store, id, None);
            assert_eq!(
                store.pending_event_bots().unwrap(),
                std::slice::from_ref(&bot)
            );
        }
        assert_eq!(pending(&a), ["A"]);
        assert_eq!(pending(&b), ["B"]);
        assert_eq!(pending(&projectless), ["none"]);
        assert!(!a.claim_event_delivery(&pending(&b), "foreign").unwrap());
        // Recreate the shared request ID of a pre-fix, mixed delivery batch.
        assert!(a.claim_event_delivery(&pending(&a), "wake-A").unwrap());
        assert!(b.claim_event_delivery(&pending(&b), "wake-A").unwrap());
        assert_eq!(pending(&b), ["B"]);
        assert_eq!(pending(&a), ["A"]);
        assert_eq!(a.mark_events_delivered("wake-A").unwrap(), 1);
        assert!(pending(&a).is_empty());
        assert!(a.pending_event_bots().unwrap().is_empty());
        assert_eq!(pending(&b), ["B"]);
        assert_eq!(pending(&projectless), ["none"]);
        let peer = BotStore::open(home.path(), "peer".into(), Some("/fixture".into())).unwrap();
        enqueue_wake(&a, "bound", Some(&SessionId::generate()));
        assert!(peer.pending_event_bots().unwrap().is_empty());
        assert!(pending(&peer).is_empty());
        assert_eq!(pending(&a), ["bound"]);
    }

    #[test]
    fn wake_delivery_retry_backoff_is_bounded() {
        assert_eq!(event_delivery_backoff_secs(1), 5);
        assert_eq!(event_delivery_backoff_secs(2), 10);
        assert_eq!(event_delivery_backoff_secs(3), 20);
        assert_eq!(event_delivery_backoff_secs(64), 300);
        let (_tmp, store) = new_store();
        enqueue_wake(&store, "wake-1", None);
        assert_eq!(
            store
                .pending_events_for_bot(&BotId::new("bot_test"))
                .unwrap()
                .len(),
            1
        );
        let ids = vec!["wake-1".to_string()];
        let mut deferred_total = 0;
        let mut failed_total = 0;
        for attempt in 1..=BOT_EVENT_MAX_DELIVERY_ATTEMPTS {
            assert!(
                store
                    .claim_event_delivery(&ids, &format!("req-{attempt}"))
                    .unwrap()
            );
            let (deferred, failed) = store
                .defer_events_after_failure(&ids, &format!("req-{attempt}"), "provider busy")
                .unwrap();
            deferred_total += deferred;
            failed_total += failed;
            // A deferred event is in backoff: not due immediately.
            assert!(
                store
                    .pending_events_for_bot(&BotId::new("bot_test"))
                    .unwrap()
                    .is_empty()
            );
            {
                let conn = store.inner.conn.lock().unwrap();
                conn.execute(
                    "UPDATE bot_events SET next_attempt_at = NULL WHERE id = ?1",
                    params!["wake-1"],
                )
                .unwrap();
            }
        }
        assert_eq!(deferred_total, 4);
        assert_eq!(failed_total, 1);
        let conn = store.inner.conn.lock().unwrap();
        let (state, attempts, error): (String, i64, Option<String>) = conn
            .query_row(
                "SELECT state, attempts, error FROM bot_events WHERE id = 'wake-1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(state, "failed");
        assert_eq!(attempts, i64::from(BOT_EVENT_MAX_DELIVERY_ATTEMPTS));
        assert!(error.unwrap().contains("provider busy"));
    }

    #[test]
    fn worker_wake_fences_peer_claims_stale_turns_and_cancellation() {
        use leveler_client_protocol::bot::BotConfig;
        let (tmp, first) = new_store();
        let second = BotStore::open(tmp.path(), "test".into(), None).unwrap();
        let (bot, _) = first
            .create_with_receipt(
                "Runner",
                "",
                BotConfig {
                    default_workspace: None,
                    model: None,
                    thinking: None,
                    permission_mode: leveler_client_protocol::PermissionProfile::Assisted,
                },
                None,
                "user:local",
                None,
            )
            .unwrap();
        let mut waiting = run("brun_wake", "manual:wake", BotAutomationRunState::Queued);
        waiting.bot_id = bot.id;
        let task = NewRunTask {
            id: BotTaskId::new("task"),
            title: "review".into(),
            description: "review".into(),
            workspace: Some("/fixture".into()),
            workspace_kind: BotWorkspaceKind::Project,
        };
        first
            .enqueue_automation_run(&waiting, Some(&task), 1)
            .unwrap();
        first
            .mark_run_running(&waiting.id, 1, &now_rfc3339())
            .unwrap();
        let wait = |ordinal| {
            first
                .set_run_state(
                    &waiting.id,
                    &[BotAutomationRunState::Running],
                    Some(ordinal),
                    BotAutomationRunState::WaitingWorkers,
                    None,
                    None,
                    None,
                    None,
                    false,
                )
                .unwrap()
        };
        let original = wait(1).unwrap();
        let batch = [("settled", 1, 1)];
        let peer = second.inner.conn.lock().unwrap();
        peer.execute(
            "INSERT INTO bot_workers(id,bot_id,task_id,title,brief,session_request_id,
                workspace_kind,workspace_path,workspace_state,permission_mode,
                config_snapshot_json,state,version,attempt,created_by,created_at,updated_at)
             VALUES ('settled',?1,'task','report','','req','project','/fixture','ready',
                'assisted','{}','completed',1,1,'user','','')",
            params![waiting.bot_id.as_str()],
        )
        .unwrap();
        drop(peer);
        let a = leveler_core::BootId::generate();
        let b = leveler_core::BootId::generate();
        let barrier = std::sync::Barrier::new(2);
        let enter = |store: &BotStore, boot: &leveler_core::BootId| {
            barrier.wait();
            store
                .claim_worker_wake(&original, boot, 1, bot.config_version, &batch)
                .unwrap()
        };
        std::thread::scope(|scope| {
            let left = scope.spawn(|| enter(&first, &a));
            let right = scope.spawn(|| enter(&second, &b));
            assert_ne!(left.join().unwrap(), right.join().unwrap());
        });
        let claimed = first.automation_run(&waiting.id).unwrap().unwrap();
        assert!(!second.mark_run_woken(&original, 2).unwrap());
        assert!(first.mark_run_woken(&claimed, 2).unwrap());
        assert!(wait(1).is_none());
        assert!(
            !second
                .mark_run_waiting(&original, BotAutomationRunState::WaitingApproval)
                .unwrap()
        );
        let retry = wait(2).unwrap();
        assert!(!second.mark_run_woken(&claimed, 2).unwrap());
        assert!(
            second
                .settle_automation_run(
                    &waiting.id,
                    &[BotAutomationRunState::WaitingWorkers],
                    Some(1),
                    BotAutomationRunState::Failed,
                    None,
                    None,
                    None,
                    None,
                    None
                )
                .unwrap()
                .is_none()
        );
        assert!(
            first
                .claim_worker_wake(&retry, &a, 1, bot.config_version, &batch)
                .unwrap()
        );
        let intent = first.automation_run(&waiting.id).unwrap().unwrap();
        // While the Host is authorizing the wake, another Host can take
        // over a settled Worker without changing the parent Task version.
        let peer = second.inner.conn.lock().unwrap();
        peer.execute(
            "INSERT INTO bot_automations(id,bot_id,name,description,trigger_kind,trigger_json,
                prompt,task_title,max_duration_secs,max_model_requests,max_model_tokens,
                definition_hash,created_by,created_at,updated_at)
             VALUES ('bauto_1',?1,'Rule','','manual','{}','','',1,1,1,'test','user','','')",
            params![waiting.bot_id.as_str()],
        )
        .unwrap();
        let still_eligible = || {
            first
                .claim_worker_wake(&intent, &a, 1, bot.config_version, &batch)
                .unwrap()
        };
        assert!(still_eligible());
        peer.execute("UPDATE bot_workers SET takeover_by='user', version=2", [])
            .unwrap();
        assert!(
            !still_eligible(),
            "taken-over Worker admitted stale feedback"
        );
        peer.execute(
            "UPDATE bot_workers SET takeover_by=NULL, version=1, dismissed=1",
            [],
        )
        .unwrap();
        assert!(!still_eligible());
        peer.execute("UPDATE bot_workers SET dismissed=0, attempt=2", [])
            .unwrap();
        assert!(!still_eligible());
        peer.execute("UPDATE bot_workers SET version=2, attempt=1", [])
            .unwrap();
        assert!(!still_eligible());
        peer.execute("UPDATE bot_workers SET version=1, attempt=1", [])
            .unwrap();
        peer.execute(
            "INSERT INTO bot_automation_worker_usage(worker_id,run_id,frozen_at)
             VALUES ('settled','brun_wake','')",
            [],
        )
        .unwrap();
        assert!(!still_eligible());
        peer.execute("DELETE FROM bot_automation_worker_usage", [])
            .unwrap();
        assert!(still_eligible());
        peer.execute("DELETE FROM bot_automations", []).unwrap();
        drop(peer);
        // The original rule disappeared before the second, admission CAS.
        let admitted = first
            .claim_worker_wake(&intent, &a, 1, bot.config_version, &batch)
            .unwrap();
        second
            .request_run_cancel(&waiting.id, "stop", "user")
            .unwrap();
        assert!(
            !first
                .claim_worker_wake(&intent, &b, 1, bot.config_version, &batch)
                .unwrap()
        );
        // A stale observer must not report an incomplete task after a
        // concurrent reviewer has already marked it done.
        second
            .inner
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE bot_tasks SET state='done' WHERE id=?1",
                params![task.id.as_str()],
            )
            .unwrap();
        let stale = first
            .settle_automation_run(
                &waiting.id,
                &[BotAutomationRunState::WaitingWorkers],
                Some(2),
                BotAutomationRunState::Failed,
                Some("task_incomplete"),
                None,
                None,
                None,
                None,
            )
            .unwrap();
        assert_eq!((admitted, stale.is_some()), (false, false));
    }
}
