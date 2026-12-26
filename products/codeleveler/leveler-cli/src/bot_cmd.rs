//! `leveler bot` — CLI surface for persistent Bots.
//!
//! Every read and mutation travels through the trusted-local runtime protocol
//! (`ManageBots`); the CLI never opens the Bot store or writes SOUL directly.

use std::path::PathBuf;

use leveler_model::ModelRef;
use leveler_project::Layout;

use crate::cli::{
    BotCommand, BotSoulCommand, BotTaskCommand, BotTaskStateArg, BotWorkerCommand,
    BotWorkerWorkspaceArg, RunMode,
};
use crate::common::{map_mode, wire_mode};
use crate::output::Line;

#[cfg(any(unix, windows))]
pub async fn cmd_bot(
    layout: Layout,
    config_dir: Option<PathBuf>,
    command: BotCommand,
) -> anyhow::Result<std::process::ExitCode> {
    imp::run(layout, config_dir, command).await
}

#[cfg(not(any(unix, windows)))]
pub async fn cmd_bot(
    _layout: Layout,
    _config_dir: Option<PathBuf>,
    _command: BotCommand,
) -> anyhow::Result<std::process::ExitCode> {
    anyhow::bail!(
        "persistent Bot commands require the local runtime transport, which is unavailable on this platform"
    )
}

#[cfg(any(unix, windows))]
mod imp {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    use leveler_client_protocol::bot::{
        BotInteractionState, BotRequest, BotResponse, BotRuntimeState, BotView, WORKSPACE_CHANNEL,
    };
    use leveler_client_protocol::bot_work::{
        BotTaskAcceptance, BotTaskCheck, BotTaskCreate, BotTaskEvidence, BotTaskId, BotTaskState,
        BotTaskUpdate, BotTaskView, BotWorkerCreate, BotWorkerId, BotWorkerResultView,
        BotWorkerView, BotWorkerWorkspaceRequest,
    };
    use leveler_client_protocol::{
        ClientCommand, CommandId, InteractiveRuntimeClient, RuntimeEvent, SessionId,
    };
    use leveler_local_transport::LocalSocketRuntimeClient;
    use leveler_runtime_host::{DaemonReviver, NonInteractiveHandoffUi};

    use crate::run_cmds::{daemon_launch, ensure_tui_runtime};

    async fn connect(layout: &Layout) -> anyhow::Result<LocalSocketRuntimeClient> {
        let client = ensure_tui_runtime(layout).await?;
        client.set_reviver(Arc::new(DaemonReviver::new(
            layout.clone(),
            daemon_launch()?,
            NonInteractiveHandoffUi::new(),
        )));
        Ok(client)
    }

    async fn send_bot(
        client: &LocalSocketRuntimeClient,
        request: BotRequest,
    ) -> anyhow::Result<BotResponse> {
        let requester = SessionId::new(WORKSPACE_CHANNEL);
        let mut events = client
            .subscribe_bots()
            .await
            .map_err(|error| anyhow::anyhow!("cannot subscribe to the Bot stream: {error}"))?;
        let query_id = CommandId::generate();
        // Workspace-channel management commands are raw local sends, like the
        // MindSpace workspace commands: their requester is a virtual channel,
        // not a session row, and their own request_id/version fields provide
        // the durable idempotency / optimistic concurrency contract.
        client
            .send(ClientCommand::ManageBots {
                requester_session_id: requester.clone(),
                query_id: query_id.clone(),
                request: Box::new(request),
            })
            .await
            .map_err(|error| anyhow::anyhow!("Bot command failed to reach the runtime: {error}"))?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                anyhow::bail!("timed out waiting for the runtime's Bot response");
            }
            match tokio::time::timeout(remaining, events.recv()).await {
                Ok(Ok(RuntimeEvent::BotManaged {
                    requester_session_id,
                    query_id: answered,
                    response,
                })) if answered == query_id && requester_session_id == requester => {
                    return Ok(*response);
                }
                Ok(Ok(_)) => continue,
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                    anyhow::bail!("the runtime's Bot stream closed before answering");
                }
                Err(_) => anyhow::bail!("timed out waiting for the runtime's Bot response"),
            }
        }
    }

    fn unwrap_bot(response: BotResponse) -> anyhow::Result<BotView> {
        match response {
            BotResponse::Bot { bot } => Ok(*bot),
            BotResponse::List { bots } => anyhow::bail!(
                "unexpected list response ({} Bots) where one Bot was expected",
                bots.len()
            ),
            BotResponse::Chat { .. } => anyhow::bail!("unexpected chat response"),
            BotResponse::Deleted { bot_id } => anyhow::bail!("Bot {bot_id} was deleted"),
            BotResponse::Memory { result, .. } => {
                anyhow::bail!("unexpected memory response: {}", result.message)
            }
            BotResponse::Task { .. }
            | BotResponse::Tasks { .. }
            | BotResponse::Worker { .. }
            | BotResponse::Workers { .. } => {
                anyhow::bail!("unexpected task/Worker response where one Bot was expected")
            }
            BotResponse::Error {
                code,
                message,
                current_version,
                candidates,
            } => {
                let mut detail = format!("{code}: {message}");
                if let Some(version) = current_version {
                    detail.push_str(&format!(" (current version {version})"));
                }
                for candidate in candidates {
                    detail.push_str(&format!(
                        "\n  {}  {}  {}  {}",
                        candidate.id,
                        candidate.name,
                        candidate.lifecycle.as_str(),
                        candidate.workspace
                    ));
                }
                anyhow::bail!(detail)
            }
        }
    }

    async fn get_bot(client: &LocalSocketRuntimeClient, bot_ref: &str) -> anyhow::Result<BotView> {
        unwrap_bot(
            send_bot(
                client,
                BotRequest::Get {
                    bot_ref: bot_ref.to_owned(),
                },
            )
            .await?,
        )
    }

    fn unwrap_task(response: BotResponse) -> anyhow::Result<BotTaskView> {
        match response {
            BotResponse::Task { task } => Ok(*task),
            BotResponse::Error { code, message, .. } => anyhow::bail!("{code}: {message}"),
            other => anyhow::bail!("unexpected response: {other:?}"),
        }
    }

    fn unwrap_tasks(response: BotResponse) -> anyhow::Result<Vec<BotTaskView>> {
        match response {
            BotResponse::Tasks { tasks } => Ok(tasks),
            BotResponse::Error { code, message, .. } => anyhow::bail!("{code}: {message}"),
            other => anyhow::bail!("unexpected response: {other:?}"),
        }
    }

    fn unwrap_worker(response: BotResponse) -> anyhow::Result<BotWorkerView> {
        match response {
            BotResponse::Worker { worker } => Ok(*worker),
            BotResponse::Error { code, message, .. } => anyhow::bail!("{code}: {message}"),
            other => anyhow::bail!("unexpected response: {other:?}"),
        }
    }

    fn unwrap_workers(response: BotResponse) -> anyhow::Result<Vec<BotWorkerView>> {
        match response {
            BotResponse::Workers { workers } => Ok(workers),
            BotResponse::Error { code, message, .. } => anyhow::bail!("{code}: {message}"),
            other => anyhow::bail!("unexpected response: {other:?}"),
        }
    }

    fn parse_acceptance_json(text: &str) -> anyhow::Result<Vec<BotTaskAcceptance>> {
        serde_json::from_str::<Vec<BotTaskAcceptance>>(text)
            .map_err(|error| anyhow::anyhow!("invalid acceptance JSON: {error}"))
    }

    fn manual_acceptance(descriptions: &[String]) -> Vec<BotTaskAcceptance> {
        descriptions
            .iter()
            .enumerate()
            .map(|(index, description)| BotTaskAcceptance {
                id: format!("manual-{}", index + 1),
                description: description.clone(),
                check: Some(BotTaskCheck::Manual {
                    description: description.clone(),
                }),
            })
            .collect()
    }

    fn parse_evidence_refs(refs: &[String]) -> anyhow::Result<Vec<BotTaskEvidence>> {
        let mut evidence = Vec::with_capacity(refs.len());
        for raw in refs {
            if let Some(worker) = raw.strip_prefix("worker:") {
                if worker.trim().is_empty() {
                    anyhow::bail!("evidence `{raw}` needs a worker id after `worker:`");
                }
                evidence.push(BotTaskEvidence::Worker {
                    worker_id: BotWorkerId::new(worker.trim()),
                });
            } else if let Some(rest) = raw.strip_prefix("file:") {
                let Some((worker, path)) = rest.split_once(':') else {
                    anyhow::bail!("evidence `{raw}` must be `file:<worker_id>:<relative path>`");
                };
                if worker.trim().is_empty() || path.trim().is_empty() {
                    anyhow::bail!("evidence `{raw}` needs a worker id and a relative path");
                }
                evidence.push(BotTaskEvidence::File {
                    worker_id: BotWorkerId::new(worker.trim()),
                    path: path.trim().to_owned(),
                });
            } else {
                anyhow::bail!(
                    "evidence `{raw}` must be `worker:<worker_id>` or `file:<worker_id>:<relative path>`"
                );
            }
        }
        Ok(evidence)
    }

    fn print_task(task: &BotTaskView) {
        println!("{}  {}", task.id, task.title);
        println!(
            "  state:       {} (version {})",
            task.state.as_str(),
            task.version
        );
        println!("  description: {}", task.description);
        if let Some(workspace) = &task.workspace {
            println!("  workspace:   {workspace}");
        }
        if task.cancel_requested {
            println!("  cancelling:  requested");
        }
        if let Some(reason) = &task.reason {
            println!("  reason:      {reason}");
        }
        println!(
            "  created:     {} by {} at {}",
            task.created_at, task.created_by, task.updated_at
        );
        if !task.acceptance.is_empty() {
            println!("  acceptance:");
            for item in &task.acceptance {
                let check = match &item.check {
                    Some(BotTaskCheck::WorkerCompleted { worker_id }) => {
                        format!("worker_completed({worker_id})")
                    }
                    Some(BotTaskCheck::DeliverableFile {
                        worker_id,
                        path,
                        min_bytes,
                    }) => format!("deliverable_file({worker_id}, {path}, >= {min_bytes} bytes)"),
                    Some(BotTaskCheck::Manual { .. }) | None => "manual (user acceptance)".into(),
                };
                println!("    [{}] {} — {}", item.id, item.description, check);
            }
        }
        if let Some(completion) = &task.completion {
            println!(
                "  completed:   by {} at {} (user acceptance: {})",
                completion.completed_by, completion.completed_at, completion.user_acceptance
            );
            for check in &completion.checks {
                println!(
                    "    check [{}] {} — {}",
                    check.id,
                    if check.passed { "PASS" } else { "FAIL" },
                    check.detail
                );
            }
            for item in &completion.evidence {
                println!(
                    "    evidence {} — {} (verified={})",
                    item.kind, item.detail, item.verified
                );
            }
        }
        if !task.pending.is_empty() {
            println!("  pending items: {}", task.pending.len());
        }
        if task.workers.is_empty() {
            println!("  workers:     (none)");
        } else {
            println!("  workers:     {}", task.workers.len());
            for worker in &task.workers {
                println!(
                    "    {}  {}  attempt {}  session={}  workspace={}",
                    worker.id,
                    worker.state.as_str(),
                    worker.attempt,
                    worker
                        .session_id
                        .as_ref()
                        .map(ToString::to_string)
                        .unwrap_or_else(|| "-".into()),
                    worker.workspace.path
                );
                if let Some(result) = &worker.result {
                    print_worker_result_inline(result);
                }
            }
        }
    }

    fn print_worker_result_inline(result: &BotWorkerResultView) {
        println!(
            "      result: attempt {} {} outcome={} stop={} dirty={:?} files={} commits={}",
            result.attempt,
            result.state.as_str(),
            result.outcome,
            result.stop.as_deref().unwrap_or("-"),
            result.workspace_dirty,
            result.modified_files.len(),
            result.commits.len()
        );
        if let Some(error) = &result.error {
            println!("      error: {error}");
        }
        if let Some(summary) = &result.summary {
            let first = summary.lines().next().unwrap_or("");
            println!(
                "      summary: {}",
                first.chars().take(200).collect::<String>()
            );
        }
        if let Some(head) = &result.head_commit {
            println!(
                "      head: {} (base {})",
                head,
                result.base_commit.as_deref().unwrap_or("-")
            );
        }
        if !result.modified_files.is_empty() {
            println!("      modified: {}", result.modified_files.join(", "));
        }
    }

    fn print_worker(worker: &BotWorkerView) {
        println!(
            "{}  {}  [{}]",
            worker.id,
            worker.title,
            worker.state.as_str()
        );
        println!(
            "  task:        {} (version {})",
            worker.task_id, worker.version
        );
        println!("  attempt:     {}", worker.attempt);
        println!(
            "  session:     {}",
            worker
                .session_id
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| "(none)".into())
        );
        println!(
            "  model:       {}",
            worker
                .model
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| "(default)".into())
        );
        println!(
            "  permission:  {} read_only={}",
            worker.permission_mode.as_str(),
            worker.read_only
        );
        println!(
            "  workspace:   {} {} state={} managed",
            worker.workspace.kind.as_str(),
            worker.workspace.path,
            worker.workspace.state
        );
        if let Some(branch) = &worker.workspace.branch {
            println!(
                "    branch {} base_ref {} base_commit {} repo {}",
                branch,
                worker.workspace.base_ref.as_deref().unwrap_or("-"),
                worker.workspace.base_commit.as_deref().unwrap_or("-"),
                worker.workspace.repo_root.as_deref().unwrap_or("-")
            );
        }
        println!("  control:     {}", worker.controlled_by);
        if worker.cancel_requested {
            println!(
                "  cancelling:  requested ({})",
                worker.cancel_reason.as_deref().unwrap_or("-")
            );
        }
        if worker.dismissed {
            println!(
                "  dismissed:   {}",
                worker.dismissed_reason.as_deref().unwrap_or("-")
            );
        }
        println!(
            "  runtime:     {:?} pending={} created={} started={} finished={}",
            worker.runtime_state,
            worker.pending_count,
            worker.created_at,
            worker.started_at.as_deref().unwrap_or("-"),
            worker.finished_at.as_deref().unwrap_or("-")
        );
        println!(
            "  brief:       {}",
            worker.brief.lines().next().unwrap_or("")
        );
        if let Some(result) = &worker.result {
            print_worker_result_inline(result);
        }
    }

    fn canonical(path: &str) -> Option<PathBuf> {
        std::fs::canonicalize(path).ok()
    }

    /// Connect to the runtime host that owns this Bot's workspace.
    async fn connect_for_bot(
        layout: &Layout,
        config_dir: Option<PathBuf>,
        bot_ref: &str,
    ) -> anyhow::Result<(Layout, LocalSocketRuntimeClient, BotView)> {
        let current = connect(layout).await?;
        let view = get_bot(&current, bot_ref).await?;
        let current_ws = layout
            .primary_workspace()
            .and_then(|path| canonical(&path.to_string_lossy()));
        let target_ws = canonical(&view.config.workspace);
        if current_ws.is_some() && current_ws == target_ws {
            return Ok((layout.clone(), current, view));
        }
        let Some(target_ws) = target_ws else {
            anyhow::bail!(
                "Bot {} workspace {} is missing; update the Bot workspace from a runtime that can reach it",
                view.name,
                view.config.workspace
            );
        };
        let target_layout = Layout::resolve(target_ws, config_dir);
        let target = connect(&target_layout).await?;
        let view = get_bot(&target, view.id.as_str()).await?;
        Ok((target_layout, target, view))
    }

    fn print_json<T: serde::Serialize>(value: &T) -> anyhow::Result<()> {
        println!("{}", serde_json::to_string_pretty(value)?);
        Ok(())
    }

    fn runtime_state_label(state: BotRuntimeState) -> &'static str {
        match state {
            BotRuntimeState::Idle => "idle",
            BotRuntimeState::Running => "running",
            BotRuntimeState::NeedsUser => "needs_user",
            BotRuntimeState::Unknown => "unknown",
        }
    }

    fn print_bot(bot: &BotView) {
        println!("{}  {}", bot.id, bot.name);
        println!("  lifecycle:   {}", bot.lifecycle.as_str());
        println!("  runtime:     {}", runtime_state_label(bot.runtime_state));
        if !bot.accessible_here {
            println!(
                "  note:        this runtime does not serve the Bot's workspace; session state is unavailable here"
            );
        }
        if !bot.description.is_empty() {
            println!("  description: {}", bot.description);
        }
        println!("  workspace:   {}", bot.config.workspace);
        println!(
            "  model:       {}",
            bot.config
                .model
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| "(configured default)".to_owned())
        );
        println!("  permission:  {}", bot.config.permission_mode.as_str());
        println!("  tools:       {}", list_or_none(&bot.config.allowed_tools));
        println!(
            "  skills:      {}",
            list_or_none(&bot.config.allowed_skills)
        );
        println!("  mcp:         {}", list_or_none(&bot.config.allowed_mcp));
        println!(
            "  knowledge r: {}",
            list_or_none(&bot.config.knowledge_read)
        );
        println!(
            "  knowledge w: {}",
            list_or_none(&bot.config.knowledge_write)
        );
        println!(
            "  version:     config {} / soul {} ({})",
            bot.config_version, bot.soul_version, bot.soul_sha256
        );
        if let Some(error) = &bot.soul_error {
            println!("  soul error:  {error}");
        }
        let pending_live = bot
            .pending
            .iter()
            .filter(|item| item.state == BotInteractionState::Pending)
            .count();
        let invalidated = bot
            .pending
            .iter()
            .filter(|item| item.state == BotInteractionState::Invalidated)
            .count();
        println!(
            "  sessions:    {} ({} live pending, {} invalidated)",
            bot.sessions.len(),
            pending_live,
            invalidated
        );
        for session in &bot.sessions {
            println!(
                "    {}  {}  {}  model={}  pending={}  archived={}",
                session.session_id,
                runtime_state_label(session.runtime_state),
                session.status,
                session
                    .model
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "-".to_owned()),
                session.pending_count,
                session.archived
            );
        }
    }

    fn list_or_none(items: &[String]) -> String {
        if items.is_empty() {
            "(none)".to_owned()
        } else {
            items.join(", ")
        }
    }

    fn parse_model_opt(raw: Option<String>) -> anyhow::Result<Option<ModelRef>> {
        raw.map(|text| {
            ModelRef::parse(&text)
                .ok_or_else(|| anyhow::anyhow!("`{text}` is not a valid model reference"))
        })
        .transpose()
    }

    fn mode_wire(mode: Option<RunMode>) -> Option<leveler_client_protocol::PermissionProfile> {
        mode.map(|mode| wire_mode(map_mode(mode)))
    }

    async fn current_task(
        client: &LocalSocketRuntimeClient,
        bot_ref: &str,
        task_id: &str,
    ) -> anyhow::Result<BotTaskView> {
        unwrap_task(
            send_bot(
                client,
                BotRequest::TaskGet {
                    bot_ref: bot_ref.to_owned(),
                    task_id: BotTaskId::new(task_id.trim()),
                },
            )
            .await?,
        )
    }

    fn read_json_arg(
        inline: Option<String>,
        file: Option<PathBuf>,
    ) -> anyhow::Result<Option<Vec<BotTaskAcceptance>>> {
        match (inline, file) {
            (Some(_), Some(_)) => {
                anyhow::bail!("pass acceptance JSON inline or from a file, not both")
            }
            (Some(text), None) => parse_acceptance_json(&text).map(Some),
            (None, Some(path)) => {
                let text = std::fs::read_to_string(&path)
                    .map_err(|error| anyhow::anyhow!("reading {}: {error}", path.display()))?;
                parse_acceptance_json(&text).map(Some)
            }
            (None, None) => Ok(None),
        }
    }

    async fn run_task(
        layout: &Layout,
        config_dir: Option<PathBuf>,
        command: BotTaskCommand,
    ) -> anyhow::Result<std::process::ExitCode> {
        match command {
            BotTaskCommand::List { bot, all, json } => {
                let (_layout, client, view) = connect_for_bot(layout, config_dir, &bot).await?;
                let tasks = unwrap_tasks(
                    send_bot(
                        &client,
                        BotRequest::TaskList {
                            bot_ref: view.id.to_string(),
                            include_closed: all,
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&tasks)?;
                } else if tasks.is_empty() {
                    println!("no tasks for Bot {}", view.id);
                } else {
                    for task in &tasks {
                        println!(
                            "{}  {}  {}  workers={}  version={}  {}",
                            task.id,
                            task.state.as_str(),
                            task.title,
                            task.workers.len(),
                            task.version,
                            task.updated_at
                        );
                    }
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotTaskCommand::Create {
                bot,
                title,
                description,
                accept,
                acceptance_json,
                workspace,
                json,
            } => {
                let (_layout, client, view) = connect_for_bot(layout, config_dir, &bot).await?;
                let mut acceptance = manual_acceptance(&accept);
                if let Some(text) = acceptance_json {
                    acceptance.extend(parse_acceptance_json(&text)?);
                }
                let task = unwrap_task(
                    send_bot(
                        &client,
                        BotRequest::TaskCreate {
                            bot_ref: view.id.to_string(),
                            request_id: Some(CommandId::generate()),
                            create: BotTaskCreate {
                                title,
                                description,
                                acceptance,
                                workspace: workspace
                                    .map(|path| path.to_string_lossy().into_owned()),
                            },
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&task)?;
                } else {
                    println!("created task");
                    print_task(&task);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotTaskCommand::Show { bot, task, json } => {
                let (_layout, client, view) = connect_for_bot(layout, config_dir, &bot).await?;
                let task = current_task(&client, &view.id.to_string(), &task).await?;
                if json {
                    print_json(&task)?;
                } else {
                    print_task(&task);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotTaskCommand::Update {
                bot,
                task,
                expected_version,
                title,
                description,
                acceptance_json,
                accept_json_file,
                json,
            } => {
                let (_layout, client, view) = connect_for_bot(layout, config_dir, &bot).await?;
                let bot_ref = view.id.to_string();
                let version = match expected_version {
                    Some(version) => version,
                    None => current_task(&client, &bot_ref, &task).await?.version,
                };
                let acceptance = read_json_arg(acceptance_json, accept_json_file)?;
                let updated = unwrap_task(
                    send_bot(
                        &client,
                        BotRequest::TaskUpdate {
                            bot_ref,
                            task_id: BotTaskId::new(task.trim()),
                            expected_version: version,
                            update: BotTaskUpdate {
                                title,
                                description,
                                acceptance,
                            },
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&updated)?;
                } else {
                    print_task(&updated);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotTaskCommand::Start {
                bot,
                task,
                expected_version,
                json,
            } => {
                let (_layout, client, view) = connect_for_bot(layout, config_dir, &bot).await?;
                let bot_ref = view.id.to_string();
                let version = match expected_version {
                    Some(version) => version,
                    None => current_task(&client, &bot_ref, &task).await?.version,
                };
                let updated = unwrap_task(
                    send_bot(
                        &client,
                        BotRequest::TaskStart {
                            bot_ref,
                            task_id: BotTaskId::new(task.trim()),
                            expected_version: version,
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&updated)?;
                } else {
                    print_task(&updated);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotTaskCommand::SetState {
                bot,
                task,
                state,
                reason,
                expected_version,
                json,
            } => {
                let (_layout, client, view) = connect_for_bot(layout, config_dir, &bot).await?;
                let bot_ref = view.id.to_string();
                let version = match expected_version {
                    Some(version) => version,
                    None => current_task(&client, &bot_ref, &task).await?.version,
                };
                let state = match state {
                    BotTaskStateArg::Working => BotTaskState::Working,
                    BotTaskStateArg::Waiting => BotTaskState::Waiting,
                    BotTaskStateArg::NeedsUser => BotTaskState::NeedsUser,
                    BotTaskStateArg::Blocked => BotTaskState::Blocked,
                    BotTaskStateArg::Failed => BotTaskState::Failed,
                };
                let updated = unwrap_task(
                    send_bot(
                        &client,
                        BotRequest::TaskSetState {
                            bot_ref,
                            task_id: BotTaskId::new(task.trim()),
                            expected_version: version,
                            state,
                            reason,
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&updated)?;
                } else {
                    print_task(&updated);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotTaskCommand::Complete {
                bot,
                task,
                evidence,
                user_acceptance,
                expected_version,
                json,
            } => {
                let (_layout, client, view) = connect_for_bot(layout, config_dir, &bot).await?;
                let bot_ref = view.id.to_string();
                let version = match expected_version {
                    Some(version) => version,
                    None => current_task(&client, &bot_ref, &task).await?.version,
                };
                let evidence = parse_evidence_refs(&evidence)?;
                let updated = unwrap_task(
                    send_bot(
                        &client,
                        BotRequest::TaskComplete {
                            bot_ref,
                            task_id: BotTaskId::new(task.trim()),
                            expected_version: version,
                            evidence,
                            user_acceptance,
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&updated)?;
                } else {
                    print_task(&updated);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotTaskCommand::Cancel {
                bot,
                task,
                reason,
                expected_version,
                json,
            } => {
                let (_layout, client, view) = connect_for_bot(layout, config_dir, &bot).await?;
                let bot_ref = view.id.to_string();
                let version = match expected_version {
                    Some(version) => version,
                    None => current_task(&client, &bot_ref, &task).await?.version,
                };
                let updated = unwrap_task(
                    send_bot(
                        &client,
                        BotRequest::TaskCancel {
                            bot_ref,
                            task_id: BotTaskId::new(task.trim()),
                            expected_version: version,
                            reason,
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&updated)?;
                } else {
                    print_task(&updated);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotTaskCommand::Reopen {
                bot,
                task,
                reason,
                expected_version,
                json,
            } => {
                let (_layout, client, view) = connect_for_bot(layout, config_dir, &bot).await?;
                let bot_ref = view.id.to_string();
                let version = match expected_version {
                    Some(version) => version,
                    None => current_task(&client, &bot_ref, &task).await?.version,
                };
                let updated = unwrap_task(
                    send_bot(
                        &client,
                        BotRequest::TaskReopen {
                            bot_ref,
                            task_id: BotTaskId::new(task.trim()),
                            expected_version: version,
                            reason,
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&updated)?;
                } else {
                    print_task(&updated);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
        }
    }

    async fn run_worker(
        layout: &Layout,
        config_dir: Option<PathBuf>,
        command: BotWorkerCommand,
    ) -> anyhow::Result<std::process::ExitCode> {
        match command {
            BotWorkerCommand::List {
                bot,
                task,
                all,
                json,
            } => {
                let (_layout, client, view) = connect_for_bot(layout, config_dir, &bot).await?;
                let workers = unwrap_workers(
                    send_bot(
                        &client,
                        BotRequest::WorkerList {
                            bot_ref: view.id.to_string(),
                            task_id: task.as_deref().map(|id| BotTaskId::new(id.trim())),
                            include_closed: all,
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&workers)?;
                } else if workers.is_empty() {
                    println!("no Workers for Bot {}", view.id);
                } else {
                    for worker in &workers {
                        println!(
                            "{}  {}  attempt={}  task={}  {}  workspace={}",
                            worker.id,
                            worker.state.as_str(),
                            worker.attempt,
                            worker.task_id,
                            worker.title,
                            worker.workspace.path
                        );
                    }
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotWorkerCommand::Create {
                bot,
                task,
                title,
                brief,
                brief_file,
                workspace,
                path,
                base_ref,
                model,
                read_only,
                timeout_secs,
                json,
            } => {
                let (_layout, client, view) = connect_for_bot(layout, config_dir, &bot).await?;
                let brief = match brief_file {
                    Some(file) => std::fs::read_to_string(&file)
                        .map_err(|error| anyhow::anyhow!("reading {}: {error}", file.display()))?,
                    None => brief,
                };
                let workspace_request = match workspace {
                    BotWorkerWorkspaceArg::Default => BotWorkerWorkspaceRequest::Default,
                    BotWorkerWorkspaceArg::Worktree => {
                        BotWorkerWorkspaceRequest::Worktree { base_ref }
                    }
                    BotWorkerWorkspaceArg::Directory => {
                        let path = path.ok_or_else(|| {
                            anyhow::anyhow!("--workspace directory requires --path <DIR>")
                        })?;
                        BotWorkerWorkspaceRequest::Directory {
                            path: path.to_string_lossy().into_owned(),
                        }
                    }
                    BotWorkerWorkspaceArg::Shared => BotWorkerWorkspaceRequest::Shared,
                };
                let model = parse_model_opt(model)?;
                let worker = unwrap_worker(
                    send_bot(
                        &client,
                        BotRequest::WorkerCreate {
                            bot_ref: view.id.to_string(),
                            request_id: Some(CommandId::generate()),
                            create: BotWorkerCreate {
                                task_id: BotTaskId::new(task.trim()),
                                title,
                                brief,
                                workspace: workspace_request,
                                model,
                                read_only,
                                timeout_secs,
                            },
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&worker)?;
                } else {
                    println!("created Worker");
                    print_worker(&worker);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotWorkerCommand::Show { bot, worker, json } => {
                let (_layout, client, view) = connect_for_bot(layout, config_dir, &bot).await?;
                let worker = unwrap_worker(
                    send_bot(
                        &client,
                        BotRequest::WorkerGet {
                            bot_ref: view.id.to_string(),
                            worker_id: BotWorkerId::new(worker.trim()),
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&worker)?;
                } else {
                    print_worker(&worker);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotWorkerCommand::Result { bot, worker, json } => {
                let (_layout, client, view) = connect_for_bot(layout, config_dir, &bot).await?;
                let worker = unwrap_worker(
                    send_bot(
                        &client,
                        BotRequest::WorkerResult {
                            bot_ref: view.id.to_string(),
                            worker_id: BotWorkerId::new(worker.trim()),
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&worker.result)?;
                } else if let Some(result) = &worker.result {
                    print_worker_result_inline(result);
                } else {
                    println!(
                        "Worker {} has no result yet ({})",
                        worker.id,
                        worker.state.as_str()
                    );
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotWorkerCommand::Continue {
                bot,
                worker,
                content,
                json,
            } => {
                let (_layout, client, view) = connect_for_bot(layout, config_dir, &bot).await?;
                let worker = unwrap_worker(
                    send_bot(
                        &client,
                        BotRequest::WorkerContinue {
                            bot_ref: view.id.to_string(),
                            worker_id: BotWorkerId::new(worker.trim()),
                            request_id: Some(CommandId::generate()),
                            content,
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&worker)?;
                } else {
                    print_worker(&worker);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotWorkerCommand::Cancel { bot, worker, json } => {
                let (_layout, client, view) = connect_for_bot(layout, config_dir, &bot).await?;
                let worker = unwrap_worker(
                    send_bot(
                        &client,
                        BotRequest::WorkerCancel {
                            bot_ref: view.id.to_string(),
                            worker_id: BotWorkerId::new(worker.trim()),
                            request_id: Some(CommandId::generate()),
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&worker)?;
                } else {
                    print_worker(&worker);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotWorkerCommand::Wait {
                bot,
                workers,
                timeout_secs,
                json,
            } => {
                let (_layout, client, view) = connect_for_bot(layout, config_dir, &bot).await?;
                let worker_ids = workers
                    .iter()
                    .map(|id| BotWorkerId::new(id.trim()))
                    .collect::<Vec<_>>();
                let timeout_ms = timeout_secs.saturating_mul(1000).min(u64::from(
                    leveler_client_protocol::bot_work::BOT_WORKER_WAIT_MAX_MS,
                )) as u32;
                let workers = unwrap_workers(
                    send_bot(
                        &client,
                        BotRequest::WorkerWait {
                            bot_ref: view.id.to_string(),
                            worker_ids,
                            timeout_ms,
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&workers)?;
                } else {
                    for worker in &workers {
                        println!(
                            "{}  {}  attempt={}  task={}",
                            worker.id,
                            worker.state.as_str(),
                            worker.attempt,
                            worker.task_id
                        );
                    }
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotWorkerCommand::Takeover {
                bot,
                worker,
                release,
                json,
            } => {
                let (_layout, client, view) = connect_for_bot(layout, config_dir, &bot).await?;
                let worker = unwrap_worker(
                    send_bot(
                        &client,
                        BotRequest::WorkerTakeover {
                            bot_ref: view.id.to_string(),
                            worker_id: BotWorkerId::new(worker.trim()),
                            release,
                            expected_version: None,
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&worker)?;
                } else {
                    println!(
                        "Worker {} control: {}",
                        worker.id,
                        if worker.controlled_by == "bot" {
                            "Bot".to_owned()
                        } else {
                            worker.controlled_by.clone()
                        }
                    );
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotWorkerCommand::Dismiss {
                bot,
                worker,
                reason,
                json,
            } => {
                let (_layout, client, view) = connect_for_bot(layout, config_dir, &bot).await?;
                let worker = unwrap_worker(
                    send_bot(
                        &client,
                        BotRequest::WorkerDismiss {
                            bot_ref: view.id.to_string(),
                            worker_id: BotWorkerId::new(worker.trim()),
                            reason,
                            expected_version: None,
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&worker)?;
                } else {
                    println!(
                        "dismissed Worker {}: {}",
                        worker.id,
                        worker.dismissed_reason.as_deref().unwrap_or("-")
                    );
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotWorkerCommand::Cleanup {
                bot,
                worker,
                discard_changes,
                json,
            } => {
                let (_layout, client, view) = connect_for_bot(layout, config_dir, &bot).await?;
                let worker = unwrap_worker(
                    send_bot(
                        &client,
                        BotRequest::WorkerCleanup {
                            bot_ref: view.id.to_string(),
                            worker_id: BotWorkerId::new(worker.trim()),
                            discard_changes,
                            expected_version: None,
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&worker)?;
                } else {
                    println!(
                        "Worker {} workspace {}: {}",
                        worker.id, worker.workspace.path, worker.workspace.state
                    );
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotWorkerCommand::Open { bot, worker } => {
                let (target_layout, client, view) =
                    connect_for_bot(layout, config_dir, &bot).await?;
                let worker = unwrap_worker(
                    send_bot(
                        &client,
                        BotRequest::WorkerGet {
                            bot_ref: view.id.to_string(),
                            worker_id: BotWorkerId::new(worker.trim()),
                        },
                    )
                    .await?,
                )?;
                let Some(session_id) = worker.session_id.clone() else {
                    anyhow::bail!("Worker {} has no Runtime session yet", worker.id);
                };
                let response = send_bot(
                    &client,
                    BotRequest::OpenChat {
                        bot_ref: view.id.to_string(),
                        session_id: Some(session_id),
                        new_session: false,
                        request_id: None,
                    },
                )
                .await?;
                let session_id = match response {
                    BotResponse::Chat { session_id, .. } => session_id,
                    other => {
                        return Err(unwrap_bot(other)
                            .err()
                            .unwrap_or_else(|| anyhow::anyhow!("unexpected Bot response")));
                    }
                };
                crate::run_cmds::launch_tui_session(
                    &target_layout,
                    Arc::new(client),
                    session_id,
                    None,
                )
                .await
            }
        }
    }

    pub(super) async fn run(
        layout: Layout,
        config_dir: Option<PathBuf>,
        command: BotCommand,
    ) -> anyhow::Result<std::process::ExitCode> {
        match command {
            BotCommand::Task { command } => run_task(&layout, config_dir, command).await,
            BotCommand::Worker { command } => run_worker(&layout, config_dir, command).await,
            BotCommand::List { json } => {
                let client = connect(&layout).await?;
                let response = send_bot(&client, BotRequest::List).await?;
                let bots = match response {
                    BotResponse::List { bots } => bots,
                    BotResponse::Error { code, message, .. } => anyhow::bail!("{code}: {message}"),
                    other => anyhow::bail!("unexpected response: {other:?}"),
                };
                if json {
                    print_json(&bots)?;
                } else if bots.is_empty() {
                    println!("no persistent Bots");
                } else {
                    for bot in &bots {
                        println!(
                            "{}  {}  {}  {}  {}  pending={}",
                            bot.id,
                            bot.name,
                            bot.lifecycle.as_str(),
                            runtime_state_label(bot.runtime_state),
                            bot.config.workspace,
                            bot.pending
                                .iter()
                                .filter(|item| item.state == BotInteractionState::Pending)
                                .count(),
                        );
                    }
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotCommand::Create {
                name,
                description,
                soul_file,
                model,
                workspace,
                mode,
                tools,
                skills,
                mcp,
                knowledge_read,
                knowledge_write,
                no_knowledge,
                json,
            } => {
                if no_knowledge && !knowledge_read.is_empty() {
                    anyhow::bail!("--no-knowledge cannot be combined with --knowledge-read");
                }
                let soul =
                    match soul_file {
                        Some(path) => Some(std::fs::read_to_string(&path).map_err(|error| {
                            anyhow::anyhow!("reading {}: {error}", path.display())
                        })?),
                        None => None,
                    };
                let workspace = workspace.map(|path| path.to_string_lossy().into_owned());
                let client = connect(&layout).await?;
                let request = BotRequest::Create {
                    request_id: Some(CommandId::generate()),
                    create: leveler_client_protocol::bot::BotCreate {
                        name,
                        description,
                        soul,
                        model: parse_model_opt(model)?,
                        workspace,
                        permission_mode: mode_wire(mode),
                        allowed_tools: (!tools.is_empty()).then_some(tools),
                        allowed_skills: (!skills.is_empty()).then_some(skills),
                        allowed_mcp: (!mcp.is_empty()).then_some(mcp),
                        knowledge_read: if no_knowledge {
                            Some(Vec::new())
                        } else if knowledge_read.is_empty() {
                            None
                        } else {
                            Some(knowledge_read)
                        },
                        knowledge_write: (!knowledge_write.is_empty()).then_some(knowledge_write),
                    },
                };
                let bot = unwrap_bot(send_bot(&client, request).await?)?;
                if json {
                    print_json(&bot)?;
                } else {
                    println!("{}", Line::heading("Created persistent Bot"));
                    print_bot(&bot);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotCommand::Show { bot, json } => {
                let (_layout, client, view) = connect_for_bot(&layout, config_dir, &bot).await?;
                if json {
                    print_json(&view)?;
                } else {
                    print_bot(&view);
                }
                drop(client);
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotCommand::Update {
                bot,
                name,
                description,
                model,
                clear_model,
                workspace,
                mode,
                tools,
                clear_tools,
                skills,
                clear_skills,
                mcp,
                clear_mcp,
                knowledge_read,
                clear_knowledge_read,
                knowledge_write,
                clear_knowledge_write,
                expected_version,
                json,
            } => {
                if clear_model && model.is_some() {
                    anyhow::bail!("--clear-model cannot be combined with --model");
                }
                let (_target_layout, client, current) =
                    connect_for_bot(&layout, config_dir, &bot).await?;
                let mut config = current.config.clone();
                config.model = if clear_model {
                    None
                } else if model.is_some() {
                    parse_model_opt(model)?
                } else {
                    config.model
                };
                if let Some(workspace) = workspace {
                    config.workspace = workspace.to_string_lossy().into_owned();
                }
                if let Some(mode) = mode_wire(mode) {
                    config.permission_mode = mode;
                }
                if clear_tools {
                    if !tools.is_empty() {
                        anyhow::bail!("--clear-tools cannot be combined with --tool");
                    }
                    config.allowed_tools.clear();
                } else if !tools.is_empty() {
                    config.allowed_tools = tools;
                }
                if clear_skills {
                    if !skills.is_empty() {
                        anyhow::bail!("--clear-skills cannot be combined with --skill");
                    }
                    config.allowed_skills.clear();
                } else if !skills.is_empty() {
                    config.allowed_skills = skills;
                }
                if clear_mcp {
                    if !mcp.is_empty() {
                        anyhow::bail!("--clear-mcp cannot be combined with --mcp");
                    }
                    config.allowed_mcp.clear();
                } else if !mcp.is_empty() {
                    config.allowed_mcp = mcp;
                }
                if clear_knowledge_read {
                    if !knowledge_read.is_empty() {
                        anyhow::bail!(
                            "--clear-knowledge-read cannot be combined with --knowledge-read"
                        );
                    }
                    config.knowledge_read.clear();
                } else if !knowledge_read.is_empty() {
                    config.knowledge_read = knowledge_read;
                }
                if clear_knowledge_write {
                    if !knowledge_write.is_empty() {
                        anyhow::bail!(
                            "--clear-knowledge-write cannot be combined with --knowledge-write"
                        );
                    }
                    config.knowledge_write.clear();
                } else if !knowledge_write.is_empty() {
                    config.knowledge_write = knowledge_write;
                }
                let update = leveler_client_protocol::bot::BotUpdate {
                    name: name.unwrap_or(current.name),
                    description: description.unwrap_or(current.description),
                    config,
                };
                let expected_version = expected_version.unwrap_or(current.config_version);
                let updated = unwrap_bot(
                    send_bot(
                        &client,
                        BotRequest::Update {
                            bot_ref: current.id.to_string(),
                            expected_version,
                            update,
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&updated)?;
                } else {
                    println!("updated Bot {}", updated.id);
                    print_bot(&updated);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotCommand::Soul { command } => match command {
                BotSoulCommand::Show { bot, json } => {
                    let client = connect(&layout).await?;
                    let view = get_bot(&client, &bot).await?;
                    if json {
                        print_json(&serde_json::json!({
                            "id": view.id,
                            "name": view.name,
                            "soul": view.soul,
                            "soul_error": view.soul_error,
                            "soul_version": view.soul_version,
                            "soul_sha256": view.soul_sha256,
                            "config_version": view.config_version,
                        }))?;
                    }
                    if let Some(error) = &view.soul_error {
                        eprintln!("SOUL integrity failure: {error}");
                        return Ok(std::process::ExitCode::FAILURE);
                    }
                    if !json {
                        print!("{}", view.soul);
                        if !view.soul.ends_with('\n') {
                            println!();
                        }
                    }
                    Ok(std::process::ExitCode::SUCCESS)
                }
                BotSoulCommand::Set {
                    bot,
                    file,
                    expected_version,
                    expected_sha256,
                    json,
                } => {
                    let soul = std::fs::read_to_string(&file)
                        .map_err(|error| anyhow::anyhow!("reading {}: {error}", file.display()))?;
                    let (_target_layout, client, current) =
                        connect_for_bot(&layout, config_dir, &bot).await?;
                    let updated = unwrap_bot(
                        send_bot(
                            &client,
                            BotRequest::SetSoul {
                                bot_ref: current.id.to_string(),
                                expected_version: expected_version
                                    .unwrap_or(current.config_version),
                                expected_soul_sha256: Some(
                                    expected_sha256.unwrap_or(current.soul_sha256),
                                ),
                                soul,
                            },
                        )
                        .await?,
                    )?;
                    if json {
                        print_json(&updated)?;
                    } else {
                        println!(
                            "updated SOUL for {} (soul version {}, config version {})",
                            updated.id, updated.soul_version, updated.config_version
                        );
                    }
                    Ok(std::process::ExitCode::SUCCESS)
                }
            },
            BotCommand::Chat { bot, new, session } => {
                if new && session.is_some() {
                    anyhow::bail!("--new cannot be combined with --session");
                }
                let (target_layout, client, view) =
                    connect_for_bot(&layout, config_dir, &bot).await?;
                let response = send_bot(
                    &client,
                    BotRequest::OpenChat {
                        bot_ref: view.id.to_string(),
                        session_id: session.map(SessionId::new),
                        new_session: new,
                        request_id: Some(CommandId::generate()),
                    },
                )
                .await?;
                let session_id = match response {
                    BotResponse::Chat { session_id, .. } => session_id,
                    other => {
                        return Err(unwrap_bot(other)
                            .err()
                            .unwrap_or_else(|| anyhow::anyhow!("unexpected Bot response")));
                    }
                };
                crate::run_cmds::launch_tui_session(
                    &target_layout,
                    Arc::new(client),
                    session_id,
                    None,
                )
                .await
            }
            BotCommand::Open { bot, session } => {
                let (target_layout, client, view) =
                    connect_for_bot(&layout, config_dir, &bot).await?;
                let response = send_bot(
                    &client,
                    BotRequest::OpenChat {
                        bot_ref: view.id.to_string(),
                        session_id: Some(SessionId::new(session)),
                        new_session: false,
                        request_id: None,
                    },
                )
                .await?;
                let session_id = match response {
                    BotResponse::Chat { session_id, .. } => session_id,
                    other => {
                        return Err(unwrap_bot(other)
                            .err()
                            .unwrap_or_else(|| anyhow::anyhow!("unexpected Bot response")));
                    }
                };
                crate::run_cmds::launch_tui_session(
                    &target_layout,
                    Arc::new(client),
                    session_id,
                    None,
                )
                .await
            }
            BotCommand::Sessions { bot, json } => {
                let (_layout, client, view) = connect_for_bot(&layout, config_dir, &bot).await?;
                if json {
                    print_json(&view.sessions)?;
                } else if view.sessions.is_empty() {
                    println!("no sessions for Bot {}", view.id);
                } else {
                    for session in &view.sessions {
                        println!(
                            "{}  {}  {}  updated={}  pending={}  archived={}",
                            session.session_id,
                            runtime_state_label(session.runtime_state),
                            session.status,
                            session.updated_at,
                            session.pending_count,
                            session.archived
                        );
                    }
                }
                drop(client);
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotCommand::Pause { bot, cancel, json } => {
                let (_layout, client, view) = connect_for_bot(&layout, config_dir, &bot).await?;
                let updated = unwrap_bot(
                    send_bot(
                        &client,
                        BotRequest::Pause {
                            bot_ref: view.id.to_string(),
                            cancel_active: cancel,
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&updated)?;
                } else {
                    println!(
                        "paused Bot {} (new execution requests are blocked{})",
                        updated.id,
                        if cancel {
                            "; active turns cancelled"
                        } else {
                            ""
                        }
                    );
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotCommand::Resume { bot, json } => {
                let (_layout, client, view) = connect_for_bot(&layout, config_dir, &bot).await?;
                let updated = unwrap_bot(
                    send_bot(
                        &client,
                        BotRequest::Resume {
                            bot_ref: view.id.to_string(),
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&updated)?;
                } else {
                    println!("resumed Bot {}", updated.id);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotCommand::Archive { bot, json } => {
                let (_layout, client, view) = connect_for_bot(&layout, config_dir, &bot).await?;
                let updated = unwrap_bot(
                    send_bot(
                        &client,
                        BotRequest::Archive {
                            bot_ref: view.id.to_string(),
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&updated)?;
                } else {
                    println!("archived Bot {}", updated.id);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotCommand::Delete { bot, yes, json } => {
                if !yes {
                    anyhow::bail!(
                        "Deleting a Bot removes its record and SOUL.md but keeps all session history and shared knowledge. Re-run with --yes to confirm."
                    );
                }
                let (_layout, client, view) = connect_for_bot(&layout, config_dir, &bot).await?;
                let response = send_bot(
                    &client,
                    BotRequest::Delete {
                        bot_ref: view.id.to_string(),
                    },
                )
                .await?;
                match response {
                    BotResponse::Deleted { bot_id } => {
                        if json {
                            print_json(&serde_json::json!({
                                "deleted": true,
                                "bot_id": bot_id,
                            }))?;
                        } else {
                            println!(
                                "deleted Bot {bot_id}; session history and shared knowledge were preserved"
                            );
                        }
                        Ok(std::process::ExitCode::SUCCESS)
                    }
                    BotResponse::Error { code, message, .. } => anyhow::bail!("{code}: {message}"),
                    other => anyhow::bail!("unexpected response: {other:?}"),
                }
            }
            BotCommand::Pending { bot, json } => {
                let (_layout, client, view) = connect_for_bot(&layout, config_dir, &bot).await?;
                if json {
                    print_json(&view.pending)?;
                } else if view.pending.is_empty() {
                    println!("no pending or recent interactions for Bot {}", view.id);
                } else {
                    for item in &view.pending {
                        let kind = match item.kind {
                            leveler_client_protocol::bot::BotInteractionKind::Approval => {
                                "approval"
                            }
                            leveler_client_protocol::bot::BotInteractionKind::Clarification => {
                                "question"
                            }
                        };
                        println!(
                            "{}  {}  {}  session={}  request={}  {}",
                            item.interaction_id,
                            kind,
                            item.state.as_str(),
                            item.session_id,
                            item.request_id,
                            item.summary.replace('\n', " ")
                        );
                    }
                }
                drop(client);
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotCommand::Remember { bot, content, json } => {
                let (_layout, client, view) = connect_for_bot(&layout, config_dir, &bot).await?;
                let response = send_bot(
                    &client,
                    BotRequest::Remember {
                        bot_ref: view.id.to_string(),
                        content,
                    },
                )
                .await?;
                match response {
                    BotResponse::Memory { result, .. } => {
                        if json {
                            print_json(&result)?;
                        } else if result.ok {
                            println!(
                                "contributed to shared MindSpace{}: {}",
                                result
                                    .path
                                    .as_deref()
                                    .map(|path| format!(" ({path})"))
                                    .unwrap_or_default(),
                                result.message
                            );
                        } else {
                            eprintln!("contribution refused: {}", result.message);
                        }
                        Ok(if result.ok {
                            std::process::ExitCode::SUCCESS
                        } else {
                            std::process::ExitCode::FAILURE
                        })
                    }
                    BotResponse::Error { code, message, .. } => anyhow::bail!("{code}: {message}"),
                    other => anyhow::bail!("unexpected response: {other:?}"),
                }
            }
        }
    }
}
