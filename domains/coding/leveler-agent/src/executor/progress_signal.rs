//! Structural progress feedback for the execution loop (AEO-F2 / AEO-RC-F1).
//!
//! The drive reports every executed tool call here with mechanical facts only:
//! the tool name and its arguments (canonically hashed), the result text, whether
//! the call reported a file modification, the workspace mutation version
//! before and after the call, and content digests of the files the call wrote.
//! No model prose is read and no call is refused.
//!
//! Three layers are distinguished, each from mechanical facts:
//! - **Operation**: the call itself, its arguments, exit state, and the file
//!   content it left behind (identical/no-op mutation, unchanged final state,
//!   oscillation, repeating cross-tool cycle).
//! - **Information**: whether the result carried a new fact — a result that only
//!   differs in volatile bytes (timestamps, durations, pids), the same failure
//!   output after workspace changes, or a read whose lines were already read
//!   from the unchanged file tells nothing new.
//! - **Task**: the drive reads the outstanding Goal requirements through the
//!   existing binder for the note text only; task progress is never invented
//!   and Chat does not need a Goal or Task to be tracked.
//!
//! The signal answers one question for the model: did this call produce any
//! new fact? A call that returned the same result for the same arguments while
//! the workspace did not move produced nothing new, and repeating it cannot
//! advance an outstanding requirement. That fact is attached to the existing
//! tool result (so it costs no extra model request and no stable-prefix
//! bytes). Waiting/polling and legitimate re-runs are still executed: the note
//! states only what was observed, at logarithmically spaced repetitions
//! (2, 4, 8, …), so long legitimate waits pay a bounded, tiny cost and never a
//! refusal.
//!
//! The state is per-drive and bounded; it is never persisted and no decision
//! (completion, permission, authority) depends on it.

use std::collections::{HashMap, VecDeque};

use sha2::{Digest, Sha256};

/// How many distinct call fingerprints are remembered.
const MAX_TRACKED_CALLS: usize = 64;
/// How many post-write content digests are kept per path.
const MAX_FILE_HISTORY: usize = 8;
/// Largest file hashed for oscillation detection.
pub(crate) const MAX_DIGEST_BYTES: u64 = 4 * 1024 * 1024;
/// Recent executed calls kept for cross-tool cycle detection.
const MAX_CYCLE_WINDOW: usize = 32;
/// Longest repeating call sequence treated as a cycle (2 = A↔B, 3, 4).
const MAX_CYCLE_LEN: usize = 4;
/// Files whose read coverage is remembered for redundant-read detection.
const MAX_COVERED_FILES: usize = 64;

/// The structural no-change pattern one executed call matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProgressFactKind {
    /// A tool that declares itself a file mutation reported no file change.
    NoOpMutation,
    /// The same call, arguments and result, with the workspace unchanged.
    IdenticalOutcome,
    /// The same call and result left the files it wrote with identical
    /// content to the previous occurrence, even though the workspace version
    /// advanced (self-churn such as rewriting the same build artifact).
    IdenticalState,
    /// The same failing call returned the same output with the workspace
    /// unchanged.
    IdenticalFailure,
    /// The same failing call returned the same output even though the
    /// workspace moved since the earlier failure: the change did not alter it.
    FailurePersisted,
    /// Several consecutive executed calls produced no observable change even
    /// with different arguments (e.g. alternating no-op rewrites).
    NoProgressStreak,
    /// A file returned to a content digest it held before (A → B → A).
    Oscillation,
    /// A short sequence of calls (A→B→A→B …) repeated with the same results.
    RepeatingCycle,
    /// A read returned lines that were already read from the unchanged file.
    RedundantRead,
}

/// One factual progress note for a completed call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProgressFact {
    pub kind: ProgressFactKind,
    /// Identical occurrences in a row for this call (or consecutive no-change
    /// calls for [`ProgressFactKind::NoProgressStreak`], or how many
    /// mutations back the digest was last seen for
    /// [`ProgressFactKind::Oscillation`], or the repeated cycle count for
    /// [`ProgressFactKind::RepeatingCycle`], or the redundant read count for
    /// [`ProgressFactKind::RedundantRead`]).
    pub repeats: u32,
    /// Model step of the first call in the repeating sequence (the earlier
    /// digest's step for an oscillation).
    pub first_step: u32,
    /// Model step of this call.
    pub step: u32,
    /// Workspace mutation version after this call.
    pub version: u64,
    pub tool: String,
    /// The file whose content returned to an earlier digest (oscillation), or
    /// the file re-read redundantly (redundant read).
    pub path: Option<String>,
}

impl ProgressFact {
    /// 1 = plain fact, 2 = add the outstanding requirements, 3 = add the
    /// reconsideration guidance. Driven by repetition counts, not by content.
    pub(crate) fn level(&self) -> u8 {
        match self.repeats {
            0..=2 => 1,
            3..=4 => 2,
            _ => 3,
        }
    }

    /// Whether this repetition carries a note at all: the second identical
    /// occurrence and every power of two after it.
    fn noted(repeats: u32) -> bool {
        repeats >= 2 && (repeats == 2 || repeats.is_power_of_two())
    }
}

/// What one model step's executed calls structurally established.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StepProgress {
    /// At least one call supplied a new fact or changed the workspace.
    Progress,
    /// Every executed call repeated an already-seen outcome or a no-op
    /// mutation, and the workspace did not move.
    NoProgress,
    /// Every executed call was an explicit external wait (for example
    /// `wait_task`). The agent is observing work it does not control; this is
    /// neither progress nor a stall.
    Neutral,
}

/// The mechanical facts of one executed tool call. Never constructed from a
/// refused call and never from model prose.
#[derive(Debug)]
pub(crate) struct CallObservation<'a> {
    pub tool: &'a str,
    pub arguments: &'a serde_json::Value,
    pub content: &'a str,
    pub is_error: bool,
    /// A command exited non-zero (or the call itself errored): a failed run.
    pub failed: bool,
    /// The call reported touching at least one file, or its side effects could
    /// not be observed (unknown is not "unchanged").
    pub mutated: bool,
    /// The tool declares itself a file mutation tool.
    pub mutating_tool: bool,
    /// Workspace mutation version when the call started.
    pub version_before: u64,
    /// Workspace mutation version after this call's side effects were applied.
    pub version_after: u64,
    pub model_step: u32,
    /// Content digests observed after this call's own file mutations.
    pub file_digests: &'a [(String, [u8; 32])],
    /// The tool declares this call an explicit external wait (`wait_task`, or
    /// a Worker wait action). Its repetition observes external work and is
    /// never counted as a no-progress loop.
    pub neutral: bool,
}

/// Persisted occurrences of one failing output that carry level-3 guidance.
const PERSISTED_FAILURE_GUIDANCE_REPEATS: u32 = 8;

#[derive(Debug, Clone)]
struct TrackedCall {
    outcome: [u8; 32],
    failed: bool,
    version_after: u64,
    step: u32,
    first_step: u32,
    repeats: u32,
    /// Final content of the files this call wrote, when known.
    state: Vec<(String, [u8; 32])>,
    /// Times this exact failing outcome persisted across workspace changes.
    persisted_repeats: u32,
    /// Persisted occurrences since level-3 guidance was attached.
    persisted_after_guidance: u32,
    /// Whether level-3 guidance has been attached to this failing call.
    failure_guidance_emitted: bool,
}

#[derive(Debug, Clone)]
struct RecentCall {
    fingerprint: [u8; 32],
    outcome: [u8; 32],
    tool: String,
    step: u32,
    neutral: bool,
}

#[derive(Debug, Clone)]
struct ReadCoverage {
    digest: [u8; 32],
    intervals: Vec<(u32, u32)>,
    redundant_count: u32,
    first_step: u32,
}

/// Containment state for one failing call whose identical output kept
/// recurring across workspace changes, after level-3 guidance was attached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PersistedFailureNotice {
    /// Total persisted occurrences of this failing output (workspace changed).
    pub total: u32,
    /// Persisted occurrences counted after the level-3 guidance was attached.
    pub after_guidance: u32,
}

/// Per-drive bounded progress tracker.
#[derive(Debug, Default)]
pub(crate) struct ProgressSignal {
    calls: HashMap<[u8; 32], TrackedCall>,
    order: VecDeque<[u8; 32]>,
    files: HashMap<String, VecDeque<([u8; 32], u32)>>,
    recent: VecDeque<RecentCall>,
    cycle_counts: HashMap<[u8; 32], u32>,
    read_coverage: HashMap<String, ReadCoverage>,
    no_change_streak: u32,
    no_change_first_step: u32,
    last_fingerprint: Option<[u8; 32]>,
    step: u32,
    step_seen: bool,
    step_progress: bool,
    step_any_non_neutral: bool,
    last_step_persisted_failure: Option<(u32, PersistedFailureNotice)>,
}

impl ProgressSignal {
    /// Observe one executed call and return the factual notes (empty for the
    /// normal path: no extra tokens when nothing repeated) plus whether the
    /// call supplied a new fact. `false` means the call supplied no new
    /// information: identical outcome/state, an identical or persisted failure
    /// output, a read of lines already read, or a call inside a repeating
    /// cycle.
    pub(crate) fn observe(&mut self, o: &CallObservation<'_>) -> (Vec<ProgressFact>, bool) {
        let mut facts = Vec::new();
        // Per-step summary for containment. A no-op mutation (a mutation tool
        // that reported no change) is not progress even when its arguments
        // differ from the previous call.
        if self.step != o.model_step {
            self.step = o.model_step;
            self.step_seen = false;
            self.step_progress = false;
            self.step_any_non_neutral = false;
            self.last_step_persisted_failure = None;
        }
        let fingerprint = call_fingerprint(o.tool, o.arguments);
        let outcome = outcome_digest(o);
        // An errored wait is not a wait observation: it is an ordinary failed
        // call and is accounted like one.
        let neutral = o.neutral && !o.is_error && !o.failed;
        let state = sorted_state(o.file_digests);
        let raw_changed = o.mutated || o.version_after > o.version_before;
        let previous = self.calls.remove(&fingerprint);

        let mut repeats = 1u32;
        let mut first_step = o.model_step;
        let mut same_failure = false;
        let mut unchanged_repeat = false;
        let mut identical_state = false;
        let mut failure_persisted = false;
        let mut persisted_repeats = 0u32;
        let mut persisted_after_guidance = 0u32;
        let mut failure_guidance_emitted = false;

        if let Some(prev) = &previous
            && prev.outcome == outcome
            && prev.failed == o.failed
        {
            // The files this call wrote ended in the same state as the
            // previous occurrence even though the workspace version moved:
            // self-churn (for example rewriting the same build artifact) is
            // still no observable state change.
            let same_state = o.mutated && !state.is_empty() && prev.state == state;
            let unchanged_since = prev.version_after == o.version_before;
            let state_unchanged = unchanged_since || same_state;
            let changed_this_call = raw_changed && !same_state;
            persisted_repeats = prev.persisted_repeats;
            persisted_after_guidance = prev.persisted_after_guidance;
            failure_guidance_emitted = prev.failure_guidance_emitted;
            if prev.failed {
                same_failure = true;
                if state_unchanged && !changed_this_call {
                    repeats = prev.repeats.saturating_add(1);
                    first_step = prev.first_step;
                    unchanged_repeat = true;
                } else {
                    first_step = prev.step;
                    failure_persisted = true;
                    persisted_repeats = prev.persisted_repeats.saturating_add(1);
                    if failure_guidance_emitted {
                        persisted_after_guidance = persisted_after_guidance.saturating_add(1);
                    }
                    if persisted_repeats >= PERSISTED_FAILURE_GUIDANCE_REPEATS {
                        failure_guidance_emitted = true;
                    }
                }
            } else if state_unchanged && !changed_this_call {
                repeats = prev.repeats.saturating_add(1);
                first_step = prev.first_step;
                unchanged_repeat = true;
                identical_state = same_state;
            }
        }

        // Only a real workspace state change counts as operation progress; a
        // rewrite that left the written files identical does not.
        let changed = raw_changed && !(unchanged_repeat && identical_state);

        if same_failure {
            if unchanged_repeat {
                if ProgressFact::noted(repeats) {
                    facts.push(ProgressFact {
                        kind: ProgressFactKind::IdenticalFailure,
                        repeats,
                        first_step,
                        step: o.model_step,
                        version: o.version_after,
                        tool: o.tool.to_string(),
                        path: None,
                    });
                }
            } else if failure_persisted {
                if persisted_repeats == 1 || ProgressFact::noted(persisted_repeats) {
                    facts.push(ProgressFact {
                        kind: ProgressFactKind::FailurePersisted,
                        repeats: persisted_repeats,
                        first_step,
                        step: o.model_step,
                        version: o.version_after,
                        tool: o.tool.to_string(),
                        path: None,
                    });
                }
                self.remember_persisted_failure(
                    o.model_step,
                    persisted_repeats,
                    persisted_after_guidance,
                );
            }
        } else if !changed && unchanged_repeat && repeats >= 2 && ProgressFact::noted(repeats) {
            let kind = if identical_state {
                ProgressFactKind::IdenticalState
            } else if o.mutating_tool && !o.mutated {
                ProgressFactKind::NoOpMutation
            } else {
                ProgressFactKind::IdenticalOutcome
            };
            facts.push(ProgressFact {
                kind,
                repeats,
                first_step,
                step: o.model_step,
                version: o.version_after,
                tool: o.tool.to_string(),
                path: None,
            });
        }

        // Information layer: a read of lines that were already read from the
        // unchanged file (different range, same bytes) carries no new fact.
        let mut redundant_read = false;
        if !o.is_error
            && !o.failed
            && o.tool == "read"
            && let Some((path, digest)) = o.file_digests.first()
            && let Some((first_line, last_line)) = read_line_span(o.content)
        {
            let key = normalize_path_key(path);
            if self.read_coverage.len() >= MAX_COVERED_FILES
                && !self.read_coverage.contains_key(&key)
            {
                self.read_coverage.clear();
            }
            let reset = self
                .read_coverage
                .get(&key)
                .is_some_and(|entry| entry.digest != *digest);
            if reset || !self.read_coverage.contains_key(&key) {
                self.read_coverage.insert(
                    key.clone(),
                    ReadCoverage {
                        digest: *digest,
                        intervals: Vec::new(),
                        redundant_count: 0,
                        first_step: o.model_step,
                    },
                );
            }
            if let Some(entry) = self.read_coverage.get_mut(&key) {
                if interval_covered(&entry.intervals, first_line, last_line) {
                    redundant_read = true;
                    // An identical call's own repeat cadence owns its notes;
                    // the redundant-read counter covers different ranges.
                    if !unchanged_repeat {
                        entry.redundant_count = entry.redundant_count.saturating_add(1);
                        if facts.is_empty() && ProgressFact::noted(entry.redundant_count) {
                            facts.push(ProgressFact {
                                kind: ProgressFactKind::RedundantRead,
                                repeats: entry.redundant_count,
                                first_step: entry.first_step,
                                step: o.model_step,
                                version: o.version_after,
                                tool: o.tool.to_string(),
                                path: Some(path.clone()),
                            });
                        }
                    }
                } else {
                    add_interval(&mut entry.intervals, first_line, last_line);
                    entry.redundant_count = 0;
                }
            }
        }

        // A call repeated inside a cycle of calls (A→B→A→B …) established no
        // progress even when its own state churned between cycles.
        let cycle_member = self.observe_cycle(o, fingerprint, outcome, neutral, &mut facts);

        if self.calls.len() >= MAX_TRACKED_CALLS {
            while let Some(old) = self.order.pop_front() {
                if self.calls.remove(&old).is_some() {
                    break;
                }
            }
        }
        self.calls.insert(
            fingerprint,
            TrackedCall {
                outcome,
                failed: o.failed,
                version_after: o.version_after,
                step: o.model_step,
                first_step,
                repeats,
                state,
                persisted_repeats: if same_failure { persisted_repeats } else { 0 },
                persisted_after_guidance: if same_failure {
                    persisted_after_guidance
                } else {
                    0
                },
                failure_guidance_emitted: if same_failure {
                    failure_guidance_emitted
                } else {
                    false
                },
            },
        );
        self.order.push_back(fingerprint);

        // Consecutive executed calls without any observable change, whether or
        // not their arguments matched (an alternating no-op rewrite never
        // repeats one fingerprint but still moves nothing).
        let no_change = !changed
            && ((o.failed && same_failure)
                || (!o.failed && identical_state)
                || (!o.failed && o.mutating_tool && !o.mutated)
                || (!o.failed && unchanged_repeat && repeats >= 2));
        if changed || !no_change {
            self.no_change_streak = 0;
        } else {
            if self.no_change_streak == 0 {
                self.no_change_first_step = o.model_step;
            }
            self.no_change_streak = self.no_change_streak.saturating_add(1);
            // A streak note names a run of DIFFERENT actions that all changed
            // nothing. Repeating one identical call is already described by
            // its own repeat note; a second note for the same observation
            // would only add noise.
            let different_action = self.last_fingerprint != Some(fingerprint);
            if facts.is_empty() && different_action && ProgressFact::noted(self.no_change_streak) {
                facts.push(ProgressFact {
                    kind: ProgressFactKind::NoProgressStreak,
                    repeats: self.no_change_streak,
                    first_step: self.no_change_first_step,
                    step: o.model_step,
                    version: o.version_after,
                    tool: o.tool.to_string(),
                    path: None,
                });
            }
        }

        self.observe_digests(o, &mut facts);
        self.last_fingerprint = Some(fingerprint);

        // A repeated identical failure output does not tell the model anything
        // new even after the workspace moved; an actual state change by this
        // call is still operation progress.
        let new_fact = !unchanged_repeat && !(failure_persisted && !raw_changed) && !redundant_read;

        // Per-step summary for containment.
        self.step_seen = true;
        if !neutral {
            self.step_any_non_neutral = true;
            let call_progress =
                !cycle_member && (changed || (new_fact && (!o.mutating_tool || o.mutated)));
            if call_progress {
                self.step_progress = true;
            }
        }
        (facts, new_fact)
    }

    /// Persisted identical failure state for this step, when one was observed.
    pub(crate) fn persisted_failure_containment(
        &self,
        step: u32,
    ) -> Option<PersistedFailureNotice> {
        self.last_step_persisted_failure
            .filter(|(seen, _)| *seen == step)
            .map(|(_, notice)| notice)
    }

    /// The model-visible context was folded: previously read lines may no
    /// longer be present for the model, so re-reading them is legitimate and
    /// the coverage baseline is dropped. Repeat history itself is preserved.
    pub(crate) fn note_context_folded(&mut self) {
        self.read_coverage.clear();
    }

    fn remember_persisted_failure(&mut self, step: u32, total: u32, after_guidance: u32) {
        let notice = PersistedFailureNotice {
            total,
            after_guidance,
        };
        match &mut self.last_step_persisted_failure {
            Some((seen, existing)) if *seen == step => {
                if notice.after_guidance >= existing.after_guidance
                    && notice.total >= existing.total
                {
                    *existing = notice;
                }
            }
            _ => self.last_step_persisted_failure = Some((step, notice)),
        }
    }

    /// Detect a short sequence of calls repeating as the same cycle. Returns
    /// whether the current call is part of a repeating cycle.
    fn observe_cycle(
        &mut self,
        o: &CallObservation<'_>,
        fingerprint: [u8; 32],
        outcome: [u8; 32],
        neutral: bool,
        facts: &mut Vec<ProgressFact>,
    ) -> bool {
        self.recent.push_back(RecentCall {
            fingerprint,
            outcome,
            tool: o.tool.to_string(),
            step: o.model_step,
            neutral,
        });
        while self.recent.len() > MAX_CYCLE_WINDOW {
            self.recent.pop_front();
        }
        let len = self.recent.len();
        if len < 4 {
            return false;
        }
        let recent: Vec<&RecentCall> = self.recent.iter().collect();
        for k in 2..=MAX_CYCLE_LEN {
            if len < 2 * k {
                continue;
            }
            let last = &recent[len - k..len];
            if last.iter().any(|call| call.neutral) {
                continue;
            }
            let previous = &recent[len - 2 * k..len - k];
            if !cycles_match(last, previous) {
                continue;
            }
            // A window of one repeated call is the ordinary repeat path.
            if last
                .iter()
                .all(|call| call.fingerprint == last[0].fingerprint)
            {
                continue;
            }
            let mut count = 2u32;
            let mut blocks = 2usize;
            while len >= (blocks + 1) * k {
                let earlier = &recent[len - (blocks + 1) * k..len - blocks * k];
                if earlier.iter().any(|call| call.neutral) || !cycles_match(last, earlier) {
                    break;
                }
                count = count.saturating_add(1);
                blocks += 1;
            }
            let key = cycle_pattern_hash(last);
            let previous_count = self.cycle_counts.get(&key).copied().unwrap_or(0);
            if count > previous_count {
                self.cycle_counts.insert(key, count);
            }
            if facts.is_empty() && count > previous_count && (count == 2 || count.is_power_of_two())
            {
                let first_index = len - count as usize * k;
                let tools: Vec<&str> = last.iter().map(|call| call.tool.as_str()).collect();
                facts.push(ProgressFact {
                    kind: ProgressFactKind::RepeatingCycle,
                    repeats: count,
                    first_step: recent[first_index].step,
                    step: o.model_step,
                    version: o.version_after,
                    tool: tools.join(" -> "),
                    path: None,
                });
            }
            return count >= 2;
        }
        // No trailing cycle matches any more: a restarted loop starts its
        // repeat counts from scratch.
        self.cycle_counts.clear();
        false
    }

    /// Structural outcome of one model step's executed calls. `None` when no
    /// executed call was observed for that step (the normal quiet round).
    pub(crate) fn step_progress(&self, step: u32) -> Option<StepProgress> {
        if !self.step_seen || self.step != step {
            return None;
        }
        Some(if self.step_progress {
            StepProgress::Progress
        } else if self.step_any_non_neutral {
            StepProgress::NoProgress
        } else {
            StepProgress::Neutral
        })
    }

    fn observe_digests(&mut self, o: &CallObservation<'_>, facts: &mut Vec<ProgressFact>) {
        for (path, digest) in o.file_digests {
            let history = self.files.entry(path.clone()).or_default();
            if history.back().is_some_and(|(last, _)| last == digest) {
                continue;
            }
            let mut earlier: Option<(u32, u32)> = None;
            for (index, (seen, step)) in history.iter().rev().enumerate() {
                if seen == digest {
                    earlier = Some((index as u32 + 1, *step));
                    break;
                }
            }
            history.push_back((*digest, o.model_step));
            while history.len() > MAX_FILE_HISTORY {
                history.pop_front();
            }
            if let Some((back, first_step)) = earlier {
                facts.push(ProgressFact {
                    kind: ProgressFactKind::Oscillation,
                    repeats: back,
                    first_step,
                    step: o.model_step,
                    version: o.version_after,
                    tool: o.tool.to_string(),
                    path: Some(path.clone()),
                });
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn no_change_streak(&self) -> u32 {
        self.no_change_streak
    }
}

fn call_fingerprint(tool: &str, arguments: &serde_json::Value) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(tool.as_bytes());
    hasher.update([0]);
    hash_canonical_json(&mut hasher, arguments);
    hasher.finalize().into()
}

/// Canonical argument bytes: object keys sorted, explicit nulls (which every
/// tool's optional field treats as absent) ignored, so harmless argument
/// reordering or a null-vs-omitted optional field stays the same call.
fn hash_canonical_json(hasher: &mut Sha256, value: &serde_json::Value) {
    match value {
        serde_json::Value::Null => hasher.update(b"n"),
        serde_json::Value::Bool(flag) => hasher.update(if *flag { b"t" } else { b"f" }),
        serde_json::Value::Number(number) => {
            hasher.update(b"#");
            hasher.update(number.to_string().as_bytes());
        }
        serde_json::Value::String(text) => {
            hasher.update(b"s");
            hasher.update((text.len() as u64).to_le_bytes());
            hasher.update(text.as_bytes());
        }
        serde_json::Value::Array(items) => {
            hasher.update(b"[");
            hasher.update((items.len() as u64).to_le_bytes());
            for item in items {
                hash_canonical_json(hasher, item);
            }
        }
        serde_json::Value::Object(map) => {
            let mut entries: Vec<(&String, &serde_json::Value)> =
                map.iter().filter(|(_, value)| !value.is_null()).collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            hasher.update(b"{");
            hasher.update((entries.len() as u64).to_le_bytes());
            for (key, value) in entries {
                hasher.update((key.len() as u64).to_le_bytes());
                hasher.update(key.as_bytes());
                hash_canonical_json(hasher, value);
            }
        }
    }
}

fn outcome_digest(o: &CallObservation<'_>) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update([u8::from(o.is_error), u8::from(o.failed)]);
    hasher.update(normalize_volatile(o.content).as_bytes());
    hasher.finalize().into()
}

fn sorted_state(digests: &[(String, [u8; 32])]) -> Vec<(String, [u8; 32])> {
    let mut state: Vec<(String, [u8; 32])> = digests
        .iter()
        .map(|(path, digest)| (normalize_path_key(path), *digest))
        .collect();
    state.sort_by(|a, b| a.0.cmp(&b.0));
    state.dedup();
    state
}

fn normalize_path_key(path: &str) -> String {
    path.trim_start_matches("./").to_string()
}

const VOLATILE_TIMESTAMP: &str = "<timestamp>";
const VOLATILE_DURATION: &str = "<duration>";
const VOLATILE_PID: &str = "<pid>";

/// Replace volatile tokens that change between identical observations of the
/// same fact: full date-times (ISO and `ls`-style), millisecond/microsecond
/// durations, and `pid=123` style process ids. Everything else stays byte
/// significant, so real content or diagnostic changes still differ.
pub(crate) fn normalize_volatile(content: &str) -> String {
    if content.len() > 1024 * 1024 {
        return content.to_string();
    }
    let bytes = content.as_bytes();
    let mut out = String::with_capacity(content.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if let Some(end) = match_iso_timestamp(bytes, index) {
            out.push_str(VOLATILE_TIMESTAMP);
            index = end;
            continue;
        }
        if let Some(end) = match_ls_timestamp(bytes, index) {
            out.push_str(VOLATILE_TIMESTAMP);
            index = end;
            continue;
        }
        if let Some(end) = match_duration(bytes, index) {
            out.push_str(VOLATILE_DURATION);
            index = end;
            continue;
        }
        if let Some(end) = match_pid(bytes, index) {
            out.push_str(VOLATILE_PID);
            index = end;
            continue;
        }
        let Some(ch) = content[index..].chars().next() else {
            break;
        };
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

fn token_boundary_before(bytes: &[u8], index: usize) -> bool {
    index == 0 || {
        let byte = bytes[index - 1];
        !byte.is_ascii_alphanumeric() && byte != b'_' && byte != b'.'
    }
}

fn token_boundary_after(bytes: &[u8], end: usize) -> bool {
    end >= bytes.len() || {
        let byte = bytes[end];
        !byte.is_ascii_alphanumeric() && byte != b'_'
    }
}

fn digits_at(bytes: &[u8], index: usize, count: usize) -> bool {
    index + count <= bytes.len() && bytes[index..index + count].iter().all(u8::is_ascii_digit)
}

fn match_iso_timestamp(bytes: &[u8], index: usize) -> Option<usize> {
    if !token_boundary_before(bytes, index) {
        return None;
    }
    // YYYY-MM-DD
    if !(digits_at(bytes, index, 4)
        && index + 9 < bytes.len()
        && bytes[index + 4] == b'-'
        && digits_at(bytes, index + 5, 2)
        && bytes[index + 7] == b'-'
        && digits_at(bytes, index + 8, 2))
    {
        return None;
    }
    let date_end = index + 10;
    if date_end >= bytes.len() || (bytes[date_end] != b'T' && bytes[date_end] != b' ') {
        return None;
    }
    let time_start = date_end + 1;
    if !(digits_at(bytes, time_start, 2)
        && time_start + 5 <= bytes.len()
        && bytes[time_start + 2] == b':'
        && digits_at(bytes, time_start + 3, 2)
        && bytes[time_start + 5] == b':'
        && digits_at(bytes, time_start + 6, 2))
    {
        return None;
    }
    let mut end = time_start + 8;
    if end < bytes.len() && bytes[end] == b'.' {
        let mut cursor = end + 1;
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() && cursor - end <= 9 {
            cursor += 1;
        }
        if cursor > end + 1 {
            end = cursor;
        }
    }
    if end < bytes.len() && bytes[end] == b'Z' {
        end += 1;
    } else if end + 1 < bytes.len()
        && (bytes[end] == b'+' || bytes[end] == b'-')
        && digits_at(bytes, end + 1, 2)
    {
        end += 3;
        if end < bytes.len() && bytes[end] == b':' && digits_at(bytes, end + 1, 2) {
            end += 3;
        } else if digits_at(bytes, end, 2) {
            end += 2;
        }
    }
    token_boundary_after(bytes, end).then_some(end)
}

fn match_ls_timestamp(bytes: &[u8], index: usize) -> Option<usize> {
    const MONTHS: [&[u8; 3]; 12] = [
        b"Jan", b"Feb", b"Mar", b"Apr", b"May", b"Jun", b"Jul", b"Aug", b"Sep", b"Oct", b"Nov",
        b"Dec",
    ];
    if !token_boundary_before(bytes, index) || index + 3 > bytes.len() {
        return None;
    }
    if !MONTHS
        .iter()
        .any(|month| bytes[index..index + 3] == month[..])
    {
        return None;
    }
    let mut cursor = index + 3;
    if cursor >= bytes.len() || bytes[cursor] != b' ' {
        return None;
    }
    while cursor < bytes.len() && bytes[cursor] == b' ' {
        cursor += 1;
    }
    let day_start = cursor;
    while cursor < bytes.len() && bytes[cursor].is_ascii_digit() && cursor - day_start < 2 {
        cursor += 1;
    }
    if cursor == day_start || cursor >= bytes.len() || bytes[cursor] != b' ' {
        return None;
    }
    while cursor < bytes.len() && bytes[cursor] == b' ' {
        cursor += 1;
    }
    if !(digits_at(bytes, cursor, 2)
        && cursor + 5 <= bytes.len()
        && bytes[cursor + 2] == b':'
        && digits_at(bytes, cursor + 3, 2))
    {
        return None;
    }
    let mut end = cursor + 5;
    if end + 3 <= bytes.len() && bytes[end] == b':' && digits_at(bytes, end + 1, 2) {
        end += 3;
    }
    let next = bytes.get(end).copied();
    if next.is_some_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_') {
        return None;
    }
    Some(end)
}

fn match_duration(bytes: &[u8], index: usize) -> Option<usize> {
    if !token_boundary_before(bytes, index) || !bytes[index].is_ascii_digit() {
        return None;
    }
    let mut cursor = index;
    while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
        cursor += 1;
    }
    if cursor < bytes.len() && bytes[cursor] == b'.' && digits_at(bytes, cursor + 1, 1) {
        cursor += 1;
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            cursor += 1;
        }
    }
    let rest = &bytes[cursor..];
    let unit_len = if rest.starts_with(b"ms") || rest.starts_with(b"us") || rest.starts_with(b"ns")
    {
        2
    } else if rest.starts_with(&[0xC2, 0xB5, b's']) {
        3
    } else {
        return None;
    };
    let end = cursor + unit_len;
    token_boundary_after(bytes, end).then_some(end)
}

fn match_pid(bytes: &[u8], index: usize) -> Option<usize> {
    if !token_boundary_before(bytes, index) || index + 3 > bytes.len() {
        return None;
    }
    if !bytes[index..index + 3].eq_ignore_ascii_case(b"pid") {
        return None;
    }
    let mut cursor = index + 3;
    while cursor < bytes.len() && bytes[cursor] == b' ' {
        cursor += 1;
    }
    if cursor < bytes.len() && matches!(bytes[cursor], b'=' | b':' | b'#') {
        cursor += 1;
        while cursor < bytes.len() && bytes[cursor] == b' ' {
            cursor += 1;
        }
    }
    let start = cursor;
    while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
        cursor += 1;
    }
    if cursor == start {
        return None;
    }
    token_boundary_after(bytes, cursor).then_some(cursor)
}

/// Line span of a `read` tool result, parsed from its rendered line numbers
/// (`   12│text`). Returns `None` when the result is not a plain rendered
/// window (so unexpected formats are never classified).
fn read_line_span(content: &str) -> Option<(u32, u32)> {
    const ANCHOR: &[u8] = "\u{2502}".as_bytes();
    let mut first: Option<u32> = None;
    let mut last: Option<u32> = None;
    let mut parsed = 0usize;
    for line in content.lines() {
        let bytes = line.as_bytes();
        let mut index = 0usize;
        while index < bytes.len() && bytes[index] == b' ' {
            index += 1;
        }
        let digit_start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index > digit_start && bytes[index..].starts_with(ANCHOR) {
            let Ok(number) = line[digit_start..index].parse::<u32>() else {
                return None;
            };
            parsed += 1;
            first = Some(first.map_or(number, |value| value.min(number)));
            last = Some(last.map_or(number, |value| value.max(number)));
            continue;
        }
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('…') || trimmed.starts_with("(no lines") {
            continue;
        }
        return None;
    }
    if parsed == 0 {
        return None;
    }
    Some((first?, last?))
}

fn interval_covered(intervals: &[(u32, u32)], first: u32, last: u32) -> bool {
    let mut cursor = first;
    loop {
        let Some(&(_start, end)) = intervals
            .iter()
            .find(|&&(start, end)| start <= cursor && cursor <= end)
        else {
            return false;
        };
        if end >= last {
            return true;
        }
        cursor = end.saturating_add(1);
    }
}

fn add_interval(intervals: &mut Vec<(u32, u32)>, first: u32, last: u32) {
    intervals.push((first, last));
    intervals.sort_unstable();
    let mut merged: Vec<(u32, u32)> = Vec::with_capacity(intervals.len());
    for &(start, end) in intervals.iter() {
        if let Some(previous) = merged.last_mut()
            && start <= previous.1.saturating_add(1)
        {
            previous.1 = previous.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    *intervals = merged;
}

fn cycles_match(last: &[&RecentCall], earlier: &[&RecentCall]) -> bool {
    last.len() == earlier.len()
        && last.iter().zip(earlier.iter()).all(|(a, b)| {
            !a.neutral && !b.neutral && a.fingerprint == b.fingerprint && a.outcome == b.outcome
        })
}

/// Rotation-invariant identity of a cycle so the same cycle detected on each
/// of its calls shares one repeat counter.
fn cycle_pattern_hash(block: &[&RecentCall]) -> [u8; 32] {
    let pairs: Vec<([u8; 32], [u8; 32])> = block
        .iter()
        .map(|call| (call.fingerprint, call.outcome))
        .collect();
    let k = pairs.len();
    let mut best = 0usize;
    for start in 1..k {
        let candidate: Vec<_> = pairs[start..]
            .iter()
            .chain(pairs[..start].iter())
            .copied()
            .collect();
        let current: Vec<_> = pairs[best..]
            .iter()
            .chain(pairs[..best].iter())
            .copied()
            .collect();
        if candidate < current {
            best = start;
        }
    }
    let mut hasher = Sha256::new();
    for pair in pairs[best..].iter().chain(pairs[..best].iter()) {
        hasher.update(pair.0);
        hasher.update(pair.1);
    }
    hasher.finalize().into()
}

/// Content digest of one workspace file, when it is a regular file within the
/// size bound. Reads the CURRENT workspace after the call wrote it.
pub(crate) fn digest_file(
    workspace: Option<&leveler_execution::Workspace>,
    path: &str,
) -> Option<[u8; 32]> {
    let workspace = workspace?;
    let resolved = workspace
        .resolve_for_read(path.trim_start_matches("./"))
        .ok()?;
    let metadata = std::fs::metadata(&resolved).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_DIGEST_BYTES {
        return None;
    }
    let bytes = std::fs::read(&resolved).ok()?;
    Some(Sha256::digest(&bytes).into())
}

/// The model-visible note appended to a tool result. Concise, factual, no
/// refusal and no new instruction layer: it states what repeated and what did
/// not change, and at higher levels the existing recorded requirements.
pub(crate) fn render_note(fact: &ProgressFact, blockers: Option<&str>) -> String {
    let mut note = String::new();
    match fact.kind {
        ProgressFactKind::NoOpMutation => {
            note.push_str(&format!(
                "\n[progress] No observable change: `{}` reported no file change (workspace \
                 version {} unchanged). This is identical no-op attempt #{}.",
                fact.tool, fact.version, fact.repeats
            ));
        }
        ProgressFactKind::IdenticalOutcome => {
            note.push_str(&format!(
                "\n[progress] No new information: this `{}` call is identical to the one at \
                 step {} and returned the same result; the workspace has not changed since \
                 (version {}). This is unchanged attempt #{}.",
                fact.tool, fact.first_step, fact.version, fact.repeats
            ));
        }
        ProgressFactKind::IdenticalState => {
            note.push_str(&format!(
                "\n[progress] No new state: this `{}` call left the files it wrote with the same \
                 content as at step {} (workspace version {}). This is unchanged attempt #{}.",
                fact.tool, fact.first_step, fact.version, fact.repeats
            ));
        }
        ProgressFactKind::IdenticalFailure => {
            note.push_str(&format!(
                "\n[progress] Same failure again: this `{}` call is identical to the one at \
                 step {} and returned the same output; the workspace has not changed since \
                 (version {}). This is identical attempt #{}.",
                fact.tool, fact.first_step, fact.version, fact.repeats
            ));
        }
        ProgressFactKind::FailurePersisted => {
            note.push_str(&format!(
                "\n[progress] Unchanged failure: this `{}` call failed again with the same \
                 output at step {} as at step {} (workspace version {}). The workspace changed \
                 since that earlier run, but the change did not alter this result.",
                fact.tool, fact.step, fact.first_step, fact.version
            ));
            if fact.repeats > 1 {
                note.push_str(&format!(
                    " This exact failing output has now persisted across changes {} times.",
                    fact.repeats
                ));
            }
        }
        ProgressFactKind::NoProgressStreak => {
            note.push_str(&format!(
                "\n[progress] No observable change: the last {} executed calls since step {} \
                 changed nothing in the workspace (version {} unchanged); this call was `{}`.",
                fact.repeats, fact.first_step, fact.version, fact.tool
            ));
        }
        ProgressFactKind::Oscillation => {
            let path = fact.path.as_deref().unwrap_or("?");
            note.push_str(&format!(
                "\n[progress] Oscillation: `{path}` returned to the content it had after step \
                 {} ({} mutations ago: the intermediate change was reverted; net change across \
                 those mutations is zero).",
                fact.first_step, fact.repeats
            ));
        }
        ProgressFactKind::RepeatingCycle => {
            note.push_str(&format!(
                "\n[progress] Repeating loop: the call sequence [{}] has repeated as the same \
                 cycle {} times since step {}; each call returned the same result and opened no \
                 new fact.",
                fact.tool, fact.repeats, fact.first_step
            ));
        }
        ProgressFactKind::RedundantRead => {
            let path = fact.path.as_deref().unwrap_or("?");
            note.push_str(&format!(
                "\n[progress] No new information: `{path}` lines were already read at step {} \
                 and the file has not changed since. This is redundant read #{}.",
                fact.first_step, fact.repeats
            ));
        }
    }
    if !matches!(fact.kind, ProgressFactKind::Oscillation) {
        if fact.level() >= 2
            && let Some(blockers) = blockers.filter(|text| !text.trim().is_empty())
        {
            note.push_str("\nRecorded requirements still owed:\n");
            note.push_str(blockers.trim_end());
        }
        if fact.level() >= 3 {
            let subject = match fact.kind {
                ProgressFactKind::RepeatingCycle => "repeating this cycle",
                _ => "repeating this call",
            };
            note.push_str(&format!(
                "\nNo recorded fact has changed across these {} repeated iterations; {subject} has \
                 not advanced the requirement above. Change the approach, or correct the \
                 recorded requirement if it misstates what the user asked, before trying again.",
                fact.repeats
            ));
        }
    }
    note
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[allow(clippy::too_many_arguments)]
    fn observe(
        signal: &mut ProgressSignal,
        tool: &str,
        args: serde_json::Value,
        content: &str,
        is_error: bool,
        failed: bool,
        mutated: bool,
        mutating_tool: bool,
        version_before: u64,
        version_after: u64,
        step: u32,
        digests: &[(String, [u8; 32])],
    ) -> Vec<ProgressFact> {
        observe_with_fact(
            signal,
            tool,
            args,
            content,
            is_error,
            failed,
            mutated,
            mutating_tool,
            version_before,
            version_after,
            step,
            digests,
        )
        .0
    }

    #[allow(clippy::too_many_arguments)]
    fn observe_with_fact(
        signal: &mut ProgressSignal,
        tool: &str,
        args: serde_json::Value,
        content: &str,
        is_error: bool,
        failed: bool,
        mutated: bool,
        mutating_tool: bool,
        version_before: u64,
        version_after: u64,
        step: u32,
        digests: &[(String, [u8; 32])],
    ) -> (Vec<ProgressFact>, bool) {
        signal.observe(&CallObservation {
            tool,
            arguments: &args,
            content,
            is_error,
            failed,
            mutated,
            mutating_tool,
            version_before,
            version_after,
            model_step: step,
            file_digests: digests,
            neutral: false,
        })
    }

    #[test]
    fn a_repeated_identical_read_is_noted_at_two_and_four_but_not_three() {
        let mut s = ProgressSignal::default();
        let args = json!({"path": "src/lib.rs"});
        for step in 1..=4 {
            let facts = observe(
                &mut s,
                "read",
                args.clone(),
                "same file",
                false,
                false,
                false,
                false,
                0,
                0,
                step,
                &[],
            );
            if step == 2 {
                assert_eq!(facts.len(), 1, "{facts:?}");
                assert_eq!(facts[0].kind, ProgressFactKind::IdenticalOutcome);
                assert_eq!(facts[0].repeats, 2);
                assert_eq!(facts[0].first_step, 1);
                assert_eq!(facts[0].level(), 1);
            } else if step == 3 {
                assert!(
                    facts.is_empty(),
                    "attempt 3 is not a note boundary: {facts:?}"
                );
            } else if step == 4 {
                assert_eq!(facts.len(), 1);
                assert_eq!(facts[0].repeats, 4);
                assert_eq!(facts[0].level(), 2);
            } else {
                assert!(facts.is_empty());
            }
        }
    }

    #[test]
    fn a_workspace_change_resets_the_repeat() {
        let mut s = ProgressSignal::default();
        let args = json!({"command": "cat proof.txt"});
        observe(
            &mut s,
            "command",
            args.clone(),
            "exit: 0\nPROOF_42",
            false,
            false,
            false,
            false,
            0,
            0,
            1,
            &[],
        );
        observe(
            &mut s,
            "command",
            args.clone(),
            "exit: 0\nPROOF_42",
            false,
            false,
            false,
            false,
            0,
            0,
            2,
            &[],
        );
        // An edit moved the workspace: the next identical result is a fresh
        // baseline, not a repeat.
        let facts = observe(
            &mut s,
            "command",
            args.clone(),
            "exit: 0\nPROOF_42",
            false,
            false,
            false,
            false,
            1,
            1,
            3,
            &[],
        );
        assert!(facts.is_empty(), "{facts:?}");
        let facts = observe(
            &mut s,
            "command",
            args.clone(),
            "exit: 0\nPROOF_42",
            false,
            false,
            false,
            false,
            1,
            1,
            4,
            &[],
        );
        assert_eq!(facts.len(), 1, "repeat from the new baseline: {facts:?}");
        assert_eq!(facts[0].repeats, 2);
        assert_eq!(facts[0].first_step, 3);
    }

    #[test]
    fn different_arguments_are_not_an_identical_repeat() {
        let mut s = ProgressSignal::default();
        observe(
            &mut s,
            "read",
            json!({"path": "a", "start_line": 1, "end_line": 10}),
            "x",
            false,
            false,
            false,
            false,
            0,
            0,
            1,
            &[],
        );
        let facts = observe(
            &mut s,
            "read",
            json!({"path": "a", "start_line": 11, "end_line": 20}),
            "x",
            false,
            false,
            false,
            false,
            0,
            0,
            2,
            &[],
        );
        assert!(facts.is_empty(), "{facts:?}");
    }

    #[test]
    fn a_repeated_no_op_mutation_with_identical_args_is_named_no_op() {
        let mut s = ProgressSignal::default();
        let args = json!({"path": "proof.txt", "old_text": "PROOF_42", "new_text": "PROOF_42"});
        observe(
            &mut s,
            "edit",
            args.clone(),
            "No change to proof.txt",
            false,
            false,
            false,
            true,
            0,
            0,
            1,
            &[],
        );
        let facts = observe(
            &mut s,
            "edit",
            args.clone(),
            "No change to proof.txt",
            false,
            false,
            false,
            true,
            0,
            0,
            2,
            &[],
        );
        assert_eq!(facts.len(), 1, "{facts:?}");
        assert_eq!(facts[0].kind, ProgressFactKind::NoOpMutation);
    }

    #[test]
    fn alternating_no_op_mutations_form_a_streak() {
        let mut s = ProgressSignal::default();
        for (step, tool, args) in [
            (
                1,
                "write",
                json!({"path": "proof.txt", "content": "PROOF_42"}),
            ),
            (
                2,
                "edit",
                json!({"path": "proof.txt", "old_text": "PROOF_42", "new_text": "PROOF_42"}),
            ),
            (
                3,
                "write",
                json!({"path": "proof.txt", "content": "PROOF_42"}),
            ),
        ] {
            let facts = observe(
                &mut s,
                tool,
                args,
                "No change to proof.txt",
                false,
                false,
                false,
                true,
                0,
                0,
                step,
                &[],
            );
            if step == 2 {
                assert_eq!(facts.len(), 1, "{facts:?}");
                assert_eq!(facts[0].kind, ProgressFactKind::NoProgressStreak);
                assert_eq!(facts[0].repeats, 2);
                assert_eq!(facts[0].first_step, 1);
            }
        }
        assert_eq!(s.no_change_streak(), 3);
    }

    #[test]
    fn a_successful_edit_resets_the_no_change_streak() {
        let mut s = ProgressSignal::default();
        observe(
            &mut s,
            "edit",
            json!({"path": "a", "old_text": "x", "new_text": "x"}),
            "No change to a",
            false,
            false,
            false,
            true,
            0,
            0,
            1,
            &[],
        );
        observe(
            &mut s,
            "edit",
            json!({"path": "a", "old_text": "x", "new_text": "y"}),
            "Updated a (1)",
            false,
            false,
            true,
            true,
            0,
            1,
            2,
            &[],
        );
        assert_eq!(s.no_change_streak(), 0);
    }

    #[test]
    fn identical_failure_repeats_and_persists_across_a_change() {
        let mut s = ProgressSignal::default();
        let args = json!({"command": "python3 -m unittest"});
        observe(
            &mut s,
            "command",
            args.clone(),
            "exit: 1\nFAILED test_x",
            true,
            true,
            false,
            false,
            0,
            0,
            1,
            &[],
        );
        let facts = observe(
            &mut s,
            "command",
            args.clone(),
            "exit: 1\nFAILED test_x",
            true,
            true,
            false,
            false,
            0,
            0,
            2,
            &[],
        );
        assert_eq!(facts.len(), 1, "{facts:?}");
        assert_eq!(facts[0].kind, ProgressFactKind::IdenticalFailure);

        // An edit moved the tree; the same command produces the same failure.
        let facts = observe(
            &mut s,
            "command",
            args.clone(),
            "exit: 1\nFAILED test_x",
            true,
            true,
            false,
            false,
            2,
            2,
            3,
            &[],
        );
        assert_eq!(facts.len(), 1, "{facts:?}");
        assert_eq!(facts[0].kind, ProgressFactKind::FailurePersisted);
        assert_eq!(facts[0].first_step, 2);

        // A different failure output is new information: no note.
        let facts = observe(
            &mut s,
            "command",
            args.clone(),
            "exit: 1\nFAILED test_y",
            true,
            true,
            false,
            false,
            2,
            2,
            4,
            &[],
        );
        assert!(facts.is_empty(), "{facts:?}");
    }

    #[test]
    fn a_failing_command_that_mutated_the_tree_is_not_unchanged() {
        let mut s = ProgressSignal::default();
        let args = json!({"command": "fmt && test"});
        observe(
            &mut s,
            "command",
            args.clone(),
            "exit: 1\nFAILED",
            true,
            true,
            true,
            false,
            0,
            1,
            1,
            &[],
        );
        let facts = observe(
            &mut s,
            "command",
            args.clone(),
            "exit: 1\nFAILED",
            true,
            true,
            true,
            false,
            1,
            2,
            2,
            &[],
        );
        // The call itself changed the workspace each time: the failure is
        // reported as persisted, never as "workspace unchanged".
        assert_eq!(facts.len(), 1, "{facts:?}");
        assert_eq!(facts[0].kind, ProgressFactKind::FailurePersisted);
    }

    #[test]
    fn oscillation_detects_a_b_a_and_ignores_monotone_changes() {
        let mut s = ProgressSignal::default();
        let a = [1u8; 32];
        let b = [2u8; 32];
        let c = [3u8; 32];
        let path = "src/lib.rs".to_string();
        let write = json!({"path": "src/lib.rs", "content": "..."});
        let f1 = observe(
            &mut s,
            "write",
            write.clone(),
            "Created",
            false,
            false,
            true,
            true,
            0,
            1,
            1,
            &[(path.clone(), a)],
        );
        assert!(f1.is_empty());
        let f2 = observe(
            &mut s,
            "write",
            write.clone(),
            "Replaced",
            false,
            false,
            true,
            true,
            1,
            2,
            2,
            &[(path.clone(), b)],
        );
        assert!(f2.is_empty());
        let f3 = observe(
            &mut s,
            "write",
            write.clone(),
            "Replaced",
            false,
            false,
            true,
            true,
            2,
            3,
            3,
            &[(path.clone(), a)],
        );
        assert_eq!(f3.len(), 1, "{f3:?}");
        assert_eq!(f3[0].kind, ProgressFactKind::Oscillation);
        assert_eq!(f3[0].repeats, 2);
        assert_eq!(f3[0].first_step, 1);
        assert_eq!(f3[0].path.as_deref(), Some("src/lib.rs"));
        // A → B → C has no return.
        let mut mono = ProgressSignal::default();
        observe(
            &mut mono,
            "write",
            write.clone(),
            "Created",
            false,
            false,
            true,
            true,
            0,
            1,
            1,
            &[(path.clone(), a)],
        );
        observe(
            &mut mono,
            "write",
            write.clone(),
            "Replaced",
            false,
            false,
            true,
            true,
            1,
            2,
            2,
            &[(path.clone(), b)],
        );
        let f4 = observe(
            &mut mono,
            "write",
            write.clone(),
            "Replaced",
            false,
            false,
            true,
            true,
            2,
            3,
            3,
            &[(path.clone(), c)],
        );
        assert!(f4.is_empty(), "{f4:?}");
    }

    #[test]
    fn notes_render_blockers_only_from_level_two_and_guidance_from_level_three() {
        let base = ProgressFact {
            kind: ProgressFactKind::IdenticalOutcome,
            repeats: 2,
            first_step: 1,
            step: 5,
            version: 3,
            tool: "command".into(),
            path: None,
        };
        let l1 = render_note(&base, Some("- R1 [content] x"));
        assert!(!l1.contains("Recorded requirements"), "{l1}");
        let l2 = render_note(
            &ProgressFact {
                repeats: 4,
                ..base.clone()
            },
            Some("- R1 [content] x"),
        );
        assert!(
            l2.contains("Recorded requirements still owed:\n- R1 [content] x"),
            "{l2}"
        );
        assert!(!l2.contains("Change the approach"), "{l2}");
        let l3 = render_note(
            &ProgressFact { repeats: 8, ..base },
            Some("- R1 [content] x"),
        );
        assert!(l3.contains("Change the approach"), "{l3}");
    }

    #[test]
    fn an_exact_repeat_is_not_a_new_fact_but_new_output_or_a_change_is() {
        let mut s = ProgressSignal::default();
        let args = json!({"command": "cat a.txt"});
        let (_, new_fact) = observe_with_fact(
            &mut s,
            "command",
            args.clone(),
            "out",
            false,
            false,
            false,
            false,
            0,
            0,
            1,
            &[],
        );
        assert!(new_fact);
        let (_, new_fact) = observe_with_fact(
            &mut s,
            "command",
            args.clone(),
            "out",
            false,
            false,
            false,
            false,
            0,
            0,
            2,
            &[],
        );
        assert!(
            !new_fact,
            "same call, same output, same workspace: no new fact"
        );
        let (_, new_fact) = observe_with_fact(
            &mut s,
            "command",
            args.clone(),
            "other",
            false,
            false,
            false,
            false,
            0,
            0,
            3,
            &[],
        );
        assert!(new_fact, "different output is a new fact");
        let (_, new_fact) = observe_with_fact(
            &mut s,
            "command",
            args.clone(),
            "other",
            false,
            false,
            false,
            false,
            2,
            2,
            4,
            &[],
        );
        assert!(new_fact, "the workspace moved since the identical call");
    }

    #[test]
    fn step_progress_distinguishes_new_fact_repeat_and_external_wait() {
        let mut s = ProgressSignal::default();
        let read = json!({"path": "a"});
        observe(
            &mut s,
            "read",
            read.clone(),
            "same file",
            false,
            false,
            false,
            false,
            0,
            0,
            1,
            &[],
        );
        assert_eq!(s.step_progress(1), Some(StepProgress::Progress));

        observe(
            &mut s,
            "read",
            read,
            "same file",
            false,
            false,
            false,
            false,
            0,
            0,
            2,
            &[],
        );
        assert_eq!(s.step_progress(2), Some(StepProgress::NoProgress));

        let wait = json!({"task_id": "t", "timeout_seconds": 30});
        s.observe(&CallObservation {
            tool: "wait_task",
            arguments: &wait,
            content: "still running",
            is_error: false,
            failed: false,
            mutated: false,
            mutating_tool: false,
            version_before: 0,
            version_after: 0,
            model_step: 3,
            file_digests: &[],
            neutral: true,
        });
        assert_eq!(
            s.step_progress(3),
            Some(StepProgress::Neutral),
            "a repeated external wait is neither progress nor a stall"
        );
        assert_eq!(
            s.step_progress(2),
            None,
            "only the current step is reported"
        );

        observe(
            &mut s,
            "read",
            json!({"path": "b"}),
            "other file",
            false,
            false,
            false,
            false,
            0,
            0,
            4,
            &[],
        );
        assert_eq!(s.step_progress(4), Some(StepProgress::Progress));
    }

    #[test]
    fn a_noop_mutation_with_different_arguments_is_not_step_progress() {
        let mut s = ProgressSignal::default();
        observe(
            &mut s,
            "edit",
            json!({"path": "a", "old_text": "x", "new_text": "x"}),
            "no change",
            false,
            false,
            false,
            true,
            0,
            0,
            5,
            &[],
        );
        assert_eq!(s.step_progress(5), Some(StepProgress::NoProgress));
    }

    // ---------------------------------------------------------------------
    // AEO-RC-F1: information-layer normalization, cycles, redundant reads,
    // unchanged final state, persisted failure containment.
    // ---------------------------------------------------------------------

    #[test]
    fn volatile_output_differences_are_the_same_fact() {
        let first = "2026-12-30T01:02:03Z started; elapsed 12.5ms pid=4321; Dec 30 01:02 file.txt";
        let second =
            "2026-12-30T01:09:44.123+08:00 started; elapsed 99ms pid=999; Dec 30 02:11 file.txt";
        assert_eq!(normalize_volatile(first), normalize_volatile(second));
        assert_ne!(
            normalize_volatile("PROOF_42"),
            normalize_volatile("PROOF_43"),
            "real content stays byte-significant"
        );
        assert_ne!(
            normalize_volatile("failed at line 10"),
            normalize_volatile("failed at line 11"),
            "numeric diagnostic differences stay significant"
        );
        assert_ne!(
            normalize_volatile("timeout after 5s"),
            normalize_volatile("timeout after 6s"),
            "seconds are not normalized (too ambiguous)"
        );

        let mut s = ProgressSignal::default();
        let args = json!({"command": "date +%FT%TZ"});
        let (_, first_fact) = observe_with_fact(
            &mut s,
            "command",
            args.clone(),
            "2026-12-30T01:02:03Z",
            false,
            false,
            false,
            false,
            0,
            0,
            1,
            &[],
        );
        assert!(first_fact);
        let (facts, second_fact) = observe_with_fact(
            &mut s,
            "command",
            args,
            "2026-12-30T01:02:04Z",
            false,
            false,
            false,
            false,
            0,
            0,
            2,
            &[],
        );
        assert!(!second_fact, "timestamp-only change is not new information");
        assert_eq!(facts.len(), 1, "{facts:?}");
        assert_eq!(facts[0].kind, ProgressFactKind::IdenticalOutcome);
        assert_eq!(facts[0].repeats, 2);
        assert_eq!(s.step_progress(2), Some(StepProgress::NoProgress));
    }

    #[test]
    fn argument_order_and_null_optionals_are_the_same_call() {
        let mut s = ProgressSignal::default();
        let first = json!({"path": "a", "start_line": 1, "end_line": null});
        let second = json!({"end_line": null, "start_line": 1, "path": "a"});
        observe(
            &mut s,
            "read",
            first,
            "x",
            false,
            false,
            false,
            false,
            0,
            0,
            1,
            &[],
        );
        let facts = observe(
            &mut s,
            "read",
            second,
            "x",
            false,
            false,
            false,
            false,
            0,
            0,
            2,
            &[],
        );
        assert_eq!(facts.len(), 1, "{facts:?}");
        assert_eq!(facts[0].kind, ProgressFactKind::IdenticalOutcome);

        let mut omitted = ProgressSignal::default();
        observe(
            &mut omitted,
            "read",
            json!({"path": "a", "end_line": null}),
            "x",
            false,
            false,
            false,
            false,
            0,
            0,
            1,
            &[],
        );
        let facts = observe(
            &mut omitted,
            "read",
            json!({"path": "a"}),
            "x",
            false,
            false,
            false,
            false,
            0,
            0,
            2,
            &[],
        );
        assert_eq!(facts.len(), 1, "{facts:?}");

        // A real argument value change is still a different call.
        let mut changed = ProgressSignal::default();
        observe(
            &mut changed,
            "read",
            json!({"path": "a"}),
            "x",
            false,
            false,
            false,
            false,
            0,
            0,
            1,
            &[],
        );
        let facts = observe(
            &mut changed,
            "read",
            json!({"path": "a", "start_line": 2}),
            "x",
            false,
            false,
            false,
            false,
            0,
            0,
            2,
            &[],
        );
        assert!(facts.is_empty(), "{facts:?}");
    }

    #[test]
    fn identical_final_state_with_moved_version_is_not_progress() {
        let path = "target/stamp".to_string();
        let args = json!({"command": "cargo test && touch target/stamp"});
        let digest = [7u8; 32];
        let mut s = ProgressSignal::default();
        let first = observe(
            &mut s,
            "command",
            args.clone(),
            "ok",
            false,
            false,
            true,
            false,
            0,
            1,
            1,
            &[(path.clone(), digest)],
        );
        assert!(first.is_empty());
        assert_eq!(s.step_progress(1), Some(StepProgress::Progress));
        let (facts, new_fact) = observe_with_fact(
            &mut s,
            "command",
            args.clone(),
            "ok",
            false,
            false,
            true,
            false,
            1,
            2,
            2,
            &[(path.clone(), digest)],
        );
        assert!(!new_fact, "same post-call state is not progress");
        assert_eq!(facts.len(), 1, "{facts:?}");
        assert_eq!(facts[0].kind, ProgressFactKind::IdenticalState);
        assert_eq!(facts[0].repeats, 2);
        assert_eq!(s.step_progress(2), Some(StepProgress::NoProgress));

        let mut changed = ProgressSignal::default();
        observe(
            &mut changed,
            "command",
            args.clone(),
            "ok",
            false,
            false,
            true,
            false,
            0,
            1,
            1,
            &[(path.clone(), digest)],
        );
        let (facts, new_fact) = observe_with_fact(
            &mut changed,
            "command",
            args,
            "ok",
            false,
            false,
            true,
            false,
            1,
            2,
            2,
            &[(path.clone(), [8u8; 32])],
        );
        assert!(new_fact, "a different final state is new information");
        assert!(facts.is_empty(), "{facts:?}");
        assert_eq!(changed.step_progress(2), Some(StepProgress::Progress));
    }

    #[test]
    fn a_repeating_two_call_cycle_with_churning_state_is_detected() {
        let mut s = ProgressSignal::default();
        let build = json!({"command": "build"});
        let check = json!({"command": "check"});
        let mut notes = Vec::new();
        for step in 1..=16u32 {
            let (tool, args) = if step % 2 == 1 {
                ("command", build.clone())
            } else {
                ("command", check.clone())
            };
            let path = format!("artifact-{}", step % 2);
            let digest = [step as u8; 32];
            let (facts, _) = observe_with_fact(
                &mut s,
                tool,
                args,
                "same output",
                false,
                false,
                true,
                false,
                step as u64 - 1,
                step as u64,
                step,
                &[(path, digest)],
            );
            for fact in &facts {
                if fact.kind == ProgressFactKind::RepeatingCycle {
                    notes.push((step, fact.repeats, fact.level(), fact.first_step));
                }
            }
            if step >= 4 {
                assert_eq!(
                    s.step_progress(step),
                    Some(StepProgress::NoProgress),
                    "a call inside a repeating cycle is not progress (step {step})"
                );
            }
        }
        assert_eq!(
            notes,
            vec![(4, 2, 1, 1), (8, 4, 2, 1), (16, 8, 3, 1),],
            "cycle notes are logarithmic and name the first cycle step"
        );
    }

    #[test]
    fn a_wait_cycle_is_never_flagged_as_a_progress_loop() {
        let mut s = ProgressSignal::default();
        let wait = json!({"task_id": "t"});
        let read = json!({"path": "a"});
        for step in 1..=12u32 {
            if step % 2 == 1 {
                let observation = CallObservation {
                    tool: "wait_task",
                    arguments: &wait,
                    content: "still running",
                    is_error: false,
                    failed: false,
                    mutated: false,
                    mutating_tool: false,
                    version_before: 0,
                    version_after: 0,
                    model_step: step,
                    file_digests: &[],
                    neutral: true,
                };
                let (facts, _) = s.observe(&observation);
                assert!(
                    facts
                        .iter()
                        .all(|fact| fact.kind != ProgressFactKind::RepeatingCycle),
                    "{facts:?}"
                );
                assert_eq!(s.step_progress(step), Some(StepProgress::Neutral));
            } else {
                let (facts, _) = observe_with_fact(
                    &mut s,
                    "read",
                    read.clone(),
                    "same file",
                    false,
                    false,
                    false,
                    false,
                    0,
                    0,
                    step,
                    &[],
                );
                assert!(
                    facts
                        .iter()
                        .all(|fact| fact.kind != ProgressFactKind::RepeatingCycle),
                    "a cycle that waits on external work is not a loop: {facts:?}"
                );
            }
        }
    }

    #[test]
    fn an_errored_wait_is_not_neutral() {
        let wait = json!({"task_id": "missing"});
        let observation = |step| CallObservation {
            tool: "wait_task",
            arguments: &wait,
            content: "error: no such task",
            is_error: true,
            failed: true,
            mutated: false,
            mutating_tool: false,
            version_before: 0,
            version_after: 0,
            model_step: step,
            file_digests: &[],
            neutral: true,
        };
        let mut s = ProgressSignal::default();
        let first = observation(1);
        s.observe(&first);
        assert_eq!(
            s.step_progress(1),
            Some(StepProgress::Progress),
            "an errored wait is an ordinary failed call"
        );
        let second = observation(2);
        let (facts, new_fact) = s.observe(&second);
        assert!(!new_fact);
        assert_eq!(facts.len(), 1, "{facts:?}");
        assert_eq!(facts[0].kind, ProgressFactKind::IdenticalFailure);
        assert_eq!(s.step_progress(2), Some(StepProgress::NoProgress));
    }

    fn rendered_read(lines: &[(u32, &str)]) -> String {
        lines
            .iter()
            .map(|(number, text)| format!("{number:>6}\u{2502}{text}\n"))
            .collect()
    }

    #[test]
    fn a_read_of_already_covered_lines_is_redundant() {
        fn read_span(
            s: &mut ProgressSignal,
            path: &str,
            digest: [u8; 32],
            first: u32,
            last: u32,
            step: u32,
        ) -> (Vec<ProgressFact>, bool) {
            let content = rendered_read(&((first..=last).map(|n| (n, "line")).collect::<Vec<_>>()));
            observe_with_fact(
                s,
                "read",
                json!({"path": "a.txt", "start_line": first, "end_line": last}),
                &content,
                false,
                false,
                false,
                false,
                0,
                0,
                step,
                &[(path.to_string(), digest)],
            )
        }
        let path = "a.txt";
        let digest = [3u8; 32];
        let mut s = ProgressSignal::default();
        let (facts, new_fact) = read_span(&mut s, path, digest, 1, 3, 1);
        assert!(facts.is_empty() && new_fact);
        assert_eq!(s.step_progress(1), Some(StepProgress::Progress));

        // Same lines, different arguments: no new information.
        let (facts, new_fact) = read_span(&mut s, path, digest, 2, 3, 2);
        assert!(!new_fact);
        assert!(
            facts.is_empty(),
            "attempt 1 of the redundant read is silent"
        );
        assert_eq!(s.step_progress(2), Some(StepProgress::NoProgress));

        let (facts, _) = read_span(&mut s, path, digest, 1, 2, 3);
        assert_eq!(facts.len(), 1, "{facts:?}");
        assert_eq!(facts[0].kind, ProgressFactKind::RedundantRead);
        assert_eq!(facts[0].repeats, 2);
        assert_eq!(facts[0].first_step, 1);
        assert_eq!(facts[0].path.as_deref(), Some("a.txt"));

        // A partially new range is new information and extends coverage.
        let (facts, new_fact) = read_span(&mut s, path, digest, 3, 5, 4);
        assert!(new_fact);
        assert!(facts.is_empty(), "{facts:?}");
        assert_eq!(s.step_progress(4), Some(StepProgress::Progress));

        // Fully covered again after the new coverage: redundant counts restart.
        let (_, new_fact) = read_span(&mut s, path, digest, 4, 5, 5);
        assert!(!new_fact);

        // A changed file digest resets the coverage baseline.
        let content = rendered_read(&[(1, "changed"), (2, "changed")]);
        let (_, new_fact) = observe_with_fact(
            &mut s,
            "read",
            json!({"path": "a.txt", "start_line": 1, "end_line": 2}),
            &content,
            false,
            false,
            false,
            false,
            1,
            1,
            6,
            &[(path.to_string(), [4u8; 32])],
        );
        assert!(new_fact, "a changed file is new information");

        // A context fold drops the coverage baseline while keeping repeats.
        s.note_context_folded();
        let (_, new_fact) = read_span(&mut s, path, [4u8; 32], 1, 2, 7);
        assert!(new_fact, "re-reading folded content is legitimate");
    }

    #[test]
    fn read_line_span_rejects_unrendered_content() {
        assert_eq!(read_line_span("plain text"), None);
        assert_eq!(
            read_line_span(&rendered_read(&[(1, "a"), (2, "b")])),
            Some((1, 2))
        );
        let with_marker = format!(
            "{}… [truncated: lines 1–2 of 10 lines shown]\n",
            rendered_read(&[(1, "a"), (2, "b")])
        );
        assert_eq!(read_line_span(&with_marker), Some((1, 2)));
    }

    #[test]
    fn persisted_identical_failure_escalates_and_reaches_containment() {
        let mut s = ProgressSignal::default();
        let args = json!({"command": "cargo test"});
        let output = "exit: 1\nFAILED same";
        let mut emitted = Vec::new();
        for step in 1..=13u32 {
            let version = step as u64 - 1;
            let (facts, new_fact) = observe_with_fact(
                &mut s,
                "command",
                args.clone(),
                output,
                true,
                true,
                false,
                false,
                version,
                version,
                step,
                &[],
            );
            if step == 1 {
                assert!(facts.is_empty() && new_fact, "the first failure is new");
                assert_eq!(s.step_progress(1), Some(StepProgress::Progress));
            } else {
                assert!(!new_fact, "the same failure output is no new fact");
                assert_eq!(
                    s.step_progress(step),
                    Some(StepProgress::NoProgress),
                    "step {step}"
                );
                for fact in &facts {
                    assert_eq!(fact.kind, ProgressFactKind::FailurePersisted);
                    emitted.push((fact.repeats, fact.level()));
                }
                let notice = s.persisted_failure_containment(step).expect("notice");
                assert_eq!(notice.total, step - 1);
                let expected_after = if step - 1 <= 8 { 0 } else { step - 1 - 8 };
                assert_eq!(notice.after_guidance, expected_after, "step {step}");
            }
        }
        assert_eq!(
            emitted,
            vec![(1, 1), (2, 1), (4, 2), (8, 3)],
            "persisted failures are noted on logarithmic boundaries only"
        );
        let notice = s.persisted_failure_containment(13).expect("notice");
        assert_eq!(notice.total, 12);
        assert_eq!(
            notice.after_guidance, 4,
            "four persisted failures after guidance end the recovery window"
        );
        assert_eq!(
            s.persisted_failure_containment(12),
            None,
            "containment state is reported only for the current step"
        );
    }
}
