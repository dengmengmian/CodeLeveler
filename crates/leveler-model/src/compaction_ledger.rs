//! Durable, structured facts for one context-compaction attempt.
//!
//! The compaction notice (`Compacted { from, to }`) is a user-facing count
//! change. The ledger below is the operator/audit record: one typed fact per
//! actual attempt, carrying the trigger, the resolved budget facts, the
//! before/after estimates, and the summary call's measured usage when the
//! provider reported it. Estimated values are named `*_estimated`; provider
//! values are named `*_tokens`/`*_ms`/`*_micros` and stay `None` when the
//! provider reported nothing — an unknown value is never written as zero.

use serde::{Deserialize, Serialize};

use crate::context_accounting::FoldRequirement;
use crate::profile::ContextLimitSource;

/// What caused this compaction attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionTrigger {
    /// Over the quality boundary, below hard capacity.
    Soft,
    /// Over hard input capacity; a fold is mandatory before sending.
    HardRequired,
    /// Explicit `/compact` command.
    Manual,
    /// Older or unknown trigger.
    Unknown,
}

impl CompactionTrigger {
    pub fn from_fold(requirement: FoldRequirement) -> Self {
        match requirement {
            FoldRequirement::Soft => Self::Soft,
            FoldRequirement::HardRequired => Self::HardRequired,
            FoldRequirement::None => Self::Unknown,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Soft => "soft",
            Self::HardRequired => "hard_required",
            Self::Manual => "manual",
            Self::Unknown => "unknown",
        }
    }
}

/// Terminal state of one compaction attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionOutcome {
    /// Fold committed. `reclaimed_tokens_estimated` says whether it made
    /// progress; zero is recorded honestly rather than hidden.
    Committed,
    /// The briefing was not produced or rejected; the original active context
    /// was kept (soft path).
    SummaryFailedKept,
    /// The briefing failed on a hard-required fold; the mechanical fold
    /// committed without a model summary.
    SummaryFailedMechanical,
    /// No fold could be committed (hard-capacity gate, checkpoint refusal,
    /// etc.).
    Failed,
    /// Cancelled before a fold was committed.
    Cancelled,
    /// The attempt had nothing to fold / no request could be built.
    Skipped,
    /// Every strategy level was exhausted and the post-compaction working
    /// headroom contract was still not met. The ledger carries the structured
    /// headroom fields and `fallback_reason = "insufficient_headroom"`.
    InsufficientHeadroom,
}

/// Which compaction strategy level produced (or attempted) the fold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionStrategy {
    /// Older ledger rows or manual paths without strategy metadata.
    #[default]
    Unknown,
    /// Level 0/1: recoverable tool-result shrink in the retained tail plus
    /// bounded tail keep.
    TailKeep,
    /// Level 2: older retained batches moved into a turn-prefix summary.
    InTurnSplit,
    /// Level 3: whole-conversation summary plus typed reconstruction.
    TypedFullReplace,
}

impl CompactionStrategy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::TailKeep => "tail_keep",
            Self::InTurnSplit => "in_turn_split",
            Self::TypedFullReplace => "typed_full_replace",
        }
    }
}

/// What the `*_estimated` fields measure. Automatic folds estimate the full
/// projected request (control context + tools + messages); the manual `/compact`
/// path has only the transcript messages, so it must not be compared with the
/// projected numbers as if they shared a scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionEstimateScope {
    /// Full projected model request (control context + tool schemas + messages).
    #[default]
    ProjectedRequest,
    /// Transcript messages only (manual `/compact` path).
    MessageTranscript,
    Unknown,
}

/// One actual compaction attempt, durable in the engine event log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionLedger {
    /// Unique identity of this attempt.
    pub compaction_id: String,
    pub trigger: CompactionTrigger,
    pub outcome: CompactionOutcome,
    /// What the `*_estimated` fields measure.
    #[serde(default)]
    pub estimate_scope: CompactionEstimateScope,
    /// Model-step ordinal at the fold boundary, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_step: Option<u32>,
    /// Provider whose resolved profile produced the budget policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Model id whose resolved profile produced the budget policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Generation of the resolved configuration/registry this policy used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_generation: Option<u64>,
    /// Completion allowance resolved for the request at the fold boundary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_budget_tokens: Option<u64>,
    /// Short machine-readable note for a non-committed outcome (diagnostic).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Transcript watermark the folded active context covers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through_ordinal: Option<u64>,
    /// In-memory message count before the fold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub messages_before: Option<usize>,
    /// In-memory message count after the fold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub messages_after: Option<usize>,
    /// The last normal model request that preceded this attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triggering_request_id: Option<String>,
    /// The compaction briefing request, when one was sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_request_id: Option<String>,
    /// Model-declared window, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_window_tokens: Option<u64>,
    /// Model-declared reliable context, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reliable_context_tokens: Option<u64>,
    /// Whether the window/reliable values were declared or loader defaults.
    #[serde(default)]
    pub limits_source: ContextLimitSource,
    /// `window - safety_margin - min_output`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_capacity_tokens: Option<u64>,
    /// Hard input capacity, when a window is declared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hard_capacity_tokens: Option<u64>,
    /// Soft pressure threshold (`min(percent × capacity, quality)`).
    pub soft_threshold_tokens: u64,
    /// Post-fold low-water target (`non_foldable + summary_budget + tail_budget`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_water_tokens: Option<u64>,
    /// Estimated active context before the fold (the trigger estimate).
    pub before_tokens_estimated: u64,
    /// Estimated active context after the fold (projection space).
    pub after_tokens_estimated: u64,
    /// `before - after`, saturating.
    pub reclaimed_tokens_estimated: u64,
    /// Projected non-foldable base (control context + tools + anchor + system rows).
    pub non_foldable_tokens_estimated: u64,
    /// Estimated tokens of the summary breadcrumb row after the fold.
    pub summary_tokens_estimated: u64,
    /// Estimated tokens of the retained tail messages after the fold.
    pub retained_tail_tokens_estimated: u64,
    /// Estimated tokens of tool results in the post-fold active context.
    pub tool_results_tokens_estimated: u64,
    /// Provider-reported prompt tokens of the last normal request before the fold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_input_tokens_before: Option<u64>,
    /// Provider-reported usage of the compaction briefing call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_cached_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_reasoning_tokens: Option<u64>,
    /// Wall-clock latency of the compaction briefing round.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_latency_ms: Option<u64>,
    /// Priced cost of the compaction briefing round, when pricing is configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_cost_usd_micros: Option<u64>,
    /// Which staged strategy level produced the committed candidate.
    #[serde(default)]
    pub strategy: CompactionStrategy,
    /// Why a lower strategy level was skipped or abandoned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
    /// Data-driven working-headroom target (`required_working_headroom_tokens`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_working_headroom_tokens: Option<u64>,
    /// `soft_threshold - projected_after` when the committed context is below
    /// the threshold; zero when it is not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_compaction_headroom_tokens: Option<u64>,
    /// p75 of recent tool-result batch tokens used to derive the requirement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typical_tool_batch_tokens: Option<u64>,
    /// Median recent assistant output tokens used to derive the requirement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typical_output_tokens: Option<u64>,
    /// Whether `post_compaction_headroom_tokens >= required_working_headroom_tokens`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headroom_satisfied: Option<bool>,
    /// How many typical tool batches fit in the post-compaction headroom.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub covered_tool_batches: Option<u64>,
    /// Number of recoverable tool results shrunk by Level 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shrunk_results: Option<u32>,
}

impl CompactionLedger {
    /// Empty record for one attempt; callers fill the facts they have.
    pub fn new(trigger: CompactionTrigger, outcome: CompactionOutcome) -> Self {
        Self {
            compaction_id: leveler_core::new_uuid_string(),
            trigger,
            outcome,
            estimate_scope: CompactionEstimateScope::ProjectedRequest,
            model_step: None,
            provider: None,
            model: None,
            config_generation: None,
            output_budget_tokens: None,
            detail: None,
            through_ordinal: None,
            messages_before: None,
            messages_after: None,
            triggering_request_id: None,
            compaction_request_id: None,
            model_window_tokens: None,
            reliable_context_tokens: None,
            limits_source: ContextLimitSource::Declared,
            input_capacity_tokens: None,
            hard_capacity_tokens: None,
            soft_threshold_tokens: 0,
            low_water_tokens: None,
            before_tokens_estimated: 0,
            after_tokens_estimated: 0,
            reclaimed_tokens_estimated: 0,
            non_foldable_tokens_estimated: 0,
            summary_tokens_estimated: 0,
            retained_tail_tokens_estimated: 0,
            tool_results_tokens_estimated: 0,
            provider_input_tokens_before: None,
            compaction_input_tokens: None,
            compaction_output_tokens: None,
            compaction_cached_input_tokens: None,
            compaction_reasoning_tokens: None,
            compaction_latency_ms: None,
            compaction_cost_usd_micros: None,
            strategy: CompactionStrategy::Unknown,
            fallback_reason: None,
            required_working_headroom_tokens: None,
            post_compaction_headroom_tokens: None,
            typical_tool_batch_tokens: None,
            typical_output_tokens: None,
            headroom_satisfied: None,
            covered_tool_batches: None,
            shrunk_results: None,
        }
    }
}

#[cfg(test)]
mod r3_ledger_compat_tests {
    use super::*;

    #[test]
    fn older_ledger_rows_load_with_r3_defaults() {
        let json = r#"{
            "compaction_id": "old",
            "trigger": "soft",
            "outcome": "committed",
            "soft_threshold_tokens": 24576,
            "before_tokens_estimated": 30000,
            "after_tokens_estimated": 18000,
            "reclaimed_tokens_estimated": 12000,
            "non_foldable_tokens_estimated": 7000,
            "summary_tokens_estimated": 1800,
            "retained_tail_tokens_estimated": 6000,
            "tool_results_tokens_estimated": 5000
        }"#;
        let ledger: CompactionLedger = serde_json::from_str(json).unwrap();
        assert_eq!(ledger.strategy, CompactionStrategy::Unknown);
        assert_eq!(ledger.fallback_reason, None);
        assert_eq!(ledger.required_working_headroom_tokens, None);
        assert_eq!(ledger.shrunk_results, None);
        assert_eq!(ledger.outcome, CompactionOutcome::Committed);
    }

    #[test]
    fn r3_strategy_and_outcome_serialize_stably() {
        assert_eq!(
            serde_json::to_string(&CompactionStrategy::TypedFullReplace).unwrap(),
            "\"typed_full_replace\""
        );
        assert_eq!(
            serde_json::to_string(&CompactionOutcome::InsufficientHeadroom).unwrap(),
            "\"insufficient_headroom\""
        );
    }
}
