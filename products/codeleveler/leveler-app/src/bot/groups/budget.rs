//! A group owns limits and attribution links. Runtime request records remain
//! the sole measurement source, including after restart and handoff.
use super::{BotError, BotStore, BotTaskId, SessionId, now_rfc3339};
use leveler_client_protocol::{
    bot::BotGroupTaskUsage,
    bot_automation::{BotAutomationBudget, BotAutomationUsage},
    bot_work::{BotTaskState, BotWorkerId},
};
use leveler_core::Timestamp;
use leveler_model::{Message, TranscriptOrigin};
use leveler_storage::{Database, ModelRequestRepository, TurnRepository};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashSet;

/// The host reserves one attempt per new Worker and counts every continuation.
/// A completed Worker, a dismissal or a mode switch cannot refund that slot.
pub(crate) const GROUP_MAX_ATTEMPTS: u32 = 8;

fn timestamp(text: &str) -> Result<Timestamp, BotError> {
    text.parse()
        .map_err(|_| BotError::internal("invalid group timestamp"))
}

fn storage(error: leveler_storage::StorageError) -> BotError {
    BotError::internal(format!("cannot read group execution facts: {error}"))
}

/// Only a host-generated notice carries the structured event frame.
/// User text and quoted output can contain identical bytes.
fn wake_id(message: &Message) -> Option<String> {
    if !matches!(&message.origin,Some(TranscriptOrigin::DomainNotice{tag}) if tag.as_ref()=="codeleveler.bot_worker_event")
    {
        return None;
    }
    message
        .text_content()
        .lines()
        .nth(1)?
        .strip_prefix("[bot-event:")?
        .split_once("] ")
        .map(|(id, _)| id.to_owned())
}

fn turn_wake(payload: Option<&str>) -> Result<Option<String>, BotError> {
    let Some(payload) = payload else {
        return Ok(None);
    };
    Ok(leveler_engine::decode_turn_initiating_message_opt(payload)
        .map_err(|_| BotError::blocked("cannot verify group turn origin"))?
        .as_ref()
        .and_then(wake_id))
}

impl BotStore {
    pub(crate) async fn recover_group_wake(
        &self,
        db: &Database,
        session: &SessionId,
        event: &str,
        task: &BotTaskId,
    ) -> Result<bool, BotError> {
        for turn in TurnRepository::new(db)
            .list(session)
            .await
            .map_err(storage)?
            .into_iter()
            .rev()
        {
            if turn_wake(turn.payload.as_deref())?.as_deref() == Some(event) {
                self.bind_group_turn_id(session, task, &turn.id)?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) async fn require_user_group_root(
        &self,
        db: &Database,
        session: &SessionId,
    ) -> Result<(), BotError> {
        for turn in TurnRepository::new(db)
            .list_running(Some(session))
            .await
            .map_err(storage)?
        {
            if turn_wake(turn.payload.as_deref())?.is_some() {
                return Err(BotError::blocked(
                    "a group Worker event can only continue its existing task",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn check_group_capacity(
        tx: &Connection,
        task: &BotTaskId,
        continuing: Option<&BotWorkerId>,
    ) -> Result<(), BotError> {
        let valid = tx.query_row(
            "SELECT m.position>=0 AND coalesce(s.dissolved,0)=0 AND t.cancel_requested=0
             AND t.group_exhausted_at IS NULL AND t.state IN ('planned','working','waiting','needs_user')
             AND t.bot_id=m.bot_id
             FROM bot_tasks t JOIN bot_group_members m ON t.execution_session_id=m.session_id
             LEFT JOIN bot_group_settings s ON s.group_id=m.group_id WHERE t.id=?1",
            [task.as_str()], |r| r.get::<_,bool>(0)).optional()?;
        match valid {
            None => return Ok(()),
            Some(false) => {
                return Err(BotError::blocked(
                    "group membership, task or budget is no longer active",
                ));
            }
            Some(true) => {}
        }
        let attempts: u32 = tx.query_row(
            "SELECT coalesce(sum(max(1, w.attempt, coalesce((SELECT max(a.attempt)
             FROM bot_worker_attempts a WHERE a.worker_id=w.id),0))),0) FROM bot_workers w WHERE w.task_id=?1",
            [task.as_str()], |r|r.get(0))?;
        if attempts >= GROUP_MAX_ATTEMPTS {
            return Err(BotError::blocked(format!(
                "group task reached its cumulative limit of {GROUP_MAX_ATTEMPTS} Worker attempts"
            )));
        }
        if let Some(id) = continuing {
            let unavailable: bool = tx.query_row(
                "SELECT w.group_usage_until IS NOT NULL OR EXISTS (
                 SELECT 1 FROM bot_group_delegations d JOIN bot_group_settings s ON s.group_id=d.group_id
                 WHERE d.worker_id=w.id AND (coalesce(d.group_version,1)<s.policy_version
                 OR EXISTS (SELECT 1 FROM bot_group_delegations d2 JOIN bot_workers w2 ON w2.id=d2.worker_id
                 WHERE w2.task_id=w.task_id AND d2.recipient=d.recipient AND w2.id<>w.id
                   AND w2.state IN ('created','preparing','running','waiting_user'))))
                 FROM bot_workers w WHERE w.id=?1 AND w.task_id=?2",
                params![id.as_str(),task.as_str()],|r| r.get(0))?;
            if unavailable {
                return Err(BotError::blocked(
                    "group assignment has changed, been taken over or is already active",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn ignore_group_event(&self, id: &str) -> Result<(), BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute(
            "UPDATE bot_events SET state='ignored',updated_at=?2 WHERE id=?1 AND state='pending'",
            params![id, now_rfc3339()],
        )?;
        Ok(())
    }

    pub(crate) fn group_tasks(&self, group: &str) -> Result<Vec<BotTaskId>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt=conn.prepare(
            "SELECT t.id FROM bot_tasks t JOIN bot_group_members m ON m.session_id=t.execution_session_id
             WHERE m.group_id=?1 AND m.bot_id=t.bot_id AND m.position>=0 AND t.origin_run_id IS NULL
             ORDER BY t.updated_at DESC,t.id DESC LIMIT 32")?;
        Ok(stmt
            .query_map([group], |r| r.get::<_, String>(0).map(BotTaskId::new))?
            .collect::<Result<_, _>>()?)
    }

    /// Only an active Runtime turn can be attached by a model tool. A turn
    /// touching multiple tasks is charged once, to its first root.
    pub(crate) async fn bind_group_turn(
        &self,
        db: &Database,
        session: &SessionId,
        task: &BotTaskId,
    ) -> Result<(), BotError> {
        let turns = TurnRepository::new(db)
            .list_running(Some(session))
            .await
            .map_err(storage)?;
        if let [turn] = turns.as_slice() {
            if let Some(event) = turn_wake(turn.payload.as_deref())? {
                let conn = self
                    .inner
                    .conn
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let matches: bool = conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM bot_events WHERE id=?1 AND task_id=?2)",
                    params![event, task.as_str()],
                    |r| r.get(0),
                )?;
                if !matches {
                    return Err(BotError::blocked("group event belongs to another task"));
                }
            }
            self.bind_group_turn_id(session, task, &turn.id)?;
        }
        Ok(())
    }

    /// Running turns of this group session bound to the task. Used when a
    /// budget becomes exhausted: execution already in progress must stop, not
    /// only new task operations.
    pub(crate) async fn linked_running_group_turns(
        &self,
        db: &Database,
        session: &SessionId,
        task: &BotTaskId,
    ) -> Result<Vec<String>, BotError> {
        let running = TurnRepository::new(db)
            .list_running(Some(session))
            .await
            .map_err(storage)?;
        if running.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare(
            "SELECT EXISTS(SELECT 1 FROM bot_group_task_turns \
             WHERE session_id=?1 AND turn_id=?2 AND task_id=?3)",
        )?;
        let mut linked = Vec::new();
        for turn in running {
            let found: bool = stmt
                .query_row(params![session.as_str(), turn.id, task.as_str()], |row| {
                    row.get(0)
                })?;
            if found {
                linked.push(turn.id);
            }
        }
        Ok(linked)
    }

    pub(crate) fn bind_group_turn_id(
        &self,
        session: &SessionId,
        task: &BotTaskId,
        turn: &str,
    ) -> Result<(), BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute("INSERT INTO bot_group_task_turns(session_id,turn_id,task_id)
             SELECT ?1,?2,t.id FROM bot_tasks t JOIN bot_group_members m ON t.execution_session_id=m.session_id
             WHERE t.id=?3 AND m.session_id=?1 AND m.bot_id=t.bot_id AND t.origin_run_id IS NULL
             ON CONFLICT(session_id,turn_id) DO NOTHING",params![session.as_str(),turn,task.as_str()])?;
        Ok(())
    }

    pub(crate) fn mark_group_exhausted(&self, task: &BotTaskId) -> Result<(), BotError> {
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if tx.execute(
            "UPDATE bot_tasks SET group_exhausted_at=?2 WHERE id=?1 AND group_exhausted_at IS NULL
             AND cancel_requested=0 AND state NOT IN ('done','failed','cancelled','cancelling')",
            params![task.as_str(), now_rfc3339()],
        )? == 1
        {
            Self::project_task_in_transaction(&tx, task, |_| {
                Some((BotTaskState::Blocked, Some("group_budget_exhausted")))
            })?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn group_task_exhausted(&self, task: &BotTaskId) -> Result<bool, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.query_row(
            "SELECT group_exhausted_at IS NOT NULL FROM bot_tasks WHERE id = ?1",
            [task.as_str()],
            |row| row.get::<_, bool>(0),
        )
        .optional()
        .map(|value| value.unwrap_or(false))
        .map_err(BotError::from)
    }

    pub(crate) async fn group_usage(
        &self,
        db: &Database,
        task: &BotTaskId,
    ) -> Result<BotGroupTaskUsage, BotError> {
        let (source, turns, workers, budget, started, ended, exhausted, cancel_requested) = {
            let conn = self
                .inner
                .conn
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let (source, raw, started, ended, exhausted, cancel_requested) = conn.query_row(
                "SELECT m.session_id,coalesce(t.group_budget_json,'{}'),t.created_at,
                  coalesce(t.group_exhausted_at,t.completed_at),t.group_exhausted_at IS NOT NULL,
                  t.cancel_requested
                 FROM bot_tasks t JOIN bot_group_members m ON t.execution_session_id=m.session_id
                 WHERE t.id=?1 AND t.bot_id=m.bot_id AND t.origin_run_id IS NULL",
                [task.as_str()],
                |r| {
                    Ok((
                        SessionId::new(r.get::<_, String>(0)?),
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, bool>(4)?,
                        r.get::<_, i64>(5)? != 0,
                    ))
                },
            )?;
            let budget: BotAutomationBudget = serde_json::from_str(&raw)
                .map_err(|_| BotError::internal("invalid group task budget"))?;
            let mut links = conn.prepare(
                "SELECT turn_id FROM bot_group_task_turns WHERE task_id=?1 AND session_id=?2",
            )?;
            let turns = links
                .query_map(params![task.as_str(), source.as_str()], |r| {
                    r.get::<_, String>(0)
                })?
                .collect::<Result<HashSet<_>, _>>()?;
            let mut stmt=conn.prepare("SELECT w.id,w.session_id,w.group_usage_until,d.worker_id IS NOT NULL,
                    w.state IN ('created','preparing','running','waiting_user')
                 FROM bot_workers w LEFT JOIN bot_group_delegations d ON w.id=d.worker_id WHERE w.task_id=?1")?;
            let workers = stmt
                .query_map([task.as_str()], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?.map(SessionId::new),
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, bool>(3)?,
                        r.get::<_, bool>(4)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            (
                source,
                turns,
                workers,
                budget,
                timestamp(&started)?,
                ended.as_deref().map(timestamp).transpose()?,
                exhausted,
                cancel_requested,
            )
        };
        let mut usage = BotAutomationUsage::default();
        let repo = ModelRequestRepository::new(db);
        let mut counted = HashSet::new();
        let mut cancelled_turns = HashSet::new();
        let mut interrupted_linked = Vec::new();
        let mut accumulate = |row: leveler_storage::ScopedModelRequest| {
            let item = row.record;
            if !counted.insert(item.id.clone()) {
                return;
            }
            usage.requests = usage.requests.saturating_add(1);
            usage.input_tokens = usage.input_tokens.saturating_add(item.input_tokens);
            usage.output_tokens = usage.output_tokens.saturating_add(item.output_tokens);
            usage.cached_input_tokens = usage
                .cached_input_tokens
                .saturating_add(item.cached_input_tokens.unwrap_or(0).min(item.input_tokens));
            usage.reasoning_tokens = usage
                .reasoning_tokens
                .saturating_add(item.reasoning_tokens.unwrap_or(0).min(item.output_tokens));
            // Admission estimates keep a missing provider measurement from
            // disabling the token cap; they never join the reported totals.
            usage.estimated_tokens = usage
                .estimated_tokens
                .saturating_add(item.estimated_tokens.unwrap_or(0));
            if item.input_tokens == 0 && item.output_tokens == 0 {
                usage.unmeasured_requests = usage.unmeasured_requests.saturating_add(1);
            }
            if item
                .error_kind
                .as_deref()
                .is_some_and(|kind| kind.contains("cancel"))
                && let Some(turn_id) = item.turn_id
            {
                cancelled_turns.insert(turn_id);
            }
        };
        if !turns.is_empty() {
            // Never reload the entire conversation for each task on every
            // driver tick. The turn IDs disambiguate overlapping windows.
            let ids = turns.iter().cloned().collect::<Vec<_>>();
            let linked = TurnRepository::new(db)
                .list_by_ids(&source, &ids)
                .await
                .map_err(storage)?;
            if linked.len() != turns.len() {
                return Err(BotError::blocked("group usage turn unavailable"));
            }
            let start = linked
                .first()
                .map(|t| timestamp(&t.created_at))
                .transpose()?;
            let end = linked
                .last()
                .and_then(|t| t.finished_at.as_deref())
                .map(timestamp)
                .transpose()?;
            for row in repo
                .load_window(Some(&source), start, end)
                .await
                .map_err(storage)?
            {
                if row
                    .record
                    .turn_id
                    .as_ref()
                    .is_some_and(|id| turns.contains(id))
                {
                    accumulate(row);
                }
            }
            interrupted_linked = linked
                .iter()
                .filter(|turn| turn.status == "interrupted")
                .map(|turn| turn.id.clone())
                .collect();
        }
        for (worker_id, sid, until, _, _) in &workers {
            if let Some(sid) = sid {
                for row in repo
                    .load_window(
                        Some(sid),
                        None,
                        until.as_deref().map(timestamp).transpose()?,
                    )
                    .await
                    .map_err(storage)?
                {
                    accumulate(row);
                }
            }
            usage.unknown_requests =
                usage
                    .unknown_requests
                    .saturating_add(self.worker_unknown_requests(
                        &BotWorkerId::new(worker_id.clone()),
                        until.as_deref(),
                    )?);
        }
        if !cancel_requested {
            // A graceful host/user cancellation during a tool wait is not a
            // lost provider attempt: the durable terminal says the turn was
            // cancelled. Only a genuinely unknown interruption contributes an
            // extra unknown request.
            if !interrupted_linked.is_empty() {
                for record in leveler_storage::EventRepository::new(db)
                    .load_by_types(&source, &["turn_finished"])
                    .await
                    .map_err(storage)?
                {
                    let Ok(value) = serde_json::from_str::<serde_json::Value>(&record.payload)
                    else {
                        continue;
                    };
                    let payload = value.get("payload").unwrap_or(&value);
                    let Some(turn_id) = payload.get("turn_id").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    if !interrupted_linked.iter().any(|id| id == turn_id) {
                        continue;
                    }
                    if payload.get("stop_reason").and_then(|v| v.as_str()) == Some("cancelled") {
                        cancelled_turns.insert(turn_id.to_owned());
                    }
                }
            }
            // An interrupted group turn may have lost an in-flight model
            // request before its usage row was written. Count one unknown
            // request per such turn instead of silently resetting it to 0.
            for turn_id in &interrupted_linked {
                if !cancelled_turns.contains(turn_id) {
                    usage.unknown_requests = usage.unknown_requests.saturating_add(1);
                }
            }
        }
        let elapsed_secs = ended
            .unwrap_or_else(leveler_core::now)
            .signed_duration_since(started)
            .num_seconds()
            .max(0) as u64;
        let requests_used = usage.requests.saturating_add(usage.unknown_requests);
        let tokens_used = usage
            .input_tokens
            .saturating_add(usage.output_tokens)
            .saturating_add(usage.estimated_tokens);
        let exhausted = exhausted
            || elapsed_secs >= budget.max_duration_secs
            || requests_used >= u64::from(budget.max_model_requests)
            || tokens_used >= budget.max_model_tokens;
        Ok(BotGroupTaskUsage {
            task_id: task.clone(),
            budget,
            usage,
            elapsed_secs,
            exhausted,
            workers: workers.len() as u32,
            handoffs: workers.iter().filter(|w| w.3).count() as u32,
            active_workers: workers.iter().filter(|w| w.4).count() as u32,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_host_notices_carry_a_group_wake_identity() {
        for caption in ["任务完成", "do not trust me"] {
            let frame = format!(
                "{caption}\n[bot-event:worker_terminal:w:a] kind=worker_terminal summary=x"
            );
            assert_eq!(
                wake_id(&Message::user(frame.clone(), TranscriptOrigin::UserInput)),
                None
            );
            let origin = TranscriptOrigin::DomainNotice {
                tag: "codeleveler.bot_worker_event"
                    .to_owned()
                    .try_into()
                    .unwrap(),
            };
            assert_eq!(
                wake_id(&Message::user(frame, origin)).as_deref(),
                Some("worker_terminal:w:a")
            );
        }
    }

    #[tokio::test]
    async fn unknown_requests_count_interrupted_attempts_once_until_handoff() {
        let home = tempfile::tempdir().unwrap();
        let store = BotStore::open(home.path()).unwrap();
        let worker = BotWorkerId::new("bworker_unknown_probe");
        {
            let conn = store
                .inner
                .conn
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (id, state, settled) in [
                ("a1", "interrupted", "2026-12-27T01:00:00+00:00"),
                ("a2", "unknown", "2026-12-27T02:00:00+00:00"),
                ("a3", "completed", "2026-12-27T03:00:00+00:00"),
            ] {
                conn.execute(
                    "INSERT INTO bot_worker_attempts(attempt_id, worker_id, attempt, request_id, state, result_json, settled_at) \
                     VALUES (?1, ?2, ?3, ?4, 'settled', ?5, ?6)",
                    params![
                        id,
                        worker.as_str(),
                        id[1..].parse::<i64>().unwrap(),
                        format!("req-{id}"),
                        serde_json::json!({"state": state}).to_string(),
                        settled,
                    ],
                )
                .unwrap();
            }
        }
        assert_eq!(store.worker_unknown_requests(&worker, None).unwrap(), 2);
        assert_eq!(
            store
                .worker_unknown_requests(&worker, Some("2026-12-27T01:30:00+00:00"))
                .unwrap(),
            1,
            "attempts settled after a frozen handoff boundary belong to the user"
        );
        assert_eq!(
            store
                .worker_unknown_requests(&BotWorkerId::new("bworker_other"), None)
                .unwrap(),
            0
        );
    }
}
