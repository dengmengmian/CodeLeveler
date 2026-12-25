//! Deterministic IPC-delay acceptance for Desktop/transport snapshot
//! reconciliation.
//!
//! A read-only snapshot request that misses its liveness bound must not be
//! treated as a failed task or as a still-running task: the client says the
//! view is not confirmed yet, retries with bounded backoff, and converges on
//! the authoritative snapshot once the runtime answers again — without
//! replaying or creating any command.
#![cfg(any(unix, windows))]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use leveler_client_protocol::{
    ClientCommand, ClientError, InteractiveRuntimeClient, ModelRef, PermissionContract,
    PermissionProfile, RuntimeEvent, SessionId, UiSessionSnapshot,
};
use leveler_local_transport::{
    CreateSessionRequest, LocalRuntimeService, LocalSocketRuntimeClient, LocalSocketServer,
    SessionBootstrap,
};
use std::sync::Mutex as StdMutex;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

struct SlowRuntime {
    events: StdMutex<broadcast::Sender<RuntimeEvent>>,
    snapshot: StdMutex<UiSessionSnapshot>,
    delayed_calls: AtomicUsize,
    delay_ms: AtomicU64,
    snapshot_calls: AtomicUsize,
    commands: AtomicUsize,
}

impl SlowRuntime {
    fn new() -> Self {
        let (events, _) = broadcast::channel(64);
        Self {
            events: StdMutex::new(events),
            snapshot: StdMutex::new(UiSessionSnapshot {
                identity: None,
                history: None,
                id: SessionId::new("s1"),
                execution_workspace: None,
                repository: Some("/repo".to_string()),
                task_status: None,
                task_terminal: None,
                goal: "timeout reconciliation".to_string(),
                title: None,
                model: Some(ModelRef::new("mock", "m")),
                configured_model: None,
                model_switch: None,
                mode: PermissionProfile::Assisted,
                permission_contract: PermissionContract::V2,
                branch: None,
                status: "running".to_string(),
                finalization_stage: None,
                messages: Vec::new(),
                pending_interactions: Vec::new(),
                available_models: vec![ModelRef::new("mock", "m")],
                vision: false,
                last_sequence: None,
                latest_turn_ordinal: None,
                active_tools: Vec::new(),
                interrupted_tool_calls: Vec::new(),
                active_background_tasks: Vec::new(),
                background_tasks: Vec::new(),
                plan: None,
                diff: None,
                checkpoints: Vec::new(),
                recaps: Vec::new(),
                user_shells: Vec::new(),
                completion_report: None,
                thinking: None,
                work_profile: None,
                collaboration: None,
                execution_task: None,
                children: Vec::new(),
                foreign_origin: None,
                startup_recovery: None,
            }),
            delayed_calls: AtomicUsize::new(0),
            delay_ms: AtomicU64::new(0),
            snapshot_calls: AtomicUsize::new(0),
            commands: AtomicUsize::new(0),
        }
    }

    fn delay_next_snapshots(&self, count: usize, delay_ms: u64) {
        self.delayed_calls.store(count, Ordering::SeqCst);
        self.delay_ms.store(delay_ms, Ordering::SeqCst);
    }

    fn set_status(&self, status: &str) {
        self.snapshot.lock().unwrap().status = status.to_string();
    }

    /// Drop the current broadcast sender so the server-side subscription sees
    /// Closed and closes its connection — the same path a lagged stream takes.
    async fn reset_stream(&self) {
        let (events, _) = broadcast::channel(64);
        *self.events.lock().unwrap() = events;
    }
}

#[async_trait]
impl InteractiveRuntimeClient for SlowRuntime {
    async fn send(&self, _command: ClientCommand) -> Result<(), ClientError> {
        self.commands.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn subscribe(&self) -> broadcast::Receiver<RuntimeEvent> {
        self.events.lock().unwrap().subscribe()
    }

    fn subscribe_session(&self, _session_id: &SessionId) -> broadcast::Receiver<RuntimeEvent> {
        self.subscribe()
    }

    async fn snapshot(&self, _session_id: &SessionId) -> Result<UiSessionSnapshot, ClientError> {
        self.snapshot_calls.fetch_add(1, Ordering::SeqCst);
        let delayed = self
            .delayed_calls
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
                remaining.checked_sub(1)
            })
            .is_ok();
        if delayed {
            let delay = self.delay_ms.load(Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        Ok(self.snapshot.lock().unwrap().clone())
    }
}

#[async_trait]
impl LocalRuntimeService for SlowRuntime {
    async fn create_session(
        &self,
        _request: CreateSessionRequest,
    ) -> Result<SessionBootstrap, ClientError> {
        Err(ClientError::Runtime("not used in this test".into()))
    }
}

async fn await_subscribed(runtime: &SlowRuntime, rx: &mut broadcast::Receiver<RuntimeEvent>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let sender = runtime.events.lock().unwrap().clone();
        let _ = sender.send(RuntimeEvent::Notification {
            level: leveler_client_protocol::NotificationLevel::Info,
            message: "subscribed".to_string(),
        });
        match tokio::time::timeout(Duration::from_millis(100), rx.recv()).await {
            Ok(Ok(RuntimeEvent::Notification { message, .. })) if message == "subscribed" => {
                return;
            }
            _ if Instant::now() < deadline => {}
            _ => panic!("the subscription was never served"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_timed_out_resync_retries_and_converges_to_the_completed_snapshot() {
    // Dedicated test binary: this sets the production liveness bound for the
    // deterministic delay injection below.
    unsafe {
        std::env::set_var("LEVELER_IPC_REQUEST_TIMEOUT_SECS", "1");
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("runtime.sock");
    let runtime = Arc::new(SlowRuntime::new());
    let server = LocalSocketServer::bind(&path, runtime.clone())
        .await
        .unwrap();
    let shutdown = CancellationToken::new();
    let serve = tokio::spawn(server.serve(shutdown.clone()));
    let client = LocalSocketRuntimeClient::connect(&path).await.unwrap();
    let mut rx = client.subscribe_session(&SessionId::new("s1"));
    await_subscribed(&runtime, &mut rx).await;

    // The turn finishes in the runtime; the client stream breaks, and the
    // first two snapshot resync reads are held past the 1 s liveness bound.
    runtime.set_status("completed");
    runtime.delay_next_snapshots(2, 1400);
    runtime.reset_stream().await;

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut saw_retryable_failure = false;
    let mut saw_failure_message = None;
    let mut converged = None;
    while Instant::now() < deadline && converged.is_none() {
        match tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
            Ok(Ok(RuntimeEvent::SessionResyncFailed { error, retryable })) => {
                if retryable {
                    saw_retryable_failure = true;
                    saw_failure_message = Some(error);
                }
            }
            Ok(Ok(RuntimeEvent::SessionOpened { session })) => {
                converged = Some(session);
            }
            Ok(Ok(_)) => {}
            _ => {}
        }
    }
    let snapshot = converged.expect("the retried snapshot must converge");
    assert_eq!(
        snapshot.status, "completed",
        "the authoritative completed state must reach the client"
    );
    assert!(
        saw_retryable_failure,
        "the timeout must be reported as a retryable stale-view fact"
    );
    let message = saw_failure_message.unwrap_or_default();
    assert!(
        message.contains("did not answer snapshot within 1000ms"),
        "the diagnostic must name the real bound: {message}"
    );
    assert!(
        runtime.snapshot_calls.load(Ordering::SeqCst) >= 3,
        "two timed-out reads must be followed by a successful read"
    );
    assert_eq!(
        runtime.commands.load(Ordering::SeqCst),
        0,
        "snapshot reconciliation must never submit or replay a command"
    );
    shutdown.cancel();
    let _ = serve.await;
}
