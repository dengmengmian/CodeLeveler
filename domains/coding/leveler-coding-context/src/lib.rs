//! Coding workspace context: repository maps, project rules, symbols, and file observations.
#![forbid(unsafe_code)]

pub mod guard;
pub mod repo_map;
pub mod rules;
pub mod symbols;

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

pub mod compaction;
pub use compaction::{
    SummaryScope, compact_messages, compact_messages_at_span, file_references,
    merge_facts_and_working_set, shrink_recoverable_results, summary_request,
    summary_request_for_scope, typed_full_replace_with_facts, working_set_references,
    working_set_references_with_previous,
};
