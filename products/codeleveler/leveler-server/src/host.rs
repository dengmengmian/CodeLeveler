//! Server Host: startup order, home ownership, runtime reuse, HTTP/Unix
//! listeners, signals and drain-first graceful shutdown.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient as _, RestartReason};
use leveler_core::EnvSnapshot;
use leveler_local_transport::LocalWaiters;
use leveler_project::Layout;
use serde_json::json;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::auth::TokenStore;
use crate::bootstrap;
use crate::config::{
    ServerConfig, ServerOptions, resolve_token_path, validate_explicit_home, validate_workspace,
};
use crate::http;
use crate::lock::HomeLock;
use crate::policy::Policy;
use crate::state::ServerState;

const SHUTDOWN_TASK_TIMEOUT: Duration = Duration::from_secs(5);
const HOST_RETIRE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownOutcome {
    /// Runtime drained inside the grace window; exit code 0.
    Drained,
    /// Grace expired (or a fatal error forced it); runtime quit with owned
    /// work cancelled; exit code non-zero.
    Forced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownTrigger {
    Signal,
    Fatal,
}

/// A running server instance. Dropping it cancels listener tasks.
pub struct ServerHost {
    pub state: Arc<ServerState>,
    pub listen_addr: SocketAddr,
    pub runtime_id: String,
    config: ServerConfig,
    app: Arc<Application>,
    runtime: Arc<InProcessRuntimeClient>,
    process_shutdown: CancellationToken,
    fatal: CancellationToken,
    http_task: Option<JoinHandle<std::io::Result<()>>>,
    unix_task: Option<JoinHandle<Result<(), leveler_local_transport::TransportError>>>,
    _home_lock: HomeLock,
    outcome: Option<ShutdownOutcome>,
}

impl Drop for ServerHost {
    fn drop(&mut self) {
        self.state.shutdown.cancel();
    }
}

/// Run the server until SIGTERM/SIGINT (or a fatal listener error), then drain
/// and shut down. Returns the process exit code.
pub async fn run(layout: Layout, options: ServerOptions) -> anyhow::Result<std::process::ExitCode> {
    let env = leveler_core::environment().clone();
    let config = ServerConfig::resolve(options, &env)?;
    let mut host = ServerHost::start(layout, config, env).await?;
    println!("CodeLeveler server ready: http://{}", host.listen_addr);
    println!("  runtime: {}", host.runtime_id);
    let trigger = host.wait_signal_or_fatal().await;
    let outcome = match trigger {
        ShutdownTrigger::Signal => host.drain_and_shutdown().await?,
        ShutdownTrigger::Fatal => {
            let _ = host.begin_drain().await;
            host.finalize_shutdown(false).await?
        }
    };
    Ok(match outcome {
        ShutdownOutcome::Drained => std::process::ExitCode::SUCCESS,
        ShutdownOutcome::Forced => std::process::ExitCode::from(1),
    })
}

impl ServerHost {
    pub async fn start(
        layout: Layout,
        config: ServerConfig,
        env: EnvSnapshot,
    ) -> anyhow::Result<Self> {
        let home = validate_explicit_home(&env)?;
        if layout.home().root() != home.root() {
            anyhow::bail!("LEVELER_HOME must match the layout's home");
        }
        let workspace = validate_workspace(&layout)?;
        let token_path = resolve_token_path(&config.token_file, &home);
        let tokens = TokenStore::load(&token_path, &home)
            .with_context(|| format!("cannot load API token file {}", token_path.display()))?;
        let policy = Policy {
            allow_full_access: config.allow_full_access,
            auto_approve: config.auto_approve,
            deny_network: config.deny_network,
        };

        // Exclusive home ownership before any runtime write.
        let home_lock = HomeLock::acquire(&home).map_err(|error| {
            anyhow::anyhow!("cannot start server for {}: {error}", home.root().display())
        })?;

        let app = Arc::new(Application::assemble_for_home(layout.clone())?);
        for provider in &app.effective_config().providers {
            if provider
                .api_key
                .as_deref()
                .is_some_and(|key| !key.trim().is_empty())
            {
                tracing::warn!(
                    provider = %provider.id,
                    "provider config stores a plaintext api_key; prefer api_key_env so the sandboxed agent cannot read it"
                );
            }
        }
        let (model_ref, model_notice) =
            bootstrap::resolve_optional_model_with_notice(app.as_ref(), config.model.clone())?;
        if let Some(notice) = model_notice {
            app.set_default_model_notice(notice);
        }
        let defaults = bootstrap::resolve_defaults(&layout, config.mode, &policy)
            .map_err(anyhow::Error::msg)?;
        let execution_mode = bootstrap::to_execution_mode(defaults.mode);

        let process_shutdown = CancellationToken::new();
        let local_waiters = LocalWaiters::new();
        let runtime = Arc::new(
            match &model_ref {
                Some(model) => InProcessRuntimeClient::new_with_options(
                    app.clone(),
                    model.clone(),
                    execution_mode,
                    config.deny_network,
                    policy.auto_approve,
                ),
                None => InProcessRuntimeClient::new_without_model(
                    app.clone(),
                    execution_mode,
                    config.deny_network,
                    policy.auto_approve,
                ),
            }
            .with_process_shutdown(process_shutdown.clone())
            .with_client_presence(local_waiters.clone()),
        );
        app.start_config_watcher();
        app.spawn_capability_refresh();
        runtime.spawn_config_bridge();

        // Existing host contract: bind the per-repo Unix socket (workspace
        // ownership lock), open DB/engine, reap ended boots, sweep media, and
        // start asynchronous startup recovery. No TCP, no ready.json token.
        let socket_path = layout.socket_path();
        let prepared = leveler_runtime_host::prepare_daemon(
            &app,
            &runtime,
            &socket_path,
            None,
            None,
            local_waiters,
        )
        .await?;
        let runtime_id = prepared.runtime_id.clone();
        let mut bound = prepared.bound;

        let cleanup_app = Arc::clone(&app);
        tokio::spawn(async move { cleanup_app.sweep_tool_artifacts().await });
        if let Some(model) = &model_ref {
            let memory_app = Arc::clone(&app);
            let model = model.clone();
            tokio::spawn(async move { memory_app.recover_memory_captures(&model).await });
        }

        // Bind HTTP before publishing readiness. Port conflicts fail fast.
        let listener = tokio::net::TcpListener::bind(config.listen)
            .await
            .with_context(|| format!("cannot bind HTTP listener on {}", config.listen))?;
        let listen_addr = listener.local_addr()?;

        let shutdown = CancellationToken::new();
        let fatal = CancellationToken::new();
        let started_at = leveler_core::now().to_rfc3339();
        let state = Arc::new(ServerState::new(
            app.clone(),
            runtime.clone(),
            config.clone(),
            policy,
            tokens,
            home.clone(),
            workspace,
            runtime_id.clone(),
            listen_addr,
            started_at.clone(),
            model_ref.clone(),
            defaults.mode,
            defaults.contract,
            shutdown.clone(),
        ));

        if let Some(ready_path) = &config.ready_file {
            let ready = json!({
                "pid": std::process::id(),
                "listen": listen_addr.to_string(),
                "runtime_id": runtime_id,
                "version": env!("CARGO_PKG_VERSION"),
                "build": leveler_core::BuildIdentity::current(),
                "started_at": started_at,
            });
            write_ready_file(ready_path, &serde_json::to_vec_pretty(&ready)?)
                .with_context(|| format!("cannot write ready file {}", ready_path.display()))?;
        }

        let router = http::router(state.clone());
        let serve_shutdown = shutdown.clone();
        let fatal_http = fatal.clone();
        let http_task = tokio::spawn(async move {
            let result = axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    serve_shutdown.cancelled().await;
                })
                .await;
            if result.is_err() {
                fatal_http.cancel();
            }
            result
        });
        let unix = bound.unix.take();
        let unix_shutdown = shutdown.clone();
        let fatal_unix = fatal.clone();
        let unix_task = tokio::spawn(async move {
            let result = match unix {
                Some(mut server) => server.serve_until_shutdown(unix_shutdown).await,
                None => Ok(()),
            };
            if result.is_err() {
                fatal_unix.cancel();
            }
            result
        });

        #[cfg(unix)]
        {
            if let Ok(mut hup) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
            {
                tokio::spawn(async move {
                    while hup.recv().await.is_some() {
                        tracing::info!(
                            "SIGHUP ignored: token rotation requires replacing the token file and restarting the server"
                        );
                    }
                });
            }
        }

        tracing::info!(listen = %listen_addr, runtime_id = %runtime_id, "CodeLeveler server started");
        Ok(Self {
            state,
            listen_addr,
            runtime_id,
            config,
            app,
            runtime,
            process_shutdown,
            fatal,
            http_task: Some(http_task),
            unix_task: Some(unix_task),
            _home_lock: home_lock,
            outcome: None,
        })
    }

    pub fn config(&self) -> &ServerConfig {
        &self.config
    }

    pub async fn wait_signal_or_fatal(&self) -> ShutdownTrigger {
        tokio::select! {
            _ = wait_for_shutdown_signal() => ShutdownTrigger::Signal,
            _ = self.fatal.cancelled() => ShutdownTrigger::Fatal,
        }
    }

    /// Switch the HTTP admission layer to draining and tell the runtime to stop
    /// admitting new work. Existing work continues; the runtime cancels the
    /// process-shutdown token when quiescent.
    pub async fn begin_drain(&self) -> Result<(), String> {
        if !self.state.begin_draining() {
            return Ok(());
        }
        tracing::info!("server draining: refusing new sessions and new tasks");
        match self
            .runtime
            .send(ClientCommand::ShutdownWhenIdle {
                reason: RestartReason::RestartRequested,
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(error) => {
                let message = self.state.sanitize_message(&error.to_string());
                tracing::error!(error = %message, "failed to start runtime drain");
                Err(message)
            }
        }
    }

    /// Wait for the runtime to reach quiescence inside the grace window.
    pub async fn wait_for_quiescence(&self, grace: Duration) -> bool {
        if grace.is_zero() {
            return false;
        }
        tokio::select! {
            _ = self.process_shutdown.cancelled() => true,
            _ = tokio::time::sleep(grace) => false,
        }
    }

    /// Finish shutdown after `wait_for_quiescence` decided the path.
    pub async fn finalize_shutdown(&mut self, drained: bool) -> anyhow::Result<ShutdownOutcome> {
        if let Some(outcome) = self.outcome {
            return Ok(outcome);
        }
        let outcome = if drained {
            tracing::info!("runtime drained; stopping listeners");
            self.close_listeners().await;
            if let Err(error) = self.runtime.finish_daemon_retirement().await {
                tracing::warn!(
                    error = %self.state.sanitize_message(&error.to_string()),
                    "finish_daemon_retirement reported an error"
                );
            }
            self.retire_execution_host().await;
            ShutdownOutcome::Drained
        } else {
            tracing::warn!(
                "server drain did not complete inside the grace window; forcing runtime shutdown"
            );
            if let Err(error) = self.runtime.send(ClientCommand::Quit).await {
                tracing::warn!(
                    error = %self.state.sanitize_message(&error.to_string()),
                    "forced runtime shutdown reported an error"
                );
            }
            self.close_listeners().await;
            self.retire_execution_host().await;
            ShutdownOutcome::Forced
        };
        self.outcome = Some(outcome);
        Ok(outcome)
    }

    pub async fn drain_and_shutdown(&mut self) -> anyhow::Result<ShutdownOutcome> {
        let _ = self.begin_drain().await;
        let drained = self.wait_for_quiescence(self.config.shutdown_grace).await;
        self.finalize_shutdown(drained).await
    }

    async fn close_listeners(&mut self) {
        self.state.shutdown.cancel();
        if let Some(mut task) = self.http_task.take() {
            tokio::select! {
                result = &mut task => match result {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => tracing::warn!(error = %error, "http server ended with an error"),
                    Err(error) => tracing::warn!(error = %error, "http server task join error"),
                },
                _ = tokio::time::sleep(SHUTDOWN_TASK_TIMEOUT) => {
                    task.abort();
                    tracing::warn!("http server did not stop within the timeout; aborted");
                }
            }
        }
        if let Some(mut task) = self.unix_task.take() {
            tokio::select! {
                result = &mut task => match result {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => tracing::warn!(error = %error, "unix server ended with an error"),
                    Err(error) => tracing::warn!(error = %error, "unix server task join error"),
                },
                _ = tokio::time::sleep(SHUTDOWN_TASK_TIMEOUT) => {
                    task.abort();
                    tracing::warn!("unix server did not stop within the timeout; aborted");
                }
            }
        }
    }

    async fn retire_execution_host(&self) {
        match tokio::time::timeout(
            HOST_RETIRE_TIMEOUT,
            self.app.background_tasks().retire_execution_host_if_idle(),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::info!(error = %error, "the execution host kept running after this runtime exited");
            }
            Err(_) => tracing::info!("timed out asking the execution host to retire"),
        }
    }
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("install SIGTERM handler");
        let mut interrupt =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
                .expect("install SIGINT handler");
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn write_ready_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the readiness path has no parent directory",
            )
        })?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the readiness path has no file name",
            )
        })?;
    let staged = parent.join(format!(".{file_name}.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&staged);
    {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&staged)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    std::fs::rename(&staged, path)
}
