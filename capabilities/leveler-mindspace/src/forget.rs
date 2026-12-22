//! Explicit forget: tombstone-first erasure for Nodes, Sources and Revisions.
//!
//! A tombstone is persisted before any Vault file unlink or blob purge. A
//! crash between those steps is completed by `recover_pending_tombstones`.
//! Tombstoned paths, identities and content hashes are suppressed so reconcile,
//! proposals and later captures cannot resurrect the forgotten content.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::blob_store::BlobStore;
use crate::error::{MindSpaceError, MindSpaceResult};
use crate::ids::new_id;
use crate::index::SearchIndex;
use crate::model::{now_utc_rfc3339, validate_markdown_path};
use crate::state::{StateStore, Tombstone};
use crate::vault::{RemoveOutcome, Vault};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForgetReason {
    UserRequest,
    Privacy,
    Incorrect,
    Obsolete,
}

impl ForgetReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UserRequest => "user_request",
            Self::Privacy => "privacy",
            Self::Incorrect => "incorrect",
            Self::Obsolete => "obsolete",
        }
    }

    pub fn parse(value: &str) -> MindSpaceResult<Self> {
        match value {
            "user_request" => Ok(Self::UserRequest),
            "privacy" => Ok(Self::Privacy),
            "incorrect" => Ok(Self::Incorrect),
            "obsolete" => Ok(Self::Obsolete),
            other => Err(MindSpaceError::InvalidModel(format!(
                "unknown forget reason: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ForgetTarget {
    Node { node_id: String },
    Path { path: String },
    Source { source_id: String },
    Revision { revision_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgetOutcome {
    pub tombstone_id: String,
    pub target_kind: String,
    pub target_id: String,
    pub content_hash: String,
    pub already_forgotten: bool,
    pub status: String,
    pub files_removed: Vec<String>,
    pub blobs_removed: Vec<String>,
    pub quarantined: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ForgetRecovery {
    pub completed: Vec<String>,
    pub failed: Vec<(String, String)>,
}

/// Normalize text for forget-suppression matching across automatic Capture
/// and Dream rewrites. Case, whitespace and markdown/list punctuation do not
/// create a new memory identity.
pub fn normalized_text_fingerprint(text: &str) -> Option<String> {
    let normalized: String = text
        .chars()
        .filter(|character| character.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    if normalized.len() < 6 {
        return None;
    }
    Some(blake3::hash(normalized.as_bytes()).to_hex().to_string())
}

/// Whether any line of `text` (or the whole text) was forgotten in this Space.
pub fn is_text_suppressed(state: &StateStore, space_id: &str, text: &str) -> MindSpaceResult<bool> {
    let mut candidates: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    candidates.push(text);
    for candidate in candidates {
        let Some(fingerprint) = normalized_text_fingerprint(candidate) else {
            continue;
        };
        if state.is_fingerprint_suppressed(space_id, "normalized_text", &fingerprint)? {
            return Ok(true);
        }
    }
    Ok(false)
}

struct ResolvedTarget {
    kind: String,
    id: String,
    path: Option<String>,
    content_hash: String,
}

fn resolve_target(
    state: &StateStore,
    space_id: &str,
    target: &ForgetTarget,
    expected_hash: &str,
) -> MindSpaceResult<(ResolvedTarget, Option<String>)> {
    match target {
        ForgetTarget::Node { node_id } => {
            if let Some(node) = state.get_node(space_id, node_id)? {
                if node.content_hash != expected_hash {
                    return Err(MindSpaceError::HashMismatch(format!(
                        "node {node_id} hash is {}, expected {expected_hash}",
                        node.content_hash
                    )));
                }
                return Ok((
                    ResolvedTarget {
                        kind: "node".to_owned(),
                        id: node.node_id,
                        path: Some(node.path),
                        content_hash: expected_hash.to_owned(),
                    },
                    None,
                ));
            }
            if let Some(tombstone) = state.find_tombstone_by_target(space_id, "node", node_id)? {
                if tombstone.content_hash != expected_hash {
                    return Err(MindSpaceError::HashMismatch(format!(
                        "forgotten node {node_id} was bound to hash {}, expected {expected_hash}",
                        tombstone.content_hash
                    )));
                }
                return Ok((
                    ResolvedTarget {
                        kind: "node".to_owned(),
                        id: node_id.clone(),
                        path: tombstone.target_path,
                        content_hash: expected_hash.to_owned(),
                    },
                    Some(tombstone.tombstone_id),
                ));
            }
            Err(MindSpaceError::NotFound(format!("node {node_id}")))
        }
        ForgetTarget::Path { path } => {
            let path = validate_markdown_path(path)?;
            if let Some(tombstone) = state.find_tombstone_by_path(space_id, &path)? {
                if tombstone.content_hash != expected_hash {
                    return Err(MindSpaceError::HashMismatch(format!(
                        "forgotten path {path} was bound to hash {}, expected {expected_hash}",
                        tombstone.content_hash
                    )));
                }
                return Ok((
                    ResolvedTarget {
                        kind: tombstone.target_kind,
                        id: tombstone.target_id,
                        path: tombstone.target_path,
                        content_hash: expected_hash.to_owned(),
                    },
                    Some(tombstone.tombstone_id),
                ));
            }
            if let Some(node) = state.get_node_by_path(space_id, &path)? {
                if node.content_hash != expected_hash {
                    return Err(MindSpaceError::HashMismatch(format!(
                        "node at {path} hash is {}, expected {expected_hash}",
                        node.content_hash
                    )));
                }
                return Ok((
                    ResolvedTarget {
                        kind: "node".to_owned(),
                        id: node.node_id,
                        path: Some(node.path),
                        content_hash: expected_hash.to_owned(),
                    },
                    None,
                ));
            }
            Err(MindSpaceError::NotFound(format!("node at path {path}")))
        }
        ForgetTarget::Source { source_id } => {
            if let Some(source) = state.get_source(space_id, source_id)? {
                match source.content_hash.as_deref() {
                    Some(hash) if hash == expected_hash => {}
                    Some(hash) => {
                        return Err(MindSpaceError::HashMismatch(format!(
                            "source {source_id} hash is {hash}, expected {expected_hash}"
                        )));
                    }
                    None => {
                        return Err(MindSpaceError::HashMismatch(format!(
                            "source {source_id} has no content hash; cannot bind forget"
                        )));
                    }
                }
                return Ok((
                    ResolvedTarget {
                        kind: "source".to_owned(),
                        id: source.source_id,
                        path: None,
                        content_hash: expected_hash.to_owned(),
                    },
                    None,
                ));
            }
            if let Some(tombstone) =
                state.find_tombstone_by_target(space_id, "source", source_id)?
            {
                if tombstone.content_hash != expected_hash {
                    return Err(MindSpaceError::HashMismatch(
                        "forgotten source hash does not match request".to_owned(),
                    ));
                }
                return Ok((
                    ResolvedTarget {
                        kind: "source".to_owned(),
                        id: source_id.clone(),
                        path: None,
                        content_hash: expected_hash.to_owned(),
                    },
                    Some(tombstone.tombstone_id),
                ));
            }
            Err(MindSpaceError::NotFound(format!("source {source_id}")))
        }
        ForgetTarget::Revision { revision_id } => {
            if let Some(revision) = state.get_revision(space_id, revision_id)? {
                if revision.content_hash != expected_hash {
                    return Err(MindSpaceError::HashMismatch(format!(
                        "revision {revision_id} hash is {}, expected {expected_hash}",
                        revision.content_hash
                    )));
                }
                if let Some(node) = state.get_node(space_id, &revision.node_id)? {
                    if node.current_revision_id == revision_id.as_str() {
                        return Err(MindSpaceError::Forget(format!(
                            "revision {revision_id} is the current revision of node {}; forget the node instead",
                            node.node_id
                        )));
                    }
                    return Ok((
                        ResolvedTarget {
                            kind: "revision".to_owned(),
                            id: revision.revision_id,
                            path: None,
                            content_hash: expected_hash.to_owned(),
                        },
                        None,
                    ));
                }
                return Ok((
                    ResolvedTarget {
                        kind: "revision".to_owned(),
                        id: revision.revision_id,
                        path: None,
                        content_hash: expected_hash.to_owned(),
                    },
                    None,
                ));
            }
            if let Some(tombstone) =
                state.find_tombstone_by_target(space_id, "revision", revision_id)?
            {
                if tombstone.content_hash != expected_hash {
                    return Err(MindSpaceError::HashMismatch(
                        "forgotten revision hash does not match request".to_owned(),
                    ));
                }
                return Ok((
                    ResolvedTarget {
                        kind: "revision".to_owned(),
                        id: revision_id.clone(),
                        path: None,
                        content_hash: expected_hash.to_owned(),
                    },
                    Some(tombstone.tombstone_id),
                ));
            }
            Err(MindSpaceError::NotFound(format!("revision {revision_id}")))
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn forget(
    state: &StateStore,
    vault: &Vault,
    blobs: &BlobStore,
    index: Option<&SearchIndex>,
    space_id: &str,
    target: ForgetTarget,
    expected_hash: &str,
    reason: ForgetReason,
    purge_revisions: bool,
    owner: &str,
    lease_duration: Duration,
    now_unix: i64,
    now: &str,
) -> MindSpaceResult<ForgetOutcome> {
    if state.get_space(space_id)?.is_none() {
        return Err(MindSpaceError::NotFound(format!("space {space_id}")));
    }
    if expected_hash.len() != 64 || !expected_hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(MindSpaceError::InvalidModel(
            "forget requires a 64-character BLAKE3 content hash".to_owned(),
        ));
    }
    let scope = crate::proposal::scope_key(space_id);
    let lease = state.acquire_scope_lease(&scope, owner, now_unix, lease_duration)?;
    let result = forget_with_lease(
        state,
        vault,
        blobs,
        index,
        space_id,
        target,
        expected_hash,
        reason,
        purge_revisions,
        now,
    );
    let _ = state.release_scope_lease(&scope, owner, lease.generation);
    result
}

#[allow(clippy::too_many_arguments)]
fn forget_with_lease(
    state: &StateStore,
    vault: &Vault,
    blobs: &BlobStore,
    index: Option<&SearchIndex>,
    space_id: &str,
    target: ForgetTarget,
    expected_hash: &str,
    reason: ForgetReason,
    purge_revisions: bool,
    now: &str,
) -> MindSpaceResult<ForgetOutcome> {
    let (resolved, existing_tombstone) = resolve_target(state, space_id, &target, expected_hash)?;
    if let Some(tombstone_id) = existing_tombstone
        && let Some(tombstone) = state.get_tombstone(space_id, &tombstone_id)?
    {
        if tombstone.status == "completed" || tombstone.status == "quarantined" {
            let quarantined = tombstone.status == "quarantined";
            return Ok(ForgetOutcome {
                tombstone_id: tombstone.tombstone_id,
                target_kind: tombstone.target_kind,
                target_id: tombstone.target_id,
                content_hash: tombstone.content_hash,
                already_forgotten: true,
                status: tombstone.status,
                files_removed: Vec::new(),
                blobs_removed: Vec::new(),
                quarantined,
            });
        }
        // Pending tombstone: complete the interrupted deletion idempotently.
        let outcome = complete_tombstone(state, vault, blobs, index, space_id, &tombstone, now)?;
        return Ok(ForgetOutcome {
            already_forgotten: true,
            ..outcome
        });
    }

    let mut purge_blobs: Vec<String> = Vec::new();
    match resolved.kind.as_str() {
        "node" => {
            for revision in state.list_revisions_for_node(space_id, &resolved.id)? {
                if !purge_blobs.contains(&revision.content_hash) {
                    purge_blobs.push(revision.content_hash);
                }
            }
            if !purge_blobs.contains(&resolved.content_hash) {
                purge_blobs.push(resolved.content_hash.clone());
            }
        }
        "source" | "revision" => {
            purge_blobs.push(resolved.content_hash.clone());
        }
        _ => {}
    }
    let tombstone_id = new_id("op")?;
    let tombstone = Tombstone {
        tombstone_id: tombstone_id.clone(),
        space_id: space_id.to_owned(),
        target_kind: resolved.kind.clone(),
        target_id: resolved.id.clone(),
        target_path: resolved.path.clone(),
        content_hash: resolved.content_hash.clone(),
        reason: reason.as_str().to_owned(),
        purge_revisions,
        status: "pending".to_owned(),
        purge_blobs: purge_blobs.clone(),
        detail: None,
        created_at: now.to_owned(),
        updated_at: now.to_owned(),
    };

    let tx = state.begin_immediate()?;
    state.insert_tombstone(&tombstone)?;
    state.add_suppressed_fingerprint(
        space_id,
        "content_hash",
        &resolved.content_hash,
        &tombstone_id,
        now,
    )?;
    // A forgotten Node's visible text must not return through automatic
    // Capture or a later Dream paraphrase. Record normalized line and whole
    // body fingerprints in the same tombstone transaction as the hash.
    if resolved.kind == "node"
        && let Some(path) = resolved.path.as_deref()
        && let Ok((bytes, _)) = vault.read_node_file(path)
        && let Ok(text) = String::from_utf8(bytes)
        && let Ok(document) = crate::markdown::parse_document(&text)
    {
        let mut texts: Vec<&str> = document
            .body
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        texts.push(document.body.as_str());
        for candidate in texts {
            if let Some(fingerprint) = normalized_text_fingerprint(candidate) {
                state.add_suppressed_fingerprint(
                    space_id,
                    "normalized_text",
                    &fingerprint,
                    &tombstone_id,
                    now,
                )?;
            }
        }
    }
    let id_kind = match resolved.kind.as_str() {
        "node" => "node_id",
        "source" => "source_id",
        "revision" => "revision_id",
        _ => "target_id",
    };
    state.add_suppressed_fingerprint(space_id, id_kind, &resolved.id, &tombstone_id, now)?;
    if let Some(path) = &resolved.path {
        state.add_suppressed_fingerprint(space_id, "path", path, &tombstone_id, now)?;
    }
    match resolved.kind.as_str() {
        "node" => {
            state.delete_node(space_id, &resolved.id)?;
            state.delete_relations_owned_by(space_id, &resolved.id)?;
            state.delete_revisions_for_node(space_id, &resolved.id)?;
            state.delete_wikilinks_cache(space_id, &resolved.id)?;
        }
        "source" => {
            state.delete_source_owned(space_id, &resolved.id)?;
            state.remove_source_from_nodes(space_id, &resolved.id, now)?;
        }
        "revision" => {
            state.delete_revision_by_id(space_id, &resolved.id)?;
        }
        _ => {}
    }
    state.record_audit(
        Some(space_id),
        Some("user"),
        "forget_requested",
        Some(&resolved.kind),
        Some(&resolved.id),
        Some(&serde_json::json!({
            "tombstone_id": tombstone_id,
            "content_hash": resolved.content_hash,
            "reason": reason.as_str(),
        })),
        now,
    )?;
    tx.commit()?;

    complete_tombstone(state, vault, blobs, index, space_id, &tombstone, now)
}

fn complete_tombstone(
    state: &StateStore,
    vault: &Vault,
    blobs: &BlobStore,
    index: Option<&SearchIndex>,
    space_id: &str,
    tombstone: &Tombstone,
    now: &str,
) -> MindSpaceResult<ForgetOutcome> {
    let mut files_removed = Vec::new();
    let mut quarantined = false;
    if !tombstone.purge_blobs.is_empty() || tombstone.target_path.is_some() {
        // nothing; placeholder to keep clippy quiet about unused; actual logic below
    }
    if tombstone.target_kind == "node" {
        if let Some(path) = &tombstone.target_path {
            match vault.remove_node_file(path, &tombstone.content_hash)? {
                RemoveOutcome::Removed => files_removed.push(path.clone()),
                RemoveOutcome::AlreadyMissing => {}
                RemoveOutcome::Quarantined {
                    observed_hash,
                    detail,
                } => {
                    quarantined = true;
                    state.insert_quarantine(
                        space_id,
                        &tombstone.tombstone_id,
                        Some(path),
                        &tombstone.content_hash,
                        observed_hash.as_deref(),
                        &detail,
                        now,
                    )?;
                }
            }
        }
        if let Some(index) = index {
            index.remove_node(space_id, &tombstone.target_id)?;
        }
    } else if tombstone.target_kind == "source"
        && let Some(index) = index
    {
        index.remove_source_references(space_id, &tombstone.target_id)?;
    }

    let mut blobs_removed = Vec::new();
    for hash in &tombstone.purge_blobs {
        let revisions = state.blob_reference_count(hash)?;
        let intents = state.blob_intent_reference_count(hash)?;
        if revisions == 0 && intents == 0 && blobs.remove(hash)? {
            blobs_removed.push(hash.clone());
        }
    }

    let status = if quarantined {
        "quarantined"
    } else {
        "completed"
    };
    let detail = serde_json::json!({
        "files_removed": files_removed,
        "blobs_removed": blobs_removed,
        "quarantined": quarantined,
    });
    state.update_tombstone_status(
        space_id,
        &tombstone.tombstone_id,
        status,
        Some(&detail),
        now,
    )?;
    state.record_audit(
        Some(space_id),
        Some("system"),
        if quarantined {
            "forget_quarantined"
        } else {
            "forget_completed"
        },
        Some(&tombstone.target_kind),
        Some(&tombstone.target_id),
        Some(&serde_json::json!({
            "tombstone_id": tombstone.tombstone_id,
            "files_removed": files_removed.len(),
            "blobs_removed": blobs_removed.len(),
            "quarantined": quarantined,
        })),
        now,
    )?;
    Ok(ForgetOutcome {
        tombstone_id: tombstone.tombstone_id.clone(),
        target_kind: tombstone.target_kind.clone(),
        target_id: tombstone.target_id.clone(),
        content_hash: tombstone.content_hash.clone(),
        already_forgotten: false,
        status: status.to_owned(),
        files_removed,
        blobs_removed,
        quarantined,
    })
}

/// Complete tombstones whose file deletion/blob purge was interrupted.
pub fn recover_pending_tombstones(
    state: &StateStore,
    vault: &Vault,
    blobs: &BlobStore,
    index: Option<&SearchIndex>,
    space_id: &str,
    now: &str,
) -> ForgetRecovery {
    let mut recovery = ForgetRecovery::default();
    let pending = match state.list_pending_tombstones(space_id) {
        Ok(pending) => pending,
        Err(error) => {
            recovery
                .failed
                .push(("pending-list".to_owned(), error.to_string()));
            return recovery;
        }
    };
    for tombstone in pending {
        match complete_tombstone(state, vault, blobs, index, space_id, &tombstone, now) {
            Ok(_) => recovery.completed.push(tombstone.tombstone_id),
            Err(error) => recovery
                .failed
                .push((tombstone.tombstone_id, error.to_string())),
        }
    }
    recovery
}

/// Helper used by tests and callers that need an RFC3339 timestamp.
pub fn timestamp_now() -> String {
    now_utc_rfc3339()
}
