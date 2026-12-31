//! MSM personal-assistant readiness: non-coding, workspace-free global memory
//! across the documented categories, with no Bot, Git repository, terminal or
//! desktop dependency.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_mindspace::{MindSpaceConfig, SpaceKind, init_space};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};

#[path = "support/isolated_env.rs"]
mod isolated_env;

fn config_home() -> &'static Path {
    use std::sync::OnceLock;
    static HOME: OnceLock<()> = OnceLock::new();
    HOME.get_or_init(|| {
        let env = isolated_env::IsolatedTestEnv::init_process("msm-personal-assistant");
        std::fs::write(
            env.leveler_home().join("config.toml"),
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
auto_capture = false
auto_dream = false
dream_min_pending = 99
idle_secs = 3600
recall_limit = 10
recall_max_bytes = 8192
"#,
        )
        .unwrap();
    });
    isolated_env::IsolatedTestEnv::init_process("msm-personal-assistant").leveler_home()
}

fn text_response(content: &str) -> MockResponse {
    let frame = serde_json::json!({
        "choices": [{"delta": {"content": content}, "finish_reason": "stop"}]
    })
    .to_string();
    MockResponse::sse(&[&frame])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn personal_assistant_global_memory_needs_no_workspace_bot_or_git() {
    let _ = config_home();
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    let root = tempfile::Builder::new()
        .prefix("msm-assistant-")
        .tempdir_in(&target_tmp)
        .unwrap();
    let server = MockServer::start(vec![]).await;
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
    let ms_config = MindSpaceConfig::for_paths(
        root.path().join("mindspace/vault"),
        root.path().join("mindspace/state"),
    );
    let space = init_space(&ms_config, "Personal Assistant", SpaceKind::Personal).unwrap();
    let layout = Layout::no_workspace(
        leveler_core::LevelerHome::from_root(root.path().to_path_buf()),
        Some(root.path().join("configs")),
    );
    // Bind the initialized Space explicitly for a no-workspace identity.
    let config_path = config_home().join("config.toml");
    let config_text = std::fs::read_to_string(&config_path).unwrap().replacen(
        "state_path = \"mindspace/state\"",
        &format!(
            "state_path = \"mindspace/state\"\nspace_id = \"{}\"",
            space.space_id
        ),
        1,
    );
    std::fs::write(&config_path, config_text).unwrap();
    let app = Arc::new(Application::assemble(layout).unwrap());
    let model = ModelRef::new("mock", "m");
    let session = app
        .create_session(&model, "personal assistant chat")
        .await
        .unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));

    let facts = [
        (
            "profile",
            "I live in Hangzhou and work as a product designer.",
        ),
        ("preferences", "I prefer oolong tea and quiet mornings."),
        ("relationships", "My sister Lin lives in Chengdu."),
        ("experiences", "In 2024 I hiked Huangshan with friends."),
        (
            "decisions",
            "I decided to learn English thirty minutes daily.",
        ),
        ("daily", "This week I am visiting my parents on Saturday."),
    ];
    let mut expected_paths = Vec::new();
    for (category, content) in facts {
        let path = app
            .memory()
            .remember_in_scope_for_session(
                Some(session.as_str()),
                "global",
                Some(category),
                content,
                None,
            )
            .await
            .unwrap_or_else(|error| panic!("{error}; route={}", app.knowledge_route_detail()))
            .expect("remember path");
        let relative = path.to_string_lossy().replace('\\', "/");
        let expected_folder = match category {
            "profile" => "Profile",
            "preferences" => "Preferences",
            "relationships" => "Relationships",
            "experiences" => "Experiences",
            "decisions" => "Decisions",
            "daily" => "Daily",
            _ => unreachable!(),
        };
        assert!(
            relative.starts_with(&format!("06-Memory/{expected_folder}/")),
            "{category} -> {relative}"
        );
        assert!(ms_config.vault_path.join(&path).is_file(), "{path:?}");
        expected_paths.push(relative);
    }

    // No workspace/repository/Bot is attached, yet global memory is listed.
    let entries = app.memory().memory_entries(Some(&session)).await.unwrap();
    for expected in &expected_paths {
        assert!(
            entries.iter().any(|entry| &entry.path == expected),
            "missing {expected} in {:?}",
            entries.iter().map(|entry| &entry.path).collect::<Vec<_>>()
        );
    }
    assert!(entries.iter().all(|entry| entry.scope.as_str() == "global"));

    // A real request carries the core preferences (bounded) with no project
    // or coding context assumption.
    server.push(text_response("Noted.")).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "What should I remember about my mornings?".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::TurnAnswered)) | Ok(Ok(RuntimeEvent::TurnCompleted)) => break,
            Ok(Ok(_)) => continue,
            other => panic!("turn did not settle: {other:?}"),
        }
    }
    let bodies = server.request_bodies().await;
    let body = bodies.last().expect("prompt body");
    assert!(body.contains("Long-term memory"), "{body}");
    assert!(
        body.contains("oolong tea") && body.contains("Hangzhou"),
        "global personal facts reach the request: {body}"
    );
    assert!(
        !body.contains("PROJECT") || !body.contains("06-Memory/Projects/"),
        "no project-scope memory is invented: {body}"
    );
}
