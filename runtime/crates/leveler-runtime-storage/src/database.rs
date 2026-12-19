//! The storage connection and migration boundary.

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::{Pool, Sqlite};
use std::path::Path;

/// Storage-layer errors.
#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    /// The query itself failed — connection, constraint, or syntax.
    #[error("database error: {0}")]
    Sqlx(#[from] sqlx::Error),
    /// The same failure, named with the durable operation that was running.
    /// A turn can fail minutes into tool execution; without this context the
    /// surviving evidence says only that "the database failed", not which
    /// write was interrupted.
    #[error("database error during {operation}: {source}")]
    During {
        /// The durable operation that was running (for example `append event`).
        operation: &'static str,
        /// The SQLx failure itself, preserved for classification.
        #[source]
        source: sqlx::Error,
    },
    /// A migration could not be applied at startup.
    #[error("migration error: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    /// A row was read but could not be decoded: an unknown enum string, an
    /// unparseable timestamp, or a payload version newer than this build
    /// understands. Signals corruption or a downgrade, never a transient fault,
    /// so retrying will not help.
    #[error("invalid persisted data: {0}")]
    InvalidData(String),
    /// A durable file could not be secured or opened.
    #[error("storage I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl StorageError {
    /// Name the durable operation a query failed in.
    #[doc(hidden)]
    pub fn during(operation: &'static str, source: sqlx::Error) -> Self {
        Self::During { operation, source }
    }

    /// Attach an operation name to a failure that came from raw SQLx.
    #[doc(hidden)]
    pub fn with_operation(self, operation: &'static str) -> Self {
        match self {
            Self::Sqlx(source) => Self::during(operation, source),
            other => other,
        }
    }

    /// Whether the failure is an environment/resource condition a later attempt
    /// may survive, rather than a durable data or contract error.
    ///
    /// Diagnostic only: no writer is retried automatically. A write whose
    /// outcome is unknown must not be replayed; the recovery gate owns that
    /// decision. Read-only callers may use this to choose a bounded retry.
    pub fn is_transient_environment(&self) -> bool {
        let error = match self {
            Self::Sqlx(error) | Self::During { source: error, .. } => error,
            _ => return false,
        };
        match error {
            sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut => true,
            sqlx::Error::Database(database) => matches!(
                database.code().as_deref(),
                // SQLITE_BUSY, SQLITE_IOERR, SQLITE_FULL, SQLITE_CANTOPEN,
                // SQLITE_PROTOCOL, SQLITE_LOCKED.
                Some("5" | "10" | "13" | "14" | "15" | "6")
            ),
            _ => false,
        }
    }
}

/// A handle to the SQLite database (WAL mode, foreign keys on).
#[derive(Debug, Clone)]
pub struct Database {
    pub(crate) pool: Pool<Sqlite>,
}

impl Database {
    /// Open an independent runtime database with no product tables.
    pub async fn connect_runtime(path: &Path) -> Result<Self, StorageError> {
        static RUNTIME: sqlx::migrate::Migrator = sqlx::migrate!("./runtime_migrations");
        Self::open(path, async |pool| {
            RUNTIME.run(pool).await?;
            Ok(())
        })
        .await
    }

    /// Open an existing deployment with the caller's migration catalog.
    #[doc(hidden)]
    pub async fn open(
        path: &Path,
        migrate: impl AsyncFnOnce(&Pool<Sqlite>) -> Result<(), StorageError>,
    ) -> Result<Self, StorageError> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .busy_timeout(std::time::Duration::from_secs(5))
            .foreign_keys(true);

        // SQLite cannot change FK enforcement inside SQLx's migration transaction.
        // Keep migrations on a private connection so rebuilding the parent table
        // cannot cascade-delete child history. Never expose this pool to callers.
        let migration_pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone().foreign_keys(false))
            .await?;
        let result = async {
            // SQLite needs its pointer map before the first table is created.
            // Existing stores keep their mode and migration checksums.
            let empty: bool = sqlx::query_scalar(
                "SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table')",
            )
            .fetch_one(&migration_pool)
            .await?;
            let mode: i64 = sqlx::query_scalar("PRAGMA auto_vacuum")
                .fetch_one(&migration_pool)
                .await?;
            if empty && mode == 0 {
                sqlx::query("PRAGMA auto_vacuum = INCREMENTAL")
                    .execute(&migration_pool)
                    .await?;
            }
            // Switching an empty file to WAL first prevents SQLite from
            // enabling the pointer map without a full rebuild.
            sqlx::query("PRAGMA journal_mode = WAL")
                .execute(&migration_pool)
                .await?;
            migrate(&migration_pool).await?;
            if !sqlx::query("PRAGMA foreign_key_check")
                .fetch_all(&migration_pool)
                .await?
                .is_empty()
            {
                return Err(StorageError::InvalidData(
                    "migration left broken foreign keys".into(),
                ));
            }
            Ok::<_, StorageError>(())
        }
        .await;
        migration_pool.close().await;
        result?;
        // Session history contains the user's conversation and tool
        // arguments/results. SQLite's default mode follows the umask, so an
        // existing or freshly created database and its sidecars are made
        // owner-only before any pool is exposed to callers.
        leveler_core::private_fs::restrict_sqlite(path)?;
        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(options.journal_mode(SqliteJournalMode::Wal))
            .await?;
        Ok(Self { pool })
    }

    #[cfg(test)]
    pub(crate) async fn connect_in_memory() -> Result<Self, StorageError> {
        let options = SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        static RUNTIME: sqlx::migrate::Migrator = sqlx::migrate!("./runtime_migrations");
        RUNTIME.run(&pool).await?;
        Ok(Self { pool })
    }

    #[cfg(test)]
    pub(crate) async fn test_session(&self) -> leveler_core::SessionId {
        let session = leveler_core::SessionId::generate();
        let now = leveler_core::now().to_rfc3339();
        sqlx::query("INSERT INTO sessions(id,status,state,created_at,updated_at) VALUES(?1,'created','created',?2,?2)")
            .bind(session.as_str()).bind(&now).execute(&self.pool).await.unwrap();
        session
    }

    /// Insert the initial session and task association in one transaction.
    pub async fn create_runtime_session(&self) -> Result<leveler_core::SessionId, StorageError> {
        let session = leveler_core::SessionId::generate();
        let now = leveler_core::now().to_rfc3339();
        let mut tx = self.pool.begin().await?;
        sqlx::query("INSERT INTO sessions(id,status,state,created_at,updated_at) VALUES(?1,'created','created',?2,?2)")
            .bind(session.as_str()).bind(&now).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO tasks(id,session_id,created_at) VALUES(?1,?1,?2)")
            .bind(session.as_str())
            .bind(now)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(session)
    }

    /// Read the mechanical status of one stand-alone session.
    pub async fn runtime_session_status(
        &self,
        session: &leveler_core::SessionId,
    ) -> Result<Option<leveler_lifecycle::SessionStatus>, StorageError> {
        let row: Option<String> = sqlx::query_scalar("SELECT status FROM sessions WHERE id=?1")
            .bind(session.as_str())
            .fetch_optional(self.pool())
            .await?;
        row.map(|value| {
            value
                .parse()
                .map_err(|_| StorageError::InvalidData("unknown runtime session status".into()))
        })
        .transpose()
    }

    /// List the identities and mechanical statuses owned by this database.
    pub async fn list_runtime_sessions(
        &self,
    ) -> Result<Vec<(leveler_core::SessionId, leveler_lifecycle::SessionStatus)>, StorageError>
    {
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT id,status FROM sessions ORDER BY id")
                .fetch_all(self.pool())
                .await?;
        rows.into_iter()
            .map(|(id, status)| {
                let status = status.parse().map_err(|_| {
                    StorageError::InvalidData("unknown runtime session status".into())
                })?;
                Ok((leveler_core::SessionId::new(id), status))
            })
            .collect()
    }

    /// Whether this session has a dispatched operation without authoritative settlement.
    pub async fn has_unresolved_runtime_operations(
        &self,
        session: &leveler_core::SessionId,
    ) -> Result<bool, StorageError> {
        Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM operations WHERE session_id=?1 AND state IN ('dispatching','unresolved'))")
            .bind(session.as_str()).fetch_one(self.pool()).await?)
    }

    /// Whether a confirmed effect lacks a durable transcript result binding.
    pub async fn has_unprojected_effects(
        &self,
        session: &leveler_core::SessionId,
    ) -> Result<bool, StorageError> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM operations WHERE session_id=?1
             AND state='settled' AND outcome IN ('applied','executed') AND transcript_ordinal IS NULL)",
        )
        .bind(session.as_str())
        .fetch_one(self.pool())
        .await?)
    }

    /// Shared SQLite pool for the deployment's domain adapter.
    #[doc(hidden)]
    pub fn pool(&self) -> &Pool<Sqlite> {
        &self.pool
    }
}

impl AsRef<Database> for Database {
    fn as_ref(&self) -> &Database {
        self
    }
}

impl Database {
    /// Adopt an existing pool operated by the deployment's domain adapter.
    #[doc(hidden)]
    pub fn from_pool(pool: Pool<Sqlite>) -> Self {
        Self { pool }
    }
}
impl From<leveler_lifecycle::UnknownVariant> for StorageError {
    fn from(err: leveler_lifecycle::UnknownVariant) -> Self {
        StorageError::InvalidData(err.to_string())
    }
}
