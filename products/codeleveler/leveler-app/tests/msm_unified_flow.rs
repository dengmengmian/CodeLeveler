//! MSM end-to-end flow: MindSpace Vault Markdown is the only long-term memory
//! authority.
//!
//! One sequential test drives the real in-process runtime against a scripted
//! provider: explicit remember (first-write default Space initialization),
//! recall in a new session, model tool remember/forget, capture materializing
//! directly into Vault memory notes (no mirror), external edit reconciliation
//! and the unified memory UI projection.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{
    ClientCommand, InteractiveRuntimeClient, RuntimeEvent, UiMemoryActionResult,
};
use leveler_core::SessionId;
use leveler_execution::PermissionProfile;
use leveler_mindspace::MindSpaceConfig;
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};

#[path = "support/isolated_env.rs"]
mod isolated_env;

fn text_response(content: &str) -> MockResponse {
    let frame = serde_json::json!({
        "choices": [{"delta": {"content": content}, "finish_reason": "stop"}]
    })
    .to_string();
    MockResponse::sse(&[&frame])
}

fn capture_response(statement: &str) -> MockResponse {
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
                            "arguments": serde_json::json!({
                                "outcome": "observations",
                                "observations": [{
                                    "type": "project",
                                    "category": "decisions",
                                    "basis": "stated",
                                    "topic_hint": "Testing",
                                    "statement": statement,
                                    "keywords": ["fixture"],
                                    "aliases": [],
                                    "body": null
                                }]
                            }).to_string()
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

struct Harness {
    _env: &'static isolated_env::IsolatedTestEnv,
    home: PathBuf,
    workspace: PathBuf,
    server: MockServer,
    app: Arc<Application>,
    client: Arc<InProcessRuntimeClient>,
    session: SessionId,
    model: ModelRef,
}

async fn harness() -> Harness {
    let env = isolated_env::IsolatedTestEnv::init_process("msm-unified-flow");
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
auto_dream = false
dream_min_pending = 99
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
    let session = app.create_session(&model, "msm flow").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        PermissionProfile::Assisted,
        false,
    ));
    Harness {
        _env: env,
        home,
        workspace,
        server,
        app,
        client,
        session,
        model,
    }
}

impl Harness {
    fn vault_root(&self) -> PathBuf {
        self.home.join("mindspace/vault")
    }

    fn vault_markdown(&self) -> Vec<(String, String)> {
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
        let mut out = Vec::new();
        walk(&self.vault_root(), &self.vault_root(), &mut out);
        out.sort();
        out
    }

    fn memory_files(&self) -> Vec<(String, String)> {
        self.vault_markdown()
            .into_iter()
            .filter(|(path, _)| path.starts_with("06-Memory/"))
            .collect()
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unified_memory_markdown_flow() {
    let harness = harness().await;

    // 1. Explicit remember on a fresh home initializes the default Space and
    //    writes a Vault Markdown memory note immediately (no approval round).
    let remembered = harness
        .action(ClientCommand::RememberMemory {
            session_id: harness.session.clone(),
            query_id: None,
            content: "默认使用 Rust 写服务。".to_owned(),
        })
        .await;
    assert!(remembered.ok, "remember failed: {remembered:?}");
    let notes = harness.memory_files();
    assert_eq!(notes.len(), 1, "{notes:?}");
    let (path, content) = &notes[0];
    assert!(path.starts_with("06-Memory/Preferences/"), "{path}");
    assert!(content.contains("默认使用 Rust 写服务"), "{content}");
    assert!(content.contains("mkp_type: memory"), "{content}");
    assert!(content.contains("mkp_status: active"), "{content}");
    assert!(content.contains("mkp_trust: user_authored"), "{content}");
    assert_eq!(harness.app.knowledge_backend(), "mindspace");

    // 2. A new session receives the fact in its stable long-term memory block,
    //    and no legacy Cross-session memory index is injected any more.
    let second = harness
        .app
        .create_session(&harness.model, "second session")
        .await
        .unwrap();
    harness.server.clear().await;
    harness.server.push(text_response("Rust.")).await;
    harness.submit(&second, "Rust 还是 Go？").await;
    let bodies = harness.bodies_containing("Rust 还是 Go？").await;
    let newest = bodies.last().expect("the second session's request");
    assert!(
        newest.contains("Long-term memory") && newest.contains("默认使用 Rust 写服务"),
        "the remembered fact is injected as core memory: {newest}"
    );
    assert!(
        !newest.contains("Cross-session memory"),
        "legacy memory index must not be injected: {newest}"
    );

    // 3. The model remembers via the memory_remember tool in project scope.
    harness.server.clear().await;
    harness
        .server
        .push(tool_call_response(
            "call_remember",
            "memory_remember",
            serde_json::json!({
                "content": "这个项目使用 pnpm 而不是 npm。",
                "scope": "project",
                "category": "decisions"
            }),
        ))
        .await;
    harness.server.push(text_response("记住了。")).await;
    harness
        .submit(&harness.session, "记住这个项目用 pnpm。")
        .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if harness.memory_files().iter().any(|(path, content)| {
            path.starts_with("06-Memory/Projects/") && content.contains("pnpm")
        }) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the project memory note never appeared: {:?}",
            harness.memory_files()
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // 4. Capture extracts once and materializes directly into Vault notes for
    //    this project; no MindSpace observation row and no second store exist.
    harness.server.clear().await;
    harness.server.push(text_response("cargo test")).await;
    harness
        .server
        .push(capture_response("The fixture verifies with cargo test."))
        .await;
    harness
        .submit(&harness.session, "which command verifies the fixture?")
        .await;
    let flushed = harness
        .action(ClientCommand::FlushMemory {
            session_id: harness.session.clone(),
            query_id: None,
        })
        .await;
    assert!(flushed.ok, "flush failed: {flushed:?}");
    let notes = harness.memory_files();
    assert!(
        notes.iter().any(|(path, content)| {
            path.starts_with("06-Memory/Projects/") && content.contains("cargo test")
        }),
        "captured observation must be a Vault memory note: {notes:?}"
    );
    let capture_requests = harness
        .server
        .request_bodies()
        .await
        .into_iter()
        .filter(|body| body.contains("record_memory_observations"))
        .count();
    assert_eq!(capture_requests, 1, "exactly one extraction call");

    // 4b. A captured fact is recalled through the trailing unified recall
    //     brief (scope-filtered) and does not enter the stable core prefix.
    let recall_session = harness
        .app
        .create_session(&harness.model, "recall captured")
        .await
        .unwrap();
    harness.server.clear().await;
    harness.server.push(text_response("cargo test")).await;
    harness
        .submit(&recall_session, "which command verifies the fixture?")
        .await;
    let bodies = harness
        .bodies_containing("which command verifies the fixture?")
        .await;
    let newest = bodies.last().expect("recall session request");
    assert!(
        newest.contains("MindSpace memory and knowledge recall")
            && newest.contains("The fixture verifies with cargo test.")
            && newest.contains("scope=project"),
        "captured memory is recalled with its scope: {newest}"
    );

    // 5. Explicit forget via the model tool removes the note and a later
    //    session no longer receives it.
    let project_note = harness
        .memory_files()
        .into_iter()
        .find(|(path, content)| path.starts_with("06-Memory/Projects/") && content.contains("pnpm"))
        .expect("project note");
    harness.server.clear().await;
    harness
        .server
        .push(tool_call_response(
            "call_forget",
            "memory_forget",
            serde_json::json!({"path": project_note.0}),
        ))
        .await;
    harness.server.push(text_response("已忘记。")).await;
    harness
        .submit(&harness.session, "忘记这个项目用 pnpm。")
        .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if !harness
            .memory_files()
            .iter()
            .any(|(path, _)| path == &project_note.0)
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "forget never removed the note"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let third = harness
        .app
        .create_session(&harness.model, "third session")
        .await
        .unwrap();
    harness.server.clear().await;
    harness.server.push(text_response("ok")).await;
    harness.submit(&third, "这个项目用 pnpm 吗？").await;
    let bodies = harness.bodies_containing("这个项目用 pnpm 吗？").await;
    let newest = bodies.last().expect("third session request");
    assert!(
        !newest.contains("这个项目使用 pnpm 而不是 npm"),
        "a forgotten fact must not be recalled: {newest}"
    );

    // 6. External Obsidian-style edit reconciles into recall.
    let (note_path, note_content) = harness.memory_files().into_iter().next().expect("note");
    let edited = note_content.replace("默认使用 Rust 写服务", "默认使用 Go 写服务");
    let absolute = harness.vault_root().join(&note_path);
    std::fs::write(&absolute, edited).unwrap();
    let ms_config = MindSpaceConfig::for_paths(
        harness.home.join("mindspace/vault"),
        harness.home.join("mindspace/state"),
    );
    let service = leveler_mindspace::MindSpaceService::open_existing(&ms_config, None).unwrap();
    service.reconcile().unwrap();
    let fourth = harness
        .app
        .create_session(&harness.model, "fourth session")
        .await
        .unwrap();
    harness.server.clear().await;
    harness.server.push(text_response("Go.")).await;
    harness.submit(&fourth, "默认用什么语言？").await;
    let bodies = harness.bodies_containing("默认用什么语言？").await;
    let newest = bodies.last().expect("fourth session request");
    let edited_node = service.get_node(&note_path).unwrap();
    assert!(
        !newest.contains(&note_path),
        "the old filename leaks the previous fact"
    );
    assert!(
        newest.contains(&edited_node.node_id),
        "missing addressable stable identity"
    );
    assert!(
        newest.contains("默认使用 Go 写服务"),
        "external edit must reach recall: {newest}"
    );

    // 7. The unified memory UI projection lists the Vault notes and reads one
    //    bounded preview with the hash that binds forget.
    let status = harness.app.memory().ui_status(None).await;
    assert!(status.enabled, "{status:?}");
    let global_note = status
        .global
        .files
        .iter()
        .find(|file| file.path == note_path)
        .unwrap_or_else(|| panic!("expected {note_path} in {:?}", status.global.files));
    assert_eq!(global_note.kind, "topic");
    let preview = harness
        .app
        .memory()
        .read_ui_file("global", &note_path)
        .await;
    assert!(preview.error.is_none(), "{preview:?}");
    assert!(preview.content.contains("默认使用 Go 写服务"));
    let forgotten = harness
        .app
        .memory()
        .forget_ui_file("global", &note_path, &preview.content_hash)
        .await;
    assert!(forgotten.ok, "{forgotten:?}");
    assert!(
        !harness
            .memory_files()
            .iter()
            .any(|(path, _)| path == &note_path)
    );
    let _ = &harness.workspace;
}
