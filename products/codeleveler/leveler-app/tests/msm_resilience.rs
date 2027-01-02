//! Child process for scripts/msm_batch/resilience.py. No signal handling or
//! graceful cleanup: the parent checks a nonce + PID before sending SIGKILL.
#![cfg(feature = "test-crash-barrier")]

use leveler_mindspace::memory_engine::test_barrier::{arm, child_context};
use leveler_mindspace::{
    MindSpaceConfig, MindSpaceService, NodeStatus,
    memory::{MemoryScope, recall_memory},
};
use serde_json::{Value, json};
use std::{env, fs, path::Path};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "driven by scripts/msm_batch/resilience.py"]
async fn checkpoint() {
    let (home, num, phase) = child_context();
    assert!(matches!(num,11..=20|24..=28));
    let outcome = runtime_operation(&home, num, &phase).await;
    assert!(
        matches!(phase.as_str(), "recovery" | "contender"),
        "missed K{num:02}"
    );
    println!("MSM_RECOVERY {outcome}");
}

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::bot::{BotCreate, BotRequest, BotResponse, WORKSPACE_CHANNEL};
use leveler_client_protocol::bot_work::{
    BotTaskCreate, BotWorkerCreate, BotWorkerWorkspaceRequest,
};
use leveler_client_protocol::{
    ClientCommand, CommandId, InteractiveRuntimeClient, RuntimeEvent, SessionId,
};
use leveler_execution::PermissionProfile;
use leveler_mindspace::memory_engine::{CaptureScopeLayout, CaptureStore, ClaimRequest};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};
use std::{sync::Arc, time::Duration};

fn capture_queue(home: &Path) -> CaptureStore {
    let state = home.join("mindspace/state");
    let db = leveler_mindspace::StateStore::open_existing(&state.join("state.sqlite")).unwrap();
    let sid = &db.list_spaces().unwrap()[0].space_id;
    let root = state.join("capture").join(sid);
    CaptureStore::open_with_layout(
        CaptureScopeLayout::mindspace(&root, root.join("memory_state.sqlite"), sid),
        leveler_mindspace::memory_engine::MemoryScope::Workspace,
    )
    .unwrap()
}

fn assemble(home: &Path, server: &MockServer) -> Arc<Application> {
    fs::write(
        home.join("config.toml"),
        r#"
lang = "en"
default_model = "mock/m"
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
dream_min_pending = 1
idle_secs = 3600
"#,
    )
    .unwrap();
    fs::create_dir_all(home.join("configs/providers")).unwrap();
    fs::create_dir_all(home.join("configs/models")).unwrap();
    fs::write(
        home.join("configs/providers/mock.yaml"),
        format!(
            "id: mock\nprotocol: openai_chat\nbase_url: {}\n",
            server.base_url()
        ),
    )
    .unwrap();
    fs::write(home.join("configs/models/m.yaml"), r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: false }
limits: { context_window: 131072, reliable_context: 65536, max_output_tokens: 4096, max_tool_schema_bytes: 65536, max_parallel_tool_calls: 1 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
"#).unwrap();
    let layout = Layout::from_parts(
        env::current_dir().unwrap(),
        home.join("configs"),
        home.join("state"),
    );
    Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    )
}

fn text_response() -> MockResponse {
    let frame=json!({"choices":[{"delta":{"content":"Build preferences noted."},"finish_reason":"stop"}]}).to_string();
    MockResponse::sse(&[&frame])
}

fn response(name: &str, args: Value, hold: bool) -> MockResponse {
    MockResponse::SilentThenJson {
        silent_ms: if hold { 90000 } else { 0 },
        body: json!({"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{
            "id":"fixture", "type":"function","function":{"name":name,"arguments":args.to_string()}
        }]}, "finish_reason":"tool_calls"}],"usage":{"prompt_tokens":100,"completion_tokens":20}})
        .to_string(),
    }
}

const STMT_A: &str = "The fixture builds with ambercompile.";
const STMT_B: &str = "The fixture formats with violetformat.";
const CAPTURE: &str = "record_memory_observations";
const DREAM: &str = "record_memory_consolidations";

fn capture(hold: bool) -> MockResponse {
    response(
        CAPTURE,
        json!({"outcome":"observations","observations":[
            {"type":"project","category":"decisions","basis":"stated","topic_hint":"Build","statement":STMT_A,"keywords":["build"],"aliases":[],"body":null},
            {"type":"project","category":"preferences","basis":"stated","topic_hint":"Format","statement":STMT_B,"keywords":["format"],"aliases":[],"body":null}
        ]}),
        hold,
    )
}

fn dream(hold: bool) -> MockResponse {
    let project = leveler_app::memory::workspace::workspace_dir_name(&env::current_dir().unwrap());
    let note = |category: &str, body: &str| {
        format!(
            "06-Memory/Projects/{project}/{category}/{}.md",
            leveler_mindspace::memory::derive_memory_stem(body)
        )
    };
    response(
        DREAM,
        json!({"operations":[{"op":"merge","paths":[note("Decisions",STMT_A),note("Preferences",STMT_B)],
        "title":"Verified build conventions","category":"decisions","body":format!("- {STMT_A}\n- {STMT_B}")}]}),
        hold,
    )
}

async fn submit(client: &InProcessRuntimeClient, id: &SessionId) {
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::SubmitMessage {
            session_id: id.clone(),
            content: format!("{STMT_A} {STMT_B}"),
            attachments: vec![],
        })
        .await
        .unwrap();
    loop {
        match rx.recv().await.unwrap() {
            RuntimeEvent::TurnAnswered | RuntimeEvent::TurnCompleted => break,
            e @ (RuntimeEvent::TurnFailed { .. }
            | RuntimeEvent::TurnIncomplete { .. }
            | RuntimeEvent::TurnCancelled) => panic!("{e:?}"),
            _ => {}
        }
    }
}

async fn flush(client: &InProcessRuntimeClient, id: &SessionId) {
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::FlushMemory {
            session_id: id.clone(),
            query_id: None,
        })
        .await
        .unwrap();
    loop {
        if let RuntimeEvent::MemoryActionFinished { result, .. } = rx.recv().await.unwrap() {
            assert!(result.ok, "{result:?}");
            return;
        }
    }
}

async fn wait_dispatched(server: &MockServer, tool: &str) {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if server
                .request_bodies()
                .await
                .iter()
                .any(|body| body.to_string().contains(tool))
            {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("no request received at the loopback endpoint");
}

async fn bots(client: &InProcessRuntimeClient, request: BotRequest) -> BotResponse {
    let requester = SessionId::new(WORKSPACE_CHANNEL);
    let mut rx = client.subscribe_session(&requester);
    let query_id = CommandId::generate();
    client
        .send(ClientCommand::ManageBots {
            requester_session_id: requester,
            query_id: query_id.clone(),
            request: Box::new(request),
        })
        .await
        .unwrap();
    loop {
        if let RuntimeEvent::BotManaged {
            query_id: answered,
            response,
            ..
        } = rx.recv().await.unwrap()
            && answered == query_id
        {
            return *response;
        }
    }
}

async fn worker(
    home: &Path,
    client: &InProcessRuntimeClient,
    server: &MockServer,
    model: &ModelRef,
) -> SessionId {
    let workspace = env::current_dir().unwrap().to_str().unwrap().to_owned();
    let created = bots(
        client,
        BotRequest::Create {
            request_id: Some(CommandId::generate()),
            create: BotCreate {
                name: "Reviewer".into(),
                description: String::new(),
                soul: Some("# Reviewer\n".into()),
                model: Some(model.clone()),
                thinking: None,
                default_workspace: Some(workspace.clone()),
                permission_mode: Some(leveler_client_protocol::PermissionProfile::RequestApproval),
            },
        },
    )
    .await;
    let BotResponse::Bot { bot } = created else {
        panic!("{created:?}")
    };
    let task = bots(
        client,
        BotRequest::TaskCreate {
            bot_ref: bot.id.to_string(),
            request_id: Some(CommandId::generate()),
            create: BotTaskCreate {
                title: "Review".into(),
                description: STMT_A.into(),
                acceptance: vec![],
                workspace: Some(workspace),
                session_id: None,
            },
        },
    )
    .await;
    let BotResponse::Task { task } = task else {
        panic!("{task:?}")
    };
    let args = json!({"status":"complete","summary":"Reviewed.","verification":{"status":"not_applicable","detail":"read-only review"}});
    let frame=json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"goal","type":"function","function":{"name":"update_goal","arguments":args.to_string()}}]}}]}).to_string();
    let finish = json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}).to_string();
    server.push(MockResponse::sse(&[&frame, &finish])).await;
    server.push(text_response()).await;
    let result = bots(
        client,
        BotRequest::WorkerCreate {
            bot_ref: bot.id.to_string(),
            request_id: Some(CommandId::generate()),
            create: BotWorkerCreate {
                task_id: task.id.clone(),
                title: "Read only".into(),
                brief: format!("{STMT_A} {STMT_B}"),
                workspace: BotWorkerWorkspaceRequest::Default,
                model: Some(model.clone()),
                read_only: true,
                timeout_secs: None,
                required_tools: vec![],
            },
        },
    )
    .await;
    let BotResponse::Worker { worker } = result else {
        panic!("{result:?}")
    };
    let id = worker.session_id.expect("worker session");
    fs::write(home.join("session"), id.as_str()).unwrap();
    arm(home);
    // The turn-completed event may precede memory admission. Leave the
    // runtime live until the production policy branch reaches its barrier.
    tokio::time::timeout(Duration::from_secs(60), std::future::pending::<SessionId>())
        .await
        .expect("worker did not settle memory policy")
}

async fn migrate(home: &Path, n: u8, seed: bool, app: &Application) -> Value {
    let topics = home.join("memory/global/topics");
    if seed {
        fs::create_dir_all(&topics).unwrap();
        for i in 1..=2 {
            fs::write(
                topics.join(format!("note{i}.md")),
                format!("# Legacy{i}\n\narchivefact{i}\n"),
            )
            .unwrap();
        }
        app.memory()
            .remember("Control: untouchedfact")
            .await
            .unwrap()
            .unwrap();
        if n == 25 {
            assert_eq!(
                app.memory().apply_legacy_migration().await.unwrap().applied,
                2
            );
        }
        arm(home);
    }
    for i in 1..=2 {
        assert_eq!(
            fs::read_to_string(topics.join(format!("note{i}.md"))).unwrap(),
            format!("# Legacy{i}\n\narchivefact{i}\n")
        );
    }
    if n == 24 {
        let applied = app.memory().apply_legacy_migration().await.unwrap();
        assert!(applied.errors.is_empty(), "{applied:?}");
        assert_eq!(applied.applied + applied.skipped, 2);
    } else {
        let rollback = app.memory().rollback_legacy_migration().await.unwrap();
        assert!(rollback.errors.is_empty(), "{rollback:?}");
        assert_eq!(rollback.skipped_edited, 0);
    }
    let cfg =
        MindSpaceConfig::for_paths(home.join("mindspace/vault"), home.join("mindspace/state"));
    let s = MindSpaceService::open_existing(&cfg, None).unwrap();
    s.reconcile().unwrap();
    let count = |q: &str| {
        recall_memory(&s, q, &[MemoryScope::Global], 5, 1024, 4096)
            .unwrap()
            .items
            .len()
    };
    assert_eq!(count("untouchedfact"), 1);
    for q in ["archivefact1", "archivefact2"] {
        assert_eq!(count(q), usize::from(n == 24));
    }
    json!({"source_preserved":2,"imported":if n==24{2}else{0}})
}

async fn runtime_operation(home: &Path, n: u8, phase: &str) -> Value {
    let seed = phase == "seed";
    let session_path = home.join("session");
    if phase == "contender" {
        let session = fs::read_to_string(session_path).unwrap();
        let store = capture_queue(home);
        let req = ClaimRequest {
            owner: format!("{}-competitor", std::process::id()),
            now: leveler_core::now().timestamp(),
            duration: Duration::from_secs(300),
        };
        assert!(store.claim_for_session(&session, &req).unwrap().is_none());
        assert_eq!(store.work_state(&session, u32::MAX).unwrap().running, 1);
        return json!({"competing_claim":"denied"});
    }
    let server = MockServer::start(vec![]).await;
    let app = assemble(home, &server);
    if matches!(n, 24 | 25) {
        return migrate(home, n, seed, &app).await;
    }
    let model = ModelRef::new("mock", "m");
    let client = InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        PermissionProfile::Assisted,
        false,
    );
    let is_dream = matches!(n, 16..=20);
    let session = if seed {
        let id = if n == 27 {
            app.memory().remember("WorkerGuard").await.unwrap().unwrap();
            worker(home, &client, &server, &model).await
        } else {
            let id = app
                .create_session(&model, "Crash checkpoint")
                .await
                .unwrap();
            server.push(text_response()).await;
            submit(&client, &id).await;
            id
        };
        fs::write(&session_path, id.as_str()).unwrap();
        id
    } else {
        SessionId::new(fs::read_to_string(&session_path).unwrap())
    };
    if n == 27 {
        assert!(!seed, "missed worker settlement");
        // Workers deliberately do not participate in automatic capture.
        // Startup must preserve this policy even when death intervened at
        // the exact point that admission was denied.
        let db = app.open_database().await.unwrap();
        let behavior = leveler_storage::SessionRepository::new(&db)
            .automatic_behavior(&session)
            .await
            .unwrap();
        assert!(!behavior.memory_capture && !behavior.assists);
        app.recover_memory_captures(&model).await;
        assert!(server.request_bodies().await.is_empty());
        let store = capture_queue(home);
        let work = store.work_state(session.as_str(), u32::MAX).unwrap();
        assert_eq!(work.pending + work.failed + work.running, 0);
        let cfg =
            MindSpaceConfig::for_paths(home.join("mindspace/vault"), home.join("mindspace/state"));
        let s = MindSpaceService::open_existing(&cfg, None).unwrap();
        s.reconcile().unwrap();
        assert_eq!(
            recall_memory(&s, "WorkerGuard", &[MemoryScope::Global], 5, 1024, 4096)
                .unwrap()
                .items
                .len(),
            1
        );
        assert!(
            !s.list_nodes(false)
                .unwrap()
                .iter()
                .any(|node| node.path.starts_with("06-Memory/Bots/"))
        );
        return json!({"worker_capture":false,"worker_assists":false,"jobs":0,"requests":0});
    }
    server.clear().await;
    server.push(capture(seed && n == 12)).await;
    if seed {
        if !is_dream {
            arm(home);
        }
        let run = flush(&client, &session);
        if n == 12 {
            tokio::select! {
                ()=run=>panic!("capture already completed"),
                ()=wait_dispatched(&server,CAPTURE)=>leveler_mindspace::memory_engine::test_barrier::hit("K12")
            }
        } else {
            run.await;
        }
    } else {
        app.recover_memory_captures(&model).await;
        flush(&client, &session).await;
    }
    let store = capture_queue(home);
    let cursors = store.cursors(session.as_str()).unwrap();
    let state = store
        .work_state(session.as_str(), cursors.requested)
        .unwrap();
    assert!(
        cursors.requested > 0 && cursors.requested == cursors.captured,
        "{cursors:?} {state:?}"
    );
    assert_eq!(state.pending + state.running + state.failed, 0, "{state:?}");
    let requests = server.request_bodies().await;
    eprintln!("MSM_CAPTURE_COUNT {}", requests.len());
    if !seed && (matches!(n, 14 | 15) || is_dream) {
        assert!(requests.is_empty(), "capture replayed");
    }
    if is_dream {
        server.clear().await;
        server.push(dream(seed && matches!(n, 17 | 20))).await;
        if seed {
            arm(home);
        }
        if seed && matches!(n, 17 | 20) {
            tokio::select! {
                r=app.memory().dream_memory()=>panic!("Dream already completed: {r:?}"),
                ()=wait_dispatched(&server,DREAM)=>{
                    if n==17 {leveler_mindspace::memory_engine::test_barrier::hit("K17");}
                    app.memory().pause_dream().await.unwrap();
                }
            }
        } else {
            let r = app.memory().dream_memory().await.unwrap();
            let count = server.request_bodies().await.len();
            eprintln!("MSM_DREAM_COUNT {count} {r:?}");
            if matches!(n, 18..=20) {
                assert_eq!(count, 0, "Dream replayed");
            }
            if n == 20 {
                assert!(app.memory().dream_status().await.unwrap()["paused"] == true);
            }
        }
    }
    let cfg =
        MindSpaceConfig::for_paths(home.join("mindspace/vault"), home.join("mindspace/state"));
    let s = MindSpaceService::open_existing(&cfg, None).unwrap();
    s.reconcile().unwrap();
    let mut active = 0;
    let mut superseded = 0;
    for node in s.list_nodes(false).unwrap() {
        let (bytes, hash) = s.vault().read_node_file(&node.path).unwrap();
        assert_eq!(hash, node.content_hash);
        let text = String::from_utf8(bytes).unwrap();
        if text.contains(STMT_A) || text.contains(STMT_B) {
            match node.status {
                NodeStatus::Active => active += 1,
                NodeStatus::Superseded => superseded += 1,
                other => panic!("unexpected status {other:?}"),
            }
        }
    }
    assert_eq!(
        (active, superseded),
        if matches!(n, 16..=19) { (1, 2) } else { (2, 0) }
    );
    json!({"active":active,"superseded":superseded,"requested":cursors.requested,"captured":cursors.captured,
      "pending":state.pending,"running":state.running,"failed":state.failed})
}
