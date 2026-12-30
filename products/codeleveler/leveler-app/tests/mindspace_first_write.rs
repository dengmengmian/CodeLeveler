//! MSM: the first real memory write (explicit remember or a captured
//! observation) initializes the default Space and writes Vault Markdown notes.
//! No legacy hidden memory store is created.
use std::{fs, sync::Arc, time::Duration};

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_core::SessionId;
use leveler_execution::PermissionProfile;
use leveler_mindspace::MindSpaceConfig;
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

    fn vault_memory_notes(&self) -> Vec<(String, String)> {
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
                    if relative.starts_with("06-Memory/") {
                        out.push((relative, fs::read_to_string(&path).unwrap_or_default()));
                    }
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.paths.vault_path, &self.paths.vault_path, &mut out);
        out.sort();
        out
    }

    async fn wait_for_memory_note(&self, needle: &str) -> Vec<(String, String)> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let notes = self.vault_memory_notes();
            if notes.iter().any(|(_, content)| content.contains(needle)) {
                return notes;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("memory note with `{needle}` never appeared: {notes:?}");
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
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
        let mut rx = self.client.subscribe();
        self.client
            .send(ClientCommand::SubmitMessage {
                session_id: self.session.clone(),
                content: text.into(),
                attachments: vec![],
            })
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, rx.recv()).await {
                Ok(Ok(RuntimeEvent::TurnAnswered))
                | Ok(Ok(RuntimeEvent::TurnCompleted))
                | Ok(Ok(RuntimeEvent::TurnCompletedWithWarnings { .. })) => break,
                Ok(Ok(RuntimeEvent::TurnFailed { error, .. })) => {
                    panic!("turn failed: {error}")
                }
                Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                    continue;
                }
                other => panic!("turn did not settle: {other:?}"),
            }
        }
    }

    async fn flush(&self) {
        let mut rx = self.client.subscribe();
        self.client
            .send(ClientCommand::FlushMemory {
                session_id: self.session.clone(),
                query_id: None,
            })
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, rx.recv()).await {
                Ok(Ok(RuntimeEvent::MemoryActionFinished { result, .. })) => {
                    assert!(result.ok, "flush failed: {result:?}");
                    return;
                }
                Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                    continue;
                }
                other => panic!("flush did not settle: {other:?}"),
            }
        }
    }

    async fn turn(&self, turn: u32, text: &str, outcome: serde_json::Value) {
        self.start_turn(text, outcome, 0).await;
        self.flush().await;
        let scope = self.session.as_str();
        tokio::time::timeout(Duration::from_secs(60), async {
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
async fn explicit_remember_initializes_default_space_and_writes_vault_note() {
    let fixture = Fixture::new().await;
    fixture.assert_uninitialized();
    assert!(!fixture.remember("  ").await);
    fixture.assert_uninitialized();
    let text = "Use stable identifiers for fixtures.";
    assert!(fixture.remember(text).await);
    // MSM: the first real memory write initializes the configured Space and
    // stores the Fact as a Vault Markdown note under 06-Memory/.
    assert!(fixture.paths.vault_path.exists());
    assert!(fixture.paths.state_path.exists());
    assert_eq!(
        fixture.config()["mindspace"]["enabled"].as_bool(),
        Some(true)
    );
    let notes = fixture.vault_memory_notes();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].0.starts_with("06-Memory/Preferences/"),
        "{notes:?}"
    );
    assert!(notes[0].1.contains(text), "{notes:?}");
    assert!(notes[0].1.contains("mkp_type: memory"));
    assert!(notes[0].1.contains("mkp_status: active"));
    assert!(
        !fixture.root.path().join("memory").exists(),
        "no legacy memory store is created"
    );
    assert_eq!(
        fixture.server.request_count(),
        0,
        "remember performs no model call"
    );
    fixture.app.stop_mindspace_watcher().await;
}

#[tokio::test]
async fn nonzero_observation_is_materialized_once_and_noop_adds_no_memory_note() {
    let fixture = Fixture::new().await;
    fixture
        .turn(1, "hello", json!({"outcome":"noop","observations":[]}))
        .await;
    assert!(
        fixture.vault_memory_notes().is_empty(),
        "a noop extraction adds no memory note"
    );
    let fact = "The fixture verifies with cargo test.";
    fixture.turn(2, fact, observation(fact)).await;
    let notes = fixture.wait_for_memory_note(fact).await;
    assert_eq!(
        notes.len(),
        1,
        "one captured observation becomes one note: {notes:?}"
    );
    assert!(
        notes[0].1.contains("mkp_trust: evidence_backed"),
        "{notes:?}"
    );
    assert!(notes[0].1.contains("mkp_status: active"), "{notes:?}");
    let requests = fixture.server.request_bodies().await;
    assert_eq!(
        requests
            .iter()
            .filter(|body| body.contains("record_memory_observations"))
            .count(),
        2,
        "one extraction call per settled range"
    );
    assert!(
        !fixture.root.path().join("memory").exists(),
        "no legacy memory store is created"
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
async fn switching_space_during_first_extraction_keeps_the_note_in_the_original_space() {
    let fixture = Fixture::new().await;
    let fact = "Keep this fact in the original space.";
    fixture.start_turn(fact, observation(fact), 1500).await;
    // Flush starts extraction; the model reply is delayed 1.5s so the bound
    // Space can be switched while the request is in flight.
    fixture
        .client
        .send(ClientCommand::FlushMemory {
            session_id: fixture.session.clone(),
            query_id: None,
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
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
    // The capture worker snapshotted its bound Space when it started: the
    // materialized note stays in the original Vault, never the new Space.
    let notes = fixture.wait_for_memory_note(fact).await;
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(activity().last_captured_range, Some((1, 1)));
    let other_vault = target.vault_path.join("06-Memory");
    assert!(
        !other_vault.exists()
            || std::fs::read_dir(&other_vault)
                .ok()
                .is_none_or(|mut entries| entries.next().is_none()),
        "the new Space receives no memory note from the old job"
    );
    fixture.app.stop_mindspace_watcher().await;
}
