//! Host-side bounded projections for the typed MindSpace protocol.
//!
//! These functions read authoritative state/Vault/index data and return wire
//! DTOs. They never mutate the Vault, state or client-supplied paths.

use std::collections::{BTreeMap, BTreeSet};

use base64::Engine as _;
use leveler_client_protocol::{
    MINDSPACE_CONTENT_MAX_BYTES, MINDSPACE_GRAPH_EDGE_MAX, MINDSPACE_GRAPH_NODE_MAX,
    MINDSPACE_HEALTH_FINDINGS_MAX, MINDSPACE_NODE_PAGE_MAX, UiMindSpaceActionResult,
    UiMindSpaceActivityView, UiMindSpaceAssetChunk, UiMindSpaceAssetDetail, UiMindSpaceAssetPage,
    UiMindSpaceAssetSearchHit, UiMindSpaceAssetSearchPage, UiMindSpaceAssetSummary,
    UiMindSpaceAuditEntry, UiMindSpaceAuthor, UiMindSpaceCounts, UiMindSpaceDiffLine,
    UiMindSpaceDirectory, UiMindSpaceGraph, UiMindSpaceGraphEdge, UiMindSpaceGraphNode,
    UiMindSpaceHealth, UiMindSpaceHealthFinding, UiMindSpaceHealthSummary, UiMindSpaceIndexHealth,
    UiMindSpaceIssue, UiMindSpaceIssuePage, UiMindSpaceIssueSummary, UiMindSpaceMigrationConflict,
    UiMindSpaceMigrationPlan, UiMindSpaceMigrationRename, UiMindSpaceNodeDetail,
    UiMindSpaceNodePage, UiMindSpaceNodeSummary, UiMindSpaceObservation,
    UiMindSpaceProposalBaseTarget, UiMindSpaceProposalCommit, UiMindSpaceProposalDecision,
    UiMindSpaceProposalDetail, UiMindSpaceProposalEvent, UiMindSpaceProposalPage,
    UiMindSpaceProposalSummary, UiMindSpaceProposalTarget, UiMindSpaceRelation,
    UiMindSpaceRevision, UiMindSpaceRevisionDetail, UiMindSpaceSearchHit, UiMindSpaceSearchPage,
    UiMindSpaceSettingsView, UiMindSpaceSource, UiMindSpaceSpaceSummary, UiMindSpaceStatus,
};
use leveler_mindspace::health::HealthReport;
use leveler_mindspace::markdown::{parse_document, parse_wikilinks};
use leveler_mindspace::model::{
    Node, NodeStatus, Observation, Proposal, ProposalState, Relation, Revision, Source, Space,
};
use leveler_mindspace::proposal::{ProposalPreview, preview_proposal};
use leveler_mindspace::state::{IssueKind, IssueStatus, KnowledgeIssue};
use leveler_mindspace::{MindSpaceService, SearchOptions};

use super::{Language, MindSpaceRuntime};

fn bounded_string(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (index, character) in text.chars().enumerate() {
        if index >= max_chars {
            out.push('…');
            break;
        }
        out.push(character);
    }
    out
}

pub(crate) fn node_summary(node: &Node) -> UiMindSpaceNodeSummary {
    UiMindSpaceNodeSummary {
        node_id: node.node_id.clone(),
        path: node.path.clone(),
        title: node.title.clone(),
        node_type: node.node_type.clone(),
        status: node.status.as_str().to_owned(),
        trust: node.trust.as_str().to_owned(),
        content_hash: node.content_hash.clone(),
        current_revision_id: node.current_revision_id.clone(),
        created_at: node.created_at.clone(),
        updated_at: node.updated_at.clone(),
        source_ids: node.source_ids.clone(),
        tags: node.tags.clone(),
    }
}

fn source_view(source: &Source) -> UiMindSpaceSource {
    UiMindSpaceSource {
        source_id: source.source_id.clone(),
        kind: source.kind.as_str().to_owned(),
        status: source.status.as_str().to_owned(),
        evidence_level: source.evidence_level.as_str().to_owned(),
        content_hash: source.content_hash.clone(),
        captured_at: source.captured_at.clone(),
        verification_note: source.verification_note.clone(),
        locator: Some(source.locator.clone()),
    }
}

fn relation_view(relation: &Relation) -> UiMindSpaceRelation {
    UiMindSpaceRelation {
        relation_id: relation.relation_id.clone(),
        from_node_id: relation.from_node_id.clone(),
        to_node_id: relation.to_node_id.clone(),
        target_space_id: relation.target_space_id.clone(),
        relation_type: relation.relation_type.as_str().to_owned(),
        status: relation.status.as_str().to_owned(),
        sources: relation.sources.clone(),
        created_at: relation.created_at.clone(),
        updated_at: relation.updated_at.clone(),
    }
}

fn revision_view(revision: &Revision) -> UiMindSpaceRevision {
    UiMindSpaceRevision {
        revision_id: revision.revision_id.clone(),
        node_id: revision.node_id.clone(),
        parent_revision_id: revision.parent_revision_id.clone(),
        content_hash: revision.content_hash.clone(),
        author: UiMindSpaceAuthor {
            principal_id: revision.author.principal_id.clone(),
            actor: revision.author.actor.as_str().to_owned(),
            session_id: revision.author.session_id.clone(),
            proposal_id: revision.author.proposal_id.clone(),
        },
        reason: revision.reason.as_str().to_owned(),
        source_ids: revision.source_ids.clone(),
        created_at: revision.created_at.clone(),
    }
}

fn observation_view(observation: &Observation, max_body_bytes: usize) -> UiMindSpaceObservation {
    let (body, body_truncated) = match observation.body.as_deref() {
        Some(body) => {
            let truncated = body.len() > max_body_bytes;
            let text = if truncated {
                let mut end = max_body_bytes;
                while end > 0 && !body.is_char_boundary(end) {
                    end -= 1;
                }
                format!("{}…", &body[..end])
            } else {
                body.to_owned()
            };
            (Some(text), truncated)
        }
        None => (None, false),
    };
    UiMindSpaceObservation {
        observation_id: observation.observation_id.clone(),
        source_id: observation.source_id.clone(),
        kind: observation.kind.as_str().to_owned(),
        status: observation.status.as_str().to_owned(),
        statement: bounded_string(&observation.statement, 4000),
        body,
        body_truncated,
        topic_hint: observation.topic_hint.clone(),
        keywords: observation.keywords.clone(),
        aliases: observation.aliases.clone(),
        content_hash: observation.content_hash.clone(),
        created_at: observation.created_at.clone(),
        consumed_by_operation: observation.consumed_by_operation.clone(),
    }
}

fn issue_kind_str(kind: IssueKind) -> String {
    kind.as_str().to_owned()
}

fn read_index_health(service: &MindSpaceService, space_id: &str) -> UiMindSpaceIndexHealth {
    let state_health = service.state().get_index_health(space_id).ok().flatten();
    let status = match leveler_mindspace::index::SearchIndex::open_existing(
        &service.config().index_db_path(),
    ) {
        Ok(index) => index
            .space_status(space_id)
            .ok()
            .flatten()
            .unwrap_or_else(|| "unknown".to_owned()),
        Err(error) => format!("not_ready: {error}"),
    };
    let opened =
        leveler_mindspace::index::SearchIndex::open_existing(&service.config().index_db_path())
            .ok();
    let indexed_nodes = opened
        .as_ref()
        .and_then(|index| index.node_count(space_id).ok())
        .map(|count| count as u64);
    let indexed_assets = opened
        .as_ref()
        .and_then(|index| index.asset_index_count(space_id).ok())
        .map(|count| count as u64);
    UiMindSpaceIndexHealth {
        status,
        dirty: state_health.as_ref().is_some_and(|health| health.dirty),
        detail: state_health.and_then(|health| health.detail),
        indexed_nodes,
        indexed_assets,
    }
}

fn count_statuses(proposals: &[Proposal]) -> (u64, u64, u64, u64, u64, u64, u64, u64) {
    let mut pending = 0u64;
    let mut approved = 0u64;
    let mut applied = 0u64;
    let mut rejected = 0u64;
    let mut deferred = 0u64;
    let mut conflicted = 0u64;
    let mut superseded = 0u64;
    let mut total = 0u64;
    for proposal in proposals {
        if proposal.origin.actor == "user" {
            continue;
        }
        total += 1;
        match proposal.state {
            ProposalState::Pending => pending += 1,
            ProposalState::Approved => approved += 1,
            ProposalState::Applied => applied += 1,
            ProposalState::Rejected => rejected += 1,
            ProposalState::Deferred => deferred += 1,
            ProposalState::Conflicted => conflicted += 1,
            ProposalState::Superseded => superseded += 1,
        }
    }
    (
        pending, approved, applied, rejected, deferred, conflicted, superseded, total,
    )
}

fn build_counts(service: &MindSpaceService, space_id: &str) -> Result<UiMindSpaceCounts, String> {
    let state = service.state();
    let proposals = state
        .list_proposals(space_id, None)
        .map_err(|error| error.to_string())?;
    let (
        proposals_pending,
        proposals_approved_awaiting_commit,
        proposals_applied,
        proposals_rejected,
        proposals_deferred,
        proposals_conflicted,
        _,
        _,
    ) = count_statuses(&proposals);
    let issues = state
        .list_knowledge_issues(space_id, None, None)
        .map_err(|error| error.to_string())?;
    let mut issues_open = 0u64;
    let mut issues_deferred = 0u64;
    let mut issues_reassessing = 0u64;
    let mut issues_resolved = 0u64;
    let mut issues_ignored = 0u64;
    for issue in issues {
        match issue.status {
            IssueStatus::Open => issues_open += 1,
            IssueStatus::Deferred => issues_deferred += 1,
            IssueStatus::Reassessing => issues_reassessing += 1,
            IssueStatus::Resolved => issues_resolved += 1,
            IssueStatus::Ignored => issues_ignored += 1,
        }
    }
    let nodes = state
        .count_nodes(space_id)
        .map_err(|error| error.to_string())? as u64;
    let relations = state
        .count_live_relations(space_id)
        .map_err(|error| error.to_string())?;
    let assets = state.list_assets(space_id, false).unwrap_or_default();
    Ok(UiMindSpaceCounts {
        nodes,
        revisions: state
            .count_revisions(space_id)
            .map_err(|error| error.to_string())? as u64,
        relations,
        proposals_pending,
        proposals_approved_awaiting_commit,
        proposals_applied,
        proposals_rejected,
        proposals_deferred,
        proposals_conflicted,
        issues_open,
        issues_deferred,
        issues_reassessing,
        issues_resolved,
        issues_ignored,
        assets: assets.len() as u64,
        assets_failed: assets
            .iter()
            .filter(|asset| {
                matches!(
                    asset.parse_status,
                    leveler_mindspace::asset::ParseStatus::Failed
                        | leveler_mindspace::asset::ParseStatus::TextUnavailable
                )
            })
            .count() as u64,
    })
}

fn build_space_summary(
    service: &MindSpaceService,
    space: &Space,
    bound_space_id: Option<&str>,
) -> Result<UiMindSpaceSpaceSummary, String> {
    let layout = leveler_mindspace::detect_layout(std::path::Path::new(&space.vault_path))
        .layout
        .canonical()
        .as_str()
        .to_owned();
    let counts = build_counts(service, &space.space_id)?;
    Ok(UiMindSpaceSpaceSummary {
        space_id: space.space_id.clone(),
        name: space.name.clone(),
        kind: space.kind.as_str().to_owned(),
        vault_path: space.vault_path.clone(),
        layout,
        node_count: counts.nodes,
        revision_count: counts.revisions,
        counts,
        bound: bound_space_id.is_some_and(|bound| bound == space.space_id),
    })
}

pub(crate) fn space_allows_read(service: &MindSpaceService, space: &Space) -> bool {
    let policy = space
        .default_policy_id
        .as_deref()
        .and_then(|id| service.state().get_access_policy(id).ok().flatten());
    policy.is_some_and(|policy| policy.allows(&space.principal_id, "read", None))
}

fn build_directories(service: &MindSpaceService, paths: &[String]) -> Vec<UiMindSpaceDirectory> {
    let layout = service.layout();
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut dirs: BTreeSet<String> = BTreeSet::new();
    for role in leveler_mindspace::VaultSystemDir::ALL {
        let name = role.dir_name(layout).to_owned();
        dirs.insert(name.clone());
        counts.entry(name).or_insert(0);
    }
    if let Ok(found) = service.vault().list_directories() {
        for path in found {
            let segments: Vec<&str> = path.split('/').collect();
            let mut current = String::new();
            for segment in segments {
                if !current.is_empty() {
                    current.push('/');
                }
                current.push_str(segment);
                dirs.insert(current.clone());
                counts.entry(current.clone()).or_insert(0);
            }
        }
    }
    for path in paths {
        if let Some((parent, _)) = path.rsplit_once('/') {
            let segments: Vec<&str> = parent.split('/').collect();
            let mut current = String::new();
            for segment in segments {
                if !current.is_empty() {
                    current.push('/');
                }
                current.push_str(segment);
                dirs.insert(current.clone());
                *counts.entry(current.clone()).or_insert(0) += 1;
            }
        }
    }
    dirs.into_iter()
        .take(200)
        .map(|path| {
            let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
            let system = !path.contains('/')
                && leveler_mindspace::VaultSystemDir::from_relative_top(&path).is_some();
            UiMindSpaceDirectory {
                node_count: counts.get(&path).copied().unwrap_or(0),
                path,
                name,
                system,
            }
        })
        .collect()
}

fn activity_view(
    runtime: &MindSpaceRuntime,
    watcher_error: Option<String>,
) -> UiMindSpaceActivityView {
    let activity = runtime.aggregate_activity();
    let watcher = runtime
        .watcher_status
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    UiMindSpaceActivityView {
        capture_kind: if activity.kind.is_empty() {
            "idle".to_owned()
        } else {
            activity.kind.clone()
        },
        capture_active: activity.active,
        dream_active: activity.active
            && activities_kind_is(&runtime.aggregate_activity(), "dreaming"),
        last_error: activity.last_error.clone(),
        last_captured_from: activity.last_captured_range.map(|range| range.0),
        last_captured_through: activity.last_captured_range.map(|range| range.1),
        last_dream_at: activity.last_dream_at,
        last_imported_observations: activity.last_imported_observations as u64,
        last_plan_decisions: activity.last_plan_decisions.clone(),
        watcher_running: watcher.running,
        watcher_reconciles: watcher.reconciles,
        watcher_full_scans: watcher.full_scans,
        watcher_overflow_full_scans: watcher.overflow_full_scans,
        watcher_self_writes_ignored: watcher.self_writes_ignored,
        watcher_last_reconcile_at: watcher.last_reconcile_at,
        watcher_last_external_edits: watcher.last_external_edits as u64,
        watcher_last_adopted: watcher.last_adopted as u64,
        watcher_last_moves: watcher.last_moves as u64,
        watcher_last_renames: watcher.last_renames as u64,
        watcher_last_reconcile_ms: watcher.last_reconcile_ms,
        watcher_last_error: watcher.last_error.or(watcher_error),
    }
}

fn activities_kind_is(activity: &super::MindSpaceActivity, kind: &str) -> bool {
    activity.active && activity.kind == kind
}

fn health_summary_light(
    service: &MindSpaceService,
    space_id: &str,
    index: &UiMindSpaceIndexHealth,
    counts: &UiMindSpaceCounts,
    watcher_error: Option<&str>,
) -> UiMindSpaceHealthSummary {
    let mut findings = 0u64;
    if index.dirty || index.status != "ready" {
        findings += 1;
    }
    if watcher_error.is_some() {
        findings += 1;
    }
    let critical_intents = service
        .state()
        .list_commit_intents(space_id, &["critical"])
        .map(|intents| intents.len() as u64)
        .unwrap_or(0);
    findings += critical_intents;
    let pending_proposals = counts.proposals_pending + counts.proposals_approved_awaiting_commit;
    let open_issues = counts.issues_open + counts.issues_deferred + counts.issues_reassessing;
    let ok = findings == 0 && critical_intents == 0;
    UiMindSpaceHealthSummary {
        status: if ok {
            "ok".to_owned()
        } else {
            "attention".to_owned()
        },
        ok,
        findings,
        pending_proposals,
        open_issues,
        index_status: index.status.clone(),
    }
}

pub(crate) fn build_status(
    runtime: &MindSpaceRuntime,
    service: Option<&MindSpaceService>,
    selected_space_id: Option<&str>,
    error: Option<String>,
) -> UiMindSpaceStatus {
    let route = runtime.route(None);
    let settings = runtime.settings();
    let backend = route.backend.as_str().to_owned();
    let active_space_id = route.space_id.clone();
    let output_language = Language::resolve(runtime.config.snapshot().loaded.lang.as_deref())
        .as_str()
        .to_owned();
    let watcher_error = runtime
        .watcher_status
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .last_error
        .clone();
    let activity = activity_view(runtime, watcher_error.clone());
    let (suggested_vault_path, suggested_state_path) = runtime.suggested_new_space_paths();
    let inspection = runtime.inspect_initialization();
    let mut status = UiMindSpaceStatus {
        backend,
        enabled: settings.enabled,
        initialized: false,
        initialization_state: inspection.state,
        error_code: inspection.error_code.map(str::to_owned),
        reason: route.reason.clone(),
        output_language,
        vault_layout: runtime.layout_name().unwrap_or("unknown").to_owned(),
        vault_path: inspection.vault_path.clone(),
        state_path: inspection.state_path.clone(),
        suggested_vault_path: Some(suggested_vault_path),
        suggested_state_path: Some(suggested_state_path),
        active_space_id: active_space_id.clone(),
        selected_space_id: selected_space_id
            .map(str::to_owned)
            .or_else(|| active_space_id.clone()),
        active_space: None,
        spaces: Vec::new(),
        counts: UiMindSpaceCounts::default(),
        settings: UiMindSpaceSettingsView {
            auto_capture: settings.auto_capture,
            auto_dream: settings.auto_dream,
            dream_min_pending: settings.dream_min_pending as u64,
            idle_secs: settings.idle_secs,
            recall_limit: settings.recall_limit as u64,
            recall_max_bytes: settings.recall_max_bytes as u64,
            auto_commit_low_auto: false,
        },
        activity,
        index: UiMindSpaceIndexHealth {
            status: "not_initialized".to_owned(),
            ..UiMindSpaceIndexHealth::default()
        },
        health: UiMindSpaceHealthSummary::default(),
        directories: Vec::new(),
        canonical_directories: Vec::new(),
        recent_nodes: Vec::new(),
        auto_commit_history: Vec::new(),
        error: error.clone(),
    };
    let Some(service) = service else {
        // The setup form must be usable before a Vault or State exists.
        let (vault, state) = runtime.setup_paths();
        status.vault_path = Some(vault);
        status.state_path = Some(state);
        if matches!(
            inspection.state,
            leveler_client_protocol::UiMindSpaceInitializationState::InitializedDisabled
        ) {
            status.initialized = true;
            status.selected_space_id = inspection.space_id.clone().or(status.selected_space_id);
        }
        status.error = error.or_else(|| inspection.error.clone()).or_else(|| {
            (matches!(
                inspection.state,
                leveler_client_protocol::UiMindSpaceInitializationState::Uninitialized
            ))
            .then(|| route.reason.clone())
            .flatten()
        });
        return status;
    };
    status.initialized = true;
    status.initialization_state = if settings.enabled {
        leveler_client_protocol::UiMindSpaceInitializationState::InitializedEnabled
    } else {
        leveler_client_protocol::UiMindSpaceInitializationState::InitializedDisabled
    };
    status.error_code = None;
    status.vault_path = Some(service.config().vault_path.to_string_lossy().into_owned());
    status.state_path = Some(service.config().state_path.to_string_lossy().into_owned());
    status.selected_space_id = Some(service.space().space_id.clone());
    status.vault_layout = service.layout().canonical().as_str().to_owned();
    status.settings.auto_commit_low_auto = service.auto_commit_low_auto_enabled().unwrap_or(false);

    if let Ok(spaces) = service.state().list_spaces() {
        for space in &spaces {
            if space_allows_read(service, space)
                && let Ok(summary) = build_space_summary(service, space, active_space_id.as_deref())
            {
                status.spaces.push(summary);
            }
        }
    }
    status.active_space = status
        .spaces
        .iter()
        .find(|space| space.space_id == service.space().space_id)
        .cloned()
        .or_else(|| build_space_summary(service, service.space(), active_space_id.as_deref()).ok());
    if status
        .spaces
        .iter()
        .all(|space| space.space_id != service.space().space_id)
        && let Ok(summary) =
            build_space_summary(service, service.space(), active_space_id.as_deref())
    {
        status.spaces.push(summary);
    }
    status.counts = status
        .active_space
        .as_ref()
        .map(|space| space.counts.clone())
        .unwrap_or_default();
    status.index = read_index_health(service, &service.space().space_id);
    status.health = health_summary_light(
        service,
        &service.space().space_id,
        &status.index,
        &status.counts,
        watcher_error.as_deref(),
    );
    let paths = service
        .state()
        .live_node_paths(&service.space().space_id)
        .unwrap_or_default();
    status.directories = build_directories(service, &paths);
    status.canonical_directories = service
        .layout()
        .dirs()
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    status.recent_nodes = service
        .state()
        .recently_modified_nodes(&service.space().space_id, 8)
        .unwrap_or_default()
        .iter()
        .map(node_summary)
        .collect();
    status.auto_commit_history = service
        .state()
        .list_audit_entries(
            &service.space().space_id,
            &[
                "auto_commit_applied",
                "auto_commit_conflicted",
                "auto_commit_failed",
                "low_auto_commit_enabled",
                "low_auto_commit_disabled",
            ],
            20,
        )
        .unwrap_or_default()
        .into_iter()
        .map(|entry| UiMindSpaceAuditEntry {
            id: entry.id,
            action: entry.action,
            actor: entry.actor,
            target_kind: entry.target_kind,
            target_id: entry.target_id,
            detail: entry.detail,
            created_at: entry.created_at,
        })
        .collect();
    status
}

pub(crate) fn list_nodes(
    service: &MindSpaceService,
    directory: Option<&str>,
    limit: u16,
    offset: u32,
) -> Result<UiMindSpaceNodePage, String> {
    let space_id = service.space().space_id.clone();
    let mut nodes = service
        .list_nodes(false)
        .map_err(|error| error.to_string())?;
    if let Some(directory) = directory.map(str::trim).filter(|dir| !dir.is_empty()) {
        let directory = directory.trim_matches('/');
        if directory.contains("..") || directory.starts_with('/') {
            return Err("invalid directory filter".to_owned());
        }
        let prefix = format!("{directory}/");
        let exact = directory.to_owned();
        nodes.retain(|node| node.path == exact || node.path.starts_with(&prefix));
    }
    nodes.sort_by(|left, right| left.path.cmp(&right.path));
    let total = nodes.len() as u64;
    let offset_usize = offset as usize;
    let limit_usize = (limit as usize).max(1);
    let items: Vec<UiMindSpaceNodeSummary> = nodes
        .into_iter()
        .skip(offset_usize)
        .take(limit_usize)
        .map(|node| node_summary(&node))
        .collect();
    Ok(UiMindSpaceNodePage {
        space_id,
        truncated: (offset_usize + items.len()) < total as usize,
        items,
        total,
        limit: limit as u32,
        offset,
    })
}

fn note_links(
    service: &MindSpaceService,
    node: &Node,
    offset: u32,
) -> Option<leveler_client_protocol::mindspace::UiMindSpaceNoteLinks> {
    use leveler_client_protocol::mindspace::{UiMindSpaceNoteLinks, UiMindSpaceOutgoingLink};
    let space = &service.space().space_id;
    if service
        .state()
        .get_index_health(space)
        .ok()?
        .is_some_and(|h| h.dirty)
    {
        return None;
    }
    let index =
        leveler_mindspace::index::SearchIndex::open_existing(&service.config().index_db_path())
            .ok()?;
    let page = index
        .note_links(space, &node.node_id, &node.content_hash, offset)
        .ok()??;
    // An unavailable or stale index must never make a note unreadable or
    // silently turn its inbound references into an empty list.
    let summary = |id: &str| {
        service
            .get_node(id)
            .ok()
            .filter(|n| n.status != leveler_mindspace::model::NodeStatus::Deleted)
            .map(|n| node_summary(&n))
    };
    let mut outgoing = Vec::new();
    for (target, id) in page.outgoing {
        let node = match id {
            Some(id) => Some(summary(&id)?),
            None => None,
        };
        outgoing.push(UiMindSpaceOutgoingLink { target, node });
    }
    Some(UiMindSpaceNoteLinks {
        incoming: page
            .incoming
            .iter()
            .map(|id| summary(id))
            .collect::<Option<Vec<_>>>()?,
        outgoing,
        incoming_total: page.incoming_total,
        outgoing_total: page.outgoing_total,
        offset,
    })
}

pub(crate) fn read_node(
    service: &MindSpaceService,
    node_id: &str,
    max_content_bytes: u32,
    links_offset: u32,
) -> Result<UiMindSpaceNodeDetail, String> {
    let node = service
        .get_node(node_id)
        .map_err(|error| error.to_string())?;
    let (bytes, file_hash) = service
        .vault()
        .read_node_file(&node.path)
        .map_err(|error| error.to_string())?;
    let content_out_of_sync = file_hash != node.content_hash;
    let content_bytes = bytes.len() as u64;
    let cap = (max_content_bytes.min(MINDSPACE_CONTENT_MAX_BYTES) as usize).max(1);
    let truncated = bytes.len() > cap;
    let slice = &bytes[..bytes.len().min(cap)];
    let valid_len = match std::str::from_utf8(slice) {
        Ok(_) => slice.len(),
        Err(error) => error.valid_up_to(),
    };
    let mut content = String::from_utf8_lossy(&slice[..valid_len]).into_owned();
    if truncated {
        content.push('…');
    }
    let mut sources = Vec::new();
    for source_id in node.source_ids.iter().take(32) {
        if let Ok(Some(source)) = service
            .state()
            .get_source(&service.space().space_id, source_id)
        {
            sources.push(source_view(&source));
        }
    }
    let mut relations: Vec<UiMindSpaceRelation> = service
        .state()
        .live_relations_for_node(&service.space().space_id, &node.node_id, 64)
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(|relation| relation_view(&relation))
        .collect();
    relations.sort_by(|left, right| left.relation_id.cmp(&right.relation_id));
    let wikilinks = parse_document(&content)
        .map(|document| parse_wikilinks(&document.body))
        .unwrap_or_default()
        .into_iter()
        .map(|link| link.target)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .take(64)
        .collect();
    let mut revisions: Vec<UiMindSpaceRevision> = service
        .state()
        .list_revisions_for_node(&service.space().space_id, &node.node_id)
        .map_err(|error| error.to_string())?
        .iter()
        .map(revision_view)
        .collect();
    if revisions.len() > 200 {
        revisions = revisions.split_off(revisions.len() - 200);
    }
    Ok(UiMindSpaceNodeDetail {
        content_out_of_sync,
        links: if content_out_of_sync {
            None
        } else {
            note_links(service, &node, links_offset)
        },
        node: node_summary(&node),
        content,
        content_bytes,
        content_truncated: truncated,
        sources,
        relations,
        wikilinks,
        revisions,
    })
}

pub(crate) fn read_revision(
    service: &MindSpaceService,
    node_id: &str,
    revision_id: &str,
) -> Result<UiMindSpaceRevisionDetail, String> {
    let space_id = service.space().space_id.clone();
    let node = service
        .state()
        .get_node(&space_id, node_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("node {node_id} not found"))?;
    let revision = service
        .state()
        .get_revision(&space_id, revision_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("revision {revision_id} not found"))?;
    if revision.node_id != node.node_id {
        return Err(format!(
            "revision {revision_id} does not belong to node {node_id}"
        ));
    }
    let bytes = service
        .blobs()
        .get(&revision.content_hash)
        .map_err(|error| error.to_string())?;
    let content_bytes = bytes.len() as u64;
    let cap = MINDSPACE_CONTENT_MAX_BYTES as usize;
    let truncated = bytes.len() > cap;
    let slice = &bytes[..bytes.len().min(cap)];
    let valid_len = match std::str::from_utf8(slice) {
        Ok(_) => slice.len(),
        Err(error) => error.valid_up_to(),
    };
    let mut content = String::from_utf8_lossy(&slice[..valid_len]).into_owned();
    if truncated {
        content.push('…');
    }
    Ok(UiMindSpaceRevisionDetail {
        revision: revision_view(&revision),
        content,
        content_bytes,
        content_truncated: truncated,
    })
}

pub(crate) fn search_nodes(
    service: &MindSpaceService,
    query: &str,
    limit: u16,
    offset: u32,
) -> Result<UiMindSpaceSearchPage, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("search query must not be empty".to_owned());
    }
    let response = service
        .search(
            query,
            &SearchOptions {
                limit: limit as usize,
                offset: offset as usize,
                include_archived: false,
                statuses: None,
            },
        )
        .map_err(|error| error.to_string())?;
    Ok(UiMindSpaceSearchPage {
        space_id: service.space().space_id.clone(),
        query: query.to_owned(),
        items: response
            .results
            .into_iter()
            .map(|hit| UiMindSpaceSearchHit {
                node_id: hit.node_id,
                path: hit.path,
                title: hit.title,
                snippet: bounded_string(&hit.snippet, 600),
                score: hit.score,
                content_hash: hit.content_hash,
            })
            .collect(),
        truncated: response.truncated,
    })
}

const GRAPH_WIKILINK_READ_LIMIT: usize = 1_000_000;

// Borrow the source until sampling finishes. Dense graphs should not clone
// all relation ids, provenance and endpoint strings just to discard them.
struct GraphEdgeCandidate<'a> {
    from_idx: usize,
    to_idx: Option<usize>,
    from_node_id: &'a str,
    to_node_id: &'a str,
    relation: Option<&'a Relation>,
}

fn graph_components(adjacency: &[Vec<usize>]) -> (Vec<usize>, Vec<Vec<usize>>) {
    let count = adjacency.len();
    let mut component_of = vec![usize::MAX; count];
    let mut components: Vec<Vec<usize>> = Vec::new();
    for start in 0..count {
        if component_of[start] != usize::MAX {
            continue;
        }
        let component_id = components.len();
        let mut stack = vec![start];
        component_of[start] = component_id;
        let mut members = Vec::new();
        while let Some(current) = stack.pop() {
            members.push(current);
            for &neighbor in &adjacency[current] {
                if component_of[neighbor] == usize::MAX {
                    component_of[neighbor] = component_id;
                    stack.push(neighbor);
                }
            }
        }
        members.sort_unstable();
        components.push(members);
    }
    (component_of, components)
}

fn best_degree_member(members: &[usize], degree: &[u32]) -> usize {
    let mut best = members[0];
    for &member in &members[1..] {
        if degree[member] > degree[best] || (degree[member] == degree[best] && member < best) {
            best = member;
        }
    }
    best
}

/// Select a bounded representative node set. Small budgets keep the historical
/// degree-ordered slice. When components outnumber half the available slots,
/// favor real endpoint pairs over disconnected representatives. Seed strata
/// across the remaining graph and expand each seed with a bounded BFS so
/// local structure survives instead of an arbitrary high-degree slice.
fn graph_select_nodes(
    max_nodes: usize,
    degree: &[u32],
    adjacency: &[Vec<usize>],
    components: &[Vec<usize>],
) -> Vec<bool> {
    let total = degree.len();
    let mut selected = vec![false; total];
    if total <= max_nodes {
        selected.fill(true);
        return selected;
    }
    if max_nodes < 8 {
        let mut order: Vec<usize> = (0..total).collect();
        order.sort_by(|&left, &right| {
            degree[right]
                .cmp(&degree[left])
                .then_with(|| left.cmp(&right))
        });
        for index in order.into_iter().take(max_nodes) {
            selected[index] = true;
        }
        return selected;
    }

    let mut selected_count = 0usize;
    // 1. Seed each component when at least half the slots remain for expansion.
    if components.len() <= max_nodes / 2 {
        for members in components {
            selected[best_degree_member(members, degree)] = true;
            selected_count += 1;
        }
    } else {
        // One vertex per component can erase all links. Cover isolates up
        // to half the slots or their population share, whichever is higher.
        // Keep room for a true pair and avoid stranding an odd endpoint.
        let (isolates, mut connected): (Vec<_>, Vec<_>) =
            components.iter().partition(|members| members.len() == 1);
        let mut isolate_budget = if connected.is_empty() {
            max_nodes
        } else {
            (isolates.len() * max_nodes)
                .div_ceil(total)
                .max(max_nodes / 2)
                .min(isolates.len())
                .min(max_nodes - 2)
        };
        if isolate_budget < isolates.len() && (max_nodes - isolate_budget) % 2 == 1 {
            isolate_budget += 1;
        }
        for members in isolates.into_iter().take(isolate_budget) {
            selected[members[0]] = true;
            selected_count += 1;
        }
        connected.sort_by_key(|members| std::cmp::Reverse(members.len()));
        for members in connected.into_iter().take((max_nodes - selected_count) / 2) {
            let best = best_degree_member(members, degree);
            selected[best] = true;
            selected[best_degree_member(&adjacency[best], degree)] = true;
            selected_count += 2;
        }
    }
    if selected_count >= max_nodes {
        return selected;
    }

    // 2. Deterministic strata seeds: spread expansion across paths/spaces and
    // prefer the strongest hub inside each stratum.
    let remaining = max_nodes - selected_count;
    let target_seeds = (max_nodes / 16).clamp(1, remaining.min(128));
    // The isolate allocation above is complete. Do not let path ordering
    // consume hub expansion slots with additional isolates.
    let candidates: Vec<usize> = (0..total)
        .filter(|&index| !selected[index] && degree[index] > 0)
        .collect();
    let strata = target_seeds.min(candidates.len());
    let mut seeds: Vec<usize> = Vec::new();
    for stratum in 0..strata {
        let low = stratum * candidates.len() / strata;
        let high = (stratum + 1) * candidates.len() / strata;
        if low >= high {
            continue;
        }
        let mut best = candidates[low];
        for &index in &candidates[low + 1..high] {
            if degree[index] > degree[best] || (degree[index] == degree[best] && index < best) {
                best = index;
            }
        }
        if !selected[best] {
            selected[best] = true;
            selected_count += 1;
            seeds.push(best);
            if selected_count >= max_nodes {
                return selected;
            }
        }
    }

    // 3. Bounded BFS expansion from each seed with a fair per-seed quota, then
    // round-robin leftovers. Every edge used here is a real active graph edge.
    let mut frontiers: Vec<std::collections::VecDeque<usize>> = seeds
        .iter()
        .map(|&seed| std::collections::VecDeque::from(adjacency[seed].clone()))
        .collect();
    let left = max_nodes - selected_count;
    let seed_count = seeds.len().max(1);
    let base_quota = left / seed_count;
    let extra_quota = left % seed_count;
    for (seed_index, frontier) in frontiers.iter_mut().enumerate() {
        let mut quota = base_quota + usize::from(seed_index < extra_quota);
        while quota > 0 && selected_count < max_nodes {
            let Some(node) = frontier.pop_front() else {
                break;
            };
            if selected[node] {
                continue;
            }
            selected[node] = true;
            selected_count += 1;
            quota -= 1;
            for &neighbor in &adjacency[node] {
                if !selected[neighbor] {
                    frontier.push_back(neighbor);
                }
            }
        }
    }
    let mut progressed = true;
    while selected_count < max_nodes && progressed {
        progressed = false;
        for frontier in frontiers.iter_mut() {
            if selected_count >= max_nodes {
                break;
            }
            while let Some(node) = frontier.pop_front() {
                if selected[node] {
                    continue;
                }
                selected[node] = true;
                selected_count += 1;
                progressed = true;
                for &neighbor in &adjacency[node] {
                    if !selected[neighbor] {
                        frontier.push_back(neighbor);
                    }
                }
                break;
            }
        }
    }

    // 4. Last resort when the reachable frontiers were exhausted early.
    if selected_count < max_nodes {
        let mut order: Vec<usize> = (0..total).filter(|&index| !selected[index]).collect();
        order.sort_by(|&left, &right| {
            degree[right]
                .cmp(&degree[left])
                .then_with(|| left.cmp(&right))
        });
        for index in order.into_iter().take(max_nodes - selected_count) {
            selected[index] = true;
            selected_count += 1;
        }
    }
    selected
}

/// Sample the induced graph before materializing the wire DTOs. A spanning
/// forest preserves every bridge whenever the edge budget permits. Direction
/// and provenance belong to the original records, not the undirected forest.
fn graph_cap_edges(edges: &mut Vec<GraphEdgeCandidate<'_>>, node_count: usize, limit: usize) {
    fn root(parent: &mut [usize], mut node: usize) -> usize {
        while parent[node] != node {
            parent[node] = parent[parent[node]];
            node = parent[node];
        }
        node
    }

    // Candidates are built in two stable runs: relations by id, then resolved
    // links by ordered pair. Alternate successful joins to avoid id-prefix bias.
    let split = edges.partition_point(|edge| edge.relation.is_some());
    let mut runs = [0..split, split..edges.len()];
    let mut parent: Vec<_> = (0..node_count).collect();
    let mut size = vec![1usize; node_count];
    let mut forest = Vec::new();
    let mut extras = [Vec::new(), Vec::new()];
    let mut source = 0;
    while let Some(index) = runs[source].next().or_else(|| runs[1 - source].next()) {
        let edge = &edges[index];
        if let Some(target) = edge.to_idx {
            let mut a = root(&mut parent, edge.from_idx);
            let mut b = root(&mut parent, target);
            if a != b {
                if size[a] < size[b] {
                    std::mem::swap(&mut a, &mut b);
                }
                parent[b] = a;
                size[a] += size[b];
                forest.push(index);
                source = 1 - source;
                continue;
            }
        }
        let bucket = &mut extras[usize::from(index >= split)];
        if bucket.len() < limit {
            bucket.push(index);
        }
    }

    if forest.len() > limit {
        // Spend one edge per represented component before a second edge
        // anywhere. Preserve the stable source order within each round.
        let mut next = vec![0usize; node_count];
        let mut ranked = Vec::with_capacity(forest.len());
        for index in forest {
            let component = root(&mut parent, edges[index].from_idx);
            ranked.push((next[component], std::cmp::Reverse(size[component]), index));
            next[component] += 1;
        }
        ranked.sort_by_key(|&(round, size, _)| (round, size));
        forest = ranked
            .into_iter()
            .take(limit)
            .map(|(_, _, index)| index)
            .collect();
    } else {
        let mut runs = extras.map(Vec::into_iter);
        while forest.len() < limit {
            let Some(index) = runs[source].next().or_else(|| runs[1 - source].next()) else {
                break;
            };
            forest.push(index);
            source = 1 - source;
        }
    }
    let mut keep = vec![false; edges.len()];
    for index in forest {
        keep[index] = true;
    }
    let mut index = 0;
    edges.retain(|_| {
        index += 1;
        keep[index - 1]
    });
}

pub(crate) fn graph(
    service: &MindSpaceService,
    max_nodes: u16,
    max_edges: u16,
) -> Result<UiMindSpaceGraph, String> {
    let space_id = service.space().space_id.clone();
    let max_nodes = max_nodes.clamp(1, MINDSPACE_GRAPH_NODE_MAX) as usize;
    let max_edges = max_edges.clamp(1, MINDSPACE_GRAPH_EDGE_MAX) as usize;
    let mut all_nodes = service
        .state()
        .list_nodes(&space_id, false)
        .map_err(|error| error.to_string())?;
    all_nodes.retain(|node| node.status != NodeStatus::Deleted);
    all_nodes.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.node_id.cmp(&right.node_id))
    });
    let total_nodes = all_nodes.len();
    let index_of: std::collections::HashMap<&str, usize> = all_nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.node_id.as_str(), index))
        .collect();
    let index =
        leveler_mindspace::index::SearchIndex::open_existing(&service.config().index_db_path())
            .map_err(|error| error.to_string())?;
    let wikilinks = index
        .resolved_wikilink_pairs(&space_id, GRAPH_WIKILINK_READ_LIMIT.saturating_add(1))
        .map_err(|error| error.to_string())?;
    if wikilinks.len() > GRAPH_WIKILINK_READ_LIMIT {
        return Err("MindSpace graph exceeds the supported wikilink limit".to_owned());
    }
    let mut relations = service
        .state()
        .list_relations(&space_id)
        .map_err(|error| error.to_string())?;
    relations.sort_by(|left, right| left.relation_id.cmp(&right.relation_id));

    let mut degree: Vec<u32> = vec![0; total_nodes];
    let mut adjacency: Vec<Vec<usize>> = vec![Vec::new(); total_nodes];
    let mut total_edges = 0u64;
    let mut candidates = Vec::with_capacity(relations.len() + wikilinks.len());

    for relation in &relations {
        if relation.status == leveler_mindspace::model::RelationStatus::Deleted
            || relation.from_node_id == relation.to_node_id
        {
            continue;
        }
        let Some(&from_idx) = index_of.get(relation.from_node_id.as_str()) else {
            continue;
        };
        let to_idx = index_of.get(relation.to_node_id.as_str()).copied();
        total_edges += 1;
        if let Some(target_idx) = to_idx {
            degree[from_idx] += 1;
            degree[target_idx] += 1;
            adjacency[from_idx].push(target_idx);
            adjacency[target_idx].push(from_idx);
        }
        candidates.push(GraphEdgeCandidate {
            from_idx,
            to_idx,
            from_node_id: &relation.from_node_id,
            to_node_id: &relation.to_node_id,
            relation: Some(relation),
        });
    }
    for (from, to) in &wikilinks {
        if from == to {
            continue;
        }
        let (Some(&from_idx), Some(&to_idx)) =
            (index_of.get(from.as_str()), index_of.get(to.as_str()))
        else {
            continue;
        };
        total_edges += 1;
        degree[from_idx] += 1;
        degree[to_idx] += 1;
        adjacency[from_idx].push(to_idx);
        adjacency[to_idx].push(from_idx);
        candidates.push(GraphEdgeCandidate {
            from_idx,
            to_idx: Some(to_idx),
            from_node_id: from,
            to_node_id: to,
            relation: None,
        });
    }
    for neighbors in adjacency.iter_mut() {
        neighbors.sort_unstable();
        neighbors.dedup();
    }

    let (_component_of, components) = graph_components(&adjacency);
    let total_components = components.len() as u32;
    let selected = graph_select_nodes(max_nodes, &degree, &adjacency, &components);
    let mut selected_nodes: Vec<usize> =
        (0..total_nodes).filter(|&index| selected[index]).collect();
    let returned_components = components
        .iter()
        .filter(|members| members.iter().any(|&member| selected[member]))
        .count() as u32;

    // Stable sort retains the existing path/id order for equal degrees.
    selected_nodes.sort_by_key(|&index| std::cmp::Reverse(degree[index]));
    let nodes: Vec<UiMindSpaceGraphNode> = selected_nodes
        .iter()
        .map(|&index| {
            let node = &all_nodes[index];
            UiMindSpaceGraphNode {
                node_id: node.node_id.clone(),
                path: node.path.clone(),
                title: node.title.clone(),
                node_type: node.node_type.clone(),
                status: node.status.as_str().to_owned(),
                trust: node.trust.as_str().to_owned(),
                content_hash: node.content_hash.clone(),
                revision_id: node.current_revision_id.clone(),
            }
        })
        .collect();

    candidates.retain(|edge| {
        selected[edge.from_idx] && edge.to_idx.is_none_or(|target| selected[target])
    });
    let truncated_edges = candidates.len() > max_edges;
    if truncated_edges {
        graph_cap_edges(&mut candidates, total_nodes, max_edges);
    }
    let mut edges: Vec<UiMindSpaceGraphEdge> = candidates
        .into_iter()
        .map(|edge| UiMindSpaceGraphEdge {
            edge_id: match edge.relation {
                Some(relation) => format!("rel:{}", relation.relation_id),
                None => format!("wl:{}:{}", edge.from_node_id, edge.to_node_id),
            },
            kind: if edge.relation.is_some() {
                "relation"
            } else {
                "wikilink"
            }
            .to_owned(),
            relation_id: edge.relation.map(|r| r.relation_id.clone()),
            from_node_id: edge.from_node_id.to_owned(),
            to_node_id: edge.to_node_id.to_owned(),
            relation_type: edge.relation.map(|r| r.relation_type.as_str().to_owned()),
            status: edge.relation.map(|r| r.status.as_str().to_owned()),
            dangling: edge.to_idx.is_none(),
            sources: edge.relation.map(|r| r.sources.clone()).unwrap_or_default(),
        })
        .collect();
    edges.sort_by(|left, right| {
        left.edge_id
            .cmp(&right.edge_id)
            .then_with(|| left.kind.cmp(&right.kind))
    });
    let truncated_nodes = nodes.len() < total_nodes;
    let sampled = truncated_nodes || truncated_edges;
    let sampling_strategy = if !sampled {
        "full"
    } else if truncated_nodes {
        "representative_bfs"
    } else {
        "edge_capped"
    };
    Ok(UiMindSpaceGraph {
        space_id,
        nodes,
        edges,
        node_limit: max_nodes as u32,
        edge_limit: max_edges as u32,
        total_nodes: total_nodes as u64,
        total_edges,
        truncated: sampled,
        sampled,
        sampling_strategy: sampling_strategy.to_owned(),
        total_components,
        returned_components,
    })
}

fn proposal_summary(service: &MindSpaceService, proposal: &Proposal) -> UiMindSpaceProposalSummary {
    let state = service.state();
    let space_id = &service.space().space_id;
    let mut target_paths = Vec::new();
    let mut target_node_ids = Vec::new();
    for target in &proposal.base_targets {
        if let Some(path) = &target.path {
            target_paths.push(path.clone());
        }
        if let Some(node_id) = &target.node_id {
            target_node_ids.push(node_id.clone());
            if let Ok(Some(node)) = state.get_node(space_id, node_id) {
                target_paths.push(node.path);
            }
        }
    }
    for change in &proposal.changes {
        match change {
            leveler_mindspace::model::Change::WriteNode { path, .. } => {
                target_paths.push(path.clone());
            }
            leveler_mindspace::model::Change::ReplaceNode { node_id, .. } => {
                target_node_ids.push(node_id.clone());
            }
            _ => {
                if let Some(node_id) = change.target_node_id() {
                    target_node_ids.push(node_id.to_owned());
                    if let Ok(Some(node)) = state.get_node(space_id, node_id) {
                        target_paths.push(node.path);
                    }
                }
            }
        }
    }
    target_paths.sort();
    target_paths.dedup();
    target_node_ids.sort();
    target_node_ids.dedup();
    UiMindSpaceProposalSummary {
        proposal_id: proposal.proposal_id.clone(),
        kind: proposal.kind.as_str().to_owned(),
        risk: proposal.risk.as_str().to_owned(),
        state: proposal.state.as_str().to_owned(),
        content_hash: proposal.content_hash.clone(),
        actor: proposal.origin.actor.clone(),
        session_id: proposal.origin.session_id.clone(),
        model: proposal.origin.model.clone(),
        target_paths,
        target_node_ids,
        evidence_observation_ids: proposal.evidence_observation_ids.clone(),
        source_ids: proposal.source_ids.clone(),
        created_at: proposal.created_at.clone(),
        updated_at: proposal.updated_at.clone(),
        has_conflict: proposal.state == ProposalState::Conflicted
            || proposal
                .commit
                .as_ref()
                .is_some_and(|commit| commit.conflict.is_some()),
        last_error: proposal.last_error.clone(),
    }
}

pub(crate) fn list_proposals(
    service: &MindSpaceService,
    state_filter: Option<&str>,
    limit: u16,
    offset: u32,
) -> Result<UiMindSpaceProposalPage, String> {
    let space_id = service.space().space_id.clone();
    let parsed_state = match state_filter
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value) => Some(ProposalState::parse(value).map_err(|error| error.to_string())?),
        None => None,
    };
    let mut proposals = service
        .state()
        .list_proposals(&space_id, parsed_state)
        .map_err(|error| error.to_string())?;
    proposals.retain(|proposal| proposal.origin.actor != "user");
    proposals.sort_by(|left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            .then_with(|| right.created_at.cmp(&left.created_at))
            .then_with(|| left.proposal_id.cmp(&right.proposal_id))
    });
    let total = proposals.len() as u64;
    let offset_usize = offset as usize;
    let limit_usize = (limit as usize).max(1);
    let items: Vec<UiMindSpaceProposalSummary> = proposals
        .iter()
        .skip(offset_usize)
        .take(limit_usize)
        .map(|proposal| proposal_summary(service, proposal))
        .collect();
    Ok(UiMindSpaceProposalPage {
        space_id,
        truncated: offset_usize + items.len() < total as usize,
        items,
        total,
        limit: limit as u32,
        offset,
    })
}

const DIFF_MAX_LINES: usize = 600;
const DIFF_LCS_CELL_LIMIT: usize = 400_000;

/// Bounded line diff. Exact LCS for small middles, explicit replacement block
/// for large ones; never silently hides truncation.
fn line_diff(base: &str, candidate: &str) -> (Vec<UiMindSpaceDiffLine>, bool) {
    let old: Vec<&str> = base.lines().collect();
    let new: Vec<&str> = candidate.lines().collect();
    let mut prefix = 0usize;
    while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < old.len().saturating_sub(prefix)
        && suffix < new.len().saturating_sub(prefix)
        && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let old_mid = &old[prefix..old.len() - suffix];
    let new_mid = &new[prefix..new.len() - suffix];
    let mut lines: Vec<UiMindSpaceDiffLine> = Vec::new();
    let mut truncated = false;
    let context_start = prefix.saturating_sub(8);
    for (index, line) in old.iter().enumerate().take(prefix).skip(context_start) {
        lines.push(UiMindSpaceDiffLine {
            kind: "context".to_owned(),
            text: (*line).to_owned(),
            old_line: Some(index as u32 + 1),
            new_line: Some(index as u32 + 1),
        });
    }
    let lcs_fits = old_mid.len().saturating_mul(new_mid.len()) <= DIFF_LCS_CELL_LIMIT
        && old_mid.len() <= 1000
        && new_mid.len() <= 1000;
    if lcs_fits {
        let rows = old_mid.len() + 1;
        let cols = new_mid.len() + 1;
        let mut table = vec![0u32; rows * cols];
        let at = |row: usize, col: usize| row * cols + col;
        for i in (0..old_mid.len()).rev() {
            for j in (0..new_mid.len()).rev() {
                table[at(i, j)] = if old_mid[i] == new_mid[j] {
                    table[at(i + 1, j + 1)] + 1
                } else {
                    table[at(i + 1, j)].max(table[at(i, j + 1)])
                };
            }
        }
        let (mut i, mut j) = (0usize, 0usize);
        while i < old_mid.len() && j < new_mid.len() {
            if old_mid[i] == new_mid[j] {
                lines.push(UiMindSpaceDiffLine {
                    kind: "context".to_owned(),
                    text: old_mid[i].to_owned(),
                    old_line: Some((prefix + i) as u32 + 1),
                    new_line: Some((prefix + j) as u32 + 1),
                });
                i += 1;
                j += 1;
            } else if table[at(i + 1, j)] >= table[at(i, j + 1)] {
                lines.push(UiMindSpaceDiffLine {
                    kind: "remove".to_owned(),
                    text: old_mid[i].to_owned(),
                    old_line: Some((prefix + i) as u32 + 1),
                    new_line: None,
                });
                i += 1;
            } else {
                lines.push(UiMindSpaceDiffLine {
                    kind: "add".to_owned(),
                    text: new_mid[j].to_owned(),
                    old_line: None,
                    new_line: Some((prefix + j) as u32 + 1),
                });
                j += 1;
            }
        }
        while i < old_mid.len() {
            lines.push(UiMindSpaceDiffLine {
                kind: "remove".to_owned(),
                text: old_mid[i].to_owned(),
                old_line: Some((prefix + i) as u32 + 1),
                new_line: None,
            });
            i += 1;
        }
        while j < new_mid.len() {
            lines.push(UiMindSpaceDiffLine {
                kind: "add".to_owned(),
                text: new_mid[j].to_owned(),
                old_line: None,
                new_line: Some((prefix + j) as u32 + 1),
            });
            j += 1;
        }
    } else {
        truncated = true;
        for (index, line) in old_mid.iter().enumerate().take(200) {
            lines.push(UiMindSpaceDiffLine {
                kind: "remove".to_owned(),
                text: (*line).to_owned(),
                old_line: Some((prefix + index) as u32 + 1),
                new_line: None,
            });
        }
        lines.push(UiMindSpaceDiffLine {
            kind: "truncated".to_owned(),
            text: format!(
                "diff too large: {} removed lines, {} added lines omitted",
                old_mid.len(),
                new_mid.len()
            ),
            old_line: None,
            new_line: None,
        });
        for (index, line) in new_mid.iter().enumerate().take(200) {
            lines.push(UiMindSpaceDiffLine {
                kind: "add".to_owned(),
                text: (*line).to_owned(),
                old_line: None,
                new_line: Some((prefix + index) as u32 + 1),
            });
        }
    }
    for offset in 0..suffix.min(8) {
        let old_index = old.len() - suffix + offset;
        let new_index = new.len() - suffix + offset;
        lines.push(UiMindSpaceDiffLine {
            kind: "context".to_owned(),
            text: old[old_index].to_owned(),
            old_line: Some(old_index as u32 + 1),
            new_line: Some(new_index as u32 + 1),
        });
    }
    if lines.len() > DIFF_MAX_LINES {
        truncated = true;
        lines.truncate(DIFF_MAX_LINES);
        lines.push(UiMindSpaceDiffLine {
            kind: "truncated".to_owned(),
            text: "diff truncated; open both versions to compare the rest".to_owned(),
            old_line: None,
            new_line: None,
        });
    }
    (lines, truncated)
}

fn proposal_target(
    service: &MindSpaceService,
    proposal: &Proposal,
) -> Option<UiMindSpaceProposalTarget> {
    let preview: ProposalPreview = preview_proposal(
        service.state(),
        service.space(),
        service.vault(),
        service.blobs(),
        proposal,
        256 * 1024,
        &leveler_mindspace::model::now_utc_rfc3339(),
    )
    .ok()?;
    let (diff, diff_truncated) = match (
        preview.base_content.as_deref(),
        preview.candidate_content.as_deref(),
    ) {
        (Some(base), Some(candidate)) => line_diff(base, candidate),
        (None, Some(candidate)) => line_diff("", candidate),
        _ => (Vec::new(), false),
    };
    Some(UiMindSpaceProposalTarget {
        node_id: preview.node_id,
        path: preview.path,
        change_kind: proposal.kind.as_str().to_owned(),
        base_revision_id: preview.base_revision_id,
        base_content_hash: preview.base_hash,
        base_content: preview.base_content,
        candidate_content: preview.candidate_content,
        current_content: preview.current_content,
        current_content_hash: preview.current_content_hash,
        current_revision_id: preview.current_revision_id,
        current_exists: preview.current_exists,
        preview_truncated: preview.truncated,
        conflict_reason: if matches!(
            proposal.state,
            ProposalState::Applied | ProposalState::Rejected
        ) {
            None
        } else {
            proposal.last_error.clone().or(preview.conflict_reason)
        },
        diff,
        diff_truncated,
    })
}

pub(crate) fn read_proposal(
    service: &MindSpaceService,
    proposal_id: &str,
) -> Result<UiMindSpaceProposalDetail, String> {
    let space_id = service.space().space_id.clone();
    let proposal = service
        .state()
        .get_proposal(&space_id, proposal_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("proposal {proposal_id} not found"))?;
    if proposal.origin.actor == "user" {
        return Err(format!("proposal {proposal_id} not found"));
    }
    let summary = proposal_summary(service, &proposal);
    let decision = proposal
        .decision
        .as_ref()
        .map(|decision| UiMindSpaceProposalDecision {
            actor_principal: decision.actor_principal.clone(),
            decided_at: decision.decided_at.clone(),
            action: decision.action.as_str().to_owned(),
            reason: decision.reason.clone(),
            content_hash: decision.content_hash.clone(),
        });
    let commit = proposal
        .commit
        .as_ref()
        .map(|commit| UiMindSpaceProposalCommit {
            attempt: commit.attempt,
            lease_generation: commit.lease_generation,
            intent_id: commit.intent_id.clone(),
            applied_at: commit.applied_at.clone(),
            conflict: commit.conflict.clone(),
            revision_ids: commit.revision_ids.clone(),
        });
    let base_targets = proposal
        .base_targets
        .iter()
        .map(|target| UiMindSpaceProposalBaseTarget {
            node_id: target.node_id.clone(),
            path: target.path.clone(),
            base_revision_id: target.base_revision_id.clone(),
            base_content_hash: target.base_content_hash.clone(),
        })
        .collect();
    let mut evidence = Vec::new();
    let mut source_ids: BTreeSet<String> = proposal.source_ids.iter().cloned().collect();
    for observation_id in proposal.evidence_observation_ids.iter().take(32) {
        if let Ok(Some(observation)) = service.state().get_observation(&space_id, observation_id) {
            if let Some(source_id) = &observation.source_id {
                source_ids.insert(source_id.clone());
            }
            evidence.push(observation_view(&observation, 4096));
        }
    }
    let mut sources = Vec::new();
    for source_id in source_ids.iter().take(32) {
        if let Ok(Some(source)) = service.state().get_source(&space_id, source_id) {
            sources.push(source_view(&source));
        }
    }
    let events = service
        .state()
        .list_proposal_events(proposal_id)
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(|event| UiMindSpaceProposalEvent {
            id: event.id,
            action: event.action,
            actor: event.actor,
            at: event.at,
            detail: event.detail,
        })
        .collect();
    let mut attention_issue_ids = Vec::new();
    if let Ok(issues) = service.state().list_knowledge_issues(&space_id, None, None) {
        for issue in issues {
            if issue
                .observation_ids
                .iter()
                .any(|id| proposal.evidence_observation_ids.contains(id))
                && !attention_issue_ids.contains(&issue.issue_id)
            {
                attention_issue_ids.push(issue.issue_id);
            }
        }
    }
    Ok(UiMindSpaceProposalDetail {
        proposal: summary,
        operation_id: proposal.origin.operation_id.clone(),
        decision,
        commit,
        base_targets,
        target: proposal_target(service, &proposal),
        evidence,
        sources,
        events,
        attention_issue_ids,
    })
}

fn issue_summary(service: &MindSpaceService, issue: &KnowledgeIssue) -> UiMindSpaceIssueSummary {
    let node = issue.node_id.as_deref().and_then(|node_id| {
        service
            .state()
            .get_node(&service.space().space_id, node_id)
            .ok()
            .flatten()
    });
    UiMindSpaceIssueSummary {
        issue_id: issue.issue_id.clone(),
        kind: issue_kind_str(issue.kind),
        status: issue.status.as_str().to_owned(),
        reason: issue.reason.clone(),
        node_id: issue.node_id.clone(),
        node_title: node.as_ref().map(|node| node.title.clone()),
        node_path: node.as_ref().map(|node| node.path.clone()),
        observation_count: issue.observation_ids.len() as u64,
        source_count: issue.source_ids.len() as u64,
        revision: issue.revision,
        created_at: issue.created_at.clone(),
        updated_at: issue.updated_at.clone(),
        resolved_at: issue.resolved_at.clone(),
    }
}

pub(crate) fn list_issues(
    service: &MindSpaceService,
    status_filter: Option<&str>,
    kind_filter: Option<&str>,
    limit: u16,
    offset: u32,
) -> Result<UiMindSpaceIssuePage, String> {
    let space_id = service.space().space_id.clone();
    let status = match status_filter
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value) => Some(IssueStatus::parse(value).map_err(|error| error.to_string())?),
        None => None,
    };
    let kind = match kind_filter.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => Some(IssueKind::parse(value).map_err(|error| error.to_string())?),
        None => None,
    };
    let mut issues = service
        .state()
        .list_knowledge_issues(&space_id, status, kind)
        .map_err(|error| error.to_string())?;
    issues.sort_by(|left, right| {
        right
            .updated_at
            .cmp(&left.updated_at)
            .then_with(|| left.issue_id.cmp(&right.issue_id))
    });
    let total = issues.len() as u64;
    let offset_usize = offset as usize;
    let limit_usize = (limit as usize).max(1);
    let items: Vec<UiMindSpaceIssueSummary> = issues
        .iter()
        .skip(offset_usize)
        .take(limit_usize)
        .map(|issue| issue_summary(service, issue))
        .collect();
    Ok(UiMindSpaceIssuePage {
        space_id,
        truncated: offset_usize + items.len() < total as usize,
        items,
        total,
        limit: limit as u32,
        offset,
    })
}

pub(crate) fn read_issue(
    service: &MindSpaceService,
    issue_id: &str,
) -> Result<UiMindSpaceIssue, String> {
    let space_id = service.space().space_id.clone();
    let issue = service
        .state()
        .get_knowledge_issue(&space_id, issue_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("knowledge issue {issue_id} not found"))?;
    let summary = issue_summary(service, &issue);
    let mut observations = Vec::new();
    let mut source_ids: BTreeSet<String> = issue.source_ids.iter().cloned().collect();
    for observation_id in issue.observation_ids.iter().take(32) {
        if let Ok(Some(observation)) = service.state().get_observation(&space_id, observation_id) {
            if let Some(source_id) = &observation.source_id {
                source_ids.insert(source_id.clone());
            }
            observations.push(observation_view(&observation, 4096));
        }
    }
    let mut sources = Vec::new();
    for source_id in source_ids.iter().take(32) {
        if let Ok(Some(source)) = service.state().get_source(&space_id, source_id) {
            sources.push(source_view(&source));
        }
    }
    let node = issue
        .node_id
        .as_deref()
        .and_then(|node_id| service.state().get_node(&space_id, node_id).ok().flatten())
        .map(|node| node_summary(&node));
    let events = service
        .state()
        .list_issue_events(issue_id)
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(|event| UiMindSpaceProposalEvent {
            id: event.id,
            action: event.action,
            actor: event.actor,
            at: event.at,
            detail: event.detail,
        })
        .collect();
    let reassessment_proposal_ids = issue
        .detail
        .as_ref()
        .and_then(|detail| detail.get("last_reassessment"))
        .and_then(|detail| detail.get("proposal_ids"))
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .take(32)
                .collect()
        })
        .unwrap_or_default();
    Ok(UiMindSpaceIssue {
        issue: summary,
        observations,
        sources,
        node,
        events,
        reassessment_proposal_ids,
        detail: issue.detail.clone(),
    })
}

fn push_finding(
    findings: &mut Vec<UiMindSpaceHealthFinding>,
    max: usize,
    finding: UiMindSpaceHealthFinding,
) -> bool {
    if findings.len() >= max {
        return false;
    }
    findings.push(finding);
    true
}

const MAX_ASSET_SUMMARY_SOURCES: usize = 64;
const MAX_ASSET_CHUNK_TEXT_CHARS: usize = 4000;

fn asset_summary_from(
    service: &MindSpaceService,
    asset: &leveler_mindspace::Asset,
    related_node_count: Option<u64>,
) -> UiMindSpaceAssetSummary {
    let (state_code, available, _) = service.inspect_asset(asset);
    let space_id = &asset.space_id;
    let chunk_count = service
        .state()
        .count_asset_chunks(space_id, &asset.asset_id)
        .unwrap_or(0) as u64;
    let links = service
        .state()
        .list_asset_source_links(space_id, &asset.asset_id)
        .unwrap_or_default();
    let source_ids: Vec<String> = links
        .iter()
        .map(|link| link.source_id.clone())
        .take(MAX_ASSET_SUMMARY_SOURCES)
        .collect();
    let related_node_count = related_node_count.unwrap_or_else(|| {
        let source_set: std::collections::HashSet<String> =
            links.iter().map(|link| link.source_id.clone()).collect();
        service
            .state()
            .list_nodes_referencing_sources(space_id, &source_set)
            .map(|nodes| nodes.len() as u64)
            .unwrap_or(0)
    });
    UiMindSpaceAssetSummary {
        asset_id: asset.asset_id.clone(),
        original_filename: asset.original_filename.clone(),
        display_name: asset.display_name.clone(),
        asset_kind: asset.asset_kind.as_str().to_owned(),
        mime_type: asset.mime_type.clone(),
        size_bytes: asset.size_bytes,
        content_hash: asset.content_hash.clone(),
        storage_kind: asset.storage_kind.as_str().to_owned(),
        parse_status: asset.parse_status.as_str().to_owned(),
        index_state: asset.index_state.clone(),
        storage_state: state_code.clone(),
        available,
        availability: if available {
            "verified".to_owned()
        } else {
            state_code
        },
        parse_error: asset
            .parse_error
            .as_ref()
            .map(|error| bounded_string(error, 600)),
        parser_name: asset.parser_name.clone(),
        parser_version: asset.parser_version.clone(),
        chunk_count,
        related_node_count,
        source_ids,
        created_at: asset.created_at.clone(),
        updated_at: asset.updated_at.clone(),
        metadata: if asset.metadata.as_object().is_none_or(|map| map.is_empty()) {
            None
        } else {
            Some(asset.metadata.clone())
        },
    }
}

pub(crate) fn list_assets(
    service: &MindSpaceService,
    parse_status: Option<&str>,
    limit: u16,
    offset: u32,
) -> Result<UiMindSpaceAssetPage, String> {
    let space_id = service.space().space_id.clone();
    let filter = parse_status
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let all = service
        .list_assets(false)
        .map_err(|error| error.to_string())?;
    let nodes = service
        .state()
        .list_nodes(&space_id, false)
        .map_err(|error| error.to_string())?;
    let mut filtered: Vec<leveler_mindspace::Asset> = all
        .into_iter()
        .filter(|asset| filter.is_none_or(|wanted| asset.parse_status.as_str() == wanted))
        .collect();
    let total = filtered.len();
    let limit = limit.clamp(1, MINDSPACE_NODE_PAGE_MAX) as usize;
    let offset = offset as usize;
    let truncated = offset.saturating_add(limit) < total;
    filtered = filtered.into_iter().skip(offset).take(limit).collect();
    let mut items = Vec::with_capacity(filtered.len());
    for asset in filtered {
        let links = service
            .state()
            .list_asset_source_links(&space_id, &asset.asset_id)
            .unwrap_or_default();
        let source_set: std::collections::HashSet<String> =
            links.iter().map(|link| link.source_id.clone()).collect();
        let related = nodes
            .iter()
            .filter(|node| node.source_ids.iter().any(|id| source_set.contains(id)))
            .count() as u64;
        items.push(asset_summary_from(service, &asset, Some(related)));
    }
    Ok(UiMindSpaceAssetPage {
        space_id,
        items,
        total: total as u64,
        limit: limit as u32,
        offset: offset.min(u32::MAX as usize) as u32,
        truncated,
    })
}

pub(crate) fn read_asset(
    service: &MindSpaceService,
    asset_id: &str,
    max_original_bytes: u32,
    max_chunks: u16,
) -> Result<UiMindSpaceAssetDetail, String> {
    let space_id = service.space().space_id.clone();
    let asset = service
        .get_asset(asset_id)
        .map_err(|error| error.to_string())?;
    if !asset.is_active() {
        return Err(format!("asset {asset_id} was forgotten"));
    }
    let external_authorized = asset.storage_kind != leveler_mindspace::AssetStorageKind::External
        || asset
            .metadata
            .get("extraction_authorized")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
    let allow_original = external_authorized
        && matches!(
            asset.asset_kind,
            leveler_mindspace::AssetKind::Pdf
                | leveler_mindspace::AssetKind::Image
                | leveler_mindspace::AssetKind::Text
        )
        && max_original_bytes > 0;
    let preview = service
        .asset_preview(
            asset_id,
            if allow_original {
                usize::try_from(max_original_bytes).unwrap_or(usize::MAX)
            } else {
                0
            },
            usize::from(max_chunks.clamp(1, MINDSPACE_NODE_PAGE_MAX)),
        )
        .map_err(|error| error.to_string())?;
    let related_nodes: Vec<UiMindSpaceNodeSummary> =
        preview.related_nodes.iter().map(node_summary).collect();
    let summary = asset_summary_from(service, &preview.asset, Some(related_nodes.len() as u64));
    let chunks: Vec<UiMindSpaceAssetChunk> = preview
        .chunks
        .into_iter()
        .map(|chunk| {
            let (text, truncated) = bounded_text_chars(&chunk.text, MAX_ASSET_CHUNK_TEXT_CHARS);
            UiMindSpaceAssetChunk {
                chunk_id: chunk.chunk_id,
                chunk_index: chunk.chunk_index,
                page_number: chunk.page_number,
                paragraph_index: chunk.paragraph_index,
                source_id: chunk.source_id,
                origin: chunk.origin.as_str().to_owned(),
                text_hash: chunk.text_hash,
                text,
                text_truncated: truncated,
                locator: Some(chunk.locator),
                created_at: chunk.created_at,
            }
        })
        .collect();
    let links = service
        .state()
        .list_asset_source_links(&space_id, &asset.asset_id)
        .unwrap_or_default();
    let mut sources = Vec::new();
    for link in links.iter().take(MAX_ASSET_SUMMARY_SOURCES) {
        if let Ok(Some(source)) = service.state().get_source(&space_id, &link.source_id) {
            sources.push(source_view(&source));
        }
    }
    let original_base64 = preview
        .original_bytes
        .as_ref()
        .map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes));
    let preview_mode = if original_base64.is_some() {
        "original".to_owned()
    } else if !chunks.is_empty() {
        "extracted_text".to_owned()
    } else if !preview.available || external_authorized || allow_original {
        "unavailable".to_owned()
    } else {
        "authorization_required".to_owned()
    };
    Ok(UiMindSpaceAssetDetail {
        asset: summary,
        chunks,
        chunks_total: service
            .state()
            .count_asset_chunks(&space_id, &asset.asset_id)
            .unwrap_or(0) as u64,
        chunks_truncated: preview.chunks_truncated,
        related_nodes,
        sources,
        original_base64,
        original_mime: asset.mime_type.clone(),
        original_truncated: preview.original_truncated,
        preview_mode,
        visual_analyses: Vec::new(),
        vision_models: Vec::new(),
        default_vision_model: None,
        vision_unavailable_reason: None,
        vision_unavailable_code: None,
    })
}

pub(crate) fn search_assets(
    service: &MindSpaceService,
    query: &str,
    limit: u16,
    offset: u32,
) -> Result<UiMindSpaceAssetSearchPage, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("asset search query must not be empty".to_owned());
    }
    let response = service
        .search_assets(query, limit as usize, offset as usize)
        .map_err(|error| error.to_string())?;
    Ok(UiMindSpaceAssetSearchPage {
        space_id: response.space_id,
        query: response.query,
        items: response
            .results
            .into_iter()
            .map(|hit| UiMindSpaceAssetSearchHit {
                asset_id: hit.asset_id,
                original_filename: hit.original_filename,
                display_name: hit.display_name,
                asset_kind: hit.asset_kind,
                content_hash: hit.content_hash,
                parse_status: hit.parse_status,
                chunk_id: hit.chunk_id,
                chunk_index: hit.chunk_index,
                page_number: hit.page_number,
                paragraph_index: hit.paragraph_index,
                source_id: hit.source_id,
                snippet: bounded_string(&hit.snippet, 600),
                score: hit.score,
                match_kind: hit.match_kind,
                origin: hit.origin,
                locator: hit.locator,
                available: hit.available,
                availability: hit.availability,
            })
            .collect(),
        truncated: response.truncated,
    })
}

fn bounded_text_chars(text: &str, max_chars: usize) -> (String, bool) {
    if text.chars().count() <= max_chars {
        return (text.to_owned(), false);
    }
    let prefix: String = text.chars().take(max_chars).collect();
    (prefix, true)
}

pub(crate) fn health_report(
    service: &MindSpaceService,
    watcher_last_error: Option<String>,
) -> Result<UiMindSpaceHealth, String> {
    let space_id = service.space().space_id.clone();
    let report: HealthReport = service.health().map_err(|error| error.to_string())?;
    let max = MINDSPACE_HEALTH_FINDINGS_MAX as usize;
    let mut findings: Vec<UiMindSpaceHealthFinding> = Vec::new();
    let mut truncated = false;
    let mut add = |findings: &mut Vec<UiMindSpaceHealthFinding>,
                   finding: UiMindSpaceHealthFinding| {
        if !push_finding(findings, max, finding) {
            truncated = true;
        }
    };
    for conflict in &report.identity_conflicts {
        add(
            &mut findings,
            UiMindSpaceHealthFinding {
                kind: "identity_conflict".to_owned(),
                severity: "error".to_owned(),
                node_id: Some(conflict.node_id.clone()),
                path: Some(conflict.path_a.clone()),
                relation_id: None,
                detail: format!(
                    "duplicate node id across {} and {}{}",
                    conflict.path_a,
                    conflict.path_b,
                    conflict
                        .detail
                        .as_ref()
                        .map(|detail| format!(": {detail}"))
                        .unwrap_or_default()
                ),
            },
        );
    }
    for issue in report.parse_errors.iter().chain(report.issues.iter()) {
        add(
            &mut findings,
            UiMindSpaceHealthFinding {
                kind: if report.parse_errors.contains(issue) {
                    "parse_error".to_owned()
                } else {
                    "vault_issue".to_owned()
                },
                severity: "error".to_owned(),
                node_id: issue.node_id.clone(),
                path: Some(issue.path.clone()),
                relation_id: None,
                detail: format!("{}: {}", issue.kind, issue.detail),
            },
        );
    }
    for link in &report.broken_links {
        add(
            &mut findings,
            UiMindSpaceHealthFinding {
                kind: "broken_link".to_owned(),
                severity: "warning".to_owned(),
                node_id: Some(link.from_node_id.clone()),
                path: Some(link.from_path.clone()),
                relation_id: None,
                detail: format!(
                    "unresolved wikilink to `{}`{}",
                    link.target_text,
                    if link.embed { " (embed)" } else { "" }
                ),
            },
        );
    }
    for relation in &report.dangling_relations {
        add(
            &mut findings,
            UiMindSpaceHealthFinding {
                kind: "dangling_relation".to_owned(),
                severity: "warning".to_owned(),
                node_id: Some(relation.from_node_id.clone()),
                path: None,
                relation_id: Some(relation.relation_id.clone()),
                detail: format!(
                    "{} -> {} ({})",
                    relation.from_node_id,
                    relation.to_node_id,
                    relation.relation_type.as_str()
                ),
            },
        );
    }
    for missing in &report.missing_files {
        add(
            &mut findings,
            UiMindSpaceHealthFinding {
                kind: "missing_file".to_owned(),
                severity: "error".to_owned(),
                node_id: Some(missing.node_id.clone()),
                path: Some(missing.path.clone()),
                relation_id: None,
                detail: missing.detail.clone(),
            },
        );
    }
    for mismatch in &report.hash_mismatches {
        add(
            &mut findings,
            UiMindSpaceHealthFinding {
                kind: "hash_mismatch".to_owned(),
                severity: "error".to_owned(),
                node_id: Some(mismatch.node_id.clone()),
                path: Some(mismatch.path.clone()),
                relation_id: None,
                detail: format!(
                    "expected {} but file is {}",
                    mismatch.expected_hash, mismatch.actual_hash
                ),
            },
        );
    }
    for blob in &report.missing_blobs {
        add(
            &mut findings,
            UiMindSpaceHealthFinding {
                kind: "missing_blob".to_owned(),
                severity: "error".to_owned(),
                node_id: Some(blob.node_id.clone()),
                path: None,
                relation_id: None,
                detail: format!(
                    "revision {} blob {}: {}",
                    blob.revision_id, blob.content_hash, blob.reason
                ),
            },
        );
    }
    for adoption in &report.pending_adoptions {
        add(
            &mut findings,
            UiMindSpaceHealthFinding {
                kind: "pending_adoption".to_owned(),
                severity: "warning".to_owned(),
                node_id: None,
                path: Some(adoption.path.clone()),
                relation_id: None,
                detail: adoption.error.clone(),
            },
        );
    }
    for intent in &report.pending_intents {
        add(
            &mut findings,
            UiMindSpaceHealthFinding {
                kind: "pending_intent".to_owned(),
                severity: "warning".to_owned(),
                node_id: intent.node_id.clone(),
                path: Some(intent.target_path.clone()),
                relation_id: None,
                detail: format!("commit intent {} is {}", intent.intent_id, intent.phase),
            },
        );
    }
    for intent in &report.critical_intents {
        add(
            &mut findings,
            UiMindSpaceHealthFinding {
                kind: "critical_intent".to_owned(),
                severity: "error".to_owned(),
                node_id: intent.node_id.clone(),
                path: Some(intent.target_path.clone()),
                relation_id: None,
                detail: format!("critical commit intent {}", intent.intent_id),
            },
        );
    }
    for tombstone in &report.pending_tombstones {
        add(
            &mut findings,
            UiMindSpaceHealthFinding {
                kind: "pending_tombstone".to_owned(),
                severity: "warning".to_owned(),
                node_id: None,
                path: tombstone.target_path.clone(),
                relation_id: None,
                detail: format!(
                    "tombstone {} ({}) is {}",
                    tombstone.tombstone_id, tombstone.reason, tombstone.status
                ),
            },
        );
    }
    for record in &report.quarantine {
        add(
            &mut findings,
            UiMindSpaceHealthFinding {
                kind: "quarantine".to_owned(),
                severity: "warning".to_owned(),
                node_id: None,
                path: record.path.clone(),
                relation_id: None,
                detail: record.detail.clone(),
            },
        );
    }
    if report.index.status != "ok" || report.index.dirty {
        add(
            &mut findings,
            UiMindSpaceHealthFinding {
                kind: "index".to_owned(),
                severity: if report.index.dirty {
                    "warning".to_owned()
                } else {
                    "error".to_owned()
                },
                node_id: None,
                path: None,
                relation_id: None,
                detail: report
                    .index
                    .detail
                    .clone()
                    .unwrap_or_else(|| format!("index status {}", report.index.status)),
            },
        );
    }
    if let Ok(assets) = service.list_assets(false) {
        for asset in assets {
            let (state_code, available, detail) = service.inspect_asset(&asset);
            if !available {
                add(
                    &mut findings,
                    UiMindSpaceHealthFinding {
                        kind: if asset.storage_kind == leveler_mindspace::AssetStorageKind::External
                        {
                            "asset_external_unavailable".to_owned()
                        } else if state_code == "mismatch" {
                            "asset_hash_mismatch".to_owned()
                        } else {
                            "asset_missing".to_owned()
                        },
                        severity: "error".to_owned(),
                        node_id: Some(asset.asset_id.clone()),
                        path: asset.storage_path.clone(),
                        relation_id: None,
                        detail: format!(
                            "{}: {}",
                            asset.original_filename,
                            detail.unwrap_or(state_code)
                        ),
                    },
                );
            }
            if matches!(
                asset.parse_status,
                leveler_mindspace::asset::ParseStatus::Failed
                    | leveler_mindspace::asset::ParseStatus::TextUnavailable
            ) {
                add(
                    &mut findings,
                    UiMindSpaceHealthFinding {
                        kind: "asset_parse_issue".to_owned(),
                        severity: "warning".to_owned(),
                        node_id: Some(asset.asset_id.clone()),
                        path: asset.storage_path.clone(),
                        relation_id: None,
                        detail: format!(
                            "{}: {} ({})",
                            asset.original_filename,
                            asset.parse_status.as_str(),
                            asset.parse_error.unwrap_or_default()
                        ),
                    },
                );
            }
            if asset.index_state == "failed" {
                add(
                    &mut findings,
                    UiMindSpaceHealthFinding {
                        kind: "asset_index".to_owned(),
                        severity: "warning".to_owned(),
                        node_id: Some(asset.asset_id.clone()),
                        path: asset.storage_path.clone(),
                        relation_id: None,
                        detail: format!("{}: search index sync failed", asset.original_filename),
                    },
                );
            }
        }
    }
    if let Some(error) = watcher_last_error.as_ref() {
        add(
            &mut findings,
            UiMindSpaceHealthFinding {
                kind: "watcher".to_owned(),
                severity: "error".to_owned(),
                node_id: None,
                path: None,
                relation_id: None,
                detail: error.clone(),
            },
        );
    }
    let state = service.state();
    let pending_proposals = state
        .list_proposals(&space_id, None)
        .map(|proposals| {
            proposals
                .into_iter()
                .filter(|proposal| {
                    proposal.origin.actor != "user"
                        && matches!(
                            proposal.state,
                            ProposalState::Pending
                                | ProposalState::Approved
                                | ProposalState::Deferred
                                | ProposalState::Conflicted
                        )
                })
                .count() as u64
        })
        .unwrap_or(0);
    let pending_issues = state
        .list_knowledge_issues(&space_id, None, None)
        .map(|issues| {
            issues
                .into_iter()
                .filter(|issue| issue.status.is_open_work())
                .count() as u64
        })
        .unwrap_or(0);
    let ok = report.status == "ok" && findings.iter().all(|finding| finding.severity != "error");
    Ok(UiMindSpaceHealth {
        space_id,
        generated_at: report.generated_at,
        status: if ok { "ok".to_owned() } else { report.status },
        ok,
        vault_path: report.vault_path,
        state_path: report.state_path,
        index: UiMindSpaceIndexHealth {
            status: report.index.status,
            dirty: report.index.dirty,
            detail: report.index.detail,
            indexed_nodes: report.index.indexed_nodes.map(|count| count as u64),
            indexed_assets: None,
        },
        findings,
        truncated,
        pending_proposals,
        pending_issues,
        watcher_last_error,
    })
}

pub(crate) fn migration_plan(
    service: &MindSpaceService,
) -> Result<UiMindSpaceMigrationPlan, String> {
    let plan =
        leveler_mindspace::plan_layout_migration(service).map_err(|error| error.to_string())?;
    let mut ui = UiMindSpaceMigrationPlan {
        current_layout: plan.current_layout,
        target_layout: plan.target_layout,
        renames: plan
            .renames
            .iter()
            .map(|rename| UiMindSpaceMigrationRename {
                from: rename.from.clone(),
                to: rename.to.clone(),
                kind: rename.kind.clone(),
            })
            .collect(),
        conflicts: plan
            .conflicts
            .iter()
            .map(|conflict| UiMindSpaceMigrationConflict {
                path: conflict.path.clone(),
                kind: conflict.kind.clone(),
                detail: conflict.detail.clone(),
            })
            .collect(),
        warnings: plan.warnings,
        pending_proposals: plan.pending_proposals as u64,
        safe_to_apply: plan.can_apply,
        plan_hash: String::new(),
    };
    let encoded = serde_json::to_vec(&ui).map_err(|error| error.to_string())?;
    ui.plan_hash = blake3::hash(&encoded).to_hex().to_string();
    Ok(ui)
}

pub(crate) fn migration_result_view(
    outcome: leveler_mindspace::LayoutMigrationOutcome,
) -> leveler_client_protocol::UiMindSpaceMigrationResult {
    let plan = UiMindSpaceMigrationPlan {
        current_layout: outcome.plan.current_layout,
        target_layout: outcome.plan.target_layout,
        renames: outcome
            .plan
            .renames
            .iter()
            .map(|rename| UiMindSpaceMigrationRename {
                from: rename.from.clone(),
                to: rename.to.clone(),
                kind: rename.kind.clone(),
            })
            .collect(),
        conflicts: outcome
            .plan
            .conflicts
            .iter()
            .map(|conflict| UiMindSpaceMigrationConflict {
                path: conflict.path.clone(),
                kind: conflict.kind.clone(),
                detail: conflict.detail.clone(),
            })
            .collect(),
        warnings: outcome.plan.warnings,
        pending_proposals: outcome.plan.pending_proposals as u64,
        safe_to_apply: outcome.plan.can_apply,
        plan_hash: String::new(),
    };
    leveler_client_protocol::UiMindSpaceMigrationResult {
        plan,
        applied: outcome.applied,
        nodes_updated: outcome.nodes_updated as u64,
        index_rebuilt: outcome.index_rebuilt,
        error: None,
    }
}

pub(crate) fn action_failed(action: &str, message: impl Into<String>) -> UiMindSpaceActionResult {
    UiMindSpaceActionResult {
        action: action.to_owned(),
        status: "failed".to_owned(),
        ok: false,
        message: message.into(),
        ..UiMindSpaceActionResult::default()
    }
}

pub(crate) fn action_failed_error(
    action: &str,
    error: &leveler_mindspace::MindSpaceError,
) -> UiMindSpaceActionResult {
    let mut result = action_failed(action, error.to_string());
    result.error_code = Some(error.code().to_owned());
    result
}

#[cfg(test)]
mod graph_projection_tests {
    use super::graph;
    use leveler_mindspace::{MindSpaceConfig, MindSpaceService, SpaceKind, init_space};
    use std::fs;

    fn note(content: &str) -> String {
        format!("---\nmkp_version: 1\nmkp_type: note\nmkp_status: active\n---\n{content}")
    }

    #[test]
    fn per_note_links_and_counts_are_complete_even_when_the_overview_is_sampled() {
        let dir = tempfile::tempdir().unwrap();
        let mut config =
            MindSpaceConfig::for_paths(dir.path().join("vault"), dir.path().join("state"));
        config.enabled = true;
        let space = init_space(&config, "Links", SpaceKind::Personal).unwrap();
        let folder = config.vault_path.join("01-Projects");
        for part in ["A", "B"] {
            fs::create_dir_all(folder.join(part)).unwrap();
            fs::write(folder.join(part).join("Weekly.md"), note("# Weekly\n")).unwrap();
        }
        for i in 0..101 {
            fs::write(
                folder.join(format!("A/Note{i}.md")),
                note(&format!(
                    "# Note{i}\n\n[[Weekly]] [[01-Projects/B/Weekly]] [[01-Projects/B/Weekly]]"
                )),
            )
            .unwrap();
        }
        let service = MindSpaceService::open_existing(&config, Some(&space.space_id)).unwrap();
        service.reconcile().unwrap();
        let nodes = service.state().list_nodes(&space.space_id, false).unwrap();
        let beta = nodes
            .iter()
            .find(|n| n.path == "01-Projects/B/Weekly.md")
            .unwrap();
        let alpha = nodes.iter().find(|n| n.title == "Note1").unwrap();
        let paths = service.state().live_node_paths(&space.space_id).unwrap();
        let dirs = super::build_directories(&service, &paths);
        assert_eq!(
            service
                .state()
                .recently_modified_nodes(&space.space_id, 8)
                .unwrap()
                .len(),
            8
        );
        assert_eq!(
            dirs.iter()
                .find(|d| d.path == "01-Projects")
                .unwrap()
                .node_count,
            103
        );
        let detail = super::read_node(&service, &beta.node_id, 1024, 0).unwrap();
        let data = serde_json::to_value(detail).unwrap();
        assert_eq!(data["links"]["incoming_total"], 101);
        assert_eq!(data["links"]["incoming"].as_array().unwrap().len(), 100);
        let next = super::read_node(&service, &beta.node_id, 1, 100)
            .unwrap()
            .links
            .unwrap();
        assert_eq!(next.incoming.len(), 1);
        assert_eq!(next.incoming_total, 101);
        assert!(
            data["links"]["incoming"]
                .as_array()
                .unwrap()
                .iter()
                .all(|n| n["node_id"] != next.incoming[0].node_id)
        );
        let detail = super::read_node(&service, &alpha.node_id, 1024, 0).unwrap();
        let data = serde_json::to_value(detail).unwrap();
        assert_eq!(data["links"]["outgoing_total"], 2);
        assert_eq!(
            data["links"]["outgoing"][0]["node"]["node_id"],
            beta.node_id
        );
        assert!(data["links"]["outgoing"][1]["node"].is_null());

        let state = service.state();
        let policy_id = space.default_policy_id.as_deref().unwrap();
        let mut policy = state.get_access_policy(policy_id).unwrap().unwrap();
        policy.default_effect = "deny_owner".into();
        policy.rules = vec![leveler_mindspace::model::AccessRule {
            subject: leveler_mindspace::model::AccessSubject {
                kind: "principal".into(),
                id: space.principal_id.clone(),
            },
            actions: vec!["read".into()],
            resource_prefix: Some("01-Projects/A/".into()),
        }];
        state
            .insert_access_policy(&leveler_mindspace::model::now_utc_rfc3339(), &policy)
            .unwrap();
        assert!(service.get_node(&beta.node_id).is_err());
        let restricted = super::read_node(&service, &alpha.node_id, 1024, 0).unwrap();
        assert!(restricted.links.is_none());

        policy.default_effect = "deny".into();
        state
            .insert_access_policy(&leveler_mindspace::model::now_utc_rfc3339(), &policy)
            .unwrap();
        assert!(service.get_node(&beta.node_id).is_ok());
        fs::write(
            config.vault_path.join(&alpha.path),
            note("# Note1\n\n[[Other]]"),
        )
        .unwrap();
        let changed = super::read_node(&service, &alpha.node_id, 1024, 0).unwrap();
        assert!(changed.content.contains("[[Other]]"));
        assert!(changed.links.is_none());
        assert_eq!(
            serde_json::to_value(changed).unwrap()["content_out_of_sync"],
            true
        );
    }

    #[test]
    fn graph_selection_is_degree_ordered_and_edges_keep_provenance_without_false_dangling() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().join("vault");
        let state = dir.path().join("state");
        let mut config = MindSpaceConfig::for_paths(vault, state);
        config.enabled = true;
        let space = init_space(&config, "Graph", SpaceKind::Personal).unwrap();
        let home = config.vault_path.join("Home.md");
        if home.exists() {
            fs::remove_file(home).unwrap();
        }
        fs::create_dir_all(config.vault_path.join("03-Knowledge")).unwrap();
        fs::write(
            config.vault_path.join("03-Knowledge/Alpha.md"),
            note("# Alpha\n\n[[Beta]]\n"),
        )
        .unwrap();
        fs::write(
            config.vault_path.join("03-Knowledge/Beta.md"),
            note("# Beta\n\n"),
        )
        .unwrap();
        fs::write(
            config.vault_path.join("03-Knowledge/Gamma.md"),
            note("# Gamma\n\n"),
        )
        .unwrap();
        let service = MindSpaceService::open_existing(&config, Some(&space.space_id)).unwrap();
        service.reconcile().unwrap();
        let nodes = service.state().list_nodes(&space.space_id, false).unwrap();
        let alpha = nodes.iter().find(|node| node.title == "Alpha").unwrap();
        let beta = nodes.iter().find(|node| node.title == "Beta").unwrap();
        let alpha_path = config.vault_path.join(&alpha.path);
        let original = fs::read_to_string(&alpha_path).unwrap();
        let relations = format!(
            "mkp_relations:\n  - id: rel_0123456789abcdefghjkmnpqra\n    type: supports\n    target: {}\n    status: active\n  - id: rel_0123456789abcdefghjkmnpqrb\n    type: supports\n    target: {}\n    status: active\n  - id: rel_0123456789abcdefghjkmnpqrc\n    type: depends_on\n    target: {}\n    status: active\n  - id: rel_0123456789abcdefghjkmnpqrd\n    type: supports\n    target: {}\n    status: active\n  - id: rel_0123456789abcdefghjkmnpqre\n    type: supports\n    target: nd_0123456789abcdefghjkmnpqrs\n    status: active\n",
            beta.node_id, beta.node_id, beta.node_id, alpha.node_id
        );
        let updated = original.replacen("\n---\n", &format!("\n{relations}---\n"), 1);
        fs::write(&alpha_path, updated).unwrap();
        service.reconcile().unwrap();

        let graph = graph(&service, 2, 10).unwrap();
        assert_eq!(graph.total_nodes, 3);
        assert!(graph.truncated);
        assert_eq!(graph.nodes.len(), 2);
        assert_eq!(graph.nodes[0].title, "Alpha");
        assert_eq!(graph.nodes[1].title, "Beta");
        assert_eq!(graph.total_edges, 5);
        let relations: Vec<_> = graph
            .edges
            .iter()
            .filter(|edge| edge.kind == "relation")
            .collect();
        assert!(
            relations
                .iter()
                .all(|edge| edge.from_node_id != edge.to_node_id)
        );
        assert_eq!(
            relations
                .iter()
                .filter(|edge| edge.relation_type.as_deref() == Some("supports")
                    && edge.to_node_id == beta.node_id
                    && !edge.dangling)
                .count(),
            2,
            "both same-type relation ids remain visible in the projection"
        );
        assert_eq!(
            relations
                .iter()
                .filter(|edge| edge.relation_type.as_deref() == Some("depends_on"))
                .count(),
            1
        );
        let dangling: Vec<_> = relations.iter().filter(|edge| edge.dangling).collect();
        assert_eq!(dangling.len(), 1);
        assert_eq!(dangling[0].to_node_id, "nd_0123456789abcdefghjkmnpqrs");
        assert_eq!(
            graph
                .edges
                .iter()
                .filter(|edge| edge.kind == "wikilink")
                .count(),
            1
        );
    }

    #[test]
    fn graph_edge_budget_keeps_bridges_components_and_both_provenances() {
        let dir = tempfile::tempdir().unwrap();
        let mut config =
            MindSpaceConfig::for_paths(dir.path().join("vault"), dir.path().join("state"));
        config.enabled = true;
        let space = init_space(&config, "Graph Edges", SpaceKind::Personal).unwrap();
        let knowledge = config.vault_path.join("03-Knowledge");
        fs::create_dir_all(&knowledge).unwrap();
        for (name, links) in [
            ("Alpha", "[[Beta]]"),
            ("Beta", "[[Gamma]]"),
            ("Gamma", ""),
            ("Delta", "[[Epsilon]]"),
            ("Epsilon", ""),
        ] {
            fs::write(
                knowledge.join(format!("{name}.md")),
                note(&format!("# {name}\n\n{links}\n")),
            )
            .unwrap();
        }
        let service = MindSpaceService::open_existing(&config, Some(&space.space_id)).unwrap();
        service.reconcile().unwrap();
        let nodes = service.state().list_nodes(&space.space_id, false).unwrap();
        let id = |title: &str| {
            nodes
                .iter()
                .find(|node| node.title == title)
                .unwrap()
                .node_id
                .as_str()
        };
        let path = knowledge.join("Alpha.md");
        let original = fs::read_to_string(&path).unwrap();
        let mut relations = String::from("mkp_relations:\n");
        for (suffix, kind) in [
            ('a', "supports"),
            ('b', "depends_on"),
            ('c', "related_to"),
            ('d', "supports"),
        ] {
            relations.push_str(&format!("  - id: rel_0123456789abcdefghjkmnpqr{suffix}\n    type: {kind}\n    target: {}\n    status: active\n", id("Beta")));
        }
        fs::write(
            path,
            original.replacen("\n---\n", &format!("\n{relations}---\n"), 1),
        )
        .unwrap();
        service.reconcile().unwrap();
        let full = graph(&service, 100, 100).unwrap();
        assert_eq!(full.edges.len(), 7);
        let capped = graph(&service, 100, 3).unwrap();
        assert_eq!(capped.sampling_strategy, "edge_capped");
        assert_eq!(capped.total_edges, 7);
        assert_eq!(capped.edges.len(), 3);
        assert_eq!(capped.edges, graph(&service, 100, 3).unwrap().edges);
        assert!(capped.edges.iter().all(|edge| full.edges.contains(edge)));
        for (from, to) in [("Alpha", "Beta"), ("Beta", "Gamma"), ("Delta", "Epsilon")] {
            assert!(
                capped
                    .edges
                    .iter()
                    .any(|edge| edge.from_node_id == id(from) && edge.to_node_id == id(to)),
                "missing {from} -> {to}"
            );
        }
        assert!(capped.edges.iter().any(|edge| edge.kind == "relation"));
        let tight = graph(&service, 100, 2).unwrap();
        assert_eq!(tight.edges.len(), 2);
        assert!(
            tight
                .edges
                .iter()
                .any(|edge| edge.from_node_id == id("Delta"))
        );
        assert!(
            tight
                .edges
                .iter()
                .any(|edge| edge.from_node_id != id("Delta"))
        );
    }

    #[test]
    fn graph_sampling_pairs_endpoints_at_the_component_budget_boundary() {
        for count in [7, 8, 9] {
            let adjacency: Vec<_> = (0..2 * count).map(|node| vec![node ^ 1]).collect();
            let (_, components) = super::graph_components(&adjacency);
            let selected =
                super::graph_select_nodes(8, &vec![1; 2 * count], &adjacency, &components);
            assert_eq!(
                selected
                    .chunks_exact(2)
                    .filter(|pair| pair[0] && pair[1])
                    .count(),
                4,
                "{count} pairs"
            );
        }
    }

    #[test]
    fn graph_sampling_keeps_star_links_when_isolates_fill_the_overview() {
        for isolates in [1999, 1998, 2000] {
            let mut adjacency = vec![Vec::new(); 1001 + isolates];
            for leaf in 1..=1000 {
                adjacency[0].push(leaf);
                adjacency[leaf].push(0);
            }
            let (_, components) = super::graph_components(&adjacency);
            let degrees: Vec<u32> = adjacency.iter().map(|n| n.len() as u32).collect();
            let selected = super::graph_select_nodes(2000, &degrees, &adjacency, &components);
            assert_eq!(selected.iter().filter(|&&value| value).count(), 2000);
            assert!(selected[0]);
            assert!(
                selected[1..=1000].iter().filter(|&&v| v).count() >= 600,
                "{isolates} isolates left too few spokes"
            );
            assert!(
                selected[1001..].iter().filter(|&&v| v).count() >= 1300,
                "{isolates} isolates were under-represented"
            );
        }
    }

    #[test]
    fn graph_more_components_than_slots_retains_isolates_and_real_hub_edges() {
        let mut adjacency = vec![Vec::new(); 20];
        for leaf in 1..10 {
            adjacency[0].push(leaf);
            adjacency[leaf].push(0);
        }
        let (_, components) = super::graph_components(&adjacency);
        let degrees: Vec<u32> = adjacency.iter().map(|n| n.len() as u32).collect();
        let selected = super::graph_select_nodes(8, &degrees, &adjacency, &components);
        assert_eq!(selected.iter().filter(|&&value| value).count(), 8);
        assert!(selected[0] && selected[1..10].iter().any(|&value| value));
        assert!(selected[10..].iter().any(|&value| value));
    }

    #[test]
    fn graph_representative_sampling_keeps_components_hubs_and_valid_edges() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().join("vault");
        let state = dir.path().join("state");
        let mut config = MindSpaceConfig::for_paths(vault, state);
        config.enabled = true;
        let space = init_space(&config, "Graph Sampling", SpaceKind::Personal).unwrap();
        let home = config.vault_path.join("Home.md");
        if home.exists() {
            fs::remove_file(home).unwrap();
        }
        fs::create_dir_all(config.vault_path.join("03-Knowledge")).unwrap();
        fs::create_dir_all(config.vault_path.join("04-Resources")).unwrap();
        fs::write(
            config.vault_path.join("03-Knowledge/Hub.md"),
            note("# Hub\n\nCore hub note.\n"),
        )
        .unwrap();
        for index in 1..=8 {
            fs::write(
                config
                    .vault_path
                    .join(format!("03-Knowledge/Leaf-{index}.md")),
                note(&format!("# Leaf {index}\n\n[[Hub]]\n")),
            )
            .unwrap();
        }
        for index in 1..=4 {
            let body = if index < 4 {
                format!("# Chain {index}\n\n[[Chain {}]]\n", index + 1)
            } else {
                format!("# Chain {index}\n\nend\n")
            };
            fs::write(
                config
                    .vault_path
                    .join(format!("03-Knowledge/Chain-{index}.md")),
                note(&body),
            )
            .unwrap();
        }
        for index in 1..=5 {
            fs::write(
                config
                    .vault_path
                    .join(format!("04-Resources/Isolate-{index}.md")),
                note(&format!("# Isolate {index}\n\nlonely\n")),
            )
            .unwrap();
        }
        let service = MindSpaceService::open_existing(&config, Some(&space.space_id)).unwrap();
        service.reconcile().unwrap();

        let full = graph(&service, 500, 1000).unwrap();
        assert!(!full.sampled, "full graph must not report sampling");
        assert_eq!(full.sampling_strategy, "full");
        assert_eq!(full.total_nodes, 18);
        assert_eq!(full.nodes.len(), 18);
        assert_eq!(full.total_components, 7);
        assert_eq!(full.returned_components, 7);

        let tight = graph(&service, 8, 1000).unwrap();
        assert_eq!(tight.nodes.len(), 8);
        // With eight slots, both linked groups need four endpoints. The
        // ninth slot allows the fifth isolate without losing either link.
        assert_eq!(tight.returned_components, 6);
        assert!(tight.nodes.iter().any(|node| node.title == "Hub"));
        assert_eq!(tight.edges.len(), 2);
        let paired = graph(&service, 9, 1000).unwrap();
        assert_eq!(paired.returned_components, 7);
        assert_eq!(paired.edges.len(), 2);

        let sampled = graph(&service, 14, 1000).unwrap();
        assert!(sampled.sampled);
        assert!(sampled.truncated);
        assert_eq!(sampled.sampling_strategy, "representative_bfs");
        assert_eq!(sampled.total_nodes, 18);
        assert_eq!(sampled.nodes.len(), 14);
        assert_eq!(sampled.total_components, 7);
        assert_eq!(
            sampled.returned_components, 7,
            "every component, including each isolate, keeps a representative node"
        );
        assert!(
            sampled.nodes.iter().any(|node| node.title == "Hub"),
            "the strongest hub in a component must survive sampling"
        );
        let included: std::collections::BTreeSet<&str> = sampled
            .nodes
            .iter()
            .map(|node| node.node_id.as_str())
            .collect();
        for edge in &sampled.edges {
            assert!(included.contains(edge.from_node_id.as_str()));
            assert!(included.contains(edge.to_node_id.as_str()));
        }
        assert!(
            sampled
                .nodes
                .iter()
                .filter(|node| node.path.contains("Isolate-"))
                .count()
                == 5,
            "isolated notes are preserved as their own components"
        );
    }
}
