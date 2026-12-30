//! Memory facts stay authoritative when MindSpace is enabled.
//!
//! The product decision: Memory owns durable long-term facts (explicit
//! remember, captured preferences, recall, update, forget) and MindSpace owns
//! user-visible Markdown knowledge governance. Enabling MindSpace must not
//! disable the Memory pipeline, and the Memory pipeline must not write Vault
//! documents directly. These tests drive the real in-process runtime against
//! scripted provider replies and assert on durable stores and real request
//! bodies.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{
    ClientCommand, InteractiveRuntimeClient, RuntimeEvent, UiMemoryActionResult,
};
use leveler_core::SessionId;
use leveler_execution::PermissionProfile;
use leveler_memory::{MemoryScope, MemoryStorage};
use leveler_mindspace::{MindSpaceConfig, SpaceKind, StateStore, init_space};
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
lang = "en"

[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"

[mindspace]
enabled = true
vault_path = "mindspace/vault"
state_path = "mindspace/state"
auto_capture = true
auto_dream = false
dream_min_pending = 99
idle_secs = 3600
recall_limit = 5
recall_max_bytes = 4096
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

fn text_response(content: &str) -> MockResponse {
    let frame = serde_json::json!({
        "choices": [{"delta": {"content": content}, "finish_reason": "stop"}]
    })
    .to_string();
    MockResponse::sse(&[&frame])
}

fn capture_response(arguments: serde_json::Value) -> MockResponse {
    MockResponse::SilentThenJson {
        silent_ms: 0,
        body: serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_capture",
                        "type": "function",
                        "function": {
                            "name": "record_memory_observations",
                            "arguments": arguments.to_string()
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": {
                "prompt_tokens": 120,
                "completion_tokens": 30,
                "prompt_tokens_details": {"cached_tokens": 40}
            }
        })
        .to_string(),
    }
}

fn observation(statement: &str) -> serde_json::Value {
    serde_json::json!({
        "outcome": "observations",
        "observations": [{
            "type": "project",
            "topic_hint": "Testing",
            "statement": statement,
            "keywords": ["fixture"],
            "aliases": [],
            "body": null
        }]
    })
}

fn noop_capture() -> MockResponse {
    capture_response(serde_json::json!({"outcome": "noop", "observations": []}))
}

fn tool_call_response(id: &str, name: &str, arguments: serde_json::Value) -> MockResponse {
    let frame = serde_json::json!({"choices": [{"delta": {"tool_calls": [{
        "index": 0,
        "id": id,
        "function": {"name": name, "arguments": arguments.to_string()}
    }]}}]})
    .to_string();
    let finish =
        serde_json::json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string();
    MockResponse::sse(&[&frame, &finish])
}

fn fixture_root() -> tempfile::TempDir {
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    tempfile::Builder::new()
        .prefix("memory-mindspace-decoupling-")
        .tempdir_in(&target_tmp)
        .unwrap()
}

struct Harness {
    root: tempfile::TempDir,
    space_id: String,
    ms_config: MindSpaceConfig,
    server: MockServer,
    app: Arc<Application>,
    client: Arc<InProcessRuntimeClient>,
    session: SessionId,
    model: ModelRef,
}

async fn harness() -> Harness {
    install_config();
    let root = fixture_root();
    let workspace = root.path().to_path_buf();
    std::fs::create_dir_all(root.path().join("configs/providers")).unwrap();
    std::fs::create_dir_all(root.path().join("configs/models")).unwrap();
    let server = MockServer::start(vec![]).await;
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
    let space = init_space(&ms_config, "Decoupling fixture", SpaceKind::Personal).unwrap();
    let workspace_key = format!(
        "codeleveler:{}",
        leveler_app::memory::workspace::workspace_dir_name(&workspace)
    );
    StateStore::open_existing(&ms_config.state_db_path())
        .unwrap()
        .bind_workspace(&workspace_key, &space.space_id)
        .unwrap();

    let layout = Layout::from_parts(
        workspace.clone(),
        root.path().join("configs"),
        root.path().join("state"),
    );
    let app = Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let model = ModelRef::new("mock", "m");
    let session = app.create_session(&model, "decoupling").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        PermissionProfile::Assisted,
        false,
    ));
    Harness {
        root,
        space_id: space.space_id,
        ms_config,
        server,
        app,
        client,
        session,
        model,
    }
}

impl Harness {
    fn memory_storage(&self) -> MemoryStorage {
        leveler_app::memory::workspace::for_workspace(
            self.root.path(),
            &self.root.path().join("memory"),
        )
    }

    /// Snapshot of every Markdown file under the MindSpace Vault, path -> bytes.
    fn vault_snapshot(&self) -> Vec<(PathBuf, Vec<u8>)> {
        fn walk(dir: &std::path::Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|ext| ext == "md") {
                    out.push((path.clone(), std::fs::read(&path).unwrap_or_default()));
                }
            }
        }
        let mut files = Vec::new();
        walk(&self.ms_config.vault_path, &mut files);
        files.sort();
        files
    }

    async fn submit(&self, session: &SessionId, content: &str) -> RuntimeEvent {
        let mut rx = self.client.subscribe();
        self.client
            .send(ClientCommand::SubmitMessage {
                session_id: session.clone(),
                content: content.to_owned(),
                attachments: vec![],
            })
            .await
            .unwrap();
        wait_for_turn_end(&mut rx).await
    }

    async fn action(&self, command: ClientCommand) -> UiMemoryActionResult {
        let mut rx = self.client.subscribe();
        self.client.send(command).await.unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, rx.recv()).await {
                Ok(Ok(RuntimeEvent::MemoryActionFinished { result, .. })) => return result,
                Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {}
                Ok(Err(_)) => panic!("memory action stream closed"),
                Err(_) => panic!("memory action never finished"),
            }
        }
    }

    async fn wait_for_memory_capture(&self, session: &SessionId) -> Option<String> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            let activity = self.app.memory().activity(session.as_str());
            if activity.last_captured_range.is_some() && !activity.active {
                return None;
            }
            if activity.kind == leveler_app::memory::MemoryActivityKind::Failed && !activity.active
            {
                return Some(format!("capture failed: {:?}", activity.last_error));
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("memory capture never settled: {activity:?}");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn bodies_containing(&self, needle: &str) -> Vec<String> {
        self.server
            .request_bodies()
            .await
            .into_iter()
            .filter(|body| body.contains(needle))
            .collect()
    }
}

async fn wait_for_turn_end(
    rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
) -> RuntimeEvent {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(event)) => match event {
                RuntimeEvent::TurnCompleted
                | RuntimeEvent::TurnCompletedWithWarnings { .. }
                | RuntimeEvent::TurnAnswered
                | RuntimeEvent::TurnTruncated { .. }
                | RuntimeEvent::TurnIncomplete { .. }
                | RuntimeEvent::TurnFailed { .. }
                | RuntimeEvent::TurnCancelled
                | RuntimeEvent::TurnInterrupted => return event,
                _ => continue,
            },
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            _ => panic!("the turn never settled"),
        }
    }
}

/// Explicit `/remember` with MindSpace enabled writes a Memory fact, does not
/// touch the Vault, and is visible in a new session's real prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_remember_with_mindspace_enabled_recalls_in_a_new_session() {
    let harness = harness().await;
    assert_eq!(harness.app.knowledge_backend(), "mindspace");
    let vault_before = harness.vault_snapshot();

    let remembered = harness
        .action(ClientCommand::RememberMemory {
            session_id: harness.session.clone(),
            query_id: None,
            content: "The team ships on Fridays.".into(),
        })
        .await;
    assert!(remembered.ok, "remember failed: {remembered:?}");
    assert!(
        remembered.message.contains("Saved to global memory"),
        "{remembered:?}"
    );

    // The fact lives in the Memory store.
    let global = harness.memory_storage().global_dir().to_path_buf();
    let notes: Vec<_> = std::fs::read_dir(global.join("observations/_inbox"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(notes.len(), 1, "one Memory observation was published");
    let note = std::fs::read_to_string(&notes[0]).unwrap();
    assert!(note.contains("The team ships on Fridays."));

    // The MindSpace Vault was not edited by remembering a fact.
    assert_eq!(
        harness.vault_snapshot(),
        vault_before,
        "remembering a Memory fact must not modify MindSpace documents"
    );

    // A fresh session asks a related question; the real request carries the fact.
    let second = harness
        .app
        .create_session(&harness.model, "second session")
        .await
        .unwrap();
    harness.server.push(text_response("Fridays.")).await;
    harness.submit(&second, "when do shipments go out?").await;

    let bodies = harness.bodies_containing("when do shipments go out?").await;
    let newest = bodies.last().expect("the second session's request");
    assert!(
        newest.contains("The team ships on Fridays."),
        "the explicit Memory fact is recalled in a new session: {newest}"
    );
    assert!(
        newest.contains("Cross-session memory"),
        "the Memory index is injected even with MindSpace enabled"
    );
}

/// A settled turn with MindSpace enabled runs ONE capture extraction through
/// the Memory pipeline: the fact commits to the Memory store and the same
/// observation is mirrored into MindSpace knowledge governance.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn capture_with_mindspace_enabled_commits_memory_and_mirrors_into_mindspace() {
    let harness = harness().await;
    harness
        .server
        .push(text_response("the fixture uses cargo"))
        .await;
    harness
        .server
        .push(capture_response(observation(
            "The fixture verifies with cargo test.",
        )))
        .await;
    harness
        .submit(&harness.session, "which tool verifies the fixture?")
        .await;
    if let Some(error) = harness.wait_for_memory_capture(&harness.session).await {
        panic!("{error}");
    }

    let workspace = harness.memory_storage().workspace_dir().to_path_buf();
    let inbox = workspace.join("observations/_inbox");
    let notes: Vec<_> = std::fs::read_dir(&inbox)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(notes.len(), 1, "one Memory observation committed");
    assert!(
        std::fs::read_to_string(&notes[0])
            .unwrap()
            .contains("The fixture verifies with cargo test.")
    );

    // MindSpace received the same observation through its own inbox import.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let service = leveler_mindspace::MindSpaceService::open_existing(
            &harness.ms_config,
            Some(&harness.space_id),
        )
        .unwrap();
        let observations = service
            .state()
            .list_observations(&harness.space_id, None)
            .unwrap();
        if observations.len() == 1 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "MindSpace never imported the mirrored observation: {observations:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // Exactly one capture request reached the provider: no second MindSpace
    // capture worker ran its own extraction.
    let capture_requests = harness
        .server
        .request_bodies()
        .await
        .into_iter()
        .filter(|body| body.contains("record_memory_observations"))
        .count();
    assert_eq!(
        capture_requests, 1,
        "the provider saw one capture extraction, not two"
    );
}

/// Forget works while MindSpace is enabled: the Memory fact is invalidated and
/// a later session no longer receives it in its prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forget_with_mindspace_enabled_invalidates_and_is_not_recalled() {
    let harness = harness().await;
    let remembered = harness
        .action(ClientCommand::RememberMemory {
            session_id: harness.session.clone(),
            query_id: None,
            content: "The deployment uses the staging cluster.".into(),
        })
        .await;
    assert!(remembered.ok, "{remembered:?}");

    let global = harness.memory_storage().global_dir().to_path_buf();
    let notes: Vec<_> = std::fs::read_dir(global.join("observations/_inbox"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    let note = notes[0].clone();
    let relative = note
        .strip_prefix(&global)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    let bytes = std::fs::read(&note).unwrap();
    let hash = blake3::hash(&bytes).to_hex().to_string();

    let forgot = harness
        .action(ClientCommand::ForgetMemory {
            session_id: harness.session.clone(),
            query_id: None,
            scope: "global".into(),
            path: relative.clone(),
            content_hash: hash,
        })
        .await;
    assert!(forgot.ok, "forget failed: {forgot:?}");
    assert!(!note.exists(), "the forgotten observation file is gone");

    let second = harness
        .app
        .create_session(&harness.model, "after forget")
        .await
        .unwrap();
    harness.server.push(text_response("unknown")).await;
    harness
        .submit(&second, "which cluster does deployment use?")
        .await;
    let bodies = harness
        .bodies_containing("which cluster does deployment use?")
        .await;
    let newest = bodies.last().expect("the request");
    assert!(
        !newest.contains("The deployment uses the staging cluster."),
        "a forgotten fact must not be recalled: {newest}"
    );
}

/// The model can persist an explicit remember immediately with its typed tool,
/// and can forget a stored fact by its index path; the next session's prompt
/// reflects both actions.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_memory_tools_remember_and_forget_facts() {
    let harness = harness().await;
    harness
        .server
        .push(tool_call_response(
            "call_mem_1",
            "memory_remember",
            serde_json::json!({
                "content": "Reply in Chinese by default.",
                "scope": "global"
            }),
        ))
        .await;
    harness.server.push(text_response("记住了。")).await;
    harness.server.push(noop_capture()).await;
    harness
        .submit(&harness.session, "请记住：以后默认用中文回复。")
        .await;
    if let Some(error) = harness.wait_for_memory_capture(&harness.session).await {
        panic!("{error}");
    }

    let global = harness.memory_storage().global_dir().to_path_buf();
    let notes: Vec<_> = std::fs::read_dir(global.join("observations/_inbox"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(notes.len(), 1, "the tool wrote one Memory observation");
    let note = std::fs::read_to_string(&notes[0]).unwrap();
    assert!(note.contains("Reply in Chinese by default."));
    let relative = notes[0]
        .strip_prefix(&global)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");

    // A new session sees the fact.
    let second = harness
        .app
        .create_session(&harness.model, "recall")
        .await
        .unwrap();
    harness.server.push(text_response("好的。")).await;
    harness.server.push(noop_capture()).await;
    harness
        .submit(&second, "what language should you reply in?")
        .await;
    let bodies = harness
        .bodies_containing("what language should you reply in?")
        .await;
    assert!(
        bodies
            .last()
            .unwrap()
            .contains("Reply in Chinese by default."),
        "the remember tool's fact is recalled in a new session"
    );
    if let Some(error) = harness.wait_for_memory_capture(&second).await {
        panic!("{error}");
    }

    // Now the model forgets it through the typed tool.
    harness
        .server
        .push(tool_call_response(
            "call_mem_2",
            "memory_forget",
            serde_json::json!({
                "scope": "global",
                "path": relative
            }),
        ))
        .await;
    harness.server.push(text_response("已忘记。")).await;
    harness.server.push(noop_capture()).await;
    harness
        .submit(&harness.session, "请忘掉关于默认回复语言的那条记忆。")
        .await;
    if let Some(error) = harness.wait_for_memory_capture(&harness.session).await {
        panic!("{error}");
    }
    assert!(
        !notes[0].exists(),
        "the forget tool invalidated the stored Memory fact"
    );

    let third = harness
        .app
        .create_session(&harness.model, "after tool forget")
        .await
        .unwrap();
    harness.server.push(text_response("English.")).await;
    harness.server.push(noop_capture()).await;
    harness
        .submit(&third, "what language should you reply in?")
        .await;
    let bodies = harness
        .bodies_containing("what language should you reply in?")
        .await;
    assert!(
        !bodies
            .last()
            .unwrap()
            .contains("Reply in Chinese by default."),
        "the forgotten fact must not be recalled"
    );
    let _ = MemoryScope::Global;
}

/// Updating a preference invalidates the old remembered fact before the new
/// one is stored, so only one active preference is recalled later.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_memory_tools_replace_a_preference_without_leaving_both_active() {
    let harness = harness().await;
    harness
        .server
        .push(tool_call_response(
            "call_u1",
            "memory_remember",
            serde_json::json!({
                "content": "Reply in English by default.",
                "scope": "global"
            }),
        ))
        .await;
    harness.server.push(text_response("记住了。")).await;
    harness.server.push(noop_capture()).await;
    harness
        .submit(&harness.session, "请记住：以后默认用英文回复。")
        .await;
    if let Some(error) = harness.wait_for_memory_capture(&harness.session).await {
        panic!("{error}");
    }
    let global = harness.memory_storage().global_dir().to_path_buf();
    let inbox = global.join("observations/_inbox");
    let first: Vec<_> = std::fs::read_dir(&inbox)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(first.len(), 1, "one remembered preference");
    let old_rel = first[0]
        .strip_prefix(&global)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");

    harness
        .server
        .push(tool_call_response(
            "call_u2a",
            "memory_forget",
            serde_json::json!({
                "scope": "global",
                "path": old_rel
            }),
        ))
        .await;
    harness
        .server
        .push(tool_call_response(
            "call_u2b",
            "memory_remember",
            serde_json::json!({
                "content": "Reply in Chinese by default.",
                "scope": "global"
            }),
        ))
        .await;
    harness.server.push(text_response("已更新为中文。")).await;
    harness.server.push(noop_capture()).await;
    harness
        .submit(&harness.session, "更正：以后默认用中文回复，之前那条取消。")
        .await;
    if let Some(error) = harness.wait_for_memory_capture(&harness.session).await {
        panic!("{error}");
    }
    assert!(!first[0].exists(), "the replaced preference is invalidated");
    let second: Vec<_> = std::fs::read_dir(&inbox)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(
        second.len(),
        1,
        "only the new fact stays active: {second:?}"
    );
    assert!(
        std::fs::read_to_string(&second[0])
            .unwrap()
            .contains("Reply in Chinese by default.")
    );

    let later = harness
        .app
        .create_session(&harness.model, "after update")
        .await
        .unwrap();
    harness.server.push(text_response("Chinese.")).await;
    harness.server.push(noop_capture()).await;
    harness
        .submit(&later, "which language should you reply in?")
        .await;
    let bodies = harness
        .bodies_containing("which language should you reply in?")
        .await;
    let newest = bodies.last().expect("the request");
    assert!(
        newest.contains("Reply in Chinese by default."),
        "the new preference is recalled: {newest}"
    );
    assert!(
        !newest.contains("Reply in English by default."),
        "the replaced preference is not recalled: {newest}"
    );
}
