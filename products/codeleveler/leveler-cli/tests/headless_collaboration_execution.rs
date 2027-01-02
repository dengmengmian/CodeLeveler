//! Headless `leveler run` executes the collaboration axis it was given.
//!
//! `sessions.collaboration` is the durable fact, but it must also decide the
//! execution profile: before this, `run_in_session` called the goal engine
//! unconditionally, so `leveler run --collaboration chat` persisted `chat` and
//! still ran a Goal — quiet continuations, then `Stalled` (exit 3). These tests
//! drive the real binary against a mock provider and observe the terminal, the
//! exit code, the number of model requests and what the request carried.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use leveler_storage::{Database, SessionRepository};
use leveler_test_support::git;
use leveler_test_support::{MockResponse, MockServer};

fn text_response(content: &str) -> MockResponse {
    let frame =
        serde_json::json!({"choices": [{"delta": {"content": content}, "finish_reason": "stop"}]})
            .to_string();
    MockResponse::sse(&[frame.as_str()])
}

fn goal_complete_response() -> MockResponse {
    let call = serde_json::json!({"choices": [{"delta": {"tool_calls": [{
        "index": 0,
        "id": "c-goal",
        "type": "function",
        "function": {
            "name": "update_goal",
            "arguments": serde_json::json!({"status": "complete", "summary": "done"}).to_string()
        }
    }]}}]})
    .to_string();
    let finish =
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string();
    MockResponse::sse(&[call.as_str(), finish.as_str()])
}

struct TestEnv {
    tmp: tempfile::TempDir,
    home: PathBuf,
    repo: PathBuf,
    configs: PathBuf,
}

fn test_env(base_url: &str) -> TestEnv {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let repo = tmp.path().join("repo");
    let configs = tmp.path().join("configs");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(configs.join("providers")).unwrap();
    std::fs::create_dir_all(configs.join("models")).unwrap();
    git::init_repo(&repo);
    std::fs::write(repo.join("seed.txt"), "seed\n").unwrap();
    git::run(&repo, &["add", "-A"]);
    git::run(&repo, &["commit", "-qm", "seed"]);
    std::fs::write(
        configs.join("providers/mock.yaml"),
        format!("id: mock\nprotocol: openai_chat\nbase_url: {base_url}\n"),
    )
    .unwrap();
    std::fs::write(
        configs.join("models/m.yaml"),
        r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: false }
limits: { context_window: 131072, reliable_context: 65536, max_output_tokens: 1024, max_tool_schema_bytes: 8192, max_parallel_tool_calls: 1 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
"#,
    )
    .unwrap();
    TestEnv {
        tmp,
        home,
        repo,
        configs,
    }
}

fn spawn_run(env: &TestEnv, args: &[&str], log: &Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_leveler"))
        .arg("--repo")
        .arg(&env.repo)
        .arg("run")
        .args(args)
        .env("LEVELER_HOME", &env.home)
        .env("LEVELER_CONFIG_DIR", &env.configs)
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(log.with_extension("out")).unwrap())
        .stderr(std::fs::File::create(log).unwrap())
        .spawn()
        .expect("spawn leveler run")
}

fn read_stdout(log: &Path) -> String {
    std::fs::read_to_string(log.with_extension("out")).unwrap_or_default()
}

fn read_log(log: &Path) -> String {
    format!(
        "--- stdout ---\n{}--- stderr ---\n{}",
        read_stdout(log),
        std::fs::read_to_string(log).unwrap_or_default()
    )
}

async fn wait_for(mut child: Child, log: &Path, timeout: Duration) -> std::process::ExitStatus {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            return status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "leveler run never exited within {timeout:?}:\n{}",
                read_log(log)
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The axis each persisted session for `task` carries.
/// The goals opened for a task, as durable evidence of the profile that ran.
/// A completed goal ends its session's Goal route, so the axis after a run is
/// no longer the witness for "which profile executed".
async fn task_goals(env: &TestEnv, task: &str) -> Vec<String> {
    let projects = env.home.join("state/projects");
    let Ok(entries) = std::fs::read_dir(&projects) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let db_path = entry.path().join("sessions.db");
        if !db_path.is_file() {
            continue;
        }
        let db = Database::connect(&db_path).await.unwrap();
        let stores = leveler_storage::EngineStores::from_database(&db);
        for session in SessionRepository::new(&db).list().await.unwrap() {
            if session.goal != task {
                continue;
            }
            let sid = leveler_core::SessionId::new(session.id);
            let Some(task_id) = stores.tasks.task_for_session(&sid).await.unwrap() else {
                continue;
            };
            for goal in stores.goals.for_task(&task_id).await.unwrap() {
                found.push(goal.objective);
            }
        }
    }
    found
}

async fn session_axes(env: &TestEnv, task: &str) -> Vec<String> {
    let projects = env.home.join("state/projects");
    let Ok(entries) = std::fs::read_dir(&projects) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let db_path = entry.path().join("sessions.db");
        if !db_path.is_file() {
            continue;
        }
        let db = Database::connect(&db_path).await.unwrap();
        for session in SessionRepository::new(&db).list().await.unwrap() {
            if session.goal == task {
                found.push(session.collaboration);
            }
        }
    }
    found.sort();
    found
}

/// A — `--collaboration chat` runs the Chat profile: the assistant final is the
/// terminal, the run exits success, and no goal continuation ever starts (one
/// model request, and the request carries no `update_goal`).
#[tokio::test]
async fn headless_chat_ends_on_the_answer() {
    let server = MockServer::start_one(text_response("hello")).await;
    let env = test_env(&server.base_url());
    let log = env.tmp.path().join("run.log");
    let task = "chat smoke";
    let child = spawn_run(
        &env,
        &["--collaboration", "chat", "--auto-approve", task],
        &log,
    );
    let status = wait_for(child, &log, Duration::from_secs(120)).await;
    let rendered = read_log(&log);

    assert!(status.success(), "chat must exit success:\n{rendered}");
    assert!(
        read_stdout(&log).contains("Answered"),
        "the answer must be the reported terminal:\n{rendered}"
    );
    for goal_only in ["Stalled", "nudge", "closeout_goal_unresolved"] {
        assert!(
            !rendered.contains(goal_only),
            "a chat run must not enter the goal continuation (`{goal_only}`):\n{rendered}"
        );
    }
    assert_eq!(
        server.request_count(),
        1,
        "a chat turn is not continued:\n{rendered}"
    );
    let bodies = server.request_bodies().await;
    assert!(
        !bodies[0].contains("\"update_goal\""),
        "a chat request must not carry the goal executor:\n{rendered}"
    );
    assert_eq!(session_axes(&env, task).await, vec!["chat"]);
}

/// B — `--collaboration goal` keeps the Goal terminal: an explicit
/// `update_goal(complete)` is success, and a quiet final is continued instead
/// of being accepted as completion.
#[tokio::test]
async fn headless_goal_keeps_the_goal_terminal_contract() {
    let server = MockServer::start_one(goal_complete_response()).await;
    let env = test_env(&server.base_url());
    let log = env.tmp.path().join("run.log");
    let child = spawn_run(
        &env,
        &["--collaboration", "goal", "--auto-approve", "goal complete"],
        &log,
    );
    let status = wait_for(child, &log, Duration::from_secs(120)).await;
    assert!(status.success(), "leveler run failed:\n{}", read_log(&log));
    assert!(
        read_stdout(&log).contains("Completed"),
        "update_goal(complete) is the goal terminal:\n{}",
        read_log(&log)
    );
    assert_eq!(
        task_goals(&env, "goal complete").await,
        vec!["goal complete"],
        "the run executed the Goal profile and opened its goal"
    );
    assert_eq!(
        session_axes(&env, "goal complete").await,
        vec!["chat"],
        "the completed goal ended its own route: nothing is owed any more"
    );

    // The same axis with only a quiet answer stays unresolved.
    let server = MockServer::start_one(text_response("looks done to me")).await;
    let env = test_env(&server.base_url());
    let log = env.tmp.path().join("run.log");
    let child = spawn_run(
        &env,
        &["--collaboration", "goal", "--auto-approve", "goal quiet"],
        &log,
    );
    let status = wait_for(child, &log, Duration::from_secs(120)).await;
    let rendered = read_log(&log);
    assert!(
        !status.success(),
        "a quiet goal answer is not a completion:\n{rendered}"
    );
    assert!(
        read_stdout(&log).contains("went quiet"),
        "the goal must be continued, then report the honest stall:\n{rendered}"
    );
    assert!(
        server.request_count() > 1,
        "a quiet Goal must be continued (got {} request(s)):\n{rendered}",
        server.request_count()
    );
}

/// C — `--collaboration plan` keeps the Plan contract: the answer terminal,
/// no completion authority in the request, and the axis stays `plan`.
#[tokio::test]
async fn headless_plan_keeps_the_plan_contract() {
    let server = MockServer::start_one(text_response("plan: do X")).await;
    let env = test_env(&server.base_url());
    let log = env.tmp.path().join("run.log");
    let child = spawn_run(
        &env,
        &["--collaboration", "plan", "--auto-approve", "plan smoke"],
        &log,
    );
    let status = wait_for(child, &log, Duration::from_secs(120)).await;
    let rendered = read_log(&log);

    assert!(status.success(), "plan must exit success:\n{rendered}");
    assert_eq!(
        server.request_count(),
        1,
        "a plan turn is not continued by the goal lifecycle:\n{rendered}"
    );
    let bodies = server.request_bodies().await;
    assert!(
        !bodies[0].contains("\"update_goal\""),
        "plan has no completion authority:\n{rendered}"
    );
    assert_eq!(session_axes(&env, "plan smoke").await, vec!["plan"]);
}

/// D — an omitted `--collaboration` is the product default Chat.
#[tokio::test]
async fn omitted_collaboration_is_chat() {
    let server = MockServer::start_one(text_response("done")).await;
    let env = test_env(&server.base_url());
    let log = env.tmp.path().join("run.log");
    let child = spawn_run(&env, &["--auto-approve", "chat default"], &log);
    let status = wait_for(child, &log, Duration::from_secs(120)).await;
    assert!(status.success(), "leveler run failed:\n{}", read_log(&log));
    assert_eq!(
        task_goals(&env, "chat default").await,
        Vec::<String>::new(),
        "an omitted `--collaboration` is the Chat default: it opened no goal"
    );
}

fn edit_response() -> MockResponse {
    let call = serde_json::json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"edit","type":"function","function":{"name":"edit","arguments":serde_json::json!({"path":"seed.txt","old_text":"seed","new_text":"changed"}).to_string()}}]}}]}).to_string();
    let finish =
        serde_json::json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}).to_string();
    MockResponse::sse(&[&call, &finish])
}

#[tokio::test]
async fn shipping_failure_is_reported_for_text_and_jsonl() {
    for format in ["text", "jsonl"] {
        let server = MockServer::start(vec![edit_response(), text_response("done")]).await;
        let env = test_env(&server.base_url());
        let log = env.tmp.path().join("shipping.log");
        let child = spawn_run(
            &env,
            &[
                "--collaboration",
                "chat",
                "--auto-approve",
                "--push",
                "--output",
                format,
                "perform requested work",
            ],
            &log,
        );
        let status = wait_for(child, &log, Duration::from_secs(30)).await;
        assert_eq!(
            std::fs::read_to_string(env.repo.join("seed.txt")).unwrap(),
            "changed\n",
            "the agent must actually edit before testing shipping"
        );
        assert!(
            !status.success(),
            "missing origin must fail shipping: {}",
            read_log(&log)
        );
        assert_eq!(status.code(), Some(1), "{}", read_log(&log));
        // Text says "Delivery failed". JSONL names the same fact as
        // `shipping_failed`. Neither surface is allowed to look successful.
        if format == "text" {
            assert!(
                read_stdout(&log).contains("Delivery failed"),
                "{}",
                read_log(&log)
            );
            assert!(
                std::fs::read_to_string(&log)
                    .unwrap()
                    .contains("Git evidence unavailable or incomplete"),
                "{}",
                read_log(&log)
            );
        } else {
            assert_shipping_failure_jsonl(&read_stdout(&log));
        }
    }
}

fn assert_shipping_failure_jsonl(stdout: &str) {
    let mut shipping = None;
    let mut terminals = 0;
    for line in stdout.lines().filter(|line| !line.trim().is_empty()) {
        let value: serde_json::Value =
            serde_json::from_str(line).unwrap_or_else(|error| panic!("{error}: {line}"));
        match value.get("type").and_then(|kind| kind.as_str()) {
            Some("shipping_failed") => {
                assert!(shipping.is_none(), "duplicate shipping event: {stdout}");
                assert!(
                    value["error"].as_str().is_some_and(
                        |error| error.contains("Git evidence unavailable or incomplete")
                    ),
                    "{value}"
                );
                assert_eq!(value["push_status"], "skipped", "{value}");
                shipping = Some(value);
            }
            Some("session_completed" | "session_failed" | "session_interrupted") => {
                terminals += 1;
                assert_eq!(value["exit_code"], 1, "{value}");
                assert_eq!(value["shipping_status"], "failed", "{value}");
                assert_eq!(value["stop_reason"], "Answered", "{value}");
            }
            _ => {}
        }
    }
    assert!(shipping.is_some(), "missing shipping_failed:\n{stdout}");
    assert_eq!(terminals, 1, "expected one terminal event:\n{stdout}");
}

fn git_stdout(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// `--pr` on a branch whose parent is not on the remote must stop before
/// `gh`. The refusal is a failed delivery, and the private commit stays local.
#[cfg(unix)]
#[tokio::test]
async fn requested_pr_does_not_publish_unpublished_history() {
    use std::os::unix::fs::PermissionsExt;
    let server = MockServer::start(vec![edit_response(), text_response("done")]).await;
    let env = test_env(&server.base_url());
    let remote = env.tmp.path().join("origin.git");
    git::run(
        &env.repo,
        &["init", "--bare", "-b", "main", remote.to_str().unwrap()],
    );
    git::run(
        &env.repo,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    let bin = env.tmp.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let gh = bin.join("gh");
    std::fs::write(&gh, "#!/bin/sh\necho 'synthetic PR failure' >&2\nexit 42\n").unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let log = env.tmp.path().join("pr.log");
    let status = run_pr(&env, &bin, &log).await;
    let rendered = read_log(&log);
    assert_eq!(
        std::fs::read_to_string(env.repo.join("seed.txt")).unwrap(),
        "changed\n",
        "{rendered}"
    );
    assert_eq!(status.code(), Some(1), "{rendered}");
    assert!(
        rendered.contains("local_history_not_published"),
        "{rendered}"
    );
    assert!(
        !rendered.contains("synthetic PR failure"),
        "gh must not start when publication is refused: {rendered}"
    );
    let head = git_stdout(&env.repo, &["rev-parse", "HEAD"]);
    let published = git_stdout(&remote, &["rev-list", "--all"]);
    assert!(
        !published.contains(head.trim()),
        "private history was published\nhead={head}remote=\n{published}"
    );
}

/// A published parent may be pushed to a local remote. `--pr` then stops
/// because that remote is not GitHub, and the failing `gh` stub never runs.
#[cfg(unix)]
#[tokio::test]
async fn requested_pr_on_a_non_github_remote_does_not_start_gh() {
    use std::os::unix::fs::PermissionsExt;
    let server = MockServer::start(vec![edit_response(), text_response("done")]).await;
    let env = test_env(&server.base_url());
    let remote = env.tmp.path().join("origin.git");
    git::run(
        &env.repo,
        &["init", "--bare", "-b", "main", remote.to_str().unwrap()],
    );
    git::run(
        &env.repo,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git::run(&env.repo, &["push", "origin", "HEAD:refs/heads/main"]);
    let bin = env.tmp.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let gh = bin.join("gh");
    std::fs::write(&gh, "#!/bin/sh\necho 'synthetic PR failure' >&2\nexit 42\n").unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let log = env.tmp.path().join("pr.log");
    let before = git_stdout(&env.repo, &["rev-parse", "HEAD"]);
    let status = run_pr(&env, &bin, &log).await;
    let rendered = read_log(&log);
    assert_eq!(
        std::fs::read_to_string(env.repo.join("seed.txt")).unwrap(),
        "changed\n",
        "{rendered}"
    );
    assert_eq!(status.code(), Some(1), "{rendered}");
    assert!(
        rendered.contains("PR requires a verified GitHub destination"),
        "{rendered}"
    );
    assert!(read_stdout(&log).contains("Delivery failed"), "{rendered}");
    assert!(
        !rendered.contains("synthetic PR failure"),
        "gh must not start for a non-GitHub remote: {rendered}"
    );
    let head = git_stdout(&env.repo, &["rev-parse", "HEAD"]);
    assert_ne!(head, before, "the agent commit must land locally");
    let published = git_stdout(&remote, &["rev-list", "--all"]);
    assert!(
        published.contains(head.trim()),
        "the agent commit must be the object that was pushed\nhead={head}remote=\n{published}"
    );
    assert!(
        published.contains(before.trim()),
        "the already published parent must stay on the remote"
    );
}

#[cfg(unix)]
async fn run_pr(env: &TestEnv, bin: &Path, log: &Path) -> std::process::ExitStatus {
    let paths = std::iter::once(bin.to_path_buf()).chain(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect::<Vec<_>>(),
    );
    let child = Command::new(env!("CARGO_BIN_EXE_leveler"))
        .arg("--repo")
        .arg(&env.repo)
        .arg("run")
        .args([
            "--collaboration",
            "chat",
            "--auto-approve",
            "--pr",
            "perform requested work",
        ])
        .env("LEVELER_HOME", &env.home)
        .env("LEVELER_CONFIG_DIR", &env.configs)
        .env("PATH", std::env::join_paths(paths).unwrap())
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(log.with_extension("out")).unwrap())
        .stderr(std::fs::File::create(log).unwrap())
        .spawn()
        .unwrap();
    wait_for(child, log, Duration::from_secs(60)).await
}

#[tokio::test]
async fn headless_resume_enforces_the_requested_step_ceiling_during_recovery() {
    let server = MockServer::start_one(MockResponse::sse(&[
        r#"{"choices":[{"delta":{"content":"partial"},"finish_reason":"length"}]}"#,
    ]))
    .await;
    let env = test_env(&server.base_url());
    let log = env.tmp.path().join("run.log");
    let child = spawn_run(&env, &["--max-model-steps", "1", "budget smoke"], &log);
    let status = wait_for(child, &log, Duration::from_secs(120)).await;
    let first = read_stdout(&log);
    assert!(!status.success(), "{}", read_log(&log));
    assert!(first.contains("ceiling after 1 model step"), "{first}");
    assert_eq!(server.request_count(), 1);
    let id = first
        .lines()
        .find_map(|line| line.trim().strip_prefix("session: "))
        .expect("session id");
    let child = spawn_run(&env, &["--resume", id, "--max-model-steps", "1"], &log);
    let status = wait_for(child, &log, Duration::from_secs(120)).await;
    let rendered = read_log(&log);
    assert!(!status.success(), "{rendered}");
    assert_eq!(server.request_count(), 2, "{rendered}");
    assert!(
        rendered.contains("ceiling after 1 model step"),
        "{rendered}"
    );
}

#[tokio::test]
async fn headless_resume_commits_the_entire_interrupted_reply_once() {
    let server = MockServer::start(vec![
        MockResponse::sse(&[
            r#"{"choices":[{"delta":{"content":"LEFT/"},"finish_reason":"length"}]}"#,
        ]),
        text_response("RIGHT"),
    ])
    .await;
    let env = test_env(&server.base_url());
    let log = env.tmp.path().join("run.log");
    let child = spawn_run(&env, &["--max-model-steps", "1", "answer smoke"], &log);
    let status = wait_for(child, &log, Duration::from_secs(30)).await;
    assert_eq!(status.code(), Some(3), "{}", read_log(&log));
    let first = read_stdout(&log);
    let id = first
        .lines()
        .find_map(|line| line.trim().strip_prefix("session: "))
        .expect("session id");
    let child = spawn_run(&env, &["--resume", id, "--output", "jsonl"], &log);
    let status = wait_for(child, &log, Duration::from_secs(30)).await;
    assert!(status.success(), "{}", read_log(&log));
    assert_eq!(server.request_count(), 2);
    let request: serde_json::Value =
        serde_json::from_str(&server.request_bodies().await[1]).unwrap();
    assert!(
        request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| { message["role"] == "assistant" && message["content"] == "LEFT/" })
    );
    let deliveries: Vec<_> = read_stdout(&log)
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|event| event["type"] == "delivery_committed")
        .map(|event| event["text"].clone())
        .collect();
    assert_eq!(deliveries, ["LEFT/RIGHT"]);
}

#[tokio::test]
async fn headless_continuation_prints_one_answer_with_original_spacing() {
    let server = MockServer::start(vec![
        MockResponse::sse(&[
            r#"{"choices":[{"delta":{"content":"first "},"finish_reason":"length"}]}"#,
        ]),
        MockResponse::sse(&[
            r#"{"choices":[{"delta":{"content":"second"},"finish_reason":"length"}]}"#,
        ]),
        text_response(" last"),
    ])
    .await;
    let env = test_env(&server.base_url());
    let log = env.tmp.path().join("run.log");
    let child = spawn_run(&env, &["answer smoke"], &log);
    let status = wait_for(child, &log, Duration::from_secs(120)).await;
    let rendered = read_log(&log);
    assert!(status.success(), "{rendered}");
    assert_eq!(server.request_count(), 3, "{rendered}");
    let stdout = read_stdout(&log);
    assert_eq!(stdout.matches('»').count(), 1, "{rendered}");
    assert!(stdout.contains("» first second last"), "{rendered}");
    assert!(!stdout.contains("正在继续生成"), "{rendered}");
    assert_eq!(rendered.matches("正在继续生成").count(), 2, "{rendered}");
}

#[cfg(unix)]
#[tokio::test]
async fn headless_sigkill_after_continuation_send_preserves_the_episode_budget() {
    use std::os::unix::process::ExitStatusExt;

    let length = MockResponse::sse(&[
        r#"{"choices":[{"delta":{"content":"visible prefix"},"finish_reason":"length"}]}"#,
    ]);
    let server = MockServer::start(vec![
        length.clone(),
        MockResponse::NeverResponds,
        length.clone(),
        length,
    ])
    .await;
    let env = test_env(&server.base_url());
    let log = env.tmp.path().join("run.log");
    let mut child = spawn_run(&env, &["--collaboration", "chat", "answer smoke"], &log);
    // The peer has drained the continuation request but sent no response
    // headers. Waiting for a client event would miss this crash window.
    let deadline = Instant::now() + Duration::from_secs(30);
    while server.request_count() < 2 && Instant::now() < deadline {
        if let Some(status) = child.try_wait().unwrap() {
            panic!(
                "run exited before the continuation ({status}): {}",
                read_log(&log)
            );
        }
        tokio::task::yield_now().await;
    }
    child.kill().unwrap();
    assert_eq!(child.wait().unwrap().signal(), Some(9));
    assert_eq!(server.request_count(), 2, "{}", read_log(&log));
    assert!(server.request_bodies().await[1].contains("visible prefix"));
    let first = read_stdout(&log);
    let id = first
        .lines()
        .find_map(|line| line.trim().strip_prefix("session: "))
        .expect("session id");
    let child = spawn_run(&env, &["--resume", id], &log);
    let status = wait_for(child, &log, Duration::from_secs(30)).await;
    let rendered = read_log(&log);
    assert_eq!(server.request_count(), 3, "{rendered}");
    assert_eq!(status.code(), Some(1), "{rendered}");
    assert!(!rendered.contains("Answered"), "{rendered}");
    assert!(rendered.contains("模型输出未完成"), "{rendered}");
    assert_eq!(rendered.matches("正在继续生成").count(), 1, "{rendered}");
    assert!(
        rendered.contains("continuation delivery confirmed: 1, unknown: 1"),
        "{rendered}"
    );
}

#[tokio::test]
async fn headless_continuation_keeps_a_whitespace_only_fragment_inside_an_answer() {
    for middle in [
        MockResponse::sse(&[
            r#"{"choices":[{"delta":{"content":"\n"},"finish_reason":"length"}]}"#,
        ]),
        text_response("\n"),
    ] {
        let server = MockServer::start(vec![
            MockResponse::sse(&[
                r#"{"choices":[{"delta":{"content":"a"},"finish_reason":"length"}]}"#,
            ]),
            middle,
            text_response("b"),
        ])
        .await;
        let env = test_env(&server.base_url());
        let log = env.tmp.path().join("run.log");
        let child = spawn_run(&env, &["--output", "jsonl", "answer smoke"], &log);
        let status = wait_for(child, &log, Duration::from_secs(30)).await;
        assert!(status.success(), "{}", read_log(&log));
        assert_eq!(server.request_count(), 3);
        let events: Vec<serde_json::Value> = read_stdout(&log)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let parts = |kind: &str, field: &str| {
            events
                .iter()
                .filter(|event| event["type"] == kind)
                .map(|event| event[field].as_str().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(parts("assistant_delta", "delta").concat(), "a\nb");
        assert_eq!(parts("assistant_text", "text"), ["a", "\n", "b"]);
        assert_eq!(parts("delivery_committed", "text"), ["a\nb"]);
        let last: serde_json::Value =
            serde_json::from_str(&server.request_bodies().await[2]).unwrap();
        let history: String = last["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "assistant")
            .map(|message| message["content"].as_str().unwrap())
            .collect();
        assert_eq!(history, "a\n");
    }
}
