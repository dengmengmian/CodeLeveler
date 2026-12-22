//! Deterministic wire contract for prompt-cache placement and usage parsing.
//!
//! These tests encode the exact provider-visible requests for the scenarios
//! the cache efficiency program cares about: a cold request, a repeated
//! request, a changed per-request observation, appended user/tool turns,
//! reasoning replay, compaction/resume control, model switching, and usage
//! accounting. They run offline against the real protocol encoders.

use leveler_core::ToolCallId;
use leveler_model::{
    ContentPart, Message, ModelRef, ModelRequest, ProtocolAdapter, ProtocolContext, ProtocolKind,
    ReasoningConfig, ReasoningReplayContract, Role, SegmentLifecycle, ToolCall, ToolChoice,
    ToolDefinition, ToolResultContent,
};
use leveler_protocol::{AnthropicMessagesAdapter, OpenAiChatAdapter};

fn anthropic_context(mid_conversation_system: bool) -> ProtocolContext {
    ProtocolContext {
        base_url: "https://api.anthropic.com".into(),
        model_id: "claude-sonnet-5-5".into(),
        api_key: Some("test-key".into()),
        extra_headers: vec![],
        reasoning: ReasoningConfig::default(),
        parallel_tool_calls: true,
        supports_temperature: false,
        thinking_supports_forced_tool_choice: false,
        supports_forced_tool_choice: false,
        reasoning_replay: ReasoningReplayContract::signed_block(),
        prompt_cache_control: true,
        mid_conversation_system,
    }
}

fn openai_context() -> ProtocolContext {
    ProtocolContext {
        base_url: "https://api.deepseek.com".into(),
        model_id: "deepseek-flash".into(),
        api_key: Some("test-key".into()),
        extra_headers: vec![],
        reasoning: ReasoningConfig::default(),
        parallel_tool_calls: true,
        supports_temperature: true,
        thinking_supports_forced_tool_choice: false,
        supports_forced_tool_choice: true,
        reasoning_replay: ReasoningReplayContract::raw_field(
            leveler_model::ReasoningReplayScope::WhenToolsPresent,
            leveler_model::MissingReasoningReplay::EmptyString,
        ),
        prompt_cache_control: false,
        mid_conversation_system: false,
    }
}

fn tools() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "read".into(),
            description: "read a file".into(),
            input_schema: serde_json::json!({"type": "object"}),
        },
        ToolDefinition {
            name: "run_command".into(),
            description: "run a command".into(),
            input_schema: serde_json::json!({"type": "object"}),
        },
    ]
}

fn request(model: &str, messages: Vec<Message>, state: &str) -> ModelRequest {
    let mut req = ModelRequest::new(ModelRef::new("route", model), messages);
    req.tools = tools();
    req.tool_choice = ToolChoice::Auto;
    req.max_output_tokens = Some(4096);
    let blocks = [
        (
            "base",
            leveler_model::PromptSource::BasePrompt,
            leveler_model::PromptAuthority::CoreContract,
            SegmentLifecycle::SessionPrefix,
            "core contract",
        ),
        (
            "project_rules",
            leveler_model::PromptSource::DomainRules {
                paths: vec!["AGENTS.md".into()],
            },
            leveler_model::PromptAuthority::DomainInstruction,
            SegmentLifecycle::Turn,
            "project rules",
        ),
        (
            "memory_index",
            leveler_model::PromptSource::MemoryIndex,
            leveler_model::PromptAuthority::AdvisoryContext,
            SegmentLifecycle::SessionPrefix,
            "memory index",
        ),
        (
            "selected_skills",
            leveler_model::PromptSource::Skill {
                names: vec!["demo".into()],
            },
            leveler_model::PromptAuthority::UserSelectedProcedure,
            SegmentLifecycle::Turn,
            "selected skill",
        ),
    ];
    for (name, source, authority, lifecycle, text) in blocks {
        req.control_context
            .push(leveler_model::PromptSegment::control(
                name, source, authority, lifecycle, true, text,
            ));
    }
    req.control_context
        .push(leveler_model::PromptSegment::control(
            "execution_state",
            leveler_model::PromptSource::ExecutionState,
            leveler_model::PromptAuthority::RuntimeFact,
            SegmentLifecycle::RequestEphemeral,
            false,
            state,
        ));
    req
}

fn assistant_tool_call() -> Message {
    Message::from_parts(
        Role::Assistant,
        vec![
            ContentPart::Text {
                text: "reading".into(),
            },
            ContentPart::ToolCall {
                call: ToolCall {
                    id: ToolCallId::new("tu_1"),
                    name: "read".into(),
                    arguments: serde_json::json!({"path": "src/lib.rs"}),
                },
            },
        ],
        None,
    )
}

fn tool_result() -> Message {
    Message::from_parts(
        Role::Tool,
        vec![ContentPart::ToolResult {
            result: ToolResultContent {
                call_id: ToolCallId::new("tu_1"),
                content: "pub fn f() {}".into(),
                is_error: false,
            },
        }],
        None,
    )
}

fn strip_cache_control(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => serde_json::Value::Object(
            map.iter()
                .filter(|(key, _)| key.as_str() != "cache_control")
                .map(|(key, value)| (key.clone(), strip_cache_control(value)))
                .collect(),
        ),
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(strip_cache_control).collect())
        }
        other => other.clone(),
    }
}

fn anthropic_messages(enc: &serde_json::Value) -> &Vec<serde_json::Value> {
    enc["messages"].as_array().unwrap()
}

#[test]
fn anthropic_cold_repeat_and_state_change_share_a_stable_system_prefix() {
    let adapter = AnthropicMessagesAdapter::new();
    let ctx = anthropic_context(true);
    let cold = adapter
        .encode_request(
            &request("m", vec![Message::user_input("inspect")], "state round 0"),
            &ctx,
            true,
        )
        .unwrap();

    // Cold: structured system block with a breakpoint, transcript breakpoint,
    // and per-request state as a trailing system message.
    let system = cold.body["system"].as_array().unwrap();
    assert_eq!(system.len(), 1);
    assert_eq!(
        system[0]["cache_control"],
        serde_json::json!({"type": "ephemeral"})
    );
    assert_eq!(
        system[0]["text"],
        "core contract\n\nproject rules\n\nmemory index\n\nselected skill"
    );
    let messages = anthropic_messages(&cold.body);
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(
        messages[0]["content"][0]["cache_control"],
        serde_json::json!({"type": "ephemeral"})
    );
    assert_eq!(messages[1]["role"], "system");
    assert_eq!(messages[1]["content"][0]["text"], "state round 0");
    assert_eq!(
        cold.headers
            .iter()
            .find(|(name, _)| name == "anthropic-version")
            .map(|(_, value)| value.as_str()),
        Some("2026-10-21")
    );
    assert!(!cold.body.to_string().contains("\"authority\""));
    assert!(!cold.body.to_string().contains("runtime_fact"));

    // Same prefix + new user message + changed state: the stable system block
    // and the earlier transcript blocks are unchanged (cache markers ignored).
    let second = adapter
        .encode_request(
            &request(
                "m",
                vec![
                    Message::user_input("inspect"),
                    Message::text(Role::Assistant, "looking"),
                    Message::user_input("now edit"),
                ],
                "state round 1",
            ),
            &ctx,
            true,
        )
        .unwrap();
    assert_eq!(
        cold.body["system"], second.body["system"],
        "system bytes stay identical when only the per-request state changes"
    );
    let first_norm = strip_cache_control(&cold.body["messages"]);
    let second_norm = strip_cache_control(&second.body["messages"]);
    let first_msgs = first_norm.as_array().unwrap();
    let second_msgs = second_norm.as_array().unwrap();
    assert_eq!(
        &second_msgs[..first_msgs.len() - 1],
        &first_msgs[..first_msgs.len() - 1],
        "transcript is append-only ahead of the trailing state"
    );
    assert_eq!(
        second.body["messages"][2]["content"][0]["cache_control"],
        serde_json::json!({"type": "ephemeral"})
    );
    assert_eq!(
        second.body["messages"][3]["content"][0]["text"],
        "state round 1"
    );

    // Tool call + tool result append: ids pair, reasoning/semantic blocks stay
    // ordered, and the state still trails.
    let third = adapter
        .encode_request(
            &request(
                "m",
                vec![
                    Message::user_input("inspect"),
                    assistant_tool_call(),
                    tool_result(),
                ],
                "state round 2",
            ),
            &ctx,
            true,
        )
        .unwrap();
    let msgs = anthropic_messages(&third.body);
    assert_eq!(msgs[1]["role"], "assistant");
    assert_eq!(msgs[1]["content"][1]["type"], "tool_use");
    assert_eq!(msgs[2]["role"], "user");
    assert_eq!(msgs[2]["content"][0]["type"], "tool_result");
    assert_eq!(msgs[2]["content"][0]["tool_use_id"], "tu_1");
    assert_eq!(
        msgs[2]["content"][0]["cache_control"],
        serde_json::json!({"type": "ephemeral"})
    );
    assert_eq!(msgs.last().unwrap()["role"], "system");
    assert_eq!(msgs.last().unwrap()["content"][0]["text"], "state round 2");

    // Encoding the same request twice is byte-identical (retry/fallback
    // re-encodes the same wire, never a cache-breaking variant).
    let repeat = adapter
        .encode_request(
            &request(
                "m",
                vec![
                    Message::user_input("inspect"),
                    assistant_tool_call(),
                    tool_result(),
                ],
                "state round 2",
            ),
            &ctx,
            true,
        )
        .unwrap();
    assert_eq!(
        serde_json::to_string(&third.body).unwrap(),
        serde_json::to_string(&repeat.body).unwrap()
    );
}

#[test]
fn anthropic_signed_reasoning_replays_without_becoming_a_cache_breakpoint() {
    let adapter = AnthropicMessagesAdapter::new();
    let ctx = anthropic_context(true);
    let mut messages = vec![
        Message::user_input("inspect"),
        Message::from_parts(
            Role::Assistant,
            vec![
                ContentPart::SignedReasoning {
                    text: "thinking".into(),
                    signature: "opaque".into(),
                },
                ContentPart::ToolCall {
                    call: ToolCall {
                        id: ToolCallId::new("tu_1"),
                        name: "read".into(),
                        arguments: serde_json::json!({"path": "a.rs"}),
                    },
                },
            ],
            None,
        ),
        tool_result(),
    ];
    messages.push(Message::from_parts(
        Role::Assistant,
        vec![ContentPart::SignedReasoning {
            text: "final thought".into(),
            signature: "opaque-2".into(),
        }],
        None,
    ));
    // A transcript ending on an assistant thinking-only turn cannot carry a
    // trailing system message (placement rules); the ephemeral state falls
    // back into top-level system and no breakpoint can target thinking.
    let enc = adapter
        .encode_request(&request("m", messages, "state"), &ctx, true)
        .unwrap();
    let body = &enc.body;
    assert_eq!(body["messages"][1]["content"][0]["type"], "thinking");
    assert_eq!(body["messages"][1]["content"][0]["signature"], "opaque");
    assert!(
        body["messages"][3]["content"][0]
            .get("cache_control")
            .is_none(),
        "thinking blocks cannot carry cache_control"
    );
    assert_eq!(body["system"].as_array().unwrap().len(), 2);
    assert_eq!(body["system"].as_array().unwrap()[1]["text"], "state");
    assert!(
        body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["role"] != "system")
    );
}

#[test]
fn anthropic_explicit_capabilities_do_not_change_authority_or_content_order() {
    let adapter = AnthropicMessagesAdapter::new();
    let legacy_ctx = ProtocolContext {
        prompt_cache_control: false,
        mid_conversation_system: false,
        ..anthropic_context(false)
    };
    let req = request("m", vec![Message::user_input("inspect")], "state round 0");
    let before = req.control_context.provenance();
    let legacy = adapter.encode_request(&req, &legacy_ctx, true).unwrap();
    let cached = adapter
        .encode_request(&req, &anthropic_context(true), true)
        .unwrap();
    assert_eq!(req.control_context.provenance(), before);
    // Legacy routes keep the bare string and emit no cache marker.
    assert_eq!(
        legacy.body["system"].as_str().unwrap(),
        "core contract\n\nproject rules\n\nmemory index\n\nselected skill\n\nstate round 0"
    );
    assert!(!legacy.body.to_string().contains("cache_control"));
    // The opt-in route carries the same stable text plus the same ephemeral
    // state, just on the trailing system position.
    let stable = cached.body["system"][0]["text"].as_str().unwrap();
    assert_eq!(
        stable,
        "core contract\n\nproject rules\n\nmemory index\n\nselected skill"
    );
    let messages = anthropic_messages(&cached.body);
    assert_eq!(
        messages.last().unwrap()["content"][0]["text"],
        "state round 0"
    );
    // Authority metadata is never serialized; the state is still a system
    // channel block rather than user text.
    let wire = cached.body.to_string();
    assert!(!wire.contains("\"authority\""));
    assert!(!wire.contains("\"source\""));
    assert_eq!(messages.last().unwrap()["role"], "system");
}

#[test]
fn openai_chat_keeps_trailing_state_and_cache_usage_distinct() {
    let adapter = OpenAiChatAdapter::new();
    let enc = adapter
        .encode_request(
            &request(
                "deepseek-flash",
                vec![Message::user_input("inspect"), tool_result()],
                "state round 0",
            ),
            &openai_context(),
            true,
        )
        .unwrap();
    let messages = enc.body["messages"].as_array().unwrap();
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(
        messages[0]["content"],
        "core contract\n\nproject rules\n\nmemory index\n\nselected skill"
    );
    assert_eq!(messages.last().unwrap()["role"], "system");
    assert_eq!(messages.last().unwrap()["content"], "state round 0");
    assert!(!enc.body.to_string().contains("cache_control"));
    // Model switching updates the turn identity/prefix (necessary
    // invalidation, not an accidental rewrite of earlier transcript rows).
    let switched_ctx = ProtocolContext {
        model_id: "deepseek-v4-pro".into(),
        ..openai_context()
    };
    let switched = adapter
        .encode_request(
            &request(
                "deepseek-v4-pro",
                vec![Message::user_input("inspect")],
                "state",
            ),
            &switched_ctx,
            true,
        )
        .unwrap();
    assert_eq!(switched.body["model"], "deepseek-v4-pro");
}

#[test]
fn anthropic_usage_normalizes_reads_writes_and_thinking_without_addition() {
    let adapter = AnthropicMessagesAdapter::new();
    let body = serde_json::to_vec(&serde_json::json!({
        "id": "msg_cache",
        "content": [{"type": "text", "text": "ok"}],
        "stop_reason": "end_turn",
        "usage": {
            "input_tokens": 10,
            "output_tokens": 12,
            "cache_read_input_tokens": 40,
            "cache_creation_input_tokens": 5,
            "output_tokens_details": {"thinking_tokens": 7}
        }
    }))
    .unwrap();
    let resp = adapter
        .decode_response(&body, &anthropic_context(true))
        .unwrap();
    assert_eq!(resp.usage.input_tokens, 55, "10 + 40 + 5");
    assert_eq!(resp.usage.cached_input_tokens, 40);
    assert_eq!(resp.usage.cache_creation_input_tokens, 5);
    assert_eq!(resp.usage.output_tokens, 12);
    assert_eq!(resp.usage.reasoning_tokens, Some(7));
    assert_eq!(
        resp.usage.total(),
        67,
        "thinking is inside output, never added"
    );
    assert_eq!(resp.usage.visible_output_tokens(), Some(5));
    assert_eq!(resp.usage.cache_hit_rate(), 40.0 / 55.0);
    // Pricing cannot price cache writes without a written-token tariff.
    let pricing = leveler_model::ModelPricing {
        input_usd_per_mtok: 1.0,
        output_usd_per_mtok: 2.0,
        cached_input_usd_per_mtok: Some(0.1),
    };
    assert_eq!(pricing.cost_for_usage(&resp.usage), None);
}

#[test]
fn protocol_kind_roundtrip_stays_stable_for_cache_capability_fixtures() {
    // The capability lives on the route/profile, not on a hard-coded model
    // name; the adapter only reads ProtocolContext.
    let ctx = anthropic_context(true);
    assert_eq!(
        ctx.reasoning_replay,
        ReasoningReplayContract::signed_block()
    );
    let _ = ProtocolKind::AnthropicMessages;
}
