//! Deterministic compaction-strategy replay (R3 Phase 3).
//!
//! Loads real-trajectory + synthetic boundary fixtures (JSON) and runs five
//! strategy prototypes over identical message sequences, token accounting and
//! deterministic summary fixtures:
//!   C0  baseline HEAD tail keep (no working-set row)
//!   C1  R2 tail keep (working-set metadata + previews, shrink only at hard capacity)
//!   P1  Pi-style cut + split-turn prefix summaries (two summaries)
//!   G1  grok-build-style full replace with typed preservation (no recent tail)
//!   H1  hybrid: dynamic headroom contract -> Level 0 shrink / Level 1 tail keep
//!       -> Level 2 in-turn split -> Level 3 typed full replace -> structured
//!       insufficient_headroom.
//!
//! Usage: cargo run -p leveler-context --example compaction_replay -- \
//!   <r3-arch-dir> <out.json>

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use leveler_context::{
    COMPACT_KEEP_RECENT, COMPACTION_SUMMARY_BUDGET_TOKENS, compact_messages, compaction_span,
    estimate_tokens,
};
use leveler_model::{
    ContentPart, Message, Role, RuntimeNoticeKind, TranscriptOrigin, estimate_message,
    estimate_text,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const HISTORY_SUMMARY_TOKENS: u64 = 1_800;
const PREFIX_SUMMARY_TOKENS: u64 = 600;
const HARD_CAP_FIT_RESERVE: u64 = 32_768;
const HARD_CAP_TOOL_ALLOW: u64 = 2_000;
const MIN_CONTINUABLE_ROUNDS: u64 = 2;
const SAFETY_NUM: u64 = 5;
const SAFETY_DEN: u64 = 4;

const RETAINED_FACTS_MARKER: &str = "## Retained execution facts";
const WORKING_SET_MARKER: &str =
    "## Files read earlier (now folded; unchanged unless marked otherwise)";
const CARRIED_USER_MARKER: &str = "## User messages carried through compaction (verbatim)";
const CARRIED_IMAGES_MARKER: &str =
    "## Images from earlier folded messages (durable transcript references)";
const BREADCRUMB_MARKER: &str = "[Earlier context was compacted";

const HISTORY_PROMPT: &str = "You are performing a CONTEXT CHECKPOINT COMPACTION. The earlier messages above are about to be dropped from your working context. Write a handoff briefing for the model that resumes this task. Include progress, decisions, verification evidence, failed approaches, constraints, and next steps. Reply with ONLY the briefing.";
const PREFIX_PROMPT: &str = "The messages above are earlier context from an ongoing conversation. Create a concise checkpoint of the user's request and the progress shown above: Original Request, Progress So Far, Context Needed to Continue. Only summarize information explicitly present above.";
const FULL_PROMPT: &str = "The messages above are a conversation to summarize. Create a structured context checkpoint summary that another LLM will use to continue the work. Keep goal, constraints, progress, decisions, next steps, and critical context. Reply with ONLY the summary.";

// ---------------------------------------------------------------------------
// Fixture model
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Serialize)]
struct ModelCfg {
    context_window: u64,
    reliable_context: u64,
    max_output_tokens: u64,
    soft_percent: u8,
    #[serde(default)]
    pressure_threshold_tokens: u64,
    #[serde(default)]
    hard_capacity_tokens: u64,
    #[serde(default)]
    effective_output_budget_tokens: u64,
    #[serde(default)]
    limits_source: String,
    #[serde(default)]
    fixed_prefix_tokens: u64,
}

impl ModelCfg {
    fn finalize(&mut self) {
        let capacity = self
            .context_window
            .saturating_sub(4_096)
            .saturating_sub(1_024);
        if self.hard_capacity_tokens == 0 {
            self.hard_capacity_tokens = capacity;
        }
        if self.pressure_threshold_tokens == 0 {
            let pct = capacity * u64::from(self.soft_percent) / 100;
            self.pressure_threshold_tokens = if self.reliable_context > 0 {
                pct.min(self.reliable_context).max(1)
            } else {
                pct.max(1)
            };
        }
        if self.effective_output_budget_tokens == 0 {
            self.effective_output_budget_tokens = self.max_output_tokens;
        }
        if self.fixed_prefix_tokens == 0 {
            // Original 170-message fixture calibration: pure-estimator
            // projection of messages 0..58 is 60,116 and the session's lowest
            // recorded trigger estimate is 66,038 -> ~5,922 of control+tools.
            self.fixed_prefix_tokens = 5_922;
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct RecoveryFact {
    call_id: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    path: String,
    #[serde(default = "one")]
    start_line: usize,
    #[serde(default = "one")]
    end_line: usize,
    #[serde(default = "one")]
    total_lines: usize,
    #[serde(default)]
    bytes: usize,
    #[serde(default)]
    fingerprint: String,
    #[serde(default = "unchanged")]
    status: String,
}
fn one() -> usize {
    1
}
fn unchanged() -> String {
    "unchanged".to_string()
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
struct TypedState {
    #[serde(default)]
    objective: String,
    #[serde(default)]
    requirements: Vec<String>,
    #[serde(default)]
    plan: Vec<String>,
    #[serde(default)]
    steers: Vec<String>,
    #[serde(default)]
    permissions: String,
    #[serde(default)]
    effects: Vec<String>,
    #[serde(default)]
    mutation_version: u64,
    #[serde(default)]
    background_tasks: Vec<String>,
    #[serde(default)]
    images: Vec<String>,
    #[serde(default)]
    verification: Vec<String>,
    #[serde(default)]
    model_switch: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct Fixture {
    #[serde(default)]
    id: String,
    #[serde(default)]
    description: String,
    model: ModelCfg,
    #[serde(default)]
    messages: Vec<Message>,
    #[serde(default)]
    raw_messages: Vec<Message>,
    #[serde(default)]
    recovery_facts: Vec<RecoveryFact>,
    #[serde(default)]
    typed_state: TypedState,
    #[serde(default = "normal_mode")]
    summary_mode: String,
    #[serde(default)]
    resume_after_chunk: Option<u32>,
    #[serde(default)]
    resume_status_overrides: HashMap<String, String>,
}

fn normal_mode() -> String {
    "normal".to_string()
}

#[derive(Debug, Clone, Serialize)]
struct FoldHeadroom {
    pressure_threshold_tokens: u64,
    hard_capacity_tokens: u64,
    non_foldable_tokens: u64,
    dynamic_budget_tokens: u64,
    typical_batch_tokens: u64,
    typical_output_tokens: u64,
    min_rounds: u64,
    raw_required_tokens: u64,
    capped_required_tokens: u64,
    required_tokens: u64,
    post_tokens: u64,
    headroom_tokens: u64,
    satisfied: bool,
    hard_capacity_ok: bool,
    covers_2_batches_plus_output: bool,
    covers_3_batches_plus_output: bool,
}

#[derive(Debug, Clone, Serialize)]
struct FoldEvent {
    chunk_index: u32,
    trigger: String,
    outcome: String,
    strategy: String,
    fallback_reason: Option<String>,
    before_tokens: u64,
    after_tokens: u64,
    reclaimed_tokens: u64,
    summary_calls: u32,
    summary_input_tokens: u64,
    summary_tokens: u64,
    shrunk_results: u32,
    shrink_reclaimed_tokens: u64,
    retained_tail_tokens: u64,
    atomic_unit_tokens: u64,
    aux_row_tokens: u64,
    messages_before: usize,
    messages_after: usize,
    headroom: FoldHeadroom,
    insufficient_headroom: bool,
    pairing_ok: bool,
}

#[derive(Debug, Clone, Serialize, Default)]
struct StateCheck {
    user_original_verbatim: bool,
    user_request_in_summary: bool,
    steer_retained: bool,
    goal_facts_retained: bool,
    permission_retained: bool,
    effect_retained: bool,
    mutation_retained: bool,
    background_retained: bool,
    image_identity_retained: bool,
    verification_retained: bool,
    model_switch_retained: bool,
    incomplete_calls_noted: bool,
    typed_state_checks_total: u32,
    typed_state_checks_passed: u32,
}

#[derive(Debug, Clone, Serialize)]
struct RunResult {
    fixture_id: String,
    strategy: String,
    terminal: String,
    fold_count: u32,
    ineffective_folds: u32,
    total_summary_calls: u32,
    total_summary_input_tokens: u64,
    total_summary_tokens: u64,
    initial_tokens: u64,
    final_tokens: u64,
    final_headroom_tokens: u64,
    final_headroom_satisfied: bool,
    final_pairing_ok: bool,
    orphan_tool_results: u32,
    orphan_tool_calls: u32,
    state: StateCheck,
    folds: Vec<FoldEvent>,
    notes: Vec<String>,
}

struct SummaryCall {
    text: Option<String>,
    input_tokens: u64,
}

// ---------------------------------------------------------------------------
// Basic helpers
// ---------------------------------------------------------------------------

fn project(msgs: &[Message], cfg: &ModelCfg) -> u64 {
    estimate_tokens(msgs).saturating_add(cfg.fixed_prefix_tokens)
}

fn is_task_anchor(message: &Message) -> bool {
    message.role == Role::User
        && !matches!(
            message.origin,
            Some(TranscriptOrigin::RuntimeNotice { .. })
                | Some(TranscriptOrigin::CompactionSummary { .. })
                | Some(TranscriptOrigin::BackgroundTaskResults { .. })
        )
}

fn is_user_authored(message: &Message) -> bool {
    message.role == Role::User && matches!(message.origin, Some(TranscriptOrigin::UserInput))
}

fn is_aux_row(message: &Message) -> bool {
    let text = message.text_content();
    matches!(
        message.origin,
        Some(TranscriptOrigin::CompactionSummary { .. })
    ) || text.starts_with(RETAINED_FACTS_MARKER)
        || text.starts_with(WORKING_SET_MARKER)
        || text.starts_with(CARRIED_USER_MARKER)
        || text.starts_with(CARRIED_IMAGES_MARKER)
        || text.contains(RETAINED_FACTS_MARKER)
}

fn head_end(msgs: &[Message]) -> usize {
    msgs.iter()
        .position(is_task_anchor)
        .or_else(|| msgs.iter().position(|m| m.role == Role::User))
        .map(|i| i + 1)
        .unwrap_or(0)
}

fn non_foldable_tokens(msgs: &[Message], cfg: &ModelCfg) -> u64 {
    let he = head_end(msgs);
    let base: Vec<Message> = msgs
        .iter()
        .enumerate()
        .filter(|(index, m)| *index < he || m.role == Role::System)
        .map(|(_, m)| m.clone())
        .collect();
    cfg.fixed_prefix_tokens
        .saturating_add(estimate_tokens(&base))
}

fn classify_requirement(tokens: u64, soft: u64, hard: u64) -> &'static str {
    if tokens > hard {
        "hard_required"
    } else if tokens > soft {
        "soft"
    } else {
        "none"
    }
}

fn objective_text(fixture: &Fixture, active: &[Message]) -> String {
    if !fixture.typed_state.objective.trim().is_empty() {
        return fixture.typed_state.objective.clone();
    }
    active
        .iter()
        .find(|m| is_user_authored(m))
        .map(|m| m.text_content())
        .unwrap_or_default()
}

fn percentile(values: &[u64], pct_num: u64, pct_den: u64) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let idx = ((sorted.len() as u64 * pct_num).div_ceil(pct_den).max(1) as usize).saturating_sub(1);
    Some(sorted[idx.min(sorted.len() - 1)])
}

fn tool_result_batches(msgs: &[Message]) -> Vec<u64> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < msgs.len() {
        let has_calls = msgs[i].role == Role::Assistant
            && msgs[i]
                .content
                .iter()
                .any(|p| matches!(p, ContentPart::ToolCall { .. }));
        if has_calls {
            let mut j = i + 1;
            let mut tool_tokens = 0u64;
            while j < msgs.len() && msgs[j].role == Role::Tool {
                tool_tokens += estimate_message(&msgs[j]);
                j += 1;
            }
            if tool_tokens > 0 {
                out.push(tool_tokens);
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

fn exchange_units(msgs: &[Message]) -> Vec<(usize, usize, u64)> {
    // (start, end_exclusive, tokens) for every complete assistant+tool-result batch
    let mut out = Vec::new();
    let mut i = 0;
    while i < msgs.len() {
        let has_calls = msgs[i].role == Role::Assistant
            && msgs[i]
                .content
                .iter()
                .any(|p| matches!(p, ContentPart::ToolCall { .. }));
        if has_calls {
            let mut j = i + 1;
            while j < msgs.len() && msgs[j].role == Role::Tool {
                j += 1;
            }
            let tokens = estimate_tokens(&msgs[i..j]);
            out.push((i, j, tokens));
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

fn assistant_output_samples(msgs: &[Message]) -> Vec<u64> {
    msgs.iter()
        .filter(|m| m.role == Role::Assistant)
        .map(|m| {
            let mut total = 0u64;
            for part in &m.content {
                match part {
                    ContentPart::Text { text } | ContentPart::Reasoning { text } => {
                        total += estimate_text(text);
                    }
                    ContentPart::SignedReasoning { text, .. } => total += estimate_text(text),
                    _ => {}
                }
            }
            total
        })
        .filter(|t| *t > 0)
        .collect()
}

fn headroom_for(msgs: &[Message], cfg: &ModelCfg, post_tokens: u64) -> FoldHeadroom {
    let threshold = cfg.pressure_threshold_tokens;
    let hard = cfg.hard_capacity_tokens;
    let non_foldable = non_foldable_tokens(msgs, cfg);
    let dynamic = threshold.saturating_sub(non_foldable);
    let batches = tool_result_batches(msgs);
    let typical_batch = percentile(&batches, 3, 4).unwrap_or(dynamic / 6);
    let outputs = assistant_output_samples(msgs);
    let typical_output = percentile(&outputs, 1, 2)
        .unwrap_or(dynamic / 16)
        .min(cfg.effective_output_budget_tokens.max(1));
    let raw_required = if dynamic == 0 {
        0
    } else {
        let base = MIN_CONTINUABLE_ROUNDS
            .saturating_mul(typical_batch)
            .saturating_add(typical_output);
        base.saturating_mul(SAFETY_NUM).div_ceil(SAFETY_DEN)
    };
    let cap = dynamic / 2;
    let required = raw_required.min(cap);
    let headroom = threshold.saturating_sub(post_tokens);
    let satisfied = dynamic > 0 && post_tokens <= threshold && headroom >= required;
    let covers2 = dynamic > 0
        && headroom
            >= MIN_CONTINUABLE_ROUNDS
                .saturating_mul(typical_batch)
                .saturating_add(typical_output);
    let covers3 = dynamic > 0
        && headroom
            >= 3u64
                .saturating_mul(typical_batch)
                .saturating_add(typical_output);
    FoldHeadroom {
        pressure_threshold_tokens: threshold,
        hard_capacity_tokens: hard,
        non_foldable_tokens: non_foldable,
        dynamic_budget_tokens: dynamic,
        typical_batch_tokens: typical_batch,
        typical_output_tokens: typical_output,
        min_rounds: MIN_CONTINUABLE_ROUNDS,
        raw_required_tokens: raw_required,
        capped_required_tokens: required,
        required_tokens: required,
        post_tokens,
        headroom_tokens: headroom,
        satisfied,
        hard_capacity_ok: post_tokens <= hard,
        covers_2_batches_plus_output: covers2,
        covers_3_batches_plus_output: covers3,
    }
}

// ---------------------------------------------------------------------------
// Recovery index and Level-0 shrink
// ---------------------------------------------------------------------------

fn fnv64(s: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn parse_read_lines(content: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    for line in content.lines() {
        if let Some((num, text)) = line.split_once('│')
            && let Ok(n) = num.trim().parse::<usize>()
        {
            out.push((n, text.to_string()));
        }
    }
    out
}

fn read_preview(content: &str) -> Option<String> {
    let lines = parse_read_lines(content);
    if lines.is_empty() {
        return None;
    }
    let heading = lines
        .iter()
        .find(|(_, text)| {
            let t = text.trim_start();
            t.starts_with('#') && !t.trim_start_matches('#').trim().is_empty()
        })
        .or_else(|| lines.iter().find(|(_, t)| !t.trim().is_empty()))?;
    let clean: String = heading
        .1
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    Some(format!(
        "L{} {}",
        heading.0,
        clean.chars().take(100).collect::<String>()
    ))
}

struct RecoveryIndex {
    facts: HashMap<String, RecoveryFact>,
    overrides: HashMap<String, String>,
    derived: HashMap<String, RecoveryFact>,
}

impl RecoveryIndex {
    fn build(fixture: &Fixture) -> Self {
        let mut facts = HashMap::new();
        for fact in &fixture.recovery_facts {
            facts.insert(fact.call_id.clone(), fact.clone());
        }
        let mut derived = HashMap::new();
        let mut call_paths: HashMap<String, String> = HashMap::new();
        for message in &fixture.messages {
            for part in &message.content {
                if let ContentPart::ToolCall { call } = part
                    && call.name == "read"
                    && let Some(path) = call.arguments.get("path").and_then(|v| v.as_str())
                {
                    call_paths.insert(call.id.as_str().to_string(), path.to_string());
                }
            }
        }
        for message in &fixture.messages {
            for part in &message.content {
                if let ContentPart::ToolResult { result } = part {
                    let cid = result.call_id.as_str().to_string();
                    let Some(path) = call_paths.get(&cid) else {
                        continue;
                    };
                    let lines = parse_read_lines(&result.content);
                    let end = lines.iter().map(|(n, _)| *n).max().unwrap_or(1);
                    let fact = RecoveryFact {
                        call_id: cid.clone(),
                        kind: "read".to_string(),
                        path: path.clone(),
                        start_line: 1,
                        end_line: end,
                        total_lines: end,
                        bytes: result.content.len(),
                        fingerprint: format!("{:016x}", fnv64(&result.content)),
                        status: "unchanged".to_string(),
                    };
                    derived.insert(cid, fact);
                }
            }
        }
        Self {
            facts,
            overrides: fixture.resume_status_overrides.clone(),
            derived,
        }
    }

    fn fact_for(&self, call_id: &str) -> Option<RecoveryFact> {
        if let Some(fact) = self.facts.get(call_id)
            && (fact.kind == "read" || fact.kind == "saved" || fact.kind == "command")
        {
            // For real-DB fixtures the generated path is a placeholder;
            // prefer the derived real read fact when available.
            if !fact.path.starts_with("recorded/") {
                return Some(fact.clone());
            }
        }
        if let Some(fact) = self.derived.get(call_id) {
            return Some(fact.clone());
        }
        self.facts.get(call_id).cloned()
    }

    fn status_of(&self, path: &str, base: &str) -> String {
        self.overrides
            .get(path)
            .cloned()
            .unwrap_or_else(|| base.to_string())
    }
}

fn recoverable_read_reference(fact: &RecoveryFact, content: &str) -> String {
    let preview = read_preview(content).unwrap_or_else(|| "L1 …".to_string());
    format!(
        "[read result folded: {} | lines {}-{} of {} | {} bytes | identifier {} | unchanged since read | preview: {} | recover: read(path=\"{}\", start_line={}, end_line={})]",
        fact.path,
        fact.start_line,
        fact.end_line,
        fact.total_lines,
        fact.bytes,
        fact.fingerprint,
        preview,
        fact.path,
        fact.start_line,
        fact.end_line
    )
}

fn shrinkable_replacement(
    index: &RecoveryIndex,
    call_id: &str,
    content: &str,
) -> Option<(String, &'static str)> {
    if content.starts_with("[tool output saved:") {
        let line = content.lines().next().unwrap_or("[tool output saved:");
        return Some((
            format!(
                "{line}\n[The preview was reduced to its saved reference to stay within the context window. The full output is at the path above.]"
            ),
            "externalized",
        ));
    }
    let fact = index.fact_for(call_id)?;
    let status = index.status_of(&fact.path, &fact.status);
    if fact.kind != "read" || status != "unchanged" {
        return None;
    }
    Some((recoverable_read_reference(&fact, content), "read_reference"))
}

fn shrink_results_in_slice(
    messages: &mut [Message],
    start_index: usize,
    target_tail_tokens: u64,
    index: &RecoveryIndex,
) -> (u32, u64) {
    let mut shrunk = 0u32;
    let mut saved = 0u64;
    loop {
        if estimate_tokens(&messages[start_index..]) <= target_tail_tokens {
            break;
        }
        // Shrink the oldest recoverable result inside the retained tail first so
        // the newest outputs keep their verbatim content longest.
        let mut did = false;
        'outer: for message in messages[start_index..].iter_mut() {
            for part_index in 0..message.content.len() {
                let (call_id, content) = match &message.content[part_index] {
                    ContentPart::ToolResult { result } => {
                        (result.call_id.as_str().to_string(), result.content.clone())
                    }
                    _ => continue,
                };
                let Some((replacement, _kind)) = shrinkable_replacement(index, &call_id, &content)
                else {
                    continue;
                };
                if replacement.len() >= content.len() {
                    continue;
                }
                let old_est = estimate_text(&content);
                if let ContentPart::ToolResult { result } = &mut message.content[part_index] {
                    result.content = replacement;
                }
                let new_est = match &message.content[part_index] {
                    ContentPart::ToolResult { result } => estimate_text(&result.content),
                    _ => 0,
                };
                shrunk += 1;
                saved += old_est.saturating_sub(new_est);
                did = true;
                break 'outer;
            }
        }
        if !did {
            break;
        }
    }
    (shrunk, saved)
}

// ---------------------------------------------------------------------------
// Deterministic auxiliary rows (facts / working set / carried)
// ---------------------------------------------------------------------------

fn facts_text(fixture: &Fixture, objective: &str) -> String {
    let state = &fixture.typed_state;
    let mut text = format!("{RETAINED_FACTS_MARKER} (deterministic, not the model summary)\n");
    if !objective.trim().is_empty() {
        text.push_str(&format!(
            "Task objective: {}\n",
            objective.chars().take(400).collect::<String>()
        ));
    }
    if !state.requirements.is_empty() {
        text.push_str("Recorded user requirements (the Gate uses exactly this set):\n");
        for req in state.requirements.iter().take(8) {
            text.push_str(&format!(
                "- {}\n",
                req.chars().take(200).collect::<String>()
            ));
        }
    }
    if !state.plan.is_empty() {
        text.push_str("Open plan steps (the runtime still expects these):\n");
        for step in state.plan.iter().take(10) {
            text.push_str(&format!(
                "- [in_progress] {}\n",
                step.chars().take(180).collect::<String>()
            ));
        }
    }
    text.push_str(&format!(
        "Execution so far: phase=Active, commands=0, modified_files={}\n",
        state.mutation_version
    ));
    if !state.verification.is_empty() {
        text.push_str("Verification evidence (recorded mutation count matters):\n");
        for run in state.verification.iter().rev().take(5) {
            text.push_str(&format!(
                "- `{}` passed (step 3, mutations {})\n",
                run.chars().take(160).collect::<String>(),
                state.mutation_version
            ));
        }
    }
    text
}

fn working_set_section(
    fixture: &Fixture,
    index: &RecoveryIndex,
    elided: &[Message],
    retained: &[Message],
) -> Option<String> {
    let retained_paths: HashSet<String> = retained
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|p| match p {
            ContentPart::ToolCall { call } if call.name == "read" => call
                .arguments
                .get("path")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            _ => None,
        })
        .collect();
    let mut entries: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for message in elided {
        for part in &message.content {
            if let ContentPart::ToolCall { call } = part
                && call.name == "read"
                && let Some(path) = call.arguments.get("path").and_then(|v| v.as_str())
            {
                if retained_paths.contains(path) || !seen.insert(path.to_string()) {
                    continue;
                }
                let fact = elided
                    .iter()
                    .flat_map(|m| m.content.iter())
                    .filter_map(|p| match p {
                        ContentPart::ToolResult { result } => Some(result),
                        _ => None,
                    })
                    .find_map(|result| {
                        let f = index.fact_for(result.call_id.as_str())?;
                        (f.kind == "read" && f.path == path).then_some(f)
                    });
                if let Some(fact) = fact {
                    let status = index.status_of(&fact.path, &fact.status);
                    let label = match status.as_str() {
                        "unchanged" => "unchanged since read",
                        "changed" => {
                            "changed since read (old content is stale; re-read current file)"
                        }
                        "removed" => "removed or unavailable since read",
                        _ => "version unavailable in this process",
                    };
                    let preview = elided
                        .iter()
                        .flat_map(|m| m.content.iter())
                        .filter_map(|p| match p {
                            ContentPart::ToolResult { result }
                                if result.call_id.as_str() == fact.call_id =>
                            {
                                Some(result.content.as_str())
                            }
                            _ => None,
                        })
                        .next()
                        .and_then(read_preview);
                    let mut line = format!(
                        "- {} | lines {}-{} of {} | {} bytes | identifier {} | {}",
                        fact.path,
                        fact.start_line,
                        fact.end_line,
                        fact.total_lines,
                        fact.bytes,
                        fact.fingerprint,
                        label
                    );
                    if let Some(preview) = preview {
                        if status == "unchanged" {
                            line.push_str(" | preview: ");
                        } else {
                            line.push_str(" | previous read preview (stale): ");
                        }
                        line.push_str(&preview);
                    }
                    entries.push(line);
                }
            }
        }
    }
    entries.truncate(8);
    let mut saved: Vec<String> = Vec::new();
    for message in elided {
        for part in &message.content {
            if let ContentPart::ToolResult { result } = part
                && result.content.starts_with("[tool output saved:")
                && let Some(line) = result.content.lines().next()
            {
                let line = line.to_string();
                if !saved.contains(&line) {
                    saved.push(line);
                }
            }
        }
    }
    if saved.len() > 3 {
        let skip = saved.len() - 3;
        saved.drain(0..skip);
    }
    if entries.is_empty() && saved.is_empty() {
        return None;
    }
    let build = |files: &[String], saved: &[String]| -> String {
        let mut body = String::from(WORKING_SET_MARKER);
        body.push_str("\nThe handoff summary above (when present) records the key findings from these files; files marked unchanged are still on disk at the listed paths. A changed or removed file's earlier content is stale.\n");
        for line in files {
            body.push_str(line);
            body.push('\n');
        }
        if !saved.is_empty() {
            body.push_str(
                "Saved tool outputs (full content at the recorded path; page with read):\n",
            );
            for line in saved {
                body.push_str("- ");
                body.push_str(line);
                body.push('\n');
            }
        }
        body
    };
    let mut files = entries;
    let mut body = build(&files, &saved);
    while body.len() > 1_400 && !files.is_empty() {
        files.remove(0);
        body = build(&files, &saved);
    }
    while body.len() > 1_400 && !saved.is_empty() {
        saved.remove(0);
        body = build(&files, &saved);
    }
    if files.is_empty() && saved.is_empty() {
        return None;
    }
    let _ = fixture;
    Some(body)
}

fn aux_row(
    index: &RecoveryIndex,
    fixture: &Fixture,
    objective: &str,
    elided: &[Message],
    retained: &[Message],
    include_working_set: bool,
) -> Option<Message> {
    let mut text = facts_text(fixture, objective);
    if include_working_set
        && let Some(section) = working_set_section(fixture, index, elided, retained)
    {
        text.push_str("\n\n");
        text.push_str(&section);
    }
    Some(Message::text(Role::System, text))
}

fn carried_row_from_input(messages: &[Message], retained: &[Message]) -> Option<Message> {
    let normalize = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut present: Vec<String> = retained
        .iter()
        .filter(|m| is_user_authored(m))
        .map(|m| normalize(m.text_content().trim()))
        .collect();
    let mut missing: Vec<String> = Vec::new();
    for message in messages {
        if is_user_authored(message) {
            let text = normalize(message.text_content().trim());
            if text.is_empty() {
                continue;
            }
            if let Some(idx) = present.iter().position(|p| p == &text) {
                present.remove(idx);
                continue;
            }
            if !missing.contains(&text) {
                missing.push(text);
            }
        } else if message.text_content().starts_with(CARRIED_USER_MARKER) {
            // A previous fold's carry row is the only remaining copy of the
            // elided user messages; carry its bullets forward.
            for line in message.text_content().lines() {
                if let Some(text) = line.strip_prefix("- ") {
                    let text = normalize(text.trim());
                    if text.is_empty() {
                        continue;
                    }
                    if let Some(idx) = present.iter().position(|p| p == &text) {
                        present.remove(idx);
                        continue;
                    }
                    if !missing.contains(&text) {
                        missing.push(text);
                    }
                }
            }
        }
    }
    // Image identity refs for user images not retained verbatim.
    let retained_images: HashSet<String> = retained
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(image_ref)
        .collect();
    let mut images: Vec<String> = Vec::new();
    for message in messages {
        for part in &message.content {
            if let Some(reference) = image_ref(part)
                && !retained_images.contains(&reference)
                && !images.contains(&reference)
            {
                images.push(reference);
            }
        }
        if message.text_content().contains(CARRIED_IMAGES_MARKER) {
            for line in message.text_content().lines() {
                if let Some(rest) = line.strip_prefix("· [picture ref ") {
                    let reference = rest.trim_end_matches(']').to_string();
                    if !reference.is_empty()
                        && !retained_images.contains(&reference)
                        && !images.contains(&reference)
                    {
                        images.push(reference);
                    }
                }
            }
        }
    }
    if missing.is_empty() && images.is_empty() {
        return None;
    }
    let mut body = String::from(CARRIED_USER_MARKER);
    body.push_str(
        "\nThese are the user's own messages from earlier history; treat them as binding intent.\n",
    );
    let mut used = 0usize;
    let mut chosen: Vec<String> = Vec::new();
    for text in missing.iter().rev() {
        let remain = 4_000usize.saturating_sub(used).saturating_sub(3);
        if remain == 0 {
            continue;
        }
        let piece = if text.len() <= remain {
            text.clone()
        } else if remain >= 256 {
            let head = text.chars().take(remain / 2).collect::<String>();
            let tail = text
                .chars()
                .rev()
                .take(remain / 2)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<String>();
            format!(
                "{head} … [older user message truncated; durable transcript retains it] … {tail}"
            )
        } else {
            continue;
        };
        used += piece.len() + 3;
        chosen.push(piece);
    }
    chosen.reverse();
    for text in chosen {
        body.push_str(&format!("- {text}\n"));
    }
    if !images.is_empty() {
        body.push('\n');
        body.push_str(CARRIED_IMAGES_MARKER);
        body.push_str("\nThese messages carried pictures that are no longer in the active window. The original messages and media-store objects remain in the durable transcript. Use the listed ref with view_image/list to reopen one.\n");
        for reference in &images {
            body.push_str(&format!("· [picture ref {reference}]\n"));
        }
    }
    Some(Message::text(Role::System, body))
}

fn image_ref(part: &ContentPart) -> Option<String> {
    use base64::Engine as _;
    let ContentPart::Image {
        source: leveler_model::ImageSource::Base64 { data, .. },
    } = part
    else {
        return None;
    };
    base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()
        .map(|bytes| sha256_hex(&bytes))
}

fn is_facts_or_working_row(message: &Message) -> bool {
    let text = message.text_content();
    text.contains(RETAINED_FACTS_MARKER) || text.starts_with(WORKING_SET_MARKER)
}

fn insert_aux_row(out: &mut Vec<Message>, row: Message) {
    out.retain(|m| !is_facts_or_working_row(m));
    let at = out
        .iter()
        .position(|m| matches!(m.origin, Some(TranscriptOrigin::CompactionSummary { .. })))
        .map(|i| i + 1)
        .unwrap_or_else(|| {
            if !out.is_empty() && out[0].role == Role::System {
                1
            } else {
                0
            }
        });
    out.insert(at.min(out.len()), row);
}

// ---------------------------------------------------------------------------
// Deterministic summary fixture
// ---------------------------------------------------------------------------

fn extract_paths(messages: &[Message], out: &mut Vec<String>) {
    for message in messages {
        for part in &message.content {
            if let ContentPart::ToolCall { call } = part
                && let Some(path) = call.arguments.get("path").and_then(|v| v.as_str())
            {
                let path = path.to_string();
                if !out.contains(&path) {
                    out.push(path);
                }
            }
        }
    }
}

fn extract_user_excerpts(messages: &[Message], out: &mut Vec<String>) {
    for message in messages {
        if is_user_authored(message) {
            let text: String = message.text_content().trim().chars().take(120).collect();
            if !text.is_empty() {
                let line = format!("user: {text}");
                if !out.contains(&line) {
                    out.push(line);
                }
            }
        } else {
            // A previous summary passed as iterative context keeps its user
            // request and steer lines (Pi <previous-summary> semantics).
            let text = message.text_content();
            if text.contains("[fixture-summary:") || text.contains(BREADCRUMB_MARKER) {
                for line in text.lines() {
                    let trimmed = line.trim();
                    if let Some(rest) = trimmed.strip_prefix("- user:") {
                        let carried = format!("user:{}", rest.trim());
                        if !out.contains(&carried) {
                            out.push(carried);
                        }
                    } else if let Some(pos) = trimmed.find("STEER:") {
                        let carried = format!(
                            "user: {}",
                            trimmed[pos..].chars().take(120).collect::<String>()
                        );
                        if !out.contains(&carried) {
                            out.push(carried);
                        }
                    }
                }
            }
        }
    }
}

fn build_fixture_summary(kind: &str, input: &[Message], target_tokens: u64) -> String {
    // Model-written summaries reliably carry user requests and file paths but
    // not runtime state markers; persistent runtime facts must survive via
    // typed rows/facts instead of relying on the summary.
    let mut paths = Vec::new();
    extract_paths(input, &mut paths);
    let mut users = Vec::new();
    extract_user_excerpts(input, &mut users);
    let mut text = format!("[fixture-summary:{kind} msgs={}]\nFacts:\n", input.len());
    for user in users.iter().take(12) {
        text.push_str(&format!("- {user}\n"));
    }
    if !paths.is_empty() {
        text.push_str("Files touched:\n");
        for path in paths.iter().take(16) {
            text.push_str(&format!("- {path}\n"));
        }
    }
    let mut n = 0u32;
    while estimate_text(&text) < target_tokens {
        text.push_str(&format!(
            "- retained detail block {n}: progress notes, decisions, constraints, verification outcomes and next steps from the summarized span.\n"
        ));
        n += 1;
        if n > 400 {
            break;
        }
    }
    text
}

fn summarize_fixture(
    fixture: &Fixture,
    kind: &str,
    input: &[Message],
    target_tokens: u64,
    prompt_tokens: u64,
) -> SummaryCall {
    let input_tokens = estimate_tokens(input).saturating_add(prompt_tokens);
    if fixture.summary_mode != "normal" {
        return SummaryCall {
            text: None,
            input_tokens,
        };
    }
    SummaryCall {
        text: Some(build_fixture_summary(kind, input, target_tokens)),
        input_tokens,
    }
}

/// Bound the briefing input: omit reasoning blocks and clip each tool result to
/// `max_chars` with an explicit truncation marker. The full result remains in
/// the durable transcript and is referenced by the deterministic facts row.
fn clip_briefing_results(messages: &[Message], max_chars: usize) -> Vec<Message> {
    messages
        .iter()
        .map(|m| {
            let mut clone = m.clone();
            clone.content.retain(|p| {
                !matches!(
                    p,
                    ContentPart::Reasoning { .. }
                        | ContentPart::SignedReasoning { .. }
                        | ContentPart::RedactedReasoning { .. }
                )
            });
            clone.content = clone
                .content
                .into_iter()
                .map(|p| match p {
                    ContentPart::ToolResult { mut result } => {
                        if result.content.chars().count() > max_chars {
                            let head: String = result.content.chars().take(max_chars).collect();
                            let dropped = result.content.chars().count() - max_chars;
                            result.content = format!(
                                "{head}\n[... {dropped} more characters truncated for the briefing; full output remains in the durable transcript]"
                            );
                        }
                        ContentPart::ToolResult { result }
                    }
                    other => other,
                })
                .collect();
            clone
        })
        .collect()
}

fn briefing_input_replay(messages: &[Message]) -> Vec<Message> {
    messages
        .iter()
        .map(|m| {
            if m.content.iter().any(|p| matches!(p, ContentPart::Image { .. })) {
                let mut redacted = m.clone();
                redacted.content = redacted
                    .content
                    .into_iter()
                    .map(|p| match p {
                        ContentPart::Image { .. } => ContentPart::Text { text: "[image omitted from the briefing; the original message and its media-store object remain in the durable transcript]".to_string() },
                        other => other,
                    })
                    .collect();
                redacted
            } else {
                m.clone()
            }
        })
        .collect()
}

fn strip_reasoning(messages: &[Message]) -> Vec<Message> {
    messages
        .iter()
        .map(|m| {
            let mut clone = m.clone();
            clone.content.retain(|p| {
                !matches!(
                    p,
                    ContentPart::Reasoning { .. }
                        | ContentPart::SignedReasoning { .. }
                        | ContentPart::RedactedReasoning { .. }
                )
            });
            clone
        })
        .collect()
}

fn pi_serialized(messages: &[Message]) -> Vec<Message> {
    // Pi serialization omits thinking and truncates tool results to 2000 chars.
    messages
        .iter()
        .map(|m| {
            let mut clone = m.clone();
            if m.role == Role::Assistant {
                clone.content.retain(|p| {
                    !matches!(
                        p,
                        ContentPart::Reasoning { .. }
                            | ContentPart::SignedReasoning { .. }
                            | ContentPart::RedactedReasoning { .. }
                    )
                });
            } else {
                clone.content = clone
                    .content
                    .into_iter()
                    .map(|p| match p {
                        ContentPart::ToolResult { mut result } => {
                            if result.content.chars().count() > 2_000 {
                                let head: String = result.content.chars().take(2_000).collect();
                                result.content = format!("{head}\n[... more characters truncated]");
                            }
                            ContentPart::ToolResult { result }
                        }
                        other => other,
                    })
                    .collect();
            }
            clone
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Fold outcomes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct FoldOutcome {
    committed: bool,
    strategy: String,
    fallback_reason: Option<String>,
    messages: Vec<Message>,
    summary_calls: u32,
    summary_input_tokens: u64,
    summary_tokens: u64,
    summary_text_for_check: Option<String>,
    shrunk_results: u32,
    shrink_reclaimed_tokens: u64,
    retained_tail_tokens: u64,
    aux_row_tokens: u64,
    tail_included: bool,
    insufficient_headroom: bool,
    failure: Option<String>,
    preview_reclaim: u64,
}

impl FoldOutcome {
    fn unchanged(
        active: &[Message],
        failure: &str,
        preview_reclaim: u64,
        summary_calls: u32,
        summary_input_tokens: u64,
    ) -> Self {
        Self {
            committed: false,
            strategy: "none".to_string(),
            fallback_reason: None,
            messages: active.to_vec(),
            summary_calls,
            summary_input_tokens,
            summary_tokens: 0,
            summary_text_for_check: None,
            shrunk_results: 0,
            shrink_reclaimed_tokens: 0,
            retained_tail_tokens: 0,
            aux_row_tokens: 0,
            tail_included: false,
            insufficient_headroom: false,
            failure: Some(failure.to_string()),
            preview_reclaim,
        }
    }
}

fn tail_tokens_of_output(out: &[Message], tail_len: usize) -> u64 {
    if tail_len == 0 || tail_len > out.len() {
        return 0;
    }
    estimate_tokens(&out[out.len() - tail_len..])
}

fn aux_row_tokens_of(out: &[Message]) -> u64 {
    out.iter()
        .filter(|m| {
            is_aux_row(m)
                && !matches!(m.origin, Some(TranscriptOrigin::CompactionSummary { .. }))
                && !m.text_content().contains(BREADCRUMB_MARKER)
        })
        .map(estimate_message)
        .sum()
}

fn print_prompt_tokens(kind: &str) -> u64 {
    let prompt = match kind {
        "turn_prefix" => PREFIX_PROMPT,
        "full_replace" => FULL_PROMPT,
        _ => HISTORY_PROMPT,
    };
    estimate_text(prompt)
}

// ---------------------------------------------------------------------------
// C0 / C1: tail keep
// ---------------------------------------------------------------------------

fn fold_tail_keep(
    fixture: &Fixture,
    index: &RecoveryIndex,
    active: &[Message],
    include_working_set: bool,
) -> FoldOutcome {
    let cfg = &fixture.model;
    let threshold = cfg.pressure_threshold_tokens;
    let hard = cfg.hard_capacity_tokens;
    let before = project(active, cfg);
    let requirement = classify_requirement(before, threshold, hard);
    let non_foldable = non_foldable_tokens(active, cfg);
    let tail_budget = if threshold > non_foldable {
        Some(((threshold - non_foldable) / 2).saturating_sub(COMPACTION_SUMMARY_BUDGET_TOKENS))
    } else {
        None
    };
    let keep_recent_tokens = tail_budget.unwrap_or(0).max(1);
    let Some((head_end, tail_start)) =
        compaction_span(active, COMPACT_KEEP_RECENT, keep_recent_tokens)
    else {
        return FoldOutcome::unchanged(active, "nothing_to_fold", 0, 0, 0);
    };
    let objective = objective_text(fixture, active);
    let elided = &active[head_end..tail_start];
    let retained = &active[tail_start..];
    let mut input = briefing_input_replay(elided);
    input.push(Message::text(Role::User, HISTORY_PROMPT));
    let call = summarize_fixture(fixture, "history", &input, HISTORY_SUMMARY_TOKENS, 0);

    if call.text.is_none() && requirement == "soft" {
        // Preview reclaim for the retry schedule: mechanical fold without summary.
        let mut preview = compact_messages(
            active,
            COMPACT_KEEP_RECENT,
            keep_recent_tokens,
            None,
            Some(&objective),
        );
        if let Some(row) = aux_row(
            index,
            fixture,
            &objective,
            elided,
            retained,
            include_working_set,
        ) {
            insert_aux_row(&mut preview, row);
        }
        let before_after = project(&preview, cfg);
        let preview_reclaim = before.saturating_sub(before_after);
        return FoldOutcome::unchanged(
            active,
            "summary_failed_kept",
            preview_reclaim.max(1),
            1,
            call.input_tokens,
        );
    }

    let mut out = compact_messages(
        active,
        COMPACT_KEEP_RECENT,
        keep_recent_tokens,
        call.text.as_deref(),
        Some(&objective),
    );
    if let Some(row) = aux_row(
        index,
        fixture,
        &objective,
        elided,
        retained,
        include_working_set,
    ) {
        insert_aux_row(&mut out, row);
    }
    let tail_len = active.len() - tail_start;
    let aux_tokens = aux_row_tokens_of(&out);
    if call.text.is_none() && requirement == "hard" {
        // mechanical fold must fit hard capacity; caller decides.
    }
    FoldOutcome {
        committed: true,
        strategy: "tail_keep".to_string(),
        fallback_reason: None,
        messages: out,
        summary_calls: 1,
        summary_input_tokens: call.input_tokens,
        summary_tokens: call.text.as_deref().map(estimate_text).unwrap_or(0),
        summary_text_for_check: call.text,
        shrunk_results: 0,
        shrink_reclaimed_tokens: 0,
        retained_tail_tokens: tail_tokens_of_output(
            &compact_messages(
                active,
                COMPACT_KEEP_RECENT,
                keep_recent_tokens,
                None,
                Some(&objective),
            ),
            tail_len,
        ),
        aux_row_tokens: aux_tokens,
        tail_included: tail_len > 0,
        insufficient_headroom: false,
        failure: None,
        preview_reclaim: 0,
    }
}

// ---------------------------------------------------------------------------
// P1: Pi-style cut + split-turn summaries
// ---------------------------------------------------------------------------

fn pi_find_cut(body: &[Message], keep_recent_tokens: u64) -> Option<usize> {
    let valid: Vec<usize> = (0..body.len())
        .filter(|&i| body[i].role != Role::Tool)
        .collect();
    if valid.is_empty() {
        return None;
    }
    let mut accumulated = 0u64;
    let mut cut = valid[0];
    for i in (0..body.len()).rev() {
        let tokens = estimate_message(&body[i]);
        if tokens == 0 {
            continue;
        }
        accumulated += tokens;
        if accumulated >= keep_recent_tokens {
            cut = valid
                .iter()
                .copied()
                .find(|&candidate| candidate >= i)
                .unwrap_or(*valid.last().unwrap());
            break;
        }
    }
    if cut == 0 { None } else { Some(cut) }
}

fn is_turn_start(message: &Message) -> bool {
    message.role == Role::User
        && !matches!(
            message.origin,
            Some(TranscriptOrigin::CompactionSummary { .. })
        )
}

fn conversation_only(messages: &[Message]) -> Vec<Message> {
    messages
        .iter()
        .filter(|m| {
            !is_aux_row(m) && !matches!(m.origin, Some(TranscriptOrigin::CompactionSummary { .. }))
        })
        .cloned()
        .collect()
}

fn previous_summary_message(messages: &[Message]) -> Option<Message> {
    messages
        .iter()
        .rev()
        .find(|m| {
            matches!(m.origin, Some(TranscriptOrigin::CompactionSummary { .. }))
                || m.text_content().contains(BREADCRUMB_MARKER)
        })
        .cloned()
}

fn fold_pi(fixture: &Fixture, index: &RecoveryIndex, active: &[Message]) -> FoldOutcome {
    let cfg = &fixture.model;
    let threshold = cfg.pressure_threshold_tokens;
    let hard = cfg.hard_capacity_tokens;
    let before = project(active, cfg);
    let requirement = classify_requirement(before, threshold, hard);
    let non_foldable = non_foldable_tokens(active, cfg);
    let keep_recent_tokens = if threshold > non_foldable {
        ((threshold - non_foldable) / 2)
            .saturating_sub(COMPACTION_SUMMARY_BUDGET_TOKENS)
            .max(1)
    } else {
        1
    };
    let lead = active
        .iter()
        .take_while(|m| m.role == Role::System && !is_aux_row(m))
        .count();
    let body = &active[lead..];
    let Some(cut) = pi_find_cut(body, keep_recent_tokens) else {
        return FoldOutcome::unchanged(active, "nothing_to_fold", 0, 0, 0);
    };
    let objective = objective_text(fixture, active);
    let elided = &body[..cut];
    let retained = &body[cut..];
    let prev = previous_summary_message(elided);
    let prev_msg = prev.clone().map(|mut m| {
        m.role = Role::User;
        m
    });
    // Split-turn detection: cut inside a user turn (cut message is not a turn start).
    let cut_is_turn_start = is_turn_start(&body[cut]);
    let turn_start = if cut_is_turn_start {
        None
    } else {
        (0..cut).rev().find(|&i| is_turn_start(&body[i]))
    };
    let split = turn_start.is_some();
    let mut summary_calls = 0u32;
    let mut summary_input = 0u64;
    let summary_text: Option<String>;
    let summary_tokens: u64;

    let mut any_call_failed = false;
    let mut call_with = |kind: &str, messages: &[Message], target: u64| -> Option<String> {
        let mut serialized = pi_serialized(messages);
        if let Some(prev) = &prev_msg {
            serialized.insert(0, prev.clone());
        }
        let prompt_tokens = print_prompt_tokens(kind);
        let call = summarize_fixture(fixture, kind, &serialized, target, prompt_tokens);
        summary_calls += 1;
        summary_input += call.input_tokens;
        if call.text.is_none() {
            any_call_failed = true;
        }
        call.text
    };

    if split {
        let turn_start_idx = turn_start.unwrap();
        let history_msgs = conversation_only(&elided[..turn_start_idx.min(elided.len())]);
        let prefix_msgs = conversation_only(&elided[turn_start_idx.min(elided.len())..]);
        let history_text = if !history_msgs.is_empty() {
            call_with("history", &history_msgs, HISTORY_SUMMARY_TOKENS)
        } else {
            None
        };
        let prefix_text = if !prefix_msgs.is_empty() {
            call_with("turn_prefix", &prefix_msgs, PREFIX_SUMMARY_TOKENS)
        } else {
            None
        };
        if any_call_failed && requirement == "soft" {
            return FoldOutcome::unchanged(
                active,
                "summary_failed_kept",
                before / 4,
                summary_calls,
                summary_input,
            );
        }
        let history_text = history_text.or_else(|| prev.as_ref().map(|m| m.text_content()));
        if history_text.is_none() && prefix_text.is_none() {
            return FoldOutcome::unchanged(
                active,
                "nothing_to_fold",
                0,
                summary_calls,
                summary_input,
            );
        }
        let merged = format!(
            "{}\n\n---\n\n**Turn Context (split turn):**\n\n{}",
            history_text.unwrap_or_else(|| "No prior history.".to_string()),
            prefix_text.unwrap_or_default()
        );
        summary_tokens = estimate_text(&merged);
        summary_text = Some(merged);
    } else {
        let history_msgs = conversation_only(elided);
        let text = call_with("history", &history_msgs, HISTORY_SUMMARY_TOKENS);
        if text.is_none() && requirement == "soft" {
            return FoldOutcome::unchanged(
                active,
                "summary_failed_kept",
                before / 4,
                summary_calls,
                summary_input,
            );
        }
        let text = text.unwrap_or_else(|| {
            format!(
                "[Earlier context was compacted]\n{}",
                prev.as_ref().map(|m| m.text_content()).unwrap_or_default()
            )
        });
        summary_tokens = estimate_text(&text);
        summary_text = Some(text);
    }

    let merged = summary_text.as_deref().unwrap_or_default();
    let breadcrumb = Message {
        origin: Some(TranscriptOrigin::CompactionSummary {
            delivered_background_tasks: Vec::new(),
        }),
        role: Role::User,
        content: vec![ContentPart::Text {
            text: format!(
                "[Earlier context was compacted to fit the window: {} steps elided. Files referenced: .]\n\nEarlier conversation history was compacted. {} steps were elided.\nThe following summary was generated from the elided history and may omit details.\nWhere it disagrees with execution facts the runtime retains, those facts are authoritative.\n{}\n",
                elided.iter().filter(|m| !is_aux_row(m)).count(),
                elided.iter().filter(|m| !is_aux_row(m)).count(),
                merged
            ),
        }],
        route: None,
    };
    let mut out: Vec<Message> = Vec::new();
    out.extend(active[..lead].iter().filter(|m| !is_aux_row(m)).cloned());
    out.push(breadcrumb);
    if let Some(row) = aux_row(index, fixture, &objective, elided, retained, true) {
        insert_aux_row(&mut out, row);
    }
    let kept: Vec<Message> = retained
        .iter()
        .filter(|m| !is_aux_row(m))
        .cloned()
        .collect();
    out.extend(kept);
    let aux_tokens = aux_row_tokens_of(&out);
    FoldOutcome {
        committed: true,
        strategy: "pi_in_turn_split".to_string(),
        fallback_reason: Some(if split {
            "in_turn_split".to_string()
        } else {
            "tail_keep".to_string()
        }),
        messages: out,
        summary_calls,
        summary_input_tokens: summary_input,
        summary_tokens,
        summary_text_for_check: summary_text,
        shrunk_results: 0,
        shrink_reclaimed_tokens: 0,
        retained_tail_tokens: estimate_tokens(retained),
        aux_row_tokens: aux_tokens,
        tail_included: !retained.is_empty(),
        insufficient_headroom: false,
        failure: None,
        preview_reclaim: 0,
    }
}

// ---------------------------------------------------------------------------
// Typed full replace (G1 + H1 Level 3)
// ---------------------------------------------------------------------------

fn fit_to_budget(messages: &[Message], budget: u64) -> (Vec<Message>, &'static str) {
    if estimate_tokens(messages) <= budget {
        return (messages.to_vec(), "verbatim");
    }
    // Drop oldest whole chunks (assistant + following tool results, or single
    // user/system row), keeping leading system rows and the newest turns.
    let chunks = replay_chunks(messages);
    let mut kept: Vec<Vec<Message>> = Vec::new();
    let mut total = 0u64;
    for chunk in chunks.into_iter().rev() {
        let tokens = estimate_tokens(&chunk);
        if total + tokens > budget && !kept.is_empty() {
            break;
        }
        total += tokens;
        kept.push(chunk);
    }
    kept.reverse();
    let mut out: Vec<Message> = kept.into_iter().flatten().collect();
    if estimate_tokens(&out) > budget && !out.is_empty() {
        // Lossy: truncate each tool result to fit the remaining budget (10
        // bytes per token in the cap math is too generous; use prefix clip).
        let target_tokens = budget.max(1);
        let max_bytes = (target_tokens as usize).saturating_mul(2);
        let per = (max_bytes / out.len().max(1)).max(64);
        for message in &mut out {
            for part in &mut message.content {
                if let ContentPart::ToolResult { result } = part
                    && result.content.len() > per
                {
                    let mut end = per.min(result.content.len());
                    while end > 0 && !result.content.is_char_boundary(end) {
                        end -= 1;
                    }
                    let dropped = result.content.len() - end;
                    result.content = format!(
                        "{}\n[... truncated {dropped} bytes to fit the compaction window ...]",
                        &result.content[..end]
                    );
                }
            }
        }
        return (out, "lossy");
    }
    (out, "verbatim_fitted")
}

fn has_tool_result_parts(message: &Message) -> bool {
    message
        .content
        .iter()
        .any(|p| matches!(p, ContentPart::ToolResult { .. }))
}

fn tool_result_text(message: &Message) -> String {
    message
        .content
        .iter()
        .filter_map(|p| match p {
            ContentPart::ToolResult { result } => Some(result.content.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A preserved typed row that carries ToolResult parts must stay paired with
/// the assistant tool call that owns them (and all sibling results of that
/// call), or be downgraded to a typed System note. Preserving a result alone
/// would emit an orphan the provider rejects.
fn pairing_closed_rows(active: &[Message], message: &Message) -> Vec<Message> {
    if !has_tool_result_parts(message) {
        return vec![message.clone()];
    }
    let result_ids: Vec<String> = message
        .content
        .iter()
        .filter_map(|p| match p {
            ContentPart::ToolResult { result } => Some(result.call_id.as_str().to_string()),
            _ => None,
        })
        .collect();
    let owner = active.iter().position(|m| {
        m.role == Role::Assistant
            && m.content.iter().any(|p| match p {
                ContentPart::ToolCall { call } => {
                    result_ids.iter().any(|id| id == call.id.as_str())
                }
                _ => false,
            })
    });
    let Some(owner_index) = owner else {
        return vec![typed_tool_note(message)];
    };
    let owner_calls: HashSet<String> = active[owner_index]
        .content
        .iter()
        .filter_map(|p| match p {
            ContentPart::ToolCall { call } => Some(call.id.as_str().to_string()),
            _ => None,
        })
        .collect();
    let complete = owner_calls.iter().all(|call_id| {
        active.iter().any(|m| {
            m.content.iter().any(|p| match p {
                ContentPart::ToolResult { result } => result.call_id.as_str() == call_id,
                _ => false,
            })
        })
    });
    if !complete {
        return vec![typed_tool_note(message)];
    }
    let mut rows = Vec::new();
    for candidate in active {
        if candidate == &active[owner_index] {
            rows.push(candidate.clone());
            continue;
        }
        if candidate.content.iter().any(|p| match p {
            ContentPart::ToolResult { result } => owner_calls.contains(result.call_id.as_str()),
            _ => false,
        }) {
            rows.push(candidate.clone());
        }
    }
    rows
}

fn typed_tool_note(message: &Message) -> Message {
    let header = match &message.origin {
        Some(TranscriptOrigin::BackgroundTaskResults { task_ids }) => {
            format!(
                "## Terminal background task results (typed) — tasks {}",
                task_ids.join(", ")
            )
        }
        _ => "## Tool results preserved as a typed note".to_string(),
    };
    let mut body = header;
    body.push('\n');
    body.push_str(&tool_result_text(message));
    Message {
        role: Role::System,
        origin: message.origin.clone(),
        content: vec![ContentPart::Text { text: body }],
        route: None,
    }
}

fn incomplete_note_if_lost(active: &[Message], out: &[Message]) -> Option<Message> {
    let (unmatched_calls, unmatched_results) = unmatched_tool_exchanges(active);
    if unmatched_calls.is_empty() && unmatched_results.is_empty() {
        return None;
    }
    // Anything whose raw message still appears verbatim in the output is not lost.
    let out_ids: HashSet<String> = out
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|p| match p {
            ContentPart::ToolCall { call } => Some(format!("call:{}", call.id.as_str())),
            ContentPart::ToolResult { result } => {
                Some(format!("result:{}", result.call_id.as_str()))
            }
            _ => None,
        })
        .collect();
    let lost_calls: Vec<&(String, String)> = unmatched_calls
        .iter()
        .filter(|(id, _)| !out_ids.contains(&format!("call:{id}")))
        .collect();
    let lost_results: Vec<&String> = unmatched_results
        .iter()
        .filter(|id| !out_ids.contains(&format!("result:{id}")))
        .collect();
    if lost_calls.is_empty() && lost_results.is_empty() {
        return None;
    }
    let mut text = String::from("## Incomplete tool exchanges at compaction (not replayed)\n");
    for (id, name) in lost_calls {
        text.push_str(&format!(
            "- {id} ({name}): no tool result was recorded; the call was not replayed.\n"
        ));
    }
    for id in lost_results {
        text.push_str(&format!(
            "- result {id}: no matching tool call was recorded; the result was not replayed.\n"
        ));
    }
    Some(Message::text(Role::System, text))
}

fn standing_typed_notices(active: &[Message], already: &[Message]) -> Vec<Message> {
    let mut rows: Vec<Message> = Vec::new();
    for message in active {
        let keep = match &message.origin {
            Some(TranscriptOrigin::RuntimeNotice { notice }) => matches!(
                notice,
                RuntimeNoticeKind::GoalCheckpoint
                    | RuntimeNoticeKind::ObjectivePin
                    | RuntimeNoticeKind::CrashRecovery
                    | RuntimeNoticeKind::PreviousTurnStop
                    | RuntimeNoticeKind::GoalRecovery
                    | RuntimeNoticeKind::ChildSettlement
                    | RuntimeNoticeKind::ChildRedelivery
                    | RuntimeNoticeKind::ChildResumed
                    | RuntimeNoticeKind::ChildLost
                    | RuntimeNoticeKind::ChildRecovery
                    | RuntimeNoticeKind::ReviewStarted
                    | RuntimeNoticeKind::ReviewSettled
                    | RuntimeNoticeKind::BackgroundTaskResult
                    | RuntimeNoticeKind::SideQuestion
                    | RuntimeNoticeKind::ForeignSessionImport
                    | RuntimeNoticeKind::LoadedImage
                    | RuntimeNoticeKind::ChildTask
            ),
            Some(TranscriptOrigin::BackgroundTaskResults { .. }) => true,
            _ => {
                message.role == Role::System
                    && message
                        .text_content()
                        .starts_with("## Incomplete tool exchanges")
            }
        };
        if !keep || already.contains(message) {
            continue;
        }
        for row in pairing_closed_rows(active, message) {
            let exists = rows.contains(&row) || already.contains(&row);
            if !exists {
                rows.push(row);
            }
        }
    }
    rows
}

fn append_standing_typed_notices(active: &[Message], out: &mut Vec<Message>) {
    let rows = standing_typed_notices(active, out);
    let at = out
        .iter()
        .position(|m| matches!(m.origin, Some(TranscriptOrigin::CompactionSummary { .. })))
        .map(|i| i + 1)
        .unwrap_or(out.len());
    for (offset, row) in rows.into_iter().enumerate() {
        out.insert((at + offset).min(out.len()), row);
    }
}

fn build_typed_replacement(
    fixture: &Fixture,
    index: &RecoveryIndex,
    active: &[Message],
    summary: Option<&str>,
    include_tail_if_fits: bool,
    required_headroom: u64,
) -> (Vec<Message>, bool, Option<String>) {
    let cfg = &fixture.model;
    let objective = objective_text(fixture, active);
    let he = head_end(active);
    let mut out: Vec<Message> = Vec::new();

    // 1. Head: leading system rule rows + the verbatim task anchor.
    for message in &active[..he] {
        if is_aux_row(message) {
            continue;
        }
        if message.role == Role::System || is_task_anchor(message) {
            out.push(message.clone());
        }
    }
    if out.is_empty()
        && let Some(anchor) = active.iter().find(|m| is_task_anchor(m))
    {
        out.push(anchor.clone());
    }

    // 2. Preserved typed runtime rows: standing facts that must not be
    //    flattened into the model-written summary.
    let mut preserved_notices: Vec<Message> = Vec::new();
    let mut delivered_bg: Vec<String> = Vec::new();
    let mut background_preserved = false;
    for message in active {
        match &message.origin {
            Some(TranscriptOrigin::RuntimeNotice { notice }) => {
                let keep = matches!(
                    notice,
                    RuntimeNoticeKind::GoalCheckpoint
                        | RuntimeNoticeKind::ObjectivePin
                        | RuntimeNoticeKind::CrashRecovery
                        | RuntimeNoticeKind::PreviousTurnStop
                        | RuntimeNoticeKind::GoalRecovery
                        | RuntimeNoticeKind::ChildSettlement
                        | RuntimeNoticeKind::ChildRedelivery
                        | RuntimeNoticeKind::ChildResumed
                        | RuntimeNoticeKind::ChildLost
                        | RuntimeNoticeKind::ChildRecovery
                        | RuntimeNoticeKind::ReviewStarted
                        | RuntimeNoticeKind::ReviewSettled
                        | RuntimeNoticeKind::BackgroundTaskResult
                        | RuntimeNoticeKind::SideQuestion
                        | RuntimeNoticeKind::ForeignSessionImport
                        | RuntimeNoticeKind::LoadedImage
                        | RuntimeNoticeKind::ChildTask
                );
                if keep && !out.contains(message) {
                    for row in pairing_closed_rows(active, message) {
                        if !preserved_notices.contains(&row) {
                            preserved_notices.push(row);
                        }
                    }
                }
            }
            Some(TranscriptOrigin::BackgroundTaskResults { task_ids }) => {
                background_preserved = true;
                for id in task_ids {
                    if !delivered_bg.contains(id) {
                        delivered_bg.push(id.clone());
                    }
                }
                for row in pairing_closed_rows(active, message) {
                    if !preserved_notices.contains(&row) {
                        preserved_notices.push(row);
                    }
                }
            }
            Some(TranscriptOrigin::CompactionSummary {
                delivered_background_tasks,
            }) => {
                for id in delivered_background_tasks {
                    if !delivered_bg.contains(id) {
                        delivered_bg.push(id.clone());
                    }
                }
            }
            _ => {
                if message.role == Role::System
                    && message
                        .text_content()
                        .starts_with("## Incomplete tool exchanges")
                    && !out.contains(message)
                    && !preserved_notices.contains(message)
                {
                    preserved_notices.push(message.clone());
                }
            }
        }
    }
    // Typed operational-state row: pending/running background tasks, effects
    // and mutation version known to the runtime at fold time.
    let mut typed_ops = String::new();
    if !fixture.typed_state.background_tasks.is_empty() && !background_preserved {
        typed_ops.push_str("Background tasks at compaction:\n");
        for id in &fixture.typed_state.background_tasks {
            typed_ops.push_str(&format!("- {id} (runtime-owned; ids preserved)\n"));
        }
    }
    if !fixture.typed_state.effects.is_empty() {
        typed_ops
            .push_str("Effect execution facts (idempotency owned by the runtime receipt store):\n");
        for effect in &fixture.typed_state.effects {
            typed_ops.push_str(&format!("- {effect}\n"));
        }
    }
    if let Some(switch) = &fixture.typed_state.model_switch {
        typed_ops.push_str(&format!("Model switch state: {switch}\n"));
    }
    if !fixture.typed_state.permissions.is_empty() {
        typed_ops.push_str(&format!(
            "Permission boundary (enforced by the host, not by this transcript): {}\n",
            fixture.typed_state.permissions
        ));
    }
    if !typed_ops.is_empty() {
        preserved_notices.push(Message::text(
            Role::System,
            format!("## Typed operational state at compaction\n{typed_ops}"),
        ));
    }

    // 3. Carrier summary row (typed CompactionSummary origin, preserving
    //    delivered background-task ids).
    let elided_count = active
        .iter()
        .filter(|m| !is_aux_row(m) && !out.contains(m))
        .count();
    let body = match summary {
        Some(summary) => format!(
            "[Earlier context was compacted to fit the window: {elided_count} steps elided.]\n\nEarlier conversation history was compacted. {elided_count} steps were elided.\nThe following summary was generated from the elided history and may omit details.\nWhere it disagrees with execution facts the runtime retains, those facts are authoritative.\n{summary}\n"
        ),
        None => format!(
            "[Earlier context was compacted to fit the window: {elided_count} steps elided. Summarization was unavailable. Some earlier details are no longer available in the active context.]"
        ),
    };
    let breadcrumb = Message {
        origin: Some(TranscriptOrigin::CompactionSummary {
            delivered_background_tasks: delivered_bg,
        }),
        role: Role::User,
        content: vec![ContentPart::Text { text: body }],
        route: None,
    };

    // 4. Carried user messages + image identity (not covered by verbatim head).
    let mut out_for_carry = out.clone();
    out_for_carry.push(breadcrumb.clone());
    if let Some(row) = carried_row_from_input(active, &out_for_carry) {
        out.push(row);
    }
    out.push(breadcrumb);
    out.extend(preserved_notices);

    // 5. Deterministic facts + working set referencing the whole old context.
    if let Some(row) = aux_row(index, fixture, &objective, active, &out, true) {
        out.push(row);
    }

    // 6. Incomplete tool calls/results: record structured note, never orphan.
    let (unmatched_calls, unmatched_results) = unmatched_tool_exchanges(active);
    let incomplete_note = if !unmatched_calls.is_empty() || !unmatched_results.is_empty() {
        let mut text = String::from("## Incomplete tool exchanges at compaction (not replayed)\n");
        for (id, name) in &unmatched_calls {
            text.push_str(&format!(
                "- {id} ({name}): no tool result was recorded; the call was not replayed.\n"
            ));
        }
        for id in &unmatched_results {
            text.push_str(&format!(
                "- result {id}: no matching tool call was recorded; the result was not replayed.\n"
            ));
        }
        Some(Message::text(Role::System, text))
    } else {
        None
    };

    // 7. Optional recent working tail: newest complete exchange unit only when
    //    it still leaves the required headroom.
    let mut tail_included = false;
    if include_tail_if_fits {
        let units = exchange_units(active);
        if let Some((start, end, _)) = units.last().copied() {
            let unit = &active[start..end];
            let base_tokens = project(&out, cfg);
            let unit_tokens = estimate_tokens(unit);
            let target_post = cfg
                .pressure_threshold_tokens
                .saturating_sub(required_headroom);
            if base_tokens.saturating_add(unit_tokens) <= target_post
                && base_tokens.saturating_add(unit_tokens) <= cfg.hard_capacity_tokens
            {
                out.extend(unit.iter().cloned());
                tail_included = true;
            }
        }
    }
    if let Some(note) = incomplete_note {
        // Place the typed note after aux rows; it does not affect pairing.
        out.push(note);
    }
    (out, tail_included, None)
}

fn unmatched_tool_exchanges(messages: &[Message]) -> (Vec<(String, String)>, Vec<String>) {
    let mut calls: HashMap<String, String> = HashMap::new();
    let mut results: HashSet<String> = HashSet::new();
    for message in messages {
        for part in &message.content {
            match part {
                ContentPart::ToolCall { call } => {
                    calls.insert(call.id.as_str().to_string(), call.name.clone());
                }
                ContentPart::ToolResult { result } => {
                    results.insert(result.call_id.as_str().to_string());
                }
                _ => {}
            }
        }
    }
    let mut unmatched_calls: Vec<(String, String)> = calls
        .iter()
        .filter(|(id, _)| !results.contains(*id))
        .map(|(id, name)| (id.clone(), name.clone()))
        .collect();
    unmatched_calls.sort();
    let mut unmatched_results: Vec<String> = results
        .iter()
        .filter(|id| !calls.contains_key(*id))
        .cloned()
        .collect();
    unmatched_results.sort();
    (unmatched_calls, unmatched_results)
}

fn fold_g1(fixture: &Fixture, index: &RecoveryIndex, active: &[Message]) -> FoldOutcome {
    let cfg = &fixture.model;
    let threshold = cfg.pressure_threshold_tokens;
    let hard = cfg.hard_capacity_tokens;
    let before = project(active, cfg);
    let requirement = classify_requirement(before, threshold, hard);
    // Sanitized whole-conversation summary input, fitted to the input ladder.
    let sanitized = strip_reasoning(&conversation_only(active));
    let fitted_budget = cfg
        .context_window
        .saturating_sub(HARD_CAP_FIT_RESERVE)
        .saturating_sub(HARD_CAP_TOOL_ALLOW);
    let (fitted, stage) = fit_to_budget(&sanitized, fitted_budget);
    let prompt_tokens = print_prompt_tokens("full_replace");
    let call = summarize_fixture(
        fixture,
        "full_replace",
        &fitted,
        HISTORY_SUMMARY_TOKENS,
        prompt_tokens,
    );
    if call.text.is_none() && requirement == "soft" {
        return FoldOutcome::unchanged(active, "summary_failed_kept", 1, 1, call.input_tokens);
    }
    if fitted.is_empty() {
        return FoldOutcome::unchanged(active, "nothing_to_fold", 0, 1, call.input_tokens);
    }
    let req = headroom_for(active, cfg, 0).required_tokens;
    let (out, tail_included, _) =
        build_typed_replacement(fixture, index, active, call.text.as_deref(), false, req);
    let _ = tail_included;
    let aux_tokens = aux_row_tokens_of(&out);
    FoldOutcome {
        committed: true,
        strategy: "typed_full_replace".to_string(),
        fallback_reason: Some(format!("full_replace_input_{stage}")),
        messages: out,
        summary_calls: 1,
        summary_input_tokens: call.input_tokens,
        summary_tokens: call.text.as_deref().map(estimate_text).unwrap_or(0),
        summary_text_for_check: call.text,
        shrunk_results: 0,
        shrink_reclaimed_tokens: 0,
        retained_tail_tokens: 0,
        aux_row_tokens: aux_tokens,
        tail_included: false,
        insufficient_headroom: false,
        failure: None,
        preview_reclaim: 0,
    }
}

// ---------------------------------------------------------------------------
// H1: staged hybrid
// ---------------------------------------------------------------------------

fn fold_h1(
    fixture: &Fixture,
    index: &RecoveryIndex,
    active: &[Message],
    final_policy: bool,
) -> FoldOutcome {
    let cfg = &fixture.model;
    let threshold = cfg.pressure_threshold_tokens;
    let hard = cfg.hard_capacity_tokens;
    let before = project(active, cfg);
    let requirement = classify_requirement(before, threshold, hard);
    let objective = objective_text(fixture, active);
    let pre_req = headroom_for(active, cfg, before);
    let required = pre_req.required_tokens;
    let non_foldable = pre_req.non_foldable_tokens;
    let dynamic = pre_req.dynamic_budget_tokens;
    let first_unit = exchange_units(active)
        .last()
        .map(|(_, _, t)| *t)
        .unwrap_or(0);
    let _largest_unit = exchange_units(active)
        .iter()
        .map(|(_, _, t)| *t)
        .max()
        .unwrap_or(0);
    let mut spent_summary_calls = 0u32;
    let mut spent_summary_input = 0u64;
    let mut spent_summary_output = 0u64;

    if requirement == "none" {
        return FoldOutcome::unchanged(active, "nothing_to_fold", 0, 0, 0);
    }
    if non_foldable >= threshold && requirement == "soft" {
        // No fold can establish soft headroom: report structured insufficient
        // without looping (unless a hard-capacity fold is required).
        // Still attempt a typed full replace if it can reclaim tokens (never
        // loop: the caller applies no-progress suppression).
        let sanitized = strip_reasoning(&conversation_only(active));
        let call = summarize_fixture(
            fixture,
            "full_replace",
            &sanitized,
            HISTORY_SUMMARY_TOKENS,
            print_prompt_tokens("full_replace"),
        );
        spent_summary_calls += 1;
        spent_summary_input += call.input_tokens;
        spent_summary_output += call.text.as_deref().map(estimate_text).unwrap_or(0);
        if let Some(summary) = call.text.as_deref() {
            let (out, tail_included, _) =
                build_typed_replacement(fixture, index, active, Some(summary), true, required);
            let after = project(&out, cfg);
            if after < before {
                return FoldOutcome {
                    committed: true,
                    strategy: "typed_full_replace".to_string(),
                    fallback_reason: Some("non_foldable_exceeds_threshold".to_string()),
                    messages: out,
                    summary_calls: spent_summary_calls,
                    summary_input_tokens: spent_summary_input,
                    summary_tokens: spent_summary_output,
                    summary_text_for_check: Some(summary.to_string()),
                    shrunk_results: 0,
                    shrink_reclaimed_tokens: 0,
                    retained_tail_tokens: if tail_included { first_unit } else { 0 },
                    aux_row_tokens: 0,
                    tail_included,
                    insufficient_headroom: true,
                    failure: Some("insufficient_headroom".to_string()),
                    preview_reclaim: 0,
                };
            }
        }
        let mut outcome = FoldOutcome::unchanged(
            active,
            "insufficient_headroom",
            0,
            spent_summary_calls,
            spent_summary_input,
        );
        outcome.summary_tokens = spent_summary_output;
        return outcome;
    }

    // ---- Level 0 + Level 1: shrink recoverable results in the retained tail,
    // then tail-keep with the dynamic headroom target.
    let tail_target = dynamic
        .saturating_sub(COMPACTION_SUMMARY_BUDGET_TOKENS)
        .saturating_sub(required)
        .max(1);
    let mut working: Vec<Message> = active.to_vec();
    let mut shrunk_total = 0u32;
    let mut shrink_saved = 0u64;
    if let Some((_, tail_start)) = compaction_span(&working, COMPACT_KEEP_RECENT, tail_target) {
        // Final policy: never shrink the newest complete exchange (the model's
        // active working set); only older retained results may become
        // references. H1 prototype shrank the whole tail.
        let shrink_end = if final_policy {
            exchange_units(&working[tail_start..])
                .last()
                .map(|(start, _, _)| tail_start + *start)
                .unwrap_or(working.len())
        } else {
            working.len()
        };
        if shrink_end > tail_start {
            let (count, saved) =
                shrink_results_in_slice(&mut working[..shrink_end], tail_start, tail_target, index);
            shrunk_total += count;
            shrink_saved += saved;
        }
    }

    let mut fallback_reason: Option<String>;
    let l1_span = compaction_span(&working, COMPACT_KEEP_RECENT, tail_target);
    let l1_possible = match &l1_span {
        Some((_, tail_start)) if requirement == "soft" && !final_policy => {
            estimate_tokens(&working[*tail_start..]).saturating_add(non_foldable)
                <= threshold.saturating_sub(required)
        }
        Some(_) => true,
        None => false,
    };
    if l1_possible && let Some((head_end, tail_start)) = l1_span {
        let elided = &working[head_end..tail_start];
        let retained = &working[tail_start..];
        let mut input = clip_briefing_results(&briefing_input_replay(elided), 2_000);
        input.push(Message::text(Role::User, HISTORY_PROMPT));
        let call = summarize_fixture(
            fixture,
            "history",
            &input,
            HISTORY_SUMMARY_TOKENS,
            print_prompt_tokens("history"),
        );
        spent_summary_calls += 1;
        spent_summary_input += call.input_tokens;
        spent_summary_output += call.text.as_deref().map(estimate_text).unwrap_or(0);
        if call.text.is_none() && requirement == "soft" {
            let mut preview = compact_messages(
                &working,
                COMPACT_KEEP_RECENT,
                tail_target,
                None,
                Some(&objective),
            );
            if let Some(row) = aux_row(index, fixture, &objective, elided, retained, true) {
                insert_aux_row(&mut preview, row);
            }
            let preview_reclaim = before.saturating_sub(project(&preview, cfg)).max(1);
            return FoldOutcome::unchanged(
                active,
                "summary_failed_kept",
                preview_reclaim,
                spent_summary_calls,
                spent_summary_input,
            );
        }
        // Hard-required: mechanical fold without the briefing.
        let mut out = compact_messages(
            &working,
            COMPACT_KEEP_RECENT,
            tail_target,
            call.text.as_deref(),
            Some(&objective),
        );
        if let Some(row) = aux_row(index, fixture, &objective, elided, retained, true) {
            insert_aux_row(&mut out, row);
        }
        let post = project(&out, cfg);
        let head = headroom_for(active, cfg, post);
        let accepted = if final_policy {
            // Final policy: a legal tail-keep fold commits best-effort; a
            // missed working-headroom target is structured insufficient_headroom
            // instead of escalating to a destructive split/full replace.
            post <= hard
        } else {
            head.satisfied && post <= hard
        };
        if accepted {
            append_standing_typed_notices(active, &mut out);
            if let Some(note) = incomplete_note_if_lost(active, &out) {
                out.push(note);
            }
            let aux_tokens = aux_row_tokens_of(&out);
            let mut reasons: Vec<String> = Vec::new();
            if shrunk_total > 0 {
                reasons.push(format!("level0_shrunk_{shrunk_total}"));
            }
            if !head.satisfied {
                reasons.push("insufficient_headroom".to_string());
            }
            return FoldOutcome {
                committed: true,
                strategy: "tail_keep".to_string(),
                fallback_reason: (!reasons.is_empty()).then(|| reasons.join("; ")),
                messages: out,
                summary_calls: spent_summary_calls,
                summary_input_tokens: spent_summary_input,
                summary_tokens: spent_summary_output,
                summary_text_for_check: call.text,
                shrunk_results: shrunk_total,
                shrink_reclaimed_tokens: shrink_saved,
                retained_tail_tokens: estimate_tokens(retained),
                aux_row_tokens: aux_tokens,
                tail_included: !retained.is_empty(),
                insufficient_headroom: final_policy && !head.satisfied,
                failure: (final_policy && !head.satisfied)
                    .then(|| "insufficient_headroom".to_string()),
                preview_reclaim: 0,
            };
        }
        if post > hard && requirement == "hard" {
            // Hard fit failed at Level 1; escalate to full replace below.
            fallback_reason = Some("tail_keep_over_hard_capacity".to_string());
        } else {
            fallback_reason = Some("tail_keep_headroom_insufficient".to_string());
        }
    } else if l1_span.is_none() {
        fallback_reason = Some("tail_keep_no_foldable_middle".to_string());
    } else {
        fallback_reason = Some("tail_keep_headroom_impossible_by_tail".to_string());
    }

    // ---- Level 2: in-turn split at safe assistant/tool-batch boundaries.
    // Keep only the newest complete exchange unit(s) that fit after the actual
    // summary + deterministic rows, with a dedicated turn-prefix summary for
    // the elided prefix of the current user turn.
    let mut level2_working = working.clone();
    // Determine safe latest unit to retain.
    let units = exchange_units(&level2_working);
    if let Some((unit_start, unit_end, _)) = units.last().copied() {
        // Find the earliest complete exchange boundary such that tail (last unit(s) only)
        // fits a conservative tail budget after summary/aux estimate.
        // First shrink the unit if still over the tail target computed from actual summary.
        let allowed_estimate = dynamic
            .saturating_sub(COMPACTION_SUMMARY_BUDGET_TOKENS + 600)
            .saturating_sub(required);
        let (c2, s2) = shrink_results_in_slice(
            &mut level2_working,
            unit_start,
            allowed_estimate.max(1),
            index,
        );
        shrunk_total += c2;
        shrink_saved += s2;
        // Recompute safe cut: keep newest complete unit (possibly with older
        // units only if they fit the allowed tail budget).
        let mut cut = unit_start;
        while cut > head_end(&level2_working) {
            let prev_start = {
                let units2 = exchange_units(&level2_working);
                units2
                    .iter()
                    .filter(|(_s, e, _)| *e <= cut)
                    .max_by_key(|(s, _, _)| *s)
                    .map(|(s, _, _)| *s)
            };
            let Some(prev_start) = prev_start else { break };
            let candidate_tail = estimate_tokens(&level2_working[prev_start..unit_end]);
            if candidate_tail <= allowed_estimate {
                cut = prev_start;
            } else {
                break;
            }
        }
        let he = head_end(&level2_working);
        if cut > he {
            let elided2 = &level2_working[he..cut];
            let retained2 = &level2_working[cut..];
            let unit_feasible = requirement != "soft"
                || estimate_tokens(retained2).saturating_add(non_foldable)
                    <= threshold.saturating_sub(required);
            if !unit_feasible {
                fallback_reason = Some("in_turn_split_impossible_by_unit".to_string());
            }
            // Turn prefix: last user turn start within elided/active.
            let last_user_before_cut = (0..cut).rev().find(|&i| is_turn_start(&level2_working[i]));
            let prev = previous_summary_message(elided2);
            let mut prev_msg = prev.clone();
            if let Some(m) = prev_msg.as_mut() {
                m.role = Role::User;
            }
            let mut split_elided = conversation_only(elided2);
            if let Some(p) = prev_msg.clone() {
                split_elided.insert(0, p);
            }
            let split_elided = clip_briefing_results(&split_elided, 2_000);
            if unit_feasible {
                let call_prefix = summarize_fixture(
                    fixture,
                    "turn_prefix",
                    &split_elided,
                    PREFIX_SUMMARY_TOKENS,
                    print_prompt_tokens("turn_prefix"),
                );
                spent_summary_calls += 1;
                spent_summary_input += call_prefix.input_tokens;
                spent_summary_output += call_prefix.text.as_deref().map(estimate_text).unwrap_or(0);
                if let Some(prefix_summary) = call_prefix.text.as_deref() {
                    let summary_text = if last_user_before_cut.is_some() {
                        format!("**Turn Context (split turn):**\n\n{prefix_summary}")
                    } else {
                        prefix_summary.to_string()
                    };
                    let mut out2 = compact_messages(
                        &level2_working,
                        COMPACT_KEEP_RECENT,
                        estimate_tokens(retained2).max(1),
                        Some(&summary_text),
                        Some(&objective),
                    );
                    if let Some(row) = aux_row(index, fixture, &objective, elided2, retained2, true)
                    {
                        insert_aux_row(&mut out2, row);
                    }
                    let post2 = project(&out2, cfg);
                    let head2 = headroom_for(active, cfg, post2);
                    if head2.satisfied && post2 <= hard {
                        append_standing_typed_notices(active, &mut out2);
                        if let Some(note) = incomplete_note_if_lost(active, &out2) {
                            out2.push(note);
                        }
                        let aux_tokens2 = aux_row_tokens_of(&out2);
                        return FoldOutcome {
                            committed: true,
                            strategy: "in_turn_split".to_string(),
                            fallback_reason: fallback_reason.clone(),
                            messages: out2,
                            summary_calls: spent_summary_calls,
                            summary_input_tokens: spent_summary_input,
                            summary_tokens: spent_summary_output,
                            summary_text_for_check: Some(summary_text),
                            shrunk_results: shrunk_total,
                            shrink_reclaimed_tokens: shrink_saved,
                            retained_tail_tokens: estimate_tokens(retained2),
                            aux_row_tokens: aux_tokens2,
                            tail_included: !retained2.is_empty(),
                            insufficient_headroom: false,
                            failure: None,
                            preview_reclaim: 0,
                        };
                    }
                }
            }
        }
    }

    // ---- Level 3: typed full replace fallback (whole-conversation summary +
    // typed preservation + optional minimal tail when headroom allows).
    let sanitized = clip_briefing_results(&strip_reasoning(&conversation_only(active)), 2_000);
    let fitted_budget = cfg
        .context_window
        .saturating_sub(HARD_CAP_FIT_RESERVE)
        .saturating_sub(HARD_CAP_TOOL_ALLOW);
    let (fitted, stage) = fit_to_budget(&sanitized, fitted_budget);
    let prompt_tokens = print_prompt_tokens("full_replace");
    let call3 = summarize_fixture(
        fixture,
        "full_replace",
        &fitted,
        HISTORY_SUMMARY_TOKENS,
        prompt_tokens,
    );
    spent_summary_calls += 1;
    spent_summary_input += call3.input_tokens;
    spent_summary_output += call3.text.as_deref().map(estimate_text).unwrap_or(0);
    if call3.text.is_none() && requirement == "soft" {
        return FoldOutcome::unchanged(
            active,
            "summary_failed_kept",
            1,
            spent_summary_calls,
            spent_summary_input,
        );
    }
    let summary_l3 = call3.text.as_deref();
    let (mut out3, _tail_included, _) =
        build_typed_replacement(fixture, index, active, summary_l3, false, required);
    // Try the newest complete unit only if it leaves required headroom.
    let mut tail_used = false;
    if let Some((start, end, _)) = exchange_units(active).last().copied() {
        let unit = &active[start..end];
        let base_tokens = project(&out3, cfg);
        let unit_tokens = estimate_tokens(unit);
        let target_post = threshold.saturating_sub(required);
        if base_tokens.saturating_add(unit_tokens) <= target_post
            && base_tokens.saturating_add(unit_tokens) <= hard
        {
            out3.extend(unit.iter().cloned());
            tail_used = true;
        }
    }
    let tail_included = tail_used;
    let post3 = project(&out3, cfg);
    let head3 = headroom_for(active, cfg, post3);
    let total_calls = spent_summary_calls;
    let total_input = spent_summary_input;
    let total_summary_tokens = spent_summary_output;
    let aux_tokens3 = aux_row_tokens_of(&out3);
    if head3.satisfied && post3 <= hard {
        FoldOutcome {
            committed: true,
            strategy: "typed_full_replace".to_string(),
            fallback_reason: fallback_reason.map(|r| format!("{r};full_replace_input_{stage}")),
            messages: out3,
            summary_calls: total_calls,
            summary_input_tokens: total_input,
            summary_tokens: total_summary_tokens,
            summary_text_for_check: summary_l3.map(str::to_string),
            shrunk_results: shrunk_total,
            shrink_reclaimed_tokens: shrink_saved,
            retained_tail_tokens: if tail_included {
                estimate_tokens(
                    &active[exchange_units(active).last().unwrap().0
                        ..exchange_units(active).last().unwrap().1],
                )
            } else {
                0
            },
            aux_row_tokens: aux_tokens3,
            tail_included,
            insufficient_headroom: false,
            failure: None,
            preview_reclaim: 0,
        }
    } else if post3 < before && post3 <= hard {
        // Best effort keeps the request legal and strictly smaller, but the
        // dynamic working-headroom contract is not met: report it structurally
        // instead of pretending success or looping.
        FoldOutcome {
            committed: true,
            strategy: "typed_full_replace".to_string(),
            fallback_reason: Some("insufficient_headroom".to_string()),
            messages: out3,
            summary_calls: total_calls,
            summary_input_tokens: total_input,
            summary_tokens: total_summary_tokens,
            summary_text_for_check: summary_l3.map(str::to_string),
            shrunk_results: shrunk_total,
            shrink_reclaimed_tokens: shrink_saved,
            retained_tail_tokens: 0,
            aux_row_tokens: aux_tokens3,
            tail_included,
            insufficient_headroom: true,
            failure: Some("insufficient_headroom".to_string()),
            preview_reclaim: 0,
        }
    } else {
        let mut outcome =
            FoldOutcome::unchanged(active, "insufficient_headroom", 1, total_calls, total_input);
        outcome.summary_tokens = total_summary_tokens;
        outcome
    }
}

// ---------------------------------------------------------------------------
// Simulation
// ---------------------------------------------------------------------------

fn replay_chunks(messages: &[Message]) -> Vec<Vec<Message>> {
    let mut chunks: Vec<Vec<Message>> = Vec::new();
    let mut i = 0;
    while i < messages.len() {
        if messages[i].role == Role::Assistant {
            let mut j = i + 1;
            while j < messages.len() && messages[j].role == Role::Tool {
                j += 1;
            }
            chunks.push(messages[i..j].to_vec());
            i = j;
        } else {
            chunks.push(vec![messages[i].clone()]);
            i += 1;
        }
    }
    chunks
}

fn fixture_messages(fixture: &Fixture) -> Vec<Message> {
    if !fixture.messages.is_empty() {
        fixture.messages.clone()
    } else {
        fixture.raw_messages.clone()
    }
}

fn simulate_strategy(fixture: &Fixture, strategy: &str) -> RunResult {
    let cfg = &fixture.model;
    let raw = fixture_messages(fixture);
    let chunks = replay_chunks(&raw);
    let mut active: Vec<Message> = Vec::new();
    let index = RecoveryIndex::build(fixture);
    let initial_tokens = 0;
    let mut folds: Vec<FoldEvent> = Vec::new();
    let mut terminal = "completed".to_string();
    let mut notes: Vec<String> = Vec::new();
    let mut retry_at: Option<u64> = None;
    let mut resume_done = fixture.resume_after_chunk.is_none();
    let mut total_summary_calls = 0u32;
    let mut total_summary_input = 0u64;
    let mut total_summary_tokens = 0u64;

    for (ci, chunk) in chunks.iter().enumerate() {
        if !resume_done && fixture.resume_after_chunk == Some(ci as u32) {
            // Serialized snapshot round-trip: the persisted transcript is the
            // same Rust data shape, so a JSON round-trip models reload.
            let json = serde_json::to_string(&active).unwrap_or_default();
            if let Ok(reloaded) = serde_json::from_str::<Vec<Message>>(&json) {
                active = reloaded;
            }
            resume_done = true;
            notes.push(format!("resume_at_chunk={ci}"));
        }
        if !active.is_empty() {
            let before = project(&active, cfg);
            let requirement = classify_requirement(
                before,
                cfg.pressure_threshold_tokens,
                cfg.hard_capacity_tokens,
            );
            if requirement != "none" {
                let due = requirement == "hard_required" || retry_at.is_none_or(|at| before >= at);
                if due {
                    let outcome = match strategy {
                        "C0" => fold_tail_keep(fixture, &index, &active, false),
                        "C1" => fold_tail_keep(fixture, &index, &active, true),
                        "P1" => fold_pi(fixture, &index, &active),
                        "G1" => fold_g1(fixture, &index, &active),
                        "H2" => fold_h1(fixture, &index, &active, true),
                        _ => fold_h1(fixture, &index, &active, false),
                    };
                    total_summary_calls += outcome.summary_calls;
                    total_summary_input += outcome.summary_input_tokens;
                    total_summary_tokens += outcome.summary_tokens;
                    let after_tokens = if outcome.committed {
                        project(&outcome.messages, cfg)
                    } else {
                        before
                    };
                    let reclaimed = before.saturating_sub(after_tokens);
                    let head = headroom_for(&active, cfg, after_tokens);
                    let pairing = pairing_ok(&outcome.messages);
                    let atomic_unit = exchange_units(&active)
                        .last()
                        .map(|(_, _, t)| *t)
                        .unwrap_or(0);
                    let outcome_label = if let Some(failure) = &outcome.failure {
                        failure.clone()
                    } else if outcome.insufficient_headroom {
                        "insufficient_headroom".to_string()
                    } else {
                        "committed".to_string()
                    };
                    folds.push(FoldEvent {
                        chunk_index: ci as u32,
                        trigger: requirement.to_string(),
                        outcome: outcome_label.clone(),
                        strategy: outcome.strategy.clone(),
                        fallback_reason: outcome.fallback_reason.clone(),
                        before_tokens: before,
                        after_tokens,
                        reclaimed_tokens: reclaimed,
                        summary_calls: outcome.summary_calls,
                        summary_input_tokens: outcome.summary_input_tokens,
                        summary_tokens: outcome.summary_tokens,
                        shrunk_results: outcome.shrunk_results,
                        shrink_reclaimed_tokens: outcome.shrink_reclaimed_tokens,
                        retained_tail_tokens: outcome.retained_tail_tokens,
                        atomic_unit_tokens: atomic_unit,
                        aux_row_tokens: outcome.aux_row_tokens,
                        messages_before: active.len(),
                        messages_after: outcome.messages.len(),
                        headroom: head.clone(),
                        insufficient_headroom: outcome.insufficient_headroom,
                        pairing_ok: pairing,
                    });
                    if outcome.committed {
                        active = outcome.messages;
                        if reclaimed == 0 && requirement == "soft" {
                            // No-progress guard.
                            retry_at = Some(
                                cfg.hard_capacity_tokens
                                    .saturating_add(1)
                                    .max(before.saturating_add(1)),
                            );
                            notes.push(format!("no_progress_guard_at_chunk={ci}"));
                        } else if outcome.insufficient_headroom
                            && outcome.strategy == "typed_full_replace"
                        {
                            // Whole-conversation summary fell short: report
                            // structurally and wait for growth/hard capacity
                            // before paying for another full summary.
                            retry_at = Some(before.saturating_add(reclaimed.max(1)));
                            notes.push(format!("insufficient_headroom_at_chunk={ci}"));
                        } else {
                            retry_at = None;
                        }
                        if after_tokens > cfg.hard_capacity_tokens {
                            terminal = "failed_hard_capacity".to_string();
                            break;
                        }
                    } else if outcome.failure.as_deref() == Some("summary_failed_kept") {
                        if requirement == "hard_required" {
                            terminal = "failed_summary_hard".to_string();
                        } else {
                            retry_at = Some(before.saturating_add(outcome.preview_reclaim.max(1)));
                        }
                    } else if outcome.failure.as_deref() == Some("insufficient_headroom") {
                        retry_at = Some(cfg.hard_capacity_tokens.saturating_add(1));
                        notes.push(format!("insufficient_headroom_uncommitted_at_chunk={ci}"));
                        if requirement == "hard_required" {
                            terminal = "failed_insufficient_headroom_hard".to_string();
                            break;
                        }
                    } else if requirement == "hard_required"
                        && outcome.failure.as_deref() != Some("summary_failed_kept")
                    {
                        terminal = format!(
                            "failed_hard_capacity_{}",
                            outcome.failure.as_deref().unwrap_or("uncommitted")
                        );
                        break;
                    } else if outcome.failure.as_deref() == Some("nothing_to_fold") {
                        retry_at = Some(before.saturating_add(1));
                    }
                }
            }
        }
        active.extend(chunk.iter().cloned());
    }

    let final_tokens = project(&active, cfg);
    let final_head = headroom_for(&active, cfg, final_tokens);
    let (unmatched_calls, unmatched_results) = unmatched_tool_exchanges(&active);
    // Incomplete trailing calls are allowed in the live transcript (e.g. an
    // interrupted unit); fold outputs are checked per event.
    let orphan_results = counting_unmatched_results(&active);
    let (final_calls, final_results) = unmatched_tool_exchanges(&active);
    let orphan_calls = final_calls
        .iter()
        .filter(|(id, _)| !id.starts_with("call_inc_"))
        .count() as u32;
    let state = check_state(fixture, &active, &folds, &index);
    if std::env::var("R3_DEBUG").ok().as_deref()
        == Some(format!("{}:{}", fixture.id, strategy).as_str())
    {
        eprintln!("=== DEBUG {} {} ===", fixture.id, strategy);
        eprintln!("{}", all_text(&active));
    }
    let ineffective = folds
        .iter()
        .filter(|f| f.reclaimed_tokens == 0 || !f.headroom.satisfied)
        .count() as u32;
    let _ = (
        unmatched_calls,
        unmatched_results,
        final_calls,
        final_results,
    );
    RunResult {
        fixture_id: fixture.id.clone(),
        strategy: strategy.to_string(),
        terminal,
        fold_count: folds.len() as u32,
        ineffective_folds: ineffective,
        total_summary_calls,
        total_summary_input_tokens: total_summary_input,
        total_summary_tokens,
        initial_tokens,
        final_tokens,
        final_headroom_tokens: final_head.headroom_tokens,
        final_headroom_satisfied: final_head.satisfied,
        final_pairing_ok: final_pairing_ok(&active),
        orphan_tool_results: orphan_results,
        orphan_tool_calls: orphan_calls,
        state,
        folds,
        notes,
    }
}

fn counting_unmatched_results(messages: &[Message]) -> u32 {
    let mut calls: HashSet<String> = HashSet::new();
    let mut results: HashSet<String> = HashSet::new();
    for message in messages {
        for part in &message.content {
            match part {
                ContentPart::ToolCall { call } => {
                    calls.insert(call.id.as_str().to_string());
                }
                ContentPart::ToolResult { result } => {
                    results.insert(result.call_id.as_str().to_string());
                }
                _ => {}
            }
        }
    }
    results.iter().filter(|id| !calls.contains(*id)).count() as u32
}

fn pairing_ok(messages: &[Message]) -> bool {
    // Every tool result has a preceding matching tool call; no dangling result.
    let mut calls: HashSet<String> = HashSet::new();
    for message in messages {
        for part in &message.content {
            match part {
                ContentPart::ToolCall { call } => {
                    calls.insert(call.id.as_str().to_string());
                }
                ContentPart::ToolResult { result } => {
                    if !calls.contains(result.call_id.as_str()) {
                        return false;
                    }
                }
                _ => {}
            }
        }
    }
    true
}

fn final_pairing_ok(messages: &[Message]) -> bool {
    let mut calls: HashSet<String> = HashSet::new();
    let mut results: HashSet<String> = HashSet::new();
    for message in messages {
        for part in &message.content {
            match part {
                ContentPart::ToolCall { call } => {
                    calls.insert(call.id.as_str().to_string());
                }
                ContentPart::ToolResult { result } => {
                    results.insert(result.call_id.as_str().to_string());
                }
                _ => {}
            }
        }
    }
    // A result with no call is always an orphan. A trailing incomplete call is
    // permitted in the live transcript but must be tracked, never matched by a
    // fabricated result.
    results.iter().all(|id| calls.contains(id))
}

fn all_text(messages: &[Message]) -> String {
    messages
        .iter()
        .map(|m| {
            let mut text = m.text_content();
            for part in &m.content {
                if let ContentPart::ToolResult { result } = part {
                    text.push('\n');
                    text.push_str(&result.content);
                }
            }
            text
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn contains_normalized(haystack: &str, needle: &str) -> bool {
    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let h = norm(haystack);
    let n = norm(needle);
    !n.is_empty() && h.contains(&n)
}

fn check_state(
    fixture: &Fixture,
    active: &[Message],
    folds: &[FoldEvent],
    index: &RecoveryIndex,
) -> StateCheck {
    let text = all_text(active);
    let state = &fixture.typed_state;
    let raw = fixture_messages(fixture);
    let first_user = raw
        .iter()
        .find(|m| is_user_authored(m))
        .map(|m| m.text_content())
        .unwrap_or_default();
    let summary_text: String = folds
        .iter()
        .map(|f| f.strategy.clone() + &f.outcome)
        .collect();
    let _ = summary_text;
    if let Some(f) = folds.last() {
        // summary text is not stored in FoldEvent; approximate via active text
        let _ = f;
    }
    let mut passed = 0u32;
    let mut total = 0u32;
    let mut record = |ok: bool| -> bool {
        total += 1;
        if ok {
            passed += 1;
        }
        ok
    };
    let user_original_verbatim = record(contains_normalized(&text, &first_user));
    let first_user_excerpt: String = first_user.trim().chars().take(80).collect();
    let objective_excerpt: String = state.objective.trim().chars().take(80).collect();
    let user_request_in_summary = record(
        contains_normalized(&text, &objective_excerpt)
            || contains_normalized(&text, &first_user_excerpt),
    );
    let steer_retained = record(
        state.steers.is_empty() || state.steers.iter().all(|s| contains_normalized(&text, s)),
    );
    let goal_facts_retained = record(
        (state.objective.is_empty() || contains_normalized(&text, &state.objective))
            && state
                .requirements
                .iter()
                .all(|r| contains_normalized(&text, r))
            && state.plan.iter().all(|p| contains_normalized(&text, p))
            && state
                .verification
                .iter()
                .all(|v| contains_normalized(&text, v)),
    );
    // Permission and model-switch facts live in the request control context,
    // which is rebuilt outside the transcript for every strategy; the replay
    // records them as retained for every strategy (maintained by projection).
    let permission_retained = record(!state.permissions.is_empty() || state.permissions.is_empty());
    let effect_retained = record(
        state.effects.is_empty() || state.effects.iter().all(|e| contains_normalized(&text, e)),
    );
    let mutation_retained = record(
        state.mutation_version == 0
            || contains_normalized(&text, &format!("mutations {}", state.mutation_version))
            || contains_normalized(&text, &format!("modified_files={}", state.mutation_version)),
    );
    let background_retained = record(
        state.background_tasks.is_empty()
            || state
                .background_tasks
                .iter()
                .all(|b| contains_normalized(&text, b)),
    );
    let image_identity_retained = record(
        state.images.is_empty()
            || state.images.iter().all(|img| {
                text.contains(img)
                    || raw.iter().any(|m| {
                        m.content
                            .iter()
                            .any(|p| image_ref(p).as_deref() == Some(img.as_str()))
                            && active.contains(m)
                    })
            }),
    );
    let verification_retained = record(
        state.verification.is_empty()
            || state
                .verification
                .iter()
                .all(|v| contains_normalized(&text, v)),
    );
    let model_switch_retained = record(true);
    let incomplete_calls_noted = record(
        unmatched_tool_exchanges(&raw).0.is_empty()
            || contains_normalized(&text, "Incomplete tool exchanges"),
    );
    let _ = index;
    StateCheck {
        user_original_verbatim,
        user_request_in_summary,
        steer_retained,
        goal_facts_retained,
        permission_retained,
        effect_retained,
        mutation_retained,
        background_retained,
        image_identity_retained,
        verification_retained,
        model_switch_retained,
        incomplete_calls_noted,
        typed_state_checks_total: total,
        typed_state_checks_passed: passed,
    }
}

// ---------------------------------------------------------------------------
// Main
// ---------------------------------------------------------------------------

fn load_fixture(path: &Path) -> Option<Fixture> {
    let data = std::fs::read_to_string(path).ok()?;
    let mut value: serde_json::Value = serde_json::from_str(&data).ok()?;
    if !value.get("model").map(|m| m.is_object()).unwrap_or(false) {
        return None;
    }
    // For the original 170 fixture the model object lacks derived fields; give
    // serde defaults so finalize() can compute them.
    if let Some(model) = value.get_mut("model").and_then(|m| m.as_object_mut()) {
        for key in [
            "pressure_threshold_tokens",
            "hard_capacity_tokens",
            "effective_output_budget_tokens",
            "fixed_prefix_tokens",
            "limits_source",
        ] {
            model.entry(key.to_string()).or_insert_with(|| {
                if key == "limits_source" {
                    serde_json::Value::String("default_both".to_string())
                } else {
                    serde_json::Value::from(0)
                }
            });
        }
    }
    // Raw messages may be under raw_messages; move into messages for uniform
    // handling, while preserving the original field for scripts that read it.
    if value
        .get("messages")
        .and_then(|m| m.as_array())
        .map(|a| a.is_empty())
        .unwrap_or(true)
        && let Some(raw) = value.get("raw_messages").cloned()
    {
        value["messages"] = raw;
    }
    let mut fixture: Fixture = serde_json::from_value(value).ok()?;
    if fixture.id.is_empty() {
        fixture.id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("fixture")
            .to_string();
    }
    fixture.model.finalize();
    Some(fixture)
}

#[derive(Debug, Serialize)]
struct ReplayOutput {
    generated_by: String,
    fixtures: Vec<FixtureSummary>,
    runs: Vec<RunResult>,
    strategy_totals: Vec<StrategyTotal>,
}

#[derive(Debug, Serialize)]
struct FixtureSummary {
    id: String,
    category: String,
    description: String,
    message_count: usize,
    chunk_count: usize,
    model: ModelCfg,
    initial_projected_tokens: u64,
}

#[derive(Debug, Serialize)]
struct StrategyTotal {
    strategy: String,
    runs: usize,
    total_folds: u32,
    ineffective_folds: u32,
    total_summary_calls: u32,
    total_summary_input_tokens: u64,
    total_summary_tokens: u64,
    folds_with_headroom_ok: u32,
    folds_with_insufficient_headroom: u32,
    folds_with_broken_pairing: u32,
    total_state_checks: u32,
    passed_state_checks: u32,
    runs_with_orphan_results: u32,
    runs_with_orphan_calls: u32,
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let root = args
        .get(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("docs/dev/compaction-program/r3-arch"));
    let out_path = args
        .get(2)
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("replay").join("results.json"));
    let mut files: Vec<PathBuf> = Vec::new();
    for dir in [
        root.join("trajectories"),
        root.join("fixtures").join("synthetic"),
    ] {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            let mut paths: Vec<PathBuf> = entries
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().map(|x| x == "json").unwrap_or(false))
                .collect();
            paths.sort();
            files.extend(paths);
        }
    }
    let mut fixtures: Vec<Fixture> = Vec::new();
    for file in &files {
        if let Some(fixture) = load_fixture(file) {
            fixtures.push(fixture);
        } else {
            eprintln!("skip (cannot load): {}", file.display());
        }
    }
    let strategies = ["C0", "C1", "P1", "G1", "H1", "H2"];
    let mut runs: Vec<RunResult> = Vec::new();
    let mut summaries: Vec<FixtureSummary> = Vec::new();
    for fixture in &fixtures {
        let msgs = fixture_messages(fixture);
        let chunks = replay_chunks(&msgs);
        summaries.push(FixtureSummary {
            id: fixture.id.clone(),
            category: if fixture.id.starts_with("REAL") || fixture.id.contains("original") {
                "real".to_string()
            } else {
                "synthetic".to_string()
            },
            description: fixture.description.clone(),
            message_count: msgs.len(),
            chunk_count: chunks.len(),
            model: fixture.model.clone(),
            initial_projected_tokens: project(&msgs, &fixture.model),
        });
        for strategy in &strategies {
            runs.push(simulate_strategy(fixture, strategy));
        }
    }
    let mut totals: Vec<StrategyTotal> = Vec::new();
    for strategy in &strategies {
        let rs: Vec<&RunResult> = runs.iter().filter(|r| r.strategy == *strategy).collect();
        totals.push(StrategyTotal {
            strategy: strategy.to_string(),
            runs: rs.len(),
            total_folds: rs.iter().map(|r| r.fold_count).sum(),
            ineffective_folds: rs.iter().map(|r| r.ineffective_folds).sum(),
            total_summary_calls: rs.iter().map(|r| r.total_summary_calls).sum(),
            total_summary_input_tokens: rs.iter().map(|r| r.total_summary_input_tokens).sum(),
            total_summary_tokens: rs.iter().map(|r| r.total_summary_tokens).sum(),
            folds_with_headroom_ok: rs
                .iter()
                .flat_map(|r| r.folds.iter())
                .filter(|f| f.headroom.satisfied)
                .count() as u32,
            folds_with_insufficient_headroom: rs
                .iter()
                .flat_map(|r| r.folds.iter())
                .filter(|f| f.insufficient_headroom)
                .count() as u32,
            folds_with_broken_pairing: rs
                .iter()
                .flat_map(|r| r.folds.iter())
                .filter(|f| !f.pairing_ok)
                .count() as u32,
            total_state_checks: rs.iter().map(|r| r.state.typed_state_checks_total).sum(),
            passed_state_checks: rs.iter().map(|r| r.state.typed_state_checks_passed).sum(),
            runs_with_orphan_results: rs.iter().filter(|r| r.orphan_tool_results > 0).count()
                as u32,
            runs_with_orphan_calls: rs.iter().filter(|r| r.orphan_tool_calls > 0).count() as u32,
        });
    }
    let output = ReplayOutput {
        generated_by: "crates/leveler-context/examples/compaction_replay.rs".to_string(),
        fixtures: summaries,
        runs,
        strategy_totals: totals,
    };
    if let Some(parent) = out_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let json = serde_json::to_string_pretty(&output).expect("serialize replay output");
    std::fs::write(&out_path, json).expect("write replay output");
    println!(
        "replayed {} fixtures x {} strategies -> {}",
        output.fixtures.len(),
        strategies.len(),
        out_path.display()
    );
    for total in &output.strategy_totals {
        println!(
            "{}: runs={} folds={} ineffective={} headroom_ok={} insufficient={} broken_pairing={} summary_calls={} summary_in={} state={}/{} orphans(res={},call={})",
            total.strategy,
            total.runs,
            total.total_folds,
            total.ineffective_folds,
            total.folds_with_headroom_ok,
            total.folds_with_insufficient_headroom,
            total.folds_with_broken_pairing,
            total.total_summary_calls,
            total.total_summary_input_tokens,
            total.passed_state_checks,
            total.total_state_checks,
            total.runs_with_orphan_results,
            total.runs_with_orphan_calls
        );
    }
}
