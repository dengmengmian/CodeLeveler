//! Durable MindSpace state (`state.sqlite`): spaces, nodes, relations, sources,
//! revisions metadata, observations, proposals, tombstones, commit intents,
//! leases, path history and diagnostics.

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension as _, Transaction, TransactionBehavior, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::memory_engine::coordination::lease_is_active;
use crate::memory_engine::sqlite_journal::JournalMode;

use crate::asset::{
    Asset, AssetChunk, AssetImport, AssetKind, AssetSourceLink, AssetStatus, AssetStorageKind,
    ChunkOrigin, ParseStatus,
};
use crate::error::{MindSpaceError, MindSpaceResult};
use crate::model::{
    AccessPolicy, EvidenceLevel, Node, NodeStatus, NodeTrust, Observation, ObservationKind,
    ObservationStatus, Proposal, ProposalKind, ProposalRisk, ProposalState, Relation,
    RelationStatus, RelationType, Revision, RevisionReason, Source, SourceKind, SourceStatus,
    Space, SpaceKind, SpaceStatus,
};
use crate::visual::{
    VisualAnalysis, VisualAnalysisKind, VisualAnalysisStatus, VisualModelOutput, VisualUsage,
};

pub const STATE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeLease {
    pub scope_key: String,
    pub owner: String,
    pub generation: u64,
    pub expires_at: i64,
}

/// RAII scope lease guard that guarantees lease release on normal return,
/// early error exit, cancellation, or panic unwind (S03.4 Invariant 5).
pub struct ScopeLeaseGuard<'a> {
    state: &'a StateStore,
    lease: ScopeLease,
    released: bool,
}

impl<'a> ScopeLeaseGuard<'a> {
    pub fn new(state: &'a StateStore, lease: ScopeLease) -> Self {
        Self {
            state,
            lease,
            released: false,
        }
    }

    pub fn lease(&self) -> &ScopeLease {
        &self.lease
    }

    /// Verify this guard still holds the live fencing generation before a
    /// critical commit (S03.4 Invariant 4 — stale owner cannot commit).
    pub fn verify_still_valid(&self, now: i64) -> MindSpaceResult<()> {
        if self.state.validate_scope_lease(
            &self.lease.scope_key,
            &self.lease.owner,
            self.lease.generation,
            now,
        )? {
            Ok(())
        } else {
            Err(MindSpaceError::Busy(format!(
                "scope lease {} generation {} was superseded or expired before commit",
                self.lease.scope_key, self.lease.generation
            )))
        }
    }

    pub fn release(mut self) -> MindSpaceResult<bool> {
        self.released = true;
        self.state.release_scope_lease(
            &self.lease.scope_key,
            &self.lease.owner,
            self.lease.generation,
        )
    }
}

impl Drop for ScopeLeaseGuard<'_> {
    fn drop(&mut self) {
        if !self.released {
            let _ = self.state.release_scope_lease(
                &self.lease.scope_key,
                &self.lease.owner,
                self.lease.generation,
            );
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitIntent {
    pub intent_id: String,
    pub space_id: String,
    pub proposal_id: Option<String>,
    pub node_id: Option<String>,
    pub target_path: String,
    pub base_hash: Option<String>,
    pub new_hash: String,
    pub candidate_blob: String,
    pub temp_path: Option<String>,
    pub lease_generation: u64,
    pub phase: String,
    pub payload_json: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tombstone {
    pub tombstone_id: String,
    pub space_id: String,
    pub target_kind: String,
    pub target_id: String,
    pub target_path: Option<String>,
    pub content_hash: String,
    pub reason: String,
    pub purge_revisions: bool,
    pub status: String,
    pub purge_blobs: Vec<String>,
    pub detail: Option<serde_json::Value>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuarantineRecord {
    pub id: i64,
    pub space_id: String,
    pub tombstone_id: String,
    pub path: Option<String>,
    pub expected_hash: String,
    pub observed_hash: Option<String>,
    pub detail: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultIssue {
    pub space_id: String,
    pub path: String,
    pub kind: String,
    pub detail: String,
    pub observed_hash: Option<String>,
    pub node_id: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingAdoption {
    pub space_id: String,
    pub path: String,
    pub observed_hash: String,
    pub error: String,
    pub first_seen: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityConflict {
    pub space_id: String,
    pub node_id: String,
    pub path_a: String,
    pub path_b: String,
    pub detail: Option<String>,
    pub detected_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexHealth {
    pub space_id: String,
    pub dirty: bool,
    pub detail: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalEvent {
    pub id: i64,
    pub proposal_id: String,
    pub action: String,
    pub actor: Option<String>,
    pub at: String,
    pub detail: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub id: i64,
    pub space_id: Option<String>,
    pub actor: Option<String>,
    pub action: String,
    pub target_kind: Option<String>,
    pub target_id: Option<String>,
    pub detail: Option<serde_json::Value>,
    pub created_at: String,
}

/// A defer/conflict assessment that needs a person's attention. Persisted
/// across restarts with its durable evidence references instead of relying on
/// the finished Dream worker's in-memory plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueKind {
    Defer,
    Conflict,
}

impl IssueKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Defer => "defer",
            Self::Conflict => "conflict",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "defer" => Ok(Self::Defer),
            "conflict" => Ok(Self::Conflict),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown knowledge issue kind: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueStatus {
    Open,
    Deferred,
    Resolved,
    Ignored,
    Reassessing,
}

impl IssueStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Deferred => "deferred",
            Self::Resolved => "resolved",
            Self::Ignored => "ignored",
            Self::Reassessing => "reassessing",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "open" => Ok(Self::Open),
            "deferred" => Ok(Self::Deferred),
            "resolved" => Ok(Self::Resolved),
            "ignored" => Ok(Self::Ignored),
            "reassessing" => Ok(Self::Reassessing),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown knowledge issue status: {other}"
            ))),
        }
    }

    pub fn is_open_work(self) -> bool {
        matches!(self, Self::Open | Self::Deferred | Self::Reassessing)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KnowledgeIssue {
    pub schema_version: u32,
    pub issue_id: String,
    pub space_id: String,
    pub kind: IssueKind,
    pub status: IssueStatus,
    pub dedup_key: String,
    pub reason: Option<String>,
    pub node_id: Option<String>,
    pub observation_ids: Vec<String>,
    pub source_ids: Vec<String>,
    pub first_operation_id: Option<String>,
    pub last_operation_id: Option<String>,
    pub reassessment_operation_id: Option<String>,
    pub detail: Option<serde_json::Value>,
    pub revision: u64,
    pub created_at: String,
    pub updated_at: String,
    pub resolved_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueEvent {
    pub id: i64,
    pub issue_id: String,
    pub action: String,
    pub actor: Option<String>,
    pub at: String,
    pub detail: Option<serde_json::Value>,
}

/// Actions a user may apply to an issue through the attention workflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueUserAction {
    Resolve,
    Defer,
    Ignore,
    Reopen,
}

impl IssueUserAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Resolve => "resolve",
            Self::Defer => "defer",
            Self::Ignore => "ignore",
            Self::Reopen => "reopen",
        }
    }
}

fn schema_sql() -> &'static str {
    r#"
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS spaces (
    space_id TEXT PRIMARY KEY,
    tenant_id TEXT NOT NULL,
    principal_id TEXT NOT NULL,
    owner_id TEXT,
    project_id TEXT,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    vault_path TEXT NOT NULL,
    status TEXT NOT NULL,
    default_policy_id TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS space_workspaces (
    workspace_key TEXT PRIMARY KEY,
    space_id TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS access_policies (
    policy_id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL,
    policy_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS nodes (
    node_id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    principal_id TEXT NOT NULL,
    owner_id TEXT,
    project_id TEXT,
    node_type TEXT NOT NULL,
    title TEXT NOT NULL,
    status TEXT NOT NULL,
    path TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    current_revision_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    valid_from TEXT,
    valid_until TEXT,
    trust TEXT NOT NULL,
    source_ids_json TEXT NOT NULL,
    tags_json TEXT NOT NULL,
    aliases_json TEXT NOT NULL,
    memberships_json TEXT NOT NULL,
    UNIQUE(space_id, path)
);
CREATE INDEX IF NOT EXISTS idx_nodes_space_status ON nodes(space_id, status);

CREATE TABLE IF NOT EXISTS relations (
    relation_id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL,
    from_node_id TEXT NOT NULL,
    to_node_id TEXT NOT NULL,
    target_space_id TEXT,
    relation_type TEXT NOT NULL,
    status TEXT NOT NULL,
    sources_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    valid_from TEXT,
    valid_until TEXT,
    confidence TEXT
);
CREATE INDEX IF NOT EXISTS idx_relations_space ON relations(space_id);
CREATE INDEX IF NOT EXISTS idx_relations_from ON relations(from_node_id);
CREATE INDEX IF NOT EXISTS idx_relations_to ON relations(to_node_id);

CREATE TABLE IF NOT EXISTS sources (
    source_id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    locator_json TEXT NOT NULL,
    content_hash TEXT,
    artifact_ref TEXT,
    captured_at TEXT NOT NULL,
    evidence_level TEXT NOT NULL,
    verification_note TEXT,
    status TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS revisions (
    revision_id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
    parent_revision_id TEXT,
    content_hash TEXT NOT NULL,
    blob_ref TEXT NOT NULL,
    author_json TEXT NOT NULL,
    reason TEXT NOT NULL,
    source_ids_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    diff_summary TEXT
);
CREATE INDEX IF NOT EXISTS idx_revisions_node ON revisions(node_id);
CREATE INDEX IF NOT EXISTS idx_revisions_hash ON revisions(content_hash);

CREATE TABLE IF NOT EXISTS observations (
    observation_id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL,
    source_id TEXT,
    kind TEXT NOT NULL,
    statement TEXT NOT NULL,
    body TEXT,
    topic_hint TEXT,
    keywords_json TEXT NOT NULL,
    aliases_json TEXT NOT NULL,
    status TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    created_at TEXT NOT NULL,
    consumed_by_operation TEXT,
    origin_json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS proposals (
    proposal_id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL,
    tenant_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    origin_json TEXT NOT NULL,
    risk TEXT NOT NULL,
    state TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    base_targets_json TEXT NOT NULL,
    changes_json TEXT NOT NULL,
    evidence_observation_ids_json TEXT NOT NULL,
    source_ids_json TEXT NOT NULL,
    suppression_key TEXT NOT NULL,
    supersedes TEXT,
    superseded_by TEXT,
    decision_json TEXT,
    commit_json TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    last_error TEXT
);
CREATE INDEX IF NOT EXISTS idx_proposals_space_state ON proposals(space_id, state);
CREATE INDEX IF NOT EXISTS idx_proposals_suppression ON proposals(space_id, suppression_key);

CREATE TABLE IF NOT EXISTS proposal_operations (
    space_id TEXT NOT NULL,
    operation_id TEXT NOT NULL,
    proposal_id TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    PRIMARY KEY(space_id, operation_id)
);

CREATE TABLE IF NOT EXISTS proposal_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    proposal_id TEXT NOT NULL,
    action TEXT NOT NULL,
    actor TEXT,
    at TEXT NOT NULL,
    detail_json TEXT
);

CREATE TABLE IF NOT EXISTS audit_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    space_id TEXT,
    actor TEXT,
    action TEXT NOT NULL,
    target_kind TEXT,
    target_id TEXT,
    detail_json TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS rejected_suppressions (
    space_id TEXT NOT NULL,
    suppression_key TEXT NOT NULL,
    evidence_fingerprint TEXT NOT NULL,
    proposal_id TEXT NOT NULL,
    reason TEXT,
    rejected_at TEXT NOT NULL,
    PRIMARY KEY(space_id, suppression_key, evidence_fingerprint)
);

CREATE TABLE IF NOT EXISTS suppression_overrides (
    space_id TEXT NOT NULL,
    suppression_key TEXT NOT NULL,
    actor TEXT,
    overridden_at TEXT NOT NULL,
    PRIMARY KEY(space_id, suppression_key)
);

CREATE TABLE IF NOT EXISTS tombstones (
    tombstone_id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL,
    target_kind TEXT NOT NULL,
    target_id TEXT NOT NULL,
    target_path TEXT,
    content_hash TEXT NOT NULL,
    reason TEXT NOT NULL,
    purge_revisions INTEGER NOT NULL,
    status TEXT NOT NULL,
    purge_blobs_json TEXT NOT NULL,
    detail_json TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_tombstones_space_status ON tombstones(space_id, status);

CREATE TABLE IF NOT EXISTS suppressed_fingerprints (
    space_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    tombstone_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY(space_id, kind, fingerprint)
);

CREATE TABLE IF NOT EXISTS quarantine_records (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    space_id TEXT NOT NULL,
    tombstone_id TEXT NOT NULL,
    path TEXT,
    expected_hash TEXT NOT NULL,
    observed_hash TEXT,
    detail TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS commit_intents (
    intent_id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL,
    proposal_id TEXT,
    node_id TEXT,
    target_path TEXT NOT NULL,
    base_hash TEXT,
    new_hash TEXT NOT NULL,
    candidate_blob TEXT NOT NULL,
    temp_path TEXT,
    lease_generation INTEGER NOT NULL,
    phase TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_intents_space_phase ON commit_intents(space_id, phase);

CREATE TABLE IF NOT EXISTS scope_locks (
    scope_key TEXT PRIMARY KEY,
    owner TEXT,
    generation INTEGER NOT NULL DEFAULT 0,
    expires_at INTEGER,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS vault_issues (
    space_id TEXT NOT NULL,
    path TEXT NOT NULL,
    kind TEXT NOT NULL,
    detail TEXT NOT NULL,
    observed_hash TEXT,
    node_id TEXT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY(space_id, path, kind)
);

CREATE TABLE IF NOT EXISTS identity_conflicts (
    space_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
    path_a TEXT NOT NULL,
    path_b TEXT NOT NULL,
    detail TEXT,
    detected_at TEXT NOT NULL,
    PRIMARY KEY(space_id, node_id, path_a, path_b)
);

CREATE TABLE IF NOT EXISTS path_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    space_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
    old_path TEXT,
    new_path TEXT NOT NULL,
    changed_at TEXT NOT NULL,
    reason TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS pending_adoptions (
    space_id TEXT NOT NULL,
    path TEXT NOT NULL,
    observed_hash TEXT NOT NULL,
    error TEXT NOT NULL,
    first_seen TEXT NOT NULL,
    PRIMARY KEY(space_id, path)
);

CREATE TABLE IF NOT EXISTS index_health (
    space_id TEXT PRIMARY KEY,
    dirty INTEGER NOT NULL DEFAULT 0,
    detail TEXT,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS parsed_wikilinks_cache (
    space_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
    path TEXT NOT NULL,
    wikilinks_json TEXT NOT NULL,
    title TEXT NOT NULL,
    aliases_json TEXT NOT NULL,
    PRIMARY KEY(space_id, node_id)
);

CREATE TABLE IF NOT EXISTS knowledge_issues (
    issue_id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    status TEXT NOT NULL,
    dedup_key TEXT NOT NULL,
    reason TEXT,
    node_id TEXT,
    observation_ids_json TEXT NOT NULL,
    source_ids_json TEXT NOT NULL,
    first_operation_id TEXT,
    last_operation_id TEXT,
    reassessment_operation_id TEXT,
    detail_json TEXT,
    revision INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    resolved_at TEXT,
    UNIQUE(space_id, dedup_key)
);
CREATE INDEX IF NOT EXISTS idx_issues_space_status ON knowledge_issues(space_id, status);

CREATE TABLE IF NOT EXISTS knowledge_issue_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    issue_id TEXT NOT NULL,
    action TEXT NOT NULL,
    actor TEXT,
    at TEXT NOT NULL,
    detail_json TEXT
);
CREATE INDEX IF NOT EXISTS idx_issue_events_issue ON knowledge_issue_events(issue_id);

CREATE TABLE IF NOT EXISTS assets (
    asset_id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL,
    owner_id TEXT,
    principal_id TEXT NOT NULL,
    original_filename TEXT NOT NULL,
    display_name TEXT NOT NULL,
    mime_type TEXT NOT NULL,
    asset_kind TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    content_hash TEXT NOT NULL,
    storage_kind TEXT NOT NULL,
    storage_path TEXT,
    source_locator_json TEXT NOT NULL,
    import_id TEXT,
    status TEXT NOT NULL,
    parse_status TEXT NOT NULL,
    parser_name TEXT,
    parser_version TEXT,
    parse_error TEXT,
    storage_state TEXT NOT NULL,
    index_state TEXT NOT NULL,
    metadata_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    forgotten_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_assets_space_status ON assets(space_id, status);
CREATE INDEX IF NOT EXISTS idx_assets_space_hash ON assets(space_id, content_hash);

CREATE TABLE IF NOT EXISTS asset_imports (
    import_id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL,
    asset_id TEXT,
    operation_id TEXT,
    original_filename TEXT NOT NULL,
    source_path TEXT,
    destination_path TEXT,
    temp_path TEXT,
    expected_hash TEXT,
    observed_hash TEXT,
    size_bytes INTEGER,
    state TEXT NOT NULL,
    error TEXT,
    detail_json TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_asset_imports_space_state ON asset_imports(space_id, state);

CREATE TABLE IF NOT EXISTS asset_chunks (
    chunk_id TEXT PRIMARY KEY,
    asset_id TEXT NOT NULL,
    space_id TEXT NOT NULL,
    chunk_index INTEGER NOT NULL,
    page_number INTEGER,
    paragraph_index INTEGER,
    char_start INTEGER,
    char_end INTEGER,
    locator_json TEXT NOT NULL,
    text TEXT NOT NULL,
    text_hash TEXT NOT NULL,
    origin TEXT NOT NULL,
    source_id TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_asset_chunks_asset ON asset_chunks(space_id, asset_id);
CREATE INDEX IF NOT EXISTS idx_asset_chunks_source ON asset_chunks(space_id, source_id);

CREATE TABLE IF NOT EXISTS asset_sources (
    space_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    source_id TEXT NOT NULL,
    chunk_id TEXT,
    role TEXT NOT NULL,
    PRIMARY KEY(space_id, source_id)
);
CREATE INDEX IF NOT EXISTS idx_asset_sources_asset ON asset_sources(space_id, asset_id);

CREATE TABLE IF NOT EXISTS asset_visual_analyses (
    schema_version INTEGER NOT NULL,
    analysis_id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    space_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    asset_content_hash TEXT NOT NULL,
    page_number INTEGER,
    page_identity TEXT NOT NULL,
    kind TEXT NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    prompt_version TEXT NOT NULL,
    result_schema_version INTEGER NOT NULL,
    options_hash TEXT NOT NULL,
    question TEXT,
    run_index INTEGER NOT NULL,
    attempt INTEGER NOT NULL,
    status TEXT NOT NULL,
    validation_status TEXT NOT NULL,
    consent_scope TEXT,
    consented_at TEXT,
    request_dispatched INTEGER NOT NULL,
    cancel_requested INTEGER NOT NULL,
    remote_result_unknown INTEGER NOT NULL,
    input_sha256 TEXT,
    input_bytes INTEGER,
    input_meta_json TEXT NOT NULL,
    result_json TEXT,
    error_code TEXT,
    error_message TEXT,
    usage_json TEXT NOT NULL,
    index_state TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    completed_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_visual_analyses_asset ON asset_visual_analyses(space_id, asset_id);
CREATE INDEX IF NOT EXISTS idx_visual_analyses_task ON asset_visual_analyses(space_id, task_id);
CREATE INDEX IF NOT EXISTS idx_visual_analyses_status ON asset_visual_analyses(space_id, status);
"#
}

fn to_json<T: Serialize + ?Sized>(value: &T) -> MindSpaceResult<String> {
    serde_json::to_string(value).map_err(MindSpaceError::from)
}

fn from_json<T: DeserializeOwned>(value: &str, field: &str) -> MindSpaceResult<T> {
    serde_json::from_str(value).map_err(|error| {
        MindSpaceError::StateDb(rusqlite::Error::InvalidParameterName(format!(
            "corrupt JSON in {field}: {error}"
        )))
    })
}

fn audit_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AuditEntry> {
    let detail: Option<String> = row.get(6)?;
    Ok(AuditEntry {
        id: row.get(0)?,
        space_id: row.get(1)?,
        actor: row.get(2)?,
        action: row.get(3)?,
        target_kind: row.get(4)?,
        target_id: row.get(5)?,
        detail: match detail {
            Some(text) => Some(serde_json::from_str(&text).map_err(|error| {
                rusqlite::Error::InvalidParameterName(format!("audit detail JSON: {error}"))
            })?),
            None => None,
        },
        created_at: row.get(7)?,
    })
}

const ISSUE_SELECT: &str = "SELECT issue_id, space_id, kind, status, dedup_key, reason, node_id, \
    observation_ids_json, source_ids_json, first_operation_id, last_operation_id, \
    reassessment_operation_id, detail_json, revision, created_at, updated_at, resolved_at \
    FROM knowledge_issues";

fn knowledge_issue_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<KnowledgeIssue> {
    let obs_json: String = row.get(7)?;
    let src_json: String = row.get(8)?;
    let detail: Option<String> = row.get(12)?;
    Ok(KnowledgeIssue {
        schema_version: 1,
        issue_id: row.get(0)?,
        space_id: row.get(1)?,
        kind: parse_enum(row.get(2)?, IssueKind::parse, "knowledge issue kind")?,
        status: parse_enum(row.get(3)?, IssueStatus::parse, "knowledge issue status")?,
        dedup_key: row.get(4)?,
        reason: row.get(5)?,
        node_id: row.get(6)?,
        observation_ids: serde_json::from_str(&obs_json).map_err(|error| {
            rusqlite::Error::InvalidParameterName(format!("issue observation_ids JSON: {error}"))
        })?,
        source_ids: serde_json::from_str(&src_json).map_err(|error| {
            rusqlite::Error::InvalidParameterName(format!("issue source_ids JSON: {error}"))
        })?,
        first_operation_id: row.get(9)?,
        last_operation_id: row.get(10)?,
        reassessment_operation_id: row.get(11)?,
        detail: match detail {
            Some(text) => Some(serde_json::from_str(&text).map_err(|error| {
                rusqlite::Error::InvalidParameterName(format!("issue detail JSON: {error}"))
            })?),
            None => None,
        },
        revision: row.get::<_, i64>(13)? as u64,
        created_at: row.get(14)?,
        updated_at: row.get(15)?,
        resolved_at: row.get(16)?,
    })
}

fn merge_unique_sorted(left: &[String], right: &[String]) -> Vec<String> {
    let mut merged: Vec<String> = left.iter().chain(right.iter()).cloned().collect();
    merged.sort();
    merged.dedup();
    merged
}

fn issue_dedup_key(kind: IssueKind, node_id: Option<&str>, observation_ids: &[String]) -> String {
    let mut observations = observation_ids.to_vec();
    observations.sort();
    observations.dedup();
    blake3::hash(
        format!(
            "{}\0{}\0{}",
            kind.as_str(),
            node_id.unwrap_or(""),
            observations.join(",")
        )
        .as_bytes(),
    )
    .to_hex()
    .to_string()
}

fn merge_detail(
    existing: Option<serde_json::Value>,
    update: Option<serde_json::Value>,
) -> Option<serde_json::Value> {
    match (existing, update) {
        (Some(serde_json::Value::Object(mut left)), Some(serde_json::Value::Object(right))) => {
            for (key, value) in right {
                if !value.is_null() {
                    left.insert(key, value);
                }
            }
            Some(serde_json::Value::Object(left))
        }
        (Some(existing), None) => Some(existing),
        (None, Some(update)) => Some(update),
        (Some(_), Some(update)) => Some(update),
        (None, None) => None,
    }
}

fn issue_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<IssueEvent> {
    let detail: Option<String> = row.get(5)?;
    Ok(IssueEvent {
        id: row.get(0)?,
        issue_id: row.get(1)?,
        action: row.get(2)?,
        actor: row.get(3)?,
        at: row.get(4)?,
        detail: match detail {
            Some(text) => Some(serde_json::from_str(&text).map_err(|error| {
                rusqlite::Error::InvalidParameterName(format!("issue event detail JSON: {error}"))
            })?),
            None => None,
        },
    })
}

fn parse_enum<T>(
    value: String,
    parse: fn(&str) -> MindSpaceResult<T>,
    field: &str,
) -> rusqlite::Result<T> {
    parse(&value)
        .map_err(|error| rusqlite::Error::InvalidParameterName(format!("{field}: {error}")))
}

pub struct StateStore {
    conn: Connection,
    path: std::path::PathBuf,
}

impl StateStore {
    pub fn open_or_create(path: &Path) -> MindSpaceResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| MindSpaceError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let journal_mode = JournalMode::for_db_path(path);
        let conn = journal_mode.open(path)?;
        conn.execute_batch(schema_sql())?;
        let version: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        match version {
            None => {
                conn.execute(
                    "INSERT INTO meta(key, value) VALUES ('schema_version', ?1)",
                    params![STATE_SCHEMA_VERSION.to_string()],
                )?;
            }
            Some(raw) => match raw.parse::<u32>() {
                Ok(version) if version == STATE_SCHEMA_VERSION => {}
                Ok(version) if version > STATE_SCHEMA_VERSION => {
                    return Err(MindSpaceError::Unsupported(format!(
                        "state schema version {version} is newer than supported {STATE_SCHEMA_VERSION}"
                    )));
                }
                _ => {
                    return Err(MindSpaceError::Unsupported(format!(
                        "state schema version {raw:?} is invalid or requires migration"
                    )));
                }
            },
        }
        Ok(Self {
            conn,
            path: path.to_path_buf(),
        })
    }

    pub fn path_hint(&self) -> Option<String> {
        Some(self.path.to_string_lossy().into_owned())
    }

    /// Check a user-selected database without running schema setup or opening it for writes.
    pub fn inspect_existing(path: &Path) -> MindSpaceResult<Self> {
        let store = Self {
            conn: Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?,
            path: path.to_path_buf(),
        };
        let version = store.get_meta("schema_version")?;
        if version != Some(STATE_SCHEMA_VERSION.to_string()) {
            return Err(MindSpaceError::Unsupported(
                "not a supported MindSpace state database".to_owned(),
            ));
        }
        Ok(store)
    }

    pub fn open_existing(path: &Path) -> MindSpaceResult<Self> {
        if !path.is_file() {
            return Err(MindSpaceError::NotInitialized(format!(
                "state database does not exist: {}",
                path.display()
            )));
        }
        Self::open_or_create(path)
    }

    pub(crate) fn begin_immediate(&self) -> MindSpaceResult<Transaction<'_>> {
        Ok(Transaction::new_unchecked(
            &self.conn,
            TransactionBehavior::Immediate,
        )?)
    }

    pub fn get_meta(&self, key: &str) -> MindSpaceResult<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> MindSpaceResult<()> {
        self.conn.execute(
            "INSERT INTO meta(key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    // ---- Spaces ----

    pub fn insert_space(&self, space: &Space) -> MindSpaceResult<()> {
        space.validate()?;
        let result = self.conn.execute(
            "INSERT INTO spaces(space_id, tenant_id, principal_id, owner_id, project_id, name, kind, \
             vault_path, status, default_policy_id, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                space.space_id,
                space.tenant_id,
                space.principal_id,
                space.owner_id,
                space.project_id,
                space.name,
                space.kind.as_str(),
                space.vault_path,
                space.status.as_str(),
                space.default_policy_id,
                space.created_at,
                space.updated_at,
            ],
        );
        match result {
            Ok(_) => Ok(()),
            Err(rusqlite::Error::SqliteFailure(error, _))
                if error.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                Err(MindSpaceError::Conflict(format!(
                    "space already exists: {}",
                    space.space_id
                )))
            }
            Err(error) => Err(MindSpaceError::StateDb(error)),
        }
    }

    fn space_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Space> {
        Ok(Space {
            schema_version: 1,
            space_id: row.get(0)?,
            tenant_id: row.get(1)?,
            principal_id: row.get(2)?,
            owner_id: row.get(3)?,
            project_id: row.get(4)?,
            name: row.get(5)?,
            kind: parse_enum(row.get(6)?, SpaceKind::parse, "space kind")?,
            vault_path: row.get(7)?,
            status: parse_enum(row.get(8)?, SpaceStatus::parse, "space status")?,
            default_policy_id: row.get(9)?,
            created_at: row.get(10)?,
            updated_at: row.get(11)?,
        })
    }

    pub fn get_space(&self, space_id: &str) -> MindSpaceResult<Option<Space>> {
        Ok(self
            .conn
            .query_row(
                "SELECT space_id, tenant_id, principal_id, owner_id, project_id, name, kind, \
                 vault_path, status, default_policy_id, created_at, updated_at \
                 FROM spaces WHERE space_id = ?1",
                params![space_id],
                Self::space_from_row,
            )
            .optional()?)
    }

    pub fn list_spaces(&self) -> MindSpaceResult<Vec<Space>> {
        let mut stmt = self.conn.prepare(
            "SELECT space_id, tenant_id, principal_id, owner_id, project_id, name, kind, \
             vault_path, status, default_policy_id, created_at, updated_at \
             FROM spaces ORDER BY created_at, space_id",
        )?;
        let rows = stmt
            .query_map([], Self::space_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn find_space_by_vault_path(&self, vault_path: &str) -> MindSpaceResult<Option<Space>> {
        let spaces = self.list_spaces()?;
        Ok(spaces
            .into_iter()
            .find(|space| space.vault_path == vault_path))
    }

    pub fn update_space_vault_path(
        &self,
        space_id: &str,
        vault_path: &str,
        updated_at: &str,
    ) -> MindSpaceResult<()> {
        let changed = self.conn.execute(
            "UPDATE spaces SET vault_path = ?1, updated_at = ?2 WHERE space_id = ?3",
            params![vault_path, updated_at, space_id],
        )?;
        if changed == 0 {
            return Err(MindSpaceError::NotFound(format!("space {space_id}")));
        }
        Ok(())
    }

    pub fn bind_workspace(&self, workspace_key: &str, space_id: &str) -> MindSpaceResult<()> {
        self.conn.execute(
            "INSERT INTO space_workspaces(workspace_key, space_id) VALUES (?1, ?2) \
             ON CONFLICT(workspace_key) DO UPDATE SET space_id = excluded.space_id",
            params![workspace_key, space_id],
        )?;
        Ok(())
    }

    pub fn find_space_by_workspace(&self, workspace_key: &str) -> MindSpaceResult<Option<Space>> {
        let space_id: Option<String> = self
            .conn
            .query_row(
                "SELECT space_id FROM space_workspaces WHERE workspace_key = ?1",
                params![workspace_key],
                |row| row.get(0),
            )
            .optional()?;
        match space_id {
            Some(space_id) => self.get_space(&space_id),
            None => Ok(None),
        }
    }

    pub fn insert_access_policy(
        &self,
        created_at: &str,
        policy: &AccessPolicy,
    ) -> MindSpaceResult<()> {
        policy.validate()?;
        self.conn.execute(
            "INSERT OR REPLACE INTO access_policies(policy_id, space_id, policy_json, created_at) \
             VALUES (?1, ?2, ?3, ?4)",
            params![
                policy.policy_id,
                policy.space_id,
                to_json(policy)?,
                created_at
            ],
        )?;
        Ok(())
    }

    pub fn get_access_policy(&self, policy_id: &str) -> MindSpaceResult<Option<AccessPolicy>> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT policy_json FROM access_policies WHERE policy_id = ?1",
                params![policy_id],
                |row| row.get(0),
            )
            .optional()?;
        match json {
            Some(json) => Ok(Some(from_json(&json, "access_policy")?)),
            None => Ok(None),
        }
    }

    // ---- Nodes ----

    pub fn insert_node(&self, node: &Node) -> MindSpaceResult<()> {
        node.validate()?;
        let result = self.conn.execute(
            "INSERT INTO nodes(node_id, space_id, tenant_id, principal_id, owner_id, project_id, \
             node_type, title, status, path, content_hash, current_revision_id, created_at, updated_at, \
             valid_from, valid_until, trust, source_ids_json, tags_json, aliases_json, memberships_json) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
            params![
                node.node_id,
                node.space_id,
                node.tenant_id,
                node.principal_id,
                node.owner_id,
                node.project_id,
                node.node_type,
                node.title,
                node.status.as_str(),
                node.path,
                node.content_hash,
                node.current_revision_id,
                node.created_at,
                node.updated_at,
                node.valid_from,
                node.valid_until,
                node.trust.as_str(),
                to_json(&node.source_ids)?,
                to_json(&node.tags)?,
                to_json(&node.aliases)?,
                to_json(&node.memberships)?,
            ],
        );
        match result {
            Ok(_) => Ok(()),
            Err(rusqlite::Error::SqliteFailure(error, _))
                if error.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                Err(MindSpaceError::Conflict(format!(
                    "node id or path already exists: {} {}",
                    node.node_id, node.path
                )))
            }
            Err(error) => Err(MindSpaceError::StateDb(error)),
        }
    }

    pub fn update_node(&self, node: &Node) -> MindSpaceResult<()> {
        node.validate()?;
        let changed = self.conn.execute(
            "UPDATE nodes SET node_type=?1, title=?2, status=?3, path=?4, content_hash=?5, \
             current_revision_id=?6, updated_at=?7, valid_from=?8, valid_until=?9, trust=?10, \
             source_ids_json=?11, tags_json=?12, aliases_json=?13, memberships_json=?14 \
             WHERE node_id=?15 AND space_id=?16",
            params![
                node.node_type,
                node.title,
                node.status.as_str(),
                node.path,
                node.content_hash,
                node.current_revision_id,
                node.updated_at,
                node.valid_from,
                node.valid_until,
                node.trust.as_str(),
                to_json(&node.source_ids)?,
                to_json(&node.tags)?,
                to_json(&node.aliases)?,
                to_json(&node.memberships)?,
                node.node_id,
                node.space_id,
            ],
        )?;
        if changed == 0 {
            return Err(MindSpaceError::NotFound(format!("node {}", node.node_id)));
        }
        Ok(())
    }

    /// Rewrite node paths whose first path segment matches a migrated
    /// top-level directory mapping. Used only by the explicit, preflighted
    /// layout migration; node IDs, revisions and relations are untouched.
    pub fn rename_top_level_paths(
        &self,
        space_id: &str,
        mappings: &[(String, String)],
        changed_at: &str,
    ) -> MindSpaceResult<usize> {
        if mappings.is_empty() {
            return Ok(0);
        }
        let tx = self.begin_immediate()?;
        let mut updated = 0usize;
        for (old, new) in mappings {
            let old_slash = format!("{old}/");
            let affected = {
                let mut stmt = tx.prepare(
                    "SELECT node_id, path FROM nodes WHERE space_id = ?1 AND \
                     (path = ?2 OR substr(path, 1, length(?3)) = ?3)",
                )?;
                stmt.query_map(params![space_id, old, old_slash], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<Result<Vec<_>, _>>()?
            };
            for (node_id, path) in affected {
                let next = if path == *old {
                    new.clone()
                } else {
                    format!("{new}{}", &path[old.len()..])
                };
                tx.execute(
                    "UPDATE nodes SET path = ?1 WHERE space_id = ?2 AND node_id = ?3",
                    params![next, space_id, node_id],
                )?;
                tx.execute(
                    "INSERT INTO path_history(space_id, node_id, old_path, new_path, changed_at, reason) \
                     VALUES (?1, ?2, ?3, ?4, ?5, 'layout_migration')",
                    params![space_id, node_id, path, next, changed_at],
                )?;
                updated += 1;
            }
        }
        tx.commit()?;
        Ok(updated)
    }

    pub fn get_node(&self, space_id: &str, node_id: &str) -> MindSpaceResult<Option<Node>> {
        let sql = format!("{NODE_SELECT} WHERE node_id = ?1 AND space_id = ?2");
        Ok(self
            .conn
            .prepare_cached(&sql)?
            .query_row(params![node_id, space_id], node_from_row)
            .optional()?)
    }

    /// Stream the minimal projection for recency fallback. Only selected
    /// notes have their complete metadata and JSON fields materialized.
    pub(crate) fn recent_active(
        &self,
        space_id: &str,
        limit: usize,
        accept: impl Fn(&str) -> bool,
    ) -> MindSpaceResult<Vec<Node>> {
        let mut stmt = self.conn.prepare(
            "SELECT node_id, path FROM nodes WHERE space_id = ?1 AND status = 'active' \
             AND (valid_from IS NULL OR valid_from = '' OR valid_from <= ?2) \
             AND (valid_until IS NULL OR valid_until = '' OR valid_until > ?2) \
             ORDER BY updated_at DESC, path",
        )?;
        let mut rows = stmt.query(params![space_id, crate::model::now_utc_rfc3339()])?;
        let mut found = Vec::new();
        while found.len() < limit
            && let Some(row) = rows.next()?
        {
            let path: String = row.get(1)?;
            if accept(&path)
                && let Some(node) = self.get_node(space_id, &row.get::<_, String>(0)?)?
            {
                found.push(node);
            }
        }
        Ok(found)
    }

    /// Read only the authoritative fields needed to validate a batch of index hits.
    pub(crate) fn search_node_versions(
        &self,
        space_id: &str,
        ids: &[&str],
    ) -> MindSpaceResult<std::collections::HashMap<String, (String, String)>> {
        // Keep the small batch outermost. Otherwise SQLite can choose the
        // space/status index and scan the whole Space for each batch.
        let mut stmt = self.conn.prepare_cached(
            "SELECT n.node_id, n.path, n.content_hash FROM json_each(?2) AS batch \
             CROSS JOIN nodes n ON n.node_id = batch.value \
             WHERE n.space_id = ?1 AND n.status != 'deleted'",
        )?;
        Ok(stmt
            .query_map(params![space_id, to_json(ids)?], |row| {
                Ok((row.get(0)?, (row.get(1)?, row.get(2)?)))
            })?
            .collect::<Result<_, _>>()?)
    }

    pub fn get_node_by_path(&self, space_id: &str, path: &str) -> MindSpaceResult<Option<Node>> {
        Ok(self
            .conn
            .query_row(
                &format!("{NODE_SELECT} WHERE space_id = ?1 AND path = ?2"),
                params![space_id, path],
                node_from_row,
            )
            .optional()?)
    }

    /// Whether the Space holds any historical memory note (superseded,
    /// archived or expired). Used to expose the read-only history search tool
    /// only when there is history to read; fresh sessions pay no schema cost.
    pub fn has_memory_history(&self, space_id: &str) -> MindSpaceResult<bool> {
        let exists: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM nodes WHERE space_id = ?1 AND node_type = 'memory' \
                 AND status IN ('superseded', 'archived', 'expired') LIMIT 1",
                params![space_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(exists.is_some())
    }

    /// Scoped SQL query for `06-Memory/` nodes filtered by status directly in
    /// SQLite so `build_core_memory` and `list_memory_nodes` never full-scan
    /// non-memory knowledge or deleted/archived Vault nodes (V17 / M09).
    pub fn list_memory_nodes_sql(
        &self,
        space_id: &str,
        states: Option<&[NodeStatus]>,
    ) -> MindSpaceResult<Vec<Node>> {
        let mut sql = format!(
            "{NODE_SELECT} WHERE space_id = ?1 AND path LIKE '06-Memory/%'"
        );
        let mut bind: Vec<rusqlite::types::Value> = vec![space_id.to_owned().into()];
        if let Some(statuses) = states {
            if statuses.is_empty() {
                return Ok(Vec::new());
            }
            let placeholders = vec!["?"; statuses.len()].join(", ");
            sql.push_str(&format!(" AND status IN ({placeholders})"));
            for status in statuses {
                bind.push(status.as_str().to_owned().into());
            }
        }
        sql.push_str(" ORDER BY path, node_id");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(bind), node_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_nodes(&self, space_id: &str, include_deleted: bool) -> MindSpaceResult<Vec<Node>> {
        let sql = if include_deleted {
            format!("{NODE_SELECT} WHERE space_id = ?1 ORDER BY path, node_id")
        } else {
            format!(
                "{NODE_SELECT} WHERE space_id = ?1 AND status != 'deleted' ORDER BY path, node_id"
            )
        };
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params![space_id], node_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn delete_node(&self, space_id: &str, node_id: &str) -> MindSpaceResult<bool> {
        let changed = self.conn.execute(
            "DELETE FROM nodes WHERE space_id = ?1 AND node_id = ?2",
            params![space_id, node_id],
        )?;
        Ok(changed > 0)
    }

    // ---- Relations ----

    pub fn upsert_relation(&self, relation: &Relation) -> MindSpaceResult<()> {
        relation.validate()?;
        relation_upsert_conn(&self.conn, relation)
    }

    pub fn get_relation(
        &self,
        space_id: &str,
        relation_id: &str,
    ) -> MindSpaceResult<Option<Relation>> {
        Ok(self
            .conn
            .query_row(
                &format!("{RELATION_SELECT} WHERE relation_id = ?1 AND space_id = ?2"),
                params![relation_id, space_id],
                relation_from_row,
            )
            .optional()?)
    }

    pub fn list_relations(&self, space_id: &str) -> MindSpaceResult<Vec<Relation>> {
        let mut stmt = self.conn.prepare(&format!(
            "{RELATION_SELECT} WHERE space_id = ?1 ORDER BY relation_id"
        ))?;
        let rows = stmt
            .query_map(params![space_id], relation_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn live_relations_for_node(
        &self,
        space_id: &str,
        node_id: &str,
        limit: u32,
    ) -> MindSpaceResult<Vec<Relation>> {
        let mut stmt = self.conn.prepare(&format!(
            "{RELATION_SELECT} WHERE space_id = ?1 AND status != 'deleted'
             AND (from_node_id = ?2 OR to_node_id = ?2) ORDER BY relation_id LIMIT ?3"
        ))?;
        let rows = stmt
            .query_map(params![space_id, node_id, limit], relation_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn replace_relations_for_node(
        &self,
        space_id: &str,
        node_id: &str,
        relations: &[Relation],
    ) -> MindSpaceResult<()> {
        let tx = self.begin_immediate()?;
        relation_replace_for_node_conn(&tx, space_id, node_id, relations)?;
        tx.commit()?;
        Ok(())
    }

    // ---- Sources ----

    pub fn insert_source(&self, source: &Source) -> MindSpaceResult<()> {
        source.validate()?;
        self.conn.execute(
            "INSERT OR REPLACE INTO sources(source_id, space_id, kind, locator_json, content_hash, \
             artifact_ref, captured_at, evidence_level, verification_note, status) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                source.source_id,
                source.space_id,
                source.kind.as_str(),
                to_json(&source.locator)?,
                source.content_hash,
                source.artifact_ref,
                source.captured_at,
                source.evidence_level.as_str(),
                source.verification_note,
                source.status.as_str(),
            ],
        )?;
        Ok(())
    }

    pub fn get_source(&self, space_id: &str, source_id: &str) -> MindSpaceResult<Option<Source>> {
        Ok(self
            .conn
            .query_row(
                "SELECT source_id, space_id, kind, locator_json, content_hash, artifact_ref, \
                 captured_at, evidence_level, verification_note, status \
                 FROM sources WHERE source_id = ?1 AND space_id = ?2",
                params![source_id, space_id],
                |row| {
                    let locator: String = row.get(3)?;
                    let locator: serde_json::Value =
                        serde_json::from_str(&locator).map_err(|error| {
                            rusqlite::Error::InvalidParameterName(format!(
                                "source locator JSON: {error}"
                            ))
                        })?;
                    Ok(Source {
                        schema_version: 1,
                        source_id: row.get(0)?,
                        space_id: row.get(1)?,
                        kind: parse_enum(row.get(2)?, SourceKind::parse, "source kind")?,
                        locator,
                        content_hash: row.get(4)?,
                        artifact_ref: row.get(5)?,
                        captured_at: row.get(6)?,
                        evidence_level: parse_enum(
                            row.get(7)?,
                            EvidenceLevel::parse,
                            "evidence level",
                        )?,
                        verification_note: row.get(8)?,
                        status: parse_enum(row.get(9)?, SourceStatus::parse, "source status")?,
                    })
                },
            )
            .optional()?)
    }

    // ---- Revisions ----

    pub fn insert_revision(&self, revision: &Revision) -> MindSpaceResult<()> {
        revision.validate()?;
        revision_insert_conn(&self.conn, revision)
    }

    pub fn get_revision(
        &self,
        space_id: &str,
        revision_id: &str,
    ) -> MindSpaceResult<Option<Revision>> {
        Ok(self
            .conn
            .query_row(
                &format!("{REVISION_SELECT} WHERE revision_id = ?1 AND space_id = ?2"),
                params![revision_id, space_id],
                revision_from_row,
            )
            .optional()?)
    }

    pub fn list_revisions_for_node(
        &self,
        space_id: &str,
        node_id: &str,
    ) -> MindSpaceResult<Vec<Revision>> {
        let mut stmt = self.conn.prepare(&format!(
            "{REVISION_SELECT} WHERE space_id = ?1 AND node_id = ?2 ORDER BY created_at, revision_id"
        ))?;
        let rows = stmt
            .query_map(params![space_id, node_id], revision_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_revisions(&self, space_id: &str) -> MindSpaceResult<Vec<Revision>> {
        let mut stmt = self.conn.prepare(&format!(
            "{REVISION_SELECT} WHERE space_id = ?1 ORDER BY created_at, revision_id"
        ))?;
        let rows = stmt
            .query_map(params![space_id], revision_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn delete_revisions_for_node(
        &self,
        space_id: &str,
        node_id: &str,
    ) -> MindSpaceResult<Vec<String>> {
        let revisions = self.list_revisions_for_node(space_id, node_id)?;
        self.conn.execute(
            "DELETE FROM revisions WHERE space_id = ?1 AND node_id = ?2",
            params![space_id, node_id],
        )?;
        Ok(revisions
            .into_iter()
            .map(|revision| revision.content_hash)
            .collect())
    }

    pub fn blob_reference_count(&self, hash: &str) -> MindSpaceResult<i64> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM revisions WHERE content_hash = ?1",
            params![hash],
            |row| row.get(0),
        )?;
        Ok(count)
    }

    // ---- Observations ----

    pub fn insert_observation(&self, observation: &Observation) -> MindSpaceResult<()> {
        observation.validate()?;
        self.conn.execute(
            "INSERT OR REPLACE INTO observations(observation_id, space_id, source_id, kind, statement, \
             body, topic_hint, keywords_json, aliases_json, status, content_hash, created_at, \
             consumed_by_operation, origin_json) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                observation.observation_id,
                observation.space_id,
                observation.source_id,
                observation.kind.as_str(),
                observation.statement,
                observation.body,
                observation.topic_hint,
                to_json(&observation.keywords)?,
                to_json(&observation.aliases)?,
                observation.status.as_str(),
                observation.content_hash,
                observation.created_at,
                observation.consumed_by_operation,
                to_json(&observation.origin)?,
            ],
        )?;
        Ok(())
    }

    pub fn get_observation(
        &self,
        space_id: &str,
        observation_id: &str,
    ) -> MindSpaceResult<Option<Observation>> {
        Ok(self
            .conn
            .query_row(
                "SELECT observation_id, space_id, source_id, kind, statement, body, topic_hint, \
                 keywords_json, aliases_json, status, content_hash, created_at, \
                 consumed_by_operation, origin_json \
                 FROM observations WHERE observation_id = ?1 AND space_id = ?2",
                params![observation_id, space_id],
                |row| {
                    Ok(Observation {
                        schema_version: 1,
                        observation_id: row.get(0)?,
                        space_id: row.get(1)?,
                        source_id: row.get(2)?,
                        kind: parse_enum(
                            row.get(3)?,
                            |value| match value {
                                "user" => Ok(ObservationKind::User),
                                "feedback" => Ok(ObservationKind::Feedback),
                                "project" => Ok(ObservationKind::Project),
                                "reference" => Ok(ObservationKind::Reference),
                                other => Err(MindSpaceError::InvalidModel(format!(
                                    "unknown observation kind: {other}"
                                ))),
                            },
                            "observation kind",
                        )?,
                        statement: row.get(4)?,
                        body: row.get(5)?,
                        topic_hint: row.get(6)?,
                        keywords: from_row_json(row.get(7)?, "keywords")?,
                        aliases: from_row_json(row.get(8)?, "aliases")?,
                        status: parse_enum(
                            row.get(9)?,
                            ObservationStatus::parse,
                            "observation status",
                        )?,
                        content_hash: row.get(10)?,
                        created_at: row.get(11)?,
                        consumed_by_operation: row.get(12)?,
                        origin: from_row_json(row.get(13)?, "origin")?,
                    })
                },
            )
            .optional()?)
    }

    /// Remove residual SQLite observation rows matching a forgotten target
    /// (`source_id`, `content_hash`) so managed forget leaves zero plaintext
    /// observation copies behind (V06 / V12 / M02).
    pub fn delete_observations_matching_forget(
        &self,
        space_id: &str,
        source_id: Option<&str>,
        content_hash: &str,
    ) -> MindSpaceResult<usize> {
        let mut deleted = 0usize;
        if let Some(sid) = source_id {
            deleted += self.conn.execute(
                "DELETE FROM observations WHERE space_id = ?1 AND source_id = ?2",
                rusqlite::params![space_id, sid],
            )?;
        }
        deleted += self.conn.execute(
            "DELETE FROM observations WHERE space_id = ?1 AND content_hash = ?2",
            rusqlite::params![space_id, content_hash],
        )?;
        Ok(deleted)
    }

    /// Purge any residual SQLite observation row whose statement or body
    /// matches a recorded `normalized_text` forget suppression fingerprint.
    pub fn purge_suppressed_observations(&self, space_id: &str) -> MindSpaceResult<usize> {
        let rows = self.list_observations(space_id, None)?;
        let mut deleted = 0usize;
        for obs in rows {
            let suppressed_stmt =
                crate::forget::is_text_suppressed(self, space_id, &obs.statement)?;
            let suppressed_body = obs
                .body
                .as_deref()
                .map(|b| crate::forget::is_text_suppressed(self, space_id, b))
                .transpose()?
                .unwrap_or(false);
            let suppressed_src = obs
                .source_id
                .as_deref()
                .map(|sid| self.is_fingerprint_suppressed(space_id, "source_id", sid))
                .transpose()?
                .unwrap_or(false);
            let suppressed_hash =
                self.is_fingerprint_suppressed(space_id, "content_hash", &obs.content_hash)?;
            if suppressed_stmt || suppressed_body || suppressed_src || suppressed_hash {
                deleted += self.conn.execute(
                    "DELETE FROM observations WHERE space_id = ?1 AND observation_id = ?2",
                    rusqlite::params![space_id, obs.observation_id],
                )?;
            }
        }
        Ok(deleted)
    }

    /// List Observations for inspection and bounded recall diagnostics.
    pub fn list_observations(
        &self,
        space_id: &str,
        status: Option<ObservationStatus>,
    ) -> MindSpaceResult<Vec<Observation>> {
        let mut observations = Vec::new();
        let mut statement = self.conn.prepare(
            "SELECT observation_id, space_id, source_id, kind, statement, body, topic_hint, \
             keywords_json, aliases_json, status, content_hash, created_at, \
             consumed_by_operation, origin_json \
             FROM observations WHERE space_id = ?1 ORDER BY created_at, observation_id",
        )?;
        let rows = statement.query_map(params![space_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, String>(10)?,
                row.get::<_, String>(11)?,
                row.get::<_, Option<String>>(12)?,
                row.get::<_, String>(13)?,
            ))
        })?;
        for row in rows {
            let (
                observation_id,
                space_id,
                source_id,
                kind_raw,
                text,
                body,
                topic_hint,
                keywords_json,
                aliases_json,
                status_raw,
                content_hash,
                created_at,
                consumed_by_operation,
                origin_json,
            ) = row?;
            let kind = match kind_raw.as_str() {
                "user" => ObservationKind::User,
                "feedback" => ObservationKind::Feedback,
                "project" => ObservationKind::Project,
                "reference" => ObservationKind::Reference,
                other => {
                    return Err(MindSpaceError::InvalidModel(format!(
                        "unknown observation kind: {other}"
                    )));
                }
            };
            let observation_status = ObservationStatus::parse(&status_raw)?;
            if status.is_some_and(|wanted| wanted != observation_status) {
                continue;
            }
            observations.push(Observation {
                schema_version: 1,
                observation_id,
                space_id,
                source_id,
                kind,
                statement: text,
                body,
                topic_hint,
                keywords: serde_json::from_str(&keywords_json).map_err(|error| {
                    MindSpaceError::InvalidModel(format!("keywords JSON: {error}"))
                })?,
                aliases: serde_json::from_str(&aliases_json).map_err(|error| {
                    MindSpaceError::InvalidModel(format!("aliases JSON: {error}"))
                })?,
                status: observation_status,
                content_hash,
                created_at,
                consumed_by_operation,
                origin: serde_json::from_str(&origin_json).map_err(|error| {
                    MindSpaceError::InvalidModel(format!("origin JSON: {error}"))
                })?,
            });
        }
        Ok(observations)
    }

    // ---- Proposals ----

    pub fn insert_proposal(&self, proposal: &Proposal) -> MindSpaceResult<()> {
        proposal.validate()?;
        proposal_insert_conn(&self.conn, proposal)
    }

    pub fn get_proposal(
        &self,
        space_id: &str,
        proposal_id: &str,
    ) -> MindSpaceResult<Option<Proposal>> {
        Ok(self
            .conn
            .query_row(
                &format!("{PROPOSAL_SELECT} WHERE proposal_id = ?1 AND space_id = ?2"),
                params![proposal_id, space_id],
                proposal_from_row,
            )
            .optional()?)
    }

    pub fn find_proposal_by_operation(
        &self,
        space_id: &str,
        operation_id: &str,
    ) -> MindSpaceResult<Option<Proposal>> {
        let proposal_id: Option<String> = self
            .conn
            .query_row(
                "SELECT proposal_id FROM proposal_operations
                 WHERE space_id = ?1 AND operation_id = ?2",
                params![space_id, operation_id],
                |row| row.get(0),
            )
            .optional()?;
        match proposal_id {
            Some(proposal_id) => self.get_proposal(space_id, &proposal_id),
            None => Ok(None),
        }
    }

    pub fn list_proposals(
        &self,
        space_id: &str,
        state: Option<ProposalState>,
    ) -> MindSpaceResult<Vec<Proposal>> {
        let mut proposals = Vec::new();
        match state {
            Some(state) => {
                let mut stmt = self.conn.prepare(&format!(
                    "{PROPOSAL_SELECT} WHERE space_id = ?1 AND state = ?2 ORDER BY created_at, proposal_id"
                ))?;
                for row in stmt.query_map(params![space_id, state.as_str()], proposal_from_row)? {
                    proposals.push(row?);
                }
            }
            None => {
                let mut stmt = self.conn.prepare(&format!(
                    "{PROPOSAL_SELECT} WHERE space_id = ?1 ORDER BY created_at, proposal_id"
                ))?;
                for row in stmt.query_map(params![space_id], proposal_from_row)? {
                    proposals.push(row?);
                }
            }
        }
        Ok(proposals)
    }

    pub fn update_proposal(&self, proposal: &Proposal) -> MindSpaceResult<()> {
        proposal.validate()?;
        proposal_update_conn(&self.conn, proposal)
    }

    pub fn append_proposal_event(
        &self,
        proposal_id: &str,
        action: &str,
        actor: Option<&str>,
        at: &str,
        detail: Option<&serde_json::Value>,
    ) -> MindSpaceResult<()> {
        self.conn.execute(
            "INSERT INTO proposal_events(proposal_id, action, actor, at, detail_json) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                proposal_id,
                action,
                actor,
                at,
                detail.map(to_json).transpose()?
            ],
        )?;
        Ok(())
    }

    pub fn list_proposal_events(&self, proposal_id: &str) -> MindSpaceResult<Vec<ProposalEvent>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, proposal_id, action, actor, at, detail_json FROM proposal_events \
             WHERE proposal_id = ?1 ORDER BY id",
        )?;
        let rows = stmt
            .query_map(params![proposal_id], |row| {
                let detail: Option<String> = row.get(5)?;
                let detail = match detail {
                    Some(text) => Some(serde_json::from_str(&text).map_err(|error| {
                        rusqlite::Error::InvalidParameterName(format!("event detail JSON: {error}"))
                    })?),
                    None => None,
                };
                Ok(ProposalEvent {
                    id: row.get(0)?,
                    proposal_id: row.get(1)?,
                    action: row.get(2)?,
                    actor: row.get(3)?,
                    at: row.get(4)?,
                    detail,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn record_audit(
        &self,
        space_id: Option<&str>,
        actor: Option<&str>,
        action: &str,
        target_kind: Option<&str>,
        target_id: Option<&str>,
        detail: Option<&serde_json::Value>,
        created_at: &str,
    ) -> MindSpaceResult<()> {
        self.conn.execute(
            "INSERT INTO audit_log(space_id, actor, action, target_kind, target_id, detail_json, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                space_id,
                actor,
                action,
                target_kind,
                target_id,
                detail.map(to_json).transpose()?,
                created_at
            ],
        )?;
        Ok(())
    }

    pub fn is_suppressed(
        &self,
        space_id: &str,
        suppression_key: &str,
        evidence_fingerprint: &str,
    ) -> MindSpaceResult<bool> {
        let exists: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM rejected_suppressions WHERE space_id = ?1 AND suppression_key = ?2 \
                 AND evidence_fingerprint = ?3",
                params![space_id, suppression_key, evidence_fingerprint],
                |row| row.get(0),
            )
            .optional()?;
        Ok(exists.is_some())
    }

    pub fn record_rejection_suppression(
        &self,
        space_id: &str,
        suppression_key: &str,
        evidence_fingerprint: &str,
        proposal_id: &str,
        reason: Option<&str>,
        rejected_at: &str,
    ) -> MindSpaceResult<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO rejected_suppressions(space_id, suppression_key, \
             evidence_fingerprint, proposal_id, reason, rejected_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                space_id,
                suppression_key,
                evidence_fingerprint,
                proposal_id,
                reason,
                rejected_at
            ],
        )?;
        Ok(())
    }

    pub fn set_suppression_override(
        &self,
        space_id: &str,
        suppression_key: &str,
        actor: &str,
        at: &str,
    ) -> MindSpaceResult<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO suppression_overrides(space_id, suppression_key, actor, overridden_at) \
             VALUES (?1, ?2, ?3, ?4)",
            params![space_id, suppression_key, actor, at],
        )?;
        Ok(())
    }

    pub fn has_suppression_override(
        &self,
        space_id: &str,
        suppression_key: &str,
    ) -> MindSpaceResult<bool> {
        let exists: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM suppression_overrides WHERE space_id = ?1 AND suppression_key = ?2",
                params![space_id, suppression_key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(exists.is_some())
    }

    // ---- Tombstones and suppression ----

    pub fn insert_tombstone(&self, tombstone: &Tombstone) -> MindSpaceResult<()> {
        self.conn.execute(
            "INSERT INTO tombstones(tombstone_id, space_id, target_kind, target_id, target_path, \
             content_hash, reason, purge_revisions, status, purge_blobs_json, detail_json, \
             created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                tombstone.tombstone_id,
                tombstone.space_id,
                tombstone.target_kind,
                tombstone.target_id,
                tombstone.target_path,
                tombstone.content_hash,
                tombstone.reason,
                i64::from(tombstone.purge_revisions),
                tombstone.status,
                to_json(&tombstone.purge_blobs)?,
                tombstone.detail.as_ref().map(to_json).transpose()?,
                tombstone.created_at,
                tombstone.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_tombstone(
        &self,
        space_id: &str,
        tombstone_id: &str,
    ) -> MindSpaceResult<Option<Tombstone>> {
        Ok(self
            .conn
            .query_row(
                &format!("{TOMBSTONE_SELECT} WHERE tombstone_id = ?1 AND space_id = ?2"),
                params![tombstone_id, space_id],
                tombstone_from_row,
            )
            .optional()?)
    }

    pub fn find_tombstone_by_target(
        &self,
        space_id: &str,
        target_kind: &str,
        target_id: &str,
    ) -> MindSpaceResult<Option<Tombstone>> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "{TOMBSTONE_SELECT} WHERE space_id = ?1 AND target_kind = ?2 AND target_id = ?3 \
                     ORDER BY created_at DESC, tombstone_id DESC LIMIT 1"
                ),
                params![space_id, target_kind, target_id],
                tombstone_from_row,
            )
            .optional()?)
    }

    pub fn find_tombstone_by_path(
        &self,
        space_id: &str,
        path: &str,
    ) -> MindSpaceResult<Option<Tombstone>> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "{TOMBSTONE_SELECT} WHERE space_id = ?1 AND target_path = ?2 \
                     ORDER BY created_at DESC, tombstone_id DESC LIMIT 1"
                ),
                params![space_id, path],
                tombstone_from_row,
            )
            .optional()?)
    }

    pub fn list_tombstones(&self, space_id: &str) -> MindSpaceResult<Vec<Tombstone>> {
        let mut stmt = self.conn.prepare(&format!(
            "{TOMBSTONE_SELECT} WHERE space_id = ?1 ORDER BY created_at, tombstone_id"
        ))?;
        let rows = stmt
            .query_map(params![space_id], tombstone_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_pending_tombstones(&self, space_id: &str) -> MindSpaceResult<Vec<Tombstone>> {
        let mut stmt = self.conn.prepare(&format!(
            "{TOMBSTONE_SELECT} WHERE space_id = ?1 AND status = 'pending' ORDER BY created_at, tombstone_id"
        ))?;
        let rows = stmt
            .query_map(params![space_id], tombstone_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn update_tombstone_status(
        &self,
        space_id: &str,
        tombstone_id: &str,
        status: &str,
        detail: Option<&serde_json::Value>,
        updated_at: &str,
    ) -> MindSpaceResult<()> {
        self.conn.execute(
            "UPDATE tombstones SET status = ?1, detail_json = COALESCE(?2, detail_json), \
             updated_at = ?3 WHERE space_id = ?4 AND tombstone_id = ?5",
            params![
                status,
                detail.map(to_json).transpose()?,
                updated_at,
                space_id,
                tombstone_id
            ],
        )?;
        Ok(())
    }

    pub fn add_suppressed_fingerprint(
        &self,
        space_id: &str,
        kind: &str,
        fingerprint: &str,
        tombstone_id: &str,
        created_at: &str,
    ) -> MindSpaceResult<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO suppressed_fingerprints(space_id, kind, fingerprint, tombstone_id, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![space_id, kind, fingerprint, tombstone_id, created_at],
        )?;
        Ok(())
    }

    pub fn is_fingerprint_suppressed(
        &self,
        space_id: &str,
        kind: &str,
        fingerprint: &str,
    ) -> MindSpaceResult<bool> {
        let exists: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM suppressed_fingerprints WHERE space_id = ?1 AND kind = ?2 AND fingerprint = ?3",
                params![space_id, kind, fingerprint],
                |row| row.get(0),
            )
            .optional()?;
        Ok(exists.is_some())
    }

    pub fn insert_quarantine(
        &self,
        space_id: &str,
        tombstone_id: &str,
        path: Option<&str>,
        expected_hash: &str,
        observed_hash: Option<&str>,
        detail: &str,
        created_at: &str,
    ) -> MindSpaceResult<()> {
        self.conn.execute(
            "INSERT INTO quarantine_records(space_id, tombstone_id, path, expected_hash, observed_hash, \
             detail, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                space_id,
                tombstone_id,
                path,
                expected_hash,
                observed_hash,
                detail,
                created_at
            ],
        )?;
        Ok(())
    }

    pub fn list_quarantine(&self, space_id: &str) -> MindSpaceResult<Vec<QuarantineRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, space_id, tombstone_id, path, expected_hash, observed_hash, detail, created_at \
             FROM quarantine_records WHERE space_id = ?1 ORDER BY id",
        )?;
        let rows = stmt
            .query_map(params![space_id], |row| {
                Ok(QuarantineRecord {
                    id: row.get(0)?,
                    space_id: row.get(1)?,
                    tombstone_id: row.get(2)?,
                    path: row.get(3)?,
                    expected_hash: row.get(4)?,
                    observed_hash: row.get(5)?,
                    detail: row.get(6)?,
                    created_at: row.get(7)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    // ---- Commit intents ----

    pub fn insert_commit_intent(&self, intent: &CommitIntent) -> MindSpaceResult<()> {
        self.conn.execute(
            "INSERT INTO commit_intents(intent_id, space_id, proposal_id, node_id, target_path, \
             base_hash, new_hash, candidate_blob, temp_path, lease_generation, phase, payload_json, \
             created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                intent.intent_id,
                intent.space_id,
                intent.proposal_id,
                intent.node_id,
                intent.target_path,
                intent.base_hash,
                intent.new_hash,
                intent.candidate_blob,
                intent.temp_path,
                intent.lease_generation as i64,
                intent.phase,
                intent.payload_json,
                intent.created_at,
                intent.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn update_commit_intent(&self, intent: &CommitIntent) -> MindSpaceResult<()> {
        self.conn.execute(
            "UPDATE commit_intents SET temp_path = ?1, phase = ?2, updated_at = ?3 \
             WHERE intent_id = ?4",
            params![
                intent.temp_path,
                intent.phase,
                intent.updated_at,
                intent.intent_id
            ],
        )?;
        Ok(())
    }

    pub fn get_commit_intent(&self, intent_id: &str) -> MindSpaceResult<Option<CommitIntent>> {
        Ok(self
            .conn
            .query_row(
                &format!("{INTENT_SELECT} WHERE intent_id = ?1"),
                params![intent_id],
                intent_from_row,
            )
            .optional()?)
    }

    pub(crate) fn requires_full_reconcile(&self, space_id: &str) -> MindSpaceResult<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM commit_intents WHERE space_id = ?1 AND phase IN ('prepared','exchanged','critical'))
              OR EXISTS(SELECT 1 FROM tombstones WHERE space_id = ?1 AND status = 'pending')
              OR EXISTS(SELECT 1 FROM pending_adoptions WHERE space_id = ?1)
              OR EXISTS(SELECT 1 FROM vault_issues WHERE space_id = ?1)
              OR EXISTS(SELECT 1 FROM identity_conflicts WHERE space_id = ?1)",
            params![space_id],
            |row| row.get(0),
        )?)
    }

    pub fn list_commit_intents(
        &self,
        space_id: &str,
        phases: &[&str],
    ) -> MindSpaceResult<Vec<CommitIntent>> {
        let mut stmt = self.conn.prepare(&format!(
            "{INTENT_SELECT} WHERE space_id = ?1 ORDER BY created_at, intent_id"
        ))?;
        let rows = stmt
            .query_map(params![space_id], intent_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows
            .into_iter()
            .filter(|intent| phases.is_empty() || phases.contains(&intent.phase.as_str()))
            .collect())
    }

    // ---- Scope locks ----

    pub fn acquire_scope_lease(
        &self,
        scope_key: &str,
        owner: &str,
        now: i64,
        duration: Duration,
    ) -> MindSpaceResult<ScopeLease> {
        let tx = self.begin_immediate()?;
        let row: Option<(Option<String>, i64, Option<i64>)> = tx
            .query_row(
                "SELECT owner, generation, expires_at FROM scope_locks WHERE scope_key = ?1",
                params![scope_key],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let (current_owner, generation, expires_at) = row.unwrap_or((None, 0, None));
        if lease_is_active(current_owner.as_deref(), expires_at, now) {
            return Err(MindSpaceError::Busy(format!(
                "scope {scope_key} is leased by {}",
                current_owner.unwrap_or_default()
            )));
        }
        let next_generation = generation.saturating_add(1) as u64;
        let expires_at = now.saturating_add(duration.as_secs() as i64);
        tx.execute(
            "INSERT INTO scope_locks(scope_key, owner, generation, expires_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT(scope_key) DO UPDATE SET owner = excluded.owner, \
             generation = excluded.generation, expires_at = excluded.expires_at, \
             updated_at = excluded.updated_at",
            params![scope_key, owner, next_generation as i64, expires_at, now],
        )?;
        tx.commit()?;
        Ok(ScopeLease {
            scope_key: scope_key.to_owned(),
            owner: owner.to_owned(),
            generation: next_generation,
            expires_at,
        })
    }

    pub fn validate_scope_lease(
        &self,
        scope_key: &str,
        owner: &str,
        generation: u64,
        now: i64,
    ) -> MindSpaceResult<bool> {
        let row: Option<(Option<String>, i64, Option<i64>)> = self
            .conn
            .query_row(
                "SELECT owner, generation, expires_at FROM scope_locks WHERE scope_key = ?1",
                params![scope_key],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((current_owner, current_generation, expires_at)) = row else {
            return Ok(false);
        };
        Ok(current_owner.as_deref() == Some(owner)
            && current_generation as u64 == generation
            && lease_is_active(current_owner.as_deref(), expires_at, now))
    }

    /// Renew an active scope lease only if the caller still owns the exact
    /// fencing `generation` (S03.5 stale-owner & ABA protection).
    pub fn renew_scope_lease(
        &self,
        scope_key: &str,
        owner: &str,
        generation: u64,
        now: i64,
        duration: Duration,
    ) -> MindSpaceResult<bool> {
        let expires_at = now.saturating_add(duration.as_secs() as i64);
        let updated = self.conn.execute(
            "UPDATE scope_locks SET expires_at = ?4, updated_at = ?5              WHERE scope_key = ?1 AND owner = ?2 AND generation = ?3                AND (expires_at IS NULL OR expires_at > ?5)",
            params![scope_key, owner, generation as i64, expires_at, now],
        )?;
        Ok(updated > 0)
    }

    /// Bounded contention acquisition for short-lived Space operations (e.g.
    /// `reconcile`, `forget`, `proposal` racing with the Vault watcher).
    /// Retries transient `Busy` up to `max_wait` while preserving genuine
    /// `MindSpaceError::Busy` for long-held or stuck leases (S03.6).
    pub fn acquire_scope_lease_bounded(
        &self,
        scope_key: &str,
        owner: &str,
        duration: Duration,
        max_wait: Duration,
    ) -> MindSpaceResult<ScopeLease> {
        let start = std::time::Instant::now();
        let mut attempt: u64 = 0;
        loop {
            let now = chrono::Utc::now().timestamp();
            match self.acquire_scope_lease(scope_key, owner, now, duration) {
                Ok(lease) => return Ok(lease),
                Err(MindSpaceError::Busy(msg)) => {
                    if start.elapsed() >= max_wait {
                        return Err(MindSpaceError::Busy(msg));
                    }
                    attempt = attempt.saturating_add(1);
                    let backoff_ms = (10 * attempt).min(60);
                    std::thread::sleep(Duration::from_millis(backoff_ms));
                }
                Err(other) => return Err(other),
            }
        }
    }

    pub fn release_scope_lease(
        &self,
        scope_key: &str,
        owner: &str,
        generation: u64,
    ) -> MindSpaceResult<bool> {
        let changed = self.conn.execute(
            "UPDATE scope_locks SET owner = NULL, expires_at = 0 WHERE scope_key = ?1 \
             AND owner = ?2 AND generation = ?3",
            params![scope_key, owner, generation as i64],
        )?;
        Ok(changed > 0)
    }

    pub fn current_lease_generation(&self, scope_key: &str) -> MindSpaceResult<u64> {
        let generation: Option<i64> = self
            .conn
            .query_row(
                "SELECT generation FROM scope_locks WHERE scope_key = ?1",
                params![scope_key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(generation.unwrap_or(0) as u64)
    }

    // ---- Vault issues and reconciliation diagnostics ----

    pub fn clear_vault_issues(&self, space_id: &str) -> MindSpaceResult<()> {
        self.conn.execute(
            "DELETE FROM vault_issues WHERE space_id = ?1",
            params![space_id],
        )?;
        Ok(())
    }

    pub fn upsert_vault_issue(
        &self,
        space_id: &str,
        path: &str,
        kind: &str,
        detail: &str,
        observed_hash: Option<&str>,
        node_id: Option<&str>,
        updated_at: &str,
    ) -> MindSpaceResult<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO vault_issues(space_id, path, kind, detail, observed_hash, node_id, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![space_id, path, kind, detail, observed_hash, node_id, updated_at],
        )?;
        Ok(())
    }

    pub fn list_vault_issues(&self, space_id: &str) -> MindSpaceResult<Vec<VaultIssue>> {
        let mut stmt = self.conn.prepare(
            "SELECT space_id, path, kind, detail, observed_hash, node_id, updated_at \
             FROM vault_issues WHERE space_id = ?1 ORDER BY path, kind",
        )?;
        let rows = stmt
            .query_map(params![space_id], |row| {
                Ok(VaultIssue {
                    space_id: row.get(0)?,
                    path: row.get(1)?,
                    kind: row.get(2)?,
                    detail: row.get(3)?,
                    observed_hash: row.get(4)?,
                    node_id: row.get(5)?,
                    updated_at: row.get(6)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn clear_identity_conflicts(&self, space_id: &str) -> MindSpaceResult<()> {
        self.conn.execute(
            "DELETE FROM identity_conflicts WHERE space_id = ?1",
            params![space_id],
        )?;
        Ok(())
    }

    pub fn insert_identity_conflict(
        &self,
        space_id: &str,
        node_id: &str,
        path_a: &str,
        path_b: &str,
        detail: Option<&str>,
        detected_at: &str,
    ) -> MindSpaceResult<()> {
        let (a, b) = if path_a <= path_b {
            (path_a, path_b)
        } else {
            (path_b, path_a)
        };
        self.conn.execute(
            "INSERT OR REPLACE INTO identity_conflicts(space_id, node_id, path_a, path_b, detail, detected_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![space_id, node_id, a, b, detail, detected_at],
        )?;
        Ok(())
    }

    pub fn list_identity_conflicts(
        &self,
        space_id: &str,
    ) -> MindSpaceResult<Vec<IdentityConflict>> {
        let mut stmt = self.conn.prepare(
            "SELECT space_id, node_id, path_a, path_b, detail, detected_at FROM identity_conflicts \
             WHERE space_id = ?1 ORDER BY node_id, path_a, path_b",
        )?;
        let rows = stmt
            .query_map(params![space_id], |row| {
                Ok(IdentityConflict {
                    space_id: row.get(0)?,
                    node_id: row.get(1)?,
                    path_a: row.get(2)?,
                    path_b: row.get(3)?,
                    detail: row.get(4)?,
                    detected_at: row.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn add_path_history(
        &self,
        space_id: &str,
        node_id: &str,
        old_path: Option<&str>,
        new_path: &str,
        changed_at: &str,
        reason: &str,
    ) -> MindSpaceResult<()> {
        self.conn.execute(
            "INSERT INTO path_history(space_id, node_id, old_path, new_path, changed_at, reason) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![space_id, node_id, old_path, new_path, changed_at, reason],
        )?;
        Ok(())
    }

    pub fn list_path_history(
        &self,
        space_id: &str,
        node_id: &str,
    ) -> MindSpaceResult<Vec<(String, String, String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT old_path, new_path, changed_at, reason FROM path_history \
             WHERE space_id = ?1 AND node_id = ?2 ORDER BY id",
        )?;
        let rows = stmt
            .query_map(params![space_id, node_id], |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn upsert_pending_adoption(
        &self,
        space_id: &str,
        path: &str,
        observed_hash: &str,
        error: &str,
        first_seen: &str,
    ) -> MindSpaceResult<()> {
        self.conn.execute(
            "INSERT INTO pending_adoptions(space_id, path, observed_hash, error, first_seen) \
             VALUES (?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT(space_id, path) DO UPDATE SET observed_hash = excluded.observed_hash, \
             error = excluded.error",
            params![space_id, path, observed_hash, error, first_seen],
        )?;
        Ok(())
    }

    pub fn remove_pending_adoption(&self, space_id: &str, path: &str) -> MindSpaceResult<()> {
        self.conn.execute(
            "DELETE FROM pending_adoptions WHERE space_id = ?1 AND path = ?2",
            params![space_id, path],
        )?;
        Ok(())
    }

    pub fn clear_pending_adoptions(&self, space_id: &str) -> MindSpaceResult<()> {
        self.conn.execute(
            "DELETE FROM pending_adoptions WHERE space_id = ?1",
            params![space_id],
        )?;
        Ok(())
    }

    pub fn list_pending_adoptions(&self, space_id: &str) -> MindSpaceResult<Vec<PendingAdoption>> {
        let mut stmt = self.conn.prepare(
            "SELECT space_id, path, observed_hash, error, first_seen FROM pending_adoptions \
             WHERE space_id = ?1 ORDER BY path",
        )?;
        let rows = stmt
            .query_map(params![space_id], |row| {
                Ok(PendingAdoption {
                    space_id: row.get(0)?,
                    path: row.get(1)?,
                    observed_hash: row.get(2)?,
                    error: row.get(3)?,
                    first_seen: row.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn set_index_health(
        &self,
        space_id: &str,
        dirty: bool,
        detail: Option<&str>,
        updated_at: &str,
    ) -> MindSpaceResult<()> {
        self.conn.execute(
            "INSERT INTO index_health(space_id, dirty, detail, updated_at) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(space_id) DO UPDATE SET dirty = excluded.dirty, detail = excluded.detail, \
             updated_at = excluded.updated_at",
            params![space_id, i64::from(dirty), detail, updated_at],
        )?;
        Ok(())
    }

    pub fn get_index_health(&self, space_id: &str) -> MindSpaceResult<Option<IndexHealth>> {
        Ok(self
            .conn
            .query_row(
                "SELECT space_id, dirty, detail, updated_at FROM index_health WHERE space_id = ?1",
                params![space_id],
                |row| {
                    Ok(IndexHealth {
                        space_id: row.get(0)?,
                        dirty: row.get::<_, i64>(1)? != 0,
                        detail: row.get(2)?,
                        updated_at: row.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn store_wikilinks_cache(
        &self,
        space_id: &str,
        node_id: &str,
        path: &str,
        title: &str,
        aliases: &[String],
        wikilinks: &[crate::markdown::Wikilink],
    ) -> MindSpaceResult<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO parsed_wikilinks_cache(space_id, node_id, path, wikilinks_json, title, aliases_json) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                space_id,
                node_id,
                path,
                to_json(&wikilinks)?,
                title,
                to_json(aliases)?
            ],
        )?;
        Ok(())
    }

    pub fn delete_wikilinks_cache(&self, space_id: &str, node_id: &str) -> MindSpaceResult<()> {
        self.conn.execute(
            "DELETE FROM parsed_wikilinks_cache WHERE space_id = ?1 AND node_id = ?2",
            params![space_id, node_id],
        )?;
        Ok(())
    }

    pub fn clear_wikilinks_cache(&self, space_id: &str) -> MindSpaceResult<()> {
        self.conn.execute(
            "DELETE FROM parsed_wikilinks_cache WHERE space_id = ?1",
            params![space_id],
        )?;
        Ok(())
    }
}

pub(crate) const NODE_SELECT: &str = "SELECT node_id, space_id, tenant_id, principal_id, owner_id, \
    project_id, node_type, title, status, path, content_hash, current_revision_id, created_at, \
    updated_at, valid_from, valid_until, trust, source_ids_json, tags_json, aliases_json, \
    memberships_json FROM nodes";
pub(crate) const RELATION_SELECT: &str = "SELECT relation_id, space_id, from_node_id, to_node_id, \
    target_space_id, relation_type, status, sources_json, created_at, updated_at, valid_from, \
    valid_until, confidence FROM relations";
pub(crate) const REVISION_SELECT: &str = "SELECT revision_id, space_id, node_id, parent_revision_id, \
    content_hash, blob_ref, author_json, reason, source_ids_json, created_at, diff_summary \
    FROM revisions";
pub(crate) const PROPOSAL_SELECT: &str = "SELECT proposal_id, space_id, tenant_id, kind, origin_json, \
    risk, state, content_hash, base_targets_json, changes_json, evidence_observation_ids_json, \
    source_ids_json, suppression_key, supersedes, superseded_by, decision_json, commit_json, \
    created_at, updated_at, last_error FROM proposals";
pub(crate) const TOMBSTONE_SELECT: &str = "SELECT tombstone_id, space_id, target_kind, target_id, \
    target_path, content_hash, reason, purge_revisions, status, purge_blobs_json, detail_json, \
    created_at, updated_at FROM tombstones";
pub(crate) const INTENT_SELECT: &str = "SELECT intent_id, space_id, proposal_id, node_id, \
    target_path, base_hash, new_hash, candidate_blob, temp_path, lease_generation, phase, \
    payload_json, created_at, updated_at FROM commit_intents";

fn from_row_json<T: DeserializeOwned>(value: String, field: &str) -> rusqlite::Result<T> {
    serde_json::from_str(&value).map_err(|error| {
        rusqlite::Error::InvalidParameterName(format!("corrupt JSON in {field}: {error}"))
    })
}

fn node_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Node> {
    Ok(Node {
        schema_version: 1,
        node_id: row.get(0)?,
        space_id: row.get(1)?,
        tenant_id: row.get(2)?,
        principal_id: row.get(3)?,
        owner_id: row.get(4)?,
        project_id: row.get(5)?,
        node_type: row.get(6)?,
        title: row.get(7)?,
        status: parse_enum(row.get(8)?, NodeStatus::parse, "node status")?,
        path: row.get(9)?,
        content_hash: row.get(10)?,
        current_revision_id: row.get(11)?,
        created_at: row.get(12)?,
        updated_at: row.get(13)?,
        valid_from: row.get(14)?,
        valid_until: row.get(15)?,
        trust: parse_enum(row.get(16)?, NodeTrust::parse, "node trust")?,
        source_ids: from_row_json(row.get(17)?, "node source_ids")?,
        tags: from_row_json(row.get(18)?, "node tags")?,
        aliases: from_row_json(row.get(19)?, "node aliases")?,
        memberships: from_row_json(row.get(20)?, "node memberships")?,
    })
}

fn relation_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Relation> {
    Ok(Relation {
        relation_id: row.get(0)?,
        space_id: row.get(1)?,
        from_node_id: row.get(2)?,
        to_node_id: row.get(3)?,
        target_space_id: row.get(4)?,
        relation_type: parse_enum(row.get(5)?, RelationType::parse, "relation type")?,
        status: parse_enum(row.get(6)?, RelationStatus::parse, "relation status")?,
        sources: from_row_json(row.get(7)?, "relation sources")?,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
        valid_from: row.get(10)?,
        valid_until: row.get(11)?,
        confidence: match row.get::<_, Option<String>>(12)? {
            Some(text) => Some(parse_enum(
                text,
                EvidenceLevel::parse,
                "relation confidence",
            )?),
            None => None,
        },
    })
}

fn revision_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Revision> {
    Ok(Revision {
        revision_id: row.get(0)?,
        space_id: row.get(1)?,
        node_id: row.get(2)?,
        parent_revision_id: row.get(3)?,
        content_hash: row.get(4)?,
        blob_ref: row.get(5)?,
        author: from_row_json(row.get(6)?, "revision author")?,
        reason: parse_enum(row.get(7)?, RevisionReason::parse, "revision reason")?,
        source_ids: from_row_json(row.get(8)?, "revision source_ids")?,
        created_at: row.get(9)?,
        diff_summary: row.get(10)?,
    })
}

fn proposal_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Proposal> {
    Ok(Proposal {
        schema_version: 1,
        proposal_id: row.get(0)?,
        space_id: row.get(1)?,
        tenant_id: row.get(2)?,
        kind: parse_enum(row.get(3)?, ProposalKind::parse, "proposal kind")?,
        origin: from_row_json(row.get(4)?, "proposal origin")?,
        risk: parse_enum(row.get(5)?, ProposalRisk::parse, "proposal risk")?,
        state: parse_enum(row.get(6)?, ProposalState::parse, "proposal state")?,
        content_hash: row.get(7)?,
        base_targets: from_row_json(row.get(8)?, "proposal base_targets")?,
        changes: from_row_json(row.get(9)?, "proposal changes")?,
        evidence_observation_ids: from_row_json(row.get(10)?, "evidence ids")?,
        source_ids: from_row_json(row.get(11)?, "proposal source_ids")?,
        suppression_key: row.get(12)?,
        supersedes: row.get(13)?,
        superseded_by: row.get(14)?,
        decision: match row.get::<_, Option<String>>(15)? {
            Some(text) => Some(from_row_json(text, "proposal decision")?),
            None => None,
        },
        commit: match row.get::<_, Option<String>>(16)? {
            Some(text) => Some(from_row_json(text, "proposal commit")?),
            None => None,
        },
        created_at: row.get(17)?,
        updated_at: row.get(18)?,
        last_error: row.get(19)?,
    })
}

fn tombstone_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Tombstone> {
    Ok(Tombstone {
        tombstone_id: row.get(0)?,
        space_id: row.get(1)?,
        target_kind: row.get(2)?,
        target_id: row.get(3)?,
        target_path: row.get(4)?,
        content_hash: row.get(5)?,
        reason: row.get(6)?,
        purge_revisions: row.get::<_, i64>(7)? != 0,
        status: row.get(8)?,
        purge_blobs: from_row_json(row.get(9)?, "tombstone purge blobs")?,
        detail: match row.get::<_, Option<String>>(10)? {
            Some(text) => Some(from_row_json(text, "tombstone detail")?),
            None => None,
        },
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
    })
}

fn intent_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<CommitIntent> {
    Ok(CommitIntent {
        intent_id: row.get(0)?,
        space_id: row.get(1)?,
        proposal_id: row.get(2)?,
        node_id: row.get(3)?,
        target_path: row.get(4)?,
        base_hash: row.get(5)?,
        new_hash: row.get(6)?,
        candidate_blob: row.get(7)?,
        temp_path: row.get(8)?,
        lease_generation: row.get::<_, i64>(9)? as u64,
        phase: row.get(10)?,
        payload_json: row.get(11)?,
        created_at: row.get(12)?,
        updated_at: row.get(13)?,
    })
}

pub(crate) fn proposal_get_conn(
    conn: &Connection,
    space_id: &str,
    proposal_id: &str,
) -> MindSpaceResult<Option<Proposal>> {
    Ok(conn
        .query_row(
            &format!("{PROPOSAL_SELECT} WHERE proposal_id = ?1 AND space_id = ?2"),
            params![proposal_id, space_id],
            proposal_from_row,
        )
        .optional()?)
}

pub(crate) fn node_upsert_conn(conn: &Connection, node: &Node) -> MindSpaceResult<()> {
    conn.execute(
        "INSERT INTO nodes(node_id, space_id, tenant_id, principal_id, owner_id, project_id, \
         node_type, title, status, path, content_hash, current_revision_id, created_at, updated_at, \
         valid_from, valid_until, trust, source_ids_json, tags_json, aliases_json, memberships_json) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21) \
         ON CONFLICT(node_id) DO UPDATE SET node_type=excluded.node_type, title=excluded.title, \
         status=excluded.status, path=excluded.path, content_hash=excluded.content_hash, \
         current_revision_id=excluded.current_revision_id, updated_at=excluded.updated_at, \
         valid_from=excluded.valid_from, valid_until=excluded.valid_until, trust=excluded.trust, \
         source_ids_json=excluded.source_ids_json, tags_json=excluded.tags_json, \
         aliases_json=excluded.aliases_json, memberships_json=excluded.memberships_json",
        params![
            node.node_id,
            node.space_id,
            node.tenant_id,
            node.principal_id,
            node.owner_id,
            node.project_id,
            node.node_type,
            node.title,
            node.status.as_str(),
            node.path,
            node.content_hash,
            node.current_revision_id,
            node.created_at,
            node.updated_at,
            node.valid_from,
            node.valid_until,
            node.trust.as_str(),
            to_json(&node.source_ids)?,
            to_json(&node.tags)?,
            to_json(&node.aliases)?,
            to_json(&node.memberships)?,
        ],
    )?;
    Ok(())
}

pub(crate) fn relation_upsert_conn(conn: &Connection, relation: &Relation) -> MindSpaceResult<()> {
    conn.execute(
        "INSERT INTO relations(relation_id, space_id, from_node_id, to_node_id, target_space_id, \
         relation_type, status, sources_json, created_at, updated_at, valid_from, valid_until, confidence) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13) \
         ON CONFLICT(relation_id) DO UPDATE SET space_id=excluded.space_id, \
         from_node_id=excluded.from_node_id, to_node_id=excluded.to_node_id, \
         target_space_id=excluded.target_space_id, relation_type=excluded.relation_type, \
         status=excluded.status, sources_json=excluded.sources_json, \
         updated_at=excluded.updated_at, valid_from=excluded.valid_from, \
         valid_until=excluded.valid_until, confidence=excluded.confidence",
        params![
            relation.relation_id,
            relation.space_id,
            relation.from_node_id,
            relation.to_node_id,
            relation.target_space_id,
            relation.relation_type.as_str(),
            relation.status.as_str(),
            to_json(&relation.sources)?,
            relation.created_at,
            relation.updated_at,
            relation.valid_from,
            relation.valid_until,
            relation.confidence.map(|level| level.as_str()),
        ],
    )?;
    Ok(())
}

pub(crate) fn relation_replace_for_node_conn(
    conn: &Connection,
    space_id: &str,
    node_id: &str,
    relations: &[Relation],
) -> MindSpaceResult<()> {
    let keep: std::collections::HashSet<&str> = relations
        .iter()
        .map(|relation| relation.relation_id.as_str())
        .collect();
    let existing_ids: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT relation_id FROM relations WHERE space_id = ?1 AND from_node_id = ?2",
        )?;
        stmt.query_map(params![space_id, node_id], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?
    };
    for relation_id in existing_ids {
        if !keep.contains(relation_id.as_str()) {
            conn.execute(
                "DELETE FROM relations WHERE space_id = ?1 AND relation_id = ?2",
                params![space_id, relation_id],
            )?;
        }
    }
    for relation in relations {
        relation_upsert_conn(conn, relation)?;
    }
    Ok(())
}

pub(crate) fn revision_insert_conn(conn: &Connection, revision: &Revision) -> MindSpaceResult<()> {
    conn.execute(
        "INSERT OR IGNORE INTO revisions(revision_id, space_id, node_id, parent_revision_id, \
         content_hash, blob_ref, author_json, reason, source_ids_json, created_at, diff_summary) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            revision.revision_id,
            revision.space_id,
            revision.node_id,
            revision.parent_revision_id,
            revision.content_hash,
            revision.blob_ref,
            to_json(&revision.author)?,
            revision.reason.as_str(),
            to_json(&revision.source_ids)?,
            revision.created_at,
            revision.diff_summary,
        ],
    )?;
    Ok(())
}

pub(crate) fn proposal_insert_conn(conn: &Connection, proposal: &Proposal) -> MindSpaceResult<()> {
    conn.execute(
        "INSERT INTO proposals(proposal_id, space_id, tenant_id, kind, origin_json, risk, state, \
         content_hash, base_targets_json, changes_json, evidence_observation_ids_json, source_ids_json, \
         suppression_key, supersedes, superseded_by, decision_json, commit_json, created_at, updated_at, \
         last_error) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
        params![
            proposal.proposal_id,
            proposal.space_id,
            proposal.tenant_id,
            proposal.kind.as_str(),
            to_json(&proposal.origin)?,
            proposal.risk.as_str(),
            proposal.state.as_str(),
            proposal.content_hash,
            to_json(&proposal.base_targets)?,
            to_json(&proposal.changes)?,
            to_json(&proposal.evidence_observation_ids)?,
            to_json(&proposal.source_ids)?,
            proposal.suppression_key,
            proposal.supersedes,
            proposal.superseded_by,
            proposal.decision.as_ref().map(to_json).transpose()?,
            proposal.commit.as_ref().map(to_json).transpose()?,
            proposal.created_at,
            proposal.updated_at,
            proposal.last_error,
        ],
    )?;
    Ok(())
}

pub(crate) fn proposal_update_conn(conn: &Connection, proposal: &Proposal) -> MindSpaceResult<()> {
    let changed = conn.execute(
        "UPDATE proposals SET state = ?1, content_hash = ?2, base_targets_json = ?3, \
         changes_json = ?4, evidence_observation_ids_json = ?5, source_ids_json = ?6, \
         suppression_key = ?7, supersedes = ?8, superseded_by = ?9, decision_json = ?10, \
         commit_json = ?11, updated_at = ?12, last_error = ?13 \
         WHERE proposal_id = ?14 AND space_id = ?15",
        params![
            proposal.state.as_str(),
            proposal.content_hash,
            to_json(&proposal.base_targets)?,
            to_json(&proposal.changes)?,
            to_json(&proposal.evidence_observation_ids)?,
            to_json(&proposal.source_ids)?,
            proposal.suppression_key,
            proposal.supersedes,
            proposal.superseded_by,
            proposal.decision.as_ref().map(to_json).transpose()?,
            proposal.commit.as_ref().map(to_json).transpose()?,
            proposal.updated_at,
            proposal.last_error,
            proposal.proposal_id,
            proposal.space_id,
        ],
    )?;
    if changed == 0 {
        return Err(MindSpaceError::NotFound(format!(
            "proposal {}",
            proposal.proposal_id
        )));
    }
    Ok(())
}

/// Return existing [Relation] ownership info for a relation id if present.
pub fn relation_owner(
    conn: &Connection,
    space_id: &str,
    relation_id: &str,
) -> MindSpaceResult<Option<Relation>> {
    Ok(conn
        .query_row(
            &format!("{RELATION_SELECT} WHERE relation_id = ?1 AND space_id = ?2"),
            params![relation_id, space_id],
            relation_from_row,
        )
        .optional()?)
}

impl StateStore {
    pub fn delete_relations_owned_by(&self, space_id: &str, node_id: &str) -> MindSpaceResult<()> {
        self.conn.execute(
            "DELETE FROM relations WHERE space_id = ?1 AND from_node_id = ?2",
            params![space_id, node_id],
        )?;
        Ok(())
    }

    pub fn delete_source_owned(&self, space_id: &str, source_id: &str) -> MindSpaceResult<bool> {
        let changed = self.conn.execute(
            "DELETE FROM sources WHERE space_id = ?1 AND source_id = ?2",
            params![space_id, source_id],
        )?;
        Ok(changed > 0)
    }

    pub fn delete_revision_by_id(
        &self,
        space_id: &str,
        revision_id: &str,
    ) -> MindSpaceResult<bool> {
        let changed = self.conn.execute(
            "DELETE FROM revisions WHERE space_id = ?1 AND revision_id = ?2",
            params![space_id, revision_id],
        )?;
        Ok(changed > 0)
    }

    pub fn remove_source_from_nodes(
        &self,
        space_id: &str,
        source_id: &str,
        now: &str,
    ) -> MindSpaceResult<()> {
        let nodes = self.list_nodes(space_id, true)?;
        for mut node in nodes {
            if node.source_ids.iter().any(|id| id == source_id) {
                node.source_ids.retain(|id| id != source_id);
                node.updated_at = now.to_owned();
                let encoded = to_json(&node.source_ids)?;
                self.conn.execute(
                    "UPDATE nodes SET source_ids_json = ?1, updated_at = ?2 WHERE space_id = ?3 AND node_id = ?4",
                    params![encoded, node.updated_at, space_id, node.node_id],
                )?;
            }
        }
        Ok(())
    }

    pub fn blob_intent_reference_count(&self, hash: &str) -> MindSpaceResult<i64> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM commit_intents WHERE new_hash = ?1 AND phase IN ('prepared','exchanged','critical')",
            params![hash],
            |row| row.get(0),
        )?;
        Ok(count)
    }

    /// Record a defer/conflict assessment as a durable attention item. The
    /// dedup key binds kind, target node and the evidence observation set, so
    /// repeated assessment of the same evidence updates one issue instead of
    /// manufacturing duplicates. A resolved/ignored issue reopens with an
    /// event when the same evidence is explicitly assessed again.
    #[allow(clippy::too_many_arguments)]
    pub fn record_knowledge_issue(
        &self,
        space_id: &str,
        kind: IssueKind,
        node_id: Option<&str>,
        reason: Option<&str>,
        observation_ids: &[String],
        source_ids: &[String],
        operation_id: &str,
        detail: Option<&serde_json::Value>,
        actor: &str,
        now: &str,
    ) -> MindSpaceResult<(KnowledgeIssue, bool)> {
        if observation_ids.is_empty() {
            return Err(MindSpaceError::InvalidModel(
                "knowledge issue requires at least one evidence observation".to_owned(),
            ));
        }
        let reason = reason.map(str::trim).filter(|value| !value.is_empty());
        let dedup_key = issue_dedup_key(kind, node_id, observation_ids);
        let tx = self.begin_immediate()?;
        let existing = tx
            .query_row(
                &format!("{ISSUE_SELECT} WHERE space_id = ?1 AND dedup_key = ?2"),
                params![space_id, dedup_key],
                knowledge_issue_from_row,
            )
            .optional()?;
        let (issue, created) = if let Some(existing) = existing {
            let observations = merge_unique_sorted(&existing.observation_ids, observation_ids);
            let sources = merge_unique_sorted(&existing.source_ids, source_ids);
            let evidence_changed = observations != existing.observation_ids;
            let reopen = matches!(
                existing.status,
                IssueStatus::Resolved | IssueStatus::Ignored
            );
            let reason_changed =
                reason.is_some_and(|reason| existing.reason.as_deref() != Some(reason));
            if !evidence_changed
                && !reopen
                && !reason_changed
                && existing.last_operation_id.as_deref() == Some(operation_id)
            {
                // A retried apply of the same Dream operation is a no-op.
                return Ok((existing, false));
            }
            let mut updated = existing.clone();
            updated.observation_ids = observations;
            updated.source_ids = sources;
            if reason.is_some() {
                updated.reason = reason.map(str::to_owned);
            }
            if reopen {
                updated.status = IssueStatus::Open;
                updated.resolved_at = None;
            }
            updated.last_operation_id = Some(operation_id.to_owned());
            updated.detail = merge_detail(updated.detail, detail.cloned());
            updated.revision = updated.revision.saturating_add(1);
            updated.updated_at = now.to_owned();
            tx.execute(
                "UPDATE knowledge_issues SET status = ?1, reason = ?2, observation_ids_json = ?3, \
                 source_ids_json = ?4, last_operation_id = ?5, detail_json = ?6, revision = ?7, \
                 updated_at = ?8, resolved_at = ?9 WHERE issue_id = ?10",
                params![
                    updated.status.as_str(),
                    updated.reason,
                    to_json(&updated.observation_ids)?,
                    to_json(&updated.source_ids)?,
                    updated.last_operation_id,
                    updated.detail.as_ref().map(to_json).transpose()?,
                    updated.revision as i64,
                    updated.updated_at,
                    updated.resolved_at,
                    updated.issue_id,
                ],
            )?;
            let action = if reopen {
                "reopened"
            } else if evidence_changed {
                "evidence_added"
            } else {
                "reassessed"
            };
            tx.execute(
                "INSERT INTO knowledge_issue_events(issue_id, action, actor, at, detail_json) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    updated.issue_id,
                    action,
                    actor,
                    now,
                    serde_json::json!({
                        "operation_id": operation_id,
                        "reason": reason,
                        "observation_ids": observation_ids,
                    })
                    .to_string(),
                ],
            )?;
            (updated, false)
        } else {
            let issue_id = crate::ids::new_id("iss")?;
            let issue = KnowledgeIssue {
                schema_version: 1,
                issue_id: issue_id.clone(),
                space_id: space_id.to_owned(),
                kind,
                status: IssueStatus::Open,
                dedup_key,
                reason: reason.map(str::to_owned),
                node_id: node_id.map(str::to_owned),
                observation_ids: {
                    let mut ids = observation_ids.to_vec();
                    ids.sort();
                    ids.dedup();
                    ids
                },
                source_ids: {
                    let mut ids = source_ids.to_vec();
                    ids.sort();
                    ids.dedup();
                    ids
                },
                first_operation_id: Some(operation_id.to_owned()),
                last_operation_id: Some(operation_id.to_owned()),
                reassessment_operation_id: None,
                detail: detail.cloned(),
                revision: 1,
                created_at: now.to_owned(),
                updated_at: now.to_owned(),
                resolved_at: None,
            };
            tx.execute(
                "INSERT INTO knowledge_issues(issue_id, space_id, kind, status, dedup_key, reason, \
                 node_id, observation_ids_json, source_ids_json, first_operation_id, \
                 last_operation_id, reassessment_operation_id, detail_json, revision, created_at, \
                 updated_at, resolved_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, \
                 NULL, ?12, 1, ?13, ?14, NULL)",
                params![
                    issue.issue_id,
                    issue.space_id,
                    issue.kind.as_str(),
                    issue.status.as_str(),
                    issue.dedup_key,
                    issue.reason,
                    issue.node_id,
                    to_json(&issue.observation_ids)?,
                    to_json(&issue.source_ids)?,
                    issue.first_operation_id,
                    issue.last_operation_id,
                    issue.detail.as_ref().map(to_json).transpose()?,
                    issue.created_at,
                    issue.updated_at,
                ],
            )?;
            tx.execute(
                "INSERT INTO knowledge_issue_events(issue_id, action, actor, at, detail_json) \
                 VALUES (?1, 'created', ?2, ?3, ?4)",
                params![
                    issue_id,
                    actor,
                    now,
                    serde_json::json!({
                        "operation_id": operation_id,
                        "kind": kind.as_str(),
                        "node_id": node_id,
                        "reason": reason,
                    })
                    .to_string(),
                ],
            )?;
            (issue, true)
        };
        tx.commit()?;
        Ok((issue, created))
    }

    pub fn get_knowledge_issue(
        &self,
        space_id: &str,
        issue_id: &str,
    ) -> MindSpaceResult<Option<KnowledgeIssue>> {
        Ok(self
            .conn
            .query_row(
                &format!("{ISSUE_SELECT} WHERE space_id = ?1 AND issue_id = ?2"),
                params![space_id, issue_id],
                knowledge_issue_from_row,
            )
            .optional()?)
    }

    pub fn list_knowledge_issues(
        &self,
        space_id: &str,
        status: Option<IssueStatus>,
        kind: Option<IssueKind>,
    ) -> MindSpaceResult<Vec<KnowledgeIssue>> {
        let mut statement = self.conn.prepare(&format!(
            "{ISSUE_SELECT} WHERE space_id = ?1 ORDER BY created_at, issue_id"
        ))?;
        let rows = statement.query_map(params![space_id], knowledge_issue_from_row)?;
        let mut issues = Vec::new();
        for row in rows {
            let issue = row?;
            if status.is_some_and(|wanted| wanted != issue.status)
                || kind.is_some_and(|wanted| wanted != issue.kind)
            {
                continue;
            }
            issues.push(issue);
        }
        Ok(issues)
    }

    pub fn list_issue_events(&self, issue_id: &str) -> MindSpaceResult<Vec<IssueEvent>> {
        let mut statement = self.conn.prepare(
            "SELECT id, issue_id, action, actor, at, detail_json FROM knowledge_issue_events \
             WHERE issue_id = ?1 ORDER BY id",
        )?;
        let rows = statement.query_map(params![issue_id], issue_from_row)?;
        let mut events = Vec::new();
        for row in rows {
            events.push(row?);
        }
        Ok(events)
    }

    fn append_issue_event_conn(
        conn: &Connection,
        issue_id: &str,
        action: &str,
        actor: &str,
        detail: Option<&serde_json::Value>,
        now: &str,
    ) -> MindSpaceResult<()> {
        conn.execute(
            "INSERT INTO knowledge_issue_events(issue_id, action, actor, at, detail_json) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                issue_id,
                action,
                actor,
                now,
                detail.map(to_json).transpose()?
            ],
        )?;
        Ok(())
    }

    /// Apply a user-led status decision to an issue. Repeating the decision
    /// that already holds is idempotent and writes no duplicate event.
    #[allow(clippy::too_many_arguments)]
    pub fn decide_knowledge_issue(
        &self,
        space_id: &str,
        issue_id: &str,
        expected_revision: u64,
        action: IssueUserAction,
        actor: &str,
        reason: Option<&str>,
        now: &str,
    ) -> MindSpaceResult<KnowledgeIssue> {
        let tx = self.begin_immediate()?;
        let current = tx
            .query_row(
                &format!("{ISSUE_SELECT} WHERE space_id = ?1 AND issue_id = ?2"),
                params![space_id, issue_id],
                knowledge_issue_from_row,
            )
            .optional()?
            .ok_or_else(|| MindSpaceError::NotFound(format!("knowledge issue {issue_id}")))?;
        if current.status == IssueStatus::Reassessing {
            return Err(MindSpaceError::Conflict(format!(
                "knowledge issue {issue_id} is being reassessed"
            )));
        }
        if current.revision != expected_revision {
            return Err(MindSpaceError::Conflict(format!(
                "knowledge issue {issue_id} revision {} does not match expected {expected_revision}",
                current.revision
            )));
        }
        let target = match action {
            IssueUserAction::Resolve => IssueStatus::Resolved,
            IssueUserAction::Defer => IssueStatus::Deferred,
            IssueUserAction::Ignore => IssueStatus::Ignored,
            IssueUserAction::Reopen => IssueStatus::Open,
        };
        if current.status == target {
            return Ok(current);
        }
        let reason = reason.map(str::trim).filter(|value| !value.is_empty());
        let resolved_at = match target {
            IssueStatus::Resolved => Some(now.to_owned()),
            IssueStatus::Open | IssueStatus::Deferred | IssueStatus::Ignored => None,
            IssueStatus::Reassessing => unreachable!("not a user target"),
        };
        let revision = current.revision.saturating_add(1);
        tx.execute(
            "UPDATE knowledge_issues SET status = ?1, revision = ?2, updated_at = ?3, \
             resolved_at = ?4 WHERE issue_id = ?5",
            params![target.as_str(), revision as i64, now, resolved_at, issue_id],
        )?;
        Self::append_issue_event_conn(
            &tx,
            issue_id,
            match action {
                IssueUserAction::Resolve => "resolved",
                IssueUserAction::Defer => "deferred",
                IssueUserAction::Ignore => "ignored",
                IssueUserAction::Reopen => "reopened",
            },
            actor,
            Some(&serde_json::json!({
                "previous_status": current.status.as_str(),
                "reason": reason,
            })),
            now,
        )?;
        tx.commit()?;
        let mut updated = current;
        updated.status = target;
        updated.resolved_at = resolved_at;
        updated.revision = revision;
        updated.updated_at = now.to_owned();
        Ok(updated)
    }

    /// Move an issue into the in-flight reassessment state. Retrying after a
    /// crash reuses the persisted operation id so proposal creation stays
    /// idempotent for the same evidence.
    #[allow(clippy::too_many_arguments)]
    pub fn begin_issue_reassessment(
        &self,
        space_id: &str,
        issue_id: &str,
        expected_revision: Option<u64>,
        operation_id: Option<&str>,
        actor: &str,
        now: &str,
    ) -> MindSpaceResult<KnowledgeIssue> {
        let tx = self.begin_immediate()?;
        let current = tx
            .query_row(
                &format!("{ISSUE_SELECT} WHERE space_id = ?1 AND issue_id = ?2"),
                params![space_id, issue_id],
                knowledge_issue_from_row,
            )
            .optional()?
            .ok_or_else(|| MindSpaceError::NotFound(format!("knowledge issue {issue_id}")))?;
        let operation_id = match current.reassessment_operation_id.clone() {
            Some(existing) if !existing.is_empty() => existing,
            _ => match operation_id {
                Some(operation_id) if !operation_id.is_empty() => operation_id.to_owned(),
                _ => crate::ids::new_id("op")?,
            },
        };
        if current.status == IssueStatus::Reassessing {
            // A repeated request while the worker is still running returns
            // the existing attempt instead of spawning a second one.
            if expected_revision.is_some_and(|revision| revision != current.revision) {
                return Err(MindSpaceError::Conflict(format!(
                    "knowledge issue {issue_id} revision {} does not match expected",
                    current.revision
                )));
            }
            return Ok(current);
        }
        if let Some(expected) = expected_revision
            && current.revision != expected
        {
            return Err(MindSpaceError::Conflict(format!(
                "knowledge issue {issue_id} revision {} does not match expected {expected}",
                current.revision
            )));
        }
        let revision = current.revision.saturating_add(1);
        tx.execute(
            "UPDATE knowledge_issues SET status = 'reassessing', reassessment_operation_id = ?1, \
             revision = ?2, updated_at = ?3, resolved_at = NULL WHERE issue_id = ?4",
            params![operation_id, revision as i64, now, issue_id],
        )?;
        Self::append_issue_event_conn(
            &tx,
            issue_id,
            "reassessment_requested",
            actor,
            Some(&serde_json::json!({
                "operation_id": operation_id,
                "previous_status": current.status.as_str(),
            })),
            now,
        )?;
        tx.commit()?;
        let mut updated = current;
        updated.status = IssueStatus::Reassessing;
        updated.reassessment_operation_id = Some(operation_id);
        updated.revision = revision;
        updated.updated_at = now.to_owned();
        updated.resolved_at = None;
        Ok(updated)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn finish_issue_reassessment(
        &self,
        space_id: &str,
        issue_id: &str,
        result_status: IssueStatus,
        reason: Option<&str>,
        detail: serde_json::Value,
        actor: &str,
        now: &str,
    ) -> MindSpaceResult<KnowledgeIssue> {
        let tx = self.begin_immediate()?;
        let current = tx
            .query_row(
                &format!("{ISSUE_SELECT} WHERE space_id = ?1 AND issue_id = ?2"),
                params![space_id, issue_id],
                knowledge_issue_from_row,
            )
            .optional()?
            .ok_or_else(|| MindSpaceError::NotFound(format!("knowledge issue {issue_id}")))?;
        if current.status != IssueStatus::Reassessing {
            // The outcome was already settled (e.g. a retried completion).
            return Ok(current);
        }
        let operation_id = current
            .reassessment_operation_id
            .clone()
            .filter(|value| !value.is_empty());
        let reason = reason.map(str::trim).filter(|value| !value.is_empty());
        let merged_detail = merge_detail(
            current.detail.clone(),
            Some(serde_json::json!({
                "last_reassessment": {
                    "operation_id": operation_id,
                    "at": now,
                    "result": result_status.as_str(),
                    "proposal_ids": detail.get("proposal_ids").cloned().unwrap_or(serde_json::Value::Array(Vec::new())),
                }
            })),
        );
        let revision = current.revision.saturating_add(1);
        let resolved_at = match result_status {
            IssueStatus::Resolved => Some(now.to_owned()),
            _ => None,
        };
        tx.execute(
            "UPDATE knowledge_issues SET status = ?1, reason = COALESCE(?2, reason), \
             detail_json = ?3, reassessment_operation_id = NULL, revision = ?4, updated_at = ?5, \
             resolved_at = ?6 WHERE issue_id = ?7",
            params![
                result_status.as_str(),
                reason,
                merged_detail.as_ref().map(to_json).transpose()?,
                revision as i64,
                now,
                resolved_at,
                issue_id
            ],
        )?;
        Self::append_issue_event_conn(
            &tx,
            issue_id,
            "reassessed",
            actor,
            Some(&serde_json::json!({
                "operation_id": operation_id,
                "result": result_status.as_str(),
                "reason": reason,
                "proposal_ids": merged_detail
                    .as_ref()
                    .and_then(|value| value.get("last_reassessment"))
                    .and_then(|value| value.get("proposal_ids"))
                    .cloned()
                    .unwrap_or(serde_json::Value::Array(Vec::new())),
                "outcome": merged_detail,
            })),
            now,
        )?;
        tx.commit()?;
        let mut updated = current;
        updated.status = result_status;
        if let Some(reason) = reason {
            updated.reason = Some(reason.to_owned());
        }
        updated.detail = merged_detail;
        updated.reassessment_operation_id = None;
        updated.revision = revision;
        updated.updated_at = now.to_owned();
        updated.resolved_at = resolved_at;
        Ok(updated)
    }

    pub fn fail_issue_reassessment(
        &self,
        space_id: &str,
        issue_id: &str,
        error: &str,
        now: &str,
    ) -> MindSpaceResult<KnowledgeIssue> {
        let tx = self.begin_immediate()?;
        let current = tx
            .query_row(
                &format!("{ISSUE_SELECT} WHERE space_id = ?1 AND issue_id = ?2"),
                params![space_id, issue_id],
                knowledge_issue_from_row,
            )
            .optional()?
            .ok_or_else(|| MindSpaceError::NotFound(format!("knowledge issue {issue_id}")))?;
        if current.status != IssueStatus::Reassessing {
            return Ok(current);
        }
        let revision = current.revision.saturating_add(1);
        tx.execute(
            "UPDATE knowledge_issues SET status = 'open', revision = ?1, updated_at = ?2 \
             WHERE issue_id = ?3",
            params![revision as i64, now, issue_id],
        )?;
        Self::append_issue_event_conn(
            &tx,
            issue_id,
            "reassessment_failed",
            "system",
            Some(&serde_json::json!({
                "operation_id": current.reassessment_operation_id,
                "error": error,
            })),
            now,
        )?;
        tx.commit()?;
        let mut updated = current;
        updated.status = IssueStatus::Open;
        updated.revision = revision;
        updated.updated_at = now.to_owned();
        Ok(updated)
    }

    /// Recover issues whose reassessment worker did not survive a restart.
    /// The persisted operation id is retained so a retry stays idempotent.
    pub fn recover_interrupted_reassessments(
        &self,
        space_id: &str,
        now: &str,
    ) -> MindSpaceResult<Vec<KnowledgeIssue>> {
        let mut recovered = Vec::new();
        for issue in self.list_knowledge_issues(space_id, Some(IssueStatus::Reassessing), None)? {
            let tx = self.begin_immediate()?;
            let revision = issue.revision.saturating_add(1);
            tx.execute(
                "UPDATE knowledge_issues SET status = 'open', revision = ?1, updated_at = ?2 \
                 WHERE issue_id = ?3 AND status = 'reassessing'",
                params![revision as i64, now, issue.issue_id],
            )?;
            Self::append_issue_event_conn(
                &tx,
                &issue.issue_id,
                "reassessment_interrupted",
                "system",
                Some(&serde_json::json!({
                    "operation_id": issue.reassessment_operation_id,
                })),
                now,
            )?;
            tx.commit()?;
            let mut updated = issue;
            updated.status = IssueStatus::Open;
            updated.revision = revision;
            updated.updated_at = now.to_owned();
            recovered.push(updated);
        }
        Ok(recovered)
    }

    pub fn list_audit_entries(
        &self,
        space_id: &str,
        actions: &[&str],
        limit: usize,
    ) -> MindSpaceResult<Vec<AuditEntry>> {
        let limit = limit.min(500) as i64;
        let mut entries = Vec::new();
        if actions.is_empty() {
            let mut statement = self.conn.prepare(
                "SELECT id, space_id, actor, action, target_kind, target_id, detail_json, \
                 created_at FROM audit_log WHERE space_id = ?1 ORDER BY id DESC LIMIT ?2",
            )?;
            for row in statement.query_map(params![space_id, limit], audit_from_row)? {
                entries.push(row?);
            }
            return Ok(entries);
        }
        let placeholders = (0..actions.len())
            .map(|index| format!("?{}", index + 3))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT id, space_id, actor, action, target_kind, target_id, detail_json, \
             created_at FROM audit_log WHERE space_id = ?1 AND action IN ({placeholders}) \
             ORDER BY id DESC LIMIT ?2"
        );
        let mut statement = self.conn.prepare(&sql)?;
        let space_value = space_id.to_owned();
        let mut values: Vec<&dyn rusqlite::ToSql> = vec![&space_value, &limit];
        for action in actions {
            values.push(action as &dyn rusqlite::ToSql);
        }
        for row in statement.query_map(rusqlite::params_from_iter(values), audit_from_row)? {
            entries.push(row?);
        }
        Ok(entries)
    }

    pub fn count_nodes(&self, space_id: &str) -> MindSpaceResult<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM nodes WHERE space_id = ?1 AND status != 'deleted'",
            params![space_id],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }

    pub fn count_live_relations(&self, space_id: &str) -> MindSpaceResult<u64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM relations WHERE space_id = ?1 AND status != 'deleted'",
            params![space_id],
            |row| row.get(0),
        )?)
    }

    /// Keep the periodic status projection independent of full node metadata.
    pub fn live_node_paths(&self, space_id: &str) -> MindSpaceResult<Vec<String>> {
        let mut statement = self
            .conn
            .prepare("SELECT path FROM nodes WHERE space_id = ?1 AND status != 'deleted'")?;
        Ok(statement
            .query_map(params![space_id], |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?)
    }

    pub fn recently_modified_nodes(
        &self,
        space_id: &str,
        limit: u16,
    ) -> MindSpaceResult<Vec<Node>> {
        let mut statement = self.conn.prepare(&format!(
            "{NODE_SELECT} WHERE space_id = ?1 AND status != 'deleted' ORDER BY updated_at DESC, path, node_id LIMIT ?2"
        ))?;
        Ok(statement
            .query_map(params![space_id, limit], node_from_row)?
            .collect::<Result<Vec<_>, _>>()?)
    }

    pub fn count_revisions(&self, space_id: &str) -> MindSpaceResult<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM revisions WHERE space_id = ?1",
            params![space_id],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }

    /// Active (unexpired) scope leases for preflight/cutover diagnostics.
    pub fn list_active_scope_leases(&self, now: i64) -> MindSpaceResult<Vec<ScopeLease>> {
        let mut statement = self.conn.prepare(
            "SELECT scope_key, owner, generation, expires_at FROM scope_locks \
             WHERE expires_at IS NOT NULL AND expires_at > ?1 ORDER BY scope_key",
        )?;
        let rows = statement
            .query_map(params![now], |row| {
                Ok(ScopeLease {
                    scope_key: row.get(0)?,
                    owner: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    generation: row.get::<_, i64>(2)? as u64,
                    expires_at: row.get(3)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn count_sources(&self, space_id: &str) -> MindSpaceResult<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM sources WHERE space_id = ?1",
            params![space_id],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }

    pub fn count_suppressed_fingerprints(&self, space_id: &str) -> MindSpaceResult<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM suppressed_fingerprints WHERE space_id = ?1",
            params![space_id],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }
}

// ---- Assets (R4) ----

fn asset_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Asset> {
    let source_locator_json: String = row.get(12)?;
    let metadata_json: String = row.get(21)?;
    Ok(Asset {
        schema_version: crate::asset::ASSET_SCHEMA_VERSION,
        asset_id: row.get(0)?,
        space_id: row.get(1)?,
        owner_id: row.get(2)?,
        principal_id: row.get(3)?,
        original_filename: row.get(4)?,
        display_name: row.get(5)?,
        mime_type: row.get(6)?,
        asset_kind: parse_enum(row.get(7)?, AssetKind::parse, "asset kind")?,
        size_bytes: row.get::<_, i64>(8)? as u64,
        content_hash: row.get(9)?,
        storage_kind: parse_enum(row.get(10)?, AssetStorageKind::parse, "asset storage kind")?,
        storage_path: row.get(11)?,
        source_locator: serde_json::from_str(&source_locator_json).map_err(|error| {
            rusqlite::Error::InvalidParameterName(format!("asset source_locator JSON: {error}"))
        })?,
        import_id: row.get(13)?,
        status: parse_enum(row.get(14)?, AssetStatus::parse, "asset status")?,
        parse_status: parse_enum(row.get(15)?, ParseStatus::parse, "asset parse status")?,
        parser_name: row.get(16)?,
        parser_version: row.get(17)?,
        parse_error: row.get(18)?,
        storage_state: row.get(19)?,
        index_state: row.get(20)?,
        metadata: serde_json::from_str(&metadata_json).map_err(|error| {
            rusqlite::Error::InvalidParameterName(format!("asset metadata JSON: {error}"))
        })?,
        created_at: row.get(22)?,
        updated_at: row.get(23)?,
        forgotten_at: row.get(24)?,
    })
}

const ASSET_SELECT: &str = "SELECT asset_id, space_id, owner_id, principal_id, original_filename, \
    display_name, mime_type, asset_kind, size_bytes, content_hash, storage_kind, storage_path, \
    source_locator_json, import_id, status, parse_status, parser_name, parser_version, \
    parse_error, storage_state, index_state, metadata_json, created_at, updated_at, forgotten_at \
    FROM assets";

fn asset_import_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AssetImport> {
    let detail_json: Option<String> = row.get(13)?;
    Ok(AssetImport {
        schema_version: crate::asset::ASSET_SCHEMA_VERSION,
        import_id: row.get(0)?,
        space_id: row.get(1)?,
        asset_id: row.get(2)?,
        operation_id: row.get(3)?,
        original_filename: row.get(4)?,
        source_path: row.get(5)?,
        destination_path: row.get(6)?,
        temp_path: row.get(7)?,
        expected_hash: row.get(8)?,
        observed_hash: row.get(9)?,
        size_bytes: row.get::<_, Option<i64>>(10)?.map(|value| value as u64),
        state: row.get(11)?,
        error: row.get(12)?,
        detail: match detail_json {
            Some(text) => Some(serde_json::from_str(&text).map_err(|error| {
                rusqlite::Error::InvalidParameterName(format!("asset import detail JSON: {error}"))
            })?),
            None => None,
        },
        created_at: row.get(14)?,
        updated_at: row.get(15)?,
    })
}

fn asset_chunk_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AssetChunk> {
    let locator_json: String = row.get(8)?;
    Ok(AssetChunk {
        schema_version: crate::asset::ASSET_SCHEMA_VERSION,
        chunk_id: row.get(0)?,
        asset_id: row.get(1)?,
        space_id: row.get(2)?,
        chunk_index: row.get::<_, i64>(3)? as u32,
        page_number: row.get::<_, Option<i64>>(4)?.map(|value| value as u32),
        paragraph_index: row.get::<_, Option<i64>>(5)?.map(|value| value as u32),
        char_start: row.get::<_, Option<i64>>(6)?.map(|value| value as u32),
        char_end: row.get::<_, Option<i64>>(7)?.map(|value| value as u32),
        locator: serde_json::from_str(&locator_json).map_err(|error| {
            rusqlite::Error::InvalidParameterName(format!("asset chunk locator JSON: {error}"))
        })?,
        text: row.get(9)?,
        text_hash: row.get(10)?,
        origin: parse_enum(row.get(11)?, ChunkOrigin::parse, "chunk origin")?,
        source_id: row.get(12)?,
        created_at: row.get(13)?,
    })
}

const VISUAL_SELECT: &str = "SELECT schema_version, analysis_id, task_id, space_id, asset_id, \
    asset_content_hash, page_number, page_identity, kind, provider, model, prompt_version, \
    result_schema_version, options_hash, question, run_index, attempt, status, validation_status, \
    consent_scope, consented_at, request_dispatched, cancel_requested, remote_result_unknown, \
    input_sha256, input_bytes, input_meta_json, result_json, error_code, error_message, \
    usage_json, index_state, created_at, updated_at, completed_at FROM asset_visual_analyses";

fn visual_analysis_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<VisualAnalysis> {
    let input_meta_json: String = row.get(26)?;
    let result_json: Option<String> = row.get(27)?;
    let usage_json: String = row.get(30)?;
    let result = match result_json {
        Some(text) => Some(
            serde_json::from_str::<VisualModelOutput>(&text).map_err(|error| {
                rusqlite::Error::InvalidParameterName(format!("visual result JSON: {error}"))
            })?,
        ),
        None => None,
    };
    let usage = serde_json::from_str::<VisualUsage>(&usage_json).map_err(|error| {
        rusqlite::Error::InvalidParameterName(format!("visual usage JSON: {error}"))
    })?;
    Ok(VisualAnalysis {
        schema_version: row.get::<_, i64>(0)? as u32,
        analysis_id: row.get(1)?,
        task_id: row.get(2)?,
        space_id: row.get(3)?,
        asset_id: row.get(4)?,
        asset_content_hash: row.get(5)?,
        page_number: row.get::<_, Option<i64>>(6)?.map(|value| value as u32),
        page_identity: row.get(7)?,
        kind: parse_enum(row.get(8)?, VisualAnalysisKind::parse, "visual kind")?,
        provider: row.get(9)?,
        model: row.get(10)?,
        prompt_version: row.get(11)?,
        result_schema_version: row.get::<_, i64>(12)? as u32,
        options_hash: row.get(13)?,
        question: row.get(14)?,
        run_index: row.get::<_, i64>(15)? as u32,
        attempt: row.get::<_, i64>(16)? as u32,
        status: parse_enum(row.get(17)?, VisualAnalysisStatus::parse, "visual status")?,
        validation_status: row.get(18)?,
        consent_scope: row.get(19)?,
        consented_at: row.get(20)?,
        request_dispatched: row.get::<_, i64>(21)? != 0,
        cancel_requested: row.get::<_, i64>(22)? != 0,
        remote_result_unknown: row.get::<_, i64>(23)? != 0,
        input_sha256: row.get(24)?,
        input_bytes: row.get::<_, Option<i64>>(25)?.map(|value| value as u64),
        input_meta: serde_json::from_str(&input_meta_json).map_err(|error| {
            rusqlite::Error::InvalidParameterName(format!("visual input meta JSON: {error}"))
        })?,
        result,
        error_code: row.get(28)?,
        error_message: row.get(29)?,
        usage,
        index_state: row.get(31)?,
        created_at: row.get(32)?,
        updated_at: row.get(33)?,
        completed_at: row.get(34)?,
    })
}

fn write_visual_analysis(
    conn: &Connection,
    analysis: &VisualAnalysis,
    insert: bool,
) -> MindSpaceResult<()> {
    analysis.validate()?;
    let result_json = match &analysis.result {
        Some(result) => Some(to_json(result)?),
        None => None,
    };
    let input_meta_json = to_json(&analysis.input_meta)?;
    let usage_json = to_json(&analysis.usage)?;
    let page_number = analysis.page_number.map(i64::from);
    let input_bytes = analysis.input_bytes.map(|value| value as i64);
    if insert {
        conn.execute(
            "INSERT INTO asset_visual_analyses(schema_version, analysis_id, task_id, space_id, \
             asset_id, asset_content_hash, page_number, page_identity, kind, provider, model, \
             prompt_version, result_schema_version, options_hash, question, run_index, attempt, \
             status, validation_status, consent_scope, consented_at, request_dispatched, \
             cancel_requested, remote_result_unknown, input_sha256, input_bytes, input_meta_json, \
             result_json, error_code, error_message, usage_json, index_state, created_at, \
             updated_at, completed_at) VALUES (:schema_version, :analysis_id, :task_id, \
             :space_id, :asset_id, :asset_content_hash, :page_number, :page_identity, :kind, \
             :provider, :model, :prompt_version, :result_schema_version, :options_hash, :question, \
             :run_index, :attempt, :status, :validation_status, :consent_scope, :consented_at, \
             :request_dispatched, :cancel_requested, :remote_result_unknown, :input_sha256, \
             :input_bytes, :input_meta_json, :result_json, :error_code, :error_message, \
             :usage_json, :index_state, :created_at, :updated_at, :completed_at)",
            rusqlite::named_params! {
                ":schema_version": analysis.schema_version as i64,
                ":analysis_id": analysis.analysis_id,
                ":task_id": analysis.task_id,
                ":space_id": analysis.space_id,
                ":asset_id": analysis.asset_id,
                ":asset_content_hash": analysis.asset_content_hash,
                ":page_number": page_number,
                ":page_identity": analysis.page_identity,
                ":kind": analysis.kind.as_str(),
                ":provider": analysis.provider,
                ":model": analysis.model,
                ":prompt_version": analysis.prompt_version,
                ":result_schema_version": analysis.result_schema_version as i64,
                ":options_hash": analysis.options_hash,
                ":question": analysis.question,
                ":run_index": analysis.run_index as i64,
                ":attempt": analysis.attempt as i64,
                ":status": analysis.status.as_str(),
                ":validation_status": analysis.validation_status,
                ":consent_scope": analysis.consent_scope,
                ":consented_at": analysis.consented_at,
                ":request_dispatched": analysis.request_dispatched as i64,
                ":cancel_requested": analysis.cancel_requested as i64,
                ":remote_result_unknown": analysis.remote_result_unknown as i64,
                ":input_sha256": analysis.input_sha256,
                ":input_bytes": input_bytes,
                ":input_meta_json": input_meta_json,
                ":result_json": result_json,
                ":error_code": analysis.error_code,
                ":error_message": analysis.error_message,
                ":usage_json": usage_json,
                ":index_state": analysis.index_state,
                ":created_at": analysis.created_at,
                ":updated_at": analysis.updated_at,
                ":completed_at": analysis.completed_at,
            },
        )?;
    } else {
        let changed = conn.execute(
            "UPDATE asset_visual_analyses SET task_id = :task_id, asset_content_hash = \
             :asset_content_hash, page_number = :page_number, page_identity = :page_identity, \
             kind = :kind, provider = :provider, model = :model, prompt_version = :prompt_version, \
             result_schema_version = :result_schema_version, options_hash = :options_hash, \
             question = :question, run_index = :run_index, attempt = :attempt, status = :status, \
             validation_status = :validation_status, consent_scope = :consent_scope, \
             consented_at = :consented_at, request_dispatched = :request_dispatched, \
             cancel_requested = CASE WHEN :cancel_requested = 1 THEN 1 \
                 WHEN :status IN ('pending', 'waiting_for_consent') THEN 0 \
                 ELSE cancel_requested END, \
             remote_result_unknown = :remote_result_unknown, input_sha256 = :input_sha256, \
             input_bytes = :input_bytes, input_meta_json = :input_meta_json, \
             result_json = :result_json, error_code = :error_code, \
             error_message = :error_message, usage_json = :usage_json, \
             index_state = :index_state, updated_at = :updated_at, completed_at = :completed_at \
             WHERE space_id = :space_id AND analysis_id = :analysis_id AND schema_version = \
             :schema_version",
            rusqlite::named_params! {
                ":analysis_id": analysis.analysis_id,
                ":schema_version": analysis.schema_version as i64,
                ":space_id": analysis.space_id,
                ":task_id": analysis.task_id,
                ":asset_content_hash": analysis.asset_content_hash,
                ":page_number": page_number,
                ":page_identity": analysis.page_identity,
                ":kind": analysis.kind.as_str(),
                ":provider": analysis.provider,
                ":model": analysis.model,
                ":prompt_version": analysis.prompt_version,
                ":result_schema_version": analysis.result_schema_version as i64,
                ":options_hash": analysis.options_hash,
                ":question": analysis.question,
                ":run_index": analysis.run_index as i64,
                ":attempt": analysis.attempt as i64,
                ":status": analysis.status.as_str(),
                ":validation_status": analysis.validation_status,
                ":consent_scope": analysis.consent_scope,
                ":consented_at": analysis.consented_at,
                ":request_dispatched": analysis.request_dispatched as i64,
                ":cancel_requested": analysis.cancel_requested as i64,
                ":remote_result_unknown": analysis.remote_result_unknown as i64,
                ":input_sha256": analysis.input_sha256,
                ":input_bytes": input_bytes,
                ":input_meta_json": input_meta_json,
                ":result_json": result_json,
                ":error_code": analysis.error_code,
                ":error_message": analysis.error_message,
                ":usage_json": usage_json,
                ":index_state": analysis.index_state,
                ":updated_at": analysis.updated_at,
                ":completed_at": analysis.completed_at,
            },
        )?;
        if changed != 1 {
            return Err(MindSpaceError::NotFound(format!(
                "visual analysis {}",
                analysis.analysis_id
            )));
        }
    }
    Ok(())
}

impl StateStore {
    pub fn insert_visual_analysis(&self, analysis: &VisualAnalysis) -> MindSpaceResult<()> {
        write_visual_analysis(&self.conn, analysis, true)
    }

    pub fn update_visual_analysis(&self, analysis: &VisualAnalysis) -> MindSpaceResult<()> {
        write_visual_analysis(&self.conn, analysis, false)
    }

    pub fn get_visual_analysis(
        &self,
        space_id: &str,
        analysis_id: &str,
    ) -> MindSpaceResult<Option<VisualAnalysis>> {
        Ok(self
            .conn
            .query_row(
                &format!("{VISUAL_SELECT} WHERE space_id = ?1 AND analysis_id = ?2"),
                params![space_id, analysis_id],
                visual_analysis_from_row,
            )
            .optional()?)
    }

    pub fn list_visual_analyses_for_asset(
        &self,
        space_id: &str,
        asset_id: &str,
    ) -> MindSpaceResult<Vec<VisualAnalysis>> {
        let mut stmt = self.conn.prepare(&format!(
            "{VISUAL_SELECT} WHERE space_id = ?1 AND asset_id = ?2 \
             ORDER BY page_identity, kind, run_index, analysis_id"
        ))?;
        let rows = stmt.query_map(params![space_id, asset_id], visual_analysis_from_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn list_visual_analyses_for_task(
        &self,
        space_id: &str,
        task_id: &str,
    ) -> MindSpaceResult<Vec<VisualAnalysis>> {
        let mut stmt = self.conn.prepare(&format!(
            "{VISUAL_SELECT} WHERE space_id = ?1 AND task_id = ?2 \
             ORDER BY page_identity, kind, analysis_id"
        ))?;
        let rows = stmt.query_map(params![space_id, task_id], visual_analysis_from_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn list_all_visual_analyses(&self, space_id: &str) -> MindSpaceResult<Vec<VisualAnalysis>> {
        let mut stmt = self.conn.prepare(&format!(
            "{VISUAL_SELECT} WHERE space_id = ?1 ORDER BY created_at, analysis_id"
        ))?;
        let rows = stmt.query_map(params![space_id], visual_analysis_from_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Atomically claim a pending visual analysis for one worker. Returns the
    /// claimed row or `None` when another caller already claimed/changed it.
    pub fn claim_visual_analysis(
        &self,
        space_id: &str,
        analysis_id: &str,
        now: &str,
    ) -> MindSpaceResult<Option<VisualAnalysis>> {
        let changed = self.conn.execute(
            "UPDATE asset_visual_analyses SET status = 'running', attempt = attempt + 1, \
             request_dispatched = 0, remote_result_unknown = 0, cancel_requested = 0, \
             error_code = NULL, error_message = NULL, completed_at = NULL, updated_at = ?3 \
             WHERE space_id = ?1 AND analysis_id = ?2 AND status = 'pending'",
            params![space_id, analysis_id, now],
        )?;
        if changed != 1 {
            return Ok(None);
        }
        self.get_visual_analysis(space_id, analysis_id)
    }

    pub fn mark_visual_cancel_requested(
        &self,
        space_id: &str,
        analysis_id: &str,
        now: &str,
    ) -> MindSpaceResult<Option<VisualAnalysis>> {
        self.conn.execute(
            "UPDATE asset_visual_analyses SET cancel_requested = 1, updated_at = ?3 \
             WHERE space_id = ?1 AND analysis_id = ?2 AND status = 'running'",
            params![space_id, analysis_id, now],
        )?;
        self.get_visual_analysis(space_id, analysis_id)
    }

    /// Cancel all matching non-terminal visual analyses for an asset/task.
    /// Pending/consent-waiting rows settle immediately as cancelled (no
    /// provider request was sent); running rows are flagged for the worker to
    /// stop and settle by observed delivery evidence.
    pub fn request_cancel_visual_analyses(
        &self,
        space_id: &str,
        asset_id: &str,
        task_id: Option<&str>,
        now: &str,
    ) -> MindSpaceResult<Vec<VisualAnalysis>> {
        if let Some(task_id) = task_id {
            self.conn.execute(
                "UPDATE asset_visual_analyses SET \
                 status = CASE WHEN status IN ('pending', 'waiting_for_consent') THEN 'cancelled' ELSE status END, \
                 error_code = CASE WHEN status IN ('pending', 'waiting_for_consent') THEN 'VISUAL_CANCELLED' ELSE error_code END, \
                 error_message = CASE WHEN status IN ('pending', 'waiting_for_consent') \
                     THEN 'cancelled before the provider request was sent' ELSE error_message END, \
                 completed_at = CASE WHEN status IN ('pending', 'waiting_for_consent') THEN ?4 ELSE completed_at END, \
                 cancel_requested = CASE WHEN status = 'running' THEN 1 ELSE cancel_requested END, \
                 updated_at = ?4 \
                 WHERE space_id = ?1 AND asset_id = ?2 AND task_id = ?3 \
                   AND status IN ('pending', 'waiting_for_consent', 'running')",
                params![space_id, asset_id, task_id, now],
            )?;
        } else {
            self.conn.execute(
                "UPDATE asset_visual_analyses SET \
                 status = CASE WHEN status IN ('pending', 'waiting_for_consent') THEN 'cancelled' ELSE status END, \
                 error_code = CASE WHEN status IN ('pending', 'waiting_for_consent') THEN 'VISUAL_CANCELLED' ELSE error_code END, \
                 error_message = CASE WHEN status IN ('pending', 'waiting_for_consent') \
                     THEN 'cancelled before the provider request was sent' ELSE error_message END, \
                 completed_at = CASE WHEN status IN ('pending', 'waiting_for_consent') THEN ?3 ELSE completed_at END, \
                 cancel_requested = CASE WHEN status = 'running' THEN 1 ELSE cancel_requested END, \
                 updated_at = ?3 \
                 WHERE space_id = ?1 AND asset_id = ?2 \
                   AND status IN ('pending', 'waiting_for_consent', 'running')",
                params![space_id, asset_id, now],
            )?;
        }
        self.list_visual_analyses_for_asset(space_id, asset_id)
    }

    /// Apply one completed visual result atomically: replace the previous
    /// derived chunks for the same asset/page/kind, write host-owned sources
    /// and the updated analysis row. The asset must still be active with the
    /// same content hash, so a result can never attach to a replaced or
    /// forgotten original.
    pub fn apply_visual_analysis_rows(
        &self,
        asset: &Asset,
        analysis: &VisualAnalysis,
        replace_chunk_ids: &[String],
        replace_source_ids: &[String],
        chunks: &[AssetChunk],
        sources: &[Source],
        links: &[AssetSourceLink],
    ) -> MindSpaceResult<()> {
        analysis.validate()?;
        let tx = self.begin_immediate()?;
        let current: Option<(String, String)> = tx
            .query_row(
                "SELECT status, content_hash FROM assets WHERE space_id = ?1 AND asset_id = ?2",
                params![asset.space_id, asset.asset_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((status, content_hash)) = current else {
            return Err(MindSpaceError::NotFound(format!(
                "asset {}",
                asset.asset_id
            )));
        };
        if status != "active" || content_hash != analysis.asset_content_hash {
            return Err(MindSpaceError::InvalidModel(
                "asset is forgotten or its original bytes changed; refusing to bind visual result"
                    .to_owned(),
            ));
        }
        for chunk_id in replace_chunk_ids {
            tx.execute(
                "DELETE FROM asset_chunks WHERE space_id = ?1 AND asset_id = ?2 AND chunk_id = ?3",
                params![asset.space_id, asset.asset_id, chunk_id],
            )?;
            tx.execute(
                "DELETE FROM asset_sources WHERE space_id = ?1 AND chunk_id = ?2",
                params![asset.space_id, chunk_id],
            )?;
        }
        for source_id in replace_source_ids {
            tx.execute(
                "UPDATE sources SET status = 'superseded' WHERE space_id = ?1 AND source_id = ?2",
                params![asset.space_id, source_id],
            )?;
            tx.execute(
                "DELETE FROM asset_sources WHERE space_id = ?1 AND source_id = ?2",
                params![asset.space_id, source_id],
            )?;
        }
        for source in sources {
            source.validate()?;
            tx.execute(
                "INSERT OR REPLACE INTO sources(source_id, space_id, kind, locator_json, content_hash, \
                 artifact_ref, captured_at, evidence_level, verification_note, status) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    source.source_id,
                    source.space_id,
                    source.kind.as_str(),
                    to_json(&source.locator)?,
                    source.content_hash,
                    source.artifact_ref,
                    source.captured_at,
                    source.evidence_level.as_str(),
                    source.verification_note,
                    source.status.as_str(),
                ],
            )?;
        }
        for chunk in chunks {
            chunk.validate()?;
            tx.execute(
                "INSERT INTO asset_chunks(chunk_id, asset_id, space_id, chunk_index, page_number, \
                 paragraph_index, char_start, char_end, locator_json, text, text_hash, origin, \
                 source_id, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    chunk.chunk_id,
                    chunk.asset_id,
                    chunk.space_id,
                    chunk.chunk_index as i64,
                    chunk.page_number.map(i64::from),
                    chunk.paragraph_index.map(i64::from),
                    chunk.char_start.map(i64::from),
                    chunk.char_end.map(i64::from),
                    to_json(&chunk.locator)?,
                    chunk.text,
                    chunk.text_hash,
                    chunk.origin.as_str(),
                    chunk.source_id,
                    chunk.created_at,
                ],
            )?;
        }
        for link in links {
            tx.execute(
                "INSERT OR REPLACE INTO asset_sources(space_id, asset_id, source_id, chunk_id, role) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    link.space_id,
                    link.asset_id,
                    link.source_id,
                    link.chunk_id,
                    link.role,
                ],
            )?;
        }
        write_visual_analysis(&tx, analysis, false)?;
        tx.commit()?;
        Ok(())
    }

    pub fn insert_asset(&self, asset: &Asset) -> MindSpaceResult<()> {
        asset.validate()?;
        let source_locator = to_json(&asset.source_locator)?;
        let metadata = to_json(&asset.metadata)?;
        let result = self.conn.execute(
            "INSERT INTO assets(asset_id, space_id, owner_id, principal_id, original_filename, \
             display_name, mime_type, asset_kind, size_bytes, content_hash, storage_kind, \
             storage_path, source_locator_json, import_id, status, parse_status, parser_name, \
             parser_version, parse_error, storage_state, index_state, metadata_json, created_at, \
             updated_at, forgotten_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, \
             ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)",
            params![
                asset.asset_id,
                asset.space_id,
                asset.owner_id,
                asset.principal_id,
                asset.original_filename,
                asset.display_name,
                asset.mime_type,
                asset.asset_kind.as_str(),
                asset.size_bytes as i64,
                asset.content_hash,
                asset.storage_kind.as_str(),
                asset.storage_path,
                source_locator,
                asset.import_id,
                asset.status.as_str(),
                asset.parse_status.as_str(),
                asset.parser_name,
                asset.parser_version,
                asset.parse_error,
                asset.storage_state,
                asset.index_state,
                metadata,
                asset.created_at,
                asset.updated_at,
                asset.forgotten_at,
            ],
        );
        match result {
            Ok(_) => Ok(()),
            Err(rusqlite::Error::SqliteFailure(error, _))
                if error.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                Err(MindSpaceError::Conflict(format!(
                    "asset already exists: {}",
                    asset.asset_id
                )))
            }
            Err(error) => Err(MindSpaceError::StateDb(error)),
        }
    }

    pub fn update_asset(&self, asset: &Asset) -> MindSpaceResult<()> {
        asset.validate()?;
        let source_locator = to_json(&asset.source_locator)?;
        let metadata = to_json(&asset.metadata)?;
        let changed = self.conn.execute(
            "UPDATE assets SET owner_id = ?2, principal_id = ?3, original_filename = ?4, \
             display_name = ?5, mime_type = ?6, asset_kind = ?7, size_bytes = ?8, \
             content_hash = ?9, storage_kind = ?10, storage_path = ?11, \
             source_locator_json = ?12, import_id = ?13, status = ?14, parse_status = ?15, \
             parser_name = ?16, parser_version = ?17, parse_error = ?18, storage_state = ?19, \
             index_state = ?20, metadata_json = ?21, updated_at = ?22, forgotten_at = ?23 \
             WHERE space_id = ?24 AND asset_id = ?1",
            params![
                asset.asset_id,
                asset.owner_id,
                asset.principal_id,
                asset.original_filename,
                asset.display_name,
                asset.mime_type,
                asset.asset_kind.as_str(),
                asset.size_bytes as i64,
                asset.content_hash,
                asset.storage_kind.as_str(),
                asset.storage_path,
                source_locator,
                asset.import_id,
                asset.status.as_str(),
                asset.parse_status.as_str(),
                asset.parser_name,
                asset.parser_version,
                asset.parse_error,
                asset.storage_state,
                asset.index_state,
                metadata,
                asset.updated_at,
                asset.forgotten_at,
                asset.space_id,
            ],
        )?;
        if changed == 0 {
            return Err(MindSpaceError::NotFound(format!(
                "asset {}",
                asset.asset_id
            )));
        }
        Ok(())
    }

    pub fn get_asset(&self, space_id: &str, asset_id: &str) -> MindSpaceResult<Option<Asset>> {
        Ok(self
            .conn
            .query_row(
                &format!("{ASSET_SELECT} WHERE space_id = ?1 AND asset_id = ?2"),
                params![space_id, asset_id],
                asset_from_row,
            )
            .optional()?)
    }

    pub fn find_active_asset_by_hash(
        &self,
        space_id: &str,
        content_hash: &str,
        storage_kind: AssetStorageKind,
    ) -> MindSpaceResult<Option<Asset>> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "{ASSET_SELECT} WHERE space_id = ?1 AND content_hash = ?2 \
                     AND storage_kind = ?3 AND status = 'active' ORDER BY created_at, asset_id LIMIT 1"
                ),
                params![space_id, content_hash, storage_kind.as_str()],
                asset_from_row,
            )
            .optional()?)
    }

    pub fn list_assets(
        &self,
        space_id: &str,
        include_forgotten: bool,
    ) -> MindSpaceResult<Vec<Asset>> {
        let sql = if include_forgotten {
            format!("{ASSET_SELECT} WHERE space_id = ?1 ORDER BY created_at, asset_id")
        } else {
            format!(
                "{ASSET_SELECT} WHERE space_id = ?1 AND status = 'active' ORDER BY created_at, asset_id"
            )
        };
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params![space_id], asset_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn count_assets(&self, space_id: &str) -> MindSpaceResult<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM assets WHERE space_id = ?1 AND status = 'active'",
            params![space_id],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }

    pub fn insert_asset_import(&self, import: &AssetImport) -> MindSpaceResult<()> {
        import.validate()?;
        self.upsert_asset_import(import)
    }

    pub fn update_asset_import(&self, import: &AssetImport) -> MindSpaceResult<()> {
        import.validate()?;
        self.upsert_asset_import(import)
    }

    fn upsert_asset_import(&self, import: &AssetImport) -> MindSpaceResult<()> {
        let detail_json = match &import.detail {
            Some(detail) => Some(to_json(detail)?),
            None => None,
        };
        self.conn.execute(
            "INSERT INTO asset_imports(import_id, space_id, asset_id, operation_id, \
             original_filename, source_path, destination_path, temp_path, expected_hash, \
             observed_hash, size_bytes, state, error, detail_json, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16) \
             ON CONFLICT(import_id) DO UPDATE SET asset_id = excluded.asset_id, \
             operation_id = excluded.operation_id, original_filename = excluded.original_filename, \
             source_path = excluded.source_path, destination_path = excluded.destination_path, \
             temp_path = excluded.temp_path, expected_hash = excluded.expected_hash, \
             observed_hash = excluded.observed_hash, size_bytes = excluded.size_bytes, \
             state = excluded.state, error = excluded.error, detail_json = excluded.detail_json, \
             updated_at = excluded.updated_at",
            params![
                import.import_id,
                import.space_id,
                import.asset_id,
                import.operation_id,
                import.original_filename,
                import.source_path,
                import.destination_path,
                import.temp_path,
                import.expected_hash,
                import.observed_hash,
                import.size_bytes.map(|value| value as i64),
                import.state,
                import.error,
                detail_json,
                import.created_at,
                import.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_asset_import(
        &self,
        space_id: &str,
        import_id: &str,
    ) -> MindSpaceResult<Option<AssetImport>> {
        Ok(self
            .conn
            .query_row(
                "SELECT import_id, space_id, asset_id, operation_id, original_filename, \
                 source_path, destination_path, temp_path, expected_hash, observed_hash, \
                 size_bytes, state, error, detail_json, created_at, updated_at \
                 FROM asset_imports WHERE space_id = ?1 AND import_id = ?2",
                params![space_id, import_id],
                asset_import_from_row,
            )
            .optional()?)
    }

    pub fn list_asset_imports(
        &self,
        space_id: &str,
        states: &[&str],
    ) -> MindSpaceResult<Vec<AssetImport>> {
        let mut stmt = self.conn.prepare(
            "SELECT import_id, space_id, asset_id, operation_id, original_filename, \
             source_path, destination_path, temp_path, expected_hash, observed_hash, \
             size_bytes, state, error, detail_json, created_at, updated_at \
             FROM asset_imports WHERE space_id = ?1 ORDER BY created_at, import_id",
        )?;
        let rows = stmt
            .query_map(params![space_id], asset_import_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows
            .into_iter()
            .filter(|import| states.is_empty() || states.contains(&import.state.as_str()))
            .collect())
    }

    pub fn list_asset_chunks(
        &self,
        space_id: &str,
        asset_id: &str,
    ) -> MindSpaceResult<Vec<AssetChunk>> {
        let mut stmt = self.conn.prepare(
            "SELECT chunk_id, asset_id, space_id, chunk_index, page_number, paragraph_index, \
             char_start, char_end, locator_json, text, text_hash, origin, source_id, created_at \
             FROM asset_chunks WHERE space_id = ?1 AND asset_id = ?2 ORDER BY chunk_index, chunk_id",
        )?;
        let rows = stmt
            .query_map(params![space_id, asset_id], asset_chunk_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn count_asset_chunks(&self, space_id: &str, asset_id: &str) -> MindSpaceResult<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM asset_chunks WHERE space_id = ?1 AND asset_id = ?2",
            params![space_id, asset_id],
            |row| row.get(0),
        )?;
        Ok(count as usize)
    }

    pub fn get_asset_chunk_by_source(
        &self,
        space_id: &str,
        source_id: &str,
    ) -> MindSpaceResult<Option<AssetChunk>> {
        Ok(self
            .conn
            .query_row(
                "SELECT chunk_id, asset_id, space_id, chunk_index, page_number, paragraph_index, \
                 char_start, char_end, locator_json, text, text_hash, origin, source_id, created_at \
                 FROM asset_chunks WHERE space_id = ?1 AND source_id = ?2 LIMIT 1",
                params![space_id, source_id],
                asset_chunk_from_row,
            )
            .optional()?)
    }

    pub fn list_asset_source_links(
        &self,
        space_id: &str,
        asset_id: &str,
    ) -> MindSpaceResult<Vec<AssetSourceLink>> {
        let mut stmt = self.conn.prepare(
            "SELECT space_id, asset_id, source_id, chunk_id, role FROM asset_sources \
             WHERE space_id = ?1 AND asset_id = ?2 ORDER BY role, source_id",
        )?;
        let rows = stmt
            .query_map(params![space_id, asset_id], |row| {
                Ok(AssetSourceLink {
                    space_id: row.get(0)?,
                    asset_id: row.get(1)?,
                    source_id: row.get(2)?,
                    chunk_id: row.get(3)?,
                    role: row.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn find_asset_by_source(
        &self,
        space_id: &str,
        source_id: &str,
    ) -> MindSpaceResult<Option<Asset>> {
        let asset_id: Option<String> = self
            .conn
            .query_row(
                "SELECT asset_id FROM asset_sources WHERE space_id = ?1 AND source_id = ?2 \
                 UNION SELECT asset_id FROM asset_chunks WHERE space_id = ?1 AND source_id = ?2 \
                 LIMIT 1",
                params![space_id, source_id],
                |row| row.get(0),
            )
            .optional()?;
        match asset_id {
            Some(asset_id) => self.get_asset(space_id, &asset_id),
            None => Ok(None),
        }
    }

    pub fn list_nodes_referencing_sources(
        &self,
        space_id: &str,
        source_ids: &std::collections::HashSet<String>,
    ) -> MindSpaceResult<Vec<Node>> {
        if source_ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self
            .list_nodes(space_id, false)?
            .into_iter()
            .filter(|node| node.source_ids.iter().any(|id| source_ids.contains(id)))
            .collect())
    }

    /// Atomically replace an asset's extracted chunks, source rows and parse
    /// metadata. Previous sources that are not part of the new result are kept
    /// as `superseded` provenance instead of being silently deleted.
    pub fn apply_asset_parse_result(
        &self,
        asset: &Asset,
        chunks: &[AssetChunk],
        sources: &[Source],
        links: &[AssetSourceLink],
        now: &str,
    ) -> MindSpaceResult<()> {
        asset.validate()?;
        let tx = self.begin_immediate()?;
        let old_sources: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT DISTINCT source_id FROM asset_chunks WHERE space_id = ?1 AND asset_id = ?2 \
                 UNION SELECT source_id FROM asset_sources WHERE space_id = ?1 AND asset_id = ?2",
            )?;
            stmt.query_map(params![asset.space_id, asset.asset_id], |row| row.get(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        tx.execute(
            "DELETE FROM asset_chunks WHERE space_id = ?1 AND asset_id = ?2",
            params![asset.space_id, asset.asset_id],
        )?;
        tx.execute(
            "DELETE FROM asset_sources WHERE space_id = ?1 AND asset_id = ?2",
            params![asset.space_id, asset.asset_id],
        )?;
        let new_source_ids: std::collections::HashSet<&str> = sources
            .iter()
            .map(|source| source.source_id.as_str())
            .collect();
        for old_source in &old_sources {
            if !new_source_ids.contains(old_source.as_str()) {
                tx.execute(
                    "UPDATE sources SET status = 'superseded' WHERE space_id = ?1 AND source_id = ?2",
                    params![asset.space_id, old_source],
                )?;
            }
        }
        for source in sources {
            source.validate()?;
            tx.execute(
                "INSERT OR REPLACE INTO sources(source_id, space_id, kind, locator_json, content_hash, \
                 artifact_ref, captured_at, evidence_level, verification_note, status) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    source.source_id,
                    source.space_id,
                    source.kind.as_str(),
                    to_json(&source.locator)?,
                    source.content_hash,
                    source.artifact_ref,
                    source.captured_at,
                    source.evidence_level.as_str(),
                    source.verification_note,
                    source.status.as_str(),
                ],
            )?;
        }
        for chunk in chunks {
            chunk.validate()?;
            tx.execute(
                "INSERT INTO asset_chunks(chunk_id, asset_id, space_id, chunk_index, page_number, \
                 paragraph_index, char_start, char_end, locator_json, text, text_hash, origin, \
                 source_id, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    chunk.chunk_id,
                    chunk.asset_id,
                    chunk.space_id,
                    chunk.chunk_index as i64,
                    chunk.page_number.map(i64::from),
                    chunk.paragraph_index.map(i64::from),
                    chunk.char_start.map(i64::from),
                    chunk.char_end.map(i64::from),
                    to_json(&chunk.locator)?,
                    chunk.text,
                    chunk.text_hash,
                    chunk.origin.as_str(),
                    chunk.source_id,
                    chunk.created_at,
                ],
            )?;
        }
        for link in links {
            tx.execute(
                "INSERT OR REPLACE INTO asset_sources(space_id, asset_id, source_id, chunk_id, role) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    link.space_id,
                    link.asset_id,
                    link.source_id,
                    link.chunk_id,
                    link.role,
                ],
            )?;
        }
        tx.execute(
            "UPDATE assets SET parse_status = ?2, parser_name = ?3, parser_version = ?4, \
             parse_error = ?5, metadata_json = ?6, updated_at = ?7 WHERE space_id = ?8 AND asset_id = ?1",
            params![
                asset.asset_id,
                asset.parse_status.as_str(),
                asset.parser_name,
                asset.parser_version,
                asset.parse_error,
                to_json(&asset.metadata)?,
                now,
                asset.space_id,
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete_asset_chunk(&self, chunk_id: &str) -> MindSpaceResult<bool> {
        let changed = self.conn.execute(
            "DELETE FROM asset_chunks WHERE chunk_id = ?1",
            params![chunk_id],
        )?;
        Ok(changed > 0)
    }

    pub fn delete_asset_source_link(&self, space_id: &str, source_id: &str) -> MindSpaceResult<()> {
        self.conn.execute(
            "DELETE FROM asset_sources WHERE space_id = ?1 AND source_id = ?2",
            params![space_id, source_id],
        )?;
        Ok(())
    }

    /// Remove all derived chunk/source data for a forgotten asset, mark its
    /// Source rows forgotten with scrubbed locators, and mark the asset
    /// forgotten. Callers write the tombstone/suppression fingerprints first.
    pub fn update_asset_source_artifact_refs(
        &self,
        space_id: &str,
        asset_id: &str,
        artifact_ref: Option<&str>,
    ) -> MindSpaceResult<()> {
        self.conn.execute(
            "UPDATE sources SET artifact_ref = ?3 WHERE space_id = ?1 AND source_id IN \
             (SELECT source_id FROM asset_sources WHERE space_id = ?1 AND asset_id = ?2)",
            params![space_id, asset_id, artifact_ref],
        )?;
        Ok(())
    }

    pub fn forget_asset_derived(
        &self,
        space_id: &str,
        asset_id: &str,
        now: &str,
    ) -> MindSpaceResult<(usize, Vec<String>)> {
        let chunk_count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM asset_chunks WHERE space_id = ?1 AND asset_id = ?2",
            params![space_id, asset_id],
            |row| row.get(0),
        )?;
        let mut source_ids: Vec<String> = {
            let mut stmt = self.conn.prepare(
                "SELECT DISTINCT source_id FROM asset_chunks WHERE space_id = ?1 AND asset_id = ?2 \
                 UNION SELECT source_id FROM asset_sources WHERE space_id = ?1 AND asset_id = ?2",
            )?;
            stmt.query_map(params![space_id, asset_id], |row| row.get(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        for source_id in &source_ids {
            self.conn.execute(
                "UPDATE sources SET status = 'forgotten', locator_json = ?3, artifact_ref = NULL, \
                 verification_note = NULL WHERE space_id = ?1 AND source_id = ?2",
                params![
                    space_id,
                    source_id,
                    to_json(&serde_json::json!({
                        "forgotten": true,
                        "asset_id": asset_id,
                    }))?,
                ],
            )?;
        }
        self.conn.execute(
            "DELETE FROM asset_chunks WHERE space_id = ?1 AND asset_id = ?2",
            params![space_id, asset_id],
        )?;
        self.conn.execute(
            "DELETE FROM asset_sources WHERE space_id = ?1 AND asset_id = ?2",
            params![space_id, asset_id],
        )?;
        self.conn.execute(
            "DELETE FROM asset_visual_analyses WHERE space_id = ?1 AND asset_id = ?2",
            params![space_id, asset_id],
        )?;
        self.conn.execute(
            "UPDATE assets SET status = 'forgotten', forgotten_at = ?3, updated_at = ?3, \
             parse_error = COALESCE(parse_error, 'asset was forgotten'), index_state = 'removed' \
             WHERE space_id = ?1 AND asset_id = ?2",
            params![space_id, asset_id, now],
        )?;
        Ok((chunk_count as usize, std::mem::take(&mut source_ids)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::new_id;
    use crate::model::{AccessPolicy, now_utc_rfc3339};

    fn temp_state() -> (tempfile::TempDir, StateStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open_or_create(&dir.path().join("state.sqlite")).unwrap();
        (dir, store)
    }

    fn space() -> Space {
        Space {
            schema_version: 1,
            space_id: new_id("sp").unwrap(),
            tenant_id: "local".to_owned(),
            principal_id: "usr_local".to_owned(),
            owner_id: Some("usr_local".to_owned()),
            project_id: None,
            name: "Test".to_owned(),
            kind: SpaceKind::Personal,
            vault_path: "/tmp/vault".to_owned(),
            status: SpaceStatus::Active,
            default_policy_id: None,
            created_at: now_utc_rfc3339(),
            updated_at: now_utc_rfc3339(),
        }
    }

    #[test]
    fn probe_rejects_an_unrelated_database_without_modifying_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite");
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE unrelated (id INTEGER);")
            .unwrap();
        let before = std::fs::read(&path).unwrap();
        let result = StateStore::inspect_existing(&path);
        assert!(result.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn space_round_trip_and_duplicate_rejected() {
        let (_dir, store) = temp_state();
        let space = space();
        store.insert_space(&space).unwrap();
        assert_eq!(
            store.get_space(&space.space_id).unwrap(),
            Some(space.clone())
        );
        assert!(store.insert_space(&space).is_err());
        assert_eq!(store.list_spaces().unwrap().len(), 1);
    }

    #[test]
    fn node_path_and_id_constraints() {
        let (_dir, store) = temp_state();
        let space = space();
        store.insert_space(&space).unwrap();
        let node = Node {
            schema_version: 1,
            tenant_id: "local".to_owned(),
            principal_id: "usr_local".to_owned(),
            space_id: space.space_id.clone(),
            owner_id: Some("usr_local".to_owned()),
            project_id: None,
            node_id: new_id("nd").unwrap(),
            node_type: "note".to_owned(),
            title: "Title".to_owned(),
            status: NodeStatus::Active,
            path: "03-知识/a.md".to_owned(),
            content_hash: blake3::hash(b"x").to_hex().to_string(),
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
        };
        store.insert_node(&node).unwrap();
        assert_eq!(
            store.get_node(&space.space_id, &node.node_id).unwrap(),
            Some(node.clone())
        );
        // Same path with a different id is rejected by UNIQUE(space_id, path).
        let mut duplicate = node.clone();
        duplicate.node_id = new_id("nd").unwrap();
        assert!(store.insert_node(&duplicate).is_err());
        // Same id at another path is also rejected by node_id PK.
        let mut duplicate = node.clone();
        duplicate.path = "03-知识/b.md".to_owned();
        assert!(store.insert_node(&duplicate).is_err());
    }

    #[test]
    fn scope_lease_fences_generation_and_releases() {
        let (_dir, store) = temp_state();
        let owner = format!("{}-nonce", std::process::id());
        let first = store
            .acquire_scope_lease("space:1", &owner, 1_000, Duration::from_secs(10))
            .unwrap();
        assert_eq!(first.generation, 1);
        assert!(matches!(
            store.acquire_scope_lease("space:1", "222-nonce", 1_001, Duration::from_secs(10)),
            Err(MindSpaceError::Busy(_))
        ));
        assert!(
            store
                .validate_scope_lease("space:1", &owner, 1, 1_005)
                .unwrap()
        );
        assert!(
            !store
                .validate_scope_lease("space:1", &owner, 1, 1_010)
                .unwrap()
        );
        assert!(
            !store
                .validate_scope_lease("space:1", "222-nonce", 1, 1_005)
                .unwrap()
        );
        // After expiry a new holder gets a higher generation.
        let second = store
            .acquire_scope_lease("space:1", "222-nonce", 1_010, Duration::from_secs(10))
            .unwrap();
        assert_eq!(second.generation, 2);
        assert!(
            !store
                .validate_scope_lease("space:1", &owner, 1, 1_011)
                .unwrap()
        );
        assert!(!store.release_scope_lease("space:1", &owner, 1).unwrap());
        assert!(
            store
                .release_scope_lease("space:1", "222-nonce", 2)
                .unwrap()
        );
        let third = store
            .acquire_scope_lease("space:1", "333-nonce", 1_012, Duration::from_secs(10))
            .unwrap();
        assert_eq!(third.generation, 3);
    }

    #[test]
    fn policy_round_trip() {
        let (_dir, store) = temp_state();
        let policy = AccessPolicy {
            schema_version: 1,
            policy_id: new_id("pol").unwrap(),
            space_id: new_id("sp").unwrap(),
            tenant_id: "local".to_owned(),
            owner_principal_id: "usr_local".to_owned(),
            visibility: "private".to_owned(),
            rules: vec![],
            require_auth: true,
            default_effect: "deny".to_owned(),
        };
        store.insert_access_policy("now", &policy).unwrap();
        assert_eq!(
            store.get_access_policy(&policy.policy_id).unwrap(),
            Some(policy)
        );
    }
}
