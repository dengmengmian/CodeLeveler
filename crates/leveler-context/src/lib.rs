//! `leveler-context` — repository context and compaction.
//!
//! What the runtime actually assembles a request from: the repository map, the
//! project rules and their delivery policy, the compaction fold and its budget,
//! plus the repeated-read guard. The old `ContextCompiler` package pipeline
//! (candidate files, symbol scanning, its own token estimate) was removed with
//! the request projection that replaced it — it had no producer and no reader.
#![forbid(unsafe_code)]

pub mod compaction;
pub mod guard;
pub mod repo_map;
pub mod rules;
pub mod symbols;

pub use compaction::{
    ACTIVE_OBJECTIVE_MARKER, COMPACT_FULL_REPLACE_PROMPT, COMPACT_KEEP_RECENT,
    COMPACT_TURN_PREFIX_PROMPT, COMPACTION_SUMMARY_BUDGET_TOKENS, CompactionHeadroom,
    FOLD_FULL_REPLACE_RESERVE_TOKENS, FoldRequirement, HEADROOM_SAFETY_DENOMINATOR,
    HEADROOM_SAFETY_NUMERATOR, MIN_CONTINUABLE_TOOL_ROUNDS, SummaryScope,
    WORKING_SET_REFERENCES_MARKER, accepted_summary, append_preserved_typed_rows, compact_messages,
    compact_messages_at_span, compaction_span, complete_exchange_units, estimate_tokens,
    fit_briefing_to_budget, full_replace_summary_input, incomplete_tool_exchange_note,
    insert_folded_aux_row, latest_complete_exchange, merge_facts_and_working_set,
    objective_pin_message, preserved_typed_rows, retention_tail_budget, round_boundary,
    shrink_externalized_results, shrink_recoverable_results, summary_request,
    summary_request_for_scope, transcript_has_objective_pin, typed_full_replace,
    typed_full_replace_with_facts, typed_replace_aux_row, working_headroom_requirement,
    working_set_references, working_set_references_with_previous,
};
pub use guard::{
    ContentFingerprint, FileObservationStatus, FileReadObservation, FileStateTracker, Staleness,
};
pub use repo_map::RepositoryMap;
pub use rules::{
    LoadedRuleSet, MAX_RULE_BYTES, ProjectInstruction, READ_PROJECT_RULES_TOOL, RuleDeliveryAudit,
    RuleDeliveryPlan, RuleDeliveryPolicy, RuleDeliveryReport, RulePolicyAudit, RulePolicySource,
    RuleReadError, RuleReadErrorKind, RuleSection, RuleSourceAudit, RuleSourceRead,
    RuleSourceStatus, ScopedRules, is_rule_document, load_rules, plan_instructions,
    plan_rule_delivery, read_rule_source, read_rule_source_with, render_instructions,
    scoped_rule_sources, split_rule_sections,
};
pub use symbols::{defines, extract_symbols};
