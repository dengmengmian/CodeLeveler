//! Rebuildable MindSpace search and graph projection (`index.sqlite`).
//!
//! Content truth stays in the Vault and state database; this index stores
//! pre-tokenized chunks (CJK unigrams/bigrams + ASCII words), node metadata,
//! typed relations, derived Wikilinks and source references. Any missing or
//! corrupt index is reported as not-ready until explicitly rebuilt.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use crate::memory_engine::chunker::{chunk_hash, chunk_markdown};
use crate::memory_engine::config::MemoryIndexConfig;
use crate::memory_engine::index::{
    build_fts_match_query, fts_delete_text, fts_insert_text, tokenize_query, tokenize_search_text,
};
use crate::memory_engine::path_safety::sync_parent_dir;
use crate::memory_engine::sqlite_journal::JournalMode;
use rusqlite::{Connection, OptionalExtension as _, params};
use serde::{Deserialize, Serialize};

use crate::asset::{Asset, AssetChunk};
use crate::error::{MindSpaceError, MindSpaceResult};
use crate::markdown::Wikilink;
use crate::model::{Node, NodeStatus, Relation, RelationStatus, RelationType, now_utc_rfc3339};

pub const INDEX_SCHEMA_VERSION: u32 = 1;

fn schema_sql() -> &'static str {
    r#"
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS chunks (
    rowid INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT UNIQUE NOT NULL,
    space_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
    path TEXT NOT NULL,
    chunk_index INTEGER NOT NULL,
    text TEXT NOT NULL,
    token_text TEXT NOT NULL,
    hash TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_chunks_node ON chunks(space_id, node_id);
CREATE INDEX IF NOT EXISTS idx_chunks_space ON chunks(space_id);

CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts USING fts5(text, content='');

CREATE TABLE IF NOT EXISTS nodes_index (
    node_id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL,
    path TEXT NOT NULL,
    title TEXT NOT NULL,
    node_type TEXT NOT NULL,
    status TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    aliases_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_nodes_index_space ON nodes_index(space_id);

CREATE TABLE IF NOT EXISTS relations_index (
    relation_id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL,
    from_node_id TEXT NOT NULL,
    to_node_id TEXT NOT NULL,
    target_space_id TEXT,
    relation_type TEXT NOT NULL,
    status TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_relations_index_space ON relations_index(space_id);

CREATE TABLE IF NOT EXISTS wikilinks (
    space_id TEXT NOT NULL,
    from_node_id TEXT NOT NULL,
    from_path TEXT NOT NULL,
    raw TEXT NOT NULL,
    target_text TEXT NOT NULL,
    alias TEXT,
    embed INTEGER NOT NULL,
    resolved_node_id TEXT,
    resolved INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_wikilinks_space ON wikilinks(space_id);
CREATE INDEX IF NOT EXISTS idx_wikilinks_from ON wikilinks(space_id, from_node_id);

CREATE TABLE IF NOT EXISTS sources_index (
    space_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
    source_id TEXT NOT NULL,
    PRIMARY KEY(space_id, node_id, source_id)
);

CREATE TABLE IF NOT EXISTS index_state (
    space_id TEXT PRIMARY KEY,
    status TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS asset_index (
    asset_id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL,
    original_filename TEXT NOT NULL,
    display_name TEXT NOT NULL,
    mime_type TEXT NOT NULL,
    asset_kind TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    parse_status TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_asset_index_space ON asset_index(space_id);

CREATE TABLE IF NOT EXISTS asset_chunks_index (
    rowid INTEGER PRIMARY KEY AUTOINCREMENT,
    chunk_id TEXT UNIQUE NOT NULL,
    space_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    chunk_index INTEGER NOT NULL,
    page_number INTEGER,
    paragraph_index INTEGER,
    source_id TEXT NOT NULL,
    text TEXT NOT NULL,
    token_text TEXT NOT NULL,
    text_hash TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_asset_chunks_index_space ON asset_chunks_index(space_id, asset_id);

CREATE VIRTUAL TABLE IF NOT EXISTS asset_chunks_fts USING fts5(text, content='');
"#
}

fn asset_schema_sql() -> &'static str {
    r#"
CREATE TABLE IF NOT EXISTS asset_index (
    asset_id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL,
    original_filename TEXT NOT NULL,
    display_name TEXT NOT NULL,
    mime_type TEXT NOT NULL,
    asset_kind TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    parse_status TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_asset_index_space ON asset_index(space_id);

CREATE TABLE IF NOT EXISTS asset_chunks_index (
    rowid INTEGER PRIMARY KEY AUTOINCREMENT,
    chunk_id TEXT UNIQUE NOT NULL,
    space_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    chunk_index INTEGER NOT NULL,
    page_number INTEGER,
    paragraph_index INTEGER,
    source_id TEXT NOT NULL,
    text TEXT NOT NULL,
    token_text TEXT NOT NULL,
    text_hash TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_asset_chunks_index_space ON asset_chunks_index(space_id, asset_id);

CREATE VIRTUAL TABLE IF NOT EXISTS asset_chunks_fts USING fts5(text, content='');
"#
}

#[derive(Debug, Clone)]
pub struct IndexNodeInput {
    pub node: Node,
    pub content: Option<String>,
    pub wikilinks: Vec<Wikilink>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub node_id: String,
    pub path: String,
    pub title: String,
    pub chunk_id: String,
    pub snippet: String,
    pub score: f64,
    pub content_hash: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResponse {
    pub space_id: String,
    pub query: String,
    pub results: Vec<SearchHit>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AssetChunkSearchRow {
    pub chunk_id: String,
    pub asset_id: String,
    pub chunk_index: i64,
    pub page_number: Option<u32>,
    pub paragraph_index: Option<u32>,
    pub source_id: String,
    pub text: String,
    pub text_hash: String,
    pub score: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphNode {
    pub node_id: String,
    pub path: String,
    pub title: String,
    pub node_type: String,
    pub status: String,
    pub content_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphEdge {
    pub relation_id: Option<String>,
    pub kind: String,
    pub from_node_id: String,
    pub to_node_id: String,
    pub relation_type: Option<RelationType>,
    pub status: Option<RelationStatus>,
    pub target_space_id: Option<String>,
    pub dangling: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphResponse {
    pub space_id: String,
    pub root_node_id: String,
    pub depth: u32,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnresolvedWikilink {
    pub from_node_id: String,
    pub from_path: String,
    pub target_text: String,
    pub alias: Option<String>,
    pub embed: bool,
}

/// Distinct links for one note, independent of any graph sample.
pub struct NoteLinks {
    pub outgoing: Vec<(String, Option<String>)>,
    pub incoming: Vec<String>,
    pub incoming_total: u64,
    pub outgoing_total: u64,
}

pub struct SearchIndex {
    conn: Connection,
    path: PathBuf,
}

impl SearchIndex {
    /// Open an existing index and verify its schema. Missing or corrupt files
    /// return `IndexNotReady` instead of an empty result.
    pub fn open_existing(path: &Path) -> MindSpaceResult<Self> {
        if !path.is_file() {
            return Err(MindSpaceError::IndexNotReady(format!(
                "index database is missing: {}; run rebuild-index",
                path.display()
            )));
        }
        let journal = JournalMode::for_db_path(path);
        let conn = journal.open(path).map_err(|error| {
            MindSpaceError::IndexNotReady(format!(
                "index database cannot be opened ({error}); run rebuild-index"
            ))
        })?;
        Self::validate_opened(conn, path)
    }

    pub fn open_or_create(path: &Path) -> MindSpaceResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| MindSpaceError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let journal = JournalMode::for_db_path(path);
        let conn = journal.open(path)?;
        Self::create_schema(&conn, path)?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
        })
    }

    fn validate_opened(conn: Connection, path: &Path) -> MindSpaceResult<Self> {
        let version: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| {
                MindSpaceError::IndexNotReady(format!(
                    "index database is unreadable or corrupt ({error}): {}; run rebuild-index",
                    path.display()
                ))
            })?;
        let Some(version) = version else {
            return Err(MindSpaceError::IndexNotReady(format!(
                "index schema marker is missing: {}; run rebuild-index",
                path.display()
            )));
        };
        match version.parse::<u32>() {
            Ok(version) if version == INDEX_SCHEMA_VERSION => {}
            Ok(version) if version > INDEX_SCHEMA_VERSION => {
                return Err(MindSpaceError::Unsupported(format!(
                    "index schema version {version} is newer than supported {INDEX_SCHEMA_VERSION}"
                )));
            }
            _ => {
                return Err(MindSpaceError::IndexNotReady(format!(
                    "index schema version {version:?} requires rebuild-index"
                )));
            }
        }
        // Touch a few required tables so mid-write truncation is detected on
        // open rather than surfacing as misleading empty results.
        conn.prepare("SELECT node_id FROM nodes_index LIMIT 1")
            .and_then(|mut stmt| stmt.query([]).map(|_| ()))
            .map_err(|error| {
                MindSpaceError::IndexNotReady(format!(
                    "index tables are corrupt ({error}): {}; run rebuild-index",
                    path.display()
                ))
            })?;
        conn.execute_batch(asset_schema_sql()).map_err(|error| {
            MindSpaceError::IndexNotReady(format!(
                "index asset tables could not be prepared ({error}): {}; run rebuild-index",
                path.display()
            ))
        })?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
        })
    }

    fn create_schema(conn: &Connection, path: &Path) -> MindSpaceResult<()> {
        conn.execute_batch(schema_sql())?;
        let existing: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        match existing {
            Some(raw) if raw.parse::<u32>().ok() == Some(INDEX_SCHEMA_VERSION) => Ok(()),
            Some(raw) => Err(MindSpaceError::Unsupported(format!(
                "index schema version {raw:?} at {} is incompatible; use a new file or explicit rebuild",
                path.display()
            ))),
            None => {
                conn.execute(
                    "INSERT INTO meta(key, value) VALUES ('schema_version', ?1)",
                    params![INDEX_SCHEMA_VERSION.to_string()],
                )?;
                Ok(())
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn set_space_status(&self, space_id: &str, status: &str) -> MindSpaceResult<()> {
        self.conn.execute(
            "INSERT INTO index_state(space_id, status, updated_at) VALUES (?1, ?2, ?3) \
             ON CONFLICT(space_id) DO UPDATE SET status = excluded.status, updated_at = excluded.updated_at",
            params![space_id, status, now_utc_rfc3339()],
        )?;
        Ok(())
    }

    /// Replace the entire projection for one Space, skipping chunk rewrites for
    /// node content that did not change.
    pub fn sync_space(
        &self,
        space_id: &str,
        nodes: &[IndexNodeInput],
        relations: &[Relation],
    ) -> MindSpaceResult<()> {
        let tx = rusqlite::Transaction::new_unchecked(
            &self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let mut existing: HashMap<String, (String, String, String, String, String, String)> =
            HashMap::new();
        {
            let mut stmt = tx.prepare(
                "SELECT node_id, path, title, node_type, status, content_hash, aliases_json \
                 FROM nodes_index WHERE space_id = ?1",
            )?;
            let rows = stmt.query_map(params![space_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    (
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                    ),
                ))
            })?;
            for row in rows {
                let (node_id, state) = row?;
                existing.insert(node_id, state);
            }
        }

        // Update per node instead of wiping derived edges. A reconcile page
        // supplies content only for the files it scanned; nodes deferred to a
        // later page keep their indexed chunks, links and sources untouched.
        let mut seen: HashSet<String> = HashSet::new();
        for input in nodes {
            if input.node.space_id != space_id {
                return Err(MindSpaceError::InvalidModel(format!(
                    "index input node {} belongs to another space",
                    input.node.node_id
                )));
            }
            if input.node.status == NodeStatus::Deleted {
                delete_node_chunks(&tx, space_id, &input.node.node_id)?;
                delete_node_edges(&tx, space_id, &input.node.node_id)?;
                continue;
            }
            let aliases_json = serde_json::to_string(&input.node.aliases)?;
            let needs_reindex = existing.get(&input.node.node_id).is_none_or(|old| {
                old.0 != input.node.path
                    || old.1 != input.node.title
                    || old.2 != input.node.node_type
                    || old.3 != input.node.status.as_str()
                    || old.4 != input.node.content_hash
                    || old.5 != aliases_json
            });
            if input.content.is_none() {
                if needs_reindex {
                    delete_node_chunks(&tx, space_id, &input.node.node_id)?;
                    delete_node_edges(&tx, space_id, &input.node.node_id)?;
                } else {
                    seen.insert(input.node.node_id.clone());
                }
                continue;
            }
            seen.insert(input.node.node_id.clone());
            if !needs_reindex {
                // Same path/title/type/status/hash/aliases: indexed chunks,
                // links and sources are already current.
                continue;
            }
            delete_node_chunks(&tx, space_id, &input.node.node_id)?;
            delete_node_edges(&tx, space_id, &input.node.node_id)?;
            insert_node_index(&tx, &input.node, &aliases_json)?;
            index_node_chunks(&tx, &input.node, input.content.as_deref().unwrap_or(""))?;
            for link in &input.wikilinks {
                tx.execute(
                    "INSERT INTO wikilinks(space_id, from_node_id, from_path, raw, target_text, alias, embed, resolved_node_id, resolved) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, 0)",
                    params![
                        space_id,
                        input.node.node_id,
                        input.node.path,
                        link.raw,
                        link.target,
                        link.alias,
                        i64::from(link.embed)
                    ],
                )?;
            }
            for source_id in &input.node.source_ids {
                tx.execute(
                    "INSERT OR IGNORE INTO sources_index(space_id, node_id, source_id) VALUES (?1, ?2, ?3)",
                    params![space_id, input.node.node_id, source_id],
                )?;
            }
        }
        for node_id in existing.keys() {
            if !seen.contains(node_id) {
                delete_node_chunks(&tx, space_id, node_id)?;
                delete_node_edges(&tx, space_id, node_id)?;
            }
        }

        tx.execute(
            "DELETE FROM relations_index WHERE space_id = ?1",
            params![space_id],
        )?;
        for relation in relations {
            if relation.space_id != space_id {
                continue;
            }
            tx.execute(
                "INSERT OR REPLACE INTO relations_index(relation_id, space_id, from_node_id, \
                 to_node_id, target_space_id, relation_type, status) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    relation.relation_id,
                    relation.space_id,
                    relation.from_node_id,
                    relation.to_node_id,
                    relation.target_space_id,
                    relation.relation_type.as_str(),
                    relation.status.as_str()
                ],
            )?;
        }
        recompute_wikilink_resolutions(&tx, space_id)?;
        tx.execute(
            "INSERT INTO index_state(space_id, status, updated_at) VALUES (?1, 'ready', ?2) \
             ON CONFLICT(space_id) DO UPDATE SET status = 'ready', updated_at = excluded.updated_at",
            params![space_id, now_utc_rfc3339()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Remove one node from the projection (forget, delete or commit rollover).
    pub fn remove_node(&self, space_id: &str, node_id: &str) -> MindSpaceResult<()> {
        let tx = rusqlite::Transaction::new_unchecked(
            &self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        delete_node_chunks(&tx, space_id, node_id)?;
        tx.execute(
            "DELETE FROM wikilinks WHERE space_id = ?1 AND from_node_id = ?2",
            params![space_id, node_id],
        )?;
        tx.execute(
            "DELETE FROM sources_index WHERE space_id = ?1 AND node_id = ?2",
            params![space_id, node_id],
        )?;
        let relation_ids: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT relation_id FROM relations_index WHERE space_id = ?1 AND from_node_id = ?2",
            )?;
            stmt.query_map(params![space_id, node_id], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        for relation_id in relation_ids {
            tx.execute(
                "DELETE FROM relations_index WHERE relation_id = ?1",
                params![relation_id],
            )?;
        }
        recompute_wikilink_resolutions(&tx, space_id)?;
        tx.commit()?;
        Ok(())
    }

    pub fn search(
        &self,
        space_id: &str,
        query: &str,
        limit: usize,
        offset: usize,
        include_archived: bool,
        statuses: Option<&[NodeStatus]>,
    ) -> MindSpaceResult<SearchResponse> {
        self.search_filtered(
            space_id,
            query,
            (limit, offset),
            include_archived,
            statuses,
            |_| Ok(()),
        )
    }

    /// Validate distinct candidates in bounded batches before counting offsets.
    /// A truncated page must have at least one more visible, current note.
    pub(crate) fn search_filtered(
        &self,
        space_id: &str,
        query: &str,
        (limit, offset): (usize, usize),
        include_archived: bool,
        statuses: Option<&[NodeStatus]>,
        mut filter: impl FnMut(&mut Vec<SearchHit>) -> MindSpaceResult<()>,
    ) -> MindSpaceResult<SearchResponse> {
        let Some(match_query) = build_fts_match_query(query) else {
            return Ok(SearchResponse {
                space_id: space_id.to_owned(),
                query: query.to_owned(),
                results: Vec::new(),
                truncated: false,
            });
        };
        if limit == 0 {
            return Ok(SearchResponse {
                space_id: space_id.to_owned(),
                query: query.to_owned(),
                results: Vec::new(),
                truncated: false,
            });
        }
        let limit = limit.min(500);
        // Page distinct notes after filtering. One note can own thousands of
        // matching chunks, so a candidate cutoff silently loses later notes.
        let mut stmt = self.conn.prepare(
            "SELECT f.rowid, f.rank, c.id, c.node_id, c.path, c.chunk_index, c.text, \
             n.title, n.status, n.content_hash \
             FROM chunks_fts f JOIN chunks c ON f.rowid = c.rowid \
             JOIN nodes_index n ON n.node_id = c.node_id AND n.space_id = c.space_id \
             WHERE chunks_fts MATCH ?1 AND c.space_id = ?2 \
             ORDER BY f.rank, f.rowid",
        )?;
        let mut rows = stmt.query(params![match_query, space_id])?;
        let mut seen: HashSet<String> = HashSet::new();
        let mut hits: Vec<SearchHit> = Vec::new();
        let mut skipped_first = 0usize;
        const BATCH_SIZE: usize = 64;
        let mut batch = Vec::with_capacity(BATCH_SIZE);
        let truncated = 'pages: loop {
            while batch.len() < BATCH_SIZE
                && let Some(row) = rows.next()?
            {
                let node_id: String = row.get(3)?;
                if !seen.insert(node_id.clone()) {
                    continue;
                }
                let status: String = row.get(8)?;
                if let Some(allowed) = statuses {
                    if !allowed
                        .iter()
                        .any(|status_allowed| status_allowed.as_str() == status)
                    {
                        continue;
                    }
                } else {
                    if status == NodeStatus::Deleted.as_str() {
                        continue;
                    }
                    if !include_archived && status == NodeStatus::Archived.as_str() {
                        continue;
                    }
                }
                let text: String = row.get(6)?;
                let chunk_index: i64 = row.get(5)?;
                let rank: f64 = row.get(1)?;
                let snippet = if chunk_index < 0 {
                    format!(
                        "{} ({})",
                        row.get::<_, String>(7)?,
                        row.get::<_, String>(3)?
                    )
                } else {
                    make_snippet(&text, 240)
                };
                batch.push(SearchHit {
                    node_id,
                    path: row.get(4)?,
                    title: row.get(7)?,
                    chunk_id: row.get(2)?,
                    snippet,
                    score: -rank,
                    content_hash: row.get(9)?,
                });
            }
            if batch.is_empty() {
                break false;
            }
            filter(&mut batch)?;
            for hit in batch.drain(..) {
                if skipped_first < offset {
                    skipped_first += 1;
                } else if hits.len() == limit {
                    break 'pages true;
                } else {
                    hits.push(hit);
                }
            }
        };
        Ok(SearchResponse {
            space_id: space_id.to_owned(),
            query: query.to_owned(),
            results: hits,
            truncated,
        })
    }

    /// Ranked distinct-note search where any query token may match (`OR`,
    /// FTS5 BM25), followed by rare-token weighting over the same candidate
    /// pool. Used by generic candidate retrieval: the caller supplies context
    /// text, statuses restrict the candidate set, and semantic judgment stays
    /// with the model.
    ///
    /// BM25 alone can let a cluster of common topic/value matches outrank the
    /// one note carrying a rare subject token (or new-value distractors).
    /// Candidate retrieval is lexical recall, not semantic judgment: the top
    /// BM25 candidates are re-ranked by the squared inverse document frequency
    /// of the query tokens each note contains, computed from the existing FTS
    /// vocabulary. This is deterministic catalog statistics — no embedding
    /// provider, no extra model request, no change to scope or authorization.
    /// Ties fall back to recency then path. When the vocabulary cannot be read
    /// the original BM25 order is preserved.
    pub fn search_any_terms(
        &self,
        space_id: &str,
        query: &str,
        limit: usize,
        statuses: &[NodeStatus],
    ) -> MindSpaceResult<Vec<SearchHit>> {
        self.search_any_terms_filtered(space_id, query, limit, statuses, |_, _, _| Ok(true))
    }

    /// Count only eligible notes toward the reranking pool. In particular,
    /// matches owned by another project cannot exhaust a small visible page.
    pub(crate) fn search_any_terms_filtered(
        &self,
        space_id: &str,
        query: &str,
        limit: usize,
        statuses: &[NodeStatus],
        accept: impl FnMut(&str, &str, &str) -> MindSpaceResult<bool>,
    ) -> MindSpaceResult<Vec<SearchHit>> {
        self.search_any_terms_gated(space_id, query, limit, statuses, 0.0, accept)
    }

    pub(crate) fn search_any_terms_gated(
        &self,
        space_id: &str,
        query: &str,
        limit: usize,
        statuses: &[NodeStatus],
        min_coverage: f64,
        mut accept: impl FnMut(&str, &str, &str) -> MindSpaceResult<bool>,
    ) -> MindSpaceResult<Vec<SearchHit>> {
        if limit == 0 || statuses.is_empty() {
            return Ok(Vec::new());
        }
        let mut seen_tokens = HashSet::new();
        let tokens: Vec<String> = tokenize_query(query)
            .into_iter()
            .filter(|token| seen_tokens.insert(token.clone()))
            .take(48)
            .collect();
        if tokens.is_empty() {
            return Ok(Vec::new());
        }
        let weights = self.rare_token_weights(&tokens);
        let token_index: HashMap<&str, usize> = tokens
            .iter()
            .enumerate()
            .map(|(index, token)| (token.as_str(), index))
            .collect();
        let match_query = tokens
            .iter()
            .map(|token| format!("\"{}\"", token.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" OR ");
        let limit = limit.min(256);
        let scan_pool = limit.saturating_mul(8).clamp(64, 256);
        let mut stmt = self.conn.prepare(
            "SELECT f.rowid, f.rank, c.id, c.node_id, c.path, c.chunk_index, c.text, \
             n.title, n.status, n.content_hash, c.token_text, n.updated_at \
             FROM chunks_fts f JOIN chunks c ON f.rowid = c.rowid \
             JOIN nodes_index n ON n.node_id = c.node_id AND n.space_id = c.space_id \
             WHERE chunks_fts MATCH ?1 AND c.space_id = ?2 \
             ORDER BY f.rank, f.rowid",
        )?;
        let mut rows = stmt.query(params![match_query, space_id])?;
        struct Candidate {
            hit: SearchHit,
            mask: u64,
            updated_at: String,
        }
        let mut order: Vec<String> = Vec::new();
        let mut by_node: HashMap<String, Candidate> = HashMap::new();
        while let Some(row) = rows.next()? {
            let node_id: String = row.get(3)?;
            let status: String = row.get(8)?;
            if !statuses.iter().any(|allowed| allowed.as_str() == status) {
                continue;
            }
            if !by_node.contains_key(&node_id) {
                if order.len() >= scan_pool {
                    break;
                }
                if !accept(
                    &node_id,
                    &row.get::<_, String>(4)?,
                    &row.get::<_, String>(9)?,
                )? {
                    continue;
                }
            }
            let token_text: String = row.get(10)?;
            let mut mask = 0u64;
            for token in token_text.split_whitespace() {
                if let Some(&index) = token_index.get(token) {
                    mask |= 1u64 << index;
                }
            }
            if let Some(candidate) = by_node.get_mut(&node_id) {
                candidate.mask |= mask;
                continue;
            }
            let title: String = row.get(7)?;
            let chunk_index: i64 = row.get(5)?;
            let rank: f64 = row.get(1)?;
            let snippet = if chunk_index < 0 {
                format!("{title} ({node_id})")
            } else {
                make_snippet(&row.get::<_, String>(6)?, 240)
            };
            let hit = SearchHit {
                node_id: node_id.clone(),
                path: row.get(4)?,
                title,
                chunk_id: row.get(2)?,
                snippet,
                score: -rank,
                content_hash: row.get(9)?,
            };
            order.push(node_id.clone());
            by_node.insert(
                node_id,
                Candidate {
                    hit,
                    mask,
                    updated_at: row.get(11)?,
                },
            );
        }
        let mut candidates: Vec<Candidate> = order
            .into_iter()
            .filter_map(|node_id| by_node.remove(&node_id))
            .collect();
        let Some(weights) = weights else {
            return Ok(candidates
                .into_iter()
                .map(|candidate| candidate.hit)
                .collect());
        };
        if weights.iter().all(|weight| *weight == 0.0) {
            return Ok(candidates
                .into_iter()
                .map(|candidate| candidate.hit)
                .collect());
        }
        // In gated Turn Recall mode:
        // 1. If the query names an explicit structured alphanumeric identifier
        //    (e.g. `zone20`, `model-9`, `team-q`) whose exact token is absent
        //    from the index (df == 0), never fall back to OR-matching generic
        //    surrounding words from unrelated entities.
        // 2. Among query tokens present in the index (df > 0), require the
        //    candidate to cover at least `min_coverage` of their joint IDF^2
        //    mass so partial-overlap distractors are excluded without hurting
        //    natural-language positive recall.
        if min_coverage > 0.0 && self.has_unseen_structured_identifier(query, &tokens, &weights) {
            return Ok(Vec::new());
        }
        let present_query_weight: f64 = weights.iter().copied().sum();
        for candidate in &mut candidates {
            let mut score = 0.0f64;
            let mut bits = candidate.mask;
            while bits != 0 {
                let index = bits.trailing_zeros() as usize;
                score += weights.get(index).copied().unwrap_or(0.0);
                bits &= bits - 1;
            }
            candidate.hit.score = score;
        }
        if min_coverage > 0.0 && present_query_weight > 0.0 {
            candidates.retain(|candidate| {
                let coverage = candidate.hit.score / present_query_weight;
                candidate.hit.score > 0.0 && coverage >= min_coverage
            });
        }
        candidates.sort_by(|left, right| {
            right
                .hit
                .score
                .partial_cmp(&left.hit.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| right.updated_at.cmp(&left.updated_at))
                .then_with(|| left.hit.path.cmp(&right.hit.path))
                .then_with(|| left.hit.node_id.cmp(&right.hit.node_id))
        });
        candidates.truncate(limit);
        Ok(candidates
            .into_iter()
            .map(|candidate| candidate.hit)
            .collect())
    }

    /// Squared inverse-document-frequency weights for query tokens, from the
    /// existing FTS5 vocabulary table (`doc` = indexed chunks containing the
    /// term). Returns `None` when the vocabulary cannot be read so callers can
    /// preserve the BM25 order instead of degrading to recency.
    fn rare_token_weights(&self, tokens: &[String]) -> Option<Vec<f64>> {
        let total: i64 = self
            .conn
            .query_row("SELECT count(*) FROM chunks", [], |row| row.get(0))
            .ok()?;
        if total <= 0 {
            return None;
        }
        self.conn
            .execute_batch(
                "CREATE VIRTUAL TABLE IF NOT EXISTS temp.chunks_fts_vocab \
                 USING fts5vocab(main, chunks_fts, row)",
            )
            .ok()?;
        let mut stmt = self
            .conn
            .prepare("SELECT doc FROM temp.chunks_fts_vocab WHERE term = ?1")
            .ok()?;
        let n = total as f64;
        let mut weights = Vec::with_capacity(tokens.len());
        for token in tokens {
            let df: i64 = stmt
                .query_row(params![token], |row| row.get(0))
                .optional()
                .ok()?
                .unwrap_or(0);
            let weight = if df <= 0 {
                0.0
            } else {
                let df = df as f64;
                let idf = (1.0 + (n - df + 0.5).max(0.5) / (df + 0.5)).ln();
                idf * idf
            };
            weights.push(weight);
        }
        Some(weights)
    }

    /// Returns true when the raw query contains an explicit structured
    /// alphanumeric identifier (letters+digits like `zone20`, or hyphenated
    /// code tokens like `model-9` / `zone-x` / `team-q`) whose distinctive
    /// segment is completely absent from the index (df == 0).
    fn has_unseen_structured_identifier(
        &self,
        raw_query: &str,
        tokens: &[String],
        present_weights: &[f64],
    ) -> bool {
        let mut stmt = self
            .conn
            .prepare("SELECT doc FROM temp.chunks_fts_vocab WHERE term = ?1")
            .ok();
        let mut token_absent = |seg: &str| -> bool {
            if let Some(pos) = tokens.iter().position(|t| t == seg) {
                return present_weights.get(pos).copied().unwrap_or(0.0) <= 0.0;
            }
            if let Some(ref mut s) = stmt {
                let df = s
                    .query_row(params![seg], |row| row.get::<_, i64>(0))
                    .optional()
                    .ok()
                    .flatten()
                    .unwrap_or(0);
                return df <= 0;
            }
            false
        };
        for raw in raw_query.split_whitespace() {
            let trimmed =
                raw.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_');
            if trimmed.is_empty() || !trimmed.is_ascii() {
                continue;
            }
            let has_alpha = trimmed.bytes().any(|b| b.is_ascii_alphabetic());
            let has_digit = trimmed.bytes().any(|b| b.is_ascii_digit());
            let has_sep = trimmed.contains('-') || trimmed.contains('_');
            if has_alpha && has_digit && !has_sep {
                if token_absent(&trimmed.to_ascii_lowercase()) {
                    return true;
                }
            } else if has_alpha && has_sep {
                let has_underscore = trimmed.contains('_');
                let parts: Vec<String> = trimmed
                    .split(['-', '_'])
                    .filter(|p| !p.is_empty())
                    .map(|p| p.to_ascii_lowercase())
                    .collect();
                // Distinguish structured code identifiers (e.g. `model-9`, `team-q`,
                // `ZZZ-999`, `proj_beta`) from ordinary hyphenated English compounds
                // (e.g. `long-term`, `follow-up`, `real-time`) so natural prose never
                // falsely short-circuits recall.
                let is_structured_code =
                    has_digit || has_underscore || parts.iter().any(|p| p.len() == 1);
                if is_structured_code && parts.len() >= 2 && parts.iter().any(|p| token_absent(p)) {
                    return true;
                }
            }
        }
        false
    }

    pub fn node_rows_for_space(&self, space_id: &str) -> MindSpaceResult<Vec<GraphNode>> {
        let mut stmt = self.conn.prepare(
            "SELECT node_id, path, title, node_type, status, content_hash FROM nodes_index \
             WHERE space_id = ?1 ORDER BY path, node_id",
        )?;
        let rows = stmt
            .query_map(params![space_id], |row| {
                Ok(GraphNode {
                    node_id: row.get(0)?,
                    path: row.get(1)?,
                    title: row.get(2)?,
                    node_type: row.get(3)?,
                    status: row.get(4)?,
                    content_hash: row.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn graph(
        &self,
        space_id: &str,
        root_node_id: &str,
        depth: u32,
        max_depth: u32,
        max_nodes: usize,
    ) -> MindSpaceResult<GraphResponse> {
        if depth > max_depth {
            return Err(MindSpaceError::InvalidModel(format!(
                "graph depth {depth} exceeds maximum {max_depth}"
            )));
        }
        if max_nodes == 0 {
            return Err(MindSpaceError::InvalidModel(
                "graph max_nodes must be positive".to_owned(),
            ));
        }
        let nodes_map: HashMap<String, GraphNode> = self
            .node_rows_for_space(space_id)?
            .into_iter()
            .map(|node| (node.node_id.clone(), node))
            .collect();
        if !nodes_map.contains_key(root_node_id) {
            return Err(MindSpaceError::NotFound(format!(
                "node {root_node_id} is not present in the {space_id} index"
            )));
        }
        let mut edges: Vec<GraphEdge> = Vec::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT relation_id, from_node_id, to_node_id, target_space_id, relation_type, status \
                 FROM relations_index WHERE space_id = ?1 AND status = 'active' ORDER BY relation_id",
            )?;
            let rows = stmt.query_map(params![space_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })?;
            for row in rows {
                let (relation_id, from, to, target_space_id, relation_type_text) = row?;
                let relation_type = RelationType::parse(&relation_type_text)?;
                let dangling = !nodes_map.contains_key(&to)
                    || target_space_id
                        .as_deref()
                        .is_some_and(|target| target != space_id);
                edges.push(GraphEdge {
                    relation_id: Some(relation_id),
                    kind: "relation".to_owned(),
                    from_node_id: from,
                    to_node_id: to,
                    relation_type: Some(relation_type),
                    status: Some(RelationStatus::Active),
                    target_space_id,
                    dangling,
                });
            }
        }
        {
            let mut stmt = self.conn.prepare(
                "SELECT from_node_id, resolved_node_id FROM wikilinks \
                 WHERE space_id = ?1 AND resolved = 1 ORDER BY from_node_id, target_text",
            )?;
            let rows = stmt.query_map(params![space_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            })?;
            for row in rows {
                let (from, to) = row?;
                let Some(to) = to else { continue };
                edges.push(GraphEdge {
                    relation_id: None,
                    kind: "wikilink".to_owned(),
                    from_node_id: from,
                    to_node_id: to,
                    relation_type: None,
                    status: None,
                    target_space_id: None,
                    dangling: false,
                });
            }
        }
        let mut adjacency: HashMap<&str, Vec<&str>> = HashMap::new();
        for edge in &edges {
            if edge.dangling {
                continue;
            }
            if nodes_map.contains_key(&edge.from_node_id)
                && nodes_map.contains_key(&edge.to_node_id)
            {
                adjacency
                    .entry(edge.from_node_id.as_str())
                    .or_default()
                    .push(edge.to_node_id.as_str());
                adjacency
                    .entry(edge.to_node_id.as_str())
                    .or_default()
                    .push(edge.from_node_id.as_str());
            }
        }

        let mut visited: Vec<String> = Vec::new();
        let mut visited_set: HashSet<String> = HashSet::new();
        let mut queue: VecDeque<(String, u32)> = VecDeque::new();
        queue.push_back((root_node_id.to_owned(), 0));
        visited_set.insert(root_node_id.to_owned());
        let mut truncated = false;
        while let Some((current, current_depth)) = queue.pop_front() {
            if visited.len() >= max_nodes {
                truncated = true;
                break;
            }
            visited.push(current.clone());
            if current_depth >= depth {
                continue;
            }
            if let Some(neighbors) = adjacency.get(current.as_str()) {
                for neighbor in neighbors {
                    if !visited_set.contains(*neighbor) {
                        if visited_set.len() >= max_nodes {
                            truncated = true;
                            continue;
                        }
                        visited_set.insert((*neighbor).to_owned());
                        queue.push_back(((*neighbor).to_owned(), current_depth + 1));
                    }
                }
            }
        }
        let selected_edges: Vec<GraphEdge> = edges
            .into_iter()
            .filter(|edge| {
                if edge.dangling {
                    edge.from_node_id == root_node_id
                } else {
                    visited_set.contains(&edge.from_node_id)
                        && visited_set.contains(&edge.to_node_id)
                }
            })
            .collect();
        let nodes = visited
            .iter()
            .filter_map(|node_id| nodes_map.get(node_id).cloned())
            .collect();
        Ok(GraphResponse {
            space_id: space_id.to_owned(),
            root_node_id: root_node_id.to_owned(),
            depth,
            nodes,
            edges: selected_edges,
            truncated,
        })
    }

    /// Read both directions in a single index snapshot. Unknown targets remain
    /// unresolved even if a similarly named node happens to be visible.
    pub fn note_links(
        &self,
        space: &str,
        id: &str,
        content_hash: &str,
        offset: u32,
    ) -> MindSpaceResult<Option<NoteLinks>> {
        let tx = self.conn.unchecked_transaction()?;
        let current = tx.query_row(
            "SELECT 1 FROM nodes_index WHERE space_id = ?1 AND node_id = ?2 AND content_hash = ?3",
            params![space, id, content_hash], |_| Ok(()),
        ).optional()?.is_some();
        if !current {
            return Ok(None);
        }
        let (outgoing_total, incoming_total) = tx.query_row(
            "SELECT (SELECT count(DISTINCT target_text) FROM wikilinks WHERE space_id = ?1 AND from_node_id = ?2),
                    (SELECT count(DISTINCT from_node_id) FROM wikilinks WHERE space_id = ?1 AND resolved_node_id = ?2 AND resolved = 1)",
            params![space,id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let outgoing = tx
            .prepare(
                "SELECT DISTINCT target_text, resolved_node_id FROM wikilinks
             WHERE space_id = ?1 AND from_node_id = ?2 ORDER BY target_text LIMIT 100 OFFSET ?3",
            )?
            .query_map(params![space, id, offset], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let incoming = tx.prepare(
            "SELECT DISTINCT from_node_id FROM wikilinks
             WHERE space_id = ?1 AND resolved_node_id = ?2 AND resolved = 1 ORDER BY from_node_id LIMIT 100 OFFSET ?3"
        )?.query_map(params![space,id,offset], |row| row.get(0))?.collect::<Result<Vec<_>,_>>()?;
        tx.commit()?;
        Ok(Some(NoteLinks {
            incoming,
            outgoing,
            incoming_total,
            outgoing_total,
        }))
    }

    /// Bounded unique resolved Wikilink `(from_node_id, to_node_id)` pairs.
    /// Navigation links stay distinct from typed MKP relations.
    pub fn resolved_wikilink_pairs(
        &self,
        space_id: &str,
        limit: usize,
    ) -> MindSpaceResult<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT from_node_id, resolved_node_id FROM wikilinks \
             WHERE space_id = ?1 AND resolved = 1 AND resolved_node_id IS NOT NULL \
             ORDER BY from_node_id, resolved_node_id LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![space_id, limit as i64], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut pairs = Vec::new();
        for row in rows {
            pairs.push(row?);
        }
        Ok(pairs)
    }

    pub fn unresolved_wikilinks(&self, space_id: &str) -> MindSpaceResult<Vec<UnresolvedWikilink>> {
        let mut stmt = self.conn.prepare(
            "SELECT from_node_id, from_path, target_text, alias, embed FROM wikilinks \
             WHERE space_id = ?1 AND resolved = 0 ORDER BY from_path, target_text",
        )?;
        let rows = stmt
            .query_map(params![space_id], |row| {
                Ok(UnresolvedWikilink {
                    from_node_id: row.get(0)?,
                    from_path: row.get(1)?,
                    target_text: row.get(2)?,
                    alias: row.get(3)?,
                    embed: row.get::<_, i64>(4)? != 0,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn node_count(&self, space_id: &str) -> MindSpaceResult<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM nodes_index WHERE space_id = ?1",
            params![space_id],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }

    pub fn relation_count(&self, space_id: &str) -> MindSpaceResult<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM relations_index WHERE space_id = ?1",
            params![space_id],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }

    pub fn source_reference_count(
        &self,
        space_id: &str,
        source_id: &str,
    ) -> MindSpaceResult<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM sources_index WHERE space_id = ?1 AND source_id = ?2",
            params![space_id, source_id],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }

    pub(crate) fn contains_node_version(&self, node: &Node) -> MindSpaceResult<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM nodes_index
                WHERE space_id = ?1 AND node_id = ?2 AND path = ?3 AND content_hash = ?4)",
            params![node.space_id, node.node_id, node.path, node.content_hash],
            |row| row.get(0),
        )?)
    }

    pub fn space_status(&self, space_id: &str) -> MindSpaceResult<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT status FROM index_state WHERE space_id = ?1",
                params![space_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn remove_source_references(&self, space_id: &str, source_id: &str) -> MindSpaceResult<()> {
        self.conn.execute(
            "DELETE FROM sources_index WHERE space_id = ?1 AND source_id = ?2",
            params![space_id, source_id],
        )?;
        Ok(())
    }

    fn delete_asset_index(tx: &Connection, space_id: &str, asset_id: &str) -> MindSpaceResult<()> {
        let mut rows: Vec<(i64, String)> = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT rowid, token_text FROM asset_chunks_index WHERE space_id = ?1 AND asset_id = ?2",
            )?;
            let mapped = stmt.query_map(params![space_id, asset_id], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in mapped {
                rows.push(row?);
            }
        }
        for (rowid, token_text) in rows {
            asset_fts_delete(tx, rowid, &token_text)?;
        }
        tx.execute(
            "DELETE FROM asset_chunks_index WHERE space_id = ?1 AND asset_id = ?2",
            params![space_id, asset_id],
        )?;
        tx.execute(
            "DELETE FROM asset_index WHERE space_id = ?1 AND asset_id = ?2",
            params![space_id, asset_id],
        )?;
        Ok(())
    }

    /// Replace one asset's searchable metadata and extracted chunks.
    pub fn sync_asset(
        &self,
        asset: &Asset,
        chunks: &[AssetChunk],
        now: &str,
    ) -> MindSpaceResult<()> {
        let tx = rusqlite::Transaction::new_unchecked(
            &self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        Self::delete_asset_index(&tx, &asset.space_id, &asset.asset_id)?;
        tx.execute(
            "INSERT INTO asset_index(asset_id, space_id, original_filename, display_name, \
             mime_type, asset_kind, content_hash, parse_status, size_bytes, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                asset.asset_id,
                asset.space_id,
                asset.original_filename,
                asset.display_name,
                asset.mime_type,
                asset.asset_kind.as_str(),
                asset.content_hash,
                asset.parse_status.as_str(),
                asset.size_bytes as i64,
                now,
            ],
        )?;
        for chunk in chunks {
            let tokens = tokenize_search_text(&chunk.text).join(" ");
            tx.execute(
                "INSERT INTO asset_chunks_index(chunk_id, space_id, asset_id, chunk_index, \
                 page_number, paragraph_index, source_id, text, token_text, text_hash) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    chunk.chunk_id,
                    chunk.space_id,
                    chunk.asset_id,
                    chunk.chunk_index as i64,
                    chunk.page_number.map(i64::from),
                    chunk.paragraph_index.map(i64::from),
                    chunk.source_id,
                    chunk.text,
                    tokens,
                    chunk.text_hash,
                ],
            )?;
            let rowid = tx.last_insert_rowid();
            asset_fts_insert(&tx, rowid, &tokens)?;
        }
        tx.execute(
            "INSERT INTO index_state(space_id, status, updated_at) VALUES (?1, 'ready', ?2) \
             ON CONFLICT(space_id) DO UPDATE SET status = 'ready', updated_at = excluded.updated_at",
            params![asset.space_id, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn remove_asset_chunk(&self, space_id: &str, chunk_id: &str) -> MindSpaceResult<()> {
        let tx = rusqlite::Transaction::new_unchecked(
            &self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let row: Option<(i64, String)> = tx
            .query_row(
                "SELECT rowid, token_text FROM asset_chunks_index WHERE space_id = ?1 AND chunk_id = ?2",
                params![space_id, chunk_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((rowid, token_text)) = row {
            asset_fts_delete(&tx, rowid, &token_text)?;
            tx.execute(
                "DELETE FROM asset_chunks_index WHERE space_id = ?1 AND chunk_id = ?2",
                params![space_id, chunk_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn remove_asset(&self, space_id: &str, asset_id: &str) -> MindSpaceResult<()> {
        let tx = rusqlite::Transaction::new_unchecked(
            &self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        Self::delete_asset_index(&tx, space_id, asset_id)?;
        tx.commit()?;
        Ok(())
    }

    pub fn search_asset_chunks(
        &self,
        space_id: &str,
        query: &str,
        limit: usize,
    ) -> MindSpaceResult<Vec<AssetChunkSearchRow>> {
        let Some(match_query) = build_fts_match_query(query) else {
            return Ok(Vec::new());
        };
        if limit == 0 {
            return Ok(Vec::new());
        }
        let limit = limit.min(500) as i64;
        let mut stmt = self.conn.prepare(
            "SELECT c.chunk_id, c.asset_id, c.chunk_index, c.page_number, c.paragraph_index, \
             c.source_id, c.text, c.text_hash, f.rank \
             FROM asset_chunks_fts f JOIN asset_chunks_index c ON f.rowid = c.rowid \
             WHERE asset_chunks_fts MATCH ?1 AND c.space_id = ?2 ORDER BY f.rank LIMIT ?3",
        )?;
        let mut rows = stmt.query(params![match_query, space_id, limit])?;
        let mut results = Vec::new();
        while let Some(row) = rows.next()? {
            results.push(AssetChunkSearchRow {
                chunk_id: row.get(0)?,
                asset_id: row.get(1)?,
                chunk_index: row.get(2)?,
                page_number: row.get::<_, Option<i64>>(3)?.map(|value| value as u32),
                paragraph_index: row.get::<_, Option<i64>>(4)?.map(|value| value as u32),
                source_id: row.get(5)?,
                text: row.get(6)?,
                text_hash: row.get(7)?,
                score: -row.get::<_, f64>(8)?,
            });
        }
        Ok(results)
    }

    pub fn asset_index_count(&self, space_id: &str) -> MindSpaceResult<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM asset_index WHERE space_id = ?1",
            params![space_id],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }
}

fn asset_fts_insert(conn: &Connection, rowid: i64, tokens: &str) -> MindSpaceResult<()> {
    conn.execute(
        "INSERT INTO asset_chunks_fts(rowid, text) VALUES (?1, ?2)",
        params![rowid, tokens],
    )
    .map_err(|error| MindSpaceError::Index(format!("asset fts insert: {error}")))?;
    Ok(())
}

fn asset_fts_delete(conn: &Connection, rowid: i64, tokens: &str) -> MindSpaceResult<()> {
    conn.execute(
        "INSERT INTO asset_chunks_fts(asset_chunks_fts, rowid, text) VALUES('delete', ?1, ?2)",
        params![rowid, tokens],
    )
    .map_err(|error| MindSpaceError::Index(format!("asset fts delete: {error}")))?;
    Ok(())
}

/// Remove one node's derived Wikilink and source rows without touching its
/// chunks or any other node in the Space.
fn delete_node_edges(tx: &Connection, space_id: &str, node_id: &str) -> MindSpaceResult<()> {
    tx.execute(
        "DELETE FROM wikilinks WHERE space_id = ?1 AND from_node_id = ?2",
        params![space_id, node_id],
    )?;
    tx.execute(
        "DELETE FROM sources_index WHERE space_id = ?1 AND node_id = ?2",
        params![space_id, node_id],
    )?;
    Ok(())
}

fn delete_node_chunks(tx: &Connection, space_id: &str, node_id: &str) -> MindSpaceResult<()> {
    let rows: Vec<(i64, String)> = {
        let mut stmt = tx
            .prepare("SELECT rowid, token_text FROM chunks WHERE space_id = ?1 AND node_id = ?2")?;
        stmt.query_map(params![space_id, node_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?
    };
    for (rowid, token_text) in rows {
        fts_delete_text(tx, rowid, &token_text)
            .map_err(|error| MindSpaceError::Index(format!("fts delete: {error}")))?;
        tx.execute("DELETE FROM chunks WHERE rowid = ?1", params![rowid])?;
    }
    tx.execute(
        "DELETE FROM nodes_index WHERE space_id = ?1 AND node_id = ?2",
        params![space_id, node_id],
    )?;
    tx.execute(
        "DELETE FROM relations_index WHERE space_id = ?1 AND from_node_id = ?2",
        params![space_id, node_id],
    )?;
    Ok(())
}

fn insert_node_index(conn: &Connection, node: &Node, aliases_json: &str) -> MindSpaceResult<()> {
    conn.execute(
        "INSERT OR REPLACE INTO nodes_index(node_id, space_id, path, title, node_type, status, \
         content_hash, updated_at, aliases_json, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            node.node_id,
            node.space_id,
            node.path,
            node.title,
            node.node_type,
            node.status.as_str(),
            node.content_hash,
            node.updated_at,
            aliases_json,
            node.created_at
        ],
    )?;
    Ok(())
}

fn insert_chunk(
    conn: &Connection,
    space_id: &str,
    node_id: &str,
    path: &str,
    chunk_index: i64,
    id: &str,
    text: &str,
) -> MindSpaceResult<()> {
    let tokens = tokenize_search_text(text).join(" ");
    let hash = chunk_hash(text);
    conn.execute(
        "INSERT INTO chunks(id, space_id, node_id, path, chunk_index, text, token_text, hash) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![id, space_id, node_id, path, chunk_index, text, tokens, hash],
    )?;
    let rowid = conn.last_insert_rowid();
    fts_insert_text(conn, rowid, &tokens)
        .map_err(|error| MindSpaceError::Index(format!("fts insert: {error}")))?;
    Ok(())
}

fn index_node_chunks(conn: &Connection, node: &Node, content: &str) -> MindSpaceResult<()> {
    let meta_text = format!(
        "{}\n{}\n{}{}",
        node.title,
        node.path,
        node.aliases.join(" "),
        if node.aliases.is_empty() { "" } else { " " }
    );
    insert_chunk(
        conn,
        &node.space_id,
        &node.node_id,
        &node.path,
        -1,
        &format!("{}:meta", node.node_id),
        &meta_text,
    )?;
    let chunks = chunk_markdown(content, &MemoryIndexConfig::default());
    for (index, chunk) in chunks.iter().enumerate() {
        insert_chunk(
            conn,
            &node.space_id,
            &node.node_id,
            &node.path,
            index as i64,
            &format!("{}:{}", node.node_id, index),
            &chunk.text,
        )?;
    }
    Ok(())
}

fn recompute_wikilink_resolutions(conn: &Connection, space_id: &str) -> MindSpaceResult<()> {
    if !conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM wikilinks WHERE space_id = ?1)",
        params![space_id],
        |row| row.get::<_, bool>(0),
    )? {
        return Ok(());
    }
    let mut nodes: Vec<(String, String, String, Vec<String>)> = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT node_id, path, title, aliases_json FROM nodes_index WHERE space_id = ?1",
        )?;
        let rows = stmt.query_map(params![space_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (node_id, path, title, aliases_json) = row?;
            let aliases: Vec<String> = serde_json::from_str(&aliases_json).unwrap_or_default();
            nodes.push((node_id, path, title, aliases));
        }
    }
    let mut exact: HashMap<String, HashSet<String>> = HashMap::new();
    let mut lowercase: HashMap<String, HashSet<String>> = HashMap::new();
    let mut add = |key: &str, node_id: &str| {
        if key.is_empty() {
            return;
        }
        exact
            .entry(key.to_owned())
            .or_default()
            .insert(node_id.to_owned());
        lowercase
            .entry(key.to_lowercase())
            .or_default()
            .insert(node_id.to_owned());
    };
    for (node_id, path, title, aliases) in &nodes {
        add(path, node_id);
        if let Some(stripped) = path.strip_suffix(".md") {
            add(stripped, node_id);
        }
        if let Some(stem) = Path::new(path).file_stem().and_then(|stem| stem.to_str()) {
            add(stem, node_id);
        }
        add(title, node_id);
        for alias in aliases {
            add(alias, node_id);
        }
    }
    let resolve = |target: &str| -> Option<String> {
        let candidates = [target, target.strip_suffix(".md").unwrap_or(target)];
        for candidate in candidates {
            if let Some(set) = exact.get(candidate) {
                if set.len() == 1 {
                    return set.iter().next().cloned();
                }
                if !set.is_empty() {
                    return None;
                }
            }
        }
        for candidate in candidates {
            if let Some(set) = lowercase.get(&candidate.to_lowercase()) {
                if set.len() == 1 {
                    return set.iter().next().cloned();
                }
                if !set.is_empty() {
                    return None;
                }
            }
        }
        None
    };

    let links: Vec<(i64, String)> = {
        let mut stmt =
            conn.prepare("SELECT rowid, target_text FROM wikilinks WHERE space_id = ?1")?;
        stmt.query_map(params![space_id], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?
    };
    for (rowid, target) in links {
        let resolved = resolve(&target);
        conn.execute(
            "UPDATE wikilinks SET resolved = ?1, resolved_node_id = ?2 WHERE rowid = ?3",
            params![i64::from(resolved.is_some()), resolved, rowid],
        )?;
    }
    Ok(())
}

fn make_snippet(text: &str, max_chars: usize) -> String {
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let prefix: String = collapsed.chars().take(max_chars).collect();
    format!("{prefix}…")
}

/// Build a fresh index database at a temporary path, populate it, then swap it
/// into place atomically.
pub fn rebuild_index_file(
    index_path: &Path,
    build: impl FnOnce(&SearchIndex) -> MindSpaceResult<()>,
) -> MindSpaceResult<()> {
    let parent = index_path.parent().ok_or_else(|| {
        MindSpaceError::Config(format!(
            "index path has no parent: {}",
            index_path.display()
        ))
    })?;
    std::fs::create_dir_all(parent).map_err(|source| MindSpaceError::Io {
        path: parent.to_path_buf(),
        source,
    })?;
    let temporary = tempfile::Builder::new()
        .prefix(".mkp-index-")
        .suffix(".sqlite")
        .tempfile_in(parent)
        .map_err(|source| MindSpaceError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    let temp_path = temporary
        .into_temp_path()
        .keep()
        .map_err(|error| MindSpaceError::Io {
            path: parent.to_path_buf(),
            source: error.error,
        })?;
    let result = (|| {
        let index = SearchIndex::open_or_create(&temp_path)?;
        build(&index)?;
        #[cfg(feature = "test-crash-barrier")]
        crate::memory_engine::test_barrier::hit("K29");
        drop(index);
        std::fs::rename(&temp_path, index_path).map_err(|source| MindSpaceError::Io {
            path: index_path.to_path_buf(),
            source,
        })?;
        let _ = sync_parent_dir(index_path);
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    result
}

/// Resolve a single node's space projection after a commit without rebuilding
/// the whole space. Relations and node metadata are updated from the state.
pub fn sync_single_node(
    index: &SearchIndex,
    space_id: &str,
    node: &Node,
    content: &str,
    wikilinks: &[Wikilink],
    relations: &[Relation],
) -> MindSpaceResult<()> {
    let input = IndexNodeInput {
        node: node.clone(),
        content: Some(content.to_owned()),
        wikilinks: wikilinks.to_vec(),
    };
    let tx = rusqlite::Transaction::new_unchecked(
        &index.conn,
        rusqlite::TransactionBehavior::Immediate,
    )?;
    let aliases_json = serde_json::to_string(&node.aliases)?;
    delete_node_chunks(&tx, space_id, &node.node_id)?;
    insert_node_index(&tx, node, &aliases_json)?;
    index_node_chunks(&tx, node, content)?;
    #[cfg(feature = "test-crash-barrier")]
    crate::memory_engine::test_barrier::hit("K04");
    tx.execute(
        "DELETE FROM wikilinks WHERE space_id = ?1 AND from_node_id = ?2",
        params![space_id, node.node_id],
    )?;
    for link in &input.wikilinks {
        tx.execute(
            "INSERT INTO wikilinks(space_id, from_node_id, from_path, raw, target_text, alias, embed, resolved_node_id, resolved) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, 0)",
            params![
                space_id,
                node.node_id,
                node.path,
                link.raw,
                link.target,
                link.alias,
                i64::from(link.embed)
            ],
        )?;
    }
    tx.execute(
        "DELETE FROM sources_index WHERE space_id = ?1 AND node_id = ?2",
        params![space_id, node.node_id],
    )?;
    for source_id in &node.source_ids {
        tx.execute(
            "INSERT OR IGNORE INTO sources_index(space_id, node_id, source_id) VALUES (?1, ?2, ?3)",
            params![space_id, node.node_id, source_id],
        )?;
    }
    tx.execute(
        "DELETE FROM relations_index WHERE space_id = ?1",
        params![space_id],
    )?;
    for relation in relations {
        if relation.space_id != space_id {
            continue;
        }
        tx.execute(
            "INSERT OR REPLACE INTO relations_index(relation_id, space_id, from_node_id, \
             to_node_id, target_space_id, relation_type, status) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                relation.relation_id,
                relation.space_id,
                relation.from_node_id,
                relation.to_node_id,
                relation.target_space_id,
                relation.relation_type.as_str(),
                relation.status.as_str()
            ],
        )?;
    }
    recompute_wikilink_resolutions(&tx, space_id)?;
    tx.execute(
        "INSERT INTO index_state(space_id, status, updated_at) VALUES (?1, 'ready', ?2) \
         ON CONFLICT(space_id) DO UPDATE SET status = 'ready', updated_at = excluded.updated_at",
        params![space_id, now_utc_rfc3339()],
    )?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::new_id;
    use crate::model::NodeTrust;

    fn node(space_id: &str, title: &str, path: &str, content_hash: &str) -> Node {
        Node {
            schema_version: 1,
            tenant_id: "local".to_owned(),
            principal_id: "usr_local".to_owned(),
            space_id: space_id.to_owned(),
            owner_id: None,
            project_id: None,
            node_id: new_id("nd").unwrap(),
            node_type: "knowledge".to_owned(),
            title: title.to_owned(),
            status: NodeStatus::Active,
            path: path.to_owned(),
            content_hash: content_hash.to_owned(),
            current_revision_id: new_id("rev").unwrap(),
            created_at: now_utc_rfc3339(),
            updated_at: now_utc_rfc3339(),
            valid_from: None,
            valid_until: None,
            trust: NodeTrust::UserAuthored,
            source_ids: vec![],
            tags: vec![],
            aliases: vec![],
            memberships: vec![],
        }
    }

    #[test]
    fn cjk_and_mixed_search_round_trip_with_space_isolation() {
        let dir = tempfile::tempdir().unwrap();
        let index = SearchIndex::open_or_create(&dir.path().join("index.sqlite")).unwrap();
        let space_a = new_id("sp").unwrap();
        let space_b = new_id("sp").unwrap();
        let note = node(
            &space_a,
            "订单结算规则",
            "03-知识/订单结算规则.md",
            &"a".repeat(64),
        );
        let mixed = node(
            &space_a,
            "Rust 异步运行时",
            "03-知识/rust-async.md",
            &"b".repeat(64),
        );
        let other = node(
            &space_b,
            "订单结算规则",
            "03-知识/other.md",
            &"c".repeat(64),
        );
        let inputs = vec![
            IndexNodeInput {
                node: note.clone(),
                content: Some("# 订单结算规则\n\n每个自然月按订单结算规则生成账单。".to_owned()),
                wikilinks: vec![],
            },
            IndexNodeInput {
                node: mixed.clone(),
                content: Some("# Rust 异步运行时\n\nCodeLeveler 使用 tokio 运行时。".to_owned()),
                wikilinks: vec![Wikilink {
                    raw: "[[订单结算规则]]".to_owned(),
                    target: "订单结算规则".to_owned(),
                    section: None,
                    alias: None,
                    embed: false,
                }],
            },
            IndexNodeInput {
                node: other.clone(),
                content: Some("每个自然月按订单结算规则生成账单。".to_owned()),
                wikilinks: vec![],
            },
        ];
        index.sync_space(&space_a, &inputs[..2], &[]).unwrap();
        index.sync_space(&space_b, &inputs[2..], &[]).unwrap();

        for query in ["订单", "订单结算规则", "结算规则", "账单"] {
            let response = index.search(&space_a, query, 10, 0, true, None).unwrap();
            assert!(!response.results.is_empty(), "query {query}");
            assert_eq!(response.results[0].node_id, note.node_id);
        }
        let mixed_response = index
            .search(&space_a, "Rust 异步", 10, 0, true, None)
            .unwrap();
        assert_eq!(mixed_response.results[0].node_id, mixed.node_id);

        let path_response = index
            .search(&space_a, "03-知识", 10, 0, true, None)
            .unwrap();
        assert_eq!(path_response.results.len(), 2);

        // Space isolation: space B only sees its own node.
        let space_b_response = index.search(&space_b, "订单", 10, 0, true, None).unwrap();
        assert_eq!(space_b_response.results.len(), 1);
        assert_eq!(space_b_response.results[0].node_id, other.node_id);

        // Wikilink resolution derived from title, separate from typed graph.
        let graph = index.graph(&space_a, &mixed.node_id, 2, 4, 100).unwrap();
        assert_eq!(graph.nodes.len(), 2);
        assert_eq!(graph.edges.len(), 1);
        assert_eq!(graph.edges[0].kind, "wikilink");
        assert_eq!(graph.edges[0].to_node_id, note.node_id);
    }

    #[test]
    fn search_pages_count_only_current_readable_notes() {
        use crate::{MindSpaceConfig, MindSpaceService, SearchOptions, SpaceKind, init_space};
        let dir = tempfile::tempdir().unwrap();
        let config = MindSpaceConfig::for_paths(dir.path().join("vault"), dir.path().join("state"));
        let space = init_space(&config, "Search", SpaceKind::Personal).unwrap();
        let id = &space.space_id;
        let service = MindSpaceService::open_existing(&config, Some(id)).unwrap();
        let index = SearchIndex::open_or_create(&config.index_db_path()).unwrap();
        let items: Vec<_> = (0..70)
            .map(|i| IndexNodeInput {
                node: node(id, "Title", &format!("notes/n{i}.md"), &"a".repeat(64)),
                content: Some("sharedterm".to_owned()),
                wikilinks: vec![],
            })
            .collect();
        index.sync_space(id, &items, &[]).unwrap();
        // Equal ranks tie on rowid. The leading candidates and one in the
        // middle are stale, and the final candidate no longer exists.
        for (i, item) in items[..69].iter().enumerate() {
            let mut current = item.node.clone();
            if ![65, 67, 68].contains(&i) {
                current.content_hash = "b".repeat(64);
            }
            service.state().insert_node(&current).unwrap();
        }
        let page = |reader: &MindSpaceService, offset| {
            let options = SearchOptions {
                limit: 2,
                offset,
                ..SearchOptions::default()
            };
            let response = reader.search("sharedterm", &options).unwrap();
            (
                response
                    .results
                    .into_iter()
                    .map(|hit| hit.path)
                    .collect::<Vec<_>>(),
                response.truncated,
            )
        };
        assert_eq!(
            page(&service, 0),
            (
                vec![items[65].node.path.clone(), items[67].node.path.clone()],
                true
            )
        );
        assert_eq!(
            page(&service, 2),
            (vec![items[68].node.path.clone()], false)
        );
        assert_eq!(page(&service, 3), (vec![], false));
        let denied =
            MindSpaceService::open_existing_as(&config, Some(id), Some("usr_other")).unwrap();
        assert_eq!(page(&denied, 0), (vec![], false));
    }

    #[test]
    fn search_pages_do_not_stop_at_a_fixed_chunk_budget() {
        let dir = tempfile::tempdir().unwrap();
        let index = SearchIndex::open_or_create(&dir.path().join("index.sqlite")).unwrap();
        let space = new_id("sp").unwrap();
        let items: Vec<_> = (0..2002)
            .map(|i| IndexNodeInput {
                node: node(
                    &space,
                    &format!("n{i}"),
                    &format!("notes/n{i}.md"),
                    &"a".repeat(64),
                ),
                content: Some("sharedterm".to_owned()),
                wikilinks: vec![],
            })
            .collect();
        index.sync_space(&space, &items, &[]).unwrap();
        let page = index
            .search(&space, "sharedterm", 2, 1999, true, None)
            .unwrap();
        assert_eq!(page.results.len(), 2);
        assert!(page.truncated);
        let last = index
            .search(&space, "sharedterm", 2, 2001, true, None)
            .unwrap();
        assert_eq!(last.results.len(), 1);
        assert!(!last.truncated);
        assert_ne!(page.results[1].node_id, last.results[0].node_id);
    }

    #[test]
    fn corrupt_index_is_reported_not_ready() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.sqlite");
        std::fs::write(&path, b"not a sqlite database").unwrap();
        let error = SearchIndex::open_existing(&path)
            .err()
            .expect("corrupt index must fail to open");
        assert!(matches!(error, MindSpaceError::IndexNotReady(_)), "{error}");
        assert!(matches!(
            SearchIndex::open_existing(&dir.path().join("missing.sqlite"))
                .err()
                .expect("missing index must fail to open"),
            MindSpaceError::IndexNotReady(_)
        ));
    }

    #[test]
    fn status_and_source_filter_are_enforced() {
        let dir = tempfile::tempdir().unwrap();
        let index = SearchIndex::open_or_create(&dir.path().join("index.sqlite")).unwrap();
        let space = new_id("sp").unwrap();
        let mut archived = node(&space, "旧方案", "03-知识/old.md", &"d".repeat(64));
        archived.status = NodeStatus::Archived;
        let mut deleted = node(&space, "已删", "03-知识/deleted.md", &"e".repeat(64));
        deleted.status = NodeStatus::Deleted;
        let active = node(&space, "旧方案新解", "03-知识/new.md", &"f".repeat(64));
        let inputs = [archived, deleted, active]
            .into_iter()
            .map(|node| IndexNodeInput {
                content: Some("# 方案\n\n旧方案 对比 旧方案新解".to_owned()),
                node,
                wikilinks: vec![],
            })
            .collect::<Vec<_>>();
        index.sync_space(&space, &inputs, &[]).unwrap();
        let default = index.search(&space, "旧方案", 10, 0, false, None).unwrap();
        assert_eq!(default.results.len(), 1);
        assert_eq!(default.results[0].title, "旧方案新解");
        let with_archived = index.search(&space, "旧方案", 10, 0, true, None).unwrap();
        assert_eq!(with_archived.results.len(), 2);
        let only_archived = index
            .search(&space, "旧方案", 10, 0, true, Some(&[NodeStatus::Archived]))
            .unwrap();
        assert_eq!(only_archived.results.len(), 1);
        assert_eq!(only_archived.results[0].title, "旧方案");
    }
}
