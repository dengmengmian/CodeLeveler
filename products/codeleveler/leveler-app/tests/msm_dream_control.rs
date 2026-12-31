//! F6: memory Dream pause / resume / cancel controls.
//!
//! Pause is persisted per Space and blocks manual/automatic Dream without a
//! model request. Cancel aborts an in-flight pass before its plan is applied
//! and clears the request so the next pass runs normally.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_core::SessionId;
use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note,
};
use leveler_mindspace::model::{NodeStatus, NodeTrust, now_utc_rfc3339};
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, StateStore};
use leveler_storage::{ModelCallKind, ModelRequestRepository};
use leveler_test_support::{MockResponse, MockServer};
use tokio::sync::Notify;

#[path = "support/msm_local.rs"]
mod msm_local;

struct Harness {
    home: PathBuf,
    server: MockServer,
    app: Arc<Application>,
    client: Arc<InProcessRuntimeClient>,
    session: SessionId,
    space_id: String,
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

async fn harness() -> Harness {
    let msm_local::LocalApp {
        home,
        app,
        client,
        server,
        session,
    } = msm_local::local_app("msm-dream-control").await;
    // Initialize the Space through the product path.
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RememberMemory {
            session_id: session.clone(),
            query_id: None,
            content: "Explicit user note to initialize the Space.".to_owned(),
        })
        .await
        .unwrap();
    loop {
        match rx.recv().await.unwrap() {
            RuntimeEvent::MemoryActionFinished { result, .. } => {
                assert!(result.ok, "{result:?}");
                break;
            }
            _ => continue,
        }
    }
    let config =
        MindSpaceConfig::for_paths(home.join("mindspace/vault"), home.join("mindspace/state"));
    let state = StateStore::open_existing(&config.state_db_path()).unwrap();
    let space_id = state.list_spaces().unwrap()[0].space_id.clone();
    let service = MindSpaceService::open_existing(&config, Some(&space_id)).unwrap();
    let actor = MemoryActor {
        principal: "usr_local".to_owned(),
        actor: "capture".to_owned(),
        session_id: None,
        model: None,
    };
    for (title, body) in [
        ("梦控事实一", "Capture fact one about the fixture build."),
        ("梦控事实二", "Capture fact two about the fixture format."),
    ] {
        let mut draft = MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            title,
            body,
        );
        draft.status = NodeStatus::Active;
        draft.trust = NodeTrust::EvidenceBacked;
        create_memory_note(&service, draft, &actor, &now_utc_rfc3339(), false).unwrap();
    }
    Harness {
        home,
        server,
        app,
        client,
        session,
        space_id,
    }
}

impl Harness {
    async fn run_dream(&self) -> leveler_client_protocol::UiMemoryActionResult {
        let query_id = leveler_client_protocol::CommandId::generate();
        let mut rx = self.client.subscribe();
        self.client
            .send(ClientCommand::RunMemoryDream {
                session_id: self.session.clone(),
                query_id: Some(query_id.clone()),
                batch: false,
            })
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, rx.recv()).await {
                Ok(Ok(RuntimeEvent::MemoryActionFinished { result, .. })) => return result,
                Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                    continue;
                }
                other => panic!("Dream command did not settle: {other:?}"),
            }
        }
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
        let vault = self.home.join("mindspace/vault");
        let mut out = Vec::new();
        walk(&vault, &vault, &mut out);
        out.retain(|(path, _)| path.starts_with("06-Memory/"));
        out.sort();
        out
    }

    async fn seed_note(&self, title: &str, body: &str) {
        let config = MindSpaceConfig::for_paths(
            self.home.join("mindspace/vault"),
            self.home.join("mindspace/state"),
        );
        let service = MindSpaceService::open_existing(&config, Some(&self.space_id)).unwrap();
        let mut draft = MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            title,
            body,
        );
        draft.status = NodeStatus::Active;
        draft.trust = NodeTrust::EvidenceBacked;
        let actor = MemoryActor {
            principal: "usr_local".to_owned(),
            actor: "capture".to_owned(),
            session_id: None,
            model: None,
        };
        create_memory_note(&service, draft, &actor, &now_utc_rfc3339(), false).unwrap();
    }

    async fn dream_request_count(&self) -> usize {
        let db = self.app.open_database().await.unwrap();
        ModelRequestRepository::new(&db)
            .load_for_session(&self.session)
            .await
            .unwrap()
            .iter()
            .filter(|record| record.kind == ModelCallKind::MemoryDream)
            .count()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dream_pause_resume_and_cancel_controls() {
    let harness = harness().await;
    harness.server.clear().await;

    // --- Pause blocks Dream without a model request; resume restores it. ---
    assert!(harness.app.memory().pause_dream().await.unwrap());
    let status = harness.app.memory().dream_status().await.unwrap();
    assert_eq!(status["paused"], true, "{status}");
    let skipped = harness.run_dream().await;
    assert!(!skipped.ok, "{skipped:?}");
    assert!(skipped.message.contains("paused"), "{skipped:?}");
    assert_eq!(
        harness.server.request_count(),
        0,
        "a paused Dream must not spend a model request"
    );
    // A second pause is idempotent; resume reports the transition once.
    assert!(!harness.app.memory().pause_dream().await.unwrap());
    assert!(harness.app.memory().resume_dream().await.unwrap());
    assert!(!harness.app.memory().resume_dream().await.unwrap());

    harness
        .server
        .push(dream_response(serde_json::json!([])))
        .await;
    let ran = harness.run_dream().await;
    assert!(ran.ok, "Dream after resume: {ran:?}");
    assert_eq!(
        harness.dream_request_count().await,
        1,
        "one Dream call after resume"
    );
    let status = harness.app.memory().dream_status().await.unwrap();
    assert_eq!(status["paused"], false, "{status}");
    assert_eq!(status["cancel_requested"], false, "{status}");
    assert!(status["last_dream_at"].is_string(), "{status}");

    // --- Cancel aborts an in-flight pass before apply; the next pass runs. ---
    harness
        .seed_note(
            "梦控事实三",
            "Capture fact three about the fixture archive.",
        )
        .await;
    harness
        .seed_note("梦控事实四", "Capture fact four about the fixture archive.")
        .await;
    let before = harness.memory_files();
    assert!(!harness.app.memory().cancel_dream().await.unwrap());

    harness.server.clear().await;
    let release = Arc::new(Notify::new());
    let frame = serde_json::json!({"choices": [{"delta": {"content": "working"}}]}).to_string();
    harness
        .server
        .push(MockResponse::GatedSse {
            first: format!("data: {frame}\n\n"),
            tail: "data: [DONE]\n\n".to_owned(),
            release: release.clone(),
        })
        .await;

    let requests_before_phase = harness.server.request_count();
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

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while harness.server.request_count() == requests_before_phase {
        assert!(
            tokio::time::Instant::now() < deadline,
            "Dream request never started"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        harness.app.memory().cancel_dream().await.unwrap(),
        "cancel must target the running pass"
    );
    release.notify_waiters();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let result = loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::MemoryActionFinished { result, .. })) => break result,
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("cancelled Dream did not settle: {other:?}"),
        }
    };
    assert!(!result.ok, "{result:?}");
    assert!(
        result.message.contains("cancelled"),
        "cancel must be reported as cancelled, not a generic failure: {result:?}"
    );
    assert_eq!(
        harness.memory_files(),
        before,
        "cancelled Dream applied changes"
    );
    assert_eq!(
        harness.dream_request_count().await,
        2,
        "the in-flight call is accounted"
    );
    let db = harness.app.open_database().await.unwrap();
    let cancelled = ModelRequestRepository::new(&db)
        .load_for_session(&harness.session)
        .await
        .unwrap()
        .into_iter()
        .find(|record| record.kind == ModelCallKind::MemoryDream && record.error_kind.is_some())
        .expect("cancelled Dream ledger row");
    assert!(
        cancelled.input_tokens > 0 || cancelled.estimated_tokens.is_some_and(|tokens| tokens > 0),
        "a dispatched request keeps usage or its input estimate"
    );
    let cancelled_id = cancelled.provider_request_id.expect("cancelled request id");
    assert!(
        harness
            .server
            .request_heads()
            .await
            .last()
            .unwrap()
            .lines()
            .any(|line| {
                line.eq_ignore_ascii_case(&format!("x-client-request-id: {cancelled_id}"))
            }),
        "the cancelled row must match the actual dispatched request"
    );
    let status = harness.app.memory().dream_status().await.unwrap();
    assert_eq!(status["cancel_requested"], false, "{status}");
    assert_eq!(status["running"], false, "{status}");

    // The next pass runs normally from the unadvanced cursor.
    harness.server.clear().await;
    harness
        .server
        .push(dream_response(serde_json::json!([])))
        .await;
    let ran = harness.run_dream().await;
    assert!(ran.ok, "Dream after cancel: {ran:?}");
    assert_eq!(harness.dream_request_count().await, 3);
    assert_eq!(
        harness.memory_files(),
        before,
        "noop Dream leaves notes unchanged"
    );

    // A CLI pass has no session owner. A valid model response must settle
    // in the global ledger even if no session was selected.
    harness
        .seed_note("CLI sample", "Fixture on the CLI route")
        .await;
    harness.server.clear().await;
    harness
        .server
        .push(dream_response(serde_json::json!([])))
        .await;
    let (ok, message) = harness.app.memory().dream_memory().await.unwrap();
    assert!(ok, "CLI Dream: {message}");
    let cli_calls: i64 = rusqlite::Connection::open_with_flags(
        harness.home.join("state/sessions.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap()
    .query_row(
        "SELECT COUNT(*) FROM model_requests WHERE session_id IS NULL AND kind = 'memory_dream' AND input_tokens = 200 AND output_tokens = 50",
        [],
        |row| row.get(0),
    )
    .unwrap();
    assert_eq!(cli_calls, 1);
    assert_eq!(harness.dream_request_count().await, 3);

    // A rejected application still paid for inference. A failed exchange
    // keeps its input estimate, while an invalid tool call keeps actual usage.
    harness
        .seed_note("Retry", "A new fixture for failed attempts.")
        .await;
    let before = harness.memory_files();
    for response in [
        MockResponse::Status {
            code: 400,
            body: r#"{"error":{"message":"test rejection"}}"#.to_owned(),
        },
        MockResponse::TruncatedBody {
            body: r#"{"choices":["#.to_owned(),
            content_type: "application/json".to_owned(),
        },
        dream_response(serde_json::json!([{"op":"archive","paths":["absent.md"]}])),
    ] {
        harness.server.clear().await;
        harness.server.push(response).await;
        let result = harness.run_dream().await;
        assert!(!result.ok, "{result:?}");
        assert_eq!(harness.memory_files(), before);
    }
    harness.server.clear().await;
    harness
        .server
        .push(dream_response(serde_json::json!([])))
        .await;
    let recovered = harness.run_dream().await;
    assert!(recovered.ok, "{recovered:?}");
    let records = ModelRequestRepository::new(&db)
        .load_for_session(&harness.session)
        .await
        .unwrap()
        .into_iter()
        .filter(|row| row.kind == ModelCallKind::MemoryDream)
        .collect::<Vec<_>>();
    assert_eq!(records.len(), 7);
    assert_eq!(
        records
            .iter()
            .filter(|row| row.error_kind.is_some())
            .count(),
        3
    );
    assert_eq!(
        records
            .iter()
            .filter(|row| row.input_tokens == 200 && row.output_tokens == 50)
            .count(),
        4
    );
    assert!(
        records
            .iter()
            .filter(|row| row.error_kind.is_some())
            .all(|row| {
                row.input_tokens > 0 || row.estimated_tokens.is_some_and(|tokens| tokens > 0)
            })
    );
    let no_change = harness.run_dream().await;
    assert!(!no_change.ok && no_change.message.contains("no new memory content"));
    assert_eq!(harness.dream_request_count().await, 7);
    let heads = harness.server.request_heads().await;
    let ids = records
        .iter()
        .map(|row| row.provider_request_id.as_ref().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(ids.len(), 7);
    for id in ids {
        let header = format!("x-client-request-id: {id}");
        assert_eq!(
            heads
                .iter()
                .filter(|head| { head.lines().any(|line| line.eq_ignore_ascii_case(&header)) })
                .count(),
            1,
            "each charge must identify exactly one exchange"
        );
    }
}
