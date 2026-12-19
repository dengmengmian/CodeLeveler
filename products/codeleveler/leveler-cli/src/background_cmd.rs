//! `leveler background ...`: read and stop this repository's live background
//! tasks.
//!
//! Runtime-scoped tasks use the runtime protocol. Persistent/session services
//! use their stable execution owner directly, including while no runtime is
//! online. The CLI never signals a process itself.
//!
//! This exists because a handover already names its blockers in the terminal
//! it is waiting in; a user must be able to act on that list from a second
//! shell without opening the interactive UI.

use leveler_project::Layout;

use crate::cli::{BackgroundCommand, BackgroundJournalCommand};

#[derive(serde::Serialize)]
struct InventoryEntry {
    task_id: String,
    program: String,
    args: Vec<String>,
    status: &'static str,
    owner: &'static str,
    elapsed_ms: u64,
    session_id: Option<leveler_core::SessionId>,
}

#[allow(unused_variables)]
pub async fn cmd_background(
    layout: Layout,
    command: BackgroundCommand,
) -> anyhow::Result<std::process::ExitCode> {
    // A confined agent command resolves LEVELER_HOME to an isolated sandbox
    // home. Reporting that empty home as "no background tasks" / "no pending
    // write reservations" would present the absence of host state as a fact
    // about the host; refuse instead of inventing an empty inventory.
    if std::env::var_os("LEVELER_SANDBOX_HOME").is_some() {
        anyhow::bail!(
            "this command is running inside a confined sandbox home: the host runtime's \
             background tasks and write reservations are not visible from here; run \
             `leveler background ...` from the operator's own terminal"
        );
    }
    #[cfg(any(unix, windows))]
    {
        run(layout, command).await
    }
    #[cfg(not(any(unix, windows)))]
    {
        eprintln!(
            "background tasks are managed through the local runtime; \
             this platform has no local socket transport"
        );
        Ok(std::process::ExitCode::from(1))
    }
}

#[cfg(any(unix, windows))]
async fn run(layout: Layout, command: BackgroundCommand) -> anyhow::Result<std::process::ExitCode> {
    use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient};
    use leveler_execution::BackgroundTaskStatus;
    use leveler_execution::execution_host::{ExecutionHostClient, HostRecords};

    // The journal is the runtime's own durable state, not the host's: it must be
    // readable while nothing else is running, which is exactly when it matters.
    if let BackgroundCommand::Journal { command } = &command {
        return journal_command(&layout, command).await;
    }

    let socket = layout.socket_path();
    let client = leveler_runtime_host::probe_default_runtime(&socket).await?;
    let blockers = match client.as_ref() {
        Some(client) => {
            leveler_local_transport::LocalRuntimeService::runtime_info(client)
                .await
                .map_err(|error| anyhow::anyhow!("could not read runtime status: {error}"))?
                .health
                .blockers
        }
        None => Vec::new(),
    };
    // A reported runtime blocker is owned by that runtime. An unrelated host's
    // upgrade failure must not prevent users from inspecting or stopping it.
    let runtime_task = match &command {
        BackgroundCommand::Logs { task_id } | BackgroundCommand::Stop { task_id } => {
            blockers.iter().find(|blocker| blocker.task_id == *task_id)
        }
        BackgroundCommand::List { .. } | BackgroundCommand::Journal { .. } => None,
    };
    match (&command, runtime_task) {
        // A hosted task's blocker is inventory, not a log carrier: the host
        // list deliberately omits retained output, so this branch would report
        // `(no output captured)` for a task whose host record has it. Read the
        // hosted record below instead. Runtime-scoped tasks keep the fast path.
        (BackgroundCommand::Logs { task_id }, Some(blocker)) if !task_id.starts_with("host-") => {
            print_log(task_id, &blocker.log_tail);
            return Ok(std::process::ExitCode::SUCCESS);
        }
        (BackgroundCommand::Stop { task_id }, Some(blocker)) => {
            let Some(session_id) = blocker.session_id.clone() else {
                anyhow::bail!(
                    "background task `{task_id}` is not owned by a session and cannot be stopped \
                     from a client"
                );
            };
            client
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("task runtime is offline"))?
                .send(ClientCommand::CancelBackgroundTask {
                    session_id,
                    task_id: task_id.clone(),
                })
                .await
                .map_err(|error| anyhow::anyhow!("stop request refused: {error}"))?;
            println!("stop requested for {task_id}");
            return Ok(std::process::ExitCode::SUCCESS);
        }
        _ => {}
    }
    let config = leveler_app::execution_host_config(&layout)?;
    let probed = ExecutionHostClient::probe(&config)
        .await
        .map_err(anyhow::Error::msg)?;
    if let Some(recovery) = probed.recovery.as_ref()
        && !recovery.is_empty()
    {
        eprintln!(
            "recovered {} background task(s) and {} unresolved spawn intent(s) from a lost \
             execution host; see `leveler background list` and `leveler background journal list`",
            recovery.tasks.len(),
            recovery.unresolved_intents.len()
        );
    }
    // With no live host the archive is still the durable inventory: recovery
    // made those records terminal, and hiding them would tell the user their
    // lost task never existed.
    let hosted = match probed.client.as_ref() {
        Some(host) => host.list().await.map_err(anyhow::Error::msg)?,
        None => HostRecords::read(&config.state_dir)
            .map_err(anyhow::Error::msg)?
            .tasks()
            .to_vec(),
    };

    match command {
        BackgroundCommand::List { json } => {
            let mut inventory = blockers
                .iter()
                .map(|task| InventoryEntry {
                    task_id: task.task_id.clone(),
                    program: task.program.clone(),
                    args: task.args.clone(),
                    status: "running",
                    owner: "runtime",
                    elapsed_ms: task.elapsed_ms,
                    session_id: task.session_id.clone(),
                })
                .collect::<Vec<_>>();
            inventory.extend(hosted.iter().map(|task| {
                let snapshot = &task.snapshot;
                // The runtime generation owns goal work even though the
                // Execution Host carries the process. Naming the host as the
                // owner hid exactly which generation a lost task belonged to.
                let owner = match task.lifetime {
                    leveler_execution::BackgroundTaskLifetime::Goal => "runtime",
                    _ => "execution-host",
                };
                // An owner-lost task still has a running process, but the
                // generation that admitted it can never receive the result.
                // "running" would claim an owner that cannot act on it.
                let owner_lost = task.is_live() && task.owner_loss.is_some();
                InventoryEntry {
                    task_id: snapshot.id.clone(),
                    program: snapshot.program.clone(),
                    args: snapshot.args.clone(),
                    status: if owner_lost {
                        "lost"
                    } else {
                        match snapshot.status {
                            BackgroundTaskStatus::Running => "running",
                            BackgroundTaskStatus::Killing => "killing",
                            BackgroundTaskStatus::Exited => "exited",
                            BackgroundTaskStatus::Killed => "killed",
                            BackgroundTaskStatus::Unknown => "unknown",
                        }
                    },
                    owner,
                    // A LIVE task whose owner is gone stops its clock at the
                    // proven loss. Once the host proves an exit, its own
                    // measured lifetime is the real duration.
                    elapsed_ms: if owner_lost {
                        task.owner_loss
                            .as_ref()
                            .map(|loss| loss.observed_at_ms.saturating_sub(task.started_at_ms))
                            .unwrap_or(snapshot.duration_ms)
                    } else {
                        snapshot.duration_ms
                    },
                    session_id: snapshot
                        .owner_scope
                        .clone()
                        .map(leveler_core::SessionId::new),
                }
            }));
            if json {
                println!("{}", serde_json::to_string_pretty(&inventory)?);
            } else if inventory.is_empty() {
                println!("no background tasks");
            } else {
                for task in &inventory {
                    println!(
                        "{}  {}  {}  {}  {}",
                        task.task_id,
                        task.status,
                        task.owner,
                        crate::run_cmds::blocker_command_line(&task.program, &task.args),
                        crate::run_cmds::format_task_age(task.elapsed_ms),
                    );
                }
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        BackgroundCommand::Logs { task_id } => {
            if let Some(task) = hosted.iter().find(|task| task.snapshot.id == task_id) {
                let log = match probed.client.as_ref() {
                    Some(host) => {
                        let owner =
                            task.snapshot.owner_scope.as_deref().ok_or_else(|| {
                                anyhow::anyhow!("hosted task has no session owner")
                            })?;
                        host.get_owned(&task_id, owner)
                            .await
                            .map_err(anyhow::Error::msg)?
                            .log
                    }
                    // The host is gone; its durable record keeps the retained
                    // output, which is the only copy left.
                    None => task.snapshot.log.clone(),
                };
                print_log(&task_id, &log);
                return Ok(std::process::ExitCode::SUCCESS);
            }
            anyhow::bail!("no background task `{task_id}`");
        }
        BackgroundCommand::Stop { task_id } => {
            if let Some(task) = hosted.iter().find(|task| task.snapshot.id == task_id) {
                if !task.is_live() {
                    // Terminal means the process is over or control was lost.
                    // Saying "stop requested" here would fake a signal.
                    println!(
                        "{task_id} is already {}; nothing to stop",
                        match task.snapshot.status {
                            BackgroundTaskStatus::Exited => "exited",
                            BackgroundTaskStatus::Killed => "killed",
                            BackgroundTaskStatus::Unknown => "unobserved (control lost)",
                            BackgroundTaskStatus::Running | BackgroundTaskStatus::Killing => {
                                unreachable!("a live task is not terminal")
                            }
                        }
                    );
                    return Ok(std::process::ExitCode::SUCCESS);
                }
                let owner = task
                    .snapshot
                    .owner_scope
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("hosted task has no session owner"))?;
                probed
                    .client
                    .as_ref()
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "no execution host is running; `{task_id}` cannot be signalled from here"
                        )
                    })?
                    .kill_owned(&task_id, owner)
                    .await
                    .map_err(anyhow::Error::msg)?;
                println!("stop requested for {task_id}");
                return Ok(std::process::ExitCode::SUCCESS);
            }
            anyhow::bail!("no background task `{task_id}`");
        }
        BackgroundCommand::Journal { .. } => {
            unreachable!("the journal is read before runtime discovery")
        }
    }
}

/// How the execution host's liveness reads right now.
enum HostLiveness {
    Live,
    Absent,
    Unknown(String),
}

/// Why a pending reservation must not be released, or `None` when the host
/// provably never admitted it and it may be released.
///
/// The bar is deliberately high: releasing a write reservation is an authority
/// decision, so every path that could still own a process refuses.
fn release_blocker(
    host: &HostLiveness,
    records: &leveler_execution::execution_host::HostRecords,
    task_id: &str,
) -> Option<String> {
    match host {
        HostLiveness::Live
            if records
                .task(task_id)
                .is_some_and(|task| task.process_may_still_exist()) =>
        {
            Some(
                "the host that admitted this task was lost and its process may still be running"
                    .into(),
            )
        }
        HostLiveness::Live => {
            Some("a live execution host owns this task; its exit settles it".into())
        }
        HostLiveness::Unknown(error) => {
            Some(format!("the execution host's state is unknown: {error}"))
        }
        HostLiveness::Absent => {
            if records.has_unresolved_intent(task_id) {
                Some(
                    "the host recorded a spawn intent for this task and never proved whether it \
                     launched"
                        .into(),
                )
            } else if records
                .task(task_id)
                .is_some_and(|task| task.process_may_still_exist())
            {
                Some("the host was lost and this task's process may still be running".into())
            } else if records.intents_outstanding() {
                Some("a spawn intent is unresolved: this task may have been launched".into())
            } else if records.has_task(task_id) {
                Some("the host admitted this task and never reported its exit".into())
            } else {
                None
            }
        }
    }
}

async fn journal_command(
    layout: &Layout,
    command: &BackgroundJournalCommand,
) -> anyhow::Result<std::process::ExitCode> {
    use leveler_execution::execution_host::{ExecutionHostClient, HostRecords};
    use leveler_execution::host_settlement::SettlementJournal;

    let config = leveler_app::execution_host_config(layout)?;
    let journal = SettlementJournal::open(&config.semantic_dir()).map_err(anyhow::Error::msg)?;
    let host = match ExecutionHostClient::probe(&config).await {
        Ok(probed) if probed.client.is_some() => HostLiveness::Live,
        Ok(_) => HostLiveness::Absent,
        Err(error) => HostLiveness::Unknown(error),
    };
    // Read after the probe: recovery may have archived an intent or converged a
    // task, and this report must describe the records a decision would use.
    let records = HostRecords::read(&config.state_dir).map_err(anyhow::Error::msg)?;
    let corrupt = journal.corrupt_records();

    match command {
        BackgroundJournalCommand::List { json } => {
            let pending = journal.pending();
            let pending_error = pending.as_ref().err().cloned();
            let pending = pending.unwrap_or_default();
            if pending_error.is_some() && corrupt.is_empty() {
                return Err(anyhow::anyhow!(pending_error.unwrap_or_default()));
            }
            let entries = pending
                .iter()
                .map(|record| {
                    let blocker = release_blocker(&host, &records, &record.task_id);
                    (record, blocker)
                })
                .collect::<Vec<_>>();
            if *json {
                let mut rows = entries
                    .iter()
                    .map(|(record, blocker)| {
                        serde_json::json!({
                            "task_id": record.task_id,
                            "owner": record.owner,
                            "writer": record.writer,
                            "has_baseline": record.baseline.is_some(),
                            "admitted_by_host": records.has_task(&record.task_id),
                            "releasable": blocker.is_none(),
                            "blocker": blocker,
                        })
                    })
                    .collect::<Vec<_>>();
                // Corrupt records are part of the same inventory: they are
                // exactly why a write may be failing closed.
                for record in &corrupt {
                    rows.push(serde_json::json!({
                        "task_id": null,
                        "path": record.path,
                        "corrupt": true,
                        "error": record.error,
                        "releasable": false,
                        "blocker": "unreadable reservation; quarantine it only after confirming its process is gone",
                    }));
                }
                println!("{}", serde_json::to_string_pretty(&rows)?);
                return Ok(std::process::ExitCode::SUCCESS);
            }
            if entries.is_empty() && corrupt.is_empty() {
                println!("no pending write reservations");
                return Ok(std::process::ExitCode::SUCCESS);
            }
            if let Some(error) = &pending_error {
                eprintln!("the semantic journal is unreadable: {error}");
            }
            for (record, blocker) in entries {
                match blocker {
                    None => println!(
                        "{}  owner={} writer={} host=absent admitted=no releasable=yes",
                        record.task_id, record.owner, record.writer
                    ),
                    Some(reason) => println!(
                        "{}  owner={} writer={} releasable=no ({reason})",
                        record.task_id, record.owner, record.writer
                    ),
                }
            }
            for record in &corrupt {
                println!(
                    "{}  corrupt releasable=no ({}); after confirming its process is gone, run \
                     `leveler background journal quarantine {}`",
                    record.path.display(),
                    record.error,
                    record.path.display()
                );
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        BackgroundJournalCommand::Abandon { task_id } => {
            match journal.read(task_id) {
                Ok(record) if record.settlement.is_some() => {
                    anyhow::bail!("reservation {task_id} is already settled")
                }
                Ok(_) => {}
                Err(error) => anyhow::bail!("no such write reservation: {error}"),
            }
            if let Some(reason) = release_blocker(&host, &records, task_id) {
                anyhow::bail!("refusing to release {task_id}: {reason}");
            }
            journal
                .abandon_prepared(task_id)
                .map_err(anyhow::Error::msg)?;
            println!("released write reservation {task_id}");
            Ok(std::process::ExitCode::SUCCESS)
        }
        BackgroundJournalCommand::Quarantine { path } => {
            let semantic = config.semantic_dir();
            let canonical_semantic = semantic.canonicalize().unwrap_or_else(|_| semantic.clone());
            let target = path
                .canonicalize()
                .map_err(|error| anyhow::anyhow!("{}: {error}", path.display()))?;
            if target.parent() != Some(canonical_semantic.as_path())
                || target.extension().and_then(|extension| extension.to_str()) != Some("json")
            {
                anyhow::bail!(
                    "refusing to quarantine {}: it is not a semantic journal record in {}",
                    path.display(),
                    canonical_semantic.display()
                );
            }
            let corrupt_record = corrupt.iter().find(|record| {
                record
                    .path
                    .canonicalize()
                    .is_ok_and(|record_path| record_path == target)
            });
            if corrupt_record.is_none() {
                anyhow::bail!(
                    "{} is not a corrupt reservation record; a readable record is released with \
                     `leveler background journal abandon <task-id>`",
                    path.display()
                );
            }
            let quarantine = semantic.with_file_name("settlement-quarantine");
            std::fs::create_dir_all(&quarantine)?;
            let file_name = target
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("reservation.json");
            let destination =
                quarantine.join(format!("{}-{file_name}", leveler_core::new_uuid_string()));
            std::fs::rename(&target, &destination)?;
            println!(
                "quarantined corrupt reservation record\n  from: {}\n  to:   {}",
                target.display(),
                destination.display()
            );
            println!("the raw record was preserved; nothing was deleted");
            Ok(std::process::ExitCode::SUCCESS)
        }
    }
}

fn print_log(task_id: &str, log: &str) {
    if log.trim().is_empty() {
        println!("(no output captured for {task_id})");
    } else {
        print!("{log}");
        if !log.ends_with('\n') {
            println!();
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use leveler_client_protocol::{
        ClientCommand, ClientError, InteractiveRuntimeClient, RuntimeEvent, RuntimeHealth,
        RuntimeInfo, UiBackgroundTaskBlocker, UiSessionSnapshot,
    };
    use leveler_local_transport::{CreateSessionRequest, LocalRuntimeService, SessionBootstrap};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, Mutex};
    use tokio::sync::broadcast;

    struct Runtime {
        commands: Mutex<Vec<ClientCommand>>,
        events: broadcast::Sender<RuntimeEvent>,
    }

    #[async_trait::async_trait]
    impl InteractiveRuntimeClient for Runtime {
        async fn send(&self, command: ClientCommand) -> Result<(), ClientError> {
            self.commands.lock().unwrap().push(command);
            Ok(())
        }
        fn subscribe(&self) -> broadcast::Receiver<RuntimeEvent> {
            self.events.subscribe()
        }
        async fn snapshot(
            &self,
            _: &leveler_core::SessionId,
        ) -> Result<UiSessionSnapshot, ClientError> {
            Err(ClientError::Runtime("not exercised".into()))
        }
    }

    #[async_trait::async_trait]
    impl LocalRuntimeService for Runtime {
        async fn create_session(
            &self,
            _: CreateSessionRequest,
        ) -> Result<SessionBootstrap, ClientError> {
            Err(ClientError::Runtime("not exercised".into()))
        }
        async fn runtime_info(&self) -> Result<RuntimeInfo, ClientError> {
            Ok(RuntimeInfo {
                runtime_id: leveler_core::RuntimeId::new("runtime"),
                version: "old-runtime".into(),
                build: leveler_core::BuildIdentity::current(),
                protocol: None,
                capabilities: Vec::new(),
                config_fingerprint: None,
                pid: std::process::id(),
                idle_eviction: None,
                health: RuntimeHealth {
                    background_tasks_unknown: false,
                    active_background_tasks: 1,
                    blockers: vec![UiBackgroundTaskBlocker {
                        task_id: "bg-1".into(),
                        program: "make".into(),
                        args: vec!["up".into()],
                        elapsed_ms: 1000,
                        session_id: Some(leveler_core::SessionId::new("owner")),
                        log_tail: "runtime output\n".into(),
                    }],
                    ..Default::default()
                },
            })
        }
    }

    async fn with_incompatible_host(
        major: u32,
        command: BackgroundCommand,
    ) -> (anyhow::Result<std::process::ExitCode>, Vec<ClientCommand>) {
        // Keep Unix socket paths short even on macOS's long temporary root.
        let tmp = tempfile::Builder::new()
            .prefix("bg-")
            .tempdir_in("/tmp")
            .unwrap();
        let layout = Layout::from_parts(
            tmp.path().join("repo"),
            tmp.path().join("config"),
            tmp.path().join("state"),
        );
        let host_dir = layout.state_dir.join("execution-host");
        std::fs::create_dir_all(&host_dir).unwrap();
        std::fs::set_permissions(&host_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let ready = host_dir.join("ready.json");
        let metadata = serde_json::json!({
            "address": "127.0.0.1:1", "token": "test", "instance": "old-host",
            "pid": std::process::id(), "repo": layout.require_workspace().unwrap(),
            "major": major, "minor": 0, "capabilities": []
        });
        std::fs::write(&ready, serde_json::to_vec(&metadata).unwrap()).unwrap();
        std::fs::set_permissions(&ready, std::fs::Permissions::from_mode(0o600)).unwrap();
        let runtime = Arc::new(Runtime {
            commands: Mutex::new(Vec::new()),
            events: broadcast::channel(16).0,
        });
        let server =
            leveler_local_transport::LocalSocketServer::bind(layout.socket_path(), runtime.clone())
                .await
                .unwrap();
        let shutdown = tokio_util::sync::CancellationToken::new();
        let task = tokio::spawn(server.serve(shutdown.clone()));
        let result = run(layout, command).await;
        shutdown.cancel();
        task.await.unwrap().unwrap();
        assert_eq!(
            std::fs::read(&ready).unwrap(),
            serde_json::to_vec(&metadata).unwrap(),
            "old host metadata must be preserved"
        );
        let commands = runtime.commands.lock().unwrap().clone();
        (result, commands)
    }

    #[tokio::test]
    async fn runtime_logs_ignore_unrelated_incompatible_host() {
        let (result, commands) = with_incompatible_host(
            1,
            BackgroundCommand::Logs {
                task_id: "bg-1".into(),
            },
        )
        .await;
        assert_eq!(result.unwrap(), std::process::ExitCode::SUCCESS);
        assert!(commands.is_empty());
    }

    #[tokio::test]
    async fn runtime_stop_reaches_owner_despite_incompatible_host() {
        let (result, commands) = with_incompatible_host(
            1,
            BackgroundCommand::Stop {
                task_id: "bg-1".into(),
            },
        )
        .await;
        assert_eq!(result.unwrap(), std::process::ExitCode::SUCCESS);
        assert!(
            matches!(commands.as_slice(), [ClientCommand::CancelBackgroundTask { session_id, task_id }] if session_id.as_str() == "owner" && task_id == "bg-1")
        );
    }

    #[tokio::test]
    async fn host_inventory_errors_remain_explicit() {
        // A legacy host is controllable only when it advertises the control-plane
        // capabilities, and a host from a major this build does not know is not
        // controllable at all. Both must fail explicitly, naming the real cause,
        // rather than reporting an empty inventory.
        for (major, expected) in [
            (1u32, "missing capability process.spawn"),
            (99u32, "protocol major 99 is incompatible with 2"),
        ] {
            for command in [
                BackgroundCommand::List { json: true },
                BackgroundCommand::Logs {
                    task_id: "host-task".into(),
                },
                BackgroundCommand::Stop {
                    task_id: "host-task".into(),
                },
            ] {
                let (result, commands) = with_incompatible_host(major, command).await;
                assert!(
                    result.unwrap_err().to_string().contains(expected),
                    "major {major} must fail explicitly"
                );
                assert!(commands.is_empty());
            }
        }
    }

    fn journal_layout(
        root: &std::path::Path,
    ) -> (
        Layout,
        leveler_execution::execution_host::ExecutionHostConfig,
    ) {
        let layout = Layout::from_parts(root.join("repo"), root.join("config"), root.join("state"));
        std::fs::create_dir_all(layout.require_workspace().unwrap()).unwrap();
        let config = leveler_app::execution_host_config(&layout).unwrap();
        std::fs::create_dir_all(&config.state_dir).unwrap();
        (layout, config)
    }

    /// A reservation whose spawn the host never admitted owns no process, so an
    /// operator can release it while nothing is running.
    #[tokio::test]
    async fn journal_releases_a_reservation_the_host_never_admitted() {
        let tmp = tempfile::Builder::new()
            .prefix("bg-")
            .tempdir_in("/tmp")
            .unwrap();
        let (layout, config) = journal_layout(tmp.path());
        let journal =
            leveler_execution::host_settlement::SettlementJournal::open(&config.semantic_dir())
                .unwrap();
        journal
            .prepare("host-orphan", "owner", "parent", None)
            .await
            .unwrap();
        let listed = run(
            layout.clone(),
            BackgroundCommand::Journal {
                command: BackgroundJournalCommand::List { json: true },
            },
        )
        .await;
        assert_eq!(listed.unwrap(), std::process::ExitCode::SUCCESS);
        let released = run(
            layout.clone(),
            BackgroundCommand::Journal {
                command: BackgroundJournalCommand::Abandon {
                    task_id: "host-orphan".into(),
                },
            },
        )
        .await;
        assert_eq!(released.unwrap(), std::process::ExitCode::SUCCESS);
        assert!(journal.pending().unwrap().is_empty());
    }

    /// An unresolved spawn intent is ownership: releasing the reservation would
    /// drop a write reservation for a task the host may have launched.
    #[tokio::test]
    async fn journal_refuses_a_reservation_that_may_still_own_a_process() {
        let tmp = tempfile::Builder::new()
            .prefix("bg-")
            .tempdir_in("/tmp")
            .unwrap();
        let (layout, config) = journal_layout(tmp.path());
        let journal =
            leveler_execution::host_settlement::SettlementJournal::open(&config.semantic_dir())
                .unwrap();
        journal
            .prepare("host-uncertain", "owner", "parent", None)
            .await
            .unwrap();
        std::fs::write(
            config.state_dir.join("intents.json"),
            br#"[{"id":"host-uncertain","owner":"owner","program":"sh","args":[],"cwd":"/tmp","started_at_ms":0}]"#,
        )
        .unwrap();
        let refused = run(
            layout,
            BackgroundCommand::Journal {
                command: BackgroundJournalCommand::Abandon {
                    task_id: "host-uncertain".into(),
                },
            },
        )
        .await;
        let error = refused.expect_err("an uncertain reservation must not be released");
        assert!(error.to_string().contains("refusing to release"), "{error}");
        assert_eq!(journal.pending().unwrap().len(), 1);
    }

    /// A corrupt record keeps the journal unreadable, so writes fail closed.
    /// `list` must still surface it, and `quarantine` must move it aside
    /// without deleting the evidence.
    #[tokio::test]
    async fn journal_lists_and_quarantines_a_corrupt_record() {
        let tmp = tempfile::Builder::new()
            .prefix("bg-")
            .tempdir_in("/tmp")
            .unwrap();
        let (layout, config) = journal_layout(tmp.path());
        let journal =
            leveler_execution::host_settlement::SettlementJournal::open(&config.semantic_dir())
                .unwrap();
        journal
            .prepare("host-readable", "owner", "parent", None)
            .await
            .unwrap();
        let corrupt_path = config.semantic_dir().join("deadbeef.json");
        std::fs::write(&corrupt_path, b"{not json").unwrap();
        assert!(
            journal.pending().is_err(),
            "the pre-state is an unreadable journal"
        );

        let listed = run(
            layout.clone(),
            BackgroundCommand::Journal {
                command: BackgroundJournalCommand::List { json: true },
            },
        )
        .await;
        assert_eq!(listed.unwrap(), std::process::ExitCode::SUCCESS);

        let corrupt = journal.corrupt_records();
        assert_eq!(corrupt.len(), 1, "only the unreadable record is listed");
        assert_eq!(corrupt[0].path, corrupt_path);

        let quarantined = run(
            layout,
            BackgroundCommand::Journal {
                command: BackgroundJournalCommand::Quarantine {
                    path: corrupt_path.clone(),
                },
            },
        )
        .await;
        assert_eq!(quarantined.unwrap(), std::process::ExitCode::SUCCESS);
        assert!(
            !corrupt_path.exists(),
            "the corrupt record left the journal"
        );
        let quarantine_dir = config
            .semantic_dir()
            .with_file_name("settlement-quarantine");
        let preserved = std::fs::read_dir(&quarantine_dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .collect::<Vec<_>>();
        assert_eq!(preserved.len(), 1);
        assert_eq!(std::fs::read(&preserved[0]).unwrap(), b"{not json");
        assert_eq!(
            journal.pending().unwrap().len(),
            1,
            "the readable reservation is unaffected and the journal is readable again"
        );
    }
}
