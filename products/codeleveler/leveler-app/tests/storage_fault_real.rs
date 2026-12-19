//! D14-A/B with a real provider: a real model drives a real tool whose result
//! cannot be persisted because another connection holds SQLite's write lock.
//!
//! The failure is not scripted. While the tool runs, the test takes
//! `BEGIN EXCLUSIVE` on the session database and keeps it past the runtime's
//! busy timeout; the ToolCallFinished batch write then fails with a real
//! SQLITE_BUSY. The turn must fail honestly, its effect may have happened, and
//! the recovery gate must stop a replay until the person acknowledges.
//!
//! Ignored by default because it spends real model tokens and takes minutes:
//!
//! ```text
//! cargo test -p leveler-app --test storage_fault_real -- --ignored --nocapture
//! ```

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_execution::PermissionProfile;
use leveler_model::ModelRef;
use leveler_project::Layout;
use sqlx::{Connection, SqliteConnection};

const TIMEOUT: Duration = Duration::from_secs(900);

fn write_config(home: &std::path::Path) {
    std::fs::create_dir_all(home).unwrap();
    std::fs::write(
        home.join("config.toml"),
        r#"
default_model = "deepseek/deepseek-v4.1-flash-1017"
lang = "zh"

[providers.deepseek]
protocol = "openai_chat"
base_url = "https://taotoken.net/api/v1"
api_key_env = "DEEPSEEK_API_KEY"
timeouts = { connect_seconds = 20, request_seconds = 600, idle_stream_seconds = 180 }

[models."deepseek-v4.1-flash-1017"]
provider = "deepseek"
model_id = "deepseek-v4.1-flash-1017"
protocol = "openai_chat"
context_window = 1048576
reliable_context = 786432
max_output_tokens = 65536
parallel_tool_calls = true
max_parallel_tool_calls = 1
reasoning = true
reasoning_style = "thinking_flag"
supported_efforts = ["low", "high", "max"]
reasoning_effort = "low"
vision = true
thinking_supports_forced_tool_choice = false
passback_reasoning_content = true
"#,
    )
    .unwrap();
}

fn isolate_global_config(home: &std::path::Path) {
    unsafe {
        std::env::set_var("LEVELER_HOME", home);
    }
}

async fn next_event(
    rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    deadline: tokio::time::Instant,
) -> RuntimeEvent {
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    tokio::time::timeout(remaining, rx.recv())
        .await
        .expect("the runtime must keep reporting")
        .expect("the event stream stays open")
}

#[test]
#[ignore = "real API: needs DEEPSEEK_API_KEY and spends real model tokens"]
fn a_real_model_tool_result_lost_to_sqlite_recovers_without_a_replay() {
    assert!(
        std::env::var("DEEPSEEK_API_KEY").is_ok_and(|value| !value.trim().is_empty()),
        "DEEPSEEK_API_KEY must carry the gateway key"
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        runtime.block_on(async {
            tokio::time::timeout(TIMEOUT, run_case())
                .await
                .expect("the real-provider fault case finished in time")
        })
    }));
    runtime.shutdown_timeout(Duration::from_secs(1));
    if let Err(payload) = outcome {
        std::panic::resume_unwind(payload);
    }
}

async fn run_case() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    isolate_global_config(home.path());
    write_config(home.path());
    std::fs::create_dir_all(repo.path().join("configs")).unwrap();
    std::fs::create_dir_all(repo.path().join("state")).unwrap();
    leveler_test_support::git::init_repo(repo.path());
    std::fs::write(repo.path().join("notes.txt"), "alpha-line\nsecond-line\n").unwrap();
    leveler_test_support::git::run(repo.path(), &["add", "-A"]);
    leveler_test_support::git::run(repo.path(), &["commit", "-qm", "seed"]);

    let app = Arc::new(
        Application::assemble(Layout::from_parts(
            repo.path().to_path_buf(),
            repo.path().join("configs"),
            repo.path().join("state"),
        ))
        .unwrap(),
    );
    let model = ModelRef::new("deepseek", "deepseek-v4.1-flash-1017");
    let client = Arc::new(InProcessRuntimeClient::new_with_options(
        app.clone(),
        model.clone(),
        PermissionProfile::FullAccess,
        false,
        true,
    ));
    let session = app
        .create_session_with_collaboration(
            &model,
            "storage fault real",
            PermissionProfile::FullAccess,
            leveler_agent::CollaborationMode::Chat,
        )
        .await
        .unwrap();
    let side = repo.path().join("side-effects.log");
    let side_arg = side.to_string_lossy().to_string();
    let mut rx = client.subscribe_session(&session);
    client
        .send(ClientCommand::SubmitUserInput {
            session_id: session.clone(),
            content: format!(
                "请先用 run_command 工具执行一次这个程序：program 为 sh，args 为 \
                 [\"-c\", \"echo once >> {side_arg}\"]。执行完以后，读取 notes.txt 的\
                 第一行并在回答里原样引用。"
            ),
            attachments: Vec::new(),
            secret_captures: Vec::new(),
            plaintext_secret_ack: false,
        })
        .await
        .expect("the turn is admitted");

    let deadline = tokio::time::Instant::now() + TIMEOUT;
    let mut started = None;
    while started.is_none() {
        match next_event(&mut rx, deadline).await {
            RuntimeEvent::ToolCallStarted { name, .. } => started = Some(name),
            RuntimeEvent::TurnFailed { error, .. } => {
                panic!("the model turn failed before a tool ran: {error}")
            }
            RuntimeEvent::TurnAnswered | RuntimeEvent::TurnCompleted => {
                panic!("the model answered without using a tool")
            }
            _ => {}
        }
    }
    eprintln!("tool started: {started:?}");

    // A real second connection takes the write lock; the tool's completion
    // write is what fails. The lock is released after nine seconds — past the
    // runtime's five-second busy timeout — while the failure is awaited.
    let db_path = app.layout.database_path();
    let mut locker = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
        .await
        .expect("a second SQLite connection");
    sqlx::query("BEGIN EXCLUSIVE")
        .execute(&mut locker)
        .await
        .expect("the write lock is taken");
    let hold = tokio::time::sleep(Duration::from_secs(9));
    tokio::pin!(hold);
    let mut released = false;
    loop {
        tokio::select! {
            event = next_event(&mut rx, deadline) => {
                match event {
                    RuntimeEvent::TurnFailed { error, .. } => {
                        eprintln!("observed storage failure: {error}");
                        assert!(
                            error.to_lowercase().contains("database")
                                && error.contains("during append the event batch"),
                            "the failure must name the storage operation: {error}"
                        );
                        break;
                    }
                    RuntimeEvent::TurnCompleted
                    | RuntimeEvent::TurnAnswered
                    | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
                    | RuntimeEvent::TurnCompletedWithWarnings { .. } => {
                        panic!("the runtime claimed completion while its write was refused")
                    }
                    _ => {}
                }
            }
            _ = &mut hold, if !released => {
                sqlx::query("COMMIT")
                    .execute(&mut locker)
                    .await
                    .expect("release the lock");
                released = true;
            }
        }
    }
    if !released {
        sqlx::query("COMMIT")
            .execute(&mut locker)
            .await
            .expect("release the lock");
    }
    drop(locker);
    assert_eq!(
        std::fs::read_to_string(&side)
            .map(|text| text.lines().count())
            .unwrap_or(0),
        1,
        "the tool's side effect really happened"
    );

    // The recovery gate refuses a new turn until the person acknowledges.
    let refusal = client
        .send(ClientCommand::SubmitUserInput {
            session_id: session.clone(),
            content: "继续".into(),
            attachments: Vec::new(),
            secret_captures: Vec::new(),
            plaintext_secret_ack: false,
        })
        .await
        .expect_err("the crash window must stop a new turn");
    eprintln!("gate refusal: {refusal}");
    client
        .send(ClientCommand::AcknowledgeCrashWindow {
            session_id: session.clone(),
        })
        .await
        .expect("the crash window is acknowledged");
    // The acknowledgement also reaps the turn whose terminal write failed;
    // drain those events so the next terminal belongs to the new turn.
    while rx.try_recv().is_ok() {}

    client
        .send(ClientCommand::SubmitUserInput {
            session_id: session.clone(),
            // The person forbids a replay; the harness must not produce one
            // on its own either.
            content: "继续完成：如果刚才的命令已经运行过就不要再次运行。请只读取 notes.txt 的\
                      第一行，并在回答里原样引用它。"
                .into(),
            attachments: Vec::new(),
            secret_captures: Vec::new(),
            plaintext_secret_ack: false,
        })
        .await
        .expect("the acknowledged session accepts a new turn");
    let mut answer = String::new();
    loop {
        match next_event(&mut rx, deadline).await {
            RuntimeEvent::AssistantTextDelta { delta, .. } if answer.len() < 4000 => {
                answer.push_str(&delta);
            }
            RuntimeEvent::TurnAnswered
            | RuntimeEvent::TurnCompleted
            | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
            | RuntimeEvent::TurnCompletedWithWarnings { .. } => break,
            RuntimeEvent::TurnFailed { error, .. } => {
                panic!("the recovered turn failed: {error}")
            }
            _ => {}
        }
    }
    assert!(
        answer.contains("alpha-line"),
        "the recovered turn completes the business task: {answer}"
    );
    assert_eq!(
        std::fs::read_to_string(&side)
            .map(|text| text.lines().count())
            .unwrap_or(0),
        1,
        "recovery must not repeat the side effect"
    );
    let snapshot = client.snapshot(&session).await.expect("a snapshot");
    assert_ne!(
        snapshot.status, "running",
        "the session still claims to be running"
    );
}
