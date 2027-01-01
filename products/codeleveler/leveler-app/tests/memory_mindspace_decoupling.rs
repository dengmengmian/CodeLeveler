//! MSM: MindSpace Vault Markdown is the single long-term memory authority.
//!
//! Explicit remember, capture and model memory tools write real `06-Memory/`
//! Markdown notes directly. There is no second fact store, no mirror into
//! knowledge observations, and no separate knowledge-approval round for a
//! memory fact.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_core::SessionId;
use leveler_execution::PermissionProfile;
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, SpaceKind, StateStore, init_space};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};

#[path = "support/isolated_env.rs"]
mod isolated_env;

fn install_config() {
    use std::sync::OnceLock;
    static HOME: OnceLock<()> = OnceLock::new();
    HOME.get_or_init(|| {
        let env = isolated_env::IsolatedTestEnv::init_process("msm-memory-decoupling");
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

fn capture_response(statement: &str) -> MockResponse {
    let arguments = serde_json::json!({
        "outcome": "observations",
        "observations": [{
            "type": "project",
            "topic_hint": "Testing",
            "statement": statement,
            "keywords": ["fixture"],
            "aliases": [],
            "body": null
        }]
    });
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
            }]
        })
        .to_string(),
    }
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
    ms_config: MindSpaceConfig,
    space_id: String,
    server: MockServer,
    app: Arc<Application>,
    client: Arc<InProcessRuntimeClient>,
    session: SessionId,
    model: ModelRef,
}

async fn harness(responses: Vec<MockResponse>) -> Harness {
    install_config();
    let root = fixture_root();
    let workspace = root.path().join("repo");
    std::fs::create_dir_all(&workspace).unwrap();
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
    let ms_config = MindSpaceConfig::for_paths(
        root.path().join("mindspace/vault"),
        root.path().join("mindspace/state"),
    );
    let space = init_space(&ms_config, "Decoupling", SpaceKind::Personal).unwrap();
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
    let session = app.create_session(&model, "decoupling").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        PermissionProfile::Assisted,
        false,
    ));
    Harness {
        root,
        ms_config,
        space_id: space.space_id,
        server,
        app,
        client,
        session,
        model,
    }
}

impl Harness {
    fn memory_files(&self) -> Vec<(String, String)> {
        let root = self.ms_config.vault_path.join("06-Memory");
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
                        .strip_prefix(&self.ms_config.vault_path)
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
                "Vault note containing `{contains}` never appeared: {:?}",
                self.memory_files()
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    async fn submit(&self, session: &SessionId, content: &str) {
        let mut rx = self.client.subscribe();
        self.client
            .send(ClientCommand::SubmitMessage {
                session_id: session.clone(),
                content: content.to_owned(),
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
                | Ok(Ok(RuntimeEvent::TurnCompletedWithWarnings { .. })) => return,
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
}

/// Explicit remember writes real Vault Markdown directly (no approval round,
/// no legacy store) and a fresh session receives it as core memory.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_remember_writes_vault_markdown_and_recalls_in_a_new_session() {
    let harness = harness(vec![text_response("Fridays.")]).await;
    let fact = "The team ships on Fridays.";
    let path = harness
        .app
        .memory()
        .remember_in_scope_for_session(Some(harness.session.as_str()), "global", None, fact, None)
        .await
        .unwrap()
        .expect("remember path");
    let relative = path.to_string_lossy().replace('\\', "/");
    assert!(relative.starts_with("06-Memory/Preferences/"), "{relative}");
    let vault_note = harness.ms_config.vault_path.join(&relative);
    let text = std::fs::read_to_string(&vault_note).unwrap();
    assert!(text.contains("mkp_type: memory"), "{text}");
    assert!(text.contains("mkp_status: active"), "{text}");
    assert!(text.contains("mkp_trust: user_authored"), "{text}");
    assert!(text.contains(fact), "{text}");
    assert!(
        !harness.root.path().join("memory").exists(),
        "no legacy hidden memory store exists"
    );

    let second = harness
        .app
        .create_session(&harness.model, "second session")
        .await
        .unwrap();
    harness.submit(&second, "when do shipments go out?").await;
    let bodies = harness.server.request_bodies().await;
    let newest = bodies.last().expect("second session request");
    assert!(
        newest.contains("Long-term memory") && newest.contains(fact),
        "explicit memory is recalled as core memory: {newest}"
    );
    assert!(
        !newest.contains("Cross-session memory"),
        "legacy memory index is never injected: {newest}"
    );
}

/// A settled turn runs exactly one extraction and writes one Vault note; the
/// MindSpace observation table stays empty (no mirror, no second authority).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn capture_writes_one_vault_note_and_never_mirrors_into_observations() {
    let harness = harness(vec![
        text_response("the fixture uses cargo"),
        capture_response("The fixture verifies with cargo test."),
    ])
    .await;
    harness
        .submit(&harness.session, "which tool verifies the fixture?")
        .await;
    harness.flush().await;
    let (path, note) = harness
        .wait_for_note("The fixture verifies with cargo test.")
        .await;
    assert!(
        path.starts_with("06-Memory/Projects/") && note.contains("mkp_type: memory"),
        "{path}\n{note}"
    );

    let capture_requests = harness
        .server
        .request_bodies()
        .await
        .into_iter()
        .filter(|body| body.contains("record_memory_observations"))
        .count();
    assert_eq!(capture_requests, 1, "exactly one extraction request");

    let service =
        MindSpaceService::open_existing(&harness.ms_config, Some(&harness.space_id)).unwrap();
    let observations = service
        .state()
        .list_observations(&harness.space_id, None)
        .unwrap();
    assert!(
        observations.is_empty(),
        "capture materializes Vault notes directly; no duplicate observation mirror: {observations:?}"
    );
    let pending: Vec<_> = service
        .state()
        .list_proposals(&harness.space_id, None)
        .unwrap()
        .into_iter()
        .filter(|proposal| proposal.state == leveler_mindspace::model::ProposalState::Pending)
        .collect();
    assert!(
        pending.is_empty(),
        "an explicit/captured memory fact is committed directly, never left pending approval: {pending:?}"
    );
    assert!(!harness.root.path().join("memory").exists());
}

/// Model tools remember, supersede and forget real notes; only the active
/// preference reaches a later session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_memory_tools_replace_a_preference_without_leaving_both_active() {
    let harness = harness(vec![
        tool_call_response(
            "call_remember_1",
            "memory_remember",
            serde_json::json!({
                "content": "Reply in English by default.",
                "scope": "global"
            }),
        ),
        text_response("记住了。"),
    ])
    .await;
    harness
        .submit(&harness.session, "请记住：以后默认用英文回复。")
        .await;
    let (old_path, _) = harness.wait_for_note("Reply in English by default.").await;

    // Correct the preference through the typed tool with explicit supersedes.
    harness.server.clear().await;
    harness
        .server
        .push(tool_call_response(
            "call_remember_2",
            "memory_remember",
            serde_json::json!({
                "content": "Reply in Chinese by default.",
                "scope": "global",
                "supersedes": old_path
            }),
        ))
        .await;
    harness.server.push(text_response("已更新为中文。")).await;
    harness
        .submit(&harness.session, "更正：以后默认用中文回复。")
        .await;
    harness.wait_for_note("Reply in Chinese by default.").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let files = harness.memory_files();
        let old = files
            .iter()
            .find(|(path, _)| path == &old_path)
            .map(|(_, content)| content.clone())
            .unwrap();
        if old.contains("mkp_status: superseded") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "old preference was not superseded: {old}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // A fresh session sees only the corrected preference.
    harness.server.clear().await;
    harness.server.push(text_response("Chinese.")).await;
    let later = harness
        .app
        .create_session(&harness.model, "after update")
        .await
        .unwrap();
    harness
        .submit(&later, "which language should you reply in?")
        .await;
    let bodies = harness.server.request_bodies().await;
    let newest = bodies.last().expect("later request");
    assert!(
        newest.contains("Reply in Chinese by default."),
        "the active preference is recalled: {newest}"
    );
    assert!(
        !newest.contains("Reply in English by default."),
        "the superseded preference is never recalled as current: {newest}"
    );

    // Forgetting the active note removes it from recall.
    let (new_path, _) = harness.wait_for_note("Reply in Chinese by default.").await;
    harness.server.clear().await;
    harness
        .server
        .push(tool_call_response(
            "call_forget",
            "memory_forget",
            serde_json::json!({ "path": new_path }),
        ))
        .await;
    harness.server.push(text_response("已忘记。")).await;
    harness
        .submit(&harness.session, "请忘掉关于默认回复语言的那条记忆。")
        .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if harness
            .memory_files()
            .iter()
            .all(|(path, _)| path != &new_path)
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "forget tool did not remove the note"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    harness.server.clear().await;
    harness.server.push(text_response("unknown")).await;
    let third = harness
        .app
        .create_session(&harness.model, "after forget")
        .await
        .unwrap();
    harness
        .submit(&third, "which language should you reply in?")
        .await;
    let bodies = harness.server.request_bodies().await;
    let newest = bodies.last().expect("third request");
    assert!(
        !newest.contains("Reply in Chinese by default.")
            && !newest.contains("Reply in English by default."),
        "a forgotten preference is not recalled: {newest}"
    );
}

/// Superseding a fact keeps the old note as history; a routine forget call
/// without an explicit history-erase request must not destroy it. Explicit
/// history erase still works when the user asks for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn supersede_keeps_history_and_blocks_accidental_forget_until_explicit_erase() {
    let harness = harness(vec![]).await;
    let old = harness
        .app
        .memory()
        .remember_outcome_in_scope_for_session(
            Some(harness.session.as_str()),
            "global",
            Some("profile"),
            "User lives in Hazelvale.",
            None,
        )
        .await
        .unwrap()
        .expect("old note");
    let old_path = old.path.clone();

    harness
        .server
        .push(tool_call_response(
            "call_update",
            "memory_remember",
            serde_json::json!({
                "content": "User lives in Mallowbrook.",
                "scope": "global",
                "category": "profile",
                "supersedes": old_path
            }),
        ))
        .await;
    // A model that tries to "clean up" by forgetting the replaced note without
    // a user request must be refused by the Host.
    harness
        .server
        .push(tool_call_response(
            "call_accidental_forget",
            "memory_forget",
            serde_json::json!({ "path": old_path }),
        ))
        .await;
    harness.server.push(text_response("Updated.")).await;
    harness
        .submit(&harness.session, "I moved to Mallowbrook.")
        .await;

    let files = harness.memory_files();
    let old_note = files
        .iter()
        .find(|(path, _)| path == &old_path)
        .expect("the previous note remains as superseded history");
    assert!(
        old_note.1.contains("mkp_status: superseded"),
        "{}",
        old_note.1
    );
    let new_note = files
        .iter()
        .find(|(_, content)| content.contains("User lives in Mallowbrook."))
        .expect("new current fact");
    assert!(new_note.1.contains("mkp_status: active"), "{}", new_note.1);
    assert_ne!(new_note.0, old_path);

    // Ordinary recall/search sees only the current fact; explicit history
    // search sees the superseded note labelled with its status.
    let active = harness
        .app
        .memory()
        .memory_search(Some(&harness.session), "Hazelvale", 5)
        .await
        .unwrap();
    assert!(
        active.is_empty(),
        "superseded history is not current: {active:?}"
    );
    let history = harness
        .app
        .memory()
        .memory_search_with_history(Some(&harness.session), "Hazelvale", 5, true)
        .await
        .unwrap();
    assert!(
        history
            .iter()
            .any(|hit| hit.path == old_path && hit.status == "superseded"),
        "explicit history search returns the superseded note: {history:?}"
    );

    // Explicit user request to erase the historical fact is allowed through
    // the typed confirmation and is tombstoned afterwards.
    harness.server.clear().await;
    harness
        .server
        .push(tool_call_response(
            "call_erase_history",
            "memory_forget",
            serde_json::json!({ "path": old_path, "erase_history": true }),
        ))
        .await;
    harness.server.push(text_response("Forgotten.")).await;
    harness
        .submit(&harness.session, "Forget my previous address for good.")
        .await;
    assert!(
        harness
            .memory_files()
            .iter()
            .all(|(path, _)| path != &old_path),
        "explicit history erase removes the old note: {:?}",
        harness.memory_files()
    );
    let history = harness
        .app
        .memory()
        .memory_search_with_history(Some(&harness.session), "Hazelvale", 5, true)
        .await
        .unwrap();
    assert!(
        history.iter().all(|hit| hit.path != old_path),
        "a forgotten note never returns even in history search: {history:?}"
    );
}
