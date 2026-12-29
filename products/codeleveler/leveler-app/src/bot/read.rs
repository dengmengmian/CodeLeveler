//! Read-only Bot status projection for workspace-bound hosts. Management
//! queries can reconcile work and expose local-only data, so they are never
//! used to serve remote reads.

use std::path::Path;

use rusqlite::{Connection, params, types::ValueRef};
use serde_json::{Map, Value, json};

use super::BotError;
use crate::Application;

const PAGE_SIZE: usize = 100;

#[derive(Clone, Copy, Debug)]
pub enum BotCollection {
    Bots,
    Tasks,
    Workers,
    Automations,
    Runs,
}

#[derive(Debug)]
pub enum BotRead {
    List,
    Get(String),
    Child {
        bot_id: String,
        collection: BotCollection,
        id: Option<String>,
    },
    Snapshot(String),
}

impl Application {
    /// The caller must already have a read grant for the bound workspace.
    /// Check the host binding again here and read the parent and all children
    /// from the same database snapshot, including during SSE resubscription.
    pub fn read_bot_projection(
        &self,
        bound: &Path,
        query: &BotRead,
        offset: u32,
    ) -> Result<Value, BotError> {
        let root = self
            .layout
            .primary_workspace()
            .ok_or_else(|| BotError::wrong_workspace("missing workspace"))?;
        if root.canonicalize()? != bound {
            return Err(BotError::wrong_workspace("workspace changed"));
        }
        let workspace = dunce::simplified(bound)
            .to_str()
            .ok_or_else(|| BotError::wrong_workspace("invalid workspace"))?;
        let store = self.bot_store()?;
        let mut conn = store
            .inner
            .conn
            .lock()
            .map_err(|_| BotError::internal("bot store unavailable"))?;
        let tx = conn.transaction()?;
        let bot_id = match query {
            BotRead::List => return page(&tx, BotCollection::Bots, workspace, None, None, offset),
            BotRead::Get(id) | BotRead::Snapshot(id) | BotRead::Child { bot_id: id, .. } => id,
        };
        let mut result = page(&tx, BotCollection::Bots, workspace, None, Some(bot_id), 0)?;
        match query {
            BotRead::Child {
                collection: BotCollection::Bots,
                ..
            } => return Err(BotError::invalid("invalid collection")),
            BotRead::Child { collection, id, .. } => {
                return page(
                    &tx,
                    *collection,
                    workspace,
                    Some(bot_id),
                    id.as_deref(),
                    offset,
                );
            }
            BotRead::Snapshot(_) => {
                for collection in [
                    BotCollection::Tasks,
                    BotCollection::Workers,
                    BotCollection::Automations,
                    BotCollection::Runs,
                ] {
                    let mut part = page(&tx, collection, workspace, Some(bot_id), None, 0)?;
                    let key = collection.key();
                    result[key] = part[key].take();
                    result["has_more"][key] = part["has_more"].take();
                }
            }
            _ => {}
        }
        Ok(result)
    }
}

impl BotCollection {
    fn key(self) -> &'static str {
        match self {
            Self::Bots => "bots",
            Self::Tasks => "tasks",
            Self::Workers => "workers",
            Self::Automations => "automations",
            Self::Runs => "runs",
        }
    }

    // Keep this allowlist independent of local views. In particular do not
    // include SOUL, prompts, tool data, evidence, errors, paths or session IDs.
    //
    // Authorization follows durable execution targets, never the Bot's
    // optional default project or a Worker's creation snapshot: the default is
    // only a preselection for the next session and can change or be cleared at
    // any time. A Bot is discoverable from its default project (identity
    // metadata only) or from any task/automation/run whose fixed target is the
    // bound project. Tasks, Workers, automations and runs are visible only when
    // their own fixed target is that project; projectless records are hidden
    // from every workspace-bound grant (fail closed).
    fn select(self) -> &'static str {
        match self {
            Self::Bots => "SELECT r.id, r.name, r.lifecycle, r.config_version, r.soul_version, r.updated_at
                FROM bots r WHERE (
                    json_extract(r.config_json,'$.default_workspace') = ?1
                    OR EXISTS (SELECT 1 FROM bot_tasks t WHERE t.bot_id = r.id
                        AND t.workspace_kind = 'project' AND t.workspace = ?1)
                    OR EXISTS (SELECT 1 FROM bot_automations a WHERE a.bot_id = r.id
                        AND a.target_kind = 'project' AND a.target_workspace = ?1)
                    OR EXISTS (SELECT 1 FROM bot_automation_runs ar WHERE ar.bot_id = r.id
                        AND ar.target_kind = 'project' AND ar.target_workspace = ?1)
                )",
            Self::Tasks => "SELECT r.id, r.bot_id, r.title, r.state, r.version, r.cancel_requested, r.updated_at
                FROM bot_tasks r WHERE r.bot_id = ?2
                    AND r.workspace_kind = 'project' AND r.workspace = ?1",
            Self::Workers => "SELECT r.id, r.bot_id, r.task_id, r.title, r.state, r.version, r.attempt,
                    r.cancel_requested, r.takeover_by IS NOT NULL AS taken_over, r.updated_at
                FROM bot_workers r JOIN bot_tasks t ON t.id = r.task_id AND t.bot_id = r.bot_id
                WHERE r.bot_id = ?2
                    AND t.workspace_kind = 'project' AND t.workspace = ?1",
            Self::Automations => "SELECT r.id, r.bot_id, r.name, r.trigger_kind, r.enabled, r.version,
                    r.failure_streak, r.max_duration_secs, r.max_model_requests, r.max_model_tokens, r.updated_at
                FROM bot_automations r WHERE r.bot_id = ?2
                    AND r.target_kind = 'project' AND r.target_workspace = ?1",
            Self::Runs => "SELECT r.id, r.bot_id, r.automation_id, r.task_id, r.state, r.outcome, r.stop,
                    r.cancel_requested, r.attempt, r.updated_at
                FROM bot_automation_runs r
                WHERE r.bot_id = ?2
                    AND r.target_kind = 'project' AND r.target_workspace = ?1",
        }
    }
}

fn page(
    conn: &Connection,
    collection: BotCollection,
    workspace: &str,
    bot_id: Option<&str>,
    id: Option<&str>,
    offset: u32,
) -> Result<Value, BotError> {
    let sql = format!(
        "{} AND (?3 IS NULL OR r.id = ?3)
        ORDER BY r.updated_at DESC, r.id DESC LIMIT ?4 OFFSET ?5",
        collection.select()
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(
        params![workspace, bot_id, id, PAGE_SIZE + 1, offset],
        |row| {
            let mut item = Map::new();
            for (index, name) in row.as_ref().column_names().into_iter().enumerate() {
                let value = match name {
                    "enabled" | "cancel_requested" | "taken_over" => Value::Bool(row.get(index)?),
                    "name" | "title" => {
                        Value::String(leveler_core::redact_secrets(&row.get::<_, String>(index)?))
                    }
                    _ => match row.get_ref(index)? {
                        ValueRef::Null => Value::Null,
                        ValueRef::Integer(number) => Value::from(number),
                        _ => Value::String(row.get(index)?),
                    },
                };
                item.insert(name.to_owned(), value);
            }
            Ok(Value::Object(item))
        },
    )?;
    let mut items = rows.collect::<Result<Vec<_>, _>>()?;
    let key = collection.key();
    if id.is_some() {
        let item = items
            .pop()
            .ok_or_else(|| BotError::not_found("resource not found"))?;
        return Ok(json!({(key.trim_end_matches('s')): item}));
    }
    let has_more = items.len() > PAGE_SIZE;
    items.truncate(PAGE_SIZE);
    Ok(json!({(key): items, "has_more": has_more}))
}
