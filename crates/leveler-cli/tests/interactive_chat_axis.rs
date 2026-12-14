//! The interactive TUI's collaboration axis is a product contract, not a
//! transport choice.
//!
//! `leveler tui` and `leveler tui --in-process` open the same product thing — a
//! new interactive session — so both must record `chat`. Before this, only the
//! daemon path carried that intent (through `interactive_session_request`); the
//! embedded path called `Application::create_session_with_mode`, which resolves
//! the axis from the process default (`goal`). The two transports therefore
//! disagreed, and the pure-function test that covered the request builder was
//! green the whole time.
//!
//! These tests drive the REAL binary down both transports and read the durable
//! row, so a future divergence on either path fails here. The TUI cannot render
//! without a terminal, but the session is created and committed before the
//! terminal is taken over — which is exactly the step under test.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use leveler_storage::{Database, SessionRepository};
use leveler_test_support::{ManagedChild, git};

struct TestEnv {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    config_dir: PathBuf,
    repo: PathBuf,
}

/// A fully isolated environment: its own home (state, sockets, global config),
/// config bundle (mock provider), and repository.
fn test_env(base_url: &str) -> TestEnv {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let repo = tmp.path().join("repo");
    let config_dir = tmp.path().join("configs");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(config_dir.join("providers")).unwrap();
    std::fs::create_dir_all(config_dir.join("models")).unwrap();
    // The global config is what makes `leveler tui` skippable from the first-run
    // guide. Auto-update is off so no test reaches the network.
    std::fs::write(
        home.join("config.toml"),
        "default_model = \"mock/m\"\n\n[update]\nauto_update = false\n\n[retry]\nmax_retries = 0\n",
    )
    .unwrap();
    std::fs::write(
        config_dir.join("providers/mock.yaml"),
        format!("id: mock\nprotocol: openai_chat\nbase_url: {base_url}\n"),
    )
    .unwrap();
    std::fs::write(
        config_dir.join("models/m.yaml"),
        r#"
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
"#,
    )
    .unwrap();
    git::init_repo(&repo);
    std::fs::write(repo.join("seed.txt"), "seed\n").unwrap();
    git::run(&repo, &["add", "-A"]);
    git::run(&repo, &["commit", "-qm", "seed"]);
    TestEnv {
        _tmp: tmp,
        home,
        config_dir,
        repo,
    }
}

/// A `leveler` invocation against this environment, with a closed stdin: the
/// interactive entry points create their session before they touch the
/// terminal, then fail to enter it, which is all these tests need.
fn leveler(env: &TestEnv, args: &[&str]) -> Command {
    static INVOCATION: AtomicU64 = AtomicU64::new(0);
    let id = INVOCATION.fetch_add(1, Ordering::Relaxed);
    let stdout = std::fs::File::create(env.home.join(format!("leveler-{id}.stdout.log"))).unwrap();
    let stderr = std::fs::File::create(env.home.join(format!("leveler-{id}.stderr.log"))).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_leveler"));
    command
        .arg("--repo")
        .arg(&env.repo)
        .args(args)
        .env("LEVELER_HOME", &env.home)
        .env("LEVELER_CONFIG_DIR", &env.config_dir)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr);
    command
}

fn diagnostics(env: &TestEnv) -> String {
    let mut paths: Vec<_> = std::fs::read_dir(&env.home)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with(".log")
        })
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            format!(
                "{}:\n{}",
                path.display(),
                std::fs::read_to_string(&path).unwrap()
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Run a `leveler tui` launch to completion. It is expected to fail taking over
/// the terminal; the session is created first either way.
fn run_to_completion(env: &TestEnv, args: &[&str], timeout: Duration) -> ExitStatus {
    let mut child = ManagedChild::spawn(&mut leveler(env, args)).expect("spawn leveler");
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().expect("child status") {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "`leveler {}` never exited within {timeout:?}: {}",
            args.join(" "),
            diagnostics(env)
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Spawn a `leveler run` that cannot reach its provider: the session row is
/// written before the first model round, the round fails, and the process
/// exits. Waiting for the exit keeps this test's own database reads from racing
/// the run's migrations.
/// Run one headless entry and read what it left behind: the session's axis and
/// the goals it opened.
///
/// The axis is read AFTER the run, so it is the route the next ordinary message
/// would take — not the profile the run executed under. A window whose terminal
/// closed that route leaves `chat`; a window that merely paused leaves `goal`.
async fn run_and_read(env: &TestEnv, goal: &str, args: &[&str]) -> (String, usize) {
    let status = run_to_completion(env, args, Duration::from_secs(60));
    assert!(
        !status.success(),
        "the provider is unreachable, so the run cannot succeed"
    );
    let session = sessions(env)
        .await
        .into_iter()
        .find(|session| session.goal == goal)
        .unwrap_or_else(|| panic!("`leveler run {}` must persist `{goal}`", args.join(" ")));
    let goals = goals_of(env, session.id.as_str()).await;
    (session.collaboration, goals)
}

/// The goals a session opened: the durable proof of which profile it ran.
async fn goals_of(env: &TestEnv, session: &str) -> usize {
    let state_dir = project_state_dir(env).expect("the environment has written state");
    let db = Database::connect(&state_dir.join("sessions.db"))
        .await
        .unwrap();
    let stores = leveler_storage::EngineStores::from_database(&db);
    let Some(task) = stores
        .tasks
        .task_for_session(&leveler_core::SessionId::new(session))
        .await
        .unwrap()
    else {
        return 0;
    };
    stores.goals.for_task(&task).await.unwrap().len()
}

fn spawn_serve(env: &TestEnv, ready: &Path) -> ManagedChild {
    let mut command = leveler(env, &["serve", "--ready-json"]);
    command.arg(ready);
    ManagedChild::spawn(&mut command).expect("spawn leveler serve")
}

fn wait_ready(env: &TestEnv, ready: &Path, child: &mut ManagedChild, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        if ready.is_file() {
            return;
        }
        if let Some(status) = child.try_wait().expect("child status") {
            panic!(
                "daemon exited before readiness: {status}: {}",
                diagnostics(env)
            );
        }
        assert!(
            Instant::now() < deadline,
            "daemon never became ready within {timeout:?}: {}",
            diagnostics(env)
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Unix exercises the documented SIGINT path; Windows reaps only the test's
/// owned child, without claiming a graceful Ctrl+C qualification.
#[cfg(unix)]
fn stop_daemon(child: &mut ManagedChild) {
    let _ = Command::new("kill")
        .arg("-2")
        .arg(child.id().to_string())
        .status();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if child.try_wait().expect("child status").is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let _ = child.kill();
    let _ = child.wait();
    panic!("daemon did not stop on SIGINT");
}

#[cfg(windows)]
fn stop_daemon(child: &mut ManagedChild) {
    child.kill().expect("stop owned test daemon");
    child.wait().expect("reap owned test daemon");
}

/// The single per-repository state dir under the isolated home, once this
/// environment has written one.
fn project_state_dir(env: &TestEnv) -> Option<PathBuf> {
    let projects = env.home.join("state/projects");
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&projects)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .collect()
        })
        .unwrap_or_default();
    match dirs.len() {
        0 => None,
        1 => dirs.pop(),
        n => panic!("expected at most one project state dir, found {n}"),
    }
}

async fn sessions(env: &TestEnv) -> Vec<leveler_storage::SessionRecord> {
    let Some(state_dir) = project_state_dir(env) else {
        return Vec::new();
    };
    let db = Database::connect(&state_dir.join("sessions.db"))
        .await
        .unwrap();
    SessionRepository::new(&db).list().await.unwrap()
}

/// The sessions a `leveler tui` launch leaves behind: the TUI's own goal string
/// distinguishes them from anything a helper ran.
async fn interactive_sessions(env: &TestEnv) -> Vec<leveler_storage::SessionRecord> {
    sessions(env)
        .await
        .into_iter()
        .filter(|session| session.goal == "interactive session")
        .collect()
}

async fn axis_of(env: &TestEnv, session: &str) -> String {
    let state_dir = project_state_dir(env).expect("the environment has written state");
    let db = Database::connect(&state_dir.join("sessions.db"))
        .await
        .unwrap();
    SessionRepository::new(&db)
        .get(&leveler_core::SessionId::new(session))
        .await
        .unwrap()
        .unwrap()
        .collaboration
}

/// T1 + T2 + T3 — a new interactive session records `chat` on BOTH transports,
/// so the durable rows are identical apart from the session id.
#[tokio::test]
async fn both_transports_open_a_new_interactive_session_as_chat() {
    // The daemon transport: a managed daemon, then the real probe-and-reuse path.
    let daemon_env = test_env("http://127.0.0.1:9");
    let ready = daemon_env.home.join("ready.json");
    let mut daemon = spawn_serve(&daemon_env, &ready);
    wait_ready(&daemon_env, &ready, &mut daemon, Duration::from_secs(30));
    let status = run_to_completion(&daemon_env, &["tui"], Duration::from_secs(60));
    assert!(
        !status.success(),
        "the TUI cannot take over a non-tty, but it must have created the session first"
    );
    let daemon_sessions = interactive_sessions(&daemon_env).await;
    assert_eq!(
        daemon_sessions.len(),
        1,
        "`leveler tui` must create exactly one session"
    );
    assert_eq!(
        daemon_sessions[0].collaboration, "chat",
        "the daemon transport must record the interactive axis"
    );
    stop_daemon(&mut daemon);

    // The embedded transport: same entry, runtime inside the TUI process.
    let embedded_env = test_env("http://127.0.0.1:9");
    let status = run_to_completion(
        &embedded_env,
        &["tui", "--in-process"],
        Duration::from_secs(60),
    );
    assert!(
        !status.success(),
        "the TUI cannot take over a non-tty, but it must have created the session first"
    );
    let embedded_sessions = interactive_sessions(&embedded_env).await;
    assert_eq!(
        embedded_sessions.len(),
        1,
        "`leveler tui --in-process` must create exactly one session"
    );
    assert_eq!(
        embedded_sessions[0].collaboration, "chat",
        "the embedded transport must record the SAME interactive axis as the daemon"
    );

    // T3 — parity: the transport is not part of the session's meaning.
    assert_eq!(
        daemon_sessions[0].collaboration, embedded_sessions[0].collaboration,
        "transport must not change the axis"
    );
    assert_eq!(
        daemon_sessions[0].work_profile,
        embedded_sessions[0].work_profile
    );
    assert_eq!(daemon_sessions[0].goal, embedded_sessions[0].goal);
}

/// T6 + T7 + T8 — an interactive resume never rewrites the persisted axis, on
/// either transport.
///
/// The headless run's window ends as a provider fault, so its terminal closes
/// the Goal route while the goal itself keeps owing the work. Resuming it
/// interactively must adopt that session as it is: the axis stays what the
/// runtime wrote, and the goal identity is still there to continue.
#[tokio::test]
async fn resuming_a_session_keeps_its_persisted_axis() {
    let env = test_env("http://127.0.0.1:9");

    // A Goal run through the real headless entry: it opens a goal, and the
    // failed window ends the route.
    let (goal_axis, goals) = run_and_read(
        &env,
        "drive the goal",
        &[
            "run",
            "--auto-approve",
            "--collaboration",
            "goal",
            "drive the goal",
        ],
    )
    .await;
    assert_eq!(goals, 1, "`leveler run` executes the goal profile");
    assert_eq!(
        goal_axis, "chat",
        "a failed window ends the Goal route; the goal stays owed and resumable"
    );
    let goal_session = sessions(&env)
        .await
        .into_iter()
        .find(|session| session.goal == "drive the goal")
        .expect("the goal run persisted its session")
        .id;

    // A Chat session, through the interactive embedded entry under test.
    let _ = run_to_completion(&env, &["tui", "--in-process"], Duration::from_secs(60));
    let chat_id = interactive_sessions(&env)
        .await
        .pop()
        .expect("the interactive entry persists its session")
        .id;
    assert_eq!(axis_of(&env, &chat_id).await, "chat");

    let before = sessions(&env).await.len();

    // T7 — resume the Goal run in-process: the runtime's persisted axis stands.
    let _ = run_to_completion(
        &env,
        &["tui", "--session", goal_session.as_str(), "--in-process"],
        Duration::from_secs(60),
    );
    assert_eq!(
        axis_of(&env, goal_session.as_str()).await,
        "chat",
        "an embedded resume must not rewrite the axis the runtime persisted"
    );
    assert_eq!(
        goals_of(&env, goal_session.as_str()).await,
        1,
        "and the goal identity it owes is still there"
    );

    // T6 — resume the same session through the daemon.
    let ready = env.home.join("ready.json");
    let mut daemon = spawn_serve(&env, &ready);
    wait_ready(&env, &ready, &mut daemon, Duration::from_secs(30));
    let _ = run_to_completion(
        &env,
        &["tui", "--session", goal_session.as_str()],
        Duration::from_secs(60),
    );
    assert_eq!(
        axis_of(&env, goal_session.as_str()).await,
        "chat",
        "a daemon resume must not rewrite it either"
    );

    // T8 — a Chat session stays chat on resume.
    let _ = run_to_completion(
        &env,
        &["tui", "--session", chat_id.as_str(), "--in-process"],
        Duration::from_secs(60),
    );
    assert_eq!(axis_of(&env, &chat_id).await, "chat");
    stop_daemon(&mut daemon);

    assert_eq!(
        sessions(&env).await.len(),
        before,
        "resuming must adopt an existing session, never create another one"
    );
}

/// T9 — the headless entry defaults to Chat; an explicit `--collaboration
/// goal` opens the goal profile, and an explicit chat run opens none.
#[tokio::test]
async fn the_headless_entry_defaults_to_chat_and_accepts_an_explicit_goal() {
    let env = test_env("http://127.0.0.1:9");

    let (default_axis, goals) = run_and_read(
        &env,
        "default axis",
        &["run", "--auto-approve", "default axis"],
    )
    .await;
    assert_eq!(goals, 0, "the headless default is Chat and opens no goal");
    assert_eq!(default_axis, "chat");

    let (goal_axis, goal_goals) = run_and_read(
        &env,
        "explicit goal",
        &[
            "run",
            "--auto-approve",
            "--collaboration",
            "goal",
            "explicit goal",
        ],
    )
    .await;
    assert_eq!(goal_goals, 1, "an explicit goal run opens its goal");
    assert_eq!(
        goal_axis, "chat",
        "the failed window's terminal ends the route it opened"
    );

    let (explicit_axis, chat_goals) = run_and_read(
        &env,
        "explicit axis",
        &[
            "run",
            "--auto-approve",
            "--collaboration",
            "chat",
            "explicit axis",
        ],
    )
    .await;
    assert_eq!(chat_goals, 0, "an explicit chat run opens no goal at all");
    assert_eq!(explicit_axis, "chat");
}
