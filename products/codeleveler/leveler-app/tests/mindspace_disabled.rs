//! MSM: an explicit `[mindspace] enabled = false` turns memory off. No hidden
//! legacy Memory store, no MindSpace Vault/state, no capture request.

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
            "[assist]\nprompt_suggestions = false\naway_summary = false\n\n[memory]\nrollout = \"active\"\n\n[mindspace]\nenabled = false\n",
        )
        .unwrap();
        unsafe {
            std::env::set_var("LEVELER_HOME", dir.path());
        }
        dir
    });
    let _ = dir;
}

fn text_response(content: &str) -> MockResponse {
    let frame = serde_json::json!({
        "choices": [{"delta": {"content": content}, "finish_reason": "stop"}]
    })
    .to_string();
    MockResponse::sse(&[&frame])
}

fn fixture_root() -> tempfile::TempDir {
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    tempfile::Builder::new()
        .prefix("mindspace-r2-disabled-")
        .tempdir_in(&target_tmp)
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_disabled_mindspace_turns_memory_off_without_any_store() {
    install_config();
    let root = fixture_root();
    let workspace = root.path().to_path_buf();
    std::fs::create_dir_all(root.path().join("configs/providers")).unwrap();
    std::fs::create_dir_all(root.path().join("configs/models")).unwrap();
    let server = MockServer::start(vec![text_response("plain answer")]).await;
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
        workspace,
        root.path().join("configs"),
        root.path().join("state"),
    );
    let app = Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let model = ModelRef::new("mock", "m");
    let session = app.create_session(&model, "disabled").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        PermissionProfile::Assisted,
        false,
    ));
    assert_eq!(app.knowledge_backend(), "disabled");
    let detail = app.knowledge_route_detail();
    assert_eq!(detail["backend"], "disabled");
    assert_eq!(detail["mindspace_enabled"], false);

    let status = app.memory().ui_status(Some(&session)).await;
    assert!(!status.enabled, "{status:?}");
    assert!(
        !status.capture_enabled || status.global.files.is_empty(),
        "{status:?}"
    );

    // Explicit remember refuses with "off" and creates nothing.
    let remembered = app
        .memory()
        .remember_in_scope_for_session(
            Some(session.as_str()),
            "default",
            None,
            "The deploy uses blue-green switches.",
            None,
        )
        .await;
    assert!(
        remembered
            .as_ref()
            .is_err_and(|error| error.contains("disabled") || error.contains("not initialized")),
        "disabled memory must refuse remember: {remembered:?}"
    );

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
    tokio::time::sleep(Duration::from_millis(400)).await;
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 1, "only the foreground turn request");
    assert!(
        bodies
            .iter()
            .all(|body| !body.contains("record_memory_observations")),
        "disabled memory never starts capture"
    );
    assert!(
        !root.path().join("mindspace").exists(),
        "no Vault/state created"
    );
    assert!(
        !root.path().join("memory").exists(),
        "no legacy memory store created"
    );
}
