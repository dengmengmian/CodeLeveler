//! P5 security regression: scope matrix, authorization defaults, attachment
//! limits, path validation, startup token-file checks, and no-subscriber
//! approval auto-deny.

mod common;

use std::time::Duration;

use common::{
    ADMIN_TOKEN, READ_TOKEN, WRITE_TOKEN, config_for, create_session, fixture, start_fixture,
    wait_snapshot, write_mock_config, write_tokens,
};
use leveler_server::config::{ServerConfig, ServerOptions};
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

#[tokio::test]
async fn read_scope_cannot_mutate_and_admin_only_actions_need_admin() {
    let server = MockServer::start(vec![]).await;
    let fx = fixture();
    write_mock_config(&fx.home_path, &server.base_url());
    let run = start_fixture(&fx).await;
    let sid = create_session(&run, "scope-session", "scope").await["session"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let write_calls = [
        (
            "POST",
            format!("{}/v1/sessions/{sid}/messages", run.base),
            json!({"content": "x"}),
        ),
        (
            "POST",
            format!("{}/v1/sessions/{sid}/goals", run.base),
            json!({"objective": "x"}),
        ),
        (
            "POST",
            format!("{}/v1/sessions/{sid}/resume", run.base),
            json!({"content": "x"}),
        ),
        (
            "POST",
            format!("{}/v1/sessions/{sid}/turns/cancel", run.base),
            json!(null),
        ),
        (
            "POST",
            format!("{}/v1/sessions/{sid}/turns/interrupt", run.base),
            json!({}),
        ),
        (
            "POST",
            format!("{}/v1/sessions/{sid}/tasks/cancel", run.base),
            json!(null),
        ),
        (
            "POST",
            format!("{}/v1/sessions/{sid}/plan/confirm", run.base),
            json!({"content": "x"}),
        ),
        (
            "POST",
            format!("{}/v1/sessions/{sid}/recovery/acknowledge", run.base),
            json!(null),
        ),
        (
            "POST",
            format!("{}/v1/sessions/{sid}/context/compact", run.base),
            json!(null),
        ),
        (
            "POST",
            format!("{}/v1/sessions/{sid}/archive", run.base),
            json!(null),
        ),
        (
            "POST",
            format!("{}/v1/sessions/{sid}/fork", run.base),
            json!(null),
        ),
        (
            "PUT",
            format!("{}/v1/sessions/{sid}/model", run.base),
            json!({"model": "mock/m2", "expected_version": 0}),
        ),
        (
            "PUT",
            format!("{}/v1/sessions/{sid}/thinking", run.base),
            json!({"level": "high", "expected_version": 0}),
        ),
        (
            "PUT",
            format!("{}/v1/sessions/{sid}/permission", run.base),
            json!({"mode": "assisted", "expected_version": 0}),
        ),
        (
            "PUT",
            format!("{}/v1/sessions/{sid}/collaboration", run.base),
            json!({"collaboration": "chat", "expected_version": 0}),
        ),
        (
            "POST",
            format!("{}/v1/sessions/{sid}/approvals/a1/decision", run.base),
            json!({"decision": "deny"}),
        ),
        (
            "POST",
            format!("{}/v1/sessions/{sid}/clarifications/c1/answer", run.base),
            json!({"answer": "x"}),
        ),
        (
            "POST",
            format!(
                "{}/v1/sessions/{sid}/definition-trust/d1/decision",
                run.base
            ),
            json!({"decision": "deny"}),
        ),
        (
            "DELETE",
            format!("{}/v1/sessions/{sid}", run.base),
            json!(null),
        ),
    ];
    for (method, url, body) in write_calls {
        let builder = match method {
            "POST" => run.client.post(&url),
            "PUT" => run.client.put(&url),
            "DELETE" => run.client.delete(&url),
            _ => unreachable!(),
        };
        let mut builder = builder
            .bearer_auth(READ_TOKEN)
            .header("idempotency-key", format!("read-{}", url.len()));
        if !body.is_null() {
            builder = builder.json(&body);
        }
        let response = builder.send().await.unwrap();
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "read token must not call {method} {url}"
        );
        assert_eq!(
            response.json::<Value>().await.unwrap()["error"]["code"],
            "forbidden",
            "{method} {url}"
        );
    }

    // Unauthenticated requests to every API route (including writes) are 401.
    for (method, url) in [
        ("GET", format!("{}/v1/sessions", run.base)),
        ("POST", format!("{}/v1/sessions", run.base)),
        ("GET", format!("{}/v1/sessions/{sid}", run.base)),
        ("GET", format!("{}/v1/sessions/{sid}/events", run.base)),
        ("POST", format!("{}/v1/sessions/{sid}/messages", run.base)),
        ("PUT", format!("{}/v1/sessions/{sid}/model", run.base)),
        ("GET", format!("{}/v1/models", run.base)),
    ] {
        let builder = match method {
            "GET" => run.client.get(&url),
            "POST" => run.client.post(&url),
            "PUT" => run.client.put(&url),
            _ => unreachable!(),
        };
        let response = builder
            .header("idempotency-key", "unauth-key")
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "{method} {url}"
        );
        let text = response.text().await.unwrap();
        assert!(
            !text.contains("runtime"),
            "must not leak route info: {text}"
        );
    }

    // Method not allowed and unknown routes still follow the JSON contract.
    let wrong_method = run
        .client
        .patch(format!("{}/v1/sessions/{sid}", run.base))
        .bearer_auth(WRITE_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_method.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(
        wrong_method.json::<Value>().await.unwrap()["error"]["code"],
        "method_not_allowed"
    );
    let unknown = run
        .client
        .get(format!("{}/v1/secrets", run.base))
        .bearer_auth(WRITE_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);

    // Admin-only persistent decisions are denied to write tokens, not forwarded.
    let write_always = run
        .client
        .post(format!(
            "{}/v1/sessions/{sid}/approvals/a1/decision",
            run.base
        ))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "write-always")
        .json(&json!({"decision": "approve_always"}))
        .send()
        .await
        .unwrap();
    assert_eq!(write_always.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        write_always.json::<Value>().await.unwrap()["error"]["code"],
        "policy_denied"
    );
}

#[tokio::test]
async fn path_ids_are_bounded_and_unknown_routes_are_not_a_secret_bypass() {
    let server = MockServer::start(vec![]).await;
    let fx = fixture();
    write_mock_config(&fx.home_path, &server.base_url());
    let run = start_fixture(&fx).await;

    let long_id = "a".repeat(600);
    let response = run
        .client
        .get(format!("{}/v1/sessions/{long_id}", run.base))
        .bearer_auth(READ_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        "invalid_request"
    );

    // There is no HTTP secret capture/read endpoint at all.
    for path in [
        "/v1/secrets",
        "/v1/sessions/x/secrets",
        "/v1/diagnostics",
        "/v1/settings",
        "/v1/commands",
        "/v1/sessions/x/shell",
        "/v1/sessions/x/terminal",
    ] {
        let response = run
            .client
            .post(format!("{}{}", run.base, path))
            .bearer_auth(ADMIN_TOKEN)
            .header("idempotency-key", "probe")
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "hidden command surface reachable: {path}"
        );
    }
}

#[tokio::test]
async fn malformed_and_oversized_attachments_and_messages_are_rejected() {
    let server = MockServer::start(vec![]).await;
    let fx = fixture();
    write_mock_config(&fx.home_path, &server.base_url());
    let run = start_fixture(&fx).await;
    let sid = create_session(&run, "attach-limit", "limits").await["session"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let upload_url = format!("{}/v1/sessions/{sid}/attachments", run.base);

    // Path traversal-ish sha is a plain validation failure.
    let response = run
        .client
        .get(format!(
            "{}/v1/sessions/{sid}/attachments/..%2F..%2Fetc%2Fpasswd",
            run.base
        ))
        .bearer_auth(READ_TOKEN)
        .send()
        .await
        .unwrap();
    assert!(
        response.status() == StatusCode::BAD_REQUEST || response.status() == StatusCode::NOT_FOUND,
        "{}",
        response.status()
    );

    // 17 attachments exceed the per-message limit.
    let attachments: Vec<Value> = (0..17)
        .map(|i| {
            json!({
                "id": format!("a{i}"), "kind": "image", "name": "x.png",
                "mime_type": "image/png", "size_bytes": 1,
                "sha256": "a".repeat(64), "width": null, "height": null
            })
        })
        .collect();
    let response = run
        .client
        .post(format!("{}/v1/sessions/{sid}/messages", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "too-many-attachments")
        .json(&json!({"content": "x", "attachments": attachments}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // Unknown multipart field and oversized name are refused.
    let boundary = "----lvllimit";
    let multipart = |extra: &str| {
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\n{}\r\n{extra}--{boundary}--\r\n",
            "n".repeat(2000)
        )
    };
    let response = run
        .client
        .post(&upload_url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "long-name")
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(multipart(""))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // Unknown field in multipart body.
    let body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\nok.png\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"other\"\r\n\r\nx\r\n--{boundary}--\r\n"
    );
    let response = run
        .client
        .post(&upload_url)
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "unknown-multipart")
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn startup_refuses_token_files_outside_secrets_and_with_loose_permissions() {
    let fx = fixture();
    common::write_mock_config(&fx.home_path, "");
    let outside = fx.repo.join("tokens.json");
    std::fs::write(
        &outside,
        serde_json::to_vec(&json!({"tokens": [
            {"name": "r", "scopes": ["read"], "token": READ_TOKEN}
        ]}))
        .unwrap(),
    )
    .unwrap();
    let config = ServerConfig::resolve(
        ServerOptions {
            listen: Some(common::free_addr()),
            token_file: Some(outside),
            mode: Some(leveler_client_protocol::PermissionProfile::Assisted),
            shutdown_grace_secs: Some(2),
            ..ServerOptions::default()
        },
        &fx.env,
    )
    .unwrap();
    let error = match ServerHost::start(fx.layout.clone(), config, fx.env.clone()).await {
        Ok(_) => panic!("token file outside secrets must be refused"),
        Err(error) => format!("{error:#}"),
    };
    assert!(error.contains("secrets"), "{error}");

    // Loose mode inside secrets is refused too (POSIX mode bits; Windows
    // token files are protected by the secrets-directory ACL instead).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        common::write_tokens(&fx.home_path);
        let token_path = fx.home_path.join("secrets/tokens.json");
        std::fs::set_permissions(&token_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let config = ServerConfig::resolve(
            ServerOptions {
                listen: Some(common::free_addr()),
                token_file: Some(token_path.clone()),
                mode: Some(leveler_client_protocol::PermissionProfile::Assisted),
                shutdown_grace_secs: Some(2),
                ..ServerOptions::default()
            },
            &fx.env,
        )
        .unwrap();
        let error = match ServerHost::start(fx.layout.clone(), config, fx.env.clone()).await {
            Ok(_) => panic!("0644 token file must be refused"),
            Err(error) => format!("{error:#}"),
        };
        assert!(error.contains("0600"), "{error}");
    }
}

#[tokio::test]
async fn preexisting_full_access_session_is_blocked_when_deployment_disallows_it() {
    use leveler_server::host::ShutdownOutcome;
    let server = MockServer::start(vec![]).await;
    let mut fx = fixture();
    write_mock_config(&fx.home_path, &server.base_url());
    fx.allow_full_access = true;
    let sid = {
        let mut run = start_fixture(&fx).await;
        let created = run
            .client
            .post(format!("{}/v1/sessions", run.base))
            .bearer_auth(WRITE_TOKEN)
            .header("idempotency-key", "full-session-persisted")
            .json(&json!({"goal": "full", "mode": "full_access"}))
            .send()
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::CREATED);
        let sid = created.json::<Value>().await.unwrap()["session"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let _ = run.host.begin_drain().await;
        let drained = run.host.wait_for_quiescence(Duration::from_secs(2)).await;
        let outcome = run.host.finalize_shutdown(drained).await.unwrap();
        assert_eq!(outcome, ShutdownOutcome::Drained);
        sid
    };

    // Restart the same home without --allow-full-access (the first host was
    // dropped, releasing the home lock).
    fx.allow_full_access = false;
    let mut run2 = start_fixture(&fx).await;
    let response = run2
        .client
        .post(format!("{}/v1/sessions/{sid}/messages", run2.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "full-session-blocked")
        .json(&json!({"content": "run with full access"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        "policy_denied"
    );
    let _ = run2.host.begin_drain().await;
    let drained = run2.host.wait_for_quiescence(Duration::from_secs(2)).await;
    let _ = run2.host.finalize_shutdown(drained).await;
}

#[tokio::test]
async fn approval_without_any_subscriber_is_auto_denied_and_never_executed() {
    let fx = fixture();
    let file = fx.repo.join("auto-deny.txt");
    std::fs::write(&file, "keep").unwrap();
    let server = MockServer::start(vec![
        sse_tool_call(
            "call-auto-deny",
            "command",
            json!({"command": format!("rm -f {}", file.display())}),
        ),
        sse_text("denied automatically"),
    ])
    .await;
    write_mock_config(&fx.home_path, &server.base_url());
    let run = start_fixture(&fx).await;
    let sid = create_session(&run, "auto-deny-session", "auto deny").await["session"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // No SSE connection is held for this session.
    let accepted = run
        .client
        .post(format!("{}/v1/sessions/{sid}/messages", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "auto-deny-msg")
        .json(&json!({"content": "delete it"}))
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    // Wait past the runtime's 10s liveness tick for auto-deny; the turn must
    // settle without the command executing.
    let snap = wait_snapshot(&run, &sid, |snap| {
        snap["task_status"].as_str() != Some("running")
            && snap["task_status"].as_str() != Some("waiting_user")
            && server.request_count() >= 2
    })
    .await;
    assert!(
        file.exists(),
        "auto-denied command must not execute: {snap}"
    );
    assert!(
        server.request_count() >= 2,
        "turn should continue after auto-deny"
    );
}

#[tokio::test]
async fn startup_refuses_plaintext_provider_and_search_api_keys_without_echoing_them() {
    const CANARY: &str = "sk-canary-r3-plaintext-0123456789";
    let config = format!(
        r#"default_model = "mock/m"

[providers.mock]
base_url = "http://127.0.0.1:1"
api_key = "{CANARY}"
api_key_env = "MOCK_API_KEY"

[models."m"]
provider = "mock"
model_id = "mock-model"
context_window = 131072
reliable_context = 65536
max_output_tokens = 2048
streaming = true
tool_calling = true
parallel_tool_calls = false
structured_output = true
vision = false
reasoning = false
"#
    );
    let fx = fixture();
    std::fs::create_dir_all(&fx.home_path).unwrap();
    std::fs::write(fx.home_path.join("config.toml"), &config).unwrap();
    write_tokens(&fx.home_path);
    let error = match ServerHost::start(
        fx.layout.clone(),
        config_for(&fx, &common::free_addr()),
        fx.env.clone(),
    )
    .await
    {
        Ok(_) => panic!("plaintext provider api_key must refuse startup"),
        Err(error) => error.to_string(),
    };
    assert!(
        error.contains("plaintext")
            && error.contains("provider `mock`")
            && error.contains("api_key_env"),
        "unexpected error: {error}"
    );
    assert!(!error.contains(CANARY), "error leaked the key: {error}");

    let search_config = format!(
        r#"default_model = "mock/m"

[providers.mock]
base_url = "http://127.0.0.1:1"

[models."m"]
provider = "mock"
model_id = "mock-model"
context_window = 131072
reliable_context = 65536
max_output_tokens = 2048
streaming = true
tool_calling = true
parallel_tool_calls = false
structured_output = true
vision = false
reasoning = false

[web.search]
provider = "deepseek"
api_key = "{CANARY}"
"#
    );
    let fx = fixture();
    std::fs::create_dir_all(&fx.home_path).unwrap();
    std::fs::write(fx.home_path.join("config.toml"), &search_config).unwrap();
    write_tokens(&fx.home_path);
    let error = match ServerHost::start(
        fx.layout.clone(),
        config_for(&fx, &common::free_addr()),
        fx.env.clone(),
    )
    .await
    {
        Ok(_) => panic!("plaintext web search api_key must refuse startup"),
        Err(error) => error.to_string(),
    };
    assert!(
        error.contains("plaintext")
            && error.contains("web.search")
            && error.contains("api_key_env"),
        "unexpected error: {error}"
    );
    assert!(!error.contains(CANARY), "error leaked the key: {error}");
}
