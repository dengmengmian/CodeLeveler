//! Real-provider and controlled-fault evidence for the standalone consumer.
//! Real tests are `#[ignore]` and need TAOTOKEN_API_KEY in the environment;
//! the key is never printed.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use sales_agent_consumer::{
    dataset, oracle, real_registry, run_with_runtime, Summary, Validation,
};
use tokio_util::sync::CancellationToken;

const TAOTOKEN: &str = "https://taotoken.net/api/v1";

fn assert_business_oracle(report: &sales_agent_consumer::RunReport) {
    let rows = dataset();
    let (expected_summary, expected_validation) = oracle(&rows);
    let names: Vec<&str> = report.calls.iter().map(|call| call.name.as_str()).collect();
    for required in ["sales_validate", "sales_summary", "sales_list"] {
        assert!(
            names.contains(&required),
            "real model did not call required tool `{required}`; called {names:?}"
        );
    }
    assert!(
        report.calls.iter().all(|call| !call.is_error),
        "a domain tool returned an error: {:?}",
        report.calls
    );
    let validation_call = report
        .calls
        .iter()
        .find(|call| call.name == "sales_validate")
        .expect("sales_validate called");
    let validation: Validation = serde_json::from_str(&validation_call.content).unwrap();
    assert_eq!(validation, expected_validation);

    let summary_calls: Vec<&sales_agent_consumer::ToolInvocation> = report
        .calls
        .iter()
        .filter(|call| call.name == "sales_summary")
        .collect();
    let summary_call = summary_calls
        .iter()
        .find(|call| {
            call.arguments
                .get("region")
                .and_then(|value| value.as_str())
                .is_none()
        })
        .or_else(|| summary_calls.first())
        .expect("sales_summary called");
    let summary: Summary = serde_json::from_str(&summary_call.content).unwrap();
    if summary_call
        .arguments
        .get("region")
        .and_then(|value| value.as_str())
        .is_none()
    {
        assert_eq!(summary, expected_summary);
        assert_eq!(summary.total_revenue_cents, 1_410_000);
        assert_eq!(summary.regions["east"].closed_revenue_cents, 850_000);
        assert_eq!(summary.regions["west"].closed_revenue_cents, 560_000);
    } else {
        let region = summary_call.arguments["region"].as_str().unwrap();
        assert_eq!(summary.regions[region], expected_summary.regions[region]);
    }

    let list_call = report
        .calls
        .iter()
        .find(|call| call.name == "sales_list")
        .expect("sales_list called");
    let listed: serde_json::Value = serde_json::from_str(&list_call.content).unwrap();
    assert!(listed.as_array().is_some_and(|rows| !rows.is_empty()));

    let answer = &report.stop.last_text;
    assert!(!answer.trim().is_empty(), "model returned no final answer");
    let normalized: String = answer.chars().filter(|c| c.is_ascii_digit()).collect();
    assert!(
        normalized.contains("1410000"),
        "final answer missing the oracle revenue total 1410000:\n{answer}"
    );
    assert!(
        answer.contains("S-1005") && answer.contains("S-1007") && answer.contains("S-1004"),
        "final answer missing anomaly ids:\n{answer}"
    );
}

#[tokio::test]
#[ignore = "real provider: needs TAOTOKEN_API_KEY and spends real tokens"]
async fn real_provider_multi_step_tool_calling_matches_oracle() {
    let (registry, model) = real_registry("TAOTOKEN_API_KEY", TAOTOKEN).expect("real route");
    let events = Arc::new(Mutex::new(Vec::new()));
    let report = run_with_runtime(
        registry,
        model,
        dataset(),
        "Analyze the controlled sales records using all three tools: first sales_validate, \
         then sales_summary for the whole dataset, and sales_list filtered to region east. \
         After the tool results return, reply with the anomaly ids and the exact revenue \
         totals in cents reported by the tools.",
        CancellationToken::new(),
        Some(Arc::clone(&events)),
    )
    .await
    .expect("real run");
    assert_eq!(
        report.stop.reason,
        leveler_agent_core::StopReason::ModelEnd,
        "real model did not end normally: {:?}\nanswer={}",
        report.stop.reason,
        report.stop.last_text
    );
    assert!(
        report.stop.model_steps >= 2,
        "multi-step tool run expected: {}",
        report.stop.model_steps
    );
    assert!(report.usage.input_tokens > 0, "real usage missing input tokens");
    assert!(report.usage.output_tokens > 0, "real usage missing output tokens");
    assert!(!report.events.is_empty());
    assert_business_oracle(&report);
    println!(
        "REAL_CONSUMER_EVIDENCE provider=taotoken model=deepseek-flash steps={} calls={:?} usage_in={} usage_out={} cached={} final_chars={}",
        report.stop.model_steps,
        report.calls.iter().map(|call| call.name.as_str()).collect::<Vec<_>>(),
        report.usage.input_tokens,
        report.usage.output_tokens,
        report.usage.cached_input_tokens,
        report.stop.last_text.chars().count()
    );
}

#[tokio::test]
#[ignore = "real provider: needs TAOTOKEN_API_KEY and spends real tokens"]
async fn real_provider_cancellation_stops_the_run_between_rounds() {
    let (registry, model) = real_registry("TAOTOKEN_API_KEY", TAOTOKEN).expect("real route");
    let events = Arc::new(Mutex::new(Vec::new()));
    let token = CancellationToken::new();
    let watcher_events = Arc::clone(&events);
    let watcher_token = token.clone();
    let watcher = tokio::spawn(async move {
        for _ in 0..3000 {
            let saw_tool = watcher_events
                .lock()
                .expect("events lock")
                .iter()
                .any(|event| {
                    matches!(
                        event,
                        leveler_agent_core::AgentEvent::ToolCallFinished { .. }
                    )
                });
            if saw_tool {
                watcher_token.cancel();
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    let report = run_with_runtime(
        registry,
        model,
        dataset(),
        "Call sales_validate, then continue with the sales analysis.",
        token,
        Some(Arc::clone(&events)),
    )
    .await
    .expect("cancelled real run should settle");
    watcher.abort();
    assert_eq!(
        report.stop.reason,
        leveler_agent_core::StopReason::Cancelled,
        "expected cancellation between rounds, got {:?}",
        report.stop.reason
    );
    assert!(!report.calls.is_empty(), "at least one real tool call should have completed");
    println!(
        "REAL_CANCEL_EVIDENCE stop={:?} steps={} calls={} usage_in={} usage_out={}",
        report.stop.reason,
        report.stop.model_steps,
        report.calls.len(),
        report.usage.input_tokens,
        report.usage.output_tokens
    );
}

#[tokio::test]
#[ignore = "real provider endpoint: uses an intentionally invalid key, no user secret"]
async fn real_provider_auth_error_classification_is_typed() {
    let profile: leveler_model::ModelProfile = serde_yaml::from_str(
        r#"
id: deepseek-flash
provider: taotoken-invalid
model_id: deepseek-flash
protocol: openai_chat
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: false }
limits: { context_window: 131072, reliable_context: 98304, max_output_tokens: 1024, max_tool_schema_bytes: 32768, max_parallel_tool_calls: 1 }
"#,
    )
    .unwrap();
    let invalid_key = "invalid-key-for-classification-only".to_string();
    let config = leveler_provider::ProviderConfig {
        id: "taotoken-invalid".into(),
        protocol: leveler_model::ProtocolKind::OpenAiChat,
        base_url: TAOTOKEN.into(),
        api_key_env: String::new(),
        api_key: Some(invalid_key.clone()),
        headers: Default::default(),
        timeouts: leveler_provider::Timeouts {
            connect_seconds: 10,
            request_seconds: 30,
            idle_stream_seconds: 20,
        },
    };
    let registry = leveler_provider::ProviderRegistry::build(leveler_provider::RegistryInputs {
        providers: vec![(config, Some(invalid_key))],
        models: vec![profile],
    })
    .unwrap();
    use leveler_model::{Message, ModelRef, ModelRequest, ModelRuntime, Role};
    let request = ModelRequest::new(
        ModelRef::new("taotoken-invalid", "deepseek-flash"),
        vec![Message::text(Role::User, "ping")],
    );
    let error = registry
        .generate(request, CancellationToken::new())
        .await
        .expect_err("invalid key must fail");
    assert_eq!(error.kind, leveler_model::ModelErrorKind::Auth, "{error}");
    assert_eq!(
        error.delivery_state,
        leveler_model::DeliveryState::Responded,
        "HTTP 401 is a responded request: {error}"
    );
    assert!(!error.message.contains("invalid-key-for-classification-only"));
    println!(
        "REAL_ERROR_CLASSIFICATION kind={:?} delivery={:?} retryability={:?}",
        error.kind,
        error.delivery_state,
        error.retryability()
    );
}

#[tokio::test]
async fn controlled_connect_failure_classifies_as_not_sent() {
    let profile: leveler_model::ModelProfile = serde_yaml::from_str(
        r#"
id: m
provider: dead
model_id: m
protocol: openai_chat
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: false }
limits: { context_window: 8192, reliable_context: 4096, max_output_tokens: 1024, max_tool_schema_bytes: 8192, max_parallel_tool_calls: 1 }
"#,
    )
    .unwrap();
    let config = leveler_provider::ProviderConfig {
        id: "dead".into(),
        protocol: leveler_model::ProtocolKind::OpenAiChat,
        base_url: "http://127.0.0.1:1/v1".into(),
        api_key_env: String::new(),
        api_key: None,
        headers: Default::default(),
        timeouts: leveler_provider::Timeouts {
            connect_seconds: 2,
            request_seconds: 5,
            idle_stream_seconds: 2,
        },
    };
    let registry = leveler_provider::ProviderRegistry::build(leveler_provider::RegistryInputs {
        providers: vec![(config, None)],
        models: vec![profile],
    })
    .unwrap();
    use leveler_model::{Message, ModelRef, ModelRequest, ModelRuntime, Role};
    let error = registry
        .generate(
            ModelRequest::new(
                ModelRef::new("dead", "m"),
                vec![Message::text(Role::User, "ping")],
            ),
            CancellationToken::new(),
        )
        .await
        .expect_err("connect must fail");
    assert_eq!(error.delivery_state, leveler_model::DeliveryState::NotSent, "{error}");
    assert_ne!(error.kind, leveler_model::ModelErrorKind::Auth);
}
