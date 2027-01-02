//! Chrome DevTools Protocol backend — Chrome, Edge and Chromium.
//!
//! `Rust → CDP → browser`. No Node, no Playwright, no custom RPC: the browser
//! is started with `--remote-debugging-port=0`, writes the port it chose into
//! `DevToolsActivePort` under the profile, and everything after that is CDP
//! over one WebSocket.
//!
//! Which EXECUTABLE runs is the caller's decision (`discover::availability`).
//! This module drives whatever it was handed — an Edge default launches Edge.

use std::collections::HashMap;
use std::path::Path;
use std::process::ExitStatus;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use leveler_core::EnvSnapshot;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::sync::{Mutex, broadcast, oneshot};

use crate::backend::{
    Act, BrowserBackend, RawSnapshot, RawTab, commit_snapshot_script, snapshot_script,
};
use crate::environment::BrowserMode;
use crate::process::{
    bounded_excerpt, browser_child_env, executable_label, exit_status_text, redact_program_path,
};
use crate::{
    BrowserError, BrowserResult, ConsoleEntry, InspectKind, InspectReport, NetworkEntry, TabId,
};

const LAUNCH_TIMEOUT: Duration = Duration::from_secs(30);
const NAV_TIMEOUT: Duration = Duration::from_secs(30);
const ACTION_TIMEOUT: Duration = Duration::from_secs(15);
/// How long `Browser.close` may take to answer before the process wait takes
/// over. Chrome usually closes the socket as it exits rather than replying.
const BROWSER_CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a browser that was asked to close may take to exit on its own.
/// Chrome flushes its profile stores before exit; on this machine that took
/// 75-130ms for a fresh profile, and a loaded disk needs headroom. Killing
/// during this window is what rolled back persistent cookie writes.
const GRACEFUL_EXIT_TIMEOUT: Duration = Duration::from_secs(5);
/// After SIGTERM, how long the process gets to exit before SIGKILL.
const TERM_EXIT_TIMEOUT: Duration = Duration::from_secs(2);
/// Wait for the main child to be reaped after SIGKILL.
const KILL_EXIT_TIMEOUT: Duration = Duration::from_secs(1);
/// Remaining descendants in the owned process group get this long to leave
/// after the main browser process has already exited.
#[cfg(unix)]
const DESCENDANT_EXIT_TIMEOUT: Duration = Duration::from_millis(500);
/// Target ids above this window are no longer remembered for opener lookup.
const CLOSED_TARGET_HISTORY: usize = 64;
/// How much observation one tab keeps. Bounded so a chatty page cannot grow
/// the daemon without limit.
const OBSERVATION_CAP: usize = 200;

// ── the connection ───────────────────────────────────────────────────────────

type Pending = Arc<std::sync::Mutex<HashMap<u64, oneshot::Sender<Result<Value, BrowserError>>>>>;

/// Removes a pending response slot when the awaiting future is dropped
/// (cancellation), so a cancelled request can never stay in the map forever.
struct PendingCall {
    pending: Pending,
    id: u64,
    armed: bool,
}

impl PendingCall {
    fn new(pending: Pending, id: u64) -> Self {
        Self {
            pending,
            id,
            armed: true,
        }
    }

    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for PendingCall {
    fn drop(&mut self) {
        if self.armed
            && let Ok(mut map) = self.pending.lock()
        {
            map.remove(&self.id);
        }
    }
}

/// Mark the connection dead exactly once and settle every in-flight waiter.
fn mark_dead(pending: &Pending, dead: &AtomicBool, reason: &str) {
    if dead.swap(true, Ordering::SeqCst) {
        return;
    }
    let waiters: Vec<_> = match pending.lock() {
        Ok(mut map) => map.drain().map(|(_, tx)| tx).collect(),
        Err(_) => Vec::new(),
    };
    for tx in waiters {
        let _ = tx.send(Err(BrowserError::Disconnected(reason.to_string())));
    }
}

/// What one attached page target has been observed doing.
#[derive(Default)]
struct Observation {
    console: Vec<ConsoleEntry>,
    page_errors: Vec<ConsoleEntry>,
    network: Vec<NetworkEntry>,
    /// requestId → index into `network`, so a response/failure lands on its
    /// own request instead of appending a second row.
    in_flight: HashMap<String, usize>,
}

impl Observation {
    fn push_console(&mut self, entry: ConsoleEntry) {
        push_capped(&mut self.console, entry);
    }
    fn push_error(&mut self, entry: ConsoleEntry) {
        push_capped(&mut self.page_errors, entry);
    }
}

fn push_capped<T>(v: &mut Vec<T>, item: T) {
    if v.len() >= OBSERVATION_CAP {
        v.remove(0);
    }
    v.push(item);
}

struct Connection {
    tx: Mutex<futures_util::stream::SplitSink<WsStream, tungstenite::Message>>,
    next_id: AtomicU64,
    pending: Pending,
    dead: Arc<AtomicBool>,
    /// Set when shutdown begins: ordinary operations are refused so a closing
    /// instance cannot start new page work. Only the close request bypasses it.
    closing: AtomicBool,
    observations: Arc<Mutex<HashMap<String, Observation>>>,
    /// Broadcasts any request URL the page layer sends to a metadata address,
    /// letting a pending navigation abort promptly instead of waiting for a
    /// 30s protocol timeout when Chrome hangs on the blocked destination.
    metadata_requests: broadcast::Sender<String>,
}

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
use tokio_tungstenite::tungstenite;

impl Connection {
    async fn open(url: &str) -> BrowserResult<Arc<Self>> {
        let (ws, _) = tokio_tungstenite::connect_async(url)
            .await
            .map_err(|e| BrowserError::ProtocolFailed(format!("CDP connect: {e}")))?;
        let (tx, mut rx) = ws.split();
        let pending: Pending = Arc::new(std::sync::Mutex::new(HashMap::new()));
        let dead = Arc::new(AtomicBool::new(false));
        let observations = Arc::new(Mutex::new(HashMap::new()));
        let (metadata_requests, _) = broadcast::channel(16);

        let conn = Arc::new(Self {
            tx: Mutex::new(tx),
            next_id: AtomicU64::new(1),
            pending: pending.clone(),
            dead: dead.clone(),
            closing: AtomicBool::new(false),
            observations: observations.clone(),
            metadata_requests: metadata_requests.clone(),
        });

        tokio::spawn(async move {
            while let Some(Ok(msg)) = rx.next().await {
                let text = match msg {
                    tungstenite::Message::Text(t) => t.to_string(),
                    tungstenite::Message::Close(_) => break,
                    _ => continue,
                };
                let Ok(v) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if let Some(id) = v.get("id").and_then(Value::as_u64) {
                    let waiter = pending.lock().ok().and_then(|mut map| map.remove(&id));
                    if let Some(tx) = waiter {
                        let outcome = match v.get("error") {
                            Some(e) => Err(map_protocol_error(e)),
                            None => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
                        };
                        let _ = tx.send(outcome);
                    }
                    continue;
                }
                record_event(&observations, &metadata_requests, &v).await;
            }
            // The socket closed: the browser is gone. Every waiter learns it,
            // and every later call learns it without waiting for a timeout
            // (§24 — a dead connection is never reported as Ready).
            mark_dead(
                &pending,
                &dead,
                "the browser closed its DevTools connection",
            );
        });
        Ok(conn)
    }

    fn is_dead(&self) -> bool {
        self.dead.load(Ordering::SeqCst)
    }

    async fn network_len(&self, session: &str) -> usize {
        self.observations
            .lock()
            .await
            .get(session)
            .map(|obs| obs.network.len())
            .unwrap_or(0)
    }

    async fn network_urls_since(&self, session: &str, start: usize) -> Vec<String> {
        self.observations
            .lock()
            .await
            .get(session)
            .map(|obs| {
                obs.network
                    .iter()
                    .skip(start)
                    .map(|entry| entry.url.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    async fn call(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> BrowserResult<Value> {
        if self.closing.load(Ordering::SeqCst) {
            return Err(BrowserError::Disconnected(
                "the browser is shutting down".into(),
            ));
        }
        self.call_inner(session, method, params, timeout).await
    }

    /// The close request itself (and only it) is allowed past the closing
    /// gate that refuses new work on a shutting-down browser.
    async fn call_closing(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> BrowserResult<Value> {
        self.call_inner(session, method, params, timeout).await
    }

    async fn call_inner(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> BrowserResult<Value> {
        if self.is_dead() {
            return Err(BrowserError::Disconnected(format!(
                "the browser exited before {method}"
            )));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        let guard = PendingCall::new(self.pending.clone(), id);
        if let Ok(mut map) = self.pending.lock() {
            map.insert(id, tx);
        } else {
            return Err(BrowserError::Disconnected(
                "the browser response registry is poisoned".into(),
            ));
        }

        let mut frame = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            frame["sessionId"] = json!(s);
        }
        {
            let mut sink = self.tx.lock().await;
            if let Err(e) = sink
                .send(tungstenite::Message::Text(frame.to_string().into()))
                .await
            {
                mark_dead(
                    &self.pending,
                    &self.dead,
                    "the browser closed its DevTools connection",
                );
                return Err(BrowserError::Disconnected(format!("CDP write: {e}")));
            }
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(outcome)) => {
                guard.disarm();
                outcome
            }
            Ok(Err(_)) => Err(BrowserError::Disconnected(
                "the browser dropped the response".into(),
            )),
            Err(_) => Err(BrowserError::Timeout {
                stage: method.to_string(),
                message: format!("no answer within {}ms", timeout.as_millis()),
            }),
        }
    }
}

/// Fold one CDP event into the observation buffer of the session it came from.
async fn record_event(
    observations: &Arc<Mutex<HashMap<String, Observation>>>,
    metadata_requests: &broadcast::Sender<String>,
    v: &Value,
) {
    let Some(session) = v.get("sessionId").and_then(Value::as_str) else {
        return;
    };
    let method = v.get("method").and_then(Value::as_str).unwrap_or("");
    let p = v.get("params").cloned().unwrap_or(Value::Null);
    let mut map = observations.lock().await;
    let obs = map.entry(session.to_string()).or_default();
    match method {
        "Runtime.consoleAPICalled" => {
            let level = p.get("type").and_then(Value::as_str).unwrap_or("log");
            obs.push_console(ConsoleEntry {
                level: level.to_string(),
                text: console_args_text(&p),
            });
        }
        "Log.entryAdded" => {
            let entry = p.get("entry").cloned().unwrap_or(Value::Null);
            let level = entry.get("level").and_then(Value::as_str).unwrap_or("info");
            if matches!(level, "error" | "warning") {
                obs.push_console(ConsoleEntry {
                    level: level.to_string(),
                    text: entry
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                });
            }
        }
        "Runtime.exceptionThrown" => {
            let d = p.get("exceptionDetails").cloned().unwrap_or(Value::Null);
            let text = d
                .get("exception")
                .and_then(|e| e.get("description"))
                .and_then(Value::as_str)
                .or_else(|| d.get("text").and_then(Value::as_str))
                .unwrap_or("uncaught exception")
                .to_string();
            obs.push_error(ConsoleEntry {
                level: "pageerror".into(),
                text,
            });
        }
        "Network.requestWillBeSent" => {
            let Some(id) = p.get("requestId").and_then(Value::as_str) else {
                return;
            };
            let req = p.get("request").cloned().unwrap_or(Value::Null);
            if obs.network.len() >= OBSERVATION_CAP {
                obs.network.remove(0);
                for idx in obs.in_flight.values_mut() {
                    *idx = idx.saturating_sub(1);
                }
            }
            let url = req
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            obs.network.push(NetworkEntry {
                method: req
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or("GET")
                    .to_string(),
                url: url.clone(),
                status: None,
                failure: None,
            });
            let at = obs.network.len() - 1;
            obs.in_flight.insert(id.to_string(), at);
            if crate::session::is_metadata_url(&url) {
                let _ = metadata_requests.send(url);
            }
        }
        "Network.responseReceived" => {
            let Some(id) = p.get("requestId").and_then(Value::as_str) else {
                return;
            };
            if let Some(&at) = obs.in_flight.get(id)
                && let Some(row) = obs.network.get_mut(at)
            {
                row.status = p
                    .get("response")
                    .and_then(|r| r.get("status"))
                    .and_then(Value::as_u64)
                    .map(|s| s as u32);
            }
        }
        "Network.loadingFailed" => {
            let Some(id) = p.get("requestId").and_then(Value::as_str) else {
                return;
            };
            if let Some(&at) = obs.in_flight.get(id)
                && let Some(row) = obs.network.get_mut(at)
            {
                row.failure = Some(
                    p.get("errorText")
                        .and_then(Value::as_str)
                        .unwrap_or("failed")
                        .to_string(),
                );
            }
        }
        _ => {}
    }
}

fn console_args_text(p: &Value) -> String {
    let Some(args) = p.get("args").and_then(Value::as_array) else {
        return String::new();
    };
    args.iter()
        .map(|a| {
            a.get("value")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| {
                    a.get("description")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .or_else(|| a.get("value").map(|v| v.to_string()))
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn map_protocol_error(e: &Value) -> BrowserError {
    let msg = e
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("CDP error")
        .to_string();
    let detail = e.get("data").and_then(Value::as_str).unwrap_or("");
    let full = if detail.is_empty() {
        msg
    } else {
        format!("{msg}: {detail}")
    };
    if full.contains("No node with given id") || full.contains("Could not find node") {
        BrowserError::RefStale(full)
    } else if full.contains("Target closed") || full.contains("Session with given id not found") {
        BrowserError::TabClosed(full)
    } else {
        BrowserError::ActionFailed(full)
    }
}

// ── the process ──────────────────────────────────────────────────────────────

/// The browser child, owned so the whole tree dies with the daemon (§25).
struct BrowserProcess {
    #[cfg(unix)]
    pgid: i32,
    #[cfg(unix)]
    child: Mutex<tokio::process::Child>,
    #[cfg(windows)]
    child: Mutex<Box<dyn process_wrap::tokio::TokioChildWrapper>>,
    /// Serializes graceful shutdown and forced reap so the process tree is
    /// terminated exactly once.
    shutdown_gate: Mutex<()>,
    reaped: AtomicBool,
    stderr: Arc<std::sync::Mutex<String>>,
    stderr_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Crash-orphan cleanup guard (Unix): closes the browser group if the host
    /// dies without running Drop. Disarmed after normal reap.
    #[cfg(unix)]
    orphan_guard: std::sync::Mutex<Option<crate::process::OrphanGuard>>,
}

fn spawn_stderr_reader(
    stderr: Option<tokio::process::ChildStderr>,
) -> (Arc<std::sync::Mutex<String>>, tokio::task::JoinHandle<()>) {
    let buffer = Arc::new(std::sync::Mutex::new(String::new()));
    let sink = buffer.clone();
    let task = tokio::spawn(async move {
        let Some(mut stderr) = stderr else {
            return;
        };
        let mut chunk = [0u8; 512];
        loop {
            match stderr.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let text = String::from_utf8_lossy(&chunk[..n]);
                    if let Ok(mut guard) = sink.lock()
                        && guard.len() < 4096
                    {
                        guard.push_str(&text);
                        if guard.len() > 4096 {
                            let mut cut = 4096;
                            while !guard.is_char_boundary(cut) {
                                cut -= 1;
                            }
                            guard.truncate(cut);
                        }
                    }
                }
            }
        }
    });
    (buffer, task)
}

impl BrowserProcess {
    fn spawn(executable: &Path, args: &[String], env: &EnvSnapshot) -> BrowserResult<Self> {
        let mut cmd = tokio::process::Command::new(executable);
        cmd.args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped());
        // Browser code never receives host credentials or unrelated secrets.
        cmd.env_clear();
        cmd.envs(browser_child_env(env));
        #[cfg(unix)]
        {
            cmd.kill_on_drop(true).process_group(0);
            let mut child = cmd.spawn().map_err(|e| {
                BrowserError::LaunchFailed(format!("spawn {}: {e}", executable_label(executable)))
            })?;
            let pgid = child
                .id()
                .map(|p| p as i32)
                .ok_or_else(|| BrowserError::LaunchFailed("browser has no pid".into()))?;
            let stderr = child.stderr.take();
            let (buffer, task) = spawn_stderr_reader(stderr);
            let orphan_guard = match crate::process::spawn_orphan_guard(pgid) {
                Ok(guard) => guard,
                Err(error) => {
                    unsafe {
                        libc::killpg(pgid, libc::SIGKILL);
                    }
                    let _ = child.start_kill();
                    return Err(BrowserError::LaunchFailed(error));
                }
            };
            Ok(Self {
                pgid,
                child: Mutex::new(child),
                shutdown_gate: Mutex::new(()),
                reaped: AtomicBool::new(false),
                stderr: buffer,
                stderr_task: Mutex::new(Some(task)),
                orphan_guard: std::sync::Mutex::new(Some(orphan_guard)),
            })
        }
        #[cfg(windows)]
        {
            // The same Job Object mechanism `CommandRunner` uses: killing the
            // job kills every descendant renderer/GPU process, so a browser
            // tree can never outlive the daemon that started it.
            use process_wrap::tokio::*;
            let mut wrap = TokioCommandWrap::from(cmd);
            wrap.wrap(JobObject);
            wrap.wrap(KillOnDrop);
            let mut child = wrap.spawn().map_err(|e| {
                BrowserError::LaunchFailed(format!("spawn {}: {e}", executable_label(executable)))
            })?;
            let stderr = child.stderr().take();
            let (buffer, task) = spawn_stderr_reader(stderr);
            Ok(Self {
                child: Mutex::new(child),
                shutdown_gate: Mutex::new(()),
                reaped: AtomicBool::new(false),
                stderr: buffer,
                stderr_task: Mutex::new(Some(task)),
            })
        }
    }

    async fn try_wait(&self) -> std::io::Result<Option<ExitStatus>> {
        #[cfg(unix)]
        {
            self.child.lock().await.try_wait()
        }
        #[cfg(windows)]
        {
            self.child.lock().await.inner_mut().try_wait()
        }
    }

    /// Wait up to `budget` for the main child to exit. Polling keeps the
    /// child mutex free between observations and makes the wait cancel-safe.
    async fn wait_exit(&self, budget: Duration) -> bool {
        let deadline = Instant::now() + budget;
        loop {
            match self.try_wait().await {
                Ok(Some(_)) => return true,
                Ok(None) => {}
                Err(_) => return false,
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// How a browser that exited before writing its endpoint is reported.
    /// Chrome's ProcessSingleton exit (code 21, "SingletonLock" / "Failed to
    /// create ... ProcessSingleton" on stderr) means another browser already
    /// owns the profile, not that launch is broken. The profile path Chrome
    /// prints names a filesystem layout and stays out of the model-visible
    /// reason.
    async fn exited(&self, executable: &Path, status: ExitStatus) -> BrowserError {
        let raw_stderr = {
            if let Some(task) = self.stderr_task.lock().await.take() {
                let _ = tokio::time::timeout(Duration::from_millis(150), task).await;
            }
            self.stderr
                .lock()
                .map(|buffer| buffer.clone())
                .unwrap_or_default()
        };
        let profile_conflict = status.code() == Some(21)
            || raw_stderr.contains("SingletonLock")
            || raw_stderr.contains("ProcessSingleton");
        if profile_conflict {
            return BrowserError::ProfileBusy(
                "another browser process is already using this profile".into(),
            );
        }
        let stderr = bounded_excerpt(&raw_stderr, 400);
        let stderr = redact_program_path(&stderr, executable);
        let mut message = format!(
            "{} exited before publishing an automation endpoint ({})",
            executable_label(executable),
            exit_status_text(status)
        );
        if !stderr.is_empty() {
            message.push_str("; stderr: ");
            message.push_str(&stderr);
        }
        BrowserError::LaunchExited { message }
    }

    /// Abnormal cleanup: a launch or handshake that never became a usable
    /// browser gets the fast stop path. Persistent data integrity is not
    /// promised on this path.
    async fn reap(&self) {
        let _gate = self.shutdown_gate.lock().await;
        if self.reaped.load(Ordering::SeqCst) {
            return;
        }
        #[cfg(unix)]
        unsafe {
            libc::killpg(self.pgid, libc::SIGTERM);
            tokio::time::sleep(Duration::from_millis(200)).await;
            libc::killpg(self.pgid, libc::SIGKILL);
            let mut child = self.child.lock().await;
            let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
        }
        #[cfg(windows)]
        {
            let mut child = self.child.lock().await;
            let _ = Box::into_pin(child.kill()).await;
        }
        self.reaped.store(true, Ordering::SeqCst);
        self.disarm_orphan_guard();
    }

    /// Graceful close: the browser was asked through its protocol to close,
    /// so wait for it to exit (and flush profile stores) before escalating.
    /// A browser that ignores the request is stopped with SIGTERM, then
    /// SIGKILL after the term budget. Either way any remaining owned
    /// descendants are reaped, and only this process group is ever signalled.
    async fn finish_shutdown(&self, graceful: Duration, term: Duration, kill: Duration) {
        let _gate = self.shutdown_gate.lock().await;
        if self.reaped.load(Ordering::SeqCst) {
            return;
        }
        if self.wait_exit(graceful).await {
            self.reap_remaining_group(term, kill).await;
            self.reaped.store(true, Ordering::SeqCst);
            self.disarm_orphan_guard();
            return;
        }
        #[cfg(unix)]
        unsafe {
            libc::killpg(self.pgid, libc::SIGTERM);
        }
        #[cfg(windows)]
        {
            let mut child = self.child.lock().await;
            let _ = Box::into_pin(child.kill()).await;
        }
        if self.wait_exit(term).await {
            self.reap_remaining_group(term, kill).await;
            self.reaped.store(true, Ordering::SeqCst);
            self.disarm_orphan_guard();
            return;
        }
        #[cfg(unix)]
        unsafe {
            libc::killpg(self.pgid, libc::SIGKILL);
        }
        #[cfg(windows)]
        {
            let mut child = self.child.lock().await;
            let _ = Box::into_pin(child.kill()).await;
        }
        let _ = self.wait_exit(kill).await;
        self.reap_remaining_group(term, kill).await;
        self.reaped.store(true, Ordering::SeqCst);
        self.disarm_orphan_guard();
    }

    #[cfg(unix)]
    fn disarm_orphan_guard(&self) {
        if let Ok(mut guard) = self.orphan_guard.lock()
            && let Some(guard) = guard.take()
        {
            guard.disarm();
        }
    }

    #[cfg(not(unix))]
    fn disarm_orphan_guard(&self) {}

    /// After the main browser process is gone, its process group may still
    /// contain renderer/helper descendants. Signal only that group, which was
    /// created for this child and never includes unrelated browser processes.
    #[cfg(unix)]
    async fn reap_remaining_group(&self, term: Duration, kill: Duration) {
        let pgid = self.pgid;
        let group_alive = || unsafe { libc::killpg(pgid, 0) == 0 };
        if !group_alive() {
            return;
        }
        unsafe {
            libc::killpg(pgid, libc::SIGTERM);
        }
        let term_deadline = Instant::now() + term.min(DESCENDANT_EXIT_TIMEOUT);
        while Instant::now() < term_deadline {
            if !group_alive() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        unsafe {
            libc::killpg(pgid, libc::SIGKILL);
        }
        let kill_deadline = Instant::now() + kill.min(DESCENDANT_EXIT_TIMEOUT);
        while Instant::now() < kill_deadline && group_alive() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[cfg(windows)]
    async fn reap_remaining_group(&self, _term: Duration, _kill: Duration) {}
}

impl Drop for BrowserProcess {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            if !self.reaped.swap(true, Ordering::SeqCst) {
                // Best-effort synchronous group kill; explicit shutdown paths wait
                // for a real exit, and the launch/error paths call reap too.
                unsafe {
                    libc::killpg(self.pgid, libc::SIGKILL);
                }
            }
            if let Ok(mut guard) = self.orphan_guard.lock()
                && let Some(guard) = guard.take()
            {
                guard.disarm();
            }
        }
    }
}

// ── the backend ──────────────────────────────────────────────────────────────

/// One attached page target.
#[derive(Debug, Clone, Copy)]
struct EnabledDomains {
    page: bool,
    runtime: bool,
    dom: bool,
    log: bool,
    network: bool,
}

impl Default for EnabledDomains {
    fn default() -> Self {
        Self {
            page: true,
            runtime: true,
            dom: true,
            log: true,
            network: true,
        }
    }
}

#[derive(Clone)]
struct Attached {
    target_id: String,
    /// `None` until this tab is actually operated on. Listing tabs must not
    /// attach: `Target.getTargets` already carries every target's url and
    /// title, and attaching costs five `*.enable` round trips against a
    /// renderer that may not be ready to answer them.
    session_id: Option<String>,
}

/// One live page target as `Target.getTargets` reported it.
struct LiveTarget {
    target_id: String,
    url: String,
    title: String,
    /// Structured opener evidence (`openerId`) from the browser itself.
    opener_id: Option<String>,
}

/// Exclusive ownership of a profile directory for as long as this instance
/// lives. The lock file is advisory (OS releases it if the process dies);
/// Chrome's own SingletonLock remains the second line of defence and is never
/// removed or bypassed here.
struct ProfileLock {
    _file: std::fs::File,
}

/// Sanitize a lock owner diagnostic label: bounded, no control characters.
fn lock_owner_label(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect::<String>()
        .trim()
        .to_string()
}

impl ProfileLock {
    /// Legacy default: lock inside the profile directory.
    #[cfg(all(test, unix))]
    fn acquire(profile_dir: &Path) -> BrowserResult<Self> {
        Self::acquire_at(
            &profile_dir.join("profile.lock"),
            None,
            BrowserMode::Headless,
        )
    }

    fn acquire_at(lock_path: &Path, owner: Option<&str>, mode: BrowserMode) -> BrowserResult<Self> {
        if let Some(parent) = lock_path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                BrowserError::ProfileUnavailable(format!("create profile lock dir: {error}"))
            })?;
        }
        let mut options = std::fs::OpenOptions::new();
        options.create(true).read(true).write(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(lock_path).map_err(|error| {
            BrowserError::ProfileUnavailable(format!("open profile lock: {error}"))
        })?;
        // Name the fs2 trait method explicitly: std's inherent lock methods
        // can take precedence and report a different error type.
        match fs2::FileExt::try_lock_exclusive(&file) {
            Ok(()) => {
                // Non-secret diagnostic metadata for cross-process status
                // projection; the lock itself is the occupancy authority.
                let owner = lock_owner_label(owner.unwrap_or("manual"));
                let text = format!(
                    "owner={owner}\nmode={}\npid={}\n",
                    mode.as_str(),
                    std::process::id()
                );
                let mut file = file;
                use std::io::{Seek, SeekFrom, Write};
                let _ = file.set_len(0);
                let _ = file.seek(SeekFrom::Start(0));
                let _ = file.write_all(text.as_bytes());
                let _ = file.sync_data();
                Ok(Self { _file: file })
            }
            Err(error) if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
                Err(BrowserError::ProfileBusy(
                    "another browser instance is already using this profile".into(),
                ))
            }
            Err(error) => Err(BrowserError::ProfileUnavailable(format!(
                "lock profile: {error}"
            ))),
        }
    }
}

pub struct CdpBackend {
    conn: Arc<Connection>,
    process: BrowserProcess,
    /// Held for the instance lifetime; released after the browser exits.
    _profile_lock: ProfileLock,
    tabs: Mutex<HashMap<TabId, Attached>>,
    /// Recently closed target ids mapped to the TabId they had, so a popup
    /// whose opener closed just before discovery can still be attributed from
    /// structured opener evidence (bounded ring).
    closed_targets: Mutex<Vec<(String, TabId)>>,
    next_tab: AtomicU64,
    version: Option<String>,
    domains: Mutex<HashMap<String, EnabledDomains>>,
    /// Serializes shutdown so a repeated call is idempotent.
    shutdown_gate: Mutex<()>,
    shutdown_done: AtomicBool,
    /// Navigation-target protection for non-Full sessions. Installed on every
    /// attached page as a best-effort CDP network policy; it is defense in
    /// depth, not an OS sandbox.
    block_metadata: bool,
}

const METADATA_URL_PATTERNS: &[&str] = &[
    "*://169.254.*/*",
    "*://[fe80:*/*",
    "*://[fd00:ec2::254]/*",
    "*://100.100.100.200/*",
    "*://metadata.google.internal/*",
    "*://metadata.goog/*",
];

impl CdpBackend {
    /// Start `executable` under `profile_dir` with the minimal child
    /// environment and connect to it.
    pub async fn launch_with_metadata_block(
        executable: &Path,
        profile_dir: &Path,
        env: &EnvSnapshot,
        block_metadata: bool,
    ) -> BrowserResult<Self> {
        Self::launch_with_options(
            executable,
            profile_dir,
            &profile_dir.join("profile.lock"),
            env,
            block_metadata,
            BrowserMode::Headless,
            None,
        )
        .await
    }

    /// Launch with an explicit headless/headed mode and an exclusive profile
    /// lock at `lock_path`. The lock path lets the Host lock a profile
    /// container independently from the browser-owned data subdirectory.
    #[allow(clippy::too_many_arguments)]
    pub async fn launch_with_options(
        executable: &Path,
        profile_dir: &Path,
        lock_path: &Path,
        env: &EnvSnapshot,
        block_metadata: bool,
        mode: BrowserMode,
        owner: Option<&str>,
    ) -> BrowserResult<Self> {
        #[cfg(all(unix, not(target_os = "macos")))]
        if mode == BrowserMode::Headed
            && env.var_os("DISPLAY").is_none()
            && env.var_os("WAYLAND_DISPLAY").is_none()
        {
            return Err(BrowserError::Unsupported(
                "headed browser requires a graphical display (DISPLAY or WAYLAND_DISPLAY); \
                 the current environment has none"
                    .into(),
            ));
        }
        crate::environment::prepare_profile_dir(profile_dir)?;
        // Ownership comes BEFORE any file this profile already holds is
        // touched: a second instance must fail against the lock without
        // deleting the owner's DevToolsActivePort or touching its data.
        let profile_lock = ProfileLock::acquire_at(lock_path, owner, mode)?;
        // The existing port file is never deleted: another process that
        // ignores the Leveler lock still owns whatever is on disk. Record its
        // content and wait for THIS launch to publish a different endpoint,
        // so a stale file can neither be read as success nor be destroyed.
        let port_file = profile_dir.join("DevToolsActivePort");
        let previous_port = std::fs::read(&port_file).ok();

        let args = launch_args(profile_dir, mode);
        let process = BrowserProcess::spawn(executable, &args, env)?;
        let connection = async {
            let ws_url = wait_for_devtools(
                &process,
                &port_file,
                executable,
                LAUNCH_TIMEOUT,
                previous_port.as_deref(),
            )
            .await?;
            // No browser-level Target.setAutoAttach: on current Chrome a
            // popup target auto-attached this way waits for a debugger resume
            // the client never sent, blocking the opener's window.open click
            // and every later call until timeout. Targets are discovered and
            // attached explicitly on first use instead (see sync_targets and
            // attach), which keeps the same Console/Network/Page observers per
            // tab without holding the browser's window-creation path.
            let conn = Connection::open(&ws_url).await?;
            let version = tokio::time::timeout(
                Duration::from_secs(2),
                conn.call(
                    None,
                    "Browser.getVersion",
                    json!({}),
                    Duration::from_secs(2),
                ),
            )
            .await
            .ok()
            .and_then(|result| result.ok())
            .and_then(|value| {
                value
                    .get("product")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(str::to_string)
                    .or_else(|| {
                        value
                            .get("userAgent")
                            .and_then(Value::as_str)
                            .and_then(|ua| ua.split_whitespace().next())
                            .map(str::to_string)
                    })
            });
            Ok::<_, BrowserError>((conn, version))
        }
        .await;
        let (conn, version) = match connection {
            Ok(conn) => conn,
            Err(error) => {
                process.reap().await;
                return Err(error);
            }
        };
        Ok(Self {
            conn,
            process,
            _profile_lock: profile_lock,
            tabs: Mutex::new(HashMap::new()),
            closed_targets: Mutex::new(Vec::new()),
            next_tab: AtomicU64::new(1),
            version,
            domains: Mutex::new(HashMap::new()),
            shutdown_gate: Mutex::new(()),
            shutdown_done: AtomicBool::new(false),
            block_metadata,
        })
    }

    /// Attach to one page target and enable the CDP domains this backend
    /// reads. Individual optional domains are negotiated: a Chromium-compatible
    /// browser that omits one keeps its supported operations and reports the
    /// missing channel as Unsupported instead of failing the whole session.
    async fn attach(&self, target_id: &str) -> BrowserResult<String> {
        let res = self
            .conn
            .call(
                None,
                "Target.attachToTarget",
                json!({"targetId": target_id, "flatten": true}),
                ACTION_TIMEOUT,
            )
            .await?;
        let session_id = res
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| BrowserError::ActionFailed("attach returned no sessionId".into()))?
            .to_string();
        let mut domains = EnabledDomains {
            page: false,
            runtime: false,
            dom: false,
            log: false,
            network: false,
        };
        let mut core_errors = Vec::new();
        for domain in ["Page", "Runtime", "DOM", "Log", "Network"] {
            let result = self
                .conn
                .call(
                    Some(&session_id),
                    &format!("{domain}.enable"),
                    json!({}),
                    ACTION_TIMEOUT,
                )
                .await;
            let ok = match result {
                Ok(_) => true,
                Err(error) => {
                    if domain == "Page" || domain == "Runtime" {
                        core_errors.push(format!("{domain}.enable: {error}"));
                    }
                    false
                }
            };
            match domain {
                "Page" => domains.page = ok,
                "Runtime" => domains.runtime = ok,
                "DOM" => domains.dom = ok,
                "Log" => domains.log = ok,
                "Network" => domains.network = ok,
                _ => {}
            }
        }
        if !domains.page && !domains.runtime {
            return Err(BrowserError::Unsupported(format!(
                "CDP protocol does not expose the required Page/Runtime domains ({})",
                core_errors.join("; ")
            )));
        }
        if self.block_metadata && domains.network {
            let _ = self
                .conn
                .call(
                    Some(&session_id),
                    "Network.setBlockedURLs",
                    json!({"urls": METADATA_URL_PATTERNS}),
                    ACTION_TIMEOUT,
                )
                .await;
        }
        // Input dispatched into a background page otherwise waits for a
        // frame the browser throttles away (observed as an exact 5s stall on
        // an opener page after window.open moved focus to the popup). Focus
        // emulation keeps every attached page's input path answerable while
        // the real foreground/background state exists; best-effort so a
        // compatible browser that omits Emulation keeps working.
        let _ = self
            .conn
            .call(
                Some(&session_id),
                "Emulation.setFocusEmulationEnabled",
                json!({"enabled": true}),
                Duration::from_secs(2),
            )
            .await;
        self.domains
            .lock()
            .await
            .insert(session_id.clone(), domains);
        Ok(session_id)
    }

    async fn domains_of(&self, session: &str) -> EnabledDomains {
        self.domains
            .lock()
            .await
            .get(session)
            .copied()
            .unwrap_or_default()
    }

    /// The session for `tab`, attaching on first use.
    async fn session_of(&self, tab: &TabId) -> BrowserResult<String> {
        let existing = {
            let tabs = self.tabs.lock().await;
            let attached = tabs
                .get(tab)
                .ok_or_else(|| BrowserError::TabClosed(format!("unknown tab {tab}")))?;
            match &attached.session_id {
                Some(session) => return Ok(session.clone()),
                None => attached.target_id.clone(),
            }
        };
        let session = self.attach(&existing).await?;
        if let Some(attached) = self.tabs.lock().await.get_mut(tab) {
            attached.session_id = Some(session.clone());
        }
        Ok(session)
    }

    /// Reconcile the tab map with the browser's live page targets: adopt page
    /// targets this backend has not seen (popups), drop the ones the browser
    /// has closed. One protocol call, no attaching — `targetInfo` carries what
    /// a listing needs, including the structured opener relationship.
    async fn sync_targets(&self) -> BrowserResult<Vec<LiveTarget>> {
        let res = self
            .conn
            .call(None, "Target.getTargets", json!({}), ACTION_TIMEOUT)
            .await?;
        let mut live = Vec::new();
        if let Some(infos) = res.get("targetInfos").and_then(Value::as_array) {
            for t in infos {
                if t.get("type").and_then(Value::as_str) != Some("page") {
                    continue;
                }
                let url = t.get("url").and_then(Value::as_str).unwrap_or("");
                if url.starts_with("devtools://") || url.starts_with("chrome-extension://") {
                    continue;
                }
                if let Some(id) = t.get("targetId").and_then(Value::as_str) {
                    live.push(LiveTarget {
                        target_id: id.to_string(),
                        url: url.to_string(),
                        title: t
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        opener_id: t
                            .get("openerId")
                            .and_then(Value::as_str)
                            .filter(|id| !id.is_empty())
                            .map(str::to_string),
                    });
                }
            }
        }
        let mut tabs = self.tabs.lock().await;
        let removed: Vec<(String, TabId)> = tabs
            .iter()
            .filter(|(_, a)| !live.iter().any(|l| l.target_id == a.target_id))
            .map(|(tab, a)| (a.target_id.clone(), tab.clone()))
            .collect();
        for (_, tab) in &removed {
            tabs.remove(tab);
        }
        drop(tabs);
        if !removed.is_empty() {
            let mut closed = self.closed_targets.lock().await;
            for (target_id, tab) in removed {
                closed.push((target_id, tab));
            }
            if closed.len() > CLOSED_TARGET_HISTORY {
                let excess = closed.len() - CLOSED_TARGET_HISTORY;
                closed.drain(0..excess);
            }
        }
        let mut tabs = self.tabs.lock().await;
        for target in &live {
            if tabs.values().any(|a| a.target_id == target.target_id) {
                continue;
            }
            let tab = TabId::new(format!(
                "tab-{}",
                self.next_tab.fetch_add(1, Ordering::Relaxed)
            ));
            tabs.insert(
                tab,
                Attached {
                    target_id: target.target_id.clone(),
                    session_id: None,
                },
            );
        }
        Ok(live)
    }

    async fn remember_closed(&self, target_id: String, tab: TabId) {
        let mut closed = self.closed_targets.lock().await;
        closed.push((target_id, tab));
        if closed.len() > CLOSED_TARGET_HISTORY {
            let excess = closed.len() - CLOSED_TARGET_HISTORY;
            closed.drain(0..excess);
        }
    }

    async fn eval(&self, session: &str, expression: &str) -> BrowserResult<Value> {
        if !self.domains_of(session).await.runtime {
            return Err(BrowserError::Unsupported(
                "CDP Runtime domain is unavailable on this browser".into(),
            ));
        }
        let res = self
            .conn
            .call(
                Some(session),
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true,
                    "userGesture": true,
                }),
                ACTION_TIMEOUT,
            )
            .await?;
        if let Some(d) = res.get("exceptionDetails") {
            return Err(BrowserError::ActionFailed(format!(
                "page script failed: {}",
                d.get("text").and_then(Value::as_str).unwrap_or("exception")
            )));
        }
        Ok(res
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    /// Resolve a ref to a live remote object, or fail as stale. Never widens
    /// the query — a missing attribute is a missing element (§18).
    async fn object_for(&self, session: &str, r#ref: &str) -> BrowserResult<String> {
        let r#ref = crate::backend::ref_label(r#ref);
        // Two layers, in this order: the ref is escaped for CSS, then the
        // finished selector is emitted as a JSON string literal — which is
        // also a valid JS string literal. Neither layer can be escaped from.
        let selector = format!(
            "[data-leveler-ref={}]",
            crate::backend::css_string_literal(r#ref)
        );
        let expr = format!("document.querySelector({})", js_string_literal(&selector));
        let res = self
            .conn
            .call(
                Some(session),
                "Runtime.evaluate",
                json!({"expression": expr}),
                ACTION_TIMEOUT,
            )
            .await?;
        res.get("result")
            .and_then(|r| r.get("objectId"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| {
                BrowserError::RefStale(format!("{ref} matches no element in the current page"))
            })
    }

    async fn release(&self, session: &str, object_id: &str) {
        let _ = self
            .conn
            .call(
                Some(session),
                "Runtime.releaseObject",
                json!({"objectId": object_id}),
                ACTION_TIMEOUT,
            )
            .await;
    }

    async fn call_on(
        &self,
        session: &str,
        object_id: &str,
        function: &str,
        args: Vec<Value>,
    ) -> BrowserResult<Value> {
        let res = self
            .conn
            .call(
                Some(session),
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object_id,
                    "functionDeclaration": function,
                    "arguments": args.into_iter().map(|v| json!({"value": v})).collect::<Vec<_>>(),
                    "returnByValue": true,
                    "userGesture": true,
                }),
                ACTION_TIMEOUT,
            )
            .await?;
        if let Some(d) = res.get("exceptionDetails") {
            return Err(BrowserError::ActionFailed(format!(
                "element script failed: {}",
                d.get("text").and_then(Value::as_str).unwrap_or("exception")
            )));
        }
        Ok(res
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    /// The element's viewport centre, after scrolling it into view.
    async fn centre_of(&self, session: &str, object_id: &str) -> BrowserResult<(f64, f64)> {
        self.call_on(
            session,
            object_id,
            "function(){ this.scrollIntoView({block:'center', inline:'center'}); }",
            vec![],
        )
        .await?;
        let model = self
            .conn
            .call(
                Some(session),
                "DOM.getBoxModel",
                json!({"objectId": object_id}),
                ACTION_TIMEOUT,
            )
            .await?;
        let quad = model
            .get("model")
            .and_then(|m| m.get("content"))
            .and_then(Value::as_array)
            .ok_or_else(|| {
                BrowserError::ActionFailed("element has no layout box to interact with".into())
            })?;
        if quad.len() < 8 {
            return Err(BrowserError::ActionFailed(
                "element has no layout box to interact with".into(),
            ));
        }
        let n = |i: usize| quad[i].as_f64().unwrap_or(0.0);
        Ok(((n(0) + n(4)) / 2.0, (n(1) + n(5)) / 2.0))
    }

    async fn mouse(
        &self,
        session: &str,
        kind: &str,
        x: f64,
        y: f64,
        clicks: u32,
    ) -> BrowserResult<()> {
        self.conn
            .call(
                Some(session),
                "Input.dispatchMouseEvent",
                json!({
                    "type": kind, "x": x, "y": y,
                    "button": if kind == "mouseMoved" { "none" } else { "left" },
                    "buttons": if kind == "mousePressed" { 1 } else { 0 },
                    "clickCount": clicks,
                }),
                ACTION_TIMEOUT,
            )
            .await?;
        Ok(())
    }

    async fn key(&self, session: &str, key: &str) -> BrowserResult<()> {
        let (code, vk, text) = key_descriptor(key);
        for kind in ["keyDown", "keyUp"] {
            let mut params = json!({
                "type": kind,
                "key": key,
                "code": code,
                "windowsVirtualKeyCode": vk,
                "nativeVirtualKeyCode": vk,
            });
            if kind == "keyDown"
                && let Some(t) = text
            {
                params["text"] = json!(t);
                params["unmodifiedText"] = json!(t);
            }
            self.conn
                .call(
                    Some(session),
                    "Input.dispatchKeyEvent",
                    params,
                    ACTION_TIMEOUT,
                )
                .await?;
        }
        Ok(())
    }
}

#[async_trait]
impl BrowserBackend for CdpBackend {
    fn protocol(&self) -> &'static str {
        "cdp"
    }

    async fn version(&self) -> Option<String> {
        self.version.clone()
    }

    async fn new_tab(&self) -> BrowserResult<TabId> {
        // Chrome starts with one page even for an isolated headless profile;
        // its URL varies by Chrome version (`about:blank`, `chrome://newtab/`,
        // and similar). Claim the existing runtime-owned page for the first
        // session instead of creating a second target that would later look
        // like a popup.
        if self.tabs.lock().await.is_empty() {
            let live = self.sync_targets().await?;
            if let Some(target) = live.first() {
                let tabs = self.tabs.lock().await;
                if let Some((tab, _)) = tabs
                    .iter()
                    .find(|(_, attached)| attached.target_id == target.target_id)
                {
                    return Ok(tab.clone());
                }
            }
        }
        let res = self
            .conn
            .call(
                None,
                "Target.createTarget",
                json!({"url": "about:blank"}),
                ACTION_TIMEOUT,
            )
            .await?;
        let target_id = res
            .get("targetId")
            .and_then(Value::as_str)
            .ok_or_else(|| BrowserError::ActionFailed("createTarget returned no id".into()))?
            .to_string();
        let session_id = Some(self.attach(&target_id).await?);
        let tab = TabId::new(format!(
            "tab-{}",
            self.next_tab.fetch_add(1, Ordering::Relaxed)
        ));
        self.tabs.lock().await.insert(
            tab.clone(),
            Attached {
                target_id,
                session_id,
            },
        );
        Ok(tab)
    }

    async fn close_tab(&self, tab: &TabId) -> BrowserResult<()> {
        let target_id = self
            .tabs
            .lock()
            .await
            .get(tab)
            .map(|a| a.target_id.clone())
            .ok_or_else(|| BrowserError::TabClosed(format!("unknown tab {tab}")))?;
        self.conn
            .call(
                None,
                "Target.closeTarget",
                json!({"targetId": target_id}),
                ACTION_TIMEOUT,
            )
            .await?;
        let removed = self.tabs.lock().await.remove(tab);
        if let Some(attached) = removed {
            self.remember_closed(attached.target_id, tab.clone()).await;
        }
        Ok(())
    }

    async fn list_tabs(&self) -> BrowserResult<Vec<RawTab>> {
        let live = self.sync_targets().await?;
        let tabs = self.tabs.lock().await;
        let closed = self.closed_targets.lock().await;
        let mut target_to_tab: HashMap<&str, &TabId> = HashMap::new();
        for (tab, attached) in tabs.iter() {
            target_to_tab.insert(attached.target_id.as_str(), tab);
        }
        let mut out = Vec::new();
        for target in &live {
            let Some(tab) = target_to_tab.get(target.target_id.as_str()) else {
                continue;
            };
            let opener = target.opener_id.as_deref().and_then(|opener_id| {
                target_to_tab
                    .get(opener_id)
                    .map(|tab| (*tab).clone())
                    .or_else(|| {
                        closed
                            .iter()
                            .rev()
                            .find(|(target_id, _)| target_id == opener_id)
                            .map(|(_, tab)| tab.clone())
                    })
            });
            out.push(RawTab {
                tab: (*tab).clone(),
                url: target.url.clone(),
                title: target.title.clone(),
                opener,
            });
        }
        out.sort_by(|a, b| a.tab.cmp(&b.tab));
        Ok(out)
    }

    async fn navigate(&self, tab: &TabId, url: &str) -> BrowserResult<()> {
        let session = self.session_of(tab).await?;
        if !self.domains_of(&session).await.page {
            return Err(BrowserError::Unsupported(
                "CDP Page domain is unavailable on this browser".into(),
            ));
        }
        let before_network = if self.block_metadata {
            self.conn.network_len(&session).await
        } else {
            0
        };
        let res = if self.block_metadata {
            let mut metadata_rx = self.conn.metadata_requests.subscribe();
            let navigation = self.conn.call(
                Some(&session),
                "Page.navigate",
                json!({"url": url}),
                NAV_TIMEOUT,
            );
            tokio::pin!(navigation);
            tokio::select! {
                biased;
                event = metadata_rx.recv() => match event {
                    Ok(target) => {
                        let _ = self
                            .conn
                            .call(
                                Some(&session),
                                "Page.navigate",
                                json!({"url": "about:blank"}),
                                Duration::from_secs(2),
                            )
                            .await;
                        return Err(BrowserError::Denied(format!(
                            "navigation redirected to cloud instance-metadata address: {target}"
                        )));
                    }
                    Err(_) => navigation.await,
                },
                res = &mut navigation => res,
            }
        } else {
            self.conn
                .call(
                    Some(&session),
                    "Page.navigate",
                    json!({"url": url}),
                    NAV_TIMEOUT,
                )
                .await
        };
        if self.block_metadata {
            let requested = self.conn.network_urls_since(&session, before_network).await;
            if let Some(target) = requested
                .iter()
                .find(|target| crate::session::is_metadata_url(target))
            {
                let _ = self
                    .conn
                    .call(
                        Some(&session),
                        "Page.navigate",
                        json!({"url": "about:blank"}),
                        Duration::from_secs(2),
                    )
                    .await;
                return Err(BrowserError::Denied(format!(
                    "navigation redirected to cloud instance-metadata address: {target}"
                )));
            }
        }
        let res = res?;
        if let Some(err) = res.get("errorText").and_then(Value::as_str) {
            if self.block_metadata && err == "net::ERR_BLOCKED_BY_CLIENT" {
                return Err(BrowserError::Denied(format!(
                    "navigation to {url} was blocked by the browser metadata URL policy: {err}"
                )));
            }
            return Err(BrowserError::ActionFailed(format!(
                "navigation to {url} failed: {err}"
            )));
        }
        self.await_ready(&session, NAV_TIMEOUT).await
    }

    async fn reload(&self, tab: &TabId) -> BrowserResult<()> {
        let session = self.session_of(tab).await?;
        self.conn
            .call(Some(&session), "Page.reload", json!({}), NAV_TIMEOUT)
            .await?;
        self.await_ready(&session, NAV_TIMEOUT).await
    }

    async fn locate(&self, tab: &TabId) -> BrowserResult<(String, String)> {
        let session = self.session_of(tab).await?;
        self.locate_session(&session).await
    }

    async fn snapshot(&self, tab: &TabId, generation: u64) -> BrowserResult<RawSnapshot> {
        let session = self.session_of(tab).await?;
        let value = self.eval(&session, &snapshot_script(generation)).await?;
        raw_snapshot_from(value)
    }

    async fn commit_snapshot(&self, tab: &TabId, generation: u64) -> BrowserResult<()> {
        let session = self.session_of(tab).await?;
        let ok = self
            .eval(&session, &commit_snapshot_script(generation))
            .await?;
        if ok.as_bool() != Some(true) {
            return Err(BrowserError::ActionFailed(
                "snapshot page state changed before commit".into(),
            ));
        }
        Ok(())
    }

    async fn act(&self, tab: &TabId, act: &Act<'_>) -> BrowserResult<()> {
        let session = self.session_of(tab).await?;
        match act {
            Act::Click { r#ref } => {
                let obj = self.object_for(&session, r#ref).await?;
                let out = async {
                    if self.block_metadata {
                        let target = self
                            .call_on(
                                &session,
                                &obj,
                                "function(){ var a=this.closest && this.closest('a[href]'); \
                                 if (a) return a.href; var f=this.closest && this.closest('form[action]'); \
                                 return f ? f.action : ''; }",
                                vec![],
                            )
                            .await?;
                        if let Some(url) = target.as_str()
                            && crate::session::is_metadata_url(url)
                        {
                            return Err(BrowserError::Denied(format!(
                                "click target {url} is a cloud instance-metadata address"
                            )));
                        }
                    }
                    let (x, y) = self.centre_of(&session, &obj).await?;
                    self.mouse(&session, "mouseMoved", x, y, 0).await?;
                    self.mouse(&session, "mousePressed", x, y, 1).await?;
                    self.mouse(&session, "mouseReleased", x, y, 1).await
                }
                .await;
                self.release(&session, &obj).await;
                out
            }
            Act::Fill { r#ref, text } | Act::Type { r#ref, text } => {
                let append = matches!(act, Act::Type { .. });
                let obj = self.object_for(&session, r#ref).await?;
                let out = async {
                    self.conn
                        .call(
                            Some(&session),
                            "DOM.focus",
                            json!({"objectId": obj}),
                            ACTION_TIMEOUT,
                        )
                        .await?;
                    // Replace = select the existing value first, so the real
                    // insert overwrites it; append = caret to the end.
                    let f = if append {
                        "function(){ if (this.setSelectionRange && this.value != null) \
                         this.setSelectionRange(this.value.length, this.value.length); }"
                    } else {
                        "function(){ if (this.select) this.select(); \
                         else if (this.isContentEditable) document.getSelection().selectAllChildren(this); }"
                    };
                    self.call_on(&session, &obj, f, vec![]).await?;
                    self.conn
                        .call(
                            Some(&session),
                            "Input.insertText",
                            json!({"text": text}),
                            ACTION_TIMEOUT,
                        )
                        .await?;
                    Ok::<(), BrowserError>(())
                }
                .await;
                self.release(&session, &obj).await;
                out
            }
            Act::Press { r#ref, key } => {
                if let Some(r) = r#ref {
                    let obj = self.object_for(&session, r).await?;
                    let _ = self
                        .conn
                        .call(
                            Some(&session),
                            "DOM.focus",
                            json!({"objectId": obj}),
                            ACTION_TIMEOUT,
                        )
                        .await;
                    self.release(&session, &obj).await;
                }
                self.key(&session, key).await
            }
            Act::Select { r#ref, values } => {
                let obj = self.object_for(&session, r#ref).await?;
                let out = self
                    .call_on(&session, &obj, &select_fn(), vec![json!(values)])
                    .await
                    .and_then(select_outcome);
                self.release(&session, &obj).await;
                out
            }
            Act::Scroll { r#ref, dx, dy } => {
                let (x, y) = match r#ref {
                    Some(r) => {
                        let obj = self.object_for(&session, r).await?;
                        let c = self.centre_of(&session, &obj).await;
                        self.release(&session, &obj).await;
                        c?
                    }
                    None => {
                        let v = self.eval(&session, "[innerWidth/2, innerHeight/2]").await?;
                        let a = v.as_array().cloned().unwrap_or_default();
                        (
                            a.first().and_then(Value::as_f64).unwrap_or(0.0),
                            a.get(1).and_then(Value::as_f64).unwrap_or(0.0),
                        )
                    }
                };
                self.conn
                    .call(
                        Some(&session),
                        "Input.dispatchMouseEvent",
                        json!({"type":"mouseWheel","x":x,"y":y,"deltaX":dx,"deltaY":dy}),
                        ACTION_TIMEOUT,
                    )
                    .await?;
                Ok(())
            }
        }
    }

    async fn screenshot(&self, tab: &TabId) -> BrowserResult<String> {
        let session = self.session_of(tab).await?;
        if !self.domains_of(&session).await.page {
            return Err(BrowserError::Unsupported(
                "CDP Page domain is unavailable on this browser".into(),
            ));
        }
        let res = self
            .conn
            .call(
                Some(&session),
                "Page.captureScreenshot",
                json!({"format": "png"}),
                ACTION_TIMEOUT,
            )
            .await?;
        res.get("data")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| BrowserError::ActionFailed("no screenshot data".into()))
    }

    async fn inspect(&self, tab: &TabId, kind: InspectKind) -> BrowserResult<InspectReport> {
        let session = self.session_of(tab).await?;
        let domains = self.domains_of(&session).await;
        match kind {
            InspectKind::Console | InspectKind::PageErrors if !domains.runtime => {
                return Err(BrowserError::Unsupported(format!(
                    "CDP Runtime domain is unavailable on this browser; cannot observe {}",
                    kind.as_str()
                )));
            }
            InspectKind::Network if !domains.network => {
                return Err(BrowserError::Unsupported(
                    "CDP Network domain is unavailable on this browser; cannot observe network"
                        .into(),
                ));
            }
            _ => {}
        }
        let map = self.conn.observations.lock().await;
        let obs = map.get(&session);
        Ok(match kind {
            InspectKind::Console => {
                InspectReport::Console(obs.map(|o| o.console.clone()).unwrap_or_default())
            }
            InspectKind::PageErrors => {
                InspectReport::Console(obs.map(|o| o.page_errors.clone()).unwrap_or_default())
            }
            InspectKind::Network => {
                InspectReport::Network(obs.map(|o| o.network.clone()).unwrap_or_default())
            }
        })
    }

    async fn is_live(&self) -> bool {
        if self.conn.is_dead() || self.conn.closing.load(Ordering::SeqCst) {
            return false;
        }
        // A browser process that already exited can never answer again, even
        // if the socket reader has not yet observed the close. Checking the
        // owned child makes status truth independent of event timing.
        match self.process.try_wait().await {
            Ok(Some(_)) => {
                self.conn.closing.store(true, Ordering::SeqCst);
                mark_dead(
                    &self.conn.pending,
                    &self.conn.dead,
                    "the browser process exited",
                );
                false
            }
            Ok(None) => true,
            Err(_) => false,
        }
    }

    async fn shutdown(&self) {
        if self.shutdown_done.load(Ordering::SeqCst) {
            return;
        }
        let _gate = self.shutdown_gate.lock().await;
        if self.shutdown_done.load(Ordering::SeqCst) {
            return;
        }
        // Refuse new operations first, then ask the browser to close through
        // its own protocol and let it exit on its own. Only a browser that
        // fails to exit within the budget is escalated to signals.
        self.conn.closing.store(true, Ordering::SeqCst);
        let _ = self
            .conn
            .call_closing(None, "Browser.close", json!({}), BROWSER_CLOSE_TIMEOUT)
            .await;
        self.process
            .finish_shutdown(GRACEFUL_EXIT_TIMEOUT, TERM_EXIT_TIMEOUT, KILL_EXIT_TIMEOUT)
            .await;
        mark_dead(
            &self.conn.pending,
            &self.conn.dead,
            "the browser was shut down",
        );
        self.shutdown_done.store(true, Ordering::SeqCst);
    }
}

impl CdpBackend {
    async fn locate_session(&self, session: &str) -> BrowserResult<(String, String)> {
        let v = self
            .eval(session, "[location.href, document.title]")
            .await?;
        let a = v.as_array().cloned().unwrap_or_default();
        Ok((
            a.first().and_then(Value::as_str).unwrap_or("").to_string(),
            a.get(1).and_then(Value::as_str).unwrap_or("").to_string(),
        ))
    }

    /// Wait until the document has parsed. Polling, deliberately: a one-shot
    /// wait needs no event subscription and cannot lose a race with one.
    async fn await_ready(&self, session: &str, timeout: Duration) -> BrowserResult<()> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Ok(v) = self.eval(session, "document.readyState").await
                && matches!(v.as_str(), Some("interactive") | Some("complete"))
            {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(BrowserError::Timeout {
                    stage: "navigate".into(),
                    message: "the document did not finish parsing".into(),
                });
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// The CDP wrapper around the shared `<select>` body.
fn select_fn() -> String {
    format!(
        "function(values){{ var el = this; {} }}",
        crate::backend::SELECT_BODY
    )
}

fn select_outcome(v: Value) -> BrowserResult<()> {
    if v.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    Err(BrowserError::ActionFailed(format!(
        "select failed: {}",
        v.get("why").and_then(Value::as_str).unwrap_or("unknown")
    )))
}

fn raw_snapshot_from(value: Value) -> BrowserResult<RawSnapshot> {
    let get = |k: &str| {
        value
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let num = |k: &str| value.get(k).and_then(Value::as_u64).unwrap_or(0) as usize;
    if value.is_null() {
        return Err(BrowserError::ActionFailed(
            "the snapshot script returned nothing".into(),
        ));
    }
    Ok(RawSnapshot {
        url: get("url"),
        title: get("title"),
        text: get("text"),
        nodes: num("nodes"),
        total: num("total"),
    })
}

/// The flags CodeLeveler starts a CDP browser with. Deliberately short: a
/// remote-debugging port, an isolated profile, and the first-run interstitials
/// off. Nothing here changes what the page can reach.
fn launch_args(profile_dir: &Path, mode: BrowserMode) -> Vec<String> {
    let mut args = vec![
        "--remote-debugging-port=0".into(),
        format!("--user-data-dir={}", profile_dir.display()),
    ];
    if mode == BrowserMode::Headless {
        args.push("--headless=new".into());
    }
    args.extend([
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--disable-search-engine-choice-screen".into(),
        // Driver-owned isolated profiles must not touch the user's login
        // keychain; with an isolated HOME macOS Chrome otherwise stalls
        // navigation waiting for keychain access.
        "--use-mock-keychain".into(),
    ]);
    args
}

/// Wait for the DevTools endpoint while also observing the child process.
/// An exited child can never publish a later endpoint, so its exit is reported
/// immediately with the exit status and a bounded stderr excerpt.
async fn wait_for_devtools(
    process: &BrowserProcess,
    port_file: &Path,
    executable: &Path,
    timeout: Duration,
    previous: Option<&[u8]>,
) -> BrowserResult<String> {
    let deadline = Instant::now() + timeout;
    loop {
        match process.try_wait().await {
            Ok(Some(status)) => return Err(process.exited(executable, status).await),
            Ok(None) => {}
            Err(error) => {
                return Err(BrowserError::LaunchFailed(format!(
                    "cannot observe {}: {error}",
                    executable_label(executable)
                )));
            }
        }
        if let Ok(bytes) = std::fs::read(port_file) {
            let stale = previous.is_some_and(|prev| prev == bytes.as_slice());
            if !stale && let Ok(text) = String::from_utf8(bytes) {
                let mut lines = text.lines();
                if let (Some(port), Some(path)) = (lines.next(), lines.next())
                    && !port.trim().is_empty()
                {
                    return Ok(format!("ws://127.0.0.1:{}{}", port.trim(), path.trim()));
                }
            }
        }
        if Instant::now() >= deadline {
            return Err(BrowserError::Timeout {
                stage: "launch".into(),
                message: format!(
                    "{} did not publish a DevTools endpoint within {}s",
                    executable_label(executable),
                    timeout.as_secs()
                ),
            });
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// A JS string literal. JSON's string encoding is a subset of JavaScript's,
/// so serialising through `Value::String` produces a literal the page parses
/// identically — with every quote and backslash escaped.
fn js_string_literal(s: &str) -> String {
    Value::String(s.to_string()).to_string()
}

/// `code` / virtual key / text for the keys an agent presses.
fn key_descriptor(key: &str) -> (&'static str, u32, Option<&'static str>) {
    match key {
        "Enter" => ("Enter", 13, Some("\r")),
        "Tab" => ("Tab", 9, Some("\t")),
        "Escape" => ("Escape", 27, None),
        "Backspace" => ("Backspace", 8, None),
        "Delete" => ("Delete", 46, None),
        "ArrowUp" => ("ArrowUp", 38, None),
        "ArrowDown" => ("ArrowDown", 40, None),
        "ArrowLeft" => ("ArrowLeft", 37, None),
        "ArrowRight" => ("ArrowRight", 39, None),
        "Home" => ("Home", 36, None),
        "End" => ("End", 35, None),
        "PageUp" => ("PageUp", 33, None),
        "PageDown" => ("PageDown", 34, None),
        " " | "Space" => ("Space", 32, Some(" ")),
        _ => ("", 0, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ref that tries to close the attribute selector and add a second one
    /// must end up inert inside a single string, at BOTH layers.
    #[test]
    fn a_ref_cannot_break_out_of_the_page_expression() {
        for hostile in [
            r#"a"] ,*[x="#,
            r#"a']  ,*[x='"#,
            r#"a\"] ,*[x=\""#,
            r#"'; alert(1); '"#,
        ] {
            let selector = format!(
                "[data-leveler-ref={}]",
                crate::backend::css_string_literal(hostile)
            );
            let expr = format!("document.querySelector({})", js_string_literal(&selector));
            // The whole expression is one call on one string literal: the only
            // unescaped quotes are the two that delimit it.
            let head = "document.querySelector(\"";
            assert!(expr.starts_with(head) && expr.ends_with("\")"), "{expr}");
            let inner = &expr[head.len()..expr.len() - 2];
            let mut chars = inner.chars().peekable();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    chars.next();
                } else {
                    assert_ne!(c, '"', "an unescaped quote closes the literal: {expr}");
                }
            }
        }
    }

    #[test]
    fn launch_args_carry_the_profile_and_ask_for_an_ephemeral_port() {
        let args = launch_args(Path::new("/tmp/p"), BrowserMode::Headless);
        assert!(args.iter().any(|a| a == "--remote-debugging-port=0"));
        assert!(args.iter().any(|a| a == "--user-data-dir=/tmp/p"));
    }

    #[test]
    fn headed_launch_args_omit_the_headless_flag_only() {
        let headless = launch_args(Path::new("/tmp/p"), BrowserMode::Headless);
        let headed = launch_args(Path::new("/tmp/p"), BrowserMode::Headed);
        assert!(headless.iter().any(|a| a == "--headless=new"));
        assert!(!headed.iter().any(|a| a == "--headless=new"));
        assert!(headed.iter().any(|a| a == "--remote-debugging-port=0"));
        assert!(headed.iter().any(|a| a == "--user-data-dir=/tmp/p"));
    }

    #[test]
    fn launch_args_keep_the_driver_owned_profile_off_the_login_keychain() {
        let args = launch_args(Path::new("/tmp/p"), BrowserMode::Headless);
        assert!(args.iter().any(|a| a == "--use-mock-keychain"));
    }

    #[test]
    fn named_keys_carry_a_virtual_key_code() {
        assert_eq!(key_descriptor("Enter").1, 13);
        assert_eq!(key_descriptor("ArrowDown").1, 40);
        assert_eq!(key_descriptor("Escape").2, None);
        assert_eq!(key_descriptor("Enter").2, Some("\r"));
    }

    #[test]
    fn a_protocol_error_about_a_missing_node_is_a_stale_ref() {
        let e = map_protocol_error(&json!({"message":"No node with given id found"}));
        assert!(matches!(e, BrowserError::RefStale(_)), "{e:?}");
        let e = map_protocol_error(&json!({"message":"Target closed"}));
        assert!(matches!(e, BrowserError::TabClosed(_)), "{e:?}");
    }

    #[cfg(unix)]
    fn test_env() -> EnvSnapshot {
        EnvSnapshot::new(
            std::env::vars_os(),
            std::env::current_dir().unwrap_or_default(),
            std::env::temp_dir(),
        )
    }

    #[cfg(unix)]
    fn r1a_fixture(name: &str, body: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("leveler-cdp-r1a-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("chromium");
        std::fs::write(&exe, body).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        (root.clone(), exe)
    }

    #[cfg(unix)]
    fn r1a_pid_alive(pid: i32) -> bool {
        pid > 0 && unsafe { libc::kill(pid, 0) } == 0
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn r1a_failed_launch_returns_fast_with_exit_reason() {
        let (root, exe) = r1a_fixture("fast-exit", "#!/bin/sh\nexit 7\n");
        let profile = root.join("profile");
        let started = Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            CdpBackend::launch_with_metadata_block(&exe, &profile, &test_env(), true),
        )
        .await;
        let elapsed = started.elapsed();
        let _ = std::fs::remove_dir_all(&root);
        let result = result.expect("launch must return before the 2s watchdog");
        let error = result.err().expect("exiting child cannot launch");
        let text = error.to_string();
        assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
        assert!(text.contains("exited") || text.contains("exit"), "{text}");
        assert!(text.contains('7'), "{text}");
        assert!(text.contains("chromium"), "{text}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn r1a_launch_scrubs_environment_and_keeps_minimal_host_env() {
        let env_dump =
            std::env::temp_dir().join(format!("leveler-cdp-r1a-env-{}.txt", std::process::id()));
        let body = format!(
            "#!/bin/sh\necho \"SECRET=$R1A_PROBE_SECRET\" > '{}'\necho \"PATH=$PATH\" >> '{}'\necho \"HOME=$HOME\" >> '{}'\nexit 7\n",
            env_dump.display(),
            env_dump.display(),
            env_dump.display()
        );
        let (root, exe) = r1a_fixture("env", &body);
        let envfile = env_dump.clone();
        let profile = root.join("profile");
        let marker = format!("r1a-secret-{}", std::process::id());
        unsafe { std::env::set_var("R1A_PROBE_SECRET", &marker) };
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            CdpBackend::launch_with_metadata_block(&exe, &profile, &test_env(), true),
        )
        .await;
        let leaked = std::fs::read_to_string(&envfile).unwrap_or_default();
        unsafe { std::env::remove_var("R1A_PROBE_SECRET") };
        let _ = std::fs::remove_file(&envfile);
        let _ = std::fs::remove_dir_all(&root);
        assert!(!leaked.contains(&marker), "secret leaked: {leaked}");
        assert!(result.is_ok(), "launch should return quickly (Err)");
        assert!(result.unwrap().is_err());
        assert!(leaked.contains("PATH="), "{leaked}");
        assert!(leaked.contains("HOME="), "{leaked}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn r1a_failed_launch_reaps_descendants() {
        let pidfile =
            std::env::temp_dir().join(format!("leveler-cdp-r1a-orphan-{}.pid", std::process::id()));
        let _ = std::fs::remove_file(&pidfile);
        let (root, exe) = r1a_fixture(
            "orphan",
            &format!(
                "#!/bin/sh\nsleep 60 &\necho $! > '{}'\nexit 7\n",
                pidfile.display()
            ),
        );
        let profile = root.join("profile");
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            CdpBackend::launch_with_metadata_block(&exe, &profile, &test_env(), true),
        )
        .await;
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .unwrap_or_default()
            .trim()
            .parse()
            .unwrap_or(0);
        let _ = std::fs::remove_file(&pidfile);
        let alive = r1a_pid_alive(pid);
        if alive {
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        let _ = std::fs::remove_dir_all(&root);
        assert!(!alive, "descendant {pid} survived failed launch");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn r1a_cancelled_launch_reaps_process_tree_and_preserves_unrelated() {
        let pidfile =
            std::env::temp_dir().join(format!("leveler-cdp-r1a-cancel-{}.pid", std::process::id()));
        let _ = std::fs::remove_file(&pidfile);
        let (root, exe) = r1a_fixture(
            "cancel",
            &format!(
                "#!/bin/sh\nsleep 60 &\necho $! > '{}'\nwait\n",
                pidfile.display()
            ),
        );
        let profile = root.join("profile");
        let mut unrelated = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .expect("spawn unrelated sleep");
        let unrelated_pid = unrelated.id() as i32;
        let timed = tokio::time::timeout(
            Duration::from_millis(400),
            CdpBackend::launch_with_metadata_block(&exe, &profile, &test_env(), true),
        )
        .await;
        assert!(timed.is_err(), "script never publishes DevTools");
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .unwrap_or_default()
            .trim()
            .parse()
            .unwrap_or(0);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let descendant_alive = r1a_pid_alive(pid);
        let unrelated_alive = r1a_pid_alive(unrelated_pid);
        if descendant_alive {
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        let _ = unrelated.kill();
        let _ = unrelated.wait();
        let _ = std::fs::remove_file(&pidfile);
        let _ = std::fs::remove_dir_all(&root);
        assert!(
            !descendant_alive,
            "descendant {pid} survived cancelled launch"
        );
        assert!(
            unrelated_alive,
            "unrelated process {unrelated_pid} was killed"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn r1a_version_only_program_fails_fast_and_is_not_verified() {
        let (root, exe) = r1a_fixture(
            "version-only",
            "#!/bin/sh
echo 'Chromium 159.0.8154.112'
exit 0
",
        );
        let profile = root.join("profile");
        let started = Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            CdpBackend::launch_with_metadata_block(&exe, &profile, &test_env(), true),
        )
        .await
        .expect("a version-only program must not hold the 30s launch timeout");
        let elapsed = started.elapsed();
        let error = result
            .err()
            .expect("printing a version is not an automation handshake");
        assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
        let text = error.to_string();
        assert!(
            text.contains("exit code 0") || text.contains("exited"),
            "{text}"
        );
        assert!(text.contains("chromium"), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn r1a_handshake_failure_reaps_the_owned_process() {
        let pidfile = std::env::temp_dir().join(format!(
            "leveler-cdp-r1a-handshake-{}.pid",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&pidfile);
        let (root, exe) = r1a_fixture(
            "handshake",
            "#!/bin/sh
sleep 60
",
        );
        let profile = root.join("profile");
        let body = format!(
            "#!/bin/sh\necho $$ > '{}'\nmkdir -p '{}'\nprintf '1\\n/devtools/browser/missing\\n' > '{}/DevToolsActivePort'\nsleep 60\n",
            pidfile.display(),
            profile.display(),
            profile.display()
        );
        std::fs::write(&exe, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let started = Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            CdpBackend::launch_with_metadata_block(&exe, &profile, &test_env(), true),
        )
        .await
        .expect("a refused DevTools handshake must return quickly");
        assert!(started.elapsed() < Duration::from_secs(3));
        let error = result
            .err()
            .expect("unreachable DevTools endpoint is not a session");
        assert!(error.to_string().contains("CDP connect"), "{error}");
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .unwrap_or_default()
            .trim()
            .parse()
            .unwrap_or(0);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !r1a_pid_alive(pid),
            "owned browser {pid} survived handshake failure"
        );
        let _ = std::fs::remove_file(&pidfile);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn r1a_launch_timeout_is_distinct_and_reap_is_idempotent() {
        let pidfile = std::env::temp_dir().join(format!(
            "leveler-cdp-r1a-timeout-{}.pid",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&pidfile);
        let (root, exe) = r1a_fixture(
            "timeout",
            &format!(
                "#!/bin/sh\necho $$ > '{}'\nsleep 60 &\nwait\n",
                pidfile.display()
            ),
        );
        let profile = root.join("profile");
        let process =
            BrowserProcess::spawn(&exe, &["--user-data-dir=x".into()], &test_env()).unwrap();
        let error = wait_for_devtools(
            &process,
            &profile.join("DevToolsActivePort"),
            &exe,
            Duration::from_millis(150),
            None,
        )
        .await
        .expect_err("a silent child times out at launch");
        assert!(
            matches!(&error, BrowserError::Timeout { stage, .. } if stage == "launch"),
            "{error:?}"
        );
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .unwrap_or_default()
            .trim()
            .parse()
            .unwrap_or(0);
        process.reap().await;
        process.reap().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !r1a_pid_alive(pid),
            "launch timeout left browser {pid} alive"
        );
        let _ = std::fs::remove_file(&pidfile);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn r1a_dropping_process_kills_the_owned_group_without_async_shutdown() {
        let pidfile =
            std::env::temp_dir().join(format!("leveler-cdp-r1a-drop-{}.pid", std::process::id()));
        let _ = std::fs::remove_file(&pidfile);
        let (root, exe) = r1a_fixture(
            "drop",
            &format!(
                "#!/bin/sh\necho $$ > '{}'\nsleep 60 &\necho $! >> '{}'\nwait\n",
                pidfile.display(),
                pidfile.display()
            ),
        );
        let env = test_env();
        let process = BrowserProcess::spawn(&exe, &["--user-data-dir=x".into()], &env).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while std::fs::read_to_string(&pidfile)
            .map(|s| s.lines().count())
            .unwrap_or(0)
            < 2
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        let pids: Vec<i32> = std::fs::read_to_string(&pidfile)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.trim().parse().ok())
            .collect();
        assert_eq!(
            pids.len(),
            2,
            "fixture must record browser and descendant: {pids:?}"
        );
        drop(process);
        let deadline = Instant::now() + Duration::from_secs(2);
        while pids.iter().any(|pid| r1a_pid_alive(*pid)) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        for pid in &pids {
            assert!(
                !r1a_pid_alive(*pid),
                "Drop left process {pid} alive: {}",
                std::process::Command::new("ps")
                    .args(["-o", "pid=,stat=,args=", "-p", &pid.to_string()])
                    .output()
                    .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
                    .unwrap_or_default()
            );
        }
        let _ = std::fs::remove_file(&pidfile);
        let _ = std::fs::remove_dir_all(&root);
    }

    async fn ws_test_server(
        handle: impl FnOnce(tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) + Send + 'static,
    ) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            handle(ws);
        });
        format!("ws://{addr}")
    }

    fn pending_len(conn: &Connection) -> usize {
        conn.pending
            .lock()
            .map(|map| map.len())
            .unwrap_or(usize::MAX)
    }

    #[tokio::test]
    async fn r1a_dropped_cdp_call_removes_pending_entry_and_late_reply_is_ignored() {
        use futures_util::StreamExt;
        let (first_seen_tx, first_seen_rx) = oneshot::channel();
        let url = ws_test_server(move |mut ws| {
            tokio::spawn(async move {
                let first = ws.next().await.unwrap().unwrap();
                let first: Value = tungstenite::Message::into_text(first)
                    .map(|text| serde_json::from_str(&text).unwrap())
                    .unwrap();
                let first_id = first["id"].as_u64().unwrap();
                let _ = first_seen_tx.send(());
                // Late reply for the abandoned call arrives after cancellation.
                let _ = ws
                    .send(tungstenite::Message::Text(
                        json!({"id": first_id, "result": {"late": true}})
                            .to_string()
                            .into(),
                    ))
                    .await;
                let second = ws.next().await.unwrap().unwrap();
                let second: Value = tungstenite::Message::into_text(second)
                    .map(|text| serde_json::from_str(&text).unwrap())
                    .unwrap();
                let second_id = second["id"].as_u64().unwrap();
                assert!(second_id > first_id, "request ids must never be reused");
                let _ = ws
                    .send(tungstenite::Message::Text(
                        json!({"id": second_id, "result": {"ok": 2}})
                            .to_string()
                            .into(),
                    ))
                    .await;
                while let Some(Ok(_)) = ws.next().await {}
            });
        })
        .await;

        let conn = Connection::open(&url).await.unwrap();
        let call_conn = conn.clone();
        let task = tokio::spawn(async move {
            call_conn
                .call(None, "Slow.first", json!({}), Duration::from_secs(30))
                .await
        });
        first_seen_rx.await.unwrap();
        task.abort();
        let _ = task.await;
        assert_eq!(pending_len(&conn), 0, "cancelled call left a pending entry");
        let second = conn
            .call(None, "Fast.second", json!({}), Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(second, json!({"ok": 2}));
        assert_eq!(pending_len(&conn), 0);
    }

    #[tokio::test]
    async fn r1a_cdp_timeout_and_disconnect_release_all_waiters() {
        use futures_util::StreamExt;
        // Timeout path.
        let url = ws_test_server(|mut ws| {
            tokio::spawn(async move {
                let _ = ws.next().await;
                while let Some(Ok(_)) = ws.next().await {}
            });
        })
        .await;
        let conn = Connection::open(&url).await.unwrap();
        let timed = conn
            .call(None, "Never.answer", json!({}), Duration::from_millis(80))
            .await;
        assert!(
            matches!(timed, Err(BrowserError::Timeout { .. })),
            "{timed:?}"
        );
        assert_eq!(pending_len(&conn), 0, "timed out call left pending entry");

        // Disconnect path: server closes after receiving the request.
        let url = ws_test_server(|mut ws| {
            tokio::spawn(async move {
                let first = ws.next().await.unwrap().unwrap();
                let _ = first;
                let _ = ws.close(None).await;
            });
        })
        .await;
        let conn = Connection::open(&url).await.unwrap();
        let closed = conn
            .call(None, "Disconnect.call", json!({}), Duration::from_secs(2))
            .await;
        assert!(
            matches!(closed, Err(BrowserError::Disconnected(_))),
            "{closed:?}"
        );
        assert_eq!(pending_len(&conn), 0, "disconnect left pending entry");
        assert!(conn.is_dead());
    }

    #[test]
    fn select_reports_a_miss_instead_of_claiming_success() {
        assert!(select_outcome(json!({"ok": true})).is_ok());
        let e = select_outcome(json!({"ok": false, "why": "no option matched"})).unwrap_err();
        assert!(e.to_string().contains("no option matched"), "{e}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn second_launch_on_held_profile_is_busy_and_never_touches_the_port_file() {
        let (root, exe) = r1a_fixture("profile-busy", "");
        let profile = root.join("profile");
        std::fs::create_dir_all(&profile).unwrap();
        let port_file = profile.join("DevToolsActivePort");
        std::fs::write(&port_file, "4242\n/devtools/browser/first-instance\n").unwrap();
        let pid_marker = root.join("spawned");
        let body = format!(
            "#!/bin/sh\necho spawned > '{}'\nexit 0\n",
            pid_marker.display()
        );
        std::fs::write(&exe, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        // A real holder of this profile; the second launch must fail against it.
        let _held = ProfileLock::acquire(&profile).unwrap();
        let error = CdpBackend::launch_with_metadata_block(&exe, &profile, &test_env(), true)
            .await
            .err()
            .expect("busy profile must not launch");
        assert!(
            matches!(error, BrowserError::ProfileBusy(_)),
            "expected structured busy, got {error:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&port_file).unwrap(),
            "4242\n/devtools/browser/first-instance\n",
            "the owner's DevToolsActivePort must be untouched"
        );
        assert!(
            !pid_marker.exists(),
            "the second launch must not spawn a process on a busy profile"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn process_singleton_exit_is_reported_as_profile_busy() {
        let (root, exe) = r1a_fixture(
            "singleton-exit",
            "#!/bin/sh\necho 'Failed to create /tmp/private/profile/SingletonLock: File exists' >&2\nexit 21\n",
        );
        let profile = root.join("profile");
        let error = CdpBackend::launch_with_metadata_block(&exe, &profile, &test_env(), true)
            .await
            .err()
            .expect("exit 21 is not a usable launch");
        assert!(
            matches!(error, BrowserError::ProfileBusy(_)),
            "expected profile busy, got {error:?}"
        );
        assert!(
            !error.to_string().contains("/tmp/private"),
            "model-visible error must not leak profile paths: {error}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn graceful_shutdown_waits_for_natural_exit_and_flush() {
        let (root, exe) = r1a_fixture("slow-flush", "");
        let marker = root.join("flush-marker");
        let body = format!(
            "#!/bin/sh\nsleep 0.45\necho flushed > '{}'\nexit 0\n",
            marker.display()
        );
        std::fs::write(&exe, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let process = BrowserProcess::spawn(&exe, &[], &test_env()).unwrap();
        let started = Instant::now();
        process
            .finish_shutdown(
                Duration::from_secs(2),
                Duration::from_millis(200),
                Duration::from_millis(500),
            )
            .await;
        let elapsed = started.elapsed();
        assert!(
            marker.exists(),
            "shutdown killed the browser before it flushed its profile data"
        );
        assert!(
            elapsed >= Duration::from_millis(350),
            "graceful shutdown must actually wait for natural exit, got {elapsed:?}"
        );
        assert!(
            !r1a_pid_alive(process.pgid),
            "main process still alive after graceful shutdown"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn graceful_shutdown_escalates_when_browser_refuses_to_exit() {
        let pidfile = std::env::temp_dir().join(format!(
            "leveler-cdp-r3b0-ignore-{}.pid",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&pidfile);
        let (root, exe) = r1a_fixture(
            "ignore-term",
            &format!(
                "#!/bin/sh\ntrap '' TERM\necho $$ > '{}'\nsleep 60 &\necho $! >> '{}'\nwait\n",
                pidfile.display(),
                pidfile.display()
            ),
        );
        let process = BrowserProcess::spawn(&exe, &[], &test_env()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while std::fs::read_to_string(&pidfile)
            .map(|text| text.lines().count())
            .unwrap_or(0)
            < 2
            && Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let pids: Vec<i32> = std::fs::read_to_string(&pidfile)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.trim().parse().ok())
            .collect();
        assert_eq!(pids.len(), 2, "fixture pids: {pids:?}");
        let started = Instant::now();
        tokio::time::timeout(
            Duration::from_secs(3),
            process.finish_shutdown(
                Duration::from_millis(120),
                Duration::from_millis(120),
                Duration::from_millis(500),
            ),
        )
        .await
        .expect("shutdown must be bounded even for a stubborn browser");
        let elapsed = started.elapsed();
        assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
        tokio::time::sleep(Duration::from_millis(40)).await;
        for pid in &pids {
            assert!(
                !r1a_pid_alive(*pid),
                "process {pid} survived escalated shutdown"
            );
        }
        // Second call is a no-op.
        process
            .finish_shutdown(
                Duration::from_millis(50),
                Duration::from_millis(50),
                Duration::from_millis(50),
            )
            .await;
        let _ = std::fs::remove_file(&pidfile);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stale_port_file_is_not_read_as_this_launchs_endpoint() {
        let (root, exe) = r1a_fixture("stale-port", "#!/bin/sh\nsleep 60 & wait\n");
        let profile = root.join("profile");
        std::fs::create_dir_all(&profile).unwrap();
        let port_file = profile.join("DevToolsActivePort");
        let stale = b"4242\n/devtools/browser/stale-instance\n";
        std::fs::write(&port_file, stale).unwrap();
        let process = BrowserProcess::spawn(&exe, &[], &test_env()).unwrap();
        let error = wait_for_devtools(
            &process,
            &port_file,
            &exe,
            Duration::from_millis(250),
            Some(stale),
        )
        .await
        .expect_err("a stale endpoint must not become this launch's connection");
        assert!(
            matches!(&error, BrowserError::Timeout { stage, .. } if stage == "launch"),
            "{error:?}"
        );
        assert_eq!(
            std::fs::read(&port_file).unwrap(),
            stale,
            "the stale file was modified or deleted"
        );
        process.reap().await;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_launch_releases_the_profile_lock() {
        let (root, exe) = r1a_fixture(
            "lock-release",
            "#!/bin/sh\necho 'Failed to create SingletonLock: File exists' >&2\nexit 21\n",
        );
        let profile = root.join("profile");
        let error = CdpBackend::launch_with_metadata_block(&exe, &profile, &test_env(), true)
            .await
            .err()
            .expect("contended launch fails");
        assert!(matches!(error, BrowserError::ProfileBusy(_)), "{error:?}");
        let again = ProfileLock::acquire(&profile);
        assert!(again.is_ok(), "failed launch must release its profile lock");
        let _ = std::fs::remove_dir_all(&root);
    }
}
