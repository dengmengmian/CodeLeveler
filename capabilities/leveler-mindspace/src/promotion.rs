//! Promote confirmed memory notes into a formal knowledge document.
//!
//! The knowledge note lives outside `06-Memory/` and is created through the
//! normal user-note commit authority. `derived_from` relations on the knowledge
//! note record provenance in Markdown, and the source memory notes become
//! `archived` so the same fact is not active in two places at once.

use std::collections::BTreeSet;

use crate::error::{MindSpaceError, MindSpaceResult};
use crate::memory::{
    MemoryActor, actor_may_write_scope, node_memory_info, resolve_memory_node,
    transition_memory_note,
};
use crate::model::{
    BaseTarget, Change, Node, NodeStatus, ProposalKind, ProposalOrigin, ProposalRisk,
    RelationStatus, RelationType,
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
