//! H2: a real-Provider structured Goal positive with independent acceptance.
//!
//! Ignored by default because it spends real model tokens:
//!
//! ```text
//! DEEPSEEK_API_KEY=... cargo test -p leveler-app --test h2_goal_contract_real \
//!   -- --ignored --nocapture --test-threads=1
//! ```
#![cfg(windows)]

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_execution::PermissionProfile;
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_storage::{EngineStores, GoalState, MessageRepository, SessionRepository};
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

async fn tool_result_texts(app: &Application, session: &leveler_core::SessionId) -> Vec<String> {
    let db = app.open_database().await.unwrap();
    let payloads = MessageRepository::new(&db).load(session).await.unwrap();
    let mut texts = Vec::new();
    for payload in payloads {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&payload) else {
            continue;
        };
        if let Some(parts) = value.get("content").and_then(|content| content.as_array()) {
            for part in parts {
                if let Some(text) = part.pointer("/result/content").and_then(|v| v.as_str()) {
                    texts.push(text.to_string());
                }
            }
        }
    }
    texts
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "real API: needs DEEPSEEK_API_KEY, spends real model tokens"]
async fn a_real_provider_structured_goal_positive_passes_independent_acceptance() {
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
    std::fs::write(repo.path().join("seed.txt"), "seed\n").unwrap();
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
            "deliver h2-result.txt with verified scope",
            PermissionProfile::FullAccess,
            leveler_agent::CollaborationMode::Goal,
        )
        .await
        .unwrap();
    let mut events = client.subscribe_session(&session);
    let content = "在仓库根目录创建 h2-result.txt，内容只有一行 H2-VERIFIED。\n\
        这是一次结构化 Goal 任务：开始前先调用 declare_scope 登记一个 artifact 要求，\
        kind=\"artifact\"，text=\"h2-result.txt 存在且只有一行 H2-VERIFIED\"，\
        target=\"h2-result.txt\"，source_quote 引用本消息第一句原文。\
        然后创建文件，运行一条命令检查文件内容，最后调用 update_goal(status=\"complete\") \
        结算，并在 verification.status=\"passed\" 的 citations 中引用检查命令的 call_id。\
        不要创建其他文件。";
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: content.to_string(),
            attachments: Vec::new(),
        })
        .await
        .expect("the real goal turn is admitted");

    let deadline = tokio::time::Instant::now() + TIMEOUT;
    let mut tools = Vec::new();
    let mut answer = String::new();
    let mut terminal = None;
    while tokio::time::Instant::now() < deadline && terminal.is_none() {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, events.recv()).await {
            Ok(Ok(RuntimeEvent::ToolCallStarted { name, .. })) => {
                tools.push(name);
                println!("tool: {}", tools.last().unwrap());
            }
            Ok(Ok(RuntimeEvent::AssistantTextDelta { delta, .. })) => {
                answer.push_str(&delta);
            }
            Ok(Ok(RuntimeEvent::TurnCompleted)) => terminal = Some("completed".to_string()),
            Ok(Ok(RuntimeEvent::TurnCompletedWithWarnings { reason, .. })) => {
                terminal = Some(format!("completed_with_warnings: {reason}"));
            }
            Ok(Ok(RuntimeEvent::TurnCompletedPartiallyUnverified { requirements })) => {
                terminal = Some(format!("partially_unverified: {requirements:?}"));
            }
            Ok(Ok(RuntimeEvent::TurnBlocked { reason })) => {
                terminal = Some(format!("blocked: {reason}"));
            }
            Ok(Ok(RuntimeEvent::TurnAnswered)) => terminal = Some("answered".to_string()),
            Ok(Ok(RuntimeEvent::TurnFailed { error, .. })) => {
                terminal = Some(format!("failed: {error}"));
            }
            Ok(Ok(RuntimeEvent::TurnIncomplete { reason })) => {
                terminal = Some(format!("incomplete: {reason}"));
            }
            Ok(Ok(RuntimeEvent::TurnTruncated { error })) => {
                terminal = Some(format!("truncated: {error}"));
            }
            Ok(Ok(RuntimeEvent::TurnCancelled)) => terminal = Some("cancelled".to_string()),
            Ok(Ok(_)) => {}
            Ok(Err(error)) => {
                terminal = Some(format!("event stream closed: {error}"));
                break;
            }
            Err(_) => break,
        }
    }
    println!("tools={tools:?}");
    println!("terminal={terminal:?}");
    println!("answer={}", answer.trim());
    assert_eq!(
        terminal.as_deref(),
        Some("completed"),
        "the structured Goal must finish as a clean Completed terminal"
    );
    assert!(
        tools.iter().any(|name| name == "update_goal"),
        "the model must close the Goal through the structured update_goal terminal: {tools:?}"
    );

    // Independent acceptance: the test itself reads the delivered artifact and
    // checks its exact content and the durable Goal/Session records.
    let artifact = std::fs::read_to_string(repo.path().join("h2-result.txt"))
        .expect("h2-result.txt must exist in the real workspace");
    let lines: Vec<&str> = artifact.lines().collect();
    assert_eq!(
        lines,
        vec!["H2-VERIFIED"],
        "the independent artifact check must see exactly one H2-VERIFIED line: {artifact:?}"
    );
    let db = app.open_database().await.unwrap();
    let stores = EngineStores::from_database(&db);
    let task = stores
        .tasks
        .task_for_session(&session)
        .await
        .unwrap()
        .expect("the session has a durable task");
    let goals = stores.goals.for_task(&task).await.unwrap();
    println!("goals={goals:?}");
    assert_eq!(goals.len(), 1, "exactly one durable Goal");
    assert_eq!(
        goals[0].state,
        GoalState::Settled,
        "the real Goal must be settled: {goals:?}"
    );
    let requirements = stores.goals.requirements(&goals[0].id).await.unwrap();
    println!("requirements={requirements:?}");
    let session_row = SessionRepository::new(&db)
        .get(&session)
        .await
        .unwrap()
        .expect("session row");
    println!(
        "session_collaboration={} state={:?}",
        session_row.collaboration, session_row.state
    );
    assert_eq!(session_row.collaboration, "chat");
    let texts = tool_result_texts(&app, &session).await;
    for text in &texts {
        println!("tool_result: {text}");
    }
    assert!(
        texts.iter().any(|text| text.contains("Goal completed")),
        "the runtime must record the structured completion acceptance"
    );

    // The terminal verification report is durable in the task_finished event.
    let db_path = app.layout.database_path();
    let mut conn = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
        .await
        .unwrap();
    let row: (String,) = sqlx::query_as(
        "SELECT payload FROM events WHERE type = 'task_finished' ORDER BY sequence DESC LIMIT 1",
    )
    .fetch_one(&mut conn)
    .await
    .expect("task_finished event");
    println!("task_finished={}", row.0);
    let payload: serde_json::Value = serde_json::from_str(&row.0).unwrap();
    let inner = payload.get("payload").unwrap_or(&payload);
    let status = inner
        .get("verification")
        .and_then(|v| v.get("status"))
        .and_then(|v| v.as_str());
    println!("verification_status={status:?}");
    assert!(
        matches!(status, Some("verified") | Some("reported")),
        "the completion must carry a real verification verdict, not an unverified gap: {}",
        row.0
    );
    assert!(
        inner
            .get("warnings")
            .is_none_or(|warnings| warnings.as_array().is_none_or(Vec::is_empty)),
        "a clean positive must not hide completion warnings: {}",
        row.0
    );
}
