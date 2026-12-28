//! Authoritative Bot store: SQLite metadata and the per-Bot SOUL.md file.
//!
//! SOUL.md is the single authority for long-term identity instructions. The
//! database records the committed hash and version so an external edit or a
//! crash between file and row never silently changes the Bot's identity:
//! a committed update is staged as `SOUL.md.new`, verified, committed to the
//! row, then atomically renamed into place. Opening the store completes an
//! interrupted rename; any other mismatch fails closed.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fs2::FileExt;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use sha2::{Digest, Sha256};

use leveler_client_protocol::bot::{
    BOT_DESCRIPTION_MAX_CHARS, BOT_KNOWLEDGE_PREFIX_MAX_CHARS, BOT_KNOWLEDGE_PREFIX_MAX_ITEMS,
    BOT_MCP_NAME_MAX_CHARS, BOT_NAME_MAX_CHARS, BOT_SOUL_MAX_BYTES, BOT_TOOL_NAME_MAX_CHARS,
    BotConfig, BotId, BotInteractionKind, BotInteractionState, BotLifecycle, BotUpdate,
    BotWorkspaceKind,
};
use leveler_core::SessionId;

use super::BotError;

const SOUL_FILE: &str = "SOUL.md";
const SOUL_STAGED: &str = "SOUL.md.new";
const LOCK_FILE: &str = ".lock";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRecord {
    pub id: BotId,
    pub name: String,
    pub description: String,
    pub lifecycle: BotLifecycle,
    pub config: BotConfig,
    pub config_version: u64,
    pub soul_version: u64,
    pub soul_sha256: String,
    pub created_at: String,
    pub updated_at: String,
    pub archived_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredInteraction {
    pub interaction_id: String,
    pub bot_id: BotId,
    pub session_id: SessionId,
    /// Fixed execution context the interaction belongs to. Only the owning
    /// Host may invalidate its pending rows.
    pub workspace: Option<String>,
    pub workspace_kind: BotWorkspaceKind,
    pub source_id: String,
    pub kind: BotInteractionKind,
    pub request_id: String,
    pub tool: Option<String>,
    pub summary: String,
    pub state: BotInteractionState,
    pub created_at: String,
    pub updated_at: String,
    pub resolved_at: Option<String>,
}

/// Result of atomically claiming a Bot command identity before it has side
/// effects. A pending row is the durable intent of an in-flight or crashed
/// command; only the same action, actor and payload may resume it.
#[derive(Debug, Clone)]
pub enum BotCommandClaim {
    Fresh,
    Pending,
    Completed(Value),
}

/// Cheaply cloneable handle over the process Bot store.
#[derive(Clone)]
pub struct BotStore {
    pub(super) inner: Arc<Inner>,
}

pub(super) struct Inner {
    pub(super) conn: Mutex<Connection>,
    pub(super) root: PathBuf,
}

impl std::fmt::Debug for BotStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BotStore")
            .field("root", &self.inner.root)
            .finish()
    }
}

pub(super) fn now_rfc3339() -> String {
    leveler_core::now().to_rfc3339()
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(unix)]
fn set_private_dir(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn set_private_dir(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn create_private_file(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn create_private_file(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
}

fn sync_dir(path: &Path) {
    // Directory fsync is best-effort on platforms/filesystems that refuse it;
    // the atomic rename itself is still the durability boundary SQLite sees.
    if let Ok(dir) = File::open(path) {
        let _ = dir.sync_all();
    }
}

fn ensure_regular_or_missing(path: &Path, label: &str) -> Result<(), BotError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                return Err(BotError::Blocked(format!(
                    "{label} must be a regular file (found symlink or directory at {})",
                    path.display()
                )));
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(BotError::internal(format!("{label}: {error}"))),
    }
}

fn ensure_bot_command_columns(conn: &Connection) -> Result<(), BotError> {
    let mut columns = Vec::new();
    {
        let mut stmt = conn.prepare("PRAGMA table_info(bot_commands)")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
        for name in rows {
            columns.push(name?);
        }
    }
    let has = |name: &str| columns.iter().any(|column| column == name);
    if !has("request_fingerprint") {
        conn.execute(
            "ALTER TABLE bot_commands ADD COLUMN request_fingerprint TEXT",
            [],
        )?;
    }
    if !has("actor") {
        conn.execute("ALTER TABLE bot_commands ADD COLUMN actor TEXT", [])?;
    }
    if !has("state") {
        conn.execute(
            "ALTER TABLE bot_commands ADD COLUMN state TEXT NOT NULL DEFAULT 'completed'",
            [],
        )?;
    }
    if !has("updated_at") {
        conn.execute("ALTER TABLE bot_commands ADD COLUMN updated_at TEXT", [])?;
        conn.execute(
            "UPDATE bot_commands SET updated_at = created_at WHERE updated_at IS NULL",
            [],
        )?;
    }
    Ok(())
}

pub(super) fn ensure_store_column(
    conn: &Connection,
    table: &str,
    column: &str,
    ddl: &str,
) -> Result<(), BotError> {
    let mut columns = Vec::new();
    {
        let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
        for name in rows {
            columns.push(name?);
        }
    }
    if !columns.iter().any(|name| name == column) {
        conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {ddl}"), [])?;
    }
    Ok(())
}

/// R3 automation schema: durable rules, runs and the event inbox. Every
/// statement is additive so an existing R2 store upgrades in place.
fn ensure_automation_schema(conn: &Connection) -> Result<(), BotError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS bot_automations (
            id TEXT PRIMARY KEY NOT NULL,
            bot_id TEXT NOT NULL,
            name TEXT NOT NULL,
            description TEXT NOT NULL,
            trigger_kind TEXT NOT NULL,
            trigger_json TEXT NOT NULL,
            prompt TEXT NOT NULL,
            task_title TEXT NOT NULL,
            create_task INTEGER NOT NULL DEFAULT 1,
            max_duration_secs INTEGER NOT NULL,
            max_model_requests INTEGER NOT NULL,
            max_model_tokens INTEGER NOT NULL,
            enabled INTEGER NOT NULL DEFAULT 1,
            schedule_id TEXT,
            target_workspace TEXT,
            target_kind TEXT NOT NULL DEFAULT 'project',
            definition_hash TEXT NOT NULL,
            failure_streak INTEGER NOT NULL DEFAULT 0,
            last_failure_at TEXT,
            last_error TEXT,
            last_run_at TEXT,
            created_by TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            version INTEGER NOT NULL DEFAULT 1,
            create_request_id TEXT,
            create_fingerprint TEXT
         );
         CREATE INDEX IF NOT EXISTS idx_bot_automations_bot ON bot_automations(bot_id);
         CREATE UNIQUE INDEX IF NOT EXISTS idx_bot_automations_schedule
            ON bot_automations(schedule_id) WHERE schedule_id IS NOT NULL;
         CREATE TABLE IF NOT EXISTS bot_automation_runs (
            id TEXT PRIMARY KEY NOT NULL,
            bot_id TEXT NOT NULL,
            automation_id TEXT NOT NULL,
            automation_name TEXT NOT NULL,
            task_id TEXT,
            source_kind TEXT NOT NULL,
            source_key TEXT NOT NULL UNIQUE,
            source_json TEXT NOT NULL,
            trigger_detail TEXT,
            chain_json TEXT NOT NULL DEFAULT '[]',
            chain_depth INTEGER NOT NULL DEFAULT 0,
            state TEXT NOT NULL,
            outcome TEXT,
            stop TEXT,
            reason TEXT,
            error TEXT,
            cancel_requested INTEGER NOT NULL DEFAULT 0,
            cancel_reason TEXT,
            cancel_origin TEXT,
            budget_json TEXT NOT NULL,
            usage_json TEXT,
            session_id TEXT,
            session_source TEXT,
            target_workspace TEXT,
            target_kind TEXT NOT NULL DEFAULT 'project',
            session_request_id TEXT NOT NULL,
            prompt_text TEXT NOT NULL,
            marker TEXT NOT NULL,
            baseline_sequence INTEGER,
            baseline_turn_ordinal INTEGER,
            turn_ordinal INTEGER,
            baseline_message_count INTEGER,
            baseline_requests INTEGER NOT NULL DEFAULT 0,
            baseline_input_tokens INTEGER NOT NULL DEFAULT 0,
            baseline_output_tokens INTEGER NOT NULL DEFAULT 0,
            attempt INTEGER NOT NULL DEFAULT 1,
            retry_at TEXT,
            submitted_at TEXT,
            started_at TEXT,
            finished_at TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            waiting_since TEXT,
            waited_secs INTEGER NOT NULL DEFAULT 0
         );
         CREATE INDEX IF NOT EXISTS idx_bot_automation_runs_bot
            ON bot_automation_runs(bot_id, created_at DESC);
         CREATE INDEX IF NOT EXISTS idx_bot_automation_runs_state
            ON bot_automation_runs(state, bot_id);
         CREATE INDEX IF NOT EXISTS idx_bot_automation_runs_session
            ON bot_automation_runs(session_id) WHERE session_id IS NOT NULL;
         CREATE TABLE IF NOT EXISTS bot_event_log (
            id TEXT PRIMARY KEY NOT NULL,
            bot_id TEXT NOT NULL,
            task_id TEXT,
            worker_id TEXT,
            run_id TEXT,
            kind TEXT NOT NULL,
            source TEXT NOT NULL,
            payload_json TEXT NOT NULL,
            origin_run_id TEXT,
            origin_automation_id TEXT,
            chain_json TEXT NOT NULL DEFAULT '[]',
            chain_depth INTEGER NOT NULL DEFAULT 0,
            state TEXT NOT NULL DEFAULT 'pending',
            reason TEXT,
            matched_runs INTEGER NOT NULL DEFAULT 0,
            attempts INTEGER NOT NULL DEFAULT 0,
            next_attempt_at TEXT,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_bot_event_log_bot_state
            ON bot_event_log(bot_id, state, created_at);
         CREATE TABLE IF NOT EXISTS bot_automation_worker_usage (
            worker_id TEXT PRIMARY KEY NOT NULL,
            run_id TEXT NOT NULL,
            requests INTEGER NOT NULL DEFAULT 0,
            input_tokens INTEGER NOT NULL DEFAULT 0,
            cached_input_tokens INTEGER NOT NULL DEFAULT 0,
            output_tokens INTEGER NOT NULL DEFAULT 0,
            reasoning_tokens INTEGER NOT NULL DEFAULT 0,
            estimated_tokens INTEGER NOT NULL DEFAULT 0,
            unmeasured_requests INTEGER NOT NULL DEFAULT 0,
            unknown_requests INTEGER NOT NULL DEFAULT 0,
            frozen_at TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_bot_automation_worker_usage_run
            ON bot_automation_worker_usage(run_id);",
    )?;
    for (column, ddl) in [
        ("origin_run_id", "origin_run_id TEXT"),
        ("origin_automation_id", "origin_automation_id TEXT"),
        ("chain_json", "chain_json TEXT NOT NULL DEFAULT '[]'"),
        ("chain_depth", "chain_depth INTEGER NOT NULL DEFAULT 0"),
        ("execution_session_id", "execution_session_id TEXT"),
        (
            "workspace_kind",
            "workspace_kind TEXT NOT NULL DEFAULT 'projectless'",
        ),
        ("execution_session_source", "execution_session_source TEXT"),
    ] {
        ensure_store_column(conn, "bot_tasks", column, ddl)?;
    }
    for (column, ddl) in [
        ("target_workspace", "target_workspace TEXT"),
        ("target_kind", "target_kind TEXT NOT NULL DEFAULT 'project'"),
    ] {
        ensure_store_column(conn, "bot_automations", column, ddl)?;
    }
    for (column, ddl) in [
        ("session_source", "session_source TEXT"),
        ("target_workspace", "target_workspace TEXT"),
        ("target_kind", "target_kind TEXT NOT NULL DEFAULT 'project'"),
    ] {
        ensure_store_column(conn, "bot_automation_runs", column, ddl)?;
    }
    for (column, ddl) in [
        ("attempts", "attempts INTEGER NOT NULL DEFAULT 0"),
        ("next_attempt_at", "next_attempt_at TEXT"),
        ("error", "error TEXT"),
    ] {
        ensure_store_column(conn, "bot_events", column, ddl)?;
    }
    for (column, ddl) in [
        ("waiting_since", "waiting_since TEXT"),
        ("waited_secs", "waited_secs INTEGER NOT NULL DEFAULT 0"),
    ] {
        ensure_store_column(conn, "bot_automation_runs", column, ddl)?;
    }
    for (column, ddl) in [
        (
            "estimated_tokens",
            "estimated_tokens INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "unmeasured_requests",
            "unmeasured_requests INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "unknown_requests",
            "unknown_requests INTEGER NOT NULL DEFAULT 0",
        ),
    ] {
        ensure_store_column(conn, "bot_automation_worker_usage", column, ddl)?;
    }
    Ok(())
}

fn ensure_bot_dir(root: &Path, id: &str) -> Result<PathBuf, BotError> {
    // Bot IDs are generated by the host; still refuse traversal defensively.
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(BotError::invalid("invalid Bot id"));
    }
    let dir = root.join(id);
    match fs::symlink_metadata(&dir) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(BotError::Blocked(format!(
                    "Bot home must be a real directory: {}",
                    dir.display()
                )));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(&dir)?;
            set_private_dir(&dir)?;
        }
        Err(error) => return Err(BotError::internal(format!("Bot home: {error}"))),
    }
    Ok(dir)
}

fn atomic_write_private(path: &Path, bytes: &[u8]) -> Result<(), BotError> {
    let parent = path
        .parent()
        .ok_or_else(|| BotError::internal("target has no parent directory"))?;
    let temp = parent.join(format!(
        ".tmp-{}-{}",
        std::process::id(),
        leveler_core::ids::new_uuid_string()
    ));
    {
        let mut file = create_private_file(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error.into());
    }
    sync_dir(parent);
    Ok(())
}

pub fn default_soul(name: &str, description: &str) -> String {
    let description = description.trim();
    if description.is_empty() {
        format!(
            "# {name}\n\n## Identity\n\nYou are the persistent Bot \"{name}\".\n\n## Working style\n\n- Work within the current session's execution context and permissions.\n- Ask when a decision belongs to the user.\n"
        )
    } else {
        format!(
            "# {name}\n\n## Identity\n\nYou are the persistent Bot \"{name}\".\n\n## Responsibility\n\n{description}\n\n## Working style\n\n- Work within the current session's execution context and permissions.\n- Ask when a decision belongs to the user.\n"
        )
    }
}

pub fn validate_name(raw: &str) -> Result<String, BotError> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(BotError::invalid("Bot name must not be empty"));
    }
    if name.chars().count() > BOT_NAME_MAX_CHARS {
        return Err(BotError::invalid(format!(
            "Bot name must be at most {BOT_NAME_MAX_CHARS} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(BotError::invalid(
            "Bot name must not contain control characters",
        ));
    }
    Ok(name.to_owned())
}

pub fn validate_description(raw: &str) -> Result<String, BotError> {
    let description = raw.trim();
    if description.chars().count() > BOT_DESCRIPTION_MAX_CHARS {
        return Err(BotError::invalid(format!(
            "Bot description must be at most {BOT_DESCRIPTION_MAX_CHARS} characters"
        )));
    }
    if description.chars().any(|c| c == '\0') {
        return Err(BotError::invalid("Bot description must not contain NUL"));
    }
    Ok(description.to_owned())
}

pub fn validate_soul(raw: &str) -> Result<String, BotError> {
    if raw.trim().is_empty() {
        return Err(BotError::invalid("SOUL must not be empty"));
    }
    if raw.len() > BOT_SOUL_MAX_BYTES {
        return Err(BotError::invalid(format!(
            "SOUL must be at most {BOT_SOUL_MAX_BYTES} bytes"
        )));
    }
    if raw.contains('\0') {
        return Err(BotError::invalid("SOUL must not contain NUL"));
    }
    if !leveler_core::detect_secrets(raw).is_empty() {
        return Err(BotError::invalid(
            "remove credentials from SOUL before saving",
        ));
    }
    Ok(raw.to_owned())
}

pub fn validate_tool_names(names: &[String]) -> Result<Vec<String>, BotError> {
    let mut out = Vec::new();
    for raw in names {
        let name = raw.trim();
        if name.is_empty() || name.chars().count() > BOT_TOOL_NAME_MAX_CHARS {
            return Err(BotError::invalid("tool names must be 1..=80 characters"));
        }
        if name.chars().any(|c| c.is_control() || c.is_whitespace()) || name.starts_with("mcp__") {
            return Err(BotError::invalid(format!(
                "`{name}` is not a valid capability tool name; MCP servers belong in allowed_mcp"
            )));
        }
        if !out.iter().any(|existing| existing == name) {
            out.push(name.to_owned());
        }
    }
    Ok(out)
}

pub fn validate_mcp_names(names: &[String]) -> Result<Vec<String>, BotError> {
    let mut out = Vec::new();
    for raw in names {
        let name = raw.trim();
        if name.is_empty() || name.chars().count() > BOT_MCP_NAME_MAX_CHARS {
            return Err(BotError::invalid(
                "MCP server names must be 1..=80 characters",
            ));
        }
        if name
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '/')
        {
            return Err(BotError::invalid(format!(
                "`{name}` is not a valid MCP server name"
            )));
        }
        if !out.iter().any(|existing| existing == name) {
            out.push(name.to_owned());
        }
    }
    Ok(out)
}

pub fn validate_skill_names(names: &[String]) -> Result<Vec<String>, BotError> {
    let mut out = Vec::new();
    for raw in names {
        let name = raw.trim();
        if name.is_empty() || name.chars().count() > BOT_TOOL_NAME_MAX_CHARS {
            return Err(BotError::invalid("Skill names must be 1..=80 characters"));
        }
        if name.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(BotError::invalid(format!(
                "`{name}` is not a valid Skill name"
            )));
        }
        if !out.iter().any(|existing| existing == name) {
            out.push(name.to_owned());
        }
    }
    Ok(out)
}

/// Normalize one MindSpace scope path prefix. `*` addresses the whole shared
/// knowledge space; anything else is a relative Vault path prefix.
pub fn normalize_knowledge_prefix(raw: &str) -> Result<String, BotError> {
    let value = raw.trim();
    if value == "*" {
        return Ok("*".to_owned());
    }
    if value.is_empty()
        || value.starts_with('/')
        || value.contains('\\')
        || value.chars().count() > BOT_KNOWLEDGE_PREFIX_MAX_CHARS
    {
        return Err(BotError::invalid(format!(
            "knowledge prefix `{raw}` must be a relative Vault path or `*`"
        )));
    }
    let trimmed = value.trim_end_matches('/');
    let mut segments = Vec::new();
    for segment in trimmed.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." || segment.starts_with('.') {
            return Err(BotError::invalid(format!(
                "knowledge prefix `{raw}` contains an invalid path segment"
            )));
        }
        if segment
            .chars()
            .any(|c| c.is_control() || matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        {
            return Err(BotError::invalid(format!(
                "knowledge prefix `{raw}` contains an illegal character"
            )));
        }
        segments.push(segment);
    }
    // Scope prefixes are directories: the capability ACL and the command read
    // fence must mean the same subtree. A single file has no directory fence,
    // so R1 asks for the containing directory instead of claiming isolation.
    if trimmed.ends_with(".md") {
        return Err(BotError::invalid(format!(
            "knowledge prefix `{raw}` names a file; use its containing directory so the read fence matches the ACL"
        )));
    }
    Ok(format!("{trimmed}/"))
}

pub fn validate_knowledge_list(raw: &[String], label: &str) -> Result<Vec<String>, BotError> {
    if raw.len() > BOT_KNOWLEDGE_PREFIX_MAX_ITEMS {
        return Err(BotError::invalid(format!(
            "{label} allows at most {BOT_KNOWLEDGE_PREFIX_MAX_ITEMS} entries"
        )));
    }
    let mut out = Vec::new();
    let mut wildcard = false;
    for item in raw {
        let normalized = normalize_knowledge_prefix(item)?;
        if normalized == "*" {
            wildcard = true;
        }
        if !out.iter().any(|existing| existing == &normalized) {
            out.push(normalized);
        }
    }
    if wildcard && out.len() > 1 {
        return Err(BotError::invalid(format!(
            "{label}: `*` must be the only entry"
        )));
    }
    Ok(out)
}

fn write_covers_list(write: &[String], read: &[String]) -> bool {
    write.iter().all(|write_prefix| {
        read.iter().any(|read_prefix| {
            read_prefix == "*"
                || *read_prefix == *write_prefix
                || (write_prefix.ends_with('/')
                    && read_prefix.ends_with('/')
                    && write_prefix.starts_with(read_prefix.as_str()))
        })
    })
}

/// Validate and normalize a complete Bot configuration.
pub fn validate_config(mut config: BotConfig) -> Result<BotConfig, BotError> {
    config.default_workspace = match config.default_workspace {
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Err(BotError::invalid(
                    "Bot default workspace must be a non-empty path or absent (use Clear to remove it)",
                ));
            }
            Some(trimmed.to_owned())
        }
        None => None,
    };
    config.allowed_tools = validate_tool_names(&config.allowed_tools)?;
    config.allowed_skills = validate_skill_names(&config.allowed_skills)?;
    config.allowed_mcp = validate_mcp_names(&config.allowed_mcp)?;
    config.knowledge_read = validate_knowledge_list(&config.knowledge_read, "knowledge_read")?;
    config.knowledge_write = validate_knowledge_list(&config.knowledge_write, "knowledge_write")?;
    if !write_covers_list(&config.knowledge_write, &config.knowledge_read) {
        return Err(BotError::invalid(
            "every knowledge_write prefix must be covered by knowledge_read",
        ));
    }
    Ok(config)
}

/// Default capability tools for a new Bot: ordinary file/shell work, no
/// optional network/browser/computer use until explicitly granted.
pub fn default_allowed_tools() -> Vec<String> {
    [
        "read",
        "edit",
        "write",
        "command",
        "read_project_rules",
        "update_plan",
        "task_inspect",
        "task_manage",
        "worker_create",
        "worker_inspect",
        "worker_control",
        "worker_deliver",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

/// Schema marker for the workspace-decoupled Bot store (BWD-R1).
///
/// Legacy stores are never migrated in place: opening one fails closed and
/// leaves the original bytes untouched. A new isolated data directory starts
/// directly with this schema.
pub const BOT_STORE_SCHEMA_KEY: &str = "bot_store_schema";
pub const BOT_STORE_SCHEMA_VERSION: &str = "2";

fn reject_incompatible_store(db_path: &Path) -> Result<(), BotError> {
    let metadata = match fs::symlink_metadata(db_path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(BotError::internal(format!("Bot store metadata: {error}"))),
    };
    if metadata.len() == 0 {
        return Ok(());
    }
    let conn = Connection::open_with_flags(
        db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let has_bots: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='bots')",
        [],
        |row| row.get(0),
    )?;
    if !has_bots {
        return Ok(());
    }
    let has_meta: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='bot_meta')",
        [],
        |row| row.get(0),
    )?;
    let version: Option<String> = if has_meta {
        conn.query_row(
            "SELECT value FROM bot_meta WHERE key = ?1",
            params![BOT_STORE_SCHEMA_KEY],
            |row| row.get(0),
        )
        .optional()?
    } else {
        None
    };
    match version.as_deref() {
        Some(BOT_STORE_SCHEMA_VERSION) => Ok(()),
        _ => Err(BotError::Blocked(format!(
            "this is a legacy Bot store ({}) from before workspace decoupling; it was left unchanged because legacy data is not migrated automatically. Run with an isolated LEVELER_HOME (or new data directory) to use Bots on the new model; ordinary Chat and projects remain available.",
            db_path.display()
        ))),
    }
}

impl BotStore {
    /// Local commits and changes by other hosts use separate SQLite counters.
    /// Compare only on this connection, as a hint to re-read authoritative rows.
    pub(crate) fn projection_version(&self) -> Result<(i64, i64), BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(conn.query_row(
            "SELECT total_changes(), data_version FROM pragma_data_version",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    }

    /// Open (or initialize) the Bot store under `<home>/bots/`.
    pub fn open(home_root: &Path) -> Result<Self, BotError> {
        let root = home_root.join("bots");
        match fs::symlink_metadata(&root) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.is_dir() {
                    return Err(BotError::Blocked(format!(
                        "Bot root must be a real directory: {}",
                        root.display()
                    )));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir_all(&root)?;
                set_private_dir(&root)?;
            }
            Err(error) => return Err(BotError::internal(format!("Bot root: {error}"))),
        }
        set_private_dir(&root).ok();
        let db_path = root.join("bots.db");
        ensure_regular_or_missing(&db_path, "Bot store")?;
        reject_incompatible_store(&db_path)?;
        let conn = Connection::open(&db_path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL;")?;
        // Write the schema marker before any new-model table is created, so a
        // crash midway through first initialization can resume instead of
        // looking like a legacy store.
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS bot_meta (
                key TEXT PRIMARY KEY NOT NULL,
                value TEXT NOT NULL
             );",
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO bot_meta(key, value) VALUES(?1, ?2)",
            params![BOT_STORE_SCHEMA_KEY, BOT_STORE_SCHEMA_VERSION],
        )?;
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS bots (
                id TEXT PRIMARY KEY NOT NULL,
                name TEXT NOT NULL,
                description TEXT NOT NULL,
                lifecycle TEXT NOT NULL,
                config_json TEXT NOT NULL,
                config_version INTEGER NOT NULL,
                soul_version INTEGER NOT NULL,
                soul_sha256 TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                archived_at TEXT
             );
             CREATE TABLE IF NOT EXISTS bot_groups (
                id TEXT PRIMARY KEY NOT NULL,
                name TEXT NOT NULL,
                created_at TEXT NOT NULL,
                request_id TEXT UNIQUE NOT NULL,
                fingerprint TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS bot_group_conversations (
                id TEXT PRIMARY KEY NOT NULL,
                group_id TEXT NOT NULL REFERENCES bot_groups(id),
                workspace_key TEXT,
                workspace_kind TEXT NOT NULL,
                source_id TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_group_conversations_group
                ON bot_group_conversations(group_id, created_at);
             CREATE TABLE IF NOT EXISTS bot_group_conversation_members (
                conversation_id TEXT NOT NULL REFERENCES bot_group_conversations(id),
                bot_id TEXT NOT NULL,
                session_id TEXT UNIQUE,
                source_id TEXT NOT NULL DEFAULT '',
                creation_id TEXT NOT NULL,
                created_at TEXT NOT NULL,
                PRIMARY KEY(conversation_id, bot_id)
             );
             CREATE INDEX IF NOT EXISTS idx_group_conversation_members_session
                ON bot_group_conversation_members(session_id) WHERE session_id IS NOT NULL;
             CREATE TABLE IF NOT EXISTS bot_group_settings (
                group_id TEXT PRIMARY KEY REFERENCES bot_groups(id),
                version INTEGER NOT NULL,
                dissolved INTEGER NOT NULL,
                mode TEXT NOT NULL,
                leader TEXT,
                roles TEXT NOT NULL,
                budget_json TEXT,
                policy_version INTEGER NOT NULL DEFAULT 1
             );
             CREATE TABLE IF NOT EXISTS bot_group_members (
                group_id TEXT NOT NULL REFERENCES bot_groups(id),
                bot_id TEXT NOT NULL,
                position INTEGER NOT NULL,
                creation_id TEXT UNIQUE NOT NULL,
                PRIMARY KEY(group_id,bot_id)
             );
             CREATE INDEX IF NOT EXISTS idx_group_bot ON bot_group_members(bot_id);
             CREATE TABLE IF NOT EXISTS bot_group_delegations (
                worker_id TEXT PRIMARY KEY REFERENCES bot_workers(id),
                group_id TEXT NOT NULL REFERENCES bot_groups(id),
                conversation_id TEXT,
                source_session TEXT NOT NULL,
                recipient TEXT NOT NULL,
                group_version INTEGER,
                FOREIGN KEY(group_id, recipient) REFERENCES bot_group_members(group_id, bot_id)
             );
             CREATE INDEX IF NOT EXISTS idx_group_delegations ON bot_group_delegations(group_id);
             CREATE TABLE IF NOT EXISTS bot_interactions (
                interaction_id TEXT PRIMARY KEY NOT NULL,
                bot_id TEXT NOT NULL,
                session_id TEXT NOT NULL,
                workspace_key TEXT,
                workspace_kind TEXT NOT NULL DEFAULT 'projectless',
                source_id TEXT NOT NULL DEFAULT '',
                kind TEXT NOT NULL,
                request_id TEXT NOT NULL,
                tool TEXT,
                summary TEXT NOT NULL,
                state TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                resolved_at TEXT,
                UNIQUE(session_id, request_id)
             );
             CREATE TABLE IF NOT EXISTS bot_commands (
                request_id TEXT PRIMARY KEY NOT NULL,
                bot_id TEXT,
                action TEXT NOT NULL,
                request_fingerprint TEXT,
                actor TEXT,
                state TEXT NOT NULL DEFAULT 'completed',
                result_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS bot_audit (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                bot_id TEXT NOT NULL,
                actor TEXT NOT NULL,
                action TEXT NOT NULL,
                detail_json TEXT NOT NULL,
                at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS bot_tasks (
                id TEXT PRIMARY KEY NOT NULL,
                bot_id TEXT NOT NULL,
                title TEXT NOT NULL,
                description TEXT NOT NULL,
                acceptance_json TEXT NOT NULL,
                state TEXT NOT NULL,
                version INTEGER NOT NULL,
                cancel_requested INTEGER NOT NULL DEFAULT 0,
                reason TEXT,
                created_by TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                started_at TEXT,
                completed_at TEXT,
                workspace TEXT,
                workspace_kind TEXT NOT NULL DEFAULT 'projectless',
                execution_session_source TEXT,
                completion_json TEXT
             );
             CREATE INDEX IF NOT EXISTS idx_bot_tasks_bot ON bot_tasks(bot_id);
             CREATE TABLE IF NOT EXISTS bot_workers (
                id TEXT PRIMARY KEY NOT NULL,
                bot_id TEXT NOT NULL,
                task_id TEXT NOT NULL,
                title TEXT NOT NULL,
                brief TEXT NOT NULL,
                session_id TEXT,
                session_request_id TEXT NOT NULL,
                workspace_kind TEXT NOT NULL,
                workspace_path TEXT NOT NULL,
                workspace_branch TEXT,
                workspace_base_ref TEXT,
                workspace_base_commit TEXT,
                workspace_repo TEXT,
                workspace_state TEXT NOT NULL,
                workspace_managed INTEGER NOT NULL DEFAULT 0,
                workspace_released_at TEXT,
                model TEXT,
                permission_mode TEXT NOT NULL,
                config_snapshot_json TEXT NOT NULL,
                read_only INTEGER NOT NULL DEFAULT 0,
                timeout_secs INTEGER,
                state TEXT NOT NULL,
                version INTEGER NOT NULL,
                attempt INTEGER NOT NULL DEFAULT 0,
                cancel_requested INTEGER NOT NULL DEFAULT 0,
                cancel_reason TEXT,
                takeover_by TEXT,
                taken_over_at TEXT,
                dismissed INTEGER NOT NULL DEFAULT 0,
                dismissed_reason TEXT,
                result_json TEXT,
                created_by TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                started_at TEXT,
                finished_at TEXT,
                create_request_id TEXT,
                create_fingerprint TEXT
             );
             CREATE INDEX IF NOT EXISTS idx_bot_workers_bot ON bot_workers(bot_id);
             CREATE INDEX IF NOT EXISTS idx_bot_workers_task ON bot_workers(task_id);
             CREATE UNIQUE INDEX IF NOT EXISTS idx_bot_workers_session
                ON bot_workers(session_id) WHERE session_id IS NOT NULL;
             CREATE TABLE IF NOT EXISTS bot_worker_attempts (
                attempt_id TEXT PRIMARY KEY NOT NULL,
                worker_id TEXT NOT NULL,
                attempt INTEGER NOT NULL,
                request_id TEXT NOT NULL,
                state TEXT NOT NULL,
                outcome TEXT,
                baseline_sequence INTEGER,
                baseline_turn_ordinal INTEGER,
                turn_ordinal INTEGER,
                baseline_message_count INTEGER,
                instruction TEXT,
                submitted_at TEXT,
                settled_at TEXT,
                error TEXT,
                result_json TEXT,
                command_request_id TEXT,
                UNIQUE(worker_id, attempt)
             );
             CREATE INDEX IF NOT EXISTS idx_bot_worker_attempts_worker
                ON bot_worker_attempts(worker_id, attempt);
             CREATE INDEX IF NOT EXISTS idx_bot_worker_attempts_command
                ON bot_worker_attempts(command_request_id)
                WHERE command_request_id IS NOT NULL;
             CREATE TABLE IF NOT EXISTS bot_events (
                id TEXT PRIMARY KEY NOT NULL,
                bot_id TEXT NOT NULL,
                task_id TEXT NOT NULL,
                worker_id TEXT,
                attempt_id TEXT,
                kind TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                state TEXT NOT NULL,
                delivery_request_id TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                delivered_at TEXT
             );
             CREATE INDEX IF NOT EXISTS idx_bot_events_state ON bot_events(state, bot_id);",
        )?;
        ensure_bot_command_columns(&conn)?;
        ensure_automation_schema(&conn)?;
        super::groups::ensure_group_columns(&conn)?;
        let store = Self {
            inner: Arc::new(Inner {
                conn: Mutex::new(conn),
                root,
            }),
        };
        {
            let conn = store
                .inner
                .conn
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS bot_meta (
                    key TEXT PRIMARY KEY NOT NULL,
                    value TEXT NOT NULL
                 );",
            )?;
            super::groups::migrate_group_budget_policy(&conn)?;
            conn.execute(
                "INSERT OR IGNORE INTO bot_meta(key, value) VALUES(?1, ?2)",
                params![BOT_STORE_SCHEMA_KEY, BOT_STORE_SCHEMA_VERSION],
            )?;
        }
        store.recover_soul_staging()?;
        Ok(store)
    }

    pub fn bot_dir(&self, id: &BotId) -> PathBuf {
        self.inner.root.join(id.as_str())
    }

    pub fn soul_path(&self, id: &BotId) -> PathBuf {
        self.bot_dir(id).join(SOUL_FILE)
    }

    fn lock_bot(&self, id: &BotId) -> Result<File, BotError> {
        let dir = ensure_bot_dir(&self.inner.root, id.as_str())?;
        let path = dir.join(LOCK_FILE);
        ensure_regular_or_missing(&path, "Bot lock")?;
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        file.lock_exclusive()?;
        Ok(file)
    }

    /// Complete a committed SOUL rename that a crash interrupted. Any other
    /// mismatch between the file and the recorded hash is left untouched so
    /// reads fail closed instead of silently trusting external content.
    fn recover_soul_staging(&self) -> Result<(), BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let rows: Vec<(String, String)> = {
            let mut stmt = conn.prepare("SELECT id, soul_sha256 FROM bots")?;
            let mapped = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            mapped.collect::<Result<Vec<_>, _>>()?
        };
        drop(conn);
        for (id, recorded_hash) in rows {
            let bot_id = BotId::new(id);
            let dir = self.bot_dir(&bot_id);
            let staged = dir.join(SOUL_STAGED);
            if !staged.exists() {
                continue;
            }
            match fs::read(&staged) {
                Ok(bytes) if sha256_hex(&bytes) == recorded_hash => {
                    fs::rename(&staged, dir.join(SOUL_FILE))?;
                    sync_dir(&dir);
                }
                Ok(_) => {
                    // A stale staged file from an aborted pre-commit write.
                    let _ = fs::remove_file(&staged);
                }
                Err(_) => {}
            }
        }
        Ok(())
    }

    /// Read and verify the authoritative SOUL file for a record.
    pub fn read_soul(&self, record: &BotRecord) -> Result<String, BotError> {
        let path = self.soul_path(&record.id);
        ensure_regular_or_missing(&path, "SOUL")?;
        let bytes = fs::read(&path).map_err(|error| {
            BotError::Blocked(format!(
                "SOUL for {} is unreadable ({error}); the Bot is not runnable until repaired",
                record.id
            ))
        })?;
        if sha256_hex(&bytes) != record.soul_sha256 {
            return Err(BotError::Blocked(format!(
                "SOUL for {} does not match its committed hash; refusing to use unverified identity content",
                record.id
            )));
        }
        String::from_utf8(bytes)
            .map_err(|_| BotError::Blocked("SOUL is not valid UTF-8".to_owned()))
    }

    fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<BotRecord> {
        let config_json: String = row.get(4)?;
        let config: BotConfig = serde_json::from_str(&config_json).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                config_json.len(),
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?;
        let lifecycle_raw: String = row.get(3)?;
        let lifecycle = BotLifecycle::parse(&lifecycle_raw).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("unknown Bot lifecycle `{lifecycle_raw}`"),
                )),
            )
        })?;
        Ok(BotRecord {
            id: BotId::new(row.get::<_, String>(0)?),
            name: row.get(1)?,
            description: row.get(2)?,
            lifecycle,
            config,
            // Column order: id,name,description,lifecycle,config_json,config_version,
            // soul_version,soul_sha256,created_at,updated_at,archived_at
            config_version: row.get::<_, i64>(5)? as u64,
            soul_version: row.get::<_, i64>(6)? as u64,
            soul_sha256: row.get(7)?,
            created_at: row.get(8)?,
            updated_at: row.get(9)?,
            archived_at: row.get(10)?,
        })
    }

    const SELECT: &'static str = "SELECT id, name, description, lifecycle, config_json, \
        config_version, soul_version, soul_sha256, created_at, updated_at, archived_at FROM bots";

    pub fn get(&self, id: &BotId) -> Result<Option<BotRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!("{} WHERE id = ?1", Self::SELECT);
        conn.query_row(&sql, params![id.as_str()], Self::row_to_record)
            .optional()
            .map_err(BotError::from)
    }

    pub fn list(&self) -> Result<Vec<BotRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!(
            "{} ORDER BY updated_at DESC, name COLLATE NOCASE ASC",
            Self::SELECT
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], Self::row_to_record)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(BotError::from)
    }

    pub fn find_by_name(&self, name: &str) -> Result<Vec<BotRecord>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sql = format!("{} WHERE name = ?1 ORDER BY id ASC", Self::SELECT);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![name.trim()], Self::row_to_record)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(BotError::from)
    }

    /// Create a Bot and, when a command identity is supplied, commit its
    /// receipt in the same transaction. A replay with the same action, actor
    /// and payload returns the original Bot (`created = false`); a conflicting
    /// payload is refused before any row or file survives.
    pub fn create_with_receipt(
        &self,
        name: &str,
        description: &str,
        mut config: BotConfig,
        soul: Option<&str>,
        actor: &str,
        receipt: Option<(&str, &str)>,
    ) -> Result<(BotRecord, bool), BotError> {
        let name = validate_name(name)?;
        let description = validate_description(description)?;
        config = validate_config(config)?;
        if let Some((request_id, fingerprint)) = receipt
            && (request_id.trim().is_empty() || fingerprint.trim().is_empty())
        {
            return Err(BotError::invalid(
                "command identity and fingerprint must not be empty",
            ));
        }
        let soul_text = match soul {
            Some(raw) => validate_soul(raw)?,
            None => validate_soul(&default_soul(&name, &description))?,
        };
        let id = BotId::generate();
        let dir = ensure_bot_dir(&self.inner.root, id.as_str())?;
        let soul_hash = sha256_hex(soul_text.as_bytes());
        let now = now_rfc3339();
        let write_soul = || -> Result<(), BotError> {
            atomic_write_private(&dir.join(SOUL_FILE), soul_text.as_bytes())?;
            Ok(())
        };
        let insert = || -> Result<Option<BotId>, BotError> {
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
                if let Some((action, stored_fingerprint, stored_actor, state, result_json)) =
                    existing
                {
                    if action != "create"
                        || stored_fingerprint.as_deref() != Some(fingerprint)
                        || stored_actor.as_deref() != Some(actor)
                        || state != "completed"
                    {
                        return Err(BotError::conflict(
                            format!(
                                "command id {request_id} is already bound to a different Bot operation or payload"
                            ),
                            None,
                        ));
                    }
                    let value: Value = serde_json::from_str(&result_json).map_err(|error| {
                        BotError::internal(format!("corrupt command receipt: {error}"))
                    })?;
                    let bot_id = value.get("bot_id").and_then(Value::as_str).ok_or_else(|| {
                        BotError::internal("corrupt create receipt: missing bot_id")
                    })?;
                    tx.commit()?;
                    return Ok(Some(BotId::new(bot_id)));
                }
            }
            let config_json = serde_json::to_string(&config)
                .map_err(|error| BotError::internal(format!("serialize Bot config: {error}")))?;
            tx.execute(
                "INSERT INTO bots(id, name, description, lifecycle, config_json, config_version, \
                 soul_version, soul_sha256, created_at, updated_at, archived_at) \
                 VALUES (?1, ?2, ?3, 'active', ?4, 1, 1, ?5, ?6, ?6, NULL)",
                params![id.as_str(), name, description, config_json, soul_hash, now],
            )?;
            tx.execute(
                "INSERT INTO bot_audit(bot_id, actor, action, detail_json, at) VALUES (?1, ?2, 'created', ?3, ?4)",
                params![
                    id.as_str(),
                    actor,
                    serde_json::json!({"name": name, "default_workspace": config.default_workspace}).to_string(),
                    now
                ],
            )?;
            if let Some((request_id, fingerprint)) = receipt {
                tx.execute(
                    "INSERT INTO bot_commands(request_id, bot_id, action, request_fingerprint, \
                     actor, state, result_json, created_at, updated_at) \
                     VALUES (?1, ?2, 'create', ?3, ?4, 'completed', ?5, ?6, ?6)",
                    params![
                        request_id,
                        id.as_str(),
                        fingerprint,
                        actor,
                        serde_json::json!({"bot_id": id}).to_string(),
                        now
                    ],
                )?;
            }
            tx.commit()?;
            Ok(None)
        };
        let outcome = write_soul().and_then(|_| insert());
        match outcome {
            Ok(Some(existing_id)) => {
                // The fresh id/directory belong to this replay and were never
                // committed; remove only those bytes and return the original.
                let _ = fs::remove_dir_all(&dir);
                let record = self.get(&existing_id)?.ok_or_else(|| {
                    BotError::not_found(format!(
                        "Bot {existing_id} from the recorded create no longer exists"
                    ))
                })?;
                Ok((record, false))
            }
            Ok(None) => Ok((
                self.get(&id)?
                    .ok_or_else(|| BotError::internal("created Bot row disappeared"))?,
                true,
            )),
            Err(error) => {
                // The Bot id is fresh, so this directory contains only our file.
                let _ = fs::remove_dir_all(&dir);
                Err(error)
            }
        }
    }

    pub fn update(
        &self,
        id: &BotId,
        expected_version: u64,
        update: &BotUpdate,
        actor: &str,
    ) -> Result<BotRecord, BotError> {
        let name = validate_name(&update.name)?;
        let description = validate_description(&update.description)?;
        let config = validate_config(update.config.clone())?;
        let now = now_rfc3339();
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let current: Option<(i64, String)> = tx
            .query_row(
                "SELECT config_version, lifecycle FROM bots WHERE id = ?1",
                params![id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((version, lifecycle)) = current else {
            return Err(BotError::not_found(format!("Bot {id} not found")));
        };
        if version as u64 != expected_version {
            return Err(BotError::conflict(
                format!(
                    "Bot {id} changed concurrently (expected version {expected_version}, current {version})"
                ),
                Some(version as u64),
            ));
        }
        let config_json = serde_json::to_string(&config)
            .map_err(|error| BotError::internal(format!("serialize Bot config: {error}")))?;
        tx.execute(
            "UPDATE bots SET name = ?2, description = ?3, config_json = ?4, \
             config_version = config_version + 1, updated_at = ?5 WHERE id = ?1",
            params![id.as_str(), name, description, config_json, now],
        )?;
        tx.execute(
            "INSERT INTO bot_audit(bot_id, actor, action, detail_json, at) VALUES (?1, ?2, 'updated', ?3, ?4)",
            params![
                id.as_str(),
                actor,
                serde_json::json!({"name": name, "lifecycle": lifecycle, "version": expected_version + 1})
                    .to_string(),
                now
            ],
        )?;
        tx.commit()?;
        drop(conn);
        self.get(id)?
            .ok_or_else(|| BotError::internal("updated Bot row disappeared"))
    }

    pub fn set_soul(
        &self,
        id: &BotId,
        expected_version: u64,
        expected_soul_sha256: Option<&str>,
        soul: &str,
        actor: &str,
    ) -> Result<BotRecord, BotError> {
        let soul = validate_soul(soul)?;
        let _lock = self.lock_bot(id)?;
        let dir = self.bot_dir(id);
        let staged = dir.join(SOUL_STAGED);
        let new_hash = sha256_hex(soul.as_bytes());
        {
            let mut file = create_private_file(&staged)?;
            file.write_all(soul.as_bytes())?;
            file.sync_all()?;
        }
        let now = now_rfc3339();
        let commit = (|| -> Result<(), BotError> {
            let mut conn = self
                .inner
                .conn
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let current: Option<(i64, String)> = tx
                .query_row(
                    "SELECT config_version, soul_sha256 FROM bots WHERE id = ?1",
                    params![id.as_str()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((version, old_hash)) = current else {
                return Err(BotError::not_found(format!("Bot {id} not found")));
            };
            if version as u64 != expected_version {
                return Err(BotError::conflict(
                    format!(
                        "Bot {id} changed concurrently (expected version {expected_version}, current {version})"
                    ),
                    Some(version as u64),
                ));
            }
            if let Some(expected_hash) = expected_soul_sha256
                && expected_hash != old_hash
            {
                return Err(BotError::conflict(
                    "SOUL changed since it was read; re-read the Bot before saving",
                    Some(version as u64),
                ));
            }
            tx.execute(
                "UPDATE bots SET soul_sha256 = ?2, soul_version = soul_version + 1, \
                 config_version = config_version + 1, updated_at = ?3 WHERE id = ?1",
                params![id.as_str(), new_hash, now],
            )?;
            tx.execute(
                "INSERT INTO bot_audit(bot_id, actor, action, detail_json, at) VALUES (?1, ?2, 'soul_updated', ?3, ?4)",
                params![
                    id.as_str(),
                    actor,
                    serde_json::json!({"previous_sha256": old_hash, "sha256": new_hash}).to_string(),
                    now
                ],
            )?;
            tx.commit()?;
            Ok(())
        })();
        if let Err(error) = commit {
            let _ = fs::remove_file(&staged);
            return Err(error);
        }
        // The row commits first; the rename completes it. Crash recovery on
        // open performs this rename when it was interrupted.
        fs::rename(&staged, dir.join(SOUL_FILE))?;
        sync_dir(&dir);
        self.get(id)?
            .ok_or_else(|| BotError::internal("Bot row disappeared after SOUL update"))
    }

    pub fn set_lifecycle(
        &self,
        id: &BotId,
        next: BotLifecycle,
        actor: &str,
    ) -> Result<BotRecord, BotError> {
        self.set_lifecycle_with_cancel(id, next, actor, false)
    }

    /// Change lifecycle and, for `Pause { cancel_active: true }`, atomically
    /// record the durable cancellation intent observed by every Host driver.
    /// Resume clears the intent; a late driver must never cancel later work.
    pub fn set_lifecycle_with_cancel(
        &self,
        id: &BotId,
        next: BotLifecycle,
        actor: &str,
        cancel_active: bool,
    ) -> Result<BotRecord, BotError> {
        let now = now_rfc3339();
        let cancel_key = format!("pause_cancel:{}", id.as_str());
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let current: Option<(String, Option<String>)> = tx
            .query_row(
                "SELECT lifecycle, archived_at FROM bots WHERE id = ?1",
                params![id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((lifecycle_raw, archived_at)) = current else {
            return Err(BotError::not_found(format!("Bot {id} not found")));
        };
        let lifecycle = BotLifecycle::parse(&lifecycle_raw)
            .ok_or_else(|| BotError::internal("stored Bot lifecycle is invalid"))?;
        if next == BotLifecycle::Active {
            tx.execute("DELETE FROM bot_meta WHERE key = ?1", params![cancel_key])?;
        } else if next == BotLifecycle::Paused && cancel_active {
            tx.execute(
                "INSERT INTO bot_meta(key, value) VALUES(?1, '1')
                 ON CONFLICT(key) DO UPDATE SET value='1'",
                params![cancel_key],
            )?;
        }
        if lifecycle == next {
            tx.commit()?;
            drop(conn);
            return self.get(id)?.ok_or_else(|| BotError::not_found("Bot"));
        }
        if lifecycle == BotLifecycle::Archived && next == BotLifecycle::Paused {
            return Err(BotError::blocked(
                "an archived Bot must be resumed before it can be paused",
            ));
        }
        let next_archived = match next {
            BotLifecycle::Archived => archived_at.or_else(|| Some(now.clone())),
            _ => None,
        };
        tx.execute(
            "UPDATE bots SET lifecycle = ?2, archived_at = ?3, updated_at = ?4, \
             config_version = config_version + 1 WHERE id = ?1",
            params![id.as_str(), next.as_str(), next_archived, now],
        )?;
        tx.execute(
            "INSERT INTO bot_audit(bot_id, actor, action, detail_json, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                id.as_str(),
                actor,
                format!("lifecycle_{}", next.as_str()),
                serde_json::json!({"from": lifecycle.as_str(), "to": next.as_str(), "cancel_active": cancel_active}).to_string(),
                now
            ],
        )?;
        tx.commit()?;
        drop(conn);
        self.get(id)?
            .ok_or_else(|| BotError::internal("Bot row disappeared after lifecycle change"))
    }

    /// Bots that are Paused with a durable `cancel_active` intent, for
    /// per-Host reconciliation of work owned by that Host.
    pub fn paused_cancel_bots(&self) -> Result<Vec<BotId>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare(
            "SELECT b.id FROM bots b JOIN bot_meta m
               ON m.key = 'pause_cancel:' || b.id
             WHERE b.lifecycle = 'paused' AND m.value = '1' ORDER BY b.id",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(BotId::new(row?));
        }
        Ok(out)
    }

    /// Remove only the files this store created for a Bot. Unexpected files in
    /// the Bot directory are never deleted; a non-empty directory is left in
    /// place and reported.
    pub fn remove_home_files(&self, id: &BotId) -> Result<(), BotError> {
        let dir = self.bot_dir(id);
        match fs::symlink_metadata(&dir) {
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
                return Err(BotError::Blocked(format!(
                    "refusing to clean Bot home that is not a real directory: {}",
                    dir.display()
                )));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(BotError::internal(format!("Bot home: {error}"))),
        }
        let lock = self.lock_bot(id)?;
        for name in [SOUL_FILE, SOUL_STAGED] {
            let path = dir.join(name);
            ensure_regular_or_missing(&path, name)?;
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        drop(lock);
        match fs::remove_file(dir.join(LOCK_FILE)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        match fs::remove_dir(&dir) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) if error.kind() == std::io::ErrorKind::DirectoryNotEmpty => {
                tracing::warn!(
                    bot = %id,
                    path = %dir.display(),
                    "Bot home contains files not created by the store; left in place"
                );
            }
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }

    pub fn delete_row(&self, id: &BotId, actor: &str) -> Result<(), BotError> {
        let now = now_rfc3339();
        let mut conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM bots WHERE id = ?1)",
            params![id.as_str()],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(BotError::not_found(format!("Bot {id} not found")));
        }
        tx.execute("DELETE FROM bots WHERE id = ?1", params![id.as_str()])?;
        tx.execute(
            "DELETE FROM bot_interactions WHERE bot_id = ?1",
            params![id.as_str()],
        )?;
        tx.execute(
            "DELETE FROM bot_worker_attempts WHERE worker_id IN \
             (SELECT id FROM bot_workers WHERE bot_id = ?1)",
            params![id.as_str()],
        )?;
        tx.execute(
            "DELETE FROM bot_workers WHERE bot_id = ?1",
            params![id.as_str()],
        )?;
        tx.execute(
            "DELETE FROM bot_tasks WHERE bot_id = ?1",
            params![id.as_str()],
        )?;
        tx.execute(
            "DELETE FROM bot_events WHERE bot_id = ?1",
            params![id.as_str()],
        )?;
        tx.execute(
            "DELETE FROM bot_automation_runs WHERE bot_id = ?1",
            params![id.as_str()],
        )?;
        tx.execute(
            "DELETE FROM bot_automations WHERE bot_id = ?1",
            params![id.as_str()],
        )?;
        tx.execute(
            "DELETE FROM bot_event_log WHERE bot_id = ?1",
            params![id.as_str()],
        )?;
        tx.execute(
            "INSERT INTO bot_audit(bot_id, actor, action, detail_json, at) VALUES (?1, ?2, 'deleted', '{}', ?3)",
            params![id.as_str(), actor, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn audit(
        &self,
        bot_id: &BotId,
        actor: &str,
        action: &str,
        detail: Value,
    ) -> Result<(), BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute(
            "INSERT INTO bot_audit(bot_id, actor, action, detail_json, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![bot_id.as_str(), actor, action, detail.to_string(), now_rfc3339()],
        )?;
        Ok(())
    }

    // ---- Pending interaction projection ----

    #[allow(clippy::too_many_arguments)]
    pub fn record_interaction_pending(
        &self,
        bot_id: &BotId,
        session_id: &SessionId,
        workspace: Option<&str>,
        workspace_kind: BotWorkspaceKind,
        source_id: &str,
        kind: BotInteractionKind,
        request_id: &str,
        tool: Option<&str>,
        summary: &str,
    ) -> Result<(), BotError> {
        let now = now_rfc3339();
        let id = format!("int_{}", leveler_core::ids::new_uuid_string());
        let kind_str = match kind {
            BotInteractionKind::Approval => "approval",
            BotInteractionKind::Clarification => "clarification",
        };
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        conn.execute(
            "INSERT INTO bot_interactions(interaction_id, bot_id, session_id, workspace_key, \
             workspace_kind, source_id, kind, request_id, tool, summary, state, created_at, \
             updated_at, resolved_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'pending', ?11, ?11, NULL) \
             ON CONFLICT(session_id, request_id) DO UPDATE SET \
               bot_id = excluded.bot_id, workspace_key = excluded.workspace_key, \
               workspace_kind = excluded.workspace_kind, source_id = excluded.source_id, \
               kind = excluded.kind, tool = excluded.tool, \
               summary = excluded.summary, state = 'pending', updated_at = excluded.updated_at, \
               resolved_at = NULL \
             WHERE bot_interactions.state = 'pending'",
            params![
                id,
                bot_id.as_str(),
                session_id.as_str(),
                workspace,
                workspace_kind.as_str(),
                source_id,
                kind_str,
                request_id,
                tool,
                summary,
                now
            ],
        )?;
        Ok(())
    }

    pub fn resolve_interaction(
        &self,
        session_id: &SessionId,
        kind: BotInteractionKind,
        request_id: &str,
        state: BotInteractionState,
    ) -> Result<(), BotError> {
        let now = now_rfc3339();
        let kind_str = match kind {
            BotInteractionKind::Approval => "approval",
            BotInteractionKind::Clarification => "clarification",
        };
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed = conn.execute(
            "UPDATE bot_interactions SET state = ?4, updated_at = ?5, resolved_at = ?5 \
             WHERE session_id = ?1 AND kind = ?2 AND request_id = ?3 AND state = 'pending'",
            params![
                session_id.as_str(),
                kind_str,
                request_id,
                state.as_str(),
                now
            ],
        )?;
        if changed > 0 && state != BotInteractionState::Invalidated {
            // R3 event inbox: a resolved human interaction is an event fact.
            // The row's own status is the authority; a failure to append the
            // inbox record must not undo the resolution, so it is logged.
            let bot_id = conn
                .query_row(
                    "SELECT bot_id FROM bot_interactions WHERE session_id = ?1 \
                     AND kind = ?2 AND request_id = ?3",
                    params![session_id.as_str(), kind_str, request_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?;
            if let Some(bot_id) = bot_id
                && let Err(error) = super::automation_store::append_interaction_event(
                    &conn,
                    &BotId::new(bot_id),
                    session_id,
                    kind,
                    request_id,
                    state,
                    &now,
                )
            {
                tracing::warn!(%error, session = %session_id, "could not append interaction event");
            }
        }
        Ok(())
    }

    pub fn list_interactions(&self, bot_id: &BotId) -> Result<Vec<StoredInteraction>, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stmt = conn.prepare(
            "SELECT interaction_id, bot_id, session_id, kind, request_id, tool, summary, state, \
             created_at, updated_at, resolved_at, workspace_key, workspace_kind, source_id \
             FROM bot_interactions \
             WHERE bot_id = ?1 \
             ORDER BY CASE WHEN state = 'pending' THEN 0 ELSE 1 END, \
                      created_at DESC, interaction_id DESC LIMIT 200",
        )?;
        let rows = stmt.query_map(params![bot_id.as_str()], |row| {
            let kind_raw: String = row.get(3)?;
            let state_raw: String = row.get(7)?;
            let workspace_kind_raw: String = row.get(12)?;
            let workspace_kind = match workspace_kind_raw.as_str() {
                "project" => BotWorkspaceKind::Project,
                "projectless" => BotWorkspaceKind::Projectless,
                "managed" => BotWorkspaceKind::Managed,
                _ => BotWorkspaceKind::Unknown,
            };
            let kind = match kind_raw.as_str() {
                "approval" => BotInteractionKind::Approval,
                "clarification" => BotInteractionKind::Clarification,
                _ => {
                    return Err(rusqlite::Error::FromSqlConversionFailure(
                        0,
                        rusqlite::types::Type::Text,
                        Box::new(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "unknown interaction kind",
                        )),
                    ));
                }
            };
            let state = BotInteractionState::parse(&state_raw).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "unknown interaction state",
                    )),
                )
            })?;
            Ok(StoredInteraction {
                interaction_id: row.get(0)?,
                bot_id: BotId::new(row.get::<_, String>(1)?),
                session_id: SessionId::new(row.get::<_, String>(2)?),
                workspace: row.get(11)?,
                workspace_kind,
                source_id: row.get(13)?,
                kind,
                request_id: row.get(4)?,
                tool: row.get(5)?,
                summary: row.get(6)?,
                state,
                created_at: row.get(8)?,
                updated_at: row.get(9)?,
                resolved_at: row.get(10)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(BotError::from)
    }

    /// Mark every pending interaction that the runtime no longer holds as
    /// invalidated. Returns how many rows changed. Scans all pending rows, not
    /// just the recent UI page.
    pub fn invalidate_missing(
        &self,
        bot_id: &BotId,
        source_id: &str,
        live: &std::collections::HashSet<(BotInteractionKind, String)>,
    ) -> Result<usize, BotError> {
        let pending: Vec<(SessionId, BotInteractionKind, String)> = {
            let conn = self
                .inner
                .conn
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut stmt = conn.prepare(
                "SELECT session_id, kind, request_id FROM bot_interactions \
                 WHERE bot_id = ?1 AND state = 'pending' AND source_id = ?2",
            )?;
            let mapped = stmt.query_map(params![bot_id.as_str(), source_id], |row| {
                let session_id: String = row.get(0)?;
                let kind_raw: String = row.get(1)?;
                let kind = match kind_raw.as_str() {
                    "approval" => BotInteractionKind::Approval,
                    "clarification" => BotInteractionKind::Clarification,
                    _ => {
                        return Err(rusqlite::Error::FromSqlConversionFailure(
                            0,
                            rusqlite::types::Type::Text,
                            Box::new(std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                "unknown interaction kind",
                            )),
                        ));
                    }
                };
                Ok((SessionId::new(session_id), kind, row.get::<_, String>(2)?))
            })?;
            mapped.collect::<Result<Vec<_>, _>>()?
        };
        let mut changed = 0;
        for (session_id, kind, request_id) in pending {
            if live.contains(&(kind, request_id.clone())) {
                continue;
            }
            self.resolve_interaction(
                &session_id,
                kind,
                &request_id,
                BotInteractionState::Invalidated,
            )?;
            changed += 1;
        }
        Ok(changed)
    }

    // ---- Idempotency receipts for Bot domain commands ----

    /// Atomically claim `request_id` for one Bot operation. A row already
    /// completed for the same action, actor and payload is replayed; any
    /// different binding is a conflict, never a silent overwrite or new effect.
    pub fn begin_command(
        &self,
        request_id: &str,
        actor: &str,
        action: &str,
        fingerprint: &str,
    ) -> Result<BotCommandClaim, BotError> {
        if request_id.trim().is_empty()
            || actor.trim().is_empty()
            || action.trim().is_empty()
            || fingerprint.trim().is_empty()
        {
            return Err(BotError::invalid(
                "command identity, actor, action and fingerprint must not be empty",
            ));
        }
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = now_rfc3339();
        let claimed = conn.execute(
            "INSERT INTO bot_commands(request_id, bot_id, action, request_fingerprint, actor, \
             state, result_json, created_at, updated_at) \
             VALUES (?1, NULL, ?2, ?3, ?4, 'pending', '{}', ?5, ?5) \
             ON CONFLICT(request_id) DO NOTHING",
            params![request_id, action, fingerprint, actor, now],
        )?;
        if claimed == 1 {
            return Ok(BotCommandClaim::Fresh);
        }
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
        let Some((stored_action, stored_fingerprint, stored_actor, state, result_json)) = existing
        else {
            return Err(BotError::internal(
                "command receipt disappeared while it was being claimed",
            ));
        };
        if stored_action != action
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
        match state.as_str() {
            "completed" => {
                let value: Value = serde_json::from_str(&result_json).map_err(|error| {
                    BotError::internal(format!("corrupt command receipt: {error}"))
                })?;
                Ok(BotCommandClaim::Completed(value))
            }
            "pending" => Ok(BotCommandClaim::Pending),
            _ => Err(BotError::internal("stored Bot command state is invalid")),
        }
    }

    /// Finish a pending Bot command. Idempotent for the same payload; a
    /// duplicate completion by a concurrent retry is accepted only when the
    /// receipt is already completed for the same operation.
    pub fn complete_command(
        &self,
        request_id: &str,
        bot_id: Option<&BotId>,
        actor: &str,
        action: &str,
        fingerprint: &str,
        result: &Value,
    ) -> Result<(), BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = now_rfc3339();
        let updated = conn.execute(
            "UPDATE bot_commands SET bot_id = ?2, result_json = ?3, state = 'completed', \
             updated_at = ?4 \
             WHERE request_id = ?1 AND action = ?5 AND request_fingerprint = ?6 \
             AND actor = ?7 AND state = 'pending'",
            params![
                request_id,
                bot_id.map(BotId::as_str),
                result.to_string(),
                now,
                action,
                fingerprint,
                actor
            ],
        )?;
        if updated == 1 {
            return Ok(());
        }
        let existing: Option<(String, Option<String>, Option<String>, String)> = conn
            .query_row(
                "SELECT action, request_fingerprint, actor, state FROM bot_commands \
                 WHERE request_id = ?1",
                params![request_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        match existing {
            Some((stored_action, stored_fingerprint, stored_actor, state))
                if stored_action == action
                    && stored_fingerprint.as_deref() == Some(fingerprint)
                    && stored_actor.as_deref() == Some(actor)
                    && state == "completed" =>
            {
                Ok(())
            }
            _ => Err(BotError::conflict(
                format!("command id {request_id} changed while it was being completed"),
                None,
            )),
        }
    }

    /// Release a pending claim when the operation failed before creating any
    /// side effect that a retry would need to recover.
    pub fn abort_pending_command(
        &self,
        request_id: &str,
        actor: &str,
        action: &str,
        fingerprint: &str,
    ) -> Result<bool, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let removed = conn.execute(
            "DELETE FROM bot_commands WHERE request_id = ?1 AND action = ?2 \
             AND request_fingerprint = ?3 AND actor = ?4 AND state = 'pending'",
            params![request_id, action, fingerprint, actor],
        )?;
        Ok(removed > 0)
    }

    /// Remove a completed receipt when the surrounding Bot operation is rolled
    /// back (for example a policy initialization failure after the row wrote).
    pub fn remove_completed_command(
        &self,
        request_id: &str,
        actor: &str,
        action: &str,
        fingerprint: &str,
    ) -> Result<bool, BotError> {
        let conn = self
            .inner
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let removed = conn.execute(
            "DELETE FROM bot_commands WHERE request_id = ?1 AND action = ?2 \
             AND request_fingerprint = ?3 AND actor = ?4 AND state = 'completed'",
            params![request_id, action, fingerprint, actor],
        )?;
        Ok(removed > 0)
    }
}
