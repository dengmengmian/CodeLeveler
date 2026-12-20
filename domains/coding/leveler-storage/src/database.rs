//! Database connection and migration.

use std::path::Path;

// `compact_session_store` is exported without the `coding` feature, so the
// SQLite connection types it uses must stay available in that build too.
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
#[cfg(feature = "coding")]
use sqlx::{Pool, Sqlite};

/// Maximum number of free pages reclaimed from one session store per cleanup.
pub const SESSION_COMPACTION_MAX_PAGES: u32 = 256;

/// Embedded migrations, applied at startup.
#[cfg(feature = "coding")]
static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// The exact migration shipped in v1.0.22 before historical event bodies were
/// preserved. It is only selected to validate an already-applied migration;
/// fresh and pre-retirement stores must never execute this definition.
#[cfg(feature = "coding")]
fn released_retirement_migration() -> sqlx::migrate::Migration {
    sqlx::migrate::Migration::new(
        47,
        "retire memory".into(),
        sqlx::migrate::MigrationType::Simple,
        include_str!("../migration_compat/0047_retire_memory_v1_0_22.sql").into(),
        false,
    )
}

#[cfg(feature = "coding")]
async fn run_migrations(pool: &Pool<Sqlite>) -> Result<(), StorageError> {
    let has_history: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='_sqlx_migrations')",
    )
    .fetch_one(pool)
    .await?;
    if has_history {
        let checksum: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT checksum FROM _sqlx_migrations WHERE version=47 AND success=TRUE",
        )
        .fetch_optional(pool)
        .await?;
        let released = released_retirement_migration();
        if checksum.as_deref() == Some(released.checksum.as_ref()) {
            // The two published definitions have identical schema effects.
            // Match the actual applied SQL without rewriting its audit record
            // or rerunning the obsolete body-erasing UPDATE. SQLx still checks
            // every other migration, missing version, and dirty migration.
            let migrations = MIGRATOR
                .iter()
                .map(|migration| {
                    if migration.version == released.version {
                        released.clone()
                    } else {
                        migration.clone()
                    }
                })
                .collect();
            let compatible = sqlx::migrate::Migrator {
                migrations: std::borrow::Cow::Owned(migrations),
                ignore_missing: MIGRATOR.ignore_missing,
                locking: MIGRATOR.locking,
                no_tx: MIGRATOR.no_tx,
            };
            compatible.run(pool).await?;
            return Ok(());
        }
    }
    MIGRATOR.run(pool).await?;
    Ok(())
}

pub use leveler_runtime_storage::StorageError;

/// The CodeLeveler database and its domain schema, over the shared runtime pool.
#[derive(Debug, Clone)]
pub struct Database(leveler_runtime_storage::Database);

impl Database {
    /// Open the product database with its historical migration catalog.
    #[cfg(feature = "coding")]
    pub async fn connect(path: &Path) -> Result<Self, StorageError> {
        Ok(Self(
            leveler_runtime_storage::Database::open(path, run_migrations).await?,
        ))
    }

    /// Open the standalone schema. Prefer the runtime crate for independent hosts.
    pub async fn connect_runtime(path: &Path) -> Result<Self, StorageError> {
        Ok(Self(
            leveler_runtime_storage::Database::connect_runtime(path).await?,
        ))
    }

    #[cfg(feature = "coding")]
    pub(crate) fn from_pool(pool: Pool<Sqlite>) -> Self {
        Self(leveler_runtime_storage::Database::from_pool(pool))
    }

    /// The shared runtime backend for this product database.
    pub fn runtime(&self) -> &leveler_runtime_storage::Database {
        &self.0
    }

    /// Open an in-memory product database for tests.
    #[cfg(feature = "coding")]
    pub async fn connect_in_memory() -> Result<Self, StorageError> {
        let options = SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(false);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        run_migrations(&pool).await?;
        sqlx::query("PRAGMA foreign_keys=ON").execute(&pool).await?;
        Ok(Self(leveler_runtime_storage::Database::from_pool(pool)))
    }

    /// Only stores created with the incremental pointer map can reclaim pages
    /// without a full rebuild. The count is an estimate until a write commits.
    pub async fn incremental_free_pages(&self) -> Result<(u64, u64), StorageError> {
        let (mode, page_size, free): (u64, u64, u64) = sqlx::query_as(
            "SELECT auto_vacuum, page_size, freelist_count FROM pragma_auto_vacuum(), pragma_page_size(), pragma_freelist_count()",
        )
        .fetch_one(self.pool())
        .await?;
        Ok((page_size, if mode == 2 { free } else { 0 }))
    }
}

/// Reclaim a bounded batch of pages on an existing incremental store. Opens
/// without migrations and leaves the logical data and previous vacuum mode
/// intact. SQLite serializes this transaction with the runtime's writers.
pub async fn compact_session_store(path: &Path, max_pages: u32) -> Result<bool, StorageError> {
    let max_pages = max_pages.min(SESSION_COMPACTION_MAX_PAGES);
    if max_pages == 0 {
        return Ok(false);
    }
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(false)
                .busy_timeout(std::time::Duration::from_millis(100)),
        )
        .await?;
    let result = async {
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        let (mode, free): (i64, i64) = sqlx::query_as(
            "SELECT auto_vacuum, freelist_count FROM pragma_auto_vacuum(), pragma_freelist_count()",
        )
        .fetch_one(&mut *tx)
        .await?;
        if mode != 2 || free == 0 {
            tx.rollback().await?;
            return Ok(false);
        }
        // Step the statement through all returned page rows before committing.
        sqlx::query(&format!("PRAGMA incremental_vacuum({max_pages})"))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        if let Err(error) = sqlx::query("PRAGMA wal_checkpoint(PASSIVE)")
            .execute(&pool)
            .await
        {
            // Vacuum already committed. A reader may delay the WAL checkpoint.
            tracing::debug!(%error, "session store checkpoint deferred after compaction");
        }
        Ok::<_, StorageError>(true)
    }
    .await;
    pool.close().await;
    result
}

impl AsRef<leveler_runtime_storage::Database> for Database {
    fn as_ref(&self) -> &leveler_runtime_storage::Database {
        self.runtime()
    }
}

impl std::ops::Deref for Database {
    type Target = leveler_runtime_storage::Database;

    fn deref(&self) -> &Self::Target {
        self.runtime()
    }
}

/// Build a genuine pre-`before` database: apply only the migrations an older
/// binary would have recorded. Test-only; production code never creates a
/// legacy store.
#[cfg(all(test, feature = "coding"))]
pub(crate) async fn create_legacy_database(path: &Path, before: i64) -> sqlx::SqliteConnection {
    use sqlx::ConnectOptions;
    use sqlx::migrate::Migrate;

    let mut conn = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .connect()
        .await
        .unwrap();
    conn.ensure_migrations_table().await.unwrap();
    for migration in MIGRATOR.migrations.iter().filter(|m| m.version < before) {
        conn.apply(migration).await.unwrap();
    }
    conn
}

/// Best-effort, read-only peek at the repository path recorded in a state
/// dir's `sessions.db` — the discovery fallback for state dirs that predate
/// the `.repository-root` ownership marker. Never creates or migrates the
/// database; any failure (missing file, foreign schema, lock) is `None`.
/// Reads the most recently updated row so a repository that moved reports its
/// latest location.
#[cfg(feature = "coding")]
pub async fn peek_repository(db_path: &Path) -> Option<String> {
    if !db_path.is_file() {
        return None;
    }
    let options = SqliteConnectOptions::new()
        .filename(db_path)
        .read_only(true)
        .busy_timeout(std::time::Duration::from_millis(500));
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .ok()?;
    let repository: Option<String> =
        sqlx::query_scalar("SELECT repository FROM sessions ORDER BY updated_at DESC LIMIT 1")
            .fetch_optional(&pool)
            .await
            .ok()?;
    pool.close().await;
    repository.filter(|r| !r.trim().is_empty())
}

#[cfg(all(test, feature = "coding"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bounded_compaction_reclaims_only_free_pages_in_new_stores() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("sessions.db");
        let db = Database::connect(&path).await.unwrap();
        sqlx::raw_sql(
            "CREATE TABLE compaction_sample (id INTEGER PRIMARY KEY, value BLOB);
             INSERT INTO compaction_sample VALUES (1, 'keep'), (2, zeroblob(1000000));
             DELETE FROM compaction_sample WHERE id=2;",
        )
        .execute(db.pool())
        .await
        .unwrap();
        let (page_size, free_before) = db.incremental_free_pages().await.unwrap();
        assert!(page_size >= 512);
        assert!(free_before > 32);
        assert!(compact_session_store(&path, 32).await.unwrap());
        let (_, after) = db.incremental_free_pages().await.unwrap();
        assert_eq!(free_before - after, 32);
        let preserved: String =
            sqlx::query_scalar("SELECT value FROM compaction_sample WHERE id=1")
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(preserved, "keep");
    }

    #[tokio::test]
    async fn new_connection_preserves_the_mode_of_an_existing_database() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("older.db");
        let prior = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .filename(&path)
                    .create_if_missing(true),
            )
            .await
            .unwrap();
        sqlx::query("CREATE TABLE old_app_data (body TEXT)")
            .execute(&prior)
            .await
            .unwrap();
        prior.close().await;
        let db = Database::connect(&path).await.unwrap();
        let mode: i64 = sqlx::query_scalar("PRAGMA auto_vacuum")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(mode, 0);
        assert!(!compact_session_store(&path, 32).await.unwrap());
    }

    use crate::{SessionInputRepository, SessionInputState, SessionRecord, SessionRepository};
    use leveler_core::{SessionId, TurnId};

    /// Legacy-shaped rows (pre-0003 columns omitted) must read the migration
    /// defaults — this is what an existing database sees after upgrading.
    #[tokio::test]
    async fn legacy_rows_read_migration_defaults() {
        let db = Database::connect_in_memory().await.unwrap();
        let record = SessionRecord::new("/repo", "goal", "mock/m", leveler_core::now());
        SessionRepository::new(&db).create(&record).await.unwrap();
        let session = SessionId::new(record.id);
        // A pre-0003 sessions row never wrote mode/sandbox/kind/outcome.
        let (mode, sandbox, kind, outcome): (String, i64, String, Option<String>) =
            sqlx::query_as("SELECT mode, sandbox, kind, outcome FROM sessions WHERE id = ?1")
                .bind(session.as_str())
                .fetch_one(db.pool())
                .await
                .unwrap();
        // 0003 default was workspace_write; 0012/0013 remap to assisted profiles.
        assert_eq!(mode, "assisted");
        assert_eq!(sandbox, 0);
        assert_eq!(kind, "direct");
        assert_eq!(outcome, None);
    }

    /// A database that stopped at the original input journal still opens.
    /// Pending rows gain a zero revision and keep their admitting turn.
    #[tokio::test]
    async fn a_pre_management_pending_row_survives_the_steer_columns() {
        let db = Database::connect_in_memory().await.unwrap();
        let record = SessionRecord::new("/r", "g", "m", leveler_core::now());
        SessionRepository::new(&db).create(&record).await.unwrap();
        let session_id = SessionId::new(record.id);
        let now = leveler_core::now();
        sqlx::query("DROP TABLE session_inputs")
            .execute(db.pool())
            .await
            .unwrap();
        sqlx::raw_sql(include_str!("../migrations/0050_session_inputs.sql"))
            .execute(db.pool())
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO session_inputs \
             (id, session_id, turn_id, content, state, reason, created_at) \
             VALUES ('old-pending', ?1, 'turn-old', '历史追加', 'pending', '', ?2), \
                    ('old-consumed', ?1, 'turn-old', '已经交付', 'consumed', '', ?2)",
        )
        .bind(session_id.as_str())
        .bind(now.to_rfc3339())
        .execute(db.pool())
        .await
        .unwrap();
        sqlx::raw_sql(include_str!("../migrations/0058_steer_management.sql"))
            .execute(db.pool())
            .await
            .unwrap();
        sqlx::raw_sql(include_str!(
            "../migrations/0067_session_input_attachments.sql"
        ))
        .execute(db.pool())
        .await
        .unwrap();

        let repo = SessionInputRepository::new(&db);
        let pending = repo
            .load(&session_id, "old-pending")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pending.content, "历史追加");
        assert_eq!(pending.state, SessionInputState::Pending);
        assert_eq!(pending.revision, 0);
        assert!(!pending.priority);
        assert_eq!(
            pending.origin_turn_id.as_ref().map(TurnId::as_str),
            Some("turn-old")
        );
        let consumed = repo
            .load(&session_id, "old-consumed")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(consumed.state, SessionInputState::Consumed);
        assert_eq!(consumed.origin_turn_id, None);
        assert_eq!(consumed.revision, 0);
    }

    /// A mid-turn failure must name the durable operation, and an environment
    /// condition must be distinguishable from a data/contract error. No writer
    /// is retried from this classification.
    #[test]
    fn a_storage_failure_names_its_operation_and_separates_environment_faults() {
        // Platform disk-full codes: ENOSPC on Unix, ERROR_DISK_FULL on Windows.
        // The assertion uses the OS error's own identity and rendered text,
        // never a hardcoded English strerror from another platform.
        #[cfg(windows)]
        const DISK_FULL: i32 = 112;
        #[cfg(not(windows))]
        const DISK_FULL: i32 = 28;
        let platform_io = std::io::Error::from_raw_os_error(DISK_FULL);
        let platform_text = platform_io.to_string();
        let io = StorageError::during("append event", sqlx::Error::Io(platform_io));
        let rendered = io.to_string();
        assert!(
            rendered.starts_with("database error during append event: "),
            "the durable operation must be named: {rendered}"
        );
        assert!(
            rendered.contains(&platform_text),
            "the platform I/O failure text must be preserved ({platform_text:?}): {rendered}"
        );
        match &io {
            StorageError::During { operation, source } => {
                assert_eq!(*operation, "append event");
                match source {
                    sqlx::Error::Io(inner) => {
                        assert_eq!(inner.raw_os_error(), Some(DISK_FULL));
                    }
                    other => panic!("expected the I/O source to be preserved: {other:?}"),
                }
            }
            other => panic!("expected the named during error: {other:?}"),
        }
        assert!(io.is_transient_environment());

        // Another I/O failure kind is also an environment fault, preserving
        // its typed error kind rather than relying on text.
        let timed_out = StorageError::Sqlx(sqlx::Error::Io(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "timed out",
        )));
        assert!(timed_out.is_transient_environment());

        let named = StorageError::Sqlx(sqlx::Error::RowNotFound).with_operation("finish turn");
        assert!(named.to_string().contains("during finish turn"));
        assert!(!named.is_transient_environment());

        assert!(!StorageError::InvalidData("corrupt row".into()).is_transient_environment());
        assert!(
            !StorageError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "short read"
            ))
            .is_transient_environment()
        );
    }

    #[tokio::test]
    async fn optional_workspace_migration_preserves_old_children() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .in_memory(true)
                    .foreign_keys(false),
            )
            .await
            .unwrap();
        let old = sqlx::migrate::Migrator {
            migrations: std::borrow::Cow::Owned(
                MIGRATOR
                    .iter()
                    .filter(|m| m.version < 37)
                    .cloned()
                    .collect(),
            ),
            ..sqlx::migrate::Migrator::DEFAULT
        };
        old.run(&pool).await.unwrap();
        sqlx::query("INSERT INTO sessions(id,repository,goal,status,model,state,created_at,updated_at) VALUES('old','/old','goal','created','m','understand','t','t')").execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO turns(id,session_id,ordinal,created_at) VALUES('child','old',1,'t')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO session_messages(session_id,ordinal,payload,created_at) VALUES('old',1,'{}','t')").execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO events(id,session_id,turn_id,sequence,type,payload,created_at) VALUES('history','old','child',1,'test','{}','t')").execute(&pool).await.unwrap();
        let terminal_payload = r#"{"type":"task_finished","payload":{"outcome":"completed","reason":null,"stop":"completed","warnings":[]}}"#;
        sqlx::query("INSERT INTO events(id,session_id,turn_id,sequence,type,payload,created_at) VALUES('terminal','old',NULL,2,'task_finished',?1,'t')").bind(terminal_payload).execute(&pool).await.unwrap();
        sqlx::query("UPDATE sessions SET outcome='completed',status='completed',state='complete' WHERE id='old'").execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO command_receipts(command_id,session_id,command_fingerprint,issued_at,admitted_at,status,admitted_by_boot) VALUES('dedup','old','fingerprint','issued','admitted','completed','boot')").execute(&pool).await.unwrap();
        MIGRATOR.run(&pool).await.unwrap();
        let terminal: (String, String, Option<String>, i64, String) = sqlx::query_as(
            "SELECT session_id,type,turn_id,sequence,payload FROM events WHERE id='terminal'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            terminal,
            (
                "old".into(),
                "task_finished".into(),
                None,
                2,
                terminal_payload.into()
            )
        );
        let receipt:(String,String,String,String,String,Option<String>)=sqlx::query_as("SELECT session_id,command_fingerprint,issued_at,admitted_at,status,admitted_by_boot FROM command_receipts WHERE command_id='dedup'").fetch_one(&pool).await.unwrap();
        assert_eq!(
            receipt,
            (
                "old".into(),
                "fingerprint".into(),
                "issued".into(),
                "admitted".into(),
                "completed".into(),
                Some("boot".into())
            )
        );
        assert!(sqlx::query("INSERT INTO command_receipts(command_id,session_id,command_fingerprint,issued_at,admitted_at) VALUES('dedup','old','fingerprint','t','t')").execute(&pool).await.is_err(),"dedup identity stays unique after rebuild");
        let lifecycle: (String, String, String) =
            sqlx::query_as("SELECT status,state,outcome FROM sessions WHERE id='old'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(
            lifecycle,
            ("completed".into(), "complete".into(), "completed".into())
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM session_messages WHERE session_id='old'"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            1
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM events WHERE id='history' AND turn_id='child'"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            1
        );
        let old_workspace: Option<String> =
            sqlx::query_scalar("SELECT repository FROM sessions WHERE id='old'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(old_workspace.as_deref(), Some("/old"));
        sqlx::query("INSERT INTO sessions(id,repository,goal,status,model,state,created_at,updated_at) VALUES('none',NULL,'goal','created','m','understand','t','t')").execute(&pool).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM turns WHERE id='child'")
                .fetch_one(&pool)
                .await
                .unwrap(),
            1
        );
        assert!(
            sqlx::query("PRAGMA foreign_key_check")
                .fetch_all(&pool)
                .await
                .unwrap()
                .is_empty()
        );
        sqlx::query("PRAGMA foreign_keys=ON")
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            sqlx::query(
                "INSERT INTO turns(id,session_id,ordinal,created_at) VALUES('bad','missing',1,'t')"
            )
            .execute(&pool)
            .await
            .is_err()
        );
        sqlx::query("INSERT INTO turns(id,session_id,ordinal,kind,payload,created_at) VALUES('fresh','none',1,'user','{\"initiating_message\":{}}','t')").execute(&pool).await.unwrap();
        sqlx::query("DELETE FROM sessions WHERE id='none'")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM turns WHERE id='fresh'")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='idx_turns_session'"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            1
        );
    }

    /// Migration 0069 adds the requirement working directory to an existing
    /// database. Old rows must read as "workspace root" (`NULL`), never be
    /// rewritten, and the new column must be writable afterwards.
    #[tokio::test]
    async fn requirement_cwd_migration_upgrades_an_existing_goal_without_rewriting_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        {
            let mut conn = create_legacy_database(&path, 69).await;
            sqlx::query("INSERT INTO sessions(id,repository,goal,status,model,state,created_at,updated_at) VALUES('s','/r','legacy goal','completed','m','complete','t','t')")
                .execute(&mut conn)
                .await
                .unwrap();
            sqlx::query("INSERT INTO tasks(id,session_id,created_at) VALUES('t','s','t')")
                .execute(&mut conn)
                .await
                .unwrap();
            sqlx::query("INSERT INTO goals(id,task_id,objective,state,opened_at) VALUES('g','t','legacy goal','running','t')")
                .execute(&mut conn)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO goal_requirement_events \
                 (goal_id, seq, turn_id, operation, requirement_id, kind, text, target, \
                  source_quote, created_at) \
                 VALUES('g', 1, 'turn', 'add', 'R1', 'tests', 'the suite passes', \
                        'cargo test', 'run the suite', 't')",
            )
            .execute(&mut conn)
            .await
            .unwrap();
            let columns: Vec<(String,)> =
                sqlx::query_as("SELECT name FROM pragma_table_info('goal_requirement_events')")
                    .fetch_all(&mut conn)
                    .await
                    .unwrap();
            assert!(
                !columns.iter().any(|(name,)| name == "cwd"),
                "the legacy schema predates migration 0069"
            );
        }

        let db = Database::connect(&path).await.unwrap();
        let columns: Vec<(String,)> =
            sqlx::query_as("SELECT name FROM pragma_table_info('goal_requirement_events')")
                .fetch_all(db.pool())
                .await
                .unwrap();
        assert!(
            columns.iter().any(|(name,)| name == "cwd"),
            "migration 0069 must add the column"
        );
        let legacy: (Option<String>, String) = sqlx::query_as(
            "SELECT cwd, target FROM goal_requirement_events WHERE goal_id='g' AND seq=1",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(legacy.0, None, "an old row is the workspace root");
        assert_eq!(legacy.1, "cargo test", "the old row is not rewritten");

        sqlx::query(
            "INSERT INTO goal_requirement_events \
             (goal_id, seq, turn_id, operation, requirement_id, kind, text, target, cwd, \
              source_quote, created_at) \
             VALUES('g', 2, 'turn', 'add', 'R2', 'tests', 'the Rust tests pass', \
                    'cargo test --lib', 'src-tauri', 'run the Rust tests', 't')",
        )
        .execute(db.pool())
        .await
        .unwrap();
        let added: Option<String> = sqlx::query_scalar(
            "SELECT cwd FROM goal_requirement_events WHERE goal_id='g' AND seq=2",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(added.as_deref(), Some("src-tauri"));
    }

    #[tokio::test]
    async fn retirement_removes_memory_state_and_preserves_session_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        {
            let mut conn = create_legacy_database(&path, 47).await;
            sqlx::query("INSERT INTO sessions(id,repository,goal,status,model,state,created_at,updated_at) VALUES('retired','/r','keep goal','completed','m','complete','t','t')").execute(&mut conn).await.unwrap();
            sqlx::query("INSERT INTO turns(id,session_id,ordinal,kind,payload,status,created_at) VALUES('retired-turn','retired',1,'user','{\"initiating_message\":{}}','completed','t')").execute(&mut conn).await.unwrap();
            sqlx::query("INSERT INTO events(id,session_id,turn_id,sequence,type,payload,created_at) VALUES('retired-memory','retired','retired-turn',1,'memory_changed','{\"type\":\"memory_changed\",\"payload\":{\"detail\":\"historical memory body\"}}','t')").execute(&mut conn).await.unwrap();
            sqlx::query("INSERT INTO events(id,session_id,turn_id,sequence,type,payload,created_at) VALUES('kept-event','retired','retired-turn',2,'turn_started','{\"type\":\"turn_started\",\"payload\":{\"keep\":true}}','t')").execute(&mut conn).await.unwrap();
            sqlx::query(
                "INSERT INTO tasks(id,session_id,created_at) VALUES('kept-task','retired','t')",
            )
            .execute(&mut conn)
            .await
            .unwrap();
            sqlx::query("INSERT INTO goals(id,task_id,objective,state,opened_at) VALUES('kept-goal','kept-task','keep goal','running','t')").execute(&mut conn).await.unwrap();
            sqlx::query("INSERT INTO goal_capabilities(goal_id,capability_id) VALUES('kept-goal','memory'),('kept-goal','browser')").execute(&mut conn).await.unwrap();
            let queued: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM memory_inbox")
                .fetch_one(&mut conn)
                .await
                .unwrap();
            assert_eq!(queued, 1);
        }
        let db = Database::connect(&path).await.unwrap();
        let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE name IN ('memory_inbox','experience_inbox','admit_fresh_turn_to_memory_inbox','admit_fresh_turn_to_experience_inbox','admit_continuation_to_experience_inbox')").fetch_one(db.pool()).await.unwrap();
        assert_eq!(remaining, 0);
        let event: (String, i64, String) =
            sqlx::query_as("SELECT id,sequence,payload FROM events WHERE id='retired-memory'")
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(event.0, "retired-memory");
        assert_eq!(event.1, 1);
        // The retired row is KEPT verbatim: the type decodes as a tombstone and
        // the body is a historical audit fact the session already owns.
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&event.2).unwrap(),
            serde_json::json!({"type":"memory_changed","payload":{"detail":"historical memory body"}})
        );
        let kept: String =
            sqlx::query_scalar("SELECT payload FROM events WHERE id='kept-event' AND sequence=2")
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(
            kept,
            "{\"type\":\"turn_started\",\"payload\":{\"keep\":true}}"
        );
        let capabilities: Vec<String> = sqlx::query_scalar(
            "SELECT capability_id FROM goal_capabilities WHERE goal_id='kept-goal'",
        )
        .fetch_all(db.pool())
        .await
        .unwrap();
        assert_eq!(capabilities, vec!["browser"]);
        let columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('sessions')")
                .fetch_all(db.pool())
                .await
                .unwrap();
        assert!(!columns.iter().any(|name| name.contains("memory")));
        let goal: String = sqlx::query_scalar("SELECT goal FROM sessions WHERE id='retired'")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(goal, "keep goal");
        let turns: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM turns WHERE session_id='retired'")
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(turns, 1);
        sqlx::query("INSERT INTO turns(id,session_id,ordinal,kind,payload,status,created_at) VALUES('new-turn','retired',2,'user','{\"initiating_message\":{}}','completed','t')").execute(db.pool()).await.unwrap();
        assert!(
            sqlx::query("PRAGMA foreign_key_check")
                .fetch_all(db.pool())
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn released_retirement_migration_reopens_without_rewriting_history_or_checksum() {
        use sqlx::migrate::Migrate;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let legacy = released_retirement_migration();
        assert_eq!(
            legacy
                .checksum
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>(),
            "15afca964fa925b065b23cadc0bdaf2fd5f61d62bd7885b89b62ff7de0e0f681c9c321a260193e3d89d25599872ad57b",
            "the compatibility definition must remain byte-identical to the released SQL"
        );
        let before;
        {
            let mut conn = create_legacy_database(&path, 47).await;
            sqlx::query("INSERT INTO sessions(id,repository,goal,status,model,state,created_at,updated_at) VALUES('kept','/r','keep plan','blocked','m','execute','t','t')")
                .execute(&mut conn).await.unwrap();
            sqlx::query("INSERT INTO session_messages(session_id,ordinal,payload,created_at) VALUES('kept',0,'{\"role\":\"user\",\"content\":[]}','t')")
                .execute(&mut conn).await.unwrap();
            conn.apply(&legacy).await.unwrap();
            // This body is newer than the retired migration and must not be
            // erased by replaying its obsolete UPDATE while opening the DB.
            sqlx::query("INSERT INTO events(id,session_id,sequence,type,payload,created_at) VALUES('kept-event','kept',1,'memory_changed','{\"type\":\"memory_changed\",\"payload\":{\"history\":true}}','t')")
                .execute(&mut conn).await.unwrap();
            before = sqlx::query_as::<_, (Vec<u8>, String, bool, i64)>("SELECT checksum,installed_on,success,execution_time FROM _sqlx_migrations WHERE version=47")
                .fetch_one(&mut conn).await.unwrap();
            assert_eq!(before.0, legacy.checksum.as_ref());
        }

        let db = Database::connect(&path).await.unwrap();
        let after = sqlx::query_as::<_, (Vec<u8>, String, bool, i64)>("SELECT checksum,installed_on,success,execution_time FROM _sqlx_migrations WHERE version=47")
            .fetch_one(db.pool()).await.unwrap();
        assert_eq!(
            after, before,
            "compatibility must not rewrite migration history"
        );
        let body: String = sqlx::query_scalar("SELECT payload FROM events WHERE id='kept-event'")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(
            body,
            r#"{"type":"memory_changed","payload":{"history":true}}"#
        );
        let goal: String = sqlx::query_scalar("SELECT goal FROM sessions WHERE id='kept'")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(goal, "keep plan");
        let messages: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM session_messages WHERE session_id='kept'")
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(messages, 1);
        db.pool().close().await;
        // Every later startup must accept the same immutable legacy record.
        Database::connect(&path).await.unwrap().pool().close().await;
    }

    #[tokio::test]
    async fn retirement_compatibility_still_rejects_unknown_migration_checksums() {
        use sqlx::migrate::Migrate;

        for version in [46_i64, 47] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("sessions.db");
            {
                let mut conn = create_legacy_database(&path, 47).await;
                conn.apply(&released_retirement_migration()).await.unwrap();
                sqlx::query("UPDATE _sqlx_migrations SET checksum=zeroblob(48) WHERE version=?")
                    .bind(version)
                    .execute(&mut conn)
                    .await
                    .unwrap();
            }
            let error = Database::connect(&path).await.unwrap_err();
            assert!(
                matches!(error, StorageError::Migrate(sqlx::migrate::MigrateError::VersionMismatch(rejected)) if rejected == version),
                "unknown migration {version} must still fail closed: {error}"
            );
        }
    }

    #[tokio::test]
    async fn migrations_apply_on_in_memory_db() {
        let db = Database::connect_in_memory().await.unwrap();
        // The sessions table should exist and be queryable.
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(count, 0);
    }

    #[tokio::test]
    async fn terminal_epoch_index_preserves_pre_index_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let mut conn = create_legacy_database(&path, 72).await;
        sqlx::query("INSERT INTO sessions (id, repository, goal, status, model, state, created_at, updated_at) VALUES ('legacy','/r','history','completed','provider/model','complete','t','t')")
            .execute(&mut conn).await.unwrap();
        let payloads = [
            "malformed legacy payload",
            r#"{"type":"task_finished"}"#,
            r#"{"_terminal_task_id":"task","_terminal_owner_epoch":12}"#,
        ];
        for (index, payload) in payloads.iter().enumerate() {
            sqlx::query("INSERT INTO events(id,session_id,sequence,type,payload,created_at) VALUES (?1,'legacy',?2,'task_finished',?3,'t')")
                .bind(index.to_string()).bind(index as i64+1).bind(payload).execute(&mut conn).await.unwrap();
        }
        sqlx::Connection::close(conn).await.unwrap();
        let db = Database::connect(&path).await.unwrap();
        let history: Vec<String> =
            sqlx::query_scalar("SELECT payload FROM events ORDER BY sequence")
                .fetch_all(db.pool())
                .await
                .unwrap();
        assert_eq!(history, payloads);
        let sequence: i64 = sqlx::query_scalar(
            "SELECT sequence FROM events INDEXED BY idx_events_terminal_epoch
            WHERE session_id='legacy' AND type='task_finished' AND json_valid(payload)
              AND json_extract(payload,'$._terminal_task_id')='task'
              AND json_extract(payload,'$._terminal_owner_epoch')=12",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(sequence, 3);
    }

    #[tokio::test]
    async fn append_input_migrations_upgrade_old_stores_without_losing_history() {
        use crate::{
            MessageRepository, SessionInputRepository, SessionInputState, SessionRepository,
        };

        // These are genuine SQLx histories, including checksums, rather than
        // tables whose migration version was edited to simulate an old binary.
        for applied in [0, 48, 49, 50, 51] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("sessions.db");
            if applied != 0 {
                let mut conn = create_legacy_database(&path, applied + 1).await;
                sqlx::query("INSERT INTO sessions (id, repository, goal, status, model, state, created_at, updated_at) VALUES ('legacy','/r','keep history','completed','provider/model','complete','t','t')")
                    .execute(&mut conn).await.unwrap();
                sqlx::query("INSERT INTO session_messages (session_id, ordinal, payload, created_at) VALUES ('legacy',0,'{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"keep this message\"}]}','t')")
                    .execute(&mut conn).await.unwrap();
                if applied >= 49 {
                    sqlx::query("INSERT INTO foreign_session_origins (session_id,tool,native_id,source_path,imported_at) VALUES ('legacy','test','native','/source','t')")
                        .execute(&mut conn).await.unwrap();
                }
                if applied >= 50 {
                    for (id, state, ordinal) in [
                        ("waiting", "pending", None),
                        ("delivered", "consumed", Some(0_i64)),
                        ("cancelled", "cancelled", None),
                    ] {
                        sqlx::query("INSERT INTO session_inputs (id,session_id,content,state,ordinal,created_at) VALUES (?1,'legacy',?1,?2,?3,'t')")
                            .bind(id).bind(state).bind(ordinal).execute(&mut conn).await.unwrap();
                    }
                }
                if applied == 51 {
                    sqlx::query("UPDATE session_messages SET input_id='delivered' WHERE session_id='legacy'")
                        .execute(&mut conn).await.unwrap();
                }
                sqlx::Connection::close(conn).await.unwrap();
            }

            let db = Database::connect(&path).await.unwrap();
            let version: i64 = sqlx::query_scalar("SELECT MAX(version) FROM _sqlx_migrations")
                .fetch_one(db.pool())
                .await
                .unwrap();
            // The store must reach whatever this build's newest migration is;
            // hardcoding the number turns every added migration into a false
            // failure of the preservation property this test is about.
            let latest = super::MIGRATOR
                .migrations
                .iter()
                .map(|migration| migration.version)
                .max()
                .unwrap();
            assert_eq!(version, latest, "starting with migration {applied}");
            let session = leveler_core::SessionId::new("legacy");
            if applied != 0 {
                let stored = SessionRepository::new(&db)
                    .get(&session)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(stored.goal, "keep history");
                let messages = MessageRepository::new(&db)
                    .load_with_input_ids(&session)
                    .await
                    .unwrap();
                assert_eq!(messages.len(), 1);
                assert!(messages[0].0.contains("keep this message"));
                assert_eq!(
                    messages[0].1.as_deref(),
                    (applied == 51).then_some("delivered")
                );
            }
            if applied >= 49 {
                let native: String = sqlx::query_scalar(
                    "SELECT native_id FROM foreign_session_origins WHERE session_id='legacy'",
                )
                .fetch_one(db.pool())
                .await
                .unwrap();
                assert_eq!(native, "native");
            }
            let inputs = SessionInputRepository::new(&db);
            if applied >= 50 {
                let rows = inputs.all(&session).await.unwrap();
                assert_eq!(rows.len(), 3);
                assert_eq!(inputs.pending(&session).await.unwrap()[0].id, "waiting");
                assert_eq!(
                    inputs
                        .load(&session, "cancelled")
                        .await
                        .unwrap()
                        .unwrap()
                        .state,
                    SessionInputState::Cancelled
                );
                assert_eq!(
                    inputs
                        .load(&session, "delivered")
                        .await
                        .unwrap()
                        .unwrap()
                        .ordinal,
                    Some(0)
                );
            } else {
                let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM session_inputs")
                    .fetch_one(db.pool())
                    .await
                    .unwrap();
                assert_eq!(count, 0);
            }
            let journal = inputs.all(&session).await.unwrap();
            let messages = MessageRepository::new(&db)
                .load_with_input_ids(&session)
                .await
                .unwrap();
            let history: Vec<(i64, Vec<u8>, bool, String, i64)> = sqlx::query_as("SELECT version,checksum,success,installed_on,execution_time FROM _sqlx_migrations ORDER BY version")
                .fetch_all(db.pool()).await.unwrap();
            db.pool().close().await;
            let reopened = Database::connect(&path).await.unwrap();
            let after: Vec<(i64, Vec<u8>, bool, String, i64)> = sqlx::query_as("SELECT version,checksum,success,installed_on,execution_time FROM _sqlx_migrations ORDER BY version")
                .fetch_all(reopened.pool()).await.unwrap();
            assert_eq!(
                after, history,
                "reopening must not rewrite migration history"
            );
            assert_eq!(
                SessionInputRepository::new(&reopened)
                    .all(&session)
                    .await
                    .unwrap(),
                journal,
                "reopening must preserve every journal state and identity"
            );
            assert_eq!(
                MessageRepository::new(&reopened)
                    .load_with_input_ids(&session)
                    .await
                    .unwrap(),
                messages
            );
            assert!(
                sqlx::query("PRAGMA foreign_key_check")
                    .fetch_all(reopened.pool())
                    .await
                    .unwrap()
                    .is_empty()
            );
            reopened.pool().close().await;
        }
    }

    #[tokio::test]
    async fn append_input_migrations_reject_a_binary_missing_an_applied_version() {
        let db = Database::connect_in_memory().await.unwrap();
        let incomplete = sqlx::migrate::Migrator {
            migrations: std::borrow::Cow::Owned(
                MIGRATOR
                    .iter()
                    .filter(|m| m.version != 49)
                    .cloned()
                    .collect(),
            ),
            ..sqlx::migrate::Migrator::DEFAULT
        };
        let error = incomplete.run(db.pool()).await.unwrap_err();
        assert!(
            matches!(error, sqlx::migrate::MigrateError::VersionMissing(49)),
            "{error}"
        );
        // Failure must leave the real store usable by the matching binary.
        run_migrations(db.pool()).await.unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations WHERE version BETWEEN 49 AND 51 AND success=TRUE")
            .fetch_one(db.pool()).await.unwrap();
        assert_eq!(count, 3);
    }

    #[tokio::test]
    async fn reconnecting_a_file_db_keeps_data_and_remigrates_idempotently() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-db-remigrate-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sessions.db");

        {
            let db = Database::connect(&path).await.unwrap();
            sqlx::query(
                "INSERT INTO sessions (id, repository, goal, status, model, state, \
                 created_at, updated_at) VALUES ('s1','/r','g','created','m','understand','t','t')",
            )
            .execute(db.pool())
            .await
            .unwrap();
        }

        // Reopen: migrations re-run (no-ops), data and new-column defaults intact.
        let db = Database::connect(&path).await.unwrap();
        let (goal, kind): (String, String) =
            sqlx::query_as("SELECT goal, kind FROM sessions WHERE id = 's1'")
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(goal, "g");
        assert_eq!(kind, "direct");

        drop(db);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn migration_0016_backfills_tasks_for_legacy_sessions() {
        use sqlx::ConnectOptions;
        use sqlx::migrate::Migrate;

        let dir = std::env::temp_dir().join(format!(
            "leveler-db-task-backfill-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sessions.db");

        // Build a genuine legacy database: apply every migration BEFORE the
        // tasks table (recorded in _sqlx_migrations exactly as an old binary
        // would have), then write session rows.
        {
            let mut conn = SqliteConnectOptions::new()
                .filename(&path)
                .create_if_missing(true)
                .connect()
                .await
                .unwrap();
            conn.ensure_migrations_table().await.unwrap();
            for migration in MIGRATOR.migrations.iter().filter(|m| m.version < 16) {
                conn.apply(migration).await.unwrap();
            }
            sqlx::query(
                "INSERT INTO sessions (id, repository, goal, status, model, state, \
                 created_at, updated_at) VALUES \
                 ('legacy-a','/r','g','completed','m','complete','t1','t1'), \
                 ('legacy-b','/r','g','created','m','understand','t2','t2')",
            )
            .execute(&mut conn)
            .await
            .unwrap();
        }

        // Reopening runs the remaining migrations; 0016 must backfill one
        // task per legacy session, deterministically (task id = session id).
        let db = Database::connect(&path).await.unwrap();
        let rows: Vec<(String, String, String)> =
            sqlx::query_as("SELECT id, session_id, created_at FROM tasks ORDER BY id")
                .fetch_all(db.pool())
                .await
                .unwrap();
        assert_eq!(
            rows,
            vec![
                ("legacy-a".into(), "legacy-a".into(), "t1".into()),
                ("legacy-b".into(), "legacy-b".into(), "t2".into()),
            ]
        );
        // Legacy sessions survive untouched (resume/list depend on them).
        let sessions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions")
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(sessions, 2);

        drop(db);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn migration_0017_leaves_legacy_tasks_unowned() {
        use sqlx::ConnectOptions;
        use sqlx::migrate::Migrate;

        let dir = std::env::temp_dir().join(format!(
            "leveler-db-ownership-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sessions.db");

        // A genuine pre-0017 database: sessions + backfilled tasks exist.
        {
            let mut conn = SqliteConnectOptions::new()
                .filename(&path)
                .create_if_missing(true)
                .connect()
                .await
                .unwrap();
            conn.ensure_migrations_table().await.unwrap();
            for migration in MIGRATOR.migrations.iter().filter(|m| m.version < 17) {
                conn.apply(migration).await.unwrap();
            }
            sqlx::query(
                "INSERT INTO sessions (id, repository, goal, status, model, state, \
                 created_at, updated_at) VALUES ('legacy','/r','g','completed','m','complete','t','t')",
            )
            .execute(&mut conn)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO tasks (id, session_id, created_at) VALUES ('legacy','legacy','t')",
            )
            .execute(&mut conn)
            .await
            .unwrap();
        }

        // Reopening applies 0017: historical tasks stay UNOWNED — the
        // migration must not invent a runtime authority it cannot know.
        let db = Database::connect(&path).await.unwrap();
        let (runtime, epoch): (Option<String>, i64) =
            sqlx::query_as("SELECT owner_runtime_id, owner_epoch FROM tasks WHERE id = 'legacy'")
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(runtime, None);
        assert_eq!(epoch, 0);

        drop(db);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Rows written before boots were recorded keep a NULL boot: no boot can
    /// be proven dead for them, and the migration must not invent one.
    #[tokio::test]
    async fn migration_0025_leaves_existing_rows_without_a_boot() {
        use sqlx::ConnectOptions;
        use sqlx::migrate::Migrate;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        {
            let mut conn = SqliteConnectOptions::new()
                .filename(&path)
                .create_if_missing(true)
                .connect()
                .await
                .unwrap();
            conn.ensure_migrations_table().await.unwrap();
            for migration in MIGRATOR.migrations.iter().filter(|m| m.version < 25) {
                conn.apply(migration).await.unwrap();
            }
            for statement in [
                "INSERT INTO sessions (id, repository, goal, status, model, state, \
                 created_at, updated_at) VALUES ('s','/r','g','running','m','understand','t','t')",
                "INSERT INTO tasks (id, session_id, created_at, owner_runtime_id, owner_epoch) \
                 VALUES ('s','s','t','rt',3)",
                "INSERT INTO turns (id, session_id, ordinal, kind, status, created_at) \
                 VALUES ('done','s',1,'user','completed','t')",
                "INSERT INTO turns (id, session_id, ordinal, kind, status, created_at) \
                 VALUES ('live','s',2,'user','running','t')",
            ] {
                sqlx::query(statement).execute(&mut conn).await.unwrap();
            }
        }

        let db = Database::connect(&path).await.unwrap();
        let task: (Option<String>, Option<String>, i64) = sqlx::query_as(
            "SELECT owner_runtime_id, owner_boot_id, owner_epoch FROM tasks WHERE id = 's'",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(task, (Some("rt".to_string()), None, 3));
        let turns: Vec<(String, String, Option<String>)> =
            sqlx::query_as("SELECT id, status, owner_boot_id FROM turns ORDER BY ordinal")
                .fetch_all(db.pool())
                .await
                .unwrap();
        assert_eq!(
            turns,
            vec![
                ("done".to_string(), "completed".to_string(), None),
                ("live".to_string(), "running".to_string(), None),
            ]
        );
    }

    /// Historical sessions predate the explicit/inherited distinction. The
    /// migration keeps them on the model they were running with, so opening an
    /// upgraded database cannot silently move a user's existing work.
    #[tokio::test]
    async fn migration_0045_pins_historical_sessions_to_their_stored_model() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        {
            let mut conn = create_legacy_database(&path, 45).await;
            sqlx::query(
                "INSERT INTO sessions (id, repository, goal, status, model, state, \
                 created_at, updated_at) VALUES \
                 ('legacy','/r','g','completed','provider/model','complete','t','t')",
            )
            .execute(&mut conn)
            .await
            .unwrap();
        }

        let db = Database::connect(&path).await.unwrap();
        let (model, pinned): (String, bool) =
            sqlx::query_as("SELECT model, model_pinned FROM sessions WHERE id = 'legacy'")
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(model, "provider/model");
        assert!(
            pinned,
            "a pre-existing session must stay on the model it was running with"
        );
    }

    #[tokio::test]
    async fn migration_0036_maps_legacy_profiles() {
        use sqlx::ConnectOptions;
        use sqlx::migrate::Migrate;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        {
            let mut conn = SqliteConnectOptions::new()
                .filename(&path)
                .create_if_missing(true)
                .connect()
                .await
                .unwrap();
            conn.ensure_migrations_table().await.unwrap();
            for migration in MIGRATOR.migrations.iter().filter(|m| m.version < 36) {
                conn.apply(migration).await.unwrap();
            }
            for (profile, memory_enabled) in [("economy", 1), ("core", 0), ("balanced", 1)] {
                sqlx::query(
                    "INSERT INTO sessions (id, repository, goal, status, model, state, \
                     created_at, updated_at, work_profile, memory_enabled) \
                     VALUES (?1, '/r', 'g', 'created', 'm', 'understand', 't', 't', ?1, ?2)",
                )
                .bind(profile)
                .bind(memory_enabled)
                .execute(&mut conn)
                .await
                .unwrap();
            }
        }
        let db = Database::connect(&path).await.unwrap();
        let profiles: Vec<(String, String)> =
            sqlx::query_as("SELECT id, work_profile FROM sessions ORDER BY id")
                .fetch_all(db.pool())
                .await
                .unwrap();
        assert_eq!(
            profiles,
            vec![
                ("balanced".into(), "single".into()),
                ("core".into(), "single".into()),
                ("economy".into(), "single".into()),
            ]
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM goal_capabilities")
                .fetch_one(db.pool())
                .await
                .unwrap(),
            0
        );
    }

    /// 0048 makes `sessions.model` nullable. An upgraded database must keep
    /// every session and child row, keep the retired memory triggers retired,
    /// and let model-free and model-backed sessions coexist in one table.
    #[tokio::test]
    async fn migration_0048_keeps_legacy_sessions_and_admits_no_model_free_turn() {
        use crate::{SessionRecord, SessionRepository, TurnRepository};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        {
            let mut conn = create_legacy_database(&path, 48).await;
            sqlx::query(
                "INSERT INTO sessions (id, repository, goal, status, model, state, \
                 created_at, updated_at) VALUES ('legacy','/r','g','completed', \
                 'provider/model','complete','t','t')",
            )
            .execute(&mut conn)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO turns (id, session_id, ordinal, kind, payload, status, \
                 created_at) VALUES ('legacy-turn','legacy',1,'user', \
                 '{\"initiating_message\":{\"text\":\"hi\"}}','completed','t')",
            )
            .execute(&mut conn)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO tasks (id, session_id, created_at) VALUES \
                 ('legacy-task','legacy','t')",
            )
            .execute(&mut conn)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO session_messages (session_id, ordinal, payload, created_at) \
                 VALUES ('legacy', 1, '{}', 't')",
            )
            .execute(&mut conn)
            .await
            .unwrap();
        }

        let db = Database::connect(&path).await.unwrap();
        let (model, collaboration, kind): (Option<String>, String, String) =
            sqlx::query_as("SELECT model, collaboration, kind FROM sessions WHERE id = 'legacy'")
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(model.as_deref(), Some("provider/model"));
        assert_eq!(collaboration, "goal");
        assert_eq!(kind, "direct");
        for table in ["turns", "tasks", "session_messages"] {
            let count: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
                .fetch_one(db.pool())
                .await
                .unwrap();
            assert_eq!(count, 1, "migration 0048 dropped a row from {table}");
        }

        let not_null: i64 = sqlx::query_scalar(
            "SELECT \"notnull\" FROM pragma_table_info('sessions') WHERE name = 'model'",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(not_null, 0, "sessions.model is still NOT NULL");

        // Retired memory triggers must stay dropped across the table rebuild.
        for trigger in [
            "admit_fresh_turn_to_memory_inbox",
            "admit_fresh_turn_to_experience_inbox",
            "admit_continuation_to_experience_inbox",
        ] {
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name = ?1",
            )
            .bind(trigger)
            .fetch_one(db.pool())
            .await
            .unwrap();
            assert_eq!(count, 0, "migration 0048 resurrected trigger {trigger}");
        }

        let record = SessionRecord::new_with_optional_model(
            Some("/r".into()),
            "deterministic",
            None,
            leveler_core::now(),
        );
        let id = leveler_core::SessionId::new(record.id.clone());
        SessionRepository::new(&db).create(&record).await.unwrap();
        let turn = TurnRepository::new(&db)
            .start(
                &id,
                "user",
                Some(r#"{"initiating_message":{"text":"hi"}}"#),
                leveler_core::now(),
            )
            .await;
        assert!(
            turn.is_ok(),
            "a model-free session must accept a turn: {:?}",
            turn.err()
        );

        // A model-backed session still coexists in the same table.
        let backed = SessionRecord::new("/r", "chat", "provider/model", leveler_core::now());
        let backed_id = leveler_core::SessionId::new(backed.id.clone());
        SessionRepository::new(&db).create(&backed).await.unwrap();
        let stored: Option<String> = sqlx::query_scalar("SELECT model FROM sessions WHERE id = ?1")
            .bind(backed_id.as_str())
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(stored.as_deref(), Some("provider/model"));
    }

    #[tokio::test]
    async fn peek_repository_reads_latest_row_without_migrating() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-db-peek-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sessions.db");
        {
            let db = Database::connect(&path).await.unwrap();
            sqlx::query(
                "INSERT INTO sessions (id, repository, goal, status, model, state, \
                 created_at, updated_at) VALUES \
                 ('s1','/old/location','g','created','m','understand','t1','t1'), \
                 ('s2','/new/location','g','created','m','understand','t2','t2')",
            )
            .execute(db.pool())
            .await
            .unwrap();
        }

        // Most recently updated row wins (a moved repository reports its
        // latest location).
        assert_eq!(
            peek_repository(&path).await.as_deref(),
            Some("/new/location")
        );
        // Missing file and non-database files are None, not errors.
        assert_eq!(peek_repository(&dir.join("absent.db")).await, None);
        let junk = dir.join("junk.db");
        std::fs::write(&junk, b"not a database").unwrap();
        assert_eq!(peek_repository(&junk).await, None);

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Session history carries tool arguments and results, which can include
    /// credentials the user or a command printed. The file must be readable
    /// only by its owner, including the WAL sidecar a write creates.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_session_database_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let db = Database::connect(&path).await.unwrap();
        sqlx::query(
            "INSERT INTO sessions (id, repository, goal, status, model, state, \
             created_at, updated_at) VALUES ('s','/r','g','created','m','understand','t','t')",
        )
        .execute(db.pool())
        .await
        .unwrap();
        for candidate in [
            path.clone(),
            path.with_extension("db-wal"),
            path.with_extension("db-shm"),
        ] {
            if !candidate.exists() {
                continue;
            }
            let mode = std::fs::metadata(&candidate).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{} must be owner-only", candidate.display());
        }
    }
}
