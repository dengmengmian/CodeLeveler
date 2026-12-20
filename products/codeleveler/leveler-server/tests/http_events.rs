//! P3 HTTP contract: SSE snapshot + events, reconnect, disconnect continuation,
//! approvals (allow/deny/replay/cross-session/admin), clarifications, trust.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{
    ADMIN_TOKEN, READ_TOKEN, Running, WRITE_TOKEN, create_session, fixture, start_fixture,
    wait_snapshot, write_mock_config,
};
use leveler_test_support::{MockResponse, MockServer};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::sync::Notify;

struct SseEvent {
    event: String,
    data: String,
}

struct SseStream {
    response: reqwest::Response,
    buffer: String,
}

impl SseStream {
    async fn next(&mut self) -> Option<SseEvent> {
        loop {
            if let Some(index) = self.buffer.find("\n\n") {
                let block = self.buffer[..index].to_string();
                self.buffer.drain(..index + 2);
                if let Some(event) = parse_sse_block(&block) {
                    return Some(event);
                }
                continue;
            }
            match tokio::time::timeout(Duration::from_secs(10), self.response.chunk()).await {
                Ok(Ok(Some(chunk))) => {
                    self.buffer.push_str(&String::from_utf8_lossy(&chunk));
                }
                _ => return None,
            }
        }
    }
}

fn is_terminal_event(data: &str) -> bool {
    [
        "turn_completed",
        "turn_answered",
        "turn_failed",
        "turn_cancelled",
        "turn_interrupted",
        "turn_incomplete",
        "turn_blocked",
    ]
    .iter()
    .any(|name| data.contains(&format!("\"{name}\"")))
}

fn parse_sse_block(block: &str) -> Option<SseEvent> {
    let mut event = String::new();
    let mut data = String::new();
    let mut has_data = false;
    for line in block.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        if let Some(value) = line.strip_prefix("event:") {
            event = value.trim().to_string();
        } else if let Some(value) = line.strip_prefix("data:") {
            if has_data {
                data.push('\n');
            }
            data.push_str(value.trim_start());
            has_data = true;
        }
    }
    has_data.then_some(SseEvent { event, data })
}

async fn open_sse(run: &Running, session_id: &str, token: &str) -> SseStream {
    let response = run
        .client
        .get(format!("{}/v1/sessions/{session_id}/events", run.base))
        .bearer_auth(token)
        .header("accept", "text/event-stream")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    SseStream {
        response,
        buffer: String::new(),
    }
}

async fn next_event_matching<F>(stream: &mut SseStream, label: &str, mut predicate: F) -> SseEvent
where
    F: FnMut(&SseEvent) -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut seen = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "timeout waiting for {label}; seen {seen:?}"
        );
        match tokio::time::timeout(remaining, stream.next()).await {
            Ok(Some(event)) => {
                seen.push(format!(
                    "{}:{}",
                    event.event,
                    event.data.chars().take(80).collect::<String>()
                ));
                if predicate(&event) {
                    return event;
                }
            }
            Ok(None) => panic!("SSE stream closed while waiting for {label}; seen {seen:?}"),
            Err(_) => panic!("timeout waiting for {label}; seen {seen:?}"),
        }
    }
}

fn sse_text(content: &str) -> MockResponse {
    let frame =
        json!({"choices": [{"delta": {"content": content}, "finish_reason": "stop"}]}).to_string();
    MockResponse::Sse {
        body: format!("data: {frame}\n\ndata: [DONE]\n\n"),
    }
}

fn sse_tool_call(id: &str, name: &str, arguments: Value) -> MockResponse {
    let call = json!({"choices": [{"delta": {"tool_calls": [{
        "index": 0,
        "id": id,
        "type": "function",
        "function": {"name": name, "arguments": arguments.to_string()}
    }]}}]})
    .to_string();
    let finish = json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string();
    MockResponse::Sse {
        body: format!("data: {call}\n\ndata: {finish}\n\ndata: [DONE]\n\n"),
    }
}

fn gated_text(release: Arc<Notify>, first: &str, tail: &str) -> MockResponse {
    let first_frame = json!({"choices": [{"delta": {"content": first}}]}).to_string();
    let tail_frame =
        json!({"choices": [{"delta": {"content": tail}, "finish_reason": "stop"}]}).to_string();
    MockResponse::GatedSse {
        first: format!("data: {first_frame}\n\n"),
        tail: format!("data: {tail_frame}\n\ndata: [DONE]\n\n"),
        release,
    }
}

fn clarification_call() -> MockResponse {
    let arguments = json!({
        "question": "Proceed?",
        "questions": [{
            "header": "Confirm",
            "question": "Proceed with the task?",
            "kind": "single",
            "options": ["yes", "no"]
        }]
    });
    sse_tool_call("call-clarify", "request_user_input", arguments)
}

#[tokio::test]
async fn sse_snapshot_events_reconnect_and_disconnect_continuation() {
    let release_one = Arc::new(Notify::new());
    let release_two = Arc::new(Notify::new());
    let server = MockServer::start(vec![
        gated_text(release_one.clone(), "partial ", "answer"),
        gated_text(release_two.clone(), "cancel ", "tail"),
    ])
    .await;
    let fx = fixture();
    write_mock_config(&fx.home_path, &server.base_url());
    let run = start_fixture(&fx).await;

    let session_id = create_session(&run, "sse-session", "streaming").await["session"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Authorization and existence are checked before the stream opens.
    let unauth = run
        .client
        .get(format!("{}/v1/sessions/{session_id}/events", run.base))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);
    let unknown = run
        .client
        .get(format!("{}/v1/sessions/missing/events", run.base))
        .bearer_auth(READ_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        unknown.json::<Value>().await.unwrap()["error"]["code"],
        "session_not_found"
    );

    let mut stream = open_sse(&run, &session_id, READ_TOKEN).await;
    let first = stream.next().await.expect("snapshot frame");
    assert_eq!(first.event, "snapshot");
    let snapshot: Value = serde_json::from_str(&first.data).unwrap();
    assert_eq!(snapshot["id"], session_id);
    assert!(snapshot.get("preview_path").is_none());

    // Submit a turn whose model response is gated open.
    let accepted = run
        .client
        .post(format!("{}/v1/sessions/{session_id}/messages", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "sse-msg-1")
        .json(&json!({"content": "stream please"}))
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);

    let delta = next_event_matching(&mut stream, "assistant_text_delta", |event| {
        event.event == "runtime_event" && event.data.contains("\"assistant_text_delta\"")
    })
    .await;
    assert!(delta.data.contains("partial"), "{}", delta.data);

    // Client disconnects mid-turn; the turn must keep executing.
    drop(stream);
    release_one.notify_one();
    let snap = wait_snapshot(&run, &session_id, |snap| {
        snap["task_status"].as_str() != Some("running")
            && snap["messages"]
                .as_array()
                .is_some_and(|messages| messages.iter().any(|m| m.to_string().contains("answer")))
    })
    .await;
    assert_eq!(server.request_count(), 1);

    // Reconnect: first frame is an authoritative snapshot with the completed
    // state, ids restart at 1.
    let mut stream = open_sse(&run, &session_id, READ_TOKEN).await;
    let first = stream.next().await.expect("snapshot frame");
    assert_eq!(first.event, "snapshot");
    let reconnected: Value = serde_json::from_str(&first.data).unwrap();
    assert_eq!(reconnected["id"], session_id);
    assert_eq!(reconnected["task_status"], snap["task_status"]);
    assert!(
        reconnected["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m.to_string().contains("partial answer"))
            || reconnected.to_string().contains("answer")
    );

    // Cancellation while running is accepted and settles at a terminal.
    let accepted = run
        .client
        .post(format!("{}/v1/sessions/{session_id}/messages", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "sse-msg-2")
        .json(&json!({"content": "cancel this"}))
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    next_event_matching(&mut stream, "second delta", |event| {
        event.event == "runtime_event" && event.data.contains("cancel ")
    })
    .await;
    let cancel = run
        .client
        .post(format!(
            "{}/v1/sessions/{session_id}/turns/cancel",
            run.base
        ))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "cancel-1")
        .send()
        .await
        .unwrap();
    assert_eq!(cancel.status(), StatusCode::ACCEPTED);
    release_two.notify_one();
    let terminal = next_event_matching(&mut stream, "turn terminal", |event| {
        event.event == "runtime_event"
            && (event.data.contains("\"turn_interrupted\"")
                || event.data.contains("\"turn_cancelled\"")
                || event.data.contains("\"turn_failed\"")
                || event.data.contains("\"turn_completed\""))
    })
    .await;
    assert!(
        terminal.data.contains("turn_interrupted")
            || terminal.data.contains("turn_cancelled")
            || terminal.data.contains("turn_failed"),
        "cancel must not silently report success: {}",
        terminal.data
    );
}

#[tokio::test]
async fn approvals_over_http_allow_deny_replay_cross_session_and_admin_scope() {
    let fx = fixture();
    let approve_file = fx.repo.join("approve-me.txt");
    let deny_file = fx.repo.join("deny-me.txt");
    std::fs::write(&approve_file, "remove me").unwrap();
    std::fs::write(&deny_file, "keep me").unwrap();
    let server = MockServer::start(vec![
        sse_tool_call(
            "call-rm-a",
            "command",
            json!({"command": format!("rm -f {}", approve_file.display())}),
        ),
        sse_text("removed after approval"),
        sse_tool_call(
            "call-rm-b",
            "command",
            json!({"command": format!("rm -f {}", deny_file.display())}),
        ),
        sse_text("kept after denial"),
    ])
    .await;
    write_mock_config(&fx.home_path, &server.base_url());
    let run = start_fixture(&fx).await;
    let session_a = create_session(&run, "approval-a", "approve").await["session"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let session_b = create_session(&run, "approval-b", "deny").await["session"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Session A: approval requested on the SSE stream.
    let mut stream_a = open_sse(&run, &session_a, READ_TOKEN).await;
    stream_a.next().await.unwrap();
    let accepted = run
        .client
        .post(format!("{}/v1/sessions/{session_a}/messages", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "approval-msg-a")
        .json(&json!({"content": "remove the file"}))
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    let requested = next_event_matching(&mut stream_a, "approval_requested", |event| {
        event.event == "runtime_event" && event.data.contains("\"approval_requested\"")
    })
    .await;
    let event: Value = serde_json::from_str(&requested.data).unwrap();
    let approval_id = event["request"]["id"].as_str().unwrap().to_string();
    assert_eq!(event["type"], "approval_requested");
    assert!(event["request"]["tool"].is_string());
    let snap = wait_snapshot(&run, &session_a, |snap| {
        snap["pending_interactions"]
            .as_array()
            .is_some_and(|items| items.iter().any(|i| i["request"]["id"] == approval_id))
    })
    .await;
    assert!(snap.to_string().contains(&approval_id));

    // Read token cannot decide; admin-only persistent decisions are refused by
    // policy and by the request's own availability.
    let read_decision = run
        .client
        .post(format!(
            "{}/v1/sessions/{session_a}/approvals/{approval_id}/decision",
            run.base
        ))
        .bearer_auth(READ_TOKEN)
        .header("idempotency-key", "approval-read")
        .json(&json!({"decision": "approve_once"}))
        .send()
        .await
        .unwrap();
    assert_eq!(read_decision.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        read_decision.json::<Value>().await.unwrap()["error"]["code"],
        "forbidden"
    );

    let policy_decision = run
        .client
        .post(format!(
            "{}/v1/sessions/{session_a}/approvals/{approval_id}/decision",
            run.base
        ))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "approval-write-always")
        .json(&json!({"decision": "approve_always"}))
        .send()
        .await
        .unwrap();
    assert_eq!(policy_decision.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        policy_decision.json::<Value>().await.unwrap()["error"]["code"],
        "policy_denied"
    );

    let project_decision = run
        .client
        .post(format!(
            "{}/v1/sessions/{session_a}/approvals/{approval_id}/decision",
            run.base
        ))
        .bearer_auth(ADMIN_TOKEN)
        .header("idempotency-key", "approval-project")
        .json(&json!({"decision": "approve_project"}))
        .send()
        .await
        .unwrap();
    assert_eq!(project_decision.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        project_decision.json::<Value>().await.unwrap()["error"]["code"],
        "policy_denied"
    );

    // Cross-session answer is refused and leaves the waiter pending.
    let cross = run
        .client
        .post(format!(
            "{}/v1/sessions/{session_b}/approvals/{approval_id}/decision",
            run.base
        ))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "approval-cross")
        .json(&json!({"decision": "approve_once"}))
        .send()
        .await
        .unwrap();
    assert_eq!(cross.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let snap = wait_snapshot(&run, &session_a, |snap| {
        snap["pending_interactions"]
            .as_array()
            .is_some_and(|items| items.iter().any(|i| i["request"]["id"] == approval_id))
    })
    .await;
    assert!(
        approve_file.exists(),
        "cross-session answer must not approve: {snap}"
    );

    // Approve once with write scope.
    let approve = run
        .client
        .post(format!(
            "{}/v1/sessions/{session_a}/approvals/{approval_id}/decision",
            run.base
        ))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "approval-a-once")
        .json(&json!({"decision": "approve_once"}))
        .send()
        .await
        .unwrap();
    assert_eq!(approve.status(), StatusCode::ACCEPTED);
    let resolved = next_event_matching(&mut stream_a, "approval_resolved", |event| {
        event.event == "runtime_event"
            && event.data.contains("\"approval_resolved\"")
            && event.data.contains(&approval_id)
    })
    .await;
    assert!(resolved.data.contains(&approval_id));
    next_event_matching(&mut stream_a, "turn terminal after approval", |event| {
        event.event == "runtime_event" && is_terminal_event(&event.data)
    })
    .await;
    assert!(
        !approve_file.exists(),
        "approved command should execute at most once"
    );

    // Replaying the consumed approval with a fresh key is refused.
    let replay = run
        .client
        .post(format!(
            "{}/v1/sessions/{session_a}/approvals/{approval_id}/decision",
            run.base
        ))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "approval-replay")
        .json(&json!({"decision": "approve_once"}))
        .send()
        .await
        .unwrap();
    assert_eq!(replay.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        replay.json::<Value>().await.unwrap()["error"]["code"],
        "runtime_rejected"
    );

    // Retrying the exact same command id and payload is idempotent.
    let duplicate = run
        .client
        .post(format!(
            "{}/v1/sessions/{session_a}/approvals/{approval_id}/decision",
            run.base
        ))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "approval-a-once")
        .json(&json!({"decision": "approve_once"}))
        .send()
        .await
        .unwrap();
    assert_eq!(duplicate.status(), StatusCode::ACCEPTED);

    // Admin persistent decision on a non-pending id is rejected.
    let missing_persistent = run
        .client
        .post(format!(
            "{}/v1/sessions/{session_a}/approvals/no-such-approval/decision",
            run.base
        ))
        .bearer_auth(ADMIN_TOKEN)
        .header("idempotency-key", "approval-missing-admin")
        .json(&json!({"decision": "approve_always"}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        missing_persistent.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        missing_persistent.json::<Value>().await.unwrap()["error"]["code"],
        "runtime_rejected"
    );

    // Session B: deny keeps the file and completes the turn.
    let mut stream_b = open_sse(&run, &session_b, READ_TOKEN).await;
    stream_b.next().await.unwrap();
    let accepted = run
        .client
        .post(format!("{}/v1/sessions/{session_b}/messages", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "approval-msg-b")
        .json(&json!({"content": "remove the other file"}))
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    let requested = next_event_matching(&mut stream_b, "approval_requested b", |event| {
        event.event == "runtime_event" && event.data.contains("\"approval_requested\"")
    })
    .await;
    let event: Value = serde_json::from_str(&requested.data).unwrap();
    let approval_b = event["request"]["id"].as_str().unwrap().to_string();
    let deny = run
        .client
        .post(format!(
            "{}/v1/sessions/{session_b}/approvals/{approval_b}/decision",
            run.base
        ))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "approval-b-deny")
        .json(&json!({"decision": "deny"}))
        .send()
        .await
        .unwrap();
    assert_eq!(deny.status(), StatusCode::ACCEPTED);
    next_event_matching(&mut stream_b, "turn terminal after denial", |event| {
        event.event == "runtime_event" && is_terminal_event(&event.data)
    })
    .await;
    assert!(deny_file.exists(), "denied command must not execute");
    assert_eq!(server.request_count(), 4);
}

#[tokio::test]
async fn clarification_answers_and_definition_trust_validation() {
    let server = MockServer::start(vec![clarification_call(), sse_text("clarified done")]).await;
    let fx = fixture();
    write_mock_config(&fx.home_path, &server.base_url());
    let run = start_fixture(&fx).await;
    let session_id = create_session(&run, "clarify-session", "clarify").await["session"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let mut stream = open_sse(&run, &session_id, READ_TOKEN).await;
    stream.next().await.unwrap();
    let accepted = run
        .client
        .post(format!("{}/v1/sessions/{session_id}/messages", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "clarify-msg")
        .json(&json!({"content": "ask me something"}))
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    let requested = next_event_matching(&mut stream, "clarification_requested", |event| {
        event.event == "runtime_event" && event.data.contains("\"clarification_requested\"")
    })
    .await;
    let event: Value = serde_json::from_str(&requested.data).unwrap();
    let clarification_id = event["request"]["id"].as_str().unwrap().to_string();
    let answer_url = format!(
        "{}/v1/sessions/{session_id}/clarifications/{clarification_id}/answer",
        run.base
    );

    let read_attempt = run
        .client
        .post(&answer_url)
        .bearer_auth(READ_TOKEN)
        .header("idempotency-key", "clarify-read")
        .json(&json!({"answer": "yes"}))
        .send()
        .await
        .unwrap();
    assert_eq!(read_attempt.status(), StatusCode::FORBIDDEN);
    let unknown_field = run
        .client
        .post(&answer_url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "clarify-bad")
        .json(&json!({"answer": "yes", "secret_captures": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(unknown_field.status(), StatusCode::BAD_REQUEST);

    let answer = run
        .client
        .post(&answer_url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "clarify-answer")
        .json(&json!({"answer": "yes", "attachments": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), StatusCode::ACCEPTED);
    next_event_matching(&mut stream, "clarification_resolved", |event| {
        event.event == "runtime_event"
            && event.data.contains("\"clarification_resolved\"")
            && event.data.contains(&clarification_id)
    })
    .await;
    next_event_matching(&mut stream, "turn terminal after clarification", |event| {
        event.event == "runtime_event" && is_terminal_event(&event.data)
    })
    .await;
    let snap = wait_snapshot(&run, &session_id, |snap| {
        snap["pending_interactions"]
            .as_array()
            .is_some_and(|items| items.is_empty())
    })
    .await;
    assert!(snap.to_string().contains("clarified done"));

    // Re-answering the settled clarification is refused.
    let replay = run
        .client
        .post(&answer_url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "clarify-replay")
        .json(&json!({"answer": "no"}))
        .send()
        .await
        .unwrap();
    assert_eq!(replay.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        replay.json::<Value>().await.unwrap()["error"]["code"],
        "runtime_rejected"
    );

    // Definition trust endpoint: scope, enum and unbounded-error behavior.
    let trust_url = format!(
        "{}/v1/sessions/{session_id}/definition-trust/req-1/decision",
        run.base
    );
    let bad_decision = run
        .client
        .post(&trust_url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "trust-bad")
        .json(&json!({"decision": "always_trust_everything"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_decision.status(), StatusCode::BAD_REQUEST);
    let write_persistent = run
        .client
        .post(&trust_url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "trust-write-persist")
        .json(&json!({"decision": "trust_current_version"}))
        .send()
        .await
        .unwrap();
    assert_eq!(write_persistent.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        write_persistent.json::<Value>().await.unwrap()["error"]["code"],
        "policy_denied"
    );
    let no_waiter = run
        .client
        .post(&trust_url)
        .bearer_auth(ADMIN_TOKEN)
        .header("idempotency-key", "trust-no-waiter")
        .json(&json!({"decision": "allow_once"}))
        .send()
        .await
        .unwrap();
    assert_eq!(no_waiter.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        no_waiter.json::<Value>().await.unwrap()["error"]["code"],
        "runtime_rejected"
    );
}

#[tokio::test]
async fn steering_while_running_is_accepted_and_delivered() {
    let release = Arc::new(Notify::new());
    let server = MockServer::start(vec![
        gated_text(release.clone(), "first ", "round"),
        sse_text("steered answer"),
    ])
    .await;
    let fx = fixture();
    write_mock_config(&fx.home_path, &server.base_url());
    let run = start_fixture(&fx).await;
    let session_id = create_session(&run, "steer-session", "steer").await["session"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let mut stream = open_sse(&run, &session_id, READ_TOKEN).await;
    stream.next().await.unwrap();
    let accepted = run
        .client
        .post(format!("{}/v1/sessions/{session_id}/messages", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "steer-msg-1")
        .json(&json!({"content": "start"}))
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    next_event_matching(&mut stream, "first delta", |event| {
        event.event == "runtime_event" && event.data.contains("first ")
    })
    .await;
    let steer = run
        .client
        .post(format!("{}/v1/sessions/{session_id}/turns/steer", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "steer-1")
        .json(&json!({"content": "also include the follow-up"}))
        .send()
        .await
        .unwrap();
    assert_eq!(steer.status(), StatusCode::ACCEPTED);
    let steer_event = next_event_matching(&mut stream, "steer admission", |event| {
        event.event == "runtime_event"
            && (event.data.contains("\"input_admitted\"")
                || event.data.contains("\"steer_updated\"")
                || event.data.contains("\"input_settled\""))
    })
    .await;
    assert!(steer_event.event == "runtime_event");
    release.notify_one();
    let snap = wait_snapshot(&run, &session_id, |snap| {
        snap["task_status"].as_str() != Some("running")
            && snap["messages"].as_array().is_some_and(|messages| {
                messages
                    .iter()
                    .any(|m| m.to_string().contains("steered answer"))
            })
    })
    .await;
    assert!(snap.to_string().contains("steered answer"));
    assert!(server.request_count() >= 2);
}

#[tokio::test]
async fn sse_stream_keeps_receiving_after_a_running_turn_completes() {
    let release = Arc::new(Notify::new());
    let server = MockServer::start(vec![
        gated_text(release.clone(), "first ", "round"),
        sse_text("second answer"),
    ])
    .await;
    let fx = fixture();
    write_mock_config(&fx.home_path, &server.base_url());
    let run = start_fixture(&fx).await;
    let session_id = create_session(&run, "sse-multi-turn", "multi turn").await["session"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let mut stream = open_sse(&run, &session_id, READ_TOKEN).await;
    let snapshot = stream.next().await.unwrap();
    assert_eq!(snapshot.event, "snapshot");
    let first = run
        .client
        .post(format!("{}/v1/sessions/{session_id}/messages", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "multi-turn-1")
        .json(&json!({"content": "first"}))
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::ACCEPTED);
    next_event_matching(&mut stream, "first delta", |event| {
        event.event == "runtime_event" && event.data.contains("first ")
    })
    .await;
    release.notify_one();
    next_event_matching(&mut stream, "first terminal", |event| {
        event.event == "runtime_event" && is_terminal_event(&event.data)
    })
    .await;
    // The same SSE connection must continue to deliver the next turn's events.
    let second = run
        .client
        .post(format!("{}/v1/sessions/{session_id}/messages", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "multi-turn-2")
        .json(&json!({"content": "second"}))
        .send()
        .await
        .unwrap();
    assert_eq!(second.status(), StatusCode::ACCEPTED);
    let delta = next_event_matching(&mut stream, "second delta", |event| {
        event.event == "runtime_event" && event.data.contains("second answer")
    })
    .await;
    assert!(delta.data.contains("second answer"));
}
