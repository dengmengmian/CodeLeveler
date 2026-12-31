//! `leveler bot` — CLI surface for persistent Bots.
//!
//! Every read and mutation travels through the trusted-local runtime protocol
//! (`ManageBots`); the CLI never opens the Bot store or writes SOUL directly.

use std::path::PathBuf;

use leveler_model::{ModelRef, ThinkingLevel};
use leveler_project::Layout;

use crate::cli::{
    BotAutomationCommand, BotCommand, BotGroupCommand, BotGroupModeArg, BotSoulCommand,
    BotTaskCommand, BotTaskStateArg, BotWorkerCommand, BotWorkerWorkspaceArg, RunMode,
};
use crate::common::{map_mode, wire_mode};
use crate::output::Line;

#[cfg(any(unix, windows))]
pub async fn cmd_bot(
    layout: Layout,
    config_dir: Option<PathBuf>,
    command: BotCommand,
) -> anyhow::Result<std::process::ExitCode> {
    let json = match &command {
        BotCommand::List { json, .. }
        | BotCommand::Create { json, .. }
        | BotCommand::Show { json, .. }
        | BotCommand::Update { json, .. }
        | BotCommand::Sessions { json, .. }
        | BotCommand::Pause { json, .. }
        | BotCommand::Resume { json, .. }
        | BotCommand::Archive { json, .. }
        | BotCommand::Delete { json, .. }
        | BotCommand::Pending { json, .. }
        | BotCommand::Remember { json, .. } => *json,
        BotCommand::Chat { .. } | BotCommand::Open { .. } => false,
        BotCommand::Group { command } => match command {
            BotGroupCommand::List { json }
            | BotGroupCommand::Create { json, .. }
            | BotGroupCommand::Show { json, .. }
            | BotGroupCommand::Members { json, .. }
            | BotGroupCommand::History { json, .. }
            | BotGroupCommand::Handoffs { json, .. }
            | BotGroupCommand::Chat { json, .. }
            | BotGroupCommand::Update { json, .. }
            | BotGroupCommand::Dissolve { json, .. } => *json,
        },
        BotCommand::Worker { command } => match command {
            BotWorkerCommand::List { json, .. }
            | BotWorkerCommand::Create { json, .. }
            | BotWorkerCommand::Show { json, .. }
            | BotWorkerCommand::Result { json, .. }
            | BotWorkerCommand::Continue { json, .. }
            | BotWorkerCommand::Cancel { json, .. }
            | BotWorkerCommand::Wait { json, .. }
            | BotWorkerCommand::Takeover { json, .. }
            | BotWorkerCommand::Dismiss { json, .. }
            | BotWorkerCommand::Cleanup { json, .. } => *json,
            BotWorkerCommand::Open { .. } => false,
        },
        BotCommand::Task { command } => match command {
            BotTaskCommand::List { json, .. }
            | BotTaskCommand::Create { json, .. }
            | BotTaskCommand::Show { json, .. }
            | BotTaskCommand::Update { json, .. }
            | BotTaskCommand::Start { json, .. }
            | BotTaskCommand::SetState { json, .. }
            | BotTaskCommand::Complete { json, .. }
            | BotTaskCommand::Budget { json, .. }
            | BotTaskCommand::Cancel { json, .. }
            | BotTaskCommand::Reopen { json, .. } => *json,
        },
        BotCommand::Automation { command } => match command {
            BotAutomationCommand::List { json, .. }
            | BotAutomationCommand::Show { json, .. }
            | BotAutomationCommand::Create { json, .. }
            | BotAutomationCommand::Update { json, .. }
            | BotAutomationCommand::Enable { json, .. }
            | BotAutomationCommand::Disable { json, .. }
            | BotAutomationCommand::Grant { json, .. }
            | BotAutomationCommand::Delete { json, .. }
            | BotAutomationCommand::Trigger { json, .. }
            | BotAutomationCommand::Runs { json, .. }
            | BotAutomationCommand::Run { json, .. }
            | BotAutomationCommand::Cancel { json, .. }
            | BotAutomationCommand::Events { json, .. } => *json,
        },
        BotCommand::Soul { command } => match command {
            BotSoulCommand::Show { json, .. } | BotSoulCommand::Set { json, .. } => *json,
        },
    };
    let error = match imp::run(layout, config_dir, command).await {
        Ok(status) => return Ok(status),
        Err(error) => error,
    };
    if !json {
        return Err(error);
    }
    if let Some(failure) = error.downcast_ref::<imp::BotFailure>() {
        eprintln!("{}", serde_json::to_string(&failure.0)?);
    } else {
        eprintln!(
            "{}",
            serde_json::json!({"type":"error","code":"client_error","message":error.to_string()})
        );
    }
    Ok(std::process::ExitCode::FAILURE)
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
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::Duration;

    use leveler_client_protocol::bot::{
        BotDefaultWorkspaceChange, BotExecutionTarget, BotGroup, BotGroupMode, BotId,
        BotInteractionState, BotRequest, BotResponse, BotRuntimeState, BotSessionPlacement,
        BotView, GroupBudgetLimits, WORKSPACE_CHANNEL,
    };
    use leveler_client_protocol::bot_automation::{
        BotAutomationBudget, BotAutomationCreate, BotAutomationEventView, BotAutomationId,
        BotAutomationRunId, BotAutomationRunState, BotAutomationRunView, BotAutomationTrigger,
        BotAutomationTriggerInput, BotAutomationUpdate, BotAutomationView, BotEventKind,
        BotEventRule,
    };
    use leveler_client_protocol::bot_work::{
        BotTaskAcceptance, BotTaskCheck, BotTaskCreate, BotTaskEvidence, BotTaskId, BotTaskState,
        BotTaskUpdate, BotTaskView, BotWorkerCreate, BotWorkerId, BotWorkerResultView,
        BotWorkerView, BotWorkerWorkspaceRequest,
    };
    use leveler_client_protocol::schedule::ScheduleTriggerWire;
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

    #[derive(Debug)]
    pub(super) struct BotFailure(pub(super) Box<BotResponse>);

    impl std::fmt::Display for BotFailure {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            if let BotResponse::Error {
                code,
                message,
                current_version,
                candidates,
            } = self.0.as_ref()
            {
                write!(f, "{code}: {message}")?;
                if let Some(version) = current_version {
                    write!(f, " (current version {version})")?;
                }
                for candidate in candidates {
                    write!(
                        f,
                        "\n  {}  {}  {}  {}",
                        candidate.id,
                        candidate.name,
                        candidate.lifecycle.as_str(),
                        candidate
                            .default_workspace
                            .as_deref()
                            .unwrap_or("(no project)")
                    )?;
                }
            }
            Ok(())
        }
    }
    impl std::error::Error for BotFailure {}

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
                    if matches!(response.as_ref(), BotResponse::Error { .. }) {
                        return Err(BotFailure(response).into());
                    }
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
            BotResponse::Group { .. }
            | BotResponse::Groups { .. }
            | BotResponse::Task { .. }
            | BotResponse::TaskSearch { .. }
            | BotResponse::Tasks { .. }
            | BotResponse::Worker { .. }
            | BotResponse::Workers { .. }
            | BotResponse::WorkerDelivery { .. }
            | BotResponse::Automation { .. }
            | BotResponse::Automations { .. }
            | BotResponse::AutomationRun { .. }
            | BotResponse::AutomationRuns { .. }
            | BotResponse::AutomationEvents { .. }
            | BotResponse::AutomationDeleted { .. } => {
                anyhow::bail!(
                    "unexpected task/Worker/automation response where one Bot was expected"
                )
            }
            error @ BotResponse::Error { .. } => Err(BotFailure(Box::new(error)).into()),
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

    fn workspace_checks(paths: Vec<String>, min_bytes: Option<u64>) -> Vec<BotTaskAcceptance> {
        paths
            .into_iter()
            .enumerate()
            .map(|(index, path)| BotTaskAcceptance {
                id: format!("workspace-{}", index + 1),
                description: format!("Verify {path}"),
                check: Some(BotTaskCheck::WorkspaceFile {
                    path,
                    min_bytes: min_bytes.unwrap_or(1),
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
            } else if let Some(path) = raw.strip_prefix("workspace_file:") {
                if path.trim().is_empty() {
                    anyhow::bail!("workspace_file evidence requires a relative path");
                }
                evidence.push(BotTaskEvidence::WorkspaceFile {
                    path: path.to_owned(),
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
                    "evidence `{raw}` must be worker:ID, file:ID:PATH or workspace_file:PATH"
                );
            }
        }
        Ok(evidence)
    }

    fn fmt_limit_u64(value: Option<u64>) -> String {
        value
            .map(|value| value.to_string())
            .unwrap_or_else(|| "unset".into())
    }

    fn fmt_limit_u32(value: Option<u32>) -> String {
        value
            .map(|value| value.to_string())
            .unwrap_or_else(|| "unset".into())
    }

    fn print_task(task: &BotTaskView) {
        println!("{}  {}", task.id, task.title);
        println!(
            "  state:       {} (version {})",
            task.state.as_str(),
            task.version
        );
        println!("  description: {}", task.description);
        if let Some(session) = &task.execution_session_id {
            println!("  execution:   {session}");
        }
        if let Some(run) = &task.origin_run_id {
            println!("  origin run:  {run}");
        }
        if let Some(workspace) = &task.workspace {
            println!("  workspace:   {workspace}");
        }
        if task.cancel_requested {
            println!("  cancelling:  requested");
        }
        if let Some(reason) = &task.reason {
            println!("  reason:      {reason}");
        }
        match &task.group_budget {
            Some(budget) => println!(
                "  group budget: {} tokens  {} requests  {}s active",
                fmt_limit_u64(budget.max_model_tokens),
                fmt_limit_u32(budget.max_model_requests),
                fmt_limit_u64(budget.max_duration_secs)
            ),
            None => println!("  group budget: none (no explicit group business budget)"),
        }
        if let Some(usage) = &task.group_budget_usage {
            println!(
                "  group usage:  requests={}  input={}  cached={}  output={}  estimated={}  unmeasured={}  unknown={}  active={}s  wall={}s  exhausted={}  dimensions={}",
                usage.usage.requests,
                usage.usage.input_tokens,
                usage.usage.cached_input_tokens,
                usage.usage.output_tokens,
                usage.usage.estimated_tokens,
                usage.usage.unmeasured_requests,
                usage.usage.unknown_requests,
                task.group_budget_usage
                    .as_ref()
                    .map(|u| u.elapsed_secs)
                    .unwrap_or(0),
                task.group_budget_usage
                    .as_ref()
                    .map(|u| u.wall_secs)
                    .unwrap_or(0),
                task.group_budget_usage
                    .as_ref()
                    .map(|u| u.exhausted)
                    .unwrap_or(false),
                task.group_budget_usage
                    .as_ref()
                    .map(|u| u
                        .exhausted_dimensions
                        .iter()
                        .map(|d| d.as_str())
                        .collect::<Vec<_>>()
                        .join(","))
                    .unwrap_or_default()
            );
        }
        println!(
            "  created:     {} by {} at {}",
            task.created_at, task.created_by, task.updated_at
        );
        if !task.acceptance.is_empty() {
            println!("  acceptance:");
            for item in &task.acceptance {
                let check = match &item.check {
                    Some(BotTaskCheck::WorkerCompleted { worker_id }) => match worker_id {
                        Some(worker_id) => format!("worker_completed({worker_id})"),
                        None => "worker_completed(any completed Worker)".into(),
                    },
                    Some(BotTaskCheck::DeliverableFile {
                        worker_id,
                        path,
                        min_bytes,
                    }) => match worker_id {
                        Some(worker_id) => {
                            format!("deliverable_file({worker_id}, {path}, >= {min_bytes} bytes)")
                        }
                        None => format!(
                            "deliverable_file(any matching Worker, {path}, >= {min_bytes} bytes)"
                        ),
                    },
                    Some(BotTaskCheck::VerificationPassed { worker_id, command }) => {
                        let who = worker_id
                            .as_ref()
                            .map(ToString::to_string)
                            .unwrap_or_else(|| "any verified Worker".into());
                        match command.as_deref().filter(|c| !c.is_empty()) {
                            Some(command) => format!("verification_passed({who}, `{command}`)"),
                            None => format!("verification_passed({who})"),
                        }
                    }
                    Some(BotTaskCheck::WorkspaceFile { path, min_bytes }) => {
                        format!("workspace_file({path}, >= {min_bytes} bytes)")
                    }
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
                if let Some(path) = &item.path {
                    println!(
                        "      {path} bytes={} sha256={}",
                        item.size_bytes
                            .map_or_else(|| "-".into(), |n| n.to_string()),
                        item.sha256.as_deref().unwrap_or("-")
                    );
                }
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
        if let Some(at) = &worker.taken_over_at {
            println!("  taken over:  {at}");
        }
        for (name, usage) in [
            ("usage", &worker.usage),
            ("attributed to run", &worker.attributed_usage),
        ] {
            if let Some(u) = usage {
                println!(
                    "  {name}: requests={} input={} cached={} output={} reasoning={}",
                    u.requests,
                    u.input_tokens,
                    u.cached_input_tokens,
                    u.output_tokens,
                    u.reasoning_tokens
                );
            }
        }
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

    async fn connect_management(
        layout: &Layout,
        bot_ref: &str,
    ) -> anyhow::Result<(LocalSocketRuntimeClient, BotView)> {
        let client = connect(layout).await?;
        let view = get_bot(&client, bot_ref).await?;
        Ok((client, view))
    }

    async fn connect_for_rule_target(
        layout: &Layout,
        config_dir: Option<PathBuf>,
        target: &BotExecutionTarget,
    ) -> anyhow::Result<(Layout, LocalSocketRuntimeClient)> {
        let placement = match target {
            BotExecutionTarget::Project { path } => {
                BotSessionPlacement::Project { path: path.clone() }
            }
            BotExecutionTarget::Projectless => BotSessionPlacement::Projectless,
        };
        connect_for_placement(layout, config_dir, &placement).await
    }

    async fn connect_for_task(
        layout: &Layout,
        config_dir: Option<PathBuf>,
        bot_ref: &str,
        task_ref: &str,
    ) -> anyhow::Result<(Layout, LocalSocketRuntimeClient, BotView)> {
        let (management, view) = connect_management(layout, bot_ref).await?;
        let task = current_task(&management, &view.id.to_string(), task_ref).await?;
        let placement =
            if task.workspace_kind == leveler_client_protocol::bot::BotWorkspaceKind::Project {
                let path = task
                    .workspace
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("task has no fixed project path"))?;
                BotSessionPlacement::Project { path }
            } else {
                BotSessionPlacement::Projectless
            };
        let (target_layout, client) = connect_for_placement(layout, config_dir, &placement).await?;
        Ok((target_layout, client, view))
    }

    async fn connect_for_worker(
        layout: &Layout,
        config_dir: Option<PathBuf>,
        bot_ref: &str,
        worker_ref: &str,
    ) -> anyhow::Result<(Layout, LocalSocketRuntimeClient, BotView)> {
        let (management, view) = connect_management(layout, bot_ref).await?;
        let worker = unwrap_worker(
            send_bot(
                &management,
                BotRequest::WorkerGet {
                    bot_ref: view.id.to_string(),
                    worker_id: BotWorkerId::new(worker_ref.trim()),
                },
            )
            .await?,
        )?;
        let target = worker.task_target.as_ref().ok_or_else(|| {
            anyhow::anyhow!(
                "Worker {} has no recorded task target; refusing to guess its owning runtime",
                worker.id
            )
        })?;
        let (target_layout, client) = connect_for_rule_target(layout, config_dir, target).await?;
        Ok((target_layout, client, view))
    }

    async fn connect_for_placement(
        layout: &Layout,
        config_dir: Option<PathBuf>,
        placement: &BotSessionPlacement,
    ) -> anyhow::Result<(Layout, LocalSocketRuntimeClient)> {
        match placement {
            BotSessionPlacement::Project { path } => {
                let root = canonical(path)
                    .ok_or_else(|| anyhow::anyhow!("project directory {path} is unavailable"))?;
                let target_layout = Layout::resolve(root, config_dir);
                let target = connect(&target_layout).await?;
                Ok((target_layout, target))
            }
            BotSessionPlacement::Projectless | BotSessionPlacement::SessionWorkspace { .. } => {
                let target_layout = Layout::no_workspace(layout.home().clone(), config_dir);
                let target = connect(&target_layout).await?;
                Ok((target_layout, target))
            }
            BotSessionPlacement::Default => {
                anyhow::bail!("default placement must be resolved before routing")
            }
        }
    }

    async fn connect_for_session_id(
        layout: &Layout,
        config_dir: Option<PathBuf>,
        session_id: &SessionId,
    ) -> anyhow::Result<(Layout, LocalSocketRuntimeClient)> {
        let (tasks, identities) =
            leveler_app::global_task_index::query_global_tasks_with_identities(layout.home(), true)
                .await;
        if !tasks.source_errors.is_empty() {
            anyhow::bail!(
                "some session stores could not be inspected; refusing to guess the owning runtime for session {session_id}"
            );
        }
        let matches: Vec<_> = tasks
            .tasks
            .iter()
            .filter(|task| {
                task.id == *session_id
                    && identities
                        .get(&(task.source_id.clone(), task.id.clone()))
                        .is_some_and(|kind| kind == "bot")
            })
            .collect();
        let target = match matches.as_slice() {
            [task] => task,
            [] => anyhow::bail!("Bot session {session_id} was not found in any runtime store"),
            _ => anyhow::bail!(
                "Bot session {session_id} exists in multiple stores; specify the owning runtime connection"
            ),
        };
        if let Some(workspace) = &target.primary_workspace {
            let path = canonical(workspace)
                .ok_or_else(|| anyhow::anyhow!("session project {workspace} is unavailable"))?;
            let target_layout = Layout::resolve(path, config_dir);
            let client = connect(&target_layout).await?;
            Ok((target_layout, client))
        } else {
            let target_layout = Layout::no_workspace(layout.home().clone(), config_dir);
            let client = connect(&target_layout).await?;
            Ok((target_layout, client))
        }
    }

    fn placement_for_chat(
        project: Option<PathBuf>,
        no_project: bool,
        managed_base: Option<PathBuf>,
    ) -> anyhow::Result<Option<BotSessionPlacement>> {
        if let Some(path) = project {
            let root = canonical(&path.to_string_lossy()).ok_or_else(|| {
                anyhow::anyhow!("project directory {} is unavailable", path.display())
            })?;
            return Ok(Some(BotSessionPlacement::Project {
                path: root.to_string_lossy().into_owned(),
            }));
        }
        if no_project {
            return Ok(Some(BotSessionPlacement::Projectless));
        }
        if let Some(base) = managed_base {
            let root = canonical(&base.to_string_lossy())
                .ok_or_else(|| anyhow::anyhow!("managed base {} is unavailable", base.display()))?;
            return Ok(Some(BotSessionPlacement::SessionWorkspace {
                base: root.to_string_lossy().into_owned(),
            }));
        }
        Ok(None)
    }

    fn print_json<T: serde::Serialize>(value: &T) -> anyhow::Result<()> {
        println!("{}", serde_json::to_string_pretty(value)?);
        Ok(())
    }

    async fn group_request(
        client: &LocalSocketRuntimeClient,
        request: BotRequest,
    ) -> anyhow::Result<BotGroup> {
        match send_bot(client, request).await? {
            BotResponse::Group { group } => Ok(group),
            _ => anyhow::bail!("expected a group response"),
        }
    }

    fn print_handoffs(group: &BotGroup) {
        for handoff in &group.handoffs {
            println!(
                "  {} → {}  {}  task={}  worker={}  base={}",
                handoff.sender,
                handoff.recipient,
                handoff.state.as_str(),
                handoff.task_id,
                handoff.worker_id,
                handoff.base_commit.as_deref().unwrap_or("-")
            );
        }
    }

    async fn run_group(
        layout: &Layout,
        config_dir: Option<PathBuf>,
        command: BotGroupCommand,
    ) -> anyhow::Result<std::process::ExitCode> {
        use BotGroupCommand::*;
        let client = connect(layout).await?;
        let success = std::process::ExitCode::SUCCESS;
        let (request, json) = match command {
            List { json } => {
                let BotResponse::Groups { groups } =
                    send_bot(&client, BotRequest::GroupList).await?
                else {
                    anyhow::bail!("expected a group list")
                };
                if json {
                    print_json(&groups)?
                } else {
                    for group in groups {
                        println!(
                            "{}  {}  v{}  {} members",
                            group.id,
                            group.name,
                            group.version,
                            group.members.len()
                        );
                    }
                }
                return Ok(success);
            }
            Create {
                name,
                members,
                request_id,
                json,
            } => (
                BotRequest::GroupCreate {
                    request_id: request_id
                        .map(CommandId::new)
                        .unwrap_or_else(CommandId::generate),
                    name,
                    members: members.into_iter().map(BotId::new).collect(),
                },
                json,
            ),
            Show { group, json } => (BotRequest::GroupGet { group_id: group }, json),
            Handoffs { group, json } => {
                let group =
                    group_request(&client, BotRequest::GroupGet { group_id: group }).await?;
                if json {
                    print_json(&group.handoffs)?
                } else if group.handoffs.is_empty() {
                    println!("No handoffs yet.");
                } else {
                    print_handoffs(&group);
                }
                return Ok(success);
            }
            Members { group, json } => {
                let group =
                    group_request(&client, BotRequest::GroupGet { group_id: group }).await?;
                if json {
                    print_json(&group.members)?
                } else {
                    for id in group.members {
                        println!("{id}");
                    }
                }
                return Ok(success);
            }
            History { group, json } => {
                let group =
                    group_request(&client, BotRequest::GroupGet { group_id: group }).await?;
                if json {
                    print_json(&group.messages)?
                } else {
                    for message in group.messages {
                        let who = if message.from_user { "you → " } else { "" };
                        let text = message.text.replace(char::is_control, " ");
                        println!("{}  {who}{}  {text}", message.created_at, message.member);
                    }
                }
                return Ok(success);
            }
            Chat {
                group,
                member,
                conversation,
                new_conversation,
                project,
                no_project,
                json,
            } => {
                let member = BotId::new(member);
                let (target_layout, target_client, conversation_id, placement) =
                    if let Some(conversation_id) = conversation {
                        let current = group_request(
                            &client,
                            BotRequest::GroupGet {
                                group_id: group.clone(),
                            },
                        )
                        .await?;
                        let selected = current
                            .conversations
                            .iter()
                            .find(|item| item.id == conversation_id)
                            .ok_or_else(|| {
                                anyhow::anyhow!("group conversation {conversation_id} not found")
                            })?;
                        let target_placement =
                            match (selected.workspace.as_deref(), selected.workspace_kind) {
                                (Some(path), _) => BotSessionPlacement::Project {
                                    path: path.to_owned(),
                                },
                                (
                                    None,
                                    leveler_client_protocol::bot::BotWorkspaceKind::Projectless,
                                ) => BotSessionPlacement::Projectless,
                                _ => anyhow::bail!(
                                    "group conversation has an unsupported execution context"
                                ),
                            };
                        let (target_layout, target_client) =
                            connect_for_placement(layout, config_dir, &target_placement).await?;
                        (
                            target_layout,
                            target_client,
                            Some(conversation_id),
                            Some(target_placement),
                        )
                    } else {
                        let chosen = match placement_for_chat(project, no_project, None)? {
                            Some(placement) => placement,
                            None => match layout
                                .primary_workspace()
                                .and_then(|path| canonical(&path.to_string_lossy()))
                            {
                                Some(path) => BotSessionPlacement::Project {
                                    path: path.to_string_lossy().into_owned(),
                                },
                                None => BotSessionPlacement::Projectless,
                            },
                        };
                        let (target_layout, target_client) =
                            connect_for_placement(layout, config_dir, &chosen).await?;
                        (target_layout, target_client, None, Some(chosen))
                    };
                let resolved = group_request(
                    &target_client,
                    BotRequest::GroupOpen {
                        group_id: group.clone(),
                        member: member.clone(),
                        conversation_id: conversation_id.clone(),
                        placement,
                        new_conversation,
                    },
                )
                .await?;
                anyhow::ensure!(
                    resolved.id == group
                        && !resolved.dissolved
                        && resolved.members.contains(&member),
                    "group member unavailable"
                );
                let Some(session_id) = resolved.sessions.get(&member).cloned() else {
                    anyhow::bail!("no group session for this member")
                };
                if json {
                    print_json(&serde_json::json!({
                        "group_id": group,
                        "member": member,
                        "session_id": session_id,
                        "conversation_id": conversation_id.or_else(|| resolved.conversations.first().map(|c| c.id.clone())),
                    }))?;
                    return Ok(success);
                }
                return crate::run_cmds::launch_tui_session(
                    &target_layout,
                    Arc::new(target_client),
                    session_id,
                    None,
                )
                .await;
            }
            Update {
                group,
                expected_version,
                name,
                members,
                roles,
                mode,
                leader,
                max_duration_secs,
                max_model_requests,
                max_model_tokens,
                clear_budget,
                json,
            } => {
                let budget_changed = max_duration_secs.is_some()
                    || max_model_requests.is_some()
                    || max_model_tokens.is_some();
                anyhow::ensure!(
                    !(clear_budget && budget_changed),
                    "--clear-budget cannot be combined with explicit budget limits"
                );
                anyhow::ensure!(
                    budget_changed
                        || clear_budget
                        || name.is_some()
                        || !members.is_empty()
                        || !roles.is_empty()
                        || mode.is_some()
                        || leader.is_some(),
                    "provide a group setting to change"
                );
                let current = group_request(
                    &client,
                    BotRequest::GroupGet {
                        group_id: group.clone(),
                    },
                )
                .await?;
                let members = if members.is_empty() {
                    current.members
                } else {
                    members.into_iter().map(BotId::new).collect()
                };
                let mut assignments = current.roles;
                assignments.retain(|id, _| members.contains(id));
                let mut changed = std::collections::HashSet::new();
                for spec in roles {
                    let Some((id, text)) = spec.split_once('=') else {
                        anyhow::bail!("use --role BOT_ID=TEXT")
                    };
                    let id = BotId::new(id);
                    anyhow::ensure!(
                        members.contains(&id) && changed.insert(id.clone()),
                        "specify each group member role at most once"
                    );
                    if text.is_empty() {
                        assignments.remove(&id);
                    } else {
                        assignments.insert(id, text.to_owned());
                    }
                }
                let mode = match mode {
                    None => current.mode,
                    Some(BotGroupModeArg::Manual) => BotGroupMode::Manual,
                    Some(BotGroupModeArg::Collaborative) => BotGroupMode::Collaborative,
                    Some(BotGroupModeArg::Leader) => BotGroupMode::Leader,
                };
                anyhow::ensure!(
                    leader.is_none() || mode == BotGroupMode::Leader,
                    "--leader requires leader mode"
                );
                let leader = if mode == BotGroupMode::Leader {
                    leader.map(BotId::new).or(current.leader)
                } else {
                    None
                };
                let (budget, clear_budget) = if clear_budget {
                    (None, true)
                } else if budget_changed {
                    let base = current.budget.unwrap_or_default();
                    (
                        Some(merge_group_budget(
                            Some(base),
                            max_duration_secs,
                            max_model_requests,
                            max_model_tokens,
                        )),
                        false,
                    )
                } else {
                    (None, false)
                };
                (
                    BotRequest::GroupUpdate {
                        group_id: group,
                        expected_version,
                        name: name.unwrap_or(current.name),
                        members,
                        roles: assignments,
                        mode,
                        leader,
                        budget,
                        clear_budget,
                    },
                    json,
                )
            }
            Dissolve {
                group,
                expected_version,
                json,
            } => (
                BotRequest::GroupDissolve {
                    group_id: group,
                    expected_version,
                },
                json,
            ),
        };
        let group = group_request(&client, request).await?;
        if json {
            print_json(&group)?
        } else {
            println!(
                "{}  {}  v{}  {:?}  dissolved={}",
                group.id, group.name, group.version, group.mode, group.dissolved
            );
            match &group.budget {
                Some(budget) => println!(
                    "  per-task thresholds: {} requests  {} tokens  {}s active (observed usage, in-flight calls may exceed limits)",
                    fmt_limit_u32(budget.max_model_requests),
                    fmt_limit_u64(budget.max_model_tokens),
                    fmt_limit_u64(budget.max_duration_secs)
                ),
                None => println!("  per-task thresholds: none (no explicit group business budget)"),
            }
            for member in &group.members {
                let leader = if group.leader.as_ref() == Some(member) {
                    " [leader]"
                } else {
                    ""
                };
                let role = group
                    .roles
                    .get(member)
                    .map(|s| s.replace(char::is_control, " "))
                    .unwrap_or_default();
                let session = group
                    .sessions
                    .get(member)
                    .map(ToString::to_string)
                    .unwrap_or_default();
                println!("  {member}{leader}  {role}  {session}");
            }
            print_handoffs(&group);
            for task in &group.task_usage {
                let usage = &task.usage;
                let request_cap = task
                    .budget
                    .as_ref()
                    .map(|budget| fmt_limit_u32(budget.max_model_requests))
                    .unwrap_or_default();
                let dims = task
                    .exhausted_dimensions
                    .iter()
                    .map(|dimension| dimension.as_str())
                    .collect::<Vec<_>>()
                    .join(",");
                println!(
                    "  task={}  requests={}{}  input={}  cached={}  output={}  estimated={}  unmeasured={}  unknown={}  active={}s  wall={}s  workers={}  active_workers={}  handoffs={}  exhausted={}  dimensions={}",
                    task.task_id,
                    usage.requests,
                    if request_cap.is_empty() {
                        String::new()
                    } else {
                        format!("/{request_cap}")
                    },
                    usage.input_tokens,
                    usage.cached_input_tokens,
                    usage.output_tokens,
                    usage.estimated_tokens,
                    usage.unmeasured_requests,
                    usage.unknown_requests,
                    task.elapsed_secs,
                    task.wall_secs,
                    task.workers,
                    task.active_workers,
                    task.handoffs,
                    task.exhausted,
                    dims
                );
            }
        }
        Ok(success)
    }

    fn runtime_state_label(state: BotRuntimeState) -> &'static str {
        match state {
            BotRuntimeState::Idle => "idle",
            BotRuntimeState::Running => "running",
            BotRuntimeState::NeedsUser => "needs_user",
            BotRuntimeState::Unknown => "unknown",
        }
    }

    /// Where a Bot's inherited model comes from in this workspace.
    enum DefaultModel {
        Unknown,
        Configured(ModelRef),
        ProjectConfigured(ModelRef),
        FirstConfigured(ModelRef),
        Unavailable(String),
    }

    impl DefaultModel {
        fn resolved(&self) -> Option<&ModelRef> {
            match self {
                Self::Configured(model)
                | Self::ProjectConfigured(model)
                | Self::FirstConfigured(model) => Some(model),
                Self::Unknown | Self::Unavailable(_) => None,
            }
        }
    }

    struct ConfiguredDefaults {
        default_model: DefaultModel,
        thinking: BTreeMap<(String, String), ThinkingLevel>,
    }

    /// The deterministic effective default for new sessions: the configured
    /// default when this environment resolves it, else the first configured
    /// model in stable order, else unknown.
    fn effective_default_model(
        configured: Option<ModelRef>,
        sorted_models: &[ModelRef],
    ) -> DefaultModel {
        if let Some(preferred) = configured
            && sorted_models.contains(&preferred)
        {
            return DefaultModel::Configured(preferred);
        }
        match sorted_models.first() {
            Some(first) => DefaultModel::FirstConfigured(first.clone()),
            None => DefaultModel::Unknown,
        }
    }

    fn describe_model(explicit: Option<&ModelRef>, default: &DefaultModel) -> String {
        match explicit {
            Some(model) => format!("{model} (Bot override; effective: {model})"),
            None => match default {
                DefaultModel::Configured(model) => {
                    format!("(inherited; configured default: {model}; effective: {model})")
                }
                DefaultModel::ProjectConfigured(model) => {
                    format!("(inherited; project default: {model}; effective: {model})")
                }
                DefaultModel::FirstConfigured(model) => format!(
                    "(inherited; no configured default; first configured model: {model}; effective: {model})"
                ),
                DefaultModel::Unavailable(reason) => format!(
                    "(inherited; project default unavailable: {reason}; effective model unknown)"
                ),
                DefaultModel::Unknown => {
                    "(inherited; effective model unknown: no configured model)".to_owned()
                }
            },
        }
    }

    fn describe_thinking(
        thinking: Option<ThinkingLevel>,
        effective_model: Option<&ModelRef>,
        configured_default: Option<ThinkingLevel>,
    ) -> String {
        match thinking {
            Some(level) => format!("{level} (Bot override)"),
            None => match (configured_default, effective_model) {
                (Some(level), _) => format!("(inherited; configured default: {level})"),
                (None, Some(model)) => {
                    format!("(inherited; configured default unknown for {model})")
                }
                (None, None) => {
                    "(inherited; configured default unknown: no configured model)".to_owned()
                }
            },
        }
    }

    fn configured_defaults(
        layout: &Layout,
        bot_workspace: Option<&str>,
    ) -> Result<ConfiguredDefaults, String> {
        let manager =
            leveler_app::ConfigManager::load(layout.clone()).map_err(|error| error.to_string())?;
        Ok(configured_defaults_from_snapshot(
            &manager.snapshot(),
            bot_workspace,
        ))
    }

    fn configured_defaults_from_snapshot(
        snapshot: &leveler_app::ConfigSnapshot,
        bot_workspace: Option<&str>,
    ) -> ConfiguredDefaults {
        let mut models = snapshot.registry.model_refs();
        models.sort_by_key(|model| model.to_string());
        let configured = snapshot
            .loaded
            .default_model
            .as_deref()
            .and_then(ModelRef::parse);
        let thinking = snapshot
            .loaded
            .models
            .iter()
            .filter_map(|entry| {
                entry.profile.thinking.map(|level| {
                    (
                        (entry.profile.provider.clone(), entry.profile.id.clone()),
                        level,
                    )
                })
            })
            .collect();
        let default_model = match bot_workspace {
            Some(workspace) => {
                if !std::path::Path::new(workspace).is_dir() {
                    DefaultModel::Unavailable(format!(
                        "project workspace `{workspace}` is not accessible"
                    ))
                } else {
                    match snapshot.project_default_model(Some(std::path::Path::new(workspace))) {
                        Ok(Some(model)) => DefaultModel::ProjectConfigured(model),
                        Ok(None) => effective_default_model(configured, &models),
                        Err(error) => DefaultModel::Unavailable(error),
                    }
                }
            }
            None => effective_default_model(configured, &models),
        };
        ConfiguredDefaults {
            default_model,
            thinking,
        }
    }

    fn print_bot(bot: &BotView, defaults: &Result<ConfiguredDefaults, String>) {
        println!("{}  {}", bot.id, bot.name);
        println!("  lifecycle:   {}", bot.lifecycle.as_str());
        println!("  runtime:     {}", runtime_state_label(bot.runtime_state));
        if !bot.accessible_here {
            println!(
                "  note:        this runtime does not serve the Bot's default project; connect to that project or the no-project runtime for default sessions"
            );
        }
        if !bot.description.is_empty() {
            println!("  description: {}", bot.description);
        }
        println!(
            "  default project: {}",
            bot.config
                .default_workspace
                .as_deref()
                .unwrap_or("(none; new sessions are projectless)")
        );
        match defaults {
            Ok(defaults) => {
                println!(
                    "  model:       {}",
                    describe_model(bot.config.model.as_ref(), &defaults.default_model)
                );
                let effective_model = bot
                    .config
                    .model
                    .as_ref()
                    .or_else(|| defaults.default_model.resolved());
                let configured_thinking = effective_model.and_then(|model| {
                    defaults
                        .thinking
                        .get(&(model.provider.clone(), model.model.clone()))
                        .copied()
                });
                println!(
                    "  thinking:    {}",
                    describe_thinking(bot.config.thinking, effective_model, configured_thinking)
                );
            }
            Err(error) => {
                match &bot.config.model {
                    Some(model) => {
                        println!("  model:       {model} (Bot override; effective: {model})")
                    }
                    None => {
                        println!("  model:       (inherited; configured default unavailable)")
                    }
                }
                match bot.config.thinking {
                    Some(level) => println!("  thinking:    {level} (Bot override)"),
                    None => {
                        println!("  thinking:    (inherited; configured default unavailable)")
                    }
                }
                println!("  config:      {error}");
            }
        }
        println!("  permission:  {}", bot.config.permission_mode.as_str());
        println!(
            "  surface:     ordinary Agent capabilities (tools, Skills, MCP and knowledge follow the execution context)"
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

    fn parse_model_opt(raw: Option<String>) -> anyhow::Result<Option<ModelRef>> {
        raw.map(|text| {
            ModelRef::parse(&text)
                .ok_or_else(|| anyhow::anyhow!("`{text}` is not a valid model reference"))
        })
        .transpose()
    }

    fn parse_thinking_opt(raw: Option<String>) -> anyhow::Result<Option<ThinkingLevel>> {
        raw.map(|text| {
            ThinkingLevel::parse(&text).ok_or_else(|| {
                anyhow::anyhow!(
                    "`{text}` is not a valid Thinking Level; expected one of: {}",
                    ThinkingLevel::values()
                )
            })
        })
        .transpose()
    }

    #[derive(Debug)]
    struct ThinkingUpdate {
        thinking: Option<ThinkingLevel>,
        clear_thinking: bool,
    }

    fn apply_thinking_update(
        current: Option<ThinkingLevel>,
        requested: Option<ThinkingLevel>,
        clear: bool,
    ) -> anyhow::Result<ThinkingUpdate> {
        if clear && requested.is_some() {
            anyhow::bail!("--clear-thinking cannot be combined with --thinking");
        }
        Ok(if clear {
            ThinkingUpdate {
                thinking: None,
                clear_thinking: true,
            }
        } else if requested.is_some() {
            ThinkingUpdate {
                thinking: requested,
                clear_thinking: false,
            }
        } else {
            ThinkingUpdate {
                thinking: current,
                clear_thinking: false,
            }
        })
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

    fn unwrap_automation(response: BotResponse) -> anyhow::Result<BotAutomationView> {
        match response {
            BotResponse::Automation { automation } => Ok(*automation),
            BotResponse::Error { code, message, .. } => anyhow::bail!("{code}: {message}"),
            other => anyhow::bail!("unexpected response: {other:?}"),
        }
    }

    fn unwrap_automation_run(response: BotResponse) -> anyhow::Result<BotAutomationRunView> {
        match response {
            BotResponse::AutomationRun { run } => Ok(*run),
            BotResponse::Error { code, message, .. } => anyhow::bail!("{code}: {message}"),
            other => anyhow::bail!("unexpected response: {other:?}"),
        }
    }

    fn read_prompt_arg(
        inline: Option<String>,
        file: Option<PathBuf>,
        required: bool,
    ) -> anyhow::Result<Option<String>> {
        match (inline, file) {
            (Some(_), Some(_)) => anyhow::bail!("pass --prompt or --prompt-file, not both"),
            (Some(text), None) => Ok(Some(text)),
            (None, Some(path)) => {
                let text = std::fs::read_to_string(&path)
                    .map_err(|error| anyhow::anyhow!("reading {}: {error}", path.display()))?;
                Ok(Some(text))
            }
            (None, None) if required => anyhow::bail!("--prompt or --prompt-file is required"),
            (None, None) => Ok(None),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_trigger(
        once: Option<String>,
        every_secs: Option<u64>,
        daily: Option<String>,
        weekly: Option<String>,
        time: Option<String>,
        timezone: Option<String>,
        cron: Option<String>,
        on: &[String],
        task_states: &[String],
        worker_states: &[String],
        interaction_kinds: &[String],
        interaction_states: &[String],
        required: bool,
    ) -> anyhow::Result<Option<BotAutomationTrigger>> {
        let schedule_flags = usize::from(once.is_some())
            + usize::from(every_secs.is_some())
            + usize::from(daily.is_some())
            + usize::from(weekly.is_some())
            + usize::from(cron.is_some());
        let event_flags = !on.is_empty()
            || !task_states.is_empty()
            || !worker_states.is_empty()
            || !interaction_kinds.is_empty()
            || !interaction_states.is_empty();
        if schedule_flags > 1 || (schedule_flags > 0 && event_flags) {
            anyhow::bail!(
                "pass exactly one trigger: --once, --every-secs, --daily, --weekly+--time, --cron or --on"
            );
        }
        if schedule_flags > 0 {
            if !task_states.is_empty()
                || !worker_states.is_empty()
                || !interaction_kinds.is_empty()
                || !interaction_states.is_empty()
            {
                anyhow::bail!("event filters may only be used with --on");
            }
            let trigger = if let Some(at) = once {
                ScheduleTriggerWire::Once { at }
            } else if let Some(every_secs) = every_secs {
                ScheduleTriggerWire::Every {
                    every_secs,
                    anchor: None,
                }
            } else if let Some(time) = daily {
                ScheduleTriggerWire::Daily { time, timezone }
            } else if let Some(weekdays) = weekly {
                let Some(time) = time else {
                    anyhow::bail!("--weekly also needs --time HH:MM");
                };
                ScheduleTriggerWire::Weekly {
                    weekdays,
                    time,
                    timezone,
                }
            } else {
                let Some(expression) = cron else {
                    anyhow::bail!("missing schedule trigger");
                };
                ScheduleTriggerWire::Cron {
                    expression,
                    timezone,
                }
            };
            return Ok(Some(BotAutomationTrigger::Schedule { trigger }));
        }
        if event_flags {
            if !on.is_empty() {
                let mut kinds = Vec::new();
                for raw in on {
                    let kind = BotEventKind::parse(raw.trim()).ok_or_else(|| {
                        anyhow::anyhow!(
                            "unknown event kind `{raw}`; use worker_terminal, worker_waiting_user, task_state_changed, interaction_resolved or automation_run_terminal"
                        )
                    })?;
                    if !kinds.contains(&kind) {
                        kinds.push(kind);
                    }
                }
                let mut parsed_task_states = Vec::new();
                for raw in task_states {
                    let state = BotTaskState::parse(raw.trim())
                        .ok_or_else(|| anyhow::anyhow!("unknown task state `{raw}`"))?;
                    if !parsed_task_states.contains(&state) {
                        parsed_task_states.push(state);
                    }
                }
                let mut parsed_worker_states = Vec::new();
                for raw in worker_states {
                    let state =
                        leveler_client_protocol::bot_work::BotWorkerState::parse(raw.trim())
                            .ok_or_else(|| anyhow::anyhow!("unknown worker state `{raw}`"))?;
                    if !parsed_worker_states.contains(&state) {
                        parsed_worker_states.push(state);
                    }
                }
                let mut parsed_interaction_kinds = Vec::new();
                for raw in interaction_kinds {
                    let kind = leveler_client_protocol::bot::BotInteractionKind::parse(raw.trim())
                        .ok_or_else(|| anyhow::anyhow!("unknown interaction kind `{raw}`"))?;
                    if !parsed_interaction_kinds.contains(&kind) {
                        parsed_interaction_kinds.push(kind);
                    }
                }
                let mut parsed_interaction_states = Vec::new();
                for raw in interaction_states {
                    let state =
                        leveler_client_protocol::bot::BotInteractionState::parse(raw.trim())
                            .ok_or_else(|| anyhow::anyhow!("unknown interaction state `{raw}`"))?;
                    if !parsed_interaction_states.contains(&state) {
                        parsed_interaction_states.push(state);
                    }
                }
                return Ok(Some(BotAutomationTrigger::Event {
                    rule: BotEventRule {
                        kinds,
                        task_states: parsed_task_states,
                        worker_states: parsed_worker_states,
                        interaction_kinds: parsed_interaction_kinds,
                        interaction_states: parsed_interaction_states,
                    },
                }));
            }
            anyhow::bail!("event filters need at least one --on EVENT_KIND");
        }
        if required {
            anyhow::bail!(
                "an automation needs a trigger: pass --once/--every-secs/--daily/--weekly/--cron or --on EVENT_KIND"
            );
        }
        Ok(None)
    }

    fn merge_group_budget(
        base: Option<GroupBudgetLimits>,
        max_duration_secs: Option<u64>,
        max_model_requests: Option<u32>,
        max_model_tokens: Option<u64>,
    ) -> GroupBudgetLimits {
        let base = base.unwrap_or_default();
        GroupBudgetLimits {
            max_model_tokens: max_model_tokens.or(base.max_model_tokens),
            max_model_requests: max_model_requests.or(base.max_model_requests),
            max_duration_secs: max_duration_secs.or(base.max_duration_secs),
        }
    }

    fn build_budget(
        base: BotAutomationBudget,
        max_duration_secs: Option<u64>,
        max_model_requests: Option<u32>,
        max_model_tokens: Option<u64>,
    ) -> BotAutomationBudget {
        BotAutomationBudget {
            max_duration_secs: max_duration_secs.unwrap_or(base.max_duration_secs),
            max_model_requests: max_model_requests.unwrap_or(base.max_model_requests),
            max_model_tokens: max_model_tokens.unwrap_or(base.max_model_tokens),
        }
    }

    async fn resolve_automation(
        client: &LocalSocketRuntimeClient,
        bot_ref: &str,
        reference: &str,
    ) -> anyhow::Result<BotAutomationView> {
        let reference = reference.trim();
        if reference.starts_with("bauto_") {
            return unwrap_automation(
                send_bot(
                    client,
                    BotRequest::AutomationGet {
                        bot_ref: bot_ref.to_owned(),
                        automation_id: BotAutomationId::new(reference),
                    },
                )
                .await?,
            );
        }
        let automations = match send_bot(
            client,
            BotRequest::AutomationList {
                bot_ref: bot_ref.to_owned(),
            },
        )
        .await?
        {
            BotResponse::Automations { automations } => automations,
            BotResponse::Error { code, message, .. } => anyhow::bail!("{code}: {message}"),
            other => anyhow::bail!("unexpected response: {other:?}"),
        };
        let mut matches: Vec<BotAutomationView> = automations
            .into_iter()
            .filter(|automation| automation.name == reference)
            .collect();
        match matches.len() {
            0 => anyhow::bail!(
                "no automation named `{reference}`; use an automation id or exact name from `leveler bot automation list`"
            ),
            1 => Ok(matches.remove(0)),
            _ => {
                let ids = matches
                    .iter()
                    .map(|automation| automation.id.to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                anyhow::bail!(
                    "automation name `{reference}` is ambiguous; use one of the ids: {ids}"
                )
            }
        }
    }

    fn print_automation(automation: &BotAutomationView) {
        println!(
            "{}  {}  [{}]",
            automation.id, automation.name, automation.state
        );
        println!("  trigger:     {}", automation.trigger_text);
        println!(
            "  enabled:     {}  version {}  revision {}",
            automation.enabled, automation.version, automation.revision
        );
        println!(
            "  task:        {}",
            if automation.create_task {
                format!("creates BotTask `{}`", automation.task_title)
            } else {
                "(no BotTask)".to_owned()
            }
        );
        println!(
            "  budget:      max_duration_secs={} max_model_requests={} max_model_tokens={}",
            automation.budget.max_duration_secs,
            automation.budget.max_model_requests,
            automation.budget.max_model_tokens
        );
        if let Some(schedule_id) = &automation.schedule_id {
            println!(
                "  schedule:    {} (grant_valid={})",
                schedule_id,
                automation
                    .grant_valid
                    .map(|valid| valid.to_string())
                    .unwrap_or_else(|| "-".into())
            );
        }
        if let Some(next) = &automation.next_run_at {
            println!("  next run:    {next}");
        }
        println!(
            "  runs:        active={} queued={} failure_streak={}",
            automation.active_runs, automation.queued_runs, automation.failure_streak
        );
        if let Some(error) = &automation.last_error {
            println!("  last error:  {error}");
        }
        if !automation.description.is_empty() {
            println!("  description: {}", automation.description);
        }
        println!(
            "  prompt:      {}",
            automation.prompt.lines().next().unwrap_or("")
        );
        if let Some(run) = &automation.last_run {
            print_run(run);
        }
    }

    fn print_run(run: &BotAutomationRunView) {
        println!(
            "{}  {}  [{}]  rule={} ({})",
            run.id,
            run.automation_name,
            run.state.as_str(),
            run.automation_id,
            run.attempt
        );
        println!(
            "  source:      {}{}",
            match &run.source {
                leveler_client_protocol::bot_automation::BotAutomationSource::Manual =>
                    "manual".to_owned(),
                leveler_client_protocol::bot_automation::BotAutomationSource::Schedule {
                    schedule_id,
                    occurrence_id,
                    ..
                } => format!("schedule {schedule_id} occurrence {occurrence_id}"),
                leveler_client_protocol::bot_automation::BotAutomationSource::Event {
                    event_id,
                } => {
                    format!("event {event_id}")
                }
            },
            run.trigger_detail
                .as_ref()
                .map(|detail| format!(" ({detail})"))
                .unwrap_or_default()
        );
        println!(
            "  task:        {}   session: {}",
            run.task_id
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| "-".into()),
            run.session_id
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| "-".into())
        );
        println!(
            "  runtime:     {:?} pending={} cancel_requested={}",
            run.runtime_state, run.pending_count, run.cancel_requested
        );
        println!(
            "  budget:      requests={} tokens={} seconds={}",
            run.budget.max_model_requests,
            run.budget.max_model_tokens,
            run.budget.max_duration_secs
        );
        if let Some(usage) = &run.usage {
            println!(
                "  usage:       requests={} input={} cached={} output={} reasoning={} estimated={} unmeasured={} unknown={}",
                usage.requests,
                usage.input_tokens,
                usage.cached_input_tokens,
                usage.output_tokens,
                usage.reasoning_tokens,
                usage.estimated_tokens,
                usage.unmeasured_requests,
                usage.unknown_requests
            );
        }
        if let Some(outcome) = &run.outcome {
            println!(
                "  outcome:     {}{}",
                outcome,
                run.stop
                    .as_ref()
                    .map(|stop| format!(" (stop {stop})"))
                    .unwrap_or_default()
            );
        }
        if let Some(reason) = &run.reason {
            println!("  reason:      {reason}");
        }
        if let Some(error) = &run.error {
            println!("  error:       {error}");
        }
        println!(
            "  times:       created={} started={} finished={}",
            run.created_at,
            run.started_at.as_deref().unwrap_or("-"),
            run.finished_at.as_deref().unwrap_or("-")
        );
        if let Some(summary) = &run.summary {
            println!("  summary:     {}", summary.lines().next().unwrap_or(""));
        }
    }

    fn print_event(event: &BotAutomationEventView) {
        println!(
            "{}  {}  [{}]  source={} matched_runs={} attempts={} depth={}",
            event.id,
            event.kind.as_str(),
            event.state,
            event.source,
            event.matched_runs,
            event.attempts,
            event.chain_depth
        );
        if let Some(reason) = &event.reason {
            println!("  reason: {reason}");
        }
        if let Some(task) = &event.task_id {
            println!("  task:   {task}");
        }
        if let Some(origin) = &event.origin_automation_id {
            println!("  origin: {origin}");
        }
        println!(
            "  at:     {} (updated {})",
            event.created_at, event.updated_at
        );
    }

    async fn run_automation(
        layout: &Layout,
        config_dir: Option<PathBuf>,
        command: BotAutomationCommand,
    ) -> anyhow::Result<std::process::ExitCode> {
        match command {
            BotAutomationCommand::List { bot, json } => {
                let (client, _bot) = connect_management(layout, &bot).await?;
                let automations = match send_bot(
                    &client,
                    BotRequest::AutomationList {
                        bot_ref: bot.clone(),
                    },
                )
                .await?
                {
                    BotResponse::Automations { automations } => automations,
                    BotResponse::Error { code, message, .. } => anyhow::bail!("{code}: {message}"),
                    other => anyhow::bail!("unexpected response: {other:?}"),
                };
                if json {
                    print_json(&automations)?;
                } else if automations.is_empty() {
                    println!("no automation rules configured for this Bot");
                } else {
                    for automation in &automations {
                        println!(
                            "{}  {}  [{}]  {}  enabled={} v{}",
                            automation.id,
                            automation.name,
                            automation.state,
                            automation.trigger_text,
                            automation.enabled,
                            automation.version
                        );
                    }
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotAutomationCommand::Show {
                bot,
                automation,
                json,
            } => {
                let (client, _bot) = connect_management(layout, &bot).await?;
                let view = resolve_automation(&client, &bot, &automation).await?;
                if json {
                    print_json(&view)?;
                } else {
                    print_automation(&view);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotAutomationCommand::Create {
                bot,
                expected_bot_version,
                project,
                no_project,
                name,
                description,
                prompt,
                prompt_file,
                task_title,
                no_task,
                once,
                every_secs,
                daily,
                weekly,
                time,
                timezone,
                cron,
                on,
                task_states,
                worker_states,
                interaction_kinds,
                interaction_states,
                max_duration_secs,
                max_model_requests,
                max_model_tokens,
                disabled,
                grant_unattended,
                allow_external_side_effects,
                request_id,
                json,
            } => {
                let (client, observed) = connect_management(layout, &bot).await?;
                let prompt = read_prompt_arg(prompt, prompt_file, true)?.expect("required prompt");
                let trigger = build_trigger(
                    once,
                    every_secs,
                    daily,
                    weekly,
                    time,
                    timezone,
                    cron,
                    &on,
                    &task_states,
                    &worker_states,
                    &interaction_kinds,
                    &interaction_states,
                    true,
                )?
                .expect("required trigger");
                let budget = build_budget(
                    BotAutomationBudget::default(),
                    max_duration_secs,
                    max_model_requests,
                    max_model_tokens,
                );
                let view = unwrap_automation(
                    send_bot(
                        &client,
                        BotRequest::AutomationCreate {
                            bot_ref: observed.id.to_string(),
                            request_id: Some(
                                request_id
                                    .map(CommandId::new)
                                    .unwrap_or_else(CommandId::generate),
                            ),
                            create: BotAutomationCreate {
                                expected_bot_version: expected_bot_version
                                    .or(grant_unattended.then_some(observed.config_version)),
                                target: if let Some(path) = project {
                                    let root = canonical(&path.to_string_lossy()).ok_or_else(|| anyhow::anyhow!("automation target project {} is unavailable", path.display()))?;
                                    BotExecutionTarget::Project { path: root.to_string_lossy().into_owned() }
                                } else if no_project {
                                    BotExecutionTarget::Projectless
                                } else if let Some(path) = observed.config.default_workspace.as_deref() {
                                    let root = canonical(path).ok_or_else(|| anyhow::anyhow!("Bot default project {path} is unavailable; pass --project or --no-project explicitly"))?;
                                    BotExecutionTarget::Project { path: root.to_string_lossy().into_owned() }
                                } else {
                                    BotExecutionTarget::Projectless
                                },
                                name,
                                description,
                                trigger,
                                prompt,
                                task_title,
                                create_task: !no_task,
                                budget,
                                enabled: !disabled,
                                grant_unattended,
                                allow_external_side_effects,
                            },
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&view)?;
                } else {
                    print_automation(&view);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotAutomationCommand::Update {
                bot,
                expected_bot_version,
                automation,
                expected_version,
                name,
                description,
                prompt,
                prompt_file,
                task_title,
                no_task,
                once,
                every_secs,
                daily,
                weekly,
                time,
                timezone,
                cron,
                on,
                task_states,
                worker_states,
                interaction_kinds,
                interaction_states,
                max_duration_secs,
                max_model_requests,
                max_model_tokens,
                enable,
                disable,
                grant_unattended,
                allow_external_side_effects,
                revoke_grant,
                json,
            } => {
                let (client, observed) = connect_management(layout, &bot).await?;
                let current =
                    resolve_automation(&client, observed.id.as_str(), &automation).await?;
                let expected_version = expected_version.unwrap_or(current.version);
                if enable && disable {
                    anyhow::bail!("pass --enable or --disable, not both");
                }
                if grant_unattended && !allow_external_side_effects {
                    anyhow::bail!("--grant-unattended also needs --allow-external-side-effects");
                }
                if revoke_grant && grant_unattended {
                    anyhow::bail!("pass --grant-unattended or --revoke-grant, not both");
                }
                let prompt = read_prompt_arg(prompt, prompt_file, false)?;
                let trigger = build_trigger(
                    once,
                    every_secs,
                    daily,
                    weekly,
                    time,
                    timezone,
                    cron,
                    &on,
                    &task_states,
                    &worker_states,
                    &interaction_kinds,
                    &interaction_states,
                    false,
                )?;
                let budget_changed = max_duration_secs.is_some()
                    || max_model_requests.is_some()
                    || max_model_tokens.is_some();
                let budget = budget_changed.then(|| {
                    build_budget(
                        current.budget.clone(),
                        max_duration_secs,
                        max_model_requests,
                        max_model_tokens,
                    )
                });
                let update = BotAutomationUpdate {
                    expected_bot_version: expected_bot_version
                        .or(grant_unattended.then_some(observed.config_version)),
                    target: None,
                    name,
                    description,
                    trigger,
                    prompt,
                    task_title,
                    create_task: no_task.then_some(false),
                    budget,
                    enabled: if enable {
                        Some(true)
                    } else if disable {
                        Some(false)
                    } else {
                        None
                    },
                    grant_unattended: if grant_unattended {
                        Some(true)
                    } else if revoke_grant {
                        Some(false)
                    } else {
                        None
                    },
                    allow_external_side_effects: grant_unattended.then_some(true),
                };
                let view = unwrap_automation(
                    send_bot(
                        &client,
                        BotRequest::AutomationUpdate {
                            bot_ref: observed.id.to_string(),
                            automation_id: current.id.clone(),
                            expected_version,
                            update,
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&view)?;
                } else {
                    print_automation(&view);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotAutomationCommand::Enable {
                bot,
                automation,
                expected_version,
                json,
            } => {
                let (client, _bot) = connect_management(layout, &bot).await?;
                let current = resolve_automation(&client, &bot, &automation).await?;
                let view = unwrap_automation(
                    send_bot(
                        &client,
                        BotRequest::AutomationSetEnabled {
                            bot_ref: bot.clone(),
                            automation_id: current.id.clone(),
                            expected_version: expected_version.unwrap_or(current.version),
                            enabled: true,
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&view)?;
                } else {
                    print_automation(&view);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotAutomationCommand::Disable {
                bot,
                automation,
                expected_version,
                json,
            } => {
                let (client, _bot) = connect_management(layout, &bot).await?;
                let current = resolve_automation(&client, &bot, &automation).await?;
                let view = unwrap_automation(
                    send_bot(
                        &client,
                        BotRequest::AutomationSetEnabled {
                            bot_ref: bot.clone(),
                            automation_id: current.id.clone(),
                            expected_version: expected_version.unwrap_or(current.version),
                            enabled: false,
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&view)?;
                } else {
                    print_automation(&view);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotAutomationCommand::Grant {
                bot,
                expected_bot_version,
                automation,
                allow_external_side_effects,
                json,
            } => {
                let (client, observed) = connect_management(layout, &bot).await?;
                let current =
                    resolve_automation(&client, observed.id.as_str(), &automation).await?;
                let view = unwrap_automation(
                    send_bot(
                        &client,
                        BotRequest::AutomationUpdate {
                            bot_ref: observed.id.to_string(),
                            automation_id: current.id.clone(),
                            expected_version: current.version,
                            update: BotAutomationUpdate {
                                expected_bot_version: Some(
                                    expected_bot_version.unwrap_or(observed.config_version),
                                ),
                                grant_unattended: Some(true),
                                allow_external_side_effects: Some(allow_external_side_effects),
                                ..Default::default()
                            },
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&view)?;
                } else {
                    print_automation(&view);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotAutomationCommand::Delete {
                bot,
                automation,
                expected_version,
                yes,
                json,
            } => {
                if !yes {
                    anyhow::bail!("deleting an automation rule needs --yes");
                }
                let (client, _bot) = connect_management(layout, &bot).await?;
                let current = resolve_automation(&client, &bot, &automation).await?;
                match send_bot(
                    &client,
                    BotRequest::AutomationDelete {
                        bot_ref: bot.clone(),
                        automation_id: current.id.clone(),
                        expected_version: expected_version.unwrap_or(current.version),
                    },
                )
                .await?
                {
                    BotResponse::AutomationDeleted { automation_id } => {
                        if json {
                            print_json(&serde_json::json!({
                                "deleted": automation_id,
                            }))?;
                        } else {
                            println!("deleted automation {automation_id}");
                        }
                        Ok(std::process::ExitCode::SUCCESS)
                    }
                    BotResponse::Error { code, message, .. } => {
                        anyhow::bail!("{code}: {message}")
                    }
                    other => anyhow::bail!("unexpected response: {other:?}"),
                }
            }
            BotAutomationCommand::Trigger {
                bot,
                automation,
                request_id,
                wait,
                timeout_secs,
                json,
            } => {
                let (management, _bot) = connect_management(layout, &bot).await?;
                let current = resolve_automation(&management, &bot, &automation).await?;
                let (_target_layout, client) =
                    connect_for_rule_target(layout, config_dir, &current.target).await?;
                let request_id = request_id
                    .map(CommandId::new)
                    .unwrap_or_else(CommandId::generate);
                let mut run = unwrap_automation_run(
                    send_bot(
                        &client,
                        BotRequest::AutomationTrigger {
                            bot_ref: bot.clone(),
                            automation_id: current.id.clone(),
                            request_id,
                            origin: BotAutomationTriggerInput::Manual,
                        },
                    )
                    .await?,
                )?;
                if wait && !run.state.is_terminal() {
                    let deadline =
                        tokio::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
                    loop {
                        if tokio::time::Instant::now() >= deadline {
                            anyhow::bail!(
                                "run {} did not settle within {timeout_secs}s (last state {})",
                                run.id,
                                run.state.as_str()
                            );
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                        run = unwrap_automation_run(
                            send_bot(
                                &client,
                                BotRequest::AutomationRunGet {
                                    bot_ref: bot.clone(),
                                    run_id: run.id.clone(),
                                },
                            )
                            .await?,
                        )?;
                        if run.state.is_terminal() {
                            break;
                        }
                    }
                }
                if json {
                    print_json(&run)?;
                } else {
                    print_run(&run);
                }
                if wait && run.state != BotAutomationRunState::Completed {
                    Ok(std::process::ExitCode::from(1))
                } else {
                    Ok(std::process::ExitCode::SUCCESS)
                }
            }
            BotAutomationCommand::Runs {
                bot,
                automation,
                limit,
                json,
            } => {
                let (client, _bot) = connect_management(layout, &bot).await?;
                let automation_id = match automation {
                    Some(reference) => {
                        Some(resolve_automation(&client, &bot, &reference).await?.id)
                    }
                    None => None,
                };
                let runs = match send_bot(
                    &client,
                    BotRequest::AutomationRuns {
                        bot_ref: bot.clone(),
                        automation_id,
                        limit: Some(limit),
                    },
                )
                .await?
                {
                    BotResponse::AutomationRuns { runs } => runs,
                    BotResponse::Error { code, message, .. } => anyhow::bail!("{code}: {message}"),
                    other => anyhow::bail!("unexpected response: {other:?}"),
                };
                if json {
                    print_json(&runs)?;
                } else if runs.is_empty() {
                    println!("no automation runs recorded");
                } else {
                    for run in &runs {
                        println!(
                            "{}  {}  [{}]  task={} session={} outcome={} reason={}",
                            run.id,
                            run.automation_name,
                            run.state.as_str(),
                            run.task_id
                                .as_ref()
                                .map(ToString::to_string)
                                .unwrap_or_else(|| "-".into()),
                            run.session_id
                                .as_ref()
                                .map(ToString::to_string)
                                .unwrap_or_else(|| "-".into()),
                            run.outcome.as_deref().unwrap_or("-"),
                            run.reason.as_deref().unwrap_or("-")
                        );
                    }
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotAutomationCommand::Run { bot, run, json } => {
                let (client, _bot) = connect_management(layout, &bot).await?;
                let view = unwrap_automation_run(
                    send_bot(
                        &client,
                        BotRequest::AutomationRunGet {
                            bot_ref: bot.clone(),
                            run_id: BotAutomationRunId::new(run.trim()),
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&view)?;
                } else {
                    print_run(&view);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotAutomationCommand::Cancel {
                bot,
                run,
                reason,
                request_id,
                json,
            } => {
                let (management, _bot) = connect_management(layout, &bot).await?;
                let current = unwrap_automation_run(
                    send_bot(
                        &management,
                        BotRequest::AutomationRunGet {
                            bot_ref: bot.clone(),
                            run_id: BotAutomationRunId::new(run.trim()),
                        },
                    )
                    .await?,
                )?;
                let (_target_layout, client) =
                    connect_for_rule_target(layout, config_dir, &current.target).await?;
                let view = unwrap_automation_run(
                    send_bot(
                        &client,
                        BotRequest::AutomationCancelRun {
                            bot_ref: bot.clone(),
                            run_id: BotAutomationRunId::new(run.trim()),
                            request_id: Some(
                                request_id
                                    .map(CommandId::new)
                                    .unwrap_or_else(CommandId::generate),
                            ),
                            reason: (!reason.is_empty()).then_some(reason),
                        },
                    )
                    .await?,
                )?;
                if json {
                    print_json(&view)?;
                } else {
                    print_run(&view);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotAutomationCommand::Events { bot, limit, json } => {
                let (client, _bot) = connect_management(layout, &bot).await?;
                let events = match send_bot(
                    &client,
                    BotRequest::AutomationEvents {
                        bot_ref: bot.clone(),
                        limit: Some(limit),
                    },
                )
                .await?
                {
                    BotResponse::AutomationEvents { events } => events,
                    BotResponse::Error { code, message, .. } => anyhow::bail!("{code}: {message}"),
                    other => anyhow::bail!("unexpected response: {other:?}"),
                };
                if json {
                    print_json(&events)?;
                } else if events.is_empty() {
                    println!("no automation events recorded");
                } else {
                    for event in &events {
                        print_event(event);
                    }
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
        }
    }

    async fn run_task(
        layout: &Layout,
        config_dir: Option<PathBuf>,
        command: BotTaskCommand,
    ) -> anyhow::Result<std::process::ExitCode> {
        match command {
            BotTaskCommand::List { bot, all, json } => {
                let (client, view) = connect_management(layout, &bot).await?;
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
                request_id,
                workspace_files,
                min_bytes,
                workspace,
                no_project,
                json,
            } => {
                let (client, view) = connect_management(layout, &bot).await?;
                // Legacy CLI compatibility: an omitted --workspace resolves
                // the Bot's default project at this trusted client boundary
                // into a fixed task target; --no-project is explicit.
                let workspace = if no_project {
                    None
                } else if let Some(path) = workspace {
                    Some(path.to_string_lossy().into_owned())
                } else {
                    view.config.default_workspace.clone()
                };
                let mut acceptance = manual_acceptance(&accept);
                acceptance.extend(workspace_checks(workspace_files, min_bytes));
                if let Some(text) = acceptance_json {
                    acceptance.extend(parse_acceptance_json(&text)?);
                }
                let task = unwrap_task(
                    send_bot(
                        &client,
                        BotRequest::TaskCreate {
                            bot_ref: view.id.to_string(),
                            request_id: Some(
                                request_id
                                    .map(CommandId::new)
                                    .unwrap_or_else(CommandId::generate),
                            ),
                            create: BotTaskCreate {
                                title,
                                description,
                                acceptance,
                                workspace,
                                session_id: None,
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
                let (client, view) = connect_management(layout, &bot).await?;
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
                workspace_files,
                min_bytes,
                accept_json_file,
                json,
            } => {
                let (client, view) = connect_management(layout, &bot).await?;
                let bot_ref = view.id.to_string();
                let version = match expected_version {
                    Some(version) => version,
                    None => current_task(&client, &bot_ref, &task).await?.version,
                };
                let mut acceptance = read_json_arg(acceptance_json, accept_json_file)?;
                if !workspace_files.is_empty() {
                    acceptance
                        .get_or_insert_with(Vec::new)
                        .extend(workspace_checks(workspace_files, min_bytes));
                }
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
                            session_id: None,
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
                bind_home,
                json,
            } => {
                let (_management_layout, client, view) =
                    connect_for_task(layout, config_dir, &bot, &task).await?;
                let bot_ref = view.id.to_string();
                let observed_task = current_task(&client, &bot_ref, &task).await?;
                let version = expected_version.unwrap_or(observed_task.version);
                let placement = if observed_task.workspace_kind
                    == leveler_client_protocol::bot::BotWorkspaceKind::Project
                {
                    BotSessionPlacement::Project {
                        path: observed_task
                            .workspace
                            .clone()
                            .ok_or_else(|| anyhow::anyhow!("task has no project path"))?,
                    }
                } else {
                    BotSessionPlacement::Projectless
                };
                let session_id = if bind_home {
                    match send_bot(
                        &client,
                        BotRequest::OpenChat {
                            bot_ref: bot_ref.clone(),
                            session_id: None,
                            new_session: false,
                            placement,
                            request_id: Some(CommandId::generate()),
                        },
                    )
                    .await?
                    {
                        BotResponse::Chat { session_id, .. } => Some(session_id),
                        other => {
                            return Err(unwrap_bot(other)
                                .err()
                                .unwrap_or_else(|| anyhow::anyhow!("expected Bot home session")));
                        }
                    }
                } else {
                    None
                };
                let updated = unwrap_task(
                    send_bot(
                        &client,
                        BotRequest::TaskStart {
                            bot_ref,
                            task_id: BotTaskId::new(task.trim()),
                            expected_version: version,
                            session_id,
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
                let (client, view) = connect_management(layout, &bot).await?;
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
                            session_id: None,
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
                let (_management_layout, client, view) =
                    connect_for_task(layout, config_dir, &bot, &task).await?;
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
                            session_id: None,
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
            BotTaskCommand::Budget {
                bot,
                task,
                expected_version,
                max_duration_secs,
                max_model_requests,
                max_model_tokens,
                clear,
                json,
            } => {
                let (client, view) = connect_management(layout, &bot).await?;
                let bot_ref = view.id.to_string();
                let current = current_task(&client, &bot_ref, &task).await?;
                let version = expected_version.unwrap_or(current.version);
                let budget_changed = max_duration_secs.is_some()
                    || max_model_requests.is_some()
                    || max_model_tokens.is_some();
                anyhow::ensure!(
                    clear || budget_changed,
                    "provide at least one budget limit or --clear"
                );
                anyhow::ensure!(
                    !(clear && budget_changed),
                    "--clear cannot be combined with explicit budget limits"
                );
                let budget = if clear {
                    None
                } else {
                    Some(merge_group_budget(
                        current.group_budget,
                        max_duration_secs,
                        max_model_requests,
                        max_model_tokens,
                    ))
                };
                let updated = unwrap_task(
                    send_bot(
                        &client,
                        BotRequest::TaskBudgetUpdate {
                            bot_ref,
                            task_id: BotTaskId::new(task.trim()),
                            expected_version: version,
                            clear,
                            budget,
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
                let (client, view) = connect_management(layout, &bot).await?;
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
                let (client, view) = connect_management(layout, &bot).await?;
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
                let (client, view) = connect_management(layout, &bot).await?;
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
                required_tools,
                request_id,
                json,
            } => {
                let (_management_layout, client, view) =
                    connect_for_task(layout, config_dir, &bot, &task).await?;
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
                            request_id: Some(
                                request_id
                                    .map(CommandId::new)
                                    .unwrap_or_else(CommandId::generate),
                            ),
                            create: BotWorkerCreate {
                                task_id: BotTaskId::new(task.trim()),
                                title,
                                brief,
                                workspace: workspace_request,
                                model,
                                read_only,
                                timeout_secs,
                                required_tools,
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
                let (client, view) = connect_management(layout, &bot).await?;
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
                let (client, view) = connect_management(layout, &bot).await?;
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
                request_id,
                json,
            } => {
                let (_management_layout, client, view) =
                    connect_for_worker(layout, config_dir, &bot, &worker).await?;
                let worker = unwrap_worker(
                    send_bot(
                        &client,
                        BotRequest::WorkerContinue {
                            bot_ref: view.id.to_string(),
                            worker_id: BotWorkerId::new(worker.trim()),
                            request_id: Some(
                                request_id
                                    .map(CommandId::new)
                                    .unwrap_or_else(CommandId::generate),
                            ),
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
            BotWorkerCommand::Cancel {
                bot,
                worker,
                request_id,
                json,
            } => {
                let (_management_layout, client, view) =
                    connect_for_worker(layout, config_dir, &bot, &worker).await?;
                let worker = unwrap_worker(
                    send_bot(
                        &client,
                        BotRequest::WorkerCancel {
                            bot_ref: view.id.to_string(),
                            worker_id: BotWorkerId::new(worker.trim()),
                            request_id: Some(
                                request_id
                                    .map(CommandId::new)
                                    .unwrap_or_else(CommandId::generate),
                            ),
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
                let first_worker = workers.first().cloned().unwrap_or_default();
                let (_management_layout, client, view) =
                    connect_for_worker(layout, config_dir, &bot, &first_worker).await?;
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
                expected_version,
                json,
            } => {
                let (_management_layout, client, view) =
                    connect_for_worker(layout, config_dir, &bot, &worker).await?;
                let worker = unwrap_worker(
                    send_bot(
                        &client,
                        BotRequest::WorkerTakeover {
                            bot_ref: view.id.to_string(),
                            worker_id: BotWorkerId::new(worker.trim()),
                            release,
                            expected_version,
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
                expected_version,
                json,
            } => {
                let (_management_layout, client, view) =
                    connect_for_worker(layout, config_dir, &bot, &worker).await?;
                let worker = unwrap_worker(
                    send_bot(
                        &client,
                        BotRequest::WorkerDismiss {
                            bot_ref: view.id.to_string(),
                            worker_id: BotWorkerId::new(worker.trim()),
                            reason,
                            expected_version,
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
                expected_version,
                json,
            } => {
                let (_management_layout, client, view) =
                    connect_for_worker(layout, config_dir, &bot, &worker).await?;
                let worker = unwrap_worker(
                    send_bot(
                        &client,
                        BotRequest::WorkerCleanup {
                            bot_ref: view.id.to_string(),
                            worker_id: BotWorkerId::new(worker.trim()),
                            discard_changes,
                            expected_version,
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
                    connect_for_worker(layout, config_dir, &bot, &worker).await?;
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
                        placement: BotSessionPlacement::Default,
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
            BotCommand::Group { command } => run_group(&layout, config_dir.clone(), command).await,
            BotCommand::Task { command } => run_task(&layout, config_dir, command).await,
            BotCommand::Worker { command } => run_worker(&layout, config_dir, command).await,
            BotCommand::Automation { command } => {
                run_automation(&layout, config_dir, command).await
            }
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
                            bot.config
                                .default_workspace
                                .as_deref()
                                .unwrap_or("(no project)"),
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
                thinking,
                workspace,
                no_project,
                mode,
                request_id,
                json,
            } => {
                let thinking = parse_thinking_opt(thinking)?;
                let soul =
                    match soul_file {
                        Some(path) => Some(std::fs::read_to_string(&path).map_err(|error| {
                            anyhow::anyhow!("reading {}: {error}", path.display())
                        })?),
                        None => None,
                    };
                let default_workspace = if no_project {
                    None
                } else if let Some(path) = workspace {
                    Some(path.to_string_lossy().into_owned())
                } else {
                    layout
                        .primary_workspace()
                        .map(|path| path.to_string_lossy().into_owned())
                };
                let client = connect(&layout).await?;
                let request = BotRequest::Create {
                    request_id: Some(
                        request_id
                            .map(CommandId::new)
                            .unwrap_or_else(CommandId::generate),
                    ),
                    create: leveler_client_protocol::bot::BotCreate {
                        name,
                        description,
                        soul,
                        model: parse_model_opt(model)?,
                        thinking,
                        default_workspace,
                        permission_mode: mode_wire(mode),
                    },
                };
                let bot = unwrap_bot(send_bot(&client, request).await?)?;
                if json {
                    print_json(&bot)?;
                } else {
                    println!("{}", Line::heading("Created persistent Bot"));
                    let defaults =
                        configured_defaults(&layout, bot.config.default_workspace.as_deref());
                    print_bot(&bot, &defaults);
                }
                Ok(std::process::ExitCode::SUCCESS)
            }
            BotCommand::Show { bot, json } => {
                let (client, view) = connect_management(&layout, &bot).await?;
                if json {
                    print_json(&view)?;
                } else {
                    let defaults =
                        configured_defaults(&layout, view.config.default_workspace.as_deref());
                    print_bot(&view, &defaults);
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
                thinking,
                clear_thinking,
                workspace,
                clear_default_workspace,
                mode,
                expected_version,
                json,
            } => {
                if clear_model && model.is_some() {
                    anyhow::bail!("--clear-model cannot be combined with --model");
                }
                let requested_thinking = parse_thinking_opt(thinking)?;
                if clear_thinking && requested_thinking.is_some() {
                    anyhow::bail!("--clear-thinking cannot be combined with --thinking");
                }
                let (client, current) = connect_management(&layout, &bot).await?;
                let mut config = current.config.clone();
                config.model = if clear_model {
                    None
                } else if model.is_some() {
                    parse_model_opt(model)?
                } else {
                    config.model
                };
                let thinking_update =
                    apply_thinking_update(config.thinking, requested_thinking, clear_thinking)?;
                config.thinking = thinking_update.thinking;
                let default_workspace_change = if clear_default_workspace {
                    config.default_workspace = None;
                    BotDefaultWorkspaceChange::Clear
                } else if let Some(workspace) = workspace {
                    let path = workspace.to_string_lossy().into_owned();
                    config.default_workspace = Some(path.clone());
                    BotDefaultWorkspaceChange::Set { path }
                } else {
                    BotDefaultWorkspaceChange::Keep
                };
                if let Some(mode) = mode_wire(mode) {
                    config.permission_mode = mode;
                }
                let update = leveler_client_protocol::bot::BotUpdate {
                    name: name.unwrap_or(current.name),
                    description: description.unwrap_or(current.description),
                    config,
                    default_workspace_change,
                    clear_thinking: thinking_update.clear_thinking,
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
                    let defaults =
                        configured_defaults(&layout, updated.config.default_workspace.as_deref());
                    print_bot(&updated, &defaults);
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
                    let (client, current) = connect_management(&layout, &bot).await?;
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
            BotCommand::Chat {
                bot,
                new,
                session,
                project,
                no_project,
                managed_base,
            } => {
                if new && session.is_some() {
                    anyhow::bail!("--new cannot be combined with --session");
                }
                let explicit = placement_for_chat(project, no_project, managed_base)?;
                if let Some(session) = session {
                    if explicit.is_some() {
                        anyhow::bail!(
                            "--project/--no-project/--managed-base cannot be combined with an existing --session; an existing session keeps its durable execution context"
                        );
                    }
                    let session_id = SessionId::new(session);
                    let (tasks, identities) =
                        leveler_app::global_task_index::query_global_tasks_with_identities(
                            layout.home(),
                            true,
                        )
                        .await;
                    if !tasks.source_errors.is_empty() {
                        anyhow::bail!(
                            "some session stores could not be inspected; refusing to guess the owning runtime for session {session_id}"
                        );
                    }
                    let matches: Vec<_> = tasks
                        .tasks
                        .iter()
                        .filter(|task| {
                            task.id == session_id
                                && identities
                                    .get(&(task.source_id.clone(), task.id.clone()))
                                    .is_some_and(|kind| kind == "bot")
                        })
                        .collect();
                    let target = match matches.as_slice() {
                        [task] => task,
                        [] => anyhow::bail!(
                            "Bot session {session_id} was not found in any runtime store"
                        ),
                        _ => anyhow::bail!(
                            "Bot session {session_id} exists in multiple stores; specify the owning runtime connection"
                        ),
                    };
                    let (target_layout, client) = if let Some(workspace) = &target.primary_workspace
                    {
                        let path = canonical(workspace).ok_or_else(|| {
                            anyhow::anyhow!("session project {workspace} is unavailable")
                        })?;
                        let target_layout = Layout::resolve(path, config_dir.clone());
                        let client = connect(&target_layout).await?;
                        (target_layout, client)
                    } else {
                        let target_layout =
                            Layout::no_workspace(layout.home().clone(), config_dir.clone());
                        let client = connect(&target_layout).await?;
                        (target_layout, client)
                    };
                    let view = get_bot(&client, &bot).await?;
                    let response = send_bot(
                        &client,
                        BotRequest::OpenChat {
                            bot_ref: view.id.to_string(),
                            session_id: Some(session_id),
                            new_session: false,
                            placement: BotSessionPlacement::Default,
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
                    return crate::run_cmds::launch_tui_session(
                        &target_layout,
                        Arc::new(client),
                        session_id,
                        None,
                    )
                    .await;
                }
                let (target_layout, client, view) = match &explicit {
                    Some(placement) => {
                        let (target_layout, client) =
                            connect_for_placement(&layout, config_dir, placement).await?;
                        let view = get_bot(&client, &bot).await?;
                        (target_layout, client, view)
                    }
                    None => {
                        let current = connect(&layout).await?;
                        let view = get_bot(&current, &bot).await?;
                        let placement = match view.config.default_workspace.as_deref() {
                            Some(path) => {
                                let root = canonical(path).ok_or_else(|| anyhow::anyhow!("Bot default project {path} is unavailable; pass --project, --no-project or --managed-base"))?;
                                BotSessionPlacement::Project {
                                    path: root.to_string_lossy().into_owned(),
                                }
                            }
                            None => BotSessionPlacement::Projectless,
                        };
                        let (target_layout, client) =
                            connect_for_placement(&layout, config_dir, &placement).await?;
                        (target_layout, client, view)
                    }
                };
                let placement = match explicit {
                    Some(placement) => placement,
                    None => match view.config.default_workspace.as_deref() {
                        Some(path) => BotSessionPlacement::Project {
                            path: canonical(path)
                                .map(|root| root.to_string_lossy().into_owned())
                                .unwrap_or_else(|| path.to_owned()),
                        },
                        None => BotSessionPlacement::Projectless,
                    },
                };
                let response = send_bot(
                    &client,
                    BotRequest::OpenChat {
                        bot_ref: view.id.to_string(),
                        session_id: None,
                        new_session: new,
                        placement,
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
                let session_id = SessionId::new(session);
                let (target_layout, client) =
                    connect_for_session_id(&layout, config_dir, &session_id).await?;
                let view = get_bot(&client, &bot).await?;
                let response = send_bot(
                    &client,
                    BotRequest::OpenChat {
                        bot_ref: view.id.to_string(),
                        session_id: Some(session_id),
                        new_session: false,
                        placement: BotSessionPlacement::Default,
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
                let (client, view) = connect_management(&layout, &bot).await?;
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
                let (client, view) = connect_management(&layout, &bot).await?;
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
                let (client, view) = connect_management(&layout, &bot).await?;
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
                let (client, view) = connect_management(&layout, &bot).await?;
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
                let (client, view) = connect_management(&layout, &bot).await?;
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
                let (client, view) = connect_management(&layout, &bot).await?;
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
                let (client, view) = connect_management(&layout, &bot).await?;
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

    #[cfg(test)]
    mod thinking_update_tests {
        use super::*;

        fn model(provider: &str, name: &str) -> ModelRef {
            ModelRef::new(provider, name)
        }

        #[test]
        fn parse_thinking_uses_the_public_vocabulary_and_rejects_unknown_levels() {
            assert_eq!(parse_thinking_opt(None).unwrap(), None);
            assert_eq!(
                parse_thinking_opt(Some(" HIGH ".into())).unwrap(),
                Some(ThinkingLevel::High)
            );
            assert_eq!(
                parse_thinking_opt(Some("auto".into())).unwrap(),
                Some(ThinkingLevel::Auto)
            );
            assert_eq!(
                parse_thinking_opt(Some("off".into())).unwrap(),
                Some(ThinkingLevel::Off)
            );
            let error = parse_thinking_opt(Some("xhigh".into()))
                .unwrap_err()
                .to_string();
            assert!(error.contains("xhigh"), "{error}");
            let values = ThinkingLevel::values();
            assert!(error.contains(values.as_str()), "{error}");
        }

        #[test]
        fn update_thinking_keeps_omitted_values_and_separates_auto_from_inherit() {
            let kept = apply_thinking_update(Some(ThinkingLevel::Auto), None, false).unwrap();
            assert_eq!(
                kept.thinking,
                Some(ThinkingLevel::Auto),
                "omitting --thinking keeps an explicit auto override"
            );
            assert!(
                !kept.clear_thinking,
                "omitting --thinking never clears the saved override"
            );
            let cleared = apply_thinking_update(Some(ThinkingLevel::Auto), None, true).unwrap();
            assert_eq!(
                cleared.thinking, None,
                "--clear-thinking restores inheritance even from auto"
            );
            assert!(
                cleared.clear_thinking,
                "--clear-thinking must reach the wire as clear_thinking=true"
            );
            let auto = apply_thinking_update(None, Some(ThinkingLevel::Auto), false).unwrap();
            assert_eq!(
                auto.thinking,
                Some(ThinkingLevel::Auto),
                "explicit auto is distinct from inherited None"
            );
            assert!(!auto.clear_thinking);
            let off =
                apply_thinking_update(Some(ThinkingLevel::High), Some(ThinkingLevel::Off), false)
                    .unwrap();
            assert_eq!(off.thinking, Some(ThinkingLevel::Off));
            assert!(!off.clear_thinking);
            let error =
                apply_thinking_update(Some(ThinkingLevel::High), Some(ThinkingLevel::Low), true)
                    .unwrap_err()
                    .to_string();
            assert!(error.contains("--clear-thinking"), "{error}");
            assert!(error.contains("--thinking"), "{error}");
        }

        #[test]
        fn show_describes_config_source_and_the_determinable_effective_model() {
            let explicit = model("mock", "m");
            let default = model("other", "d");
            let first = model("aaa", "first");
            let configured =
                effective_default_model(Some(default.clone()), &[first.clone(), default.clone()]);
            assert_eq!(
                configured.resolved(),
                Some(&default),
                "a resolvable configured default wins over the first model"
            );
            let fallback = effective_default_model(
                Some(model("missing", "gone")),
                std::slice::from_ref(&first),
            );
            assert_eq!(
                fallback.resolved(),
                Some(&first),
                "an unresolvable configured default falls back to the first model"
            );
            let unknown = effective_default_model(None, &[]);
            assert_eq!(
                unknown.resolved(),
                None,
                "no configured model means the effective model is unknown"
            );
            assert_eq!(
                describe_model(Some(&explicit), &DefaultModel::Configured(default.clone())),
                "mock/m (Bot override; effective: mock/m)"
            );
            assert_eq!(
                describe_model(None, &DefaultModel::Configured(default.clone())),
                "(inherited; configured default: other/d; effective: other/d)"
            );
            assert_eq!(
                describe_model(None, &DefaultModel::FirstConfigured(first.clone())),
                "(inherited; no configured default; first configured model: aaa/first; effective: aaa/first)"
            );
            assert_eq!(
                describe_model(None, &DefaultModel::Unknown),
                "(inherited; effective model unknown: no configured model)"
            );
            assert_eq!(
                describe_thinking(
                    Some(ThinkingLevel::Auto),
                    Some(&explicit),
                    Some(ThinkingLevel::Low)
                ),
                "auto (Bot override)",
                "explicit auto must not read as inherited"
            );
            assert_eq!(
                describe_thinking(None, Some(&explicit), Some(ThinkingLevel::Auto)),
                "(inherited; configured default: auto)",
                "inherited auto must not read as an explicit override"
            );
            assert_eq!(
                describe_thinking(None, Some(&explicit), None),
                "(inherited; configured default unknown for mock/m)"
            );
            assert_eq!(
                describe_thinking(None, None, None),
                "(inherited; configured default unknown: no configured model)"
            );
        }

        fn write_test_model(
            config_dir: &std::path::Path,
            provider: &str,
            id: &str,
            thinking: Option<&str>,
        ) {
            std::fs::create_dir_all(config_dir.join("providers")).unwrap();
            std::fs::create_dir_all(config_dir.join("models")).unwrap();
            std::fs::write(
                config_dir
                    .join("providers")
                    .join(format!("{provider}.yaml")),
                format!("id: {provider}\nprotocol: openai_chat\nbase_url: http://127.0.0.1:9\n"),
            )
            .unwrap();
            let thinking_line = thinking
                .map(|level| format!("thinking: {level}\n"))
                .unwrap_or_default();
            std::fs::write(
                config_dir
                    .join("models")
                    .join(format!("{provider}-{id}.yaml")),
                format!(
                    r#"
id: {id}
provider: {provider}
model_id: {provider}-{id}
protocol: openai_chat
{thinking_line}capabilities: {{ streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: false }}
limits: {{ context_window: 131072, reliable_context: 65536, max_output_tokens: 1024, max_tool_schema_bytes: 8192, max_parallel_tool_calls: 1 }}
compatibility: {{ synthesize_tool_call_ids: true, drop_unsupported_fields: true }}
"#
                ),
            )
            .unwrap();
        }

        fn project_defaults_fixture() -> (
            tempfile::TempDir,
            std::path::PathBuf,
            std::path::PathBuf,
            std::sync::Arc<leveler_app::ConfigManager>,
            ModelRef,
            ModelRef,
        ) {
            let temp = tempfile::tempdir().unwrap();
            let project = temp.path().join("project");
            std::fs::create_dir_all(&project).unwrap();
            let config_dir = temp.path().join("configs");
            write_test_model(&config_dir, "a09", "a", Some("high"));
            write_test_model(&config_dir, "a09", "b", Some("low"));
            let global_file = temp.path().join("config.toml");
            std::fs::write(&global_file, "default_model = \"a09/a\"\n").unwrap();
            let layout = Layout::from_parts(
                project.clone(),
                config_dir.clone(),
                temp.path().join("state"),
            );
            let manager =
                leveler_app::ConfigManager::load_with_global_file(layout, &global_file).unwrap();
            (
                temp,
                project,
                config_dir,
                manager,
                model("a09", "a"),
                model("a09", "b"),
            )
        }

        #[test]
        fn project_default_override_wins_for_bot_effective_model_and_thinking() {
            let (_temp, project, _config_dir, manager, a, b) = project_defaults_fixture();
            let snapshot = manager.snapshot();
            let project_text = project.to_string_lossy().into_owned();

            let no_override = configured_defaults_from_snapshot(&snapshot, Some(&project_text));
            assert_eq!(
                no_override.default_model.resolved(),
                Some(&a),
                "a project without a model override uses the ordinary host default"
            );

            std::fs::create_dir_all(project.join(".leveler")).unwrap();
            std::fs::write(project.join(".leveler/config.yaml"), "model: \"a09/b\"\n").unwrap();
            let overridden = configured_defaults_from_snapshot(&snapshot, Some(&project_text));
            assert_eq!(
                overridden.default_model.resolved(),
                Some(&b),
                "the Bot default project's model is the effective inherited model"
            );
            assert_eq!(
                describe_model(None, &overridden.default_model),
                "(inherited; project default: a09/b; effective: a09/b)"
            );
            assert_eq!(
                describe_thinking(
                    None,
                    Some(&b),
                    overridden
                        .thinking
                        .get(&("a09".to_owned(), "b".to_owned()))
                        .copied()
                ),
                "(inherited; configured default: low)",
                "inherited Thinking follows the project model's profile"
            );
            assert_eq!(
                describe_model(Some(&a), &overridden.default_model),
                "a09/a (Bot override; effective: a09/a)",
                "an explicit Bot model is never rewritten by the project default"
            );
        }

        #[test]
        fn invalid_or_inaccessible_project_default_is_unavailable_not_global() {
            let (temp, project, _config_dir, manager, a, _b) = project_defaults_fixture();
            let snapshot = manager.snapshot();
            let project_text = project.to_string_lossy().into_owned();
            std::fs::create_dir_all(project.join(".leveler")).unwrap();

            for (yaml, expected) in [
                (
                    "model: \"not-a-model-reference\"\n",
                    "not a valid model reference",
                ),
                (
                    "model: \"a09/missing\"\n",
                    "not configured in this environment",
                ),
                ("model: [unclosed\n", "invalid"),
            ] {
                std::fs::write(project.join(".leveler/config.yaml"), yaml).unwrap();
                let defaults = configured_defaults_from_snapshot(&snapshot, Some(&project_text));
                assert_eq!(
                    defaults.default_model.resolved(),
                    None,
                    "an unusable project default must not resolve to a model: {yaml}"
                );
                let reason = match &defaults.default_model {
                    DefaultModel::Unavailable(error) => error.clone(),
                    other => panic!(
                        "expected unavailable for {yaml}, got {}",
                        describe_model(None, other)
                    ),
                };
                assert!(reason.contains(expected), "{reason}");
                let shown = describe_model(None, &defaults.default_model);
                assert!(
                    shown.contains("unavailable") && !shown.contains("a09/a"),
                    "the global default must not silently replace the project default: {shown}"
                );
                assert_eq!(
                    describe_model(Some(&a), &defaults.default_model),
                    "a09/a (Bot override; effective: a09/a)"
                );
            }

            let missing = temp.path().join("missing-project");
            let missing_text = missing.to_string_lossy().into_owned();
            let inaccessible = configured_defaults_from_snapshot(&snapshot, Some(&missing_text));
            assert_eq!(inaccessible.default_model.resolved(), None);
            assert!(
                matches!(&inaccessible.default_model, DefaultModel::Unavailable(error) if error.contains("not accessible")),
                "{}",
                describe_model(None, &inaccessible.default_model)
            );
        }
    }
}
