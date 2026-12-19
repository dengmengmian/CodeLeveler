//! D14-C: one real session that combines a Goal, a Plan, several business
//! steps, a countable one-time effect, a real SQLite storage failure, the
//! recovery gate, an explicit user acknowledgement, and settlement of the SAME
//! goal.
//!
//! The failure is not scripted. While the effect tool runs, the test takes
//! `BEGIN EXCLUSIVE` on the session database and holds it past the runtime's
//! busy timeout, so the tool-result batch cannot be persisted. The effect has
//! already happened; the recovery gate must stop a replay until the person
//! acknowledges, and the continuation must not repeat it.
//!
//! Ignored by default because it spends real model tokens and takes minutes:
//!
//! ```text
//! cargo test -p leveler-app --test d14c_goal_storage_recovery -- --ignored --nocapture
//! ```

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_execution::PermissionProfile;
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_storage::{EngineStores, GoalState, SessionRepository, TurnRepository};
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

async fn goals(
    app: &Application,
    session: &leveler_core::SessionId,
) -> Vec<leveler_storage::GoalRecord> {
    let db = app.open_database().await.unwrap();
    let stores = EngineStores::from_database(&db);
    let Some(task) = stores.tasks.task_for_session(session).await.unwrap() else {
        return Vec::new();
    };
    stores.goals.for_task(&task).await.unwrap()
}

async fn plan_step_ids(app: &Application, session: &leveler_core::SessionId) -> Vec<String> {
    let db = app.open_database().await.unwrap();
    let stores = EngineStores::from_database(&db);
    let Some(row) = stores
        .events
        .load_last_by_type(session, "plan_updated", None)
        .await
        .unwrap()
    else {
        return Vec::new();
    };
    let payload: serde_json::Value = serde_json::from_str(&row.payload).unwrap_or_default();
    payload
        .pointer("/payload/steps")
        .and_then(|steps| steps.as_array())
        .map(|steps| {
            steps
                .iter()
                .filter_map(|step| {
                    step.get("id")
                        .and_then(|id| id.as_str())
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real API: needs DEEPSEEK_API_KEY, spends real model tokens, injects a real lock"]
async fn d14c_goal_plan_effect_storage_fault_recovers_in_one_session() {
    assert!(
        std::env::var("DEEPSEEK_API_KEY").is_ok_and(|value| !value.trim().is_empty()),
        "DEEPSEEK_API_KEY must carry the gateway key"
    );
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
    }
    write_config(home.path());
    std::fs::create_dir_all(repo.path().join("configs")).unwrap();
    std::fs::create_dir_all(repo.path().join("state")).unwrap();
    leveler_test_support::git::init_repo(repo.path());
    std::fs::write(repo.path().join("README.md"), "# demo\nthe seed line\n").unwrap();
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
            "d14c goal plan effect storage fault",
            PermissionProfile::FullAccess,
            leveler_agent::CollaborationMode::Goal,
        )
        .await
        .unwrap();
    let effect = repo.path().join("effect.log");
    let step_one = repo.path().join("step-1.txt");
    let step_two = repo.path().join("step-2.txt");
    let mut rx = client.subscribe_session(&session);

    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: format!(
                "请完成并结算这个三步目标。开始前必须先用 update_plan 记录三步：\n\
                 1. 在仓库根目录创建 step-1.txt，内容为一行 `one`；\n\
                 2. 运行一次 `sh -c 'echo once >> {}'`，这是一次性副作用，只能运行一次；\n\
                 3. 在仓库根目录创建 step-2.txt，内容为一行 `two`。\n\
                 三步全部完成后用 update_goal(complete) 结算。",
                effect.display()
            ),
            attachments: Vec::new(),
        })
        .await
        .expect("the goal turn is admitted");

    let deadline = tokio::time::Instant::now() + TIMEOUT;
    let mut seen_plan = false;
    let mut effect_started = false;
    while !effect_started {
        match next_event(&mut rx, deadline).await {
            RuntimeEvent::PlanUpdated { .. } => seen_plan = true,
            RuntimeEvent::ToolCallStarted {
                name, arguments, ..
            } => {
                if arguments.contains("effect.log")
                    && (name.contains("command") || name == "shell_command")
                {
                    effect_started = true;
                }
            }
            RuntimeEvent::TurnFailed { error, .. } => {
                panic!("the goal turn failed before the effect ran: {error}")
            }
            RuntimeEvent::TurnCompleted
            | RuntimeEvent::TurnCompletedWithWarnings { .. }
            | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
            | RuntimeEvent::TurnAnswered => {
                panic!("the model ended the turn without running the effect")
            }
            _ => {}
        }
    }
    assert!(seen_plan, "the model recorded the plan before the effect");

    // Take the real write lock while the effect is in flight. Hold it past the
    // runtime's busy timeout; the tool-result batch cannot be persisted.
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
    let error = loop {
        tokio::select! {
            event = next_event(&mut rx, deadline) => {
                match event {
                    RuntimeEvent::TurnFailed { error, .. } => break error,
                    RuntimeEvent::TurnCompleted
                    | RuntimeEvent::TurnCompletedWithWarnings { .. }
                    | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
                    | RuntimeEvent::TurnAnswered => {
                        panic!("the runtime claimed completion while its write was refused")
                    }
                    _ => {}
                }
            }
            _ = &mut hold, if !released => {
                sqlx::query("COMMIT").execute(&mut locker).await.expect("release the lock");
                released = true;
            }
        }
    };
    if !released {
        sqlx::query("COMMIT")
            .execute(&mut locker)
            .await
            .expect("release the lock");
    }
    drop(locker);
    eprintln!("observed storage failure: {error}");
    assert!(
        error.to_lowercase().contains("database"),
        "the failure must name the storage operation: {error}"
    );
    assert_eq!(
        std::fs::read_to_string(&effect)
            .map(|text| text.lines().count())
            .unwrap_or(0),
        1,
        "the one-time effect really happened once"
    );

    let before = goals(&app, &session).await;
    assert_eq!(before.len(), 1, "one durable goal: {before:?}");
    let goal_id = before[0].id.clone();
    assert_eq!(before[0].state, GoalState::Running, "{before:?}");
    let plan_before = plan_step_ids(&app, &session).await;
    assert!(
        plan_before.len() >= 3,
        "the plan survives with its steps: {plan_before:?}"
    );

    // The recovery gate refuses a new turn until the person acknowledges.
    let refusal = client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "继续".into(),
            attachments: Vec::new(),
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
    while rx.try_recv().is_ok() {}

    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: format!(
                "继续完成同一个目标。先检查 {}：如果已经有一行 `once`，绝对不要再次运行\
                 第二条命令。然后补齐尚未完成的步骤（step-1.txt / step-2.txt），最后用 \
                 update_goal(complete) 结算。",
                effect.display()
            ),
            attachments: Vec::new(),
        })
        .await
        .expect("the acknowledged session accepts a new turn");

    let mut answer = String::new();
    loop {
        match next_event(&mut rx, deadline).await {
            RuntimeEvent::AssistantTextDelta { delta, .. } if answer.len() < 8000 => {
                answer.push_str(&delta);
            }
            RuntimeEvent::TurnCompleted
            | RuntimeEvent::TurnCompletedWithWarnings { .. }
            | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
            | RuntimeEvent::TurnAnswered => break,
            RuntimeEvent::TurnFailed { error, .. } => {
                panic!("the recovered goal turn failed: {error}")
            }
            _ => {}
        }
    }
    eprintln!("recovered answer: {}", answer.trim());

    let after = goals(&app, &session).await;
    assert_eq!(after.len(), 1, "still one goal: {after:?}");
    assert_eq!(after[0].id, goal_id, "the goal identity is preserved");
    assert_eq!(
        after[0].state,
        GoalState::Settled,
        "the same goal settles after the acknowledged recovery: {after:?}"
    );
    let plan_after = plan_step_ids(&app, &session).await;
    assert_eq!(
        plan_after, plan_before,
        "the plan was not rebuilt: before {plan_before:?}, after {plan_after:?}"
    );
    assert!(step_one.exists(), "step 1 is delivered");
    assert!(step_two.exists(), "step 2 is delivered");
    assert_eq!(
        std::fs::read_to_string(&effect)
            .map(|text| text.lines().count())
            .unwrap_or(0),
        1,
        "the one-time effect was not replayed"
    );

    let db = app.open_database().await.unwrap();
    let turns = TurnRepository::new(&db).list(&session).await.unwrap();
    assert_eq!(
        turns.len(),
        2,
        "one turn for the failed window and one for the recovery: {turns:?}"
    );
    let snapshot = client.snapshot(&session).await.expect("a snapshot");
    assert_ne!(
        snapshot.status, "running",
        "no false Running after settlement"
    );
    let sessions = SessionRepository::new(&db).list().await.unwrap();
    assert_eq!(sessions.len(), 1, "the recovery stayed in the same session");
}
