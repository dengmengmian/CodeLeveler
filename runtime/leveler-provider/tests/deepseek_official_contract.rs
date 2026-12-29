//! Offline contract tests for the DeepSeek Official OpenAI-compatible route.
//!
//! These tests drive the SHIPPED catalog assets and the production provider
//! stack (catalog YAML → `ModelProfile` → `ProviderRegistry` → projection →
//! OpenAI-Chat encoder/decoder → compaction) without any network call. They
//! cover the F0 shapes the existing per-layer tests leave open for DeepSeek:
//!
//! * catalog asset → route resolution and the resolved replay contract;
//! * the DS profile matrix (default/low/high/off/pro-high/pro-max and the
//!   provider-service-default `auto` wire);
//! * first call, multiple tool calls, tool result, consecutive rounds, new
//!   turn, resume, restart, model switch, tool-free, streaming and
//!   non-streaming;
//! * compaction: retained reasoning survives, elided reasoning leaves, and the
//!   tool-free briefing request omits `reasoning_content`;
//! * official usage/cache/reasoning field mapping and cost arithmetic.
//!
//! Worker/subagent/group/automation share the same Executor/runtime path
//! (verified by source trace in `f0-provider-audit.md`); their real-provider
//! evidence comes from the Lead's product harness, not from this crate-level
//! file.
//!
//! The ignored test at the bottom is the adapter-level real smoke for the
//! Lead. It spends official tokens only when explicitly run with
//! `--ignored` and a `DEEPSEEK_API_KEY` in the environment; it never prints
//! the key or the reasoning text.

use async_trait::async_trait;
use futures::StreamExt;
use leveler_context::compact_messages;
use leveler_context::compaction::summary_request_for_scope;
use leveler_model::{
    ContentPart, FinishReason, Message, ModelEvent, ModelPricing, ModelProfile, ModelRef,
    ModelRequest, ModelResponse, ModelRuntime, ProtocolAdapter, ProtocolContext, ProtocolKind,
    ReasoningEffort, ReasoningReplayContract, ReasoningReplayScope, ReasoningRetention,
    ReasoningStyle, Role, RouteIdentity, ThinkingCapabilities, ThinkingLevel, ThinkingProjection,
    TokenUsage, ToolCall, ToolChoice, ToolDefinition, ToolResultContent, deployment_identity,
};
use leveler_protocol::OpenAiChatAdapter;
use leveler_provider::config::{ProviderConfig, Timeouts};
use leveler_provider::{ProviderRegistry, RegistryInputs};
use leveler_test_support::{MockResponse, MockServer};
use tokio_util::sync::CancellationToken;

const FLASH: &str = "deepseek-flash";
const PRO: &str = "deepseek-v4-pro";
const PROVIDER: &str = "deepseek";
const OFFICIAL_BASE: &str = "https://api.deepseek.com";

fn asset_path(relative: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../capabilities/leveler-model-catalog/assets")
        .join(relative)
}

/// Parse a shipped model asset. `ModelProfile` ignores the catalog-only
/// `aliases`/`evidence` keys, so the test reads exactly what the product
/// embeds instead of restating the facts in a fixture.
fn shipped_profile(file: &str) -> ModelProfile {
    let path = asset_path(&format!("models/{file}"));
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read shipped asset {}: {error}", path.display()));
    serde_yaml::from_str(&raw)
        .unwrap_or_else(|error| panic!("parse shipped asset {}: {error}", path.display()))
}

/// Parse the shipped provider asset with its documented default endpoint.
fn shipped_provider() -> ProviderConfig {
    let path = asset_path("providers/deepseek.yaml");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read shipped provider {}: {error}", path.display()));
    let expanded = leveler_provider::expand_env_with(&raw, |_| None)
        .unwrap_or_else(|error| panic!("expand shipped provider: {error}"));
    leveler_provider::config::parse_provider_config(&expanded, &path.display().to_string())
        .unwrap_or_else(|error| panic!("parse shipped provider: {error}"))
}

fn route(model: &str) -> RouteIdentity {
    RouteIdentity {
        provider: PROVIDER.into(),
        model: model.into(),
        api: Some(ProtocolKind::OpenAiChat),
        deployment: Some(deployment_identity(OFFICIAL_BASE)),
    }
}

fn route_at(model: &str, base_url: &str) -> RouteIdentity {
    RouteIdentity {
        provider: PROVIDER.into(),
        model: model.into(),
        api: Some(ProtocolKind::OpenAiChat),
        deployment: Some(deployment_identity(base_url)),
    }
}

fn context_for(profile: &ModelProfile, base_url: &str) -> ProtocolContext {
    let effective = profile.effective_route_capabilities();
    ProtocolContext {
        base_url: base_url.to_string(),
        model_id: profile.model_id.clone(),
        api_key: Some("sk-test".into()),
        extra_headers: Vec::new(),
        reasoning: profile.reasoning.clone(),
        parallel_tool_calls: effective.parallel_tool_calls,
        supports_temperature: profile.compatibility.supports_temperature,
        thinking_supports_forced_tool_choice: profile
            .compatibility
            .thinking_supports_forced_tool_choice,
        supports_forced_tool_choice: effective.forced_tool_choice,
        reasoning_replay: ReasoningReplayContract::for_route(profile),
        prompt_cache_control: profile.compatibility.prompt_cache_control.unwrap_or(false),
        mid_conversation_system: profile
            .compatibility
            .mid_conversation_system
            .unwrap_or(false),
    }
}

/// What the production policy resolver projects for a canonical Thinking
/// Level (`coding/policy.rs`): an effort, an explicit disable, or no override.
fn thinking_wire(profile: &ModelProfile, level: ThinkingLevel) -> (bool, Option<ReasoningEffort>) {
    let caps = ThinkingCapabilities::of(profile.capabilities.reasoning, &profile.reasoning);
    match caps.request(level) {
        ThinkingProjection::Effort(effort) => (false, Some(effort)),
        ThinkingProjection::Disabled | ThinkingProjection::BetweenTools => (true, None),
        ThinkingProjection::Omit => (false, None),
    }
}

fn tool_def(name: &str) -> ToolDefinition {
    ToolDefinition {
        name: name.into(),
        description: format!("test tool {name}"),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {"value": {"type": "string"}},
            "required": ["value"]
        }),
    }
}

fn tool_result(call_id: &str, content: &str) -> Message {
    Message::from_parts(
        Role::Tool,
        vec![ContentPart::ToolResult {
            result: ToolResultContent {
                call_id: leveler_core::ToolCallId::new(call_id),
                content: content.into(),
                is_error: false,
            },
        }],
        None,
    )
}

/// An assistant turn as the runtime assembles it, stamped with the route that
/// produced it (or unstamped for the legacy/unproven case).
fn assistant(
    author: Option<RouteIdentity>,
    reasoning: Option<&str>,
    text: &str,
    calls: &[(&str, &str)],
) -> Message {
    let mut content = Vec::new();
    if let Some(reasoning) = reasoning {
        content.push(ContentPart::Reasoning {
            text: reasoning.into(),
        });
    }
    if !text.is_empty() {
        content.push(ContentPart::Text { text: text.into() });
    }
    for (id, name) in calls {
        content.push(ContentPart::ToolCall {
            call: ToolCall {
                id: leveler_core::ToolCallId::new(*id),
                name: (*name).into(),
                arguments: serde_json::json!({"value": "x"}),
            },
        });
    }
    let mut message = Message::from_parts(Role::Assistant, content, None);
    message.route = author;
    message
}

fn user(text: &str) -> Message {
    Message::user_input(text)
}

/// Build the production-shaped request: a projection stamped with the route it
/// addresses, exactly as `leveler-agent-core` does before encoding.
fn request_for(
    profile: &ModelProfile,
    author: &RouteIdentity,
    messages: &[Message],
    tools: &[ToolDefinition],
    level: ThinkingLevel,
) -> ModelRequest {
    let (thinking_disabled, effort) = thinking_wire(profile, level);
    let mut request = ModelRequest::new(
        ModelRef::new(PROVIDER, profile.id.clone()),
        messages.to_vec(),
    );
    request.tools = tools.to_vec();
    request.max_output_tokens = Some(8_192);
    request.reasoning_effort = effort;
    request.thinking_disabled = thinking_disabled;
    request.projection = Some(leveler_model::RequestProjection::project_for_route(
        &request.messages,
        &request.tools,
        ReasoningReplayContract::for_route(profile),
        ReasoningRetention::All,
        Some(author),
    ));
    request
}

fn encode(
    profile: &ModelProfile,
    request: &ModelRequest,
    base_url: &str,
    stream: bool,
) -> serde_json::Value {
    OpenAiChatAdapter::new()
        .encode_request(request, &context_for(profile, base_url), stream)
        .expect("DeepSeek request encodes")
        .body
}

fn reasoning_contents(body: &serde_json::Value) -> Vec<Option<String>> {
    body["messages"]
        .as_array()
        .expect("messages array")
        .iter()
        .map(|message| {
            message
                .get("reasoning_content")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .collect()
}

/// A `ModelRuntime` that resolves one profile/route and never sends: enough
/// for `summary_request_for_scope`, which reads only `profile` and
/// `route_identity`.
struct ProfileOnlyRuntime {
    profile: ModelProfile,
    route: RouteIdentity,
}

#[async_trait]
impl ModelRuntime for ProfileOnlyRuntime {
    async fn stream(
        &self,
        _request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<leveler_model::ModelEventStream, leveler_model::ModelError> {
        Err(leveler_model::ModelError::new(
            leveler_model::ModelErrorKind::Other,
            "profile-only test runtime",
        ))
    }

    async fn generate(
        &self,
        _request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> Result<ModelResponse, leveler_model::ModelError> {
        Err(leveler_model::ModelError::new(
            leveler_model::ModelErrorKind::Other,
            "profile-only test runtime",
        ))
    }

    async fn profile(&self, _model: &ModelRef) -> Result<ModelProfile, leveler_model::ModelError> {
        Ok(self.profile.clone())
    }

    fn route_identity(&self, _model: &ModelRef) -> Option<RouteIdentity> {
        Some(self.route.clone())
    }
}

// ---------------------------------------------------------------------------
// Catalog asset → provider route contract
// ---------------------------------------------------------------------------

#[test]
fn shipped_deepseek_assets_resolve_to_the_official_route_and_replay_contract() {
    let provider = shipped_provider();
    assert_eq!(provider.id, "deepseek");
    assert_eq!(provider.protocol, ProtocolKind::OpenAiChat);
    assert_eq!(
        provider.base_url, OFFICIAL_BASE,
        "the shipped default endpoint must be the official host, not a gateway"
    );
    assert_eq!(provider.api_key_env, "DEEPSEEK_API_KEY");
    assert_eq!(
        provider.headers.get("user-agent").map(String::as_str),
        Some("CodeLeveler/0.1.0")
    );
    assert_eq!(
        provider.timeouts,
        Timeouts {
            connect_seconds: 20,
            request_seconds: 600,
            idle_stream_seconds: 120,
        }
    );

    let flash = shipped_profile("deepseek-flash.yaml");
    let pro = shipped_profile("deepseek-v4-pro.yaml");

    for (profile, vision) in [(&flash, true), (&pro, false)] {
        assert_eq!(profile.provider, PROVIDER);
        assert_eq!(profile.protocol, ProtocolKind::OpenAiChat);
        assert!(profile.capabilities.streaming);
        assert!(profile.capabilities.tool_calling);
        assert!(profile.capabilities.parallel_tool_calls);
        assert!(profile.capabilities.structured_output);
        assert!(profile.capabilities.reasoning);
        assert_eq!(profile.capabilities.vision, vision);

        assert_eq!(profile.limits.context_window, 1_048_576);
        assert_eq!(profile.limits.reliable_context, 786_432);
        assert_eq!(profile.limits.max_output_tokens, 393_216);
        assert_eq!(profile.limits.max_tool_schema_bytes, 32_768);
        assert_eq!(profile.limits.max_parallel_tool_calls, 0);

        assert_eq!(profile.reasoning.style, ReasoningStyle::ThinkingFlag);
        assert_eq!(
            profile.reasoning.supported_efforts,
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::High,
                ReasoningEffort::Max
            ]
        );
        if profile.model_id == FLASH {
            assert_eq!(
                profile
                    .reasoning
                    .provider_default_effort
                    .map(|e| e.as_wire()),
                Some("high"),
                "official docs: thinking default enabled, effort high"
            );
        } else {
            // Catalog gap (audit D13): the Pro YAML comment says "default
            // high" but the asset omits `provider_default_effort`, so
            // `models show` reports "not documented" and the official-facts
            // conflict gate (which has no Pro entry either) cannot catch it.
            // The wire is unaffected: the provider's real default is high.
            assert_eq!(
                profile.reasoning.provider_default_effort, None,
                "Pro asset currently omits the documented provider default; update this assertion when the asset is fixed"
            );
        }
        assert_eq!(
            profile.reasoning.default_effort,
            Some(ReasoningEffort::Max),
            "catalog policy default; main-seat default is the resolved Thinking Level (high)"
        );
        assert_eq!(profile.reasoning.preserved_thinking, None);
        assert!(!profile.reasoning.forced);
        assert!(!profile.compatibility.thinking_supports_forced_tool_choice);
        // Recorded as true by the catalog today; see the audit for the
        // official docs' "temperature has no effect in thinking mode" note.
        assert!(profile.compatibility.supports_temperature);
        assert!(
            profile.pricing.is_none(),
            "dynamic peak/off-peak pricing is not guessed"
        );

        let replay = ReasoningReplayContract::for_route(profile);
        assert_eq!(replay.arm_name(), "when_tools+empty");
        assert_eq!(replay.scope, ReasoningReplayScope::WhenToolsPresent);
        assert!(replay.replays_captured(true));
        assert!(!replay.replays_captured(false));
        assert!(replay.requires_empty_key(true));
        assert!(!replay.requires_empty_key(false));
        assert_eq!(
            ReasoningReplayContract::resolve(profile.protocol, &profile.compatibility),
            ReasoningReplayContract::NONE,
            "the wire-family requirement is not restated as config"
        );
        ReasoningReplayContract::check_route(profile)
            .unwrap_or_else(|conflict| panic!("{}: {conflict}", profile.model_id));
    }

    // The registry accepts the shipped profiles and reports the official
    // deployment identity the runtime will persist on assistant turns.
    let registry = ProviderRegistry::build(RegistryInputs {
        providers: vec![(provider, None)],
        models: vec![flash.clone(), pro.clone()],
    })
    .expect("shipped DeepSeek models build a registry");
    for (model, profile) in [(FLASH, &flash), (PRO, &pro)] {
        let reference = ModelRef::new(PROVIDER, model);
        let route = registry
            .route_identity(&reference)
            .expect("a configured route has an identity");
        assert_eq!(
            route,
            RouteIdentity {
                provider: PROVIDER.into(),
                model: model.into(),
                api: Some(ProtocolKind::OpenAiChat),
                deployment: Some("https://api.deepseek.com".into()),
            }
        );
        assert_eq!(
            registry.profile_snapshot(&reference).unwrap().reasoning,
            profile.reasoning
        );
        assert!(registry.supports_forced_tool_choice(&reference));
        assert!(
            registry.supports_thinking_off(&reference),
            "DeepSeek declares thinking_flag with an explicit off spelling"
        );
    }
}

// ---------------------------------------------------------------------------
// DS profile matrix: thinking / effort wire
// ---------------------------------------------------------------------------

#[test]
fn shipped_profiles_project_the_ds_thinking_wire_matrix() {
    let flash = shipped_profile("deepseek-flash.yaml");
    let pro = shipped_profile("deepseek-v4-pro.yaml");
    let tools = vec![tool_def("get_time")];

    // (label, profile, canonical level as resolved by config, expected
    // thinking.type, expected reasoning_effort)
    let cases: [(&str, &ModelProfile, ThinkingLevel, &str, Option<&str>); 8] = [
        // No `thinking` in config: apply_thinking writes High, so DS-DEFAULT
        // sends high (the provider default), NOT the catalog default_effort Max.
        (
            "DS-DEFAULT",
            &flash,
            ThinkingLevel::High,
            "enabled",
            Some("high"),
        ),
        (
            "DS-FLASH-LOW",
            &flash,
            ThinkingLevel::Low,
            "enabled",
            Some("low"),
        ),
        (
            "DS-FLASH-HIGH",
            &flash,
            ThinkingLevel::High,
            "enabled",
            Some("high"),
        ),
        ("DS-FLASH-OFF", &flash, ThinkingLevel::Off, "disabled", None),
        (
            "DS-PRO-HIGH",
            &pro,
            ThinkingLevel::High,
            "enabled",
            Some("high"),
        ),
        (
            "DS-PRO-MAX",
            &pro,
            ThinkingLevel::Max,
            "enabled",
            Some("max"),
        ),
        // `/thinking auto`: no effort override. The encoder still spells the
        // thinking-flag route as `enabled`, which the provider treats as its
        // default high effort. An exact no-field wire needs a raw probe or a
        // route with reasoning style none.
        (
            "SERVICE-DEFAULT(auto)",
            &flash,
            ThinkingLevel::Auto,
            "enabled",
            None,
        ),
        (
            "SERVICE-DEFAULT(auto,pro)",
            &pro,
            ThinkingLevel::Auto,
            "enabled",
            None,
        ),
    ];

    for (label, profile, level, expected_thinking, expected_effort) in cases {
        let author = route(&profile.id);
        let messages = vec![user("hi")];
        let request = request_for(profile, &author, &messages, &tools, level);
        let body = encode(profile, &request, OFFICIAL_BASE, true);
        let message = format!("{label}: {body}");
        assert_eq!(body["model"], profile.model_id.as_str(), "{message}");
        assert_eq!(body["thinking"]["type"], expected_thinking, "{message}");
        assert!(
            body["thinking"].get("clear_thinking").is_none(),
            "{label}: DeepSeek has no clear_thinking field: {body}"
        );
        assert_eq!(
            body.get("reasoning_effort")
                .and_then(serde_json::Value::as_str),
            expected_effort,
            "{message}"
        );
        assert!(body.get("temperature").is_none(), "{message}");
        assert!(body.get("parallel_tool_calls").is_none(), "{message}");
        assert_eq!(body["stream"], true, "{message}");
        assert_eq!(body["stream_options"]["include_usage"], true, "{message}");
        assert_eq!(body["tools"].as_array().unwrap().len(), 1, "{message}");
        assert!(
            body.get("tool_choice").is_none(),
            "{label}: auto is the provider default and is omitted: {body}"
        );
        assert_eq!(body["max_tokens"], 8_192, "{message}");
    }

    // Non-streaming omits stream_options (the provider 400s when it accompanies
    // stream: false), while the thinking/effort fields stay the same.
    let author = route(FLASH);
    let request = request_for(&flash, &author, &[user("hi")], &tools, ThinkingLevel::Low);
    let body = encode(&flash, &request, OFFICIAL_BASE, false);
    assert_eq!(body["stream"], false);
    assert!(body.get("stream_options").is_none(), "{body}");

    // A forced tool choice is legal only with thinking disabled on DeepSeek;
    // the encoder expresses that itself when the request asks for a force.
    let mut request = request_for(&flash, &author, &[user("hi")], &tools, ThinkingLevel::High);
    request.tool_choice = ToolChoice::Tool("get_time".into());
    let body = encode(&flash, &request, OFFICIAL_BASE, true);
    assert_eq!(body["thinking"]["type"], "disabled", "{body}");
    assert!(
        body.get("reasoning_effort").is_none(),
        "effort is a thinking knob and is dropped with the disable: {body}"
    );
    assert_eq!(
        body["tool_choice"]["function"]["name"], "get_time",
        "{body}"
    );
}

// ---------------------------------------------------------------------------
// 15 reasoning_content shapes: request side
// ---------------------------------------------------------------------------

#[test]
fn first_call_and_tool_free_requests_never_carry_reasoning_content() {
    let flash = shipped_profile("deepseek-flash.yaml");
    let tools = vec![tool_def("read")];

    // 1. First call: no assistant history at all.
    let body = encode(
        &flash,
        &request_for(
            &flash,
            &route(FLASH),
            &[user("first")],
            &tools,
            ThinkingLevel::Low,
        ),
        OFFICIAL_BASE,
        true,
    );
    assert_eq!(body["messages"].as_array().unwrap().len(), 1);
    assert!(
        reasoning_contents(&body).iter().all(Option::is_none),
        "{body}"
    );

    // 14. Tool-free: a tool-bearing assistant history is present, but the
    // request itself exposes no tools, so DeepSeek's replay rule does not
    // apply and the field is omitted (not merely empty).
    let history = vec![
        user("go"),
        assistant(Some(route(FLASH)), Some("private thought"), "answer", &[]),
        user("continue"),
    ];
    let body = encode(
        &flash,
        &request_for(&flash, &route(FLASH), &history, &[], ThinkingLevel::Low),
        OFFICIAL_BASE,
        true,
    );
    assert!(body.get("tools").is_none(), "{body}");
    assert!(
        reasoning_contents(&body).iter().all(Option::is_none),
        "a tool-free request keeps the legacy wire: {body}"
    );
    assert_eq!(body["messages"][1]["content"], "answer");
}

#[test]
fn tool_bearing_history_replays_multiple_tool_calls_and_every_assistant_turn() {
    let flash = shipped_profile("deepseek-flash.yaml");
    let tools = vec![tool_def("get_time"), tool_def("read")];

    // 2. multiple tool calls in one assistant turn, 3. tool results,
    // 4. consecutive rounds, 5. new turn after a no-tool-call answer.
    let history = vec![
        user("go"),
        assistant(
            Some(route(FLASH)),
            Some("plan both reads"),
            "",
            &[("call_1", "get_time"), ("call_2", "read")],
        ),
        tool_result("call_1", "12:00"),
        tool_result("call_2", "file body"),
        assistant(Some(route(FLASH)), Some("summarise"), "here it is", &[]),
        user("thanks"),
    ];
    let body = encode(
        &flash,
        &request_for(&flash, &route(FLASH), &history, &tools, ThinkingLevel::Low),
        OFFICIAL_BASE,
        true,
    );
    let messages = body["messages"].as_array().unwrap();

    // The assistant turn keeps both calls in order and its reasoning verbatim.
    assert_eq!(messages[1]["reasoning_content"], "plan both reads");
    assert_eq!(messages[1]["tool_calls"].as_array().unwrap().len(), 2);
    assert_eq!(messages[1]["tool_calls"][0]["id"], "call_1");
    assert_eq!(messages[1]["tool_calls"][0]["function"]["name"], "get_time");
    assert_eq!(messages[1]["tool_calls"][1]["id"], "call_2");
    assert_eq!(messages[1]["tool_calls"][1]["function"]["name"], "read");
    // One tool row per result, paired by id, never carrying the channel.
    assert_eq!(messages[2]["role"], "tool");
    assert_eq!(messages[2]["tool_call_id"], "call_1");
    assert!(messages[2].get("reasoning_content").is_none(), "{body}");
    assert_eq!(messages[3]["role"], "tool");
    assert_eq!(messages[3]["tool_call_id"], "call_2");
    assert!(messages[3].get("reasoning_content").is_none(), "{body}");
    // The new-turn answer that called no tool still owes its reasoning: the
    // rule keys on the REQUEST carrying tools, not on a turn calling one.
    assert_eq!(messages[4]["reasoning_content"], "summarise");
    assert_eq!(messages[4]["content"], "here it is");
    assert!(messages[5].get("reasoning_content").is_none(), "{body}");

    // The current request's tools are advertised even though they are unused
    // by the final history turn.
    assert_eq!(body["tools"].as_array().unwrap().len(), 2);
}

#[test]
fn a_replayed_turn_without_captured_reasoning_carries_an_empty_key_and_unproven_turns_do_not_leak()
{
    let flash = shipped_profile("deepseek-flash.yaml");
    let tools = vec![tool_def("read")];

    // A turn that captured none (e.g. old session, thinking off, foreign model)
    // carries the legal empty key when the request carries tools.
    let history = vec![
        user("go"),
        assistant(Some(route(FLASH)), None, "answer without reasoning", &[]),
        assistant(
            Some(route(PRO)),
            Some("pro's private thought"),
            "pro answer",
            &[],
        ),
        // A payload from before provenance existed: route is None → unproven.
        assistant(None, Some("unknown author's thought"), "legacy answer", &[]),
        user("continue"),
    ];
    let body = encode(
        &flash,
        &request_for(&flash, &route(FLASH), &history, &tools, ThinkingLevel::Low),
        OFFICIAL_BASE,
        true,
    );
    let messages = body["messages"].as_array().unwrap();

    assert_eq!(messages[1]["reasoning_content"], "");
    assert_eq!(messages[1]["content"], "answer without reasoning");
    assert_eq!(
        messages[2]["reasoning_content"], "",
        "another model's reasoning is withheld"
    );
    assert_eq!(messages[2]["content"], "pro answer");
    assert_eq!(
        messages[3]["reasoning_content"], "",
        "unproven reasoning is withheld, not replayed"
    );
    assert_eq!(messages[3]["content"], "legacy answer");
    assert!(!format!("{body}").contains("private thought"));
    assert!(!format!("{body}").contains("unknown author's thought"));

    // A hand-built request that bypasses the projection stores no route, so
    // the adapter's fallback projection must withhold the reasoning too. This
    // is why the production loop always stamps `projection` with the route.
    let mut request = ModelRequest::new(ModelRef::new(PROVIDER, FLASH), history);
    request.tools = tools;
    request.reasoning_effort = Some(ReasoningEffort::Low);
    // request.projection deliberately left None.
    let body = encode(&flash, &request, OFFICIAL_BASE, true);
    assert_eq!(body["messages"][2]["reasoning_content"], "");
    assert_eq!(body["messages"][3]["reasoning_content"], "");
    assert!(!format!("{body}").contains("private thought"));
}

// ---------------------------------------------------------------------------
// 13. Model switch (and deployment switch)
// ---------------------------------------------------------------------------

#[test]
fn model_switch_withholds_the_other_deepseek_models_reasoning_and_keeps_the_empty_key() {
    let flash = shipped_profile("deepseek-flash.yaml");
    let pro = shipped_profile("deepseek-v4-pro.yaml");
    let tools = vec![tool_def("read")];

    let history = vec![
        user("go"),
        assistant(
            Some(route(FLASH)),
            Some("flash thought"),
            "",
            &[("call_1", "read")],
        ),
        tool_result("call_1", "file body"),
        assistant(Some(route(PRO)), Some("pro thought"), "pro answer", &[]),
        user("continue"),
    ];

    // Current route Pro: Pro's own turn replays; Flash's is foreign and gets
    // the empty key (DeepSeek validates the key on a tool-bearing replay).
    let pro_body = encode(
        &pro,
        &request_for(&pro, &route(PRO), &history, &tools, ThinkingLevel::High),
        OFFICIAL_BASE,
        true,
    );
    assert_eq!(pro_body["messages"][1]["reasoning_content"], "");
    assert_eq!(pro_body["messages"][1]["tool_calls"][0]["id"], "call_1");
    assert_eq!(pro_body["messages"][3]["reasoning_content"], "pro thought");
    assert!(!format!("{pro_body}").contains("flash thought"));

    // Switching back to Flash: Flash's own earlier reasoning is replayable
    // again, and Pro's turn is now the foreign one.
    let flash_body = encode(
        &flash,
        &request_for(&flash, &route(FLASH), &history, &tools, ThinkingLevel::Low),
        OFFICIAL_BASE,
        true,
    );
    assert_eq!(
        flash_body["messages"][1]["reasoning_content"],
        "flash thought"
    );
    assert_eq!(flash_body["messages"][3]["reasoning_content"], "");
    assert!(!format!("{flash_body}").contains("pro thought"));

    // Same wire model on another deployment is another route: a session moved
    // from the official endpoint to a gateway (or a different proxy port) must
    // not present the old endpoint's reasoning as this one's own.
    let history = vec![
        user("go"),
        assistant(Some(route(FLASH)), Some("official thought"), "done", &[]),
        user("again"),
    ];
    let mut request = request_for(
        &flash,
        &route_at(FLASH, "http://127.0.0.1:8791"),
        &history,
        &tools,
        ThinkingLevel::Low,
    );
    request.projection = Some(leveler_model::RequestProjection::project_for_route(
        &request.messages,
        &request.tools,
        ReasoningReplayContract::for_route(&flash),
        ReasoningRetention::All,
        Some(&route_at(FLASH, "http://127.0.0.1:8791")),
    ));
    let body = encode(&flash, &request, "http://127.0.0.1:8791", true);
    assert_eq!(
        body["messages"][1]["reasoning_content"], "",
        "deployment identity mismatch withholds the reasoning"
    );
    assert!(!format!("{body}").contains("official thought"));
}

// ---------------------------------------------------------------------------
// 6/7/15. Resume + restart + non-streaming → streaming replay
// ---------------------------------------------------------------------------

fn mock_provider(base_url: &str) -> ProviderConfig {
    ProviderConfig {
        id: PROVIDER.into(),
        protocol: ProtocolKind::OpenAiChat,
        base_url: base_url.into(),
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

fn registry_at(server: &MockServer, flash: &ModelProfile) -> ProviderRegistry {
    ProviderRegistry::build(RegistryInputs {
        // The composition root resolves the credential and passes it beside
        // the config (`config_manager.rs::registry_inputs`); the registry uses
        // this tuple value, not `ProviderConfig::api_key`, as the route key.
        providers: vec![(
            mock_provider(&server.base_url()),
            Some("sk-test-only".into()),
        )],
        models: vec![flash.clone()],
    })
    .expect("mock DeepSeek registry builds")
}

fn projection_for(request: &mut ModelRequest, profile: &ModelProfile, author: &RouteIdentity) {
    request.projection = Some(leveler_model::RequestProjection::project_for_route(
        &request.messages,
        &request.tools,
        ReasoningReplayContract::for_route(profile),
        ReasoningRetention::All,
        Some(author),
    ));
}

#[tokio::test]
async fn resume_and_restart_keep_route_deployment_reasoning_replay_and_usage() {
    let flash = shipped_profile("deepseek-flash.yaml");
    let first_response = serde_json::json!({
        "id": "chatcmpl-first",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": "first answer",
                "reasoning_content": "first thought"
            },
            "finish_reason": "stop"
        }],
        "usage": {
            "prompt_tokens": 100,
            "completion_tokens": 20,
            "total_tokens": 120,
            "prompt_tokens_details": {"cached_tokens": 64},
            "prompt_cache_hit_tokens": 64,
            "prompt_cache_miss_tokens": 36,
            "completion_tokens_details": {"reasoning_tokens": 9, "safety_tokens": 0}
        }
    });
    // Official streaming shape: usage is null on earlier chunks and rides the
    // last chunk together with finish_reason.
    let stream_frames = [
        r#"{"id":"chatcmpl-stream","choices":[{"index":0,"delta":{"role":"assistant","content":null,"reasoning_content":"streamed "},"logprobs":null,"finish_reason":null}],"usage":null}"#,
        r#"{"id":"chatcmpl-stream","choices":[{"index":0,"delta":{"reasoning_content":"thought"},"logprobs":null,"finish_reason":null}],"usage":null}"#,
        r#"{"id":"chatcmpl-stream","choices":[{"index":0,"delta":{"content":"final answer"},"logprobs":null,"finish_reason":null}],"usage":null}"#,
        r#"{"id":"chatcmpl-stream","choices":[{"index":0,"delta":{"content":""},"logprobs":null,"finish_reason":"stop"}],"usage":{"prompt_tokens":120,"completion_tokens":15,"total_tokens":135,"prompt_cache_hit_tokens":96,"prompt_cache_miss_tokens":24,"completion_tokens_details":{"reasoning_tokens":5}}}"#,
    ];
    let server = MockServer::start(vec![
        MockResponse::json_ok(&first_response.to_string()),
        MockResponse::sse(&stream_frames),
    ])
    .await;
    let tools = vec![tool_def("read")];

    // Turn 1 — non-streaming. The message comes back stamped with the route.
    let registry = registry_at(&server, &flash);
    let model = ModelRef::new(PROVIDER, FLASH);
    let route1 = registry.route_identity(&model).expect("route");
    let mut request = ModelRequest::new(model.clone(), vec![user("remember amber-73")]);
    request.tools = tools.clone();
    request.max_output_tokens = Some(8_192);
    request.reasoning_effort = Some(ReasoningEffort::Low);
    let response = registry
        .generate(request, CancellationToken::new())
        .await
        .expect("first turn");
    assert_eq!(response.finish_reason, FinishReason::Stop);
    assert_eq!(
        response.usage,
        TokenUsage {
            input_tokens: 100,
            output_tokens: 20,
            cached_input_tokens: 64,
            cache_creation_input_tokens: 0,
            reasoning_tokens: Some(9),
        }
    );
    assert_eq!(response.message.route.as_ref(), Some(&route1));
    assert!(matches!(
        &response.message.content[0],
        ContentPart::Reasoning { text } if text == "first thought"
    ));
    assert!(matches!(
        &response.message.content[1],
        ContentPart::Text { text } if text == "first answer"
    ));

    // Persist → load (the transcript payload round-trip) and then rebuild a
    // fresh registry, as a host restart does.
    let mut history = vec![
        user("remember amber-73"),
        response.message,
        user("continue"),
    ];
    let persisted = serde_json::to_string(&history).expect("serialize transcript");
    history = serde_json::from_str(&persisted).expect("deserialize transcript");
    drop(registry);
    let restarted = registry_at(&server, &flash);
    let route2 = restarted
        .route_identity(&model)
        .expect("route after restart");
    assert_eq!(
        route1, route2,
        "the same configured endpoint resolves the same deployment identity"
    );

    // Turn 2 — streaming, with the restored turn projected for the same route.
    let mut request = ModelRequest::new(model.clone(), history);
    request.tools = tools.clone();
    request.max_output_tokens = Some(8_192);
    request.reasoning_effort = Some(ReasoningEffort::Low);
    projection_for(&mut request, &flash, &route2);
    let mut stream = restarted
        .stream(request, CancellationToken::new())
        .await
        .expect("second turn opens");
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(event.expect("no stream error"));
    }

    // The stream assembled reasoning → text → usage → completion in order.
    let reasoning: String = events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::ReasoningDelta { delta } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    let text: String = events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::TextDelta { delta } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(reasoning, "streamed thought");
    assert_eq!(text, "final answer");
    let usage = events
        .iter()
        .find_map(|event| match event {
            ModelEvent::UsageUpdated { usage } => Some(*usage),
            _ => None,
        })
        .expect("usage from the final chunk");
    assert_eq!(
        usage,
        TokenUsage {
            input_tokens: 120,
            output_tokens: 15,
            cached_input_tokens: 96,
            cache_creation_input_tokens: 0,
            reasoning_tokens: Some(5),
        }
    );
    let usage_pos = events
        .iter()
        .position(|event| matches!(event, ModelEvent::UsageUpdated { .. }))
        .unwrap();
    let completed_pos = events
        .iter()
        .position(|event| matches!(event, ModelEvent::MessageCompleted { .. }))
        .unwrap();
    assert!(
        usage_pos < completed_pos,
        "usage rides the same final chunk as finish_reason and is emitted before completion"
    );
    assert!(events.iter().any(|event| matches!(
        event,
        ModelEvent::MessageCompleted {
            finish_reason: FinishReason::Stop
        }
    )));

    // What the provider actually received on turn 2: the persisted assistant
    // reasoning replayed verbatim, with tools advertised and no foreign key on
    // the user/tool turns.
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 2, "one physical attempt per turn");
    let sent: serde_json::Value = serde_json::from_str(&bodies[1]).expect("turn 2 JSON");
    let sent_messages = sent["messages"].as_array().unwrap();
    assert_eq!(sent_messages[0]["role"], "user");
    assert_eq!(sent_messages[1]["role"], "assistant");
    assert_eq!(sent_messages[1]["reasoning_content"], "first thought");
    assert_eq!(sent_messages[1]["content"], "first answer");
    assert_eq!(sent_messages[2]["role"], "user");
    assert!(
        sent_messages[2].get("reasoning_content").is_none(),
        "{sent}"
    );
    assert_eq!(sent["tools"].as_array().unwrap().len(), 1);
    assert_eq!(sent["thinking"]["type"], "enabled");
    assert_eq!(sent["reasoning_effort"], "low");
    assert_eq!(sent["stream"], true);
    assert_eq!(sent["stream_options"]["include_usage"], true);
    let heads = server.request_heads().await;
    let head = &heads[1];
    assert!(head.contains("/chat/completions"), "{head}");
    assert!(
        head.to_ascii_lowercase()
            .contains("authorization: bearer sk-test-only"),
        "the route's bearer credential reaches the wire: {head}"
    );
}

// ---------------------------------------------------------------------------
// Official usage/cache mapping and pricing arithmetic
// ---------------------------------------------------------------------------

#[test]
fn official_usage_fields_map_cache_hit_miss_and_reasoning_without_double_counting() {
    let flash = shipped_profile("deepseek-flash.yaml");
    let adapter = OpenAiChatAdapter::new();
    let context = context_for(&flash, OFFICIAL_BASE);

    // Values from the Lead's official Flash tool-loop capture (2026-12-29):
    // prompt_tokens = cache hit + cache miss; cached_tokens repeats the hit.
    let body = serde_json::json!({
        "id": "chatcmpl-usage",
        "choices": [{"index": 0, "message": {
            "role": "assistant", "content": "hi", "reasoning_content": null
        }, "finish_reason": "stop"}],
        "usage": {
            "prompt_tokens": 8893,
            "completion_tokens": 38,
            "total_tokens": 8931,
            "prompt_tokens_details": {"cached_tokens": 1280},
            "prompt_cache_hit_tokens": 1280,
            "prompt_cache_miss_tokens": 7613,
            "completion_tokens_details": {"reasoning_tokens": 0, "safety_tokens": 0}
        }
    });
    let response = adapter
        .decode_response(&body.to_string().into_bytes(), &context)
        .expect("official response decodes");
    assert_eq!(
        response.usage,
        TokenUsage {
            input_tokens: 8893,
            output_tokens: 38,
            cached_input_tokens: 1280,
            cache_creation_input_tokens: 0,
            reasoning_tokens: Some(0),
        }
    );
    assert_eq!(
        response.usage.input_tokens - response.usage.cached_input_tokens,
        7613,
        "cache miss is derived as prompt_tokens − cache hit"
    );

    // Fallback: only OpenAI's nested spelling is present.
    let fallback = serde_json::json!({
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "hi"}, "finish_reason": "stop"}],
        "usage": {
            "prompt_tokens": 200,
            "completion_tokens": 10,
            "prompt_tokens_details": {"cached_tokens": 128},
            "completion_tokens_details": {"reasoning_tokens": 7}
        }
    });
    let response = adapter
        .decode_response(&fallback.to_string().into_bytes(), &context)
        .expect("fallback response decodes");
    assert_eq!(response.usage.cached_input_tokens, 128);
    assert_eq!(response.usage.reasoning_tokens, Some(7));
    assert_eq!(response.usage.cache_creation_input_tokens, 0);

    // DeepSeek reports no cache-write field. A static tariff has one input
    // (cache-miss) rate and one cached-input rate, so the arithmetic below is
    // the off-peak Flash tariff from the official page: hit $0.003, miss
    // $0.15, output $0.60 per 1M. Reasoning tokens are a subset of
    // completion_tokens and are billed inside output_tokens, never added again.
    let pricing = ModelPricing {
        input_usd_per_mtok: 0.15,
        output_usd_per_mtok: 0.60,
        cached_input_usd_per_mtok: Some(0.003),
    };
    let usage = TokenUsage {
        input_tokens: 1_000_000,
        output_tokens: 100_000,
        cached_input_tokens: 900_000,
        cache_creation_input_tokens: 0,
        reasoning_tokens: Some(70_000),
    };
    let micros = pricing
        .cost_for_usage(&usage)
        .expect("a complete DeepSeek tariff prices the call");
    // 100k miss × 0.15 + 900k hit × 0.003 + 100k output × 0.60 = 15k + 2.7k + 60k = 77,700 micro-USD.
    assert_eq!(micros, 77_700);
    assert_eq!(
        micros,
        pricing.cost_usd_micros_cached(1_000_000, 900_000, 100_000),
        "reasoning is not added a second time on top of output_tokens"
    );

    // Peak is exactly 2× off-peak per the official table. A single static
    // tariff cannot represent the UTC time-of-day switch, which is why the
    // shipped catalog omits pricing and product cost rows are NULL.
    let peak = ModelPricing {
        input_usd_per_mtok: 0.30,
        output_usd_per_mtok: 1.20,
        cached_input_usd_per_mtok: Some(0.006),
    };
    assert_eq!(
        peak.cost_for_usage(&usage).unwrap(),
        2 * micros,
        "peak rates are double the off-peak rates"
    );
}

// ---------------------------------------------------------------------------
// 8. Compaction
// ---------------------------------------------------------------------------

fn compaction_transcript() -> Vec<Message> {
    let author = route(FLASH);
    let mut messages = vec![user("fix the bug")];
    for i in 1..=6 {
        let call = format!("call_{i}");
        let thought = format!("thought {i}");
        let answer_thought = format!("answer thought {i}");
        let answer = format!("answer {i}");
        messages.push(assistant(
            Some(author.clone()),
            Some(thought.as_str()),
            "",
            &[(call.as_str(), "read")],
        ));
        messages.push(tool_result(&call, &format!("body {i}")));
        messages.push(assistant(
            Some(author.clone()),
            Some(answer_thought.as_str()),
            &answer,
            &[],
        ));
    }
    messages
}

#[tokio::test]
async fn compaction_keeps_retained_reasoning_and_sends_a_tool_free_briefing_without_it() {
    let flash = shipped_profile("deepseek-flash.yaml");
    let tools = vec![tool_def("read")];
    let transcript = compaction_transcript();

    // Fold the middle while keeping the recent working set.
    let folded = compact_messages(
        &transcript,
        4,
        0,
        Some("summary of earlier rounds"),
        Some("fix the bug"),
    );
    assert!(
        folded.len() < transcript.len(),
        "the fold removed middle rounds"
    );
    assert_eq!(
        transcript.len(),
        1 + 6 * 3,
        "the durable transcript is untouched and still holds every reasoning block"
    );
    assert!(
        transcript.iter().any(|message| message
            .content
            .iter()
            .any(|part| matches!(part, ContentPart::Reasoning { .. }))),
        "elided reasoning remains in durable history"
    );

    let folded_projection = leveler_model::RequestProjection::project_for_route(
        &folded,
        &tools,
        ReasoningReplayContract::for_route(&flash),
        ReasoningRetention::All,
        Some(&route(FLASH)),
    );
    let carried: Vec<String> = folded_projection
        .messages()
        .iter()
        .filter_map(|message| match &message.reasoning {
            leveler_model::ProjectedReasoning::Captured(text) => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert!(!carried.is_empty(), "retained rounds keep their reasoning");
    assert!(
        !carried
            .iter()
            .any(|text| text == "thought 1" || text == "answer thought 1"),
        "the folded round's reasoning is no longer in the active surface: {carried:?}"
    );
    let retained_assistant = folded
        .iter()
        .filter(|message| message.role == Role::Assistant)
        .collect::<Vec<_>>();
    assert!(
        retained_assistant
            .iter()
            .all(|message| message.route.is_some()),
        "a retained assistant turn keeps its provenance"
    );
    // The retained tail replays on the wire; the elided round does not.
    let body = encode(
        &flash,
        &request_for(&flash, &route(FLASH), &folded, &tools, ThinkingLevel::Low),
        OFFICIAL_BASE,
        true,
    );
    let wire = format!("{body}");
    assert!(!wire.contains("thought 1"), "{wire}");
    assert!(!wire.contains("answer thought 1"), "{wire}");
    for text in &carried {
        assert!(
            wire.contains(text),
            "retained reasoning {text} reaches the wire"
        );
    }

    // The briefing request is tool-free: DeepSeek's replay scope does not
    // apply, so no assistant turn carries reasoning_content even though the
    // briefing input keeps reasoning and route verbatim.
    let runtime = ProfileOnlyRuntime {
        profile: flash.clone(),
        route: route(FLASH),
    };
    let binding = summary_request_for_scope(
        &runtime,
        &ModelRef::new(PROVIDER, FLASH),
        Some(ReasoningEffort::Medium),
        &transcript,
        "Summarize the elided history.",
        8_192,
        None,
    )
    .await
    .expect("a summary request fits the Flash window");
    assert!(
        binding.tools.is_empty(),
        "the briefing request exposes no tools"
    );
    assert_eq!(binding.tool_choice, ToolChoice::None);
    assert_eq!(
        binding.reasoning_effort,
        Some(ReasoningEffort::High),
        "compaction asks for medium; Flash normalizes to its next supported level, high"
    );
    let summary_context = context_for(&flash, OFFICIAL_BASE);
    let summary_body = OpenAiChatAdapter::new()
        .encode_request(&binding, &summary_context, false)
        .expect("the briefing request encodes")
        .body;
    assert!(summary_body.get("tools").is_none(), "{summary_body}");
    assert_eq!(summary_body["tool_choice"], "none");
    assert_eq!(summary_body["thinking"]["type"], "enabled");
    assert_eq!(summary_body["reasoning_effort"], "high");
    assert!(
        reasoning_contents(&summary_body)
            .iter()
            .all(Option::is_none),
        "a tool-free briefing never sends reasoning_content: {summary_body}"
    );
    // The briefing input still carried the history; the omission is solely the
    // tool-free replay contract, not a lost transcript.
    let summary_messages = summary_body["messages"].as_array().unwrap();
    assert!(summary_messages.len() > 2, "{summary_body}");
    assert!(
        summary_messages
            .iter()
            .any(|message| message["role"] == "assistant"),
        "assistant history is present in the briefing input"
    );
}

// ---------------------------------------------------------------------------
// Real adapter-level smoke for the Lead (ignored; spends official tokens)
// ---------------------------------------------------------------------------

/// Adapter-level real contract smoke against the official DeepSeek endpoint.
///
/// Run only when real calls are intended:
///
/// ```text
/// DEEPSEEK_API_KEY="$(...official key...)" cargo test -p leveler-provider \
///   --test deepseek_official_contract -- --ignored --nocapture \
///   deepseek_official_real_adapter_contract
/// ```
///
/// The key must come from the process environment; this test never prints it
/// or any reasoning text — only lengths, token usage and status facts.
#[tokio::test]
#[ignore = "spends real DeepSeek official API tokens; run explicitly with DEEPSEEK_API_KEY"]
async fn deepseek_official_real_adapter_contract() {
    let key = std::env::var("DEEPSEEK_API_KEY").unwrap_or_else(|_| {
        panic!("DEEPSEEK_API_KEY must be set in the environment for the real smoke; never pass it on the command line")
    });
    assert!(!key.trim().is_empty(), "DEEPSEEK_API_KEY is empty");
    let flash = shipped_profile("deepseek-flash.yaml");
    let pro = shipped_profile("deepseek-v4-pro.yaml");
    let provider = ProviderConfig {
        api_key: Some(key),
        ..shipped_provider()
    };
    let registry = ProviderRegistry::build(RegistryInputs {
        providers: vec![(provider, None)],
        models: vec![flash.clone(), pro.clone()],
    })
    .expect("official registry builds");
    let flash_ref = ModelRef::new(PROVIDER, FLASH);
    let pro_ref = ModelRef::new(PROVIDER, PRO);
    let flash_route = registry.route_identity(&flash_ref).unwrap();
    let pro_route = registry.route_identity(&pro_ref).unwrap();
    let tools = vec![tool_def("clock")];

    // 1. First call, tool-free, low effort: response + usage fields exist.
    let mut request = ModelRequest::new(
        flash_ref.clone(),
        vec![user("Reply with the single word: OK")],
    );
    request.max_output_tokens = Some(64);
    request.reasoning_effort = Some(ReasoningEffort::Low);
    let response = registry
        .generate(request, CancellationToken::new())
        .await
        .expect("official first call");
    assert_eq!(response.finish_reason, FinishReason::Stop);
    assert!(
        response.message.content.iter().any(|part| matches!(
            part,
            ContentPart::Text { .. } | ContentPart::Reasoning { .. }
        )),
        "the model returned text or reasoning"
    );
    assert!(response.usage.input_tokens > 0);
    assert!(response.usage.output_tokens > 0);
    assert_eq!(response.usage.cache_creation_input_tokens, 0);
    assert!(response.usage.cached_input_tokens <= response.usage.input_tokens);
    assert!(response.usage.reasoning_tokens.is_some());
    eprintln!(
        "first_call usage input={} cached={} output={} reasoning={:?}",
        response.usage.input_tokens,
        response.usage.cached_input_tokens,
        response.usage.output_tokens,
        response.usage.reasoning_tokens
    );

    // 2. Tool-bearing replay with captured non-empty reasoning_content.
    let history = vec![
        user("What time is it? Use the clock tool."),
        assistant(
            Some(flash_route.clone()),
            Some("I should call the clock tool."),
            "",
            &[("call_1", "clock")],
        ),
        tool_result("call_1", "12:00"),
        user("Reply with only the tool result."),
    ];
    let mut request = request_for(&flash, &flash_route, &history, &tools, ThinkingLevel::Low);
    request.projection = None;
    projection_for(&mut request, &flash, &flash_route);
    let stream = registry
        .stream(request, CancellationToken::new())
        .await
        .expect("tool-bearing replay opens");
    let events = collect_stream(stream).await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            ModelEvent::MessageCompleted {
                finish_reason: FinishReason::Stop | FinishReason::ToolCalls
            }
        )),
        "the official endpoint accepted the replayed reasoning_content"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, ModelEvent::Error { .. }))
    );

    // 3. Tool-bearing replay with the legal empty key on a turn that captured
    // no reasoning (a thinking-off / legacy turn).
    let history = vec![
        user("What time is it? Use the clock tool."),
        assistant(Some(flash_route.clone()), None, "", &[("call_1", "clock")]),
        tool_result("call_1", "12:00"),
        user("Reply with only the tool result."),
    ];
    let mut request = request_for(&flash, &flash_route, &history, &tools, ThinkingLevel::Off);
    request.projection = None;
    projection_for(&mut request, &flash, &flash_route);
    let stream = registry
        .stream(request, CancellationToken::new())
        .await
        .expect("empty-key replay opens");
    let events = collect_stream(stream).await;
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, ModelEvent::Error { .. }))
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ModelEvent::MessageCompleted { .. }))
    );

    // 4. Tool-free request with historical reasoning: the field is omitted and
    // the provider still answers (the docs say it would ignore it anyway).
    let history = vec![
        user("Remember amber-73."),
        assistant(
            Some(flash_route.clone()),
            Some("The user wants me to remember amber-73."),
            "OK",
            &[],
        ),
        user("Reply with only the code."),
    ];
    let mut request = ModelRequest::new(flash_ref.clone(), history);
    request.max_output_tokens = Some(64);
    request.reasoning_effort = Some(ReasoningEffort::Low);
    request.projection = Some(leveler_model::RequestProjection::project_for_route(
        &request.messages,
        &request.tools,
        ReasoningReplayContract::for_route(&flash),
        ReasoningRetention::All,
        Some(&flash_route),
    ));
    let body = encode(&flash, &request, OFFICIAL_BASE, true);
    assert!(
        reasoning_contents(&body).iter().all(Option::is_none),
        "{body}"
    );
    let response = registry
        .generate(request, CancellationToken::new())
        .await
        .expect("tool-free follow-up");
    assert!(matches!(
        response.finish_reason,
        FinishReason::Stop | FinishReason::Length
    ));

    // 5. Flash → Pro switch: the Flash turn's reasoning is foreign to Pro and
    // is sent as the empty key; Pro's own answer is still accepted.
    let history = vec![
        user("Remember amber-73."),
        assistant(
            Some(flash_route.clone()),
            Some("flash private thought"),
            "OK",
            &[],
        ),
        user("Reply with only the code."),
    ];
    let mut request = request_for(&pro, &pro_route, &history, &tools, ThinkingLevel::High);
    request.projection = None;
    projection_for(&mut request, &pro, &pro_route);
    let body = encode(&pro, &request, OFFICIAL_BASE, true);
    assert_eq!(body["messages"][1]["reasoning_content"], "");
    assert!(!format!("{body}").contains("flash private thought"));
    let response = registry
        .generate(request, CancellationToken::new())
        .await
        .expect("model switch");
    assert!(matches!(
        response.finish_reason,
        FinishReason::Stop | FinishReason::Length
    ));

    eprintln!(
        "official adapter contract smoke passed: 5 logical requests, model={} / {}",
        FLASH, PRO
    );
}

async fn collect_stream(mut stream: leveler_model::ModelEventStream) -> Vec<ModelEvent> {
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(event.expect("no stream error"));
    }
    events
}
