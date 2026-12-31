//! Cancellation and usage accounting across the foreground, capture and
//! compaction boundaries. The request head, not the token totals, identifies
//! an exchange. The mock server handles no traffic outside this test.
use std::sync::Arc;
use std::time::Duration;

use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_core::SessionId;
use leveler_model::{Message, ModelRef, Role};
use leveler_storage::{MessageRepository, ModelCallKind, ModelRequestRepository};
use leveler_test_support::MockResponse;
use tokio::sync::Notify;

#[path = "support/msm_local.rs"]
mod msm_local;
use msm_local::LocalApp;

async fn dispatched(app: &LocalApp, before: usize) {
    tokio::time::timeout(Duration::from_secs(15), async {
        while app.server.request_count() == before {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the provider must receive the request");
    assert_eq!(app.server.request_count(), before + 1);
}

async fn send(app: &LocalApp, command: ClientCommand) {
    app.client.send(command).await.unwrap();
}

async fn cancel(app: &LocalApp, session: &SessionId) {
    send(
        app,
        ClientCommand::CancelCurrentTurn {
            session_id: session.clone(),
        },
    )
    .await;
}

async fn round(app: &LocalApp, session: &SessionId) {
    send(
        app,
        ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "A synthetic release rehearsal is scheduled for Friday.".to_owned(),
            attachments: vec![],
        },
    )
    .await;
}

async fn scripted(app: &LocalApp, response: MockResponse) -> usize {
    app.server.clear().await;
    app.server.push(response).await;
    app.server.request_count()
}

async fn check_usage(
    app: &LocalApp,
    session: &SessionId,
    index: usize,
    kind: ModelCallKind,
    cancelled: bool,
) {
    let db = app.app.open_database().await.unwrap();
    let rows = ModelRequestRepository::new(&db)
        .load_for_session(session)
        .await
        .unwrap();
    let rows = rows.iter().filter(|r| r.kind == kind).collect::<Vec<_>>();
    assert_eq!(rows.len(), 1, "{kind:?} dispatched once");
    let row = rows[0];
    if cancelled {
        assert_eq!(row.error_kind.as_deref(), Some("cancelled"));
        assert!(row.input_tokens > 0 || row.estimated_tokens.is_some_and(|estimate| estimate > 0));
    } else {
        assert_eq!((row.input_tokens, row.output_tokens), (55, 3));
        assert_eq!(row.estimated_tokens, None);
    }
    let id = row
        .provider_request_id
        .as_ref()
        .expect("retain the local request ID");
    let header = format!("x-client-request-id: {id}");
    let heads = app.server.request_heads().await;
    assert!(
        heads[index]
            .lines()
            .any(|line| line.eq_ignore_ascii_case(&header))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn in_flight_cancellation_keeps_attempts_and_late_usage_cannot_charge_again() {
    let app = msm_local::local_app("msm-usage").await;
    assert!(app.home.join("config.toml").is_file());
    tokio::time::timeout(Duration::from_secs(90), exercise(&app))
        .await
        .unwrap();
}

async fn exercise(app: &LocalApp) {
    let model = ModelRef::new("mock", "m");
    let db = app.app.open_database().await.unwrap();
    let mut rx = app.client.subscribe();
    let text = r#"{"choices":[{"delta":{"content":"Received."},"finish_reason":"stop"}]}"#;
    let usage = r#"{"choices":[],"usage":{"prompt_tokens":55,"completion_tokens":3}}"#;
    let before = scripted(app, MockResponse::sse(&[text, usage])).await;
    round(app, &app.session).await;
    loop {
        match rx.recv().await.unwrap() {
            RuntimeEvent::TurnCompleted
            | RuntimeEvent::TurnAnswered
            | RuntimeEvent::TurnCompletedWithWarnings { .. } => break,
            RuntimeEvent::TurnFailed { error, .. } => panic!("warm-up failed: {error}"),
            _ => {}
        }
    }
    check_usage(app, &app.session, before, ModelCallKind::Round, false).await;

    let before = scripted(app, MockResponse::NeverResponds).await;
    send(
        app,
        ClientCommand::FlushMemory {
            session_id: app.session.clone(),
            query_id: None,
        },
    )
    .await;
    dispatched(app, before).await;
    assert!(app.server.request_bodies().await[before].contains("record_memory_observations"));
    app.app.memory().shutdown_workers().await;
    loop {
        if let RuntimeEvent::MemoryActionFinished { result, .. } = rx.recv().await.unwrap() {
            assert!(
                !result.ok,
                "cancelled capture must not be acknowledged as drained"
            );
            break;
        }
    }
    check_usage(
        app,
        &app.session,
        before,
        ModelCallKind::MemoryCapture,
        true,
    )
    .await;

    let session = app.app.create_session(&model, "compaction").await.unwrap();
    let messages = MessageRepository::new(&db);
    let history = (0..6)
        .map(|i| {
            let role = if i % 2 == 0 {
                Role::User
            } else {
                Role::Assistant
            };
            serde_json::to_string(&Message::text(role, format!("fixture {i}"))).unwrap()
        })
        .collect::<Vec<_>>();
    messages
        .append(&session, &history, leveler_core::now())
        .await
        .unwrap();
    let history = messages.load(&session).await.unwrap();
    assert_eq!(history.len(), 6);
    let before = scripted(app, MockResponse::NeverResponds).await;
    send(
        app,
        ClientCommand::CompactContext {
            session_id: session.clone(),
        },
    )
    .await;
    dispatched(app, before).await;
    cancel(app, &session).await;
    loop {
        match rx.recv().await.unwrap() {
            RuntimeEvent::TurnFailed { .. } | RuntimeEvent::TurnCancelled => break,
            RuntimeEvent::ContextCompacted { .. } => panic!("cancelled compaction committed"),
            _ => {}
        }
    }
    assert_eq!(messages.load(&session).await.unwrap(), history);
    check_usage(app, &session, before, ModelCallKind::Compaction, true).await;

    for stream_started in [false, true] {
        let session = app.app.create_session(&model, "cancel").await.unwrap();
        let release = Arc::new(Notify::new());
        let response = if stream_started {
            let delta = r#"{"choices":[{"delta":{"content":"Partial"}}]}"#;
            MockResponse::GatedSse {
                first: format!("data: {delta}\n\n"),
                tail: format!("data: {usage}\n\ndata: [DONE]\n\n"),
                release: release.clone(),
            }
        } else {
            MockResponse::NeverResponds
        };
        let before = scripted(app, response).await;
        round(app, &session).await;
        dispatched(app, before).await;
        if stream_started {
            while !matches!(
                rx.recv().await.unwrap(),
                RuntimeEvent::AssistantTextDelta { .. }
            ) {}
        }
        cancel(app, &session).await;
        while !matches!(rx.recv().await.unwrap(), RuntimeEvent::TurnCancelled) {}
        release.notify_one();
        check_usage(app, &session, before, ModelCallKind::Round, true).await;
        assert_eq!(
            app.server.request_count(),
            before + 1,
            "no retry after stop"
        );
    }
    app.app.memory().shutdown_workers().await;
}
