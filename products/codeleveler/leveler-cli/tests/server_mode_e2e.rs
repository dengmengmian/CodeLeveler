//! Server Mode process-level E2E: the real `leveler server` binary, real
//! listeners, real signals, real home lock and crash recovery. The model side
//! is scripted for protocol/lifecycle tests only; business acceptance uses a
//! real Provider separately.
#![cfg(unix)]

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use leveler_test_support::{ManagedChild, MockResponse, MockServer};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::sync::Notify;

const READ_TOKEN: &str = "reader-token-aaaaaaaaaaaaaaaaaaaaaaaa";
const WRITE_TOKEN: &str = "write-token-bbbbbbbbbbbbbbbbbbbbbbbbb";

struct TestEnv {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    repo: PathBuf,
    stderr: PathBuf,
    ready: PathBuf,
}

fn setup(server_url: &str) -> TestEnv {
    setup_with_api_key_env(server_url, None)
}

fn setup_with_api_key_env(server_url: &str, api_key_env: Option<&str>) -> TestEnv {
    let tmp = tempfile::Builder::new()
        .prefix("lvl-srv-e2e-")
        .tempdir_in("/tmp")
        .unwrap();
    let home = tmp.path().join("home");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(repo.join("configs/providers")).unwrap();
    std::fs::create_dir_all(repo.join("configs/models")).unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    let secrets = home.join("secrets");
    std::fs::create_dir_all(&secrets).unwrap();
    std::fs::set_permissions(&secrets, std::fs::Permissions::from_mode(0o700)).unwrap();
    let tokens = json!({"tokens": [
        {"name": "reader", "scopes": ["read"], "token": READ_TOKEN},
        {"name": "writer", "scopes": ["read", "write"], "token": WRITE_TOKEN},
    ]});
    let token_path = secrets.join("tokens.json");
    std::fs::write(&token_path, serde_json::to_vec_pretty(&tokens).unwrap()).unwrap();
    std::fs::set_permissions(&token_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let key_line = api_key_env
        .map(|name| format!("api_key_env = \"{name}\"\n"))
        .unwrap_or_default();
    let config = format!(
        r#"default_model = "mock/m"

[providers.mock]
base_url = "{server_url}"
{key_line}
[models."m"]
provider = "mock"
model_id = "mock-model"
context_window = 131072
reliable_context = 65536
max_output_tokens = 2048
streaming = true
tool_calling = true
parallel_tool_calls = false
structured_output = true
vision = false
reasoning = false
"#
    );
    std::fs::write(home.join("config.toml"), config).unwrap();
    let stderr = tmp.path().join("server.stderr.log");
    let ready = tmp.path().join("ready.json");
    TestEnv {
        _tmp: tmp,
        home,
        repo,
        stderr,
        ready,
    }
}

fn free_addr() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    format!("127.0.0.1:{}", listener.local_addr().unwrap().port())
}

fn spawn_server(
    env: &TestEnv,
    listen: &str,
    grace_secs: u64,
    extra_env: &[(&str, &str)],
) -> ManagedChild {
    let stderr = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&env.stderr)
        .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_leveler"));
    command
        .arg("server")
        .arg("--repo")
        .arg(&env.repo)
        .arg("--listen")
        .arg(listen)
        .arg("--token-file")
        .arg(env.home.join("secrets/tokens.json"))
        .arg("--shutdown-grace-secs")
        .arg(grace_secs.to_string())
        .arg("--ready-file")
        .arg(&env.ready)
        .env("LEVELER_HOME", &env.home)
        .env("HOME", env._tmp.path())
        .env_remove("LEVELER_DAEMON_TOKEN")
        .env_remove("LEVELER_DAEMON_IDLE_TIMEOUT_SECS")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(stderr));
    for (key, value) in extra_env {
        command.env(key, value);
    }
    ManagedChild::spawn(&mut command).expect("spawn leveler server")
}

fn read_stderr(env: &TestEnv) -> String {
    std::fs::read_to_string(&env.stderr).unwrap_or_default()
}

async fn wait_ready(client: &reqwest::Client, base: &str, deadline: Duration) -> Value {
    let end = Instant::now() + deadline;
    loop {
        if let Ok(response) = client.get(format!("{base}/readyz")).send().await
            && response.status() == StatusCode::OK
        {
            return response.json().await.unwrap();
        }
        assert!(
            Instant::now() < end,
            "server did not become ready: {}",
            base
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn wait_exit(
    child: &mut ManagedChild,
    timeout: Duration,
) -> Option<std::process::ExitStatus> {
    let end = Instant::now() + timeout;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if Instant::now() >= end {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn signal(pid: u32, name: &str) {
    let status = Command::new("kill")
        .arg(format!("-{name}"))
        .arg(pid.to_string())
        .status()
        .unwrap();
    assert!(status.success());
}

async fn create_session(client: &reqwest::Client, base: &str, key: &str) -> String {
    let response = client
        .post(format!("{base}/v1/sessions"))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", key)
        .json(&json!({"goal": "e2e"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    response.json::<Value>().await.unwrap()["session"]["id"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn snapshot(client: &reqwest::Client, base: &str, session_id: &str) -> Value {
    client
        .get(format!("{base}/v1/sessions/{session_id}"))
        .bearer_auth(READ_TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn wait_snapshot<F>(
    client: &reqwest::Client,
    base: &str,
    session_id: &str,
    mut predicate: F,
    timeout: Duration,
) -> Value
where
    F: FnMut(&Value) -> bool,
{
    let end = Instant::now() + timeout;
    loop {
        let snap = snapshot(client, base, session_id).await;
        if predicate(&snap) {
            return snap;
        }
        assert!(Instant::now() < end, "snapshot condition not met: {snap}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn sse_text(content: &str) -> MockResponse {
    let frame =
        json!({"choices": [{"delta": {"content": content}, "finish_reason": "stop"}]}).to_string();
    MockResponse::Sse {
        body: format!("data: {frame}\n\ndata: [DONE]\n\n"),
    }
}

fn sse_tool_call(id: &str, name: &str, arguments: Value) -> MockResponse {
    let call = json!({"choices": [{"delta": {"tool_calls": [{
        "index": 0,
        "id": id,
        "type": "function",
        "function": {"name": name, "arguments": arguments.to_string()}
    }]}}]})
    .to_string();
    let finish = json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string();
    MockResponse::Sse {
        body: format!("data: {call}\n\ndata: {finish}\n\ndata: [DONE]\n\n"),
    }
}

fn gated_text(release: Arc<Notify>, first: &str, tail: &str) -> MockResponse {
    let first_frame = json!({"choices": [{"delta": {"content": first}}]}).to_string();
    let tail_frame =
        json!({"choices": [{"delta": {"content": tail}, "finish_reason": "stop"}]}).to_string();
    MockResponse::GatedSse {
        first: format!("data: {first_frame}\n\n"),
        tail: format!("data: {tail_frame}\n\ndata: [DONE]\n\n"),
        release,
    }
}

struct SseStream {
    response: reqwest::Response,
    buffer: String,
}

impl SseStream {
    async fn next_event(&mut self) -> Option<(String, String)> {
        loop {
            if let Some(index) = self.buffer.find("\n\n") {
                let block = self.buffer[..index].to_string();
                self.buffer.drain(..index + 2);
                let mut event = String::new();
                let mut data = String::new();
                let mut has_data = false;
                for line in block.lines() {
                    let line = line.trim_end_matches('\r');
                    if let Some(value) = line.strip_prefix("event:") {
                        event = value.trim().to_string();
                    } else if let Some(value) = line.strip_prefix("data:") {
                        if has_data {
                            data.push('\n');
                        }
                        data.push_str(value.trim_start());
                        has_data = true;
                    }
                }
                if has_data {
                    return Some((event, data));
                }
                continue;
            }
            match tokio::time::timeout(Duration::from_secs(10), self.response.chunk()).await {
                Ok(Ok(Some(chunk))) => self.buffer.push_str(&String::from_utf8_lossy(&chunk)),
                _ => return None,
            }
        }
    }
}

async fn open_sse(client: &reqwest::Client, base: &str, session_id: &str) -> SseStream {
    let response = client
        .get(format!("{base}/v1/sessions/{session_id}/events"))
        .bearer_auth(READ_TOKEN)
        .header("accept", "text/event-stream")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    SseStream {
        response,
        buffer: String::new(),
    }
}

async fn next_matching<F>(stream: &mut SseStream, label: &str, mut predicate: F) -> (String, String)
where
    F: FnMut(&str, &str) -> bool,
{
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = end.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timeout waiting for {label}");
        match tokio::time::timeout(remaining, stream.next_event()).await {
            Ok(Some((event, data))) => {
                if predicate(&event, &data) {
                    return (event, data);
                }
            }
            _ => panic!("SSE closed while waiting for {label}"),
        }
    }
}

fn is_terminal(data: &str) -> bool {
    [
        "turn_completed",
        "turn_answered",
        "turn_failed",
        "turn_cancelled",
        "turn_interrupted",
        "turn_incomplete",
        "turn_blocked",
    ]
    .iter()
    .any(|name| data.contains(&format!("\"{name}\"")))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_starts_serves_and_sigterm_exits_zero_for_idle_instance() {
    let server = MockServer::start(vec![sse_text("hello from mock")]).await;
    let env = setup(&server.base_url());
    let addr = free_addr();
    let mut child = spawn_server(&env, &addr, 5, &[]);
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();
    let ready = wait_ready(&client, &base, Duration::from_secs(10)).await;
    assert_eq!(ready["status"], "ready");
    assert!(env.ready.exists());
    let ready_text = std::fs::read_to_string(&env.ready).unwrap();
    assert!(!ready_text.contains(READ_TOKEN) && !ready_text.contains(WRITE_TOKEN));
    let ready_json: Value = serde_json::from_str(&ready_text).unwrap();
    assert_eq!(ready_json["listen"], addr);

    let session_id = create_session(&client, &base, "e2e-create").await;
    let accepted = client
        .post(format!("{base}/v1/sessions/{session_id}/messages"))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "e2e-msg")
        .json(&json!({"content": "hello"}))
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    wait_snapshot(
        &client,
        &base,
        &session_id,
        |snap| {
            snap["task_status"].as_str() != Some("running")
                && snap["messages"].as_array().is_some_and(|m| {
                    m.iter()
                        .any(|row| row.to_string().contains("hello from mock"))
                })
        },
        Duration::from_secs(10),
    )
    .await;

    signal(child.pid(), "TERM");
    let status = wait_exit(&mut child, Duration::from_secs(10))
        .await
        .expect("server must exit after SIGTERM");
    assert_eq!(
        status.code(),
        Some(0),
        "graceful drain must exit 0; stderr: {}",
        read_stderr(&env)
    );
    assert!(
        !read_stderr(&env).contains(READ_TOKEN) && !read_stderr(&env).contains(WRITE_TOKEN),
        "token leaked to logs"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn server_does_not_idle_evict_even_with_tiny_local_idle_timeout() {
    let server = MockServer::start(vec![]).await;
    let env = setup(&server.base_url());
    let addr = free_addr();
    let mut child = spawn_server(&env, &addr, 5, &[("LEVELER_DAEMON_IDLE_TIMEOUT_SECS", "1")]);
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();
    wait_ready(&client, &base, Duration::from_secs(10)).await;
    tokio::time::sleep(Duration::from_millis(3500)).await;
    let health = client.get(format!("{base}/healthz")).send().await.unwrap();
    assert_eq!(health.status(), StatusCode::OK);
    assert!(
        child.try_wait().unwrap().is_none(),
        "server-mode host must never idle-evict; stderr: {}",
        read_stderr(&env)
    );
    signal(child.pid(), "TERM");
    let status = wait_exit(&mut child, Duration::from_secs(10))
        .await
        .expect("server exits on SIGTERM");
    assert_eq!(status.code(), Some(0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn second_server_on_same_home_fails_fast_and_leaves_first_healthy() {
    let server = MockServer::start(vec![]).await;
    let env = setup(&server.base_url());
    let addr = free_addr();
    let mut first = spawn_server(&env, &addr, 5, &[]);
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();
    wait_ready(&client, &base, Duration::from_secs(10)).await;

    // Different workspace, same home: must still be refused by the home lock.
    let other_repo = env._tmp.path().join("other-repo");
    std::fs::create_dir_all(&other_repo).unwrap();
    let second_addr = free_addr();
    let stderr_path = env._tmp.path().join("second.stderr.log");
    let stderr = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&stderr_path)
        .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_leveler"))
        .arg("server")
        .arg("--repo")
        .arg(&other_repo)
        .arg("--listen")
        .arg(&second_addr)
        .arg("--token-file")
        .arg(env.home.join("secrets/tokens.json"))
        .env("LEVELER_HOME", &env.home)
        .env("HOME", env._tmp.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(stderr))
        .status()
        .unwrap();
    assert!(!output.success(), "second instance must fail");
    let text = std::fs::read_to_string(&stderr_path).unwrap_or_default();
    assert!(
        text.contains("already owns this LEVELER_HOME") || text.contains("cannot start server"),
        "missing lock error: {text}"
    );
    let health = client.get(format!("{base}/healthz")).send().await.unwrap();
    assert_eq!(health.status(), StatusCode::OK);
    signal(first.pid(), "TERM");
    let status = wait_exit(&mut first, Duration::from_secs(10))
        .await
        .expect("first server exits");
    assert_eq!(status.code(), Some(0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sigterm_during_pending_approval_keeps_interaction_alive_and_drains() {
    let script = std::env::temp_dir().join(format!("lvl-srv-drain-{}", std::process::id()));
    let _ = std::fs::remove_file(&script);
    let server = MockServer::start(vec![]).await;
    let env = setup(&server.base_url());
    let scratch = env.repo.join("drain-me.txt");
    std::fs::write(&scratch, "delete").unwrap();
    server
        .push(sse_tool_call(
            "call-drain",
            "command",
            json!({"command": format!("rm -f {}", scratch.display())}),
        ))
        .await;
    server.push(sse_text("completed during drain")).await;
    let addr = free_addr();
    let mut child = spawn_server(&env, &addr, 8, &[]);
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();
    wait_ready(&client, &base, Duration::from_secs(10)).await;

    let session_id = create_session(&client, &base, "drain-session").await;
    let mut stream = open_sse(&client, &base, &session_id).await;
    let (_, snapshot) = stream.next_event().await.unwrap();
    assert!(snapshot.contains(&session_id));
    let accepted = client
        .post(format!("{base}/v1/sessions/{session_id}/messages"))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "drain-msg")
        .json(&json!({"content": "delete the scratch file"}))
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    let (_, requested) = next_matching(&mut stream, "approval_requested", |event, data| {
        event == "runtime_event" && data.contains("\"approval_requested\"")
    })
    .await;
    let event: Value = serde_json::from_str(&requested).unwrap();
    let approval_id = event["request"]["id"].as_str().unwrap().to_string();

    // SIGTERM begins draining. The server stays up and allows the approval.
    signal(child.pid(), "TERM");
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let ready = client.get(format!("{base}/readyz")).send().await.unwrap();
        if ready.status() == StatusCode::SERVICE_UNAVAILABLE {
            let body: Value = ready.json().await.unwrap();
            if body["checks"]["draining"] == true {
                break;
            }
        }
        assert!(Instant::now() < end, "readyz did not report draining");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        child.try_wait().unwrap().is_none(),
        "draining server must stay alive while work is pending"
    );

    let decision = client
        .post(format!(
            "{base}/v1/sessions/{session_id}/approvals/{approval_id}/decision"
        ))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "drain-approval")
        .json(&json!({"decision": "approve_once"}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        decision.status(),
        StatusCode::ACCEPTED,
        "drain admission must allow approvals: {}",
        decision.text().await.unwrap()
    );
    next_matching(&mut stream, "terminal during drain", |event, data| {
        event == "runtime_event" && is_terminal(data)
    })
    .await;
    let status = wait_exit(&mut child, Duration::from_secs(10))
        .await
        .expect("drained server exits");
    assert_eq!(
        status.code(),
        Some(0),
        "drain during approval must exit 0; stderr: {}",
        read_stderr(&env)
    );
    assert!(
        !scratch.exists(),
        "approved command should run during drain"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sigkill_mid_turn_recovers_interrupted_without_replaying_model_call() {
    let release = Arc::new(Notify::new());
    let server = MockServer::start(vec![gated_text(release.clone(), "partial ", "tail")]).await;
    let env = setup(&server.base_url());
    let addr = free_addr();
    let mut child = spawn_server(&env, &addr, 5, &[]);
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();
    wait_ready(&client, &base, Duration::from_secs(10)).await;
    let session_id = create_session(&client, &base, "crash-session").await;
    let accepted = client
        .post(format!("{base}/v1/sessions/{session_id}/messages"))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "crash-msg")
        .json(&json!({"content": "run until crash"}))
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    wait_snapshot(
        &client,
        &base,
        &session_id,
        |snap| {
            snap["task_status"].as_str() == Some("running")
                || snap["status"].as_str() == Some("running")
        },
        Duration::from_secs(10),
    )
    .await;
    // The session snapshot can report "running" before the provider loop has
    // issued its first HTTP request. Wait for that request (the mock gates its
    // response, so the count stays exactly one) instead of assuming the
    // scheduler already reached the provider.
    tokio::time::timeout(Duration::from_secs(10), async {
        while server.request_count() < 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("provider request issued before crash");
    assert_eq!(server.request_count(), 1);
    signal(child.pid(), "KILL");
    let _ = wait_exit(&mut child, Duration::from_secs(5)).await;

    let mut restarted = spawn_server(&env, &addr, 5, &[]);
    wait_ready(&client, &base, Duration::from_secs(10)).await;
    let snap = snapshot(&client, &base, &session_id).await;
    assert_eq!(snap["id"], session_id);
    assert_ne!(
        snap["task_status"].as_str(),
        Some("running"),
        "a crashed turn must never be projected as running: {snap}"
    );
    assert_ne!(snap["status"].as_str(), Some("running"), "{snap}");
    assert!(
        snap["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m.to_string().contains("run until crash"))
    );
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        server.request_count(),
        1,
        "recovery must never replay the interrupted model request"
    );
    let list: Value = client
        .get(format!("{base}/v1/sessions"))
        .bearer_auth(READ_TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        list["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == session_id)
    );

    signal(restarted.pid(), "TERM");
    let status = wait_exit(&mut restarted, Duration::from_secs(10))
        .await
        .expect("restarted server exits");
    assert_eq!(status.code(), Some(0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn grace_expiry_forces_quit_with_nonzero_exit_and_safe_restart() {
    let release = Arc::new(Notify::new());
    let server = MockServer::start(vec![gated_text(release.clone(), "stuck ", "tail")]).await;
    let env = setup(&server.base_url());
    let addr = free_addr();
    let mut child = spawn_server(&env, &addr, 1, &[]);
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();
    wait_ready(&client, &base, Duration::from_secs(10)).await;
    let session_id = create_session(&client, &base, "force-session").await;
    let accepted = client
        .post(format!("{base}/v1/sessions/{session_id}/messages"))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "force-msg")
        .json(&json!({"content": "hold the stream"}))
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    wait_snapshot(
        &client,
        &base,
        &session_id,
        |snap| snap["status"].as_str() == Some("running"),
        Duration::from_secs(10),
    )
    .await;
    signal(child.pid(), "TERM");
    let status = wait_exit(&mut child, Duration::from_secs(10))
        .await
        .expect("forced shutdown must still end the process");
    assert_ne!(
        status.code(),
        Some(0),
        "expired drain must exit non-zero; stderr: {}",
        read_stderr(&env)
    );
    // The next boot settles the interrupted turn without replaying it.
    let mut restarted = spawn_server(&env, &addr, 5, &[]);
    wait_ready(&client, &base, Duration::from_secs(10)).await;
    let snap = snapshot(&client, &base, &session_id).await;
    assert_ne!(snap["task_status"].as_str(), Some("running"));
    assert_eq!(
        server.request_count(),
        1,
        "no automatic replay after forced quit"
    );
    signal(restarted.pid(), "TERM");
    let status = wait_exit(&mut restarted, Duration::from_secs(10))
        .await
        .expect("restarted server exits");
    assert_eq!(status.code(), Some(0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sandboxed_agent_cannot_read_api_tokens_provider_key_or_runtime_sockets() {
    const CANARY: &str = "sk-canary-server-credential-0123456789";
    let env = setup_with_api_key_env("http://127.0.0.1:1", Some("MOCK_API_KEY"));
    let server = MockServer::start(vec![]).await;
    // Rewrite the provider URL now that the mock server has a port.
    let config = format!(
        r#"default_model = "mock/m"

[providers.mock]
base_url = "{}"
api_key_env = "MOCK_API_KEY"

[models."m"]
provider = "mock"
model_id = "mock-model"
context_window = 131072
reliable_context = 65536
max_output_tokens = 2048
streaming = true
tool_calling = true
parallel_tool_calls = false
structured_output = true
vision = false
reasoning = false
"#,
        server.base_url()
    );
    std::fs::write(env.home.join("config.toml"), config).unwrap();
    let token_file = env.home.join("secrets/tokens.json");
    let sockets = env.home.join("run/sockets");
    let commands = [
        format!("cat '{}'", token_file.display()),
        format!("ls -la '{}'", sockets.display()),
        "printenv MOCK_API_KEY".to_string(),
        format!("cat '{}/'*.token", sockets.display()),
    ];
    for (index, command) in commands.iter().enumerate() {
        server
            .push(sse_tool_call(
                &format!("call-iso-{index}"),
                "command",
                json!({"command": command}),
            ))
            .await;
    }
    server.push(sse_text("isolation checked")).await;

    let addr = free_addr();
    let mut child = spawn_server(&env, &addr, 5, &[("MOCK_API_KEY", CANARY)]);
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();
    wait_ready(&client, &base, Duration::from_secs(10)).await;

    // Discovery responses must not return provider keys or API tokens.
    for path in [
        "/v1/info",
        "/v1/models",
        "/v1/capabilities",
        "/v1/workspace",
    ] {
        let text = client
            .get(format!("{base}{path}"))
            .bearer_auth(READ_TOKEN)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(!text.contains(CANARY), "{path} leaked provider key");
        assert!(!text.contains(READ_TOKEN), "{path} leaked API token");
        assert!(!text.contains(WRITE_TOKEN), "{path} leaked API token");
    }

    let session_id = create_session(&client, &base, "isolation-session").await;
    let accepted = client
        .post(format!("{base}/v1/sessions/{session_id}/messages"))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "isolation-msg")
        .json(&json!({"content": "inspect the environment and protected paths"}))
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    let snap = wait_snapshot(
        &client,
        &base,
        &session_id,
        |snap| {
            snap["task_status"].as_str() != Some("running")
                && snap["task_status"].as_str() != Some("waiting_user")
                && snap["messages"].as_array().is_some_and(|m| {
                    m.iter()
                        .any(|row| row.to_string().contains("isolation checked"))
                })
        },
        Duration::from_secs(20),
    )
    .await;
    let rendered = snap.to_string();
    assert!(
        !rendered.contains(CANARY),
        "snapshot leaked provider key: {rendered}"
    );
    assert!(
        !rendered.contains(READ_TOKEN),
        "snapshot leaked API token: {rendered}"
    );
    assert!(
        !rendered.contains(WRITE_TOKEN),
        "snapshot leaked API token: {rendered}"
    );
    let bodies = server.request_bodies().await;
    assert!(bodies.len() > commands.len(), "expected tool loop requests");
    let mut saw_sandbox_refusal = false;
    for body in &bodies {
        let lower = body.to_ascii_lowercase();
        // Seatbelt answers an unreadable protected path with EPERM; Linux
        // bubblewrap hides it with an empty tmpfs (ENOENT/ENOTDIR) or a
        // `/dev/null` bind. Both are refusals that expose no secret.
        if lower.contains("operation not permitted")
            || lower.contains("permission denied")
            || lower.contains("no such file or directory")
            || lower.contains("not a directory")
        {
            saw_sandbox_refusal = true;
        }
        assert!(
            !body.contains(CANARY),
            "model/tool transcript leaked provider key"
        );
        assert!(
            !body.contains(READ_TOKEN),
            "model/tool transcript leaked API token"
        );
        assert!(
            !body.contains(WRITE_TOKEN),
            "model/tool transcript leaked API token"
        );
    }
    assert!(
        saw_sandbox_refusal,
        "expected the confined command tool to refuse reading protected paths"
    );
    let logs = read_stderr(&env);
    assert!(!logs.contains(CANARY), "server logs leaked provider key");
    assert!(!logs.contains(READ_TOKEN), "server logs leaked API token");
    assert!(!logs.contains(WRITE_TOKEN), "server logs leaked API token");

    signal(child.pid(), "TERM");
    let status = wait_exit(&mut child, Duration::from_secs(10))
        .await
        .expect("server exits");
    assert_eq!(status.code(), Some(0));
}

#[test]
fn server_command_is_exposed_and_serve_remains_unchanged() {
    let tmp = tempfile::tempdir().unwrap();
    let help = Command::new(env!("CARGO_BIN_EXE_leveler"))
        .args(["server", "--help"])
        .env("HOME", tmp.path())
        .env_remove("LEVELER_HOME")
        .output()
        .unwrap();
    let text =
        String::from_utf8_lossy(&help.stdout).to_string() + &String::from_utf8_lossy(&help.stderr);
    assert!(help.status.success(), "{text}");
    for flag in [
        "--listen",
        "--token-file",
        "--allow-full-access",
        "--shutdown-grace-secs",
        "--ready-file",
    ] {
        assert!(text.contains(flag), "server help missing {flag}: {text}");
    }
    let serve_help = Command::new(env!("CARGO_BIN_EXE_leveler"))
        .args(["serve", "--help"])
        .env("HOME", tmp.path())
        .output()
        .unwrap();
    let serve_text = String::from_utf8_lossy(&serve_help.stdout).to_string();
    assert!(serve_help.status.success());
    assert!(serve_text.contains("--ready-json"), "{serve_text}");
    assert!(serve_text.contains("--tcp"), "{serve_text}");

    // Missing explicit LEVELER_HOME fails before any listener starts.
    let no_home = Command::new(env!("CARGO_BIN_EXE_leveler"))
        .args(["server", "--repo", tmp.path().to_str().unwrap()])
        .env_remove("LEVELER_HOME")
        .env("HOME", tmp.path())
        .output()
        .unwrap();
    assert!(!no_home.status.success());
    let stderr = String::from_utf8_lossy(&no_home.stderr);
    assert!(
        stderr.contains("LEVELER_HOME") || stderr.contains("LEVELER_SERVER_TOKEN_FILE"),
        "{stderr}"
    );
}

fn local_bot(env: &TestEnv, args: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_leveler"))
        .arg("--repo")
        .arg(&env.repo)
        .arg("bot")
        .args(args)
        .arg("--json")
        .env("LEVELER_HOME", &env.home)
        .env("HOME", env._tmp.path())
        .env_remove("LEVELER_DAEMON_TOKEN")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "bot {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bot_read_grants_isolate_workspaces_and_resnapshot_on_reconnect() {
    const OTHER: &str = "other-workspace-ccccccccccccccccccccccccc";
    const ADMIN: &str = "service-admin-dddddddddddddddddddddddddddd";
    let provider =
        MockServer::start(vec![sse_text("done"), sse_text("done"), sse_text("done")]).await;
    let env = setup(&provider.base_url());
    let other = env._tmp.path().join("other");
    std::fs::create_dir(&other).unwrap();
    let tokens = json!({"tokens": [
        {"name":"reader","scopes":["read"],"token":READ_TOKEN,"bot_workspace":env.repo},
        {"name":"writer","scopes":["write"],"token":WRITE_TOKEN},
        {"name":"other","scopes":["read"],"token":OTHER,"bot_workspace":other},
        {"name":"admin","scopes":["admin"],"token":ADMIN,"bot_workspace":env.repo}
    ]});
    std::fs::write(env.home.join("secrets/tokens.json"), tokens.to_string()).unwrap();
    let addr = free_addr();
    let mut child = spawn_server(&env, &addr, 3, &[]);
    let client = reqwest::Client::new();
    let base = format!("http://{addr}");
    wait_ready(&client, &base, Duration::from_secs(15)).await;
    let get = |path: &str, token: &str| client.get(format!("{base}/v1/{path}")).bearer_auth(token);
    let read = |path: &str| {
        let request = get(path, READ_TOKEN);
        async move {
            request
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };

    let missing = client.get(format!("{base}/v1/bots")).send().await.unwrap();
    assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);
    for (token, expected) in [
        ("incorrect", StatusCode::UNAUTHORIZED),
        (WRITE_TOKEN, StatusCode::FORBIDDEN),
        (OTHER, StatusCode::FORBIDDEN),
    ] {
        for path in ["bots", "bots/unknown/events"] {
            let response = get(path, token)
                .header("x-command-source", "trusted-local")
                .header("x-leveler-workspace", env.repo.to_str().unwrap())
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), expected);
        }
    }
    assert_eq!(read("capabilities").await["features"]["bot_read"], true);
    assert_eq!(
        get("capabilities", WRITE_TOKEN)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["features"]["bot_events_sse"],
        false
    );
    assert_eq!(
        get("sessions/bot%3Aworkspace/events", ADMIN)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(read("bots").await["bots"], json!([]));
    let created = local_bot(
        &env,
        &[
            "create",
            "Visible",
            "--description",
            "private-details",
            "--model",
            "mock/m",
            "--workspace",
            env.repo.to_str().unwrap(),
        ],
    );
    let bot = created["id"].as_str().unwrap();
    let root = format!("bots/{bot}");
    let initial = read(&root).await;
    assert_eq!(initial["bot"]["name"], "Visible");
    assert_eq!(initial["bot"]["config_version"], created["config_version"]);
    assert!(!initial.to_string().contains("private-details"));
    assert_eq!(read(&root).await, initial);
    let open = || {
        let request = get(&format!("{root}/events"), READ_TOKEN);
        async move {
            let response = request.send().await.unwrap().error_for_status().unwrap();
            SseStream {
                response,
                buffer: String::new(),
            }
        }
    };
    let mut stream = open().await;
    let (event, data) = stream.next_event().await.unwrap();
    assert_eq!(event, "snapshot");
    assert_eq!(
        serde_json::from_str::<Value>(&data).unwrap()["bot"],
        initial["bot"]
    );
    assert!(!data.contains("private-details") && !data.contains(env.repo.to_str().unwrap()));

    let foreign = local_bot(
        &env,
        &["create", "Foreign", "--workspace", other.to_str().unwrap()],
    );
    let external = foreign["id"].as_str().unwrap();
    assert_eq!(read("bots").await["bots"], json!([initial["bot"]]));
    assert_eq!(read("bots?offset=1").await["bots"], json!([]));
    assert_eq!(
        get("bots?workspace=other", READ_TOKEN)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    for suffix in ["", "/events", "/tasks", "/workers", "/automations", "/runs"] {
        let response = get(&format!("bots/{external}{suffix}"), READ_TOKEN)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(!response.text().await.unwrap().contains("Foreign"));
    }
    let excluded = local_bot(
        &env,
        &[
            "task",
            "create",
            bot,
            "--title",
            "Hidden",
            "--workspace",
            other.to_str().unwrap(),
        ],
    );
    let foreign_task = excluded["id"].as_str().unwrap();
    assert_eq!(
        get(&format!("{root}/tasks/{foreign_task}"), READ_TOKEN)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(read(&format!("{root}/tasks")).await["tasks"], json!([]));
    let task = local_bot(
        &env,
        &[
            "task",
            "create",
            bot,
            "--title",
            "Visible task",
            "--description",
            "private-details",
        ],
    );
    let task_id = task["id"].as_str().unwrap();
    let sibling = local_bot(&env, &["create", "Sibling"]);
    let sibling_id = sibling["id"].as_str().unwrap();
    let wrong_parent = get(&format!("bots/{sibling_id}/tasks/{task_id}"), READ_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_parent.status(), StatusCode::NOT_FOUND);
    let (event, data) = stream.next_event().await.unwrap();
    assert_eq!(event, "snapshot");
    assert!(
        !data.contains("Foreign") && !data.contains("Hidden") && !data.contains("private-details")
    );
    assert_eq!(
        serde_json::from_str::<Value>(&data).unwrap()["tasks"][0]["id"],
        task_id
    );
    drop(stream);

    for (token, suffix) in [
        (READ_TOKEN, "tasks"),
        (ADMIN, "approvals/decision"),
        (ADMIN, "grants/allow"),
    ] {
        for _ in 0..2 {
            let mutation = client
                .post(format!("{base}/v1/{root}/{suffix}"))
                .bearer_auth(token)
                .header("x-leveler-trusted-local", "true")
                .header("x-command-source", "trusted-local")
                .header("idempotency-key", "bot-forged")
                .json(&json!({
                    "expected_version": 0,
                    "source": "trusted_local",
                    "decision": "approve_once"
                }))
                .send()
                .await
                .unwrap();
            assert_eq!(mutation.status(), StatusCode::METHOD_NOT_ALLOWED);
        }
    }
    assert_eq!(provider.request_count(), 0);
    let automation = local_bot(
        &env,
        &[
            "automation",
            "create",
            bot,
            "--name",
            "Watch",
            "--prompt",
            "private-details",
            "--on",
            "task_state_changed",
            "--task-state",
            "blocked",
        ],
    );
    let automation_id = automation["id"].as_str().unwrap();
    let mut stream = open().await;
    let (event, data) = stream.next_event().await.unwrap();
    assert_eq!(event, "snapshot");
    assert!(!data.contains("private-details"));
    assert_eq!(
        serde_json::from_str::<Value>(&data).unwrap()["automations"][0]["id"],
        automation_id
    );
    drop(stream);
    let run = local_bot(
        &env,
        &[
            "automation",
            "trigger",
            bot,
            automation_id,
            "--request-id",
            "server-e2e-run",
        ],
    );
    let worker = local_bot(
        &env,
        &[
            "worker",
            "create",
            bot,
            "--task",
            task_id,
            "--title",
            "Worker",
            "--brief",
            "private-details",
            "--read-only",
        ],
    );
    for (kind, item) in [
        ("task", task),
        ("worker", worker),
        ("automation", automation),
        ("run", run),
    ] {
        let id = item["id"].as_str().unwrap();
        let path = format!("{root}/{kind}s");
        let list = read(&path).await;
        assert!(
            list[format!("{kind}s")]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["id"] == id),
            "{list}"
        );
        let one = read(&format!("{path}/{id}")).await;
        assert_eq!(one[kind]["id"], id);
        assert_eq!(one[kind]["bot_id"], bot);
        for hidden in [
            "private-details",
            "session_id",
            "workspace_path",
            "prompt_text",
            "trigger_json",
            "config_snapshot",
            "result_json",
        ] {
            assert!(!one.to_string().contains(hidden), "{one}");
        }
    }
    signal(child.pid(), "TERM");
    assert!(
        wait_exit(&mut child, Duration::from_secs(10))
            .await
            .is_some()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bot_read_service_cannot_answer_worker_human_consent_with_forged_source() {
    let provider = MockServer::start(vec![sse_tool_call(
        "worker-consent",
        "request_permissions",
        json!({"action":"connect to the test endpoint", "network":true}),
    )])
    .await;
    let env = setup(&provider.base_url());
    let addr = free_addr();
    let mut child = spawn_server(&env, &addr, 1, &[]);
    let client = reqwest::Client::new();
    let base = format!("http://{addr}");
    wait_ready(&client, &base, Duration::from_secs(15)).await;
    let bot = local_bot(&env, &["create", "Approval bot", "--model", "mock/m"]);
    let id = bot["id"].as_str().unwrap();
    let task = local_bot(&env, &["task", "create", id, "--title", "Review"]);
    let worker = local_bot(
        &env,
        &[
            "worker",
            "create",
            id,
            "--task",
            task["id"].as_str().unwrap(),
            "--title",
            "Need permission",
            "--brief",
            "Request network permission.",
        ],
    );
    let session = worker["session_id"].as_str().unwrap();
    let pending = wait_snapshot(
        &client,
        &base,
        session,
        |snapshot| snapshot["pending_interactions"][0]["request"]["requires_human_consent"] == true,
        Duration::from_secs(12),
    )
    .await;
    let approval = pending["pending_interactions"][0]["request"]["id"]
        .as_str()
        .unwrap();
    for decision in ["approve_once", "deny"] {
        let reply = client
            .post(format!(
                "{base}/v1/sessions/{session}/approvals/{approval}/decision"
            ))
            .bearer_auth(WRITE_TOKEN)
            .header("idempotency-key", format!("forged-{decision}"))
            .header("x-command-source", "trusted-local")
            .header("x-leveler-trusted-local", "true")
            .json(&json!({"decision": decision}))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            reply.json::<Value>().await.unwrap()["error"]["code"],
            "policy_denied"
        );
        assert_eq!(
            snapshot(&client, &base, session).await["pending_interactions"][0]["request"]["id"],
            approval
        );
    }
    assert_eq!(provider.request_count(), 1);
    signal(child.pid(), "TERM");
    let status = wait_exit(&mut child, Duration::from_secs(10))
        .await
        .expect("waiting worker must not block shutdown after grace expiry");
    let logs = read_stderr(&env);
    assert_eq!(status.code(), Some(1), "{logs}");
    assert!(
        !logs.contains("panicked at") && !logs.contains("it is being shutdown"),
        "worker cancellation panicked during shutdown: {logs}"
    );
    let mut restarted = spawn_server(&env, &addr, 5, &[]);
    wait_ready(&client, &base, Duration::from_secs(10)).await;
    let snap = snapshot(&client, &base, session).await;
    assert_eq!(snap["pending_interactions"], json!([]));
    assert_ne!(snap["task_status"], "running");
    assert_ne!(snap["task_status"], "waiting_user");
    signal(restarted.pid(), "TERM");
    let status = wait_exit(&mut restarted, Duration::from_secs(10))
        .await
        .expect("restarted server exits");
    assert_eq!(status.code(), Some(0), "{}", read_stderr(&env));
    assert_eq!(provider.request_count(), 1);
}
