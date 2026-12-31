//! `leveler-protocol` — vendor wire-protocol adapters.
//!
//! Includes [`OpenAiChatAdapter`], implementing the OpenAI
//! Chat Completions protocol (which DeepSeek and GLM both expose). The crate is
//! independent of any provider transport or agent (spec §13): it converts
//! between unified [`leveler_model`] types and the wire format, and provides a
//! byte-fragmentation-tolerant [`sse::SseDecoder`].
#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod anthropic_messages;
pub mod openai_chat;
pub mod sse;

pub use anthropic_messages::AnthropicMessagesAdapter;
pub use openai_chat::OpenAiChatAdapter;
pub use sse::{SseDecodeError, SseDecoder, SseEvent};

/// Recover only a complete usage report from a failed non-streaming decode.
/// The answer can contain invalid tool arguments independently of its billing
/// envelope. Never treat the wire structs' missing-field defaults as a report.
pub fn reported_usage(
    protocol: leveler_model::ProtocolKind,
    body: &[u8],
) -> Option<leveler_model::TokenUsage> {
    use leveler_model::ProtocolKind;
    #[derive(serde::Deserialize)]
    struct Envelope {
        usage: serde_json::Value,
    }
    let Envelope { usage } = serde_json::from_slice(body).ok()?;
    let counters = match protocol {
        ProtocolKind::OpenAiChat => {
            usage.get("prompt_tokens")?.as_u64()?;
            usage.get("completion_tokens")?.as_u64()?;
            serde_json::from_value::<openai_chat::wire::Usage>(usage)
                .ok()?
                .canonical()
        }
        ProtocolKind::AnthropicMessages => {
            usage.get("input_tokens")?.as_u64()?;
            usage.get("output_tokens")?.as_u64()?;
            serde_json::from_value::<anthropic_messages::wire::Usage>(usage)
                .ok()?
                .canonical()
        }
        _ => return None,
    };
    let total = counters.input_tokens.checked_add(counters.output_tokens)?;
    let cached = counters
        .cached_input_tokens
        .checked_add(counters.cache_creation_input_tokens)?;
    (total > 0
        && total <= i64::MAX as u64
        && cached <= counters.input_tokens
        && counters
            .reasoning_tokens
            .is_none_or(|n| n <= counters.output_tokens))
    .then_some(counters)
}

#[cfg(test)]
mod tests {
    use super::reported_usage;
    use leveler_model::ProtocolKind::{AnthropicMessages, OpenAiChat};

    #[test]
    fn failed_decode_rejects_unreported_incomplete_and_inconsistent_usage() {
        for body in [
            r#"{"usage":{"prompt_tokens":4,"completion_tokens":2}"#,
            r#"{"message":{"usage":{"prompt_tokens":4,"completion_tokens":2}}}"#,
            r#"{"usage":{"prompt_tokens":4}}"#,
            r#"{"usage":{"prompt_tokens":4,"completion_tokens":"2"}}"#,
            r#"{"usage":{"prompt_tokens":4,"completion_tokens":2,"prompt_cache_hit_tokens":5}}"#,
            r#"{"usage":{"prompt_tokens":4,"completion_tokens":2,"completion_tokens_details":{"reasoning_tokens":3}}}"#,
            r#"{"usage":{"prompt_tokens":18446744073709551615,"completion_tokens":1}}"#,
        ] {
            assert_eq!(reported_usage(OpenAiChat, body.as_bytes()), None);
        }
    }

    #[test]
    fn failed_decode_retains_the_configured_protocols_usage_mapping() {
        let body = br#"{"usage":{"input_tokens":7,"output_tokens":2,"cache_read_input_tokens":3,"cache_creation_input_tokens":9}}"#;
        assert_eq!(reported_usage(OpenAiChat, body), None);
        let usage = reported_usage(AnthropicMessages, body).unwrap();
        assert_eq!(usage.total(), 21);
        assert_eq!(usage.cached_input_tokens, 3);
        assert_eq!(usage.cache_creation_input_tokens, 9);
        assert_eq!(usage.reasoning_tokens, None);
    }
}
