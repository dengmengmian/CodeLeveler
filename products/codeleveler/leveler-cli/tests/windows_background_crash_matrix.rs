//! H3: real Windows Runtime / Execution Host fault injection.
//!
//! Every process is real: `leveler.exe serve` (Runtime), `leveler.exe
//! execution-host` (supervisor), `cmd.exe` + `powershell.exe` (background
//! workload). Host crash points use the debug-only one-shot hook in
//! `execution_host.rs`; on Windows it calls `abort()`, and the host's
//! kill-on-close Job Object ends the workload when the supervisor dies.
//!
//! Covers the missing-admission windows, Unknown background tasks, proven
//! exits, host crash, Runtime restart, Command Receipt idempotency, repeated
//! recovery and the next submission. Host-level (Execution Host archive) and
//! full-application (Runtime process + SQLite + client projection) facts are
//! asserted separately.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use leveler_client_protocol::{
    ClientCommand, CommandEnvelope, CommandId, InteractiveRuntimeClient, RuntimeEvent,
};
use leveler_execution::execution_host::{ExecutionHostClient, ExecutionHostConfig, HostRecords};
use leveler_execution::{BackgroundTaskRegistry, BackgroundTaskStatus, ProcessPresence};
use leveler_local_transport::{CreateSessionRequest, LocalSocketRuntimeClient};
use leveler_project::Layout;
use leveler_storage::{Database, EventStore as _};
use leveler_test_support::{ManagedChild, MockResponse, MockServer};

fn leveler_binary() -> PathBuf {
    std::env::var_os("LEVELER_TEST_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_leveler")))
}

fn ps_path(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

struct Environment {
    _temp: tempfile::TempDir,
    home: PathBuf,
    config: PathBuf,
    repo: PathBuf,
}

impl Environment {
    fn new(model_url: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let config = temp.path().join("config");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(config.join("providers")).unwrap();
        std::fs::create_dir_all(config.join("models")).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .arg(&repo)
                .status()
                .unwrap()
                .success()
        );
        std::fs::write(repo.join("tracked.txt"), "before").unwrap();
        std::fs::write(
            home.join("config.toml"),
            "default_model = \"mock/m\"\n\n[update]\nauto_update = false\n",
        )
        .unwrap();
        std::fs::write(
            config.join("providers/mock.yaml"),
            format!("id: mock\nprotocol: openai_chat\nbase_url: {model_url}\n"),
        )
        .unwrap();
        std::fs::write(config.join("models/m.yaml"), MODEL).unwrap();
        Self {
            _temp: temp,
            home,
            config,
            repo,
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(leveler_binary());
        command
            .arg("--repo")
            .arg(&self.repo)
            .env("LEVELER_HOME", &self.home)
            .env("LEVELER_CONFIG_DIR", &self.config)
            .stdin(Stdio::null());
        command
    }

    fn serve(&self, name: &str) -> (ManagedChild, PathBuf) {
        self.serve_with_env(name, &[])
    }

    fn serve_with_env(&self, name: &str, envs: &[(&str, &Path)]) -> (ManagedChild, PathBuf) {
        let ready = self.home.join(format!("{name}-ready.json"));
        let stderr = self.home.join(format!("{name}-stderr.txt"));
        let mut command = self.command();
        command
            .args(["serve", "--ready-json"])
            .arg(&ready)
            .stdout(Stdio::null())
            .stderr(Stdio::from(std::fs::File::create(&stderr).unwrap()));
        for (key, value) in envs {
            command.env(key, value);
        }
        (ManagedChild::spawn(&mut command).unwrap(), ready)
    }

    fn state_dir(&self) -> PathBuf {
        let dirs: Vec<_> = std::fs::read_dir(self.home.join("state/projects"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_dir())
            .collect();
        assert_eq!(dirs.len(), 1, "one isolated project state namespace");
        dirs[0].clone()
    }

    fn host_state(&self) -> PathBuf {
        self.state_dir().join("execution-host")
    }

    fn semantic_dir(&self) -> PathBuf {
        self.state_dir().join("execution-settlement")
    }

    fn socket(&self) -> PathBuf {
        Layout::ephemeral(self.repo.clone(), Some(self.config.clone()), &self.home).socket_path()
    }

    fn background(&self, args: &[&str]) -> String {
        let output = self
            .command()
            .arg("background")
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "background {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn db(&self) -> PathBuf {
        self.state_dir().join("sessions.db")
    }

    fn host_config(&self) -> ExecutionHostConfig {
        ExecutionHostConfig {
            state_dir: self.host_state(),
            repo_root: std::fs::canonicalize(&self.repo).unwrap(),
            executable: leveler_binary(),
        }
    }
}

const MODEL: &str = r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities:
  streaming: true
  tool_calling: true
  parallel_tool_calls: false
  structured_output: true
  reasoning: false
  vision: false
limits:
  context_window: 131072
  reliable_context: 65536
  max_output_tokens: 1024
  max_tool_schema_bytes: 8192
  max_parallel_tool_calls: 1
compatibility:
  synthesize_tool_call_ids: true
  drop_unsupported_fields: true
"#;

fn sse(frames: Vec<serde_json::Value>) -> MockResponse {
    let body = frames
        .into_iter()
        .map(|frame| format!("data: {frame}\n\n"))
        .collect::<String>()
        + "data: [DONE]\n\n";
    MockResponse::Sse { body }
}

fn spawn_response_with_lifetime(
    call_id: &str,
    script: &str,
    lifetime: Option<&str>,
) -> MockResponse {
    let mut arguments = serde_json::json!({
        "command": script,
        "background": true
    });
    if let Some(lifetime) = lifetime {
        arguments["background_lifetime"] = serde_json::Value::String(lifetime.into());
    }
    sse(vec![
        serde_json::json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": call_id, "function": {"name": "command", "arguments": arguments.to_string()}}]}}]}),
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ])
}

fn spawn_response(call_id: &str, script: &str) -> MockResponse {
    spawn_response_with_lifetime(call_id, script, None)
}

fn final_response(text: &str) -> MockResponse {
    sse(vec![serde_json::json!({
        "choices": [{"delta": {"content": text}, "finish_reason": "stop"}]
    })])
}

async fn ready(path: &Path, child: &mut ManagedChild) {
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        if path.exists() {
            return;
        }
        if let Some(status) = child.try_wait().unwrap() {
            let stderr = path.with_file_name(
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .replace("-ready.json", "-stderr.txt"),
            );
            panic!(
                "runtime exited before readiness ({status}); stderr={:?}",
                std::fs::read_to_string(stderr).unwrap_or_default()
            );
        }
        assert!(
            Instant::now() < deadline,
            "runtime did not become ready: {}",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn alive(pid: u32) -> bool {
    match leveler_win_confine::process_is_running(pid) {
        Ok(running) => running,
        Err(error)
            if error.raw_os_error() == Some(leveler_win_confine::ERROR_INVALID_PARAMETER_CODE) =>
        {
            false
        }
        Err(_) => true,
    }
}

fn kill_tree(pid: u32) {
    let status = Command::new(r"C:\Windows\System32\taskkill.exe")
        .args(["/F", "/T", "/PID", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    let _ = status;
}

fn kill_single(pid: u32) {
    let _ = Command::new(r"C:\Windows\System32\taskkill.exe")
        .args(["/F", "/PID", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

struct PidGuard(u32);
impl Drop for PidGuard {
    fn drop(&mut self) {
        if self.0 > 1 {
            kill_tree(self.0);
        }
    }
}

fn pid_from_marker(marker: &Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(text) = std::fs::read_to_string(marker)
            && let Some(pid) = text.split_whitespace().nth(1)
            && let Ok(pid) = pid.parse()
        {
            return pid;
        }
        assert!(
            Instant::now() < deadline,
            "fault marker never held a pid: {}",
            marker.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn host_pid(state_dir: &Path) -> u32 {
    let ready: serde_json::Value =
        serde_json::from_slice(&std::fs::read(state_dir.join("ready.json")).unwrap()).unwrap();
    ready["pid"].as_u64().expect("host pid") as u32
}

fn host_tasks(state_dir: &Path) -> Vec<serde_json::Value> {
    let bytes = std::fs::read(state_dir.join("tasks.json")).unwrap_or_default();
    if bytes.is_empty() {
        return Vec::new();
    }
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn find_task(tasks: &[serde_json::Value], id: &str) -> Option<serde_json::Value> {
    tasks
        .iter()
        .find(|task| task["snapshot"]["id"].as_str() == Some(id))
        .cloned()
}

fn durable_intents(state_dir: &Path) -> Vec<serde_json::Value> {
    let read_if_present = |name: &str| {
        let path = state_dir.join(name);
        if path.exists() {
            read_json(&path)
        } else {
            Vec::new()
        }
    };
    let active = read_if_present("intents.json");
    if !active.is_empty() {
        return active;
    }
    read_if_present("intents.unresolved.json")
        .into_iter()
        .map(|entry| entry["intent"].clone())
        .collect()
}

fn read_json(path: &Path) -> Vec<serde_json::Value> {
    let bytes = std::fs::read(path).unwrap_or_default();
    if bytes.is_empty() {
        return Vec::new();
    }
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn count_occurrences(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

async fn wait_until<F>(mut probe: F, what: &str) -> Result<(), String>
where
    F: FnMut() -> Result<bool, String>,
{
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if probe()? {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for {what}"));
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn event_session(id: &str) -> leveler_core::SessionId {
    leveler_core::SessionId::new(id)
}

async fn finished_events(path: &Path, session: &str) -> Vec<serde_json::Value> {
    let Ok(db) = Database::connect(path).await else {
        return Vec::new();
    };
    db.load_by_types(&event_session(session), &["background_task_finished"])
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|row| {
            serde_json::json!({
                "event_type": row.event_type,
                "payload": row.payload,
            })
        })
        .collect()
}

async fn wait_finished_events(path: &Path, session: &str, expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let count = finished_events(path, session).await.len();
        if count >= expected {
            assert_eq!(count, expected, "the durable terminal fact is written once");
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the recovered terminal fact never became durable ({count}/{expected})"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn journal_settlement(env: &Environment, task_id: &str) -> Option<serde_json::Value> {
    let entries = std::fs::read_dir(env.semantic_dir()).ok()?;
    for entry in entries.flatten() {
        let bytes = std::fs::read(entry.path()).ok()?;
        let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        if value["task_id"].as_str() == Some(task_id) {
            return value.get("settlement").cloned();
        }
    }
    None
}

async fn create_session(
    client: &LocalSocketRuntimeClient,
    goal: &str,
    collaboration: leveler_local_transport::CollaborationMode,
) -> String {
    client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::AutoApprove,
            goal: goal.into(),
            model: None,
            mode: leveler_client_protocol::PermissionProfile::FullAccess,
            permission_contract: None,
        })
        .await
        .unwrap()
        .session
        .id
        .to_string()
}

async fn create_goal_session(client: &LocalSocketRuntimeClient, goal: &str) -> String {
    create_session(
        client,
        goal,
        leveler_local_transport::CollaborationMode::Goal,
    )
    .await
}

async fn submit(client: &LocalSocketRuntimeClient, session: &str, content: &str) {
    client
        .send(ClientCommand::SubmitMessage {
            session_id: leveler_client_protocol::SessionId::new(session),
            content: content.to_string(),
            attachments: vec![],
        })
        .await
        .unwrap();
}

async fn wait_hosted_task(
    client: &LocalSocketRuntimeClient,
    session: &str,
) -> (String, Option<u32>) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let snapshot = client
            .snapshot(&leveler_client_protocol::SessionId::new(session))
            .await
            .unwrap();
        if let Some(task) = snapshot
            .active_background_tasks
            .iter()
            .find(|task| task.task_id.starts_with("host-"))
        {
            return (task.task_id.clone(), task.pid);
        }
        assert!(
            Instant::now() < deadline,
            "the production tool never published a supervised task: {snapshot:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// A replacement Runtime serves its first frame before host startup recovery
/// settles, so a snapshot built during that window carries the recovery state
/// and omits host-only tasks by contract. Wait for the bounded recovery grace
/// to settle before requiring the preserved task to appear.
async fn wait_active_task(
    client: &LocalSocketRuntimeClient,
    session: &str,
    task_id: &str,
) -> leveler_client_protocol::UiActiveBackgroundTask {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let snapshot = client
            .snapshot(&leveler_client_protocol::SessionId::new(session))
            .await
            .unwrap();
        if let Some(task) = snapshot
            .active_background_tasks
            .iter()
            .find(|task| task.task_id == task_id)
        {
            return task.clone();
        }
        assert!(
            Instant::now() < deadline,
            "the preserved task never appeared after startup recovery: {snapshot:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn wait_archived(
    state_dir: &Path,
    id: &str,
    predicate: impl Fn(&serde_json::Value) -> bool + Copy,
    what: &str,
) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(task) = find_task(&host_tasks(state_dir), id)
            && predicate(&task)
        {
            return task;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn stop_isolated_host(state_dir: &Path) {
    if let Ok(bytes) = std::fs::read(state_dir.join("ready.json"))
        && let Ok(ready) = serde_json::from_slice::<serde_json::Value>(&bytes)
        && let Some(pid) = ready["pid"].as_u64()
    {
        kill_tree(pid as u32);
    }
}

fn fault_env<'a>(marker: &'a Path, point: &'a str) -> [(&'a str, &'a Path); 2] {
    [
        ("LEVELER_EXECUTION_HOST_FAULT", Path::new(point)),
        ("LEVELER_EXECUTION_HOST_FAULT_MARKER", marker),
    ]
}

fn write_script(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
}

fn powershell_command(script: &Path) -> String {
    format!(
        "powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\"",
        ps_path(script)
    )
}

// ---------------------------------------------------------------------------
// H1 / B2 — missing semantic admission: intent durable, host dies before spawn.
// ---------------------------------------------------------------------------
#[test]
fn h1_host_crash_before_spawn_keeps_an_intent_and_never_fabricates_running() {
    leveler_test_support::bounded_test(
        "h1_host_crash_before_spawn_keeps_an_intent_and_never_fabricates_running",
        Duration::from_secs(120),
        || async {
            let nonce = format!("h1-{}", std::process::id());
            let mock = MockServer::start(vec![]).await;
            let env = Environment::new(&mock.base_url());
            let marker = env.home.join("h1-fault.marker");
            let (mut runtime_a, ready_a) =
                env.serve_with_env("h1-a", &fault_env(&marker, "after-intent"));
            ready(&ready_a, &mut runtime_a).await;
            let client = LocalSocketRuntimeClient::connect(&env.socket())
                .await
                .unwrap();
            let session = create_goal_session(&client, "h1 crash before spawn").await;
            mock.push(spawn_response(
                "h1-spawn",
                "echo should-not-run > h1-spawn.log",
            ))
            .await;
            mock.push(MockResponse::NeverResponds).await;
            submit(&client, &session, "Start the background command.").await;

            wait_until(|| Ok(marker.exists()), "the host fault marker")
                .await
                .unwrap();
            let host_state = env.host_state();
            let host = pid_from_marker(&marker);
            wait_until(|| Ok(!alive(host)), "the injected host death")
                .await
                .unwrap();

            let intents = durable_intents(&host_state);
            assert_eq!(
                intents.len(),
                1,
                "the durable intent must survive: {intents:?}"
            );
            let intent_id = intents[0]["id"].as_str().unwrap().to_string();
            assert!(intent_id.starts_with("host-"), "{intent_id}");
            assert!(
                host_tasks(&host_state).is_empty(),
                "no process fact may exist before the OS spawn"
            );
            assert!(
                !env.repo.join("h1-spawn.log").exists(),
                "the command must never have run"
            );
            assert!(
                journal_settlement(&env, &intent_id).is_none_or(|value| value.is_null()),
                "a missing semantic admission must not be settled"
            );

            let _ = runtime_a.kill();
            let _ = runtime_a.wait();
            let (mut runtime_b, ready_b) = env.serve("h1-b");
            ready(&ready_b, &mut runtime_b).await;
            let client_b = LocalSocketRuntimeClient::connect(&env.socket())
                .await
                .unwrap();
            let list: Vec<serde_json::Value> =
                serde_json::from_str(&env.background(&["list", "--json"])).unwrap();
            assert!(
                list.iter()
                    .all(|task| task["task_id"] != intent_id.as_str()),
                "an unresolved intent is not a running task: {list:?}"
            );
            assert!(
                host_tasks(&host_state).is_empty(),
                "recovery must not synthesize a process fact"
            );
            assert!(
                read_json(&host_state.join("intents.json")).is_empty(),
                "recovery moved the intent out of the active set"
            );
            let unresolved = read_json(&host_state.join("intents.unresolved.json"));
            assert_eq!(unresolved.len(), 1, "{unresolved:?}");
            assert_eq!(unresolved[0]["intent"]["id"], intent_id.as_str());
            assert!(
                !env.repo.join("h1-spawn.log").exists(),
                "recovery must not replay the spawn: nonce={nonce}"
            );
            let snapshot = client_b
                .snapshot(&leveler_client_protocol::SessionId::new(&session))
                .await
                .unwrap();
            assert!(
                snapshot
                    .background_tasks
                    .iter()
                    .all(|task| task.task_id != intent_id),
                "the session projection must not claim an unproven process"
            );
            eprintln!(
                "H1 PASS intent={intent_id} host_pid={host} runtime_a={} tasks=0 spawned=false",
                runtime_a.id()
            );
            let _ = runtime_b.kill();
            let _ = runtime_b.wait();
            stop_isolated_host(&host_state);
        },
    );
}

// ---------------------------------------------------------------------------
// H3 — host crash while running: Unknown + proven Gone, never fabricated exit.
// ---------------------------------------------------------------------------
#[test]
fn h3_host_crash_while_running_is_unknown_gone_and_never_settles() {
    leveler_test_support::bounded_test(
        "h3_host_crash_while_running_is_unknown_gone_and_never_settles",
        Duration::from_secs(150),
        || async {
            let nonce = format!("h3-{}", std::process::id());
            let mock = MockServer::start(vec![]).await;
            let env = Environment::new(&mock.base_url());
            let (mut runtime_a, ready_a) = env.serve("h3-a");
            ready(&ready_a, &mut runtime_a).await;
            let client = LocalSocketRuntimeClient::connect(&env.socket())
                .await
                .unwrap();
            let session = create_goal_session(&client, "h3 host crash while running").await;
            let ready_file = env.repo.join("h3-ready.txt");
            let release = env.repo.join("h3-release.txt");
            let script_file = env.repo.join("h3.ps1");
            write_script(
                &script_file,
                &format!(
                    "$ErrorActionPreference='Stop'\r\n\
                     Set-Content -LiteralPath '{}' -Value 'READY_{nonce}'\r\n\
                     while (-not (Test-Path -LiteralPath '{}')) {{ Start-Sleep -Milliseconds 50 }}\r\n\
                     Set-Content -LiteralPath '{}' -Value 'DONE_{nonce}'\r\n",
                    ps_path(&ready_file),
                    ps_path(&release),
                    ps_path(&env.repo.join("h3-done.txt"))
                ),
            );
            mock.push(spawn_response(
                "h3-spawn",
                &powershell_command(&script_file),
            ))
            .await;
            mock.push(MockResponse::NeverResponds).await;
            submit(&client, &session, "Start the long background command.").await;
            let (task_id, pid) = wait_hosted_task(&client, &session).await;
            let pid = pid.expect("started pid");
            let _workload_guard = PidGuard(pid);
            let host_state = env.host_state();
            let host = host_pid(&host_state);
            let started = wait_archived(
                &host_state,
                &task_id,
                |task| task["snapshot"]["status"] == "Running",
                "the durable started fact",
            )
            .await;
            let start_identity = started["snapshot"]["start_identity"]
                .as_str()
                .unwrap()
                .to_string();
            assert_eq!(
                leveler_execution::process_identity::verify_process_identity(pid, &start_identity),
                leveler_execution::process_identity::ProcessIdentity::Matches
            );
            wait_until(|| Ok(ready_file.exists()), "the real workload start")
                .await
                .unwrap();
            assert!(alive(host));

            // Real host death. On Windows the kill-on-close Job Object ends the
            // workload tree with the supervisor; recovery must prove Gone.
            kill_tree(host);
            wait_until(|| Ok(!alive(host)), "the host to die")
                .await
                .unwrap();
            wait_until(|| Ok(!alive(pid)), "the job-owned workload to die")
                .await
                .unwrap();
            assert!(
                !env.repo.join("h3-done.txt").exists(),
                "the killed workload never reached its done branch"
            );

            let _ = runtime_a.kill();
            let _ = runtime_a.wait();
            let (mut runtime_b, ready_b) = env.serve("h3-b");
            ready(&ready_b, &mut runtime_b).await;
            let client_b = LocalSocketRuntimeClient::connect(&env.socket())
                .await
                .unwrap();
            let _ = client_b
                .snapshot(&leveler_client_protocol::SessionId::new(&session))
                .await
                .unwrap();
            let list: Vec<serde_json::Value> =
                serde_json::from_str(&env.background(&["list", "--json"])).unwrap();
            let entry = list
                .iter()
                .find(|task| task["task_id"] == task_id.as_str())
                .unwrap_or_else(|| panic!("the lost task must stay visible: {list:?}"));
            assert_eq!(entry["status"], "unknown", "{entry}");

            let config = env.host_config();
            let probe = ExecutionHostClient::probe(&config)
                .await
                .expect("probe after host death");
            assert!(probe.client.is_none(), "the old host must not answer");
            let recovered = find_task(&host_tasks(&host_state), &task_id).unwrap();
            assert_eq!(recovered["snapshot"]["status"], "Unknown");
            assert!(recovered["result"].is_null(), "no fabricated completion");
            assert_eq!(recovered["loss"]["previous"], "Running");
            assert_eq!(recovered["loss"]["process"], "Gone");
            assert!(
                recovered["snapshot"]["exit_code"].is_null(),
                "no exit code was observed: {recovered}"
            );
            let records = HostRecords::read(&host_state).expect("archive");
            let record = records.task(&task_id).expect("archived task");
            assert_eq!(record.snapshot.status, BackgroundTaskStatus::Unknown);
            assert_eq!(record.loss.as_ref().unwrap().process, ProcessPresence::Gone);
            assert!(record.result.is_none());

            let _replacement = ExecutionHostClient::ensure(config.clone())
                .await
                .expect("a lost host must not block startup");
            let registry = BackgroundTaskRegistry::new().with_execution_host(config);
            let seen = registry
                .get_authorized(&task_id, &session, true)
                .await
                .unwrap();
            assert_eq!(seen.status, BackgroundTaskStatus::Unknown);
            // On Windows the host's kill-on-close Job Object ends the workload
            // with the supervisor, so recovery proves Gone. A proven exit may
            // settle the write reservation, but only with the lost-host note
            // and an explicitly unknown change set — never as a clean success.
            let settlement = journal_settlement(&env, &task_id)
                .expect("a recovery-proven Gone exit authorizes the settlement");
            let note = settlement["note"].as_str().unwrap_or_default();
            assert!(
                note.contains("owning execution host was lost"),
                "the settlement must name the lost host: {settlement}"
            );
            let modified = settlement["modified"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            assert!(
                modified.iter().any(|path| path == "h3-ready.txt"),
                "the recovered diff must reflect the workload's real file: {settlement}"
            );
            let stopped = registry
                .kill_authorized(&task_id, &session, true)
                .await
                .unwrap();
            assert_eq!(stopped.status, BackgroundTaskStatus::Unknown);
            assert_eq!(
                journal_settlement(&env, &task_id),
                Some(settlement),
                "a stop read must not rewrite the recovered settlement"
            );
            // The production session projection persists the recovered terminal
            // engine fact, exactly once, for a recovered hosted record.
            let projected = client_b
                .snapshot(&leveler_client_protocol::SessionId::new(&session))
                .await
                .unwrap();
            assert!(
                projected
                    .background_tasks
                    .iter()
                    .any(|task| task.task_id == task_id
                        && task.state == leveler_client_protocol::UiBackgroundTaskState::Unknown),
                "the session projection must carry Unknown: {projected:?}"
            );
            wait_finished_events(&env.db(), &session, 1).await;
            let finished = finished_events(&env.db(), &session).await;
            let payload: serde_json::Value =
                serde_json::from_str(finished[0]["payload"].as_str().unwrap_or_default()).unwrap();
            let payload = &payload["payload"];
            assert_eq!(payload["status"], "Unknown", "payload={payload}");
            assert!(payload["exit_code"].is_null(), "payload={payload}");

            // Repeated recovery is stable: one record, one terminal fact.
            let _ = runtime_b.kill();
            let _ = runtime_b.wait();
            let (mut runtime_c, ready_c) = env.serve("h3-c");
            ready(&ready_c, &mut runtime_c).await;
            let client_c = LocalSocketRuntimeClient::connect(&env.socket())
                .await
                .unwrap();
            let _ = client_c
                .snapshot(&leveler_client_protocol::SessionId::new(&session))
                .await
                .unwrap();
            let tasks = host_tasks(&host_state);
            assert_eq!(
                tasks
                    .iter()
                    .filter(|task| task["snapshot"]["id"] == task_id.as_str())
                    .count(),
                1,
                "recovery is idempotent: {tasks:?}"
            );
            assert_eq!(
                finished_events(&env.db(), &session).await.len(),
                1,
                "one durable terminal fact"
            );
            eprintln!(
                "H3 PASS task={task_id} host_pid={host} child_pid={pid} \
                 start_identity={start_identity} status=unknown process=gone settlement=pending \
                 no_signal=true repeated_recovery=stable"
            );
            let _ = runtime_c.kill();
            let _ = runtime_c.wait();
            stop_isolated_host(&host_state);
        },
    );
}

// ---------------------------------------------------------------------------
// H4 — child exited, host dies before the completion record is durable.
// ---------------------------------------------------------------------------
#[test]
fn h4_host_crash_after_exit_before_result_is_unknown_not_completed() {
    leveler_test_support::bounded_test(
        "h4_host_crash_after_exit_before_result_is_unknown_not_completed",
        Duration::from_secs(150),
        || async {
            let nonce = format!("h4-{}", std::process::id());
            let mock = MockServer::start(vec![]).await;
            let env = Environment::new(&mock.base_url());
            let marker = env.home.join("h4-fault.marker");
            let (mut runtime_a, ready_a) =
                env.serve_with_env("h4-a", &fault_env(&marker, "before-terminal-persist"));
            ready(&ready_a, &mut runtime_a).await;
            let client = LocalSocketRuntimeClient::connect(&env.socket())
                .await
                .unwrap();
            let session = create_goal_session(&client, "h4 crash after exit").await;
            let release = env.repo.join("h4-release.txt");
            let script_file = env.repo.join("h4.ps1");
            write_script(
                &script_file,
                &format!(
                    "$ErrorActionPreference='Stop'\r\n\
                     Write-Output 'STARTED_{nonce}'\r\n\
                     while (-not (Test-Path -LiteralPath '{}')) {{ Start-Sleep -Milliseconds 20 }}\r\n\
                     Write-Output 'DONE_{nonce}'\r\n\
                     exit 3\r\n",
                    ps_path(&release)
                ),
            );
            mock.push(spawn_response(
                "h4-spawn",
                &powershell_command(&script_file),
            ))
            .await;
            mock.push(MockResponse::NeverResponds).await;
            submit(&client, &session, "Run the command.").await;
            let (task_id, pid) = wait_hosted_task(&client, &session).await;
            let _workload_guard = pid.map(PidGuard);
            let host_state = env.host_state();
            wait_archived(
                &host_state,
                &task_id,
                |task| task["snapshot"]["status"] == "Running",
                "the durable started fact before exit",
            )
            .await;
            std::fs::write(&release, b"go").unwrap();

            wait_until(|| Ok(marker.exists()), "the host fault marker")
                .await
                .unwrap();
            let host = pid_from_marker(&marker);
            wait_until(|| Ok(!alive(host)), "the injected host death")
                .await
                .unwrap();
            let tasks = host_tasks(&host_state);
            assert_eq!(tasks.len(), 1, "{tasks:?}");
            let task = &tasks[0];
            assert_eq!(task["snapshot"]["id"], task_id.as_str());
            let shape = task["snapshot"]["status"].as_str().unwrap_or_default();
            assert!(
                shape == "Running" || shape == "Unknown",
                "the pre-terminal shape is Running or converged Unknown: {task}"
            );
            assert!(
                task["result"].is_null(),
                "the completion record was never durable: {task}"
            );

            let _ = runtime_a.kill();
            let _ = runtime_a.wait();
            let (mut runtime_b, ready_b) = env.serve("h4-b");
            ready(&ready_b, &mut runtime_b).await;
            let list: Vec<serde_json::Value> =
                serde_json::from_str(&env.background(&["list", "--json"])).unwrap();
            let entry = list
                .iter()
                .find(|task| task["task_id"] == task_id.as_str())
                .unwrap_or_else(|| panic!("{list:?}"));
            assert_eq!(entry["status"], "unknown", "{entry}");
            assert!(entry["exit_code"].is_null(), "{entry}");
            let recovered = find_task(&host_tasks(&host_state), &task_id).unwrap();
            assert_eq!(recovered["snapshot"]["status"], "Unknown");
            assert!(
                recovered["result"].is_null(),
                "no completion may be synthesized: {recovered}"
            );
            let client_b = LocalSocketRuntimeClient::connect(&env.socket())
                .await
                .unwrap();
            let _ = client_b
                .snapshot(&leveler_client_protocol::SessionId::new(&session))
                .await
                .unwrap();
            wait_finished_events(&env.db(), &session, 1).await;
            assert_eq!(recovered["loss"]["previous"], "Running");
            assert_eq!(recovered["loss"]["process"], "Gone");
            assert!(
                recovered["snapshot"]["exit_code"].is_null(),
                "an uncommitted exit code must not survive as Unknown: {recovered}"
            );
            let finished = finished_events(&env.db(), &session).await;
            assert_eq!(finished.len(), 1, "{finished:?}");
            let payload: serde_json::Value =
                serde_json::from_str(finished[0]["payload"].as_str().unwrap()).unwrap();
            let payload = &payload["payload"];
            assert_eq!(payload["status"], "Unknown", "payload={payload}");
            assert!(payload["exit_code"].is_null(), "payload={payload}");
            assert_eq!(payload["is_error"], true, "payload={payload}");
            eprintln!(
                "H4 PASS task={task_id} host_pid={host} status=unknown result=none \
                 observed_exit_code=none loss=gone nonce={nonce}"
            );
            let _ = runtime_b.kill();
            let _ = runtime_b.wait();
            stop_isolated_host(&host_state);
        },
    );
}

// ---------------------------------------------------------------------------
// H5 — durable proven exit survives host death and repeated Runtime recovery.
// ---------------------------------------------------------------------------
#[test]
fn h5_result_durable_before_host_death_survives_repeated_recovery() {
    leveler_test_support::bounded_test(
        "h5_result_durable_before_host_death_survives_repeated_recovery",
        Duration::from_secs(180),
        || async {
            let nonce = format!("h5-{}", std::process::id());
            let mock = MockServer::start(vec![]).await;
            let env = Environment::new(&mock.base_url());
            let (mut runtime_a, ready_a) = env.serve("h5-a");
            ready(&ready_a, &mut runtime_a).await;
            let client = LocalSocketRuntimeClient::connect(&env.socket())
                .await
                .unwrap();
            let session = create_goal_session(&client, "h5 durable result").await;
            let release = env.repo.join("h5-release.txt");
            let side = env.repo.join("h5-side.log");
            let script_file = env.repo.join("h5.ps1");
            write_script(
                &script_file,
                &format!(
                    "$ErrorActionPreference='Stop'\r\n\
                     Write-Output 'STARTED_{nonce}'\r\n\
                     while (-not (Test-Path -LiteralPath '{}')) {{ Start-Sleep -Milliseconds 20 }}\r\n\
                     Add-Content -LiteralPath '{}' -Value '{nonce}'\r\n\
                     Write-Output 'DONE_{nonce}'\r\n\
                     exit 7\r\n",
                    ps_path(&release),
                    ps_path(&side)
                ),
            );
            mock.push(spawn_response(
                "h5-spawn",
                &powershell_command(&script_file),
            ))
            .await;
            mock.push(MockResponse::NeverResponds).await;
            submit(&client, &session, "Run the command.").await;

            let (task_id, pid) = wait_hosted_task(&client, &session).await;
            let pid = pid.expect("pid");
            let _workload_guard = PidGuard(pid);
            std::fs::write(&release, b"go").unwrap();
            let host_state = env.host_state();
            let host = host_pid(&host_state);
            let finished = wait_archived(
                &host_state,
                &task_id,
                |task| task["snapshot"]["status"] == "Exited" && task["result"].is_object(),
                "the durable completion record",
            )
            .await;
            let result_id = finished["result"]["result_id"]
                .as_str()
                .unwrap()
                .to_string();
            assert_eq!(finished["result"]["exit_code"], 7);
            let log = finished["snapshot"]["log"].as_str().unwrap();
            assert!(log.contains("STARTED"), "{log}");
            assert!(log.contains("DONE"), "{log}");

            // The supervisor dies only after the proven exit is durable.
            kill_tree(host);
            wait_until(|| Ok(!alive(host)), "the host to die")
                .await
                .unwrap();

            let _ = runtime_a.kill();
            let _ = runtime_a.wait();
            let (mut runtime_b, ready_b) = env.serve("h5-b");
            ready(&ready_b, &mut runtime_b).await;
            let client_b = LocalSocketRuntimeClient::connect(&env.socket())
                .await
                .unwrap();
            let snapshot = client_b
                .snapshot(&leveler_client_protocol::SessionId::new(&session))
                .await
                .unwrap();
            let record = snapshot
                .background_tasks
                .iter()
                .find(|record| record.task_id == task_id)
                .unwrap_or_else(|| panic!("no recovered record: {snapshot:?}"));
            assert_eq!(record.exit_code, Some(7));
            let recovered = find_task(&host_tasks(&host_state), &task_id).unwrap();
            assert_eq!(recovered["result"]["result_id"], result_id.as_str());
            assert!(
                recovered["loss"].is_null(),
                "a proven exit needs no loss record"
            );

            // A second runtime crash/recovery cycle must not duplicate anything.
            let _ = runtime_b.kill();
            let _ = runtime_b.wait();
            let (mut runtime_c, ready_c) = env.serve("h5-c");
            ready(&ready_c, &mut runtime_c).await;
            let _ = LocalSocketRuntimeClient::connect(&env.socket())
                .await
                .unwrap();
            let tasks = host_tasks(&host_state);
            let records: Vec<_> = tasks
                .iter()
                .filter(|task| task["snapshot"]["id"] == task_id.as_str())
                .collect();
            assert_eq!(records.len(), 1, "one task identity: {tasks:?}");
            assert_eq!(records[0]["result"]["result_id"], result_id.as_str());
            let finished = finished_events(&env.db(), &session).await;
            assert_eq!(finished.len(), 1, "one terminal fact: {finished:?}");
            assert_eq!(
                count_occurrences(&std::fs::read_to_string(&side).unwrap_or_default(), &nonce),
                1
            );
            eprintln!(
                "H5 PASS task={task_id} host_pid={host} background_pid={pid} result_id={result_id} \
                 exit_code=7 repeated_recovery=stable terminal_events=1"
            );
            let _ = runtime_c.kill();
            let _ = runtime_c.wait();
            stop_isolated_host(&host_state);
        },
    );
}

// ---------------------------------------------------------------------------
// Runtime crash matrix: runtime-lifetime task survives two runtime restarts.
// ---------------------------------------------------------------------------
#[test]
fn runtime_restart_preserves_the_same_runtime_lifetime_task() {
    leveler_test_support::bounded_test(
        "runtime_restart_preserves_the_same_runtime_lifetime_task",
        Duration::from_secs(180),
        || async {
            let nonce = format!("b14-{}", std::process::id());
            let mock = MockServer::start(vec![]).await;
            let env = Environment::new(&mock.base_url());
            let (mut runtime_a, ready_a) = env.serve("b14-a");
            ready(&ready_a, &mut runtime_a).await;
            let client_a = LocalSocketRuntimeClient::connect(&env.socket())
                .await
                .unwrap();
            let session = create_goal_session(&client_a, "b14 double runtime crash").await;
            let spawn_log = env.repo.join("b14-spawn.log");
            let side_log = env.repo.join("b14-side.log");
            let release = env.repo.join("b14-release.txt");
            let heartbeat = env.repo.join("b14-heartbeat.log");
            let script_file = env.repo.join("b14.ps1");
            write_script(
                &script_file,
                &format!(
                    "$ErrorActionPreference='Stop'\r\n\
                     Add-Content -LiteralPath '{}' -Value 'SPAWN_{nonce}'\r\n\
                     while (-not (Test-Path -LiteralPath '{}')) {{\r\n\
                       Add-Content -LiteralPath '{}' -Value 'HEARTBEAT_{nonce}'\r\n\
                       Write-Output 'HEARTBEAT'\r\n\
                       Start-Sleep -Milliseconds 50\r\n\
                     }}\r\n\
                     Add-Content -LiteralPath '{}' -Value 'SIDE_{nonce}'\r\n\
                     Write-Output 'COMPLETED'\r\n\
                     exit 0\r\n",
                    ps_path(&spawn_log),
                    ps_path(&release),
                    ps_path(&heartbeat),
                    ps_path(&side_log)
                ),
            );
            mock.push(spawn_response_with_lifetime(
                "b14-spawn",
                &powershell_command(&script_file),
                Some("runtime"),
            ))
            .await;
            mock.push(MockResponse::NeverResponds).await;
            submit(&client_a, &session, "Start the long background command.").await;

            let (task_id, pid) = wait_hosted_task(&client_a, &session).await;
            let pid = pid.expect("pid");
            let _workload_guard = PidGuard(pid);
            let host_state = env.host_state();
            let host = host_pid(&host_state);
            let _host_guard = PidGuard(host);
            let start_identity = wait_archived(
                &host_state,
                &task_id,
                |task| task["snapshot"]["status"] == "Running",
                "the started fact",
            )
            .await["snapshot"]["start_identity"]
                .as_str()
                .unwrap()
                .to_string();
            // The fixture script appends with PowerShell `Add-Content`, which
            // fails with a sharing violation while another process reads the
            // file on Windows. Poll metadata only while the workload runs and
            // read the contents after it exits.
            wait_until(
                || Ok(spawn_log.exists() && heartbeat.exists()),
                "the PowerShell workload to start and heartbeat",
            )
            .await
            .unwrap();

            // First real Runtime kill: the Runtime process dies alone; its
            // detached Execution Host is a separate owner and must survive.
            kill_single(runtime_a.id());
            let _ = runtime_a.wait();
            wait_until(|| Ok(alive(host) && alive(pid)), "host/workload survival")
                .await
                .unwrap();
            let (mut runtime_b, ready_b) = env.serve("b14-b");
            ready(&ready_b, &mut runtime_b).await;
            let client_b = LocalSocketRuntimeClient::connect(&env.socket())
                .await
                .unwrap();
            let recovered = wait_active_task(&client_b, &session, &task_id).await;
            assert_eq!(recovered.pid, Some(pid));

            // Second real Runtime kill while the same task still runs.
            kill_single(runtime_b.id());
            let _ = runtime_b.wait();
            assert!(alive(host) && alive(pid));
            assert_eq!(
                leveler_execution::process_identity::verify_process_identity(pid, &start_identity),
                leveler_execution::process_identity::ProcessIdentity::Matches
            );
            let (mut runtime_c, ready_c) = env.serve("b14-c");
            ready(&ready_c, &mut runtime_c).await;
            let client_c = LocalSocketRuntimeClient::connect(&env.socket())
                .await
                .unwrap();
            let recovered = wait_active_task(&client_c, &session, &task_id).await;
            assert_eq!(recovered.pid, Some(pid), "same execution instance");
            assert!(
                heartbeat.exists(),
                "the workload kept running through both restarts"
            );

            std::fs::write(&release, b"go").unwrap();
            let finished = wait_archived(
                &host_state,
                &task_id,
                |task| task["snapshot"]["status"] == "Exited" && task["result"].is_object(),
                "the completion record",
            )
            .await;
            assert_eq!(finished["snapshot"]["exit_code"], 0);
            assert!(
                std::fs::read_to_string(&heartbeat)
                    .unwrap_or_default()
                    .contains(&nonce),
                "the heartbeat recorded the workload"
            );
            assert_eq!(
                count_occurrences(
                    &std::fs::read_to_string(&spawn_log).unwrap_or_default(),
                    &nonce
                ),
                1,
                "no respawn across two runtime crashes"
            );
            assert_eq!(
                count_occurrences(
                    &std::fs::read_to_string(&side_log).unwrap_or_default(),
                    &nonce
                ),
                1
            );
            assert_eq!(
                host_tasks(&host_state)
                    .iter()
                    .filter(|task| task["snapshot"]["id"] == task_id.as_str())
                    .count(),
                1
            );
            eprintln!(
                "B14 PASS task={task_id} host_pid={host} background_pid={pid} \
                 start_identity={start_identity} runtime_kills=2 spawn_count=1 side_effect_count=1"
            );
            let _ = runtime_c.kill();
            let _ = runtime_c.wait();
            stop_isolated_host(&host_state);
        },
    );
}

// ---------------------------------------------------------------------------
// Command Receipt survives Runtime restart, and the next submit works.
// ---------------------------------------------------------------------------
#[test]
fn command_receipt_replay_and_next_submit_after_runtime_restart() {
    leveler_test_support::bounded_test(
        "command_receipt_replay_and_next_submit_after_runtime_restart",
        Duration::from_secs(150),
        || async {
            let mock = MockServer::start(vec![final_response("receipt answered")]).await;
            let env = Environment::new(&mock.base_url());
            let (mut runtime_a, ready_a) = env.serve("receipt-a");
            ready(&ready_a, &mut runtime_a).await;
            let client = LocalSocketRuntimeClient::connect(&env.socket())
                .await
                .unwrap();
            let session = create_session(
                &client,
                "receipt session",
                leveler_local_transport::CollaborationMode::Chat,
            )
            .await;
            let command_id = CommandId::new("windows-receipt-1");
            let envelope = CommandEnvelope {
                command_id: command_id.clone(),
                session_id: leveler_client_protocol::SessionId::new(&session),
                expected_version: None,
                issued_at: leveler_core::now().to_rfc3339(),
                command: ClientCommand::SubmitMessage {
                    session_id: leveler_client_protocol::SessionId::new(&session),
                    content: "the durable receipt input".into(),
                    attachments: vec![],
                },
            };
            client.deliver(envelope.clone()).await.unwrap();
            let deadline = Instant::now() + Duration::from_secs(40);
            loop {
                let snapshot = client
                    .snapshot(&leveler_client_protocol::SessionId::new(&session))
                    .await
                    .unwrap();
                if snapshot
                    .messages
                    .iter()
                    .any(|message| message.text.contains("receipt answered"))
                {
                    break;
                }
                assert!(Instant::now() < deadline, "the receipt turn never answered");
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            let turns_before = turn_count(&env.db(), &session).await;
            assert_eq!(turns_before, 1, "one turn for the delivered command");

            kill_tree(runtime_a.id());
            let _ = runtime_a.wait();
            let (mut runtime_b, ready_b) = env.serve("receipt-b");
            ready(&ready_b, &mut runtime_b).await;
            let client_b = LocalSocketRuntimeClient::connect(&env.socket())
                .await
                .unwrap();
            client_b.deliver(envelope).await.unwrap();
            tokio::time::sleep(Duration::from_millis(500)).await;
            assert_eq!(
                turn_count(&env.db(), &session).await,
                1,
                "a completed receipt must not execute twice after restart"
            );
            let snapshot = client_b
                .snapshot(&leveler_client_protocol::SessionId::new(&session))
                .await
                .unwrap();
            let user_messages = snapshot
                .messages
                .iter()
                .filter(|message| message.text.contains("the durable receipt input"))
                .count();
            assert_eq!(user_messages, 1, "the accepted input exists once");

            // The next submission after recovery is accepted and answered.
            mock.clear().await;
            mock.push(final_response("next submit answered")).await;
            let next_session = create_session(
                &client_b,
                "next submit session",
                leveler_local_transport::CollaborationMode::Chat,
            )
            .await;
            let mut events =
                client_b.subscribe_session(&leveler_client_protocol::SessionId::new(&next_session));
            client_b
                .send(ClientCommand::SubmitMessage {
                    session_id: leveler_client_protocol::SessionId::new(&next_session),
                    content: "next submit after recovery".into(),
                    attachments: vec![],
                })
                .await
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(40);
            let mut answered = String::new();
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                match tokio::time::timeout(left, events.recv()).await {
                    Ok(Ok(RuntimeEvent::AssistantTextDelta { delta, .. })) => {
                        answered.push_str(&delta);
                    }
                    Ok(Ok(RuntimeEvent::TurnAnswered))
                    | Ok(Ok(RuntimeEvent::TurnCompleted))
                    | Ok(Ok(RuntimeEvent::TurnCompletedWithWarnings { .. }))
                    | Ok(Ok(RuntimeEvent::TurnCompletedPartiallyUnverified { .. })) => break,
                    Ok(Ok(RuntimeEvent::TurnFailed { error, .. })) => {
                        panic!("the next submit failed: {error}")
                    }
                    Ok(Ok(_)) => {}
                    Ok(Err(error)) => panic!("event stream closed: {error}"),
                    Err(_) => panic!("next submit never answered; got {answered:?}"),
                }
            }
            assert!(
                answered.contains("next submit answered"),
                "the next submission after recovery must be served: {answered:?}"
            );
            eprintln!(
                "RECEIPT PASS command_id={} turns=1 replay=idempotent next_submit=answered",
                command_id.as_str()
            );
            let _ = runtime_b.kill();
            let _ = runtime_b.wait();
            stop_isolated_host(&env.host_state());
        },
    );
}

async fn turn_count(db_path: &Path, session: &str) -> i64 {
    use sqlx::Connection;
    let mut conn = sqlx::SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
        .await
        .expect("open session db");
    sqlx::query_scalar("SELECT COUNT(*) FROM turns WHERE session_id = ?")
        .bind(session)
        .fetch_one(&mut conn)
        .await
        .expect("count turns")
}
