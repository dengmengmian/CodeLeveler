//! Structural progress feedback for the execution loop (AEO-F2).
//!
//! The drive reports every executed tool call here with mechanical facts only:
//! the tool name and its arguments (hashed), the result text (hashed), whether
//! the call reported a file modification, the workspace mutation version
//! before and after the call, and content digests of the files the call wrote.
//! No model prose is read and no call is refused.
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

/// The structural no-change pattern one executed call matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProgressFactKind {
    /// A tool that declares itself a file mutation reported no file change.
    NoOpMutation,
    /// The same call, arguments and result, with the workspace unchanged.
    IdenticalOutcome,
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
}

/// One factual progress note for a completed call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProgressFact {
    pub kind: ProgressFactKind,
    /// Identical occurrences in a row for this call (or consecutive no-change
    /// calls for [`ProgressFactKind::NoProgressStreak`], or how many
    /// mutations back the digest was last seen for
    /// [`ProgressFactKind::Oscillation`]).
    pub repeats: u32,
    /// Model step of the first call in the repeating sequence (the earlier
    /// digest's step for an oscillation).
    pub first_step: u32,
    /// Model step of this call.
    pub step: u32,
    /// Workspace mutation version after this call.
    pub version: u64,
    pub tool: String,
    /// The file whose content returned to an earlier digest (oscillation only).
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

#[derive(Debug, Clone)]
struct TrackedCall {
    outcome: [u8; 32],
    failed: bool,
    version_after: u64,
    step: u32,
    first_step: u32,
    repeats: u32,
}

/// Per-drive bounded progress tracker.
#[derive(Debug, Default)]
pub(crate) struct ProgressSignal {
    calls: HashMap<[u8; 32], TrackedCall>,
    order: VecDeque<[u8; 32]>,
    files: HashMap<String, VecDeque<([u8; 32], u32)>>,
    no_change_streak: u32,
    no_change_first_step: u32,
    last_fingerprint: Option<[u8; 32]>,
    step: u32,
    step_seen: bool,
    step_progress: bool,
    step_any_non_neutral: bool,
}

impl ProgressSignal {
    /// Observe one executed call and return the factual notes (empty for the
    /// normal path: no extra tokens when nothing repeated) plus whether the
    /// call supplied a new fact. `false` means the identical call already
    /// produced this exact outcome with the workspace unchanged since — the
    /// completion gate's "new execution result" fact did not move either.
    pub(crate) fn observe(&mut self, o: &CallObservation<'_>) -> (Vec<ProgressFact>, bool) {
        let mut facts = Vec::new();
        let fingerprint = call_fingerprint(o.tool, o.arguments);
        let outcome = outcome_digest(o);
        let changed = o.mutated || o.version_after > o.version_before;
        let previous = self.calls.remove(&fingerprint);

        let mut repeats = 1u32;
        let mut first_step = o.model_step;
        let mut same_failure = false;
        let mut unchanged_repeat = false;
        if let Some(prev) = &previous
            && prev.outcome == outcome
            && prev.failed == o.failed
        {
            let unchanged_since = prev.version_after == o.version_before;
            if prev.failed {
                same_failure = true;
                if unchanged_since && !changed {
                    repeats = prev.repeats.saturating_add(1);
                    first_step = prev.first_step;
                    unchanged_repeat = true;
                } else {
                    first_step = prev.step;
                }
            } else if unchanged_since && !changed {
                repeats = prev.repeats.saturating_add(1);
                first_step = prev.first_step;
                unchanged_repeat = true;
            }
        }

        // An exact repeat (same call, same result, workspace unchanged since)
        // supplied no new fact to anything that reads execution records.
        let new_fact = !unchanged_repeat;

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
            } else {
                facts.push(ProgressFact {
                    kind: ProgressFactKind::FailurePersisted,
                    repeats: 1,
                    first_step,
                    step: o.model_step,
                    version: o.version_after,
                    tool: o.tool.to_string(),
                    path: None,
                });
            }
        } else if !changed && unchanged_repeat && repeats >= 2 && ProgressFact::noted(repeats) {
            let kind = if o.mutating_tool && !o.mutated {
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

        // Remember this call as the baseline for the next identical call.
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
            },
        );
        self.order.push_back(fingerprint);

        // Consecutive executed calls without any observable change, whether or
        // not their arguments matched (an alternating no-op rewrite never
        // repeats one fingerprint but still moves nothing).
        let no_change = !changed
            && ((o.failed && same_failure)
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

        // Per-step summary for containment. A no-op mutation (a mutation tool
        // that reported no change) is not progress even when its arguments
        // differ from the previous call.
        if self.step != o.model_step {
            self.step = o.model_step;
            self.step_seen = false;
            self.step_progress = false;
            self.step_any_non_neutral = false;
        }
        self.step_seen = true;
        if !o.neutral {
            self.step_any_non_neutral = true;
            let call_progress = changed || (new_fact && (!o.mutating_tool || o.mutated));
            if call_progress {
                self.step_progress = true;
            }
        }
        (facts, new_fact)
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
    hasher.update(serde_json::to_vec(arguments).unwrap_or_default());
    hasher.finalize().into()
}

fn outcome_digest(o: &CallObservation<'_>) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update([u8::from(o.is_error), u8::from(o.failed)]);
    hasher.update(o.content.as_bytes());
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
    }
    if !matches!(
        fact.kind,
        ProgressFactKind::Oscillation | ProgressFactKind::FailurePersisted
    ) {
        if fact.level() >= 2
            && let Some(blockers) = blockers.filter(|text| !text.trim().is_empty())
        {
            note.push_str("\nRecorded requirements still owed:\n");
            note.push_str(blockers.trim_end());
        }
        if fact.level() >= 3 {
            note.push_str(&format!(
                "\nNo recorded fact has changed across these {} calls; repeating this call has \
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
}
