//! R5: manual compaction and unified MindSpace memory stay in their own
//! authorities. Current facts survive, superseded/forgotten facts are not
//! re-injected, compaction never re-creates a forgotten note, and the only
//! model requests are the compaction summary and the next prompt.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_core::SessionId;
use leveler_execution::PermissionProfile;
use leveler_mindspace::{MindSpaceConfig, SpaceKind, StateStore, init_space};
use leveler_model::{Message, ModelRef, Role};
use leveler_project::Layout;
use leveler_storage::MessageRepository;
use leveler_test_support::{MockResponse, MockServer};

#[path = "support/isolated_env.rs"]
mod isolated_env;

fn install_config() -> &'static Path {
    use std::sync::OnceLock;
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    HOME.get_or_init(|| {
        let env = isolated_env::IsolatedTestEnv::init_process("msm-compaction-memory");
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
recall_limit = 10
recall_max_bytes = 8192
"#,
        )
        .unwrap();
        unsafe {
            std::env::set_var("LEVELER_MEMORY_TEST_COALESCE_MS", "200");
        }
        env.leveler_home().to_path_buf()
    })
}

fn text_response(content: &str) -> MockResponse {
    let frame = serde_json::json!({
        "choices": [{"delta": {"content": content}, "finish_reason": "stop"}]
    })
    .to_string();
    MockResponse::sse(&[&frame])
}

fn summary_response(summary: &str) -> MockResponse {
    MockResponse::SilentThenJson {
        silent_ms: 0,
        body: serde_json::json!({
            "id": "compact",
            "choices": [{
                "message": {"role": "assistant", "content": summary},
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 1200, "completion_tokens": 120}
        })
        .to_string(),
    }
}

struct Harness {
    _root: tempfile::TempDir,
    server: MockServer,
    app: Arc<Application>,
    client: Arc<InProcessRuntimeClient>,
    session: SessionId,
}

async fn harness(responses: Vec<MockResponse>) -> Harness {
    let _ = install_config();
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    let root = tempfile::Builder::new()
        .prefix("msm-compaction-memory-")
        .tempdir_in(&target_tmp)
        .unwrap();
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
limits: { context_window: 131072, reliable_context: 65536, max_output_tokens: 8192, max_tool_schema_bytes: 65536, max_parallel_tool_calls: 1 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
"#,
    )
    .unwrap();
    let ms_config = MindSpaceConfig::for_paths(
        root.path().join("mindspace/vault"),
        root.path().join("mindspace/state"),
    );
    let space = init_space(&ms_config, "Compaction", SpaceKind::Personal).unwrap();
    let key = format!(
        "codeleveler:{}",
        leveler_app::memory::workspace::workspace_dir_name(&workspace)
    );
    StateStore::open_existing(&ms_config.state_db_path())
        .unwrap()
        .bind_workspace(&key, &space.space_id)
        .unwrap();
    let layout = Layout::from_parts(
        workspace,
        root.path().join("configs"),
        root.path().join("state"),
    );
    let app = Arc::new(Application::assemble(layout).unwrap());
    let model = ModelRef::new("mock", "m");
    let session = app
        .create_session(&model, "compaction memory")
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
        server,
        app,
        client,
        session,
    }
}

async fn seed_history(harness: &Harness) {
    let db = harness.app.open_database().await.unwrap();
    let history: Vec<String> = (0..6)
        .map(|n| {
            let role = if n % 2 == 0 {
                Role::User
            } else {
                Role::Assistant
            };
            serde_json::to_string(&Message::text(role, format!("conversation message {n}")))
                .unwrap()
        })
        .collect();
    MessageRepository::new(&db)
        .append(&harness.session, &history, leveler_core::now())
        .await
        .unwrap();
}

async fn wait_compacted(rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(left, rx.recv())
            .await
            .expect("compaction must settle")
            .expect("event stream open");
        match event {
            RuntimeEvent::ContextCompacted { .. } => continue,
            RuntimeEvent::TurnCompleted => return,
            RuntimeEvent::TurnFailed { error, .. } => panic!("compaction failed: {error}"),
            _ => {}
        }
    }
}

async fn run_turn(harness: &Harness, session: &SessionId, query: &str) -> String {
    harness.server.clear().await;
    harness.server.push(text_response("ok")).await;
    let model = ModelRef::new("mock", "m");
    harness
        .app
        .run_in_session(
            session,
            &model,
            PermissionProfile::Assisted,
            query,
            Arc::new(leveler_execution::AutoApprove),
            false,
            &mut |_| {},
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();
    harness
        .server
        .request_bodies()
        .await
        .last()
        .cloned()
        .expect("prompt body")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compaction_keeps_current_memory_and_never_resurrects_superseded_or_forgotten_facts() {
    let harness = harness(vec![]).await;
    let session = harness.session.clone();

    let old_fact = "COMPACTION_OLD_PREFERENCE_ALPHA prefer verbose answers";
    let new_fact = "COMPACTION_NEW_PREFERENCE_BETA prefer concise answers";
    let old_path = harness
        .app
        .memory()
        .remember_in_scope_for_session(Some(session.as_str()), "global", None, old_fact, None)
        .await
        .unwrap()
        .unwrap();
    let old_rel = old_path.to_string_lossy().replace('\\', "/");
    let new_path = harness
        .app
        .memory()
        .remember_in_scope_for_session(
            Some(session.as_str()),
            "global",
            None,
            new_fact,
            Some(&old_rel),
        )
        .await
        .unwrap()
        .unwrap();
    let new_rel = new_path.to_string_lossy().replace('\\', "/");

    // Superseded history is not an active fact in recall.
    let hits = harness
        .app
        .memory()
        .memory_search(Some(&session), "COMPACTION_OLD_PREFERENCE_ALPHA", 5)
        .await
        .unwrap();
    assert!(hits.is_empty(), "superseded memory recalled: {hits:?}");
    let hits = harness
        .app
        .memory()
        .memory_search(Some(&session), "COMPACTION_NEW_PREFERENCE_BETA", 5)
        .await
        .unwrap();
    assert!(!hits.is_empty(), "current memory missing");

    // Compaction: one summary request, no memory capture or Dream request.
    seed_history(&harness).await;
    harness.server.clear().await;
    harness
        .server
        .push(summary_response("briefing: current preferences retained"))
        .await;
    let before = harness.server.request_count();
    let mut rx = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::CompactContext {
            session_id: session.clone(),
        })
        .await
        .unwrap();
    wait_compacted(&mut rx).await;
    assert_eq!(
        harness.server.request_count() - before,
        1,
        "compaction must issue exactly one model request"
    );

    // The next prompt in the compacted session still carries the current
    // preference and never re-injects the superseded one.
    let body = run_turn(&harness, &session, "What is my answer preference?").await;
    assert!(
        body.contains(new_fact),
        "current fact missing after compaction"
    );
    assert!(
        !body.contains(old_fact),
        "superseded fact re-injected after compaction"
    );

    // Forget the current fact. Compaction and a fresh session must not bring
    // it back; the note is gone from the Vault memory directory too.
    harness
        .app
        .memory()
        .forget_for_session(Some(session.as_str()), &new_rel, None)
        .await
        .unwrap();

    harness.server.clear().await;
    harness
        .server
        .push(summary_response("briefing: user forgot the preference"))
        .await;
    let before = harness.server.request_count();
    let mut rx = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::CompactContext {
            session_id: session.clone(),
        })
        .await
        .unwrap();
    wait_compacted(&mut rx).await;
    // Let any queued background work settle: no capture request may appear.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        harness.server.request_count() - before,
        1,
        "compaction of forgotten history must not trigger capture or Dream"
    );

    let model = ModelRef::new("mock", "m");
    let fresh = harness
        .app
        .create_session(&model, "fresh after forget")
        .await
        .unwrap();
    let body = run_turn(&harness, &fresh, "Do you remember my answer preference?").await;
    assert!(
        !body.contains(new_fact),
        "forgotten fact resurrected into a fresh session: {body}"
    );
    let hits = harness
        .app
        .memory()
        .memory_search(Some(&fresh), "COMPACTION_NEW_PREFERENCE_BETA", 5)
        .await
        .unwrap();
    assert!(hits.is_empty(), "forgotten fact still searchable: {hits:?}");
}
