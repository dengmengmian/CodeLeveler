//! Wire types for the OpenAI Chat Completions protocol. These are *only* used
//! inside this adapter; nothing outside the protocol crate references them.

use serde::{Deserialize, Deserializer, Serialize};

/// Deserialize a value that some providers send as `null` where a default is
/// expected (e.g. GLM returns `"tool_calls": null`). Not provider-specific — it
/// hardens decoding for any OpenAI-compatible backend.
fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

// ---------------------------------------------------------------------------
// Request
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ChatTool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stop: Vec<String>,
    pub stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_options: Option<StreamOptions>,
    /// DeepSeek/GLM reasoning switch. Omitted for providers that reject it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<Thinking>,
    /// Reasoning strength; understood by both OpenAI and the thinking providers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// Set to `false` only when the model can't do parallel tool calls; omitted
    /// otherwise so the provider keeps its default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parallel_tool_calls: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StreamOptions {
    pub include_usage: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Thinking {
    #[serde(rename = "type")]
    pub kind: &'static str,
    /// Whether the endpoint discards the thinking of earlier turns. Z.AI/GLM
    /// spells preserved thinking as `clear_thinking: false`; the field is
    /// omitted entirely unless the route declares the preserved-thinking mode
    /// AND its wire has that spelling, so an endpoint that never asked for it
    /// is unaffected. Kimi K2.7 and later and K3/K3.1 have no such field: their
    /// preservation is unconditional and the request does not ask for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clear_thinking: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatMessage {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<ChatContent>,
    /// Reasoning echoed on historical assistant messages when the provider
    /// requires it and the current request exposes tools. `Some` even when
    /// empty: some endpoints validate the key's presence on a replayed
    /// assistant turn that captured no reasoning —
    /// `CompatibilityConfig::reasoning_content_key_required`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ChatToolCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

/// Chat message content: a bare string, or an array of parts when images are
/// present (OpenAI's multimodal content form).
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum ChatContent {
    Text(String),
    Parts(Vec<ChatContentPart>),
}

/// One part of a multimodal message.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatContentPart {
    Text { text: String },
    ImageUrl { image_url: ChatImageUrl },
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatImageUrl {
    /// A URL or a `data:<mime>;base64,<...>` URI.
    pub url: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatTool {
    #[serde(rename = "type")]
    pub kind: String,
    pub function: ChatFunctionDef,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatFunctionDef {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub function: ChatFunctionCall,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatFunctionCall {
    pub name: String,
    pub arguments: String,
}

// ---------------------------------------------------------------------------
// Non-streaming response
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
pub struct ChatResponse {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub choices: Vec<ChatChoice>,
    #[serde(default)]
    pub usage: Option<Usage>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChatChoice {
    #[serde(default)]
    pub message: Option<RespMessage>,
    #[serde(default)]
    pub finish_reason: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RespMessage {
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub reasoning_content: Option<String>,
    /// OpenAI-compatible refusal explanation (content-safety refusal). The
    /// provider may return it with an empty content and a plain `stop` finish.
    #[serde(default)]
    pub refusal: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub tool_calls: Vec<RespToolCall>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RespToolCall {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub function: Option<RespFunction>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RespFunction {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub arguments: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub completion_tokens: u64,
    /// DeepSeek reports prefix-cache hits here.
    #[serde(default)]
    pub prompt_cache_hit_tokens: Option<u64>,
    /// OpenAI reports the same thing nested under this key.
    #[serde(default)]
    pub prompt_tokens_details: Option<PromptTokensDetails>,
    /// `completion_tokens` broken down into reasoning and the rest. This is
    /// where a reasoning-capable gateway (GLM-5.3, DeepSeek) reports
    /// `reasoning_tokens`; without the field the number was parsed away at the
    /// first hop and no later layer could recover it.
    #[serde(default)]
    pub completion_tokens_details: Option<CompletionTokensDetails>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub struct PromptTokensDetails {
    #[serde(default)]
    pub cached_tokens: Option<u64>,
    /// Prompt tokens written to the provider's cache. A subset of
    /// `prompt_tokens`, disjoint from `cached_tokens` (reads).
    #[serde(default)]
    pub cache_write_tokens: u64,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub struct CompletionTokensDetails {
    /// Provider-reported reasoning/thinking tokens. A subset of
    /// `completion_tokens`; `Option` because a provider may break out
    /// `completion_tokens_details` for other reasons (or omit the key)
    /// without reporting reasoning at all.
    #[serde(default)]
    pub reasoning_tokens: Option<u64>,
}

impl Usage {
    pub fn canonical(self) -> leveler_model::TokenUsage {
        leveler_model::TokenUsage {
            input_tokens: self.prompt_tokens,
            output_tokens: self.completion_tokens,
            cached_input_tokens: self.cached_input_tokens(),
            cached_input_tokens_reported: self.cached_input_tokens_reported(),
            cache_creation_input_tokens: self.cache_write_tokens(),
            reasoning_tokens: self.reasoning_tokens(),
        }
    }

    /// Cached input tokens, normalized across the two spellings providers use.
    pub fn cached_input_tokens(&self) -> u64 {
        self.prompt_cache_hit_tokens
            .or_else(|| self.prompt_tokens_details.and_then(|d| d.cached_tokens))
            .unwrap_or(0)
    }

    /// Whether either cache-hit spelling was present in the provider payload.
    pub fn cached_input_tokens_reported(&self) -> bool {
        self.prompt_cache_hit_tokens.is_some()
            || self
                .prompt_tokens_details
                .is_some_and(|details| details.cached_tokens.is_some())
    }

    /// Prompt tokens written to the provider's cache, when reported.
    ///
    /// `cached_input_tokens` reports reads; writes are a separate subset of
    /// `prompt_tokens` with separate pricing, never a read and never ordinary
    /// uncached input.
    pub fn cache_write_tokens(&self) -> u64 {
        self.prompt_tokens_details
            .map(|details| details.cache_write_tokens)
            .unwrap_or(0)
    }

    /// Reasoning tokens, when the provider reported a breakdown.
    ///
    /// `None` means unreported — never folded into `0`, which would claim the
    /// provider measured no reasoning.
    pub fn reasoning_tokens(&self) -> Option<u64> {
        self.completion_tokens_details
            .and_then(|details| details.reasoning_tokens)
    }
}

// ---------------------------------------------------------------------------
// Streaming chunk
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
pub struct ChatChunk {
    #[serde(default, deserialize_with = "null_default")]
    pub choices: Vec<ChunkChoice>,
    #[serde(default)]
    pub usage: Option<Usage>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChunkChoice {
    #[serde(default)]
    pub delta: ChunkDelta,
    #[serde(default)]
    pub finish_reason: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ChunkDelta {
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub reasoning_content: Option<String>,
    /// Streaming refusal explanation, when the provider sends one.
    #[serde(default)]
    pub refusal: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub tool_calls: Vec<ChunkToolCall>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChunkToolCall {
    /// Some providers omit `index`; default to 0 so single tool calls still work.
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub function: Option<ChunkFunction>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ChunkFunction {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub arguments: Option<String>,
}
