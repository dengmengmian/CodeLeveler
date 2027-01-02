//! Optional, rebuildable SQLite-backed semantic vector index and Reciprocal Rank
//! Fusion (RRF) combiner for MindSpace Memory retrieval (V09/V10).
//!
//! Architectural boundaries (frozen in MSM + GSA Final v4.0):
//! - Disabled by default; pure lexical FTS5 remains the default retrieval path.
//! - Derived index ONLY: Markdown in the Vault remains the sole content authority.
//! - Never mutates Markdown, never decides fact relations, never bypasses ACL/scope.
//! - Every vector entry binds all 10 required identity fields so stale, edited,
//!   forgotten, superseded, moved, or model-mismatched vectors are never served.

use std::collections::HashMap;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

use crate::error::{MindSpaceError, MindSpaceResult};

pub const SEMANTIC_INDEX_VERSION: u32 = 1;

/// Full 10-field identity binding required for every derived vector entry (§17.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VectorIdentity {
    pub vault_identity: String,
    pub scope_identity: String,
    pub document_identity: String,
    pub fact_identity: String,
    pub revision: String,
    pub content_hash: String,
    pub embedding_model_identity: String,
    pub embedding_model_version: String,
    pub embedding_dimension: usize,
    pub index_version: u32,
}

#[derive(Debug, Clone)]
pub struct SemanticHit {
    pub document_identity: String,
    pub fact_identity: String,
    pub similarity: f32,
}

/// Optional local embedding provider abstraction (offline, zero remote calls).
pub trait LocalEmbeddingProvider: Send + Sync {
    fn model_identity(&self) -> &str;
    fn model_version(&self) -> &str;
    fn dimension(&self) -> usize;
    fn embed_passage(&self, text: &str) -> MindSpaceResult<Vec<f32>>;
    fn embed_query(&self, text: &str) -> MindSpaceResult<Vec<f32>>;
}

/// Rebuildable SQLite vector store co-located with MindSpace derived indexes.
pub struct SemanticVectorIndex {
    conn: Connection,
}

impl SemanticVectorIndex {
    pub fn open_or_create(path: &Path) -> MindSpaceResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| MindSpaceError::Io {
                path: parent.to_path_buf(),
                source: e,
            })?;
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS semantic_meta (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS semantic_vectors (
                 vault_identity TEXT NOT NULL,
                 scope_identity TEXT NOT NULL,
                 document_identity TEXT NOT NULL,
                 fact_identity TEXT NOT NULL,
                 revision TEXT NOT NULL,
                 content_hash TEXT NOT NULL,
                 embedding_model_identity TEXT NOT NULL,
                 embedding_model_version TEXT NOT NULL,
                 embedding_dimension INTEGER NOT NULL,
                 index_version INTEGER NOT NULL,
                 vector_blob BLOB NOT NULL,
                 PRIMARY KEY (vault_identity, document_identity, fact_identity)
             );
             CREATE INDEX IF NOT EXISTS idx_semantic_scope
                 ON semantic_vectors (vault_identity, scope_identity, embedding_model_identity, embedding_model_version);",
        )?;
        Ok(Self { conn })
    }

    /// Record active model fingerprint; returns true if an existing index belonged
    /// to a different model/version/dimension and was safely invalidated.
    pub fn ensure_model_binding(
        &self,
        model_identity: &str,
        model_version: &str,
        dimension: usize,
    ) -> MindSpaceResult<bool> {
        let fingerprint =
            format!("{model_identity}|{model_version}|{dimension}|{SEMANTIC_INDEX_VERSION}");
        let existing: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM semantic_meta WHERE key = 'model_fingerprint'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if existing.as_deref() == Some(fingerprint.as_str()) {
            return Ok(false);
        }
        self.conn.execute("DELETE FROM semantic_vectors", [])?;
        self.conn.execute(
            "INSERT OR REPLACE INTO semantic_meta (key, value) VALUES ('model_fingerprint', ?1)",
            params![fingerprint],
        )?;
        Ok(existing.is_some())
    }

    pub fn upsert(&self, id: &VectorIdentity, vector: &[f32]) -> MindSpaceResult<()> {
        if vector.len() != id.embedding_dimension || vector.is_empty() {
            return Err(MindSpaceError::InvalidModel(format!(
                "vector dimension {} does not match declared {}",
                vector.len(),
                id.embedding_dimension
            )));
        }
        let norm = normalize_l2(vector);
        let blob = encode_f32_le(&norm);
        self.conn.execute(
            "INSERT OR REPLACE INTO semantic_vectors (
                vault_identity, scope_identity, document_identity, fact_identity,
                revision, content_hash, embedding_model_identity, embedding_model_version,
                embedding_dimension, index_version, vector_blob
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                id.vault_identity,
                id.scope_identity,
                id.document_identity,
                id.fact_identity,
                id.revision,
                id.content_hash,
                id.embedding_model_identity,
                id.embedding_model_version,
                id.embedding_dimension as i64,
                id.index_version as i64,
                blob,
            ],
        )?;
        Ok(())
    }

    /// Check whether `(vault, doc_id, revision, content_hash, model, version)` is
    /// already indexed so incremental hybrid recall skips unchanged notes in O(1).
    pub fn has_current_vector(
        &self,
        vault_identity: &str,
        doc_id: &str,
        revision: &str,
        content_hash: &str,
        model_identity: &str,
        model_version: &str,
    ) -> MindSpaceResult<bool> {
        let found: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM semantic_vectors
                 WHERE vault_identity = ?1
                   AND document_identity = ?2
                   AND revision = ?3
                   AND content_hash = ?4
                   AND embedding_model_identity = ?5
                   AND embedding_model_version = ?6
                   AND index_version = ?7
                 LIMIT 1",
                params![
                    vault_identity,
                    doc_id,
                    revision,
                    content_hash,
                    model_identity,
                    model_version,
                    SEMANTIC_INDEX_VERSION as i64
                ],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    pub fn remove_document(
        &self,
        vault_identity: &str,
        document_identity: &str,
    ) -> MindSpaceResult<usize> {
        let removed = self.conn.execute(
            "DELETE FROM semantic_vectors WHERE vault_identity = ?1 AND document_identity = ?2",
            params![vault_identity, document_identity],
        )?;
        Ok(removed)
    }

    pub fn count(&self, vault_identity: &str) -> MindSpaceResult<usize> {
        let c: i64 = self.conn.query_row(
            "SELECT count(*) FROM semantic_vectors WHERE vault_identity = ?1",
            params![vault_identity],
            |row| row.get(0),
        )?;
        Ok(c.max(0) as usize)
    }

    /// Scope-prefiltered, identity-verified cosine search.
    ///
    /// `verify_active` MUST confirm the candidate is currently active, readable by
    /// the caller's ACL, and matches `(document_identity, revision, content_hash)`
    /// so stale/forgotten/superseded/unauthorized vectors can NEVER enter recall.
    #[allow(clippy::too_many_arguments)]
    pub fn search_scoped<F>(
        &self,
        vault_identity: &str,
        allowed_scopes: &[String],
        model_identity: &str,
        model_version: &str,
        query_vector: &[f32],
        min_similarity: f32,
        limit: usize,
        mut verify_active: F,
    ) -> MindSpaceResult<Vec<SemanticHit>>
    where
        F: FnMut(&str, &str, &str) -> bool,
    {
        if limit == 0 || allowed_scopes.is_empty() || query_vector.is_empty() {
            return Ok(Vec::new());
        }
        let q_norm = normalize_l2(query_vector);
        let placeholders = vec!["?"; allowed_scopes.len()].join(", ");
        let sql = format!(
            "SELECT document_identity, fact_identity, revision, content_hash, embedding_dimension, vector_blob
             FROM semantic_vectors
             WHERE vault_identity = ?1
               AND embedding_model_identity = ?2
               AND embedding_model_version = ?3
               AND index_version = ?4
               AND scope_identity IN ({placeholders})"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut bind: Vec<rusqlite::types::Value> = Vec::with_capacity(4 + allowed_scopes.len());
        bind.push(vault_identity.to_owned().into());
        bind.push(model_identity.to_owned().into());
        bind.push(model_version.to_owned().into());
        bind.push((SEMANTIC_INDEX_VERSION as i64).into());
        for s in allowed_scopes {
            bind.push(s.clone().into());
        }
        let mut rows = stmt.query(rusqlite::params_from_iter(bind))?;
        let mut best_by_doc: HashMap<String, SemanticHit> = HashMap::new();
        while let Some(row) = rows.next()? {
            let doc_id: String = row.get(0)?;
            let fact_id: String = row.get(1)?;
            let revision: String = row.get(2)?;
            let content_hash: String = row.get(3)?;
            let dim: i64 = row.get(4)?;
            if dim as usize != q_norm.len() {
                continue;
            }
            if !verify_active(&doc_id, &revision, &content_hash) {
                continue;
            }
            let blob: Vec<u8> = row.get(5)?;
            let Some(sim) = dot_f32_le(&q_norm, &blob) else {
                continue;
            };
            if sim < min_similarity {
                continue;
            }
            best_by_doc
                .entry(doc_id.clone())
                .and_modify(|existing| {
                    if sim > existing.similarity {
                        existing.similarity = sim;
                        existing.fact_identity = fact_id.clone();
                    }
                })
                .or_insert(SemanticHit {
                    document_identity: doc_id,
                    fact_identity: fact_id,
                    similarity: sim,
                });
        }
        let mut hits: Vec<SemanticHit> = best_by_doc.into_values().collect();
        hits.sort_by(|a, b| {
            b.similarity
                .total_cmp(&a.similarity)
                .then_with(|| a.document_identity.cmp(&b.document_identity))
        });
        hits.truncate(limit);
        Ok(hits)
    }
}

/// Explainable Reciprocal Rank Fusion (RRF) combining lexical and threshold-gated
/// semantic ranked lists without adding uncalibrated raw scores (§17.1).
pub fn rrf_fuse(
    lexical_ids: &[String],
    semantic_hits: &[SemanticHit],
    min_semantic_similarity: f32,
    limit: usize,
) -> Vec<String> {
    const K: f64 = 40.0;
    let mut scores: HashMap<String, f64> = HashMap::new();
    for (idx, id) in lexical_ids.iter().enumerate() {
        *scores.entry(id.clone()).or_insert(0.0) += 1.6 / (K + (idx + 1) as f64);
    }
    let mut seen_sem_docs = std::collections::HashSet::new();
    let mut sem_rank = 0usize;
    for hit in semantic_hits {
        if hit.similarity < min_semantic_similarity {
            continue;
        }
        if !seen_sem_docs.insert(hit.document_identity.clone()) {
            continue;
        }
        sem_rank += 1;
        *scores.entry(hit.document_identity.clone()).or_insert(0.0) += 1.0 / (K + sem_rank as f64);
    }
    let mut ranked: Vec<(String, f64)> = scores.into_iter().collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked.truncate(limit);
    ranked.into_iter().map(|(id, _)| id).collect()
}

fn normalize_l2(v: &[f32]) -> Vec<f32> {
    let norm = v
        .iter()
        .map(|x| (*x as f64) * (*x as f64))
        .sum::<f64>()
        .sqrt();
    if norm <= 1e-12 {
        return vec![0.0; v.len()];
    }
    v.iter().map(|x| (*x as f64 / norm) as f32).collect()
}

fn encode_f32_le(v: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(v.len() * 4);
    for x in v {
        bytes.extend_from_slice(&x.to_le_bytes());
    }
    bytes
}

fn dot_f32_le(q: &[f32], blob: &[u8]) -> Option<f32> {
    if blob.len() != q.len() * 4 {
        return None;
    }
    let mut acc = 0.0f64;
    for (i, &qv) in q.iter().enumerate() {
        let chunk: [u8; 4] = blob[i * 4..i * 4 + 4].try_into().ok()?;
        let dv = f32::from_le_bytes(chunk);
        acc += (qv as f64) * (dv as f64);
    }
    Some(acc as f32)
}
