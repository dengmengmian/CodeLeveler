//! Proposal state machine and the single KnowledgeCommitAuthority path.
//!
//! Approval and application are separate facts: `approved` only records the
//! decision bound to `content_hash`, while `applied` is written after the
//! Vault exchange and state/Rrevision publication complete.

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::blob_store::BlobStore;
use crate::error::{MindSpaceError, MindSpaceResult};
use crate::exchange::{self, WriteOutcome, hash_bytes};
use crate::ids::new_id;
use crate::markdown::{
    Document, Wikilink, extract_title, json_patch_to_values, parse_document, parse_wikilinks,
    path_stem,
};
use crate::model::{
    AuthorActor, BaseTarget, Change, CommitInfo, Decision, DecisionAction, NodeStatus, Proposal,
    ProposalKind, ProposalOrigin, ProposalRisk, ProposalState, Relation, RelationStatus, Revision,
    RevisionAuthor, RevisionReason, Space, validate_markdown_path,
};
use crate::secret::ensure_no_secret;
use crate::state::{
    CommitIntent, ScopeLease, StateStore, node_upsert_conn, proposal_get_conn,
    proposal_update_conn, relation_owner, relation_replace_for_node_conn, revision_insert_conn,
};
use crate::vault::Vault;

#[derive(Debug, Clone)]
pub struct ProposalDraft {
    pub kind: ProposalKind,
    pub origin: ProposalOrigin,
    pub risk: ProposalRisk,
    pub base_targets: Vec<BaseTarget>,
    pub changes: Vec<Change>,
    pub evidence_observation_ids: Vec<String>,
    pub source_ids: Vec<String>,
    pub supersedes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitPayload {
    pub node_id: String,
    pub path: String,
    pub revision_id: String,
    pub parent_revision_id: Option<String>,
    pub author: RevisionAuthor,
    pub reason: RevisionReason,
    pub source_ids: Vec<String>,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub enum CommitOutcome {
    Applied {
        proposal: Proposal,
        revision_id: String,
    },
    Conflicted {
        proposal: Proposal,
        actual_hash: Option<String>,
    },
    AlreadyApplied {
        proposal: Proposal,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RecoveryReport {
    pub rolled_forward: Vec<String>,
    pub aborted: Vec<String>,
    pub conflicted: Vec<String>,
    pub critical: Vec<String>,
}

pub fn scope_key(space_id: &str) -> String {
    format!("space:{space_id}")
}

fn canonical_evidence_fingerprint(
    state: &StateStore,
    space_id: &str,
    observation_ids: &[String],
    source_ids: &[String],
) -> MindSpaceResult<String> {
    let mut evidence: Vec<(String, String, String)> = Vec::new();
    for id in observation_ids {
        let observation = state.get_observation(space_id, id)?.ok_or_else(|| {
            MindSpaceError::InvalidModel(format!("evidence observation missing: {id}"))
        })?;
        if observation.status == crate::model::ObservationStatus::Forgotten {
            return Err(MindSpaceError::Forbidden(format!(
                "evidence observation was forgotten: {id}"
            )));
        }
        evidence.push((
            "observation".to_owned(),
            id.clone(),
            observation.content_hash,
        ));
    }
    for id in source_ids {
        let source = state.get_source(space_id, id)?.ok_or_else(|| {
            MindSpaceError::InvalidModel(format!("evidence source missing: {id}"))
        })?;
        if source.status == crate::model::SourceStatus::Forgotten {
            return Err(MindSpaceError::Forbidden(format!(
                "evidence source was forgotten: {id}"
            )));
        }
        evidence.push((
            "source".to_owned(),
            id.clone(),
            source.content_hash.clone().unwrap_or_else(|| id.clone()),
        ));
    }
    evidence.sort();
    let encoded = serde_json::to_vec(&evidence)?;
    Ok(blake3::hash(&encoded).to_hex().to_string())
}

/// Hash the part of a rendered node that defines the user-visible change for
/// rejection suppression. The host writes `mkp_created`/`mkp_updated` from the
/// batch clock, so a later Dream batch re-rendering the same rejected change
/// would otherwise get a fresh fingerprint and slip past the rejection.
fn suppression_content_hash(content: &str) -> String {
    let mut stable = String::with_capacity(content.len());
    let mut in_frontmatter = false;
    for (index, line) in content.split_inclusive('\n').enumerate() {
        let bare = line.trim_end_matches(['\r', '\n']);
        if index == 0 {
            stable.push_str(line);
            in_frontmatter = bare == "---";
            continue;
        }
        if in_frontmatter {
            if bare == "---" {
                in_frontmatter = false;
            } else if bare.starts_with("mkp_created:") || bare.starts_with("mkp_updated:") {
                continue;
            }
        }
        stable.push_str(line);
    }
    hash_bytes(stable.as_bytes())
}

fn normalized_change_for_suppression(change: &Change) -> serde_json::Value {
    match change {
        Change::WriteNode {
            path,
            content,
            base_hash,
            ..
        } => serde_json::json!({
            "op": "write_node",
            "path": path,
            "content_hash": suppression_content_hash(content),
            "base_hash": base_hash,
        }),
        Change::PatchNode {
            node_id,
            old_text,
            new_text,
            ..
        } => serde_json::json!({
            "op": "patch_node",
            "node_id": node_id,
            "old_text": old_text,
            "new_text": new_text,
        }),
        Change::SetFrontmatter { node_id, patch, .. } => serde_json::json!({
            "op": "set_frontmatter",
            "node_id": node_id,
            "patch": patch,
        }),
        Change::SetStatus {
            node_id, status, ..
        } => serde_json::json!({
            "op": "set_status",
            "node_id": node_id,
            "status": status.as_str(),
        }),
        Change::AddRelation {
            from,
            to,
            relation_type,
            target_space_id,
            sources,
            ..
        } => serde_json::json!({
            "op": "add_relation",
            "from": from,
            "to": to,
            "type": relation_type.as_str(),
            "target_space_id": target_space_id,
            "sources": sources,
        }),
        Change::DeleteRelation {
            relation_id,
            node_id,
            ..
        } => serde_json::json!({
            "op": "delete_relation",
            "relation_id": relation_id,
            "node_id": node_id,
        }),
        Change::ReplaceNode {
            node_id,
            content,
            base_hash,
            base_revision,
        } => serde_json::json!({
            "op": "replace_node",
            "node_id": node_id,
            "content_hash": hash_bytes(content.as_bytes()),
            "base_hash": base_hash,
            "base_revision": base_revision,
        }),
    }
}

fn compute_suppression_key(space_id: &str, draft: &ProposalDraft) -> MindSpaceResult<String> {
    // A path is the stable target identity for suppression across retries:
    // regenerated Dream batches may derive a fresh create-node id while the
    // human-visible target (path + normalized changes) is the same rejected
    // change. Only node-only relation targets keep their node_id key.
    let targets: Vec<serde_json::Value> = draft
        .base_targets
        .iter()
        .map(|target| {
            serde_json::json!({
                "node_id": if target.path.is_none() { target.node_id.as_deref() } else { None },
                "path": target.path,
            })
        })
        .collect();
    let changes: Vec<serde_json::Value> = draft
        .changes
        .iter()
        .map(normalized_change_for_suppression)
        .collect();
    let canonical = serde_json::json!({
        "space_id": space_id,
        "kind": draft.kind.as_str(),
        "targets": targets,
        "changes": changes,
    });
    Ok(blake3::hash(&serde_json::to_vec(&canonical)?)
        .to_hex()
        .to_string())
}

#[derive(Serialize)]
struct ContentHashInput<'a> {
    kind: &'a str,
    base_targets: &'a [BaseTarget],
    changes: &'a [Change],
    evidence_observation_ids: &'a [String],
    source_ids: &'a [String],
    supersedes: &'a Option<String>,
}

fn compute_content_hash(draft: &ProposalDraft) -> MindSpaceResult<String> {
    let input = ContentHashInput {
        kind: draft.kind.as_str(),
        base_targets: &draft.base_targets,
        changes: &draft.changes,
        evidence_observation_ids: &draft.evidence_observation_ids,
        source_ids: &draft.source_ids,
        supersedes: &draft.supersedes,
    };
    Ok(blake3::hash(&serde_json::to_vec(&input)?)
        .to_hex()
        .to_string())
}

fn validate_kind_changes(kind: ProposalKind, changes: &[Change]) -> MindSpaceResult<()> {
    if changes.is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "proposal changes must not be empty".to_owned(),
        ));
    }
    let allowed = match kind {
        ProposalKind::CreateNode => changes
            .iter()
            .all(|change| matches!(change, Change::WriteNode { .. })),
        ProposalKind::UpdateNode => changes.iter().all(|change| {
            matches!(
                change,
                Change::PatchNode { .. }
                    | Change::SetFrontmatter { .. }
                    | Change::SetStatus { .. }
                    | Change::ReplaceNode { .. }
            )
        }),
        ProposalKind::RestoreRevision => changes
            .iter()
            .all(|change| matches!(change, Change::ReplaceNode { .. })),
        ProposalKind::CreateRelation => changes
            .iter()
            .all(|change| matches!(change, Change::AddRelation { .. })),
        ProposalKind::DeleteRelation => changes
            .iter()
            .all(|change| matches!(change, Change::DeleteRelation { .. })),
        ProposalKind::SetStatus => changes
            .iter()
            .all(|change| matches!(change, Change::SetStatus { .. })),
        ProposalKind::UpdateMetadata => changes
            .iter()
            .all(|change| matches!(change, Change::SetFrontmatter { .. })),
        ProposalKind::MergeNodes
        | ProposalKind::SplitNode
        | ProposalKind::AttachSource
        | ProposalKind::ForgetNode => false,
        ProposalKind::UpdateRelation => false,
    };
    if !allowed {
        return Err(MindSpaceError::Unsupported(format!(
            "proposal kind {} with these changes is not supported in R1 commit authority",
            kind.as_str()
        )));
    }
    Ok(())
}

/// Create a proposal, enforce evidence validity and rejection suppression, and
/// bind its canonical content hash. Low-risk proposals start `approved` under
/// a policy actor; everything else starts `pending`.
pub fn create_proposal(
    state: &StateStore,
    space_id: &str,
    draft: ProposalDraft,
    now: &str,
    user_override: bool,
) -> MindSpaceResult<Proposal> {
    create_proposal_inner(state, space_id, draft, now, user_override, false)
}

/// Create a proposal on the explicit user re-provide path: the user may ask
/// to remember text an earlier forget suppressed. Automatic capture/Dream
/// callers never pass this gate.
pub fn create_proposal_allowing_resupply(
    state: &StateStore,
    space_id: &str,
    draft: ProposalDraft,
    now: &str,
    user_override: bool,
) -> MindSpaceResult<Proposal> {
    create_proposal_inner(state, space_id, draft, now, user_override, true)
}

fn create_proposal_inner(
    state: &StateStore,
    space_id: &str,
    draft: ProposalDraft,
    now: &str,
    user_override: bool,
    allow_text_resupply: bool,
) -> MindSpaceResult<Proposal> {
    let space = state
        .get_space(space_id)?
        .ok_or_else(|| MindSpaceError::NotFound(format!("space {space_id}")))?;
    validate_kind_changes(draft.kind, &draft.changes)?;
    for change in &draft.changes {
        change.validate()?;
    }
    for target in &draft.base_targets {
        target.validate()?;
    }
    if draft.evidence_observation_ids.is_empty() && draft.source_ids.is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "proposal requires at least one evidence observation or source".to_owned(),
        ));
    }
    // A rejected/forgotten fact must not be re-proposed from new evidence.
    for change in &draft.changes {
        if let Change::WriteNode { path, .. } = change {
            validate_markdown_path(path)?;
            if state.is_fingerprint_suppressed(space_id, "path", path)? {
                return Err(MindSpaceError::Suppressed(format!(
                    "proposed path {path} is suppressed by a forget record"
                )));
            }
        }
    }
    if !allow_text_resupply {
        for change in &draft.changes {
            let texts: Vec<&str> = match change {
                Change::WriteNode { content, .. } => std::iter::once(content.as_str())
                    .chain(content.lines())
                    .collect(),
                Change::PatchNode { new_text, .. } => std::iter::once(new_text.as_str())
                    .chain(new_text.lines())
                    .collect(),
                _ => Vec::new(),
            };
            for text in texts {
                if crate::forget::is_text_suppressed(state, space_id, text)? {
                    return Err(MindSpaceError::Suppressed(
                        "proposed content matches a forgotten knowledge fingerprint".to_owned(),
                    ));
                }
            }
        }
    }
    // Secret checks for content are enforced at commit; proposal creation also
    // rejects obvious secret shapes early.
    for change in &draft.changes {
        match change {
            Change::WriteNode { content, .. } => {
                ensure_no_secret(content)
                    .map_err(|detection| MindSpaceError::SecretDetected(detection.to_string()))?;
            }
            Change::PatchNode { new_text, .. } => {
                ensure_no_secret(new_text)
                    .map_err(|detection| MindSpaceError::SecretDetected(detection.to_string()))?;
            }
            Change::SetFrontmatter { patch, .. } => {
                let text = serde_json::to_string(patch)?;
                ensure_no_secret(&text)
                    .map_err(|detection| MindSpaceError::SecretDetected(detection.to_string()))?;
            }
            _ => {}
        }
    }
    let evidence_fingerprint = canonical_evidence_fingerprint(
        state,
        space_id,
        &draft.evidence_observation_ids,
        &draft.source_ids,
    )?;
    let suppression_key = compute_suppression_key(space_id, &draft)?;
    if let Some(operation_id) = draft.origin.operation_id.as_deref()
        && let Some(existing) = state.find_proposal_by_operation(space_id, operation_id)?
    {
        if existing.suppression_key != suppression_key || existing.kind != draft.kind {
            return Err(MindSpaceError::Conflict(format!(
                "operation {operation_id} was already used for a different proposal"
            )));
        }
        return Ok(existing);
    }
    let overridden = user_override || state.has_suppression_override(space_id, &suppression_key)?;
    if state.is_suppressed(space_id, &suppression_key, &evidence_fingerprint)? && !overridden {
        return Err(MindSpaceError::Suppressed(format!(
            "proposal suppressed by rejected change {suppression_key} for this evidence"
        )));
    }

    let mut draft = draft;
    for change in &mut draft.changes {
        match change {
            Change::WriteNode { node_id, .. } if node_id.is_none() => {
                *node_id = Some(new_id("nd")?);
            }
            Change::AddRelation { relation_id, .. } if relation_id.is_none() => {
                *relation_id = Some(new_id("rel")?);
            }
            _ => {}
        }
    }
    for change in &draft.changes {
        change.validate()?;
    }
    let content_hash = compute_content_hash(&draft)?;
    let proposal_id = new_id("prop")?;
    // A Bot-originated low-risk write keeps the Bot principal as the
    // revision's provenance instead of collapsing it into the policy actor.
    let principal_for_decision = if draft.origin.actor.starts_with("bot:") {
        draft.origin.actor.clone()
    } else {
        "policy".to_owned()
    };
    let decision = if draft.risk == ProposalRisk::LowAuto {
        Some(Decision {
            decision_id: new_id("op")?,
            actor_principal: principal_for_decision,
            decided_at: now.to_owned(),
            action: DecisionAction::AutoApprove,
            reason: Some("low_auto policy".to_owned()),
            content_hash: content_hash.clone(),
        })
    } else {
        None
    };
    let initial_state = if draft.risk == ProposalRisk::LowAuto {
        ProposalState::Approved
    } else {
        ProposalState::Pending
    };
    let proposal = Proposal {
        schema_version: 1,
        proposal_id: proposal_id.clone(),
        space_id: space.space_id.clone(),
        tenant_id: space.tenant_id.clone(),
        kind: draft.kind,
        origin: draft.origin,
        risk: draft.risk,
        state: initial_state,
        content_hash,
        base_targets: draft.base_targets,
        changes: draft.changes,
        evidence_observation_ids: draft.evidence_observation_ids,
        source_ids: draft.source_ids,
        suppression_key: suppression_key.clone(),
        supersedes: draft.supersedes,
        superseded_by: None,
        decision,
        commit: None,
        created_at: now.to_owned(),
        updated_at: now.to_owned(),
        last_error: None,
    };
    proposal.validate()?;
    let tx = state.begin_immediate()?;
    if user_override {
        tx.execute(
            "INSERT OR REPLACE INTO suppression_overrides(space_id, suppression_key, actor, overridden_at) \
             VALUES (?1, ?2, 'user', ?3)",
            params![space_id, suppression_key, now],
        )?;
    }
    crate::state::proposal_insert_conn(&tx, &proposal)?;
    #[cfg(feature = "test-crash-barrier")]
    crate::memory_engine::test_barrier::hit("K21");
    if let Some(operation_id) = proposal.origin.operation_id.as_deref() {
        tx.execute(
            "INSERT INTO proposal_operations(space_id, operation_id, proposal_id, content_hash) \
             VALUES (?1, ?2, ?3, ?4)",
            params![
                space_id,
                operation_id,
                proposal.proposal_id,
                proposal.content_hash
            ],
        )?;
    }
    tx.execute(
        "INSERT INTO proposal_events(proposal_id, action, actor, at, detail_json) \
         VALUES (?1, 'created', ?2, ?3, NULL)",
        params![proposal_id, proposal.origin.actor, now],
    )?;
    if proposal.decision.is_some() {
        tx.execute(
            "INSERT INTO proposal_events(proposal_id, action, actor, at, detail_json) \
             VALUES (?1, 'approved', 'policy', ?2, ?3)",
            params![
                proposal_id,
                now,
                serde_json::json!({"risk": "low_auto"}).to_string()
            ],
        )?;
    }
    tx.commit()?;
    Ok(proposal)
}

fn load_proposal_conn(
    conn: &Connection,
    space_id: &str,
    proposal_id: &str,
) -> MindSpaceResult<Option<Proposal>> {
    proposal_get_conn(conn, space_id, proposal_id)
}

/// Implicit low-risk automatic commit policy stored in the authoritative
/// MindSpace state (default off). It only ever covers R2+ `low_auto` Inbox
/// creates; enabling it is an explicit user action and is audited.
fn auto_commit_meta_key(space_id: &str) -> String {
    format!("setting.auto_commit_low_auto.{space_id}")
}

pub fn auto_commit_low_auto_enabled(state: &StateStore, space_id: &str) -> MindSpaceResult<bool> {
    Ok(state
        .get_meta(&auto_commit_meta_key(space_id))?
        .is_some_and(|value| value == "enabled"))
}

pub fn set_auto_commit_low_auto_enabled(
    state: &StateStore,
    space_id: &str,
    enabled: bool,
    actor: &str,
    now: &str,
) -> MindSpaceResult<bool> {
    let previous = auto_commit_low_auto_enabled(state, space_id)?;
    state.set_meta(
        &auto_commit_meta_key(space_id),
        if enabled { "enabled" } else { "disabled" },
    )?;
    if previous != enabled {
        state.record_audit(
            Some(space_id),
            Some(actor),
            if enabled {
                "low_auto_commit_enabled"
            } else {
                "low_auto_commit_disabled"
            },
            Some("space"),
            Some(space_id),
            Some(&serde_json::json!({
                "enabled": enabled,
                "previous": previous,
            })),
            now,
        )?;
    }
    Ok(previous)
}

/// The deterministic low-risk shape the host may auto-commit: an
/// organizer-created, policy-approved `WriteNode` create whose path is a
/// direct child of the canonical Inbox directory for this Vault layout.
pub fn is_low_auto_auto_commit_eligible(
    proposal: &Proposal,
    layout: crate::layout::VaultLayout,
) -> bool {
    if proposal.risk != ProposalRisk::LowAuto
        || proposal.kind != ProposalKind::CreateNode
        || proposal.state != ProposalState::Approved
        || proposal.origin.actor != "organizer"
        || proposal.evidence_observation_ids.is_empty()
        || proposal.changes.len() != 1
    {
        return false;
    }
    let Some(decision) = proposal.decision.as_ref() else {
        return false;
    };
    if decision.action != DecisionAction::AutoApprove
        || decision.actor_principal != "policy"
        || decision.content_hash != proposal.content_hash
    {
        return false;
    }
    if proposal
        .base_targets
        .iter()
        .any(|target| target.base_content_hash.is_some() || target.base_revision_id.is_some())
    {
        return false;
    }
    let Change::WriteNode {
        path,
        content,
        base_hash,
        ..
    } = &proposal.changes[0]
    else {
        return false;
    };
    if base_hash.is_some() || content.is_empty() {
        return false;
    }
    let inbox = crate::layout::VaultSystemDir::Inbox.dir_name(layout);
    let Some(rest) = path
        .strip_prefix(inbox)
        .and_then(|rest| rest.strip_prefix('/'))
    else {
        return false;
    };
    !rest.is_empty()
        && !rest.contains('/')
        && !rest.starts_with('.')
        && validate_markdown_path(path).is_ok()
}

pub fn eligible_low_auto_proposals(
    state: &StateStore,
    space_id: &str,
    layout: crate::layout::VaultLayout,
    limit: usize,
) -> MindSpaceResult<Vec<Proposal>> {
    let mut eligible = Vec::new();
    for proposal in state.list_proposals(space_id, Some(ProposalState::Approved))? {
        if eligible.len() >= limit.min(32) {
            break;
        }
        if is_low_auto_auto_commit_eligible(&proposal, layout) {
            eligible.push(proposal);
        }
    }
    Ok(eligible)
}

/// Create the Proposal record that carries a direct user mutation into the
/// shared KnowledgeCommitAuthority. The proposal is recorded as already
/// approved by the user's explicit action (no AI approval step), still passes
/// the same secret/forget/path gates, and is committed through the single
/// proposal commit state machine (CAS, commit intent, revision, audit, index).
pub fn create_user_proposal(
    state: &StateStore,
    space_id: &str,
    draft: ProposalDraft,
    principal: &str,
    now: &str,
) -> MindSpaceResult<Proposal> {
    let space = state
        .get_space(space_id)?
        .ok_or_else(|| MindSpaceError::NotFound(format!("space {space_id}")))?;
    if draft.origin.actor != "user" {
        return Err(MindSpaceError::InvalidModel(
            "user proposal origin actor must be user".to_owned(),
        ));
    }
    if draft.origin.operation_id.is_some() {
        return Err(MindSpaceError::InvalidModel(
            "user proposal must not reuse a model operation id".to_owned(),
        ));
    }
    if !draft.evidence_observation_ids.is_empty() || !draft.source_ids.is_empty() {
        return Err(MindSpaceError::Unsupported(
            "user direct mutation does not cite model evidence".to_owned(),
        ));
    }
    if !matches!(
        draft.kind,
        ProposalKind::CreateNode | ProposalKind::UpdateNode | ProposalKind::RestoreRevision
    ) {
        return Err(MindSpaceError::Unsupported(format!(
            "user direct mutation does not support proposal kind {}",
            draft.kind.as_str()
        )));
    }
    validate_kind_changes(draft.kind, &draft.changes)?;
    for change in &draft.changes {
        change.validate()?;
    }
    for target in &draft.base_targets {
        target.validate()?;
    }
    for change in &draft.changes {
        match change {
            Change::WriteNode { path, content, .. } => {
                validate_markdown_path(path)?;
                if state.is_fingerprint_suppressed(space_id, "path", path)? {
                    return Err(MindSpaceError::Suppressed(format!(
                        "path {path} is suppressed by a forget record"
                    )));
                }
                ensure_no_secret(content)
                    .map_err(|detection| MindSpaceError::SecretDetected(detection.to_string()))?;
                if crate::forget::is_text_suppressed(state, space_id, content)? {
                    return Err(MindSpaceError::Suppressed(
                        "note content matches a forgotten knowledge fingerprint".to_owned(),
                    ));
                }
            }
            Change::ReplaceNode {
                node_id, content, ..
            } => {
                ensure_no_secret(content)
                    .map_err(|detection| MindSpaceError::SecretDetected(detection.to_string()))?;
                if crate::forget::is_text_suppressed(state, space_id, content)? {
                    return Err(MindSpaceError::Suppressed(
                        "note content matches a forgotten knowledge fingerprint".to_owned(),
                    ));
                }
                if state.get_node(space_id, node_id)?.is_none() {
                    return Err(MindSpaceError::NotFound(format!("node {node_id}")));
                }
            }
            other => {
                return Err(MindSpaceError::Unsupported(format!(
                    "change {other:?} is not a user direct mutation"
                )));
            }
        }
    }
    let mut draft = draft;
    for change in &mut draft.changes {
        match change {
            Change::WriteNode { node_id, .. } if node_id.is_none() => {
                *node_id = Some(new_id("nd")?);
            }
            _ => {}
        }
    }
    for change in &draft.changes {
        change.validate()?;
    }
    let suppression_key = compute_suppression_key(space_id, &draft)?;
    let content_hash = compute_content_hash(&draft)?;
    let proposal_id = new_id("prop")?;
    let proposal = Proposal {
        schema_version: 1,
        proposal_id: proposal_id.clone(),
        space_id: space.space_id.clone(),
        tenant_id: space.tenant_id.clone(),
        kind: draft.kind,
        origin: draft.origin,
        risk: ProposalRisk::RequiresApproval,
        state: ProposalState::Approved,
        content_hash: content_hash.clone(),
        base_targets: draft.base_targets,
        changes: draft.changes,
        evidence_observation_ids: Vec::new(),
        source_ids: Vec::new(),
        suppression_key,
        supersedes: None,
        superseded_by: None,
        decision: Some(Decision {
            decision_id: new_id("op")?,
            actor_principal: principal.to_owned(),
            decided_at: now.to_owned(),
            action: DecisionAction::Approve,
            reason: Some("user direct edit".to_owned()),
            content_hash,
        }),
        commit: None,
        created_at: now.to_owned(),
        updated_at: now.to_owned(),
        last_error: None,
    };
    proposal.validate()?;
    let tx = state.begin_immediate()?;
    crate::state::proposal_insert_conn(&tx, &proposal)?;
    tx.execute(
        "INSERT INTO proposal_events(proposal_id, action, actor, at, detail_json) \
         VALUES (?1, 'created', 'user', ?2, NULL)",
        params![proposal_id, now],
    )?;
    tx.execute(
        "INSERT INTO proposal_events(proposal_id, action, actor, at, detail_json) \
         VALUES (?1, 'approved', ?2, ?3, ?4)",
        params![
            proposal_id,
            principal,
            now,
            serde_json::json!({"reason": "user direct edit"}).to_string()
        ],
    )?;
    tx.commit()?;
    Ok(proposal)
}

/// Apply a user/policy decision to a proposal. Repeated identical decisions
/// return the recorded result without duplicating transitions or events.
pub fn decide_proposal(
    state: &StateStore,
    space_id: &str,
    proposal_id: &str,
    expected_content_hash: &str,
    action: DecisionAction,
    actor_principal: &str,
    reason: Option<&str>,
    now: &str,
) -> MindSpaceResult<Proposal> {
    if !matches!(
        action,
        DecisionAction::Approve
            | DecisionAction::Reject
            | DecisionAction::Defer
            | DecisionAction::Resume
    ) {
        return Err(MindSpaceError::InvalidModel(
            "decide_proposal accepts approve, reject, defer or resume".to_owned(),
        ));
    }
    let tx = state.begin_immediate()?;
    let Some(current) = load_proposal_conn(&tx, space_id, proposal_id)? else {
        return Err(MindSpaceError::NotFound(format!("proposal {proposal_id}")));
    };
    if current.content_hash != expected_content_hash {
        return Err(MindSpaceError::Conflict(format!(
            "proposal {proposal_id} content hash does not match expected {expected_content_hash}"
        )));
    }
    let existing_matches = current.decision.as_ref().is_some_and(|decision| {
        decision.content_hash == current.content_hash
            && match action {
                DecisionAction::Approve => matches!(
                    decision.action,
                    DecisionAction::Approve | DecisionAction::AutoApprove
                ),
                DecisionAction::Reject => decision.action == DecisionAction::Reject,
                DecisionAction::Defer => decision.action == DecisionAction::Defer,
                DecisionAction::Resume | DecisionAction::AutoApprove => false,
            }
    });
    let idempotent = match action {
        DecisionAction::Approve => {
            matches!(
                current.state,
                ProposalState::Approved | ProposalState::Applied
            ) && existing_matches
        }
        DecisionAction::Reject => current.state == ProposalState::Rejected && existing_matches,
        DecisionAction::Defer => current.state == ProposalState::Deferred && existing_matches,
        DecisionAction::Resume | DecisionAction::AutoApprove => false,
    };
    if idempotent {
        return Ok(current);
    }

    let mut updated = current.clone();
    updated.updated_at = now.to_owned();
    match action {
        DecisionAction::Approve => {
            if current.state != ProposalState::Pending {
                return Err(MindSpaceError::Proposal(format!(
                    "cannot approve proposal in state {}",
                    current.state.as_str()
                )));
            }
            updated.state = ProposalState::Approved;
            updated.decision = Some(Decision {
                decision_id: new_id("op")?,
                actor_principal: actor_principal.to_owned(),
                decided_at: now.to_owned(),
                action: DecisionAction::Approve,
                reason: reason.map(str::to_owned),
                content_hash: current.content_hash.clone(),
            });
        }
        DecisionAction::Reject => {
            if !matches!(
                current.state,
                ProposalState::Pending | ProposalState::Deferred | ProposalState::Conflicted
            ) {
                return Err(MindSpaceError::Proposal(format!(
                    "cannot reject proposal in state {}",
                    current.state.as_str()
                )));
            }
            updated.state = ProposalState::Rejected;
            updated.decision = Some(Decision {
                decision_id: new_id("op")?,
                actor_principal: actor_principal.to_owned(),
                decided_at: now.to_owned(),
                action: DecisionAction::Reject,
                reason: reason.map(str::to_owned),
                content_hash: current.content_hash.clone(),
            });
            let fingerprint = canonical_evidence_fingerprint(
                state,
                space_id,
                &current.evidence_observation_ids,
                &current.source_ids,
            )?;
            tx.execute(
                "INSERT OR REPLACE INTO rejected_suppressions(space_id, suppression_key, \
                 evidence_fingerprint, proposal_id, reason, rejected_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    space_id,
                    current.suppression_key,
                    fingerprint,
                    current.proposal_id,
                    reason,
                    now
                ],
            )?;
        }
        DecisionAction::Defer => {
            if current.state != ProposalState::Pending {
                return Err(MindSpaceError::Proposal(format!(
                    "cannot defer proposal in state {}",
                    current.state.as_str()
                )));
            }
            updated.state = ProposalState::Deferred;
            updated.decision = Some(Decision {
                decision_id: new_id("op")?,
                actor_principal: actor_principal.to_owned(),
                decided_at: now.to_owned(),
                action: DecisionAction::Defer,
                reason: reason.map(str::to_owned),
                content_hash: current.content_hash.clone(),
            });
        }
        DecisionAction::Resume => {
            if current.state != ProposalState::Deferred {
                return Err(MindSpaceError::Proposal(format!(
                    "cannot resume proposal in state {}",
                    current.state.as_str()
                )));
            }
            updated.state = ProposalState::Pending;
            updated.decision = None;
        }
        _ => unreachable!(),
    }
    proposal_update_conn(&tx, &updated)?;
    tx.execute(
        "INSERT INTO proposal_events(proposal_id, action, actor, at, detail_json) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            proposal_id,
            action.as_str(),
            actor_principal,
            now,
            reason.map(|reason| serde_json::json!({"reason": reason}).to_string())
        ],
    )?;
    #[cfg(feature = "test-crash-barrier")]
    crate::memory_engine::test_barrier::hit("K22");
    tx.commit()?;
    Ok(updated)
}

fn mark_proposal_conflicted(
    state: &StateStore,
    _space_id: &str,
    proposal: &Proposal,
    reason: &str,
    expected_base: Option<&str>,
    actual_hash: Option<&str>,
    intent_id: Option<&str>,
    now: &str,
) -> MindSpaceResult<Proposal> {
    let mut updated = proposal.clone();
    updated.state = ProposalState::Conflicted;
    updated.updated_at = now.to_owned();
    updated.last_error = Some(reason.to_owned());
    let mut commit = proposal.commit.clone().unwrap_or(CommitInfo {
        attempt: 0,
        lease_generation: 0,
        intent_id: intent_id.unwrap_or_default().to_owned(),
        applied_at: None,
        conflict: None,
        revision_ids: Vec::new(),
    });
    if let Some(intent_id) = intent_id {
        commit.intent_id = intent_id.to_owned();
    }
    commit.conflict = Some(serde_json::json!({
        "reason": reason,
        "expected_base": expected_base,
        "actual_hash": actual_hash,
    }));
    updated.commit = Some(commit);
    let tx = state.begin_immediate()?;
    proposal_update_conn(&tx, &updated)?;
    tx.execute(
        "INSERT INTO proposal_events(proposal_id, action, actor, at, detail_json) \
         VALUES (?1, 'conflicted', 'system', ?2, ?3)",
        params![
            proposal.proposal_id,
            now,
            serde_json::json!({
                "reason": reason,
                "expected_base": expected_base,
                "actual_hash": actual_hash,
            })
            .to_string()
        ],
    )?;
    tx.commit()?;
    Ok(updated)
}

fn write_conflict_evidence(
    conflicts_dir: &Path,
    blobs: &BlobStore,
    intent: &CommitIntent,
    detail: &serde_json::Value,
) {
    if std::fs::create_dir_all(conflicts_dir).is_err() {
        return;
    }
    let record_path = conflicts_dir.join(format!("{}.json", intent.intent_id));
    let record = serde_json::json!({
        "intent_id": intent.intent_id,
        "space_id": intent.space_id,
        "proposal_id": intent.proposal_id,
        "target_path": intent.target_path,
        "base_hash": intent.base_hash,
        "new_hash": intent.new_hash,
        "candidate_blob": intent.candidate_blob,
        "detail": detail,
    });
    let _ = std::fs::write(
        record_path,
        serde_json::to_vec_pretty(&record).unwrap_or_default(),
    );
    if let Ok(bytes) = blobs.get(&intent.new_hash) {
        let candidate_path = conflicts_dir.join(format!("{}.candidate.md", intent.intent_id));
        let _ = std::fs::write(candidate_path, bytes);
    }
}

fn parse_candidate(
    content: &str,
) -> MindSpaceResult<(Document, crate::markdown::ParsedMkp, Vec<Wikilink>)> {
    let document = parse_document(content)?;
    let parsed = document.parse_mkp()?;
    let wikilinks = parse_wikilinks(&document.body);
    Ok((document, parsed, wikilinks))
}

fn apply_changes(
    state: &StateStore,
    space_id: &str,
    vault: &Vault,
    node: &crate::model::Node,
    base_text: &str,
    changes: &[Change],
    now: &str,
) -> MindSpaceResult<Result<String, String>> {
    let mut current = base_text.to_owned();
    for change in changes {
        match change {
            Change::PatchNode {
                old_text, new_text, ..
            } => {
                let occurrences = current.matches(old_text.as_str()).count();
                if occurrences != 1 {
                    return Ok(Err(format!(
                        "patch_node base text matched {occurrences} times (expected exactly 1)"
                    )));
                }
                current = current.replacen(old_text, new_text, 1);
                if parse_document(&current).is_err() {
                    return Ok(Err("patch produced invalid frontmatter".to_owned()));
                }
            }
            Change::SetFrontmatter { patch, .. } => {
                let document = match parse_document(&current) {
                    Ok(document) => document,
                    Err(error) => return Ok(Err(error.to_string())),
                };
                let values = json_patch_to_values(patch);
                match document.with_fields(&values) {
                    Ok(next) => current = next,
                    Err(error) => return Ok(Err(error.to_string())),
                }
            }
            Change::SetStatus { status, .. } => {
                let document = match parse_document(&current) {
                    Ok(document) => document,
                    Err(error) => return Ok(Err(error.to_string())),
                };
                let values = vec![(
                    "mkp_status".to_owned(),
                    serde_yaml::Value::String(status.as_str().to_owned()),
                )];
                match document.with_fields(&values) {
                    Ok(next) => current = next,
                    Err(error) => return Ok(Err(error.to_string())),
                }
            }
            Change::AddRelation {
                relation_id,
                from,
                to,
                relation_type,
                target_space_id,
                sources,
            } => {
                let relation_id = relation_id.as_deref().unwrap_or_default();
                if state.get_relation(space_id, relation_id)?.is_some() {
                    return Ok(Err(format!("relation {relation_id} already exists")));
                }
                let target_space = target_space_id.as_deref().unwrap_or(space_id);
                if state.get_space(target_space)?.is_none() {
                    return Ok(Err(format!("target space {target_space} does not exist")));
                }
                match state.get_node(target_space, to)? {
                    Some(target) if target.status != NodeStatus::Deleted => {}
                    _ => return Ok(Err(format!("relation target node {to} does not exist"))),
                }
                if from != &node.node_id {
                    return Ok(Err(format!(
                        "relation owner {from} does not match target node {}",
                        node.node_id
                    )));
                }
                let document = match parse_document(&current) {
                    Ok(document) => document,
                    Err(error) => return Ok(Err(error.to_string())),
                };
                let key = serde_yaml::Value::String("mkp_relations".to_owned());
                let mut relations = match document.mapping.get(&key) {
                    Some(serde_yaml::Value::Sequence(items)) => items.clone(),
                    Some(serde_yaml::Value::Null) | None => Vec::new(),
                    Some(_) => return Ok(Err("mkp_relations must be a sequence".to_owned())),
                };
                let mut entry = serde_yaml::Mapping::new();
                entry.insert(
                    serde_yaml::Value::String("id".to_owned()),
                    serde_yaml::Value::String(relation_id.to_owned()),
                );
                entry.insert(
                    serde_yaml::Value::String("type".to_owned()),
                    serde_yaml::Value::String(relation_type.as_str().to_owned()),
                );
                entry.insert(
                    serde_yaml::Value::String("target".to_owned()),
                    serde_yaml::Value::String(to.clone()),
                );
                entry.insert(
                    serde_yaml::Value::String("status".to_owned()),
                    serde_yaml::Value::String(RelationStatus::Active.as_str().to_owned()),
                );
                if let Some(target_space_id) = target_space_id {
                    entry.insert(
                        serde_yaml::Value::String("target_space_id".to_owned()),
                        serde_yaml::Value::String(target_space_id.clone()),
                    );
                }
                if !sources.is_empty() {
                    entry.insert(
                        serde_yaml::Value::String("sources".to_owned()),
                        serde_yaml::Value::Sequence(
                            sources
                                .iter()
                                .map(|id| serde_yaml::Value::String(id.clone()))
                                .collect(),
                        ),
                    );
                }
                relations.push(serde_yaml::Value::Mapping(entry));
                let values = vec![(
                    "mkp_relations".to_owned(),
                    serde_yaml::Value::Sequence(relations),
                )];
                match document.with_fields(&values) {
                    Ok(next) => current = next,
                    Err(error) => return Ok(Err(error.to_string())),
                }
            }
            Change::DeleteRelation { relation_id, .. } => {
                let document = match parse_document(&current) {
                    Ok(document) => document,
                    Err(error) => return Ok(Err(error.to_string())),
                };
                let key = serde_yaml::Value::String("mkp_relations".to_owned());
                let mut relations = match document.mapping.get(&key) {
                    Some(serde_yaml::Value::Sequence(items)) => items.clone(),
                    _ => return Ok(Err("mkp_relations is missing".to_owned())),
                };
                let before = relations.len();
                relations.retain(|item| {
                    let serde_yaml::Value::Mapping(entry) = item else {
                        return true;
                    };
                    entry
                        .get(serde_yaml::Value::String("id".to_owned()))
                        .and_then(|value| value.as_str())
                        != Some(relation_id.as_str())
                });
                if relations.len() == before {
                    return Ok(Err(format!(
                        "relation {relation_id} not found in frontmatter"
                    )));
                }
                let values = vec![(
                    "mkp_relations".to_owned(),
                    serde_yaml::Value::Sequence(relations),
                )];
                match document.with_fields(&values) {
                    Ok(next) => current = next,
                    Err(error) => return Ok(Err(error.to_string())),
                }
            }
            Change::ReplaceNode { content, .. } => {
                if changes.len() != 1 {
                    return Ok(Err(
                        "replace_node cannot be mixed with update changes".to_owned()
                    ));
                }
                if parse_document(content).is_err() {
                    return Ok(Err("replace_node contains invalid frontmatter".to_owned()));
                }
                current = content.clone();
            }
            Change::WriteNode { .. } => {
                return Ok(Err(
                    "write_node cannot be mixed with update changes".to_owned()
                ));
            }
        }
    }
    // Reject metadata/identity drift introduced by changes.
    let document = match parse_document(&current) {
        Ok(document) => document,
        Err(error) => return Ok(Err(error.to_string())),
    };
    match document.parse_mkp() {
        Ok(parsed) => {
            if let Some(existing_id) = parsed.node_id.as_deref()
                && existing_id != node.node_id
            {
                return Ok(Err(format!(
                    "frontmatter mkp_node changed from {} to {existing_id}",
                    node.node_id
                )));
            }
            if let Some(existing_space) = parsed.space_id.as_deref()
                && existing_space != space_id
            {
                return Ok(Err(format!(
                    "frontmatter mkp_space {existing_space} does not match {space_id}"
                )));
            }
            if parsed.node_id.is_none() || parsed.space_id.is_none() {
                let mut identity = Vec::new();
                if document
                    .mapping
                    .get(serde_yaml::Value::String("mkp_version".to_owned()))
                    .is_none()
                {
                    identity.push((
                        "mkp_version".to_owned(),
                        serde_yaml::Value::Number(1.into()),
                    ));
                }
                if parsed.space_id.is_none() {
                    identity.push((
                        "mkp_space".to_owned(),
                        serde_yaml::Value::String(space_id.to_owned()),
                    ));
                }
                if parsed.node_id.is_none() {
                    identity.push((
                        "mkp_node".to_owned(),
                        serde_yaml::Value::String(node.node_id.clone()),
                    ));
                }
                if !identity.is_empty() {
                    match document.with_fields(&identity) {
                        Ok(next) => current = next,
                        Err(error) => return Ok(Err(error.to_string())),
                    }
                }
            }
        }
        Err(error) => return Ok(Err(error.to_string())),
    }
    let _ = (vault, now);
    Ok(Ok(current))
}

fn author_for_proposal(proposal: &Proposal, principal_id: &str) -> RevisionAuthor {
    let actor = if proposal
        .decision
        .as_ref()
        .is_some_and(|decision| decision.action == DecisionAction::AutoApprove)
    {
        AuthorActor::Policy
    } else {
        match proposal.origin.actor.as_str() {
            "user" => AuthorActor::User,
            "policy" => AuthorActor::Policy,
            "dream" | "capture" | "agent" | "organizer" => AuthorActor::Agent,
            actor if actor.starts_with("bot:") => AuthorActor::Agent,
            _ => AuthorActor::Agent,
        }
    };
    // A decision taken by a real principal (the owner, or a Bot acting through
    // the authorized note path) is the revision's provenance. Policy-automatic
    // decisions have no human/Bot actor and keep the Space owner.
    let principal_id = proposal
        .decision
        .as_ref()
        .map(|decision| decision.actor_principal.as_str())
        .filter(|principal| *principal != "policy")
        .unwrap_or(principal_id);
    RevisionAuthor {
        principal_id: principal_id.to_owned(),
        actor,
        session_id: proposal.origin.session_id.clone(),
        proposal_id: Some(proposal.proposal_id.clone()),
    }
}

/// Revision reason is derived from the proposal's own origin/kind, never from
/// model text. User direct mutations are recorded as create/edit/revert;
/// approved organizer proposals remain `proposal_applied`.
fn revision_reason_for_proposal(proposal: &Proposal) -> RevisionReason {
    if proposal.origin.actor == "user" {
        match proposal.kind {
            ProposalKind::CreateNode => RevisionReason::Create,
            ProposalKind::RestoreRevision => RevisionReason::Revert,
            _ => RevisionReason::Edit,
        }
    } else {
        RevisionReason::ProposalApplied
    }
}

enum PreparedTarget {
    Create {
        node_id: String,
        path: String,
        candidate: String,
        base_hash: Option<String>,
        parent_revision_id: Option<String>,
    },
    Update {
        node_id: String,
        path: String,
        candidate: String,
        base_hash: Option<String>,
        parent_revision_id: Option<String>,
    },
}

enum PrepError {
    Conflict {
        reason: String,
        expected_base: Option<String>,
        actual_hash: Option<String>,
    },
    Fatal(MindSpaceError),
}

fn prepare_target(
    state: &StateStore,
    space: &Space,
    vault: &Vault,
    _blobs: &BlobStore,
    proposal: &Proposal,
    max_bytes: u64,
    now: &str,
) -> Result<PreparedTarget, PrepError> {
    let make_conflict =
        |reason: String, expected_base: Option<String>, actual_hash: Option<String>| {
            PrepError::Conflict {
                reason,
                expected_base,
                actual_hash,
            }
        };
    if let Some(Change::WriteNode {
        node_id,
        path,
        content,
        base_hash,
    }) = proposal.changes.first()
    {
        if proposal.changes.len() != 1 {
            return Err(PrepError::Fatal(MindSpaceError::Unsupported(
                "multi-change create proposals are not supported in R1".to_owned(),
            )));
        }
        let node_id = node_id.clone().ok_or_else(|| {
            PrepError::Fatal(MindSpaceError::InvalidModel(
                "write_node is missing node_id".to_owned(),
            ))
        })?;
        if state
            .get_node(&space.space_id, &node_id)
            .map_err(PrepError::Fatal)?
            .is_some()
        {
            return Err(make_conflict(
                format!("node {node_id} already exists"),
                base_hash.clone(),
                None,
            ));
        }
        if let Some(existing) = state
            .get_node_by_path(&space.space_id, path)
            .map_err(PrepError::Fatal)?
        {
            return Err(make_conflict(
                format!("path {path} is already owned by node {}", existing.node_id),
                base_hash.clone(),
                Some(existing.content_hash),
            ));
        }
        for target in &proposal.base_targets {
            if target.node_id.as_deref().is_some_and(|id| id != node_id)
                || target
                    .path
                    .as_deref()
                    .is_some_and(|target_path| target_path != path)
            {
                return Err(make_conflict(
                    "base target does not match write_node path/id".to_owned(),
                    base_hash.clone(),
                    None,
                ));
            }
            if target.base_content_hash.is_some() || target.base_revision_id.is_some() {
                return Err(make_conflict(
                    "create proposal must not bind an existing base revision".to_owned(),
                    base_hash.clone(),
                    None,
                ));
            }
        }
        if base_hash.is_some() {
            return Err(make_conflict(
                "write_node create must have base_hash null".to_owned(),
                base_hash.clone(),
                None,
            ));
        }
        let absolute = vault
            .absolute_for_node_path(path)
            .map_err(PrepError::Fatal)?;
        if absolute.exists() {
            let actual = exchange::hash_file_bounded(&absolute).ok();
            return Err(make_conflict(
                "target path already exists".to_owned(),
                None,
                actual,
            ));
        }
        let document = parse_document(content).map_err(|error| PrepError::Fatal(error.into()))?;
        let parsed = document
            .parse_mkp()
            .map_err(|error| PrepError::Fatal(error.into()))?;
        if let Some(existing_id) = parsed.node_id.as_deref()
            && existing_id != node_id
        {
            return Err(make_conflict(
                format!("content declares different mkp_node {existing_id}"),
                None,
                None,
            ));
        }
        if let Some(existing_space) = parsed.space_id.as_deref()
            && existing_space != space.space_id
        {
            return Err(make_conflict(
                format!("content declares different mkp_space {existing_space}"),
                None,
                None,
            ));
        }
        let title = parsed
            .title
            .clone()
            .unwrap_or_else(|| extract_title(&document.body, &path_stem(path)));
        let mut fields: Vec<(String, serde_yaml::Value)> = Vec::new();
        if !document
            .mapping
            .contains_key(serde_yaml::Value::String("mkp_version".to_owned()))
        {
            fields.push((
                "mkp_version".to_owned(),
                serde_yaml::Value::Number(1.into()),
            ));
        }
        if parsed.space_id.is_none() {
            fields.push((
                "mkp_space".to_owned(),
                serde_yaml::Value::String(space.space_id.clone()),
            ));
        }
        if parsed.node_id.is_none() {
            fields.push((
                "mkp_node".to_owned(),
                serde_yaml::Value::String(node_id.clone()),
            ));
        }
        if !document
            .mapping
            .contains_key(serde_yaml::Value::String("mkp_type".to_owned()))
        {
            fields.push((
                "mkp_type".to_owned(),
                serde_yaml::Value::String("note".to_owned()),
            ));
        }
        if !document
            .mapping
            .contains_key(serde_yaml::Value::String("mkp_title".to_owned()))
        {
            fields.push(("mkp_title".to_owned(), serde_yaml::Value::String(title)));
        }
        if !document
            .mapping
            .contains_key(serde_yaml::Value::String("mkp_status".to_owned()))
        {
            fields.push((
                "mkp_status".to_owned(),
                serde_yaml::Value::String(NodeStatus::Active.as_str().to_owned()),
            ));
        }
        if !document
            .mapping
            .contains_key(serde_yaml::Value::String("mkp_created".to_owned()))
        {
            fields.push((
                "mkp_created".to_owned(),
                serde_yaml::Value::String(now.to_owned()),
            ));
        }
        fields.push((
            "mkp_updated".to_owned(),
            serde_yaml::Value::String(now.to_owned()),
        ));
        let candidate = document
            .with_fields(&fields)
            .map_err(|error| PrepError::Fatal(error.into()))?;
        if candidate.len() as u64 > max_bytes {
            return Err(PrepError::Fatal(MindSpaceError::InvalidModel(format!(
                "candidate exceeds maximum markdown size {max_bytes}"
            ))));
        }
        ensure_no_secret(&candidate).map_err(|detection| {
            PrepError::Fatal(MindSpaceError::SecretDetected(detection.to_string()))
        })?;
        parse_candidate(&candidate).map_err(PrepError::Fatal)?;
        return Ok(PreparedTarget::Create {
            node_id,
            path: path.clone(),
            candidate,
            base_hash: None,
            parent_revision_id: None,
        });
    }

    // Update path: all changes must target one existing node.
    let mut target_node_id: Option<String> = None;
    for change in &proposal.changes {
        let candidate_id = match change {
            Change::PatchNode { node_id, .. }
            | Change::SetFrontmatter { node_id, .. }
            | Change::SetStatus { node_id, .. }
            | Change::ReplaceNode { node_id, .. } => Some(node_id.clone()),
            Change::AddRelation { from, .. } => Some(from.clone()),
            Change::DeleteRelation {
                relation_id,
                node_id,
                ..
            } => match node_id {
                Some(node_id) => Some(node_id.clone()),
                None => state
                    .get_relation(&space.space_id, relation_id)
                    .map_err(PrepError::Fatal)?
                    .map(|relation| relation.from_node_id),
            },
            Change::WriteNode { .. } => None,
        };
        let Some(candidate_id) = candidate_id else {
            return Err(PrepError::Fatal(MindSpaceError::Conflict(format!(
                "relation {change:?} does not identify an owner node"
            ))));
        };
        match &target_node_id {
            Some(existing) if existing != &candidate_id => {
                return Err(PrepError::Fatal(MindSpaceError::Unsupported(
                    "multi-target proposal commit is not supported in R1".to_owned(),
                )));
            }
            None => target_node_id = Some(candidate_id),
            _ => {}
        }
    }
    let node_id = target_node_id.ok_or_else(|| {
        PrepError::Fatal(MindSpaceError::InvalidModel(
            "proposal has no target node".to_owned(),
        ))
    })?;
    let node = state
        .get_node(&space.space_id, &node_id)
        .map_err(PrepError::Fatal)?
        .ok_or_else(|| {
            make_conflict(
                format!("target node {node_id} no longer exists"),
                None,
                None,
            )
        })?;
    if node.status == NodeStatus::Deleted {
        return Err(make_conflict(
            format!("target node {node_id} is deleted"),
            Some(node.content_hash.clone()),
            None,
        ));
    }
    for target in &proposal.base_targets {
        if target.node_id.as_deref().is_some_and(|id| id != node_id)
            || target
                .path
                .as_deref()
                .is_some_and(|target_path| target_path != node.path)
        {
            return Err(make_conflict(
                "base target does not match target node".to_owned(),
                Some(node.content_hash.clone()),
                None,
            ));
        }
        if let Some(base_revision) = target.base_revision_id.as_deref()
            && base_revision != node.current_revision_id
        {
            return Err(make_conflict(
                format!(
                    "base revision {base_revision} no longer current ({})",
                    node.current_revision_id
                ),
                Some(node.content_hash.clone()),
                None,
            ));
        }
        if let Some(base_hash) = target.base_content_hash.as_deref()
            && base_hash != node.content_hash
        {
            return Err(make_conflict(
                format!("base content hash {base_hash} no longer current"),
                Some(base_hash.to_owned()),
                Some(node.content_hash.clone()),
            ));
        }
    }
    for change in &proposal.changes {
        let base_revision = match change {
            Change::PatchNode { base_revision, .. }
            | Change::SetFrontmatter { base_revision, .. }
            | Change::SetStatus { base_revision, .. }
            | Change::DeleteRelation { base_revision, .. }
            | Change::ReplaceNode { base_revision, .. } => base_revision.as_deref(),
            _ => None,
        };
        if let Some(base_revision) = base_revision
            && base_revision != node.current_revision_id
        {
            return Err(make_conflict(
                format!("change base_revision {base_revision} is stale"),
                Some(node.content_hash.clone()),
                None,
            ));
        }
        if let Change::ReplaceNode {
            base_hash: Some(base_hash),
            ..
        } = change
            && base_hash != &node.content_hash
        {
            return Err(make_conflict(
                format!("replace_node base_hash {base_hash} no longer current"),
                Some(base_hash.clone()),
                Some(node.content_hash.clone()),
            ));
        }
    }
    let absolute = vault
        .absolute_for_node_path(&node.path)
        .map_err(PrepError::Fatal)?;
    let bytes = match crate::memory_engine::path_safety::read_regular_nofollow(&absolute, max_bytes)
    {
        Ok(bytes) => bytes,
        Err(crate::memory_engine::path_safety::PathSafetyError::TooLarge { .. }) => {
            return Err(make_conflict(
                "target file exceeds maximum markdown size".to_owned(),
                Some(node.content_hash.clone()),
                None,
            ));
        }
        Err(error) => {
            if absolute.exists() {
                return Err(PrepError::Fatal(error.into()));
            }
            return Err(make_conflict(
                "target file is missing".to_owned(),
                Some(node.content_hash.clone()),
                None,
            ));
        }
    };
    let actual_hash = hash_bytes(&bytes);
    if actual_hash != node.content_hash {
        return Err(make_conflict(
            "target file bytes no longer match the recorded node hash".to_owned(),
            Some(node.content_hash.clone()),
            Some(actual_hash),
        ));
    }
    let content = String::from_utf8(bytes.clone()).map_err(|_| {
        make_conflict(
            "target file is not valid UTF-8".to_owned(),
            Some(node.content_hash.clone()),
            Some(actual_hash.clone()),
        )
    })?;
    let candidate = match apply_changes(
        state,
        &space.space_id,
        vault,
        &node,
        &content,
        &proposal.changes,
        now,
    )
    .map_err(PrepError::Fatal)?
    {
        Ok(candidate) => candidate,
        Err(reason) => {
            return Err(make_conflict(
                reason,
                Some(node.content_hash.clone()),
                Some(actual_hash),
            ));
        }
    };
    if candidate.len() as u64 > max_bytes {
        return Err(PrepError::Fatal(MindSpaceError::InvalidModel(format!(
            "candidate exceeds maximum markdown size {max_bytes}"
        ))));
    }
    ensure_no_secret(&candidate).map_err(|detection| {
        PrepError::Fatal(MindSpaceError::SecretDetected(detection.to_string()))
    })?;
    let (_, parsed, _) = parse_candidate(&candidate).map_err(PrepError::Fatal)?;
    if parsed.node_id.as_deref().is_some_and(|id| id != node_id) {
        return Err(make_conflict(
            "candidate changed mkp_node identity".to_owned(),
            Some(node.content_hash.clone()),
            None,
        ));
    }
    let new_hash = hash_bytes(candidate.as_bytes());
    if new_hash == node.content_hash {
        return Err(make_conflict(
            "proposal candidate is byte-identical to current content".to_owned(),
            Some(node.content_hash.clone()),
            Some(new_hash),
        ));
    }
    Ok(PreparedTarget::Update {
        node_id,
        path: node.path.clone(),
        candidate,
        base_hash: Some(node.content_hash.clone()),
        parent_revision_id: Some(node.current_revision_id.clone()),
    })
}

pub(crate) fn finalize_intent_tx(
    tx: &Connection,
    state: &StateStore,
    space_id: &str,
    intent: &CommitIntent,
    payload: &CommitPayload,
    candidate_text: &str,
    now: &str,
) -> MindSpaceResult<(crate::model::Node, Vec<Relation>, String)> {
    let (document, parsed, wikilinks) = parse_candidate(candidate_text)?;
    if parsed.node_id.as_deref() != Some(payload.node_id.as_str()) {
        return Err(MindSpaceError::Conflict(format!(
            "candidate mkp_node {:?} does not match intent node {}",
            parsed.node_id, payload.node_id
        )));
    }
    if parsed
        .space_id
        .as_deref()
        .is_some_and(|space| space != space_id)
    {
        return Err(MindSpaceError::Conflict(format!(
            "candidate mkp_space {:?} does not match {space_id}",
            parsed.space_id
        )));
    }
    let space = state
        .get_space(space_id)?
        .ok_or_else(|| MindSpaceError::NotFound(format!("space {space_id}")))?;
    let existing = state.get_node(space_id, &payload.node_id)?;
    let created_at = existing
        .as_ref()
        .map(|node| node.created_at.clone())
        .or_else(|| parsed.created_at.clone())
        .unwrap_or_else(|| payload.created_at.clone());
    let title = parsed
        .title
        .clone()
        .unwrap_or_else(|| extract_title(&document.body, &path_stem(&payload.path)));
    let node = crate::model::Node {
        schema_version: 1,
        tenant_id: existing
            .as_ref()
            .map(|node| node.tenant_id.clone())
            .unwrap_or_else(|| space.tenant_id.clone()),
        principal_id: existing
            .as_ref()
            .map(|node| node.principal_id.clone())
            .unwrap_or_else(|| space.principal_id.clone()),
        space_id: space_id.to_owned(),
        owner_id: existing.as_ref().and_then(|node| node.owner_id.clone()),
        project_id: existing.as_ref().and_then(|node| node.project_id.clone()),
        node_id: payload.node_id.clone(),
        node_type: parsed.node_type.clone(),
        title,
        status: parsed.status,
        path: payload.path.clone(),
        content_hash: intent.new_hash.clone(),
        current_revision_id: payload.revision_id.clone(),
        created_at,
        updated_at: now.to_owned(),
        valid_from: parsed.valid_from.clone(),
        valid_until: parsed.valid_until.clone(),
        trust: parsed.trust,
        source_ids: parsed.source_ids.clone(),
        tags: parsed.tags.clone(),
        aliases: parsed.aliases.clone(),
        memberships: existing
            .as_ref()
            .map(|node| node.memberships.clone())
            .unwrap_or_default(),
    };
    node.validate()?;

    let mut relations = Vec::with_capacity(parsed.relations.len());
    for parsed_relation in &parsed.relations {
        let created = state
            .get_relation(space_id, &parsed_relation.id)?
            .map(|relation| relation.created_at)
            .unwrap_or_else(|| now.to_owned());
        let relation = Relation {
            relation_id: parsed_relation.id.clone(),
            space_id: space_id.to_owned(),
            from_node_id: payload.node_id.clone(),
            to_node_id: parsed_relation.target.clone(),
            target_space_id: parsed_relation.target_space_id.clone(),
            relation_type: parsed_relation.relation_type,
            status: parsed_relation.status,
            sources: parsed_relation.sources.clone(),
            created_at: created,
            updated_at: now.to_owned(),
            valid_from: None,
            valid_until: None,
            confidence: None,
        };
        relation.validate()?;
        if let Some(existing_relation) = relation_owner(tx, space_id, &relation.relation_id)?
            && existing_relation.from_node_id != payload.node_id
        {
            return Err(MindSpaceError::Conflict(format!(
                "relation id {} is owned by another node",
                relation.relation_id
            )));
        }
        relations.push(relation);
    }

    let revision = Revision {
        revision_id: payload.revision_id.clone(),
        space_id: space_id.to_owned(),
        node_id: payload.node_id.clone(),
        parent_revision_id: payload.parent_revision_id.clone(),
        content_hash: intent.new_hash.clone(),
        blob_ref: BlobStore::blob_ref(&intent.new_hash),
        author: payload.author.clone(),
        reason: payload.reason,
        source_ids: payload.source_ids.clone(),
        created_at: payload.created_at.clone(),
        diff_summary: None,
    };
    revision.validate()?;
    node_upsert_conn(tx, &node)?;
    relation_replace_for_node_conn(tx, space_id, &payload.node_id, &relations)?;
    revision_insert_conn(tx, &revision)?;

    if let Some(proposal_id) = &intent.proposal_id {
        let proposal = load_proposal_conn(tx, space_id, proposal_id)?
            .ok_or_else(|| MindSpaceError::NotFound(format!("proposal {proposal_id}")))?;
        if !matches!(
            proposal.state,
            ProposalState::Approved | ProposalState::Applied
        ) {
            return Err(MindSpaceError::Conflict(format!(
                "proposal {proposal_id} is {} at finalize",
                proposal.state.as_str()
            )));
        }
        let mut updated = proposal.clone();
        updated.state = ProposalState::Applied;
        updated.updated_at = now.to_owned();
        updated.last_error = None;
        let mut commit = proposal.commit.clone().unwrap_or(CommitInfo {
            attempt: 0,
            lease_generation: intent.lease_generation,
            intent_id: intent.intent_id.clone(),
            applied_at: None,
            conflict: None,
            revision_ids: Vec::new(),
        });
        commit.lease_generation = intent.lease_generation;
        commit.intent_id = intent.intent_id.clone();
        commit.applied_at = Some(now.to_owned());
        commit.conflict = None;
        if !commit.revision_ids.contains(&payload.revision_id) {
            commit.revision_ids.push(payload.revision_id.clone());
        }
        updated.commit = Some(commit);
        proposal_update_conn(tx, &updated)?;
        crate::promotion::stage_source_archives(state, &updated, &node, &relations)?;
        tx.execute(
            "INSERT INTO proposal_events(proposal_id, action, actor, at, detail_json) \
             VALUES (?1, 'applied', 'system', ?2, ?3)",
            params![
                proposal_id,
                now,
                serde_json::json!({"revision_id": payload.revision_id}).to_string()
            ],
        )?;
    }
    tx.execute(
        "UPDATE commit_intents SET phase = 'published', updated_at = ?1 WHERE intent_id = ?2",
        params![now, intent.intent_id],
    )?;
    tx.execute(
        "INSERT INTO audit_log(space_id, actor, action, target_kind, target_id, detail_json, created_at) \
         VALUES (?1, 'system', 'revision_published', 'node', ?2, ?3, ?4)",
        params![
            space_id,
            payload.node_id,
            serde_json::json!({
                "revision_id": payload.revision_id,
                "content_hash": intent.new_hash,
                "reason": payload.reason.as_str(),
                "intent_id": intent.intent_id,
                "proposal_id": intent.proposal_id,
            })
            .to_string(),
            now
        ],
    )?;
    let _ = wikilinks;
    Ok((node, relations, document.body.clone()))
}

#[allow(clippy::too_many_arguments)]
pub fn commit_proposal(
    state: &StateStore,
    vault: &Vault,
    blobs: &BlobStore,
    index: Option<&crate::index::SearchIndex>,
    conflicts_dir: &Path,
    space_id: &str,
    proposal_id: &str,
    owner: &str,
    max_markdown_bytes: u64,
    lease_duration: Duration,
    now_unix: i64,
    now: &str,
) -> MindSpaceResult<CommitOutcome> {
    let space = state
        .get_space(space_id)?
        .ok_or_else(|| MindSpaceError::NotFound(format!("space {space_id}")))?;
    let scope = scope_key(space_id);
    let lease = state.acquire_scope_lease(&scope, owner, now_unix, lease_duration)?;
    let result = commit_proposal_with_lease(
        state,
        vault,
        blobs,
        index,
        conflicts_dir,
        &space,
        proposal_id,
        &scope,
        &lease,
        max_markdown_bytes,
        now_unix,
        now,
    );
    let _ = state.release_scope_lease(&scope, owner, lease.generation);
    result
}

#[allow(clippy::too_many_arguments)]
fn commit_proposal_with_lease(
    state: &StateStore,
    vault: &Vault,
    blobs: &BlobStore,
    index: Option<&crate::index::SearchIndex>,
    conflicts_dir: &Path,
    space: &Space,
    proposal_id: &str,
    scope: &str,
    lease: &ScopeLease,
    max_markdown_bytes: u64,
    now_unix: i64,
    now: &str,
) -> MindSpaceResult<CommitOutcome> {
    let Some(proposal) = state.get_proposal(&space.space_id, proposal_id)? else {
        return Err(MindSpaceError::NotFound(format!("proposal {proposal_id}")));
    };
    match proposal.state {
        ProposalState::Applied => {
            return Ok(CommitOutcome::AlreadyApplied { proposal });
        }
        ProposalState::Approved => {}
        other => {
            return Err(MindSpaceError::Proposal(format!(
                "cannot commit proposal in state {}",
                other.as_str()
            )));
        }
    }
    let prepared_target = match prepare_target(
        state,
        space,
        vault,
        blobs,
        &proposal,
        max_markdown_bytes,
        now,
    ) {
        Ok(target) => target,
        Err(PrepError::Conflict {
            reason,
            expected_base,
            actual_hash,
        }) => {
            let updated = mark_proposal_conflicted(
                state,
                &space.space_id,
                &proposal,
                &reason,
                expected_base.as_deref(),
                actual_hash.as_deref(),
                None,
                now,
            )?;
            return Ok(CommitOutcome::Conflicted {
                proposal: updated,
                actual_hash,
            });
        }
        Err(PrepError::Fatal(error)) => {
            let mut updated = proposal.clone();
            updated.last_error = Some(error.to_string());
            updated.updated_at = now.to_owned();
            let _ = state.update_proposal(&updated);
            return Err(error);
        }
    };
    let (node_id, path, candidate, base_hash, parent_revision_id) = match prepared_target {
        PreparedTarget::Create {
            node_id,
            path,
            candidate,
            base_hash,
            parent_revision_id,
        }
        | PreparedTarget::Update {
            node_id,
            path,
            candidate,
            base_hash,
            parent_revision_id,
        } => (node_id, path, candidate, base_hash, parent_revision_id),
    };
    let candidate_bytes = candidate.as_bytes();
    let new_hash = hash_bytes(candidate_bytes);
    let revision_id = new_id("rev")?;
    let intent_id = new_id("op")?;
    let payload = CommitPayload {
        node_id: node_id.clone(),
        path: path.clone(),
        revision_id: revision_id.clone(),
        parent_revision_id,
        author: author_for_proposal(&proposal, &space.principal_id),
        reason: revision_reason_for_proposal(&proposal),
        source_ids: proposal.source_ids.clone(),
        created_at: now.to_owned(),
    };
    let payload_json = serde_json::to_string(&payload)?;
    blobs.put_if_absent(candidate_bytes)?;
    let absolute = vault.absolute_for_node_path(&path)?;
    vault.ensure_parent_dirs(&absolute)?;
    #[cfg(feature = "test-crash-barrier")]
    crate::memory_engine::test_barrier::hit("K01");
    let prepared = match exchange::prepare_candidate(&absolute, candidate_bytes) {
        Ok(prepared) => prepared,
        Err(error) => {
            let mut failed = proposal.clone();
            failed.updated_at = now.to_owned();
            failed.last_error = Some(error.to_string());
            let mut commit = failed.commit.clone().unwrap_or(CommitInfo {
                attempt: 0,
                lease_generation: lease.generation,
                intent_id: String::new(),
                applied_at: None,
                conflict: None,
                revision_ids: Vec::new(),
            });
            commit.attempt = commit.attempt.saturating_add(1);
            commit.lease_generation = lease.generation;
            failed.commit = Some(commit);
            let _ = state.update_proposal(&failed);
            let _ = state.record_audit(
                Some(&space.space_id),
                Some("system"),
                "commit_retryable_failure",
                Some("proposal"),
                Some(&proposal.proposal_id),
                Some(
                    &serde_json::json!({"error": error.to_string(), "stage": "prepare_candidate"}),
                ),
                now,
            );
            return Err(error.into());
        }
    };
    let intent = CommitIntent {
        intent_id: intent_id.clone(),
        space_id: space.space_id.clone(),
        proposal_id: Some(proposal.proposal_id.clone()),
        node_id: Some(node_id.clone()),
        target_path: path.clone(),
        base_hash: base_hash.clone(),
        new_hash: new_hash.clone(),
        candidate_blob: BlobStore::blob_ref(&new_hash),
        temp_path: Some(prepared.temp_path.to_string_lossy().into_owned()),
        lease_generation: lease.generation,
        phase: "prepared".to_owned(),
        payload_json,
        created_at: now.to_owned(),
        updated_at: now.to_owned(),
    };
    state.insert_commit_intent(&intent)?;
    #[cfg(feature = "test-crash-barrier")]
    crate::memory_engine::test_barrier::hit("K02");
    let mut attempting = proposal.clone();
    let mut commit = attempting.commit.clone().unwrap_or(CommitInfo {
        attempt: 0,
        lease_generation: lease.generation,
        intent_id: intent_id.clone(),
        applied_at: None,
        conflict: None,
        revision_ids: Vec::new(),
    });
    commit.attempt = commit.attempt.saturating_add(1);
    commit.lease_generation = lease.generation;
    commit.intent_id = intent_id.clone();
    commit.conflict = None;
    attempting.commit = Some(commit);
    attempting.updated_at = now.to_owned();
    attempting.last_error = None;
    state.update_proposal(&attempting)?;

    match exchange::write_prepared(&absolute, base_hash.as_deref(), &prepared) {
        Ok(WriteOutcome::Applied {
            new_hash: applied_hash,
            ..
        }) if applied_hash == new_hash => {
            #[cfg(feature = "test-crash-barrier")]
            {
                crate::memory_engine::test_barrier::hit("K03");
                crate::memory_engine::test_barrier::hit("K23");
            }
            let tx = state.begin_immediate()?;
            if !state.validate_scope_lease(scope, &lease.owner, lease.generation, now_unix)? {
                return Err(MindSpaceError::StaleLease(format!(
                    "scope {scope} lease generation {} is no longer held",
                    lease.generation
                )));
            }
            let (node, relations, content) = finalize_intent_tx(
                &tx,
                state,
                &space.space_id,
                &intent,
                &payload,
                &candidate,
                now,
            )?;
            #[cfg(feature = "test-crash-barrier")]
            {
                crate::memory_engine::test_barrier::hit("K05");
                crate::memory_engine::test_barrier::hit("K09");
                if node.status == crate::model::NodeStatus::Superseded {
                    crate::memory_engine::test_barrier::hit("K06");
                }
            }
            tx.commit()?;
            if let Some(index) = index {
                let all_relations = state.list_relations(&space.space_id)?;
                let wikilinks = parse_wikilinks(&content);
                if let Err(error) = crate::index::sync_single_node(
                    index,
                    &space.space_id,
                    &node,
                    &content,
                    &wikilinks,
                    &all_relations,
                ) {
                    let _ = state.set_index_health(
                        &space.space_id,
                        true,
                        Some(&error.to_string()),
                        now,
                    );
                    let _ = state.record_audit(
                        Some(&space.space_id),
                        Some("system"),
                        "index_convergence_failed",
                        Some("node"),
                        Some(&node.node_id),
                        Some(&serde_json::json!({"error": error.to_string()})),
                        now,
                    );
                }
            }
            let updated = state
                .get_proposal(&space.space_id, proposal_id)?
                .ok_or_else(|| MindSpaceError::NotFound(format!("proposal {proposal_id}")))?;
            let _ = relations;
            Ok(CommitOutcome::Applied {
                proposal: updated,
                revision_id,
            })
        }
        Ok(WriteOutcome::Applied { .. }) => {
            let updated = mark_proposal_conflicted(
                state,
                &space.space_id,
                &proposal,
                "exchange reported an unexpected candidate hash",
                base_hash.as_deref(),
                Some(&new_hash),
                Some(&intent_id),
                now,
            )?;
            exchange::discard_prepared(&prepared);
            Ok(CommitOutcome::Conflicted {
                proposal: updated,
                actual_hash: Some(new_hash),
            })
        }
        Ok(WriteOutcome::Conflict {
            expected_base,
            actual_hash,
        }) => {
            exchange::discard_prepared(&prepared);
            let mut intent = intent.clone();
            intent.phase = "conflicted".to_owned();
            intent.updated_at = now.to_owned();
            state.update_commit_intent(&intent)?;
            let mut updated = mark_proposal_conflicted(
                state,
                &space.space_id,
                &proposal,
                "base content changed before commit",
                expected_base.as_deref(),
                actual_hash.as_deref(),
                Some(&intent_id),
                now,
            )?;
            if let Some(commit) = updated.commit.as_mut() {
                commit.intent_id = intent_id.clone();
                commit.lease_generation = lease.generation;
            }
            let detail = serde_json::json!({
                "reason": "base_changed",
                "expected_base": expected_base,
                "actual_hash": actual_hash,
                "new_hash": new_hash,
            });
            write_conflict_evidence(conflicts_dir, blobs, &intent, &detail);
            Ok(CommitOutcome::Conflicted {
                proposal: updated,
                actual_hash,
            })
        }
        Err(error) => {
            let critical = matches!(error, exchange::ExchangeError::RollbackFailed { .. });
            let mut current = proposal.clone();
            current.updated_at = now.to_owned();
            current.last_error = Some(error.to_string());
            let _ = state.update_proposal(&current);
            let phase = if critical { "critical" } else { "prepared" };
            if critical {
                let mut intent = intent.clone();
                intent.phase = phase.to_owned();
                intent.updated_at = now.to_owned();
                let _ = state.update_commit_intent(&intent);
            }
            let _ = state.record_audit(
                Some(&space.space_id),
                Some("system"),
                if critical {
                    "commit_critical_rollback_failed"
                } else {
                    "commit_retryable_failure"
                },
                Some("proposal"),
                Some(&proposal.proposal_id),
                Some(&serde_json::json!({"error": error.to_string(), "intent_id": intent_id})),
                now,
            );
            Err(error.into())
        }
    }
}

/// Bounded, read-only preview of a proposal's target for review UI. Never
/// writes the Vault or changes state. A conflict still reports the current
/// bytes and, when available, the stored base candidate so a person can
/// compare both sides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalPreview {
    pub node_id: Option<String>,
    pub path: String,
    pub base_content: Option<String>,
    pub base_hash: Option<String>,
    pub base_revision_id: Option<String>,
    pub candidate_content: Option<String>,
    pub current_content: Option<String>,
    pub current_content_hash: Option<String>,
    pub current_revision_id: Option<String>,
    pub current_exists: bool,
    pub conflict_reason: Option<String>,
    pub truncated: bool,
}

fn truncate_utf8(text: String, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text, false);
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (format!("{}…", &text[..end]), true)
}

fn preview_read_file(path: &Path, max_bytes: u64) -> (Option<String>, bool, Option<String>) {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return (None, false, None);
    };
    if !metadata.file_type().is_file() {
        return (None, false, None);
    }
    let Ok(bytes) = std::fs::read(path) else {
        return (None, false, None);
    };
    let hash = hash_bytes(&bytes);
    let truncated = bytes.len() as u64 > max_bytes;
    let limit = usize::try_from(max_bytes)
        .unwrap_or(usize::MAX)
        .min(bytes.len());
    let (text, cut) = match String::from_utf8(bytes[..limit].to_vec()) {
        Ok(text) => (text, truncated),
        Err(error) => {
            let valid = error.utf8_error().valid_up_to();
            let text = String::from_utf8_lossy(&bytes[..valid]).into_owned();
            (text, true)
        }
    };
    let (text, utf8_cut) = truncate_utf8(text, limit);
    (Some(text), truncated || cut || utf8_cut, Some(hash))
}

#[allow(clippy::too_many_arguments)]
pub fn preview_proposal(
    state: &StateStore,
    space: &Space,
    vault: &Vault,
    blobs: &BlobStore,
    proposal: &Proposal,
    max_bytes: u64,
    now: &str,
) -> MindSpaceResult<ProposalPreview> {
    let first_change = proposal.changes.first();
    let first_target = proposal.base_targets.first();
    let node_id = first_change
        .and_then(Change::target_node_id)
        .map(str::to_owned)
        .or_else(|| first_target.and_then(|target| target.node_id.clone()));
    let mut path = first_target
        .and_then(|target| target.path.clone())
        .unwrap_or_default();
    if path.is_empty()
        && let Some(Change::WriteNode {
            path: change_path, ..
        }) = first_change
    {
        path = change_path.clone();
    }
    if path.is_empty()
        && let Some(id) = node_id.as_deref()
        && let Some(node) = state.get_node(&space.space_id, id)?
    {
        path = node.path;
    }
    let current_node = match node_id.as_deref() {
        Some(id) => state.get_node(&space.space_id, id)?,
        None if !path.is_empty() => state.get_node_by_path(&space.space_id, &path)?,
        None => None,
    };
    let current_path = current_node
        .as_ref()
        .map(|node| node.path.clone())
        .unwrap_or_else(|| path.clone());
    let (current_content, current_truncated, current_file_hash) = if current_path.is_empty() {
        (None, false, None)
    } else {
        match vault.absolute_for_node_path(&current_path) {
            Ok(absolute) => preview_read_file(&absolute, max_bytes),
            Err(_) => (None, false, None),
        }
    };
    let current_exists = current_node.is_some() || current_file_hash.is_some();
    let current_content_hash =
        current_file_hash.or_else(|| current_node.as_ref().map(|node| node.content_hash.clone()));
    let current_revision_id = current_node
        .as_ref()
        .map(|node| node.current_revision_id.clone());

    let mut preview = ProposalPreview {
        node_id,
        path: if current_path.is_empty() {
            path
        } else {
            current_path.clone()
        },
        base_content: None,
        base_hash: None,
        base_revision_id: None,
        candidate_content: None,
        current_content,
        current_content_hash,
        current_revision_id,
        current_exists,
        conflict_reason: None,
        truncated: current_truncated,
    };

    match prepare_target(state, space, vault, blobs, proposal, max_bytes, now) {
        Ok(PreparedTarget::Create {
            node_id,
            path,
            candidate,
            base_hash,
            parent_revision_id,
        }) => {
            preview.node_id = Some(node_id);
            preview.path = path;
            preview.base_content = None;
            preview.base_hash = base_hash;
            preview.base_revision_id = parent_revision_id;
            let (candidate, cut) = truncate_utf8(candidate, max_bytes as usize);
            preview.candidate_content = Some(candidate);
            preview.truncated |= cut;
        }
        Ok(PreparedTarget::Update {
            node_id,
            path,
            candidate,
            base_hash,
            parent_revision_id,
        }) => {
            preview.node_id = Some(node_id);
            preview.path = path;
            preview.base_content = preview.current_content.clone();
            preview.base_hash = base_hash;
            preview.base_revision_id = parent_revision_id;
            let (candidate, cut) = truncate_utf8(candidate, max_bytes as usize);
            preview.candidate_content = Some(candidate);
            preview.truncated |= cut;
        }
        Err(PrepError::Conflict {
            reason,
            expected_base,
            actual_hash,
        }) => {
            preview.conflict_reason = Some(reason);
            preview.base_hash = expected_base;
            preview.base_revision_id = first_target
                .and_then(|target| target.base_revision_id.clone())
                .or_else(|| preview.current_revision_id.clone());
            let base_hash = preview
                .base_hash
                .clone()
                .or_else(|| {
                    first_change.and_then(|change| match change {
                        Change::ReplaceNode { base_hash, .. } => base_hash.clone(),
                        _ => None,
                    })
                })
                .or_else(|| first_target.and_then(|target| target.base_content_hash.clone()));
            let (base_text, base_cut) = match base_hash.as_deref() {
                Some(hash) => match blobs.get(hash) {
                    Ok(bytes) => match String::from_utf8(bytes) {
                        Ok(text) => {
                            let (text, cut) = truncate_utf8(text, max_bytes as usize);
                            (Some(text), cut)
                        }
                        Err(_) => (None, false),
                    },
                    Err(_) => (None, false),
                },
                None => (None, false),
            };
            preview.truncated |= base_cut;
            preview.base_content = match base_text {
                Some(text) => Some(text),
                None => preview.current_content.clone(),
            };
            if let Change::WriteNode { content, .. } = &proposal.changes[0] {
                let (content, cut) = truncate_utf8(content.clone(), max_bytes as usize);
                preview.candidate_content = Some(content);
                preview.truncated |= cut;
            } else if let (Some(node), Some(base_text)) =
                (current_node.as_ref(), preview.base_content.as_deref())
            {
                match apply_changes(
                    state,
                    &space.space_id,
                    vault,
                    node,
                    base_text,
                    &proposal.changes,
                    now,
                )? {
                    Ok(candidate) => {
                        let (candidate, cut) = truncate_utf8(candidate, max_bytes as usize);
                        preview.candidate_content = Some(candidate);
                        preview.truncated |= cut;
                    }
                    Err(reason) => {
                        if preview.conflict_reason.is_none() {
                            preview.conflict_reason = Some(reason);
                        }
                    }
                }
            }
            if preview.current_content_hash.is_none() {
                preview.current_content_hash = actual_hash;
            }
        }
        Err(PrepError::Fatal(error)) => {
            preview.conflict_reason = Some(error.to_string());
            if let Some(Change::WriteNode { content, .. }) = proposal.changes.first() {
                let (content, cut) = truncate_utf8(content.clone(), max_bytes as usize);
                preview.candidate_content = Some(content);
                preview.truncated |= cut;
            }
        }
    }
    Ok(preview)
}

#[allow(clippy::too_many_arguments)]
pub fn recover_intents(
    state: &StateStore,
    vault: &Vault,
    blobs: &BlobStore,
    index: Option<&crate::index::SearchIndex>,
    conflicts_dir: &Path,
    space_id: &str,
    lease: &ScopeLease,
    now_unix: i64,
    now: &str,
) -> MindSpaceResult<RecoveryReport> {
    let scope = scope_key(space_id);
    if !state.validate_scope_lease(&scope, &lease.owner, lease.generation, now_unix)? {
        return Err(MindSpaceError::StaleLease(format!(
            "cannot recover intents without active scope lease {scope}"
        )));
    }
    let mut report = RecoveryReport::default();
    let intents = state.list_commit_intents(space_id, &["prepared", "exchanged", "critical"])?;
    for intent in intents {
        if intent.phase == "critical" {
            report.critical.push(intent.intent_id.clone());
            continue;
        }
        let payload: CommitPayload =
            serde_json::from_str(&intent.payload_json).map_err(|error| {
                MindSpaceError::StateDb(rusqlite::Error::InvalidParameterName(format!(
                    "corrupt commit intent payload {}: {error}",
                    intent.intent_id
                )))
            })?;
        let absolute = vault.absolute_for_node_path(&intent.target_path)?;
        let file_hash = match std::fs::symlink_metadata(&absolute) {
            Ok(metadata) if metadata.is_file() => exchange::hash_file_bounded(&absolute).ok(),
            Ok(_) => None,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(MindSpaceError::Io {
                    path: absolute,
                    source: error,
                });
            }
        };
        if file_hash.as_deref() == Some(intent.new_hash.as_str()) {
            let candidate_bytes = blobs.get(&intent.new_hash)?;
            let candidate_text = String::from_utf8(candidate_bytes).map_err(|_| {
                MindSpaceError::Blob(format!(
                    "candidate blob {} is not valid UTF-8",
                    intent.new_hash
                ))
            })?;
            let tx = state.begin_immediate()?;
            if !state.validate_scope_lease(&scope, &lease.owner, lease.generation, now_unix)? {
                return Err(MindSpaceError::StaleLease("recovery lease lost".to_owned()));
            }
            let (node, relations, content) = finalize_intent_tx(
                &tx,
                state,
                space_id,
                &intent,
                &payload,
                &candidate_text,
                now,
            )?;
            #[cfg(feature = "test-crash-barrier")]
            crate::memory_engine::test_barrier::hit("K30");
            tx.commit()?;
            if let Some(index) = index {
                let all_relations = state.list_relations(space_id)?;
                let wikilinks = parse_wikilinks(&content);
                if let Err(error) = crate::index::sync_single_node(
                    index,
                    space_id,
                    &node,
                    &content,
                    &wikilinks,
                    &all_relations,
                ) {
                    let _ = state.set_index_health(space_id, true, Some(&error.to_string()), now);
                }
            }
            let _ = relations;
            report.rolled_forward.push(intent.intent_id.clone());
            continue;
        }
        let is_base = match intent.base_hash.as_deref() {
            Some(base) => file_hash.as_deref() == Some(base),
            None => file_hash.is_none(),
        };
        if is_base {
            if let Some(temp) = &intent.temp_path {
                let _ = std::fs::remove_file(temp);
            }
            let mut aborted = intent.clone();
            aborted.phase = "aborted".to_owned();
            aborted.updated_at = now.to_owned();
            state.update_commit_intent(&aborted)?;
            if let Some(proposal_id) = &intent.proposal_id
                && let Some(mut proposal) = state.get_proposal(space_id, proposal_id)?
                && proposal.state == ProposalState::Approved
            {
                proposal.last_error =
                    Some("commit aborted before exchange; retry available".to_owned());
                proposal.updated_at = now.to_owned();
                state.update_proposal(&proposal)?;
            }
            report.aborted.push(intent.intent_id.clone());
            continue;
        }
        // External content or missing file: never overwrite it.
        if let Some(temp) = &intent.temp_path {
            let _ = std::fs::remove_file(temp);
        }
        let mut conflicted_intent = intent.clone();
        conflicted_intent.phase = "conflicted".to_owned();
        conflicted_intent.updated_at = now.to_owned();
        state.update_commit_intent(&conflicted_intent)?;
        let reason = if file_hash.is_none() && intent.base_hash.is_some() {
            "target file disappeared during commit"
        } else {
            "external content appeared at target during commit"
        };
        if let Some(proposal_id) = &intent.proposal_id
            && let Some(proposal) = state.get_proposal(space_id, proposal_id)?
        {
            if proposal.state == ProposalState::Approved {
                let _ = mark_proposal_conflicted(
                    state,
                    space_id,
                    &proposal,
                    reason,
                    intent.base_hash.as_deref(),
                    file_hash.as_deref(),
                    Some(&intent.intent_id),
                    now,
                )?;
            } else if proposal.state != ProposalState::Conflicted {
                let mut updated = proposal.clone();
                updated.last_error = Some(reason.to_owned());
                updated.updated_at = now.to_owned();
                let _ = state.update_proposal(&updated);
            }
        }
        write_conflict_evidence(
            conflicts_dir,
            blobs,
            &conflicted_intent,
            &serde_json::json!({
                "reason": reason,
                "expected_base": intent.base_hash,
                "actual_hash": file_hash,
                "new_hash": intent.new_hash,
            }),
        );
        report.conflicted.push(intent.intent_id.clone());
    }
    Ok(report)
}

#[cfg(test)]
mod crash_recovery_tests {
    use super::*;
    use crate::config::MindSpaceConfig;
    use crate::model::{EvidenceLevel, Source, SourceKind, SourceStatus, now_utc_rfc3339};
    use crate::service::{MindSpaceService, init_space};
    use tempfile::TempDir;

    struct Setup {
        dir: TempDir,
        config: MindSpaceConfig,
        service: MindSpaceService,
        node: crate::model::Node,
        proposal: Proposal,
        vault: Vault,
        blobs: BlobStore,
    }

    fn setup() -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let config = MindSpaceConfig::for_paths(dir.path().join("vault"), dir.path().join("state"));
        let space = init_space(&config, "Crash", crate::model::SpaceKind::Personal).unwrap();
        let home = config.vault_path.join("Home.md");
        if home.exists() {
            std::fs::remove_file(home).unwrap();
        }
        let file = config.vault_path.join("03-知识/crash.md");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "# Crash\n\nbase body\n").unwrap();
        let service = MindSpaceService::open_existing(&config, Some(&space.space_id)).unwrap();
        service.reconcile().unwrap();
        let node = service.get_node("03-知识/crash.md").unwrap();
        let source_id = new_id("src").unwrap();
        service
            .state()
            .insert_source(&Source {
                schema_version: 1,
                source_id: source_id.clone(),
                space_id: space.space_id.clone(),
                kind: SourceKind::UserNote,
                locator: serde_json::json!({"note": "crash test"}),
                content_hash: Some(hash_bytes(b"evidence")),
                artifact_ref: None,
                captured_at: now_utc_rfc3339(),
                evidence_level: EvidenceLevel::Observed,
                verification_note: None,
                status: SourceStatus::Active,
            })
            .unwrap();
        let draft = ProposalDraft {
            kind: ProposalKind::UpdateNode,
            origin: ProposalOrigin {
                actor: "dream".to_owned(),
                operation_id: None,
                session_id: None,
                model: None,
            },
            risk: ProposalRisk::RequiresApproval,
            base_targets: vec![BaseTarget {
                node_id: Some(node.node_id.clone()),
                path: Some(node.path.clone()),
                base_revision_id: Some(node.current_revision_id.clone()),
                base_content_hash: Some(node.content_hash.clone()),
            }],
            changes: vec![Change::PatchNode {
                node_id: node.node_id.clone(),
                base_revision: Some(node.current_revision_id.clone()),
                old_text: "base body".to_owned(),
                new_text: "candidate body".to_owned(),
            }],
            evidence_observation_ids: Vec::new(),
            source_ids: vec![source_id.clone()],
            supersedes: None,
        };
        let now = now_utc_rfc3339();
        let proposal =
            create_proposal(service.state(), &space.space_id, draft, &now, false).unwrap();
        let approved = decide_proposal(
            service.state(),
            &space.space_id,
            &proposal.proposal_id,
            &proposal.content_hash,
            DecisionAction::Approve,
            "usr_local",
            None,
            &now,
        )
        .unwrap();
        let vault = Vault::new(
            config.vault_path.clone(),
            config.max_markdown_bytes,
            config.max_scan_files,
            config.max_scan_entries,
            config.ignore_dirs.clone(),
        );
        let blobs = BlobStore::new(&config.revisions_dir());
        Setup {
            dir,
            config,
            service,
            node,
            proposal: approved,
            vault,
            blobs,
        }
    }

    fn prepare_intent(
        setup: &Setup,
        now: &str,
    ) -> (
        CommitIntent,
        CommitPayload,
        crate::exchange::PreparedCandidate,
        String,
    ) {
        let space = setup.service.space().clone();
        let prepared_target = match prepare_target(
            setup.service.state(),
            &space,
            &setup.vault,
            &setup.blobs,
            &setup.proposal,
            setup.config.max_markdown_bytes,
            now,
        ) {
            Ok(target) => target,
            Err(PrepError::Conflict { reason, .. }) => panic!("unexpected conflict: {reason}"),
            Err(PrepError::Fatal(error)) => panic!("unexpected fatal: {error}"),
        };
        let (node_id, path, candidate, base_hash, parent) = match prepared_target {
            PreparedTarget::Create {
                node_id,
                path,
                candidate,
                base_hash,
                parent_revision_id,
            }
            | PreparedTarget::Update {
                node_id,
                path,
                candidate,
                base_hash,
                parent_revision_id,
            } => (node_id, path, candidate, base_hash, parent_revision_id),
        };
        let revision_id = new_id("rev").unwrap();
        let intent_id = new_id("op").unwrap();
        let payload = CommitPayload {
            node_id,
            path: path.clone(),
            revision_id,
            parent_revision_id: parent,
            author: author_for_proposal(&setup.proposal, &space.principal_id),
            reason: RevisionReason::ProposalApplied,
            source_ids: setup.proposal.source_ids.clone(),
            created_at: now.to_owned(),
        };
        let new_hash = hash_bytes(candidate.as_bytes());
        setup.blobs.put_if_absent(candidate.as_bytes()).unwrap();
        let absolute = setup.vault.absolute_for_node_path(&path).unwrap();
        let prepared = exchange::prepare_candidate(&absolute, candidate.as_bytes()).unwrap();
        let intent = CommitIntent {
            intent_id,
            space_id: space.space_id.clone(),
            proposal_id: Some(setup.proposal.proposal_id.clone()),
            node_id: Some(payload.node_id.clone()),
            target_path: path,
            base_hash,
            new_hash,
            candidate_blob: BlobStore::blob_ref(&hash_bytes(candidate.as_bytes())),
            temp_path: Some(prepared.temp_path.to_string_lossy().into_owned()),
            lease_generation: 0,
            phase: "prepared".to_owned(),
            payload_json: serde_json::to_string(&payload).unwrap(),
            created_at: now.to_owned(),
            updated_at: now.to_owned(),
        };
        setup.service.state().insert_commit_intent(&intent).unwrap();
        (intent, payload, prepared, candidate)
    }

    fn acquire_lease(setup: &Setup) -> ScopeLease {
        let scope = scope_key(&setup.service.space().space_id);
        setup
            .service
            .state()
            .acquire_scope_lease(
                &scope,
                &format!("{}-test", std::process::id()),
                chrono::Utc::now().timestamp(),
                Duration::from_secs(30),
            )
            .unwrap()
    }

    #[test]
    fn prepared_intent_before_exchange_aborts_and_retry_succeeds() {
        let setup = setup();
        let now = now_utc_rfc3339();
        let (intent, _payload, prepared, _candidate) = prepare_intent(&setup, &now);
        let lease = acquire_lease(&setup);
        let report = recover_intents(
            setup.service.state(),
            &setup.vault,
            &setup.blobs,
            None,
            &setup.config.conflicts_dir(),
            &setup.service.space().space_id,
            &lease,
            chrono::Utc::now().timestamp(),
            &now,
        )
        .unwrap();
        assert_eq!(report.aborted, vec![intent.intent_id.clone()]);
        assert!(!prepared.temp_path.exists());
        let proposal = setup
            .service
            .state()
            .get_proposal(&setup.service.space().space_id, &setup.proposal.proposal_id)
            .unwrap()
            .unwrap();
        assert_eq!(proposal.state, ProposalState::Approved);
        setup
            .service
            .state()
            .release_scope_lease(&lease.scope_key, &lease.owner, lease.generation)
            .unwrap();
        let outcome = setup
            .service
            .commit_proposal(&setup.proposal.proposal_id)
            .unwrap();
        assert!(
            matches!(outcome, CommitOutcome::Applied { .. }),
            "{outcome:?}"
        );
        assert!(
            std::fs::read_to_string(setup.config.vault_path.join("03-知识/crash.md"))
                .unwrap()
                .contains("candidate body")
        );
    }

    #[test]
    fn exchanged_intent_rolls_forward_on_recovery() {
        let setup = setup();
        let now = now_utc_rfc3339();
        let (intent, payload, prepared, candidate) = prepare_intent(&setup, &now);
        let absolute = setup
            .vault
            .absolute_for_node_path(&intent.target_path)
            .unwrap();
        let outcome =
            exchange::write_prepared(&absolute, intent.base_hash.as_deref(), &prepared).unwrap();
        assert!(matches!(outcome, exchange::WriteOutcome::Applied { .. }));
        // Simulate the crash: exchange happened, state finalize never ran.
        assert_eq!(std::fs::read_to_string(&absolute).unwrap(), candidate);
        let lease = acquire_lease(&setup);
        let report = recover_intents(
            setup.service.state(),
            &setup.vault,
            &setup.blobs,
            None,
            &setup.config.conflicts_dir(),
            &setup.service.space().space_id,
            &lease,
            chrono::Utc::now().timestamp(),
            &now,
        )
        .unwrap();
        assert_eq!(report.rolled_forward, vec![intent.intent_id.clone()]);
        let proposal = setup
            .service
            .state()
            .get_proposal(&setup.service.space().space_id, &setup.proposal.proposal_id)
            .unwrap()
            .unwrap();
        assert_eq!(proposal.state, ProposalState::Applied);
        let revision = setup
            .service
            .state()
            .get_revision(&setup.service.space().space_id, &payload.revision_id)
            .unwrap()
            .expect("recovered revision");
        assert_eq!(
            revision.parent_revision_id,
            Some(setup.node.current_revision_id.clone())
        );
        let updated = setup.service.get_node(&setup.node.node_id).unwrap();
        assert_eq!(updated.current_revision_id, payload.revision_id);
        let intent_row = setup
            .service
            .state()
            .get_commit_intent(&intent.intent_id)
            .unwrap()
            .unwrap();
        assert_eq!(intent_row.phase, "published");
    }

    #[test]
    fn external_content_during_intent_becomes_conflicted_without_overwrite() {
        let setup = setup();
        let now = now_utc_rfc3339();
        let (intent, _payload, prepared, _candidate) = prepare_intent(&setup, &now);
        let absolute = setup
            .vault
            .absolute_for_node_path(&intent.target_path)
            .unwrap();
        let external = "# Crash\n\nuser edited during commit\n";
        std::fs::write(&absolute, external).unwrap();
        let lease = acquire_lease(&setup);
        let report = recover_intents(
            setup.service.state(),
            &setup.vault,
            &setup.blobs,
            None,
            &setup.config.conflicts_dir(),
            &setup.service.space().space_id,
            &lease,
            chrono::Utc::now().timestamp(),
            &now,
        )
        .unwrap();
        assert_eq!(report.conflicted, vec![intent.intent_id.clone()]);
        assert_eq!(std::fs::read_to_string(&absolute).unwrap(), external);
        let proposal = setup
            .service
            .state()
            .get_proposal(&setup.service.space().space_id, &setup.proposal.proposal_id)
            .unwrap()
            .unwrap();
        assert_eq!(proposal.state, ProposalState::Conflicted);
        assert!(
            setup
                .service
                .state()
                .list_revisions_for_node(&setup.service.space().space_id, &setup.node.node_id)
                .unwrap()
                .len()
                == 1
        );
        assert!(
            setup
                .config
                .conflicts_dir()
                .join(format!("{}.json", intent.intent_id))
                .is_file()
        );
        assert!(!prepared.temp_path.exists());
        let _ = setup.dir;
    }
}

#[cfg(test)]
mod suppression_key_tests {
    use super::*;

    fn rendered(created: &str, updated: &str, body: &str) -> String {
        format!(
            "---\nmkp_version: 1\nmkp_space: sp_test\nmkp_node: nd_test\nmkp_type: note\n\
             mkp_title: Rejected topic\nmkp_status: draft\nmkp_created: {created}\n\
             mkp_updated: {updated}\n---\n# Rejected topic\n\n{body}\n"
        )
    }

    fn create_draft(content: &str) -> ProposalDraft {
        ProposalDraft {
            kind: ProposalKind::CreateNode,
            origin: ProposalOrigin {
                actor: "dream".to_owned(),
                operation_id: None,
                session_id: None,
                model: None,
            },
            risk: ProposalRisk::RequiresApproval,
            base_targets: vec![BaseTarget {
                node_id: Some("nd_test".to_owned()),
                path: Some("03-\u{77e5}\u{8bc6}/rejected-topic.md".to_owned()),
                base_revision_id: None,
                base_content_hash: None,
            }],
            changes: vec![Change::WriteNode {
                node_id: Some("nd_test".to_owned()),
                path: "03-\u{77e5}\u{8bc6}/rejected-topic.md".to_owned(),
                content: content.to_owned(),
                base_hash: None,
            }],
            evidence_observation_ids: vec!["obs_test".to_owned()],
            source_ids: Vec::new(),
            supersedes: None,
        }
    }

    #[test]
    fn create_node_suppression_key_ignores_host_owned_timestamps() {
        let first = create_draft(&rendered(
            "2026-01-01T00:00:00Z",
            "2026-01-01T00:00:00Z",
            "A durable statement.",
        ));
        let later = create_draft(&rendered(
            "2026-01-01T00:00:01Z",
            "2026-01-01T00:00:02Z",
            "A durable statement.",
        ));
        assert_eq!(
            compute_suppression_key("sp_test", &first).unwrap(),
            compute_suppression_key("sp_test", &later).unwrap(),
            "host timestamps must not change the rejected-change fingerprint"
        );

        let edited = create_draft(&rendered(
            "2026-01-01T00:00:01Z",
            "2026-01-01T00:00:01Z",
            "A different statement.",
        ));
        assert_ne!(
            compute_suppression_key("sp_test", &first).unwrap(),
            compute_suppression_key("sp_test", &edited).unwrap(),
            "content changes must still change the fingerprint"
        );
        let other_meta = create_draft(
            &rendered(
                "2026-01-01T00:00:00Z",
                "2026-01-01T00:00:00Z",
                "A durable statement.",
            )
            .replace("mkp_status: draft", "mkp_status: active"),
        );
        assert_ne!(
            compute_suppression_key("sp_test", &first).unwrap(),
            compute_suppression_key("sp_test", &other_meta).unwrap(),
            "non-timestamp frontmatter must remain significant"
        );
    }
}
