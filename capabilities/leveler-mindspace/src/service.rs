//! High-level MindSpace service used by the CLI and integration tests.
//!
//! This facade owns only composition: it opens the state database, Vault and
//! blob store, routes every mutation through the shared proposal/reconcile/
//! forget paths, and never duplicates knowledge logic.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::blob_store::BlobStore;
use crate::config::MindSpaceConfig;
use crate::error::{MindSpaceError, MindSpaceResult};
use crate::exchange::hash_bytes;
use crate::forget::{ForgetOutcome, ForgetReason, ForgetTarget, forget};
use crate::health::{HealthReport, health};
use crate::ids::new_id;
use crate::index::{
    GraphResponse, IndexNodeInput, SearchIndex, SearchResponse, rebuild_index_file,
};
use crate::markdown::{parse_document, parse_wikilinks};
use crate::model::{
    AccessPolicy, Node, NodeStatus, Space, SpaceKind, SpaceStatus, now_utc_rfc3339,
};
use crate::proposal::{CommitOutcome, commit_proposal, scope_key};
use crate::reconcile::{ReconcileReport, reconcile_under_lease};
use crate::state::{ScopeLease, StateStore};
use crate::vault::Vault;

#[derive(Debug, Clone)]
pub struct SearchOptions {
    pub limit: usize,
    pub offset: usize,
    pub include_archived: bool,
    pub statuses: Option<Vec<NodeStatus>>,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            limit: 20,
            offset: 0,
            include_archived: false,
            statuses: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceStatusReport {
    pub space_id: String,
    pub name: String,
    pub kind: String,
    pub vault_path: String,
    pub node_count: usize,
    pub revision_count: usize,
    pub pending_proposals: usize,
    pub index_status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusReport {
    pub initialized: bool,
    pub enabled: bool,
    pub vault_path: String,
    pub state_path: String,
    pub layout: String,
    pub index_status: String,
    pub spaces: Vec<SpaceStatusReport>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecallSource {
    pub source_id: String,
    pub kind: String,
    pub evidence_level: String,
    pub content_hash: Option<String>,
    pub verification_note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecallItem {
    pub node_id: String,
    pub title: String,
    pub path: String,
    pub status: String,
    pub trust: String,
    pub content_hash: String,
    pub revision_id: String,
    pub excerpt: String,
    pub score: f64,
    pub source_ids: Vec<String>,
    pub sources: Vec<RecallSource>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecallResult {
    pub query: String,
    pub items: Vec<RecallItem>,
    pub total_bytes: usize,
    pub truncated: bool,
}

/// Lexical plan requested by callers that may include historical statuses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecallPlan {
    All,
    Any,
}

#[derive(Clone, Copy)]
enum TermMatch {
    All,
    Any,
    AnyGated(f64),
}

struct RankedNotes {
    items: Vec<(Node, f64)>,
    drift: usize,
    truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RebuildReport {
    pub space_id: String,
    pub indexed_nodes: usize,
    pub relations: usize,
    pub skipped_nodes: Vec<String>,
    pub index_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoCommitApplied {
    pub proposal_id: String,
    pub revision_id: String,
    pub node_id: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoCommitFailure {
    pub proposal_id: String,
    pub error: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoCommitReport {
    pub policy_enabled: bool,
    pub attempted: usize,
    pub applied: Vec<AutoCommitApplied>,
    pub conflicted: Vec<String>,
    pub failed: Vec<AutoCommitFailure>,
    pub already_applied: usize,
}

pub struct MindSpaceService {
    config: MindSpaceConfig,
    space: Space,
    /// Trusted principal this service instance acts for. Constructed by the
    /// host from its authenticated identity, never from model or client text.
    principal_id: String,
    state: StateStore,
    vault: Vault,
    blobs: BlobStore,
}

pub fn owner_token() -> String {
    format!(
        "{}-{}",
        std::process::id(),
        new_id("op").unwrap_or_else(|_| "00000000000000000000000000".to_owned())
    )
}

fn build_vault(config: &MindSpaceConfig) -> Vault {
    Vault::new(
        config.vault_path.clone(),
        config.max_markdown_bytes,
        config.max_scan_files,
        config.max_scan_entries,
        config.ignore_dirs.clone(),
    )
}

/// Read-only status report. Never creates the Vault, state or index.
pub fn status(config: &MindSpaceConfig) -> MindSpaceResult<StatusReport> {
    config.validate()?;
    let layout = crate::layout::detect_layout(&config.vault_path)
        .layout
        .canonical()
        .as_str()
        .to_owned();
    let state_path = config.state_db_path();
    if !state_path.is_file() {
        return Ok(StatusReport {
            initialized: false,
            enabled: config.enabled,
            vault_path: config.vault_path.to_string_lossy().into_owned(),
            state_path: config.state_path.to_string_lossy().into_owned(),
            layout,
            index_status: "not_initialized".to_owned(),
            spaces: Vec::new(),
        });
    }
    let state = StateStore::open_existing(&state_path)?;
    let index = SearchIndex::open_existing(&config.index_db_path());
    let index_status = match &index {
        Ok(index) => index
            .space_status("")
            .ok()
            .flatten()
            .unwrap_or_else(|| "ready".to_owned()),
        Err(error) => format!("not_ready: {error}"),
    };
    let mut spaces = Vec::new();
    for space in state.list_spaces()? {
        let index_status = match &index {
            Ok(index) => index
                .space_status(&space.space_id)
                .ok()
                .flatten()
                .unwrap_or_else(|| "not_ready".to_owned()),
            Err(_) => "not_ready".to_owned(),
        };
        spaces.push(SpaceStatusReport {
            space_id: space.space_id.clone(),
            name: space.name.clone(),
            kind: space.kind.as_str().to_owned(),
            vault_path: space.vault_path.clone(),
            node_count: state.count_nodes(&space.space_id)?,
            revision_count: state.count_revisions(&space.space_id)?,
            pending_proposals: state
                .list_proposals(&space.space_id, Some(crate::model::ProposalState::Pending))?
                .len(),
            index_status,
        });
    }
    Ok(StatusReport {
        initialized: true,
        enabled: config.enabled,
        vault_path: config.vault_path.to_string_lossy().into_owned(),
        state_path: config.state_path.to_string_lossy().into_owned(),
        layout,
        index_status,
        spaces,
    })
}

/// Explicitly initialize a Space. Creates the Vault layout and state database;
/// never called by ordinary product startup.
pub fn init_space(config: &MindSpaceConfig, name: &str, kind: SpaceKind) -> MindSpaceResult<Space> {
    config.validate()?;
    if name.trim().is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "space name must not be empty".to_owned(),
        ));
    }
    let vault = build_vault(config);
    vault.init_layout()?;
    let vault_path = vault.canonical_root()?.to_string_lossy().into_owned();
    let state = StateStore::open_or_create(&config.state_db_path())?;
    if let Some(existing) = state.find_space_by_vault_path(&vault_path)? {
        return Ok(existing);
    }
    let now = now_utc_rfc3339();
    let space_id = new_id("sp")?;
    let policy_id = new_id("pol")?;
    let space = Space {
        schema_version: 1,
        space_id: space_id.clone(),
        tenant_id: "local".to_owned(),
        principal_id: "usr_local".to_owned(),
        owner_id: Some("usr_local".to_owned()),
        project_id: None,
        name: name.to_owned(),
        kind,
        vault_path,
        status: SpaceStatus::Active,
        default_policy_id: Some(policy_id.clone()),
        created_at: now.clone(),
        updated_at: now.clone(),
    };
    let policy = AccessPolicy {
        schema_version: 1,
        policy_id,
        space_id: space_id.clone(),
        tenant_id: "local".to_owned(),
        owner_principal_id: "usr_local".to_owned(),
        visibility: "private".to_owned(),
        rules: Vec::new(),
        require_auth: true,
        default_effect: "deny".to_owned(),
    };
    let tx = state.begin_immediate()?;
    state.insert_space(&space)?;
    state.insert_access_policy(&now, &policy)?;
    state.record_audit(
        Some(&space_id),
        Some("user"),
        "space_initialized",
        Some("space"),
        Some(&space_id),
        Some(&serde_json::json!({"name": name, "kind": kind.as_str()})),
        &now,
    )?;
    tx.commit()?;
    vault.write_space_helper(&space_id, name, kind.as_str())?;
    Ok(space)
}

/// Rebuild the derived index from state + Vault bytes atomically.
pub fn rebuild_index_from_state(
    state: &StateStore,
    vault: &Vault,
    space_id: &str,
    index_path: &Path,
    now: &str,
) -> MindSpaceResult<RebuildReport> {
    state
        .get_space(space_id)?
        .ok_or_else(|| MindSpaceError::NotFound(format!("space {space_id}")))?;
    let nodes = state.list_nodes(space_id, false)?;
    let relations = state.list_relations(space_id)?;
    let mut inputs = Vec::with_capacity(nodes.len());
    let mut skipped = Vec::new();
    for node in nodes {
        if node.status == NodeStatus::Deleted {
            continue;
        }
        let absolute = match vault.absolute_for_node_path(&node.path) {
            Ok(path) => path,
            Err(error) => {
                skipped.push(format!("{}: {error}", node.node_id));
                continue;
            }
        };
        let bytes = match crate::memory_engine::path_safety::read_regular_nofollow(
            &absolute,
            vault.max_markdown_bytes(),
        ) {
            Ok(bytes) => bytes,
            Err(error) => {
                skipped.push(format!("{}: {error}", node.node_id));
                continue;
            }
        };
        if hash_bytes(&bytes) != node.content_hash {
            skipped.push(format!("{}: hash mismatch", node.node_id));
            continue;
        }
        let text = match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => {
                skipped.push(format!("{}: invalid UTF-8", node.node_id));
                continue;
            }
        };
        let document = match parse_document(&text) {
            Ok(document) => document,
            Err(error) => {
                skipped.push(format!("{}: {error}", node.node_id));
                continue;
            }
        };
        let wikilinks = parse_wikilinks(&document.body);
        inputs.push(IndexNodeInput {
            node,
            content: Some(document.body),
            wikilinks,
        });
    }
    let relation_count = relations
        .iter()
        .filter(|relation| relation.space_id == space_id)
        .count();
    let assets = state.list_assets(space_id, false)?;
    let mut asset_chunks = Vec::with_capacity(assets.len());
    for asset in &assets {
        let chunks = state.list_asset_chunks(space_id, &asset.asset_id)?;
        asset_chunks.push((asset.clone(), chunks));
    }
    let asset_count = asset_chunks.len();
    rebuild_index_file(index_path, |index| {
        index.sync_space(space_id, &inputs, &relations)?;
        for (asset, chunks) in &asset_chunks {
            index.sync_asset(asset, chunks, now)?;
        }
        Ok(())
    })?;
    state.set_index_health(space_id, false, None, now)?;
    state.record_audit(
        Some(space_id),
        Some("system"),
        "index_rebuilt",
        Some("space"),
        Some(space_id),
        Some(&serde_json::json!({
            "indexed_nodes": inputs.len(),
            "indexed_assets": asset_count,
            "relations": relation_count,
            "skipped": skipped,
        })),
        now,
    )?;
    Ok(RebuildReport {
        space_id: space_id.to_owned(),
        indexed_nodes: inputs.len(),
        relations: relation_count,
        skipped_nodes: skipped,
        index_path: index_path.to_string_lossy().into_owned(),
    })
}

impl MindSpaceService {
    /// Open an initialized Space. `space_id` overrides automatic resolution.
    pub fn open_existing(
        config: &MindSpaceConfig,
        space_id: Option<&str>,
    ) -> MindSpaceResult<Self> {
        Self::open_existing_as(config, space_id, None)
    }

    /// Open an existing Space as a trusted principal. `None` uses the Space
    /// owner principal (the ordinary user path); a product actor such as a
    /// Bot supplies its own stable principal and is subject to the Space's
    /// AccessPolicy for reads, search, recall and writes.
    pub fn open_existing_as(
        config: &MindSpaceConfig,
        space_id: Option<&str>,
        principal_id: Option<&str>,
    ) -> MindSpaceResult<Self> {
        config.validate()?;
        if let Some(recovery) = crate::backup::recover_interrupted_restore(config)? {
            tracing::warn!(
                attempt = %recovery.attempt,
                backup_id = %recovery.backup_id,
                outcome = %recovery.outcome,
                "recovered an interrupted MindSpace restore before opening the Space"
            );
        }
        let state_path = config.state_db_path();
        if !state_path.is_file() {
            return Err(MindSpaceError::NotInitialized(format!(
                "MindSpace state is not initialized at {}; run `leveler mindspace init` explicitly",
                config.state_path.display()
            )));
        }
        let state = StateStore::open_existing(&state_path)?;
        let mut space = match space_id {
            Some(space_id) => state
                .get_space(space_id)?
                .ok_or_else(|| MindSpaceError::NotFound(format!("space {space_id}")))?,
            None => {
                let spaces = state.list_spaces()?;
                if spaces.is_empty() {
                    return Err(MindSpaceError::NotInitialized(
                        "no Space is registered in state".to_owned(),
                    ));
                }
                let config_path = config.vault_path.to_string_lossy().into_owned();
                let config_canonical = dunce::canonicalize(&config.vault_path)
                    .map(|path| path.to_string_lossy().into_owned())
                    .ok();
                let matched = spaces.iter().find(|space| {
                    space.vault_path == config_path
                        || config_canonical
                            .as_deref()
                            .is_some_and(|path| path == space.vault_path)
                });
                match matched {
                    Some(space) => space.clone(),
                    None if spaces.len() == 1 => spaces[0].clone(),
                    None => {
                        return Err(MindSpaceError::Config(format!(
                            "multiple Spaces are registered and none matches vault_path {}; pass --space",
                            config.vault_path.display()
                        )));
                    }
                }
            }
        };
        // Support an explicit Vault move: only when the old configured path no
        // longer exists and the new path does, update the space record instead
        // of treating the new directory as a different Space.
        let new_vault = build_vault(config);
        if new_vault.exists() {
            let new_canonical = new_vault.canonical_root()?.to_string_lossy().into_owned();
            if new_canonical != space.vault_path {
                let old_exists = Path::new(&space.vault_path).is_dir();
                if old_exists {
                    return Err(MindSpaceError::Conflict(format!(
                        "vault_path {} differs from registered {} and the old path still exists; refusing to bind both locations to Space {}",
                        new_canonical, space.vault_path, space.space_id
                    )));
                }
                let now = now_utc_rfc3339();
                state.update_space_vault_path(&space.space_id, &new_canonical, &now)?;
                state.record_audit(
                    Some(&space.space_id),
                    Some("user"),
                    "vault_path_relocated",
                    Some("space"),
                    Some(&space.space_id),
                    Some(&serde_json::json!({
                        "old_vault_path": space.vault_path,
                        "new_vault_path": new_canonical,
                    })),
                    &now,
                )?;
                space.vault_path = new_canonical;
            }
        }
        let blobs = BlobStore::new(&config.revisions_dir());
        let principal_id = principal_id
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| space.principal_id.clone());
        Ok(Self {
            config: config.clone(),
            space,
            principal_id,
            state,
            vault: new_vault,
            blobs,
        })
    }

    pub fn config(&self) -> &MindSpaceConfig {
        &self.config
    }

    /// Active retrieval mode actually serving this Space (`"hybrid"` when a
    /// verified local embedding model is available and enabled, otherwise `"lexical"`).
    pub fn active_retrieval_mode(&self) -> &'static str {
        if let Some(dir) = self.config.effective_embedding_model_dir()
            && crate::local_embedding::inspect_local_model_dir(&dir).is_ok()
        {
            "hybrid"
        } else {
            "lexical"
        }
    }

    /// Verified local embedding model identity when configured and present.
    pub fn local_embedding_identity(
        &self,
    ) -> Option<crate::local_embedding::LocalEmbeddingIdentity> {
        self.config
            .effective_embedding_model_dir()
            .and_then(|dir| crate::local_embedding::inspect_local_model_dir(&dir).ok())
    }

    /// Eagerly embed up to `max_nodes` non-deleted nodes into `semantic.sqlite`
    /// using batched pure-Rust inference. No-op when lexical-only or no local
    /// embedding model is present.
    pub fn warm_semantic_index(&self, max_nodes: usize) -> MindSpaceResult<usize> {
        let Some(model_dir) = self.config.effective_embedding_model_dir() else {
            return Ok(0);
        };
        let embedder = crate::local_embedding::load_or_get_embedder(&model_dir)?;
        let sem_index = crate::semantic_index::SemanticVectorIndex::open_or_create(
            &self.config.semantic_db_path(),
        )?;
        let id_info = embedder.identity();
        let vault_id = self.space.space_id.clone();
        let nodes = self.state.list_nodes(&self.space.space_id, false)?;
        let mut pending: Vec<(crate::semantic_index::VectorIdentity, String)> = Vec::new();
        for node in nodes {
            if pending.len() >= max_nodes {
                break;
            }
            if node.status == NodeStatus::Deleted {
                continue;
            }
            if sem_index.has_current_vector(
                &vault_id,
                &node.node_id,
                &node.current_revision_id,
                &node.content_hash,
                &id_info.model_id,
                &id_info.model_version,
            )? {
                continue;
            }
            let Ok((bytes, disk_hash)) = self.vault.read_node_file(&node.path) else {
                continue;
            };
            if disk_hash != node.content_hash {
                continue;
            }
            let Ok(text) = String::from_utf8(bytes) else {
                continue;
            };
            let Ok(doc) = parse_document(&text) else {
                continue;
            };
            let scope_key = semantic_scope_key_for_path(&node.path);
            for (fact_id, passage) in
                crate::local_embedding::chunk_passage_for_embedding(&node.title, &doc.body)
            {
                pending.push((
                    crate::semantic_index::VectorIdentity {
                        vault_identity: vault_id.clone(),
                        scope_identity: scope_key.clone(),
                        document_identity: node.node_id.clone(),
                        fact_identity: fact_id,
                        revision: node.current_revision_id.clone(),
                        content_hash: node.content_hash.clone(),
                        embedding_model_identity: id_info.model_id.clone(),
                        embedding_model_version: id_info.model_version.clone(),
                        embedding_dimension: id_info.dimension,
                        index_version: crate::semantic_index::SEMANTIC_INDEX_VERSION,
                    },
                    passage,
                ));
            }
        }
        let mut written = 0usize;
        for chunk in pending.chunks(32) {
            let texts: Vec<&str> = chunk.iter().map(|(_, t)| t.as_str()).collect();
            let vecs = embedder.embed_passage_batch(&texts)?;
            for ((identity, _), vec) in chunk.iter().zip(vecs.iter()) {
                sem_index.upsert(identity, vec)?;
                written += 1;
            }
        }
        Ok(written)
    }

    /// Remove derived semantic vectors for a forgotten/deleted/archived node (V16).
    pub fn purge_semantic_vectors_for_node(&self, node_id: &str) {
        let sem_path = self.config.semantic_db_path();
        if sem_path.is_file()
            && let Ok(sem_index) =
                crate::semantic_index::SemanticVectorIndex::open_or_create(&sem_path)
        {
            let _ = sem_index.remove_document(&self.space.space_id, node_id);
        }
    }

    pub fn space(&self) -> &Space {
        &self.space
    }

    /// Trusted principal this service instance acts for.
    pub fn principal_id(&self) -> &str {
        &self.principal_id
    }

    /// Whether the Space's AccessPolicy grants this service's principal the
    /// requested action on `path`. Fail closed when the policy is missing or
    /// unreadable; an owner principal is allowed by the policy itself.
    pub fn access_allowed(&self, action: &str, path: Option<&str>) -> bool {
        let policy = self
            .space
            .default_policy_id
            .as_deref()
            .and_then(|id| self.state.get_access_policy(id).ok().flatten());
        policy.is_some_and(|policy| policy.allows(&self.principal_id, action, path))
    }

    /// Like [`Self::access_allowed`] but surfaces a storage error instead of
    /// silently denying, for callers that must distinguish unavailable policy.
    pub fn checked_access(&self, action: &str, path: Option<&str>) -> MindSpaceResult<bool> {
        let Some(policy_id) = self.space.default_policy_id.as_deref() else {
            return Ok(false);
        };
        let Some(policy) = self.state.get_access_policy(policy_id)? else {
            return Ok(false);
        };
        Ok(policy.allows(&self.principal_id, action, path))
    }

    pub fn state(&self) -> &StateStore {
        &self.state
    }

    pub fn vault(&self) -> &Vault {
        &self.vault
    }

    /// Canonical layout of the Vault used for every write path.
    pub fn layout(&self) -> crate::layout::VaultLayout {
        self.vault.layout()
    }

    pub fn blobs(&self) -> &BlobStore {
        &self.blobs
    }

    pub(crate) fn lease_duration(&self) -> Duration {
        Duration::from_secs(self.config.commit_lease_secs.max(1) as u64)
    }

    pub fn reconcile(&self) -> MindSpaceResult<ReconcileReport> {
        let lease = self.state.acquire_scope_lease_bounded(
            &self.scope_key(),
            &owner_token(),
            self.lease_duration(),
            Duration::from_millis(800),
        )?;
        let guard = crate::state::ScopeLeaseGuard::new(&self.state, lease);
        let now_unix = chrono::Utc::now().timestamp();
        let now = now_utc_rfc3339();
        let result = self.reconcile_holding_lease(guard.lease(), now_unix, &now);
        let _ = guard.release();
        // Archiving uses the ordinary note commit path and its own lease.
        let mut report = result?;
        if let Err(error) = crate::promotion::recover_source_archives(self) {
            report
                .warnings
                .push(format!("promotion recovery pending: {error}"));
        }
        Ok(report)
    }

    /// Acquire this Space's scope lease for a file operation that mutates
    /// Vault bytes and then converges state/index under the same lease.
    pub(crate) fn acquire_file_lease(&self) -> MindSpaceResult<(ScopeLease, i64, String)> {
        let lease = self.state.acquire_scope_lease_bounded(
            &self.scope_key(),
            &owner_token(),
            self.lease_duration(),
            Duration::from_millis(800),
        )?;
        let now_unix = chrono::Utc::now().timestamp();
        let now = now_utc_rfc3339();
        Ok((lease, now_unix, now))
    }

    pub(crate) fn release_file_lease(&self, lease: &ScopeLease) {
        let _ = self
            .state
            .release_scope_lease(&lease.scope_key, &lease.owner, lease.generation);
    }

    /// Converge state/index while holding the lease from [`Self::acquire_file_lease`].
    pub(crate) fn reconcile_holding_lease(
        &self,
        lease: &ScopeLease,
        now_unix: i64,
        now: &str,
    ) -> MindSpaceResult<ReconcileReport> {
        let mut report = self.reconcile_with_lease_source(now, |index| {
            reconcile_under_lease(
                &self.state,
                &self.vault,
                &self.blobs,
                index,
                &self.config.conflicts_dir(),
                &self.space.space_id,
                lease,
                now_unix,
                now,
            )
        })?;
        self.finish_reconcile(&mut report, now);
        Ok(report)
    }

    fn finish_reconcile(&self, report: &mut ReconcileReport, now: &str) {
        match self.recover_asset_imports(now) {
            Ok(asset_report) => {
                for (import_id, error) in asset_report.failed {
                    report.warnings.push(format!(
                        "asset import recovery failed for {import_id}: {error}"
                    ));
                }
            }
            Err(error) => {
                report
                    .warnings
                    .push(format!("asset import recovery could not run: {error}"));
            }
        }
        match self.relocate_missing_assets(now) {
            Ok(count) if count > 0 => {
                tracing::info!(
                    count,
                    "MindSpace relocated moved asset originals by content hash"
                );
            }
            Ok(_) => {}
            Err(error) => {
                report
                    .warnings
                    .push(format!("asset relocation pass failed: {error}"));
            }
        }
    }

    fn reconcile_with_lease_source(
        &self,
        now: &str,
        run: impl Fn(Option<&SearchIndex>) -> MindSpaceResult<ReconcileReport>,
    ) -> MindSpaceResult<ReconcileReport> {
        let index_result = SearchIndex::open_existing(&self.config.index_db_path());
        match &index_result {
            Ok(index) => run(Some(index)),
            Err(MindSpaceError::Unsupported(message)) => {
                Err(MindSpaceError::Unsupported(message.clone()))
            }
            Err(_) => {
                let mut report = run(None)?;
                // Index was missing/corrupt: rebuild it from the freshly
                // reconciled state and Vault.
                match rebuild_index_from_state(
                    &self.state,
                    &self.vault,
                    &self.space.space_id,
                    &self.config.index_db_path(),
                    now,
                ) {
                    Ok(_) => {
                        report.index_synced = true;
                        report.index_error = None;
                    }
                    Err(error) => {
                        report.index_synced = false;
                        report.index_error = Some(error.to_string());
                        let _ = self.state.set_index_health(
                            &self.space.space_id,
                            true,
                            Some(&error.to_string()),
                            now,
                        );
                    }
                }
                Ok(report)
            }
        }
    }

    pub fn rebuild_index(&self) -> MindSpaceResult<RebuildReport> {
        let now = now_utc_rfc3339();
        rebuild_index_from_state(
            &self.state,
            &self.vault,
            &self.space.space_id,
            &self.config.index_db_path(),
            &now,
        )
    }

    pub fn list_nodes(&self, include_deleted: bool) -> MindSpaceResult<Vec<Node>> {
        let nodes = self
            .state
            .list_nodes(&self.space.space_id, include_deleted)?;
        // A restricted principal must not enumerate paths its AccessPolicy
        // denies. The owner principal is allowed by the policy itself.
        Ok(nodes
            .into_iter()
            .filter(|node| self.access_allowed("read", Some(&node.path)))
            .collect())
    }

    pub fn get_node(&self, id_or_path: &str) -> MindSpaceResult<Node> {
        let node = if id_or_path.starts_with("nd_") {
            self.state.get_node(&self.space.space_id, id_or_path)?
        } else {
            let path = crate::model::validate_markdown_path(id_or_path)?;
            self.state.get_node_by_path(&self.space.space_id, &path)?
        };
        let node = node.ok_or_else(|| MindSpaceError::NotFound(format!("node {id_or_path}")))?;
        if !self.access_allowed("read", Some(&node.path)) {
            return Err(MindSpaceError::Forbidden(format!(
                "principal {} may not read {} in space {}",
                self.principal_id, node.path, self.space.space_id
            )));
        }
        Ok(node)
    }

    pub fn search(&self, query: &str, options: &SearchOptions) -> MindSpaceResult<SearchResponse> {
        let index = SearchIndex::open_existing(&self.config.index_db_path())?;
        let space = &self.space.space_id;
        let policy = match self.space.default_policy_id.as_deref() {
            Some(id) => self.state.get_access_policy(id)?,
            None => None,
        };
        index.search_filtered(
            space,
            query,
            (options.limit, options.offset),
            options.include_archived,
            options.statuses.as_deref(),
            |batch| {
                let ids: Vec<_> = batch.iter().map(|hit| hit.node_id.as_str()).collect();
                let versions = self.state.search_node_versions(space, &ids)?;
                batch.retain(|hit| {
                    versions.get(&hit.node_id).is_some_and(|(path, hash)| {
                        *hash == hit.content_hash
                            && *path == hit.path
                            && policy.as_ref().is_some_and(|policy| {
                                policy.allows(&self.principal_id, "read", Some(path))
                            })
                    })
                });
                Ok(())
            },
        )
    }

    /// Generic ranked candidate retrieval over readable active/draft notes.
    ///
    /// Returns nodes ranked by FTS5 BM25 and inverse term frequencies after checking
    /// each hit against the current state revision and read access policy.
    /// The caller applies scope filtering through `accept`; semantic relation
    /// judgment is never made here.
    pub fn retrieve_candidates(
        &self,
        query: &str,
        limit: usize,
        accept: &dyn Fn(&Node) -> bool,
    ) -> MindSpaceResult<Vec<Node>> {
        if limit == 0 || query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let pool = limit.saturating_mul(3).min(192);
        Ok(self
            .rank_notes(query, pool, TermMatch::Any, accept)?
            .items
            .into_iter()
            .take(limit)
            .map(|(node, _)| node)
            .collect())
    }

    /// Use one snapshot of the caller's policy for both lexical plans. The
    /// index proposes identities; only current State rows can admit a note.
    fn rank_notes(
        &self,
        query: &str,
        limit: usize,
        plan: TermMatch,
        accept: &dyn Fn(&Node) -> bool,
    ) -> MindSpaceResult<RankedNotes> {
        self.rank_notes_with_statuses(
            query,
            limit,
            plan,
            &[NodeStatus::Active, NodeStatus::Draft],
            accept,
        )
    }

    fn rank_notes_with_statuses(
        &self,
        query: &str,
        limit: usize,
        plan: TermMatch,
        statuses: &[NodeStatus],
        accept: &dyn Fn(&Node) -> bool,
    ) -> MindSpaceResult<RankedNotes> {
        let index = SearchIndex::open_existing(&self.config.index_db_path())?;
        let space = &self.space.space_id;
        let policy = match self.space.default_policy_id.as_deref() {
            Some(id) => self.state.get_access_policy(id)?,
            None => None,
        };
        let now = now_utc_rfc3339();
        let mut eligible = HashMap::new();
        let mut drift = 0;
        let mut admit = |id: &str, path: &str, hash: &str| -> MindSpaceResult<bool> {
            let Some(node) = self.state.get_node(space, id)? else {
                drift += 1;
                return Ok(false);
            };
            if node.path != path || node.content_hash != hash {
                drift += 1;
                return Ok(false);
            }
            if !statuses.contains(&node.status)
                || !node_within_validity(&node, &now)
                || !policy
                    .as_ref()
                    .is_some_and(|p| p.allows(&self.principal_id, "read", Some(path)))
                || !accept(&node)
            {
                return Ok(false);
            }
            eligible.insert(node.node_id.clone(), node);
            Ok(true)
        };
        let (hits, truncated) = match plan {
            TermMatch::Any => {
                let hits = index.search_any_terms_filtered(space, query, limit, statuses, admit)?;
                let truncated = hits.len() == limit;
                (hits, truncated)
            }
            TermMatch::AnyGated(min_coverage) => {
                let hits = index.search_any_terms_gated(
                    space,
                    query,
                    limit,
                    statuses,
                    min_coverage,
                    admit,
                )?;
                let truncated = hits.len() == limit;
                (hits, truncated)
            }
            TermMatch::All => {
                let page = index.search_filtered(
                    space,
                    query,
                    (limit, 0),
                    false,
                    Some(statuses),
                    |batch| {
                        let mut visible = Vec::new();
                        for hit in batch.drain(..) {
                            if admit(&hit.node_id, &hit.path, &hit.content_hash)? {
                                visible.push(hit);
                            }
                        }
                        *batch = visible;
                        Ok(())
                    },
                )?;
                (page.results, page.truncated)
            }
        };
        // V14 / V15 / V16: Production hybrid retrieval (Lexical + Local Semantic RRF).
        // Strictly inactive in `RetrievalMode::Lexical` or when no verified local model
        // is installed (zero download, zero load, transparent lexical fallback).
        if let Some(model_dir) = self.config.effective_embedding_model_dir()
            && let Ok(embedder) = crate::local_embedding::load_or_get_embedder(&model_dir)
            && let Ok(sem_index) = crate::semantic_index::SemanticVectorIndex::open_or_create(
                &self.config.semantic_db_path(),
            )
        {
            let id_info = embedder.identity();
            let vault_id = self.space.space_id.clone();
            let mut allowed_scopes_set: std::collections::HashSet<String> =
                std::collections::HashSet::new();
            let mut authorized_nodes: HashMap<String, Node> = HashMap::new();
            let total_nodes = self.state.count_nodes(&self.space.space_id).unwrap_or(0);
            let candidate_nodes: Vec<Node> = if total_nodes <= 2_000 {
                self.state
                    .list_nodes(&self.space.space_id, false)
                    .unwrap_or_default()
            } else {
                let mut list = self
                    .state
                    .list_memory_nodes_sql(&self.space.space_id, Some(statuses))
                    .unwrap_or_default();
                let seen: std::collections::HashSet<String> =
                    list.iter().map(|n| n.node_id.clone()).collect();
                for node in eligible.values() {
                    if !seen.contains(&node.node_id) {
                        list.push(node.clone());
                    }
                }
                list
            };
            let mut newly_embedded = 0usize;
            const MAX_LAZY_EMBED_PER_QUERY: usize = 512;
            for node in candidate_nodes {
                if !statuses.contains(&node.status)
                    || !node_within_validity(&node, &now)
                    || !policy
                        .as_ref()
                        .is_some_and(|p| p.allows(&self.principal_id, "read", Some(&node.path)))
                    || !accept(&node)
                {
                    continue;
                }
                let scope_key = semantic_scope_key_for_path(&node.path);
                allowed_scopes_set.insert(scope_key.clone());
                let already = sem_index
                    .has_current_vector(
                        &vault_id,
                        &node.node_id,
                        &node.current_revision_id,
                        &node.content_hash,
                        &id_info.model_id,
                        &id_info.model_version,
                    )
                    .unwrap_or(false);
                if !already
                    && newly_embedded < MAX_LAZY_EMBED_PER_QUERY
                    && let Ok((bytes, disk_hash)) = self.vault.read_node_file(&node.path)
                    && disk_hash == node.content_hash
                    && let Ok(text) = String::from_utf8(bytes)
                    && let Ok(doc) = parse_document(&text)
                {
                    for (fact_id, passage) in
                        crate::local_embedding::chunk_passage_for_embedding(&node.title, &doc.body)
                    {
                        if let Ok(vec) = embedder.embed_passage_text(&passage) {
                            let identity = crate::semantic_index::VectorIdentity {
                                vault_identity: vault_id.clone(),
                                scope_identity: scope_key.clone(),
                                document_identity: node.node_id.clone(),
                                fact_identity: fact_id,
                                revision: node.current_revision_id.clone(),
                                content_hash: node.content_hash.clone(),
                                embedding_model_identity: id_info.model_id.clone(),
                                embedding_model_version: id_info.model_version.clone(),
                                embedding_dimension: id_info.dimension,
                                index_version: crate::semantic_index::SEMANTIC_INDEX_VERSION,
                            };
                            let _ = sem_index.upsert(&identity, &vec);
                            newly_embedded += 1;
                        }
                    }
                }
                authorized_nodes.insert(node.node_id.clone(), node);
            }
            if !allowed_scopes_set.is_empty()
                && let Ok(q_vec) = embedder.embed_query_text(query)
            {
                let allowed_scopes: Vec<String> = allowed_scopes_set.into_iter().collect();
                let sem_hits = sem_index
                    .search_scoped(
                        &vault_id,
                        &allowed_scopes,
                        &id_info.model_id,
                        &id_info.model_version,
                        &q_vec,
                        embedder.min_semantic_similarity(),
                        limit.saturating_mul(2).max(12),
                        |doc_id, rev, hash| {
                            authorized_nodes.get(doc_id).is_some_and(|n| {
                                n.current_revision_id == rev && n.content_hash == hash
                            })
                        },
                    )
                    .unwrap_or_default();
                let lexical_ids: Vec<String> = hits.iter().map(|h| h.node_id.clone()).collect();
                let lexical_scores: HashMap<String, f64> =
                    hits.iter().map(|h| (h.node_id.clone(), h.score)).collect();
                let fused_ids = crate::semantic_index::rrf_fuse(
                    &lexical_ids,
                    &sem_hits,
                    embedder.min_semantic_similarity(),
                    limit,
                );
                let sem_scores: HashMap<String, f64> = sem_hits
                    .iter()
                    .map(|h| (h.document_identity.clone(), h.similarity as f64))
                    .collect();
                let mut fused_items = Vec::with_capacity(fused_ids.len());
                for id in fused_ids {
                    if let Some(node) = eligible
                        .remove(&id)
                        .or_else(|| authorized_nodes.remove(&id))
                    {
                        let score = lexical_scores
                            .get(&id)
                            .copied()
                            .or_else(|| sem_scores.get(&id).copied())
                            .unwrap_or(0.0);
                        fused_items.push((node, score));
                    }
                }
                return Ok(RankedNotes {
                    items: fused_items,
                    drift,
                    truncated,
                });
            }
        }
        let items = hits
            .into_iter()
            .filter_map(|hit| eligible.remove(&hit.node_id).map(|node| (node, hit.score)))
            .collect();
        Ok(RankedNotes {
            items,
            drift,
            truncated,
        })
    }

    /// Backfill within this principal's readable, currently active scopes.
    pub fn recent_active_nodes(
        &self,
        limit: usize,
        accept: impl Fn(&str) -> bool,
    ) -> MindSpaceResult<Vec<Node>> {
        let Some(id) = self.space.default_policy_id.as_deref() else {
            return Ok(Vec::new());
        };
        let Some(policy) = self.state.get_access_policy(id)? else {
            return Ok(Vec::new());
        };
        self.state
            .recent_active(&self.space.space_id, limit, |path| {
                policy.allows(&self.principal_id, "read", Some(path)) && accept(path)
            })
    }

    /// Bounded, read-only knowledge recall for a session prompt.
    ///
    /// Searches the CJK-aware index, verifies each hit against current state
    /// and Vault bytes, excludes archived/deleted/superseded nodes unless they
    /// are active/draft, and bounds both per-item and total bytes. The app
    /// sanitizes the returned text before it reaches a model request.
    pub fn recall(
        &self,
        query: &str,
        limit: usize,
        max_item_bytes: usize,
        max_total_bytes: usize,
    ) -> MindSpaceResult<RecallResult> {
        self.recall_filtered(query, limit, max_item_bytes, max_total_bytes, &|_| true)
    }

    /// Bounded recall with an additional caller-supplied node filter (for
    /// example unified memory scope authorization). Authorization is checked
    /// before any excerpt or source leaves the service.
    pub fn recall_filtered(
        &self,
        query: &str,
        limit: usize,
        max_item_bytes: usize,
        max_total_bytes: usize,
        accept: &dyn Fn(&Node) -> bool,
    ) -> MindSpaceResult<RecallResult> {
        Ok(self
            .recall_filtered_with_drift(query, limit, max_item_bytes, max_total_bytes, accept)?
            .0)
    }

    /// Like [`Self::recall_filtered`], also reporting how many indexed hits
    /// were skipped because the state/index or Vault bytes drifted from each
    /// other (external edit, move, deletion or stale index). Callers use a
    /// non-zero count as the lightweight version check that triggers one
    /// reconcile + retry instead of scanning the Vault on every request.
    pub fn recall_filtered_with_drift(
        &self,
        query: &str,
        limit: usize,
        max_item_bytes: usize,
        max_total_bytes: usize,
        accept: &dyn Fn(&Node) -> bool,
    ) -> MindSpaceResult<(RecallResult, usize)> {
        self.recall_notes(
            query,
            limit,
            max_item_bytes,
            max_total_bytes,
            accept,
            TermMatch::All,
        )
    }

    /// Natural-language fallback for a turn with no strict matches. Rank
    /// whole notes jointly instead of truncating each term independently.
    pub fn recall_any_terms_with_drift(
        &self,
        query: &str,
        limit: usize,
        max_item_bytes: usize,
        max_total_bytes: usize,
        accept: &dyn Fn(&Node) -> bool,
    ) -> MindSpaceResult<(RecallResult, usize)> {
        self.recall_notes(
            query,
            limit,
            max_item_bytes,
            max_total_bytes,
            accept,
            TermMatch::AnyGated(0.35),
        )
    }

    /// Bounded search over an explicit lifecycle status set (for example
    /// active facts plus superseded/archived history). The caller's `accept`
    /// closure enforces scope authorization before any excerpt leaves here.
    pub fn recall_statuses_with_drift(
        &self,
        query: &str,
        limit: usize,
        max_item_bytes: usize,
        max_total_bytes: usize,
        statuses: &[NodeStatus],
        accept: &dyn Fn(&Node) -> bool,
        plan: RecallPlan,
    ) -> MindSpaceResult<(RecallResult, usize)> {
        let plan = match plan {
            RecallPlan::All => TermMatch::All,
            RecallPlan::Any => TermMatch::Any,
        };
        self.recall_notes_with_statuses(
            query,
            limit,
            max_item_bytes,
            max_total_bytes,
            accept,
            plan,
            statuses,
        )
    }

    fn recall_notes(
        &self,
        query: &str,
        limit: usize,
        max_item_bytes: usize,
        max_total_bytes: usize,
        accept: &dyn Fn(&Node) -> bool,
        plan: TermMatch,
    ) -> MindSpaceResult<(RecallResult, usize)> {
        self.recall_notes_with_statuses(
            query,
            limit,
            max_item_bytes,
            max_total_bytes,
            accept,
            plan,
            &[NodeStatus::Active, NodeStatus::Draft],
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn recall_notes_with_statuses(
        &self,
        query: &str,
        limit: usize,
        max_item_bytes: usize,
        max_total_bytes: usize,
        accept: &dyn Fn(&Node) -> bool,
        plan: TermMatch,
        statuses: &[NodeStatus],
    ) -> MindSpaceResult<(RecallResult, usize)> {
        let mut result = RecallResult {
            query: query.to_owned(),
            items: Vec::new(),
            total_bytes: 0,
            truncated: false,
        };
        if limit == 0 || max_item_bytes == 0 || max_total_bytes == 0 {
            return Ok((result, 0));
        }
        let capacity = match plan {
            TermMatch::Any | TermMatch::AnyGated(_) => limit.saturating_mul(6).min(96),
            TermMatch::All => limit.saturating_mul(2).min(64),
        };
        let RankedNotes {
            items,
            mut drift,
            truncated,
        } = self.rank_notes_with_statuses(query, capacity, plan, statuses, accept)?;
        result.truncated = truncated;
        for (node, score) in items {
            if result.items.len() >= limit {
                result.truncated = true;
                break;
            }
            let Ok((bytes, hash)) = self.vault.read_node_file(&node.path) else {
                drift += 1;
                continue;
            };
            if hash != node.content_hash {
                drift += 1;
                continue;
            }
            let Ok(text) = String::from_utf8(bytes) else {
                drift += 1;
                continue;
            };
            let Ok(document) = parse_document(&text) else {
                drift += 1;
                continue;
            };
            let body = document.body.trim();
            let excerpt = matching_excerpt(body, query, max_item_bytes);
            if result.total_bytes + excerpt.len() > max_total_bytes {
                result.truncated = true;
                break;
            }
            result.total_bytes += excerpt.len();
            let mut sources = Vec::new();
            for source_id in node.source_ids.iter().take(8) {
                if let Some(source) = self.state.get_source(&self.space.space_id, source_id)? {
                    sources.push(RecallSource {
                        source_id: source.source_id,
                        kind: source.kind.as_str().to_owned(),
                        evidence_level: source.evidence_level.as_str().to_owned(),
                        content_hash: source.content_hash,
                        verification_note: source.verification_note,
                    });
                }
            }
            result.items.push(RecallItem {
                node_id: node.node_id.clone(),
                title: node.title.clone(),
                path: node.path.clone(),
                status: node.status.as_str().to_owned(),
                trust: node.trust.as_str().to_owned(),
                content_hash: node.content_hash,
                revision_id: node.current_revision_id,
                excerpt,
                score,
                source_ids: node.source_ids,
                sources,
            });
        }
        Ok((result, drift))
    }

    pub fn graph(&self, root_node_id: &str, depth: u32) -> MindSpaceResult<GraphResponse> {
        let index = SearchIndex::open_existing(&self.config.index_db_path())?;
        let depth = depth.min(self.config.max_graph_depth);
        let root = self
            .state
            .get_node(&self.space.space_id, root_node_id)?
            .ok_or_else(|| {
                MindSpaceError::NotFound(format!("node {root_node_id} is not present in state"))
            })?;
        if !self.access_allowed("read", Some(&root.path)) {
            return Err(MindSpaceError::Forbidden(format!(
                "principal {} may not read node {root_node_id} in space {}",
                self.principal_id, self.space.space_id
            )));
        }
        let mut response = index.graph(
            &self.space.space_id,
            root_node_id,
            depth,
            self.config.max_graph_depth,
            self.config.max_graph_nodes,
        )?;
        // Traversal edges must not leak a node the principal cannot read: drop
        // denied nodes and any edge that touches them.
        let mut allowed: HashMap<String, bool> = HashMap::new();
        for node in &response.nodes {
            let readable = self
                .state
                .get_node(&self.space.space_id, &node.node_id)?
                .is_some_and(|stored| self.access_allowed("read", Some(&stored.path)));
            allowed.insert(node.node_id.clone(), readable);
        }
        response
            .nodes
            .retain(|node| allowed.get(&node.node_id).copied().unwrap_or(false));
        response.edges.retain(|edge| {
            allowed.get(&edge.from_node_id).copied().unwrap_or(false)
                && allowed.get(&edge.to_node_id).copied().unwrap_or(false)
        });
        Ok(response)
    }

    pub fn health(&self) -> MindSpaceResult<HealthReport> {
        let index = SearchIndex::open_existing(&self.config.index_db_path()).ok();
        let now = now_utc_rfc3339();
        health(
            &self.state,
            &self.vault,
            &self.blobs,
            index.as_ref(),
            &self.space.space_id,
            Some(&now),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn forget(
        &self,
        target: ForgetTarget,
        expected_hash: &str,
        reason: ForgetReason,
        purge_revisions: bool,
    ) -> MindSpaceResult<ForgetOutcome> {
        let now_unix = chrono::Utc::now().timestamp();
        let now = now_utc_rfc3339();
        let owner = owner_token();
        let index = SearchIndex::open_existing(&self.config.index_db_path()).ok();
        let outcome = forget(
            &self.state,
            &self.vault,
            &self.blobs,
            index.as_ref(),
            &self.space.space_id,
            target,
            expected_hash,
            reason,
            purge_revisions,
            &owner,
            self.lease_duration(),
            now_unix,
            &now,
        )?;
        // Immediately physically remove derived semantic vectors for forgotten nodes (V16).
        if outcome.target_kind == "node" {
            let _ = self.purge_semantic_vectors_for_node(&outcome.target_id);
        }
        Ok(outcome)
    }

    /// Whether the explicit user-authorized low-risk auto-commit policy is on.
    pub fn auto_commit_low_auto_enabled(&self) -> MindSpaceResult<bool> {
        crate::proposal::auto_commit_low_auto_enabled(self.state(), &self.space.space_id)
    }

    /// Enable/disable the policy. The state is the single truth source; every
    /// change is audited.
    pub fn set_auto_commit_low_auto(
        &self,
        enabled: bool,
        actor: &str,
        now: &str,
    ) -> MindSpaceResult<bool> {
        crate::proposal::set_auto_commit_low_auto_enabled(
            self.state(),
            &self.space.space_id,
            enabled,
            actor,
            now,
        )
    }

    /// Commit only the R2+ policy-approved `low_auto` Inbox creates. Default
    /// policy off means nothing is attempted. Bounded by `limit`; every
    /// outcome is audited and uses the same proposal commit state machine.
    pub fn auto_commit_low_auto(
        &self,
        limit: usize,
        now: &str,
    ) -> MindSpaceResult<AutoCommitReport> {
        let policy_enabled = self.auto_commit_low_auto_enabled()?;
        let mut report = AutoCommitReport {
            policy_enabled,
            ..AutoCommitReport::default()
        };
        if !policy_enabled {
            return Ok(report);
        }
        let candidates = crate::proposal::eligible_low_auto_proposals(
            self.state(),
            &self.space.space_id,
            self.layout(),
            limit,
        )?;
        for proposal in candidates {
            report.attempted += 1;
            let proposal_id = proposal.proposal_id.clone();
            let target_path = match proposal.changes.first() {
                Some(crate::model::Change::WriteNode { path, .. }) => path.clone(),
                _ => String::new(),
            };
            match self.commit_proposal(&proposal_id) {
                Ok(CommitOutcome::Applied {
                    proposal,
                    revision_id,
                }) => {
                    let node_id = match proposal.changes.first() {
                        Some(crate::model::Change::WriteNode { node_id, .. }) => {
                            node_id.clone().unwrap_or_default()
                        }
                        _ => String::new(),
                    };
                    self.state.record_audit(
                        Some(&self.space.space_id),
                        Some("policy-auto"),
                        "auto_commit_applied",
                        Some("proposal"),
                        Some(&proposal_id),
                        Some(&serde_json::json!({
                            "proposal_id": proposal_id,
                            "node_id": node_id,
                            "path": target_path,
                            "revision_id": revision_id,
                            "content_hash": proposal.content_hash,
                        })),
                        now,
                    )?;
                    self.state.append_proposal_event(
                        &proposal_id,
                        "auto_committed",
                        Some("policy-auto"),
                        now,
                        Some(&serde_json::json!({
                            "revision_id": revision_id,
                            "path": target_path,
                        })),
                    )?;
                    report.applied.push(AutoCommitApplied {
                        proposal_id,
                        revision_id,
                        node_id,
                        path: target_path,
                    });
                }
                Ok(CommitOutcome::AlreadyApplied { .. }) => {
                    report.already_applied += 1;
                }
                Ok(CommitOutcome::Conflicted {
                    proposal,
                    actual_hash,
                }) => {
                    self.state.record_audit(
                        Some(&self.space.space_id),
                        Some("policy-auto"),
                        "auto_commit_conflicted",
                        Some("proposal"),
                        Some(&proposal_id),
                        Some(&serde_json::json!({
                            "proposal_id": proposal_id,
                            "path": target_path,
                            "actual_hash": actual_hash,
                            "error": proposal.last_error,
                        })),
                        now,
                    )?;
                    report.conflicted.push(proposal_id);
                }
                Err(error) => {
                    let detail = error.to_string();
                    self.state.record_audit(
                        Some(&self.space.space_id),
                        Some("policy-auto"),
                        "auto_commit_failed",
                        Some("proposal"),
                        Some(&proposal_id),
                        Some(&serde_json::json!({
                            "proposal_id": proposal_id,
                            "path": target_path,
                            "error": detail,
                        })),
                        now,
                    )?;
                    if let Ok(Some(mut current)) =
                        self.state.get_proposal(&self.space.space_id, &proposal_id)
                        && current.state == crate::model::ProposalState::Approved
                    {
                        current.last_error = Some(detail.clone());
                        current.updated_at = now.to_owned();
                        let _ = self.state.update_proposal(&current);
                    }
                    report.failed.push(AutoCommitFailure {
                        proposal_id,
                        error: detail,
                    });
                }
            }
        }
        Ok(report)
    }

    pub fn commit_proposal(&self, proposal_id: &str) -> MindSpaceResult<CommitOutcome> {
        let now_unix = chrono::Utc::now().timestamp();
        let now = now_utc_rfc3339();
        let owner = owner_token();
        let index = SearchIndex::open_existing(&self.config.index_db_path()).ok();
        let outcome = commit_proposal(
            &self.state,
            &self.vault,
            &self.blobs,
            index.as_ref(),
            &self.config.conflicts_dir(),
            &self.space.space_id,
            proposal_id,
            &owner,
            self.config.max_markdown_bytes,
            self.lease_duration(),
            now_unix,
            &now,
        )?;
        if let CommitOutcome::Applied { proposal, .. } = &outcome {
            // Accepting a knowledge-promotion proposal archives its source
            // memory notes so one fact is not active in two authorities.
            if let Err(error) =
                crate::promotion::archive_sources_for_applied_knowledge(self, proposal)
            {
                let _ = self.state.record_audit(
                    Some(&self.space.space_id),
                    Some("promotion"),
                    "archive_sources_failed",
                    Some("proposal"),
                    Some(&proposal.proposal_id),
                    Some(&serde_json::json!({"error": error.to_string()})),
                    &now,
                );
            }
        }
        if matches!(outcome, CommitOutcome::Applied { .. }) && index.is_none() {
            // The derived index is the production recall path. If it did not
            // exist yet, rebuild it from authoritative state + Vault now so a
            // committed node is immediately recallable without a manual step.
            match self.rebuild_index() {
                Ok(_) => {}
                Err(error) => {
                    let _ = self.state.set_index_health(
                        &self.space.space_id,
                        true,
                        Some(&format!("index unavailable after commit: {error}")),
                        &now,
                    );
                }
            }
        }
        Ok(outcome)
    }

    /// Run one transaction-free lease probe used by tests/CLI diagnostics.
    pub fn scope_key(&self) -> String {
        scope_key(&self.space.space_id)
    }
}

/// Temporal validity: RFC 3339 UTC timestamps compare lexicographically. An
/// empty/invalid boundary is treated as unbounded for that side only.
pub fn node_within_validity(node: &Node, now: &str) -> bool {
    if let Some(from) = node.valid_from.as_deref()
        && !from.trim().is_empty()
        && now < from
    {
        return false;
    }
    if let Some(until) = node.valid_until.as_deref()
        && !until.trim().is_empty()
        && now >= until
    {
        return false;
    }
    true
}

/// Find a local match without assigning semantic meaning to the terms. A
/// Markdown note can span many chunks and only the rendered lines are useful
/// to the caller. Preserve source order when two lines have equal coverage.
pub fn best_matching_line<'a>(
    query: &str,
    lines: impl Iterator<Item = &'a str>,
    visible_chars: usize,
) -> Option<usize> {
    let terms: std::collections::HashSet<_> = crate::memory_engine::tokenize_query(query)
        .into_iter()
        .take(48)
        .collect();
    if terms.is_empty() {
        return None;
    }
    let mut best = None;
    let mut most = 0;
    for (i, line) in lines.enumerate() {
        // A token beyond the rendered part of a row cannot support a hit.
        let line = line
            .char_indices()
            .nth(visible_chars)
            .map_or(line, |(end, _)| &line[..end]);
        let matched = crate::memory_engine::tokenize_search_text(line)
            .iter()
            .filter(|term| terms.contains(*term))
            .count();
        if matched > most {
            most = matched;
            best = Some(i);
            if most == terms.len() {
                break;
            }
        }
    }
    best
}

fn matching_excerpt(body: &str, query: &str, max_bytes: usize) -> String {
    let mut start = body;
    if (body.len() > max_bytes || body.lines().nth(12).is_some())
        && let Some(index) = best_matching_line(query, body.lines(), max_bytes)
        && let Some(line) = body.lines().nth(index)
    {
        let offset: usize = body.split_inclusive('\n').take(index).map(str::len).sum();
        if offset + line.len() > max_bytes || index >= 12 {
            start = &body[offset..];
        }
    }
    bounded_excerpt(start, max_bytes)
}

fn bounded_excerpt(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let marker = if max_bytes >= '…'.len_utf8() {
        "…"
    } else {
        ""
    };
    let mut end = max_bytes - marker.len();
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{marker}", &text[..end])
}

fn semantic_scope_key_for_path(path: &str) -> String {
    if let Some(info) = crate::memory::classify_memory_path(path) {
        match info.scope {
            crate::memory::MemoryScope::Global => "global".to_owned(),
            crate::memory::MemoryScope::Project { project_key } => format!("project:{project_key}"),
            crate::memory::MemoryScope::Bot { bot_id } => format!("bot:{bot_id}"),
            crate::memory::MemoryScope::BotProject {
                bot_id,
                project_key,
            } => {
                format!("bot:{bot_id}:project:{project_key}")
            }
        }
    } else {
        "knowledge".to_owned()
    }
}
