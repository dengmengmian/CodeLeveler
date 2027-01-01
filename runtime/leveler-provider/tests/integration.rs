//! End-to-end integration tests driving the real HTTP transport + OpenAI Chat
//! decoder against a scripted mock provider (spec §48, §53.15-16).

use futures::StreamExt;
use tokio_util::sync::CancellationToken;

use leveler_model::{
    ModelCapabilities, ModelEvent, ModelLimits, ModelProfile, ModelRef, ModelRequest, ModelRuntime,
    ProtocolKind, Role,
};
use leveler_provider::{ProviderConfig, ProviderRegistry, RegistryInputs, Timeouts};
use leveler_test_support::{MockResponse, MockServer};

fn provider_config(base_url: String) -> ProviderConfig {
    ProviderConfig {
        id: "mock".into(),
        protocol: ProtocolKind::OpenAiChat,
        base_url,
        api_key_env: String::new(),
        api_key: None,
        headers: Default::default(),
        timeouts: Timeouts {
            connect_seconds: 5,
            request_seconds: 30,
            idle_stream_seconds: 10,
        },
    }
}

fn model_config() -> ModelProfile {
    ModelProfile {
        id: "m".into(),
        provider: "mock".into(),
        model_id: "mock-model".into(),
        protocol: ProtocolKind::OpenAiChat,
        capabilities: ModelCapabilities {
            streaming: true,
            tool_calling: true,
            parallel_tool_calls: false,
            structured_output: true,
            reasoning: false,
            vision: false,
        },
        limits: ModelLimits {
            context_window: 8192,
            max_input_tokens: None,
            reliable_context: 4096,
            max_output_tokens: 1024,
            max_tool_schema_bytes: 8192,
            max_parallel_tool_calls: 1,
            max_tool_output_bytes: None,
            limits_source: Default::default(),
        },
        context_quality: None,
        reasoning: Default::default(),
        compatibility: Default::default(),
        pricing: None,
        thinking: None,
    }
}

fn registry(server: &MockServer) -> ProviderRegistry {
    ProviderRegistry::build(RegistryInputs {
        providers: vec![(provider_config(server.base_url()), None)],
        models: vec![model_config()],
    })
    .expect("build registry")
}

/// The same registry with the read-idle budget the test itself controls.
/// A stalled gateway is only observable through this budget, so a regression
/// test must own it rather than inherit a two-minute default.
fn registry_with_idle(server: &MockServer, idle_stream_seconds: u64) -> ProviderRegistry {
    let mut config = provider_config(server.base_url());
    config.timeouts.idle_stream_seconds = idle_stream_seconds;
    ProviderRegistry::build(RegistryInputs {
        providers: vec![(config, None)],
        models: vec![model_config()],
    })
    .expect("build registry")
}

fn request() -> ModelRequest {
    ModelRequest::new(
        ModelRef::new("mock", "m"),
        vec![leveler_model::Message::text(Role::User, "hi")],
    )
}

async fn collect(stream: leveler_model::ModelEventStream) -> Vec<ModelEvent> {
    stream.filter_map(|e| async move { e.ok() }).collect().await
}

/// C3 local half: the registry owns one HTTP client per provider, so two
/// sequential streaming requests must reuse the TCP connection. A fresh
/// connection per request is a fixed, measurable client-side cost (DNS/TCP/
/// TLS each time) and would explain a stable per-round latency gap without
/// involving the provider.
#[tokio::test]
async fn sequential_requests_reuse_the_provider_connection() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let accepts = Arc::new(AtomicUsize::new(0));
    let accept_count = accepts.clone();
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            accept_count.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let body = concat!(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                    "data: [DONE]\n\n"
                );
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                     Connection: keep-alive\r\nContent-Length: {}\r\n\r\n{}",
                    body.len(),
                    body
                );
                loop {
                    // Read one full request (headers + Content-Length body).
                    let mut head = Vec::new();
                    let mut byte = [0u8; 1];
                    while !head.ends_with(b"\r\n\r\n") {
                        match stream.read_exact(&mut byte).await {
                            Ok(_) => head.push(byte[0]),
                            Err(_) => return,
                        }
                        if head.len() > 64 * 1024 {
                            return;
                        }
                    }
                    let text = String::from_utf8_lossy(&head).to_ascii_lowercase();
                    let length = text
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    let mut body_bytes = vec![0u8; length];
                    if stream.read_exact(&mut body_bytes).await.is_err() {
                        return;
                    }
                    if stream.write_all(response.as_bytes()).await.is_err()
                        || stream.flush().await.is_err()
                    {
                        return;
                    }
                }
            });
        }
    });

    let registry = ProviderRegistry::build(RegistryInputs {
        providers: vec![(provider_config(format!("http://{addr}/v1")), None)],
        models: vec![model_config()],
    })
    .expect("build registry");
    for _ in 0..2 {
        let events = collect(
            registry
                .stream(request(), CancellationToken::new())
                .await
                .expect("request admitted"),
        )
        .await;
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ModelEvent::TextDelta { delta } if delta == "ok")),
            "the first and second request must both stream: {events:?}"
        );
    }
    assert_eq!(
        accepts.load(Ordering::SeqCst),
        1,
        "two sequential requests must share one TCP connection; a per-request \
         connection adds a fixed cost before the provider sees the request"
    );
    server.abort();
}

#[tokio::test]
async fn streaming_happy_path() {
    let server = MockServer::start_one(MockResponse::sse(&[
        r#"{"choices":[{"delta":{"content":"Hello"}}]}"#,
        r#"{"choices":[{"delta":{"content":", world"}}]}"#,
        r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
        r#"{"choices":[],"usage":{"prompt_tokens":5,"completion_tokens":2}}"#,
    ]))
    .await;
    let reg = registry(&server);

    let stream = reg
        .stream(request(), CancellationToken::new())
        .await
        .unwrap();
    let events = collect(stream).await;

    assert!(matches!(
        events.first(),
        Some(ModelEvent::MessageStarted { .. })
    ));
    let text: String = events
        .iter()
        .filter_map(|e| match e {
            ModelEvent::TextDelta { delta } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "Hello, world");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ModelEvent::MessageCompleted { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ModelEvent::UsageUpdated { .. }))
    );
    assert!(!events.iter().any(|e| matches!(e, ModelEvent::Error { .. })));
}

#[tokio::test]
async fn streaming_tool_call_reassembly() {
    let server = MockServer::start_one(MockResponse::sse(&[
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"grep","arguments":"{\"pat"}}]}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"tern\":\"x\"}"}}]}}]}"#,
        r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
    ]))
    .await;
    let reg = registry(&server);

    let stream = reg
        .stream(request(), CancellationToken::new())
        .await
        .unwrap();
    let events = collect(stream).await;

    let call = events
        .iter()
        .find_map(|e| match e {
            ModelEvent::ToolCallCompleted { call } => Some(call),
            _ => None,
        })
        .expect("tool call completes");
    assert_eq!(call.name, "grep");
    assert_eq!(call.id.as_str(), "call_1");
    assert_eq!(call.arguments["pattern"], "x");
}

#[tokio::test]
async fn stream_interrupted_is_reported() {
    // No [DONE], no finish event — the connection just closes.
    let server = MockServer::start_one(MockResponse::sse_interrupted(&[
        r#"{"choices":[{"delta":{"content":"partial"}}]}"#,
    ]))
    .await;
    let reg = registry(&server);

    let stream = reg
        .stream(request(), CancellationToken::new())
        .await
        .unwrap();
    let events = collect(stream).await;

    assert!(events.iter().any(|e| matches!(
        e,
        ModelEvent::Error {
            error
        } if error.kind == leveler_model::ModelErrorKind::StreamInterrupted
    )));
}

#[tokio::test]
async fn nonstream_rate_limit_is_one_physical_attempt() {
    let server = MockServer::start(vec![
        MockResponse::too_many_requests(),
        MockResponse::too_many_requests(),
    ])
    .await;
    let error = registry(&server)
        .generate(request(), CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.kind, leveler_model::ModelErrorKind::RateLimit);
    assert_eq!(server.request_count(), 1);
}

#[tokio::test]
async fn non_retryable_400_fails_fast() {
    let server = MockServer::start_one(MockResponse::Status {
        code: 400,
        body: r#"{"error":{"message":"bad"}}"#.into(),
    })
    .await;
    let reg = registry(&server);

    let result = reg.stream(request(), CancellationToken::new()).await;
    let err = result.err().expect("should fail");
    assert_eq!(err.kind, leveler_model::ModelErrorKind::InvalidRequest);
    assert_eq!(err.delivery_state, leveler_model::DeliveryState::Responded);
    assert_eq!(err.retryability(), leveler_model::Retryability::Never);
    assert_eq!(err.provider.as_deref(), Some("mock"));
    assert_eq!(err.model(), Some("m"), "the addressed model is stamped");
    assert_eq!(err.status, Some(400));
    assert_eq!(
        err.message, "bad",
        "the provider's own message is the reason, not the raw envelope"
    );
    assert_eq!(server.request_count(), 1, "400 must not be retried");
}

/// The real gateway shape: HTTP 400 whose body carries a structured
/// `error.code = invalid_api_key`. The classification reads that structured
/// code end to end (transport -> `ModelError`) and lands on `Auth`, never on
/// the free text. A genuine `invalid_request` code still lands on
/// `InvalidRequest` (the neighboring test).
#[tokio::test]
async fn structured_invalid_api_key_400_is_classified_as_auth() {
    let server = MockServer::start_one(MockResponse::Status {
        code: 400,
        body: r#"{"error":{"code":"invalid_api_key","message":"Incorrect API key provided"}}"#
            .into(),
    })
    .await;
    let reg = registry(&server);

    let err = reg
        .stream(request(), CancellationToken::new())
        .await
        .err()
        .expect("400 must fail");
    assert_eq!(err.kind, leveler_model::ModelErrorKind::Auth);
    assert_eq!(err.provider_code(), Some("invalid_api_key"));
    assert_eq!(err.status, Some(400));
    assert_eq!(err.delivery_state, leveler_model::DeliveryState::Responded);
    assert_eq!(
        err.retryability(),
        leveler_model::Retryability::Never,
        "auth is terminal"
    );
    assert_eq!(server.request_count(), 1);
}

/// A provider's structured error code and correlation id survive the whole
/// transport, so a report can name exactly what the vendor rejected and which
/// request to look up. Extracted once here; nothing downstream parses the body.
#[tokio::test]
async fn provider_error_code_and_request_id_are_preserved() {
    let server = MockServer::start_one(MockResponse::StatusWithHeaders {
        code: 400,
        body: r#"{"error":{"message":"tools.function.parameters is not a valid moonshot flavored json schema","type":"invalid_request_error","code":"invalid_request"}}"#.into(),
        headers: vec![("x-request-id".to_string(), "req_live_123".to_string())],
    })
    .await;
    let reg = registry(&server);

    let err = reg
        .stream(request(), CancellationToken::new())
        .await
        .err()
        .expect("400 must fail");
    assert_eq!(err.status, Some(400));
    assert_eq!(err.provider_code(), Some("invalid_request"));
    assert_eq!(err.request_id(), Some("req_live_123"));
    assert_eq!(
        err.message,
        "tools.function.parameters is not a valid moonshot flavored json schema"
    );
}

/// A provider body is untrusted external text. A secret-shaped token in it must
/// be redacted at the transport boundary, before anything stores or shows it.
#[tokio::test]
async fn a_secret_in_a_provider_error_body_is_redacted() {
    let server = MockServer::start_one(MockResponse::Status {
        code: 401,
        body: r#"{"error":{"message":"invalid key: sk-live-supersecret"}}"#.into(),
    })
    .await;
    let reg = registry(&server);

    let err = reg
        .stream(request(), CancellationToken::new())
        .await
        .err()
        .expect("401 must fail");
    assert!(
        !err.message.contains("sk-live-supersecret"),
        "secret leaked: {}",
        err.message
    );
    assert!(err.message.contains("[redacted]"), "{}", err.message);
}

/// Transient failures remain retryable facts for the caller's observed loop.
#[tokio::test]
async fn transient_gateway_failure_is_reported_before_any_retry() {
    let server = MockServer::start(vec![
        MockResponse::Status {
            code: 503,
            body: r#"{"error":{"message":"down"}}"#.into(),
        },
        MockResponse::too_many_requests(),
    ])
    .await;
    let error = registry(&server)
        .stream(request(), CancellationToken::new())
        .await
        .err()
        .unwrap();
    assert_eq!(
        error.kind,
        leveler_model::ModelErrorKind::ProviderUnavailable
    );
    assert!(error.is_safe_to_retry());
    assert_eq!(server.request_count(), 1);
}

/// A response whose body cannot be read is not "no response": the head was
/// received, and the transport must record what it carried so a gateway that
/// answers 200 with a broken stream can be told apart from one that never
/// answered at all.
///
/// The observation is diagnostic. Delivery state and retry stay exactly what
/// they were: this change adds facts, not policy.
#[tokio::test]
async fn a_body_that_cannot_be_decoded_reports_what_the_response_head_carried() {
    let server = MockServer::start_one(MockResponse::StallAfterPartialBody {
        // Deliberately an *unfinished* SSE frame: the decoder is still waiting
        // for the rest when the gateway stalls, which is what makes the failure
        // a body read rather than a clean end of stream.
        chunk: "data: {\"choices\":[{\"delta\":{\"content\":\"cu".into(),
        content_type: "text/event-stream".into(),
    })
    .await;
    let reg = registry_with_idle(&server, 1);
    let mut stream = reg
        .stream(request(), CancellationToken::new())
        .await
        .expect("the response head itself is valid");
    let mut error = None;
    let mut items = 0usize;
    while let Some(item) = stream.next().await {
        items += 1;
        match item {
            // The protocol layer reports a transport failure mid-stream as an
            // `Error` event carrying the transport's own error.
            Ok(ModelEvent::Error { error: item_error }) => {
                error = Some(item_error);
                break;
            }
            Ok(_) => {}
            Err(item_error) => {
                error = Some(item_error);
                break;
            }
        }
    }
    let error = error.unwrap_or_else(|| {
        panic!("a stalled body must fail the stream; it ended cleanly after {items} items")
    });
    assert!(
        error.message.contains("body"),
        "the failure must be the body read itself: {}",
        error.message
    );
    let observed = error
        .transport_observation()
        .expect("a body decode failure must carry what the head carried");
    assert_eq!(observed.status, Some(200));
    assert_eq!(observed.content_type.as_deref(), Some("text/event-stream"));
    assert!(
        observed.content_encoding.is_none(),
        "an unencoded response must report no encoding: {observed:?}"
    );
    assert!(
        observed.body_bytes.unwrap_or(0) > 0,
        "bytes read before the failure must be recorded: {observed:?}"
    );
    assert!(
        observed
            .body_tail
            .as_deref()
            .is_some_and(|tail| tail.contains("content")),
        "the tail of what arrived is the evidence a gateway problem needs: {observed:?}"
    );
    // Diagnostics do not decide delivery or retry.
    assert_eq!(
        error.delivery_state,
        leveler_model::DeliveryState::SentNoResponse
    );
}

/// A 504 may mean the upstream started: not a safe replay, so no auto retry.
#[tokio::test]
async fn gateway_timeout_504_is_not_auto_retried() {
    let server = MockServer::start_one(MockResponse::Status {
        code: 504,
        body: r#"{"error":{"message":"gateway timeout"}}"#.into(),
    })
    .await;
    let reg = registry(&server);
    let err = reg
        .stream(request(), CancellationToken::new())
        .await
        .err()
        .expect("504 must fail");
    assert_eq!(server.request_count(), 1, "504 must not be auto-retried");
    assert_eq!(err.status, Some(504));
    assert_eq!(err.delivery_state, leveler_model::DeliveryState::Responded);
    assert_eq!(err.retryability(), leveler_model::Retryability::Caution);
}

/// A connect failure provably did no provider-side work: `NotSent`, safe to
/// retry by the observed caller; transport itself sends only once.
#[tokio::test]
async fn a_connect_failure_is_not_sent_and_safe_to_retry() {
    // Nothing listens on port 1: the connection is refused before any byte.
    let reg = ProviderRegistry::build(RegistryInputs {
        providers: vec![(provider_config("http://127.0.0.1:1".into()), None)],
        models: vec![model_config()],
    })
    .expect("build registry");
    let err = reg
        .stream(request(), CancellationToken::new())
        .await
        .err()
        .expect("connect must fail");
    assert_eq!(err.delivery_state, leveler_model::DeliveryState::NotSent);
    assert_eq!(err.retryability(), leveler_model::Retryability::Safe);
    assert_eq!(err.kind, leveler_model::ModelErrorKind::ProviderUnavailable);
    assert_eq!(err.provider.as_deref(), Some("mock"));
}

#[tokio::test]
async fn one_runtime_call_is_one_physical_attempt() {
    let server = MockServer::start(vec![
        MockResponse::too_many_requests(),
        MockResponse::too_many_requests(),
        MockResponse::too_many_requests(),
    ])
    .await;
    let reg = registry(&server);

    let err = reg
        .stream(request(), CancellationToken::new())
        .await
        .err()
        .expect("the exhausted provider must fail");

    assert_eq!(server.request_count(), 1);
    // Rate-limit facts stay retryable; the outer observer owns the next send.
    assert!(
        err.is_safe_to_retry(),
        "a rate limit must survive provider exhaustion as Safe: {err:?}"
    );
    assert!(
        !err.provider_retries_exhausted,
        "transport has no hidden retry budget"
    );
}

#[tokio::test]
async fn fragmented_stream_is_tolerated() {
    // A complete SSE body delivered one byte per network chunk.
    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"frag\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
    let server = MockServer::start_one(MockResponse::fragmented(body, 1)).await;
    let reg = registry(&server);

    let stream = reg
        .stream(request(), CancellationToken::new())
        .await
        .unwrap();
    let events = collect(stream).await;

    let text: String = events
        .iter()
        .filter_map(|e| match e {
            ModelEvent::TextDelta { delta } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "frag");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ModelEvent::MessageCompleted { .. }))
    );
}

#[tokio::test]
async fn non_streaming_generate() {
    let server = MockServer::start_one(MockResponse::json_ok(
        r#"{"id":"r1","choices":[{"message":{"content":"answer"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":1}}"#,
    ))
    .await;
    let reg = registry(&server);

    let resp = reg
        .generate(request(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(resp.message.text_content(), "answer");
    assert_eq!(resp.usage.total(), 4);
}

#[tokio::test]
async fn cancellation_stops_before_request() {
    let server = MockServer::start_one(MockResponse::sse(&[
        r#"{"choices":[{"delta":{"content":"x"},"finish_reason":"stop"}]}"#,
    ]))
    .await;
    let reg = registry(&server);

    let token = CancellationToken::new();
    token.cancel();
    let result = reg.stream(request(), token).await;
    assert_eq!(
        result.err().map(|e| e.kind),
        Some(leveler_model::ModelErrorKind::Cancelled)
    );
}

#[tokio::test]
async fn rate_limit_preserves_retry_after_for_the_observed_caller() {
    let server = MockServer::start(vec![
        MockResponse::too_many_requests_retry_after(1),
        MockResponse::sse(&[r#"{"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}]}"#]),
    ])
    .await;
    let reg = registry(&server);
    let error = reg
        .stream(request(), CancellationToken::new())
        .await
        .err()
        .unwrap();
    assert_eq!(server.request_count(), 1);
    assert_eq!(error.retry_after_ms, Some(1000));
    assert!(error.is_safe_to_retry());
}

/// `[DONE]` is the OpenAI SSE protocol's explicit end-of-stream marker. A
/// gateway that streams the whole answer and then sends `[DONE]` WITHOUT ever
/// putting `finish_reason` in a chunk has delivered a complete response — the
/// decoder must accept it.
///
/// Treating `[DONE]` as noise instead makes the decoder keep waiting on a
/// stream the server considers finished: the answer is fully on screen while
/// the status line still reads "waiting for model", until the idle read timeout
/// fires and the whole (large) request is retried as StreamInterrupted.
#[tokio::test]
async fn done_sentinel_completes_a_stream_that_never_sent_finish_reason() {
    let server = MockServer::start_one(MockResponse::sse(&[
        r#"{"choices":[{"delta":{"content":"the whole answer"}}]}"#,
    ]))
    .await;
    let reg = registry(&server);

    let stream = reg
        .stream(request(), CancellationToken::new())
        .await
        .unwrap();
    let events = collect(stream).await;

    assert!(
        !events.iter().any(|e| matches!(
            e,
            ModelEvent::Error { error }
                if error.kind == leveler_model::ModelErrorKind::StreamInterrupted
        )),
        "[DONE] means the server finished; this must not read as an interruption: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ModelEvent::MessageCompleted { .. })),
        "the stream must terminate with a completion event: {events:?}"
    );
}

/// The counterpart to the case above: `[DONE]` with no content at all is NOT a
/// usable response, so it must keep reporting an interruption (retryable).
#[tokio::test]
async fn done_sentinel_with_no_content_is_still_an_interruption() {
    let server = MockServer::start_one(MockResponse::sse(&[])).await;
    let reg = registry(&server);

    let stream = reg
        .stream(request(), CancellationToken::new())
        .await
        .unwrap();
    let events = collect(stream).await;

    assert!(
        events.iter().any(|e| matches!(
            e,
            ModelEvent::Error { error }
                if error.kind == leveler_model::ModelErrorKind::StreamInterrupted
        )),
        "an empty [DONE]-only stream has no answer to accept: {events:?}"
    );
}

/// A provider whose idle watchdog fires quickly, so a silent gap is decided in
/// milliseconds instead of the shipped minute. Retries are off: this is about
/// the FIRST attempt surviving, not about recovering from a kill.
fn impatient_config(base_url: String) -> ProviderConfig {
    ProviderConfig {
        timeouts: Timeouts {
            connect_seconds: 5,
            request_seconds: 30,
            idle_stream_seconds: 1,
        },
        ..provider_config(base_url)
    }
}

fn impatient_registry(server: &MockServer) -> ProviderRegistry {
    ProviderRegistry::build(RegistryInputs {
        providers: vec![(impatient_config(server.base_url()), None)],
        models: vec![model_config()],
    })
    .expect("build registry")
}

/// A route that declares reasoning, so `generate` can know a non-streaming
/// call may stay silent while the model thinks.
fn reasoning_model_config() -> ModelProfile {
    let mut profile = model_config();
    profile.capabilities.reasoning = true;
    profile.reasoning = leveler_model::ReasoningConfig {
        style: leveler_model::ReasoningStyle::ThinkingFlag,
        supported_efforts: vec![leveler_model::ReasoningEffort::High],
        default_effort: Some(leveler_model::ReasoningEffort::High),
        ..Default::default()
    };
    profile
}

fn impatient_reasoning_registry(server: &MockServer) -> ProviderRegistry {
    ProviderRegistry::build(RegistryInputs {
        providers: vec![(impatient_config(server.base_url()), None)],
        models: vec![reasoning_model_config()],
    })
    .expect("build reasoning registry")
}

/// The provider that thinks for longer than the idle watchdog allows.
fn thinks_for(ms: u64) -> MockResponse {
    MockResponse::SilentThenJson {
        silent_ms: ms,
        body: r#"{"id":"r1","choices":[{"message":{"content":"answer"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":1}}"#
            .to_string(),
    }
}

/// F5: a non-streaming model call produces NO bytes while it reasons, so the
/// read-idle watchdog reads thinking as a dead connection and kills it — which
/// is what turned a 20-78s judgment into a 243.5s wall of four killed attempts.
/// A request that says its silence is expected survives it.
#[tokio::test]
async fn a_long_thinking_request_outlives_the_idle_watchdog() {
    let server = MockServer::start_one(thinks_for(1_500)).await;
    let reg = impatient_registry(&server);

    let mut req = request();
    req.transport = leveler_model::TransportPolicy::LongThinkingNonStreaming;
    req.deadline = Some(std::time::Instant::now() + std::time::Duration::from_secs(10));
    let resp = reg
        .generate(req, CancellationToken::new())
        .await
        .expect("silence while thinking is not a dead connection");
    assert_eq!(resp.message.text_content(), "answer");
    assert_eq!(server.request_count(), 1, "and it is not retried");
}

/// Control: an ordinary request keeps the watchdog it always had.
#[tokio::test]
async fn an_ordinary_request_still_dies_on_the_idle_watchdog() {
    let server = MockServer::start_one(thinks_for(1_500)).await;
    let reg = impatient_registry(&server);

    let error = reg
        .generate(request(), CancellationToken::new())
        .await
        .expect_err("the default policy is unchanged");
    assert!(
        format!("{error}").to_lowercase().contains("timeout")
            || format!("{error}").to_lowercase().contains("error sending"),
        "expected an idle timeout, got: {error}"
    );
}

/// The relaxed watchdog is not a licence to wait forever: the caller's
/// deadline still ends it, and nothing is returned.
#[tokio::test]
async fn a_long_thinking_request_still_dies_at_its_deadline() {
    let server = MockServer::start_one(thinks_for(3_000)).await;
    let reg = impatient_registry(&server);

    let mut req = request();
    req.transport = leveler_model::TransportPolicy::LongThinkingNonStreaming;
    req.deadline = Some(std::time::Instant::now() + std::time::Duration::from_millis(600));
    let started = std::time::Instant::now();
    let error = reg
        .generate(req, CancellationToken::new())
        .await
        .expect_err("the deadline is the bound");
    assert!(
        started.elapsed() < std::time::Duration::from_millis(2_000),
        "it must end at its own deadline, not at the provider's pace: {:?}",
        started.elapsed()
    );
    assert!(!format!("{error}").is_empty());
}

/// Two policies, one registry: the patient request must not lend its patience
/// to anyone else.
#[tokio::test]
async fn the_two_policies_do_not_share_a_watchdog() {
    let server = MockServer::start_one(thinks_for(1_500)).await;
    let reg = impatient_registry(&server);

    let mut patient = request();
    patient.transport = leveler_model::TransportPolicy::LongThinkingNonStreaming;
    patient.deadline = Some(std::time::Instant::now() + std::time::Duration::from_secs(10));
    let (patient_result, ordinary_result) = tokio::join!(
        reg.generate(patient, CancellationToken::new()),
        reg.generate(request(), CancellationToken::new()),
    );
    assert!(patient_result.is_ok(), "{patient_result:?}");
    assert!(ordinary_result.is_err(), "{ordinary_result:?}");
}

/// D2: a non-streaming request to a reasoning-capable route can stay silent
/// while the model thinks, so `generate` must select the patient client by
/// itself when the caller left the transport at Default and thinking is on.
/// The default request timeout still bounds it; thinking-disabled and
/// non-reasoning requests keep the idle watchdog, and streaming is untouched.
#[tokio::test]
async fn reasoning_generate_selects_the_patient_client_while_off_and_streaming_keep_the_watchdog() {
    // Non-streaming, reasoning route, thinking on, no caller transport or
    // deadline: 1.5 s of silence outlives the 1 s idle watchdog, and the 30 s
    // configured request timeout is the bound instead.
    let thinking = MockServer::start_one(thinks_for(1_500)).await;
    let reg = impatient_reasoning_registry(&thinking);
    let response = reg
        .generate(request(), CancellationToken::new())
        .await
        .expect("a reasoning route's silent non-streaming call uses the patient client");
    assert_eq!(response.message.text_content(), "answer");
    assert_eq!(thinking.request_count(), 1, "one physical attempt");

    // The same route with thinking explicitly disabled: silence is no longer
    // expected, so the default watchdog still kills the call.
    let mut off = request();
    off.thinking_disabled = true;
    let error = reg
        .generate(off, CancellationToken::new())
        .await
        .expect_err("thinking disabled keeps the idle watchdog");
    let text = format!("{error}").to_lowercase();
    assert!(
        text.contains("timeout") || text.contains("error sending"),
        "expected an idle timeout, got: {error}"
    );

    // A route without reasoning capability keeps the idle watchdog.
    let ordinary_server = MockServer::start_one(thinks_for(1_500)).await;
    let ordinary = impatient_registry(&ordinary_server);
    let error = ordinary
        .generate(request(), CancellationToken::new())
        .await
        .expect_err("a non-reasoning route keeps the idle watchdog");
    let text = format!("{error}").to_lowercase();
    assert!(
        text.contains("timeout") || text.contains("error sending"),
        "expected an idle timeout, got: {error}"
    );

    // Streaming keeps the default client even on a reasoning route: the
    // silent server must fail before a stream opens, not wait for the body.
    let silent_sse = MockServer::start_one(MockResponse::SilentThenJson {
        silent_ms: 1_500,
        body: "data: [DONE]\n\n".to_string(),
    })
    .await;
    let streaming = impatient_reasoning_registry(&silent_sse);
    let error = streaming
        .stream(request(), CancellationToken::new())
        .await
        .err()
        .expect("streaming keeps the idle watchdog on a reasoning route");
    let text = format!("{error}").to_lowercase();
    assert!(
        text.contains("timeout") || text.contains("error sending"),
        "expected an idle timeout before the stream opens, got: {error}"
    );
}

fn tool_call_message(ids: &[&str]) -> leveler_model::Message {
    leveler_model::Message {
        origin: None,
        role: Role::Assistant,
        content: ids
            .iter()
            .map(|id| leveler_model::ContentPart::ToolCall {
                call: leveler_model::ToolCall {
                    id: leveler_core::ToolCallId::new(*id),
                    name: "read".into(),
                    arguments: serde_json::json!({"path": "a.rs"}),
                },
            })
            .collect(),
        route: None,
    }
}

fn tool_result_message(ids: &[&str]) -> leveler_model::Message {
    leveler_model::Message {
        origin: None,
        role: Role::Tool,
        content: ids
            .iter()
            .map(|id| leveler_model::ContentPart::ToolResult {
                result: leveler_model::ToolResultContent {
                    call_id: leveler_core::ToolCallId::new(*id),
                    content: format!("result {id}"),
                    is_error: false,
                },
            })
            .collect(),
        route: None,
    }
}

fn request_with(messages: Vec<leveler_model::Message>) -> ModelRequest {
    ModelRequest::new(ModelRef::new("mock", "m"), messages)
}

fn assert_refused_before_send(error: &leveler_model::ModelError, needle: &str) {
    assert_eq!(
        error.kind,
        leveler_model::ModelErrorKind::ConversationProtocol,
        "{error}"
    );
    assert_eq!(error.delivery_state, leveler_model::DeliveryState::NotSent);
    assert_eq!(error.retryability(), leveler_model::Retryability::Never);
    assert!(error.message.contains(needle), "{}", error.message);
}

/// The DeepSeek 400 "Messages with role 'tool' must be a response to a
/// preceding message with 'tool_calls'" is a CodeLeveler defect when it
/// happens. The registry is the one provider boundary; an orphan result is
/// refused there, typed as an internal protocol error, and never sent.
#[tokio::test]
async fn an_orphan_tool_result_is_refused_before_it_is_sent() {
    let server = MockServer::start_one(MockResponse::sse(&[
        r#"{"choices":[{"delta":{"content":"x"},"finish_reason":"stop"}]}"#,
    ]))
    .await;
    let reg = registry(&server);
    let orphan = || {
        request_with(vec![
            leveler_model::Message::text(Role::User, "hi"),
            leveler_model::Message::text(Role::Assistant, "sure"),
            tool_result_message(&["call_orphan"]),
        ])
    };

    let Err(streamed) = reg.stream(orphan(), CancellationToken::new()).await else {
        panic!("stream must refuse an orphan tool result");
    };
    assert_refused_before_send(&streamed, "call_orphan");
    assert_eq!(streamed.provider.as_deref(), Some("mock"));

    let generated = reg
        .generate(orphan(), CancellationToken::new())
        .await
        .expect_err("generate must refuse an orphan tool result");
    assert_refused_before_send(&generated, "call_orphan");

    assert_eq!(server.request_count(), 0, "nothing reached the provider");
}

#[tokio::test]
async fn a_mismatched_tool_call_id_is_refused_before_it_is_sent() {
    let server = MockServer::start_one(MockResponse::sse(&[
        r#"{"choices":[{"delta":{"content":"x"},"finish_reason":"stop"}]}"#,
    ]))
    .await;
    let reg = registry(&server);
    let request = request_with(vec![
        leveler_model::Message::text(Role::User, "hi"),
        tool_call_message(&["call_a"]),
        tool_result_message(&["call_b"]),
    ]);
    let Err(error) = reg.stream(request, CancellationToken::new()).await else {
        panic!("a result for a call nobody made must be refused");
    };
    assert_refused_before_send(&error, "call_b");
    assert_eq!(server.request_count(), 0);
}

/// A valid multi-call round reaches the Chat Completions wire as one
/// `assistant.tool_calls` followed by one `role: tool` per call, in order.
#[tokio::test]
async fn a_multi_call_round_reaches_the_wire_paired() {
    let server = MockServer::start_one(MockResponse::sse(&[
        r#"{"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}]}"#,
    ]))
    .await;
    let reg = registry(&server);
    let request = request_with(vec![
        leveler_model::Message::text(Role::User, "hi"),
        tool_call_message(&["call_a", "call_b"]),
        tool_result_message(&["call_a", "call_b"]),
        leveler_model::Message::text(Role::Assistant, "done"),
        leveler_model::Message::text(Role::User, "again"),
    ]);
    let stream = reg.stream(request, CancellationToken::new()).await.unwrap();
    let _ = collect(stream).await;

    let bodies = server.request_bodies().await;
    let body: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
    let messages = body["messages"].as_array().unwrap();
    let roles: Vec<&str> = messages
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert_eq!(
        roles,
        ["user", "assistant", "tool", "tool", "assistant", "user"]
    );
    let call_ids: Vec<&str> = messages[1]["tool_calls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(call_ids, ["call_a", "call_b"]);
    assert_eq!(messages[2]["tool_call_id"], "call_a");
    assert_eq!(messages[3]["tool_call_id"], "call_b");
}

/// Return headers and retain an unfinished body until the test releases it.
async fn stalled_body_registry() -> (
    ProviderRegistry,
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = vec![0; 65536];
        let _ = socket.read(&mut request).await.unwrap();
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n").await.unwrap();
        let _ = ready_tx.send(());
        let _ = stop_rx.await;
    });
    let registry = ProviderRegistry::build(RegistryInputs {
        providers: vec![(provider_config(format!("http://{address}")), None)],
        models: vec![model_config()],
    })
    .unwrap();
    (registry, ready_rx, stop_tx)
}

#[tokio::test]
async fn cancellation_interrupts_nonstream_response_body() {
    let (registry, ready, _stop) = stalled_body_registry().await;
    let cancellation = CancellationToken::new();
    let token = cancellation.clone();
    let call = tokio::spawn(async move { registry.generate(request(), token).await });
    ready.await.unwrap();
    cancellation.cancel();
    let result = tokio::time::timeout(std::time::Duration::from_millis(500), call).await;
    assert!(
        matches!(result, Ok(Ok(Err(e))) if e.kind == leveler_model::ModelErrorKind::Cancelled),
        "cancel must wake body read"
    );
}

#[tokio::test]
async fn cancellation_interrupts_provider_stream_body() {
    let (registry, ready, _stop) = stalled_body_registry().await;
    let cancellation = CancellationToken::new();
    let mut stream = registry
        .stream(request(), cancellation.clone())
        .await
        .unwrap();
    ready.await.unwrap();
    assert!(matches!(
        stream.next().await,
        Some(Ok(ModelEvent::MessageStarted { .. }))
    ));
    cancellation.cancel();
    let result = tokio::time::timeout(std::time::Duration::from_millis(500), stream.next()).await;
    assert!(
        matches!(result, Ok(Some(Err(e))) if e.kind == leveler_model::ModelErrorKind::Cancelled),
        "cancel must wake provider stream read"
    );
}

async fn assert_body_read_failure(response: MockResponse) {
    let server = MockServer::start_one(response).await;
    let error = registry(&server)
        .generate(request(), CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(server.request_count(), 1);
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 1, "one fully drained and recorded request");
    serde_json::from_str::<serde_json::Value>(&bodies[0]).unwrap();
    assert_eq!(
        error.kind,
        leveler_model::ModelErrorKind::Transport,
        "{error:?}"
    );
    assert_eq!(
        error.delivery_state,
        leveler_model::DeliveryState::SentNoResponse
    );
    assert!(
        error.message.contains("body"),
        "raw HTTP diagnostic: {error:?}"
    );
}

/// Incomplete HTTP delivery is not evidence of malformed model JSON.
#[tokio::test]
async fn body_read_truncated_nonstream_is_transport() {
    assert_body_read_failure(MockResponse::TruncatedBody {
        body: "{\"choices\":".into(),
        content_type: "application/json".into(),
    })
    .await;
}

/// HTTP decompression runs before the protocol decoder sees model JSON.
#[tokio::test]
async fn body_read_invalid_gzip_is_transport() {
    assert_body_read_failure(MockResponse::StatusWithHeaders {
        code: 200,
        body: "not gzip bytes".into(),
        headers: vec![("Content-Encoding".into(), "gzip".into())],
    })
    .await;
}

#[tokio::test]
async fn body_read_stream_failure_is_one_physical_attempt() {
    let server = MockServer::start(vec![
        MockResponse::TruncatedBody {
            body: String::new(),
            content_type: "text/event-stream".into(),
        },
        MockResponse::sse(&[
            r#"{"choices":[{"delta":{"content":"must not replay"},"finish_reason":"stop"}]}"#,
        ]),
    ])
    .await;
    let mut stream = registry(&server)
        .stream(request(), CancellationToken::new())
        .await
        .unwrap();
    let mut failure = None;
    while let Some(item) = stream.next().await {
        match item {
            Err(error) | Ok(ModelEvent::Error { error }) => {
                failure = Some(error);
                break;
            }
            Ok(ModelEvent::MessageCompleted { .. }) => panic!("broken body cannot complete"),
            _ => {}
        }
    }
    assert_eq!(server.request_count(), 1);
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 1);
    serde_json::from_str::<serde_json::Value>(&bodies[0]).unwrap();
    let error = failure.expect("actual HTTP body read failure");
    assert_eq!(
        error.kind,
        leveler_model::ModelErrorKind::Transport,
        "{error:?}"
    );
    assert!(error.message.contains("body"), "raw diagnostic: {error:?}");
}

#[tokio::test]
async fn complete_http_invalid_json_remains_protocol_decode() {
    let server = MockServer::start_one(MockResponse::json_ok("{\"choices\":")).await;
    let error = registry(&server)
        .generate(request(), CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.kind, leveler_model::ModelErrorKind::Decode);
    assert_eq!(error.retryability(), leveler_model::Retryability::Never);
    assert_eq!(server.request_count(), 1);
    assert_eq!(server.request_bodies().await.len(), 1);
}

#[tokio::test]
async fn a_decode_failure_still_reports_the_providers_own_attempt_usage() {
    let server = MockServer::start(vec![
        MockResponse::json_ok(
            r#"{"choices":[{"message":{"tool_calls":[{"function":{"name":"record","arguments":"{"}}]}}],"usage":{"prompt_tokens":1285,"completion_tokens":159,"prompt_tokens_details":{"cached_tokens":1152},"completion_tokens_details":{"reasoning_tokens":9}}}"#,
        ),
        MockResponse::sse(&[
            r#"{"choices":[{"delta":{"content":"OK"},"finish_reason":"stop"}]}"#,
            r#"{"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":1}}"#,
        ]),
    ])
    .await;
    let probe = leveler_provider::probe_basic(
        &registry(&server),
        &ModelRef::new("mock", "m"),
        CancellationToken::new(),
    )
    .await;
    assert_eq!(server.request_count(), 2);
    assert_eq!(probe.attempts.len(), 2);
    let first = &probe.attempts[0];
    let error = first.error.as_ref().unwrap();
    assert_eq!(error.kind, leveler_model::ModelErrorKind::Decode);
    assert_eq!(error.retryability(), leveler_model::Retryability::Never);
    assert_eq!(error.reported_usage(), Some(first.usage));
    let serialized = serde_json::to_value(error).unwrap();
    assert!(serialized["diagnostics"].get("reported_usage").is_none());
    assert_eq!(
        (first.usage.input_tokens, first.usage.output_tokens),
        (1285, 159)
    );
    assert_eq!(first.usage.cached_input_tokens, 1152);
    assert_eq!(first.usage.reasoning_tokens, Some(9));
    assert_eq!(probe.attempts[1].usage.total(), 4);
}

/// A failed catalog lookup must not remove an explicitly configured model.
#[tokio::test]
async fn malformed_discovery_preserves_manual_model_requests() {
    let server = MockServer::start(vec![
        MockResponse::json_ok(r#"{"data":{"unexpected":true}}"#),
        MockResponse::json_ok(r#"{"id":"r1","choices":[{"message":{"content":"answer"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":1}}"#),
    ]).await;
    let config = provider_config(server.base_url());
    let original = config.clone();
    let reg = registry(&server);
    assert!(matches!(
        leveler_provider::discovery::list_remote_models(&config).await,
        Err(leveler_provider::discovery::DiscoveryError::Malformed { .. })
    ));
    assert_eq!(config, original);
    let response = reg
        .generate(request(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(response.message.text_content(), "answer");
    assert_eq!(server.request_count(), 2);
    let bodies = server.request_bodies().await;
    let request: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
    assert_eq!(request["model"], "mock-model");
}

#[tokio::test]
async fn each_probe_attempt_keeps_its_own_request_id_even_with_equal_usage_or_failure() {
    let normal = MockResponse::json_ok(
        r#"{"id":"upstream","choices":[{"message":{"role":"assistant","content":"OK"},"finish_reason":"stop"}],"usage":{"prompt_tokens":12,"completion_tokens":1}}"#,
    );
    let stream = MockResponse::sse(&[
        r#"{"id":"upstream","choices":[{"delta":{"content":"OK"},"finish_reason":"stop"}]}"#,
        r#"{"id":"upstream","choices":[],"usage":{"prompt_tokens":12,"completion_tokens":1}}"#,
    ]);
    let server = MockServer::start(vec![
        normal,
        stream,
        MockResponse::server_error(),
        MockResponse::TruncatedBody {
            body: "data: {".into(),
            content_type: "text/event-stream".into(),
        },
    ])
    .await;
    let reg = registry(&server);
    let model = ModelRef::new("mock", "m");
    let good = leveler_provider::probe_basic(&reg, &model, CancellationToken::new()).await;
    let bad = leveler_provider::probe_basic(&reg, &model, CancellationToken::new()).await;
    assert!(good.healthy());
    assert_eq!(good.attempts.len(), 2);
    assert!(good.attempts.iter().all(|row| row.usage.total() == 13));
    assert_eq!(bad.attempts.len(), 2);
    let heads = server.request_heads().await;
    assert_eq!(heads.len(), 4);
    let mut seen = std::collections::BTreeSet::new();
    for (row, head) in good.attempts.iter().chain(&bad.attempts).zip(heads) {
        let id = row
            .provider_request_id
            .as_deref()
            .expect("missing local probe request ID");
        assert!(seen.insert(id));
        assert!(
            head.lines()
                .any(|line| line.eq_ignore_ascii_case(&format!("x-client-request-id: {id}")))
        );
    }
    assert!(bad.attempts.iter().all(|row| row.error.is_some()));
}

#[tokio::test]
async fn local_chat_gateway_observes_only_the_generated_logical_id_across_attempts() {
    let other = MockServer::start_one(MockResponse::server_error()).await;
    let server = MockServer::start_one(MockResponse::StatusWithHeaders {
        code: 307,
        body: String::new(),
        headers: vec![("Location".into(), other.base_url())],
    })
    .await;
    let reg = registry(&server);
    let req = request();
    let header = format!("x-client-request-id: {}", req.request_id);
    for _ in 0..2 {
        let error = reg
            .stream(req.clone(), CancellationToken::new())
            .await
            .err()
            .unwrap();
        assert_eq!(error.status, Some(307));
    }
    let error = reg
        .generate(req, CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.status, Some(307));
    assert_eq!(other.request_count(), 0);
    let heads = server.request_heads().await;
    assert_eq!(heads.len(), 3);
    for head in heads {
        assert_eq!(
            head.lines()
                .filter(|line| line.eq_ignore_ascii_case(&header))
                .count(),
            1
        );
    }
    let mut custom = request();
    custom.request_id = leveler_core::RequestId::new("caller-supplied-context");
    reg.generate(custom, CancellationToken::new())
        .await
        .unwrap_err();
    let heads = server.request_heads().await;
    assert!(
        !heads
            .last()
            .unwrap()
            .to_ascii_lowercase()
            .contains("x-client-request-id")
    );
}

#[tokio::test]
async fn provider_refuses_redirects_for_both_clients() {
    let other = MockServer::start_one(MockResponse::server_error()).await;
    let redirect = || MockResponse::StatusWithHeaders {
        code: 307,
        body: String::new(),
        headers: vec![("Location".into(), other.base_url())],
    };
    let gateway = MockServer::start(vec![redirect(), redirect()]).await;
    let mut config = provider_config(gateway.base_url());
    config
        .headers
        .insert("x-gateway-key".into(), "fixture-key".into());
    config.protocol = ProtocolKind::AnthropicMessages;
    let mut profile = model_config();
    profile.protocol = config.protocol;
    let reg = ProviderRegistry::build(RegistryInputs {
        providers: vec![(config, Some("fixture-key".into()))],
        models: vec![profile],
    })
    .unwrap();
    let stream = reg
        .stream(request(), CancellationToken::new())
        .await
        .err()
        .unwrap();
    let mut patient = request();
    patient.transport = leveler_model::TransportPolicy::LongThinkingNonStreaming;
    let generate = reg
        .generate(patient, CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(other.request_count(), 0);
    for head in gateway.request_heads().await {
        assert!(head.contains("x-api-key: fixture-key"));
        assert!(head.contains("x-gateway-key: fixture-key"));
        assert!(!head.to_ascii_lowercase().contains("x-client-request-id"));
    }
    for error in [stream, generate] {
        assert_eq!(error.status, Some(307));
        assert!(!error.message.contains("fixture-key"));
        assert!(!error.is_retryable_by_lifecycle());
    }
}

#[tokio::test]
async fn provider_preserves_error_head_when_body_decompression_fails() {
    for code in [400, 401, 504, 429] {
        let server = MockServer::start_one(MockResponse::StatusWithHeaders {
            code,
            body: "truncated gzip".into(),
            headers: vec![
                ("Content-Encoding".into(), "gzip".into()),
                ("X-Request-Id".into(), "req_cut".into()),
                ("Retry-After".into(), "17".into()),
            ],
        })
        .await;
        let error = registry(&server)
            .stream(request(), CancellationToken::new())
            .await
            .err()
            .unwrap();
        assert_eq!(error.status, Some(code));
        assert_eq!(
            error.delivery_state,
            leveler_model::DeliveryState::Responded
        );
        assert_eq!(error.request_id(), Some("req_cut"));
        assert_eq!(error.retry_after_ms, Some(17000));
        assert_eq!(error.is_retryable_by_lifecycle(), code == 429);
        assert_eq!(error.transport_observation().unwrap().status, Some(code));
    }
}

#[tokio::test]
async fn provider_bounds_non_streaming_body_without_content_length() {
    let server = MockServer::start_one(MockResponse::Sse {
        body: " ".repeat(16 * 1024 * 1024 + 1),
    })
    .await;
    let error = registry(&server)
        .generate(request(), CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(
        error.delivery_state,
        leveler_model::DeliveryState::Responded
    );
    assert_eq!(error.kind, leveler_model::ModelErrorKind::Decode);
    assert!(error.message.contains("limit"));
    assert!(!error.is_retryable_by_lifecycle());
}

#[tokio::test]
async fn provider_bounds_error_body_before_decoding_it() {
    let server = MockServer::start_one(MockResponse::Status {
        code: 401,
        body: format!(r#"{{"error":{{"message":"{}"}}}}"#, "x".repeat(64 * 1024)),
    })
    .await;
    let error = registry(&server)
        .generate(request(), CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.status, Some(401));
    assert!(error.message.contains("limit"));
    assert!(!error.is_retryable_by_lifecycle());
}
