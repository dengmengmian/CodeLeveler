//! CLI surface for durable permission rules (SEC-1).
//!
//! Rules live in:
//! - global: `$LEVELER_HOME/permissions.yaml` (default `~/.leveler/permissions.yaml`)
//! - project: `~/.leveler/projects/<hash>/permissions.yaml` (written by
//!   ApproveAlways, next to `sessions.db`)
//! - repo: `<repo>/.leveler/permissions.yaml` (user-authored / legacy
//!   ApproveAlways target, still honored)
//!
//! `list` shows all three; `clear` removes the project file and the repo file.

use std::path::{Path, PathBuf};

use leveler_execution::{
    PermissionRule, RuleEffect, clear_rules_file, load_rules_file, project_rules_path,
};
use leveler_project::Layout;

use crate::cli::PermissionsCommand;
use crate::output::Line;

pub(crate) async fn cmd_permissions(
    layout: Layout,
    cmd: PermissionsCommand,
) -> anyhow::Result<std::process::ExitCode> {
    match cmd {
        PermissionsCommand::List => {
            let global_home = leveler_home();
            let global_path = global_home.join("permissions.yaml");

            println!("{}", Line::heading("Permission rules"));
            println!();
            print_source("global", &global_path);
            print_source("project", &layout.permissions_path());
            print_source("repo", &project_rules_path(layout.require_workspace()?));
            // The repo file is trust-gated, so listing its rules without saying
            // whether they apply would misrepresent what is in force.
            if !leveler_execution::untrusted_project_files(
                &global_home,
                layout.require_workspace()?,
            )
            .iter()
            .any(|entry| entry.path.ends_with("permissions.yaml"))
            {
                return Ok(std::process::ExitCode::SUCCESS);
            }
            println!(
                "{}",
                Line::warn("the repo rules above are NOT in force — the file is untrusted")
            );
            println!("  review it, then run: leveler trust");
            Ok(std::process::ExitCode::SUCCESS)
        }
        PermissionsCommand::Clear => {
            let mut cleared = false;
            for path in [
                layout.permissions_path(),
                project_rules_path(layout.require_workspace()?),
            ] {
                let existed = path.is_file();
                clear_rules_file(&path).map_err(anyhow::Error::msg)?;
                if existed {
                    cleared = true;
                    println!(
                        "{}",
                        Line::ok(&format!("cleared project rules ({})", path.display()))
                    );
                }
            }
            if !cleared {
                println!("{}", Line::warn("no project rules file to clear"));
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        PermissionsCommand::Grants { session, json } => {
            let workspace = layout.require_workspace()?;
            let project = leveler_execution::resolve_project_identity(workspace)
                .await
                .map_err(anyhow::Error::msg)?;
            let app = leveler_app::Application::assemble(layout.clone())?;
            let db = app.open_database().await?;
            let grants =
                leveler_storage::ResourceGrantStore::list(&db, &project, session.as_deref())
                    .await?;
            if json {
                let rows: Vec<serde_json::Value> = grants
                    .iter()
                    .map(|grant| {
                        serde_json::json!({
                            "id": grant.id,
                            "scope": match grant.scope {
                                leveler_coding_grants::GrantScope::Session => "session",
                                leveler_coding_grants::GrantScope::Project => "project",
                                leveler_coding_grants::GrantScope::Once => "once",
                            },
                            "session": grant.session_identity,
                            "capability": format!("{:?}", grant.binding.capability),
                            "resource": resource_summary(&grant.binding.resource),
                        })
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&rows)?);
                return Ok(std::process::ExitCode::SUCCESS);
            }
            if grants.is_empty() {
                println!("{}", Line::warn("no resource grants"));
                return Ok(std::process::ExitCode::SUCCESS);
            }
            println!("{}", Line::heading("Resource grants"));
            for grant in grants {
                let scope = match grant.scope {
                    leveler_coding_grants::GrantScope::Session => {
                        format!("session {}", grant.session_identity)
                    }
                    leveler_coding_grants::GrantScope::Project => "project".to_string(),
                    leveler_coding_grants::GrantScope::Once => "once".to_string(),
                };
                println!(
                    "  {}  [{}]  {:?}  {}",
                    grant.id,
                    scope,
                    grant.binding.capability,
                    resource_summary(&grant.binding.resource),
                );
            }
            println!();
            println!("  revoke one: leveler permissions revoke-grant <id>");
            Ok(std::process::ExitCode::SUCCESS)
        }
        PermissionsCommand::RevokeGrant { id } => {
            let workspace = layout.require_workspace()?;
            let project = leveler_execution::resolve_project_identity(workspace)
                .await
                .map_err(anyhow::Error::msg)?;
            let app = leveler_app::Application::assemble(layout.clone())?;
            let db = app.open_database().await?;
            if leveler_storage::ResourceGrantStore::revoke(&db, &project, &id).await? {
                println!("{}", Line::ok(&format!("revoked resource grant `{id}`")));
                println!(
                    "  already-admitted calls keep their frozen policy; the next admission \
                     no longer matches this grant"
                );
                Ok(std::process::ExitCode::SUCCESS)
            } else {
                println!("{}", Line::warn(&format!("no resource grant `{id}`")));
                Ok(std::process::ExitCode::FAILURE)
            }
        }
    }
}

/// A non-secret rendering of one resolved resource.
fn resource_summary(resource: &leveler_coding_grants::ResourceIdentity) -> String {
    use leveler_coding_grants::ResourceIdentity;
    match resource {
        ResourceIdentity::FilesystemPath { canonical_path, .. } => format!("path {canonical_path}"),
        ResourceIdentity::ConfiguredRemote { remote_name, .. } => {
            format!("remote {remote_name}")
        }
        ResourceIdentity::Repository { .. } => "repository".to_string(),
        ResourceIdentity::Credential { host, .. } => format!("credential {host}"),
        ResourceIdentity::BackgroundTask { task_id, .. } => format!("task {task_id}"),
        ResourceIdentity::ExternalProcess { pid, .. } => format!("pid {pid}"),
    }
}

fn print_source(label: &str, path: &Path) {
    println!("{}  {}", Line::heading(label), path.display());
    match load_rules_file(path) {
        Ok(set) if set.is_empty() => {
            if path.is_file() {
                println!("  (file empty — no rules)");
            } else {
                println!("  (no file)");
            }
        }
        Ok(set) => {
            for (i, rule) in set.rules().iter().enumerate() {
                println!("  {}. {}", i + 1, format_rule(rule));
            }
        }
        Err(e) => {
            println!("  {}", Line::fail(&e));
        }
    }
    println!();
}

fn format_rule(rule: &PermissionRule) -> String {
    let effect = match rule.effect {
        RuleEffect::Allow => "allow",
        RuleEffect::Ask => "ask",
        RuleEffect::Deny => "deny",
    };
    let mut parts = Vec::new();
    if let Some(tool) = &rule.match_.tool {
        parts.push(format!("tool={tool}"));
    }
    if let Some(prefix) = &rule.match_.command_prefix {
        parts.push(format!("command_prefix={prefix:?}"));
    }
    // The condition that narrows a rule to ONE verbatim command. Leaving it out
    // printed the rule "始终允许" writes for a compound shell command as a bare
    // `allow tool=shell_command` — every shell command, to anyone auditing it.
    if let Some(exact) = &rule.match_.command_exact {
        parts.push(format!("command_exact={exact:?}"));
    }
    if let Some(glob) = &rule.match_.write_path_glob {
        parts.push(format!("write_path_glob={glob:?}"));
    }
    if parts.is_empty() {
        parts.push("(empty match)".into());
    }
    format!("{effect}  {}", parts.join(" "))
}

/// The global leveler home root. Resolution (incl. the workspace-external temp
/// fallback when no `HOME` is set) is owned by [`leveler_core::LevelerHome`].
fn leveler_home() -> PathBuf {
    leveler_core::LevelerHome::resolve(leveler_core::environment())
        .root()
        .to_path_buf()
}

// Unit tests for this module live in `tests/permissions.rs` (bin-only crate).
