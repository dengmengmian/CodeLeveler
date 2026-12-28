//! Local group routing. Inactive bindings stay out of private Home.
//! The Bot store holds references, never a second transcript or credentials.
mod budget;

use super::{
    BotError, BotStore,
    store::{now_rfc3339, sha256_hex, validate_name},
};
use leveler_client_protocol::bot::{
    BotGroup, BotGroupHandoff, BotGroupMessage, BotGroupMode, BotId, BotLifecycle, BotRequest,
    GroupBudgetLimits,
};
use leveler_client_protocol::bot_automation::{
    BOT_AUTOMATION_MAX_DURATION_SECS, BOT_AUTOMATION_MAX_MODEL_REQUESTS,
    BOT_AUTOMATION_MAX_MODEL_TOKENS,
};
use leveler_client_protocol::bot_work::{BotTaskId, BotWorkerId, BotWorkerState};
use leveler_core::{CommandId, SessionId};
use leveler_model::{Message, Role, TranscriptOrigin};
use leveler_storage::{MessageRepository, SessionRepository};
use rusqlite::{OptionalExtension, params};
use std::collections::{BTreeMap, HashSet};

/// Legacy implicit Group budget values from before the optional policy
/// separation. Used only to preserve existing persisted constraints during
/// one-time migration; new groups and tasks never receive them implicitly.
const LEGACY_GROUP_BUDGET_DURATION_SECS: u64 = 900;
const LEGACY_GROUP_BUDGET_REQUESTS: u32 = 40;
const LEGACY_GROUP_BUDGET_TOKENS: u64 = 1_500_000;

pub(super) fn legacy_group_budget() -> GroupBudgetLimits {
    GroupBudgetLimits {
        max_model_tokens: Some(LEGACY_GROUP_BUDGET_TOKENS),
        max_model_requests: Some(LEGACY_GROUP_BUDGET_REQUESTS),
        max_duration_secs: Some(LEGACY_GROUP_BUDGET_DURATION_SECS),
    }
}

pub(crate) fn validate_group_budget(
    budget: &GroupBudgetLimits,
) -> Result<GroupBudgetLimits, BotError> {
    let valid = budget
        .max_model_tokens
        .is_none_or(|value| (1..=BOT_AUTOMATION_MAX_MODEL_TOKENS).contains(&value))
        && budget
            .max_model_requests
            .is_none_or(|value| (1..=BOT_AUTOMATION_MAX_MODEL_REQUESTS).contains(&value))
        && budget
            .max_duration_secs
            .is_none_or(|value| (1..=BOT_AUTOMATION_MAX_DURATION_SECS).contains(&value));
    if !valid {
        return Err(BotError::invalid(format!(
            "group budget values must be between 1 and the supported maximums (tokens <= {BOT_AUTOMATION_MAX_MODEL_TOKENS}, requests <= {BOT_AUTOMATION_MAX_MODEL_REQUESTS}, duration <= {BOT_AUTOMATION_MAX_DURATION_SECS}s); omit a dimension to leave it unset"
        )));
    }
    if budget.is_unset() {
        return Err(BotError::invalid(
            "a group budget must configure at least one dimension; pass clear_budget to remove all limits",
        ));
    }
    Ok(budget.clone())
}

/// Parse a persisted Group budget. `NULL`/empty means no budget. A legacy
/// `{}` row was interpreted as the old implicit default and keeps that
/// constraint; new code never writes `{}`. All-`None` objects canonicalize
/// to no budget.
pub(super) fn parse_group_budget_json(
    raw: Option<&str>,
) -> Result<Option<GroupBudgetLimits>, BotError> {
    let Some(raw) = raw.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    if raw == "{}" {
        return Ok(Some(legacy_group_budget()));
    }
    let parsed: GroupBudgetLimits =
        serde_json::from_str(raw).map_err(|_| BotError::internal("invalid group budget"))?;
    Ok((!parsed.is_unset()).then_some(parsed))
}

fn normalize_legacy_budget_json(raw: Option<&str>) -> String {
    let value = raw
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok());
    let field = |key: &str, fallback: u64| -> u64 {
        value
            .as_ref()
            .and_then(|value| value.get(key))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(fallback)
    };
    serde_json::json!({
        "max_duration_secs": field("max_duration_secs", LEGACY_GROUP_BUDGET_DURATION_SECS),
        "max_model_requests": field("max_model_requests", u64::from(LEGACY_GROUP_BUDGET_REQUESTS)),
        "max_model_tokens": field("max_model_tokens", LEGACY_GROUP_BUDGET_TOKENS),
    })
    .to_string()
}

/// One-time, traceable migration of pre-existing Groups and Group tasks.
///
/// Existing rows keep their interpreted constraints (the old implicit
/// 900/40/1.5M default or explicit values), materialized as explicit values.
/// New Groups created after this marker keep `None` and never write defaults.
pub(super) fn migrate_group_budget_policy(conn: &rusqlite::Connection) -> Result<(), BotError> {
    const MARKER: &str = "group_budget_optional_v2";
    let done: Option<String> = conn
        .query_row("SELECT value FROM bot_meta WHERE key=?1", [MARKER], |row| {
            row.get(0)
        })
        .optional()?;
    if done.is_some() {
        return Ok(());
    }
    let tx = conn.unchecked_transaction()?;
    let mut groups_migrated = 0u64;
    let mut tasks_migrated = 0u64;
    let group_ids: Vec<String> = {
        let mut stmt = tx.prepare("SELECT id FROM bot_groups")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<_, _>>()?
    };
    for group_id in &group_ids {
        let existing: Option<Option<String>> = tx
            .query_row(
                "SELECT budget_json FROM bot_group_settings WHERE group_id=?1",
                [group_id],
                |row| row.get(0),
            )
            .optional()?;
        match existing {
            None => {
                tx.execute(
                    "INSERT INTO bot_group_settings(group_id,version,dissolved,mode,leader,roles,budget_json,policy_version)
                     VALUES(?1,1,0,?2,NULL,'{}',?3,1)",
                    params![
                        group_id,
                        serde_json::json!(BotGroupMode::Manual).to_string(),
                        normalize_legacy_budget_json(None)
                    ],
                )?;
                groups_migrated += 1;
            }
            Some(raw) => {
                let normalized = normalize_legacy_budget_json(raw.as_deref());
                if raw.as_deref() != Some(normalized.as_str()) {
                    tx.execute(
                        "UPDATE bot_group_settings SET budget_json=?2 WHERE group_id=?1",
                        params![group_id, normalized],
                    )?;
                    groups_migrated += 1;
                }
            }
        }
        let normalized = normalize_legacy_budget_json(
            tx.query_row(
                "SELECT budget_json FROM bot_group_settings WHERE group_id=?1",
                [group_id],
                |row| row.get::<_, Option<String>>(0),
            )?
            .as_deref(),
        );
        let tasks: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT t.id FROM bot_tasks t JOIN bot_group_members m ON m.session_id=t.execution_session_id
                 WHERE m.group_id=?1 AND m.bot_id=t.bot_id AND t.origin_run_id IS NULL",
            )?;
            let rows = stmt.query_map([group_id], |row| row.get::<_, String>(0))?;
            rows.collect::<Result<_, _>>()?
        };
        for task_id in tasks {
            let current: Option<String> = tx.query_row(
                "SELECT group_budget_json FROM bot_tasks WHERE id=?1",
                [&task_id],
                |row| row.get(0),
            )?;
            let legacy = normalize_legacy_budget_json(
                current
                    .as_deref()
                    .or(Some(normalized.as_str()))
                    .filter(|raw| {
                        let trimmed = raw.trim();
                        !trimmed.is_empty() && trimmed != "null"
                    }),
            );
            if current.as_deref() != Some(legacy.as_str()) {
                tx.execute(
                    "UPDATE bot_tasks SET group_budget_json=?2 WHERE id=?1",
                    params![task_id, legacy],
                )?;
                tasks_migrated += 1;
            }
        }
    }
    let record = serde_json::json!({
        "migrated_at": now_rfc3339(),
        "legacy_default": legacy_group_budget(),
        "groups": groups_migrated,
        "tasks": tasks_migrated,
        "note": "pre-existing Group constraints preserved; new Groups default to no business budget",
    });
    tx.execute(
        "INSERT INTO bot_meta(key,value) VALUES(?1,?2)",
        params![MARKER, record.to_string()],
    )?;
    tx.commit()?;
    Ok(())
}

pub(super) fn ensure_group_columns(conn: &rusqlite::Connection) -> Result<(), BotError> {
    use super::store::ensure_store_column;
    let tx = conn.unchecked_transaction()?;
    ensure_store_column(&tx, "bot_group_settings", "budget_json", "budget_json TEXT")?;
    ensure_store_column(
        &tx,
        "bot_group_settings",
        "policy_version",
        "policy_version INTEGER NOT NULL DEFAULT 1",
    )?;
    ensure_store_column(
        &tx,
        "bot_group_delegations",
        "group_version",
        "group_version INTEGER",
    )?;
    ensure_store_column(
        &tx,
        "bot_tasks",
        "group_budget_json",
        "group_budget_json TEXT",
    )?;
    ensure_store_column(
        &tx,
        "bot_tasks",
        "group_exhausted_at",
        "group_exhausted_at TEXT",
    )?;
    ensure_store_column(
        &tx,
        "bot_tasks",
        "group_exhausted_dimensions_json",
        "group_exhausted_dimensions_json TEXT",
    )?;
    ensure_store_column(
        &tx,
        "bot_tasks",
        "host_projection_base",
        "host_projection_base INTEGER",
    )?;
    ensure_store_column(
        &tx,
        "bot_workers",
        "group_usage_until",
        "group_usage_until TEXT",
    )?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS bot_group_task_turns(
            session_id TEXT NOT NULL, turn_id TEXT NOT NULL,
            task_id TEXT NOT NULL REFERENCES bot_tasks(id),
            PRIMARY KEY(session_id,turn_id));
         CREATE INDEX IF NOT EXISTS idx_group_task_turns ON bot_group_task_turns(task_id);
         CREATE INDEX IF NOT EXISTS idx_group_tasks ON bot_tasks(execution_session_id,created_at);",
    )?;
    tx.commit()?;
    Ok(())
}

impl BotStore {
    pub(crate) fn create_group(
        &self,
        workspace: &str,
        request: &CommandId,
        name: &str,
        members: &[BotId],
    ) -> Result<String, BotError> {
        let name = validate_name(name)?;
        if !leveler_core::detect_secrets(&name).is_empty()
            || request.as_str().trim().is_empty()
            || request.as_str().len() > 128
        {
            return Err(BotError::invalid("invalid group name or request ID"));
        }
        if !(2..=12).contains(&members.len())
            || members.iter().collect::<HashSet<_>>().len() != members.len()
        {
            return Err(BotError::invalid("choose 2–12 distinct Bots"));
        }
        let fingerprint = sha256_hex(
            serde_json::json!([workspace, name, members])
                .to_string()
                .as_bytes(),
        );
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some((id, prior)) = tx
            .query_row(
                "SELECT id,fingerprint FROM bot_groups WHERE request_id=?1",
                [request.as_str()],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?
        {
            return if fingerprint == prior {
                Ok(id)
            } else {
                Err(BotError::conflict("group request ID already used", None))
            };
        }
        let id = format!("bgroup_{}", leveler_core::ids::new_uuid_string());
        tx.execute(
            "INSERT INTO bot_groups(id,workspace,name,created_at,request_id,fingerprint)
             VALUES(?1,?2,?3,?4,?5,?6)",
            params![
                id,
                workspace,
                name,
                now_rfc3339(),
                request.as_str(),
                fingerprint
            ],
        )?;
        for (index, bot) in members.iter().enumerate() {
            let rows = tx.execute(
                "INSERT INTO bot_group_members(group_id,bot_id,position,creation_id)
                 SELECT ?1,id,?2,?3 FROM bots
                 WHERE id=?4 AND lifecycle='active' AND json_extract(config_json,'$.workspace')=?5",
                params![
                    id,
                    index,
                    CommandId::generate().as_str(),
                    bot.as_str(),
                    workspace
                ],
            )?;
            if rows != 1 {
                return Err(BotError::blocked(
                    "every member must be an active Bot in this workspace",
                ));
            }
        }
        tx.commit()?;
        Ok(id)
    }

    pub(crate) fn groups(
        &self,
        workspace: &str,
        id: Option<&str>,
    ) -> Result<Vec<BotGroup>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare(
            "SELECT g.id,g.name,g.created_at,m.bot_id,m.session_id,coalesce(s.version,1),s.mode,s.leader,s.roles,s.budget_json
             FROM bot_groups g JOIN bot_group_members m ON g.id=m.group_id
             LEFT JOIN bot_group_settings s ON g.id=s.group_id
             WHERE g.workspace=?1 AND (?2 IS NULL OR g.id=?2)
             AND m.position>=0 AND coalesce(s.dissolved,0)=0
             ORDER BY g.created_at DESC,g.id,m.position")?;
        let mut rows = stmt.query(params![workspace, id])?;
        let mut groups: Vec<BotGroup> = Vec::new();
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            if groups.last().is_none_or(|g| g.id != id) {
                groups.push(BotGroup {
                    version: row.get(5)?,
                    budget: parse_group_budget_json(row.get::<_, Option<String>>(9)?.as_deref())?,
                    task_usage: vec![],
                    mode: match row.get::<_, Option<String>>(6)? {
                        Some(value) => serde_json::from_str(&value)
                            .map_err(|_| BotError::internal("invalid group mode"))?,
                        None => BotGroupMode::Manual,
                    },
                    leader: row.get::<_, Option<String>>(7)?.map(BotId::new),
                    roles: serde_json::from_str(
                        row.get::<_, Option<String>>(8)?.as_deref().unwrap_or("{}"),
                    )
                    .map_err(|_| BotError::internal("invalid group roles"))?,
                    dissolved: false,
                    id,
                    name: row.get(1)?,
                    created_at: row.get(2)?,
                    members: Vec::new(),
                    sessions: BTreeMap::new(),
                    messages: Vec::new(),
                    handoffs: Vec::new(),
                });
            }
            let group = groups.last_mut().expect("current group");
            let member = BotId::new(row.get::<_, String>(3)?);
            if let Some(sid) = row.get::<_, Option<String>>(4)? {
                group.sessions.insert(member.clone(), SessionId::new(sid));
            }
            group.members.push(member);
        }
        Ok(groups)
    }

    pub(crate) fn update_group(
        &self,
        group: &mut BotGroup,
        workspace: &str,
    ) -> Result<(), BotError> {
        group.name = validate_name(&group.name)?;
        let members = &group.members;
        if !(2..=12).contains(&members.len())
            || members.iter().collect::<HashSet<_>>().len() != members.len()
            || group.roles.iter().any(|(id, role)| {
                !members.contains(id)
                    || role.chars().count() > 256
                    || role.chars().any(char::is_control)
                    || !leveler_core::detect_secrets(role).is_empty()
            })
            || !leveler_core::detect_secrets(&group.name).is_empty()
            || match (&group.mode, &group.leader) {
                (BotGroupMode::Leader, Some(id)) => !members.contains(id),
                (BotGroupMode::Leader, None) | (_, Some(_)) => true,
                _ => false,
            }
        {
            return Err(BotError::invalid(
                "check group members, name, roles and leader",
            ));
        }
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let version: u64 = tx
            .query_row(
                "SELECT coalesce(s.version,1) FROM bot_groups g
             LEFT JOIN bot_group_settings s ON s.group_id=g.id
             WHERE g.id=?1 AND g.workspace=?2 AND coalesce(s.dissolved,0)=0",
                params![group.id, workspace],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| BotError::not_found("group unavailable"))?;
        if group.version != version {
            return Err(BotError::conflict(
                "group changed; refresh before editing",
                Some(version),
            ));
        }
        let membership_changed: bool = tx.query_row(
            "SELECT EXISTS(SELECT bot_id FROM bot_group_members WHERE group_id=?1 AND position>=0
                           EXCEPT SELECT value FROM json_each(?2))
                 OR EXISTS(SELECT value FROM json_each(?2)
                           EXCEPT SELECT bot_id FROM bot_group_members WHERE group_id=?1 AND position>=0)",
            params![group.id,serde_json::json!(members).to_string()], |row|row.get(0))?;
        group.version += 1;
        tx.execute(
            "UPDATE bot_groups SET name=?2 WHERE id=?1",
            params![group.id, group.name],
        )?;
        let budget_json = group
            .budget
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|error| BotError::internal(format!("serialize group budget: {error}")))?;
        tx.execute(
            "INSERT INTO bot_group_settings(group_id,version,dissolved,mode,leader,roles,budget_json,policy_version)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?2)
             ON CONFLICT(group_id) DO UPDATE SET version=excluded.version,dissolved=excluded.dissolved,
             mode=excluded.mode,leader=excluded.leader,roles=excluded.roles,budget_json=excluded.budget_json,
             policy_version=CASE WHEN ?8 OR mode<>excluded.mode OR leader IS NOT excluded.leader
                    OR roles<>excluded.roles OR excluded.dissolved=1 THEN excluded.version ELSE policy_version END",
            params![
                group.id, group.version, group.dissolved,
                serde_json::json!(group.mode).to_string(),
                group.leader.as_ref().map(BotId::as_str),
                serde_json::json!(group.roles).to_string(), budget_json, membership_changed
            ],
        )?;
        if !group.dissolved {
            tx.execute(
                "UPDATE bot_group_members SET position=-1 WHERE group_id=?1
                 AND bot_id NOT IN (SELECT value FROM json_each(?2))",
                params![group.id, serde_json::json!(members).to_string()],
            )?;
            for (index, id) in members.iter().enumerate() {
                let n = tx.execute(
                    "INSERT INTO bot_group_members(group_id,bot_id,position,creation_id)
                     SELECT ?1,id,?2,?3 FROM bots WHERE id=?4 AND json_extract(config_json,'$.workspace')=?5
                     AND (lifecycle='active' OR EXISTS (
                        SELECT 1 FROM bot_group_members WHERE group_id=?1 AND bot_id=?4 AND position>=0))
                     ON CONFLICT(group_id,bot_id) DO UPDATE SET position=excluded.position",
                    params![group.id,index,CommandId::generate().as_str(),id.as_str(),workspace],
                )?;
                if n != 1 {
                    return Err(BotError::blocked("member unavailable in this workspace"));
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn group_for_session(
        &self,
        session: &SessionId,
    ) -> Result<Option<String>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(conn
            .query_row(
                "SELECT group_id FROM bot_group_members WHERE session_id=?1",
                [session.as_str()],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub(crate) fn member_creation(&self, group: &str, bot: &BotId) -> Result<CommandId, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.query_row(
            "SELECT creation_id FROM bot_group_members WHERE group_id=?1 AND bot_id=?2 AND position>=0",
            params![group, bot.as_str()],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .map(CommandId::new)
        .ok_or_else(|| BotError::not_found("not a group member"))
    }

    /// Reserve the session before attaching its Bot identity. A crash or a
    /// concurrent Home lookup can never adopt this session as private chat.
    pub(crate) fn bind_group_session(
        &self,
        group: &str,
        bot: &BotId,
        session: &SessionId,
    ) -> Result<(), BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed = conn.execute(
            "UPDATE bot_group_members SET session_id=?3 WHERE group_id=?1 AND bot_id=?2 AND position>=0
             AND (session_id IS NULL OR session_id=?3)
             AND NOT EXISTS (SELECT 1 FROM bot_group_settings WHERE group_id=?1 AND dissolved=1)",
            params![group,bot.as_str(),session.as_str()],
        )?;
        if changed != 1 {
            return Err(BotError::conflict("group session changed", None));
        }
        Ok(())
    }
}

impl crate::Application {
    pub(crate) fn local_group(&self, id: &str) -> Result<BotGroup, BotError> {
        let workspace = self
            .bot_workspace_key()
            .ok_or_else(|| BotError::wrong_workspace("open a project first"))?;
        self.bot_store()?
            .groups(&workspace, Some(id))?
            .pop()
            .ok_or_else(|| BotError::not_found("group unavailable in this workspace"))
    }

    pub(crate) async fn project_group(&self, group: &mut BotGroup) -> Result<(), BotError> {
        let store = self.bot_store()?;
        group.messages = self.group_messages(group).await?;
        group.handoffs = store.handoffs(&group.id)?;
        let db = self
            .open_database()
            .await
            .map_err(|e| BotError::internal(e.to_string()))?;
        for task in store.group_tasks(&group.id)? {
            group.task_usage.push(store.group_usage(&db, &task).await?);
        }
        Ok(())
    }

    pub(crate) async fn group_messages(
        &self,
        group: &BotGroup,
    ) -> Result<Vec<BotGroupMessage>, BotError> {
        let db = self
            .open_database()
            .await
            .map_err(|e| BotError::internal(e.to_string()))?;
        let repo = MessageRepository::new(&db);
        let mut entries = vec![];
        for (member, sid) in &group.sessions {
            let identity = SessionRepository::new(&db)
                .identity(sid)
                .await
                .map_err(|e| BotError::internal(e.to_string()))?;
            if !identity.is_some_and(|i| {
                i.kind == super::service::BOT_IDENTITY_KIND && i.id == member.as_str()
            }) {
                continue;
            }
            let count = repo
                .count(sid)
                .await
                .map_err(|e| BotError::internal(e.to_string()))?;
            for row in repo
                .page(sid, count.saturating_sub(64) as i64 - 1, 64)
                .await
                .map_err(|e| BotError::internal(e.to_string()))?
            {
                let msg: Message = serde_json::from_str(&row.payload)
                    .map_err(|_| BotError::internal("invalid group transcript"))?;
                let from_user =
                    msg.role == Role::User && msg.origin == Some(TranscriptOrigin::UserInput);
                if !from_user && (msg.role != Role::Assistant || msg.is_protocol_repair()) {
                    continue;
                }
                let text = leveler_core::redact_secrets(&msg.text_content());
                if text.trim().is_empty() {
                    continue;
                }
                let mut clipped: String = text.chars().take(2000).collect();
                if clipped.len() < text.len() {
                    clipped.push('…')
                }
                entries.push(BotGroupMessage {
                    member: member.clone(),
                    ordinal: row.ordinal,
                    created_at: row.created_at,
                    from_user,
                    text: clipped,
                });
            }
        }
        entries.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        entries.drain(..entries.len().saturating_sub(64));
        Ok(entries)
    }
}

/// A single model turn may only address members from the roster it received.
/// A roster change requires a fresh turn, even if the ID is still present.
#[derive(Debug, Clone)]
pub(crate) struct GroupRoute {
    pub group_id: String,
    pub version: u64,
    pub targets: Vec<BotId>,
}

pub(crate) struct Delegation {
    pub group_id: String,
    pub version: u64,
    pub source: SessionId,
    pub recipient: super::store::BotRecord,
}

fn can_delegate(group: &BotGroup, sender: &BotId) -> bool {
    group.members.contains(sender)
        && !group.dissolved
        && match group.mode {
            BotGroupMode::Manual => false,
            BotGroupMode::Collaborative => true,
            BotGroupMode::Leader => group.leader.as_ref() == Some(sender),
        }
}

fn public_role(group: &BotGroup, member: &super::store::BotRecord) -> String {
    let role = group
        .roles
        .get(&member.id)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&member.description);
    public_label(role).chars().take(256).collect()
}

// Older profiles can contain credentials even when current group settings
// reject them. Scrub before truncation, including the description fallback.
fn public_label(text: &str) -> String {
    if leveler_core::detect_secrets(text).is_empty() {
        leveler_core::redact_secrets(text)
    } else {
        "[redacted]".into()
    }
}

const CAPABILITY_LIMIT: usize = 32;

fn public_capabilities(names: &[String]) -> Vec<String> {
    names
        .iter()
        .take(CAPABILITY_LIMIT)
        .map(|s| public_label(s))
        .collect()
}

impl BotStore {
    /// Model tools retain the existing Bot-wide private task surface. A
    /// group thread, in either direction, is an explicit isolation boundary.
    pub(crate) fn visible_work(
        &self,
        bot: &BotId,
        session: &SessionId,
        request: &BotRequest,
    ) -> Result<HashSet<BotTaskId>, BotError> {
        let grouped = self.group_for_session(session)?.is_some();
        let tasks = {
            let conn = self
                .inner
                .conn
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut stmt = conn.prepare(
                "SELECT t.id FROM bot_tasks t
                 LEFT JOIN bot_group_members m ON m.session_id=t.execution_session_id
                 WHERE t.bot_id=?1 AND ((?2=0 AND m.session_id IS NULL)
                    OR (?2=1 AND m.session_id=?3 AND m.bot_id=?1 AND m.position>=0))",
            )?;
            stmt.query_map(params![bot.as_str(), grouped, session.as_str()], |r| {
                r.get::<_, String>(0).map(BotTaskId::new)
            })?
            .collect::<Result<HashSet<_>, _>>()?
        };
        let visible_worker = |id: &BotWorkerId| -> Result<bool, BotError> {
            Ok(self
                .worker(id)?
                .is_some_and(|worker| tasks.contains(&worker.task_id)))
        };
        let valid = match request {
            BotRequest::TaskCreate { create, .. } => create.session_id.as_ref() == Some(session),
            BotRequest::TaskList { .. } | BotRequest::WorkerList { task_id: None, .. } => true,
            BotRequest::TaskGet { task_id, .. }
            | BotRequest::TaskUpdate { task_id, .. }
            | BotRequest::TaskStart { task_id, .. }
            | BotRequest::TaskSetState { task_id, .. }
            | BotRequest::TaskComplete { task_id, .. }
            | BotRequest::TaskCancel { task_id, .. }
            | BotRequest::TaskReopen { task_id, .. }
            | BotRequest::WorkerList {
                task_id: Some(task_id),
                ..
            } => tasks.contains(task_id),
            BotRequest::WorkerCreate { create, .. } => tasks.contains(&create.task_id),
            BotRequest::WorkerGet { worker_id, .. }
            | BotRequest::WorkerResult { worker_id, .. }
            | BotRequest::WorkerContinue { worker_id, .. }
            | BotRequest::WorkerCancel { worker_id, .. }
            | BotRequest::WorkerTakeover { worker_id, .. }
            | BotRequest::WorkerDismiss { worker_id, .. }
            | BotRequest::WorkerCleanup { worker_id, .. } => visible_worker(worker_id)?,
            BotRequest::WorkerWait { worker_ids, .. } => {
                for id in worker_ids {
                    if !visible_worker(id)? {
                        return Err(BotError::not_found("Worker unavailable"));
                    }
                }
                true
            }
            BotRequest::WorkerDeliver {
                task_id, worker_id, ..
            } => tasks.contains(task_id) && visible_worker(worker_id)?,
            _ => false,
        };
        if !valid {
            return Err(BotError::not_found("work unavailable in this conversation"));
        }
        Ok(tasks)
    }

    pub(crate) fn group_roster(
        &self,
        group: &BotGroup,
        sender: &super::store::BotRecord,
        registered: impl Fn(&str) -> bool,
    ) -> Result<(serde_json::Value, Option<GroupRoute>), BotError> {
        if group.dissolved
            || !group.members.contains(&sender.id)
            || !group.sessions.contains_key(&sender.id)
        {
            return Err(BotError::blocked("not an active group session"));
        }
        let mut members = vec![];
        let mut targets = vec![];
        for id in &group.members {
            let Some(member) = self.get(id)? else {
                continue;
            };
            if member.config.workspace != sender.config.workspace {
                continue;
            }
            let active = member.lifecycle == BotLifecycle::Active;
            if active
                && id != &sender.id
                && can_delegate(group, &sender.id)
                && super::policy::tool_in_scope("worker_create", &sender.config)
            {
                targets.push(id.clone());
            }
            let mut config =
                super::policy::delegated_worker_config(&sender.config, &member.config, false);
            config.allowed_tools.retain(|name| registered(name));
            members.push(serde_json::json!({
                "id":id, "name":public_label(&member.name), "responsibility":public_role(group, &member),
                "active": active, "permitted_worker_tools":public_capabilities(&config.allowed_tools),
                "permitted_skills":public_capabilities(&config.allowed_skills),
                "permitted_mcp":public_capabilities(&config.allowed_mcp),
                "permission_ceiling":config.permission_mode,
                "capabilities_truncated": (config.allowed_tools.len() > CAPABILITY_LIMIT || config.allowed_skills.len() > CAPABILITY_LIMIT || config.allowed_mcp.len() > CAPABILITY_LIMIT),
            }));
        }
        let roster = serde_json::json!({"group_id":group.id, "version":group.version, "self_id":sender.id, "mode":group.mode, "leader":group.leader,
            "members":members, "eligible_targets":targets});
        let route = (!targets.is_empty()).then(|| GroupRoute {
            group_id: group.id.clone(),
            version: group.version,
            targets,
        });
        Ok((roster, route))
    }

    pub(crate) fn handoffs(&self, group_id: &str) -> Result<Vec<BotGroupHandoff>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare(
            "SELECT w.bot_id,d.recipient,w.task_id,w.id,w.state,w.workspace_base_commit,w.create_request_id,d.group_version
             FROM bot_group_delegations d JOIN bot_workers w ON w.id=d.worker_id
             WHERE d.group_id=?1 ORDER BY w.created_at DESC,w.id DESC LIMIT 32",
        )?;
        let mut rows = stmt.query([group_id])?;
        let mut items = vec![];
        while let Some(row) = rows.next()? {
            items.push(BotGroupHandoff {
                sender: BotId::new(row.get::<_, String>(0)?),
                recipient: BotId::new(row.get::<_, String>(1)?),
                task_id: BotTaskId::new(row.get::<_, String>(2)?),
                worker_id: BotWorkerId::new(row.get::<_, String>(3)?),
                state: BotWorkerState::parse(&row.get::<_, String>(4)?)
                    .ok_or_else(|| BotError::internal("invalid Worker state"))?,
                base_commit: row.get(5)?,
                request_id: row.get(6)?,
                group_version: row.get(7)?,
            });
        }
        Ok(items)
    }

    pub(crate) fn delegated_worker(
        &self,
        worker: &BotWorkerId,
    ) -> Result<Option<(String, SessionId, BotId)>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.query_row(
            "SELECT d.group_id,d.source_session,d.recipient,coalesce(d.group_version,1) >= coalesce(s.policy_version,1) AND s.group_id IS NOT NULL
             FROM bot_group_delegations d LEFT JOIN bot_group_settings s ON s.group_id=d.group_id WHERE worker_id=?1",
            [worker.as_str()], |r|Ok((r.get(0)?,SessionId::new(r.get::<_,String>(1)?),BotId::new(r.get::<_,String>(2)?),r.get::<_,bool>(3)?)))
            .optional()?.map(|(group,source,target,valid)| {
                if !valid { return Err(BotError::blocked("group assignment expired; request a new handoff")); }
                Ok((group,source,target))
            }).transpose()
    }

    pub(super) fn current_recipient(
        &self,
        group: &BotGroup,
        source: &SessionId,
        sender: &BotId,
        target: &BotId,
    ) -> Result<super::store::BotRecord, BotError> {
        if sender == target
            || group.sessions.get(sender) != Some(source)
            || !can_delegate(group, sender)
            || !group.members.contains(target)
        {
            return Err(BotError::blocked(
                "this group does not allow the requested handoff",
            ));
        }
        self.get(target)?
            .filter(|m| m.lifecycle == BotLifecycle::Active)
            .ok_or_else(|| BotError::blocked("group recipient is unavailable"))
    }
}

impl crate::Application {
    pub(crate) fn resolve_delegation(
        &self,
        group_id: &str,
        source: &SessionId,
        sender: &BotId,
        target: &BotId,
    ) -> Result<(Delegation, String), BotError> {
        let group = self.local_group(group_id)?;
        let recipient = self
            .bot_store()?
            .current_recipient(&group, source, sender, target)?;
        self.bot_workspace_matches(&recipient)
            .map_err(BotError::wrong_workspace)?;
        let role = public_role(&group, &recipient);
        Ok((
            Delegation {
                group_id: group.id,
                version: group.version,
                source: source.clone(),
                recipient,
            },
            role,
        ))
    }
}

impl Delegation {
    /// This check and the Worker, receipt and audit inserts share a transaction.
    pub(crate) fn record(
        &self,
        tx: &rusqlite::Transaction<'_>,
        worker: &super::work_store::NewBotWorker,
    ) -> Result<(), BotError> {
        let changed = tx.execute(
            "INSERT INTO bot_group_delegations(worker_id,group_id,source_session,recipient,group_version)
             SELECT ?1,g.id,m.session_id,r.bot_id,s.version FROM bot_groups g
             JOIN bot_group_settings s ON s.group_id=g.id
             JOIN bot_group_members m ON m.group_id=g.id AND m.position>=0
             JOIN bot_group_members r ON r.group_id=g.id AND r.position>=0
             JOIN bots b ON b.id=r.bot_id AND b.lifecycle='active'
             JOIN bots a ON a.id=m.bot_id AND a.lifecycle='active'
             JOIN bot_tasks t ON t.id=?2 AND t.bot_id=m.bot_id AND t.execution_session_id=m.session_id
             WHERE g.id=?3 AND s.version=?4 AND s.dissolved=0 AND m.session_id=?5 AND m.bot_id=?6
               AND r.bot_id=?7 AND b.config_version=?8 AND t.origin_run_id IS NULL
               AND t.cancel_requested=0 AND t.state IN ('planned','working','waiting','needs_user')
               AND NOT EXISTS (SELECT 1 FROM bot_group_delegations old
                   JOIN bot_workers w ON w.id=old.worker_id WHERE w.task_id=t.id
                   AND old.recipient=r.bot_id AND w.state IN ('created','preparing','running','waiting_user'))",
            params![worker.id.as_str(),worker.task_id.as_str(),self.group_id,self.version,
                self.source.as_str(),worker.bot_id.as_str(),self.recipient.id.as_str(),self.recipient.config_version])?;
        if changed != 1 {
            return Err(BotError::blocked(
                "group or task changed, or this member already has an active Worker for the task",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_client_protocol::{
        PermissionProfile,
        bot::{BotConfig, BotUpdate},
    };

    #[test]
    fn roster_is_scoped_redacted_and_routes_by_current_identity() {
        let home = tempfile::tempdir().unwrap();
        let store = BotStore::open(home.path()).unwrap();
        let workspace = home.path().to_str().unwrap();
        let create = |description: &str, mcp: &str| {
            let config = BotConfig {
                workspace: workspace.into(),
                model: None,
                permission_mode: PermissionProfile::Assisted,
                allowed_tools: vec!["read".into(), "worker_create".into(), "web_search".into()],
                allowed_skills: vec!["review".into()],
                allowed_mcp: vec!["common".into(), mcp.into()],
                knowledge_read: vec!["private-notes/".into()],
                knowledge_write: vec![],
            };
            store
                .create_with_receipt(
                    "同名",
                    description,
                    config,
                    Some("Private SOUL"),
                    "user:local",
                    None,
                )
                .unwrap()
                .0
        };
        let sender = create("Sender", "one");
        let target = create("api_key=sk-abcdefghijklmnopqrstuvwxyz123456", "two");
        let outsider = create("External", "three");
        let open = |other: &BotId| {
            let id = store
                .create_group(
                    workspace,
                    &CommandId::generate(),
                    "Review",
                    &[sender.id.clone(), other.clone()],
                )
                .unwrap();
            let sid = SessionId::generate();
            store.bind_group_session(&id, &sender.id, &sid).unwrap();
            store.groups(workspace, Some(&id)).unwrap().pop().unwrap()
        };
        let mut group = open(&target.id);
        let other = open(&outsider.id);
        let (roster, route) = store
            .group_roster(&group, &sender, |name| name == "read")
            .unwrap();
        assert!(route.is_none());
        let data = roster;
        let roster = data.to_string();
        assert!(!roster.contains("abcdefghijklmnopqrstuvwxyz"));
        assert!(!roster.contains("private-notes") && !roster.contains("Private SOUL"));
        assert!(store.group_roster(&group, &outsider, |_| true).is_err());
        assert!(!roster.contains(outsider.id.as_str()));

        assert_eq!(data["group_id"], group.id);
        assert_eq!(
            data["members"][1]["permitted_mcp"],
            serde_json::json!(["common", "two"])
        );
        assert_eq!(
            data["members"][1]["permitted_worker_tools"],
            serde_json::json!(["read"])
        );
        let renamed = store
            .update(
                &target.id,
                target.config_version,
                &BotUpdate {
                    name: "Renamed".into(),
                    description: "Global".into(),
                    config: target.config.clone(),
                },
                "user:local",
            )
            .unwrap();
        group.mode = BotGroupMode::Leader;
        group.leader = Some(sender.id.clone());
        group.roles.insert(renamed.id.clone(), "Local role".into());
        store.update_group(&mut group, workspace).unwrap();
        let (roster, route) = store
            .group_roster(&group, &sender, |name| name == "read")
            .unwrap();
        let roster = roster.to_string();
        assert!(roster.contains("Renamed") && roster.contains("Local role"));
        assert_eq!(route.unwrap().targets, std::slice::from_ref(&target.id));
        assert_eq!(renamed.config, target.config);
        assert!(
            !store
                .group_roster(&other, &sender, |_| true)
                .unwrap()
                .0
                .to_string()
                .contains("Local role")
        );
        assert!(
            store
                .current_recipient(&group, &other.sessions[&sender.id], &sender.id, &target.id)
                .is_err()
        );
        group.members[1] = outsider.id;
        group.roles.clear();
        store.update_group(&mut group, workspace).unwrap();
        assert!(
            store
                .current_recipient(&group, &group.sessions[&sender.id], &sender.id, &target.id)
                .is_err()
        );
    }
    #[test]
    fn group_budget_parse_and_validation_never_silently_defaults() {
        assert_eq!(parse_group_budget_json(None).unwrap(), None);
        assert_eq!(parse_group_budget_json(Some("")).unwrap(), None);
        assert_eq!(parse_group_budget_json(Some("  ")).unwrap(), None);
        let legacy = parse_group_budget_json(Some("{}")).unwrap().unwrap();
        assert_eq!(legacy.max_duration_secs, Some(900));
        assert_eq!(legacy.max_model_requests, Some(40));
        assert_eq!(legacy.max_model_tokens, Some(1_500_000));
        assert_eq!(
            parse_group_budget_json(Some(
                r#"{"max_model_tokens":null,"max_model_requests":null,"max_duration_secs":null}"#
            ))
            .unwrap(),
            None
        );
        let partial = parse_group_budget_json(Some(r#"{"max_model_tokens":120}"#))
            .unwrap()
            .unwrap();
        assert_eq!(partial.max_model_tokens, Some(120));
        assert_eq!(partial.max_model_requests, None);
        assert_eq!(partial.max_duration_secs, None);

        assert!(validate_group_budget(&GroupBudgetLimits::default()).is_err());
        assert!(
            validate_group_budget(&GroupBudgetLimits {
                max_model_requests: Some(0),
                ..Default::default()
            })
            .is_err()
        );
        let valid = validate_group_budget(&GroupBudgetLimits {
            max_model_requests: Some(3),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(valid.max_model_requests, Some(3));
    }

    #[test]
    fn legacy_group_budget_migration_preserves_existing_constraints_once() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE bot_meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE bot_groups(id TEXT PRIMARY KEY, workspace TEXT NOT NULL, name TEXT NOT NULL, created_at TEXT NOT NULL);
             CREATE TABLE bot_group_settings(group_id TEXT PRIMARY KEY, version INTEGER NOT NULL, dissolved INTEGER NOT NULL,
               mode TEXT NOT NULL, leader TEXT, roles TEXT NOT NULL, budget_json TEXT, policy_version INTEGER NOT NULL);
             CREATE TABLE bot_group_members(group_id TEXT NOT NULL, bot_id TEXT NOT NULL, position INTEGER NOT NULL, session_id TEXT);
             CREATE TABLE bot_tasks(id TEXT PRIMARY KEY, bot_id TEXT NOT NULL, execution_session_id TEXT, origin_run_id TEXT, group_budget_json TEXT);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO bot_groups VALUES('legacy-empty','w','Legacy A','2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO bot_groups VALUES('legacy-explicit','w','Legacy B','2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO bot_group_settings VALUES('legacy-explicit',3,0,'manual',NULL,'{}',?1,1)",
            [r#"{"max_model_requests":7,"max_model_tokens":100,"max_duration_secs":50}"#],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO bot_group_members VALUES('legacy-empty','b1',0,'s1')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO bot_group_members VALUES('legacy-explicit','b2',0,'s2')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO bot_tasks VALUES('task-null','b1','s1',NULL,NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO bot_tasks VALUES('task-explicit','b2','s2',NULL,?1)",
            [r#"{"max_model_requests":2,"max_model_tokens":10,"max_duration_secs":5}"#],
        )
        .unwrap();
        // Automation-origin tasks are outside Group business budget migration.
        conn.execute(
            "INSERT INTO bot_tasks VALUES('task-automation','b1','s1','run-1',NULL)",
            [],
        )
        .unwrap();

        migrate_group_budget_policy(&conn).unwrap();

        let legacy_default = legacy_group_budget();
        let task_null: Option<String> = conn
            .query_row(
                "SELECT group_budget_json FROM bot_tasks WHERE id='task-null'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            parse_group_budget_json(task_null.as_deref()).unwrap(),
            Some(legacy_default.clone())
        );
        let explicit_task: Option<String> = conn
            .query_row(
                "SELECT group_budget_json FROM bot_tasks WHERE id='task-explicit'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let explicit_task = parse_group_budget_json(explicit_task.as_deref())
            .unwrap()
            .unwrap();
        assert_eq!(explicit_task.max_model_requests, Some(2));
        assert_eq!(explicit_task.max_model_tokens, Some(10));
        assert_eq!(explicit_task.max_duration_secs, Some(5));
        let automation: Option<String> = conn
            .query_row(
                "SELECT group_budget_json FROM bot_tasks WHERE id='task-automation'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(automation, None);

        let legacy_group: Option<String> = conn
            .query_row(
                "SELECT budget_json FROM bot_group_settings WHERE group_id='legacy-empty'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            parse_group_budget_json(legacy_group.as_deref()).unwrap(),
            Some(legacy_default)
        );
        let explicit_group: Option<String> = conn
            .query_row(
                "SELECT budget_json FROM bot_group_settings WHERE group_id='legacy-explicit'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let explicit_group = parse_group_budget_json(explicit_group.as_deref())
            .unwrap()
            .unwrap();
        assert_eq!(explicit_group.max_model_requests, Some(7));
        assert_eq!(explicit_group.max_model_tokens, Some(100));
        assert_eq!(explicit_group.max_duration_secs, Some(50));

        let marker: String = conn
            .query_row(
                "SELECT value FROM bot_meta WHERE key='group_budget_optional_v2'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let audit: serde_json::Value = serde_json::from_str(&marker).unwrap();
        assert_eq!(audit["groups"], 2);
        assert_eq!(audit["tasks"], 2);

        // Marker makes the migration one-shot: a later NULL row is not
        // silently re-filled with the legacy default.
        conn.execute(
            "INSERT INTO bot_tasks VALUES('task-new','b1','s1',NULL,NULL)",
            [],
        )
        .unwrap();
        migrate_group_budget_policy(&conn).unwrap();
        let new_task: Option<String> = conn
            .query_row(
                "SELECT group_budget_json FROM bot_tasks WHERE id='task-new'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(new_task, None);
    }
}
