//! Effective route capabilities: what a configured route can actually do.
//!
//! Three facts are deliberately kept apart:
//!
//! * **Model capabilities** — what the model itself can do
//!   ([`ModelCapabilities`]);
//! * **Protocol capabilities** — what the wire protocol can express
//!   ([`ProtocolCapabilities`]);
//! * **Effective route capabilities** — the combination of provider, endpoint,
//!   model, protocol and resolved configuration for one route
//!   ([`EffectiveRouteCapabilities`]).
//!
//! A model that supports tool calling does not thereby support tool calling on
//! every protocol that can carry the request: the OpenAI Chat Completions
//! endpoint requires the Responses API for tool calling on GPT-6.2 Sol / GPT-6.3
//! Astra / GPT-6.1 Terra and only allows it with `reasoning_effort: "none"` on
//! GPT-6 Luna / GPT-5.5 / GPT-5.4. Those are protocol-scoped constraints
//! declared in configuration ([`RouteCapabilityConstraint`]), never guessed by
//! a UI from a model name.
//!
//! When a capability depends on the request's reasoning mode it is expressed as
//! a structured condition ([`ToolCallingCondition`]) instead of a bare boolean,
//! so callers can tell "always available", "available only with reasoning off"
//! and "never available" apart.

use serde::{Deserialize, Serialize};

use crate::profile::{
    CompatibilityConfig, ModelProfile, ProtocolKind, ReasoningEffort, ThinkingOffMode,
};
use crate::projection::ReasoningReplayContract;
use crate::thinking::{ThinkingCapabilities, ThinkingLevel, ThinkingProjection};

/// Structured availability of tool calling on a resolved route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallingCondition {
    /// Tool calling is available in every reasoning mode on this route.
    Always,
    /// Tool calling is available only when the request turns reasoning off
    /// (`reasoning_effort: "none"` on the OpenAI-effort routes that accept it).
    RequiresReasoningOff,
    /// Tool calling is not available on this route at all.
    Never,
}

impl ToolCallingCondition {
    pub fn label(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::RequiresReasoningOff => "requires_reasoning_off",
            Self::Never => "never",
        }
    }

    /// Whether exactly this condition makes tool calling available given
    /// whether the request turns reasoning off.
    pub fn available_when(self, reasoning_off: bool) -> bool {
        match self {
            Self::Always => true,
            Self::RequiresReasoningOff => reasoning_off,
            Self::Never => false,
        }
    }

    pub fn is_never(self) -> bool {
        self == Self::Never
    }
}

/// What one wire protocol can express, independent of any model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtocolCapabilities {
    pub text: bool,
    pub streaming: bool,
    pub vision: bool,
    pub tool_calling: bool,
    pub parallel_tool_calling: bool,
    pub forced_tool_choice: bool,
    pub reasoning: bool,
    pub reasoning_replay: bool,
    pub sampling: bool,
    pub usage: bool,
}

impl ProtocolCapabilities {
    /// The capabilities of one implemented protocol.
    pub const fn of(protocol: ProtocolKind) -> Self {
        match protocol {
            ProtocolKind::OpenAiChat => Self::IMPLEMENTED,
            ProtocolKind::AnthropicMessages => Self::IMPLEMENTED,
            // No adapter exists for Responses or Gemini GenerateContent; a
            // route that names one cannot exercise any capability until one
            // does.
            ProtocolKind::OpenAiResponses | ProtocolKind::GeminiGenerateContent => Self {
                text: true,
                streaming: false,
                vision: false,
                tool_calling: false,
                parallel_tool_calling: false,
                forced_tool_choice: false,
                reasoning: false,
                reasoning_replay: false,
                sampling: false,
                usage: false,
            },
        }
    }

    const IMPLEMENTED: Self = Self {
        text: true,
        streaming: true,
        vision: true,
        tool_calling: true,
        parallel_tool_calling: true,
        forced_tool_choice: true,
        reasoning: true,
        reasoning_replay: true,
        sampling: true,
        usage: true,
    };
}

/// A protocol-scoped restriction on what a model's declared capabilities can
/// exercise through that protocol.
///
/// Declared in a preset's `compatibility.route_constraints` block. It is a
/// fact about the vendor's protocol behaviour for that model, so it is not
/// overwritten by user overrides or endpoint discovery: if a route's protocol
/// cannot call tools for this model, setting `tool_calling = true` must not
/// make the runtime claim it can.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteCapabilityConstraint {
    /// The protocol this restriction applies to.
    pub protocol: ProtocolKind,
    /// `Some(false)` means the model's tool calling cannot run on this
    /// protocol at all. `None`/`Some(true)` adds no restriction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calling: Option<bool>,
    /// Tool calling is accepted only when the request turns reasoning off
    /// (OpenAI Chat Completions `reasoning_effort: "none"`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tool_calling_requires_reasoning_off: bool,
}

impl RouteCapabilityConstraint {
    /// The restriction a protocol imposes on `compatibility`, if any.
    pub fn for_protocol(
        compatibility: &CompatibilityConfig,
        protocol: ProtocolKind,
    ) -> Option<&RouteCapabilityConstraint> {
        compatibility
            .route_constraints
            .iter()
            .find(|constraint| constraint.protocol == protocol)
    }
}

/// What one resolved route can actually do: model capabilities intersected with
/// protocol capabilities and the route's declared compatibility facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveRouteCapabilities {
    pub protocol: ProtocolKind,
    pub text: bool,
    pub streaming: bool,
    pub vision: bool,
    pub tool_calling: ToolCallingCondition,
    pub parallel_tool_calls: bool,
    pub forced_tool_choice: bool,
    pub reasoning: bool,
    /// Native efforts the route accepts, weakest first. Empty when reasoning is
    /// unavailable or the route has no effort knob.
    pub supported_efforts: Vec<ReasoningEffort>,
    /// The route's thinking-off wire mode, when the canonical Thinking Level
    /// can express `off` on it.
    pub thinking_off: Option<ThinkingOffMode>,
    /// How the canonical `off` level projects on this route.
    pub thinking_off_projection: Option<ThinkingProjection>,
    /// Resolved reasoning-replay contract for this route.
    pub reasoning_replay: ReasoningReplayContract,
    pub sampling: bool,
    pub context_window: u32,
    pub max_input_tokens: Option<u32>,
    pub max_output_tokens: u32,
    pub reliable_context: u32,
}

impl EffectiveRouteCapabilities {
    /// Resolve the effective capabilities of a configured profile.
    pub fn resolve(profile: &ModelProfile) -> Self {
        let proto = ProtocolCapabilities::of(profile.protocol);
        let model = &profile.capabilities;
        let constraint =
            RouteCapabilityConstraint::for_protocol(&profile.compatibility, profile.protocol);

        let reasoning = model.reasoning && proto.reasoning;
        let thinking = ThinkingCapabilities::of(reasoning, &profile.reasoning);
        let (thinking_off, thinking_off_projection) = if reasoning {
            match thinking.project(ThinkingLevel::Off) {
                Some(ThinkingProjection::Disabled) | Some(ThinkingProjection::BetweenTools) => {
                    let projection = thinking.project(ThinkingLevel::Off);
                    let mode = match projection {
                        Some(ThinkingProjection::BetweenTools) => {
                            Some(ThinkingOffMode::BetweenTools)
                        }
                        Some(ThinkingProjection::Disabled) => Some(
                            profile
                                .reasoning
                                .thinking_off
                                .unwrap_or(ThinkingOffMode::Disabled),
                        ),
                        _ => None,
                    };
                    (mode, projection)
                }
                _ => (None, None),
            }
        } else {
            (None, None)
        };

        let tool_calling = if !model.tool_calling || !proto.tool_calling {
            ToolCallingCondition::Never
        } else {
            match constraint {
                Some(c) if c.tool_calling == Some(false) => ToolCallingCondition::Never,
                Some(c) if c.tool_calling_requires_reasoning_off => {
                    // The conditional route only becomes usable when `off`
                    // really projects to `reasoning_effort: "none"`; a route
                    // with no such switch cannot ever satisfy the condition.
                    if thinking_off == Some(ThinkingOffMode::EffortNone) {
                        ToolCallingCondition::RequiresReasoningOff
                    } else {
                        ToolCallingCondition::Never
                    }
                }
                _ => ToolCallingCondition::Always,
            }
        };

        let supported_efforts = if reasoning {
            let mut efforts = profile.reasoning.supported_efforts.clone();
            if efforts.is_empty() {
                efforts.extend(profile.reasoning.default_effort);
            }
            efforts.sort_by_key(|effort| {
                ReasoningEffort::ALL
                    .iter()
                    .position(|e| e == effort)
                    .unwrap_or(0)
            });
            efforts.dedup();
            efforts
        } else {
            Vec::new()
        };

        Self {
            protocol: profile.protocol,
            text: proto.text,
            streaming: model.streaming && proto.streaming,
            vision: model.vision && proto.vision,
            tool_calling,
            parallel_tool_calls: model.parallel_tool_calls
                && proto.parallel_tool_calling
                && tool_calling != ToolCallingCondition::Never,
            forced_tool_choice: profile.compatibility.supports_forced_tool_choice
                && proto.forced_tool_choice
                && tool_calling != ToolCallingCondition::Never,
            reasoning,
            supported_efforts,
            thinking_off,
            thinking_off_projection,
            reasoning_replay: ReasoningReplayContract::for_route(profile),
            sampling: profile.compatibility.supports_temperature && proto.sampling,
            context_window: profile.limits.context_window,
            max_input_tokens: profile.limits.max_input_tokens,
            max_output_tokens: profile.limits.max_output_tokens,
            reliable_context: profile.limits.reliable_context,
        }
    }

    /// Whether tool calling is usable for a request whose reasoning mode is
    /// `reasoning_off` (the request explicitly turns thinking off).
    pub fn tool_calling_available(&self, reasoning_off: bool) -> bool {
        self.tool_calling.available_when(reasoning_off)
    }
}

impl ModelProfile {
    /// The effective capabilities of this resolved route.
    pub fn effective_route_capabilities(&self) -> EffectiveRouteCapabilities {
        EffectiveRouteCapabilities::resolve(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{ModelCapabilities, ModelLimits, ReasoningConfig, ReasoningStyle};

    fn profile(
        protocol: ProtocolKind,
        style: ReasoningStyle,
        off: Option<ThinkingOffMode>,
    ) -> ModelProfile {
        ModelProfile {
            id: "m".into(),
            provider: "p".into(),
            model_id: "wire".into(),
            protocol,
            capabilities: ModelCapabilities {
                streaming: true,
                tool_calling: true,
                parallel_tool_calls: true,
                structured_output: true,
                reasoning: style != ReasoningStyle::None,
                vision: true,
            },
            limits: ModelLimits {
                context_window: 100_000,
                max_input_tokens: Some(80_000),
                reliable_context: 60_000,
                max_output_tokens: 20_000,
                max_tool_schema_bytes: 32_768,
                max_parallel_tool_calls: 0,
                max_tool_output_bytes: None,
                limits_source: Default::default(),
            },
            context_quality: None,
            thinking: None,
            reasoning: ReasoningConfig {
                style,
                supported_efforts: if style == ReasoningStyle::None {
                    vec![]
                } else {
                    vec![ReasoningEffort::Low, ReasoningEffort::High]
                },
                default_effort: if style == ReasoningStyle::None {
                    None
                } else {
                    Some(ReasoningEffort::High)
                },
                provider_default_effort: None,
                thinking_off: off,
                preserved_thinking: None,
                forced: false,
            },
            compatibility: CompatibilityConfig::default(),
            pricing: None,
        }
    }

    #[test]
    fn chat_protocol_tool_condition_is_structured() {
        let mut p = profile(
            ProtocolKind::OpenAiChat,
            ReasoningStyle::OpenAiEffort,
            Some(ThinkingOffMode::EffortNone),
        );
        p.compatibility.route_constraints = vec![RouteCapabilityConstraint {
            protocol: ProtocolKind::OpenAiChat,
            tool_calling: None,
            tool_calling_requires_reasoning_off: true,
        }];
        let caps = p.effective_route_capabilities();
        assert_eq!(
            caps.tool_calling,
            ToolCallingCondition::RequiresReasoningOff
        );
        assert!(!caps.tool_calling_available(false));
        assert!(caps.tool_calling_available(true));

        // Another implemented protocol (Messages) has no such restriction.
        p.protocol = ProtocolKind::AnthropicMessages;
        assert_eq!(
            p.effective_route_capabilities().tool_calling,
            ToolCallingCondition::Always
        );
    }

    #[test]
    fn a_hard_protocol_restriction_cannot_be_overridden_by_the_capability_flag() {
        let mut p = profile(ProtocolKind::OpenAiChat, ReasoningStyle::OpenAiEffort, None);
        p.capabilities.tool_calling = true;
        p.compatibility.route_constraints = vec![RouteCapabilityConstraint {
            protocol: ProtocolKind::OpenAiChat,
            tool_calling: Some(false),
            tool_calling_requires_reasoning_off: false,
        }];
        let caps = p.effective_route_capabilities();
        assert_eq!(caps.tool_calling, ToolCallingCondition::Never);
        assert!(!caps.forced_tool_choice);
        assert!(!caps.parallel_tool_calls);
    }

    #[test]
    fn requires_reasoning_off_without_an_effort_none_mode_is_never() {
        let mut p = profile(ProtocolKind::OpenAiChat, ReasoningStyle::OpenAiEffort, None);
        p.compatibility.route_constraints = vec![RouteCapabilityConstraint {
            protocol: ProtocolKind::OpenAiChat,
            tool_calling: None,
            tool_calling_requires_reasoning_off: true,
        }];
        let caps = p.effective_route_capabilities();
        assert_eq!(caps.tool_calling, ToolCallingCondition::Never);
        assert!(!caps.tool_calling_available(true));
        assert!(!caps.forced_tool_choice);
        assert!(!caps.parallel_tool_calls);
    }

    #[test]
    fn an_unimplemented_protocol_exercises_nothing() {
        let p = profile(
            ProtocolKind::GeminiGenerateContent,
            ReasoningStyle::OpenAiEffort,
            None,
        );
        let caps = p.effective_route_capabilities();
        assert!(caps.text);
        assert!(!caps.streaming);
        assert!(!caps.vision);
        assert_eq!(caps.tool_calling, ToolCallingCondition::Never);
        assert!(!caps.reasoning);
        assert!(caps.supported_efforts.is_empty());
    }

    #[test]
    fn limits_and_off_mode_are_carried_into_the_effective_view() {
        let p = profile(
            ProtocolKind::AnthropicMessages,
            ReasoningStyle::AdaptiveThinking,
            Some(ThinkingOffMode::BetweenTools),
        );
        let caps = p.effective_route_capabilities();
        assert_eq!(caps.max_input_tokens, Some(80_000));
        assert_eq!(caps.thinking_off, Some(ThinkingOffMode::BetweenTools));
        assert_eq!(
            caps.thinking_off_projection,
            Some(ThinkingProjection::BetweenTools)
        );
        assert_eq!(
            caps.supported_efforts,
            vec![ReasoningEffort::Low, ReasoningEffort::High]
        );
    }
}
