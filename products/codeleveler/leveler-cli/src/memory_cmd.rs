//! `leveler memory` — inspect and manage unified long-term memory.
//!
//! MSM: MindSpace Vault Markdown (`06-Memory/`) is the only long-term memory
//! authority. Every command projects the runtime's own durable state; nothing
//! here invents a model turn except the explicit `dream` pass.

use leveler_app::memory::MemoryRuntime;
use leveler_client_protocol::UiMemoryStatus;
use leveler_project::Layout;

use crate::cli::MemoryCommand;

pub async fn cmd_memory(
    layout: Layout,
    command: MemoryCommand,
) -> anyhow::Result<std::process::ExitCode> {
    let config = leveler_app::ConfigManager::load(layout.clone())?;
    let runtime = MemoryRuntime::new(&layout, config);
    match command {
        MemoryCommand::Status { json } => {
            let status = runtime.ui_status(None).await;
            if json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                print_status(&status);
            }
        }
        MemoryCommand::List {
            scope,
            state,
            category,
            json,
        } => {
            let entries = runtime
                .memory_entries(None)
                .await
                .map_err(anyhow::Error::msg)?;
            let filtered: Vec<_> = entries
                .into_iter()
                .filter(|entry| {
                    scope
                        .as_deref()
                        .is_none_or(|want| entry.scope.as_str() == want)
                })
                .filter(|entry| {
                    state.as_deref().is_none_or(|want| {
                        entry.state.as_str() == want
                            || (want == "candidate" && entry.state.as_str() == "draft")
                    })
                })
                .filter(|entry| {
                    category
                        .as_deref()
                        .is_none_or(|want| entry.category.as_str() == want)
                })
                .collect();
            if json {
                println!("{}", serde_json::to_string_pretty(&filtered)?);
            } else if filtered.is_empty() {
                println!("no memory notes matched");
            } else {
                for entry in &filtered {
                    println!(
                        "{:<10} {:<12} {:<12} {}  {}",
                        entry.state.as_str(),
                        entry.scope.as_str(),
                        entry.category.as_str(),
                        entry.path,
                        entry.title
                    );
                }
            }
        }
        MemoryCommand::Show { path, json } => {
            use leveler_app::memory::MemoryReadFailure;
            let file = match runtime.read_note(&path).await {
                Ok(file) => file,
                Err((kind, error)) if json => {
                    let code = match kind {
                        MemoryReadFailure::Disabled => "disabled",
                        MemoryReadFailure::InvalidPath => "invalid_path",
                        MemoryReadFailure::Unavailable => "unavailable",
                        MemoryReadFailure::NotFound => "not_found",
                        MemoryReadFailure::ReadFailed => "read_failed",
                    };
                    eprintln!(
                        "{}",
                        serde_json::json!({"type":"error", "code":code, "message":error})
                    );
                    return Ok(std::process::ExitCode::FAILURE);
                }
                Err((_, error)) => anyhow::bail!("{error}"),
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&file)?);
            } else {
                print!("{}", file.content);
                if !file.content.ends_with('\n') {
                    println!();
                }
                if file.truncated {
                    eprintln!(
                        "\n[truncated: showing the first {} of {} bytes]",
                        file.content.len(),
                        file.total_bytes
                    );
                }
                eprintln!("blake3: {}", file.content_hash);
            }
        }
        MemoryCommand::Search { query, limit, json } => {
            let hits = runtime
                .memory_search(None, &query, limit)
                .await
                .map_err(anyhow::Error::msg)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&hits)?);
            } else if hits.is_empty() {
                println!("no memory or knowledge matched `{query}`");
            } else {
                for hit in &hits {
                    println!(
                        "- [{}] {} — {} ({})",
                        hit.scope,
                        hit.path,
                        hit.title,
                        hit.category.as_deref().unwrap_or("knowledge")
                    );
                    for line in hit.excerpt.lines().take(4) {
                        println!("  {line}");
                    }
                }
            }
        }
        MemoryCommand::Remember {
            text,
            scope,
            category,
            supersedes,
        } => {
            let scope = scope.unwrap_or_else(|| "default".to_owned());
            let saved = runtime
                .remember_in_scope_for_session(
                    None,
                    &scope,
                    category.as_deref(),
                    &text,
                    supersedes.as_deref(),
                )
                .await
                .map_err(anyhow::Error::msg)?;
            match saved {
                Some(path) => println!("Saved to memory: {}", path.display()),
                None => anyhow::bail!("nothing to remember: the note was empty"),
            }
        }
        MemoryCommand::Update {
            path,
            content,
            file,
        } => {
            let content = match (content, file) {
                (Some(content), None) => content,
                (None, Some(file)) => std::fs::read_to_string(&file)
                    .map_err(|error| anyhow::anyhow!("{}: {error}", file.display()))?,
                (Some(_), Some(_)) => {
                    anyhow::bail!("pass either --content or --file, not both")
                }
                (None, None) => anyhow::bail!("update requires --content or --file"),
            };
            let outcome = runtime
                .update_memory_for_session(None, &path, &content)
                .await
                .map_err(anyhow::Error::msg)?;
            println!(
                "Updated {} (state: {}, revision: {}).",
                outcome.path,
                outcome.status,
                outcome.revision_id.as_deref().unwrap_or("-")
            );
        }
        MemoryCommand::Correct {
            path,
            fact,
            new_fact,
            json,
        } => {
            let outcome = runtime
                .update_memory_fact_for_session(None, &path, &fact, &new_fact)
                .await
                .map_err(anyhow::Error::msg)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "status": outcome.status,
                        "node_id": outcome.node_id,
                        "path": outcome.path,
                        "revision_id": outcome.revision_id,
                        "reason": outcome.reason,
                    }))?
                );
            } else {
                println!(
                    "Corrected {} (state: {}, revision: {}).",
                    outcome.path,
                    outcome.status,
                    outcome.revision_id.as_deref().unwrap_or("-")
                );
            }
        }
        MemoryCommand::Archive { path } => {
            let outcome = runtime
                .transition_memory_for_session(None, &path, "archived")
                .await
                .map_err(anyhow::Error::msg)?;
            println!("Archived {} ({}).", outcome.path, outcome.status);
        }
        MemoryCommand::Restore { path } => {
            let outcome = runtime
                .transition_memory_for_session(None, &path, "active")
                .await
                .map_err(anyhow::Error::msg)?;
            println!("Restored {} to active ({}).", outcome.path, outcome.status);
        }
        MemoryCommand::Forget {
            path,
            content_hash,
            fact,
            auto_learned,
        } => {
            if auto_learned {
                if path.is_some() || content_hash.is_some() || fact.is_some() {
                    anyhow::bail!(
                        "`--auto-learned` cannot be combined with a path, --hash or --fact"
                    );
                }
                let count = runtime
                    .forget_auto_learned_for_session(None)
                    .await
                    .map_err(anyhow::Error::msg)?;
                println!("Forgot {count} automatically learned memory note(s).");
            } else {
                let path = path.ok_or_else(|| {
                    anyhow::anyhow!("forget requires a memory note path or --auto-learned")
                })?;
                let content_hash = content_hash
                    .ok_or_else(|| anyhow::anyhow!("forget requires --hash from `memory show`"))?;
                let preview = runtime.read_ui_file("", &path).await;
                if let Some(error) = preview.error.as_deref() {
                    anyhow::bail!("{error}");
                }
                if preview.content_hash != content_hash {
                    anyhow::bail!(
                        "forget refused: the note changed since it was previewed; run `show` again"
                    );
                }
                let message = runtime
                    .forget_for_session(None, &path, fact.as_deref())
                    .await
                    .map_err(anyhow::Error::msg)?;
                println!("Forgot {}: {message}", path);
            }
        }
        MemoryCommand::Inspect { path, json } => {
            let entries = runtime
                .memory_entries(None)
                .await
                .map_err(anyhow::Error::msg)?;
            let entry = entries
                .into_iter()
                .find(|entry| entry.path == path || entry.node_id == path)
                .ok_or_else(|| anyhow::anyhow!("no memory note matches {path}"))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&entry)?);
            } else {
                println!("node_id: {}", entry.node_id);
                println!("path: {}", entry.path);
                println!("title: {}", entry.title);
                println!("scope: {}", entry.scope.as_str());
                println!("category: {}", entry.category.as_str());
                println!("state: {}", entry.state.as_str());
                println!("trust: {}", entry.trust.as_str());
                println!("updated_at: {}", entry.updated_at);
                if let Some(from) = &entry.valid_from {
                    println!("valid_from: {from}");
                }
                if let Some(until) = &entry.valid_until {
                    println!("valid_until: {until}");
                }
                if !entry.sources.is_empty() {
                    println!("sources: {}", entry.sources.join(", "));
                }
            }
        }
        MemoryCommand::Reindex { json } => {
            let message = runtime.reindex_memory().await.map_err(anyhow::Error::msg)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "ok": true,
                        "message": message,
                    }))?
                );
            } else {
                println!("{message}");
            }
        }
        MemoryCommand::Promote {
            paths,
            title,
            directory,
            content,
            file,
            json,
        } => {
            let content = match (content, file) {
                (Some(content), None) => content,
                (None, Some(file)) => std::fs::read_to_string(&file)
                    .map_err(|error| anyhow::anyhow!("{}: {error}", file.display()))?,
                (Some(_), Some(_)) => {
                    anyhow::bail!("pass either --content or --file, not both")
                }
                (None, None) => anyhow::bail!("promote requires --content or --file"),
            };
            let outcome = runtime
                .promote_memory_for_session(None, &paths, &directory, &title, &content)
                .await
                .map_err(anyhow::Error::msg)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&outcome)?);
            } else {
                println!(
                    "Promoted {} memory note(s) to knowledge: {} (state: {}, archived: {})",
                    paths.len(),
                    outcome.knowledge_path,
                    outcome.status,
                    outcome.archived_memory_notes.len()
                );
            }
        }
        MemoryCommand::Migrate {
            preview,
            apply,
            rollback,
            json,
        } => {
            let modes = usize::from(preview) + usize::from(apply) + usize::from(rollback);
            if modes != 1 {
                anyhow::bail!("pass exactly one of --preview, --apply or --rollback");
            }
            if preview {
                let report = runtime
                    .legacy_migration_preview()
                    .await
                    .map_err(anyhow::Error::msg)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!(
                        "legacy root: {} (present: {})\nobservations: {}  topics: {}  ready: {}  already migrated: {}  duplicates: {}  conflicts: {}  secrets refused: {}",
                        report.legacy_root,
                        report.present,
                        report.observations,
                        report.topics,
                        report.ready,
                        report.already_migrated,
                        report.duplicates,
                        report.conflicts,
                        report.secret_refused,
                    );
                    for entry in &report.entries {
                        println!(
                            "  {}  [{}] {} — {}",
                            entry.status, entry.scope, entry.category, entry.source_path
                        );
                    }
                }
            } else if apply {
                let report = runtime
                    .apply_legacy_migration()
                    .await
                    .map_err(anyhow::Error::msg)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!(
                        "migrated {} note(s), skipped {}, errors {} (journal: {})",
                        report.applied,
                        report.skipped,
                        report.errors.len(),
                        report.journal_path
                    );
                    for error in &report.errors {
                        eprintln!("error: {error}");
                    }
                }
            } else {
                let report = runtime
                    .rollback_legacy_migration()
                    .await
                    .map_err(anyhow::Error::msg)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!(
                        "removed {} note(s), already removed {}, skipped edited {}, errors {} (journal: {})",
                        report.removed,
                        report.already_removed,
                        report.skipped_edited,
                        report.errors.len(),
                        report.journal_path
                    );
                }
            }
        }
        MemoryCommand::Dream {
            pause,
            resume,
            cancel,
            status,
            json,
        } => {
            let selected = [pause, resume, cancel, status]
                .into_iter()
                .filter(|flag| *flag)
                .count();
            if selected > 1 {
                anyhow::bail!("pass at most one of --pause, --resume, --cancel or --status");
            }
            if status {
                let status = runtime.dream_status().await.map_err(anyhow::Error::msg)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&status)?);
                } else {
                    println!(
                        "paused: {}  running: {}  cancel requested: {}  last dream: {}",
                        status["paused"],
                        status["running"],
                        status["cancel_requested"],
                        status["last_dream_at"].as_str().unwrap_or("-")
                    );
                }
                return Ok(std::process::ExitCode::SUCCESS);
            }
            if pause || resume || cancel {
                let (action, changed) = if pause {
                    (
                        "pause",
                        runtime.pause_dream().await.map_err(anyhow::Error::msg)?,
                    )
                } else if resume {
                    (
                        "resume",
                        runtime.resume_dream().await.map_err(anyhow::Error::msg)?,
                    )
                } else {
                    (
                        "cancel",
                        runtime.cancel_dream().await.map_err(anyhow::Error::msg)?,
                    )
                };
                let message = match (action, changed) {
                    ("pause", true) => "Memory Dream paused.".to_owned(),
                    ("pause", false) => "Memory Dream was already paused.".to_owned(),
                    ("resume", true) => "Memory Dream resumed.".to_owned(),
                    ("resume", false) => "Memory Dream was not paused.".to_owned(),
                    ("cancel", true) => "Memory Dream cancel requested.".to_owned(),
                    ("cancel", false) => {
                        "No memory Dream pass is running; nothing to cancel.".to_owned()
                    }
                    _ => unreachable!(),
                };
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "action": action,
                            "changed": changed,
                            "message": message,
                        }))?
                    );
                } else {
                    println!("{message}");
                }
                return Ok(std::process::ExitCode::SUCCESS);
            }
            let (ok, message) = runtime.dream_memory().await.map_err(anyhow::Error::msg)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "ok": ok,
                        "message": message,
                    }))?
                );
            } else {
                println!("{message}");
            }
            if !ok {
                anyhow::bail!("{message}");
            }
        }
    }
    Ok(std::process::ExitCode::SUCCESS)
}

fn print_status(status: &UiMemoryStatus) {
    let enabled = |value: bool| if value { "on" } else { "off" };
    println!(
        "rollout: {}  capture: {}  dream: automatic {}, manual {}, batch {}",
        status.rollout,
        enabled(status.capture_enabled),
        enabled(status.automatic_dream_enabled),
        enabled(status.manual_dream_enabled),
        enabled(status.batch_dream_enabled),
    );
    let opened = status.rollout != "off";
    if !opened {
        println!(
            "memory is off; nothing is captured or injected for this configuration \
             (`memory remember` still records an explicit note)"
        );
    }
    print_scope("global", &status.global, opened);
    print_scope("project", &status.workspace, opened);
    if let Some(session) = &status.session {
        println!(
            "session {}: requested {}, captured {}, indexed {}, pending {}, active {}, failed {}",
            session.session_id,
            session.requested,
            session.captured,
            session.indexed,
            session.pending,
            session.active,
            session.failed,
        );
    }
    println!(
        "activity: {}{}",
        status.activity.kind,
        if status.activity.active {
            " (running)"
        } else {
            ""
        }
    );
    if let Some(error) = &status.activity.last_error {
        println!("last error: {error}");
    }
    if status.workspace_ephemeral {
        println!("workspace memory is ephemeral for this process");
    }
}

fn print_scope(name: &str, scope: &leveler_client_protocol::UiMemoryScope, opened: bool) {
    println!("\n{name}: {}", scope.root);
    if let Some(error) = &scope.error {
        println!("  error: {error}");
        return;
    }
    if !opened {
        return;
    }
    println!(
        "  files: {}  pending: {}  active: {}  failed: {}  archive: {}",
        scope.files.len(),
        scope.pending_capture_jobs,
        scope.running_capture_jobs,
        scope.failed_capture_jobs,
        scope.archive_count,
    );
    for file in &scope.files {
        println!("  {}  ({}, {} bytes)", file.path, file.kind, file.bytes);
    }
}
