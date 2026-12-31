//! Promote confirmed memory notes into a formal knowledge document.
//!
//! The knowledge note lives outside `06-Memory/` and is created through the
//! normal user-note commit authority. `derived_from` relations on the knowledge
//! note record provenance in Markdown, and the source memory notes become
//! `archived` so the same fact is not active in two places at once.

use std::collections::BTreeSet;

use crate::error::{MindSpaceError, MindSpaceResult};
use crate::ids::deterministic_id;
use crate::memory::{
    MemoryActor, actor_may_write_scope, node_memory_info, resolve_memory_node,
    transition_memory_note,
};
use crate::model::{
    BaseTarget, Change, Node, NodeStatus, Proposal, ProposalKind, ProposalOrigin, ProposalRisk,
    ProposalState, RelationStatus, RelationType, validate_markdown_path,
};
use crate::proposal::ProposalDraft;
use crate::service::MindSpaceService;
use crate::user::{UserNoteDraft, create_user_note};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct KnowledgePromotionOutcome {
    pub status: String,
    pub knowledge_node_id: String,
    pub knowledge_path: String,
    pub archived_memory_notes: Vec<String>,
    pub relation_ids: Vec<String>,
}

fn add_derived_from_relation(
    service: &MindSpaceService,
    knowledge: &Node,
    source: &Node,
    actor: &MemoryActor,
    now: &str,
) -> MindSpaceResult<String> {
    let space_id = service.space().space_id.clone();
    let existing = service.state().list_relations(&space_id)?;
    if let Some(relation) = existing.iter().find(|relation| {
        relation.from_node_id == knowledge.node_id
            && relation.to_node_id == source.node_id
            && relation.relation_type == RelationType::DerivedFrom
            && relation.status == RelationStatus::Active
    }) {
        return Ok(relation.relation_id.clone());
    }
    let source_ids = if !knowledge.source_ids.is_empty() {
        knowledge.source_ids.clone()
    } else {
        source.source_ids.clone()
    };
    if source_ids.is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "promotion requires a source id for provenance".to_owned(),
        ));
    }
    let draft = ProposalDraft {
        kind: ProposalKind::CreateRelation,
        origin: ProposalOrigin {
            actor: actor.actor.clone(),
            operation_id: None,
            session_id: actor.session_id.clone(),
            model: actor.model.clone(),
        },
        risk: ProposalRisk::LowAuto,
        base_targets: vec![BaseTarget {
            node_id: Some(knowledge.node_id.clone()),
            path: Some(knowledge.path.clone()),
            base_revision_id: Some(knowledge.current_revision_id.clone()),
            base_content_hash: Some(knowledge.content_hash.clone()),
        }],
        changes: vec![Change::AddRelation {
            relation_id: None,
            from: knowledge.node_id.clone(),
            to: source.node_id.clone(),
            relation_type: RelationType::DerivedFrom,
            target_space_id: None,
            sources: source_ids.clone(),
        }],
        evidence_observation_ids: Vec::new(),
        source_ids,
        supersedes: None,
    };
    let proposal = crate::proposal::create_proposal(service.state(), &space_id, draft, now, false)?;
    match service.commit_proposal(&proposal.proposal_id)? {
        crate::proposal::CommitOutcome::Applied { .. }
        | crate::proposal::CommitOutcome::AlreadyApplied { .. } => {
            let relations = service.state().list_relations(&space_id)?;
            relations
                .into_iter()
                .find(|relation| {
                    relation.from_node_id == knowledge.node_id
                        && relation.to_node_id == source.node_id
                        && relation.relation_type == RelationType::DerivedFrom
                })
                .map(|relation| relation.relation_id)
                .ok_or_else(|| {
                    MindSpaceError::Conflict("derived_from relation was not persisted".to_owned())
                })
        }
        crate::proposal::CommitOutcome::Conflicted { proposal, .. } => {
            Err(MindSpaceError::Conflict(
                proposal
                    .last_error
                    .unwrap_or_else(|| "derived_from relation commit conflict".to_owned()),
            ))
        }
    }
}

fn archive_sources(
    service: &MindSpaceService,
    nodes: &[Node],
    actor: &MemoryActor,
    now: &str,
) -> MindSpaceResult<Vec<String>> {
    let mut archived = Vec::new();
    for node in nodes {
        let current = service
            .state()
            .get_node(&service.space().space_id, &node.node_id)?
            .ok_or_else(|| MindSpaceError::NotFound(format!("memory node {}", node.node_id)))?;
        if current.status == NodeStatus::Archived {
            archived.push(current.node_id);
            continue;
        }
        let outcome = transition_memory_note(
            service,
            &current.node_id,
            None,
            NodeStatus::Archived,
            actor,
            now,
        )?;
        if outcome.status == "conflict" {
            return Err(MindSpaceError::Conflict(
                outcome
                    .reason
                    .unwrap_or_else(|| "memory note changed concurrently".to_owned()),
            ));
        }
        archived.push(current.node_id);
    }
    Ok(archived)
}

/// Promote one or more memory notes into a knowledge note.
///
/// The knowledge note is created through the user-note commit authority with
/// `derived_from` relations pointing at the source memory notes. The sources
/// become `archived` so only the knowledge document remains current. Repeating
/// the same promotion is idempotent when the existing knowledge note already
/// links every source; a different existing note at the same path conflicts.
#[allow(clippy::too_many_arguments)]
pub fn promote_memory_notes(
    service: &MindSpaceService,
    references: &[String],
    directory: &str,
    title: &str,
    body: &str,
    actor: &MemoryActor,
    session_id: Option<&str>,
    now: &str,
) -> MindSpaceResult<KnowledgePromotionOutcome> {
    if references.is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "promotion requires at least one memory note".to_owned(),
        ));
    }
    let space_id = service.space().space_id.clone();
    let mut nodes = Vec::new();
    let mut seen = BTreeSet::new();
    for reference in references {
        let node = resolve_memory_node(service, reference)?;
        if !seen.insert(node.node_id.clone()) {
            continue;
        }
        let info = node_memory_info(&node).ok_or_else(|| {
            MindSpaceError::InvalidModel(format!("{reference} is not a memory note"))
        })?;
        if !actor_may_write_scope(&actor.actor, &info.scope) {
            return Err(MindSpaceError::Forbidden(format!(
                "actor {} may not promote memory scope {}",
                actor.actor,
                info.scope.as_str()
            )));
        }
        if node.status == NodeStatus::Deleted {
            return Err(MindSpaceError::NotFound(format!(
                "memory node {reference} is deleted"
            )));
        }
        nodes.push(node);
    }
    if nodes.is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "promotion requires at least one memory note".to_owned(),
        ));
    }

    let principal = service.space().principal_id.clone();
    let draft = UserNoteDraft {
        directory: Some(directory.to_owned()),
        filename: None,
        title: title.to_owned(),
        content: body.to_owned(),
    };
    let created = create_user_note(service, draft, &principal, session_id, now)?;
    if created.is_conflicted() {
        // Idempotent retry: the existing knowledge note must already carry
        // provenance for every source memory note.
        let Some(existing_id) = created.node_id.as_deref() else {
            return Err(MindSpaceError::Conflict(
                created
                    .reason
                    .unwrap_or_else(|| "target path already exists".to_owned()),
            ));
        };
        let existing = service.get_node(existing_id)?;
        let relations = service.state().list_relations(&space_id)?;
        let linked: Vec<&str> = nodes
            .iter()
            .filter_map(|source| {
                relations
                    .iter()
                    .find(|relation| {
                        relation.from_node_id == existing.node_id
                            && relation.to_node_id == source.node_id
                            && relation.relation_type == RelationType::DerivedFrom
                            && relation.status == RelationStatus::Active
                    })
                    .map(|relation| relation.relation_id.as_str())
            })
            .collect();
        if linked.len() != nodes.len() {
            return Err(MindSpaceError::Conflict(
                created
                    .reason
                    .unwrap_or_else(|| "target path already exists".to_owned()),
            ));
        }
        let archived = archive_sources(service, &nodes, actor, now)?;
        return Ok(KnowledgePromotionOutcome {
            status: "unchanged".to_owned(),
            knowledge_node_id: existing.node_id,
            knowledge_path: existing.path,
            archived_memory_notes: archived,
            relation_ids: linked.into_iter().map(str::to_owned).collect(),
        });
    }
    if !created.is_applied() {
        return Err(MindSpaceError::Conflict(
            created
                .reason
                .unwrap_or_else(|| "knowledge note was not created".to_owned()),
        ));
    }
    let knowledge_node_id = created
        .node_id
        .clone()
        .ok_or_else(|| MindSpaceError::Conflict("knowledge note has no node id".to_owned()))?;
    let mut relation_ids = Vec::new();
    for source in &nodes {
        // Each relation commit advances the knowledge node's revision, so
        // re-read the current node before basing the next proposal on it.
        let knowledge = service.get_node(&knowledge_node_id)?;
        relation_ids.push(add_derived_from_relation(
            service, &knowledge, source, actor, now,
        )?);
    }
    let archived = archive_sources(service, &nodes, actor, now)?;
    let knowledge = service.get_node(&knowledge_node_id)?;
    Ok(KnowledgePromotionOutcome {
        status: "applied".to_owned(),
        knowledge_node_id,
        knowledge_path: knowledge.path,
        archived_memory_notes: archived,
        relation_ids,
    })
}

/// Create a *pending* knowledge-promotion proposal suggested by Dream or a
/// reviewer. The model never creates knowledge directly: the user reviews,
/// edits and commits the proposal through the canonical MindSpace proposal
/// path. The knowledge Markdown carries `derived_from` relations to every
/// source memory note; accepting the proposal archives those sources so the
/// same fact never remains active in two places.
///
/// Returning `Ok(None)` means the suggestion was skipped because the target
/// path already exists or an open proposal already targets it (repeat
/// suggestion suppression). A rejected proposal for the same content is
/// suppressed by the shared proposal suppression key; changed content yields a
/// new key and is evaluated again.
pub fn propose_memory_promotion(
    service: &MindSpaceService,
    references: &[String],
    directory: &str,
    title: &str,
    body: &str,
    actor: &MemoryActor,
    now: &str,
) -> MindSpaceResult<Option<Proposal>> {
    if references.is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "promotion suggestion requires at least one memory note".to_owned(),
        ));
    }
    let title = title.trim();
    if title.is_empty() || title.chars().count() > 200 {
        return Err(MindSpaceError::InvalidModel(
            "promotion suggestion title must be 1..=200 characters".to_owned(),
        ));
    }
    let body = body.trim();
    if body.is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "promotion suggestion body must not be empty".to_owned(),
        ));
    }
    let directory = directory.trim_matches('/');
    if directory.is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "promotion suggestion directory must not be empty".to_owned(),
        ));
    }
    let space_id = service.space().space_id.clone();
    let mut nodes = Vec::new();
    let mut seen = BTreeSet::new();
    for reference in references {
        let node = resolve_memory_node(service, reference)?;
        if !seen.insert(node.node_id.clone()) {
            continue;
        }
        let info = node_memory_info(&node).ok_or_else(|| {
            MindSpaceError::InvalidModel(format!("{reference} is not a memory note"))
        })?;
        if !actor_may_write_scope(&actor.actor, &info.scope) {
            return Err(MindSpaceError::Forbidden(format!(
                "actor {} may not promote memory scope {}",
                actor.actor,
                info.scope.as_str()
            )));
        }
        if node.status == NodeStatus::Deleted {
            return Err(MindSpaceError::NotFound(format!(
                "memory node {reference} is deleted"
            )));
        }
        nodes.push(node);
    }
    if nodes.is_empty() {
        return Err(MindSpaceError::InvalidModel(
            "promotion suggestion requires at least one memory note".to_owned(),
        ));
    }
    // The proposal needs real sources as evidence. Notes without one cannot be
    // proposed safely (the caller falls back to explicit user promotion).
    let mut source_ids: Vec<String> = Vec::new();
    for node in &nodes {
        for id in &node.source_ids {
            if !source_ids.contains(id) {
                source_ids.push(id.clone());
            }
        }
    }
    if source_ids.is_empty() {
        return Err(MindSpaceError::Unsupported(
            "memory note has no source provenance for a promotion suggestion".to_owned(),
        ));
    }
    let filename: String = title
        .chars()
        .map(|character| {
            if character.is_control()
                || matches!(
                    character,
                    '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
                )
            {
                ' '
            } else {
                character
            }
        })
        .collect::<String>()
        .trim()
        .trim_end_matches('.')
        .to_owned();
    if filename.is_empty() || filename.chars().count() > 64 {
        return Err(MindSpaceError::InvalidModel(
            "promotion suggestion title is not a safe filename".to_owned(),
        ));
    }
    let path = format!("{directory}/{filename}.md");
    validate_markdown_path(&path)?;
    if service
        .state()
        .get_node_by_path(&space_id, &path)?
        .is_some()
    {
        return Ok(None);
    }
    // An open proposal already targeting the same path suppresses repeats.
    let proposals = service.state().list_proposals(&space_id, None)?;
    let duplicate = proposals.iter().any(|proposal| {
        matches!(
            proposal.state,
            ProposalState::Pending | ProposalState::Approved
        ) && proposal.changes.iter().any(
            |change| matches!(change, Change::WriteNode { path: target, .. } if target == &path),
        )
    });
    if duplicate {
        return Ok(None);
    }
    // Stable ids keep identical retries byte-identical so the shared proposal
    // suppression key recognizes a rejected suggestion; changed content still
    // changes the suppression content hash and is evaluated again.
    let node_id = deterministic_id(
        "nd",
        "promotion-suggestion-v1",
        format!("{space_id}\0{path}").as_bytes(),
    )
    .map_err(|error| MindSpaceError::InvalidModel(error.to_string()))?;
    let relation_entries = nodes
        .iter()
        .map(|node| {
            let relation_id = deterministic_id(
                "rel",
                "promotion-suggestion-v1",
                format!("{space_id}\0{node_id}\0{}", node.node_id).as_bytes(),
            )
            .map_err(|error| MindSpaceError::InvalidModel(error.to_string()))?;
            Ok(format!(
                "  - id: {relation_id}\n    type: derived_from\n    target: {}\n    status: active\n    sources:\n{}",
                node.node_id,
                node.source_ids
                    .iter()
                    .map(|source| format!("      - {source}\n"))
                    .collect::<String>()
            ))
        })
        .collect::<MindSpaceResult<Vec<_>>>()?;
    let title_yaml = serde_yaml::to_string(&title)
        .map_err(|error| MindSpaceError::InvalidModel(format!("title encode: {error}")))?
        .trim_end()
        .to_owned();
    let content = format!(
        "---\nmkp_version: 1\nmkp_space: {space_id}\nmkp_node: {node_id}\nmkp_title: {title_yaml}\n\
         mkp_type: knowledge\nmkp_status: active\nmkp_created: {now}\nmkp_updated: {now}\n\
         mkp_relations:\n{}\n---\n# {title}\n\n{body}\n",
        relation_entries.join("\n")
    );
    crate::secret::ensure_no_secret(&content)
        .map_err(|detection| MindSpaceError::SecretDetected(detection.to_string()))?;
    crate::markdown::parse_document(&content)?;
    let draft = ProposalDraft {
        kind: ProposalKind::CreateNode,
        origin: ProposalOrigin {
            actor: actor.actor.clone(),
            operation_id: None,
            session_id: actor.session_id.clone(),
            model: actor.model.clone(),
        },
        risk: ProposalRisk::RequiresApproval,
        base_targets: Vec::new(),
        changes: vec![Change::WriteNode {
            node_id: Some(node_id),
            path,
            content,
            base_hash: None,
        }],
        evidence_observation_ids: Vec::new(),
        source_ids,
        supersedes: None,
    };
    let proposal = crate::proposal::create_proposal(service.state(), &space_id, draft, now, false)?;
    Ok(Some(proposal))
}

// Coordination only: proposal ID -> source ID -> expected revision. Authority
// still comes from the approved proposal, its published revision and the ACL.
type PendingArchives =
    std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>;

fn archive_key(space_id: &str) -> String {
    format!("promotion_archives.{space_id}")
}

fn pending_archives(state: &crate::StateStore, space_id: &str) -> MindSpaceResult<PendingArchives> {
    Ok(state
        .get_meta(&archive_key(space_id))?
        .map(|v| serde_json::from_str(&v))
        .transpose()?
        .unwrap_or_default())
}

// Runs in the same SQLite transaction that publishes the knowledge revision.
// A Markdown link introduced later must never cause an archive on restart.
pub(crate) fn stage_source_archives(
    state: &crate::StateStore,
    proposal: &Proposal,
    node: &Node,
    relations: &[crate::model::Relation],
) -> MindSpaceResult<()> {
    if proposal.kind != ProposalKind::CreateNode
        || node.node_type != "knowledge"
        || node.path.starts_with("06-Memory/")
        || proposal.risk != ProposalRisk::RequiresApproval
        || !proposal.decision.as_ref().is_some_and(|d| {
            d.action == crate::model::DecisionAction::Approve
                && d.content_hash == proposal.content_hash
        })
    {
        return Ok(());
    }
    let mut versions = std::collections::BTreeMap::new();
    for rel in relations {
        if rel.relation_type != RelationType::DerivedFrom
            || rel.status != RelationStatus::Active
            || rel
                .target_space_id
                .as_deref()
                .is_some_and(|id| id != node.space_id)
        {
            continue;
        }
        if let Some(source) = state.get_node(&node.space_id, &rel.to_node_id)?
            && node_memory_info(&source).is_some()
            && source.status == NodeStatus::Active
        {
            versions.insert(source.node_id, source.current_revision_id);
        }
    }
    if !versions.is_empty() {
        let mut pending = pending_archives(state, &node.space_id)?;
        pending.insert(proposal.proposal_id.clone(), versions);
        state.set_meta(
            &archive_key(&node.space_id),
            &serde_json::to_string(&pending)?,
        )?;
    }
    Ok(())
}

fn clear_archive(service: &MindSpaceService, proposal_id: &str) -> MindSpaceResult<()> {
    let state = service.state();
    let space = &service.space().space_id;
    let tx = state.begin_immediate()?;
    let mut pending = pending_archives(state, space)?;
    pending.remove(proposal_id);
    state.set_meta(&archive_key(space), &serde_json::to_string(&pending)?)?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn recover_source_archives(service: &MindSpaceService) -> MindSpaceResult<()> {
    let space = &service.space().space_id;
    for id in pending_archives(service.state(), space)?.keys() {
        let Some(proposal) = service.state().get_proposal(space, id)? else {
            clear_archive(service, id)?;
            continue;
        };
        if proposal.state != ProposalState::Applied {
            clear_archive(service, id)?;
            continue;
        }
        archive_sources_for_applied_knowledge(service, &proposal)?;
    }
    Ok(())
}

/// After a user commits a knowledge document that carries `derived_from`
/// relations to memory notes, archive those source memory notes so the fact
/// is not active in two authoritative places at once. Runs only for applied
/// `CreateNode` proposals outside `06-Memory/`; failures are recorded as an
/// audit entry instead of being swallowed silently.
pub fn archive_sources_for_applied_knowledge(
    service: &MindSpaceService,
    proposal: &Proposal,
) -> MindSpaceResult<Vec<String>> {
    if proposal.kind != ProposalKind::CreateNode {
        return Ok(Vec::new());
    }
    let Some(Change::WriteNode { path, node_id, .. }) = proposal.changes.first() else {
        return Ok(Vec::new());
    };
    if path.starts_with("06-Memory/") {
        return Ok(Vec::new());
    }
    let Some(node_id) = node_id.as_deref() else {
        return Ok(Vec::new());
    };
    let space_id = service.space().space_id.clone();
    let versions = pending_archives(service.state(), &space_id)?.remove(&proposal.proposal_id);
    let mut retry_pending = false;
    if proposal.risk == ProposalRisk::RequiresApproval {
        let Some(decision) = &proposal.decision else {
            return Ok(Vec::new());
        };
        if versions.is_none()
            || proposal.state != ProposalState::Applied
            || decision.action != crate::model::DecisionAction::Approve
            || decision.content_hash != proposal.content_hash
            || decision.actor_principal != service.principal_id()
            || !service.checked_access("write", Some(path))?
        {
            return Ok(Vec::new());
        }
        let current = service.state().get_node(&space_id, node_id)?;
        if !current.as_ref().is_some_and(|node| {
            node.status == NodeStatus::Active
                && node.path == *path
                && proposal
                    .commit
                    .as_ref()
                    .is_some_and(|commit| commit.revision_ids.contains(&node.current_revision_id))
        }) || service.vault().file_hash(path)? != current.map(|node| node.content_hash)
        {
            clear_archive(service, &proposal.proposal_id)?;
            return Ok(Vec::new());
        }
    }
    let relations = service.state().list_relations(&space_id)?;
    let actor = MemoryActor::user();
    let now = crate::model::now_utc_rfc3339();
    let mut archived = Vec::new();
    for relation in relations {
        if relation.from_node_id != node_id
            || relation.relation_type != RelationType::DerivedFrom
            || relation.status != RelationStatus::Active
        {
            continue;
        }
        let Some(target) = service.state().get_node(&space_id, &relation.to_node_id)? else {
            continue;
        };
        let Some(_info) = node_memory_info(&target) else {
            continue;
        };
        if target.status == NodeStatus::Archived
            || target.status == NodeStatus::Deleted
            || relation
                .target_space_id
                .as_deref()
                .is_some_and(|id| id != space_id)
        {
            continue;
        }
        if let Some(snapshot) = versions.as_ref()
            && (snapshot.get(&target.node_id) != Some(&target.current_revision_id)
                || !service.checked_access("write", Some(&target.path))?
                || service.vault().file_hash(&target.path)?.as_ref() != Some(&target.content_hash))
        {
            let detail = serde_json::json!({
                "proposal_id": proposal.proposal_id, "status": "changed_or_revoked"
            });
            service.state().record_audit(
                Some(&space_id),
                Some("promotion"),
                "archive_source_skipped",
                Some("node"),
                Some(&target.node_id),
                Some(&detail),
                &now,
            )?;
            continue;
        }
        match transition_memory_note(
            service,
            &target.node_id,
            Some(&target.current_revision_id),
            NodeStatus::Archived,
            &actor,
            &now,
        ) {
            Ok(outcome) if outcome.status == "applied" => archived.push(target.node_id),
            Ok(outcome) => {
                let _ = service.state().record_audit(
                    Some(&space_id),
                    Some("promotion"),
                    "archive_source_skipped",
                    Some("node"),
                    Some(&target.node_id),
                    Some(&serde_json::json!({"proposal_id": proposal.proposal_id, "status": outcome.status})),
                    &now,
                );
            }
            Err(error) => {
                // Keep the checkpoint on transient failure. Successfully
                // archived nodes are skipped on the next pass.
                retry_pending = true;
                let _ = service.state().record_audit(
                    Some(&space_id),
                    Some("promotion"),
                    "archive_source_failed",
                    Some("node"),
                    Some(&target.node_id),
                    Some(&serde_json::json!({"proposal_id": proposal.proposal_id, "error": error.to_string()})),
                    &now,
                );
            }
        }
    }
    if versions.is_some() && !retry_pending {
        clear_archive(service, &proposal.proposal_id)?;
    }
    Ok(archived)
}
