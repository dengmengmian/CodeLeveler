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

#[path = "support/isolated_env.rs"]
mod isolated_env;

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
    _env: &'static isolated_env::IsolatedTestEnv,
    home: PathBuf,
    workspace: PathBuf,
    server: MockServer,
    client: Arc<InProcessRuntimeClient>,
    session: SessionId,
}

async fn harness() -> Harness {
    let env = isolated_env::IsolatedTestEnv::init_process("msm-memory-dream");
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
    let session = app.create_session(&model, "msm dream").await.unwrap();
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
async fn memory_dream_promote_creates_a_reviewable_knowledge_proposal_and_archives_on_accept() {
    use leveler_mindspace::model::{DecisionAction, NodeStatus, ProposalKind, ProposalState};

    let harness = harness().await;
    let project_key = leveler_app::memory::workspace::workspace_dir_name(&harness.workspace);
    let statement = "The fixture builds with cargo build.";
    let stem = derive_memory_stem(statement);
    let path_a = format!("06-Memory/Projects/{project_key}/Decisions/{stem}.md");

    harness.server.clear().await;
    harness.server.push(text_response("build")).await;
    harness.submit(&harness.session, "how do I build?").await;

    // Hold the Dream lease so capture materializes the note without an
    // automatic Dream pass consuming the scripted promote response. The
    // settled turn initializes MindSpace's state database first.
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

    harness.server.clear().await;
    harness
        .server
        .push(capture_response(serde_json::json!([{
            "type": "project",
            "category": "decisions",
            "basis": "stated",
            "topic_hint": "Build",
            "statement": statement,
            "keywords": ["build"],
            "aliases": [],
            "body": null
        }])))
        .await;
    harness.flush().await;
    assert!(
        harness
            .memory_files()
            .iter()
            .any(|(path, _)| path == &path_a)
    );
    lease_state
        .release_scope_lease(&lease_key, &other_host.owner, other_host.generation)
        .unwrap();

    // Dream suggests a knowledge promotion; only a pending proposal appears.
    harness.server.clear().await;
    harness
        .server
        .push(dream_response(serde_json::json!([{
            "op": "promote",
            "paths": [path_a],
            "title": "Fixture Build Knowledge",
            "body": "- The fixture builds with cargo build."
        }])))
        .await;
    let query_id = leveler_client_protocol::CommandId::generate();
    let mut rx = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::RunMemoryDream {
            session_id: harness.session.clone(),
            query_id: Some(query_id),
            batch: false,
        })
        .await
        .unwrap();
    let deadline_run = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline_run.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::MemoryActionFinished { result, .. })) => {
                assert!(result.ok, "manual Dream promote: {result:?}");
                break;
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("manual Dream did not settle: {other:?}"),
        }
    }

    let config = leveler_mindspace::MindSpaceConfig::for_paths(
        harness.home.join("mindspace/vault"),
        harness.home.join("mindspace/state"),
    );
    let service =
        leveler_mindspace::MindSpaceService::open_existing(&config, Some(&space_id)).unwrap();
    let proposal = service
        .state()
        .list_proposals(&space_id, None)
        .unwrap()
        .into_iter()
        .find(|proposal| {
            proposal.kind == ProposalKind::CreateNode
                && proposal.changes.iter().any(|change| {
                    matches!(
                        change,
                        leveler_mindspace::model::Change::WriteNode { path, .. }
                            if path == "03-Knowledge/Fixture Build Knowledge.md"
                    )
                })
        })
        .expect("Dream promote created a proposal");
    assert_eq!(proposal.state, ProposalState::Pending);
    assert!(
        service
            .state()
            .get_node_by_path(&space_id, "03-Knowledge/Fixture Build Knowledge.md")
            .unwrap()
            .is_none(),
        "suggestion must not create knowledge before acceptance"
    );
    assert!(
        harness
            .memory_files()
            .iter()
            .any(|(path, content)| { path == &path_a && content.contains("mkp_status: active") }),
        "source memory stays active until the user accepts"
    );

    // User accepts through the canonical proposal decision and commit.
    leveler_mindspace::proposal::decide_proposal(
        service.state(),
        &space_id,
        &proposal.proposal_id,
        &proposal.content_hash,
        DecisionAction::Approve,
        "usr_local",
        None,
        "2026-12-31T00:00:00Z",
    )
    .unwrap();
    let outcome = service.commit_proposal(&proposal.proposal_id).unwrap();
    assert!(matches!(
        outcome,
        leveler_mindspace::proposal::CommitOutcome::Applied { .. }
    ));
    let knowledge = service
        .state()
        .get_node_by_path(&space_id, "03-Knowledge/Fixture Build Knowledge.md")
        .unwrap()
        .expect("knowledge node committed");
    let vault_text = std::fs::read_to_string(config.vault_path.join(&knowledge.path)).unwrap();
    assert!(vault_text.contains("cargo build"), "{vault_text}");
    let relations = service.state().list_relations(&space_id).unwrap();
    assert!(relations.iter().any(|relation| {
        relation.from_node_id == knowledge.node_id
            && relation.relation_type == leveler_mindspace::model::RelationType::DerivedFrom
    }));
    let source = service
        .state()
        .get_node_by_path(&space_id, &path_a)
        .unwrap()
        .expect("source memory");
    assert_eq!(source.status, NodeStatus::Archived);
    // Acceptance archived the memory note with only one active authority.
    let active_memory = harness
        .memory_files()
        .into_iter()
        .filter(|(path, content)| {
            path.starts_with("06-Memory/") && content.contains("mkp_status: active")
        })
        .count();
    assert_eq!(active_memory, 0, "archived memory must not stay active");
}
