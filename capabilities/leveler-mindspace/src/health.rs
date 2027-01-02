//! Health report for a Space: compares state, Vault files, blobs and index.

use serde::{Deserialize, Serialize};

use crate::blob_store::BlobStore;
use crate::error::{MindSpaceError, MindSpaceResult};
use crate::index::{SearchIndex, UnresolvedWikilink};
use crate::model::{RelationType, now_utc_rfc3339};
use crate::state::{
    IdentityConflict, PendingAdoption, QuarantineRecord, StateStore, Tombstone, VaultIssue,
};
use crate::vault::Vault;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingFile {
    pub node_id: String,
    pub path: String,
    pub expected_hash: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HashMismatch {
    pub node_id: String,
    pub path: String,
    pub expected_hash: String,
    pub actual_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DanglingRelation {
    pub relation_id: String,
    pub from_node_id: String,
    pub to_node_id: String,
    pub target_space_id: Option<String>,
    pub relation_type: RelationType,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingBlob {
    pub space_id: String,
    pub revision_id: String,
    pub node_id: String,
    pub content_hash: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntentSummary {
    pub intent_id: String,
    pub proposal_id: Option<String>,
    pub node_id: Option<String>,
    pub target_path: String,
    pub phase: String,
    pub base_hash: Option<String>,
    pub new_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TombstoneSummary {
    pub tombstone_id: String,
    pub target_kind: String,
    pub target_id: String,
    pub target_path: Option<String>,
    pub content_hash: String,
    pub reason: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexHealthReport {
    pub status: String,
    pub dirty: bool,
    pub detail: Option<String>,
    pub indexed_nodes: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthReport {
    pub space_id: String,
    pub generated_at: String,
    pub vault_path: String,
    pub state_path: String,
    pub status: String,
    pub identity_conflicts: Vec<IdentityConflict>,
    pub parse_errors: Vec<VaultIssue>,
    pub issues: Vec<VaultIssue>,
    pub broken_links: Vec<UnresolvedWikilink>,
    pub dangling_relations: Vec<DanglingRelation>,
    pub missing_files: Vec<MissingFile>,
    pub hash_mismatches: Vec<HashMismatch>,
    pub missing_blobs: Vec<MissingBlob>,
    pub pending_adoptions: Vec<PendingAdoption>,
    pub pending_intents: Vec<IntentSummary>,
    pub critical_intents: Vec<IntentSummary>,
    pub pending_tombstones: Vec<TombstoneSummary>,
    pub quarantine: Vec<QuarantineRecord>,
    pub index: IndexHealthReport,
}

impl HealthReport {
    pub fn has_issues(&self) -> bool {
        self.status != "ok"
    }
}

pub fn health(
    state: &StateStore,
    vault: &Vault,
    blobs: &BlobStore,
    index: Option<&SearchIndex>,
    space_id: &str,
    now: Option<&str>,
) -> MindSpaceResult<HealthReport> {
    let space = state
        .get_space(space_id)?
        .ok_or_else(|| MindSpaceError::NotFound(format!("space {space_id}")))?;
    let generated_at = now.map(str::to_owned).unwrap_or_else(now_utc_rfc3339);

    let issues = state.list_vault_issues(space_id)?;
    let parse_errors: Vec<VaultIssue> = issues
        .iter()
        .filter(|issue| issue.kind == "parse_error" || issue.kind == "unsupported_version")
        .cloned()
        .collect();
    let identity_conflicts = state.list_identity_conflicts(space_id)?;

    let mut missing_files = Vec::new();
    let mut hash_mismatches = Vec::new();
    for node in state.list_nodes(space_id, false)? {
        let absolute = match vault.absolute_for_node_path(&node.path) {
            Ok(path) => path,
            Err(error) => {
                missing_files.push(MissingFile {
                    node_id: node.node_id,
                    path: node.path,
                    expected_hash: node.content_hash,
                    detail: error.to_string(),
                });
                continue;
            }
        };
        match crate::memory_engine::path_safety::read_regular_nofollow(
            &absolute,
            // Read up to the vault maximum; an oversized file is reported as a
            // separate issue instead of silently accepted.
            vault_max_bytes(vault),
        ) {
            Ok(bytes) => {
                let actual = crate::exchange::hash_bytes(&bytes);
                if actual != node.content_hash {
                    hash_mismatches.push(HashMismatch {
                        node_id: node.node_id,
                        path: node.path,
                        expected_hash: node.content_hash,
                        actual_hash: actual,
                    });
                }
            }
            Err(error) => {
                missing_files.push(MissingFile {
                    node_id: node.node_id,
                    path: node.path,
                    expected_hash: node.content_hash,
                    detail: error.to_string(),
                });
            }
        }
    }

    let mut dangling_relations = Vec::new();
    for relation in state.list_relations(space_id)? {
        if relation.status.as_str() == "deleted" {
            continue;
        }
        let target_space = relation.target_space_id.as_deref().unwrap_or(space_id);
        let target_ok = state
            .get_node(target_space, &relation.to_node_id)?
            .is_some_and(|node| node.status != crate::model::NodeStatus::Deleted);
        if !target_ok {
            dangling_relations.push(DanglingRelation {
                relation_id: relation.relation_id,
                from_node_id: relation.from_node_id,
                to_node_id: relation.to_node_id,
                target_space_id: relation.target_space_id,
                relation_type: relation.relation_type,
                status: relation.status.as_str().to_owned(),
            });
        }
    }

    let mut missing_blobs = Vec::new();
    for revision in state.list_revisions(space_id)? {
        match blobs.verify(&revision.content_hash) {
            Ok(true) => {}
            Ok(false) => missing_blobs.push(MissingBlob {
                space_id: space_id.to_owned(),
                revision_id: revision.revision_id,
                node_id: revision.node_id,
                content_hash: revision.content_hash,
                reason: "missing".to_owned(),
            }),
            Err(error) => missing_blobs.push(MissingBlob {
                space_id: space_id.to_owned(),
                revision_id: revision.revision_id,
                node_id: revision.node_id,
                content_hash: revision.content_hash,
                reason: format!("corrupt: {error}"),
            }),
        }
    }

    let pending_adoptions = state.list_pending_adoptions(space_id)?;
    let pending_intents: Vec<IntentSummary> = state
        .list_commit_intents(space_id, &["prepared", "exchanged"])?
        .into_iter()
        .map(|intent| IntentSummary {
            intent_id: intent.intent_id,
            proposal_id: intent.proposal_id,
            node_id: intent.node_id,
            target_path: intent.target_path,
            phase: intent.phase,
            base_hash: intent.base_hash,
            new_hash: intent.new_hash,
        })
        .collect();
    let critical_intents: Vec<IntentSummary> = state
        .list_commit_intents(space_id, &["critical"])?
        .into_iter()
        .map(|intent| IntentSummary {
            intent_id: intent.intent_id,
            proposal_id: intent.proposal_id,
            node_id: intent.node_id,
            target_path: intent.target_path,
            phase: intent.phase,
            base_hash: intent.base_hash,
            new_hash: intent.new_hash,
        })
        .collect();
    let pending_tombstones: Vec<TombstoneSummary> = state
        .list_pending_tombstones(space_id)?
        .into_iter()
        .map(tombstone_summary)
        .collect();
    let quarantine = state.list_quarantine(space_id)?;
    let broken_links = match index {
        Some(index) => index.unresolved_wikilinks(space_id).unwrap_or_default(),
        None => Vec::new(),
    };

    let stored_index_health = state.get_index_health(space_id)?;
    let mut index_report = IndexHealthReport {
        status: "not_ready".to_owned(),
        dirty: stored_index_health
            .as_ref()
            .is_some_and(|health| health.dirty),
        detail: stored_index_health.and_then(|health| health.detail),
        indexed_nodes: None,
    };
    if let Some(index) = index {
        match index.space_status(space_id) {
            Ok(Some(status)) => index_report.status = status,
            Ok(None) => {
                index_report.status = "not_ready".to_owned();
                index_report.detail =
                    Some("index has not been built for this Space; run rebuild-index".to_owned());
            }
            Err(error) => {
                index_report.status = "corrupt".to_owned();
                index_report.detail = Some(error.to_string());
            }
        }
        if let Ok(nodes) = index.node_count(space_id) {
            index_report.indexed_nodes = Some(nodes);
        }
    } else {
        index_report.status = "not_ready".to_owned();
        index_report.detail =
            Some("index database is missing or unreadable; run rebuild-index".to_owned());
    }

    let has_findings = !identity_conflicts.is_empty()
        || !parse_errors.is_empty()
        || !issues.is_empty()
        || !broken_links.is_empty()
        || !dangling_relations.is_empty()
        || !missing_files.is_empty()
        || !hash_mismatches.is_empty()
        || !missing_blobs.is_empty()
        || !pending_adoptions.is_empty()
        || !pending_intents.is_empty()
        || !critical_intents.is_empty()
        || !pending_tombstones.is_empty()
        || !quarantine.is_empty()
        || index_report.dirty
        || index_report.status != "ready";

    Ok(HealthReport {
        space_id: space_id.to_owned(),
        generated_at,
        vault_path: space.vault_path,
        state_path: state.path_hint().unwrap_or_default(),
        status: if has_findings {
            "degraded".to_owned()
        } else {
            "ok".to_owned()
        },
        identity_conflicts,
        parse_errors,
        issues,
        broken_links,
        dangling_relations,
        missing_files,
        hash_mismatches,
        missing_blobs,
        pending_adoptions,
        pending_intents,
        critical_intents,
        pending_tombstones,
        quarantine,
        index: index_report,
    })
}

fn vault_max_bytes(vault: &Vault) -> u64 {
    vault.max_markdown_bytes()
}

fn tombstone_summary(tombstone: Tombstone) -> TombstoneSummary {
    TombstoneSummary {
        tombstone_id: tombstone.tombstone_id,
        target_kind: tombstone.target_kind,
        target_id: tombstone.target_id,
        target_path: tombstone.target_path,
        content_hash: tombstone.content_hash,
        reason: tombstone.reason,
        status: tombstone.status,
    }
}
