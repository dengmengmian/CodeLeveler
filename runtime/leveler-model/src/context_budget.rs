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

/// Which declared bound makes a request unaffordable.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputBudgetConstraint {
    /// The shared context window (input + completion + safety margin) leaves
    /// less than the smallest meaningful completion allowance.
    #[default]
    ContextWindow,
    /// The estimated input exceeds the provider's published maximum input
    /// token limit, whatever completion room the total window would leave.
    ProviderInputLimit,
}

/// The request has less completable room than [`MIN_EFFECTIVE_OUTPUT_TOKENS`],
/// or its input exceeds the provider's hard input limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputBudgetShortfall {
    /// Room left after subtracting the estimated input and the safety margin;
    /// zero when a provider input limit was exceeded.
    pub remaining_after_safety: u64,
    /// The minimum allowance this request needs.
    pub minimum_output_tokens: u32,
    /// Which bound refused the request.
    #[serde(default)]
    pub constraint: OutputBudgetConstraint,
    /// The bound that refused it, when one exists (context window or
    /// `max_input_tokens`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_tokens: Option<u32>,
}

/// The largest completion allowance one request may send.
///
/// `configured_output_limit` is the seat's configured/model/provider output
/// capability (already the minimum of those facts by the caller). With no
/// declared context window (`0`) there is nothing to share, so the configured
/// limit stands unchanged. Otherwise the room left after the estimated input
/// and the safety margin caps it.
///
/// This form does not know a provider's separate input cap; use
/// [`effective_output_budget_with_input_limit`] when the route declares one.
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
            constraint: OutputBudgetConstraint::ContextWindow,
            limit_tokens: Some(context_window),
        });
    }
    let capped = if configured_output_limit == 0 {
        remaining
    } else {
        remaining.min(u64::from(configured_output_limit))
    };
    Ok(capped.min(u64::from(u32::MAX)) as u32)
}

/// The largest completion allowance when the route also declares a provider
/// hard input limit (`max_input_tokens`).
///
/// Two independent vendor constraints must hold, and neither is derived from
/// the other:
///
/// * estimated input ≤ `max_input_tokens` (when the provider publishes it);
/// * estimated input + requested completion + safety margin ≤ `context_window`.
///
/// `max_output_tokens` is never subtracted from the input capacity and never
/// double-counted: the completion allowance is simply capped by the room that
/// remains, exactly as in [`effective_output_budget`].
pub fn effective_output_budget_with_input_limit(
    context_window: u32,
    max_input_tokens: Option<u32>,
    estimated_input_tokens: u64,
    configured_output_limit: u32,
    safety_margin_tokens: u32,
    min_output_tokens: u32,
) -> Result<u32, OutputBudgetShortfall> {
    if let Some(input_limit) = max_input_tokens.filter(|limit| *limit > 0)
        && estimated_input_tokens > u64::from(input_limit)
    {
        return Err(OutputBudgetShortfall {
            remaining_after_safety: 0,
            minimum_output_tokens: min_output_tokens,
            constraint: OutputBudgetConstraint::ProviderInputLimit,
            limit_tokens: Some(input_limit),
        });
    }
    effective_output_budget(
        context_window,
        estimated_input_tokens,
        configured_output_limit,
        safety_margin_tokens,
        min_output_tokens,
    )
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

/// First-line prefix of the host-rebuilt deterministic execution-facts row.
///
/// The row is re-derived from durable owners on every request (progress
/// counters, plan state, verification runs), so its bytes change between
/// turns without changing the conversation prefix around it. It is harness
/// metadata, not history: the provider usage anchor must look through it.
pub const RETAINED_EXECUTION_FACTS_PREFIX: &str = "## Retained execution facts";

/// Whether `message` is the host-rebuilt deterministic facts row rather than
/// conversation content (a user message quoting the marker is not this row).
fn is_rebuilt_facts_row(message: &Message) -> bool {
    message.role == Role::System
        && message
            .text_content()
            .starts_with(RETAINED_EXECUTION_FACTS_PREFIX)
}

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
        let (count, hash) = anchor_message_prefix(messages);
        Self::from_counts(count, hash, projected_tokens, provider_input_tokens)
    }

    /// How much the provider counted above the estimator on the anchored
    /// request. Zero when the estimator already counted at least as much; a
    /// provider that reports fewer prompt tokens is not evidence the estimator
    /// is too high (cache accounting differs by route), so this never goes
    /// negative.
    ///
    /// This is a measurement of that request, not a universal constant: the
    /// gap mixes the fixed request overhead with the tokenization density of
    /// the anchored content. Callers may use it as a conservative provider-
    /// scale correction while the same fixed prefix is in play; a prefix that
    /// was rewritten by a context operation invalidates the anchor itself.
    pub fn measured_gap(&self) -> u64 {
        self.provider_input_tokens
            .saturating_sub(self.projected_tokens)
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
        let conversation_count = messages
            .iter()
            .filter(|message| !is_rebuilt_facts_row(message))
            .count();
        if conversation_count < self.message_count {
            return None;
        }
        if anchor_prefix_hash(messages, self.message_count) != self.prefix_hash {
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

/// The provider-visible conversation prefix identity for the usage anchor:
/// the count and hash of messages with host-rebuilt execution-facts rows
/// excluded. Those rows are deterministic projections whose content changes
/// every turn without changing what the surrounding history measured.
pub fn anchor_message_prefix(messages: &[Message]) -> (usize, u64) {
    let mut hash = 0xcbf2_9ce4_8422_2325;
    let mut count = 0;
    for message in messages {
        if is_rebuilt_facts_row(message) {
            continue;
        }
        hash_message(&mut hash, message);
        count += 1;
    }
    (count, hash)
}

fn anchor_prefix_hash(messages: &[Message], count: usize) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325;
    let mut hashed = 0;
    for message in messages {
        if hashed >= count {
            break;
        }
        if is_rebuilt_facts_row(message) {
            continue;
        }
        hash_message(&mut hash, message);
        hashed += 1;
    }
    hash
}

/// Hash of the first `count` messages' provider-visible shape (role + content
/// bytes). Host-only metadata (`origin`, `route`) is deliberately excluded:
/// changing it does not change what the provider sees as the conversation
/// prefix. FNV-1a is used for a cheap, deterministic, dependency-free identity.
pub fn message_prefix_hash(messages: &[Message], count: usize) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325;
    for message in messages.iter().take(count) {
        hash_message(&mut hash, message);
    }
    hash
}

fn hash_message(hash: &mut u64, message: &Message) {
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
    let role = match message.role {
        Role::System => 1,
        Role::User => 2,
        Role::Assistant => 3,
        Role::Tool => 4,
    };
    tag(hash, role);
    mix(hash, &(message.content.len() as u64).to_le_bytes());
    for part in &message.content {
        match part {
            ContentPart::Text { text } => {
                tag(hash, 1);
                hash_text(hash, text);
            }
            ContentPart::Reasoning { text } => {
                tag(hash, 2);
                hash_text(hash, text);
            }
            ContentPart::SignedReasoning { text, signature } => {
                tag(hash, 3);
                hash_text(hash, text);
                hash_text(hash, signature);
            }
            ContentPart::RedactedReasoning { data } => {
                tag(hash, 4);
                hash_text(hash, data);
            }
            ContentPart::Image { source } => {
                tag(hash, 5);
                match source {
                    ImageSource::Url { url } => {
                        tag(hash, 1);
                        hash_text(hash, url);
                    }
                    ImageSource::Base64 { media_type, data } => {
                        tag(hash, 2);
                        hash_text(hash, media_type);
                        hash_text(hash, data);
                    }
                }
            }
            ContentPart::ToolCall { call } => {
                tag(hash, 6);
                hash_call(hash, call);
            }
            ContentPart::ToolResult { result } => {
                tag(hash, 7);
                hash_text(hash, result.call_id.as_str());
                hash_text(hash, &result.content);
                tag(hash, u8::from(result.is_error));
            }
        }
    }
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

    #[test]
    fn provider_input_limit_is_enforced_without_double_deducting_the_output_limit() {
        // OpenAI GPT-6: 1,050,000 total window, 922,000 max input, 128,000 max
        // output. Input exactly at the provider limit is legal; the remaining
        // room after the safety margin is the output allowance.
        assert_eq!(
            effective_output_budget_with_input_limit(
                1_050_000,
                Some(922_000),
                922_000,
                128_000,
                4_096,
                1_024
            ),
            Ok(123_904),
            "input at the hard limit must not deduct max_output_tokens again"
        );
        // One token over the provider input limit is a hard refusal even
        // though the total window still has ample room.
        let shortfall = effective_output_budget_with_input_limit(
            1_050_000,
            Some(922_000),
            922_001,
            128_000,
            4_096,
            1_024,
        )
        .expect_err("input over the provider limit must fail");
        assert_eq!(
            shortfall.constraint,
            OutputBudgetConstraint::ProviderInputLimit
        );
        assert_eq!(shortfall.limit_tokens, Some(922_000));

        // Input + output jointly reaching the total window: the output budget
        // is exactly the room left after the safety margin.
        assert_eq!(
            effective_output_budget_with_input_limit(
                100_000,
                Some(90_000),
                60_000,
                64_000,
                4_096,
                1_024
            ),
            Ok(35_904)
        );
        let window_shortfall = effective_output_budget_with_input_limit(
            1_050_000,
            Some(922_000),
            921_000,
            128_000,
            4_096,
            126_000,
        )
        .expect_err("no completion room remains after margin and minimum");
        assert_eq!(
            window_shortfall.constraint,
            OutputBudgetConstraint::ContextWindow
        );
    }

    #[test]
    fn an_undeclared_input_limit_keeps_the_context_window_rule() {
        assert_eq!(
            effective_output_budget_with_input_limit(
                1_000_000, None, 700_000, 384_000, 4_096, 1_024
            ),
            Ok(295_904)
        );
    }

    #[test]
    fn a_provider_input_limit_also_applies_when_the_total_window_is_unknown() {
        assert_eq!(
            effective_output_budget_with_input_limit(0, Some(10_000), 10_000, 4_000, 4_096, 1_024),
            Ok(4_000)
        );
        assert_eq!(
            effective_output_budget_with_input_limit(0, Some(10_000), 10_001, 4_000, 4_096, 1_024)
                .unwrap_err()
                .constraint,
            OutputBudgetConstraint::ProviderInputLimit
        );
    }

    #[test]
    fn a_user_conflict_where_input_limit_exceeds_the_window_still_respects_the_window() {
        // The catalog refuses a preset with max_input > context_window; a user
        // override that shrinks the window below the provider input limit is
        // handled at runtime by the tighter of the two bounds.
        let policy_window = effective_output_budget_with_input_limit(
            32_768,
            Some(922_000),
            30_000,
            8_192,
            1_024,
            1_024,
        );
        assert_eq!(policy_window, Ok(1_744));
        let shortfall = effective_output_budget_with_input_limit(
            32_768,
            Some(922_000),
            32_000,
            8_192,
            1_024,
            1_024,
        )
        .unwrap_err();
        assert_eq!(shortfall.constraint, OutputBudgetConstraint::ContextWindow);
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
    fn a_rebuilt_retained_facts_row_does_not_break_the_provider_anchor() {
        // After a compaction fold the transcript carries the host-rebuilt
        // `## Retained execution facts` row. Its progress counters change every
        // turn; that deterministic control row must not invalidate the
        // provider measurement anchored to the surrounding conversation prefix.
        let system = Message::text(Role::System, "system prompt");
        let first = user("the user's first request");
        let summary = Message::text(Role::User, "[Earlier context was compacted]");
        let facts_v1 = Message::text(
            Role::System,
            "## Retained execution facts (deterministic, not the model summary)\nExecution so far: model_steps=3",
        );
        let tail = user("retained tail");
        let mut anchored_messages = vec![
            system.clone(),
            first.clone(),
            summary.clone(),
            facts_v1,
            tail.clone(),
        ];
        let anchor = ContextUsageAnchor::record(&anchored_messages, 1_000, 820).unwrap();

        let facts_v2 = Message::text(
            Role::System,
            "## Retained execution facts (deterministic, not the model summary)\nExecution so far: model_steps=4",
        );
        anchored_messages[3] = facts_v2;
        anchored_messages.push(Message::text(Role::Assistant, "ok"));
        anchored_messages.push(user("next question"));
        assert_eq!(
            anchor.estimate(&anchored_messages, 1_500),
            Some(1_230),
            "a rebuilt facts row must not drop the provider anchor"
        );

        // A real edit to the conversation prefix still invalidates it.
        let mut edited = anchored_messages.clone();
        edited[1] = user("different first request");
        assert!(anchor.estimate(&edited, 1_500).is_none(), "edited prefix");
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
