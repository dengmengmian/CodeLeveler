//! Model switching is an optimistic-concurrency setting edit.
//!
//! A switch carries the event-log version the client last observed. The runtime
//! must apply it only when its observed view is current, and the switch is not
//! a success until the runtime's own row says so. This file pins the runtime
//! half of that contract while a turn is running (the client half is the TUI
//! reducer's).

#[path = "support/observed_command.rs"]
mod observed_command;
use observed_command::ObservedSettings;

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient, ReloadOrigin, ReloadOutcome};
use leveler_client_protocol::{
    AttachmentRef, ClientCommand, CommandEnvelope, InteractiveRuntimeClient, RuntimeEvent,
    UiSessionSnapshot,
};
use leveler_core::{CommandId, SessionId};
use leveler_execution::PermissionProfile;
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};

fn isolate_global_config() {
    use std::sync::OnceLock;
    static EMPTY_HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = EMPTY_HOME.get_or_init(|| tempfile::tempdir().unwrap());
    unsafe {
        std::env::set_var("LEVELER_HOME", dir.path());
    }
}

fn write_config(root: &std::path::Path, base_url: &str) {
    isolate_global_config();
    std::fs::create_dir_all(root.join("configs/providers")).unwrap();
    std::fs::create_dir_all(root.join("configs/models")).unwrap();
    std::fs::write(
        root.join("configs/providers/mock.yaml"),
        format!(
            "id: mock\nprotocol: openai_chat\nbase_url: {base_url}\n\
             retry:\n  max_attempts: 1\n  initial_backoff_ms: 10\n  max_backoff_ms: 10\n"
        ),
    )
    .unwrap();
    // Each model declares its OWN limits and capabilities: a switch must be
    // assembled from the target model's facts, not the turn-start model's.
    // `other` caps output at 512, `third` uses a smaller window, and `notools`
    // cannot call tools at all.
    for (id, provider_model, window, reliable, output, tool_calling, vision) in [
        ("m", "model-m", 131_072u32, 65_536u32, 1024u32, true, false),
        ("other", "model-other", 131_072, 65_536, 512, true, false),
        ("third", "model-third", 32_768, 16_384, 1024, true, false),
        (
            "notools",
            "model-notools",
            131_072,
            65_536,
            1024,
            false,
            false,
        ),
        // A window smaller than the product's own safety margin: no request
        // can be funded, so a switch to it must fail explicitly.
        ("tiny", "model-tiny", 2_048, 1_024, 256, true, false),
        // A smaller route whose normal soft threshold sits below the history
        // the old large-window route carries: switching triggers the normal
        // compaction mechanism.
        ("small", "model-small", 65_536, 32_768, 1024, true, false),
        // A route whose hard capacity is above zero but too small to hold the
        // turn's non-foldable prefix: compaction cannot make it fit.
        ("cramped", "model-cramped", 12_000, 3_000, 1024, true, false),
        ("vision", "model-vision", 131_072, 65_536, 1024, true, true),
    ] {
        std::fs::write(
            root.join(format!("configs/models/{id}.yaml")),
            format!(
                r#"
id: {id}
provider: mock
model_id: {provider_model}
protocol: openai_chat
capabilities:
  streaming: true
  tool_calling: {tool_calling}
  parallel_tool_calls: false
  structured_output: true
  reasoning: false
  vision: {vision}
limits:
  context_window: {window}
  reliable_context: {reliable}
  max_output_tokens: {output}
  max_tool_schema_bytes: 8192
  max_parallel_tool_calls: 1
compatibility:
  synthesize_tool_call_ids: true
  drop_unsupported_fields: true
"#
            ),
        )
        .unwrap();
    }
}

struct Harness {
    _tmp: tempfile::TempDir,
    _server: MockServer,
    app: Arc<Application>,
    client: Arc<InProcessRuntimeClient>,
    session_id: SessionId,
}

async fn harness(responses: Vec<MockResponse>) -> Harness {
    harness_for_model(responses, "m").await
}

async fn harness_for_model(responses: Vec<MockResponse>, model_id: &str) -> Harness {
    let server = MockServer::start(responses).await;
    let tmp = tempfile::tempdir().unwrap();
    write_config(tmp.path(), &server.base_url());
    let layout = Layout::from_parts(
        tmp.path().to_path_buf(),
        tmp.path().join("configs"),
        tmp.path().join("state"),
    );
    let app = Arc::new(Application::assemble(layout).unwrap());
    let model = ModelRef::new("mock", model_id);
    let session_id = app.create_session(&model, "goal").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        PermissionProfile::Assisted,
        false,
    ));
    Harness {
        _tmp: tmp,
        _server: server,
        app,
        client,
        session_id,
    }
}

async fn session_model(client: &InProcessRuntimeClient, session_id: &SessionId) -> ModelRef {
    client
        .snapshot(session_id)
        .await
        .unwrap()
        .model
        .expect("a session always names its model")
}

fn observed(snapshot: &UiSessionSnapshot) -> i64 {
    snapshot.last_sequence.unwrap_or(0)
}

/// A switch issued while the turn is streaming — with the view version the
/// client last observed — is applied, and the runtime's row is the proof.
/// The running turn keeps its own config; the switch is for the next turn.
#[tokio::test]
async fn a_switch_issued_while_a_turn_runs_is_persisted() {
    let release = Arc::new(tokio::sync::Notify::new());
    let harness = harness(vec![
        MockResponse::GatedSse {
            first: "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n".into(),
            tail: "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                .into(),
            release: release.clone(),
        },
        MockResponse::Sse {
            body: "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".into(),
        },
    ])
    .await;
    let mut events = harness.client.subscribe_session(&harness.session_id);

    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session_id.clone(),
            content: "long task".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    // The turn is running once the first delta streams in.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if matches!(
                events.recv().await.unwrap(),
                RuntimeEvent::AssistantTextDelta { .. }
            ) {
                break;
            }
        }
    })
    .await
    .expect("the turn starts streaming");

    // The client observed this view version before issuing the switch.
    let view = observed(&harness.client.snapshot(&harness.session_id).await.unwrap());
    harness
        .client
        .deliver(CommandEnvelope {
            command_id: CommandId::generate(),
            session_id: harness.session_id.clone(),
            expected_version: Some(view),
            issued_at: leveler_core::now().to_rfc3339(),
            command: ClientCommand::SelectModel {
                session_id: harness.session_id.clone(),
                model: ModelRef::new("mock", "other"),
            },
        })
        .await
        .expect("a switch from the current view is applied while the turn runs");

    // The runtime row is the switch's proof: it persisted while the turn ran.
    let db = harness.app.open_database().await.unwrap();
    let settings = leveler_storage::SessionRepository::new(&db)
        .settings_snapshot(&harness.session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        settings.session.model.as_deref(),
        Some("mock/other"),
        "the switch is persisted while the turn runs"
    );

    release.notify_waiters();
}

/// After a live switch, the next turn's real provider request names the new
/// model. This is the only proof of "the switch took effect" — a UI label or a
/// command receipt is not.
#[tokio::test]
async fn the_next_turn_after_a_live_switch_uses_the_new_model() {
    let release = Arc::new(tokio::sync::Notify::new());
    let harness = harness(vec![
        MockResponse::GatedSse {
            first: "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n".into(),
            tail: "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                .into(),
            release: release.clone(),
        },
        MockResponse::Sse {
            body: "data: {\"choices\":[{\"delta\":{\"content\":\"second\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".into(),
        },
    ])
    .await;
    let mut events = harness.client.subscribe_session(&harness.session_id);

    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session_id.clone(),
            content: "first".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if matches!(
                events.recv().await.unwrap(),
                RuntimeEvent::AssistantTextDelta { .. }
            ) {
                break;
            }
        }
    })
    .await
    .expect("the first turn starts streaming");

    harness
        .client
        .send_observed(ClientCommand::SelectModel {
            session_id: harness.session_id.clone(),
            model: ModelRef::new("mock", "other"),
        })
        .await
        .expect("the live switch is applied");
    release.notify_waiters();
    // Let the first turn settle before the next submission.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if matches!(
                events.recv().await.unwrap(),
                RuntimeEvent::TurnCompleted
                    | RuntimeEvent::TurnAnswered
                    | RuntimeEvent::TurnCompletedWithWarnings { .. }
                    | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
                    | RuntimeEvent::TurnFailed { .. }
                    | RuntimeEvent::TurnIncomplete { .. }
            ) {
                break;
            }
        }
    })
    .await
    .expect("the first turn completes");

    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session_id.clone(),
            content: "second".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if matches!(
                events.recv().await.unwrap(),
                RuntimeEvent::TurnCompleted
                    | RuntimeEvent::TurnAnswered
                    | RuntimeEvent::TurnCompletedWithWarnings { .. }
                    | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
                    | RuntimeEvent::TurnFailed { .. }
                    | RuntimeEvent::TurnIncomplete { .. }
            ) {
                break;
            }
        }
    })
    .await
    .expect("the second turn completes");

    let bodies = harness._server.request_bodies().await;
    assert!(
        bodies.len() >= 2,
        "two turns mean two provider requests: {bodies:?}"
    );
    assert!(
        bodies[0].contains("\"model\":\"model-m\""),
        "the running turn keeps the model it started with: {}",
        bodies[0]
    );
    assert!(
        bodies[1].contains("\"model\":\"model-other\""),
        "the next turn uses the switched model: {}",
        bodies[1]
    );
}

/// A switch issued against a view the session has already moved past must be
/// refused without applying — the client resyncs rather than overwriting a
/// change it never saw.
#[tokio::test]
async fn a_switch_issued_against_a_stale_view_is_refused() {
    let harness = harness(vec![]).await;
    let stale = observed(&harness.client.snapshot(&harness.session_id).await.unwrap());

    // Another writer moves the settings view past the client's observation.
    let db = harness.app.open_database().await.unwrap();
    leveler_storage::SessionRepository::new(&db)
        .rename(
            &harness.session_id,
            "renamed elsewhere",
            leveler_core::now(),
        )
        .await
        .unwrap();

    let error = harness
        .client
        .deliver(CommandEnvelope {
            command_id: CommandId::generate(),
            session_id: harness.session_id.clone(),
            expected_version: Some(stale),
            issued_at: leveler_core::now().to_rfc3339(),
            command: ClientCommand::SelectModel {
                session_id: harness.session_id.clone(),
                model: ModelRef::new("mock", "other"),
            },
        })
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("version conflict"),
        "a stale switch is a version conflict: {error}"
    );
    assert_eq!(
        session_model(&harness.client, &harness.session_id).await,
        ModelRef::new("mock", "m"),
        "the refused switch was never applied"
    );
}

/// The resynced client retries the same intent with its new observed version
/// and it succeeds; the switch itself was never invalid.
#[tokio::test]
async fn a_resynced_switch_applies() {
    let harness = harness(vec![]).await;
    let db = harness.app.open_database().await.unwrap();
    leveler_storage::SessionRepository::new(&db)
        .rename(
            &harness.session_id,
            "renamed elsewhere",
            leveler_core::now(),
        )
        .await
        .unwrap();

    harness
        .client
        .send_observed(ClientCommand::SelectModel {
            session_id: harness.session_id.clone(),
            model: ModelRef::new("mock", "other"),
        })
        .await
        .unwrap();
    assert_eq!(
        session_model(&harness.client, &harness.session_id).await,
        ModelRef::new("mock", "other")
    );
}

fn delta_frame(text: &str) -> String {
    format!(
        "data: {}\n\n",
        serde_json::json!({"choices":[{"delta":{"content":text}}]})
    )
}

fn stop_tail() -> String {
    format!(
        "data: {}\n\ndata: [DONE]\n\n",
        serde_json::json!({"choices":[{"delta":{},"finish_reason":"stop"}]})
    )
}

fn tool_call_tail(id: &str, name: &str, args: serde_json::Value) -> String {
    format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        serde_json::json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":id,
            "function":{"name":name,"arguments":args.to_string()}}]}}]}),
        serde_json::json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
    )
}

/// Plan progress survives a live switch: a plan declared before the switch is
/// still present in the next request and the new model can advance the same
/// plan inside the same turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plan_progress_stays_continuous_across_a_live_switch() {
    let release_first = Arc::new(tokio::sync::Notify::new());
    let harness = harness(vec![
        MockResponse::GatedSse {
            first: delta_frame("working"),
            tail: tool_call_tail(
                "c-plan-1",
                "update_plan",
                serde_json::json!({"plan": [
                    {"step": "collect inputs", "status": "in_progress", "id": "s1"},
                    {"step": "write report", "status": "pending", "id": "s2"}
                ]}),
            ),
            release: release_first.clone(),
        },
        MockResponse::Sse {
            body: tool_call_tail(
                "c-plan-2",
                "update_plan",
                serde_json::json!({"plan": [
                    {"step": "collect inputs", "status": "completed", "id": "s1"},
                    {"step": "write report", "status": "completed", "id": "s2"}
                ]}),
            ),
        },
        MockResponse::Sse {
            body: format!(
                "data: {}\n\n",
                serde_json::json!({"choices":[{"delta":{"content":"planned"},"finish_reason":"stop"}]})
            ),
        },
    ])
    .await;
    let mut events = harness.client.subscribe_session(&harness.session_id);

    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session_id.clone(),
            content: "make a plan".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RuntimeEvent::AssistantTextDelta { delta, .. } = events.recv().await.unwrap()
                && delta.contains("working")
            {
                break;
            }
        }
    })
    .await
    .expect("the first request starts streaming");

    harness
        .client
        .send_observed(ClientCommand::SelectModel {
            session_id: harness.session_id.clone(),
            model: ModelRef::new("mock", "other"),
        })
        .await
        .expect("the switch is committed");
    release_first.notify_waiters();
    let mut plans = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap() {
                RuntimeEvent::PlanUpdated { plan, .. } => plans.push(plan),
                RuntimeEvent::TurnCompleted
                | RuntimeEvent::TurnAnswered
                | RuntimeEvent::TurnCompletedWithWarnings { .. }
                | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
                | RuntimeEvent::TurnFailed { .. }
                | RuntimeEvent::TurnIncomplete { .. }
                | RuntimeEvent::TurnCancelled
                | RuntimeEvent::TurnInterrupted => break,
                _ => {}
            }
        }
    })
    .await
    .expect("the turn completes");
    assert!(
        plans.len() >= 2,
        "both plan updates were projected: {plans:?}"
    );
    assert_eq!(
        plans[0].steps.first().map(|step| step.description.as_str()),
        Some("collect inputs"),
        "the plan was declared before the switch"
    );
    assert!(
        plans.last().is_some_and(|plan| plan
            .steps
            .iter()
            .all(|step| step.status == leveler_client_protocol::PlanStepStatus::Done)),
        "the switched model advanced the same plan: {plans:?}"
    );

    let bodies = harness._server.request_bodies().await;
    assert_eq!(bodies.len(), 3, "{bodies:?}");
    assert!(bodies[0].contains("\"model\":\"model-m\""));
    assert!(
        bodies[1].contains("\"model\":\"model-other\"")
            && bodies[2].contains("\"model\":\"model-other\""),
        "the requests after the boundary use the new model"
    );
    assert!(
        bodies[1].contains("collect inputs") && bodies[1].contains("write report"),
        "the request after the switch still carries the declared plan: {}",
        bodies[1]
    );
    let snapshot = harness.client.snapshot(&harness.session_id).await.unwrap();
    let plan = snapshot
        .plan
        .expect("the plan is part of the session snapshot");
    let statuses: Vec<_> = plan.steps.iter().map(|step| step.status).collect();
    assert_eq!(
        statuses,
        vec![
            leveler_client_protocol::PlanStepStatus::Done,
            leveler_client_protocol::PlanStepStatus::Done
        ],
        "the same plan progresses across the switch: {plan:?}"
    );
    let db = harness.app.open_database().await.unwrap();
    let turns = leveler_storage::TurnRepository::new(&db)
        .list(&harness.session_id)
        .await
        .unwrap();
    assert_eq!(
        turns.len(),
        1,
        "the plan stayed in the same turn: {turns:?}"
    );
}

/// A switch committed while the FIRST request of a turn is still streaming
/// takes effect at the next request boundary of the SAME turn.
///
/// Evidence: the request already in flight finishes on model A; the tool call
/// that response produced executes and its result is preserved; the following
/// request — same turn, same transcript — is sent to model B. The durable
/// turn row proves no new turn was opened, and the per-turn request ledger
/// names both models in order.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mid_turn_switch_takes_effect_at_the_next_request_boundary() {
    let release_first = Arc::new(tokio::sync::Notify::new());
    let release_second = Arc::new(tokio::sync::Notify::new());
    let harness = harness(vec![
        // Request 1: streams a word, then (after release) asks to read a file.
        MockResponse::GatedSse {
            first: delta_frame("working"),
            tail: tool_call_tail("c-read", "read", serde_json::json!({"path": "probe.txt"})),
            release: release_first.clone(),
        },
        // Request 2: the first request assembled AFTER the switch boundary.
        MockResponse::GatedSse {
            first: delta_frame("switched"),
            tail: stop_tail(),
            release: release_second.clone(),
        },
    ])
    .await;
    std::fs::write(harness._tmp.path().join("probe.txt"), "probe contents\n").unwrap();
    let mut events = harness.client.subscribe_session(&harness.session_id);

    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session_id.clone(),
            content: "read the probe".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RuntimeEvent::AssistantTextDelta { delta, .. } = events.recv().await.unwrap()
                && delta.contains("working")
            {
                break;
            }
        }
    })
    .await
    .expect("the first request starts streaming");

    // The selection is committed while the first request is in flight. Its
    // response — including the tool call it will produce — has not arrived.
    harness
        .client
        .send_observed(ClientCommand::SelectModel {
            session_id: harness.session_id.clone(),
            model: ModelRef::new("mock", "other"),
        })
        .await
        .expect("a switch from the current view is applied while the turn runs");
    // Before the boundary the runtime reports the committed switch as
    // pending, not as an executed model.
    let waiting = harness.client.snapshot(&harness.session_id).await.unwrap();
    assert_eq!(waiting.model, Some(ModelRef::new("mock", "m")));
    assert!(
        matches!(
            waiting.model_switch,
            Some(leveler_client_protocol::UiModelSwitch {
                state: leveler_client_protocol::UiModelSwitchState::Pending,
                ..
            })
        ),
        "a committed switch waiting for the boundary is structured pending: {:?}",
        waiting.model_switch
    );
    release_first.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RuntimeEvent::AssistantTextDelta { delta, .. } = events.recv().await.unwrap()
                && delta.contains("switched")
            {
                break;
            }
        }
    })
    .await
    .expect("the request after the boundary reaches the provider under the new model");

    // The runtime's own fact names the model the live turn now sends to.
    let running = harness.client.snapshot(&harness.session_id).await.unwrap();
    assert_eq!(
        running.model,
        Some(ModelRef::new("mock", "other")),
        "the snapshot must name the executing model the turn switched to"
    );
    assert_eq!(
        running.configured_model,
        Some(ModelRef::new("mock", "other")),
        "the committed selection and the executing model agree once adopted"
    );
    assert_eq!(
        running.model_switch, None,
        "once adopted there is no pending switch state"
    );
    release_second.notify_waiters();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if matches!(
                events.recv().await.unwrap(),
                RuntimeEvent::TurnCompleted
                    | RuntimeEvent::TurnAnswered
                    | RuntimeEvent::TurnCompletedWithWarnings { .. }
                    | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
                    | RuntimeEvent::TurnFailed { .. }
                    | RuntimeEvent::TurnIncomplete { .. }
            ) {
                break;
            }
        }
    })
    .await
    .expect("the turn completes");

    // The durable turn row proves the switch did not open a new turn.
    let db = harness.app.open_database().await.unwrap();
    let turns = leveler_storage::TurnRepository::new(&db)
        .list(&harness.session_id)
        .await
        .unwrap();
    assert_eq!(
        turns.len(),
        1,
        "a live switch must not create a second turn: {turns:?}"
    );
    let turn_id = leveler_core::TurnId::new(turns[0].id.clone());
    let stores = leveler_storage::EngineStores::from_database(&db);
    let requests = stores
        .model_requests
        .load_for_turn(&harness.session_id, &turn_id)
        .await
        .unwrap();
    let models: Vec<String> = requests
        .iter()
        .map(|record| format!("{}/{}", record.provider, record.model))
        .collect();
    assert_eq!(
        models,
        vec!["mock/m".to_string(), "mock/other".to_string()],
        "one turn's ledger must name A, then B, in request order: {models:?}"
    );

    // And the wire itself: the first request went to A, the second to B, and
    // the tool result produced in between crossed the boundary intact.
    let bodies = harness._server.request_bodies().await;
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    assert!(
        bodies[0].contains("\"model\":\"model-m\""),
        "the in-flight request keeps its model: {}",
        bodies[0]
    );
    assert!(
        bodies[1].contains("\"model\":\"model-other\""),
        "the request after the boundary uses the committed model: {}",
        bodies[1]
    );
    assert!(
        bodies[1].contains("probe contents"),
        "the tool result from before the switch must still be in the request: {}",
        bodies[1]
    );
    assert!(
        bodies[1].contains("\"max_tokens\":512"),
        "the request must carry the NEW model's completion ceiling: {}",
        bodies[1]
    );
    assert!(
        bodies[0].contains("\"max_tokens\":1024"),
        "the in-flight request keeps the ceiling it started under: {}",
        bodies[0]
    );
}

/// A→B→C committed before the same boundary: the boundary uses C. The older
/// B must not be adopted because it was offered first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn consecutive_switches_before_the_boundary_use_the_latest_selection() {
    let release_first = Arc::new(tokio::sync::Notify::new());
    let release_second = Arc::new(tokio::sync::Notify::new());
    let harness = harness(vec![
        MockResponse::GatedSse {
            first: delta_frame("working"),
            tail: tool_call_tail("c-read", "read", serde_json::json!({"path": "probe.txt"})),
            release: release_first.clone(),
        },
        MockResponse::GatedSse {
            first: delta_frame("third"),
            tail: stop_tail(),
            release: release_second.clone(),
        },
    ])
    .await;
    std::fs::write(harness._tmp.path().join("probe.txt"), "probe contents\n").unwrap();
    let mut events = harness.client.subscribe_session(&harness.session_id);

    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session_id.clone(),
            content: "read the probe".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RuntimeEvent::AssistantTextDelta { delta, .. } = events.recv().await.unwrap()
                && delta.contains("working")
            {
                break;
            }
        }
    })
    .await
    .expect("the first request starts streaming");

    for model in ["other", "third"] {
        harness
            .client
            .send_observed(ClientCommand::SelectModel {
                session_id: harness.session_id.clone(),
                model: ModelRef::new("mock", model),
            })
            .await
            .expect("each switch from the current view is applied");
    }
    release_first.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RuntimeEvent::AssistantTextDelta { delta, .. } = events.recv().await.unwrap()
                && delta.contains("third")
            {
                break;
            }
        }
    })
    .await
    .expect("the boundary assembles a request under the newest selection");
    release_second.notify_waiters();

    let bodies = harness._server.request_bodies().await;
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    assert!(
        bodies[1].contains("\"model\":\"model-third\""),
        "the boundary must use the LATEST committed selection, not the older one: {}",
        bodies[1]
    );
    assert!(
        !bodies[1].contains("\"model\":\"model-other\""),
        "the superseded selection must not reach the wire: {}",
        bodies[1]
    );
    assert_eq!(
        session_model(&harness.client, &harness.session_id).await,
        ModelRef::new("mock", "third"),
        "the last committed selection is the durable truth"
    );
}

/// A selection this turn cannot use is reported, not silently applied and not
/// silently reverted: the running turn keeps its model, the reason reaches the
/// client, and the committed row still names the user's choice for later.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_incompatible_selection_is_reported_and_the_turn_keeps_its_model() {
    let release_first = Arc::new(tokio::sync::Notify::new());
    let release_second = Arc::new(tokio::sync::Notify::new());
    let harness = harness(vec![
        MockResponse::GatedSse {
            first: delta_frame("working"),
            tail: tool_call_tail("c-read", "read", serde_json::json!({"path": "probe.txt"})),
            release: release_first.clone(),
        },
        MockResponse::GatedSse {
            first: delta_frame("still old"),
            tail: stop_tail(),
            release: release_second.clone(),
        },
    ])
    .await;
    std::fs::write(harness._tmp.path().join("probe.txt"), "probe contents\n").unwrap();
    let mut events = harness.client.subscribe_session(&harness.session_id);

    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session_id.clone(),
            content: "read the probe".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RuntimeEvent::AssistantTextDelta { delta, .. } = events.recv().await.unwrap()
                && delta.contains("working")
            {
                break;
            }
        }
    })
    .await
    .expect("the first request starts streaming");

    // `notools` cannot call tools; this turn's next request must advertise the
    // tool table it just executed against.
    harness
        .client
        .send_observed(ClientCommand::SelectModel {
            session_id: harness.session_id.clone(),
            model: ModelRef::new("mock", "notools"),
        })
        .await
        .expect("the selection is committed");
    release_first.notify_waiters();
    // The refusal is emitted at the boundary, before the next request streams;
    // collect it while waiting for that request.
    let mut refusal = None;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap() {
                RuntimeEvent::AssistantTextDelta { delta, .. } if delta.contains("still old") => {
                    break;
                }
                RuntimeEvent::Notification { message, .. } if message.contains("模型未切换") =>
                {
                    refusal = Some(message);
                }
                _ => {}
            }
        }
    })
    .await
    .expect("the turn continues on the model it started on");
    release_second.notify_waiters();
    let refusal = refusal.expect("an incompatible selection must be reported, not swallowed");
    assert!(
        refusal.contains("工具调用") && refusal.contains("notools"),
        "the refusal names the reason and the choice: {refusal}"
    );

    let bodies = harness._server.request_bodies().await;
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    assert!(
        bodies[1].contains("\"model\":\"model-m\""),
        "the incompatible model must never reach the wire: {}",
        bodies[1]
    );
    // The committed row still names the user's choice; later turns apply it.
    let rejected = harness.client.snapshot(&harness.session_id).await.unwrap();
    assert_eq!(
        rejected.configured_model,
        Some(ModelRef::new("mock", "notools"))
    );
    assert_eq!(
        rejected.model,
        Some(ModelRef::new("mock", "m")),
        "the live turn keeps executing its own model"
    );
    assert!(
        matches!(
            rejected.model_switch,
            Some(leveler_client_protocol::UiModelSwitch {
                state: leveler_client_protocol::UiModelSwitchState::Rejected,
                rejection: Some(
                    leveler_client_protocol::UiModelSwitchRejection::ToolCallingUnsupported
                ),
                ..
            })
        ),
        "the rejection is a structured fact, not only a notice: {:?}",
        rejected.model_switch
    );
}

/// A Goal turn is a long task: the switch takes effect between its requests
/// without losing the goal, its tool results, or its completion contract.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_goal_turn_switches_models_without_losing_its_goal() {
    let release_first = Arc::new(tokio::sync::Notify::new());
    let release_second = Arc::new(tokio::sync::Notify::new());
    let goal_tail = format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        serde_json::json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c-goal",
            "type":"function",
            "function":{"name":"update_goal","arguments":serde_json::json!({
                "status": "complete", "summary": "read the probe"
            }).to_string()}}]}}]}),
        serde_json::json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
    );
    let harness = harness(vec![
        MockResponse::GatedSse {
            first: delta_frame("working"),
            tail: tool_call_tail("c-read", "read", serde_json::json!({"path": "probe.txt"})),
            release: release_first.clone(),
        },
        MockResponse::GatedSse {
            first: delta_frame("goal switched"),
            tail: goal_tail,
            release: release_second.clone(),
        },
        MockResponse::Sse {
            body: format!(
                "data: {}\n\ndata: [DONE]\n\n",
                serde_json::json!({"choices":[{"delta":{"content":"done"},"finish_reason":"stop"}]})
            ),
        },
    ])
    .await;
    std::fs::write(harness._tmp.path().join("probe.txt"), "probe contents\n").unwrap();
    let mut events = harness.client.subscribe_session(&harness.session_id);

    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session_id.clone(),
            content: "/goal read the probe and report".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RuntimeEvent::AssistantTextDelta { delta, .. } = events.recv().await.unwrap()
                && delta.contains("working")
            {
                break;
            }
        }
    })
    .await
    .expect("the goal turn starts streaming");

    harness
        .client
        .send_observed(ClientCommand::SelectModel {
            session_id: harness.session_id.clone(),
            model: ModelRef::new("mock", "other"),
        })
        .await
        .expect("the switch is committed during the goal turn");
    release_first.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RuntimeEvent::AssistantTextDelta { delta, .. } = events.recv().await.unwrap()
                && delta.contains("goal switched")
            {
                break;
            }
        }
    })
    .await
    .expect("the goal turn's next request uses the new model");
    release_second.notify_waiters();
    let mut failed = None;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap() {
                RuntimeEvent::TurnFailed { error, .. } => {
                    failed = Some(error);
                    break;
                }
                RuntimeEvent::TurnCompleted
                | RuntimeEvent::TurnAnswered
                | RuntimeEvent::TurnCompletedWithWarnings { .. }
                | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
                | RuntimeEvent::TurnIncomplete { .. } => break,
                _ => {}
            }
        }
    })
    .await
    .expect("the goal turn completes");
    assert_eq!(
        failed, None,
        "the goal turn must complete, not fail: {failed:?}"
    );

    let bodies = harness._server.request_bodies().await;
    assert_eq!(bodies.len(), 3, "{bodies:?}");
    assert!(
        bodies[0].contains("\"model\":\"model-m\""),
        "the goal turn starts on the old model: {}",
        bodies[0]
    );
    for (index, body) in bodies.iter().enumerate().skip(1) {
        assert!(
            body.contains("\"model\":\"model-other\""),
            "request {index} of the same goal turn uses the committed model: {body}"
        );
    }
    assert!(
        bodies[1].contains("probe contents"),
        "the tool result from before the switch is preserved: {}",
        bodies[1]
    );
    assert!(
        bodies[1].contains("update_goal"),
        "the goal contract survives the switch: {}",
        bodies[1]
    );
    let db = harness.app.open_database().await.unwrap();
    let turns = leveler_storage::TurnRepository::new(&db)
        .list(&harness.session_id)
        .await
        .unwrap();
    assert_eq!(turns.len(), 1, "the goal turn was not rebuilt: {turns:?}");
}

/// A steer and a switch committed while the same request streams both take
/// effect at the next request boundary: the person's words reach the model
/// and the request goes to the committed model.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_steer_and_a_switch_committed_together_both_reach_the_next_request() {
    let release_first = Arc::new(tokio::sync::Notify::new());
    let release_second = Arc::new(tokio::sync::Notify::new());
    let harness = harness(vec![
        MockResponse::GatedSse {
            first: delta_frame("working"),
            tail: tool_call_tail("c-read", "read", serde_json::json!({"path": "probe.txt"})),
            release: release_first.clone(),
        },
        MockResponse::GatedSse {
            first: delta_frame("steered"),
            tail: stop_tail(),
            release: release_second.clone(),
        },
    ])
    .await;
    std::fs::write(harness._tmp.path().join("probe.txt"), "probe contents\n").unwrap();
    let mut events = harness.client.subscribe_session(&harness.session_id);

    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session_id.clone(),
            content: "read the probe".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RuntimeEvent::AssistantTextDelta { delta, .. } = events.recv().await.unwrap()
                && delta.contains("working")
            {
                break;
            }
        }
    })
    .await
    .expect("the request starts streaming");

    harness
        .client
        .send(ClientCommand::SteerCurrentTurn {
            session_id: harness.session_id.clone(),
            content: "also mention ZEBRA".into(),
            attachments: vec![],
            message_id: None,
        })
        .await
        .expect("the steer is admitted");
    harness
        .client
        .send_observed(ClientCommand::SelectModel {
            session_id: harness.session_id.clone(),
            model: ModelRef::new("mock", "other"),
        })
        .await
        .expect("the switch is committed");
    release_first.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RuntimeEvent::AssistantTextDelta { delta, .. } = events.recv().await.unwrap()
                && delta.contains("steered")
            {
                break;
            }
        }
    })
    .await
    .expect("the steered turn continues");
    release_second.notify_waiters();

    let bodies = harness._server.request_bodies().await;
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    assert!(
        bodies[1].contains("\"model\":\"model-other\""),
        "the steered request goes to the committed model: {}",
        bodies[1]
    );
    assert!(
        bodies[1].contains("ZEBRA"),
        "the steer reaches the same request: {}",
        bodies[1]
    );
    assert!(
        bodies[1].contains("probe contents"),
        "the tool result is preserved: {}",
        bodies[1]
    );
}

/// A switch to a model whose window cannot host the next request is rejected
/// explicitly: no request is sent under a silently truncated context, the
/// running turn keeps its model and reaches its own terminal, the structured
/// rejection is published, and the committed choice stays for later turns.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unfundable_window_selection_is_rejected_and_the_turn_continues_on_its_model() {
    let release_first = Arc::new(tokio::sync::Notify::new());
    let release_second = Arc::new(tokio::sync::Notify::new());
    let harness = harness(vec![
        MockResponse::GatedSse {
            first: delta_frame("working"),
            tail: tool_call_tail("c-read", "read", serde_json::json!({"path": "probe.txt"})),
            release: release_first.clone(),
        },
        // The rest of the SAME turn continues on the old model.
        MockResponse::GatedSse {
            first: delta_frame("still old"),
            tail: stop_tail(),
            release: release_second.clone(),
        },
    ])
    .await;
    std::fs::write(harness._tmp.path().join("probe.txt"), "probe contents\n").unwrap();
    let mut events = harness.client.subscribe_session(&harness.session_id);

    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session_id.clone(),
            content: "read the probe".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RuntimeEvent::AssistantTextDelta { delta, .. } = events.recv().await.unwrap()
                && delta.contains("working")
            {
                break;
            }
        }
    })
    .await
    .expect("the first request starts streaming");

    harness
        .client
        .send_observed(ClientCommand::SelectModel {
            session_id: harness.session_id.clone(),
            model: ModelRef::new("mock", "tiny"),
        })
        .await
        .expect("the switch is committed");
    release_first.notify_waiters();

    let mut refusal = None;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap() {
                RuntimeEvent::AssistantTextDelta { delta, .. } if delta.contains("still old") => {
                    break;
                }
                RuntimeEvent::Notification { message, .. } if message.contains("模型未切换") =>
                {
                    refusal = Some(message);
                }
                RuntimeEvent::TurnFailed { .. } => panic!("the rejection must not fail the turn"),
                _ => {}
            }
        }
    })
    .await
    .expect("the turn continues on its executing model after the rejection");
    let refusal = refusal.expect("the refusal must be reported, not swallowed");
    assert!(
        refusal.contains("上下文窗口"),
        "the refusal names the real reason: {refusal}"
    );

    // While the continued request is still running, the runtime names the
    // executing old model and publishes the structured rejection.
    let snapshot = harness.client.snapshot(&harness.session_id).await.unwrap();
    assert_eq!(snapshot.model, Some(ModelRef::new("mock", "m")));
    assert_eq!(
        snapshot.configured_model,
        Some(ModelRef::new("mock", "tiny")),
        "the committed choice is still persisted"
    );
    assert!(
        matches!(
            snapshot.model_switch,
            Some(leveler_client_protocol::UiModelSwitch {
                model: ModelRef { ref provider, ref model },
                state: leveler_client_protocol::UiModelSwitchState::Rejected,
                rejection: Some(
                    leveler_client_protocol::UiModelSwitchRejection::ContextWindowInsufficient
                ),
            }) if provider == "mock" && model == "tiny"
        ),
        "the snapshot carries the structured rejection: {:?}",
        snapshot.model_switch
    );
    release_second.notify_waiters();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if matches!(
                events.recv().await.unwrap(),
                RuntimeEvent::TurnCompleted
                    | RuntimeEvent::TurnAnswered
                    | RuntimeEvent::TurnCompletedWithWarnings { .. }
                    | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
                    | RuntimeEvent::TurnFailed { .. }
                    | RuntimeEvent::TurnIncomplete { .. }
                    | RuntimeEvent::TurnCancelled
                    | RuntimeEvent::TurnInterrupted
            ) {
                break;
            }
        }
    })
    .await
    .expect("the turn reaches its terminal state");

    let bodies = harness._server.request_bodies().await;
    assert_eq!(
        bodies.len(),
        2,
        "only the in-flight request and the continued old-model request: {bodies:?}"
    );
    assert!(
        bodies[1].contains("\"model\":\"model-m\""),
        "the continued request stays on the old model: {}",
        bodies[1]
    );
    assert!(
        bodies.iter().all(|body| !body.contains("model-tiny")),
        "no request may be sent under the unfundable window: {bodies:?}"
    );
    assert!(
        bodies[1].contains("probe contents"),
        "the tool result from before the rejected switch is preserved: {}",
        bodies[1]
    );

    // The durable turn row proves the turn kept its identity.
    let db = harness.app.open_database().await.unwrap();
    let turns = leveler_storage::TurnRepository::new(&db)
        .list(&harness.session_id)
        .await
        .unwrap();
    assert_eq!(
        turns.len(),
        1,
        "the rejection opened no new turn: {turns:?}"
    );
    // The request ledger names only the old model: the new model never ran.
    let turn_id = leveler_core::TurnId::new(turns[0].id.clone());
    let stores = leveler_storage::EngineStores::from_database(&db);
    let requests = stores
        .model_requests
        .load_for_turn(&harness.session_id, &turn_id)
        .await
        .unwrap();
    let models: Vec<String> = requests
        .iter()
        .map(|record| format!("{}/{}", record.provider, record.model))
        .collect();
    assert!(
        models.iter().all(|model| model == "mock/m") && models.len() == 2,
        "the rejected model has no request record: {models:?}"
    );
}

/// Switching to a smaller-window route reuses the normal compaction
/// mechanism when the history exceeds the new route's threshold: the summary
/// call and the folded request are sent to the new model inside the SAME turn,
/// with no tool replay and no new turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_smaller_window_switch_compacts_with_the_normal_mechanism() {
    let release_second = Arc::new(tokio::sync::Notify::new());
    let harness = harness(vec![
        MockResponse::Sse {
            body: tool_call_tail("c-read-1", "read", serde_json::json!({"path": "big1.txt"})),
        },
        MockResponse::GatedSse {
            first: delta_frame("working"),
            tail: tool_call_tail("c-read-2", "read", serde_json::json!({"path": "big2.txt"})),
            release: release_second.clone(),
        },
        // The normal compaction summary request (to the new model).
        MockResponse::Sse {
            body: format!(
                "data: {}\n\n",
                serde_json::json!({"choices":[{"delta":{"content":"SUMMARY: read both files"},"finish_reason":"stop"}]})
            ),
        },
        // The folded main request (to the new model).
        MockResponse::Sse {
            body: format!(
                "data: {}\n\n",
                serde_json::json!({"choices":[{"delta":{"content":"done"},"finish_reason":"stop"}]})
            ),
        },
    ])
    .await;
    std::fs::write(
        harness._tmp.path().join("big1.txt"),
        format!(
            "BIG1-MARKER\n{}",
            "alpha beta gamma delta epsilon zeta eta theta\n".repeat(1600)
        ),
    )
    .unwrap();
    std::fs::write(
        harness._tmp.path().join("big2.txt"),
        format!(
            "BIG2-MARKER\n{}",
            "iota kappa lambda mu nu xi omicron pi\n".repeat(1600)
        ),
    )
    .unwrap();
    let mut events = harness.client.subscribe_session(&harness.session_id);

    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session_id.clone(),
            content: "read both big files".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RuntimeEvent::AssistantTextDelta { delta, .. } = events.recv().await.unwrap()
                && delta.contains("working")
            {
                break;
            }
        }
    })
    .await
    .expect("the second request starts streaming");

    harness
        .client
        .send_observed(ClientCommand::SelectModel {
            session_id: harness.session_id.clone(),
            model: ModelRef::new("mock", "small"),
        })
        .await
        .expect("the switch is committed");
    release_second.notify_waiters();

    let mut refusal = None;
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match events.recv().await.unwrap() {
                RuntimeEvent::Notification { message, .. } if message.contains("模型未切换") =>
                {
                    refusal = Some(message);
                }
                RuntimeEvent::TurnCompleted
                | RuntimeEvent::TurnAnswered
                | RuntimeEvent::TurnCompletedWithWarnings { .. }
                | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
                | RuntimeEvent::TurnFailed { .. }
                | RuntimeEvent::TurnIncomplete { .. }
                | RuntimeEvent::TurnCancelled
                | RuntimeEvent::TurnInterrupted => break,
                _ => {}
            }
        }
    })
    .await
    .expect("the turn completes");
    assert_eq!(refusal, None, "the switch must be accepted: {refusal:?}");

    let bodies = harness._server.request_bodies().await;
    assert_eq!(
        bodies.len(),
        4,
        "two old-model requests, one summary request and one folded request: {bodies:?}"
    );
    assert!(
        bodies[0].contains("\"model\":\"model-m\"") && bodies[1].contains("\"model\":\"model-m\""),
        "the pre-switch requests stay on the old model"
    );
    assert!(
        bodies[2].contains("\"model\":\"model-small\"")
            && bodies[3].contains("\"model\":\"model-small\""),
        "the summary and the folded request both address the new model"
    );
    assert!(
        bodies[2].contains("CONTEXT CHECKPOINT COMPACTION"),
        "the third request is the normal compaction briefing: {}",
        &bodies[2][..bodies[2].len().min(400)]
    );
    assert!(
        bodies[3].contains("SUMMARY: read both files"),
        "the folded request carries the model's summary"
    );
    assert!(
        bodies[3].contains(leveler_model::COMPACTION_BREADCRUMB_MARKER),
        "the folded request carries the normal compaction breadcrumb"
    );
    assert!(
        !bodies[3].contains("alpha beta gamma delta epsilon zeta eta theta alpha beta gamma"),
        "the older tool result was folded out, not silently kept in full"
    );
    assert!(
        bodies[3].contains("preview: L1 BIG1-MARKER"),
        "the folded file's bounded preview keeps its first line, not the full content"
    );
    assert!(
        bodies[3].contains("BIG2-MARKER"),
        "the recent retained tail is still present verbatim"
    );

    let snapshot = harness.client.snapshot(&harness.session_id).await.unwrap();
    assert_eq!(
        snapshot.configured_model,
        Some(ModelRef::new("mock", "small"))
    );
    assert_eq!(snapshot.model, Some(ModelRef::new("mock", "small")));
    assert_eq!(snapshot.model_switch, None);

    let db = harness.app.open_database().await.unwrap();
    let turns = leveler_storage::TurnRepository::new(&db)
        .list(&harness.session_id)
        .await
        .unwrap();
    assert_eq!(
        turns.len(),
        1,
        "compaction must not create a new turn: {turns:?}"
    );
    let turn_id = leveler_core::TurnId::new(turns[0].id.clone());
    let stores = leveler_storage::EngineStores::from_database(&db);
    let requests = stores
        .model_requests
        .load_for_turn(&harness.session_id, &turn_id)
        .await
        .unwrap();
    let models: Vec<String> = requests
        .iter()
        .map(|record| format!("{}/{}", record.provider, record.model))
        .collect();
    assert_eq!(
        models,
        vec![
            "mock/m".to_string(),
            "mock/m".to_string(),
            "mock/small".to_string(),
            "mock/small".to_string()
        ],
        "the summary request is recorded under the model that ran it too: {models:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_switch_racing_a_cancel_leaves_the_choice_for_the_next_turn() {
    let release = Arc::new(tokio::sync::Notify::new());
    let harness = harness(vec![
        MockResponse::GatedSse {
            first: delta_frame("working"),
            tail: tool_call_tail("c-read", "read", serde_json::json!({"path": "probe.txt"})),
            release: release.clone(),
        },
        MockResponse::Sse {
            body: "data: {\"choices\":[{\"delta\":{\"content\":\"next\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".into(),
        },
    ])
    .await;
    std::fs::write(harness._tmp.path().join("probe.txt"), "probe contents\n").unwrap();
    let mut events = harness.client.subscribe_session(&harness.session_id);

    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session_id.clone(),
            content: "read the probe".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RuntimeEvent::AssistantTextDelta { delta, .. } = events.recv().await.unwrap()
                && delta.contains("working")
            {
                break;
            }
        }
    })
    .await
    .expect("the request starts streaming");

    harness
        .client
        .send_observed(ClientCommand::SelectModel {
            session_id: harness.session_id.clone(),
            model: ModelRef::new("mock", "other"),
        })
        .await
        .expect("the switch is committed");
    harness
        .client
        .send(ClientCommand::CancelCurrentTurn {
            session_id: harness.session_id.clone(),
        })
        .await
        .expect("the cancel is admitted");
    release.notify_waiters();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if matches!(
                events.recv().await.unwrap(),
                RuntimeEvent::TurnCancelled
                    | RuntimeEvent::TurnInterrupted
                    | RuntimeEvent::TurnFailed { .. }
                    | RuntimeEvent::TurnCompleted
                    | RuntimeEvent::TurnIncomplete { .. }
            ) {
                break;
            }
        }
    })
    .await
    .expect("the cancelled turn ends");

    let bodies = harness._server.request_bodies().await;
    assert_eq!(
        bodies.len(),
        1,
        "a cancelled turn sends no further request: {bodies:?}"
    );
    assert_eq!(
        session_model(&harness.client, &harness.session_id).await,
        ModelRef::new("mock", "other"),
        "the committed choice is durable even when the turn it raced was cancelled"
    );

    // A later turn uses the committed choice.
    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session_id.clone(),
            content: "next".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if matches!(
                events.recv().await.unwrap(),
                RuntimeEvent::TurnCompleted | RuntimeEvent::TurnAnswered
            ) {
                break;
            }
        }
    })
    .await
    .expect("the next turn completes");
    let bodies = harness._server.request_bodies().await;
    assert!(
        bodies
            .last()
            .is_some_and(|body| body.contains("\"model\":\"model-other\"")),
        "the next turn uses the committed choice: {bodies:?}"
    );
}

const PNG_1X1: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk\
+A8AAQUBAScY42YAAAAASUVORK5CYII=";

async fn add_picture(client: &InProcessRuntimeClient, session: &SessionId) -> AttachmentRef {
    let mut events = client.subscribe();
    client
        .send(ClientCommand::AddAttachmentData {
            session_id: session.clone(),
            name: "layout.png".to_string(),
            data_base64: PNG_1X1.to_string(),
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RuntimeEvent::AttachmentAdded { attachment, .. } = events.recv().await.unwrap() {
                return attachment;
            }
        }
    })
    .await
    .expect("the picture is attached")
}

/// A newer committed selection supersedes an older pending one even when the
/// newer one is rejected: the older model must never be adopted in its place.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_newer_rejected_selection_supersedes_an_older_pending_one() {
    let release_first = Arc::new(tokio::sync::Notify::new());
    let release_second = Arc::new(tokio::sync::Notify::new());
    let harness = harness(vec![
        MockResponse::GatedSse {
            first: delta_frame("working"),
            tail: tool_call_tail("c-read", "read", serde_json::json!({"path": "probe.txt"})),
            release: release_first.clone(),
        },
        MockResponse::GatedSse {
            first: delta_frame("still old"),
            tail: stop_tail(),
            release: release_second.clone(),
        },
    ])
    .await;
    std::fs::write(harness._tmp.path().join("probe.txt"), "probe contents\n").unwrap();
    let mut events = harness.client.subscribe_session(&harness.session_id);

    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session_id.clone(),
            content: "read the probe".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RuntimeEvent::AssistantTextDelta { delta, .. } = events.recv().await.unwrap()
                && delta.contains("working")
            {
                break;
            }
        }
    })
    .await
    .expect("the first request starts streaming");

    // B is committed, then C is committed before the boundary. C cannot call
    // tools, so THIS turn rejects C; B must not be adopted in its place.
    for model in ["other", "notools"] {
        harness
            .client
            .send_observed(ClientCommand::SelectModel {
                session_id: harness.session_id.clone(),
                model: ModelRef::new("mock", model),
            })
            .await
            .expect("the selection is committed");
    }
    release_first.notify_waiters();
    let mut refusal = None;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap() {
                RuntimeEvent::AssistantTextDelta { delta, .. } if delta.contains("still old") => {
                    break;
                }
                RuntimeEvent::Notification { message, .. } if message.contains("模型未切换") =>
                {
                    refusal = Some(message);
                }
                RuntimeEvent::TurnFailed { .. } => panic!("the rejection must not fail the turn"),
                _ => {}
            }
        }
    })
    .await
    .expect("the turn keeps its model");
    assert!(refusal.is_some(), "the rejection is reported");
    let snapshot = harness.client.snapshot(&harness.session_id).await.unwrap();
    assert_eq!(snapshot.model, Some(ModelRef::new("mock", "m")));
    assert_eq!(
        snapshot.configured_model,
        Some(ModelRef::new("mock", "notools"))
    );
    assert!(
        matches!(
            snapshot.model_switch,
            Some(leveler_client_protocol::UiModelSwitch {
                state: leveler_client_protocol::UiModelSwitchState::Rejected,
                rejection: Some(
                    leveler_client_protocol::UiModelSwitchRejection::ToolCallingUnsupported
                ),
                ..
            })
        ),
        "the newest selection's rejection is the structured state: {:?}",
        snapshot.model_switch
    );
    release_second.notify_waiters();
    let _ = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if matches!(
                events.recv().await.unwrap(),
                RuntimeEvent::TurnCompleted | RuntimeEvent::TurnAnswered
            ) {
                break;
            }
        }
    })
    .await;

    let bodies = harness._server.request_bodies().await;
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    assert!(
        bodies[1].contains("\"model\":\"model-m\""),
        "the superseded selection must never reach the wire: {}",
        bodies[1]
    );
    assert!(
        !bodies.iter().any(|body| body.contains("model-other")),
        "the older pending model must never be adopted over the newer commit: {bodies:?}"
    );
    assert!(
        !bodies.iter().any(|body| body.contains("model-notools")),
        "the rejected model never reaches the wire: {bodies:?}"
    );
}

/// The live-switch state is turn- and session-scoped: another session never
/// sees it, and once the turn ends the rejected state disappears with the turn
/// while the committed choice stays persisted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_switch_state_is_scoped_to_its_turn_and_session() {
    let release_first = Arc::new(tokio::sync::Notify::new());
    let release_second = Arc::new(tokio::sync::Notify::new());
    let harness = harness(vec![
        MockResponse::GatedSse {
            first: delta_frame("working"),
            tail: tool_call_tail("c-read", "read", serde_json::json!({"path": "probe.txt"})),
            release: release_first.clone(),
        },
        MockResponse::GatedSse {
            first: delta_frame("still old"),
            tail: stop_tail(),
            release: release_second.clone(),
        },
    ])
    .await;
    std::fs::write(harness._tmp.path().join("probe.txt"), "probe contents\n").unwrap();
    let mut events = harness.client.subscribe_session(&harness.session_id);

    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session_id.clone(),
            content: "read the probe".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RuntimeEvent::AssistantTextDelta { delta, .. } = events.recv().await.unwrap()
                && delta.contains("working")
            {
                break;
            }
        }
    })
    .await
    .expect("the first request starts streaming");

    harness
        .client
        .send_observed(ClientCommand::SelectModel {
            session_id: harness.session_id.clone(),
            model: ModelRef::new("mock", "notools"),
        })
        .await
        .expect("the selection is committed");
    release_first.notify_waiters();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RuntimeEvent::AssistantTextDelta { delta, .. } = events.recv().await.unwrap()
                && delta.contains("still old")
            {
                break;
            }
        }
    })
    .await
    .expect("the turn continues on its model");

    let first = harness.client.snapshot(&harness.session_id).await.unwrap();
    assert!(matches!(
        first.model_switch,
        Some(leveler_client_protocol::UiModelSwitch {
            state: leveler_client_protocol::UiModelSwitchState::Rejected,
            ..
        })
    ));
    // Another session on the same application carries no switch state and no
    // committed choice from session one.
    let other_session = harness
        .app
        .create_session(&ModelRef::new("mock", "m"), "other goal")
        .await
        .unwrap();
    let other = harness.client.snapshot(&other_session).await.unwrap();
    assert_eq!(other.model_switch, None);
    assert_eq!(other.configured_model, Some(ModelRef::new("mock", "m")));
    assert_eq!(other.model, Some(ModelRef::new("mock", "m")));

    release_second.notify_waiters();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if matches!(
                events.recv().await.unwrap(),
                RuntimeEvent::TurnCompleted | RuntimeEvent::TurnAnswered
            ) {
                break;
            }
        }
    })
    .await
    .expect("the turn completes");
    let settled = harness.client.snapshot(&harness.session_id).await.unwrap();
    assert_eq!(
        settled.model_switch, None,
        "the rejection lived only with the turn that rejected it"
    );
    assert_eq!(
        settled.configured_model,
        Some(ModelRef::new("mock", "notools")),
        "the committed choice survives the turn"
    );
}

/// A committed selection whose profile the running turn's fixed configuration
/// generation cannot resolve is rejected explicitly; the turn continues on its
/// model and the committed choice stays for the next turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unresolvable_profile_selection_is_rejected_with_structured_state() {
    let release_first = Arc::new(tokio::sync::Notify::new());
    let release_second = Arc::new(tokio::sync::Notify::new());
    let harness = harness(vec![
        MockResponse::GatedSse {
            first: delta_frame("working"),
            tail: tool_call_tail("c-read", "read", serde_json::json!({"path": "probe.txt"})),
            release: release_first.clone(),
        },
        MockResponse::GatedSse {
            first: delta_frame("still old"),
            tail: stop_tail(),
            release: release_second.clone(),
        },
    ])
    .await;
    std::fs::write(harness._tmp.path().join("probe.txt"), "probe contents\n").unwrap();
    let mut events = harness.client.subscribe_session(&harness.session_id);

    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session_id.clone(),
            content: "read the probe".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RuntimeEvent::AssistantTextDelta { delta, .. } = events.recv().await.unwrap()
                && delta.contains("working")
            {
                break;
            }
        }
    })
    .await
    .expect("the first request starts streaming");

    // A new model added by a config reload IS selectable by the runtime, but
    // the running turn keeps the config generation it started with.
    std::fs::write(
        harness._tmp.path().join("configs/models/late.yaml"),
        r#"
id: late
provider: mock
model_id: model-late
protocol: openai_chat
capabilities:
  streaming: true
  tool_calling: true
  parallel_tool_calls: false
  structured_output: true
  reasoning: false
  vision: false
limits:
  context_window: 131072
  reliable_context: 65536
  max_output_tokens: 1024
  max_tool_schema_bytes: 8192
  max_parallel_tool_calls: 1
compatibility:
  synthesize_tool_call_ids: true
  drop_unsupported_fields: true
"#,
    )
    .unwrap();
    let outcome = harness.app.reload_config(ReloadOrigin::Command, true).await;
    assert!(
        matches!(outcome, ReloadOutcome::Applied(_)),
        "the reload must apply: {outcome:?}"
    );
    harness
        .client
        .send_observed(ClientCommand::SelectModel {
            session_id: harness.session_id.clone(),
            model: ModelRef::new("mock", "late"),
        })
        .await
        .expect("the selection is committed");
    release_first.notify_waiters();

    let mut refusal = None;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap() {
                RuntimeEvent::AssistantTextDelta { delta, .. } if delta.contains("still old") => {
                    break;
                }
                RuntimeEvent::Notification { message, .. } if message.contains("模型未切换") =>
                {
                    refusal = Some(message);
                }
                RuntimeEvent::TurnFailed { .. } => panic!("the rejection must not fail the turn"),
                _ => {}
            }
        }
    })
    .await
    .expect("the turn keeps its model");
    let refusal = refusal.expect("the refusal is reported");
    assert!(
        refusal.contains("配置"),
        "the refusal names the profile resolution failure: {refusal}"
    );
    let snapshot = harness.client.snapshot(&harness.session_id).await.unwrap();
    assert_eq!(snapshot.model, Some(ModelRef::new("mock", "m")));
    assert_eq!(
        snapshot.configured_model,
        Some(ModelRef::new("mock", "late"))
    );
    assert!(
        matches!(
            snapshot.model_switch,
            Some(leveler_client_protocol::UiModelSwitch {
                state: leveler_client_protocol::UiModelSwitchState::Rejected,
                rejection: Some(
                    leveler_client_protocol::UiModelSwitchRejection::ProfileUnavailable
                ),
                ..
            })
        ),
        "the profile failure is structured: {:?}",
        snapshot.model_switch
    );
    release_second.notify_waiters();
    let _ = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if matches!(
                events.recv().await.unwrap(),
                RuntimeEvent::TurnCompleted | RuntimeEvent::TurnAnswered
            ) {
                break;
            }
        }
    })
    .await;

    let bodies = harness._server.request_bodies().await;
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    assert!(bodies[1].contains("\"model\":\"model-m\""));
    assert!(!bodies.iter().any(|body| body.contains("model-late")));
}

/// A selection that cannot receive images the conversation already contains is
/// rejected explicitly without dropping the picture; the turn continues on its
/// vision model.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_vision_less_selection_is_rejected_and_the_picture_is_preserved() {
    let release_first = Arc::new(tokio::sync::Notify::new());
    let release_second = Arc::new(tokio::sync::Notify::new());
    let harness = harness_for_model(
        vec![
            MockResponse::GatedSse {
                first: delta_frame("working"),
                tail: tool_call_tail("c-read", "read", serde_json::json!({"path": "probe.txt"})),
                release: release_first.clone(),
            },
            MockResponse::GatedSse {
                first: delta_frame("still old"),
                tail: stop_tail(),
                release: release_second.clone(),
            },
        ],
        "vision",
    )
    .await;
    std::fs::write(harness._tmp.path().join("probe.txt"), "probe contents\n").unwrap();
    let attachment = add_picture(&harness.client, &harness.session_id).await;
    let mut events = harness.client.subscribe_session(&harness.session_id);

    harness
        .client
        .send(ClientCommand::SubmitMessage {
            session_id: harness.session_id.clone(),
            content: "look at this picture and read the probe".into(),
            attachments: vec![attachment],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RuntimeEvent::AssistantTextDelta { delta, .. } = events.recv().await.unwrap()
                && delta.contains("working")
            {
                break;
            }
        }
    })
    .await
    .expect("the vision request starts streaming");

    harness
        .client
        .send_observed(ClientCommand::SelectModel {
            session_id: harness.session_id.clone(),
            model: ModelRef::new("mock", "other"),
        })
        .await
        .expect("the selection is committed");
    release_first.notify_waiters();

    let mut refusal = None;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap() {
                RuntimeEvent::AssistantTextDelta { delta, .. } if delta.contains("still old") => {
                    break;
                }
                RuntimeEvent::Notification { message, .. } if message.contains("模型未切换") =>
                {
                    refusal = Some(message);
                }
                RuntimeEvent::TurnFailed { .. } => panic!("the rejection must not fail the turn"),
                _ => {}
            }
        }
    })
    .await
    .expect("the turn continues on its vision model");
    let refusal = refusal.expect("the refusal is reported");
    assert!(
        refusal.contains("图片"),
        "the refusal names the image capability: {refusal}"
    );
    let snapshot = harness.client.snapshot(&harness.session_id).await.unwrap();
    assert_eq!(snapshot.model, Some(ModelRef::new("mock", "vision")));
    assert_eq!(
        snapshot.configured_model,
        Some(ModelRef::new("mock", "other"))
    );
    assert!(
        matches!(
            snapshot.model_switch,
            Some(leveler_client_protocol::UiModelSwitch {
                state: leveler_client_protocol::UiModelSwitchState::Rejected,
                rejection: Some(leveler_client_protocol::UiModelSwitchRejection::ImagesUnsupported),
                ..
            })
        ),
        "the image rejection is structured: {:?}",
        snapshot.model_switch
    );
    release_second.notify_waiters();
    let _ = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if matches!(
                events.recv().await.unwrap(),
                RuntimeEvent::TurnCompleted | RuntimeEvent::TurnAnswered
            ) {
                break;
            }
        }
    })
    .await;

    let bodies = harness._server.request_bodies().await;
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    assert!(bodies[1].contains("\"model\":\"model-vision\""));
    assert!(
        bodies[1].contains("image_url"),
        "the picture stays in the continued request: {}",
        bodies[1]
    );
    assert!(bodies[1].contains("probe contents"));
    assert!(!bodies.iter().any(|body| body.contains("model-other")));
}
