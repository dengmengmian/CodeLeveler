//! A knowledge space is initialized only when a real note or observation is saved.
use std::{fs, sync::Arc, time::Duration};

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_core::SessionId;
use leveler_execution::PermissionProfile;
use leveler_mindspace::{MindSpaceConfig, StateStore};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};
use serde_json::json;

struct Fixture {
    root: tempfile::TempDir,
    paths: MindSpaceConfig,
    app: Arc<Application>,
    client: InProcessRuntimeClient,
    session: SessionId,
    server: MockServer,
}

impl Fixture {
    async fn new() -> Self {
        // System temp workspaces deliberately suppress automatic capture.
        let target = env!("CARGO_TARGET_TMPDIR");
        fs::create_dir_all(target).unwrap();
        let root = tempfile::tempdir_in(target).unwrap();
        let home = root.path();
        let paths = MindSpaceConfig::for_paths(home.join("My Notes"), home.join("Knowledge State"));
        let config = format!(
            r#"[assist]
prompt_suggestions = false
away_summary = false
[mindspace]
vault_path = {:?}
state_path = {:?}
auto_dream = false
"#,
            paths.vault_path, paths.state_path
        );
        fs::write(home.join("config.toml"), config).unwrap();
        let server = MockServer::start(vec![]).await;
        let configs = home.join("configs");
        fs::create_dir_all(configs.join("providers")).unwrap();
        fs::create_dir_all(configs.join("models")).unwrap();
        fs::write(
            configs.join("providers/mock.yaml"),
            format!(
                "id: mock\nprotocol: openai_chat\nbase_url: {}\n",
                server.base_url()
            ),
        )
        .unwrap();
        fs::write(
            configs.join("models/m.yaml"),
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
        let layout = Layout::from_parts(home.to_path_buf(), configs, home.join("state"));
        let app = Arc::new(
            Application::assemble_for_home(layout)
                .unwrap()
                .with_collaboration(leveler_agent::CollaborationMode::Chat),
        );
        let model = ModelRef::new("mock", "m");
        let session = app.create_session(&model, "first write").await.unwrap();
        let client =
            InProcessRuntimeClient::new(app.clone(), model, PermissionProfile::Assisted, false);
        Self {
            root,
            paths,
            app,
            client,
            session,
            server,
        }
    }

    fn config(&self) -> toml::Value {
        toml::from_str(&fs::read_to_string(self.root.path().join("config.toml")).unwrap()).unwrap()
    }

    fn assert_uninitialized(&self) {
        assert!(!self.paths.vault_path.exists());
        assert!(!self.paths.state_path.exists());
        assert!(self.config()["mindspace"].get("enabled").is_none());
    }

    async fn remember(&self, content: &str) -> bool {
        let mut events = self.client.subscribe();
        self.client
            .send(ClientCommand::RememberMemory {
                session_id: self.session.clone(),
                query_id: None,
                content: content.into(),
            })
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let RuntimeEvent::MemoryActionFinished { result, .. } =
                    events.recv().await.unwrap()
                {
                    return result.ok;
                }
            }
        })
        .await
        .unwrap()
    }

    async fn start_turn(&self, text: &str, outcome: serde_json::Value, silent_ms: u64) {
        self.server
            .push(MockResponse::sse(&[
                r#"{"choices":[{"delta":{"content":"OK"},"finish_reason":"stop"}]}"#,
            ]))
            .await;
        self.server
            .push(MockResponse::SilentThenJson {
                silent_ms,
                body: json!({
                    "choices": [{
                        "message": {
                            "role": "assistant",
                            "content": null,
                            "tool_calls": [{
                                "id": "capture",
                                "type": "function",
                                "function": {
                                    "name": "record_memory_observations",
                                    "arguments": outcome.to_string()
                                }
                            }]
                        },
                        "finish_reason": "tool_calls"
                    }]
                })
                .to_string(),
            })
            .await;
        self.client
            .send(ClientCommand::SubmitMessage {
                session_id: self.session.clone(),
                content: text.into(),
                attachments: vec![],
            })
            .await
            .unwrap();
    }

    async fn turn(&self, turn: u32, text: &str, outcome: serde_json::Value) {
        self.start_turn(text, outcome, 0).await;
        let scope = self.session.as_str();
        tokio::time::timeout(Duration::from_secs(45), async {
            loop {
                let old = self.app.memory().activity(scope);
                let active = self.app.mindspace_activity_json(scope);
                if (!old.active && old.last_captured_range == Some((turn, turn)))
                    || (active["active"] == false
                        && active["last_captured_range"] == json!([turn, turn]))
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "turn {turn} capture did not settle: {:?} / {}",
                self.app.memory().activity(scope),
                self.app.mindspace_activity_json(scope)
            )
        });
    }
}

#[tokio::test]
async fn explicit_remember_is_a_memory_fact_and_never_initializes_mindspace() {
    let fixture = Fixture::new().await;
    assert!(!fixture.remember("  ").await);
    fixture.assert_uninitialized();
    let text = "Use stable identifiers for fixtures.";
    assert!(fixture.remember(text).await);
    // A Memory fact is saved in the Memory store; MindSpace knowledge stays
    // uninitialized because a memory command never creates a Space.
    fixture.assert_uninitialized();
    let home = fixture.root.path();
    let legacy = leveler_app::memory::workspace::for_workspace(home, &home.join("memory"));
    let inbox = legacy.global_dir().join("observations/_inbox");
    assert!(fs::read_dir(inbox).unwrap().any(|entry| {
        fs::read_to_string(entry.unwrap().path())
            .unwrap()
            .contains(text)
    }));
    fixture.app.stop_mindspace_watcher().await;
}

#[tokio::test]
async fn first_observation_is_recorded_once_and_noop_does_not_initialize() {
    let fixture = Fixture::new().await;
    fixture
        .turn(1, "hello", json!({"outcome":"noop","observations":[]}))
        .await;
    fixture.assert_uninitialized();
    let fact = "The fixture verifies with cargo test.";
    fixture.turn(2, fact, observation(fact)).await;
    // Capture is a Memory fact; it never auto-initializes a MindSpace Space.
    fixture.assert_uninitialized();
    let requests = fixture.server.request_bodies().await;
    assert_eq!(
        requests
            .iter()
            .filter(|body| body.contains("record_memory_observations"))
            .count(),
        2
    );
    let home = fixture.root.path();
    let legacy = leveler_app::memory::workspace::for_workspace(home, &home.join("memory"));
    let inbox = legacy.workspace_dir().join("observations/_inbox");
    let notes: Vec<_> = fs::read_dir(&inbox)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    assert_eq!(
        notes.len(),
        1,
        "one Memory observation committed: {notes:?}"
    );
    assert!(
        fs::read_to_string(&notes[0]).unwrap().contains(fact),
        "the Memory observation carries the fact"
    );
    fixture.app.stop_mindspace_watcher().await;
}

fn observation(fact: &str) -> serde_json::Value {
    json!({
        "outcome": "observations",
        "observations": [{
            "type": "project",
            "statement": fact,
            "topic_hint": "Testing",
            "keywords": ["fixture"],
            "aliases": [],
            "body": null
        }]
    })
}

#[tokio::test]
async fn switching_space_during_first_extraction_keeps_the_memory_fact_and_defers_the_mirror() {
    let fixture = Fixture::new().await;
    let fact = "Keep this fact in the original space.";
    fixture.start_turn(fact, observation(fact), 1500).await;
    // The automatic capture waits for the quiet boundary before extracting.
    tokio::time::timeout(Duration::from_secs(30), async {
        while fixture.server.request_bodies().await.len() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let home = fixture.root.path();
    let target = MindSpaceConfig::for_paths(home.join("Other"), home.join("Other state"));
    fixture
        .client
        .send(ClientCommand::ConfigureMindSpace {
            session_id: fixture.session.clone(),
            query_id: None,
            create: true,
            name: "Other".into(),
            vault_path: target.vault_path.display().to_string(),
            state_path: target.state_path.display().to_string(),
        })
        .await
        .unwrap();
    let id = fixture.config()["mindspace"]["space_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let activity = || fixture.app.memory().activity(fixture.session.as_str());
    tokio::time::timeout(Duration::from_secs(10), async {
        while activity().last_captured_range.is_none()
            && activity().kind != leveler_app::memory::MemoryActivityKind::Failed
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    // The Memory fact commits to the Memory store regardless of the switch.
    let legacy = leveler_app::memory::workspace::for_workspace(home, &home.join("memory"));
    let inbox = legacy.workspace_dir().join("observations/_inbox");
    let notes: Vec<_> = fs::read_dir(&inbox)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    assert!(
        notes
            .iter()
            .any(|path| fs::read_to_string(path).is_ok_and(|text| text.contains(fact))),
        "the Memory fact survived the Space switch: {notes:?}"
    );
    assert_eq!(activity().last_captured_range, Some((1, 1)));
    // The knowledge mirror must not redirect observations into the new Space.
    let state = StateStore::open_existing(&target.state_db_path()).unwrap();
    assert!(state.list_observations(&id, None).unwrap().is_empty());
    fixture.app.stop_mindspace_watcher().await;
}
