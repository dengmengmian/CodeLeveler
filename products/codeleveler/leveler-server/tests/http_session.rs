//! P2 HTTP API contract: session create/list/snapshot, settings, messages/goals,
//! plan validation, recovery ack, attachments, idempotency and scope matrices.

mod common;

use common::{
    ADMIN_TOKEN, Fixture, READ_TOKEN, Running, WRITE_TOKEN, create_session, fixture, snapshot,
    start_fixture, wait_snapshot, write_empty_config, write_mock_config, write_tokens,
};
use leveler_server::host::ServerHost;
use leveler_test_support::{MockResponse, MockServer};
use reqwest::StatusCode;
use serde_json::{Value, json};

fn sse_text(content: &str) -> MockResponse {
    let frame =
        json!({"choices": [{"delta": {"content": content}, "finish_reason": "stop"}]}).to_string();
    MockResponse::Sse {
        body: format!("data: {frame}\n\ndata: [DONE]\n\n"),
    }
}

fn goal_complete_response() -> MockResponse {
    let call = json!({"choices": [{"delta": {"tool_calls": [{
        "index": 0,
        "id": "c-goal",
        "type": "function",
        "function": {
            "name": "update_goal",
            "arguments": json!({"status": "complete", "summary": "done"}).to_string()
        }
    }]}}]})
    .to_string();
    let finish = json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}).to_string();
    MockResponse::Sse {
        body: format!("data: {call}\n\ndata: {finish}\n\ndata: [DONE]\n\n"),
    }
}

struct MultipartBody {
    content_type: String,
    bytes: Vec<u8>,
}

fn multipart(fields: &[(&str, &str, Option<&[u8]>)]) -> MultipartBody {
    let boundary = "----lvlservertestboundary";
    let mut bytes = Vec::new();
    for (name, value, file) in fields {
        bytes.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        if let Some(file_bytes) = file {
            bytes.extend_from_slice(
                format!(
                    "Content-Disposition: form-data; name=\"{name}\"; filename=\"{value}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
                )
                .as_bytes(),
            );
            bytes.extend_from_slice(file_bytes);
        } else {
            bytes.extend_from_slice(
                format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}")
                    .as_bytes(),
            );
        }
        bytes.extend_from_slice(b"\r\n");
    }
    bytes.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    MultipartBody {
        content_type: format!("multipart/form-data; boundary={boundary}"),
        bytes,
    }
}

async fn post_multipart(
    run: &Running,
    url: &str,
    token: &str,
    key: &str,
    fields: &[(&str, &str, Option<&[u8]>)],
) -> reqwest::Response {
    let body = multipart(fields);
    run.client
        .post(url)
        .bearer_auth(token)
        .header("idempotency-key", key)
        .header("content-type", body.content_type)
        .body(body.bytes)
        .send()
        .await
        .unwrap()
}

fn ready_fixture(server_url: &str) -> Fixture {
    let fx = fixture();
    write_mock_config(&fx.home_path, server_url);
    fx
}

#[tokio::test]
async fn session_create_is_idempotent_and_enforces_scope_and_policy() {
    let server = MockServer::start(vec![]).await;
    let fx = ready_fixture(&server.base_url());
    let run = start_fixture(&fx).await;
    let url = format!("{}/v1/sessions", run.base);

    // Read token cannot create.
    let forbidden = run
        .client
        .post(&url)
        .bearer_auth(READ_TOKEN)
        .header("idempotency-key", "read-create")
        .json(&json!({"goal": "x"}))
        .send()
        .await
        .unwrap();
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        forbidden.json::<Value>().await.unwrap()["error"]["code"],
        "forbidden"
    );

    // Missing/invalid Idempotency-Key.
    let missing = run
        .client
        .post(&url)
        .bearer_auth(WRITE_TOKEN)
        .json(&json!({"goal": "x"}))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        missing.json::<Value>().await.unwrap()["error"]["code"],
        "invalid_request"
    );
    let bad_key = run
        .client
        .post(&url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "bad key!")
        .json(&json!({"goal": "x"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_key.status(), StatusCode::BAD_REQUEST);

    // Wrong content type.
    let wrong_type = run
        .client
        .post(&url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "ctype-1")
        .header("content-type", "text/plain")
        .body("{\"goal\":\"x\"}")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_type.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(
        wrong_type.json::<Value>().await.unwrap()["error"]["code"],
        "unsupported_media_type"
    );

    // Unknown fields (including client-chosen approval_policy) are rejected.
    let unknown_field = run
        .client
        .post(&url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "unknown-field")
        .json(&json!({"goal": "x", "approval_policy": "auto_approve"}))
        .send()
        .await
        .unwrap();
    assert_eq!(unknown_field.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        unknown_field.json::<Value>().await.unwrap()["error"]["code"],
        "invalid_request"
    );

    // Blank goal and workspace mismatch.
    let blank = run
        .client
        .post(&url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "blank-goal")
        .json(&json!({"goal": "   "}))
        .send()
        .await
        .unwrap();
    assert_eq!(blank.status(), StatusCode::BAD_REQUEST);
    let mismatch = run
        .client
        .post(&url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "ws-mismatch")
        .json(&json!({"goal": "x", "workspace": {"path": "/"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(mismatch.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        mismatch.json::<Value>().await.unwrap()["error"]["code"],
        "workspace_mismatch"
    );

    // Full access is refused without the deployment switch.
    let full = run
        .client
        .post(&url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "full-denied")
        .json(&json!({"goal": "x", "mode": "full_access"}))
        .send()
        .await
        .unwrap();
    assert_eq!(full.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        full.json::<Value>().await.unwrap()["error"]["code"],
        "policy_denied"
    );

    // Valid creation, with workspace "default".
    let body = json!({
        "goal": "fix parser",
        "model": "mock/m",
        "mode": "assisted",
        "collaboration": "chat",
        "workspace": "default"
    });
    let created = run
        .client
        .post(&url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "create-1")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let bootstrap: Value = created.json().await.unwrap();
    let session_id = bootstrap["session"]["id"].as_str().unwrap().to_string();
    assert!(!session_id.is_empty());
    assert_eq!(bootstrap["session"]["mode"], "assisted");
    assert_eq!(bootstrap["session"]["collaboration"], "chat");
    assert!(bootstrap["context_window"].as_u64().unwrap() > 0);

    // Retrying the same key and payload returns the same session; a different
    // payload under the same key is refused, never silently overwritten.
    let retried = run
        .client
        .post(&url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "create-1")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(retried.status(), StatusCode::CREATED);
    assert_eq!(
        retried.json::<Value>().await.unwrap()["session"]["id"],
        session_id
    );
    let conflict = run
        .client
        .post(&url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "create-1")
        .json(&json!({"goal": "different"}))
        .send()
        .await
        .unwrap();
    assert_eq!(conflict.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        conflict.json::<Value>().await.unwrap()["error"]["code"],
        "runtime_rejected"
    );

    // A read token can list and read snapshots.
    let list = run
        .client
        .get(&url)
        .bearer_auth(READ_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(list.status(), StatusCode::OK);
    let list: Value = list.json().await.unwrap();
    let sessions = list["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["id"], session_id);

    let snap = snapshot(&run, &session_id).await;
    assert_eq!(snap["id"], session_id);
    assert_eq!(snap["goal"], "fix parser");
    assert_eq!(snap["configured_model"]["provider"], "mock");
    assert_eq!(snap["configured_model"]["model"], "m");

    let missing = run
        .client
        .get(format!("{}/v1/sessions/does-not-exist", run.base))
        .bearer_auth(READ_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        missing.json::<Value>().await.unwrap()["error"]["code"],
        "session_not_found"
    );
}

#[tokio::test]
async fn full_access_mode_is_accepted_only_with_the_deployment_switch() {
    let server = MockServer::start(vec![]).await;
    let mut fx = ready_fixture(&server.base_url());
    fx.allow_full_access = true;
    let run = start_fixture(&fx).await;
    let created = run
        .client
        .post(format!("{}/v1/sessions", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "create-full-ok")
        .json(&json!({"goal": "x", "mode": "full_access"}))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    assert_eq!(
        created.json::<Value>().await.unwrap()["session"]["mode"],
        "full_access"
    );
    let caps: Value = run
        .client
        .get(format!("{}/v1/capabilities", run.base))
        .bearer_auth(READ_TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(caps["features"]["full_access_allowed"], true);
}

#[tokio::test]
async fn versioned_settings_require_version_are_idempotent_and_policy_bounded() {
    let server = MockServer::start(vec![]).await;
    let fx = ready_fixture(&server.base_url());
    let run = start_fixture(&fx).await;
    let session_id = create_session(&run, "settings-session", "settings").await["session"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Read token cannot write settings.
    let forbidden = run
        .client
        .put(format!("{}/v1/sessions/{session_id}/model", run.base))
        .bearer_auth(READ_TOKEN)
        .header("idempotency-key", "settings-read")
        .json(&json!({"model": "mock/m2", "expected_version": 0}))
        .send()
        .await
        .unwrap();
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

    // Missing expected_version -> 428, without consuming the idempotency key.
    let missing_version = run
        .client
        .put(format!("{}/v1/sessions/{session_id}/model", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "model-missing-version")
        .json(&json!({"model": "mock/m2"}))
        .send()
        .await
        .unwrap();
    assert_eq!(missing_version.status(), StatusCode::PRECONDITION_REQUIRED);
    assert_eq!(
        missing_version.json::<Value>().await.unwrap()["error"]["code"],
        "precondition_required"
    );

    // Unconfigured model is rejected before delivery (key stays unused).
    let unknown_model = run
        .client
        .put(format!("{}/v1/sessions/{session_id}/model", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "model-key-reusable")
        .json(&json!({"model": "nope/missing", "expected_version": 0}))
        .send()
        .await
        .unwrap();
    assert_eq!(unknown_model.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        unknown_model.json::<Value>().await.unwrap()["error"]["code"],
        "runtime_rejected"
    );

    // The same key now succeeds because the rejected call was never admitted.
    let applied = run
        .client
        .put(format!("{}/v1/sessions/{session_id}/model", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "model-key-reusable")
        .json(&json!({"model": "mock/m2", "expected_version": 0}))
        .send()
        .await
        .unwrap();
    assert_eq!(applied.status(), StatusCode::OK);
    let ack: Value = applied.json().await.unwrap();
    assert_eq!(ack["accepted"], true);
    assert_eq!(ack["command_id"], "model-key-reusable");

    // Retrying the same key+payload after completion is idempotent (even though
    // the observed version has since advanced).
    let duplicate = run
        .client
        .put(format!("{}/v1/sessions/{session_id}/model", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "model-key-reusable")
        .json(&json!({"model": "mock/m2", "expected_version": 0}))
        .send()
        .await
        .unwrap();
    assert_eq!(duplicate.status(), StatusCode::OK);

    let snap = wait_snapshot(&run, &session_id, |snap| {
        snap["configured_model"]["model"] == "m2"
    })
    .await;
    let version = snap["last_sequence"].as_i64().unwrap_or(0);

    // Stale version with a fresh key is rejected by the runtime CAS.
    let stale = run
        .client
        .put(format!("{}/v1/sessions/{session_id}/model", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "model-stale")
        .json(&json!({"model": "mock/m", "expected_version": version.saturating_sub(1)}))
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        stale.json::<Value>().await.unwrap()["error"]["code"],
        "runtime_rejected"
    );

    // Full access via permission PUT is policy-denied without the switch.
    let full = run
        .client
        .put(format!("{}/v1/sessions/{session_id}/permission", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "perm-full-denied")
        .json(&json!({"mode": "full_access", "expected_version": version}))
        .send()
        .await
        .unwrap();
    assert_eq!(full.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        full.json::<Value>().await.unwrap()["error"]["code"],
        "policy_denied"
    );

    // Thinking level: structured validation and clearing.
    let snap = snapshot(&run, &session_id).await;
    let version = snap["last_sequence"].as_i64().unwrap_or(0);
    let bad_level = run
        .client
        .put(format!("{}/v1/sessions/{session_id}/thinking", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "think-bad")
        .json(&json!({"level": "ultra", "expected_version": version}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_level.status(), StatusCode::BAD_REQUEST);
    let missing_level = run
        .client
        .put(format!("{}/v1/sessions/{session_id}/thinking", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "think-missing")
        .json(&json!({"expected_version": version}))
        .send()
        .await
        .unwrap();
    assert_eq!(missing_level.status(), StatusCode::BAD_REQUEST);
    let thinking = run
        .client
        .put(format!("{}/v1/sessions/{session_id}/thinking", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "think-high")
        .json(&json!({"level": "high", "expected_version": version}))
        .send()
        .await
        .unwrap();
    assert_eq!(thinking.status(), StatusCode::OK);

    // Collaboration axis change.
    let snap = snapshot(&run, &session_id).await;
    let version = snap["last_sequence"].as_i64().unwrap_or(0);
    let collab_bad = run
        .client
        .put(format!(
            "{}/v1/sessions/{session_id}/collaboration",
            run.base
        ))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "collab-bad")
        .json(&json!({"collaboration": "weird", "expected_version": version}))
        .send()
        .await
        .unwrap();
    assert_eq!(collab_bad.status(), StatusCode::BAD_REQUEST);
    let collab = run
        .client
        .put(format!(
            "{}/v1/sessions/{session_id}/collaboration",
            run.base
        ))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "collab-plan")
        .json(&json!({"collaboration": "plan", "expected_version": version}))
        .send()
        .await
        .unwrap();
    assert_eq!(collab.status(), StatusCode::OK);
    let snap = wait_snapshot(&run, &session_id, |snap| snap["collaboration"] == "plan").await;
    let version = snap["last_sequence"].as_i64().unwrap_or(0);
    let perm = run
        .client
        .put(format!("{}/v1/sessions/{session_id}/permission", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "perm-assisted")
        .json(&json!({"mode": "assisted", "contract": "v2", "expected_version": version}))
        .send()
        .await
        .unwrap();
    assert_eq!(perm.status(), StatusCode::OK);
}

#[tokio::test]
async fn messages_goals_resume_plan_recovery_and_idempotency() {
    let server = MockServer::start(vec![
        sse_text("hello back"),
        goal_complete_response(),
        sse_text("goal done"),
        sse_text("resumed"),
        sse_text("plan executed"),
    ])
    .await;
    let fx = ready_fixture(&server.base_url());
    let run = start_fixture(&fx).await;
    let session_id = create_session(&run, "turn-session", "turn").await["session"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let messages_url = format!("{}/v1/sessions/{session_id}/messages", run.base);

    // Validation.
    let no_key = run
        .client
        .post(&messages_url)
        .bearer_auth(WRITE_TOKEN)
        .json(&json!({"content": "hi"}))
        .send()
        .await
        .unwrap();
    assert_eq!(no_key.status(), StatusCode::BAD_REQUEST);
    for (key, body, expected) in [
        (
            "msg-blank",
            json!({"content": "  \n "}),
            StatusCode::BAD_REQUEST,
        ),
        (
            "msg-long",
            json!({"content": "x".repeat(100_001)}),
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
        (
            "msg-unknown",
            json!({"content": "hi", "secret_captures": []}),
            StatusCode::BAD_REQUEST,
        ),
        (
            "msg-bad-att",
            json!({"content": "hi", "attachments": [{
                "id": "a1", "kind": "image", "name": "a.png", "mime_type": "image/png",
                "size_bytes": 1, "sha256": "not-a-sha", "width": null, "height": null
            }]}),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let response = run
            .client
            .post(&messages_url)
            .bearer_auth(WRITE_TOKEN)
            .header("idempotency-key", key)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), expected, "case {key}");
    }

    let accepted = run
        .client
        .post(&messages_url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "msg-1")
        .json(&json!({"content": "say hello"}))
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    let ack: Value = accepted.json().await.unwrap();
    assert_eq!(ack["command_id"], "msg-1");
    assert_eq!(ack["session_id"], session_id);
    assert_eq!(ack["accepted"], true);
    assert!(
        ack.get("status").is_none(),
        "202 must never claim execution completion: {ack}"
    );
    let snap = wait_snapshot(&run, &session_id, |snap| {
        snap["messages"].as_array().is_some_and(|m| m.len() >= 2)
            && snap["task_status"].as_str() != Some("running")
    })
    .await;
    assert!(
        snap["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m.to_string().contains("hello back")),
        "{snap}"
    );

    // Idempotent retry does not execute the turn twice.
    let retry = run
        .client
        .post(&messages_url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "msg-1")
        .json(&json!({"content": "say hello"}))
        .send()
        .await
        .unwrap();
    assert_eq!(retry.status(), StatusCode::ACCEPTED);
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert_eq!(
        server.request_count(),
        1,
        "duplicate must not call the model again"
    );

    // Same key, different payload -> conflict.
    let conflict = run
        .client
        .post(&messages_url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "msg-1")
        .json(&json!({"content": "different"}))
        .send()
        .await
        .unwrap();
    assert_eq!(conflict.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        conflict.json::<Value>().await.unwrap()["error"]["code"],
        "runtime_rejected"
    );

    // Goals.
    let goals_url = format!("{}/v1/sessions/{session_id}/goals", run.base);
    let blank_goal = run
        .client
        .post(&goals_url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "goal-blank")
        .json(&json!({"objective": "  "}))
        .send()
        .await
        .unwrap();
    assert_eq!(blank_goal.status(), StatusCode::BAD_REQUEST);
    let goal = run
        .client
        .post(&goals_url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "goal-1")
        .json(&json!({"objective": "finish the task", "require_new_turn": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(goal.status(), StatusCode::ACCEPTED);
    wait_snapshot(&run, &session_id, |snap| {
        snap["messages"].as_array().is_some_and(|m| m.len() >= 3)
            && snap["task_status"].as_str() != Some("running")
            && server.request_count() >= 2
    })
    .await;

    // Resume: blank rejected, valid accepted.
    let resume_url = format!("{}/v1/sessions/{session_id}/resume", run.base);
    let blank_resume = run
        .client
        .post(&resume_url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "resume-blank")
        .json(&json!({"content": ""}))
        .send()
        .await
        .unwrap();
    assert_eq!(blank_resume.status(), StatusCode::BAD_REQUEST);
    let resume = run
        .client
        .post(&resume_url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "resume-1")
        .json(&json!({"content": "continue"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resume.status(), StatusCode::ACCEPTED);
    wait_snapshot(&run, &session_id, |snap| {
        snap["messages"].as_array().is_some_and(|m| m.len() >= 4)
            && snap["task_status"].as_str() != Some("running")
            && server.request_count() >= 3
    })
    .await;

    // Plan confirmation validation.
    let plan_url = format!("{}/v1/sessions/{session_id}/plan/confirm", run.base);
    let blank_plan = run
        .client
        .post(&plan_url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "plan-blank")
        .json(&json!({"content": "   "}))
        .send()
        .await
        .unwrap();
    assert_eq!(blank_plan.status(), StatusCode::BAD_REQUEST);
    let plan = run
        .client
        .post(&plan_url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "plan-1")
        .json(&json!({"content": "1. do it"}))
        .send()
        .await
        .unwrap();
    assert_eq!(plan.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        plan.json::<Value>().await.unwrap()["error"]["code"],
        "runtime_rejected"
    );

    // Recovery acknowledgement and interrupt bodies.
    let recovery_url = format!("{}/v1/sessions/{session_id}/recovery/acknowledge", run.base);
    let recovery = run
        .client
        .post(&recovery_url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "recovery-1")
        .send()
        .await
        .unwrap();
    assert_eq!(recovery.status(), StatusCode::ACCEPTED);

    let interrupt_url = format!("{}/v1/sessions/{session_id}/turns/interrupt", run.base);
    let bad_interrupt = run
        .client
        .post(&interrupt_url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "interrupt-bad")
        .json(&json!({"start_next": true, "extra": 1}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_interrupt.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn attachments_upload_download_and_cross_session_isolation() {
    let server = MockServer::start(vec![]).await;
    let fx = ready_fixture(&server.base_url());
    let run = start_fixture(&fx).await;
    let first = create_session(&run, "att-session-1", "attachments").await["session"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let second = create_session(&run, "att-session-2", "attachments 2").await["session"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let upload_url = format!("{}/v1/sessions/{first}/attachments", run.base);

    let png = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=",
    )
    .unwrap();

    // Read token cannot upload.
    let forbidden = post_multipart(
        &run,
        &upload_url,
        READ_TOKEN,
        "att-read",
        &[("name", "dot.png", None), ("file", "dot.png", Some(&png))],
    )
    .await;
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

    // Wrong content type.
    let wrong = run
        .client
        .post(&upload_url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "att-wrong-type")
        .json(&json!({"name": "dot.png"}))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);

    // Missing file field.
    let missing_file = post_multipart(
        &run,
        &upload_url,
        WRITE_TOKEN,
        "att-missing-file",
        &[("name", "dot.png", None)],
    )
    .await;
    assert_eq!(missing_file.status(), StatusCode::BAD_REQUEST);

    // Valid upload returns an AttachmentRef without local paths.
    let uploaded = post_multipart(
        &run,
        &upload_url,
        WRITE_TOKEN,
        "att-1",
        &[("name", "dot.png", None), ("file", "dot.png", Some(&png))],
    )
    .await;
    assert_eq!(uploaded.status(), StatusCode::CREATED);
    let attachment: Value = uploaded.json().await.unwrap();
    let sha = attachment["sha256"].as_str().unwrap().to_string();
    assert_eq!(sha.len(), 64);
    assert_eq!(attachment["name"], "dot.png");
    assert!(attachment.get("preview_path").is_none());
    assert!(attachment.get("source_path").is_none());

    // Idempotent retry returns the same attachment ref.
    let retried = post_multipart(
        &run,
        &upload_url,
        WRITE_TOKEN,
        "att-1",
        &[("name", "dot.png", None), ("file", "dot.png", Some(&png))],
    )
    .await;
    assert_eq!(retried.status(), StatusCode::CREATED);
    assert_eq!(retried.json::<Value>().await.unwrap()["sha256"], sha);

    // Download is session-scoped.
    let download_url = format!("{}/v1/sessions/{first}/attachments/{sha}", run.base);
    let downloaded = run
        .client
        .get(&download_url)
        .bearer_auth(READ_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(downloaded.status(), StatusCode::OK);
    assert_eq!(
        downloaded.headers().get("etag").unwrap().to_str().unwrap(),
        format!("\"{sha}\"")
    );
    assert!(
        downloaded
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("image/png")
    );
    let bytes = downloaded.bytes().await.unwrap();
    use sha2::{Digest as _, Sha256};
    assert_eq!(format!("{:x}", Sha256::digest(&bytes)), sha);

    // Another session cannot read it through its own path.
    let cross = run
        .client
        .get(format!(
            "{}/v1/sessions/{second}/attachments/{sha}",
            run.base
        ))
        .bearer_auth(READ_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(cross.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        cross.json::<Value>().await.unwrap()["error"]["code"],
        "attachment_not_found"
    );

    // Malformed sha and path-import attempts are rejected.
    let malformed = run
        .client
        .get(format!(
            "{}/v1/sessions/{first}/attachments/not-a-sha",
            run.base
        ))
        .bearer_auth(READ_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);
    let path_import = run
        .client
        .post(&upload_url)
        .bearer_auth(ADMIN_TOKEN)
        .header("idempotency-key", "att-path-import")
        .json(&json!({"path": "/etc/passwd"}))
        .send()
        .await
        .unwrap();
    assert_eq!(path_import.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

#[tokio::test]
async fn unconfigured_server_starts_but_creates_no_model_sessions_and_reports_not_configured() {
    let fx = fixture();
    write_empty_config(&fx.home_path);
    write_tokens(&fx.home_path);
    let host = ServerHost::start(
        fx.layout.clone(),
        common::config_for(&fx, &common::free_addr()),
        fx.env.clone(),
    )
    .await
    .unwrap();
    let base = format!("http://{}", host.listen_addr);
    let client = reqwest::Client::new();
    for _ in 0..100 {
        if let Ok(response) = client.get(format!("{base}/readyz")).send().await
            && response.status() == StatusCode::OK
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let ready: Value = client
        .get(format!("{base}/readyz"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ready["model"]["configured"], false);
    let run = Running { host, base, client };
    let created = run
        .client
        .post(format!("{}/v1/sessions", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "none-model-session")
        .json(&json!({"goal": "deterministic"}))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let bootstrap: Value = created.json().await.unwrap();
    assert!(bootstrap["session"]["model"].is_null());
}

/// R2-05: a message submitted while the session has an active turn is
/// definitively refused at admission — never a 202 that is later dropped. The
/// refusal must not leave an outcome-unknown receipt: once the turn settles,
/// retrying the SAME Idempotency-Key and payload is admitted as a fresh turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn busy_message_rejection_is_explicit_and_same_key_retry_is_admitted_after_settle() {
    use std::sync::Arc;
    use tokio::sync::Notify;
    let release = Arc::new(Notify::new());
    let first_frame = json!({"choices": [{"delta": {"content": "partial "}}]}).to_string();
    let tail_frame =
        json!({"choices": [{"delta": {"content": "first answer"}, "finish_reason": "stop"}]})
            .to_string();
    let server = MockServer::start(vec![
        MockResponse::GatedSse {
            first: format!("data: {first_frame}\n\n"),
            tail: format!("data: {tail_frame}\n\ndata: [DONE]\n\n"),
            release: release.clone(),
        },
        sse_text("second answer"),
    ])
    .await;
    let fx = ready_fixture(&server.base_url());
    let run = start_fixture(&fx).await;
    let sid = create_session(&run, "r2-05-busy", "busy message contract").await["session"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let url = format!("{}/v1/sessions/{sid}/messages", run.base);

    let first = run
        .client
        .post(&url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "r2-05-first")
        .json(&json!({"content": "first instruction"}))
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::ACCEPTED);
    let running = wait_snapshot(&run, &sid, |snap| {
        snap["task_status"].as_str() == Some("running")
    })
    .await;
    assert_eq!(running["latest_turn_ordinal"], 1);

    // Busy submission: explicit 4xx, no accepted body, no message row.
    let busy = run
        .client
        .post(&url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "r2-05-second")
        .json(&json!({"content": "second instruction"}))
        .send()
        .await
        .unwrap();
    let busy_status = busy.status();
    let busy_body: Value = busy.json().await.unwrap();
    assert_eq!(
        busy_status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "a busy message must be refused, never acknowledged as accepted: {busy_body}"
    );
    assert_eq!(busy_body["error"]["code"], "runtime_rejected");
    assert!(
        busy_body["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("already has an active turn")),
        "the refusal states the actual reason: {busy_body}"
    );
    assert!(busy_body.get("accepted").is_none(), "{busy_body}");
    let snap = snapshot(&run, &sid).await;
    assert!(
        !snap["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["text"].as_str() == Some("second instruction")),
        "the refused message was never stored: {snap}"
    );
    assert_eq!(snap["latest_turn_ordinal"], 1);

    // Settle turn 1, then retry the refused request with the SAME key/payload.
    release.notify_one();
    wait_snapshot(&run, &sid, |snap| {
        snap["task_status"].as_str() != Some("running")
            && snap["messages"]
                .as_array()
                .is_some_and(|messages| messages.len() >= 2)
    })
    .await;
    let retried = run
        .client
        .post(&url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "r2-05-second")
        .json(&json!({"content": "second instruction"}))
        .send()
        .await
        .unwrap();
    let retried_status = retried.status();
    let retried_body: Value = retried.json().await.unwrap();
    assert_eq!(
        retried_status,
        StatusCode::ACCEPTED,
        "a definitively refused command must remain retryable under its key: {retried_body}"
    );
    assert_eq!(retried_body["accepted"], true);
    assert_eq!(retried_body["command_id"], "r2-05-second");

    let settled = wait_snapshot(&run, &sid, |snap| {
        snap["task_status"].as_str() != Some("running")
            && snap["messages"]
                .as_array()
                .is_some_and(|messages| messages.len() >= 3)
    })
    .await;
    assert_eq!(
        settled["latest_turn_ordinal"], 2,
        "the retry started exactly one new turn"
    );
    assert_eq!(
        settled["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["text"].as_str() == Some("second instruction"))
            .count(),
        1,
        "the retried message is stored exactly once: {settled}"
    );

    // A further duplicate after completion is an idempotent ack, not a turn.
    let duplicate = run
        .client
        .post(&url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "r2-05-second")
        .json(&json!({"content": "second instruction"}))
        .send()
        .await
        .unwrap();
    assert_eq!(duplicate.status(), StatusCode::ACCEPTED);
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    assert_eq!(
        snapshot(&run, &sid).await["latest_turn_ordinal"],
        2,
        "a completed duplicate must not start another turn"
    );
    assert_eq!(
        server.request_count(),
        2,
        "two admitted turns -> two model requests; refusals and duplicates call no model"
    );
}

/// A versioned settings refusal (unconfigured model) is also definitive: the
/// Idempotency-Key is released, so a same-key retry is re-evaluated instead of
/// being reported as `outcome_unresolvable` ("was admitted").
#[tokio::test]
async fn rejected_model_switch_is_retryable_with_the_same_idempotency_key() {
    let server = MockServer::start(vec![sse_text("ok")]).await;
    let fx = ready_fixture(&server.base_url());
    let run = start_fixture(&fx).await;
    let sid = create_session(&run, "r2-05-model", "settings rejection").await["session"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let version = snapshot(&run, &sid).await["last_sequence"]
        .as_i64()
        .unwrap_or(0);
    let url = format!("{}/v1/sessions/{sid}/model", run.base);
    let body = json!({"model": "mock/not-configured", "expected_version": version});
    for attempt in 0..2 {
        let response = run
            .client
            .put(&url)
            .bearer_auth(WRITE_TOKEN)
            .header("idempotency-key", "r2-05-model-key")
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let payload: Value = response.json().await.unwrap();
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "attempt {attempt} must be the same definite refusal, not outcome_unresolvable: {payload}"
        );
        assert_eq!(payload["error"]["code"], "runtime_rejected");
        assert!(
            payload["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("not configured")),
            "{payload}"
        );
    }
}
