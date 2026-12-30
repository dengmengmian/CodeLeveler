//! Enabled but uninitialized/unbound MindSpace keeps its knowledge route
//! disabled and creates no MindSpace state. MSM: MindSpace is the only memory
//! authority, so no legacy memory index appears in its place and no hidden
//! fallback store is created.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_execution::PermissionProfile;
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};

fn install_config() {
    use std::sync::OnceLock;
    static HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = HOME.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            r#"
[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"

[mindspace]
enabled = true
vault_path = "mindspace/vault"
state_path = "mindspace/state"
"#,
        )
        .unwrap();
        unsafe {
            std::env::set_var("LEVELER_HOME", dir.path());
        }
        dir
    });
    let _ = dir;
}

fn fixture_root() -> tempfile::TempDir {
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    tempfile::Builder::new()
        .prefix("mindspace-r2-failclosed-")
        .tempdir_in(&target_tmp)
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enabled_without_initialized_space_fails_closed_without_legacy_fallback() {
    install_config();
    let root = fixture_root();
    let server = MockServer::start(vec![MockResponse::sse(&[&serde_json::json!({
        "choices": [{"delta": {"content": "answer"}, "finish_reason": "stop"}]
    })
    .to_string()])])
    .await;
    std::fs::create_dir_all(root.path().join("configs/providers")).unwrap();
    std::fs::create_dir_all(root.path().join("configs/models")).unwrap();
    std::fs::write(
        root.path().join("configs/providers/mock.yaml"),
        format!(
            "id: mock\nprotocol: openai_chat\nbase_url: {}\n",
            server.base_url()
        ),
    )
    .unwrap();
    std::fs::write(
        root.path().join("configs/models/m.yaml"),
        r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: false }
limits: { context_window: 131072, reliable_context: 65536, max_output_tokens: 4096, max_tool_schema_bytes: 65536, max_parallel_tool_calls: 1 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
"#,
    )
    .unwrap();
    let layout = Layout::from_parts(
        root.path().to_path_buf(),
        root.path().join("configs"),
        root.path().join("state"),
    );
    let app = Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let model = ModelRef::new("mock", "m");
    let session = app.create_session(&model, "fail closed").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        PermissionProfile::Assisted,
        false,
    ));
    assert_eq!(app.knowledge_backend(), "disabled");
    let detail = app.knowledge_route_detail();
    assert_eq!(detail["backend"], "disabled");
    assert!(
        detail["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
    app.recover_memory_captures(&model).await;

    let mut rx = client.subscribe();
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "hello".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        match tokio::time::timeout(
            deadline.saturating_duration_since(tokio::time::Instant::now()),
            rx.recv(),
        )
        .await
        {
            Ok(Ok(RuntimeEvent::TurnCompleted)) | Ok(Ok(RuntimeEvent::TurnAnswered)) => break,
            Ok(Ok(_)) => continue,
            _ => panic!("turn did not settle"),
        }
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let bodies = server.request_bodies().await;
    assert_eq!(
        bodies.len(),
        1,
        "no capture model call may happen: {bodies:?}"
    );
    assert!(!bodies[0].contains("record_memory_observations"));
    assert!(
        !bodies[0].contains("Cross-session memory") && !bodies[0].contains("Long-term memory"),
        "no memory context is injected while the only memory authority is uninitialized: {}",
        bodies[0]
    );
    assert!(
        !root.path().join("mindspace").exists(),
        "fail closed must not create Vault/state"
    );
}
