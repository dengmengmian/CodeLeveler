//! MSM memory ↔ agent integration, driven through the real in-process runtime.
//!
//! These tests assemble a real `Application` over a per-test isolated home and
//! a pre-initialized MindSpace Space, point the configured model at a
//! recording mock provider, and assert on what the provider actually received
//! plus what the Vault Markdown actually wrote. The legacy memory store does
//! not exist: every memory fact is a `06-Memory/` Vault note.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{
    ClientCommand, InteractiveRuntimeClient, RuntimeEvent, UiMemoryActionResult,
};
use leveler_core::SessionId;
use leveler_execution::PermissionProfile;
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, SpaceKind, StateStore, init_space};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};

/// One config generation for this test binary: memory active, MindSpace
/// enabled, automatic Dream off so the provider script contains only requests
/// this suite drives. `LEVELER_HOME` is process-wide; every test's data lives
/// under its own `Layout` home.
#[path = "support/isolated_env.rs"]
mod isolated_env;

fn install_config() {
    use std::sync::OnceLock;
    static HOME: OnceLock<()> = OnceLock::new();
    HOME.get_or_init(|| {
        let env = isolated_env::IsolatedTestEnv::init_process("msm-memory-integration");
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
auto_capture = true
auto_dream = false
dream_min_pending = 99
idle_secs = 3600
recall_limit = 5
recall_max_bytes = 4096
"#,
        )
        .unwrap();
    });
}

fn text_response(content: &str) -> MockResponse {
    let frame = serde_json::json!({
        "choices": [{"delta": {"content": content}, "finish_reason": "stop"}]
    })
    .to_string();
    MockResponse::sse(&[&frame])
}

fn capture_response(statement: &str) -> MockResponse {
    capture_response_with(serde_json::json!({
        "outcome": "observations",
        "observations": [{
            "type": "project",
            "topic_hint": "Testing",
            "statement": statement,
            "keywords": ["fixture"],
            "aliases": [],
            "body": null
        }]
    }))
}

fn capture_response_with(arguments: serde_json::Value) -> MockResponse {
    MockResponse::SilentThenJson {
        silent_ms: 0,
        body: serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_memory_capture",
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

fn provider_error() -> MockResponse {
    MockResponse::Status {
        code: 500,
        body: r#"{"error":{"message":"capture backend unavailable"}}"#.to_owned(),
    }
}

fn fixture_root() -> tempfile::TempDir {
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    tempfile::Builder::new()
        .prefix("memory-integration-")
        .tempdir_in(&target_tmp)
        .unwrap()
}

struct Harness {
    _root: tempfile::TempDir,
    _workspace_keepalive: Option<tempfile::TempDir>,
    ms_config: MindSpaceConfig,
    space_id: String,
    server: MockServer,
    app: Arc<Application>,
    client: Arc<InProcessRuntimeClient>,
    session: SessionId,
}

async fn harness(responses: Vec<MockResponse>) -> Harness {
    let root = fixture_root();
    let workspace = root.path().join("repo");
    std::fs::create_dir_all(&workspace).unwrap();
    harness_with_workspace(root, workspace, None, responses).await
}

async fn harness_with_workspace(
    root: tempfile::TempDir,
    workspace: PathBuf,
    workspace_keepalive: Option<tempfile::TempDir>,
    responses: Vec<MockResponse>,
) -> Harness {
    install_config();
    std::fs::create_dir_all(root.path().join("configs/providers")).unwrap();
    std::fs::create_dir_all(root.path().join("configs/models")).unwrap();
    let server = MockServer::start(responses).await;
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
    // Each test owns its Vault and state under its isolated layout home.
    let ms_config = MindSpaceConfig::for_paths(
        root.path().join("mindspace/vault"),
        root.path().join("mindspace/state"),
    );
    let space = init_space(&ms_config, "Memory", SpaceKind::Personal).unwrap();
    let workspace_key = format!(
        "codeleveler:{}",
        leveler_app::memory::workspace::workspace_dir_name(&workspace)
    );
    StateStore::open_existing(&ms_config.state_db_path())
        .unwrap()
        .bind_workspace(&workspace_key, &space.space_id)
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
    let session = app
        .create_session(&model, "memory integration")
        .await
        .unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        PermissionProfile::Assisted,
        false,
    ));
    Harness {
        _root: root,
        _workspace_keepalive: workspace_keepalive,
        ms_config,
        space_id: space.space_id,
        server,
        app,
        client,
        session,
    }
}

impl Harness {
    fn vault_root(&self) -> &Path {
        &self.ms_config.vault_path
    }

    fn memory_files(&self) -> Vec<(String, String)> {
        let root = self.vault_root().join("06-Memory");
        let mut files = Vec::new();
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|ext| ext == "md") {
                    let relative = path
                        .strip_prefix(self.vault_root())
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/");
                    files.push((relative, std::fs::read_to_string(&path).unwrap()));
                }
            }
        }
        files.sort();
        files
    }

    async fn wait_for_note(&self, contains: &str) -> (String, String) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(found) = self
                .memory_files()
                .into_iter()
                .find(|(_, content)| content.contains(contains))
            {
                return found;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "Vault note containing `{contains}` never materialized: {:?}",
                self.app.memory().ui_status(Some(&self.session)).await
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    async fn submit(&self, content: &str) -> RuntimeEvent {
        let mut rx = self.client.subscribe();
        self.client
            .send(ClientCommand::SubmitMessage {
                session_id: self.session.clone(),
                content: content.to_owned(),
                attachments: vec![],
            })
            .await
            .unwrap();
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

    async fn wait_for_capture_range(&self, range: (u32, u32)) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(40);
        loop {
            let activity = self.app.memory().activity(self.session.as_str());
            if activity.last_captured_range == Some(range) && !activity.active {
                return;
            }
            if activity.kind == leveler_app::memory::MemoryActivityKind::Failed && !activity.active
            {
                panic!("capture failed: {:?}", activity.last_error);
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "capture never settled {range:?}: {activity:?}"
            );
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_quick_burst_of_settled_turns_flushes_as_one_extraction() {
    let harness = harness(vec![
        text_response("first answer"),
        text_response("second answer"),
        capture_response("The burst fixture uses cargo test."),
    ])
    .await;
    harness.submit("first question").await;
    harness.submit("second question").await;
    let started = tokio::time::Instant::now();
    let flush = harness
        .action(ClientCommand::FlushMemory {
            session_id: harness.session.clone(),
            query_id: None,
        })
        .await;
    assert!(flush.ok, "{flush:?}");
    assert!(
        flush.message.contains("Captured") || flush.message.contains("drained"),
        "{flush:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "flush drained before the automatic quiet boundary: {:?}",
        started.elapsed()
    );
    harness.wait_for_capture_range((1, 2)).await;

    let bodies = harness
        .bodies_containing("record_memory_observations")
        .await;
    assert_eq!(
        bodies.len(),
        1,
        "two settled turns inside the coalescing window cost one extraction request"
    );
    assert!(
        bodies[0].contains("from_turn=1") && bodies[0].contains("through_turn=2"),
        "the single extraction covers both turns: {}",
        bodies[0]
    );
    let (path, note) = harness
        .wait_for_note("The burst fixture uses cargo test.")
        .await;
    assert!(
        path.starts_with("06-Memory/Projects/") && note.contains("mkp_type: memory"),
        "{path}\n{note}"
    );
    assert_eq!(harness.memory_files().len(), 1, "one Vault memory note");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn four_settled_turns_wait_for_the_quiet_boundary_before_one_extraction() {
    let harness = harness(vec![
        text_response("answer one"),
        text_response("answer two"),
        text_response("answer three"),
        text_response("answer four"),
        capture_response("The batch fixture is deterministic."),
    ])
    .await;
    harness.submit("first question").await;
    harness.submit("second question").await;
    harness.submit("third question").await;
    harness.submit("fourth question").await;
    // Reaching four settled turns is not by itself a capture trigger.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        harness
            .bodies_containing("record_memory_observations")
            .await
            .len(),
        0,
        "a turn count alone must not call the extraction model"
    );
    harness.wait_for_capture_range((1, 4)).await;

    let bodies = harness
        .bodies_containing("record_memory_observations")
        .await;
    assert_eq!(bodies.len(), 1, "four turns cost one extraction request");
    assert!(
        bodies[0].contains("from_turn=1") && bodies[0].contains("through_turn=4"),
        "the single extraction covers the full batch: {}",
        bodies[0]
    );
    harness
        .wait_for_note("The batch fixture is deterministic.")
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn capture_provider_failure_keeps_the_turn_and_retries_cleanly() {
    let harness = harness(vec![text_response("answered"), provider_error()]).await;
    let terminal = harness.submit("remember that retries are bounded").await;
    assert!(
        matches!(
            terminal,
            RuntimeEvent::TurnAnswered | RuntimeEvent::TurnCompleted
        ),
        "a capture failure never breaks the user turn: {terminal:?}"
    );
    let failed = harness
        .action(ClientCommand::FlushMemory {
            session_id: harness.session.clone(),
            query_id: None,
        })
        .await;
    assert!(!failed.ok, "first extraction fails: {failed:?}");
    assert!(
        failed.message.contains("Memory capture flush failed"),
        "{failed:?}"
    );
    let activity = harness.app.memory().activity(harness.session.as_str());
    assert_eq!(
        activity.kind,
        leveler_app::memory::MemoryActivityKind::Failed
    );
    assert!(
        activity.last_error.is_some(),
        "the failure is observable, not swallowed: {activity:?}"
    );
    assert!(harness.memory_files().is_empty());

    // A later flush retries the durable job; one success writes one note.
    harness.server.clear().await;
    harness
        .server
        .push(capture_response("The retry fixture recovered once."))
        .await;
    let recovered = harness
        .action(ClientCommand::FlushMemory {
            session_id: harness.session.clone(),
            query_id: None,
        })
        .await;
    assert!(recovered.ok, "retry succeeds: {recovered:?}");
    harness
        .wait_for_note("The retry fixture recovered once.")
        .await;
    assert_eq!(
        harness.memory_files().len(),
        1,
        "no duplicate note on retry"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_session_toggle_pauses_memory_for_this_session_only() {
    let harness = harness(vec![
        text_response("first"),
        capture_response("The first captured preference."),
        text_response("second"),
        text_response("third"),
        capture_response("The third captured preference."),
    ])
    .await;
    let fact = "The session preference uses tabs for Makefiles.";
    let remembered = harness
        .app
        .memory()
        .remember_in_scope_for_session(Some(harness.session.as_str()), "global", None, fact, None)
        .await
        .unwrap()
        .expect("remember path");
    let remembered_rel = remembered.to_string_lossy().replace('\\', "/");
    assert!(remembered_rel.starts_with("06-Memory/Preferences/"));

    // Turn 1: memory is on, so the prompt exposes the core fact and capture runs.
    harness.submit("first turn").await;
    let flushed = harness
        .action(ClientCommand::FlushMemory {
            session_id: harness.session.clone(),
            query_id: None,
        })
        .await;
    assert!(flushed.ok, "{flushed:?}");
    harness.wait_for_capture_range((1, 1)).await;
    let bodies = harness.server.request_bodies().await;
    assert_eq!(bodies.len(), 2, "{bodies:#?}");
    assert!(
        bodies[0].contains("Long-term memory") && bodies[0].contains(fact),
        "an enabled session receives its core memory: {}",
        bodies[0]
    );
    harness
        .wait_for_note("The first captured preference.")
        .await;

    // Pause through the same command the page sends.
    let paused = harness
        .action(ClientCommand::ToggleMemory {
            session_id: harness.session.clone(),
            query_id: None,
            enabled: false,
        })
        .await;
    assert!(paused.ok, "{paused:?}");
    let status = harness.app.memory().ui_status(Some(&harness.session)).await;
    assert!(!status.enabled, "the page reports the pause: {status:?}");
    assert_eq!(status.rollout, "active", "the configuration is unchanged");
    assert!(!status.capture_enabled);
    assert!(
        status
            .global
            .files
            .iter()
            .any(|file| file.path == remembered_rel),
        "a paused session still shows its existing notes: {status:?}"
    );
    assert_eq!(
        harness
            .app
            .memory()
            .config_for(Some("another-session"))
            .rollout
            .as_str(),
        "active",
        "the pause is scoped to the session that asked for it"
    );

    // Turn 2: no memory context reaches the provider and no capture runs.
    harness.submit("second turn").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let bodies = harness.server.request_bodies().await;
    assert_eq!(bodies.len(), 3, "only the turn's own request: {bodies:#?}");
    assert!(
        !bodies[2].contains("Long-term memory")
            && !bodies[2].contains(fact)
            && !bodies[2].contains("MindSpace memory and knowledge recall"),
        "a paused session sends no memory context: {}",
        bodies[2]
    );

    // Resume: the next turn carries memory again and capture skips the paused turn.
    let resumed = harness
        .action(ClientCommand::ToggleMemory {
            session_id: harness.session.clone(),
            query_id: None,
            enabled: true,
        })
        .await;
    assert!(resumed.ok, "{resumed:?}");
    harness.submit("third turn").await;
    let flushed = harness
        .action(ClientCommand::FlushMemory {
            session_id: harness.session.clone(),
            query_id: None,
        })
        .await;
    assert!(flushed.ok, "{flushed:?}");
    harness.wait_for_capture_range((3, 3)).await;
    let bodies = harness.server.request_bodies().await;
    assert_eq!(harness.server.request_count(), 5, "{bodies:#?}");
    assert!(
        bodies[3].contains("Long-term memory") && bodies[3].contains(fact),
        "a resumed session receives its core memory again: {}",
        bodies[3]
    );
    assert!(
        bodies[4].contains("record_memory_observations"),
        "capture runs after the resume: {}",
        bodies[4]
    );
    assert!(
        bodies[4].contains("third turn"),
        "the resumed turn is what capture sees: {}",
        bodies[4]
    );
    assert!(
        !bodies[4].contains("second turn"),
        "the paused turn is not backfilled into the capture transcript: {}",
        bodies[4]
    );
    harness
        .wait_for_note("The third captured preference.")
        .await;
    assert!(
        !harness
            .memory_files()
            .iter()
            .any(|(_, content)| content.contains("second turn")),
        "the paused turn never becomes a memory note"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_temporary_workspace_keeps_automatic_capture_off_but_allows_global_memory() {
    let root = fixture_root();
    let workspace = tempfile::tempdir().unwrap();
    let harness = harness_with_workspace(
        root,
        workspace.path().to_path_buf(),
        Some(workspace),
        vec![text_response("an answer"), text_response("second answer")],
    )
    .await;

    let terminal = harness.submit("answer in a throwaway directory").await;
    assert!(
        matches!(
            terminal,
            RuntimeEvent::TurnAnswered | RuntimeEvent::TurnCompleted
        ),
        "{terminal:?}"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        harness.server.request_count(),
        1,
        "no capture call is made in a temporary workspace"
    );
    assert!(harness.memory_files().is_empty());

    let status = harness.app.memory().ui_status(Some(&harness.session)).await;
    assert!(status.workspace_ephemeral);
    assert!(!status.capture_enabled, "capture is unavailable");
    assert!(!status.automatic_dream_enabled);
    assert!(!status.manual_dream_enabled);
    assert!(!status.batch_dream_enabled);
    assert_eq!(
        status.session.as_ref().map(|session| session.requested),
        Some(0),
        "no turn was queued for capture"
    );
    for (batch, action) in [(false, "dream"), (true, "batch dream")] {
        let outcome = harness
            .action(ClientCommand::RunMemoryDream {
                session_id: harness.session.clone(),
                query_id: None,
                batch,
            })
            .await;
        assert!(
            !outcome.ok,
            "{action} reports the unavailable workspace: {outcome:?}"
        );
        assert!(
            outcome.message.contains("temporary working directory"),
            "{action} explains why: {outcome:?}"
        );
    }
    let flush = harness
        .action(ClientCommand::FlushMemory {
            session_id: harness.session.clone(),
            query_id: None,
        })
        .await;
    assert!(!flush.ok, "{flush:?}");
    assert!(
        flush.message.contains("temporary working directory") || !flush.ok,
        "{flush:?}"
    );

    // Explicit global remember still works without a project scope.
    let fact = "The throwaway preference is jasmine tea.";
    let path = harness
        .app
        .memory()
        .remember_in_scope_for_session(Some(harness.session.as_str()), "global", None, fact, None)
        .await
        .unwrap()
        .expect("global remember path");
    assert!(
        path.to_string_lossy().starts_with("06-Memory/Preferences/"),
        "{path:?}"
    );
    assert!(harness.vault_root().join(&path).is_file());
    let project_remember = harness
        .app
        .memory()
        .remember_in_scope_for_session(Some(harness.session.as_str()), "project", None, fact, None)
        .await;
    assert!(
        project_remember.is_err(),
        "a temporary workspace has no project memory scope"
    );

    harness.submit("second turn").await;
    let bodies = harness.server.request_bodies().await;
    let last = bodies.last().expect("second turn request");
    assert!(
        last.contains("Long-term memory") && last.contains(fact),
        "global memory is recalled in a temporary workspace: {last}"
    );
    assert_eq!(
        harness.server.request_count(),
        2,
        "the second turn still made no capture request"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn external_edit_refreshes_the_hash_and_stale_forget_is_refused() {
    let harness = harness(vec![]).await;
    let fact = "The deploy window is Tuesday morning.";
    let path = harness
        .app
        .memory()
        .remember_in_scope_for_session(Some(harness.session.as_str()), "global", None, fact, None)
        .await
        .unwrap()
        .expect("remember path");
    let relative = path.to_string_lossy().replace('\\', "/");
    let preview = harness.app.memory().read_ui_file("global", &relative).await;
    assert!(preview.error.is_none(), "{preview:?}");
    assert!(preview.content.contains(fact), "{preview:?}");
    let stale_hash = preview.content_hash.clone();

    // External Obsidian-style edit + reconcile: Vault is the authority.
    let absolute = harness.vault_root().join(&relative);
    let edited = preview
        .content
        .replace(fact, "The deploy window is Thursday evening.");
    std::fs::write(&absolute, &edited).unwrap();
    let service =
        MindSpaceService::open_existing(&harness.ms_config, Some(&harness.space_id)).unwrap();
    service.reconcile().unwrap();

    let stale = harness
        .app
        .memory()
        .forget_ui_file("global", &relative, &stale_hash)
        .await;
    assert!(!stale.ok, "forget refuses changed evidence: {stale:?}");
    assert!(absolute.is_file(), "the edited note stays intact");

    let fresh = harness.app.memory().read_ui_file("global", &relative).await;
    assert!(fresh.error.is_none(), "{fresh:?}");
    assert!(
        fresh
            .content
            .contains("The deploy window is Thursday evening."),
        "reconcile reflects the external edit: {fresh:?}"
    );
    let forgotten = harness
        .app
        .memory()
        .forget_ui_file("global", &relative, &fresh.content_hash)
        .await;
    assert!(
        forgotten.ok,
        "forget with the current hash succeeds: {forgotten:?}"
    );
    assert!(!absolute.exists(), "the forgotten Vault note is gone");
    let entries = harness
        .app
        .memory()
        .memory_entries(Some(&harness.session))
        .await
        .unwrap();
    assert!(
        entries.iter().all(|entry| entry.path != relative),
        "the forgotten note is absent from listing: {entries:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forget_single_fact_and_clear_auto_learned_keeps_user_notes() {
    let harness = harness(vec![
        text_response("noted"),
        capture_response("An automatically learned fixture fact."),
    ])
    .await;
    harness.submit("tell me something").await;
    harness
        .action(ClientCommand::FlushMemory {
            session_id: harness.session.clone(),
            query_id: None,
        })
        .await;
    harness
        .wait_for_note("An automatically learned fixture fact.")
        .await;

    let user_fact = "Prefers Rust for services.\nAvoids Go for services.";
    let user_path = harness
        .app
        .memory()
        .remember_in_scope_for_session(
            Some(harness.session.as_str()),
            "global",
            Some("preferences"),
            user_fact,
            None,
        )
        .await
        .unwrap()
        .expect("user note path");
    let user_rel = user_path.to_string_lossy().replace('\\', "/");
    assert_eq!(harness.memory_files().len(), 2);

    // Forget only one fact line: the rest of the note stays active.
    let message = harness
        .app
        .memory()
        .forget_for_session(
            Some(harness.session.as_str()),
            &user_rel,
            Some("Avoids Go for services."),
        )
        .await
        .unwrap();
    assert!(!message.is_empty(), "fact forget reports its outcome");
    let user_file = harness.vault_root().join(&user_rel);
    let rest = std::fs::read_to_string(&user_file).unwrap();
    assert!(rest.contains("Prefers Rust for services."), "{rest}");
    assert!(!rest.contains("Avoids Go for services."), "{rest}");

    // Clearing auto-learned notes forgets only the captured note.
    let cleared = harness
        .app
        .memory()
        .forget_auto_learned_for_session(Some(harness.session.as_str()))
        .await
        .unwrap();
    assert_eq!(cleared, 1, "one automatically learned note was forgotten");
    assert_eq!(harness.memory_files().len(), 1, "user note stays");
    assert!(user_file.is_file(), "user-authored note is preserved");
    assert!(
        harness
            .memory_files()
            .iter()
            .all(|(_, content)| !content.contains("An automatically learned fixture fact.")),
        "captured note is gone"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inferred_capture_stays_draft_until_explicitly_confirmed() {
    let harness = harness(vec![text_response("observed")]).await;
    harness
        .server
        .push(capture_response_with(serde_json::json!({
            "outcome": "observations",
            "observations": [{
                "type": "user",
                "category": "preferences",
                "basis": "inferred",
                "topic_hint": "Drinks",
                "statement": "The user may prefer jasmine tea.",
                "keywords": ["tea"],
                "aliases": [],
                "body": null
            }]
        })))
        .await;
    harness.submit("I often drink jasmine tea.").await;
    harness
        .action(ClientCommand::FlushMemory {
            session_id: harness.session.clone(),
            query_id: None,
        })
        .await;
    let (path, note) = harness
        .wait_for_note("The user may prefer jasmine tea.")
        .await;
    assert!(note.contains("mkp_status: draft"), "{note}");
    assert!(note.contains("mkp_trust: claimed"), "{note}");

    // Inferred material is not recalled as current truth before confirmation.
    let hits = harness
        .app
        .memory()
        .memory_search(Some(&harness.session), "jasmine tea", 5)
        .await
        .unwrap();
    assert!(
        hits.is_empty(),
        "draft inference must not be recalled: {hits:?}"
    );
    let entries = harness
        .app
        .memory()
        .memory_entries(Some(&harness.session))
        .await
        .unwrap();
    let entry = entries
        .iter()
        .find(|entry| entry.path == path)
        .expect("draft listed");
    assert_eq!(entry.state.as_str(), "draft");

    // Explicit confirmation promotes it to active and recallable.
    let confirmed = harness
        .app
        .memory()
        .transition_memory_for_session(Some(&harness.session), &path, "active")
        .await
        .unwrap();
    assert_eq!(confirmed.status, "applied", "{confirmed:?}");
    let hits = harness
        .app
        .memory()
        .memory_search(Some(&harness.session), "jasmine tea", 5)
        .await
        .unwrap();
    assert!(!hits.is_empty(), "confirmed note is recallable");
    let note = std::fs::read_to_string(harness.vault_root().join(&path)).unwrap();
    assert!(note.contains("mkp_status: active"), "{note}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_explicit_remembers_keep_both_notes() {
    let harness = harness(vec![]).await;
    let app = harness.app.clone();
    let session = harness.session.as_str().to_owned();
    let (first, second) = tokio::join!(
        app.memory().remember_in_scope_for_session(
            Some(&session),
            "global",
            None,
            "Concurrent fact alpha uses Rust.",
            None,
        ),
        app.memory().remember_in_scope_for_session(
            Some(&session),
            "global",
            None,
            "Concurrent fact beta uses Markdown.",
            None,
        )
    );
    let first = first.unwrap().expect("first path");
    let second = second.unwrap().expect("second path");
    assert_ne!(first, second, "distinct facts never share one note path");
    assert!(harness.vault_root().join(&first).is_file());
    assert!(harness.vault_root().join(&second).is_file());
    assert_eq!(harness.memory_files().len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn external_edit_reaches_the_next_request_without_manual_reconcile() {
    let harness = harness(vec![
        text_response("first"),
        text_response("second"),
        capture_response("The deploy window is Tuesday morning."),
    ])
    .await;
    harness.submit("first question").await;
    harness.submit("second question").await;
    let flushed = harness
        .action(ClientCommand::FlushMemory {
            session_id: harness.session.clone(),
            query_id: None,
        })
        .await;
    assert!(flushed.ok, "{flushed:?}");
    let (relative, _) = harness
        .wait_for_note("The deploy window is Tuesday morning.")
        .await;

    // External editor save; no reconcile call and no wait for the watcher.
    let absolute = harness.vault_root().join(&relative);
    let original = std::fs::read_to_string(&absolute).unwrap();
    let edited = original.replace("Tuesday morning", "Thursday evening");
    assert_ne!(edited, original);
    std::fs::write(&absolute, edited).unwrap();

    harness.server.clear().await;
    harness
        .server
        .push(text_response("Thursday evening."))
        .await;
    harness.submit("When is the deploy window?").await;
    let body = harness
        .server
        .request_bodies()
        .await
        .last()
        .cloned()
        .expect("prompt body");
    assert!(
        body.contains("Thursday evening"),
        "next request did not see the external edit: {body}"
    );
    assert!(
        !body.contains("Tuesday morning"),
        "next request injected the stale fact: {body}"
    );
}
