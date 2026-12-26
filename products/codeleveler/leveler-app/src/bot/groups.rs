//! Local group routing. Inactive bindings stay out of private Home.
//! The Bot store holds references, never a second transcript or credentials.
use super::{
    BotError, BotStore,
    store::{now_rfc3339, sha256_hex, validate_name},
};
use leveler_client_protocol::bot::{
    BotGroup, BotGroupHandoff, BotGroupMessage, BotGroupMode, BotId, BotLifecycle, BotRequest,
};
use leveler_client_protocol::bot_work::{BotTaskId, BotWorkerId, BotWorkerState};
use leveler_core::{CommandId, SessionId};
use leveler_model::{Message, Role, TranscriptOrigin};
use leveler_storage::{MessageRepository, SessionRepository};
use rusqlite::{OptionalExtension, params};
use std::collections::{BTreeMap, HashSet};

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
            "SELECT g.id,g.name,g.created_at,m.bot_id,m.session_id,coalesce(s.version,1),s.mode,s.leader,s.roles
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
        group.version += 1;
        tx.execute(
            "UPDATE bot_groups SET name=?2 WHERE id=?1",
            params![group.id, group.name],
        )?;
        tx.execute(
            "INSERT INTO bot_group_settings(group_id,version,dissolved,mode,leader,roles)
             VALUES(?1,?2,?3,?4,?5,?6)
             ON CONFLICT(group_id) DO UPDATE SET version=excluded.version,dissolved=excluded.dissolved,
             mode=excluded.mode,leader=excluded.leader,roles=excluded.roles",
            params![
                group.id, group.version, group.dissolved,
                serde_json::json!(group.mode).to_string(),
                group.leader.as_ref().map(BotId::as_str),
                serde_json::json!(group.roles).to_string()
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
                let text = msg.text_content();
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
    group
        .roles
        .get(&member.id)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&member.description)
        .chars()
        .take(256)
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
    ) -> Result<(String, Option<GroupRoute>), BotError> {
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
            let config =
                super::policy::effective_worker_config(&sender.config, &member.config, false);
            members.push(serde_json::json!({
                "id":id, "name":member.name, "responsibility":public_role(group, &member),
                "active": active, "permitted_worker_tools":config.allowed_tools,
                "permitted_skills":config.allowed_skills,
            }));
        }
        let roster = serde_json::json!({"self_id":sender.id, "mode":group.mode, "leader":group.leader,
            "members":members, "eligible_targets":targets});
        let route = (!targets.is_empty()).then(|| GroupRoute {
            group_id: group.id.clone(),
            version: group.version,
            targets,
        });
        Ok((roster.to_string(), route))
    }

    pub(crate) fn handoffs(&self, group_id: &str) -> Result<Vec<BotGroupHandoff>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare(
            "SELECT w.bot_id,d.recipient,w.task_id,w.id,w.state,w.workspace_base_commit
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
        Ok(conn.query_row(
            "SELECT group_id,source_session,recipient FROM bot_group_delegations WHERE worker_id=?1",
            [worker.as_str()], |r|Ok((r.get(0)?,SessionId::new(r.get::<_,String>(1)?),BotId::new(r.get::<_,String>(2)?))))
            .optional()?)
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
            "INSERT INTO bot_group_delegations(worker_id,group_id,source_session,recipient)
             SELECT ?1,g.id,m.session_id,r.bot_id FROM bot_groups g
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
