//! Deterministic execution-policy resolution — the ONE place that decides how
//! hard to drive a model for a given turn.
//!
//! Replaces the retired weak/medium/strong `ModelPolicy` tiers. Inputs are
//! model facts (`ModelProfile`), the executor's seat (`ExecutionRole`), the
//! turn's own limits (`TurnProfile`), and always-on safety rails. Resolution
//! is pure and deterministic: min-composition for concurrency, a precedence
//! chain for reasoning effort, and no runtime auto-tuning in v1.

use leveler_model::{ModelProfile, ReasoningEffort, ReasoningRetention, ThinkingLevel};

use crate::coding::factory::TurnProfile;

/// Local read-only tool batch width for main/explorer seats. This is a *local
/// executor* resource guard over calls the model already emitted — the model's
/// wire-level parallel-tool-call capability does not cap it (see plan doc §3:
/// profile `max_parallel_tool_calls` is a conservative placeholder today, and
/// folding it in would silently drop 4 → 1).
const DEFAULT_PARALLEL_TOOLS: usize = 4;
/// Per-step distinct-modified-files budget. `0` is unlimited, and that is the
/// default: a patch touching many files is a wide refactor, not evidence that
/// the model needs supervising. Only an explicit caller budget bounds it.
const DEFAULT_FILES_PER_STEP: usize = 0;

/// Which seat the executor occupies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionRole {
    /// Top-level turn (Goal/Chat/Node).
    Main,
    /// Delegated agent without a narrower explorer/worker specialization.
    Default,
    /// Read-only investigation sub-agent.
    Explorer,
    /// Writing sub-agent pinned to owned files.
    Worker,
    /// Independent read-only reviewer of work the main agent already did.
    ///
    /// R007b N7: `REQUIRED_REVIEWER` existed only as a supervisor label — the
    /// harness had never heard of it, so R008 and R009 were both designated
    /// and both ignored it. A reviewer has to be a seat the product knows
    /// about before any of it can be measured.
    Reviewer,
}

/// Whether the harness launches an independent reviewer at closure.
///
/// Explicit only: the user, the eval, or the caller says so. The runtime
/// never infers from file names or diff size that a change "needs" a second
/// model — that is a judgement about the work, not a mechanical fact.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IndependentReviewPolicy {
    #[default]
    Off,
    /// Launch a read-only reviewer child over every product mutation.
    Required,
}

/// When the post-edit action-throughput guidance is visible to the model.
///
/// The experiment holds pre-edit behavior fixed by keeping the guidance out of
/// the transcript until the runtime has mechanically confirmed the drive's
/// first effective mutation. `Always` reproduces the previous experiment's
/// arm (guidance in the system prompt from round 1) and exists for debugging
/// only — it is never a formal A/B arm.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PostEditThroughputMode {
    /// Production: the guidance is never present.
    #[default]
    Off,
    /// Inject the guidance once the first effective mutation of this drive is
    /// committed (the post-edit-only experiment arm).
    PostEdit,
    /// The guidance is in the system prompt from the first round.
    Always,
}

/// eval-only injection seam for single-variable ablation. Production assembly
/// never constructs one; every `None` inherits the resolved default. The
/// executor's progress-guard rail (`repeated_read_guard`, kept under that name
/// because existing experiment configs use it) can ONLY be switched off
/// through here — that is deliberate: measuring a rail's value is an
/// experiment, not a configuration.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExecutionOverrides {
    pub max_parallel_tools: Option<usize>,
    pub max_files_per_step: Option<usize>,
    pub reasoning_effort: Option<ReasoningEffort>,
    /// Reasoning effort for the top-level seat only; delegated seats keep
    /// `reasoning_effort` / the model default. MA4-C parent-budget ablation.
    pub main_reasoning_effort: Option<ReasoningEffort>,
    /// The Thinking Level the user chose, in CodeLeveler's own vocabulary, or
    /// `None` for `auto`.
    ///
    /// `auto` is not a level: it means no override at all, so the provider's own
    /// reasoning behaviour applies to the main seat. That is why nothing below
    /// falls back to the profile's declared `default_effort` when this is `None`
    /// — that value is the harness's own default for the calls it makes by
    /// itself, and letting it answer for `auto` would have CodeLeveler silently
    /// choosing `max` while the user was told `auto`.
    pub main_thinking: Option<ThinkingLevel>,
    pub max_tool_output_bytes: Option<usize>,
    /// Measurement knob: persist the model context after every round
    /// (`ContextSnapshot`), not only when it diverges from the transcript.
    /// Context-cost attribution reads those rows; production never sets it.
    pub context_trace: Option<bool>,
    /// Experiment knob: add the generic independent-observation batching
    /// guidance to the system prompt. `None` (production) leaves the prompt
    /// byte-identical to today; the eval seam may turn it on to measure whether
    /// the model uses the parallel read-only batch it already has.
    pub investigation_batching: Option<bool>,
    /// Experiment knob: when the generic post-edit action-throughput guidance
    /// becomes visible. `None` (production) leaves the prompt byte-identical;
    /// the eval seam turns on exactly this one variable.
    pub post_edit_action_throughput: Option<PostEditThroughputMode>,
    /// Experiment knob: how much historical assistant reasoning is re-sent to
    /// the provider. `None` (production) means [`ReasoningRetention::All`],
    /// byte-identical to the pre-experiment behaviour. The eval seam turns on
    /// exactly this one variable; the durable transcript is never changed.
    pub reasoning_retention: Option<ReasoningRetention>,
    /// Harness context policy: extra pressure headroom beyond the completion
    /// reservation. `None` means none declared — there is no measured extra
    /// margin to claim, so nothing is invented.
    pub context_headroom_tokens: Option<u32>,
    /// Harness context policy: the SOFT compaction percent of the effective
    /// INPUT capacity. `None` → [`DEFAULT_CONTEXT_SOFT_PERCENT`]. This is the
    /// one seam through which an operator, a model entry or the eval harness
    /// can move the soft threshold; no provider ever computes it.
    pub context_soft_percent: Option<u8>,
}

/// The product default soft threshold, as a percent of the effective input
/// capacity.
///
/// Percentage-of-effective-input rather than a fixed token count: the SAME
/// number serves a 32K and a 1M window route, so no model needs its own
/// threshold and no provider computes one. The completion is reserved first
/// (`context_window − output_reservation − headroom`), which is what makes the
/// share model-agnostic; see [`ResolvedContextPolicy::resolve`].
///
/// `100` would mean "fold only at the hard bound" — the pre-percentage
/// behaviour — so the knob keeps that reachable without a code path.
///
/// `95` is the current evidence-backed default: real-model pressure testing
/// showed earlier soft folding added summary overhead, prefix-cache disruption
/// and repeated exploration without improving task correctness. The hard
/// capacity stays an independent upper bound and always takes precedence.
pub const DEFAULT_CONTEXT_SOFT_PERCENT: u8 = 95;

/// Reject a soft percentage that cannot describe a threshold.
///
/// A percent is a policy knob, so this is a config-time FACT check: below 1
/// there is no threshold (every request folds), and above 100 would claim a
/// soft bound past the hard capacity that the classifier still honours, which
/// is a misdeclaration rather than a preference.
pub fn validate_context_soft_percent(value: u8) -> Result<u8, String> {
    if !(1..=100).contains(&value) {
        return Err(format!(
            "context soft percent ({value}) must be between 1 and 100; it is a share of the \
             effective input capacity, and 100 means 'fold only at the hard bound'"
        ));
    }
    Ok(value)
}

/// The harness's context policy for one executor seat: how much of a model's
/// declared capacity to spend, and what to reserve.
///
/// Ownership: [`leveler_model::ModelLimits`] declares FACTS (window, completion
/// capability, quality boundary). This type decides how the harness USES them —
/// the completion reservation, the safety headroom, the pressure threshold, the
/// retention budget. None of those belong on a model profile, because they are
/// not facts about the model; two harnesses may spend the same model's window
/// differently. The split is also why a "headroom" constant is not invented:
/// `headroom: 0` means exactly "no measured extra margin beyond the completion".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedContextPolicy {
    /// The model's declared window (exact fact); `0` = unknown.
    pub context_window: u32,
    /// The quality boundary (where recall is expected to degrade); `0` = not
    /// declared, in which case only capacity bounds the threshold.
    pub quality_boundary: u32,
    /// The largest completion budget a request on this seat may ask for: the
    /// configured/model cap, bounded by the model's declared output capability.
    /// It is NOT deducted from the input capacity; each request receives
    /// `min(output_limit, window - estimated_input - safety_margin)` through
    /// [`Self::effective_output_budget`].
    pub output_limit: u32,
    /// Safety margin held back from the window for estimator/wire error and
    /// per-message framing. Includes any configured extra headroom.
    pub safety_margin: u32,
    /// Smallest completion budget that can still produce a meaningful answer.
    /// A request that cannot fund it must fold, recover or fail explicitly.
    pub min_output_tokens: u32,
    /// The SOFT pressure threshold: `min(percentage × input_capacity, quality_boundary)`
    /// where `input_capacity = window - safety_margin - min_output_tokens` and
    /// the percentage is [`Self::soft_percent`]. Strictly below the effective
    /// input capacity whenever that capacity exists. `0` = folding disabled (no
    /// window declared).
    pub pressure_threshold: u32,
    /// The share of the effective input capacity the soft threshold takes.
    /// Resolved once here so every caller and the accounting read one number.
    pub soft_percent: u8,
    /// How much recent history stays verbatim across a fold.
    pub retention: ContextRetentionPolicy,
    /// Provenance of the model's declared context limits (declared vs loader
    /// default assumption). Carried into the compaction ledger so an operator
    /// can tell a declared window from an assumption.
    pub limits_source: leveler_model::ContextLimitSource,
    /// The provider's published hard input limit, when it declares one. A
    /// separate vendor constraint from `context_window`: input must fit inside
    /// BOTH, and the output allowance is merely the room left in the total
    /// window (never a fixed deduction here). `None` means the provider does
    /// not publish a separate input cap.
    pub max_input_tokens: Option<u32>,
}

/// The recent-history budget a fold keeps verbatim.
///
/// Deliberately its own concept rather than "half the threshold": the two
/// answer different questions ("when do I fold?" vs "what do I keep?") and
/// must be tunable apart. The values are UNCHANGED from the pre-policy
/// behaviour, which is why they carry no claim of being measured — see the
/// report's `REQUIRES EXPERIMENT` list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextRetentionPolicy {
    /// Tail bound in messages (the count half of the pair).
    pub keep_recent_messages: usize,
    /// Tail bound in estimated tokens (the budget half).
    pub keep_recent_tokens: u64,
}

impl ContextRetentionPolicy {
    /// The production retention: the working set is bounded by BOTH a message
    /// count and a token budget, because a single huge tool output inside the
    /// newest messages defeats a count-only bound.
    fn from_threshold(pressure_threshold: u32) -> Self {
        Self {
            keep_recent_messages: leveler_context::COMPACT_KEEP_RECENT,
            keep_recent_tokens: u64::from(pressure_threshold) / RETENTION_TAIL_DIVISOR,
        }
    }
}

/// Fraction of the pressure threshold retained verbatim. Pre-existing value,
/// kept for behavioural compatibility; changing it is an experiment, not a
/// refactor.
const RETENTION_TAIL_DIVISOR: u64 = 2;

/// Fixed per-result allowance for role framing and JSON envelope the
/// estimator deliberately does not price. Matches the executor's existing
/// tool-result budget arithmetic so both layers share one fact.
pub(crate) const TOOL_RESULT_FRAMING_ALLOWANCE: u64 = 256;

/// Soft-pressure tool-result floor. The soft threshold is a growth target, not
/// a truncation line: chopping every result into a minimum-size slice turns
/// one read into a page storm (more rounds, more requests, more tokens). While
/// the request is below the soft threshold the batch shares the remaining room,
/// but never below this per-result floor (or the configured static cap when it
/// is smaller). A result that still does not fit is paged/externalized by the
/// tool's own recoverable mechanism, not silently dropped.
const TOOL_RESULT_SOFT_FLOOR_BYTES: usize = 20 * 1024;

impl Default for ResolvedContextPolicy {
    fn default() -> Self {
        Self {
            context_window: 0,
            quality_boundary: 0,
            output_limit: 0,
            safety_margin: leveler_model::DEFAULT_CONTEXT_SAFETY_MARGIN_TOKENS,
            min_output_tokens: leveler_model::MIN_EFFECTIVE_OUTPUT_TOKENS,
            pressure_threshold: 0,
            soft_percent: DEFAULT_CONTEXT_SOFT_PERCENT,
            retention: ContextRetentionPolicy::from_threshold(0),
            limits_source: leveler_model::ContextLimitSource::Declared,
            max_input_tokens: None,
        }
    }
}

impl ResolvedContextPolicy {
    /// Derive the harness policy from a model's declared facts.
    ///
    /// `output_limit` is the completion capability this seat may request (the
    /// caller passes the configured cap, bounded here by the model's declared
    /// `max_output_tokens`). It is a per-request ceiling on output, not a
    /// reservation subtracted from every input. `headroom` is extra safety
    /// margin configured on top of the product safety margin.
    pub fn resolve(
        limits: &leveler_model::ModelLimits,
        output_limit: u32,
        headroom: u32,
        soft_percent: u8,
    ) -> Self {
        let window = limits.context_window;
        let output_limit = match (output_limit, limits.max_output_tokens) {
            (0, model) => model,
            (configured, 0) => configured,
            (configured, model) => configured.min(model),
        };
        let safety_margin =
            leveler_model::DEFAULT_CONTEXT_SAFETY_MARGIN_TOKENS.saturating_add(headroom);
        let min_output_tokens = leveler_model::MIN_EFFECTIVE_OUTPUT_TOKENS;
        let max_input_tokens = limits.max_input_tokens.filter(|limit| *limit > 0);
        // A percent is a policy knob, so a caller that hands over a nonsensical
        // one is clamped to the meaningful range rather than allowed to invent
        // a threshold past the hard capacity. Config loaders validate and name
        // the file (`validate_context_soft_percent`); this is the last line of
        // defence for values that arrive from anywhere else.
        let soft_percent = soft_percent.clamp(1, 100);
        if window == 0 {
            // No declared window: there is nothing to bound, and `0` keeps its
            // established meaning of "folding disabled" rather than inventing
            // a threshold. A percentage of an unknown capacity is not a number.
            return Self {
                context_window: 0,
                quality_boundary: limits.reliable_context,
                output_limit,
                safety_margin,
                min_output_tokens,
                pressure_threshold: 0,
                soft_percent,
                retention: ContextRetentionPolicy::from_threshold(0),
                limits_source: limits.limits_source,
                max_input_tokens,
            };
        }
        // The EFFECTIVE INPUT CAPACITY is the window less the safety margin and
        // the minimum completion allowance. The model's maximum output
        // capability is NOT subtracted: each request gets only what its own
        // projected input leaves, through `effective_output_budget`.
        let window_capacity = window
            .saturating_sub(safety_margin)
            .saturating_sub(min_output_tokens);
        // The effective input capacity is bounded by BOTH vendor constraints:
        // the shared window's usable room and the published hard input limit.
        // `max_output_tokens` is never deducted here: each request receives
        // only the room its own input leaves (`effective_output_budget`).
        let capacity = match max_input_tokens {
            Some(input_limit) => window_capacity.min(input_limit),
            None => window_capacity,
        };
        // The quality boundary: where recall is expected to degrade. With no
        // declaration the percentage below is the only bound — and when the
        // safety margin and minimum output leave no capacity, the window itself
        // is the bound.
        let quality = if limits.reliable_context == 0 {
            if capacity > 0 { capacity } else { window }
        } else {
            limits.reliable_context
        };
        // A percentage of the effective input capacity, in u64 so a 4 GiB-class
        // window times 100 cannot overflow; the result is bounded by the
        // capacity it came from. `min` with the declared quality boundary keeps
        // a model whose measured recall degrades earlier folding earlier than
        // the share would — the share never RAISES an existing boundary.
        let percentage = (u64::from(capacity) * u64::from(soft_percent) / 100) as u32;
        let pressure_threshold = if capacity > 0 {
            percentage.min(quality).max(1)
        } else {
            // No input capacity can be derived from this window. A hard bound
            // of zero would mark every request over capacity and force a fold
            // that can never fit, so folding runs on the declared quality
            // boundary alone. Config validation refuses such a profile where
            // it is written; this is the runtime reading of an already-
            // persisted one.
            quality.max(1)
        };
        Self {
            context_window: window,
            quality_boundary: limits.reliable_context,
            output_limit,
            safety_margin,
            min_output_tokens,
            pressure_threshold,
            soft_percent,
            retention: ContextRetentionPolicy::from_threshold(pressure_threshold),
            limits_source: limits.limits_source,
            max_input_tokens,
        }
    }

    /// Whether folding is enabled at all.
    pub fn folding_enabled(&self) -> bool {
        self.pressure_threshold > 0
    }

    /// The verbatim tail budget a fold should keep, derived from the ONE
    /// projected accounting.
    ///
    /// `measure_base` projects a slice of messages the same way the request
    /// will be sent (control context + tool schemas + history), so the
    /// non-foldable cost is the real projected cost, never a `first
    /// input_tokens` guess. Returns `(Some(budget) | None, non_foldable)`;
    /// `None` means a fold cannot relieve pressure (see
    /// [`leveler_context::retention_tail_budget`]).
    pub(crate) fn retention_budget_from_projection(
        &self,
        messages: &[leveler_model::Message],
        measure_base: impl Fn(&[leveler_model::Message]) -> u64,
    ) -> (Option<u64>, u64) {
        if !self.folding_enabled() {
            return (None, 0);
        }
        // Non-foldable = the task anchor head plus every system message (scoped
        // rules are carried across a fold), projected with the same tools and
        // control context the request carries.
        let head_end = messages
            .iter()
            .position(|m| m.role == leveler_model::Role::User)
            .map(|index| index + 1)
            .unwrap_or(0);
        let base: Vec<leveler_model::Message> = messages
            .iter()
            .enumerate()
            .filter(|(index, m)| *index < head_end || m.role == leveler_model::Role::System)
            .map(|(_, m)| m.clone())
            .collect();
        let non_foldable = measure_base(&base);
        let budget = leveler_context::retention_tail_budget(
            u64::from(self.pressure_threshold),
            non_foldable,
            leveler_context::COMPACTION_SUMMARY_BUDGET_TOKENS,
        );
        (budget, non_foldable)
    }

    /// The largest projected input this harness will legally SEND: the window
    /// less the safety margin and the minimum completion allowance.
    ///
    /// This is the SECOND bound, and it answers a different question than
    /// [`Self::pressure_threshold`]. The threshold is where recall is expected
    /// to degrade — folding there is a quality choice that may be abandoned.
    /// The capacity is where the request can no longer be sent at all — folding
    /// there is required to make the next request legal. When the model
    /// declares a quality boundary below its usable window the two differ, and
    /// the gap between them is exactly the room a failed fold may continue in.
    ///
    /// `None` when no window is declared, or when the safety margin and
    /// minimum output leave no input room: with no hard limit there is no
    /// request compaction is obliged to make legal, so nothing here may claim
    /// one. A zero would be such a claim and would abort every task, so it is
    /// never returned.
    pub fn hard_capacity(&self) -> Option<u64> {
        let window_capacity = self
            .context_window
            .saturating_sub(self.safety_margin)
            .saturating_sub(self.min_output_tokens);
        let bound = if self.context_window > 0 && window_capacity > 0 {
            Some(u64::from(window_capacity))
        } else {
            None
        };
        let input_bound = self.max_input_tokens.map(u64::from);
        match (bound, input_bound) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    /// Input room left between the soft trigger and the hard capacity — the
    /// emergency reserve a failed soft fold may continue in before the next
    /// request is illegal. Independent of the model's output capability.
    pub fn compaction_reserve(&self) -> u64 {
        self.hard_capacity()
            .map(|capacity| capacity.saturating_sub(u64::from(self.pressure_threshold)))
            .unwrap_or(0)
    }

    /// Per-result byte budget for one tool batch of `calls` calls, derived from
    /// the SAME projected base the fold decision uses.
    ///
    /// While the request is below the soft threshold, the batch shares the
    /// remaining room up to it: a single read/grep must not spend the whole
    /// headroom and force a fold next round. Once the request is already at or
    /// over the soft threshold, a fold is due before the next request can be
    /// sent, so further truncation buys no headroom — the hard capacity is the
    /// only bound in that state. The static per-model ceiling still caps every
    /// result, and the floor keeps a useful diagnostic/preview marker.
    pub fn tool_result_budget_bytes(
        &self,
        base_tokens: u64,
        calls: usize,
        static_budget: usize,
    ) -> usize {
        if calls == 0 || !self.folding_enabled() {
            return static_budget;
        }
        let Some(capacity) = self.hard_capacity() else {
            return static_budget;
        };
        let soft = u64::from(self.pressure_threshold);
        let target = if base_tokens <= soft { soft } else { capacity };
        let share = target.saturating_sub(base_tokens) / calls as u64;
        let bytes = share
            .saturating_sub(TOOL_RESULT_FRAMING_ALLOWANCE)
            .saturating_mul(5)
            / 2;
        // The soft floor only protects against a paging storm below the
        // pressure target. It must never authorize a result larger than the
        // room left below HARD capacity: near the hard bound the request is
        // already unsafe to send, and a floor-sized result would make it
        // illegal instead of letting the fold/capacity gate act.
        let hard_share = capacity.saturating_sub(base_tokens) / calls as u64;
        let hard_bytes = hard_share
            .saturating_sub(TOOL_RESULT_FRAMING_ALLOWANCE)
            .saturating_mul(5)
            / 2;
        let soft_floor = static_budget
            .min(TOOL_RESULT_SOFT_FLOOR_BYTES)
            .max(leveler_tools::registry::MIN_TOOL_OUTPUT.min(static_budget));
        let floor = soft_floor.min(usize::try_from(hard_bytes).unwrap_or(usize::MAX));
        usize::try_from(bytes)
            .unwrap_or(usize::MAX)
            .clamp(floor, static_budget)
    }

    /// The completion allowance THIS request may ask for, from its estimated
    /// input. See [`leveler_model::effective_output_budget`].
    pub fn effective_output_budget(
        &self,
        estimated_input_tokens: u64,
    ) -> Result<u32, leveler_model::OutputBudgetShortfall> {
        leveler_model::effective_output_budget_with_input_limit(
            self.context_window,
            self.max_input_tokens,
            estimated_input_tokens,
            self.output_limit,
            self.safety_margin,
            self.min_output_tokens,
        )
    }
}

/// The fully resolved execution configuration for one executor. For the
/// numeric budget fields `0` means unlimited, matching executor semantics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedExecutionPolicy {
    pub max_output_tokens: u32,
    /// How the harness spends this model's declared capacity: window, quality
    /// boundary, completion reservation, headroom, fold threshold and the
    /// retention budget, resolved once here.
    pub context_policy: ResolvedContextPolicy,
    /// This route's resolved reasoning-replay contract, passed to the kernel so
    /// the projection it applies is the same one the adapter encodes.
    pub reasoning_replay: leveler_model::ReasoningReplayContract,
    pub max_parallel_tools: usize,
    pub max_files_per_step: usize,
    pub reasoning_effort: Option<ReasoningEffort>,
    /// Ask the provider to turn reasoning off for this seat's requests. The
    /// user's `off` level, and nothing else: a level cannot express it, and a
    /// route that declares no word for it never receives it.
    pub thinking_disabled: bool,
    /// Byte budget for a single tool result (the central output cap).
    pub max_tool_output_bytes: usize,
    /// Persist the model context every round (eval measurement seam).
    pub context_trace: bool,
    /// The independent-observation batching soft policy is in the prompt.
    pub investigation_batching: bool,
    /// When the independent-action (post-edit throughput) soft policy is visible.
    pub post_edit_action_throughput: PostEditThroughputMode,
    /// How much historical assistant reasoning the provider request carries.
    /// Production resolves to [`ReasoningRetention::All`].
    pub reasoning_retention: ReasoningRetention,
}

/// min over concurrency caps where `0` means "no opinion / unlimited".
fn min_nonzero(caps: &[usize]) -> usize {
    caps.iter().copied().filter(|&c| c > 0).min().unwrap_or(0)
}

/// The tool-context slice of resolution: the per-step modified-files budget.
/// Split out because the tool context is built once per engine (before any
/// turn exists), while the executor is resolved per turn — both must read the
/// SAME defaults or the seam drifts.
pub fn resolve_tool_limits(overrides: Option<&ExecutionOverrides>) -> usize {
    overrides
        .and_then(|o| o.max_files_per_step)
        .unwrap_or(DEFAULT_FILES_PER_STEP)
}

/// Resolve the execution configuration for one executor seat. Pure function;
/// `overrides` is the eval-only ablation seam.
pub fn resolve_execution_policy(
    profile: &ModelProfile,
    role: ExecutionRole,
    turn: &TurnProfile,
    overrides: Option<&ExecutionOverrides>,
) -> ResolvedExecutionPolicy {
    // The turn's own StepLimits are enforced by the executor. Structured-plan
    // support stays enabled for every seat; the executor applies its task-based
    // complexity check so simple one-step work is not forced through a plan.
    let _ = turn;
    resolve_execution_policy_for_role(profile, role, overrides)
}

/// The seat's policy from its model facts alone.
///
/// `turn` shaped nothing here (see [`resolve_execution_policy`]), so the same
/// resolution answers a live model switch at a request boundary — where no
/// [`TurnProfile`] is in hand and only the new route's profile and the host's
/// model-scoped overrides exist.
pub fn resolve_execution_policy_for_role(
    profile: &ModelProfile,
    role: ExecutionRole,
    overrides: Option<&ExecutionOverrides>,
) -> ResolvedExecutionPolicy {
    let o = overrides.cloned().unwrap_or_default();

    let role_parallel = match role {
        // A reviewer reads the same way an explorer does — it just reads work
        // that already exists rather than code it is about to change.
        ExecutionRole::Main
        | ExecutionRole::Default
        | ExecutionRole::Explorer
        | ExecutionRole::Reviewer => DEFAULT_PARALLEL_TOOLS,
        // Write path stays serial: parallel writes conflict and amplify errors.
        ExecutionRole::Worker => 1,
    };
    let max_parallel_tools = min_nonzero(&[role_parallel, o.max_parallel_tools.unwrap_or(0)]);

    // The context policy is resolved from the model's declared facts and the
    // harness's reservation/headroom choices. `resolved_output_cap` is what
    // this seat will actually ask the provider for, so a seat that caps its
    // output lower gets the capacity back as prompt budget.
    let context_policy = ResolvedContextPolicy::resolve(
        &profile.limits,
        profile.limits.max_output_tokens,
        o.context_headroom_tokens.unwrap_or(0),
        o.context_soft_percent
            .unwrap_or(DEFAULT_CONTEXT_SOFT_PERCENT),
    );

    ResolvedExecutionPolicy {
        max_output_tokens: profile.limits.max_output_tokens,
        context_policy,
        reasoning_replay: leveler_model::ReasoningReplayContract::for_route(profile),
        max_parallel_tools,
        max_files_per_step: o.max_files_per_step.unwrap_or(DEFAULT_FILES_PER_STEP),
        // Safety rail: only the eval seam may lower it.
        //
        // The user's Thinking Level owns the main seat. A named level is
        // projected exactly, or not at all; `auto` (and no level) carries no
        // override, so the provider's own default rules. An explicit native
        // effort — the eval seam, an agent manifest — still applies when the
        // user has expressed no level, because that is a harness decision rather
        // than a user preference.
        reasoning_effort: {
            let user_level = match role {
                // A session override wins over the configured level, which is
                // what the user set for this model or globally.
                ExecutionRole::Main => o.main_thinking.or(profile.thinking),
                _ => None,
            };
            match user_level.map(|level| {
                leveler_model::ThinkingCapabilities::of(
                    profile.capabilities.reasoning,
                    &profile.reasoning,
                )
                .request(level)
            }) {
                Some(leveler_model::ThinkingProjection::Effort(effort)) => Some(effort),
                Some(_) => None,
                None => match match role {
                    ExecutionRole::Main => o.main_reasoning_effort.or(o.reasoning_effort),
                    _ => o.reasoning_effort,
                } {
                    Some(requested) => {
                        leveler_model::resolve_reasoning_effort(Some(requested), &profile.reasoning)
                            .effective
                    }
                    None => None,
                },
            }
        },
        thinking_disabled: match role {
            ExecutionRole::Main => o.main_thinking.or(profile.thinking).is_some_and(|level| {
                matches!(
                    leveler_model::ThinkingCapabilities::of(
                        profile.capabilities.reasoning,
                        &profile.reasoning,
                    )
                    .request(level),
                    leveler_model::ThinkingProjection::Disabled
                        | leveler_model::ThinkingProjection::BetweenTools
                )
            }),
            _ => false,
        },
        // Explicit configuration only (no auto-tuning in v1): eval seam, then
        // the model profile, then the global default cap.
        max_tool_output_bytes: o
            .max_tool_output_bytes
            .or(profile.limits.max_tool_output_bytes)
            .unwrap_or(leveler_tools::registry::MAX_TOOL_OUTPUT)
            .clamp(
                leveler_tools::registry::MIN_TOOL_OUTPUT,
                leveler_tools::registry::MAX_TOOL_OUTPUT,
            ),
        context_trace: o.context_trace.unwrap_or(false),
        investigation_batching: o.investigation_batching.unwrap_or(false),
        post_edit_action_throughput: o
            .post_edit_action_throughput
            .unwrap_or(PostEditThroughputMode::Off),
        // Production default is All: the request projection is a no-op.
        reasoning_retention: o.reasoning_retention.unwrap_or(ReasoningRetention::All),
    }
}

/// Reasoning mode for a compaction fold.
///
/// A fold keeps its quality-critical middle default ([`crate::ModelCallKind::Compaction`])
/// but never exceeds the session's own resolved choice: an `off` session stays
/// non-thinking, a `low` session asks for `low`, and `high`/`max`/unset are
/// capped at the compaction policy rather than inheriting the coding maximum.
/// Returns `(requested_effort, thinking_disabled)`; callers clear
/// `request.reasoning_effort` when thinking is disabled so the persisted row
/// cannot claim an effort the wire never sent.
pub fn compaction_reasoning(
    session_effort: Option<ReasoningEffort>,
    session_thinking_disabled: bool,
) -> (Option<ReasoningEffort>, bool) {
    if session_thinking_disabled {
        return (None, true);
    }
    let policy = crate::ModelCallKind::Compaction
        .default_reasoning_effort()
        .unwrap_or(ReasoningEffort::Medium);
    let rank = |effort: ReasoningEffort| {
        ReasoningEffort::ALL
            .iter()
            .position(|candidate| *candidate == effort)
            .unwrap_or(usize::MAX)
    };
    let chosen = match session_effort {
        Some(session) if rank(session) < rank(policy) => session,
        _ => policy,
    };
    (Some(chosen), false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coding::factory::TurnProfile;
    use crate::{ContinuationPolicy, StepLimits};
    use leveler_model::{
        ModelProfile, ReasoningEffort, ReasoningRetention, ReasoningStyle, ThinkingLevel,
    };

    fn profile() -> ModelProfile {
        serde_json::from_value(serde_json::json!({
            "id": "deepseek-v4-flash",
            "provider": "deepseek",
            "model_id": "deepseek-v4-flash",
            "protocol": "openai_chat",
            "capabilities": {
                "streaming": true, "tool_calling": true,
                "parallel_tool_calls": false, "structured_output": false,
                "reasoning": false, "vision": false
            },
            "limits": {
                "context_window": 131072, "reliable_context": 65536,
                "max_output_tokens": 8192, "max_tool_schema_bytes": 32768,
                "max_parallel_tool_calls": 1
            },
            "reasoning": { "style": "none" }
        }))
        .expect("valid test profile")
    }

    /// One model's declared limits, as a test would write them.
    fn limits(window: u32, quality: u32, output: u32) -> leveler_model::ModelLimits {
        leveler_model::ModelLimits {
            context_window: window,
            max_input_tokens: None,
            reliable_context: quality,
            max_output_tokens: output,
            max_tool_schema_bytes: 32_768,
            max_parallel_tool_calls: 1,
            max_tool_output_bytes: None,
            limits_source: leveler_model::ContextLimitSource::Declared,
        }
    }

    fn goal_turn() -> TurnProfile {
        TurnProfile::Goal {
            continuation: ContinuationPolicy::UntilTerminal,
            limits: StepLimits::default(),
            continues_active_goal: false,
        }
    }

    /// The soft threshold honours the declared quality boundary and does not
    /// subtract the model's maximum output capability from the input capacity.
    #[test]
    fn fold_budget_honours_the_quality_boundary_not_a_fixed_output_deduction() {
        let mut p = profile();
        p.limits.context_window = 1_048_576;
        p.limits.reliable_context = 786_432;
        p.limits.max_output_tokens = 393_216;
        let resolved = resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), None);
        assert_eq!(
            resolved.context_policy.pressure_threshold, 786_432,
            "the declared quality boundary caps the 95% share; the 393K output capability is not deducted"
        );
        // A quality bound below the share is left alone.
        p.limits.reliable_context = 400_000;
        let resolved = resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), None);
        assert_eq!(resolved.context_policy.pressure_threshold, 400_000);
    }

    /// The output limit is a per-request ceiling, not a fixed deduction from
    /// the input capacity; the completion allowance shrinks only as this
    /// request's projected input leaves less room.
    #[test]
    fn the_output_limit_is_a_per_request_ceiling() {
        let mut p = profile();
        p.limits.context_window = 1_048_576;
        p.limits.reliable_context = 786_432;
        p.limits.max_output_tokens = 393_216;
        let resolved = resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), None);
        assert_eq!(resolved.max_output_tokens, 393_216);
        assert_eq!(
            resolved.context_policy.output_limit,
            resolved.max_output_tokens
        );
        assert_eq!(
            resolved.context_policy.hard_capacity(),
            Some(1_043_456),
            "window (1 048 576) − safety (4 096) − minimum output (1 024)"
        );
        assert_eq!(
            resolved.context_policy.effective_output_budget(100_000),
            Ok(393_216),
            "a roomy request carries the full configured capability"
        );
        assert_eq!(
            resolved.context_policy.effective_output_budget(700_000),
            Ok(344_480),
            "a large input leaves only the remaining room after the safety margin"
        );
    }

    /// The pressure threshold, output limit, safety margin and retention
    /// budget are separate policy fields, and each is derived from the model's
    /// facts plus the harness's choices.
    #[test]
    fn context_policy_separates_capacity_quality_output_and_retention() {
        use super::{ContextRetentionPolicy, ResolvedContextPolicy};

        // The quality boundary sits below the percentage of the usable window,
        // so it is the threshold. The output capability is not deducted.
        let policy = ResolvedContextPolicy::resolve(&limits(1_048_576, 786_432, 393_216), 0, 0, 85);
        assert_eq!(policy.quality_boundary, 786_432);
        assert_eq!(policy.output_limit, 393_216);
        assert_eq!(policy.safety_margin, 4_096);
        assert_eq!(policy.min_output_tokens, 1_024);
        assert_eq!(policy.soft_percent, 85);
        // capacity 1 043 456; 85% = 886 937; the quality boundary caps it.
        assert_eq!(policy.pressure_threshold, 786_432);
        assert_eq!(policy.hard_capacity(), Some(1_043_456));
        assert_eq!(policy.compaction_reserve(), 1_043_456 - 786_432);
        assert_eq!(policy.retention.keep_recent_tokens, 393_216);
        assert_eq!(
            policy.retention.keep_recent_messages,
            leveler_context::COMPACT_KEEP_RECENT
        );

        // A smaller configured output limit changes the per-request ceiling,
        // not the input capacity or the compaction threshold.
        let smaller =
            ResolvedContextPolicy::resolve(&limits(1_048_576, 786_432, 393_216), 32_768, 0, 85);
        assert_eq!(smaller.output_limit, 32_768);
        assert_eq!(smaller.pressure_threshold, 786_432);
        assert_eq!(smaller.effective_output_budget(100_000), Ok(32_768));

        // Quality binds when it sits below the percentage…
        let quality = ResolvedContextPolicy::resolve(&limits(128_000, 64_000, 8_192), 0, 0, 85);
        assert_eq!(quality.pressure_threshold, 64_000);
        // …and extra headroom only ever lowers it.
        let headroom =
            ResolvedContextPolicy::resolve(&limits(128_000, 64_000, 8_192), 0, 65_536, 85);
        assert_eq!(headroom.safety_margin, 4_096 + 65_536);
        assert_eq!(headroom.pressure_threshold, 48_742, "85% of 57 344");
        // 100% is the pre-percentage behaviour, kept reachable through the knob.
        // (A declared quality boundary still binds below it.)
        let at_capacity = ResolvedContextPolicy::resolve(&limits(128_000, 0, 8_192), 0, 0, 100);
        assert_eq!(at_capacity.pressure_threshold, capacity_of(&at_capacity));

        // An undeclared window keeps folding disabled (`0`), and an undeclared
        // quality bound is not invented.
        let unknown = ResolvedContextPolicy::resolve(&limits(0, 0, 0), 0, 0, 85);
        assert!(!unknown.folding_enabled());
        assert_eq!(unknown.quality_boundary, 0);
        assert_eq!(unknown.hard_capacity(), None);
        assert_eq!(
            ResolvedContextPolicy::resolve(&limits(128_000, 0, 8_192), 0, 0, 85).pressure_threshold,
            104_448,
            "no quality declaration → 85% of the capacity, not the whole bound"
        );

        // A safety margin/headroom that exhausts the window is a
        // misdeclaration; the harness cannot claim a hard bound it can never
        // satisfy, so it folds on the quality boundary instead of forcing a
        // fold that cannot fit (which would abort the task).
        let exhausted = ResolvedContextPolicy::resolve(&limits(8_192, 4_096, 8_191), 0, 8_192, 85);
        assert_eq!(exhausted.pressure_threshold, 4_096);
        assert_eq!(exhausted.hard_capacity(), None);
        assert!(exhausted.folding_enabled());

        // A reduced-context route that keeps the model's full completion
        // declaration no longer has that declaration deducted from its input
        // capacity: the usable window is window − safety − minimum output, and
        // the dynamic output budget limits each request separately.
        let over_window =
            ResolvedContextPolicy::resolve(&limits(131_072, 24_000, 393_216), 0, 0, 85);
        assert_eq!(over_window.output_limit, 393_216);
        assert_eq!(over_window.quality_boundary, 24_000);
        assert_eq!(over_window.pressure_threshold, 24_000);
        assert_eq!(over_window.hard_capacity(), Some(125_952));
        assert!(over_window.folding_enabled());

        // The retention budget is its own field, not a fraction re-derived at
        // the call site: a policy with a different threshold keeps the same
        // shape of relationship but a different number.
        let other = ResolvedContextPolicy::resolve(&limits(64_000, 32_000, 4_000), 0, 0, 85);
        assert_eq!(other.pressure_threshold, 32_000);
        assert_eq!(other.retention.keep_recent_tokens, 16_000);
        assert_eq!(
            other.retention,
            ContextRetentionPolicy {
                keep_recent_messages: leveler_context::COMPACT_KEEP_RECENT,
                keep_recent_tokens: 16_000,
            }
        );
    }

    fn capacity_of(policy: &ResolvedContextPolicy) -> u32 {
        policy
            .context_window
            .saturating_sub(policy.safety_margin)
            .saturating_sub(policy.min_output_tokens)
    }

    /// The percent is a share of the EFFECTIVE INPUT CAPACITY, so one algorithm
    /// serves every window: 32K, 128K, 256K and 1M resolve the same way, and no
    /// model name, provider or protocol appears in the arithmetic.
    #[test]
    fn percentage_soft_threshold_is_model_agnostic() {
        let cases = [
            // window, reliable, output, expected capacity, expected soft
            (32_768u32, 0u32, 4_096u32, 27_648u32, 23_500u32),
            (131_072, 65_536, 8_192, 125_952, 65_536),
            (262_144, 196_608, 65_536, 257_024, 196_608),
            (1_048_576, 786_432, 393_216, 1_043_456, 786_432),
        ];
        for (window, reliable, output, capacity, soft) in cases {
            let policy =
                ResolvedContextPolicy::resolve(&limits(window, reliable, output), 0, 0, 85);
            assert_eq!(
                policy.hard_capacity(),
                Some(u64::from(capacity)),
                "w={window}"
            );
            assert_eq!(policy.pressure_threshold, soft, "w={window}");
            assert!(
                u64::from(policy.pressure_threshold) < u64::from(capacity),
                "the soft threshold stays strictly below capacity (w={window})"
            );
        }
    }

    /// The PRODUCT DEFAULT resolves through the same arithmetic on every window
    /// shape the repository ships. 95% is a share of the effective input
    /// capacity, so a 32K and a 1M route get their own number without any model
    /// name appearing in the policy.
    #[test]
    fn the_product_default_is_a_share_on_every_shipped_window() {
        let cases = [
            // window, reliable, output, capacity, default soft at 95%
            (32_768u32, 0u32, 4_096u32, 27_648u32, 26_265u32),
            (131_072, 65_536, 8_192, 125_952, 65_536),
            (262_144, 196_608, 65_536, 257_024, 196_608),
            (1_048_576, 786_432, 393_216, 1_043_456, 786_432),
        ];
        for (window, reliable, output, capacity, soft) in cases {
            let policy = ResolvedContextPolicy::resolve(
                &limits(window, reliable, output),
                0,
                0,
                DEFAULT_CONTEXT_SOFT_PERCENT,
            );
            assert_eq!(
                policy.soft_percent, DEFAULT_CONTEXT_SOFT_PERCENT,
                "w={window}"
            );
            assert_eq!(
                policy.hard_capacity(),
                Some(u64::from(capacity)),
                "w={window}"
            );
            assert_eq!(policy.pressure_threshold, soft, "w={window}");
            assert!(
                u64::from(policy.pressure_threshold) <= u64::from(capacity),
                "the default never crosses the hard capacity (w={window})"
            );
        }
    }

    /// Percentages outside the meaningful range are clamped at the runtime and
    /// named at config load, and no percentage may cross the hard capacity.
    #[test]
    fn a_percentage_never_crosses_the_hard_capacity() {
        for percent in [1u8, 50, 85, 99, 100] {
            let policy = ResolvedContextPolicy::resolve(&limits(262_144, 0, 65_536), 0, 0, percent);
            let capacity = u64::from(capacity_of(&policy));
            assert!(
                u64::from(policy.pressure_threshold) <= capacity,
                "pct={percent} soft={} capacity={capacity}",
                policy.pressure_threshold
            );
        }
        // A nonsensical knob is clamped, not honoured: 0 has no threshold and
        // 200 would claim a bound past the hard capacity.
        assert_eq!(
            ResolvedContextPolicy::resolve(&limits(131_072, 0, 8_192), 0, 0, 0).soft_percent,
            1
        );
        assert_eq!(
            ResolvedContextPolicy::resolve(&limits(131_072, 0, 8_192), 0, 0, 200).soft_percent,
            100
        );
        assert!(
            validate_context_soft_percent(0).is_err()
                && validate_context_soft_percent(101).is_err()
        );
        assert!(validate_context_soft_percent(85).is_ok());
    }

    /// A window at the top of `u32` cannot overflow the share arithmetic.
    #[test]
    fn the_share_arithmetic_cannot_overflow() {
        let policy = ResolvedContextPolicy::resolve(&limits(u32::MAX, 0, 0), 0, 0, 85);
        let capacity = u64::from(u32::MAX) - 4_096 - 1_024;
        assert_eq!(policy.hard_capacity(), Some(capacity));
        assert_eq!(policy.pressure_threshold, (capacity * 85 / 100) as u32);
    }

    /// The override travels: the resolved policy reports the percent it used,
    /// so the accounting and the operator read one number.
    #[test]
    fn the_soft_percent_reaches_the_resolved_policy() {
        // The share of the effective input capacity, floored by the declared
        // quality boundary and never below one token. ONE arithmetic, and the
        // test mirrors it instead of hard-coding a number.
        let share = |policy: &ResolvedContextPolicy| {
            (u32::from(policy.soft_percent) * capacity_of(policy) / 100)
                .min(policy.quality_boundary.max(1))
                .max(1)
        };
        let resolved = resolve_execution_policy(
            &profile(),
            ExecutionRole::Main,
            &goal_turn(),
            Some(&ExecutionOverrides {
                context_soft_percent: Some(75),
                ..ExecutionOverrides::default()
            }),
        );
        assert_eq!(resolved.context_policy.soft_percent, 75);
        assert_eq!(
            resolved.context_policy.pressure_threshold,
            share(&resolved.context_policy)
        );
        let default = resolve_execution_policy(&profile(), ExecutionRole::Main, &goal_turn(), None);
        assert_eq!(
            default.context_policy.soft_percent,
            DEFAULT_CONTEXT_SOFT_PERCENT
        );
        assert_eq!(
            default.context_policy.pressure_threshold,
            share(&default.context_policy)
        );
        assert!(
            default.context_policy.pressure_threshold < capacity_of(&default.context_policy).max(1),
            "the product default leaves a real soft zone"
        );
    }

    /// The route's replay contract travels with the resolved policy, so the
    /// kernel applies the same contract the adapter encodes.
    #[test]
    fn resolution_carries_the_route_replay_contract() {
        // A route with no listed wire family and no declaration resolves to
        // the conservative default.
        let mut p = profile();
        p.model_id = "gpt-4o".into();
        let resolved = resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), None);
        assert_eq!(
            resolved.reasoning_replay,
            leveler_model::ReasoningReplayContract::NONE
        );
        let mut passback = profile();
        passback.compatibility = serde_json::from_value(serde_json::json!({
            "reasoning_replay_scope": "when_tools_present",
            "reasoning_content_key_required": true
        }))
        .unwrap();
        let resolved = resolve_execution_policy(&passback, ExecutionRole::Main, &goal_turn(), None);
        assert_eq!(resolved.reasoning_replay.arm_name(), "when_tools+empty");
    }

    /// A lab/dogfood profile that never wrote the compatibility fields still
    /// resolves the DeepSeek wire requirement: the executor receives the same
    /// contract `leveler login` would have produced.
    #[test]
    fn resolution_derives_the_requirement_a_hand_written_route_omitted() {
        let mut lab = profile();
        lab.capabilities.reasoning = true;
        lab.reasoning = leveler_model::ReasoningConfig {
            style: leveler_model::ReasoningStyle::ThinkingFlag,
            supported_efforts: vec![leveler_model::ReasoningEffort::Max],
            default_effort: Some(leveler_model::ReasoningEffort::Max),
            provider_default_effort: None,
            thinking_off: None,
            preserved_thinking: None,
            forced: false,
        };
        assert_eq!(
            lab.compatibility,
            leveler_model::CompatibilityConfig::default()
        );
        let resolved = resolve_execution_policy(&lab, ExecutionRole::Main, &goal_turn(), None);
        assert_eq!(resolved.reasoning_replay.arm_name(), "when_tools+empty");
        leveler_model::ReasoningReplayContract::check_route(&lab).unwrap();
    }

    /// Migration contract: for a main seat with no overrides, resolution must
    /// equal what the retired `default_policy()` produced through the old
    #[test]
    fn context_trace_is_off_unless_the_eval_seam_asks_for_it() {
        let p = profile();
        assert!(
            !resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), None).context_trace,
            "production never persists the context every round"
        );
        let o = ExecutionOverrides {
            context_trace: Some(true),
            ..ExecutionOverrides::default()
        };
        assert!(
            resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), Some(&o)).context_trace
        );
    }

    /// The batching soft policy is an experiment: production runs never carry
    /// it, and the eval seam can turn it on without touching anything else.
    #[test]
    fn investigation_batching_is_off_unless_the_eval_seam_asks_for_it() {
        let p = profile();
        assert!(
            !resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), None)
                .investigation_batching,
            "production never adds the batching guidance"
        );
        let o = ExecutionOverrides {
            investigation_batching: Some(true),
            ..ExecutionOverrides::default()
        };
        let resolved = resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), Some(&o));
        assert!(resolved.investigation_batching);
        assert!(!resolved.context_trace, "the knob flips one variable only");
        assert_eq!(
            resolved.max_parallel_tools, 4,
            "the batch width is untouched"
        );
    }

    /// The post-edit throughput knob is an experiment: production runs never
    /// carry its guidance, and the eval seam can turn it on without touching
    /// any other resolver input.
    #[test]
    fn post_edit_action_throughput_is_off_unless_the_eval_seam_asks_for_it() {
        let p = profile();
        assert_eq!(
            resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), None)
                .post_edit_action_throughput,
            PostEditThroughputMode::Off,
            "production never adds the post-edit batching guidance"
        );
        let o = ExecutionOverrides {
            post_edit_action_throughput: Some(PostEditThroughputMode::PostEdit),
            ..ExecutionOverrides::default()
        };
        let resolved = resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), Some(&o));
        assert_eq!(
            resolved.post_edit_action_throughput,
            PostEditThroughputMode::PostEdit
        );
        assert!(
            !resolved.investigation_batching,
            "the post-edit knob does not also flip the pre-edit one"
        );
        assert!(!resolved.context_trace, "the knob flips one variable only");
    }

    /// The retention policy is an experiment: production resolves to `All`
    /// (no projection), and the eval seam can select a window without
    /// touching any other resolver input.
    #[test]
    fn reasoning_retention_defaults_to_all_and_only_the_seam_changes_it() {
        let p = profile();
        assert_eq!(
            resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), None)
                .reasoning_retention,
            ReasoningRetention::All,
            "production carries every historical reasoning block"
        );
        let o = ExecutionOverrides {
            reasoning_retention: Some(ReasoningRetention::LastTurns(3)),
            ..ExecutionOverrides::default()
        };
        let resolved = resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), Some(&o));
        assert_eq!(
            resolved.reasoning_retention,
            ReasoningRetention::LastTurns(3)
        );
        assert_eq!(resolved.reasoning_effort, None, "effort is untouched");
        assert_eq!(resolved.max_parallel_tools, 4, "batch width is untouched");
    }

    #[test]
    fn tool_output_budget_prefers_override_then_profile_then_default() {
        let mut p = profile();
        p.limits.max_tool_output_bytes = Some(16 * 1024);
        let r = resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), None);
        assert_eq!(r.max_tool_output_bytes, 16 * 1024, "profile value wins");

        let o = ExecutionOverrides {
            max_tool_output_bytes: Some(8 * 1024),
            ..ExecutionOverrides::default()
        };
        let r = resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), Some(&o));
        assert_eq!(
            r.max_tool_output_bytes,
            8 * 1024,
            "eval seam wins over profile"
        );
    }

    #[test]
    fn tool_output_budget_is_clamped_to_safe_global_bounds() {
        let p = profile();
        let huge = ExecutionOverrides {
            max_tool_output_bytes: Some(leveler_tools::registry::MAX_TOOL_OUTPUT * 10),
            ..ExecutionOverrides::default()
        };
        assert_eq!(
            resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), Some(&huge))
                .max_tool_output_bytes,
            leveler_tools::registry::MAX_TOOL_OUTPUT
        );

        let zero = ExecutionOverrides {
            max_tool_output_bytes: Some(0),
            ..ExecutionOverrides::default()
        };
        assert_eq!(
            resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), Some(&zero))
                .max_tool_output_bytes,
            leveler_tools::registry::MIN_TOOL_OUTPUT
        );
    }

    #[test]
    fn tool_limits_resolve_to_the_task_file_budget() {
        // De-engineering Wave 2 made the per-step file budget unlimited by
        // default: a patch touching nine files is a wide refactor, not a
        // mistake, and only an explicit caller budget bounds it.
        assert_eq!(resolve_tool_limits(None), DEFAULT_FILES_PER_STEP);
        assert_eq!(DEFAULT_FILES_PER_STEP, 0, "0 means unlimited");
        let o = ExecutionOverrides {
            max_files_per_step: Some(2),
            ..ExecutionOverrides::default()
        };
        assert_eq!(resolve_tool_limits(Some(&o)), 2);
    }

    #[test]
    fn worker_seat_serializes_writes_and_explorer_keeps_wide_read_parallelism() {
        let p = profile();
        let worker = resolve_execution_policy(&p, ExecutionRole::Worker, &goal_turn(), None);
        assert_eq!(worker.max_parallel_tools, 1, "write path stays serial");

        let explorer = resolve_execution_policy(&p, ExecutionRole::Explorer, &goal_turn(), None);
        assert_eq!(
            explorer.max_parallel_tools, 4,
            "read-only investigation keeps the wide local batch"
        );
    }

    #[test]
    fn min_composition_ignores_zero_and_override_wins_when_tighter() {
        assert_eq!(min_nonzero(&[0, 4, 0]), 4);
        assert_eq!(min_nonzero(&[3, 4]), 3);
        assert_eq!(min_nonzero(&[0, 0]), 0, "all-unlimited stays unlimited");

        let p = profile();
        let tighter = ExecutionOverrides {
            max_parallel_tools: Some(2),
            ..ExecutionOverrides::default()
        };
        let r = resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), Some(&tighter));
        assert_eq!(r.max_parallel_tools, 2);
    }

    /// `auto` is no override: it must not quietly become the profile's
    /// recommendation, which is the harness's own default for the calls it
    /// makes by itself. An explicit native effort still applies.
    #[test]
    fn auto_does_not_read_the_profile_default_and_a_native_override_still_applies() {
        let mut p = profile();
        p.reasoning.default_effort = Some(ReasoningEffort::Low);
        p.reasoning.supported_efforts = vec![ReasoningEffort::Low, ReasoningEffort::High];
        let r = resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), None);
        assert_eq!(r.reasoning_effort, None, "auto means no override");
        assert!(!r.thinking_disabled);

        let task = ExecutionOverrides {
            reasoning_effort: Some(ReasoningEffort::High),
            ..ExecutionOverrides::default()
        };
        let r = resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), Some(&task));
        assert_eq!(r.reasoning_effort, Some(ReasoningEffort::High));
    }

    /// The user's Thinking Level is the only thing that overrides the provider's
    /// own behaviour, and it is projected exactly — never rounded into a
    /// neighbouring level, and never turned into the declared default.
    #[test]
    fn the_user_thinking_level_is_projected_exactly() {
        let mut p = profile();
        p.capabilities.reasoning = true;
        p.reasoning.style = ReasoningStyle::OpenAiEffort;
        p.reasoning.default_effort = Some(ReasoningEffort::Low);
        p.reasoning.supported_efforts = vec![
            ReasoningEffort::Low,
            ReasoningEffort::High,
            ReasoningEffort::XHigh,
        ];
        let level = |level| ExecutionOverrides {
            main_thinking: Some(level),
            ..ExecutionOverrides::default()
        };
        // `high` is `high`; `max` is the strongest this model declares.
        let r = resolve_execution_policy(
            &p,
            ExecutionRole::Main,
            &goal_turn(),
            Some(&level(ThinkingLevel::High)),
        );
        assert_eq!(r.reasoning_effort, Some(ReasoningEffort::High));
        let r = resolve_execution_policy(
            &p,
            ExecutionRole::Main,
            &goal_turn(),
            Some(&level(ThinkingLevel::Max)),
        );
        assert_eq!(r.reasoning_effort, Some(ReasoningEffort::XHigh));
        // `auto` sends nothing, even though the profile declares a default.
        let r = resolve_execution_policy(
            &p,
            ExecutionRole::Main,
            &goal_turn(),
            Some(&level(ThinkingLevel::Auto)),
        );
        assert_eq!(r.reasoning_effort, None);
        assert!(!r.thinking_disabled);
        // A level this model does not declare is not rounded into one it does.
        let r = resolve_execution_policy(
            &p,
            ExecutionRole::Main,
            &goal_turn(),
            Some(&level(ThinkingLevel::Medium)),
        );
        assert_eq!(r.reasoning_effort, None);
        // A session level applies to the main seat only, like an effort override.
        let r = resolve_execution_policy(
            &p,
            ExecutionRole::Worker,
            &goal_turn(),
            Some(&level(ThinkingLevel::High)),
        );
        assert_eq!(r.reasoning_effort, None, "a delegated seat keeps its own");
    }

    /// The configured level applies to the main seat, and a session level wins
    /// over it — including an explicit `auto`, which is not the same thing as
    /// clearing the session's choice.
    #[test]
    fn a_session_level_wins_over_the_configured_one() {
        let mut p = profile();
        p.capabilities.reasoning = true;
        p.reasoning.style = ReasoningStyle::OpenAiEffort;
        p.reasoning.supported_efforts = vec![ReasoningEffort::Low, ReasoningEffort::High];
        p.reasoning.default_effort = Some(ReasoningEffort::Low);
        p.thinking = Some(ThinkingLevel::High);
        let r = resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), None);
        assert_eq!(
            r.reasoning_effort,
            Some(ReasoningEffort::High),
            "the configured level applies"
        );

        let session = ExecutionOverrides {
            main_thinking: Some(ThinkingLevel::Low),
            ..ExecutionOverrides::default()
        };
        let r = resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), Some(&session));
        assert_eq!(
            r.reasoning_effort,
            Some(ReasoningEffort::Low),
            "the session wins over the config"
        );

        let auto = ExecutionOverrides {
            main_thinking: Some(ThinkingLevel::Auto),
            ..ExecutionOverrides::default()
        };
        let r = resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), Some(&auto));
        assert_eq!(
            r.reasoning_effort, None,
            "`/thinking auto` means no override even when a level is configured"
        );
    }

    /// `off` reaches the request as an explicit disable — and only on a route
    /// that declares a word for it.
    #[test]
    fn the_off_level_asks_the_route_to_disable_thinking() {
        let mut p = profile();
        p.capabilities.reasoning = true;
        p.reasoning.style = ReasoningStyle::ThinkingFlag;
        p.reasoning.default_effort = Some(ReasoningEffort::High);
        p.reasoning.supported_efforts = vec![ReasoningEffort::Low, ReasoningEffort::High];
        let off = ExecutionOverrides {
            main_thinking: Some(ThinkingLevel::Off),
            ..ExecutionOverrides::default()
        };
        let r = resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), Some(&off));
        assert!(r.thinking_disabled);
        assert_eq!(r.reasoning_effort, None, "a disabled knob has no strength");

        // An effort-style route cannot say it: a session carrying `off` sends
        // nothing rather than a parameter the provider would reject.
        p.reasoning.style = ReasoningStyle::OpenAiEffort;
        let r = resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), Some(&off));
        assert!(!r.thinking_disabled);
        assert_eq!(r.reasoning_effort, None);
    }

    #[test]
    fn reasoning_effort_upgrades_unsupported_override() {
        let mut p = profile();
        p.capabilities.reasoning = true;
        p.reasoning.default_effort = Some(ReasoningEffort::Max);
        p.reasoning.supported_efforts = vec![ReasoningEffort::High, ReasoningEffort::Max];
        let task = ExecutionOverrides {
            reasoning_effort: Some(ReasoningEffort::Medium),
            ..ExecutionOverrides::default()
        };
        let r = resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), Some(&task));
        assert_eq!(r.reasoning_effort, Some(ReasoningEffort::High));
    }

    #[test]
    fn main_reasoning_effort_lowers_only_the_top_level_seat() {
        let mut p = profile();
        p.capabilities.reasoning = true;
        p.reasoning.default_effort = Some(ReasoningEffort::Max);
        p.reasoning.supported_efforts = vec![
            ReasoningEffort::Low,
            ReasoningEffort::High,
            ReasoningEffort::Max,
        ];
        let parent_only = ExecutionOverrides {
            main_reasoning_effort: Some(ReasoningEffort::High),
            ..ExecutionOverrides::default()
        };
        let main =
            resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), Some(&parent_only));
        assert_eq!(main.reasoning_effort, Some(ReasoningEffort::High));
        for role in [
            ExecutionRole::Default,
            ExecutionRole::Explorer,
            ExecutionRole::Worker,
            ExecutionRole::Reviewer,
        ] {
            let child = resolve_execution_policy(&p, role, &goal_turn(), Some(&parent_only));
            assert_eq!(
                child.reasoning_effort, None,
                "{role:?} keeps its own setting rather than the main seat's"
            );
        }
    }

    #[test]
    fn resolved_policy_carries_the_limits_source_for_the_compaction_ledger() {
        let mut p = profile();
        p.limits.limits_source = leveler_model::ContextLimitSource::DefaultBoth;
        let resolved = resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), None);
        assert_eq!(
            resolved.context_policy.limits_source,
            leveler_model::ContextLimitSource::DefaultBoth
        );
    }

    /// `max_input_tokens` is a second vendor hard bound next to the shared
    /// context window: input must fit inside both, the output allowance is the
    /// remaining room in the window, and the output limit is never deducted
    /// from the input capacity a second time.
    #[test]
    fn max_input_tokens_bounds_the_input_capacity_and_request_budget() {
        let mut p = profile();
        p.limits.context_window = 1_050_000;
        p.limits.reliable_context = 750_000;
        p.limits.max_output_tokens = 128_000;
        p.limits.max_input_tokens = Some(922_000);
        let resolved = resolve_execution_policy(&p, ExecutionRole::Main, &goal_turn(), None);
        let policy = resolved.context_policy;
        assert_eq!(policy.max_input_tokens, Some(922_000));
        assert_eq!(
            policy.hard_capacity(),
            Some(922_000),
            "the provider input limit is tighter than the 1,044,880 window capacity"
        );
        assert_eq!(policy.pressure_threshold, 750_000);
        // Input exactly at the hard limit is legal; completion is the room
        // left inside the total window after the safety margin.
        assert_eq!(policy.effective_output_budget(922_000), Ok(123_904));
        let shortfall = policy
            .effective_output_budget(922_001)
            .expect_err("input above max_input_tokens is refused");
        assert_eq!(
            shortfall.constraint,
            leveler_model::OutputBudgetConstraint::ProviderInputLimit
        );
        assert_eq!(shortfall.limit_tokens, Some(922_000));
        // With the official numbers the 922K input limit binds before the
        // shared window's usable capacity: the same refusal, not a second
        // deduction of max_output_tokens.
        assert_eq!(
            policy
                .effective_output_budget(1_045_904)
                .unwrap_err()
                .constraint,
            leveler_model::OutputBudgetConstraint::ProviderInputLimit
        );
        // A route with no separate input limit reaches the shared-window rule.
        let mut window_only = limits(1_050_000, 750_000, 128_000);
        window_only.max_input_tokens = None;
        let window_policy = ResolvedContextPolicy::resolve(&window_only, 0, 0, 95);
        let shortfall = window_policy
            .effective_output_budget(1_045_904)
            .expect_err("window exhausted");
        assert_eq!(
            shortfall.constraint,
            leveler_model::OutputBudgetConstraint::ContextWindow
        );
        assert_eq!(shortfall.limit_tokens, Some(1_050_000));

        // A user quality bound above the provider input limit is clamped by
        // the input capacity instead of raising the fold threshold above what
        // the route can send.
        let mut conflicting = limits(1_050_000, 1_000_000, 128_000);
        conflicting.max_input_tokens = Some(922_000);
        let policy = ResolvedContextPolicy::resolve(&conflicting, 0, 0, 95);
        assert_eq!(policy.hard_capacity(), Some(922_000));
        assert_eq!(
            policy.pressure_threshold,
            (922_000u64 * 95 / 100) as u32,
            "95% of the input-limited capacity caps the over-large quality bound"
        );

        // The provider limit also applies when the total window is unknown.
        let mut only_input = limits(0, 0, 4_000);
        only_input.max_input_tokens = Some(10_000);
        let policy = ResolvedContextPolicy::resolve(&only_input, 0, 0, 95);
        assert_eq!(policy.hard_capacity(), Some(10_000));
        assert_eq!(policy.effective_output_budget(10_000), Ok(4_000));
        assert_eq!(
            policy
                .effective_output_budget(10_001)
                .unwrap_err()
                .constraint,
            leveler_model::OutputBudgetConstraint::ProviderInputLimit
        );
    }

    #[test]
    fn tool_result_budget_shares_the_soft_headroom_before_it_spends_hard_capacity() {
        let policy = ResolvedContextPolicy::resolve(&limits(131_072, 65_536, 8_192), 0, 0, 95);
        assert_eq!(policy.pressure_threshold, 65_536);
        let static_budget = 48 * 1024;

        // 40k base, 3 parallel calls: each call gets one third of the 25,536
        // tokens left below the soft threshold, not a third of the 85,952
        // tokens left below hard capacity.
        let soft_bound = policy.tool_result_budget_bytes(40_000, 3, static_budget);
        let share_tokens = (65_536 - 40_000) / 3;
        let expected = ((share_tokens - super::TOOL_RESULT_FRAMING_ALLOWANCE) * 5 / 2) as usize;
        assert_eq!(soft_bound, expected);
        assert!(soft_bound < static_budget, "soft headroom must bind");
        let hard_bound = {
            let share = (policy.hard_capacity().unwrap() - 40_000) / 3;
            ((share - super::TOOL_RESULT_FRAMING_ALLOWANCE) * 5 / 2) as usize
        };
        assert!(soft_bound < hard_bound);

        // One call may use the whole soft headroom, still capped by the
        // static per-result ceiling.
        assert_eq!(
            policy.tool_result_budget_bytes(40_000, 1, static_budget),
            static_budget
        );

        // Near the soft threshold the floor keeps a useful page size — the
        // soft target must not turn one read into a storm of tiny pages.
        let near = policy.tool_result_budget_bytes(60_000, 3, static_budget);
        assert_eq!(near, 20 * 1024, "soft floor holds near the threshold");
        assert!(near >= leveler_tools::registry::MIN_TOOL_OUTPUT);

        // Already over the soft threshold: a fold is due before the next
        // request, so the hard capacity is the only bound (no extra chop).
        let over = policy.tool_result_budget_bytes(70_000, 3, static_budget);
        assert!(over > soft_bound);
        assert!(over <= static_budget);

        // Even when the soft room is gone, the floor (not the 1 KiB minimum)
        // bounds a result so a read still returns a usable page.
        assert_eq!(
            policy.tool_result_budget_bytes(65_536, 4, static_budget),
            20 * 1024
        );
        // A configured static cap below the floor still wins.
        assert_eq!(
            policy.tool_result_budget_bytes(65_536, 4, 4 * 1024),
            4 * 1024
        );
    }

    #[test]
    fn the_soft_floor_never_breaches_hard_capacity() {
        let policy = ResolvedContextPolicy::resolve(&limits(65_536, 24_576, 8_192), 0, 0, 95);
        let capacity = policy.hard_capacity().unwrap();
        assert_eq!(capacity, 60_416);
        let static_budget = 48 * 1024;

        // 512 tokens of room below hard capacity, split across 3 calls. The
        // 20 KiB soft floor must not inflate each result past that room.
        let base = capacity - 512;
        let budget = policy.tool_result_budget_bytes(base, 3, static_budget);
        let hard_bytes =
            ((512u64 / 3).saturating_sub(super::TOOL_RESULT_FRAMING_ALLOWANCE) * 5 / 2) as usize;
        assert!(
            budget <= hard_bytes,
            "budget {budget} exceeds the hard-capacity share {hard_bytes}"
        );
        let added_tokens = 3 * (budget as u64 * 2).div_ceil(5);
        assert!(
            base + added_tokens <= capacity,
            "a floor-sized result pushes the request past hard capacity: {} > {capacity}",
            base + added_tokens
        );

        // Six thousand tokens of hard room: the floor still cannot spend it.
        let base = capacity - 6_000;
        let budget = policy.tool_result_budget_bytes(base, 3, static_budget);
        let share_bytes =
            ((6_000u64 / 3).saturating_sub(super::TOOL_RESULT_FRAMING_ALLOWANCE) * 5 / 2) as usize;
        assert!(budget <= share_bytes);
        let added_tokens = 3 * (budget as u64 * 2).div_ceil(5);
        assert!(base + added_tokens <= capacity);

        // Away from hard capacity the soft floor still protects a useful page.
        assert_eq!(
            policy.tool_result_budget_bytes(20_000, 3, static_budget),
            20 * 1024
        );
    }

    /// The user's reasoning choice is an upper bound for background folds.
    /// `off` must not become thinking-on, and `low` must not become `high`.
    #[test]
    fn compaction_reasoning_never_exceeds_the_sessions_choice() {
        assert_eq!(
            super::compaction_reasoning(Some(ReasoningEffort::Low), true),
            (None, true),
            "an off session stays non-thinking"
        );
        assert_eq!(
            super::compaction_reasoning(None, true),
            (None, true),
            "off without a level still disables thinking"
        );
        assert_eq!(
            super::compaction_reasoning(Some(ReasoningEffort::Low), false),
            (Some(ReasoningEffort::Low), false),
            "a low session must not be upgraded to high for a fold"
        );
        assert_eq!(
            super::compaction_reasoning(Some(ReasoningEffort::Minimal), false),
            (Some(ReasoningEffort::Minimal), false),
            "a weaker explicit level is preserved for normalization"
        );
        // The fold's own middle policy still applies as a cap.
        for session in [
            Some(ReasoningEffort::Medium),
            Some(ReasoningEffort::High),
            Some(ReasoningEffort::XHigh),
            Some(ReasoningEffort::Max),
            None,
        ] {
            assert_eq!(
                super::compaction_reasoning(session, false),
                (Some(ReasoningEffort::Medium), false),
                "session {session:?} is capped at the fold policy"
            );
        }
    }
}
