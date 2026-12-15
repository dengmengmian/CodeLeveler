//! Request-level context budget primitives shared by the executor, the
//! harness compaction policy and provider-facing summaries.
//!
//! Two concepts live here, separate from any harness policy:
//!
//! * [`effective_output_budget`] — how many completion tokens THIS request may
//!   ask for once its input has consumed the shared context window and the
//!   safety margin is set aside. The configured/model output capability is an
//!   upper bound, never a fixed amount deducted from every request.
//! * [`ContextUsageAnchor`] — the most recent still-valid provider prompt
//!   measurement, tied to the message prefix it measured. The current context
//!   estimate is that measurement plus the estimated growth since it; a
//!   prefix change (compaction, edit, model switch, resume) invalidates it.

use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

use crate::message::{ContentPart, ImageSource, Message, Role, ToolCall};

/// Safety margin held back from the context window when deriving the
/// per-request output budget and the input capacity. It absorbs estimator
/// error and per-message wire framing the estimator does not price; 4 096 is
/// the same order of margin PI 1.5.0 uses (`CONTEXT_SAFETY_TOKENS`).
pub const DEFAULT_CONTEXT_SAFETY_MARGIN_TOKENS: u32 = 4_096;

/// Smallest completion allowance that can still produce a meaningful answer.
/// A request whose remaining space cannot fund this is not sent with a
/// 1-token budget; the caller must compact, recover, or report exhaustion.
pub const MIN_EFFECTIVE_OUTPUT_TOKENS: u32 = 1_024;

/// The request has less completable room than [`MIN_EFFECTIVE_OUTPUT_TOKENS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputBudgetShortfall {
    /// Room left after subtracting the estimated input and the safety margin.
    pub remaining_after_safety: u64,
    /// The minimum allowance this request needs.
    pub minimum_output_tokens: u32,
}

/// The largest completion allowance one request may send.
///
/// `configured_output_limit` is the seat's configured/model/provider output
/// capability (already the minimum of those facts by the caller). With no
/// declared context window (`0`) there is nothing to share, so the configured
/// limit stands unchanged. Otherwise the room left after the estimated input
/// and the safety margin caps it.
pub fn effective_output_budget(
    context_window: u32,
    estimated_input_tokens: u64,
    configured_output_limit: u32,
    safety_margin_tokens: u32,
    min_output_tokens: u32,
) -> Result<u32, OutputBudgetShortfall> {
    if context_window == 0 {
        return Ok(configured_output_limit);
    }
    let remaining = u64::from(context_window)
        .saturating_sub(estimated_input_tokens)
        .saturating_sub(u64::from(safety_margin_tokens));
    if remaining < u64::from(min_output_tokens) {
        return Err(OutputBudgetShortfall {
            remaining_after_safety: remaining,
            minimum_output_tokens: min_output_tokens,
        });
    }
    let capped = if configured_output_limit == 0 {
        remaining
    } else {
        remaining.min(u64::from(configured_output_limit))
    };
    Ok(capped.min(u64::from(u32::MAX)) as u32)
}

/// One provider prompt measurement anchored to the message prefix it measured.
///
/// The provider's `input_tokens` is the total prompt count for that exact
/// projection (cached input included as a subset — never added again), and
/// `projected_tokens` is the estimator's count of the same request. The
/// difference between the current projection and that measured projection is
/// the estimated growth since; any non-append change to the prefix invalidates
/// the anchor.
/// The process-local, session-scoped handle that carries one provider usage
/// anchor across turns. A fresh handle starts unanchored.
pub type SharedContextUsageAnchor = Arc<Mutex<Option<ContextUsageAnchor>>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextUsageAnchor {
    /// Provider-reported prompt tokens for the anchored request.
    provider_input_tokens: u64,
    /// Estimator projection of the anchored request.
    projected_tokens: u64,
    /// Number of messages the anchored request carried.
    message_count: usize,
    /// Fingerprint of those leading messages.
    prefix_hash: u64,
}

impl ContextUsageAnchor {
    /// Record a provider measurement for `messages` / `projected_tokens`.
    /// Returns `None` when the measurement is absent or the estimator has no
    /// basis (zero tokens), so no anchor is fabricated.
    pub fn record(
        messages: &[Message],
        projected_tokens: u64,
        provider_input_tokens: u64,
    ) -> Option<Self> {
        Self::from_counts(
            messages.len(),
            message_prefix_hash(messages, messages.len()),
            projected_tokens,
            provider_input_tokens,
        )
    }

    /// Build an anchor from a prefix fingerprint captured when the request was
    /// built (the request itself is consumed by the model round).
    pub fn from_counts(
        message_count: usize,
        prefix_hash: u64,
        projected_tokens: u64,
        provider_input_tokens: u64,
    ) -> Option<Self> {
        (provider_input_tokens > 0 && projected_tokens > 0).then_some(Self {
            provider_input_tokens,
            projected_tokens,
            message_count,
            prefix_hash,
        })
    }

    /// Context size for the current request, or `None` when the anchor no
    /// longer describes this context (the prefix was folded/edited/removed).
    ///
    /// `projected_tokens` is the estimator's projection of the current request.
    /// Growth since the anchored request is converted from estimator units to
    /// the provider's measured density (provider tokens per estimator token)
    /// before adding it to the measurement. Without this scale a char-based
    /// estimator that overestimates prose ~2x would still double every new
    /// increment and could refuse a request that actually fits, or fold before
    /// the declared quality boundary. When the projection shrank below the
    /// anchored projection for a prefix that still matches, the provider
    /// measurement stays the floor — an anchor is a measurement, not an
    /// estimate to shrink below.
    pub fn estimate(&self, messages: &[Message], projected_tokens: u64) -> Option<u64> {
        if messages.len() < self.message_count {
            return None;
        }
        if message_prefix_hash(messages, self.message_count) != self.prefix_hash {
            return None;
        }
        let growth = projected_tokens.saturating_sub(self.projected_tokens);
        Some(
            self.provider_input_tokens
                .saturating_add(self.scale_growth(growth)),
        )
    }

    /// Convert an estimator-space token count into provider-space tokens using
    /// this anchor's measured provider/estimator density (rounded up so the
    /// budget stays conservative). Used for derived requests (compaction
    /// summaries) whose messages are a subset of the anchored history and
    /// therefore cannot share its exact prefix hash.
    pub fn scale_projection(&self, projected_tokens: u64) -> u64 {
        if self.projected_tokens == 0 {
            return projected_tokens;
        }
        let scaled = u128::from(projected_tokens) * u128::from(self.provider_input_tokens);
        let divisor = u128::from(self.projected_tokens);
        let rounded_up = scaled.div_ceil(divisor);
        rounded_up.min(u128::from(u64::MAX)) as u64
    }

    fn scale_growth(&self, growth: u64) -> u64 {
        if self.projected_tokens == 0 {
            return growth;
        }
        let scaled = u128::from(growth) * u128::from(self.provider_input_tokens);
        let divisor = u128::from(self.projected_tokens);
        let rounded_up = scaled.div_ceil(divisor);
        rounded_up.min(u128::from(u64::MAX)) as u64
    }

    pub fn provider_input_tokens(&self) -> u64 {
        self.provider_input_tokens
    }

    pub fn projected_tokens(&self) -> u64 {
        self.projected_tokens
    }
}

/// Hash of the first `count` messages' provider-visible shape (role + content
/// bytes). Host-only metadata (`origin`, `route`) is deliberately excluded:
/// changing it does not change what the provider sees as the conversation
/// prefix. FNV-1a is used for a cheap, deterministic, dependency-free identity.
pub fn message_prefix_hash(messages: &[Message], count: usize) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    fn mix(hash: &mut u64, bytes: &[u8]) {
        for byte in bytes {
            *hash ^= u64::from(*byte);
            *hash = hash.wrapping_mul(PRIME);
        }
    }
    fn tag(hash: &mut u64, value: u8) {
        mix(hash, &[value]);
    }
    fn hash_text(hash: &mut u64, text: &str) {
        mix(hash, &(text.len() as u64).to_le_bytes());
        mix(hash, text.as_bytes());
    }
    let mut hash = OFFSET;
    for message in messages.iter().take(count) {
        let role = match message.role {
            Role::System => 1,
            Role::User => 2,
            Role::Assistant => 3,
            Role::Tool => 4,
        };
        tag(&mut hash, role);
        mix(&mut hash, &(message.content.len() as u64).to_le_bytes());
        for part in &message.content {
            match part {
                ContentPart::Text { text } => {
                    tag(&mut hash, 1);
                    hash_text(&mut hash, text);
                }
                ContentPart::Reasoning { text } => {
                    tag(&mut hash, 2);
                    hash_text(&mut hash, text);
                }
                ContentPart::SignedReasoning { text, signature } => {
                    tag(&mut hash, 3);
                    hash_text(&mut hash, text);
                    hash_text(&mut hash, signature);
                }
                ContentPart::RedactedReasoning { data } => {
                    tag(&mut hash, 4);
                    hash_text(&mut hash, data);
                }
                ContentPart::Image { source } => {
                    tag(&mut hash, 5);
                    match source {
                        ImageSource::Url { url } => {
                            tag(&mut hash, 1);
                            hash_text(&mut hash, url);
                        }
                        ImageSource::Base64 { media_type, data } => {
                            tag(&mut hash, 2);
                            hash_text(&mut hash, media_type);
                            hash_text(&mut hash, data);
                        }
                    }
                }
                ContentPart::ToolCall { call } => {
                    tag(&mut hash, 6);
                    hash_call(&mut hash, call);
                }
                ContentPart::ToolResult { result } => {
                    tag(&mut hash, 7);
                    hash_text(&mut hash, result.call_id.as_str());
                    hash_text(&mut hash, &result.content);
                    tag(&mut hash, u8::from(result.is_error));
                }
            }
        }
    }
    hash
}

fn hash_call(hash: &mut u64, call: &ToolCall) {
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    fn mix(hash: &mut u64, bytes: &[u8]) {
        for byte in bytes {
            *hash ^= u64::from(*byte);
            *hash = hash.wrapping_mul(PRIME);
        }
    }
    fn hash_text(hash: &mut u64, text: &str) {
        mix(hash, &(text.len() as u64).to_le_bytes());
        mix(hash, text.as_bytes());
    }
    fn hash_json(hash: &mut u64, value: &serde_json::Value) {
        match value {
            serde_json::Value::Null => mix(hash, &[0]),
            serde_json::Value::Bool(flag) => mix(hash, &[if *flag { 1 } else { 2 }]),
            serde_json::Value::Number(number) => {
                mix(hash, &[3]);
                mix(hash, number.to_string().as_bytes());
            }
            serde_json::Value::String(text) => {
                mix(hash, &[4]);
                hash_text(hash, text);
            }
            serde_json::Value::Array(items) => {
                mix(hash, &[5]);
                mix(hash, &(items.len() as u64).to_le_bytes());
                for item in items {
                    hash_json(hash, item);
                }
            }
            serde_json::Value::Object(map) => {
                mix(hash, &[6]);
                mix(hash, &(map.len() as u64).to_le_bytes());
                for (key, item) in map {
                    hash_text(hash, key);
                    hash_json(hash, item);
                }
            }
        }
    }
    hash_text(hash, call.id.as_str());
    hash_text(hash, &call.name);
    hash_json(hash, &call.arguments);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::Role;

    #[test]
    fn output_budget_is_bounded_by_remaining_room_not_a_fixed_reservation() {
        // 1M window, 100k input, 384k configured output, 4k safety, 1k minimum:
        // the remaining room (896k) exceeds the configured limit, so the full
        // configured completion capability is available.
        assert_eq!(
            effective_output_budget(1_000_000, 100_000, 384_000, 4_096, 1_024),
            Ok(384_000)
        );
        // Near the window the request gets only the room that is actually left.
        assert_eq!(
            effective_output_budget(1_000_000, 700_000, 384_000, 4_096, 1_024),
            Ok(295_904)
        );
        // A smaller configured/model limit still caps a roomy window.
        assert_eq!(
            effective_output_budget(1_000_000, 100_000, 32_000, 4_096, 1_024),
            Ok(32_000)
        );
    }

    #[test]
    fn output_budget_refuses_an_unusable_remainder_instead_of_clamping_to_one() {
        let shortfall = effective_output_budget(1_000_000, 996_000, 384_000, 4_096, 1_024)
            .expect_err("no meaningful completion room remains");
        assert_eq!(shortfall.remaining_after_safety, 0);
        assert_eq!(shortfall.minimum_output_tokens, 1_024);

        let shortfall = effective_output_budget(1_000_000, 995_500, 384_000, 4_096, 1_024)
            .expect_err("less than the minimum remains");
        assert_eq!(shortfall.remaining_after_safety, 404);
    }

    #[test]
    fn unknown_window_leaves_the_configured_limit_unchanged() {
        assert_eq!(
            effective_output_budget(0, 9_000_000, 384_000, 4_096, 1_024),
            Ok(384_000),
            "an unknown window is never assumed"
        );
    }

    #[test]
    fn zero_configured_limit_uses_the_remaining_room() {
        assert_eq!(
            effective_output_budget(100_000, 40_000, 0, 4_096, 1_024),
            Ok(55_904)
        );
    }

    fn user(text: &str) -> Message {
        Message::text(Role::User, text)
    }

    #[test]
    fn usage_anchor_scales_estimated_growth_by_measured_density() {
        let messages = vec![user("first request")];
        let anchor = ContextUsageAnchor::record(&messages, 1_000, 820).unwrap();
        // Provider measured 820 tokens where the estimator projected 1 000:
        // a 0.82 provider/estimator density. A new estimated 500-token message
        // adds ceil(500 * 820 / 1000) = 410 provider tokens, so 820 + 410.
        let mut next = messages.clone();
        next.push(user(&"x".repeat(2_000)));
        assert_eq!(anchor.estimate(&next, 1_500), Some(1_230));
        // The same request with no growth is the provider measurement itself.
        assert_eq!(anchor.estimate(&messages, 1_000), Some(820));
        // Derived requests reuse the measured density with the same ceiling.
        assert_eq!(anchor.scale_projection(500), 410);
        assert_eq!(anchor.scale_projection(1_000), 820);
    }

    #[test]
    fn a_two_to_one_estimator_overestimate_does_not_double_incremental_growth() {
        // Real shape: provider input 850k while the estimator projected 1.68M.
        // A new 120k estimator-space message is really ~61k provider tokens,
        // not 120k; the estimate must stay inside a 1M window.
        let messages = vec![user("anchored history")];
        let anchor = ContextUsageAnchor::record(&messages, 1_687_000, 850_000).unwrap();
        let estimate = anchor.estimate(&messages, 1_807_000).unwrap();
        assert_eq!(estimate, 850_000 + 60_463);
        assert!(estimate < 1_000_000, "{estimate}");
        // A derived summary briefing of 1.2M estimator tokens prices at ~605k.
        assert_eq!(anchor.scale_projection(1_200_000), 604_624);
    }

    #[test]
    fn usage_anchor_is_invalidated_by_shrink_edit_or_replacement() {
        let messages = vec![user("first request"), user("second")];
        let anchor = ContextUsageAnchor::record(&messages, 1_000, 820).unwrap();
        assert!(anchor.estimate(&messages[..1], 500).is_none(), "shrunk");
        let mut edited = messages.clone();
        edited[0] = user("different first request");
        assert!(anchor.estimate(&edited, 1_000).is_none(), "edited prefix");
        let compacted = vec![user("[Earlier context was compacted]"), user("second")];
        assert!(anchor.estimate(&compacted, 400).is_none(), "compaction");
    }

    #[test]
    fn zero_usage_or_zero_projection_never_fabricates_an_anchor() {
        let messages = vec![user("x")];
        assert!(ContextUsageAnchor::record(&messages, 1_000, 0).is_none());
        assert!(ContextUsageAnchor::record(&messages, 0, 1_000).is_none());
    }

    #[test]
    fn cached_input_is_part_of_the_measurement_not_added_again() {
        // The caller passes the provider's total prompt count; the anchor only
        // knows that number. This test documents the contract: the same total
        // (cached + uncached) is not double-counted.
        let messages = vec![user("cached prefix")];
        let anchor = ContextUsageAnchor::record(&messages, 1_000, 820).unwrap();
        assert_eq!(anchor.provider_input_tokens(), 820);
        assert_eq!(anchor.projected_tokens(), 1_000);
    }
}
