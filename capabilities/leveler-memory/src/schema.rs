//! SQL schema for the lexical memory index.
//!
//! Three tables: `meta` (key/value state), `chunks` (indexed text with blake3
//! content hashes), and the contentless FTS5 table `chunks_fts`. The index is
//! lexical-only by design; memory content is never sent to an embedding
//! service.

/// Bump when a breaking schema change requires dropping and recreating tables.
pub const SCHEMA_VERSION: u32 = 1;

/// Generate the SQL schema for the memory index.
pub fn schema_sql() -> String {
    r#"
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS chunks (
    rowid INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT UNIQUE NOT NULL,
    path TEXT NOT NULL,
    start_line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    text TEXT NOT NULL,
    hash TEXT NOT NULL,
    source TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    access_count INTEGER DEFAULT 0,
    last_accessed INTEGER
);

CREATE INDEX IF NOT EXISTS idx_chunks_path ON chunks(path);
CREATE INDEX IF NOT EXISTS idx_chunks_hash ON chunks(hash);

CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts USING fts5(text, content='');

INSERT OR IGNORE INTO meta(key, value) VALUES ('reindex_claim', '');
"#
    .to_string()
}

/// SQL to insert or replace a metadata record.
pub const UPSERT_META_SQL: &str = "INSERT OR REPLACE INTO meta(key, value) VALUES (?1, ?2)";

pub const GET_META_SQL: &str = "SELECT value FROM meta WHERE key = ?1";

pub const SCHEMA_VERSION_KEY: &str = "schema_version";

/// Validate the persisted index schema version after the base tables exist.
///
/// Indexes created before version tracking existed are adopted at the current
/// version (the table layout is unchanged). A newer or malformed version is
/// rejected with an explicit rebuild instruction instead of letting queries
/// silently miss rows written by a newer layout.
pub fn check_or_initialize_schema_version(conn: &rusqlite::Connection) -> rusqlite::Result<u32> {
    use rusqlite::OptionalExtension as _;

    let existing: Option<String> = conn
        .query_row(GET_META_SQL, [SCHEMA_VERSION_KEY], |row| row.get(0))
        .optional()?;
    match existing {
        None => {
            conn.execute(
                UPSERT_META_SQL,
                rusqlite::params![SCHEMA_VERSION_KEY, SCHEMA_VERSION.to_string()],
            )?;
            Ok(SCHEMA_VERSION)
        }
        Some(raw) => match raw.parse::<u32>() {
            Ok(version) if version == SCHEMA_VERSION => Ok(version),
            Ok(version) if version > SCHEMA_VERSION => {
                Err(rusqlite::Error::InvalidParameterName(format!(
                    "memory index schema version {version} is newer than supported {SCHEMA_VERSION}; rebuild the index"
                )))
            }
            Ok(version) => Err(rusqlite::Error::InvalidParameterName(format!(
                "memory index schema version {version} requires an explicit migration or rebuild (supported: {SCHEMA_VERSION})"
            ))),
            Err(_) => Err(rusqlite::Error::InvalidParameterName(format!(
                "memory index schema version {raw:?} is invalid; rebuild the index"
            ))),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_has_chunks_and_fts_without_vector_tables() {
        let sql = schema_sql();
        assert!(sql.contains("CREATE TABLE IF NOT EXISTS chunks"));
        assert!(sql.contains("CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts"));
        assert!(!sql.contains("chunks_vec"));
        assert!(!sql.contains("PRAGMA"));
    }

    #[test]
    fn schema_version_absent_is_adopted_and_newer_is_rejected() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(&schema_sql()).unwrap();
        assert_eq!(
            check_or_initialize_schema_version(&conn).unwrap(),
            SCHEMA_VERSION
        );
        assert_eq!(
            check_or_initialize_schema_version(&conn).unwrap(),
            SCHEMA_VERSION
        );

        conn.execute(
            UPSERT_META_SQL,
            rusqlite::params![SCHEMA_VERSION_KEY, (SCHEMA_VERSION + 1).to_string()],
        )
        .unwrap();
        let error = check_or_initialize_schema_version(&conn).unwrap_err();
        assert!(error.to_string().contains("rebuild the index"), "{error}");
    }
}
