//! `leveler mindspace` — explicit local diagnostics for the MindSpace
//! knowledge foundation.
//!
//! Diagnostics use local storage APIs. The interactive page uses the trusted
//! runtime's knowledge stream and never starts a conversation.

use leveler_mindspace::asset::AssetImportMode;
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
    MindspaceAssetsCommand, MindspaceBackupCommand, MindspaceCommand, MindspaceCutoverCommand,
    MindspaceIssuesCommand, MindspaceNodesCommand, MindspaceNotesCommand, MindspacePaths,
    MindspaceProposalsCommand,
};

fn build_config(paths: &MindspacePaths) -> anyhow::Result<MindSpaceConfig> {
    let global = leveler_app::GlobalConfig::load()?;
    let home_root = leveler_app::GlobalConfig::path()
        .and_then(|path| path.parent().map(std::path::Path::to_path_buf))
        .or_else(|| {
            leveler_mindspace::config::default_state_path()
                .parent()
                .and_then(|path| path.parent())
                .map(std::path::Path::to_path_buf)
        })
        .unwrap_or_else(|| PathBuf::from("."));
    let mut config = global.mindspace_config(&home_root);
    if let Some(vault) = &paths.vault {
        config.vault_path = vault.clone();
    }
    if let Some(state) = &paths.state {
        config.state_path = state.clone();
    }
    Ok(config)
}

fn print_json<T: Serialize>(value: &T) -> anyhow::Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

#[cfg(any(unix, windows))]
async fn knowledge_tui(layout: leveler_project::Layout) -> anyhow::Result<std::process::ExitCode> {
    use std::io::IsTerminal;
    use std::sync::Arc;

    anyhow::ensure!(
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
        "interactive TUI requires terminal stdin and stdout"
    );
    let global = leveler_app::GlobalConfig::load()?;
    let client = crate::run_cmds::ensure_tui_runtime(&layout).await?;
    client.set_reviver(Arc::new(leveler_runtime_host::DaemonReviver::new(
        layout,
        crate::run_cmds::daemon_launch()?,
        leveler_runtime_host::NonInteractiveHandoffUi::new(),
    )));
    let events = client.subscribe_mindspace().await?;
    leveler_tui::mindspace::run(
        Arc::new(client),
        events,
        leveler_tui::Locale::resolve(global.lang.as_deref()),
    )
    .await?;
    Ok(std::process::ExitCode::SUCCESS)
}

pub async fn cmd_mindspace(
    layout: leveler_project::Layout,
    command: MindspaceCommand,
) -> anyhow::Result<std::process::ExitCode> {
    match command {
        #[cfg(any(unix, windows))]
        MindspaceCommand::Tui => knowledge_tui(layout).await,
        #[cfg(not(any(unix, windows)))]
        MindspaceCommand::Tui => anyhow::bail!("local runtime is unavailable on this platform"),
        MindspaceCommand::Init {
            paths,
            name,
            kind,
            json,
        } => {
            let config = build_config(&paths)?;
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
        MindspaceCommand::Recover {
            paths,
            name,
            kind,
            json,
        } => {
            let config = build_config(&paths)?;
            let kind = SpaceKind::parse(&kind).map_err(anyhow::Error::msg)?;
            let name = name.unwrap_or_else(|| "MindSpace".to_owned());
            let report = leveler_mindspace::recover_markdown_only(&config, &name, kind)?;
            if json {
                print_json(&report)?;
            } else {
                println!(
                    "space: {}  reused: {}  scanned: {}  memory notes: {}  automatic notes: {}  governance state restored: {}",
                    report.space_id,
                    report.reused_space_id,
                    report.scanned_files,
                    report.memory_notes,
                    report.automatic_notes.len(),
                    report.governance_state_restored
                );
                println!(
                    "reconciled: adopted existing identity {}  adopted {}  parse errors {}  index synced {}",
                    report.reconcile.adopted_existing_identity,
                    report.reconcile.adopted,
                    report.reconcile.parse_errors,
                    report.reconcile.index_synced
                );
                for note in &report.automatic_notes {
                    println!("reconfirm: {note}");
                }
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceCommand::Status { paths, json } => {
            let config = build_config(&paths)?;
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
            let config = build_config(&paths)?;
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
            let config = build_config(&paths)?;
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
                let config = build_config(&paths)?;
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
                let config = build_config(&paths)?;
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
            let config = build_config(&paths)?;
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
            let config = build_config(&paths)?;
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
            let config = build_config(&paths)?;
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
            let config = build_config(&paths)?;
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
                let config = build_config(&paths)?;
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
                let config = build_config(&paths)?;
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
                let config = build_config(&paths)?;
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
                let config = build_config(&paths)?;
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
        MindspaceCommand::Assets { command } => cmd_assets(layout, command).await,
        MindspaceCommand::Notes { command } => cmd_notes(command).await,
        MindspaceCommand::Issues { command } => cmd_issues(command).await,
        MindspaceCommand::AutoCommit { paths, mode, json } => {
            let config = build_config(&paths)?;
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
            let config = build_config(&paths)?;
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
            let config = build_config(&paths)?;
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
        MindspaceCommand::Backup { command } => match command {
            MindspaceBackupCommand::Create { paths, json } => {
                let config = build_config(&paths)?;
                let outcome =
                    leveler_mindspace::backup::create_backup(&config, paths.space.as_deref())?;
                if json {
                    print_json(&outcome)?;
                } else {
                    println!("backup: {}", outcome.backup_id);
                    println!("path: {}", outcome.backup_path);
                    println!(
                        "files: {}  bytes: {}  space: {}  schema: {}",
                        outcome.manifest.file_count,
                        outcome.manifest.total_bytes,
                        outcome.manifest.space_id,
                        outcome.manifest.state_schema_version
                    );
                    println!(
                        "state: nodes={} revisions={} sources={} proposals={} tombstones={} external_refs={}",
                        outcome.manifest.state_summary.nodes_active,
                        outcome.manifest.state_summary.revisions,
                        outcome.manifest.state_summary.sources,
                        outcome.manifest.state_summary.proposals_total,
                        outcome.manifest.state_summary.tombstones,
                        outcome.manifest.external_references.len()
                    );
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            MindspaceBackupCommand::List {
                paths,
                backup_root,
                json,
            } => {
                let config = build_config(&paths)?;
                let root = backup_root.unwrap_or_else(|| config.backup_dir());
                let backups = leveler_mindspace::backup::list_backups(&root)?;
                if json {
                    print_json(&backups)?;
                } else {
                    for backup in &backups {
                        println!(
                            "{}  {}  space={}  files={}  bytes={}  format={}  schema={}",
                            backup.backup_id,
                            backup.created_at,
                            backup.space_id,
                            backup.file_count,
                            backup.total_bytes,
                            backup.format_version,
                            backup.state_schema_version
                        );
                    }
                    if backups.is_empty() {
                        println!("no backups under {}", root.display());
                    }
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            MindspaceBackupCommand::Verify {
                paths,
                backup_id,
                backup_root,
                json,
            } => {
                let config = build_config(&paths)?;
                let root = backup_root.unwrap_or_else(|| config.backup_dir());
                let report = leveler_mindspace::backup::verify_backup(&root, &backup_id)?;
                if json {
                    print_json(&report)?;
                } else {
                    println!(
                        "backup: {}  valid: {}  files: {}/{}  bytes: {}  state_db_ok: {}  space_present: {}",
                        report.backup_id,
                        report.valid,
                        report.verified_files,
                        report.declared_files,
                        report.total_bytes,
                        report.state_db_ok,
                        report.state_space_present
                    );
                    for error in &report.errors {
                        println!("error: {error}");
                    }
                    for warning in &report.warnings {
                        println!("warning: {warning}");
                    }
                }
                Ok(if report.valid {
                    std::process::ExitCode::SUCCESS
                } else {
                    std::process::ExitCode::from(1)
                })
            }
            MindspaceBackupCommand::Restore {
                paths,
                backup_id,
                backup_root,
                apply,
                replace,
                allow_forget_revival,
                json,
            } => {
                let config = build_config(&paths)?;
                let root = backup_root.unwrap_or_else(|| config.backup_dir());
                let options = leveler_mindspace::backup::RestoreOptions {
                    replace_existing: replace,
                    allow_forget_revival,
                };
                let preflight = leveler_mindspace::backup::restore_preflight(
                    &config, &root, &backup_id, &options,
                )?;
                if !apply {
                    if json {
                        print_json(&preflight)?;
                    } else {
                        println!(
                            "restore preflight: backup={} ok={} space={} target_vault={} target_state={} required_bytes={} available_bytes={:?}",
                            preflight.backup_id,
                            preflight.ok,
                            preflight.space_id,
                            preflight.target_vault_path,
                            preflight.target_state_path,
                            preflight.required_bytes,
                            preflight.available_bytes
                        );
                        println!(
                            "target: vault_nonempty={} state_present={} replace_existing={} forget_revival_risks={} post_backup_forget_unknown={}",
                            preflight.target_vault_nonempty,
                            preflight.target_state_present,
                            preflight.replace_existing,
                            preflight.forget_revival_risks.len(),
                            preflight.post_backup_forget_unknown
                        );
                        for blocker in &preflight.blockers {
                            println!("blocker: {blocker}");
                        }
                        for warning in &preflight.warnings {
                            println!("warning: {warning}");
                        }
                        if preflight.ok {
                            println!("preflight ok; re-run with --apply to restore");
                        }
                    }
                    return Ok(if preflight.ok {
                        std::process::ExitCode::SUCCESS
                    } else {
                        std::process::ExitCode::from(1)
                    });
                }
                let outcome = leveler_mindspace::backup::restore_backup(
                    &config, &root, &backup_id, &options,
                )?;
                if json {
                    print_json(&outcome)?;
                } else {
                    println!(
                        "restored: backup={} space={} files={} bytes={} state_db_ok={} state_space_present={}",
                        outcome.backup_id,
                        outcome.space_id,
                        outcome.restored_files,
                        outcome.restored_bytes,
                        outcome.state_db_ok,
                        outcome.state_space_present
                    );
                    if let Some(path) = &outcome.displaced_vault {
                        println!("displaced vault kept at: {path}");
                    }
                    if let Some(path) = &outcome.displaced_state {
                        println!("displaced state kept at: {path}");
                    }
                    if outcome.forget_revival_overridden {
                        println!("warning: forget revival was explicitly overridden");
                    }
                    for warning in &outcome.warnings {
                        println!("warning: {warning}");
                    }
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
        },
        MindspaceCommand::Cutover { command } => match command {
            MindspaceCutoverCommand::Preflight { rollback, json } => {
                let config_path = layout.home().config_file();
                let direction = if rollback {
                    leveler_app::cutover::CutoverDirection::ToLegacy
                } else {
                    leveler_app::cutover::CutoverDirection::ToMindSpace
                };
                let report = leveler_app::cutover::cutover_preflight(
                    &config_path,
                    layout.home().root(),
                    layout.primary_workspace(),
                    direction,
                );
                if json {
                    print_json(&report)?;
                } else {
                    println!(
                        "cutover preflight: ok={} direction={:?} current_backend={} requested_backend={} already_in_target={}",
                        report.ok,
                        report.direction,
                        report.current_backend,
                        report.requested_backend,
                        report.already_in_target
                    );
                    println!(
                        "config: {} valid={} vault={:?} state={:?} space={:?} initialized={} schema={:?} index={:?}",
                        report.config_path,
                        report.config_valid,
                        report.vault_path,
                        report.state_path,
                        report.space_id,
                        report.mindspace_initialized,
                        report.state_schema_version,
                        report.index_status
                    );
                    println!(
                        "pending: proposals={} observations={} intents={} critical_intents={} tombstones={} adoptions={} visual={} imports={} leases={}",
                        report.pending_proposals,
                        report.pending_observations,
                        report.pending_commit_intents,
                        report.critical_commit_intents,
                        report.pending_tombstones,
                        report.pending_adoptions,
                        report.visual_in_flight,
                        report.asset_imports_in_flight,
                        report.active_scope_leases
                    );
                    println!(
                        "legacy_memory_dir={} present={} rollout={} preserved={} mindspace_preserved={}",
                        report.legacy_memory_dir,
                        report.legacy_memory_present,
                        report.legacy_rollout,
                        report.legacy_data_preserved,
                        report.mindspace_data_preserved
                    );
                    for blocker in &report.blockers {
                        println!("blocker: {blocker}");
                    }
                    for warning in &report.warnings {
                        println!("warning: {warning}");
                    }
                }
                Ok(if report.ok {
                    std::process::ExitCode::SUCCESS
                } else {
                    std::process::ExitCode::from(1)
                })
            }
            MindspaceCutoverCommand::Apply { json } => {
                let config_path = layout.home().config_file();
                match leveler_app::cutover::cutover_apply(
                    &config_path,
                    layout.home().root(),
                    layout.primary_workspace(),
                ) {
                    Ok(outcome) => {
                        if json {
                            print_json(&outcome)?;
                        } else {
                            println!(
                                "cutover: {} ({} -> {}) config={} journal={:?}",
                                outcome.status,
                                outcome.backend_from,
                                outcome.backend_to,
                                outcome.config_path,
                                outcome.journal_path
                            );
                            println!(
                                "legacy_data_preserved={} mindspace_data_preserved={}",
                                outcome.legacy_data_preserved, outcome.mindspace_data_preserved
                            );
                            for warning in &outcome.warnings {
                                println!("warning: {warning}");
                            }
                        }
                        Ok(std::process::ExitCode::SUCCESS)
                    }
                    Err(error) => {
                        if json {
                            print_json(&serde_json::json!({"ok": false, "error": error}))?;
                        } else {
                            eprintln!("cutover blocked: {error}");
                        }
                        Ok(std::process::ExitCode::from(1))
                    }
                }
            }
            MindspaceCutoverCommand::Rollback { json } => {
                let config_path = layout.home().config_file();
                match leveler_app::cutover::rollback_apply(
                    &config_path,
                    layout.home().root(),
                    layout.primary_workspace(),
                ) {
                    Ok(outcome) => {
                        if json {
                            print_json(&outcome)?;
                        } else {
                            println!(
                                "rollback: {} ({} -> {}) config={} journal={:?}",
                                outcome.status,
                                outcome.backend_from,
                                outcome.backend_to,
                                outcome.config_path,
                                outcome.journal_path
                            );
                            println!(
                                "legacy_data_preserved={} mindspace_data_preserved={}",
                                outcome.legacy_data_preserved, outcome.mindspace_data_preserved
                            );
                            for warning in &outcome.warnings {
                                println!("warning: {warning}");
                            }
                        }
                        Ok(std::process::ExitCode::SUCCESS)
                    }
                    Err(error) => {
                        if json {
                            print_json(&serde_json::json!({"ok": false, "error": error}))?;
                        } else {
                            eprintln!("rollback blocked: {error}");
                        }
                        Ok(std::process::ExitCode::from(1))
                    }
                }
            }
            MindspaceCutoverCommand::Status { json } => {
                let config_path = layout.home().config_file();
                let status = leveler_app::cutover::backend_status(
                    &config_path,
                    layout.home().root(),
                    layout.primary_workspace(),
                );
                if json {
                    print_json(&status)?;
                } else {
                    println!(
                        "backend: {}  mindspace_enabled={}  legacy_rollout={}  config={}  space={:?}",
                        status.backend,
                        status.mindspace_enabled,
                        status.legacy_rollout,
                        status.config_path,
                        status.space_id
                    );
                    if let Some(reason) = &status.reason {
                        println!("reason: {reason}");
                    }
                    println!(
                        "legacy_memory_dir={} present={}",
                        status.legacy_memory_dir, status.legacy_memory_present
                    );
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
        },
        MindspaceCommand::Usage { json } => {
            let path = layout.database_path();
            let lanes = if path.is_file() {
                match leveler_storage::Database::connect_read_only(&path).await {
                    Ok(db) => leveler_storage::ModelRequestRepository::new(&db)
                        .summarize_by_kind()
                        .await
                        .map_err(|error| anyhow::Error::msg(error.to_string()))?,
                    Err(error) => {
                        return Err(anyhow::Error::msg(format!(
                            "model ledger unreadable at {}: {error}",
                            path.display()
                        )));
                    }
                }
            } else {
                Vec::new()
            };
            if json {
                print_json(&serde_json::json!({
                    "database": path.to_string_lossy(),
                    "ledger_present": path.is_file(),
                    "lanes": lanes,
                }))?;
            } else {
                println!("model ledger: {}", path.display());
                if lanes.is_empty() {
                    println!("  no recorded model requests");
                }
                for lane in &lanes {
                    println!(
                        "  {:<26} calls={} failed={} unmeasured={} in={} out={} cached={:?} reasoning={:?} cost_micros={:?} retries={} latency_ms={}",
                        lane.kind,
                        lane.requests,
                        lane.failed_requests,
                        lane.unmeasured_requests,
                        lane.input_tokens,
                        lane.output_tokens,
                        lane.cached_input_tokens,
                        lane.reasoning_tokens,
                        lane.cost_usd_micros,
                        lane.retries,
                        lane.total_latency_ms
                    );
                }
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
            anyhow::ensure!(metadata.len() <= 256 * 1024, "content file exceeds 256 KiB");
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
            let config = build_config(&paths)?;
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let mut nodes = service.list_nodes(false)?;
            if let Some(directory) = directory
                .as_deref()
                .map(str::trim)
                .filter(|d| !d.is_empty())
            {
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
            let config = build_config(&paths)?;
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
            let config = build_config(&paths)?;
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
            let config = build_config(&paths)?;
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
            let config = build_config(&paths)?;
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
            let config = build_config(&paths)?;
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
            let config = build_config(&paths)?;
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
            let issues =
                service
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
            let config = build_config(&paths)?;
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
        } => decide_issue_cli(
            paths,
            &issue,
            revision,
            IssueUserAction::Resolve,
            reason,
            json,
        ),
        MindspaceIssuesCommand::Defer {
            paths,
            issue,
            revision,
            reason,
            json,
        } => decide_issue_cli(
            paths,
            &issue,
            revision,
            IssueUserAction::Defer,
            reason,
            json,
        ),
        MindspaceIssuesCommand::Ignore {
            paths,
            issue,
            revision,
            reason,
            json,
        } => decide_issue_cli(
            paths,
            &issue,
            revision,
            IssueUserAction::Ignore,
            reason,
            json,
        ),
        MindspaceIssuesCommand::Reopen {
            paths,
            issue,
            revision,
            reason,
            json,
        } => decide_issue_cli(
            paths,
            &issue,
            revision,
            IssueUserAction::Reopen,
            reason,
            json,
        ),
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
    let config = build_config(&paths)?;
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
    let config = build_config(paths)?;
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

async fn cmd_assets(
    layout: leveler_project::Layout,
    command: MindspaceAssetsCommand,
) -> anyhow::Result<std::process::ExitCode> {
    match command {
        MindspaceAssetsCommand::List {
            paths,
            parse_status,
            limit,
            offset,
            json,
        } => {
            let config = build_config(&paths)?;
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let mut assets = service.list_assets(false)?;
            if let Some(filter) = parse_status.as_deref() {
                assets.retain(|asset| asset.parse_status.as_str() == filter);
            }
            let total = assets.len();
            let page: Vec<_> = assets.into_iter().skip(offset).take(limit).collect();
            if json {
                print_json(&serde_json::json!({
                    "total": total,
                    "limit": limit,
                    "offset": offset,
                    "items": page,
                }))?;
            } else {
                for asset in &page {
                    let (state_code, available, _) = service.inspect_asset(asset);
                    println!(
                        "{}  {:<16}  {:<7}  {:<10}  {:>10}B  {}  {}  ({})",
                        asset.asset_id,
                        asset.parse_status.as_str(),
                        asset.asset_kind.as_str(),
                        asset.storage_kind.as_str(),
                        asset.size_bytes,
                        asset.content_hash,
                        asset.original_filename,
                        if available {
                            "available"
                        } else {
                            state_code.as_str()
                        }
                    );
                }
                println!("total: {total}  shown: {}  offset: {offset}", page.len());
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceAssetsCommand::Show {
            paths,
            asset_id,
            chunks,
            json,
        } => {
            let config = build_config(&paths)?;
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let asset = service.get_asset(&asset_id)?;
            let (state_code, available, detail) = service.inspect_asset(&asset);
            let (chunk_items, total_chunks, truncated) =
                service.asset_chunks(&asset_id, chunks, 0)?;
            let links = service
                .state()
                .list_asset_source_links(&service.space().space_id, &asset_id)?;
            let visual_analyses = leveler_app::mindspace_visual::show_explicit(
                config.clone(),
                paths.space.clone(),
                &asset_id,
            )
            .unwrap_or_default();
            if json {
                print_json(&serde_json::json!({
                    "asset": asset,
                    "available": available,
                    "availability": state_code,
                    "integrity_detail": detail,
                    "chunks_total": total_chunks,
                    "chunks_truncated": truncated,
                    "chunks": chunk_items,
                    "sources": links,
                    "visual_analyses": visual_analyses,
                }))?;
            } else {
                println!("asset: {}", asset.asset_id);
                println!("filename: {}", asset.original_filename);
                println!(
                    "kind: {}  mime: {}  size: {}",
                    asset.asset_kind.as_str(),
                    asset.mime_type,
                    asset.size_bytes
                );
                println!("hash: {}", asset.content_hash);
                println!(
                    "storage: {}  path: {}",
                    asset.storage_kind.as_str(),
                    asset.storage_path.as_deref().unwrap_or("-")
                );
                println!(
                    "status: {}  parse: {}",
                    asset.status.as_str(),
                    asset.parse_status.as_str()
                );
                println!(
                    "index: {}  availability: {} (available={available})",
                    asset.index_state, state_code
                );
                if let Some(error) = &asset.parse_error {
                    println!("parse error: {error}");
                }
                if let Some(detail) = detail {
                    println!("integrity detail: {detail}");
                }
                println!("metadata: {}", asset.metadata);
                println!(
                    "sources: {}",
                    links
                        .iter()
                        .map(|link| link.source_id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                if !visual_analyses.is_empty() {
                    println!("visual analyses: {}", visual_analyses.len());
                    for analysis in &visual_analyses {
                        println!(
                            "- {} [{}] {} {} {}/{} run={} usage req={} tokens={}",
                            analysis.analysis_id,
                            analysis.kind,
                            analysis.page_identity,
                            analysis.status,
                            analysis.provider,
                            analysis.model,
                            analysis.run_index,
                            analysis.usage.requests,
                            analysis.usage.total_tokens
                        );
                    }
                }
                for chunk in &chunk_items {
                    let location = chunk
                        .page_number
                        .map(|page| format!("page {page}"))
                        .or_else(|| chunk.paragraph_index.map(|p| format!("paragraph {p}")))
                        .unwrap_or_else(|| format!("chunk {}", chunk.chunk_index));
                    println!(
                        "--- {} [{location}] source={} ---",
                        chunk.chunk_id, chunk.source_id
                    );
                    println!("{}", chunk.text);
                }
                if truncated {
                    println!("... {} of {} chunks shown", chunk_items.len(), total_chunks);
                }
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceAssetsCommand::Import {
            paths,
            path,
            reference_only,
            json,
        } => {
            let config = build_config(&paths)?;
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let mode = if reference_only {
                AssetImportMode::ExternalReference
            } else {
                AssetImportMode::Managed
            };
            let outcome = service.import_asset_file(&path, mode, &now_utc_rfc3339())?;
            let (state_code, available, _) = service.inspect_asset(&outcome.asset);
            if json {
                print_json(&serde_json::json!({
                    "outcome": outcome,
                    "available": available,
                    "availability": state_code,
                }))?;
            } else {
                println!("asset: {}", outcome.asset.asset_id);
                println!("filename: {}", outcome.asset.original_filename);
                println!("hash: {}", outcome.asset.content_hash);
                println!(
                    "storage: {} {}",
                    outcome.asset.storage_kind.as_str(),
                    outcome
                        .asset
                        .storage_path
                        .as_deref()
                        .unwrap_or("(external reference)")
                );
                println!(
                    "parse: {}  index: {}  chunks: {}  deduplicated: {}  index_synced: {}",
                    outcome.asset.parse_status.as_str(),
                    outcome.asset.index_state,
                    outcome.chunk_count,
                    outcome.deduplicated,
                    outcome.index_synced
                );
                if let Some(error) = &outcome.asset.parse_error {
                    println!("parse error: {error}");
                }
                for warning in &outcome.warnings {
                    println!("warning: {warning}");
                }
            }
            let failed_parse = matches!(
                outcome.asset.parse_status,
                leveler_mindspace::ParseStatus::Failed
                    | leveler_mindspace::ParseStatus::TextUnavailable
            );
            Ok(if failed_parse {
                std::process::ExitCode::from(2)
            } else {
                std::process::ExitCode::SUCCESS
            })
        }
        MindspaceAssetsCommand::Search {
            paths,
            query,
            limit,
            offset,
            json,
        } => {
            let config = build_config(&paths)?;
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let response = service.search_assets(&query, limit, offset)?;
            if json {
                print_json(&response)?;
            } else if response.results.is_empty() {
                println!("no asset results");
            } else {
                for hit in &response.results {
                    let location = hit
                        .page_number
                        .map(|page| format!("page {page}"))
                        .or_else(|| hit.paragraph_index.map(|p| format!("paragraph {p}")))
                        .unwrap_or_else(|| "-".to_owned());
                    println!(
                        "{:.3}  {}  {}  {}  {}  source={}  available={} [{}]",
                        hit.score,
                        hit.asset_id,
                        hit.original_filename,
                        hit.match_kind,
                        location,
                        hit.source_id.as_deref().unwrap_or("-"),
                        hit.available,
                        hit.availability
                    );
                    println!("  {}", hit.snippet);
                }
                if response.truncated {
                    println!("... more results available");
                }
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceAssetsCommand::Status { paths, json } => {
            let config = build_config(&paths)?;
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let assets = service.list_assets(false)?;
            let failed = assets
                .iter()
                .filter(|asset| asset.parse_status == leveler_mindspace::ParseStatus::Failed)
                .count();
            let text_unavailable = assets
                .iter()
                .filter(|asset| {
                    asset.parse_status == leveler_mindspace::ParseStatus::TextUnavailable
                })
                .count();
            let indexed = assets
                .iter()
                .filter(|asset| asset.index_state == "indexed")
                .count();
            let indexed_assets = leveler_mindspace::index::SearchIndex::open_existing(
                &service.config().index_db_path(),
            )
            .ok()
            .and_then(|index| index.asset_index_count(&service.space().space_id).ok())
            .unwrap_or(0);
            if json {
                print_json(&serde_json::json!({
                    "assets": assets.len(),
                    "parse_failed": failed,
                    "text_unavailable": text_unavailable,
                    "indexed": indexed,
                    "index_asset_rows": indexed_assets,
                }))?;
            } else {
                println!(
                    "assets: {}  parse_failed: {failed}  text_unavailable: {text_unavailable}  index_state_indexed: {indexed}  index_asset_rows: {indexed_assets}",
                    assets.len()
                );
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceAssetsCommand::Retry {
            paths,
            asset_id,
            json,
        } => {
            let config = build_config(&paths)?;
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let asset = service.retry_asset_parse(&asset_id, &now_utc_rfc3339())?;
            if json {
                print_json(&asset)?;
            } else {
                println!(
                    "asset: {}  parse: {}  index: {}",
                    asset.asset_id,
                    asset.parse_status.as_str(),
                    asset.index_state
                );
                if let Some(error) = &asset.parse_error {
                    println!("parse error: {error}");
                }
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceAssetsCommand::Extract {
            paths,
            asset_id,
            json,
        } => {
            let config = build_config(&paths)?;
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let asset = service.extract_external_asset(&asset_id, &now_utc_rfc3339())?;
            if json {
                print_json(&asset)?;
            } else {
                println!(
                    "asset: {}  parse: {}  index: {}  chunks: {}",
                    asset.asset_id,
                    asset.parse_status.as_str(),
                    asset.index_state,
                    service
                        .state()
                        .count_asset_chunks(&asset.space_id, &asset.asset_id)?
                );
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceAssetsCommand::Forget {
            paths,
            asset_id,
            content_hash,
            keep_original,
            json,
        } => {
            let config = build_config(&paths)?;
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let outcome = service.forget_asset(
                &asset_id,
                &content_hash,
                ForgetReason::UserRequest,
                !keep_original,
                &now_utc_rfc3339(),
            )?;
            if json {
                print_json(&outcome)?;
            } else {
                println!(
                    "asset: {}  status: {}  tombstone: {}  chunks_removed: {}  original_removed: {}",
                    outcome.asset_id,
                    outcome.status,
                    outcome.tombstone_id,
                    outcome.derived_chunks_removed,
                    outcome.original_removed
                );
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceAssetsCommand::Verify {
            paths,
            asset_id,
            json,
        } => {
            let config = build_config(&paths)?;
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let ids: Vec<String> = match asset_id {
                Some(id) => vec![id],
                None => service
                    .list_assets(false)?
                    .into_iter()
                    .map(|asset| asset.asset_id)
                    .collect(),
            };
            let now = now_utc_rfc3339();
            let mut results = Vec::new();
            let mut all_ok = true;
            for id in ids {
                let (asset, available, detail) = service.verify_asset(&id, &now)?;
                all_ok &= available;
                results.push(serde_json::json!({
                    "asset_id": asset.asset_id,
                    "filename": asset.original_filename,
                    "storage_state": asset.storage_state,
                    "available": available,
                    "detail": detail,
                }));
            }
            if json {
                print_json(&serde_json::json!({"ok": all_ok, "assets": results}))?;
            } else {
                for item in &results {
                    println!(
                        "{}  {}  {}  available={}  {}",
                        item["asset_id"].as_str().unwrap_or("-"),
                        item["filename"].as_str().unwrap_or("-"),
                        item["storage_state"].as_str().unwrap_or("-"),
                        item["available"].as_bool().unwrap_or(false),
                        item["detail"].as_str().unwrap_or("")
                    );
                }
            }
            Ok(if all_ok {
                std::process::ExitCode::SUCCESS
            } else {
                std::process::ExitCode::from(2)
            })
        }
        MindspaceAssetsCommand::VisualAnalyze {
            paths,
            asset_id,
            kind,
            model,
            pages,
            range,
            all_pages,
            question,
            consent,
            reanalyze,
            allow_unknown_remote_retry,
            operation_id,
            expected_hash,
            json,
        } => {
            let config = build_config(&paths)?;
            let _ = leveler_app::mindspace_visual::recover_explicit(
                config.clone(),
                paths.space.clone(),
            )
            .map_err(anyhow::Error::msg)?;
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let asset = service.get_asset(&asset_id)?;
            if let Some(expected) = expected_hash.as_deref()
                && expected != asset.content_hash
            {
                anyhow::bail!("asset hash does not match the inspected hash");
            }
            let page_range = match range.as_deref() {
                None => None,
                Some(text) => Some(parse_page_range(text)?),
            };
            let input = leveler_app::mindspace_visual::VisualRequestInput {
                asset_id,
                expected_content_hash: asset.content_hash,
                kind,
                pages,
                page_range,
                all_pages,
                model,
                question,
                consent,
                reanalyze,
                allow_unknown_remote_retry,
                operation_id,
            };
            let app = leveler_app::Application::assemble(layout)?;
            let outcome = leveler_app::mindspace_visual::plan_explicit(
                &app,
                config.clone(),
                paths.space.clone(),
                input,
            );
            if !outcome.result.ok {
                if json {
                    print_json(&outcome.result)?;
                } else {
                    println!("{}", outcome.result.message);
                }
                return Ok(std::process::ExitCode::from(2));
            }
            if outcome.worker_needed
                && let Some(task_id) = outcome.task_id.clone()
            {
                leveler_app::mindspace_visual::run_explicit(
                    &app,
                    config.clone(),
                    paths.space.clone(),
                    task_id.clone(),
                )
                .await
                .map_err(anyhow::Error::msg)?;
                let analyses = leveler_app::mindspace_visual::show_explicit(
                    config.clone(),
                    paths.space.clone(),
                    &outcome.result.asset_id.clone().unwrap_or_default(),
                )
                .unwrap_or_default();
                let analyses: Vec<_> = analyses
                    .into_iter()
                    .filter(|row| row.task_id == task_id)
                    .collect();
                if json {
                    print_json(&serde_json::json!({
                        "result": outcome.result,
                        "analyses": analyses,
                    }))?;
                } else {
                    print_visual_result_text(&outcome.result);
                    for analysis in &analyses {
                        print_visual_analysis(analysis);
                    }
                }
            } else if json {
                print_json(&serde_json::json!({
                    "result": outcome.result,
                    "analyses": [],
                }))?;
            } else {
                print_visual_result_text(&outcome.result);
                if outcome.result.consent_required
                    && let Some(task_id) = outcome.result.visual_task_id.as_deref()
                {
                    println!(
                        "next: leveler mindspace assets visual consent --task {task_id} --asset-id {}",
                        outcome.result.asset_id.as_deref().unwrap_or("<asset_id>")
                    );
                }
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceAssetsCommand::VisualConsent {
            paths,
            asset_id,
            task,
            expected_hash,
            json,
        } => {
            let config = build_config(&paths)?;
            let service = MindSpaceService::open_existing(&config, paths.space.as_deref())?;
            let asset = service.get_asset(&asset_id)?;
            if let Some(expected) = expected_hash.as_deref()
                && expected != asset.content_hash
            {
                anyhow::bail!("asset hash does not match the inspected hash");
            }
            let app = leveler_app::Application::assemble(layout)?;
            let outcome = leveler_app::mindspace_visual::confirm_explicit(
                &app,
                config.clone(),
                paths.space.clone(),
                leveler_app::mindspace_visual::VisualConfirmInput {
                    asset_id: asset_id.clone(),
                    task_id: task.clone(),
                    expected_content_hash: asset.content_hash,
                },
            );
            if !outcome.result.ok {
                if json {
                    print_json(&outcome.result)?;
                } else {
                    println!("{}", outcome.result.message);
                }
                return Ok(std::process::ExitCode::from(2));
            }
            if outcome.worker_needed {
                leveler_app::mindspace_visual::run_explicit(
                    &app,
                    config.clone(),
                    paths.space.clone(),
                    task.clone(),
                )
                .await
                .map_err(anyhow::Error::msg)?;
            }
            let analyses = leveler_app::mindspace_visual::show_explicit(
                config.clone(),
                paths.space.clone(),
                &asset_id,
            )
            .unwrap_or_default();
            let analyses: Vec<_> = analyses
                .into_iter()
                .filter(|row| row.task_id == task)
                .collect();
            if json {
                print_json(&serde_json::json!({
                    "result": outcome.result,
                    "analyses": analyses,
                }))?;
            } else {
                print_visual_result_text(&outcome.result);
                for analysis in &analyses {
                    print_visual_analysis(analysis);
                }
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        MindspaceAssetsCommand::VisualCancel {
            paths,
            asset_id,
            task,
            json,
        } => {
            let config = build_config(&paths)?;
            let outcome = leveler_app::mindspace_visual::cancel_explicit(
                config,
                paths.space.clone(),
                &asset_id,
                task.as_deref(),
            );
            if json {
                print_json(&outcome.result)?;
            } else {
                print_visual_result_text(&outcome.result);
            }
            Ok(if outcome.result.ok {
                std::process::ExitCode::SUCCESS
            } else {
                std::process::ExitCode::from(2)
            })
        }
        MindspaceAssetsCommand::VisualShow {
            paths,
            asset_id,
            task,
            json,
        } => {
            let config = build_config(&paths)?;
            let mut analyses = leveler_app::mindspace_visual::show_explicit(
                config,
                paths.space.clone(),
                &asset_id,
            )
            .map_err(anyhow::Error::msg)?;
            if let Some(task) = task.as_deref() {
                analyses.retain(|row| row.task_id == task);
            }
            if json {
                print_json(&serde_json::json!({
                    "asset_id": asset_id,
                    "analyses": analyses,
                }))?;
            } else {
                for analysis in &analyses {
                    print_visual_analysis(analysis);
                }
                if analyses.is_empty() {
                    println!("no visual analyses for {asset_id}");
                }
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
    }
}

fn parse_page_range(text: &str) -> anyhow::Result<leveler_client_protocol::UiMindSpacePageRange> {
    let (start, end) = text
        .split_once('-')
        .ok_or_else(|| anyhow::anyhow!("range must look like start-end (e.g. 2-5)"))?;
    let start: u32 = start.trim().parse()?;
    let end: u32 = end.trim().parse()?;
    Ok(leveler_client_protocol::UiMindSpacePageRange { start, end })
}

fn print_visual_result_text(result: &leveler_client_protocol::UiMindSpaceActionResult) {
    println!("{} [{}]: {}", result.action, result.status, result.message);
    if let Some(code) = &result.error_code {
        println!("error_code: {code}");
    }
    if let Some(consent) = &result.visual_consent {
        println!("--- consent summary ---");
        println!("task: {}", consent.task_id);
        println!("asset: {} ({})", consent.asset_filename, consent.asset_id);
        println!("provider/model: {}/{}", consent.provider, consent.model);
        println!(
            "kind: {}  pages: {}  images: {}",
            consent.kind, consent.page_count, consent.image_count
        );
        if !consent.page_numbers.is_empty() {
            println!("page_numbers: {:?}", consent.page_numbers);
        }
        println!(
            "estimated upload bytes: {} (estimate={})",
            consent.estimated_upload_bytes, consent.upload_estimate_is_estimate
        );
        println!(
            "estimated tokens: {:?}  estimated cost micro-USD: {:?}",
            consent.estimated_tokens, consent.estimated_cost_usd_micros
        );
        println!("cost note: {}", consent.cost_estimate_note);
        println!("action: {}", consent.action_description);
    }
    if !result.skipped_text_pages.is_empty() {
        println!("skipped text-layer pages: {:?}", result.skipped_text_pages);
    }
}

fn print_visual_analysis(analysis: &leveler_client_protocol::UiMindSpaceVisualAnalysis) {
    println!(
        "--- {} [{}] {} {} {}/{} run={} attempt={} validation={} ---",
        analysis.analysis_id,
        analysis.kind,
        analysis.page_identity,
        analysis.status,
        analysis.provider,
        analysis.model,
        analysis.run_index,
        analysis.attempt,
        analysis.validation_status
    );
    println!(
        "usage: requests={} input={} output={} cached={} total={} latency_ms={} estimated_cost_usd_micros={:?}",
        analysis.usage.requests,
        analysis.usage.input_tokens,
        analysis.usage.output_tokens,
        analysis.usage.cached_input_tokens,
        analysis.usage.total_tokens,
        analysis.usage.latency_ms,
        analysis.usage.estimated_cost_usd_micros
    );
    println!(
        "model_derived={} consented={} request_dispatched={} remote_result_unknown={} input_bytes={:?} input_sha256={:?}",
        analysis.model_derived,
        analysis.consented,
        analysis.request_dispatched,
        analysis.remote_result_unknown,
        analysis.input_bytes,
        analysis.input_sha256
    );
    if let Some(error_code) = &analysis.error_code {
        println!(
            "error: {}: {}",
            error_code,
            analysis.error_message.as_deref().unwrap_or("-")
        );
    }
    if !analysis.source_ids.is_empty() {
        println!("sources: {}", analysis.source_ids.join(", "));
    }
    if !analysis.chunk_ids.is_empty() {
        println!("chunks: {}", analysis.chunk_ids.join(", "));
    }
    if let Some(result) = &analysis.result {
        println!("model-derived result (not manually verified):");
        if !result.visible_text.is_empty() {
            println!("visible_text: {}", result.visible_text);
        } else if !result.has_readable_text {
            println!("visible_text: (model reported no readable text)");
        }
        if !result.visual_description.is_empty() {
            println!("visual_description: {}", result.visual_description);
        }
        for element in &result.elements {
            println!(
                "element [{}] {} {}",
                element.kind, element.label, element.detail
            );
        }
        for item in &result.interpretations {
            println!("interpretation (unconfirmed): {item}");
        }
        for item in &result.unknowns {
            println!("unknown: {item}");
        }
        for item in &result.unreadable_regions {
            println!("unreadable: {item}");
        }
        if let Some(answer) = &result.answer {
            println!("answer (model): {answer}");
        }
    }
}
