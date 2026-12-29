//! Read-only projection for a human's Bot directory. Never resolve an
//! interaction, reconcile a Worker or collect model output while listing.
use std::collections::{HashMap, HashSet};

use leveler_client_protocol::bot::{
    BotAttentionItem as Item, BotAttentionKind as Kind, BotInteractionKind, BotInteractionState,
    BotLifecycle, BotView, BotWorkspaceKind,
};
use leveler_client_protocol::bot_work::{
    BotTaskAcceptance, BotTaskCheck, BotTaskState, BotWorkerState,
};
use rusqlite::Connection;

use super::automation_store::{AUTOMATION_COLUMNS, BotAutomationRecord, PENDING_TASK_REASON};
use super::{BotError, BotStore};

struct Task {
    owner: String,
    id: String,
    title: String,
    updated: String,
    state: BotTaskState,
    manual: bool,
    exhausted: bool,
    session: Option<String>,
    session_source: Option<String>,
    workspace: Option<String>,
    workspace_kind: BotWorkspaceKind,
    automation: Option<String>,
    mirrors_automation: bool,
    workers: Vec<Worker>,
}

struct Worker {
    source: Option<String>,
    id: String,
    title: String,
    updated: String,
    state: BotWorkerState,
    attempt: i64,
    session: Option<String>,
    recipient: Option<String>,
}

impl Task {
    fn annotate(&self, item: &mut Item, worker: Option<&Worker>) {
        item.task_id = Some(self.id.clone());
        item.task_title = Some(self.title.clone());
        item.workspace = self.workspace.clone();
        item.workspace_kind = Some(self.workspace_kind);
        // A Worker can precede the first main session of its Task. Keep
        // the owning store of the interaction even when the Task is unbound.
        if let Some(source) = worker
            .and_then(|w| w.source.as_ref())
            .or(self.session_source.as_ref())
        {
            item.source_id = Some(source.clone());
        }
        item.automation_id = self.automation.clone();
        if let Some(w) = worker {
            item.worker_id = Some(w.id.clone());
            item.worker_title = Some(w.title.clone());
            if item.group_id.is_some() {
                item.member_id = w.recipient.clone();
            }
        }
    }

    fn action(&self, waiting: bool) -> Option<Kind> {
        if self.exhausted {
            return Some(Kind::TaskBudget);
        }
        if waiting {
            return None;
        }
        match self.state {
            BotTaskState::Waiting
                if self.manual
                    && self
                        .workers
                        .iter()
                        .all(|w| w.state == BotWorkerState::Completed) =>
            {
                Some(Kind::Review)
            }
            // NeedsUser can mirror a Worker or automation waiter. A stale
            // mirror is not a separate human decision after settlement.
            BotTaskState::NeedsUser
                if !self.mirrors_automation
                    && !self.workers.iter().any(|w| {
                        w.state.is_active()
                            || matches!(
                                w.state,
                                BotWorkerState::Interrupted | BotWorkerState::Unknown
                            )
                    }) =>
            {
                Some(Kind::Task)
            }
            _ => None,
        }
    }
}

// Load only open work and navigation fields. Never hydrate Worker configs,
// attempts, summaries, verification receipts or full task/automation views.
fn open_tasks(conn: &Connection, visible: &str) -> Result<HashMap<String, Task>, BotError> {
    let mut tasks = HashMap::new();
    let mut query = conn.prepare(
        "SELECT t.id,t.bot_id,t.title,t.updated_at,t.state,t.acceptance_json,
        t.group_exhausted_at IS NOT NULL,coalesce(t.execution_session_id,r.session_id),t.origin_automation_id,
        t.origin_automation_id IS NOT NULL AND t.reason IS ?2,t.workspace,t.workspace_kind,
        coalesce(t.execution_session_source,r.session_source)
        FROM bot_tasks t LEFT JOIN bot_automation_runs r ON r.id=t.origin_run_id AND r.bot_id=t.bot_id AND r.task_id=t.id
        WHERE t.bot_id IN (SELECT value FROM json_each(?1))
        AND t.state NOT IN ('done','cancelled','failed','cancelling') AND t.cancel_requested=0")?;
    let mut rows = query.query([visible, PENDING_TASK_REASON])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let state = BotTaskState::parse(&row.get::<_, String>(4)?)
            .ok_or_else(|| BotError::internal("unknown task state"))?;
        let manual = if state == BotTaskState::Waiting {
            let checks: Vec<BotTaskAcceptance> = serde_json::from_str(&row.get::<_, String>(5)?)
                .map_err(|_| BotError::internal("invalid stored task acceptance"))?;
            checks.is_empty()
                || checks
                    .iter()
                    .any(|a| matches!(a.check, None | Some(BotTaskCheck::Manual { .. })))
        } else {
            false
        };
        tasks.insert(
            id.clone(),
            Task {
                id,
                owner: row.get(1)?,
                title: row.get(2)?,
                updated: row.get(3)?,
                state,
                manual,
                exhausted: row.get(6)?,
                session: row.get(7)?,
                automation: row.get(8)?,
                mirrors_automation: row.get(9)?,
                workspace: row.get(10)?,
                workspace_kind: match row.get::<_, String>(11)?.as_str() {
                    "project" => BotWorkspaceKind::Project,
                    "managed" => BotWorkspaceKind::Managed,
                    "projectless" => BotWorkspaceKind::Projectless,
                    _ => BotWorkspaceKind::Unknown,
                },
                session_source: row.get(12)?,
                workers: vec![],
            },
        );
    }
    if tasks.is_empty() {
        return Ok(tasks);
    }
    let ids = serde_json::json!(tasks.keys().collect::<Vec<_>>()).to_string();
    let mut query = conn.prepare(
        "SELECT w.id,w.task_id,w.bot_id,w.title,w.updated_at,w.state,w.attempt,w.session_id,m.bot_id,coalesce(w.session_source,t.execution_session_source)
         FROM bot_workers w
         JOIN bot_tasks t ON t.id=w.task_id
         LEFT JOIN bot_group_delegations d ON d.worker_id=w.id AND d.source_session=t.execution_session_id
         LEFT JOIN bot_group_settings s ON s.group_id=d.group_id AND s.dissolved=0
             AND coalesce(d.group_version,1)>=s.policy_version
         LEFT JOIN bot_group_members m ON m.group_id=s.group_id AND m.bot_id=d.recipient
             AND m.position>=0 AND m.bot_id IN (SELECT value FROM json_each(?2))
         WHERE w.task_id IN (SELECT value FROM json_each(?1)) AND w.dismissed=0"
    )?;
    let mut rows = query.query([&ids, visible])?;
    while let Some(row) = rows.next()? {
        let Some(task) = tasks.get_mut(&row.get::<_, String>(1)?) else {
            continue;
        };
        if task.owner != row.get::<_, String>(2)? {
            return Err(BotError::internal("Worker task owner mismatch"));
        }
        let state = BotWorkerState::parse(&row.get::<_, String>(5)?)
            .ok_or_else(|| BotError::internal("unknown Worker state"))?;
        task.workers.push(Worker {
            id: row.get(0)?,
            title: row.get(3)?,
            updated: row.get(4)?,
            state,
            attempt: row.get(6)?,
            session: row.get(7)?,
            recipient: row.get(8)?,
            source: row.get(9)?,
        });
    }
    Ok(tasks)
}

fn item(kind: Kind, key: String, summary: String, created_at: String) -> Item {
    Item {
        kind,
        key,
        summary,
        created_at,
        group_id: None,
        member_id: None,
        task_id: None,
        task_title: None,
        worker_id: None,
        worker_title: None,
        session_id: None,
        workspace: None,
        workspace_kind: None,
        source_id: None,
        conversation_id: None,
        automation_id: None,
    }
}

impl BotStore {
    pub(crate) fn project_attention(
        &self,
        bots: &mut [BotView],
        host_source_id: &str,
        _host_workspace: Option<&str>,
    ) -> Result<Vec<BotAutomationRecord>, BotError> {
        let mut visible = HashMap::new();
        let mut active = Vec::new();
        for (index, bot) in bots.iter_mut().enumerate() {
            // A local-source registration crossing the read boundary must not
            // publish a false zero. Remote-source rows are durable facts from
            // another Host and do not have a local session count.
            let local_pending = bot
                .pending
                .iter()
                .filter(|p| {
                    p.state == BotInteractionState::Pending && p.source_id == host_source_id
                })
                .count();
            let local_sessions = bot
                .sessions
                .iter()
                .filter(|s| s.source_id == host_source_id)
                .map(|s| s.pending_count as usize)
                .sum::<usize>();
            if local_pending != local_sessions {
                bot.attention = None;
                continue;
            }
            bot.attention = Some(vec![]);
            if bot.lifecycle == BotLifecycle::Active {
                active.push(bot.id.to_string());
            }
            visible.insert(bot.id.to_string(), index);
        }
        if visible.is_empty() {
            return Ok(vec![]);
        }
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction()?;
        // Map each group member session to (group, conversation, workspace,
        // workspace kind, source). Conversations are isolated domains; the
        // same global Group can own sessions in multiple projects.
        let mut groups = HashMap::new();
        {
            let mut query = tx.prepare(
                "SELECT cm.session_id,cm.bot_id,c.group_id,c.id,c.workspace_key,c.workspace_kind,cm.source_id
                 FROM bot_group_conversation_members cm
                 JOIN bot_group_conversations c ON c.id=cm.conversation_id
                 JOIN bot_group_members m ON m.group_id=c.group_id AND m.bot_id=cm.bot_id AND m.position>=0
                 LEFT JOIN bot_group_settings s ON s.group_id=c.group_id
                 WHERE cm.session_id IS NOT NULL AND coalesce(s.dissolved,0)=0")?;
            let mut rows = query.query([])?;
            while let Some(row) = rows.next()? {
                let kind = match row.get::<_, String>(5)?.as_str() {
                    "project" => BotWorkspaceKind::Project,
                    "managed" => BotWorkspaceKind::Managed,
                    "projectless" => BotWorkspaceKind::Projectless,
                    _ => BotWorkspaceKind::Unknown,
                };
                groups.insert(
                    (
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(6)?,
                    ),
                    (
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        kind,
                        row.get::<_, String>(6)?,
                    ),
                );
            }
        }
        let tasks = open_tasks(
            &tx,
            &serde_json::json!(visible.keys().collect::<Vec<_>>()).to_string(),
        )?;
        let mut by_session = HashMap::new();
        let mut shared = HashSet::new();
        for task in tasks.values() {
            if let Some(sid) = task.session.as_deref() {
                let key = (task.owner.as_str(), sid, task.session_source.as_deref());
                if by_session.insert(key, (task, None)).is_some() {
                    shared.insert(key);
                }
            }
            for worker in &task.workers {
                if let Some(sid) = worker.session.as_deref() {
                    by_session.insert(
                        (task.owner.as_str(), sid, worker.source.as_deref()),
                        (task, Some(worker)),
                    );
                }
            }
        }
        let mut waiting = HashSet::new();
        let mut seen = HashSet::new();
        for (owner, &index) in &visible {
            let bot = &mut bots[index];
            let Some(items) = &mut bot.attention else {
                continue;
            };
            for pending in &bot.pending {
                if pending.state != BotInteractionState::Pending
                    || pending.bot_id != bot.id
                    || !seen.insert(pending.interaction_id.clone())
                {
                    continue;
                }
                let kind = match pending.kind {
                    BotInteractionKind::Approval => Kind::Approval,
                    BotInteractionKind::Clarification => Kind::Clarification,
                };
                let mut entry = item(
                    kind,
                    format!("interaction:{}", pending.interaction_id),
                    pending.summary.clone(),
                    pending.created_at.clone(),
                );
                entry.session_id = Some(pending.session_id.clone());
                entry.workspace = pending.workspace.clone();
                entry.workspace_kind = Some(pending.workspace_kind);
                entry.source_id = Some(pending.source_id.clone());
                let key = (
                    owner.as_str(),
                    pending.session_id.as_str(),
                    Some(pending.source_id.as_str()),
                );
                let context = by_session.get(&key).filter(|_| !shared.contains(&key));
                let source = context
                    .and_then(|(task, _)| task.session.as_deref())
                    .unwrap_or(key.1);
                if let Some((group, conversation, workspace, kind, source_id)) =
                    groups.get(&(source.to_owned(), owner.clone(), pending.source_id.clone()))
                {
                    entry.group_id = Some(group.clone());
                    entry.conversation_id = Some(conversation.clone());
                    entry.workspace = workspace.clone();
                    entry.workspace_kind = Some(*kind);
                    entry.source_id = Some(source_id.clone());
                }
                if let Some((task, worker)) = context {
                    waiting.insert(task.id.as_str());
                    task.annotate(&mut entry, *worker);
                }
                items.push(entry);
            }
        }
        for task in tasks.values() {
            let Some(items) = &mut bots[visible[&task.owner]].attention else {
                continue;
            };
            let group = task.session.as_ref().and_then(|s| {
                groups.get(&(s.clone(), task.owner.clone(), task.session_source.clone()?))
            });
            if let Some(kind) = task.action(waiting.contains(task.id.as_str())) {
                let mut entry = item(
                    kind,
                    format!("task:{}", task.id),
                    task.title.clone(),
                    task.updated.clone(),
                );
                task.annotate(&mut entry, None);
                if let Some((group_id, conversation_id, _, _, _)) = group {
                    entry.group_id = Some(group_id.clone());
                    entry.conversation_id = Some(conversation_id.clone());
                }
                items.push(entry);
            }
            for w in &task.workers {
                if matches!(
                    w.state,
                    BotWorkerState::Interrupted | BotWorkerState::Unknown
                ) {
                    let mut entry = item(
                        Kind::Worker,
                        format!("worker:{}:{}", w.id, w.attempt),
                        w.title.clone(),
                        w.updated.clone(),
                    );
                    if let Some((group_id, conversation_id, _, _, _)) = group {
                        entry.group_id = Some(group_id.clone());
                        entry.conversation_id = Some(conversation_id.clone());
                    }
                    task.annotate(&mut entry, Some(w));
                    items.push(entry);
                }
            }
        }
        let rules = automation_items(&tx, &serde_json::json!(active).to_string(), &visible, bots)?;
        tx.commit()?;
        Ok(rules)
    }
}

fn automation_items(
    conn: &Connection,
    active: &str,
    visible: &HashMap<String, usize>,
    bots: &mut [BotView],
) -> Result<Vec<BotAutomationRecord>, BotError> {
    let mut query = conn.prepare(&format!(
        "SELECT {AUTOMATION_COLUMNS} FROM bot_automations
        WHERE enabled=1 AND trigger_kind='schedule' AND bot_id IN (SELECT value FROM json_each(?1))"
    ))?;
    let rules = query
        .query_map([active], BotStore::automation_from_row)?
        .collect::<Result<Vec<_>, _>>()?;
    // A later attempt, a changed rule, or a disabled rule supersedes an
    // earlier budget stop. A generic failed run is not an attention item.
    let mut query = conn.prepare(
        "WITH latest AS (
        SELECT r.id,r.bot_id,r.automation_id,r.created_at,r.state,r.stop,r.outcome,
        row_number() OVER (PARTITION BY r.automation_id ORDER BY r.created_at DESC,r.id DESC) AS n
        FROM bot_automation_runs r WHERE r.bot_id IN (SELECT value FROM json_each(?1)))
        SELECT l.id,l.bot_id,l.automation_id,l.created_at,a.name FROM latest l
        JOIN bot_automations a ON a.bot_id=l.bot_id AND a.id=l.automation_id
        WHERE l.n=1 AND a.enabled=1 AND a.updated_at<=l.created_at AND l.state='failed'
        AND (l.stop='budget_exhausted' OR l.outcome='budget_exhausted')",
    )?;
    let mut rows = query.query([active])?;
    while let Some(r) = rows.next()? {
        let id: String = r.get(0)?;
        let mut entry = item(
            Kind::AutomationBudget,
            format!("budget:{id}"),
            r.get(4)?,
            r.get(3)?,
        );
        entry.automation_id = Some(r.get(2)?);
        if let Some(items) = &mut bots[visible[&r.get::<_, String>(1)?]].attention {
            items.push(entry);
        }
    }
    Ok(rules)
}
