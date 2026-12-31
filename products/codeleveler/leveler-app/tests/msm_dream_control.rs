//! F6: memory Dream pause / resume / cancel controls.
//!
//! Pause is persisted per Space and blocks manual/automatic Dream without a
//! model request. Cancel aborts an in-flight pass before its plan is applied
//! and clears the request so the next pass runs normally.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_core::SessionId;
use leveler_execution::PermissionProfile;
use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note,
};
use leveler_mindspace::model::{NodeStatus, NodeTrust, now_utc_rfc3339};
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, StateStore};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_storage::{ModelCallKind, ModelRequestRepository};
use leveler_test_support::{MockResponse, MockServer};
use tokio::sync::Notify;

#[path = "support/isolated_env.rs"]
mod isolated_env;

struct Harness {
    _env: &'static isolated_env::IsolatedTestEnv,
    home: PathBuf,
    server: MockServer,
    app: Arc<Application>,
    client: Arc<InProcessRuntimeClient>,
    session: SessionId,
    space_id: String,
}

fn dream_response(operations: serde_json::Value) -> MockResponse {
    MockResponse::SilentThenJson {
        silent_ms: 0,
        body: serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_dream",
                        "type": "function",
                        "function": {
                            "name": "record_memory_consolidations",
                            "arguments": serde_json::json!({ "operations": operations }).to_string()
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": { "prompt_tokens": 200, "completion_tokens": 50 }
        })
        .to_string(),
    }
}

async fn harness() -> Harness {
    let env = isolated_env::IsolatedTestEnv::init_process("msm-dream-control");
    let home = env.leveler_home().to_path_buf();
    std::fs::write(
        home.join("config.toml"),
        r#"
lang = "en"

[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"

[mindspace]
vault_path = "mindspace/vault"
state_path = "mindspace/state"
auto_capture = true
auto_dream = true
dream_min_pending = 1
idle_secs = 3600
recall_limit = 5
recall_max_bytes = 4096
"#,
    )
    .unwrap();
    let workspace = env.root().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(home.join("configs/providers")).unwrap();
    std::fs::create_dir_all(home.join("configs/models")).unwrap();
    let server = MockServer::start(vec![]).await;
    std::fs::write(
        home.join("configs/providers/mock.yaml"),
        format!(
            "id: mock\nprotocol: openai_chat\nbase_url: {}\n",
            server.base_url()
        ),
    )
    .unwrap();
    std::fs::write(
        home.join("configs/models/m.yaml"),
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
    let layout = Layout::from_parts(workspace.clone(), home.join("configs"), home.join("state"));
    let app = Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let model = ModelRef::new("mock", "m");
    let session = app.create_session(&model, "dream control").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        PermissionProfile::Assisted,
        false,
    ));
    // Initialize the Space through the product path.
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RememberMemory {
            session_id: session.clone(),
            query_id: None,
            content: "Explicit user note to initialize the Space.".to_owned(),
        })
        .await
        .unwrap();
    loop {
        match rx.recv().await.unwrap() {
            RuntimeEvent::MemoryActionFinished { result, .. } => {
                assert!(result.ok, "{result:?}");
                break;
            }
            _ => continue,
        }
    }
    let config =
        MindSpaceConfig::for_paths(home.join("mindspace/vault"), home.join("mindspace/state"));
    let state = StateStore::open_existing(&config.state_db_path()).unwrap();
    let space_id = state.list_spaces().unwrap()[0].space_id.clone();
    let service = MindSpaceService::open_existing(&config, Some(&space_id)).unwrap();
    let actor = MemoryActor {
        principal: "usr_local".to_owned(),
        actor: "capture".to_owned(),
        session_id: None,
        model: None,
    };
    for (title, body) in [
        ("梦控事实一", "Capture fact one about the fixture build."),
        ("梦控事实二", "Capture fact two about the fixture format."),
    ] {
        let mut draft = MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            title,
            body,
        );
        draft.status = NodeStatus::Active;
        draft.trust = NodeTrust::EvidenceBacked;
        create_memory_note(&service, draft, &actor, "2026-12-31T00:00:00Z", false).unwrap();
    }
    Harness {
        _env: env,
        home,
        server,
        app,
        client,
        session,
        space_id,
    }
}

impl Harness {
    async fn run_dream(&self) -> leveler_client_protocol::UiMemoryActionResult {
        let query_id = leveler_client_protocol::CommandId::generate();
        let mut rx = self.client.subscribe();
        self.client
            .send(ClientCommand::RunMemoryDream {
                session_id: self.session.clone(),
                query_id: Some(query_id.clone()),
                batch: false,
            })
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, rx.recv()).await {
                Ok(Ok(RuntimeEvent::MemoryActionFinished { result, .. })) => return result,
                Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                    continue;
                }
                other => panic!("Dream command did not settle: {other:?}"),
            }
        }
    }

    fn memory_files(&self) -> Vec<(String, String)> {
        fn walk(dir: &std::path::Path, root: &std::path::Path, out: &mut Vec<(String, String)>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, root, out);
                } else if path.extension().is_some_and(|ext| ext == "md") {
                    let relative = path
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/");
                    out.push((relative, std::fs::read_to_string(&path).unwrap_or_default()));
                }
            }
        }
        let vault = self.home.join("mindspace/vault");
        let mut out = Vec::new();
        walk(&vault, &vault, &mut out);
        out.retain(|(path, _)| path.starts_with("06-Memory/"));
        out.sort();
        out
    }

    async fn seed_note(&self, title: &str, body: &str) {
        let config = MindSpaceConfig::for_paths(
            self.home.join("mindspace/vault"),
            self.home.join("mindspace/state"),
        );
        let service = MindSpaceService::open_existing(&config, Some(&self.space_id)).unwrap();
        let mut draft = MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            title,
            body,
        );
        draft.status = NodeStatus::Active;
        draft.trust = NodeTrust::EvidenceBacked;
        let actor = MemoryActor {
            principal: "usr_local".to_owned(),
            actor: "capture".to_owned(),
            session_id: None,
            model: None,
        };
        create_memory_note(&service, draft, &actor, &now_utc_rfc3339(), false).unwrap();
    }

    async fn dream_request_count(&self) -> usize {
        let db = self.app.open_database().await.unwrap();
        ModelRequestRepository::new(&db)
            .load_for_session(&self.session)
            .await
            .unwrap()
            .iter()
            .filter(|record| record.kind == ModelCallKind::MemoryDream)
            .count()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dream_pause_resume_and_cancel_controls() {
    let harness = harness().await;
    harness.server.clear().await;

    // --- Pause blocks Dream without a model request; resume restores it. ---
    assert!(harness.app.memory().pause_dream().await.unwrap());
    let status = harness.app.memory().dream_status().await.unwrap();
    assert_eq!(status["paused"], true, "{status}");
    let skipped = harness.run_dream().await;
    assert!(!skipped.ok, "{skipped:?}");
    assert!(skipped.message.contains("paused"), "{skipped:?}");
    assert_eq!(
        harness.server.request_count(),
        0,
        "a paused Dream must not spend a model request"
    );
    // A second pause is idempotent; resume reports the transition once.
    assert!(!harness.app.memory().pause_dream().await.unwrap());
    assert!(harness.app.memory().resume_dream().await.unwrap());
    assert!(!harness.app.memory().resume_dream().await.unwrap());

    harness
        .server
        .push(dream_response(serde_json::json!([])))
        .await;
    let ran = harness.run_dream().await;
    assert!(ran.ok, "Dream after resume: {ran:?}");
    assert_eq!(
        harness.dream_request_count().await,
        1,
        "one Dream call after resume"
    );
    let status = harness.app.memory().dream_status().await.unwrap();
    assert_eq!(status["paused"], false, "{status}");
    assert_eq!(status["cancel_requested"], false, "{status}");
    assert!(status["last_dream_at"].is_string(), "{status}");

    // --- Cancel aborts an in-flight pass before apply; the next pass runs. ---
    // The cursor has second precision; wait so the new notes are strictly newer.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    harness
        .seed_note(
            "梦控事实三",
            "Capture fact three about the fixture archive.",
        )
        .await;
    harness
        .seed_note("梦控事实四", "Capture fact four about the fixture archive.")
        .await;
    let before = harness.memory_files();
    assert!(!harness.app.memory().cancel_dream().await.unwrap());

    harness.server.clear().await;
    let release = Arc::new(Notify::new());
    let frame = serde_json::json!({"choices": [{"delta": {"content": "working"}}]}).to_string();
    harness
        .server
        .push(MockResponse::GatedSse {
            first: format!("data: {frame}\n\n"),
            tail: "data: [DONE]\n\n".to_owned(),
            release: release.clone(),
        })
        .await;

    let requests_before_phase = harness.server.request_count();
    let query_id = leveler_client_protocol::CommandId::generate();
    let mut rx = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::RunMemoryDream {
            session_id: harness.session.clone(),
            query_id: Some(query_id.clone()),
            batch: false,
        })
        .await
        .unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while harness.server.request_count() == requests_before_phase {
        assert!(
            tokio::time::Instant::now() < deadline,
            "Dream request never started"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        harness.app.memory().cancel_dream().await.unwrap(),
        "cancel must target the running pass"
    );
    release.notify_waiters();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let result = loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::MemoryActionFinished { result, .. })) => break result,
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("cancelled Dream did not settle: {other:?}"),
        }
    };
    assert!(!result.ok, "{result:?}");
    assert!(
        result.message.contains("cancelled"),
        "cancel must be reported as cancelled, not a generic failure: {result:?}"
    );
    assert_eq!(
        harness.memory_files(),
        before,
        "cancelled Dream applied changes"
    );
    assert_eq!(
        harness.dream_request_count().await,
        2,
        "the in-flight call is accounted"
    );
    let status = harness.app.memory().dream_status().await.unwrap();
    assert_eq!(status["cancel_requested"], false, "{status}");
    assert_eq!(status["running"], false, "{status}");

    // The next pass runs normally from the unadvanced cursor.
    harness.server.clear().await;
    harness
        .server
        .push(dream_response(serde_json::json!([])))
        .await;
    let ran = harness.run_dream().await;
    assert!(ran.ok, "Dream after cancel: {ran:?}");
    assert_eq!(harness.dream_request_count().await, 3);
    assert_eq!(
        harness.memory_files(),
        before,
        "noop Dream leaves notes unchanged"
    );
}
