//! `leveler mindspace` — explicit local diagnostics for the MindSpace
//! knowledge foundation.
//!
//! Commands compose the same `leveler-mindspace` service and storage APIs the
//! runtime uses later; they never drive an agent turn or create a Vault before
//! an explicit `init`.

use leveler_mindspace::model::{DecisionAction, ObservationStatus, ProposalState, now_utc_rfc3339};
use leveler_mindspace::proposal::{CommitOutcome, decide_proposal};
use leveler_mindspace::state::{IssueKind, IssueStatus, IssueUserAction};
use leveler_mindspace::user::{
    UserNoteDraft, UserNoteOutcome, create_user_note, restore_user_revision, update_user_note,
};
use leveler_mindspace::{
    ForgetReason, ForgetTarget, MindSpaceConfig, MindSpaceService, SearchOptions, SpaceKind,
    init_space,
};
use serde::Serialize;
use std::path::PathBuf;

use crate::cli::{
    MindspaceCommand, MindspaceIssuesCommand, MindspaceNodesCommand, MindspaceNotesCommand,
    MindspacePaths, MindspaceProposalsCommand,
};

fn build_config(paths: &MindspacePaths) -> MindSpaceConfig {
    let mut config = MindSpaceConfig::default();
    if let Some(vault) = &paths.vault {
        config.vault_path = vault.clone();
    }
    if let Some(state) = &paths.state {
        config.state_path = state.clone();
    }
    config
}

fn print_json<T: Serialize>(value: &T) -> anyhow::Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

pub async fn cmd_mindspace(command: MindspaceCommand) -> anyhow::Result<std::process::ExitCode> {
    match command {
        MindspaceCommand::Init {
            paths,
            name,
            kind,
            json,
        } => {
            let config = build_config(&paths);
            let kind = SpaceKind::parse(&kind).map_err(anyhow::Error::msg)?;
            let name = name.unwrap_or_else(|| "MindSpace".to_owned());
            let space = init_space(&config, &name, kind)?;
            if json {
                print_json(&space)?;
            } else {
                println!("space: {}", space.space_id);
                println!("name: {}", space.name);
                println!("kind: {}", space.kind.as_str());
                println!("vault: {}", space.vault_path);
                println!("state: {}", config.state_path.display());
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceCommand::Status { paths, json } => {
            let config = build_config(&paths);
            let status = leveler_mindspace::status(&config)?;
            if json {
                print_json(&status)?;
            } else {
                println!(
                    "initialized: {}  enabled: {}  index: {}  layout: {}",
                    status.initialized, status.enabled, status.index_status, status.layout
                );
                println!("vault: {}", status.vault_path);
                println!("state: {}", status.state_path);
                for space in &status.spaces {
                    println!(
                        "space {} ({}, {}): nodes {} revisions {} pending proposals {} index {}",
                        space.space_id,
                        space.name,
                        space.kind,
                        space.node_count,
                        space.revision_count,
                        space.pending_proposals,
                        space.index_status
                    );
                }
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceCommand::Reconcile { paths, json } => {
            let config = build_config(&paths);
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let report = service.reconcile()?;
            if json {
                print_json(&report)?;
            } else {
                println!(
                    "scanned: {}  unchanged: {}  adopted: {}  external edits: {}  moves: {}  renames: {}  deleted: {}  parse errors: {}  identity conflicts: {}  pending adoptions: {}  index synced: {}",
                    report.scanned_files,
                    report.unchanged,
                    report.adopted,
                    report.external_edits,
                    report.moves,
                    report.renames,
                    report.deleted,
                    report.parse_errors,
                    report.identity_conflicts,
                    report.pending_adoptions,
                    report.index_synced
                );
                if let Some(error) = &report.index_error {
                    println!("index error: {error}");
                }
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceCommand::RebuildIndex { paths, json } => {
            let config = build_config(&paths);
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let report = service.rebuild_index()?;
            if json {
                print_json(&report)?;
            } else {
                println!(
                    "rebuilt {}: indexed {} nodes, {} relations, skipped {}",
                    report.index_path,
                    report.indexed_nodes,
                    report.relations,
                    report.skipped_nodes.len()
                );
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceCommand::Nodes { command } => match command {
            MindspaceNodesCommand::List { paths, limit, json } => {
                let config = build_config(&paths);
                let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
                let nodes: Vec<_> = service.list_nodes(false)?.into_iter().take(limit).collect();
                if json {
                    print_json(&nodes)?;
                } else {
                    for node in nodes {
                        println!(
                            "{}  {:<8}  {}  {}",
                            node.node_id,
                            node.status.as_str(),
                            node.path,
                            node.title
                        );
                    }
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            MindspaceNodesCommand::Show { paths, node, json } => {
                let config = build_config(&paths);
                let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
                let node = service.get_node(&node)?;
                if json {
                    print_json(&node)?;
                } else {
                    println!("node: {}", node.node_id);
                    println!("path: {}", node.path);
                    println!("title: {}", node.title);
                    println!("type: {}", node.node_type);
                    println!("status: {}", node.status.as_str());
                    println!("hash: {}", node.content_hash);
                    println!("revision: {}", node.current_revision_id);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
        },
        MindspaceCommand::Graph {
            paths,
            node_id,
            depth,
            json,
        } => {
            let config = build_config(&paths);
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let graph = service.graph(&node_id, depth)?;
            if json {
                print_json(&graph)?;
            } else {
                println!("root: {}  depth: {}", graph.root_node_id, graph.depth);
                for node in &graph.nodes {
                    println!("node {} {} {}", node.node_id, node.path, node.title);
                }
                for edge in &graph.edges {
                    let label = edge
                        .relation_type
                        .as_ref()
                        .map(|relation| relation.as_str())
                        .unwrap_or("wikilink");
                    println!(
                        "edge {} {} -> {}{}",
                        label,
                        edge.from_node_id,
                        edge.to_node_id,
                        if edge.dangling { " (dangling)" } else { "" }
                    );
                }
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceCommand::Search {
            paths,
            query,
            limit,
            offset,
            include_archived,
            json,
        } => {
            let config = build_config(&paths);
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let response = service.search(
                &query,
                &SearchOptions {
                    limit,
                    offset,
                    include_archived,
                    statuses: None,
                },
            )?;
            if json {
                print_json(&response)?;
            } else if response.results.is_empty() {
                println!("no results");
            } else {
                for hit in &response.results {
                    println!(
                        "{:.3}  {}  {}  {}",
                        hit.score, hit.node_id, hit.path, hit.title
                    );
                    if !hit.snippet.is_empty() {
                        println!("  {}", hit.snippet);
                    }
                }
                if response.truncated {
                    println!("(more results available)");
                }
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceCommand::Health { paths, json } => {
            let config = build_config(&paths);
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let report = service.health()?;
            if json {
                print_json(&report)?;
            } else {
                println!("status: {}", report.status);
                println!("index: {}", report.index.status);
                println!("identity conflicts: {}", report.identity_conflicts.len());
                println!("parse errors: {}", report.parse_errors.len());
                println!("broken links: {}", report.broken_links.len());
                println!("dangling relations: {}", report.dangling_relations.len());
                println!("missing files: {}", report.missing_files.len());
                println!("hash mismatches: {}", report.hash_mismatches.len());
                println!("missing blobs: {}", report.missing_blobs.len());
                println!("pending adoptions: {}", report.pending_adoptions.len());
                println!("pending intents: {}", report.pending_intents.len());
                println!("critical intents: {}", report.critical_intents.len());
                println!("pending tombstones: {}", report.pending_tombstones.len());
                println!("quarantine records: {}", report.quarantine.len());
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceCommand::Observations {
            paths,
            status,
            limit,
            json,
        } => {
            let config = build_config(&paths);
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let status = status
                .as_deref()
                .map(ObservationStatus::parse)
                .transpose()
                .map_err(anyhow::Error::msg)?;
            let observations: Vec<_> = service
                .state()
                .list_observations(&service.space().space_id, status)?
                .into_iter()
                .take(limit)
                .collect();
            if json {
                print_json(&observations)?;
            } else if observations.is_empty() {
                println!("no observations");
            } else {
                for observation in &observations {
                    let statement: String = observation
                        .statement
                        .chars()
                        .take(120)
                        .collect::<String>()
                        .replace(['\r', '\n'], " ");
                    println!(
                        "{}  {:<9}  {:<10}  {}",
                        observation.observation_id,
                        observation.status.as_str(),
                        observation.kind.as_str(),
                        statement
                    );
                }
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceCommand::Proposals { command } => match command {
            MindspaceProposalsCommand::List {
                paths,
                proposal_state,
                json,
            } => {
                let config = build_config(&paths);
                let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
                let state = proposal_state
                    .as_deref()
                    .map(ProposalState::parse)
                    .transpose()
                    .map_err(anyhow::Error::msg)?;
                let proposals = service
                    .state()
                    .list_proposals(&service.space().space_id, state)?;
                if json {
                    print_json(&proposals)?;
                } else if proposals.is_empty() {
                    println!("no proposals");
                } else {
                    for proposal in &proposals {
                        println!(
                            "{}  {:<10}  {:<18}  {:<17}  {}",
                            proposal.proposal_id,
                            proposal.state.as_str(),
                            proposal.kind.as_str(),
                            proposal.risk.as_str(),
                            proposal.content_hash
                        );
                    }
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            MindspaceProposalsCommand::Show {
                paths,
                proposal,
                json,
            } => {
                let config = build_config(&paths);
                let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
                let proposal = service
                    .state()
                    .get_proposal(&service.space().space_id, &proposal)?
                    .ok_or_else(|| anyhow::anyhow!("proposal not found"))?;
                if json {
                    print_json(&proposal)?;
                } else {
                    println!("proposal: {}", proposal.proposal_id);
                    println!("state: {}", proposal.state.as_str());
                    println!("kind: {}", proposal.kind.as_str());
                    println!("risk: {}", proposal.risk.as_str());
                    println!("hash: {}", proposal.content_hash);
                    println!("evidence: {}", proposal.evidence_observation_ids.join(", "));
                    println!("changes: {}", serde_json::to_string(&proposal.changes)?);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            MindspaceProposalsCommand::Approve {
                paths,
                proposal,
                content_hash,
                reason,
                json,
            } => decide_cli(
                &paths,
                &proposal,
                content_hash.as_deref(),
                DecisionAction::Approve,
                reason.as_deref(),
                json,
            ),
            MindspaceProposalsCommand::Reject {
                paths,
                proposal,
                content_hash,
                reason,
                json,
            } => decide_cli(
                &paths,
                &proposal,
                content_hash.as_deref(),
                DecisionAction::Reject,
                reason.as_deref(),
                json,
            ),
            MindspaceProposalsCommand::Defer {
                paths,
                proposal,
                content_hash,
                reason,
                json,
            } => decide_cli(
                &paths,
                &proposal,
                content_hash.as_deref(),
                DecisionAction::Defer,
                reason.as_deref(),
                json,
            ),
            MindspaceProposalsCommand::Resume {
                paths,
                proposal,
                content_hash,
                json,
            } => decide_cli(
                &paths,
                &proposal,
                content_hash.as_deref(),
                DecisionAction::Resume,
                None,
                json,
            ),
            MindspaceProposalsCommand::Commit {
                paths,
                proposal,
                json,
            } => {
                let config = build_config(&paths);
                let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
                let outcome = service.commit_proposal(&proposal)?;
                let view = match &outcome {
                    CommitOutcome::Applied {
                        proposal,
                        revision_id,
                    } => serde_json::json!({
                        "outcome": "applied",
                        "proposal_id": proposal.proposal_id,
                        "state": proposal.state.as_str(),
                        "revision_id": revision_id,
                        "content_hash": proposal.content_hash,
                    }),
                    CommitOutcome::Conflicted {
                        proposal,
                        actual_hash,
                    } => serde_json::json!({
                        "outcome": "conflicted",
                        "proposal_id": proposal.proposal_id,
                        "state": proposal.state.as_str(),
                        "actual_hash": actual_hash,
                        "error": proposal.last_error,
                    }),
                    CommitOutcome::AlreadyApplied { proposal } => serde_json::json!({
                        "outcome": "already_applied",
                        "proposal_id": proposal.proposal_id,
                        "state": proposal.state.as_str(),
                    }),
                };
                if json {
                    print_json(&view)?;
                } else {
                    println!("{}", serde_json::to_string(&view)?);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            MindspaceProposalsCommand::History {
                paths,
                proposal,
                json,
            } => {
                let config = build_config(&paths);
                let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
                let events = service.state().list_proposal_events(&proposal)?;
                if json {
                    print_json(&events)?;
                } else {
                    for event in &events {
                        println!(
                            "{}  {}  {}",
                            event.at,
                            event.action,
                            event.actor.as_deref().unwrap_or("-")
                        );
                    }
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
        },
        MindspaceCommand::Notes { command } => cmd_notes(command).await,
        MindspaceCommand::Issues { command } => cmd_issues(command).await,
        MindspaceCommand::AutoCommit { paths, mode, json } => {
            let config = build_config(&paths);
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let enabled = match mode.trim().to_ascii_lowercase().as_str() {
                "on" | "true" | "enable" | "enabled" => true,
                "off" | "false" | "disable" | "disabled" => false,
                other => anyhow::bail!("state must be `on` or `off`, got `{other}`"),
            };
            let now = now_utc_rfc3339();
            let principal = service.space().principal_id.clone();
            let previous = service.set_auto_commit_low_auto(enabled, &principal, &now)?;
            let report = if enabled {
                Some(service.auto_commit_low_auto(16, &now)?)
            } else {
                None
            };
            if json {
                print_json(&serde_json::json!({
                    "enabled": enabled,
                    "previous": previous,
                    "report": report,
                }))?;
            } else {
                println!(
                    "low_auto auto-commit: {} -> {}",
                    if previous { "on" } else { "off" },
                    if enabled { "on" } else { "off" }
                );
                if let Some(report) = report {
                    println!(
                        "attempted {} applied {} conflicted {} failed {}",
                        report.attempted,
                        report.applied.len(),
                        report.conflicted.len(),
                        report.failed.len()
                    );
                }
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceCommand::MigrateLayout { paths, apply, json } => {
            let config = build_config(&paths);
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let outcome = leveler_mindspace::layout::migrate_layout(&service, apply)?;
            if json {
                print_json(&outcome)?;
            } else {
                let plan = &outcome.plan;
                println!(
                    "layout: {} -> {}  dry-run: {}  applied: {}  renames: {}  conflicts: {}  nodes updated: {}  index rebuilt: {}",
                    plan.current_layout,
                    plan.target_layout,
                    !apply,
                    outcome.applied,
                    plan.renames.len(),
                    plan.conflicts.len(),
                    outcome.nodes_updated,
                    outcome.index_rebuilt
                );
                for rename in &plan.renames {
                    println!("rename {} -> {}", rename.from, rename.to);
                }
                for conflict in &plan.conflicts {
                    println!(
                        "conflict {} [{}]: {}",
                        conflict.path, conflict.kind, conflict.detail
                    );
                }
                for warning in &plan.warnings {
                    println!("warning: {warning}");
                }
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceCommand::Forget {
            paths,
            target,
            content_hash,
            reason,
            purge_revisions,
            json,
        } => {
            let config = build_config(&paths);
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let target = if target.starts_with("nd_") {
                ForgetTarget::Node { node_id: target }
            } else if target.starts_with("src_") {
                ForgetTarget::Source { source_id: target }
            } else if target.starts_with("rev_") {
                ForgetTarget::Revision {
                    revision_id: target,
                }
            } else {
                ForgetTarget::Path { path: target }
            };
            let reason = ForgetReason::parse(&reason).map_err(anyhow::Error::msg)?;
            let outcome = service.forget(target, &content_hash, reason, purge_revisions)?;
            if json {
                print_json(&outcome)?;
            } else {
                println!(
                    "tombstone: {}  status: {}  already forgotten: {}  files removed: {}  blobs removed: {}  quarantined: {}",
                    outcome.tombstone_id,
                    outcome.status,
                    outcome.already_forgotten,
                    outcome.files_removed.len(),
                    outcome.blobs_removed.len(),
                    outcome.quarantined
                );
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
    }
}

fn read_note_body(content: Option<String>, file: Option<PathBuf>) -> anyhow::Result<String> {
    match (content, file) {
        (Some(_), Some(_)) => anyhow::bail!("pass either --content or --file, not both"),
        (Some(content), None) => Ok(content),
        (None, Some(path)) => {
            let metadata = std::fs::symlink_metadata(&path)?;
            anyhow::ensure!(
                metadata.file_type().is_file(),
                "content file is not a regular file"
            );
            anyhow::ensure!(
                metadata.len() <= 256 * 1024,
                "content file exceeds 256 KiB"
            );
            let bytes = std::fs::read(&path)?;
            String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("content file is not UTF-8"))
        }
        (None, None) => anyhow::bail!("pass --content or --file"),
    }
}

fn user_outcome_exit(
    action: &str,
    outcome: &UserNoteOutcome,
    json: bool,
) -> anyhow::Result<std::process::ExitCode> {
    if json {
        print_json(&serde_json::json!({
            "action": action,
            "outcome": outcome,
        }))?;
    } else {
        println!(
            "{action}: {}  node {}  path {}  revision {}  hash {}",
            outcome.status,
            outcome.node_id.as_deref().unwrap_or("-"),
            outcome.path,
            outcome.revision_id.as_deref().unwrap_or("-"),
            outcome.content_hash.as_deref().unwrap_or("-")
        );
        if let Some(reason) = &outcome.reason {
            println!("reason: {reason}");
        }
        if outcome.is_conflicted() {
            println!(
                "expected hash {} revision {}; current revision {}",
                outcome.expected_hash.as_deref().unwrap_or("-"),
                outcome.expected_revision_id.as_deref().unwrap_or("-"),
                outcome.actual_revision_id.as_deref().unwrap_or("-")
            );
        }
    }
    Ok(if outcome.is_conflicted() {
        std::process::ExitCode::from(2)
    } else {
        std::process::ExitCode::SUCCESS
    })
}

async fn cmd_notes(command: MindspaceNotesCommand) -> anyhow::Result<std::process::ExitCode> {
    match command {
        MindspaceNotesCommand::List {
            paths,
            directory,
            limit,
            json,
        } => {
            let config = build_config(&paths);
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let mut nodes = service.list_nodes(false)?;
            if let Some(directory) = directory.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
                let prefix = format!("{}/", directory.trim_matches('/'));
                nodes.retain(|node| node.path.starts_with(&prefix) || node.path == directory);
            }
            nodes.sort_by(|left, right| left.path.cmp(&right.path));
            nodes.truncate(limit);
            if json {
                print_json(&nodes)?;
            } else {
                for node in nodes {
                    println!(
                        "{}  {:<8}  {}  {}",
                        node.node_id,
                        node.status.as_str(),
                        node.path,
                        node.title
                    );
                }
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceNotesCommand::Show { paths, node, json } => {
            let config = build_config(&paths);
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let node = service.get_node(&node)?;
            let (bytes, _) = service.vault().read_node_file(&node.path)?;
            let content = String::from_utf8_lossy(&bytes).into_owned();
            let revisions: Vec<_> = service
                .state()
                .list_revisions_for_node(&service.space().space_id, &node.node_id)?;
            if json {
                print_json(&serde_json::json!({
                    "node": node,
                    "content": content,
                    "revisions": revisions,
                }))?;
            } else {
                println!("node: {}", node.node_id);
                println!("path: {}", node.path);
                println!("title: {}", node.title);
                println!("hash: {}", node.content_hash);
                println!("revision: {}", node.current_revision_id);
                println!("---");
                println!("{content}");
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceNotesCommand::Create {
            paths,
            directory,
            filename,
            title,
            content,
            file,
            json,
        } => {
            let config = build_config(&paths);
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let body = read_note_body(content, file)?;
            let principal = service.space().principal_id.clone();
            let outcome = create_user_note(
                &service,
                UserNoteDraft {
                    directory,
                    filename,
                    title,
                    content: body,
                },
                &principal,
                None,
                &now_utc_rfc3339(),
            )?;
            user_outcome_exit("create", &outcome, json)
        }
        MindspaceNotesCommand::Edit {
            paths,
            node,
            content,
            file,
            expected_hash,
            expected_revision,
            json,
        } => {
            let config = build_config(&paths);
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let body = read_note_body(content, file)?;
            let node_id = service.get_node(&node)?.node_id;
            let principal = service.space().principal_id.clone();
            let outcome = update_user_note(
                &service,
                &node_id,
                &expected_hash,
                &expected_revision,
                &body,
                &principal,
                None,
                &now_utc_rfc3339(),
            )?;
            user_outcome_exit("edit", &outcome, json)
        }
        MindspaceNotesCommand::Revisions { paths, node, json } => {
            let config = build_config(&paths);
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let node = service.get_node(&node)?;
            let revisions = service
                .state()
                .list_revisions_for_node(&service.space().space_id, &node.node_id)?;
            if json {
                print_json(&revisions)?;
            } else {
                for revision in revisions {
                    println!(
                        "{}  {}  {}  parent {}",
                        revision.revision_id,
                        revision.reason.as_str(),
                        revision.created_at,
                        revision.parent_revision_id.as_deref().unwrap_or("-")
                    );
                }
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceNotesCommand::Restore {
            paths,
            node,
            revision,
            expected_hash,
            expected_revision,
            json,
        } => {
            let config = build_config(&paths);
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let node_id = service.get_node(&node)?.node_id;
            let principal = service.space().principal_id.clone();
            let outcome = restore_user_revision(
                &service,
                &node_id,
                &revision,
                &expected_hash,
                &expected_revision,
                &principal,
                None,
                &now_utc_rfc3339(),
            )?;
            user_outcome_exit("restore", &outcome, json)
        }
    }
}

fn issue_action_label(action: IssueUserAction) -> &'static str {
    match action {
        IssueUserAction::Resolve => "resolve",
        IssueUserAction::Defer => "defer",
        IssueUserAction::Ignore => "ignore",
        IssueUserAction::Reopen => "reopen",
    }
}

async fn cmd_issues(command: MindspaceIssuesCommand) -> anyhow::Result<std::process::ExitCode> {
    match command {
        MindspaceIssuesCommand::List {
            paths,
            status,
            kind,
            json,
        } => {
            let config = build_config(&paths);
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let status = status
                .as_deref()
                .map(IssueStatus::parse)
                .transpose()
                .map_err(anyhow::Error::msg)?;
            let kind = kind
                .as_deref()
                .map(IssueKind::parse)
                .transpose()
                .map_err(anyhow::Error::msg)?;
            let issues = service
                .state()
                .list_knowledge_issues(&service.space().space_id, status, kind)?;
            if json {
                print_json(&issues)?;
            } else if issues.is_empty() {
                println!("no attention items");
            } else {
                for issue in issues {
                    println!(
                        "{}  {:<11}  {:<8}  rev {}  {}",
                        issue.issue_id,
                        issue.status.as_str(),
                        issue.kind.as_str(),
                        issue.revision,
                        issue.reason.as_deref().unwrap_or("-")
                    );
                }
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceIssuesCommand::Show { paths, issue, json } => {
            let config = build_config(&paths);
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let space_id = &service.space().space_id;
            let issue = service
                .state()
                .get_knowledge_issue(space_id, &issue)?
                .ok_or_else(|| anyhow::anyhow!("attention item not found"))?;
            let events = service.state().list_issue_events(&issue.issue_id)?;
            let mut observations = Vec::new();
            for id in &issue.observation_ids {
                if let Some(observation) = service.state().get_observation(space_id, id)? {
                    observations.push(observation);
                }
            }
            if json {
                print_json(&serde_json::json!({
                    "issue": issue,
                    "events": events,
                    "observations": observations,
                }))?;
            } else {
                println!("issue: {}", issue.issue_id);
                println!("kind: {}", issue.kind.as_str());
                println!("status: {}", issue.status.as_str());
                println!("revision: {}", issue.revision);
                println!("reason: {}", issue.reason.as_deref().unwrap_or("-"));
                println!("node: {}", issue.node_id.as_deref().unwrap_or("-"));
                println!("observations: {}", issue.observation_ids.join(", "));
                println!("sources: {}", issue.source_ids.join(", "));
                for event in events {
                    println!(
                        "event {}  {}  {}  {}",
                        event.at,
                        event.action,
                        event.actor.as_deref().unwrap_or("-"),
                        event
                            .detail
                            .map(|detail| detail.to_string())
                            .unwrap_or_default()
                    );
                }
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceIssuesCommand::Resolve {
            paths,
            issue,
            revision,
            reason,
            json,
        } => decide_issue_cli(paths, &issue, revision, IssueUserAction::Resolve, reason, json),
        MindspaceIssuesCommand::Defer {
            paths,
            issue,
            revision,
            reason,
            json,
        } => decide_issue_cli(paths, &issue, revision, IssueUserAction::Defer, reason, json),
        MindspaceIssuesCommand::Ignore {
            paths,
            issue,
            revision,
            reason,
            json,
        } => decide_issue_cli(paths, &issue, revision, IssueUserAction::Ignore, reason, json),
        MindspaceIssuesCommand::Reopen {
            paths,
            issue,
            revision,
            reason,
            json,
        } => decide_issue_cli(paths, &issue, revision, IssueUserAction::Reopen, reason, json),
    }
}

fn decide_issue_cli(
    paths: MindspacePaths,
    issue_id: &str,
    revision: Option<u64>,
    action: IssueUserAction,
    reason: Option<String>,
    json: bool,
) -> anyhow::Result<std::process::ExitCode> {
    let config = build_config(&paths);
    let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
    let space_id = service.space().space_id.clone();
    let current = service
        .state()
        .get_knowledge_issue(&space_id, issue_id)?
        .ok_or_else(|| anyhow::anyhow!("attention item not found"))?;
    let expected_revision = revision.unwrap_or(current.revision);
    let updated = service.state().decide_knowledge_issue(
        &space_id,
        issue_id,
        expected_revision,
        action,
        &service.space().principal_id,
        reason.as_deref(),
        &now_utc_rfc3339(),
    )?;
    if json {
        print_json(&updated)?;
    } else {
        println!(
            "{} -> {} ({})",
            issue_action_label(action),
            updated.status.as_str(),
            updated.issue_id
        );
    }
    Ok(std::process::ExitCode::SUCCESS)
}

fn decide_cli(
    paths: &MindspacePaths,
    proposal_id: &str,
    expected_hash: Option<&str>,
    action: DecisionAction,
    reason: Option<&str>,
    json: bool,
) -> anyhow::Result<std::process::ExitCode> {
    let config = build_config(paths);
    let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
    let current = service
        .state()
        .get_proposal(&service.space().space_id, proposal_id)?
        .ok_or_else(|| anyhow::anyhow!("proposal not found"))?;
    if let Some(expected) = expected_hash
        && expected != current.content_hash
    {
        anyhow::bail!("proposal content hash does not match the inspected hash");
    }
    let updated = decide_proposal(
        service.state(),
        &service.space().space_id,
        proposal_id,
        &current.content_hash,
        action,
        "usr_local",
        reason,
        &now_utc_rfc3339(),
    )?;
    if json {
        print_json(&updated)?;
    } else {
        println!(
            "proposal {} -> {} (hash {})",
            updated.proposal_id,
            updated.state.as_str(),
            updated.content_hash
        );
    }
    Ok(std::process::ExitCode::SUCCESS)
}
