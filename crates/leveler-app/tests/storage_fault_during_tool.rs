//! A real tool runs, and the storage write of its result fails with a real
//! SQLite error raised by another connection's exclusive lock.
//!
//! This is the fault the product's recovery gate exists for: the effect may
//! have happened, its transcript result is gone, and no durable terminal may
//! claim success. The test proves the whole chain with the real runtime, real
//! SQLite and a real child process:
//!
//! 1. the turn fails honestly instead of reporting completion;
//! 2. the next submission is refused by the recovery gate;
//! 3. acknowledging settles the unknown call and a new turn runs;
//! 4. the side effect happened exactly once (the tool is not replayed);
//! 5. the session does not stay falsely running.
//!
//! The lock is a real `BEGIN EXCLUSIVE` on the session database held past the
//! runtime's five-second busy timeout; no product hook or mock storage is
//! involved.

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_execution::PermissionProfile;
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};
use sqlx::{Connection, SqliteConnection};

fn isolate_global_config() {
    use std::sync::OnceLock;
    static EMPTY_HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = EMPTY_HOME.get_or_init(|| tempfile::tempdir().unwrap());
    unsafe {
        std::env::set_var("LEVELER_HOME", dir.path());
    }
}

fn write_config(root: &std::path::Path, base_url: &str) {
    isolate_global_config();
    std::fs::create_dir_all(root.join("configs/providers")).unwrap();
    std::fs::create_dir_all(root.join("configs/models")).unwrap();
    std::fs::write(
        root.join("configs/providers/mock.yaml"),
        format!(
            "id: mock\nprotocol: openai_chat\nbase_url: {base_url}\n\
             timeouts:\n  connect_seconds: 5\n  request_seconds: 30\n  \
             idle_stream_seconds: 30\nretry:\n  max_attempts: 1\n  \
             initial_backoff_ms: 10\n  max_backoff_ms: 10\n"
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("configs/models/m.yaml"),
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
}

fn text_response(text: &str) -> MockResponse {
    MockResponse::sse(&[
        &format!(r#"{{"choices":[{{"delta":{{"content":{text:?}}}}}]}}"#),
        r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
        r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":1}}"#,
    ])
}

fn tool_call_response(id: &str, name: &str, arguments: serde_json::Value) -> MockResponse {
    let (name, arguments) = leveler_test_support::normalize_tool_call(name, arguments);
    let name = name.as_str();
    MockResponse::sse(&[
        &serde_json::json!({
            "choices": [{"delta": {"tool_calls": [{
                "index": 0, "id": id,
                "function": {"name": name, "arguments": arguments.to_string()}
            }]}}]
        })
        .to_string(),
        r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":1}}"#,
    ])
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
fn a_storage_failure_during_a_real_tool_recovers_without_replaying_it() {
    leveler_test_support::bounded_test(
        "a_storage_failure_during_a_real_tool_recovers_without_replaying_it",
        Duration::from_secs(180),
        || async {
            // A fresh path not held open by this process: Windows denies a
            // second writer to a file another handle keeps without sharing.
            let _side_dir = tempfile::tempdir().unwrap();
            let side_path = _side_dir.path().join("side.txt");
            // Keep the path private to this process and independent of the
            // workspace: the command is the tool's real side effect.
            let side_arg = side_path.to_string_lossy().to_string();
            let gate_path = side_path.with_extension("gate");
            let release_path = side_path.with_extension("release");
            let _ = std::fs::remove_file(&gate_path);
            let _ = std::fs::remove_file(&release_path);
            let side_arg = if cfg!(windows) {
                side_arg.replace('\\', "/")
            } else {
                side_arg
            };
            let gate_arg = gate_path.display().to_string();
            let release_arg = release_path.display().to_string();
            let line = if cfg!(windows) {
                let side = side_path.display().to_string();
                let gate = gate_arg.clone();
                let release = release_arg.clone();
                // Resolve through %SystemRoot%: the test harness PATH may be
                // POSIX-shaped when the suite runs from Git Bash.
                let powershell = r"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe";
                format!(
                    "{powershell} -NoProfile -NonInteractive -Command \"Add-Content -LiteralPath '{side}' -Value 'once'; Set-Content -LiteralPath '{gate}' -Value ''; while (-not (Test-Path -LiteralPath '{release}')) {{ Start-Sleep -Milliseconds 20 }}\""
                )
            } else {
                format!(
                    "echo once >> {side_arg}; : > {}; while [ ! -e {} ]; do sleep 0.02; done",
                    gate_path.display(),
                    release_path.display()
                )
            };
            let server = MockServer::start(vec![
                tool_call_response(
                    "call-locked",
                    "command",
                    serde_json::json!({ "command": line }),
                ),
                text_response("recovered answer"),
            ])
            .await;
            let tmp = tempfile::tempdir().unwrap();
            write_config(tmp.path(), &server.base_url());
            let layout = Layout::from_parts(
                tmp.path().to_path_buf(),
                tmp.path().join("configs"),
                tmp.path().join("state"),
            );
            let app = Arc::new(Application::assemble(layout).unwrap());
            let model = ModelRef::new("mock", "m");
            let session = app
                .create_session_with_collaboration(
                    &model,
                    "storage fault",
                    PermissionProfile::FullAccess,
                    leveler_coding_workflow::CollaborationMode::Chat,
                )
                .await
                .unwrap();
            let client = Arc::new(InProcessRuntimeClient::new_with_options(
                app.clone(),
                model,
                PermissionProfile::FullAccess,
                false,
                true,
            ));
            let mut rx = client.subscribe();
            client
                .send(ClientCommand::SubmitUserInput {
                    session_id: session.clone(),
                    content: "运行一个会留下副作用的命令".to_string(),
                    attachments: Vec::new(),
                    secret_captures: Vec::new(),
                    plaintext_secret_ack: false,
                })
                .await
                .expect("the turn is admitted");

            // Wait until the real tool started, then take the database's write
            // lock from another connection and hold it past the runtime's
            // five-second busy timeout. The tool's completion write is what
            // fails; the tool itself has already run.
            let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
            loop {
                match next_event(&mut rx, deadline).await {
                    RuntimeEvent::ToolCallStarted { .. } => break,
                    RuntimeEvent::TurnFailed { .. } => {
                        panic!("the tool never started; nothing to cut")
                    }
                    _ => {}
                }
            }
            // The command writes its side effect and then waits here. This
            // makes "tool has run, its result is not yet persisted" a
            // deterministic state instead of a race with an instantaneous
            // `echo`: the lock is taken before the tool is released, so the
            // runtime's completion write is the write that must fail.
            let gate_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            while !gate_path.exists() {
                assert!(
                    tokio::time::Instant::now() < gate_deadline,
                    "the tool never reached its side-effect gate"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let db_path = app.layout.database_path();
            let mut locker = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
                .await
                .expect("a second SQLite connection");
            sqlx::query("BEGIN EXCLUSIVE")
                .execute(&mut locker)
                .await
                .expect("the write lock is taken");
            std::fs::write(&release_path, b"release").expect("release the tool");

            // The turn must fail honestly while the lock is held; a normal
            // completion here would be a fake success for work whose result
            // was never recorded. The lock is released after seven seconds —
            // past the runtime's five-second busy timeout — while the failure
            // is awaited.
            let hold = tokio::time::sleep(Duration::from_secs(7));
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
                                        // The operation ledger settles before the event batch.
                                        && error.contains("during tool operation settlement"),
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
            {
                let db = app.open_database().await.unwrap();
                let events = leveler_storage::EventRepository::new(&db)
                    .load(&session)
                    .await
                    .unwrap();
                let finished = events
                    .iter()
                    .filter(|row| row.payload.contains("tool_call_finished"))
                    .count();
                let messages = leveler_storage::MessageRepository::new(&db)
                    .load(&session)
                    .await
                    .unwrap();
                eprintln!(
                    "fault cut: finished-events={finished} transcript-rows={}",
                    messages.len()
                );
            }
            assert_eq!(
                std::fs::read_to_string(&side_path)
                    .map(|text| text.lines().count())
                    .unwrap_or(0),
                1,
                "the tool's side effect really happened"
            );

            // The next submission meets the recovery gate: the call's outcome
            // is unknown and it must not be replayed.
            let refusal = client
                .send(ClientCommand::SubmitUserInput {
                    session_id: session.clone(),
                    content: "继续".to_string(),
                    attachments: Vec::new(),
                    secret_captures: Vec::new(),
                    plaintext_secret_ack: false,
                })
                .await
                .expect_err("the crash window must stop a new turn");
            assert!(
                refusal.to_string().contains("call-locked")
                    || refusal.to_string().contains("command")
                    || refusal.to_string().contains("恢复"),
                "the refusal must name the interrupted call: {refusal}"
            );
            client
                .send(ClientCommand::AcknowledgeCrashWindow {
                    session_id: session.clone(),
                })
                .await
                .expect("the crash window is acknowledged");
            // Acknowledging reaps the turn the failed terminal write left
            // `running`; its event belongs to the window just closed, not to
            // the turn about to start.
            while rx.try_recv().is_ok() {}

            // The same session continues; the side effect is not repeated.
            client
                .send(ClientCommand::SubmitUserInput {
                    session_id: session.clone(),
                    content: "继续完成报告".to_string(),
                    attachments: Vec::new(),
                    secret_captures: Vec::new(),
                    plaintext_secret_ack: false,
                })
                .await
                .expect("the acknowledged session accepts a new turn");
            loop {
                match next_event(&mut rx, deadline).await {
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
            assert_eq!(
                std::fs::read_to_string(&side_path)
                    .map(|text| text.lines().count())
                    .unwrap_or(0),
                1,
                "recovery must not repeat the side effect"
            );
            // The session is not left falsely Running after the recovered turn.
            let snapshot = client.snapshot(&session).await.expect("a snapshot");
            assert_ne!(
                snapshot.status, "running",
                "the session still claims to be running"
            );
        },
    );
}
