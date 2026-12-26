use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_local_transport::{
    LocalRuntimeService, LocalSocketServer, LocalWaiters, TcpRuntimeServer,
};

pub const DAEMON_TOKEN_ENV: &str = "LEVELER_DAEMON_TOKEN";
const DAEMON_IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);

pub fn daemon_idle_timeout() -> Duration {
    parse_idle_timeout(
        std::env::var("LEVELER_DAEMON_IDLE_TIMEOUT_SECS")
            .ok()
            .as_deref(),
    )
}

fn parse_idle_timeout(value: Option<&str>) -> Duration {
    value
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|secs| *secs > 0)
        .map(Duration::from_secs)
        .unwrap_or(DAEMON_IDLE_TIMEOUT)
}

pub fn generate_daemon_token() -> String {
    use std::fmt::Write;
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).expect("OS CSPRNG unavailable");
    let mut token = String::with_capacity(64);
    for byte in bytes {
        let _ = write!(token, "{byte:02x}");
    }
    token
}

/// Both listeners stay bound until their owners finish serving. The Unix
/// listener is the repository ownership proof, including in TCP mode.
pub struct BoundServers {
    pub unix: Option<LocalSocketServer>,
    pub tcp: Option<(TcpRuntimeServer, String)>,
}

pub struct PreparedDaemon {
    pub bound: BoundServers,
    pub runtime_id: String,
}

pub async fn bind_daemon_transports(
    socket_path: &Path,
    tcp: Option<SocketAddr>,
    token: Option<String>,
    service: Arc<dyn LocalRuntimeService>,
    local_waiters: LocalWaiters,
) -> anyhow::Result<BoundServers> {
    let unix =
        LocalSocketServer::bind_with_waiters(socket_path, service.clone(), local_waiters.clone())
            .await?;
    let tcp = match tcp {
        Some(addr) => {
            let token = token.unwrap_or_else(generate_daemon_token);
            let server =
                TcpRuntimeServer::bind_with_waiters(addr, token.clone(), service, local_waiters)
                    .await?;
            Some((server, token))
        }
        None => None,
    };
    Ok(BoundServers {
        unix: Some(unix),
        tcp,
    })
}

/// The existing machine-readable readiness contract. Publishing this before
/// recovery would falsely claim that the runtime is ready for clients.
pub fn ready_json(
    socket_path: &Path,
    tcp: Option<&(TcpRuntimeServer, String)>,
    runtime_id: &str,
) -> anyhow::Result<serde_json::Value> {
    Ok(serde_json::json!({
        "pid": std::process::id(),
        "socket": socket_path,
        "addr": tcp.map(|(server, _)| server.local_addr()).transpose()?.map(|addr| addr.to_string()),
        "token": tcp.map(|(_, token)| token.clone()),
        "runtime_id": runtime_id,
    }))
}

/// Binding establishes exclusive ownership before any recovery write. The
/// application and engine retain their recovery algorithms; the host owns
/// the order of those operations and publishes readiness last.
pub async fn prepare_daemon(
    app: &Arc<Application>,
    runtime: &Arc<InProcessRuntimeClient>,
    socket_path: &Path,
    tcp: Option<SocketAddr>,
    ready_path: Option<&Path>,
    local_waiters: LocalWaiters,
) -> anyhow::Result<PreparedDaemon> {
    let token = tcp.map(|_| {
        std::env::var(DAEMON_TOKEN_ENV)
            .ok()
            .filter(|token| !token.is_empty())
            .unwrap_or_else(generate_daemon_token)
    });
    let service: Arc<dyn LocalRuntimeService> = runtime.clone();
    let bound = bind_daemon_transports(socket_path, tcp, token, service, local_waiters).await?;
    let runtime_id = app.runtime_id()?;
    let db = app.open_database().await?;
    let engine = app.task_engine(&db)?;
    // Turn truth stays before readiness: a resumed client must never see a
    // killed turn painted as live. This is local DB work, bounded by running
    // turns, and it carries the crash-recovery gate a client reads.
    let reap =
        leveler_engine::reap_after_restart(&engine, None, leveler_engine::ReapScope::EndedBoots)
            .await?;
    app.finish_reaped_sessions(&engine, &reap.reaped_sessions)
        .await?;
    for conflict in &reap.conflicts {
        tracing::warn!(session = conflict.session_id.as_str(), refusal = ?conflict.refusal,
            "not reaping running turns without proof their boot has ended");
    }
    if !reap.events.is_empty() {
        tracing::warn!(
            reaped = reap.events.len(),
            "reaped zombie turns before daemon startup"
        );
    }
    // Hold exclusive ownership through the bounded reference scan and sweep.
    // Neither an owed continuation nor a connected client may import concurrently.
    app.sweep_media_store().await;
    // Execution-host reconciliation and owed continuations call out of process
    // and can wait out an Execution Host deadline. They must not decide when the
    // terminal may appear: start them here, publish readiness, and let every
    // snapshot carry the structured running/failed state. A crash between
    // committing a durable answer and admitting its next window still resumes;
    // it just no longer holds the first frame hostage.
    runtime.install_bot_orchestration();
    runtime.spawn_startup_recovery(true);
    if let Some(path) = ready_path {
        let ready = ready_json(socket_path, bound.tcp.as_ref(), runtime_id.as_str())?;
        publish_ready_json(path, &serde_json::to_vec_pretty(&ready)?)?;
    }
    Ok(PreparedDaemon {
        bound,
        runtime_id: runtime_id.to_string(),
    })
}

/// Publish the readiness file in one step.
///
/// The parent polls this path while the daemon starts and treats a created but
/// unparseable file as a failed launch. A plain `std::fs::write` truncates
/// before it writes, so a poll in that window reads zero bytes and the launch
/// fails on a healthy daemon. Writing beside the target and renaming means the
/// path is either absent or complete.
fn publish_ready_json(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;

    let parent = path.parent().ok_or_else(|| {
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
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staged)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    std::fs::rename(&staged, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn ready_is_not_published_with_the_exclusive_media_sweep_still_pending() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let state = root.join("state");
        for dir in ["configs/providers", "configs/models", "state/media"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let orphan = state.join("media").join("ab".repeat(32));
        let file = std::fs::File::create(&orphan).unwrap();
        file.set_times(std::fs::FileTimes::new().set_modified(std::time::SystemTime::UNIX_EPOCH))
            .unwrap();
        drop(file);
        let app = Arc::new(
            Application::assemble(leveler_project::Layout::from_parts(
                root.to_path_buf(),
                root.join("configs"),
                state,
            ))
            .unwrap(),
        );
        let runtime = Arc::new(InProcessRuntimeClient::new_without_model(
            app.clone(),
            Default::default(),
            true,
            false,
        ));
        let ready = root.join("ready");
        let _bound = prepare_daemon(
            &app,
            &runtime,
            &root.join("s"),
            None,
            Some(&ready),
            LocalWaiters::new(),
        )
        .await
        .unwrap();
        assert!(ready.exists());
        assert!(!orphan.exists(), "ready must not precede media cleanup");
    }

    #[test]
    fn idle_timeout_defaults_to_thirty_minutes_and_accepts_positive_overrides() {
        for value in [None, Some("0"), Some("-1"), Some("bad")] {
            assert_eq!(parse_idle_timeout(value), Duration::from_secs(1800));
        }
        assert_eq!(parse_idle_timeout(Some(" 5 ")), Duration::from_secs(5));
    }
}
