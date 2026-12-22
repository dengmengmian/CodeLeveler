//! Catalog facts through the generic provider runtime.
//!
//! These tests moved with the catalog out of `leveler-provider`: the provider
//! crate no longer depends on built-in presets or repository assets. They prove
//! the optional catalog still resolves into `ProviderRegistry` and that its
//! YAML assets are self-contained inside this crate.

use leveler_model::{
    Message, ModelProfile, ModelRef, ModelRequest, ModelRuntime, ProtocolKind, Role, ToolChoice,
    ToolDefinition,
};
use leveler_model_catalog::builtin_model_profile;
use leveler_provider::{ProviderConfig, ProviderRegistry, RegistryInputs, Timeouts};
use tokio_util::sync::CancellationToken;

fn registry_for(provider: &str, model: &str) -> ProviderRegistry {
    let profile = builtin_model_profile(provider, model)
        .unwrap()
        .unwrap_or_else(|| panic!("{provider}/{model} must be embedded"));
    let config = ProviderConfig {
        id: provider.to_string(),
        protocol: profile.protocol,
        base_url: "http://127.0.0.1:1/v1".into(),
        api_key_env: String::new(),
        api_key: None,
        headers: Default::default(),
        timeouts: Default::default(),
    };
    ProviderRegistry::build(RegistryInputs {
        providers: vec![(config, None)],
        models: vec![profile],
    })
    .unwrap()
}

#[test]
fn auxiliary_callers_see_route_forced_choice_and_thinking_off_capabilities() {
    // (provider, model, forced tool choice usable, thinking off accepted)
    for (provider, model, forced, off) in [
        ("openai", "gpt-6.2-sol", false, false),
        ("openai", "gpt-6.1-terra", false, true),
        ("openai", "gpt-5.5", true, true),
        ("anthropic", "claude-opus-5-5", false, false),
        ("anthropic", "claude-fable-5-2", false, false),
        ("anthropic", "claude-sonnet-5-5", false, true),
        ("anthropic", "claude-haiku-5-5", true, true),
        ("anthropic", "claude-sonnet-4-6", true, true),
        ("deepseek", "deepseek-flash", true, true),
        ("bigmodel", "glm-5.4", true, false),
    ] {
        let registry = registry_for(provider, model);
        let route = ModelRef::new(provider, model);
        assert_eq!(
            registry.supports_forced_tool_choice(&route),
            forced,
            "{provider}/{model} forced tool choice"
        );
        assert_eq!(
            registry.supports_thinking_off(&route),
            off,
            "{provider}/{model} thinking off"
        );
    }
    // An explicit Chat Completions override for GPT-6.2 Sol: the route
    // constraint makes tool calling impossible, so no caller may force it.
    let mut chat_sol = builtin_model_profile("openai", "gpt-6.2-sol")
        .unwrap()
        .unwrap();
    chat_sol.protocol = ProtocolKind::OpenAiChat;
    let chat_registry = ProviderRegistry::build(RegistryInputs {
        providers: vec![(
            ProviderConfig {
                id: "openai".into(),
                protocol: ProtocolKind::OpenAiChat,
                base_url: "http://127.0.0.1:1/v1".into(),
                api_key_env: String::new(),
                api_key: None,
                headers: Default::default(),
                timeouts: Default::default(),
            },
            None,
        )],
        models: vec![chat_sol],
    })
    .unwrap();
    assert!(!chat_registry.supports_forced_tool_choice(&ModelRef::new("openai", "gpt-6.2-sol")));

    let unknown = ModelRef::new("custom", "mystery");
    let empty = ProviderRegistry::build(RegistryInputs {
        providers: Vec::new(),
        models: Vec::new(),
    })
    .unwrap();
    assert!(empty.supports_forced_tool_choice(&unknown));
    assert!(!empty.supports_thinking_off(&unknown));
}

#[tokio::test]
async fn a_tool_request_is_refused_when_the_effective_route_cannot_call_tools() {
    let sol = registry_for("openai", "gpt-6.2-sol");
    let mut request = ModelRequest::new(
        ModelRef::new("openai", "gpt-6.2-sol"),
        vec![Message::text(Role::User, "hi")],
    );
    request.tools = vec![ToolDefinition {
        name: "read".into(),
        description: "r".into(),
        input_schema: serde_json::json!({"type": "object"}),
    }];
    request.tool_choice = ToolChoice::Auto;
    let error = sol
        .generate(request.clone(), CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.kind, leveler_model::ModelErrorKind::InvalidRequest);
    assert_eq!(error.delivery_state, leveler_model::DeliveryState::NotSent);
    assert!(error.message.contains("cannot call tools"), "{error}");

    // GPT-6 Luna on Chat Completions is conditional: tools are refused with
    // reasoning on, and accepted when the request turns it off. The refusal
    // happens before any network send; with thinking disabled the registry
    // proceeds to the unreachable loopback endpoint (proving admission).
    let luna = registry_for("openai", "gpt-6-luna");
    let mut luna_request = request;
    luna_request.model = ModelRef::new("openai", "gpt-6-luna");
    let error = luna
        .generate(luna_request.clone(), CancellationToken::new())
        .await
        .unwrap_err();
    assert!(
        error.message.contains("requires reasoning to be off"),
        "{error}"
    );
    luna_request.thinking_disabled = true;
    let error = luna
        .generate(luna_request, CancellationToken::new())
        .await
        .unwrap_err();
    assert_ne!(
        error.kind,
        leveler_model::ModelErrorKind::InvalidRequest,
        "thinking off must pass route admission: {error}"
    );
}

#[test]
fn bigmodel_asset_parses_from_the_crate_assets() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/providers/bigmodel.yaml");
    let raw = std::fs::read_to_string(&path).unwrap();
    let expanded = leveler_provider::expand_env_with(&raw, |_| None).unwrap();
    let cfg =
        leveler_provider::config::parse_provider_config(&expanded, &path.display().to_string())
            .unwrap();
    assert_eq!(cfg.id, "bigmodel");
    assert_eq!(cfg.protocol, ProtocolKind::OpenAiChat);
    assert_eq!(cfg.base_url, "https://open.bigmodel.cn/api/coding/paas/v4");
    assert_eq!(cfg.api_key_env, "BIGMODEL_API_KEY");
    assert!(
        cfg.api_key.is_none(),
        "repo config must never contain a key"
    );
}

#[test]
fn optional_consumer_builds_registry_without_loading_the_catalog() {
    // No builtin_* call anywhere in this test: a product injects its own
    // provider config and model profile through the generic RegistryInputs.
    let profile: ModelProfile = serde_yaml::from_str(
        r#"
id: private-agent
provider: local-gateway
model_id: private-agent-1
protocol: openai_chat
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: false }
limits: { context_window: 32768, reliable_context: 16384, max_output_tokens: 2048, max_tool_schema_bytes: 32768, max_parallel_tool_calls: 1 }
"#,
    )
    .unwrap();
    let registry = ProviderRegistry::build(RegistryInputs {
        providers: vec![(
            ProviderConfig {
                id: "local-gateway".into(),
                protocol: ProtocolKind::OpenAiChat,
                base_url: "http://127.0.0.1:1/v1".into(),
                api_key_env: String::new(),
                api_key: None,
                headers: Default::default(),
                timeouts: Timeouts::default(),
            },
            None,
        )],
        models: vec![profile],
    })
    .unwrap();
    assert_eq!(
        registry.model_refs(),
        vec![ModelRef::new("local-gateway", "private-agent")]
    );
}

#[test]
fn anthropic_presets_declare_documented_cache_capabilities() {
    for (model, mid_conversation_system) in [
        ("claude-fable-5-2", true),
        ("claude-haiku-5-5", true),
        ("claude-opus-5-5", true),
        ("claude-sonnet-5-5", true),
        ("claude-sonnet-4-5", false),
        ("claude-sonnet-4-6", false),
    ] {
        let profile = builtin_model_profile("anthropic", model)
            .unwrap()
            .unwrap_or_else(|| panic!("anthropic/{model} must be embedded"));
        assert_eq!(
            profile.compatibility.prompt_cache_control,
            Some(true),
            "anthropic/{model} explicit cache breakpoints"
        );
        assert_eq!(
            profile.compatibility.mid_conversation_system,
            mid_conversation_system.then_some(true),
            "anthropic/{model} mid-conversation system"
        );
    }
    // A route with provider-native automatic caching must not inherit
    // Anthropic-only explicit marker fields.
    let deepseek = builtin_model_profile("deepseek", "deepseek-flash")
        .unwrap()
        .unwrap();
    assert_eq!(deepseek.compatibility.prompt_cache_control, None);
    assert_eq!(deepseek.compatibility.mid_conversation_system, None);
}
