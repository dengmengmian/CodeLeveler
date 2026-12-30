//! MSM-R7: incremental memory Dream consolidates new memory notes through the
//! commit authority, makes no model request without new content, and never
//! rewrites user-authored memory.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_core::SessionId;
use leveler_execution::PermissionProfile;
use leveler_mindspace::memory::derive_memory_stem;
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};

fn text_response(content: &str) -> MockResponse {
    let frame = serde_json::json!({
        "choices": [{"delta": {"content": content}, "finish_reason": "stop"}]
    })
    .to_string();
    MockResponse::sse(&[&frame])
}

fn capture_response(observations: serde_json::Value) -> MockResponse {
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
                                "observations": observations
                            }).to_string()
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": { "prompt_tokens": 100, "completion_tokens": 20 }
        })
        .to_string(),
    }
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

struct Harness {
    _root: tempfile::TempDir,
    home: PathBuf,
    workspace: PathBuf,
    server: MockServer,
    client: Arc<InProcessRuntimeClient>,
    session: SessionId,
}

async fn harness() -> Harness {
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    let root = tempfile::Builder::new()
        .prefix("msm-memory-dream-")
        .tempdir_in(&target_tmp)
        .unwrap();
    let home = root.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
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
    unsafe {
        std::env::set_var("LEVELER_HOME", &home);
    }
    let workspace = root.path().join("workspace");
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
    let session = app.create_session(&model, "msm dream").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        PermissionProfile::Assisted,
        false,
    ));
    Harness {
        _root: root,
        home,
        workspace,
        server,
        client,
        session,
    }
}

impl Harness {
    fn vault_root(&self) -> PathBuf {
        self.home.join("mindspace/vault")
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
        let mut out = Vec::new();
        walk(&self.vault_root(), &self.vault_root(), &mut out);
        out.retain(|(path, _)| path.starts_with("06-Memory/"));
        out.sort();
        out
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

    async fn flush(&self) {
        let mut rx = self.client.subscribe();
        self.client
            .send(ClientCommand::FlushMemory {
                session_id: self.session.clone(),
                query_id: None,
            })
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, rx.recv()).await {
                Ok(Ok(RuntimeEvent::MemoryActionFinished { result, .. })) => {
                    assert!(result.ok, "flush failed: {result:?}");
                    return;
                }
                Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {}
                Ok(Err(_)) => panic!("stream closed"),
                Err(_) => panic!("flush never finished"),
            }
        }
    }

    async fn request_count(&self) -> usize {
        self.server.request_bodies().await.len()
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
async fn memory_dream_merges_new_notes_once_and_skips_without_new_content() {
    let harness = harness().await;
    let project_key = leveler_app::memory::workspace::workspace_dir_name(&harness.workspace);

    // 0. A user-authored explicit memory must never be touched by Dream.
    let remembered = {
        let mut rx = harness.client.subscribe();
        harness
            .client
            .send(ClientCommand::RememberMemory {
                session_id: harness.session.clone(),
                query_id: None,
                content: "User-authored core preference keep me intact.".to_owned(),
            })
            .await
            .unwrap();
        loop {
            match rx.recv().await.unwrap() {
                RuntimeEvent::MemoryActionFinished { result, .. } => {
                    assert!(result.ok, "{result:?}");
                    break result;
                }
                _ => continue,
            }
        }
    };
    let _ = remembered;
    let user_note = harness
        .memory_files()
        .into_iter()
        .find(|(_, content)| content.contains("keep me intact"))
        .expect("user note")
        .0;

    // 1. Two captures in one range become two candidate notes (min_pending=1
    //    makes the batch due immediately after capture).
    let statement_a = "The fixture builds with cargo build.";
    let statement_b = "The fixture formats with cargo fmt.";
    let stem_a = derive_memory_stem(statement_a);
    let stem_b = derive_memory_stem(statement_b);
    let path_a = format!("06-Memory/Projects/{project_key}/Decisions/{stem_a}.md");
    let path_b = format!("06-Memory/Projects/{project_key}/Preferences/{stem_b}.md");

    harness.server.clear().await;
    harness.server.push(text_response("build commands")).await;
    harness.submit(&harness.session, "how do I build?").await;
    harness.server.clear().await;
    harness.server.push(text_response("format commands")).await;
    harness.submit(&harness.session, "how do I format?").await;

    harness.server.clear().await;
    harness
        .server
        .push(capture_response(serde_json::json!([
            {
                "type": "project",
                "category": "decisions",
                "basis": "stated",
                "topic_hint": "Build",
                "statement": statement_a,
                "keywords": ["build"],
                "aliases": [],
                "body": null
            },
            {
                "type": "project",
                "category": "preferences",
                "basis": "stated",
                "topic_hint": "Format",
                "statement": statement_b,
                "keywords": ["format"],
                "aliases": [],
                "body": null
            }
        ])))
        .await;
    harness
        .server
        .push(dream_response(serde_json::json!([
            {
                "op": "merge",
                "paths": [path_a, path_b],
                "title": "Fixture build and format commands",
                "category": "decisions",
                "body": "- The fixture builds with cargo build.\n- The fixture formats with cargo fmt."
            }
        ])))
        .await;
    // Another Host holds the persisted Dream lease: the background follow-up
    // after capture must skip without spending a model call.
    let lease_state = leveler_mindspace::StateStore::open_existing(
        &harness.home.join("mindspace/state/state.sqlite"),
    )
    .unwrap();
    let space_id = lease_state.list_spaces().unwrap()[0].space_id.clone();
    let lease_key = format!("memory-dream:{space_id}");
    let other_host = lease_state
        .acquire_scope_lease(
            &lease_key,
            "other-host",
            leveler_core::now().timestamp(),
            Duration::from_secs(300),
        )
        .unwrap();
    harness.flush().await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let while_leased = harness
        .server
        .request_bodies()
        .await
        .iter()
        .filter(|body| body.contains("record_memory_consolidations"))
        .count();
    assert_eq!(while_leased, 0, "a held cross-Host lease blocks Dream");
    assert!(
        harness
            .memory_files()
            .iter()
            .any(|(path, _)| path == &path_a),
        "capture notes materialized while Dream was blocked"
    );
    lease_state
        .release_scope_lease(&lease_key, &other_host.owner, other_host.generation)
        .unwrap();
    // After the other Host releases, the manual pass consolidates the cursor.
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
    let deadline_run = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline_run.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::MemoryActionFinished { result, .. })) => {
                assert!(result.ok, "manual Dream after lease release: {result:?}");
                break;
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("manual Dream did not settle: {other:?}"),
        }
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let files = harness.memory_files();
        let merged_ready = files
            .iter()
            .any(|(_, content)| content.contains("Fixture build and format commands"));
        let sources_superseded = [&path_a, &path_b].iter().all(|path| {
            files.iter().any(|(other, content)| {
                other == *path && content.contains("mkp_status: superseded")
            })
        });
        if merged_ready && sources_superseded {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "Dream merge never completed: {:?}",
            harness
                .memory_files()
                .iter()
                .map(|n| &n.0)
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let bodies_before_check = harness.server.request_bodies().await;
    let debug_summary: Vec<(bool, bool)> = bodies_before_check
        .iter()
        .map(|b| {
            (
                b.contains("record_memory_consolidations"),
                b.contains("Fixture build and format commands"),
            )
        })
        .collect();
    let notes = harness.memory_files();
    let merged = notes
        .iter()
        .find(|(_, content)| content.contains("Fixture build and format commands"))
        .unwrap_or_else(|| {
            panic!(
                "merged note missing: {:?} bodies={:?}",
                notes.iter().map(|n| &n.0).collect::<Vec<_>>(),
                debug_summary
            )
        });
    assert!(merged.1.contains("cargo build") && merged.1.contains("cargo fmt"));
    assert!(merged.1.contains("mkp_status: active"), "{}", merged.1);
    assert!(
        merged.1.contains("mkp_trust: evidence_backed"),
        "{}",
        merged.1
    );
    assert!(
        merged
            .0
            .starts_with(&format!("06-Memory/Projects/{project_key}/Decisions/")),
        "{}",
        merged.0
    );
    for source in [&path_a, &path_b] {
        let (_, content) = notes
            .iter()
            .find(|(path, _)| path == source)
            .unwrap_or_else(|| panic!("source note {source} missing"));
        assert!(
            content.contains("mkp_status: superseded"),
            "source {source} must be superseded: {content}"
        );
    }
    // The Dream payload carried the captured notes, never the user-authored one.
    let dream_bodies: Vec<String> = harness
        .server
        .request_bodies()
        .await
        .into_iter()
        .filter(|body| body.contains("record_memory_consolidations"))
        .collect();
    assert_eq!(dream_bodies.len(), 1, "one Dream model call");
    assert!(
        dream_bodies[0].contains(&path_a) && dream_bodies[0].contains(&path_b),
        "Dream received the new notes"
    );
    assert!(
        !dream_bodies[0].contains(&user_note),
        "user-authored notes stay out of automatic Dream"
    );

    // 2. Without new content no further Dream model request is made: the
    //    cursor already covers every processed note.
    let before = harness.request_count().await;
    let noop = capture_response(serde_json::json!([]));
    harness.server.clear().await;
    harness.server.push(noop).await;
    harness
        .server
        .push(dream_response(serde_json::json!([])))
        .await;
    // An empty queue drain produces nothing and calls neither extraction nor Dream.
    harness.flush().await;
    assert_eq!(
        harness.request_count().await,
        before,
        "no new content must not trigger extraction or Dream"
    );
}
