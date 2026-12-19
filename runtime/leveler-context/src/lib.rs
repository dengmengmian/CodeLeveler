//! Conversation compaction mechanics and request budgeting.
#![forbid(unsafe_code)]

pub mod compaction;

pub use compaction::{
    ACTIVE_OBJECTIVE_MARKER, COMPACT_KEEP_RECENT, COMPACTION_SUMMARY_BUDGET_TOKENS,
    CompactionHeadroom, FOLD_FULL_REPLACE_RESERVE_TOKENS, FoldRequirement,
    HEADROOM_SAFETY_DENOMINATOR, HEADROOM_SAFETY_NUMERATOR, MIN_CONTINUABLE_TOOL_ROUNDS,
    WORKING_SET_REFERENCES_MARKER, accepted_summary, append_preserved_typed_rows, compact_messages,
    compact_messages_at_span, compaction_span, complete_exchange_units, estimate_tokens,
    fit_briefing_to_budget, full_replace_summary_input, incomplete_tool_exchange_note,
    insert_folded_aux_row, latest_complete_exchange, objective_pin_message, preserved_typed_rows,
    retention_tail_budget, round_boundary, shrink_externalized_results, shrink_recoverable_results,
    summary_request_for_scope, transcript_has_objective_pin, typed_full_replace,
    typed_full_replace_with_facts, working_headroom_requirement,
};
