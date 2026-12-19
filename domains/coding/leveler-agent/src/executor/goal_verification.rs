//! Mechanical acceptance for `update_goal(complete)`.
//!
//! The runtime does not judge whether the work satisfies the user's objective
//! — that reading belongs to the model and the user. What it *can* check is
//! the model's own verification claim against its own execution record:
//!
//! - a command the model cites as proof must actually have run,
//! - its last run must have succeeded, and
//! - it must have run after the most recent file change.
//!
//! Without owed requirements, a Goal that changed files must cite
//! verification that mechanically matches the record, or declare
//! `not_applicable` with a reason (the completion is then accepted with a
//! warning, never as a silently verified success). An undeclared completion is
//! refused: the runtime does not record Completed while its own warning says
//! the evidence is insufficient. A read-only goal owes no executable fact:
//! `not_applicable` there records model judgement (`Reported`). A failed
//! citation is refused. Uncited commands are not implicitly required checks.
//! When requirements are owed, the scope gate evaluates their evidence.
//!
//! Everything here is a fact about commands and exit codes. No LLM call, no
//! keyword reading of the user's goal, no opinion about whether the change is
//! good. A command's *name* is never classified: the model's structured
//! declaration says which executions it cites, and the requirement set says
//! which requirements need executable evidence.

use std::collections::HashSet;

use leveler_coding_workflow::{RequirementVerification, VerificationStatus};
use sha2::{Digest, Sha256};

/// Ordinary citation window, in addition to evidence for durable requirements.
pub(crate) const MAX_VERIFICATION_RUNS: usize = 64;

/// One command execution the runtime observed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationRun {
    /// The command as executed (`go test ./...`, `sh verify.sh`).
    pub label: String,
    /// The argv the process received, when the call carried one. `None` for a
    /// record rebuilt from data written before this identity existed.
    pub argv: Option<Vec<String>>,
    /// Whether the execution was a `shell_command` (one shell line) rather
    /// than a direct argv program. `None` when the record does not carry the
    /// tool identity (an old row, or a result observed without its start):
    /// such a record matches only its exact command, never a segment.
    ///
    /// A shell line's exit code alone says nothing about its segments. Only
    /// [`member_proof`] may derive a segment from it, and only through the
    /// structural proof in `leveler_execution`.
    pub shell: Option<bool>,
    /// The working directory the call requested, when it was not the
    /// workspace root (`None` = default). A command that ran in a subdirectory
    /// did not run the workspace-root check a requirement names, so it cannot
    /// satisfy one; this is part of the execution identity, not display.
    pub cwd: Option<String>,
    /// The tool did not report an error (for a command, exit 0).
    pub ok: bool,
    /// The exit status the tool reported, when it reported one. A killed or
    /// timed-out command may have none; `ok` stays the verdict.
    pub exit_code: Option<i32>,
    /// Test cases witnessed by this execution. Zero is distinct from no evidence.
    pub executed_tests: Option<u64>,
    /// Model step that ran it; ordering only.
    pub model_step: u32,
    /// Workspace version: `EvidenceLedger::total_mutation_ops` when it ran, so
    /// "after the last file change" is a comparison, not a timestamp guess.
    /// This is the version the call is CREDITED with: for a command that
    /// reported its own workspace writes, its own mutation note is included.
    pub mutation_ops: u64,
    /// The workspace version at the real execution start. `None` only for a
    /// run rebuilt from a record written before this fact existed; such a run
    /// cannot claim version consistency.
    pub started_mutation_ops: Option<u64>,
    /// The workspace version when the execution ended, sampled before the
    /// call's own mutation note (for a background task: when its terminal
    /// result was registered). A value different from
    /// [`Self::started_mutation_ops`] means the tree changed while the command
    /// was running, so the run cannot establish the current version.
    pub finished_mutation_ops: Option<u64>,
    /// The tool call that produced this run. A citation of `call_id:<id>`
    /// names this execution, not whatever later run shares the command text.
    /// `None` for a record rebuilt before call ids were stored.
    pub call_id: Option<String>,
    /// The `effect` requirement this execution was explicitly bound to, when
    /// the model supplied `effect_id`. A bound run is evidence only for that
    /// requirement; an unbound run keeps the historical target-matching rule.
    pub bound_effect: Option<String>,
    pub(crate) check_start: Option<RegisteredCheckStart>,
}

/// The active registrations associated with one actual command dispatch.
/// Unlike the human-facing label, the fingerprint preserves argv boundaries
/// and the requested working directory without persisting raw arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredCheckStart {
    pub fingerprint: String,
    pub registrations: Vec<String>,
    pub order: u64,
    pub mutation_ops: u64,
}

/// Goal-owned execution evidence reconstructed from its existing event log.
#[derive(Debug, Clone, Default)]
pub struct VerificationFacts {
    pub(crate) runs: Vec<VerificationRun>,
    pub(crate) pending: Vec<PendingCommand>,
}

impl VerificationFacts {
    pub(crate) fn latest_check_order(&self) -> u64 {
        self.runs
            .iter()
            .filter_map(|run| run.check_start.as_ref())
            .chain(
                self.pending
                    .iter()
                    .filter_map(|pending| pending.check_start.as_ref()),
            )
            .map(|check| check.order)
            .max()
            .unwrap_or(0)
    }
}

pub(crate) fn command_invocation(name: &str, args: &serde_json::Value) -> Option<String> {
    use serde_json::{Value, json};

    let args = args.as_object()?;
    if args.keys().any(|key| {
        !matches!(
            key.as_str(),
            "cmd"
                | "command"
                | "program"
                | "args"
                | "cwd"
                | "workdir"
                | "timeout_seconds"
                | "background"
                | "background_lifetime"
                | "reason"
                | "escalate"
                | "effect_id"
        )
    }) {
        return None;
    }
    let cwd = args.get("cwd");
    let workdir = args.get("workdir");
    if workdir.is_some() && ((name != "shell_command" && name != "command") || cwd.is_some()) {
        return None;
    }
    let cwd = cwd
        .or(workdir)
        .filter(|value| !value.is_null())
        .map_or(Some("."), Value::as_str)?;
    let invocation = match name {
        "shell_command" | "command"
            if !args.contains_key("program") && !args.contains_key("args") =>
        {
            let cmd = args
                .get("cmd")
                .or_else(|| args.get("command"))?
                .as_str()?
                .trim();
            if cmd.is_empty() {
                return None;
            }
            json!([name, cmd, cwd])
        }
        "run_command" if !args.contains_key("cmd") => {
            let program = args.get("program")?.as_str()?.trim();
            if program.is_empty() {
                return None;
            }
            let argv = args.get("args").map_or(Some(Vec::new()), |value| {
                value
                    .as_array()?
                    .iter()
                    .map(Value::as_str)
                    .collect::<Option<Vec<_>>>()
            })?;
            json!([name, program, argv, cwd])
        }
        _ => return None,
    };
    Some(format!("v1:{:x}", Sha256::digest(invocation.to_string())))
}

/// The newest execution of a registered check, judged against the current
/// workspace.
///
/// A registration has one invocation identity (the fingerprint) and one
/// registration id. The newest matching start is therefore the runtime's own
/// answer; the model never has to carry that call id in its context. A pending
/// start, a failure or a stale window is still refused for its real fact.
pub(crate) fn latest_registered_run<'a>(
    check: &RequirementVerification,
    runs: &'a [VerificationRun],
    pending: &[PendingCommand],
    mutation_ops: u64,
) -> Result<&'a VerificationRun, String> {
    let matches = |start: &RegisteredCheckStart| {
        start.fingerprint == check.fingerprint && start.registrations.contains(&check.registered_by)
    };
    let latest = runs
        .iter()
        .filter_map(|run| {
            run.check_start
                .as_ref()
                .filter(|start| matches(start))
                .map(|start| (start, run))
        })
        .max_by_key(|(start, _)| start.order);
    if pending.iter().any(|pending| {
        pending.check_start.as_ref().is_some_and(|start| {
            matches(start) && latest.is_none_or(|(previous, _)| start.order >= previous.order)
        })
    }) {
        return Err("the registered check is still running or its outcome is unknown".to_string());
    }
    let (start, run) = latest.ok_or_else(|| {
        "no matching execution started after this check was registered".to_string()
    })?;
    if !run.ok || run.exit_code != Some(0) {
        return Err("the latest matching check did not pass".to_string());
    }
    if start.mutation_ops != mutation_ops || run.mutation_ops != mutation_ops {
        return Err(format!(
            "the workspace changed since the registered check started (version {} → {}); \
             the check has to pass against the current workspace",
            start.mutation_ops, mutation_ops
        ));
    }
    Ok(run)
}

/// The run has to name this exact invocation, as registered before dispatch.
/// A newer observed result supersedes an earlier pass of the same check.
pub(crate) fn registered_run<'a>(
    check: &RequirementVerification,
    call_id: &str,
    runs: &'a [VerificationRun],
    pending: &[PendingCommand],
    mutation_ops: u64,
) -> Result<&'a VerificationRun, String> {
    let run = latest_registered_run(check, runs, pending, mutation_ops)?;
    if run.call_id.as_deref() != Some(call_id) {
        return Err("cite the latest matching execution of this registered check".to_string());
    }
    Ok(run)
}

/// Keep one bounded view across live execution, citation hydration and replay.
/// A registered check needs its newest result. A one-time effect needs two
/// witnesses to distinguish a single execution from a repeated action.
pub(crate) fn retain_verification_runs(
    runs: &mut Vec<VerificationRun>,
    items: &[leveler_coding_workflow::RequirementItem],
    cited: &HashSet<&str>,
) {
    use leveler_coding_workflow::{RequirementKind, RequirementState};
    let ordinary_window = runs.len().saturating_sub(MAX_VERIFICATION_RUNS);
    if ordinary_window == 0 {
        return;
    }
    let active_registrations: HashSet<&str> = items
        .iter()
        .filter(|item| item.state == RequirementState::Active)
        .filter_map(|item| item.verification.as_ref())
        .map(|check| check.registered_by.as_str())
        .collect();
    let mut latest = std::collections::HashMap::new();
    for (index, run) in runs.iter().enumerate() {
        let Some(start) = &run.check_start else {
            continue;
        };
        for registration in &start.registrations {
            if active_registrations.contains(registration.as_str()) {
                let entry = latest
                    .entry((registration, &start.fingerprint))
                    .or_insert((start.order, index));
                if entry.0 < start.order {
                    *entry = (start.order, index);
                }
            }
        }
    }
    let mut keep: HashSet<usize> = latest.values().map(|&(_, index)| index).collect();
    for item in items
        .iter()
        .filter(|item| item.kind == RequirementKind::Effect)
    {
        let Some(target) = item.target.as_deref() else {
            continue;
        };
        // Use the same identities as effect_matching_runs, including older
        // unbound actions. A failed compound line or uncertain redirect can
        // independently make an otherwise single success ambiguous.
        let mut matches = 0;
        let mut redirect = None;
        let mut failed = None;
        for (index, run) in runs[..ordinary_window].iter().enumerate().rev() {
            if run.bound_effect.as_deref().is_none_or(|id| id == item.id)
                && effect_run_matches(run, target)
            {
                if matches < 2 {
                    keep.insert(index);
                    matches += 1;
                }
            } else if redirect.is_none() && may_perform_redirect(&run.label, target) {
                redirect = Some(index);
            } else if failed.is_none()
                && !run.ok
                && effect_line_mentions_command(&run.label, target)
            {
                failed = Some(index);
            }
            if matches == 2 && redirect.is_some() {
                break;
            }
        }
        // Both block a success claim, but the redirect also blocks dispatch.
        keep.extend(redirect.or(failed));
    }
    let mut index = 0;
    runs.retain(|run| {
        let retain = index >= ordinary_window
            || keep.contains(&index)
            || run.call_id.as_deref().is_some_and(|id| cited.contains(id));
        index += 1;
        retain
    });
}

/// What the model said about verification in `update_goal`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum VerificationClaim {
    /// Commands the model names as proof. Matched against [`VerificationRun`].
    Passed(Vec<String>),
    /// The objective has no executable check; the reason is shown to the user.
    NotApplicable(String),
    /// No verification field at all.
    Missing,
}

/// The gate's answer for one `update_goal(complete)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum VerificationDecision {
    /// Resolve the goal. `status` is the verdict this declaration contributes:
    /// `None` means the declaration named no verification obligation (a
    /// read-only goal has nothing to assess); `Some(Unverified)` means the
    /// completion is accepted with a boundary that rests on the model's
    /// account. `warnings` are persisted on the terminal.
    Accept {
        status: Option<VerificationStatus>,
        warnings: Vec<String>,
    },
    /// Refuse this resolution and tell the model exactly which fact failed.
    Refuse(String),
}

/// A command this task STARTED and has not observed a result for.
///
/// It is not evidence in either direction: the process may still be running.
/// It is recorded so a citation of it is refused for the real reason — no
/// result yet — instead of "never ran in this task", which was untrue and sent
/// a real agent looking for a citation problem it did not have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingCommand {
    /// The same label a citation is matched against.
    pub label: String,
    /// The argv the launched process received, when the call carried one.
    pub argv: Option<Vec<String>>,
    /// Whether this start was a `shell_command` line. A pending start is not
    /// evidence in either direction; the flag travels with the result so the
    /// completed run keeps the same identity rule.
    pub shell: Option<bool>,
    /// The working directory the call requested, when it was not the
    /// workspace root. Travels with the result like [`Self::shell`].
    pub cwd: Option<String>,
    /// The background task id, when the start reported one.
    pub task_id: Option<String>,
    /// The tool call that started it, so the result can be cited by that id.
    pub call_id: Option<String>,
    /// The effect requirement this start was explicitly bound to. A foreground
    /// command handed to the background must keep the binding through its
    /// terminal result; otherwise a successful one-time action would lose the
    /// evidence the caller declared.
    pub bound_effect: Option<String>,
    /// The workspace version when the process was launched. Its terminal
    /// result is the end of this execution's window; the value is not copied
    /// from the result-observation moment.
    pub started_mutation_ops: Option<u64>,
    /// The start was closed by a crash-window acknowledgement, not by a tool
    /// terminal. The call may already have taken effect: its outcome is
    /// unknown (neither running nor failed), and a one-time effect bound to it
    /// must neither be repeated nor reported as done.
    pub outcome_unknown: bool,
    pub check_start: Option<RegisteredCheckStart>,
}

/// How one execution's workspace-version window stands against the tree a
/// completion is about to judge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VersionApplicability {
    /// The run covered one workspace version and is not stale for the one the
    /// completion judges. A command that reported its own workspace writes is
    /// credited with them, so its window may end one note before the credited
    /// version; the freshness rule below is what admits it.
    Current,
    /// The tree changed while the command was running. Its exit status is a
    /// real execution fact, but it cannot establish the current version.
    ChangedDuringRun { started: u64, finished: u64 },
    /// The record predates durable start-version capture. The runtime cannot
    /// establish which version the run observed; it must not guess.
    UnknownStart,
    /// The run finished before the tree reached its current version.
    Stale,
}

/// The workspace-version window one run covered, when the record knows it.
///
/// A registered check's start version is already persisted in its own event,
/// so it is one authoritative source rather than a duplicated field.
pub(crate) fn execution_window(run: &VerificationRun) -> Option<(u64, u64)> {
    let started = run
        .started_mutation_ops
        .or_else(|| run.check_start.as_ref().map(|start| start.mutation_ops))?;
    Some((
        started,
        run.finished_mutation_ops.unwrap_or(run.mutation_ops),
    ))
}

/// Decide whether a passed run can establish the CURRENT workspace version.
///
/// This is the version part of evidence applicability only. It does not judge
/// whether the command is the right check: that is the requirement's declared
/// target. `Stale` is the existing "ran before the last change" rule and is
/// returned here so every consumer keeps the same order of reasons.
pub(crate) fn version_applicability(
    run: &VerificationRun,
    mutation_ops: u64,
) -> VersionApplicability {
    // Freshness first, unchanged: a command that reported its own workspace
    // writes is credited with them, so it is never judged against a
    // pre-command count (F-07).
    if run.mutation_ops < mutation_ops {
        return VersionApplicability::Stale;
    }
    let Some((started, finished)) = execution_window(run) else {
        return VersionApplicability::UnknownStart;
    };
    if started != finished {
        return VersionApplicability::ChangedDuringRun { started, finished };
    }
    VersionApplicability::Current
}

/// The model-facing reason a run cannot establish the current workspace.
pub(crate) fn version_refusal(run: &VerificationRun, mutation_ops: u64) -> Option<String> {
    let execution = run
        .call_id
        .as_deref()
        .map(|id| format!(" (execution `{id}`)"))
        .unwrap_or_default();
    match version_applicability(run, mutation_ops) {
        VersionApplicability::Current => None,
        VersionApplicability::ChangedDuringRun { started, finished } => Some(format!(
            "`{}`{execution} started at workspace version {started} but finished at workspace \
             version {finished} (current: {mutation_ops}): the workspace changed while it was \
             running, so this execution cannot establish verification for the current workspace \
             version. If this is a current-state check, run it again against the current \
             workspace; if it is a one-time or irreversible action, do not repeat it — amend \
             the existing requirement to kind `effect` in place with the same requirement id \
             and target (or declare it as an `effect` requirement if none exists yet), so the \
             recorded execution is the evidence, or report blocked if its outcome cannot be \
             established.",
            run.label
        )),
        VersionApplicability::UnknownStart => Some(format!(
            "`{}`{execution} has no recorded execution start version, so the runtime cannot \
             establish which workspace version it verified (current: {mutation_ops}). If this \
             is a current-state check, run it again against the current workspace; if it is a \
             one-time or irreversible action, do not repeat it — amend the existing \
             requirement to kind `effect` in place with the same requirement id and target \
             (or declare it as an `effect` requirement if none exists yet), so the recorded \
             execution is the evidence, or report blocked if its outcome cannot be \
             established.",
            run.label
        )),
        VersionApplicability::Stale => {
            let since = mutation_ops.saturating_sub(run.mutation_ops);
            Some(format!(
                "`{}`{execution} verification expired: it passed at workspace version {}, and \
                 the workspace is now at version {} ({} later change{}). If this is a \
                 current-state check, re-run it against the current workspace. If the user \
                 asked for a one-time or irreversible action, do not repeat it: amend the \
                 existing requirement to kind `effect` in place with the same requirement id \
                 and target (or declare it as an `effect` requirement if none exists yet), so \
                 the recorded execution is the evidence, or report blocked if its outcome \
                 cannot be established.",
                run.label,
                run.mutation_ops,
                mutation_ops,
                since,
                if since == 1 { "" } else { "s" }
            ))
        }
    }
}

/// A terminal observation of one background task execution.
///
/// `task_id` is the execution identity: the same task observed twice (the
/// auto-delivery notice and a `wait_task` read) is ONE result, while a command
/// that genuinely ran twice has two task ids and therefore two records.
pub(crate) struct BackgroundResultFact {
    pub task_id: String,
    /// The tool call that started the process, when the observation knows it.
    pub start_call_id: Option<String>,
    /// The command's label, when the execution can be cited at all.
    pub label: Option<String>,
    /// The argv the started process received, when the observation knows it.
    pub argv: Option<Vec<String>>,
    /// The command reached this result (exit 0 is the only pass).
    pub ok: bool,
    pub exit_code: Option<i32>,
    /// True when this observation is the command's own outcome. A cancelled or
    /// unobservable task ends the pending start but is not evidence in either
    /// direction: it is not a pass, and calling it a failed check would invent
    /// a result the command never produced.
    pub evidence: bool,
}

/// Register one background task's terminal result exactly once.
///
/// Both routes into the ledger — the auto-delivered notice and an active
/// `wait_task`/`get_task` read — go through this function, so the fact exists
/// once no matter which route the model used or in which order they arrived.
/// Identity is the task execution, never the command text plus exit status: a
/// command that really ran twice must remain two executions.
///
/// The pending start is cleared for every terminal outcome, including a
/// cancelled one, because the task will produce no later result. Returns
/// whether a new verification run was recorded.
pub(crate) fn record_background_result(
    runs: &mut Vec<VerificationRun>,
    pending: &mut Vec<PendingCommand>,
    recorded: &mut HashSet<String>,
    fact: BackgroundResultFact,
    model_step: u32,
    mutation_ops: u64,
    own_unknown: Option<u64>,
) -> bool {
    let started = pending
        .iter()
        .find(|started| started.task_id.as_deref() == Some(fact.task_id.as_str()))
        .cloned();
    pending.retain(|started| started.task_id.as_deref() != Some(fact.task_id.as_str()));
    if !recorded.insert(fact.task_id.clone()) {
        return false;
    }
    let check_start = started.as_ref().and_then(|start| start.check_start.clone());
    if !fact.evidence && check_start.is_none() {
        return false;
    }
    // A result observed without its start still carries the PROCESS argv.
    // When that process is a shell wrapper (`sh -c "a && b"`), the body is the
    // command line the model issued, so the same structural proof applies.
    // Without the start the execution window is unknown, so the run cannot
    // establish the current version either way; recovering the identity only
    // keeps the refusal truthful instead of calling the command "never run".
    let observed_shell_body: Option<String> = started
        .is_none()
        .then(|| {
            fact.argv.as_deref().and_then(|argv| {
                let (program, args) = argv.split_first()?;
                leveler_execution::is_shell_wrapper_program(program)
                    .then(|| leveler_execution::shell_c_script(args))
                    .flatten()
                    .map(str::to_string)
            })
        })
        .flatten();
    let (fallback_label, fallback_argv) = match observed_shell_body.as_deref() {
        Some(body) => (Some(body.to_string()), Some(command_tokens(body))),
        None => (fact.label, fact.argv),
    };
    let Some(label) = started
        .as_ref()
        .map(|start| start.label.clone())
        .or(fallback_label)
        .filter(|label| !label.trim().is_empty())
    else {
        return false;
    };
    let argv = started
        .as_ref()
        .and_then(|start| start.argv.clone())
        .or(fallback_argv);
    let window_start = started
        .as_ref()
        .and_then(|start| start.started_mutation_ops);
    let shell = started
        .as_ref()
        .and_then(|start| start.shell)
        .or(observed_shell_body.is_some().then_some(true));
    let cwd = started.as_ref().and_then(|start| start.cwd.clone());
    let call_id = started
        .as_ref()
        .and_then(|start| start.call_id.clone())
        .or(fact.start_call_id);
    // A run rebuilt from the durable log already names this execution by its
    // starting call. Re-registering it would count the same execution twice.
    if let Some(id) = call_id.as_deref()
        && let Some(existing) = runs
            .iter_mut()
            .find(|run| run.call_id.as_deref() == Some(id))
    {
        // The rebuilt run predates the unknown settlement this observation
        // accounts for: the durable exit row carries no change set, and the
        // ledger record is written when the terminal is read. That settlement
        // is this execution's own one operation, so the run is credited with
        // it (its real finish version plus one) — the rule the live
        // registration applies. The execution window itself stays exactly as
        // the durable log recorded it: another writer that moved the tree
        // while the command ran must still expire the result.
        if let Some(settled) = own_unknown {
            let finished = existing
                .finished_mutation_ops
                .unwrap_or_else(|| settled.saturating_sub(1));
            existing.mutation_ops = finished.saturating_add(1);
            existing.finished_mutation_ops = Some(finished);
            if existing.started_mutation_ops.is_none() {
                existing.started_mutation_ops = window_start;
            }
        }
        return false;
    }
    // A terminal with no observed change set contributed an unknown mutation
    // of its own. That settlement is this execution's one operation: the run
    // closes at the version just before its own settlement and is credited
    // with that settlement version. A later change still advances the version
    // past it and expires it.
    let (finished, credited) = match own_unknown {
        Some(settled) => (settled.saturating_sub(1), settled),
        None => (mutation_ops, mutation_ops),
    };
    runs.push(VerificationRun {
        label,
        argv,
        shell,
        cwd,
        ok: fact.ok && fact.evidence,
        exit_code: fact.exit_code,
        executed_tests: None,
        model_step,
        // The terminal observation's version closes the execution window that
        // the pending start opened. The start version is never replaced by
        // this newer value; without one the run stays unprovable rather than
        // claiming a window it never observed.
        mutation_ops: credited,
        started_mutation_ops: window_start,
        finished_mutation_ops: Some(finished),
        call_id,
        // A foreground call handed to the background keeps the binding it
        // started with; its terminal result is the proof of the same action.
        bound_effect: started
            .as_ref()
            .and_then(|start| start.bound_effect.clone()),
        check_start,
    });
    true
}

/// Why a cited call id did not resolve to this goal's evidence.
///
/// These are different facts: one call never existed, another exists under an
/// unrelated turn lineage. Reporting both as "no such record" is inaccurate and
/// sends the model looking for the wrong problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CitationMiss {
    /// No durable record of this call exists in the session.
    Missing,
    /// The call exists, but under another goal/lineage.
    OtherLineage,
}

/// The durable classification of cited ids the live record did not hold.
pub(crate) type CitationResolution = std::collections::HashMap<String, CitationMiss>;

/// Decide whether `update_goal(complete)` may resolve the goal.
///
/// Only the model's own structured declaration is read here: the commands it
/// names as evidence. A named command must resolve to a recorded execution,
/// that execution must have passed, the latest run of the same command must
/// not have failed since, and it must be current for the workspace version.
/// No command name is classified: what a command means belongs to the model,
/// and a requirement's own evidence is checked by the scope gate.
#[cfg(test)]
pub(crate) fn decide(
    claim: &VerificationClaim,
    runs: &[VerificationRun],
    pending: &[PendingCommand],
    mutation_ops: u64,
    modified: bool,
) -> VerificationDecision {
    decide_resolved(
        claim,
        runs,
        pending,
        mutation_ops,
        modified,
        &CitationResolution::new(),
    )
}

/// [`decide`] with the durable classification of ids the bounded record lacked.
pub(crate) fn decide_resolved(
    claim: &VerificationClaim,
    runs: &[VerificationRun],
    pending: &[PendingCommand],
    mutation_ops: u64,
    modified: bool,
    resolution: &CitationResolution,
) -> VerificationDecision {
    match claim {
        VerificationClaim::Passed(commands) if !commands.is_empty() => {
            for command in commands {
                let cited = command.trim();
                if cited.is_empty() {
                    continue;
                }
                let run = match cited_run_resolved(cited, runs, resolution) {
                    CitedRun::Refuse(message) => return VerificationDecision::Refuse(message),
                    CitedRun::Unmatched => {
                        return VerificationDecision::Refuse(unmatched_citation(
                            cited,
                            runs,
                            pending,
                            mutation_ops,
                        ));
                    }
                    CitedRun::Found(run) => run,
                };
                if !run.ok {
                    // A later successful compound line can contain this exact
                    // command as one segment (`cmd; next`). That is not this
                    // command's own record, but the earlier failure is no longer
                    // the current state. Reporting "last run failed (step N)"
                    // points the model at a stale step and invites a rerun that
                    // cannot fix it. Name the real record instead.
                    if let Some(later) = later_compound_pass(runs, run.model_step, cited) {
                        return VerificationDecision::Refuse(format!(
                            "`{cited}` last ran on its own at step {} and failed. It also appears \
                             inside the later command `{}` (step {}), which passed as a compound \
                             line; a subcommand is not its own execution record. Cite that command \
                             in full, or run `{cited}` on its own again.",
                            run.model_step, later.label, later.model_step
                        ));
                    }
                    return VerificationDecision::Refuse(format!(
                        "`{cited}` was cited as verification but the command failed: its last run \
                         failed (step {}).",
                        run.model_step
                    ));
                }
                // A `call_id` names one execution. If the same command ran
                // again later and failed, the earlier pass is no longer the
                // command's current state; citing its id would hide the
                // failure. This is mechanical — no name is classified.
                if let Some(later) = later_failed_execution(runs, run) {
                    return VerificationDecision::Refuse(format!(
                        "`{cited}` cites a run from step {}, but the same command ran again at \
                         step {} and failed. Cite the later run once it passes, or fix the \
                         failure; an older passing record is not current evidence.",
                        run.model_step, later.model_step
                    ));
                }
                // A combined script is one recorded execution, but a command
                // inside it can also run on its own later. Citing the older
                // combined pass must not speak for the component's newer
                // failure: the component's current state is the later run.
                if let Some((component, later)) = later_failed_component(runs, run) {
                    return VerificationDecision::Refuse(format!(
                        "`{cited}` cites a combined execution from step {} that contains \
                         `{component}`, but `{component}` ran again on its own at step {} and \
                         failed. The combined pass is not current evidence for that command; \
                         fix the failure or cite a check that still passes.",
                        run.model_step, later.model_step
                    ));
                }
                // A run in another working directory is not the workspace
                // check the goal needs, whatever its exit status.
                if let Some(dir) = run.cwd.as_deref() {
                    return VerificationDecision::Refuse(format!(
                        "`{cited}` was recorded with working directory `{dir}`, not the \
                         workspace root. A run in a subdirectory does not verify the \
                         workspace; run `{cited}` from the workspace root and cite that \
                         execution."
                    ));
                }
                // A member of a compound line that also changed the workspace
                // may have run before the change. Only the last member is
                // known to have observed the final tree.
                if let Some(proof) = member_proof(run, cited)
                    && member_may_precede_own_write(run, proof)
                {
                    return VerificationDecision::Refuse(format!(
                        "`{cited}` appears inside the successful compound line `{label}` (step \
                         {step}), but that line also changed the workspace and a later member \
                         may have run after `{cited}`. Run `{cited}` on its own and cite that \
                         execution.",
                        label = run.label,
                        step = run.model_step
                    ));
                }
                // A pass must judge the current tree. This applies to any cited
                // command: the runtime does not know which commands are
                // "verification", so it treats the model's own citation as the
                // claim it is. A run whose start and end saw different
                // workspace versions cannot establish the current one even
                // when it exited 0.
                if let Some(reason) = version_refusal(run, mutation_ops) {
                    return VerificationDecision::Refuse(reason);
                }
            }
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Verified),
                warnings: Vec::new(),
            }
        }
        VerificationClaim::NotApplicable(reason) => {
            let reason = reason.trim();
            if reason.is_empty() {
                return VerificationDecision::Refuse(
                    "`verification.status = \"not_applicable\"` needs the reason no executable \
                     check exists; the `detail` is empty. State the reason, or cite the \
                     executions that prove the result."
                        .to_string(),
                );
            }
            let why = reason;
            if !modified {
                // Nothing in this goal changed the workspace, so there is no
                // executable fact the completion owes. The model's reason is
                // its own account, not an evidence boundary; the report keeps
                // that this completion rests on model judgement.
                return VerificationDecision::Accept {
                    status: Some(VerificationStatus::Reported),
                    warnings: Vec::new(),
                };
            }
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Unverified),
                warnings: vec![format!(
                    "goal completed without executable verification ({why}); insufficient evidence"
                )],
            }
        }
        // A completion that changed the workspace must say how it was
        // checked. An absent declaration is not evidence, and the old path
        // accepted it with an "insufficient evidence" warning while still
        // recording Completed — the P16-D20 false-completion shape. The model
        // can still close honestly: cite the executions, or declare
        // `not_applicable` explicitly.
        VerificationClaim::Missing => {
            if modified {
                return VerificationDecision::Refuse(
                    "the goal changed the workspace, but the completion declared no \
                     `verification`. Cite the execution that proves the result — \
                     `verification.status = \"passed\"` with a `citations` entry \
                     (`{\"call_id\":\"<id>\"}` or `{\"command\":\"<exact command>\"}`) — or \
                     declare `verification.status = \"not_applicable\"` with the reason no \
                     executable check exists. The goal remains active."
                        .to_string(),
                );
            }
            // A read-only goal has nothing to verify; its answer is the
            // deliverable.
            VerificationDecision::Accept {
                status: None,
                warnings: Vec::new(),
            }
        }
        // `passed` with no citation names no execution. It used to be treated
        // like an omission and accepted as unverified; it is unparseable
        // evidence and refuses instead. A non-empty citation list was handled
        // by the first arm.
        VerificationClaim::Passed(_) => {
            if modified {
                return VerificationDecision::Refuse(
                    "`verification.status = \"passed\"` names no execution. Add a `citations` \
                     entry naming the tool call (`{\"call_id\":\"<id>\"}`) or the exact \
                     command that proves the result, or declare `not_applicable` with the \
                     reason no executable check exists. The legacy `detail` form is still \
                     accepted."
                        .to_string(),
                );
            }
            VerificationDecision::Accept {
                status: None,
                warnings: Vec::new(),
            }
        }
    }
}

/// The latest later execution of the same recorded command that failed.
///
/// Only an exact command label counts: a compound line that merely contains
/// the command is a different execution and cannot supersede it.
fn later_failed_execution<'a>(
    runs: &'a [VerificationRun],
    cited: &VerificationRun,
) -> Option<&'a VerificationRun> {
    let position = runs.iter().position(|run| std::ptr::eq(run, cited))?;
    runs[position + 1..]
        .iter()
        .rev()
        .find(|run| run.label == cited.label && !run.ok)
}

/// The latest later failure of a command that the cited run contains.
///
/// A multi-line run is one execution whose labels are the script's lines. When
/// one of those lines is later run on its own and fails, the newer record is
/// that command's current state, and the older combined pass cannot stand in
/// for it. Single-line runs have exactly one component and are covered by
/// [`later_failed_execution`]; this only reports a line of a multi-line run.
fn later_failed_component<'a>(
    runs: &'a [VerificationRun],
    cited: &VerificationRun,
) -> Option<(&'a str, &'a VerificationRun)> {
    let position = runs.iter().position(|run| std::ptr::eq(run, cited))?;
    let components: Vec<&str> = cited
        .label
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if components.len() < 2 {
        return None;
    }
    runs[position + 1..]
        .iter()
        .rev()
        .find(|run| !run.ok && components.contains(&run.label.trim()))
        .map(|run| (run.label.trim(), run))
}

/// Why a citation is not an execution record, and what the model can do.
///
/// Matching stays exact. The text only reports commands the runtime recorded.
fn unmatched_citation(
    cited: &str,
    runs: &[VerificationRun],
    pending: &[PendingCommand],
    mutation_ops: u64,
) -> String {
    // A bare recorded call id (with or without an appended note) is a citation
    // missing its form, not a command that never ran. The id comes from the
    // execution record, never from prose; the message names the one-line fix.
    let bare_id = cited
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .next()
        .unwrap_or("");
    if let Some(run) = runs
        .iter()
        .rev()
        .find(|run| !bare_id.is_empty() && run.call_id.as_deref() == Some(bare_id))
    {
        return format!(
            "`{cited}` names a recorded tool call (`{}`), but a call-id citation must be \
             written `call_id:<id>`. Cite `call_id:{bare_id}` for that execution; a trailing \
             result note is allowed. Or cite its command exactly.",
            run.label
        );
    }
    // A command this task started is not a command that never ran. Saying so
    // about a live process hid the real missing fact (its result) and pointed
    // the model at the wrong problem. The model writes the same result note it
    // would write beside a finished run (`cmd → result`), so the pending
    // lookup reads that form too.
    if let Some(started) = pending.iter().rev().find(|p| {
        run_matches_command(&p.label, p.argv.as_deref(), cited)
            || cites_recorded_command_with_result_note(&p.label, cited)
    }) {
        if let Some(dir) = started.cwd.as_deref() {
            return format!(
                "`{cited}` was started with working directory `{dir}`, not the workspace root. \
                 A run in a subdirectory does not verify the workspace; run it from the \
                 workspace root and cite that execution."
            );
        }
        let task = match started.task_id.as_deref() {
            Some(id) => format!(" as background task {id}"),
            None => String::new(),
        };
        let wait = match started.task_id.as_deref() {
            Some(id) => format!("wait_task with task_id {id}"),
            None => "wait_task for that task".to_string(),
        };
        return format!(
            "`{cited}` was cited as verification but it has only STARTED{task} and reported no \
             result yet. A start is not a pass and not a failure: its outcome is unknown, so it \
             cannot close the goal. Wait for it ({wait}) and cite it again once it exits, or cite \
             a command that already finished. If it is a service that never exits, cite the check \
             that proved the service works instead."
        );
    }
    let partial = closest_recorded_command(cited, runs);
    let why = match &partial {
        Some(partial) if partial.glued => format!(
            "`{cited}` verification object does not match an execution record: it is only \
             part of a recorded command, not a command that ran on its own. It lines up with \
             `{label}` (step {step}) and that command continues (`{next}`). A subcommand of a \
             compound shell command is not its own execution record.",
            label = partial.run.label,
            step = partial.run.model_step,
            next = partial.next_token.as_deref().unwrap_or("")
        ),
        Some(partial) if partial.full_record_prefix => format!(
            "`{cited}` command does not match `{label}` (step {step}): the citation contains \
             extra text after the full recorded command, and that text is not a result note \
             (`→`, `->`, `=>`, `—`, or a parenthetical).",
            label = partial.run.label,
            step = partial.run.model_step
        ),
        Some(partial) if partial.matched >= 3 => format!(
            "`{cited}` command does not match an execution record. The closest recorded \
             command is `{label}` (step {step}); the citation diverges before the end of that \
             command.",
            label = partial.run.label,
            step = partial.run.model_step
        ),
        _ => format!(
            "`{cited}` citation does not exist: it was cited as verification but never ran in \
             this task."
        ),
    };
    let citable = citable_commands(
        runs,
        mutation_ops,
        partial.as_ref().map(|partial| partial.run),
    );
    if citable.is_empty() {
        format!(
            "{why} No eligible passing check matched this citation or can be suggested from \
             the recorded build/test checks. Cite a relevant execution record in full, or run \
             the check as its own command if the task has no suitable result."
        )
    } else {
        format!(
            "{why} Recorded commands that can be cited in full: {citable}. Reuse a relevant \
             command without rerunning it by citing `call_id:<id>` when one is shown, or by \
             copying the command exactly as shown. A trailing result note (`→ ...`, `— ...`, or a parenthetical) is not part \
             of the command. If these records do not prove the \
             claim, run the required check as its own command."
        )
    }
}

struct RecordedPartial<'a> {
    run: &'a VerificationRun,
    matched: usize,
    glued: bool,
    full_record_prefix: bool,
    next_token: Option<String>,
}

/// Longest token alignment between `cited` and a recorded command.
///
/// A trailing shell separator glued to the last argument (`--summary;`) is
/// reported as glued. It is not a match: [`cites`] still requires equal tokens.
fn closest_recorded_command<'a>(
    cited: &str,
    runs: &'a [VerificationRun],
) -> Option<RecordedPartial<'a>> {
    let cited_tokens = command_tokens(strip_trailing_note(cited));
    if cited_tokens.is_empty() {
        return None;
    }
    let mut best: Option<RecordedPartial<'a>> = None;
    for run in runs.iter().rev() {
        let label_tokens = command_tokens(&run.label);
        for start in 0..label_tokens.len() {
            let mut matched = 0;
            while start + matched < label_tokens.len()
                && matched < cited_tokens.len()
                && label_tokens[start + matched] == cited_tokens[matched]
            {
                matched += 1;
            }
            let mut glued = false;
            let next_token = if matched < cited_tokens.len() && start + matched < label_tokens.len()
            {
                let label_token = &label_tokens[start + matched];
                let cited_token = &cited_tokens[matched];
                if label_token
                    .strip_prefix(cited_token.as_str())
                    .is_some_and(is_shell_separator)
                    && matched + 1 == cited_tokens.len()
                {
                    glued = true;
                    matched += 1;
                }
                Some(label_token.clone())
            } else {
                label_tokens.get(start + matched).cloned()
            };
            let full_record_prefix =
                start == 0 && matched == label_tokens.len() && matched < cited_tokens.len();
            let better = best.as_ref().is_none_or(|current| {
                matched > current.matched
                    || (matched == current.matched
                        && full_record_prefix
                        && !current.full_record_prefix)
            });
            if matched > 0 && better {
                best = Some(RecordedPartial {
                    run,
                    matched,
                    glued,
                    full_record_prefix,
                    next_token,
                });
            }
        }
    }
    best
}

fn is_shell_separator(rest: &str) -> bool {
    !rest.is_empty() && rest.chars().all(|c| matches!(c, ';' | '&' | '|'))
}

/// A later successful record in which the cited command is one segment of a
/// compound shell line.
///
/// The segment is deliberately not accepted as the cited command's own record:
/// `a; b` may still report `a`'s failure through `b`'s success. It is returned
/// only so a refusal can name the record that made the earlier failure stale.
fn later_compound_pass<'a>(
    runs: &'a [VerificationRun],
    after_step: u32,
    cited: &str,
) -> Option<&'a VerificationRun> {
    runs.iter().rev().find(|run| {
        run.ok
            && run.model_step > after_step
            && closest_recorded_command(cited, std::slice::from_ref(*run))
                .is_some_and(|partial| partial.glued)
    })
}

/// Passing commands the model may copy. The closest record is included even
/// when it is not fresh, because that is the command the citation almost
/// named. Suggest only records the gate could accept.
fn citable_commands(
    runs: &[VerificationRun],
    mutation_ops: u64,
    closest: Option<&VerificationRun>,
) -> String {
    let mut listed: Vec<String> = Vec::new();
    let push = |listed: &mut Vec<String>, run: &VerificationRun| {
        if !run.ok
            || run.label.contains('\n')
            || run.mutation_ops < mutation_ops
            || !runs
                .iter()
                .rev()
                .find(|latest| cites(&latest.label, &run.label))
                .is_some_and(|latest| std::ptr::eq(latest, run))
        {
            return;
        }
        let line = match run.call_id.as_deref() {
            Some(id) => format!("`call_id:{id}` = `{}` (step {})", run.label, run.model_step),
            None => format!("`{}` (step {})", run.label, run.model_step),
        };
        if !listed.contains(&line) {
            listed.push(line);
        }
    };
    if let Some(run) = closest {
        push(&mut listed, run);
    }
    for run in runs
        .iter()
        .rev()
        .filter(|run| run.ok && run.mutation_ops >= mutation_ops)
    {
        push(&mut listed, run);
        if listed.len() >= 3 {
            break;
        }
    }
    listed.join("; ")
}

/// Read the structured `verification.citations` array, if present.
///
/// Each entry names one execution by identity: a raw tool-call id or the exact
/// command line. The parser encodes a call id as the same `call_id:<id>` token
/// the legacy text form uses, so the resolution and refusal paths stay one
/// implementation rather than two.
fn parse_structured_citations(
    verification: &serde_json::Value,
    runs: &[VerificationRun],
) -> Result<Option<Vec<String>>, String> {
    let Some(value) = verification.get("citations") else {
        return Ok(None);
    };
    let items = value.as_array().ok_or_else(|| {
        "`verification.citations` must be an array of {\"call_id\"} or {\"command\"} objects"
            .to_string()
    })?;
    let mut citations = Vec::with_capacity(items.len());
    for item in items {
        let fields = item
            .as_object()
            .ok_or_else(|| "each `verification.citations` entry must be an object".to_string())?;
        if fields
            .keys()
            .any(|key| !matches!(key.as_str(), "call_id" | "command"))
        {
            return Err(
                "`verification.citations` entries accept only `call_id` or `command`".to_string(),
            );
        }
        let call_id = fields
            .get("call_id")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let command = fields
            .get("command")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|command| !command.is_empty());
        match (call_id, command) {
            // A model may fill both fields for one execution. The recorded
            // raw id is the primary identity; when it is not in the record,
            // the exact command is the identity. A recorded id is never
            // bypassed: its own pass/failure still decides the claim.
            (Some(id), Some(command)) => {
                if runs.iter().any(|run| run.call_id.as_deref() == Some(id)) {
                    citations.push(format!("call_id:{id}"));
                } else {
                    citations.push(command.to_string());
                }
            }
            (Some(id), None) => {
                if id.chars().any(char::is_whitespace) {
                    return Err(
                        "`verification.citations[].call_id` must be one raw tool-call id \
                         (for example `call_abc`)"
                            .to_string(),
                    );
                }
                if id.starts_with("call_id:") {
                    return Err(
                        "`verification.citations[].call_id` must be the raw tool-call id, not \
                         the `call_id:` citation form"
                            .to_string(),
                    );
                }
                citations.push(format!("call_id:{id}"));
            }
            (None, Some(command)) => {
                citations.push(command.to_string());
            }
            (None, None) => {
                return Err(
                    "each `verification.citations` entry needs exactly one of `call_id` or \
                     `command`; this entry has neither"
                        .to_string(),
                );
            }
        }
    }
    Ok(Some(citations))
}

/// Parse the optional `verification` object from `update_goal` arguments.
///
/// The structured `citations` array is the primary protocol. The original
/// free-text `detail` form remains accepted for sessions and clients that
/// still send it; when `citations` is present it is the evidence list and
/// `detail` is not read. `not_applicable` states that no execution exists, so
/// it cannot carry citations.
///
/// An entry may carry both `call_id` and `command` for one execution (real
/// GLM samples did). The raw call id is the identity when the record holds
/// it; otherwise the exact command is. A recorded id is never bypassed by
/// the redundant command: a failed or stale recorded id still refuses.
///
/// `runs` is the task's real execution record. It is the authority for what
/// one execution was, so a multi-line command (a quoted `sh -c` script, a
/// heredoc body) stays one citation instead of being cut at its newlines.
/// A malformed declaration is an error the model can correct, never an
/// implicit `not_applicable`.
pub(crate) fn parse_claim(
    arguments: &serde_json::Value,
    runs: &[VerificationRun],
) -> Result<VerificationClaim, String> {
    let Some(verification) = arguments.get("verification") else {
        return Ok(VerificationClaim::Missing);
    };
    let Some(status) = verification.get("status").and_then(|s| s.as_str()) else {
        return Err(
            "`verification` requires `status` set to \"passed\" or \"not_applicable\"".to_string(),
        );
    };
    let detail = verification
        .get("detail")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let citations = parse_structured_citations(verification, runs)?;
    match status {
        "passed" => Ok(VerificationClaim::Passed(match citations {
            Some(citations) => citations,
            None => claim_citations(detail, runs),
        })),
        "not_applicable" => {
            if citations.is_some_and(|citations| !citations.is_empty()) {
                return Err(
                    "`verification.citations` only applies to status=\"passed\". \
                     `not_applicable` states that no executable check exists; put its reason in \
                     `detail` and omit `citations`."
                        .to_string(),
                );
            }
            Ok(VerificationClaim::NotApplicable(detail.to_string()))
        }
        other => Err(format!(
            "`verification.status` must be \"passed\" or \"not_applicable\" (got \"{other}\")"
        )),
    }
}

/// Split a `passed` detail into citations, using the recorded executions as
/// the grouping authority.
///
/// The model declares one citation per line, but a command may itself span
/// lines. Reading such a command line by line invents citations out of its
/// middle: turn 19 of the recorded session cited the command it ran and was
/// refused on `import re,sys`, a line inside a quoted `python3 -c` argument.
/// Consecutive lines are therefore joined exactly when the joined text names
/// a recorded run. No shell syntax is parsed and no command is classified: a
/// line that is not part of a recorded execution remains its own citation
/// and is checked — and refused — as one.
fn claim_citations(detail: &str, runs: &[VerificationRun]) -> Vec<String> {
    let lines: Vec<&str> = detail
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let mut citations = Vec::new();
    let mut start = 0;
    while start < lines.len() {
        // Prefer the longest span that names a recorded execution. The first
        // line of a multi-line command can match as a window of its label,
        // and stopping there would leave the rest of that command as invented
        // citations.
        let mut end = None;
        for candidate in start..lines.len() {
            if names_recorded_run(&lines[start..=candidate].join("\n"), runs) {
                end = Some(candidate);
            }
        }
        match end {
            Some(end) => {
                citations.push(lines[start..=end].join("\n"));
                start = end + 1;
            }
            None => {
                // An observation on its own line records what a command
                // produced; it is not a citation.
                if !is_observation(lines[start]) {
                    citations.push(lines[start].to_string());
                }
                start += 1;
            }
        }
    }
    citations
}

fn names_recorded_run(cited: &str, runs: &[VerificationRun]) -> bool {
    matches!(cited_run(cited, runs), CitedRun::Found(_))
}

/// Whether a line is an observation rather than a command.
///
/// The model may put a result note on its own line under the command it
/// annotates (`go test ./...` then `(exit 0; every package ok)`). A line that
/// is nothing but a parenthetical records what the command produced; no tool
/// run is recorded under it, so reading it as a citation refuses a completion
/// that did cite the command.
fn is_observation(line: &str) -> bool {
    line.starts_with('(') && line.ends_with(')')
}

enum CitedRun<'a> {
    Found(&'a VerificationRun),
    /// The citation itself is not a usable reference.
    Refuse(String),
    /// Text that is not a `call_id:` and does not name a recorded run.
    Unmatched,
}

/// Resolve one citation to the execution it names.
///
/// `call_id:<id>` selects that tool call. Otherwise the existing command text
/// matches, including a full command with a trailing result note. A bare id,
/// an abbreviation, or a different command stays unmatched.
fn cited_run<'a>(cited: &str, runs: &'a [VerificationRun]) -> CitedRun<'a> {
    cited_run_resolved(cited, runs, &CitationResolution::new())
}

fn cited_run_resolved<'a>(
    cited: &str,
    runs: &'a [VerificationRun],
    resolution: &CitationResolution,
) -> CitedRun<'a> {
    if let Some(rest) = cited.strip_prefix("call_id:") {
        let rest = rest.trim_start();
        // The recorded id is the authority. A provider may mint an id with a
        // character the legacy identifier-token scanner stops at (`:`), so an
        // exact recorded id resolves verbatim before any token splitting.
        if rest.is_empty() {
            return CitedRun::Refuse(call_id_format_refusal());
        }
        if let Some(run) = runs
            .iter()
            .rev()
            .find(|run| run.call_id.as_deref() == Some(rest))
        {
            return CitedRun::Found(run);
        }
        // A result note appended to the id is presentation: the note cannot
        // change which execution the id names. Try the longest recorded id
        // that the citation starts with, so `call:region:7 -> exit 0` still
        // names that execution and an unrelated trailing word does not.
        let mut best: Option<(&str, &VerificationRun)> = None;
        for run in runs.iter().rev() {
            let Some(id) = run.call_id.as_deref().filter(|id| !id.is_empty()) else {
                continue;
            };
            if rest.starts_with(id)
                && is_citation_note(&rest[id.len()..])
                && best.is_none_or(|(best_id, _)| id.len() > best_id.len())
            {
                best = Some((id, run));
            }
        }
        if let Some((_, run)) = best {
            return CitedRun::Found(run);
        }
        let (id, trailing) = split_cited_call_id(rest);
        if id.is_empty() || !is_citation_note(trailing) {
            return CitedRun::Refuse(call_id_format_refusal());
        }
        return CitedRun::Refuse(match resolution.get(id) {
            Some(CitationMiss::OtherLineage) => format!(
                "citation does not exist in this task: call_id `{id}` belongs to another turn \
                 lineage, so it cannot vouch for this goal."
            ),
            _ => format!(
                "citation does not exist: no execution record in this task has call_id `{id}`."
            ),
        });
    }
    if let Some(run) = runs.iter().rev().find(|run| run_cites(run, cited)) {
        return CitedRun::Found(run);
    }
    CitedRun::Unmatched
}

fn call_id_format_refusal() -> String {
    "citation format is invalid: `call_id:` must name one tool-call id. Cite \
     `call_id:<id>` of the tool call that ran the check (a trailing result note is \
     allowed), or cite the exact command."
        .to_string()
}

/// The id token at the start of a legacy `call_id:` remainder, and the text
/// after it.
///
/// An immediately following arrow (`call_id:abc-> exit 0`) puts the `-` inside
/// the identifier-token scan; that `-` belongs to the note marker, not to the
/// id.
pub(crate) fn split_cited_call_id(rest: &str) -> (&str, &str) {
    let rest = rest.trim_start();
    let mut id_len = rest
        .char_indices()
        .find(|(_, c)| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
        .map(|(index, _)| index)
        .unwrap_or(rest.len());
    if id_len > 0 && rest.as_bytes()[id_len - 1] == b'-' && rest[id_len..].starts_with('>') {
        id_len -= 1;
    }
    (&rest[..id_len], &rest[id_len..])
}

/// Whether the text after a call id starts a presentation note.
///
/// The marker set is the one command citations already accept, so a model that
/// writes `call_id:<id> -> exit 0` sees the same rule as `cmd -> exit 0`.
pub(crate) fn is_citation_note(trailing: &str) -> bool {
    let note = trailing.trim_start();
    note.is_empty()
        || matches!(
            note.chars().next(),
            Some(':' | '(' | '（' | '→' | '—' | '–')
        )
        || note.starts_with("->")
        || note.starts_with("=>")
        || note.starts_with('⇒')
}

/// Whether a recorded command is exactly the command a requirement names.
///
/// A `tests` or `command` requirement declares the exact command line whose
/// run is its evidence, so a different line that merely contains it is a
/// different execution (`echo make test` did not run `make test`).
///
/// A run has two authoritative renderings: the argv the process received and
/// the display label the runtime joins from it. A requirement may name either.
/// The quoted form (`python3 -c "from pricing import x"`) resolves through the
/// argv, and the display form (`sh -c exit 0`) resolves through the label. The
/// label is lossy when an argument contains spaces, so it is compared as the
/// exact text the runtime displayed for that run; a requirement that quotes
/// such an argument still distinguishes a different argv. A record rebuilt from
/// older data may carry no argv; it falls back to the label comparison alone.
pub(crate) fn run_matches_command(label: &str, argv: Option<&[String]>, command: &str) -> bool {
    let cited = command_tokens(strip_trailing_note(command));
    if cited.is_empty() {
        return false;
    }
    match argv {
        Some(argv) => argv == cited.as_slice() || command_tokens(label) == cited,
        None => command_tokens(label) == cited,
    }
}

/// The commands one successful shell invocation structurally proves ran and
/// exited zero.
///
/// This is the execution crate's existing proof, not a second parser: a shell
/// line is decomposed only when its shape makes the exit code a statement
/// about every member (a single command, or a chain joined solely by `&&`).
/// `||`, `;`, pipelines, redirections, subshells, background, command
/// substitution, unreadable words and unparseable scripts prove nothing.
fn proven_shell_commands(run: &VerificationRun) -> Vec<Vec<String>> {
    if run.shell != Some(true) || !run.ok || run.exit_code != Some(0) {
        return Vec::new();
    }
    let (program, args) = leveler_execution::shell_invocation(&run.label);
    leveler_execution::proven_executed_commands(&program, &args)
}

/// One member of a successful `&&` line that a required command names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MemberProof {
    /// Position in the proven member list (source order), using the LAST
    /// occurrence: a command that appears twice observed the latest state at
    /// its later position.
    pub index: usize,
    pub total: usize,
}

/// The structural member of a successful shell line that runs `command`.
///
/// Identity only: whether that member's pass can establish the CURRENT
/// workspace version is [`member_may_precede_own_write`]'s question, not this
/// one.
pub(crate) fn member_proof(run: &VerificationRun, command: &str) -> Option<MemberProof> {
    let cited = command_tokens(strip_trailing_note(command));
    if cited.is_empty() {
        return None;
    }
    let members = proven_shell_commands(run);
    let index = members.iter().rposition(|argv| argv == &cited)?;
    Some(MemberProof {
        index,
        total: members.len(),
    })
}

/// Keep the identity accepted at admission for live and replayed records.
pub(crate) fn bound_effect_id(args: &serde_json::Value) -> Option<&str> {
    args.get("effect_id")?
        .as_str()
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

/// The redirect operator must survive comparison with the original shell
/// source. Quoting it produces an ordinary argument with the same argv text.
fn redirected_action(command: &str) -> bool {
    cfg!(unix) && command.contains('>') && leveler_execution::is_standalone_output_redirect(command)
}

/// Include failed exact attempts in the history. A compound line can only
/// establish a member when the shell actually exited successfully.
pub(crate) fn effect_run_matches(run: &VerificationRun, command: &str) -> bool {
    let successful_shell = run.shell == Some(true) && run.ok && run.exit_code == Some(0);
    if redirected_action(command) {
        return (run.shell != Some(false) && run.label.trim() == command.trim())
            || (successful_shell
                && leveler_execution::has_single_redirected_member(&run.label, command));
    }
    run_matches_command(&run.label, run.argv.as_deref(), command)
        || member_proof(run, command).is_some()
        || (successful_shell && line_has_member(&run.label, command))
}

/// Whether a command line, if it exits zero, will prove that `command` ran.
///
/// This is the pre-execution shape check for an explicit effect binding. It
/// uses the execution crate's structural proof — the same one the ledger uses
/// after the run — so admission and settlement cannot disagree about which
/// shell operators prove a member. `proven_executed_commands` returns nothing
/// for `;`, `||`, pipelines, redirects, background, environment assignments and
/// unreadable words. An exact standalone redirected action proves only itself.
pub(crate) fn command_line_proves_member(line: &str, command: &str) -> bool {
    if redirected_action(command) {
        return line.trim() == command.trim();
    }
    let cited = command_tokens(strip_trailing_note(command));
    if cited.is_empty() {
        return false;
    }
    let (program, args) = leveler_execution::shell_invocation(line);
    leveler_execution::proven_executed_commands(&program, &args)
        .iter()
        .any(|member| member == &cited)
}

/// A redirected action may already have run in a compound line that cannot
/// prove exactly one execution. Keep its retry guard separate from proof.
pub(crate) fn may_perform_redirect(line: &str, command: &str) -> bool {
    cfg!(unix)
        && command.contains('>')
        && line.contains('>')
        && leveler_execution::mentions_output_redirect(line, command)
}

pub(crate) fn command_line_requires_binding(line: &str, command: &str) -> bool {
    command_line_proves_member(line, command) || may_perform_redirect(line, command)
}

/// Whether a still-running start names this one-time action as a member of a
/// line joined solely by `&&`. The result is unknown, but the action may be
/// running again; a pending start must not be mistaken for the older success.
pub(crate) fn effect_pending_member_proof(label: &str, command: &str) -> bool {
    line_has_member(label, command)
}

fn line_has_member(line: &str, command: &str) -> bool {
    let cited = command_tokens(strip_trailing_note(command));
    if cited.is_empty() {
        return false;
    }
    let mut members: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    for token in command_tokens(line) {
        match token.as_str() {
            "&&" => {
                if current.is_empty() {
                    return false;
                }
                members.push(std::mem::take(&mut current));
            }
            ";" | "||" | "|" | "&" | "(" | ")" | "{" | "}" => return false,
            _ => current.push(token),
        }
    }
    if current.is_empty() {
        return false;
    }
    members.push(current);
    members.iter().any(|member| member == &cited)
}

/// Whether a recorded command line names `command` at the start of one of its
/// shell segments, ignoring leading environment assignments.
///
/// This is a conservative *mention* test, not an execution proof. It exists
/// only for a declared one-time action: a line joined by `;`, `||`, a
/// pipeline or a subshell cannot prove the action ran, so a successful later
/// binding must not hide the earlier possibility. The shape check is lexical
/// (top-level shell separators and quote-aware words), not a shell
/// interpreter, and it errs toward naming the command.
pub(crate) fn effect_line_mentions_command(line: &str, command: &str) -> bool {
    let cited = command_tokens(strip_trailing_note(command));
    if cited.is_empty() {
        return false;
    }
    for mut segment in shell_segments(line) {
        // `FOO=1 sh action` still starts the action after the assignment.
        while segment.first().is_some_and(|token| {
            let Some((name, _)) = token.split_once('=') else {
                return false;
            };
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        }) {
            segment.remove(0);
        }
        if segment.starts_with(&cited) {
            return true;
        }
    }
    false
}

/// Split a shell line into top-level segments. Quotes are respected, and a
/// separator only ends a segment outside them. Redirects stay inside their
/// segment: `action > out` still names `action` as the command it runs.
fn shell_segments(line: &str) -> Vec<Vec<String>> {
    let mut segments: Vec<Vec<String>> = vec![Vec::new()];
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let push_token = |current: &mut String, segments: &mut Vec<Vec<String>>| {
        if !current.is_empty() {
            segments
                .last_mut()
                .expect("a segment exists")
                .push(std::mem::take(current));
        }
    };
    for c in line.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => current.push(c),
            None if c == '\'' || c == '"' => quote = Some(c),
            None if c == '\n' => {
                push_token(&mut current, &mut segments);
                segments.push(Vec::new());
            }
            None if c.is_whitespace() => push_token(&mut current, &mut segments),
            None if matches!(c, ';' | '&' | '|' | '(' | ')' | '{' | '}') => {
                push_token(&mut current, &mut segments);
                segments.push(Vec::new());
            }
            None => current.push(c),
        }
    }
    push_token(&mut current, &mut segments);
    segments
        .into_iter()
        .filter(|segment| !segment.is_empty())
        .collect()
}

/// Whether the run's own workspace write may have happened AFTER this member.
///
/// The record knows THAT the command changed the workspace (its credited
/// version is newer than the version its execution window closed at), not
/// WHICH member made the change. Only the last member is known to have run
/// after every earlier member's write; an earlier member may have preceded
/// the write, so its pass cannot establish the current tree.
pub(crate) fn member_may_precede_own_write(run: &VerificationRun, proof: MemberProof) -> bool {
    if proof.index + 1 >= proof.total {
        return false;
    }
    execution_window(run).is_some_and(|(_, finished)| run.mutation_ops > finished)
}

/// Whether one recorded execution proves the command a requirement names.
///
/// The exact identity match stays first. For a `shell_command`, a successful
/// `&&` chain additionally proves each of its top-level members — the shell
/// itself guarantees every earlier command exited zero, or the chain would
/// have short-circuited. That proof is structural and conservative; a
/// citation that merely appears inside the line (`echo go build ./...`) is
/// not a command that ran. A member whose own line also changed the workspace
/// is not proof unless it is the last member (no later member could have
/// written after it). A record without the tool identity matches only its
/// exact command: a window match cannot substitute for a structural proof.
#[cfg(test)]
pub(crate) fn recorded_run_proves_command(run: &VerificationRun, command: &str) -> bool {
    if run_matches_command(&run.label, run.argv.as_deref(), command) {
        return true;
    }
    member_proof(run, command).is_some_and(|proof| !member_may_precede_own_write(run, proof))
}

fn result_note_marker(token: &str) -> bool {
    matches!(token, "→" | "->" | "=>" | "⇒" | "—" | "–")
}

/// A full recorded command plus a trailing result note.
///
/// The note starts at an unquoted `→`, `->`, `=>`, `⇒`, `—`, or `–`. A marker
/// inside a quoted argument stays part of that argument, so it cannot open a
/// note.
fn cites_recorded_command_with_result_note(label: &str, cited: &str) -> bool {
    let cited_tokens = command_tokens(strip_trailing_note(cited));
    let label_tokens = command_tokens(label);
    if label_tokens.is_empty() || cited_tokens.len() <= label_tokens.len() {
        return false;
    }
    cited_tokens[..label_tokens.len()] == label_tokens[..]
        && result_note_marker(&cited_tokens[label_tokens.len()])
}

/// Whether a citation names exactly this argv, optionally followed by a
/// result note.
///
/// Quotes group the text they enclose into one token, so an argument the
/// display label split at its spaces comes back as one argument here. A note
/// starts at an unquoted result marker, as in
/// [`cites_recorded_command_with_result_note`]; a parenthetical note was
/// already removed by [`strip_trailing_note`].
fn cites_argv(argv: &[String], cited: &str) -> bool {
    let tokens = command_tokens(strip_trailing_note(cited));
    if tokens.get(..argv.len()) != Some(argv) {
        return false;
    }
    tokens.len() == argv.len() || result_note_marker(&tokens[argv.len()])
}

/// Whether a recorded execution is the execution a citation names.
///
/// The exact command identity (argv, full label, or full label plus a result
/// note) is the primary rule. A `shell_command` line additionally speaks for
/// its top-level `&&` members only through the structural proof in
/// [`proven_shell_commands`]: the shell's own exit status guarantees those
/// members ran and exited zero. `;`, `||`, pipelines, subshells and unreadable
/// lines prove nothing, so a segment citation stays unmatched. Whether the
/// resolved member is current for the workspace is decided by the caller from
/// [`member_may_precede_own_write`] and the version window.
///
/// A record rebuilt before the tool identity was stored has `shell: None`; it
/// keeps only the exact identity. Its old window match accepted a command
/// merely contained in a longer line (`true || go build ./...`), which is not
/// an execution record, so it is not evidence.
fn run_cites(run: &VerificationRun, cited: &str) -> bool {
    if run
        .argv
        .as_deref()
        .is_some_and(|argv| cites_argv(argv, cited))
    {
        return true;
    }
    if cites_recorded_command_with_result_note(&run.label, cited) {
        return true;
    }
    if run_matches_command(&run.label, run.argv.as_deref(), cited) {
        return true;
    }
    match run.shell {
        Some(true) => member_proof(run, cited).is_some(),
        Some(false) | None => false,
    }
}

/// Whether a citation names a command the runtime actually ran.
///
/// The model writes the citation as prose: it may quote one argument for
/// readability (`-run 'A|B'`) and may append an observation in parentheses.
/// The execution record stores the command as the tool received it. Compare
/// token sequences after removing only that presentation, never words:
/// `grep 'a b' file` and `grep a b file` are different commands.
pub(crate) fn cites(label: &str, cited: &str) -> bool {
    let cited = command_tokens(strip_trailing_note(cited));
    if cited.is_empty() {
        return false;
    }
    let label = command_tokens(label);
    label
        .windows(cited.len())
        .any(|window| window == cited.as_slice())
}

/// Split a command into argument-shaped tokens. Quotes group and are dropped;
/// whitespace outside quotes separates. No word is discarded, so a quoted
/// argument cannot stand in for several unquoted ones.
fn command_tokens(command: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for c in command.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => current.push(c),
            None if c == '\'' || c == '"' => quote = Some(c),
            None if c.is_whitespace() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            None => current.push(c),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// Drop a trailing parenthetical observation such as
/// `gofmt -l . (only pre-existing files flagged)`. Only a note that closes
/// the citation and starts outside a quoted argument is removed; a
/// parenthesis that belongs to the command itself stays.
///
/// A fullwidth note is the same observation in Chinese
/// (`make up（退出码 0，五单元探活 200）`) and needs no separator before it,
/// because `（` is never part of a shell command. Requiring the ASCII shape
/// refused evidence that had really run.
fn strip_trailing_note(command: &str) -> &str {
    let command = command.trim_end();
    let open = if command.ends_with('）') {
        command.rfind('（')
    } else if command.ends_with(')') {
        command.rfind(" (")
    } else {
        None
    };
    let Some(open) = open else {
        return command;
    };
    if command[open..].contains('\n') {
        return command;
    }
    let mut quote: Option<char> = None;
    for (index, c) in command.char_indices() {
        if index == open {
            if quote.is_some() {
                return command;
            }
            break;
        }
        match quote {
            Some(q) if c == q => quote = None,
            None if c == '\'' || c == '"' => quote = Some(c),
            _ => {}
        }
    }
    command[..open].trim_end()
}

/// The command a tool call actually asked to run, in one display string.
///
/// Only `command` is executable verification. Every other tool is not, so a
/// call returns `None`. The display string is not an identity: use
/// [`command_argv`] when argument boundaries decide whether two executions are
/// the same command.
pub(crate) fn command_label(name: &str, arguments: &serde_json::Value) -> Option<String> {
    if name != "command" {
        return None;
    }
    let command = arguments.get("command")?.as_str()?.trim();
    (!command.is_empty()).then(|| command.to_string())
}

/// The two forms a command call has: a display label and the argv the process
/// received.
///
/// The label is prose-friendly and rejects nothing; the argv is the execution
/// identity a `tests` or `command` requirement needs. Keeping both prevents a
/// quoted argument (`-c "from pricing import x"`) from reading as several
/// unquoted arguments just because the display joined them with spaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommandIdentity {
    pub label: String,
    pub argv: Vec<String>,
    /// The call's requested working directory when it is not the workspace
    /// root. Evidence is workspace-scoped, so this travels with the identity.
    pub cwd: Option<String>,
}

/// The display label, argv and working directory of a command tool call.
pub(crate) fn command_identity(
    name: &str,
    arguments: &serde_json::Value,
) -> Option<CommandIdentity> {
    let label = command_label(name, arguments)?;
    let argv = command_argv(name, arguments)?;
    let cwd = command_cwd(arguments)?;
    Some(CommandIdentity { label, argv, cwd })
}

/// The requested working directory, when it is not the workspace root.
///
/// `None` is the default (root). A value that is not a string makes the
/// identity unusable rather than silently defaulting to the root: the runtime
/// must not date a run to a directory the call never named.
fn command_cwd(arguments: &serde_json::Value) -> Option<Option<String>> {
    use serde_json::Value;
    let Some(raw) = arguments.get("cwd") else {
        return Some(None);
    };
    match raw {
        Value::Null => Some(None),
        Value::String(value) if matches!(value.trim(), "" | "." | "./") => Some(None),
        Value::String(value) => Some(Some(value.trim().to_string())),
        _ => None,
    }
}

/// The execution identity of a command tool call, in argv form.
///
/// `command` carries a command line, so its words are split with shell quoting
/// rules.
pub(crate) fn command_argv(name: &str, arguments: &serde_json::Value) -> Option<Vec<String>> {
    if name != "command" {
        return None;
    }
    let command = arguments.get("command")?.as_str()?.trim();
    (!command.is_empty()).then(|| command_tokens(command))
}

/// The command label of a process the runtime actually ran, when the result
/// arrives from the process itself rather than from the call that started it.
///
/// Uses `program arg arg`, so a cited command and its background result are
/// compared as one command.
pub(crate) fn background_command_label(program: &str, args: &[String]) -> Option<String> {
    let program = program.trim();
    if program.is_empty() {
        return None;
    }
    Some(if args.is_empty() {
        program.to_string()
    } else {
        format!("{program} {}", args.join(" "))
    })
}

/// The argv of a process the runtime actually ran. The program and its
/// arguments are already separate, so no command line is re-parsed.
pub(crate) fn background_command_argv(program: &str, args: &[String]) -> Option<Vec<String>> {
    let program = program.trim();
    if program.is_empty() {
        return None;
    }
    let mut argv = vec![program.to_string()];
    argv.extend(args.iter().cloned());
    Some(argv)
}

#[cfg(test)]
mod background_label_tests {
    use super::*;

    /// The result arrives from the PROCESS (argv), while the model cites the
    /// command it asked for. Both must compare as one command.
    #[test]
    fn a_background_result_is_labelled_like_the_command_that_was_cited() {
        let label =
            background_command_label("cargo", &["test".into(), "--lib".into()]).expect("label");
        assert_eq!(label, "cargo test --lib");
        assert!(cites(&label, "cargo test --lib"));
        // A shell invocation keeps the user's command inside its own tokens, so
        // citing the user's command still matches the shell's argv result.
        let shell = background_command_label("sh", &["-c".into(), "make up && make e2e".into()])
            .expect("label");
        assert!(cites(&shell, "make up && make e2e"), "{shell}");
        assert!(cites(&shell, "make e2e"), "{shell}");
        assert!(!cites(&shell, "make migrate"), "{shell}");
    }

    #[test]
    fn an_empty_program_has_no_label() {
        assert!(background_command_label("  ", &[]).is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(label: &str, ok: bool, step: u32, mutation_ops: u64) -> VerificationRun {
        VerificationRun {
            label: label.to_string(),
            argv: None,
            shell: None,
            cwd: None,
            ok,
            exit_code: Some(if ok { 0 } else { 1 }),
            executed_tests: None,
            model_step: step,
            mutation_ops,
            started_mutation_ops: Some(mutation_ops),
            finished_mutation_ops: Some(mutation_ops),
            call_id: None,
            bound_effect: None,
            check_start: None,
        }
    }

    fn shell_run(label: &str, ok: bool, step: u32, mutation_ops: u64) -> VerificationRun {
        let mut run = run(label, ok, step, mutation_ops);
        run.shell = Some(true);
        run
    }

    /// A `&&` chain's zero exit is a structural statement about its members;
    /// containment (`echo go build ./...`) and weaker operators are not.
    #[test]
    fn a_proven_and_chain_segment_is_evidence_but_containment_is_not() {
        let chained = shell_run("gofmt -w x && sh ./verify.sh", true, 1, 2);
        assert!(recorded_run_proves_command(&chained, "sh ./verify.sh"));
        assert!(run_cites(&chained, "sh ./verify.sh"));
        // The full line remains citable too.
        assert!(run_cites(&chained, "gofmt -w x && sh ./verify.sh"));

        for (label, cited) in [
            ("echo go build ./...", "go build ./..."),
            ("go build ./...; echo done", "go build ./..."),
            ("true || go build ./...", "go build ./..."),
            ("go build ./... | tee build.log", "go build ./..."),
            ("(go build ./...)", "go build ./..."),
            ("sh -c 'go build ./...'", "go build ./..."),
        ] {
            let run = shell_run(label, true, 1, 2);
            assert!(
                !recorded_run_proves_command(&run, cited),
                "`{label}` must not prove `{cited}`"
            );
            assert!(
                !run_cites(&run, cited),
                "`{label}` must not be citable as `{cited}`"
            );
        }

        // A failed chain proves nothing, not even its first member.
        let failed = shell_run("true && sh ./verify.sh", false, 1, 2);
        assert!(!recorded_run_proves_command(&failed, "true"));
        assert!(!run_cites(&failed, "true"));
    }

    /// Whether a line worked, the mention test names a one-time action that
    /// appears at a command position, and does not mistake the same words for
    /// an argument of another command.
    #[test]
    fn an_effect_mention_is_command_position_only() {
        let action = "sh record-once.sh";
        for line in [
            action,
            "cd ws && sh record-once.sh",
            "sh record-once.sh && cat effect.log",
            "sh record-once.sh; ls report.md",
            "sh record-once.sh || true",
            "sh record-once.sh > out.log",
            "FOO=1 sh record-once.sh",
            "cd ws && ./run.sh && sh record-once.sh && ls missing",
        ] {
            assert!(
                effect_line_mentions_command(line, action),
                "`{line}` may have run the action"
            );
        }
        for line in [
            "echo sh record-once.sh",
            "cat record-once.sh",
            "grep 'sh record-once.sh' notes.md",
            "bash -c 'sh record-once.sh'",
        ] {
            assert!(
                !effect_line_mentions_command(line, action),
                "`{line}` only names the action as data"
            );
        }
    }

    /// A chain that changes the shell's own state proves nothing about the
    /// members after the change: they never ran (`exit`) or ran elsewhere
    /// (`cd`). Members before it are still real.
    #[test]
    fn a_shell_state_change_stops_the_member_proof() {
        for (label, cited) in [
            ("exit 0 && go build ./...", "go build ./..."),
            ("cd sub && go build ./...", "go build ./..."),
            ("go build ./... && cd sub && go test ./...", "go test ./..."),
            ("trap 'exit 0' EXIT && go build ./...", "go build ./..."),
        ] {
            let run = shell_run(label, true, 1, 2);
            assert!(
                !recorded_run_proves_command(&run, cited),
                "`{label}` must not prove `{cited}`"
            );
            assert!(
                !run_cites(&run, cited),
                "`{label}` must not be citable as `{cited}`"
            );
        }
        // The member before the state change still ran and exited zero.
        let run = shell_run("go build ./... && cd sub", true, 1, 2);
        assert!(recorded_run_proves_command(&run, "go build ./..."));
    }

    /// A compound line that also changed the workspace can only vouch for its
    /// LAST member: an earlier member may have run before the change.
    #[test]
    fn a_member_of_a_self_mutating_chain_is_proof_only_when_it_ran_last() {
        let written = |label: &str| {
            let mut run = shell_run(label, true, 1, 5);
            run.started_mutation_ops = Some(4);
            run.finished_mutation_ops = Some(4);
            run
        };

        // The build ran after gofmt's write: this is the production shape.
        let build_last = written("gofmt -w x && go build ./...");
        assert!(recorded_run_proves_command(&build_last, "go build ./..."));
        let decision = decide(
            &VerificationClaim::Passed(vec!["go build ./...".into()]),
            &[build_last],
            &[],
            5,
            true,
        );
        assert!(
            matches!(decision, VerificationDecision::Accept { .. }),
            "{decision:?}"
        );

        // The build may have run before gofmt changed the tree. It resolves
        // as a citation so the refusal can name the real problem, but it is
        // not proof of the current workspace.
        let build_first = written("go build ./... && gofmt -w x");
        assert!(!recorded_run_proves_command(&build_first, "go build ./..."));
        assert!(run_cites(&build_first, "go build ./..."));
        let decision = decide(
            &VerificationClaim::Passed(vec!["go build ./...".into()]),
            &[build_first],
            &[],
            5,
            true,
        );
        match decision {
            VerificationDecision::Refuse(message) => {
                assert!(message.contains("later member"), "{message}");
                assert!(message.contains("go build ./..."), "{message}");
            }
            other => panic!("expected a refusal, got {other:?}"),
        }

        // A chain that changed nothing extra keeps every member's proof.
        let quiet = shell_run("gofmt -l x && go build ./...", true, 1, 5);
        assert!(recorded_run_proves_command(&quiet, "go build ./..."));
    }

    /// A run whose working directory was a subdirectory is not the
    /// workspace-root check a citation claims, whatever it printed.
    #[test]
    fn a_run_in_a_subdirectory_does_not_verify_the_workspace() {
        let mut run = shell_run("go build ./...", true, 1, 2);
        run.cwd = Some("sub".into());
        let decision = decide(
            &VerificationClaim::Passed(vec!["go build ./...".into()]),
            &[run],
            &[],
            2,
            true,
        );
        match decision {
            VerificationDecision::Refuse(message) => {
                assert!(message.contains("working directory `sub`"), "{message}");
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    /// A pre-identity record has no shell flag, so a command contained in a
    /// longer line is not its execution record. The old window match accepted
    /// `true || go build ./...` for `go build ./...`; that is a false positive.
    #[test]
    fn a_pre_identity_record_matches_only_the_exact_command() {
        for (label, cited) in [
            ("true || go build ./...", "go build ./..."),
            ("go build ./...; echo done", "go build ./..."),
            ("go build ./... --extra", "go build ./..."),
        ] {
            let run = run(label, true, 1, 2);
            assert!(
                !run_cites(&run, cited),
                "legacy `{label}` must not be citable as `{cited}`"
            );
        }
        let exact = run("go build ./...", true, 1, 2);
        assert!(run_cites(&exact, "go build ./..."));
    }

    /// A background result uses the same structural proof as a foreground
    /// run, and a result whose start was lost still recovers the shell body
    /// from the process argv.
    #[test]
    fn a_background_result_uses_the_same_member_proof() {
        let mut runs = Vec::new();
        let mut pending = vec![PendingCommand {
            bound_effect: None,
            label: "gofmt -w x && go build ./...".into(),
            argv: Some(command_tokens("gofmt -w x && go build ./...")),
            shell: Some(true),
            cwd: None,
            task_id: Some("bg-1".into()),
            call_id: Some("call-1".into()),
            started_mutation_ops: Some(3),
            outcome_unknown: false,
            check_start: None,
        }];
        let mut recorded = HashSet::new();
        assert!(record_background_result(
            &mut runs,
            &mut pending,
            &mut recorded,
            BackgroundResultFact {
                task_id: "bg-1".into(),
                start_call_id: Some("call-1".into()),
                label: None,
                argv: None,
                ok: true,
                exit_code: Some(0),
                evidence: true,
            },
            1,
            4,
            None,
        ));
        assert!(recorded_run_proves_command(&runs[0], "go build ./..."));

        // No pending start survives (e.g. a result observed after a restart
        // dropped the launch row). The process argv still names the shell
        // body, so the identity and the proof shape stay truthful.
        let mut runs = Vec::new();
        let mut pending = Vec::new();
        let mut recorded = HashSet::new();
        assert!(record_background_result(
            &mut runs,
            &mut pending,
            &mut recorded,
            BackgroundResultFact {
                task_id: "bg-2".into(),
                start_call_id: Some("call-2".into()),
                label: Some("sh -c gofmt -w x && go build ./...".into()),
                argv: Some(vec![
                    "sh".into(),
                    "-c".into(),
                    "gofmt -w x && go build ./...".into(),
                ]),
                ok: true,
                exit_code: Some(0),
                evidence: true,
            },
            1,
            4,
            None,
        ));
        let run = &runs[0];
        assert_eq!(run.shell, Some(true));
        assert_eq!(run.label, "gofmt -w x && go build ./...");
        assert!(member_proof(run, "go build ./...").is_some());
    }

    /// The verification claim path uses the same proof: a segment of a
    /// successful `&&` line is accepted; the same words inside `echo` are not.
    #[test]
    fn a_verification_claim_accepts_a_proven_and_member_only() {
        let chained = shell_run("gofmt -w x && sh ./verify.sh", true, 1, 2);
        let decision = decide(
            &VerificationClaim::Passed(vec!["sh ./verify.sh".into()]),
            &[chained],
            &[],
            2,
            false,
        );
        assert!(
            matches!(decision, VerificationDecision::Accept { .. }),
            "{decision:?}"
        );

        let echo = shell_run("echo sh ./verify.sh", true, 1, 2);
        let decision = decide(
            &VerificationClaim::Passed(vec!["sh ./verify.sh".into()]),
            &[echo],
            &[],
            2,
            false,
        );
        assert!(
            matches!(decision, VerificationDecision::Refuse(_)),
            "containment is not execution: {decision:?}"
        );
    }

    #[test]
    fn an_unrelated_successful_command_cannot_pass_a_registered_check() {
        let registered = registered_check("service");
        let mut wrong_dir = run_id("assert_state", true, 1, 0, "wrong-dir");
        wrong_dir.check_start = Some(RegisteredCheckStart {
            fingerprint: registered_check("other").fingerprint,
            registrations: vec![registered.registered_by.clone()],
            order: 1,
            mutation_ops: 0,
        });
        let runs = [wrong_dir];
        assert!(registered_run(&registered, "wrong-dir", &runs, &[], 0).is_err());
    }

    fn registered_check(cwd: &str) -> leveler_coding_workflow::RequirementVerification {
        leveler_coding_workflow::RequirementVerification {
            fingerprint: command_invocation(
                "shell_command",
                &serde_json::json!({"cmd": "assert_state", "cwd": cwd}),
            )
            .unwrap(),
            registered_by: "scope-revision".to_string(),
        }
    }

    #[test]
    fn registered_check_needs_a_current_observed_pass_of_its_revision() {
        let registered = registered_check("service");
        let mut pass = run_id("assert_state", true, 1, 4, "pass");
        pass.check_start = Some(RegisteredCheckStart {
            fingerprint: registered.fingerprint.clone(),
            registrations: vec![registered.registered_by.clone()],
            order: 1,
            mutation_ops: 4,
        });
        assert!(registered_run(&registered, "pass", std::slice::from_ref(&pass), &[], 4).is_ok());
        assert!(registered_run(&registered, "pass", std::slice::from_ref(&pass), &[], 5).is_err());
        let mut crossed_mutation = pass.clone();
        crossed_mutation.mutation_ops = 5;
        assert!(registered_run(&registered, "pass", &[crossed_mutation], &[], 5).is_err());

        let mut later_failure = pass.clone();
        later_failure.call_id = Some("fail".into());
        later_failure.ok = false;
        later_failure.exit_code = Some(1);
        later_failure.check_start.as_mut().unwrap().order = 2;
        assert!(
            registered_run(&registered, "pass", &[pass.clone(), later_failure], &[], 4).is_err()
        );

        let mut pending = PendingCommand {
            bound_effect: None,
            label: pass.label.clone(),
            argv: None,
            shell: None,
            cwd: None,
            task_id: Some("background".into()),
            call_id: Some("pending".into()),
            started_mutation_ops: Some(4),
            outcome_unknown: false,
            check_start: pass.check_start.clone(),
        };
        pending.check_start.as_mut().unwrap().order = 2;
        assert!(
            registered_run(
                &registered,
                "pass",
                std::slice::from_ref(&pass),
                &[pending],
                4
            )
            .is_err()
        );

        let new_revision = leveler_coding_workflow::RequirementVerification {
            registered_by: "amended-scope".into(),
            ..registered
        };
        assert!(registered_run(&new_revision, "pass", &[pass], &[], 4).is_err());
    }

    fn run_id(
        label: &str,
        ok: bool,
        step: u32,
        mutation_ops: u64,
        call_id: &str,
    ) -> VerificationRun {
        VerificationRun {
            call_id: Some(call_id.to_string()),
            ..run(label, ok, step, mutation_ops)
        }
    }

    #[test]
    fn a_citation_shadowed_by_a_later_compound_pass_names_the_real_record() {
        // T10: `gofmt -l cmd pkg/yqlib` failed on its own at step 8, then ran
        // inside a compound line that passed at step 54. "last run failed"
        // pointed the model back at step 8 and invited a rerun that could not
        // change the outcome.
        let runs = vec![
            run("gofmt -l cmd pkg/yqlib", false, 8, 1),
            run(
                "gofmt -l cmd pkg/yqlib; echo gofmt-done vet-ok",
                true,
                54,
                2,
            ),
        ];
        match decide(
            &VerificationClaim::Passed(vec!["gofmt -l cmd pkg/yqlib".into()]),
            &runs,
            &[],
            2,
            true,
        ) {
            VerificationDecision::Refuse(message) => {
                assert!(
                    message.contains("appears inside the later command"),
                    "{message}"
                );
                assert!(message.contains("(step 54)"), "{message}");
                assert!(!message.contains("its last run failed"), "{message}");
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn a_failed_later_compound_line_does_not_hide_the_failure() {
        // The same citation, but the later compound line failed too. No stale
        // step exists, so the plain failure is the honest answer.
        let runs = vec![
            run("gofmt -l cmd pkg/yqlib", false, 8, 1),
            run(
                "gofmt -l cmd pkg/yqlib; echo gofmt-done vet-ok",
                false,
                54,
                2,
            ),
        ];
        match decide(
            &VerificationClaim::Passed(vec!["gofmt -l cmd pkg/yqlib".into()]),
            &runs,
            &[],
            2,
            true,
        ) {
            VerificationDecision::Refuse(message) => {
                assert!(
                    !message.contains("appears inside the later command"),
                    "{message}"
                )
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn a_cited_command_that_ran_and_passed_after_the_change_is_accepted() {
        let runs = vec![run("go test ./...", true, 4, 2)];
        assert_eq!(
            decide(
                &VerificationClaim::Passed(vec!["go test ./...".into()]),
                &runs,
                &[],
                2,
                true
            ),
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Verified),
                warnings: Vec::new(),
            }
        );
    }

    #[test]
    fn a_citation_that_never_ran_is_refused() {
        let runs = vec![run("go build ./...", true, 4, 2)];
        let decision = decide(
            &VerificationClaim::Passed(vec!["go test ./...".into()]),
            &runs,
            &[],
            2,
            true,
        );
        match decision {
            VerificationDecision::Refuse(message) => {
                assert!(message.contains("never ran"), "{message}")
            }
            other => panic!("expected refusal, got {other:?}"),
        }
    }

    /// A refusal that names no recorded command sends the model back through
    /// the whole verification sequence to discover an exact string. Name the
    /// commands the runtime actually recorded, so the model can cite one and
    /// keep the evidence check exact.
    #[test]
    fn a_missed_citation_refusal_names_a_command_the_runtime_actually_ran() {
        let runs = vec![
            run("go build ./...", true, 4, 2),
            run("go test -count=1 ./...", true, 6, 2),
        ];
        let decision = decide(
            &VerificationClaim::Passed(vec!["go test ./...".into()]),
            &runs,
            &[],
            2,
            true,
        );
        match decision {
            VerificationDecision::Refuse(message) => {
                assert!(message.contains("never ran"), "{message}");
                assert!(
                    message.contains("go test -count=1 ./..."),
                    "the refusal must name a recorded command: {message}"
                );
                assert!(
                    message.contains("in full") && message.contains("own command"),
                    "the refusal must say how to correct the citation: {message}"
                );
            }
            other => panic!("expected refusal, got {other:?}"),
        }
    }

    #[test]
    fn a_full_record_with_a_trailing_result_note_is_that_execution() {
        let command = "ssh -o BatchMode=yes fixture 'psql -tAc SELECT'";
        let runs = [run_id(command, true, 4, 2, "probe")];
        for cited in [
            format!("{command} → 0|0|15|1"),
            format!("{command} -> 0|0|15|1"),
            format!("{command} — exit 0"),
            format!("{command} – exit 0"),
            format!("{command} (0|0|15|1)"),
            "call_id:probe".to_string(),
        ] {
            assert_eq!(
                decide(
                    &VerificationClaim::Passed(vec![cited.clone()]),
                    &runs,
                    &[],
                    2,
                    true,
                ),
                VerificationDecision::Accept {
                    status: Some(VerificationStatus::Verified),
                    warnings: Vec::new(),
                },
                "{cited}"
            );
        }
    }

    #[test]
    fn an_abbreviated_command_is_still_refused() {
        let command = "ssh -o BatchMode=yes fixture 'psql -tAc SELECT'";
        let runs = [run(command, true, 4, 2)];
        let decision = decide(
            &VerificationClaim::Passed(vec!["ssh fixture 'psql'".into()]),
            &runs,
            &[],
            2,
            true,
        );
        let VerificationDecision::Refuse(message) = decision else {
            panic!("an abbreviation is not the recorded command");
        };
        assert!(
            message.contains("never ran") || message.contains("command does not match"),
            "{message}"
        );
        assert!(message.contains("without rerunning"), "{message}");
    }

    #[test]
    fn extra_text_that_is_not_a_result_note_does_not_match() {
        let command = "git status";
        let runs = [run(command, true, 4, 0)];
        let decision = decide(
            &VerificationClaim::Passed(vec!["git status --short".into()]),
            &runs,
            &[],
            0,
            false,
        );
        let VerificationDecision::Refuse(message) = decision else {
            panic!("a different command must not match");
        };
        assert!(message.contains("command does not match"), "{message}");
    }

    #[test]
    fn a_call_id_names_one_execution_of_a_repeated_command() {
        let runs = [
            run_id("cargo test --lib", false, 2, 1, "old"),
            run_id("cargo test --lib", true, 5, 3, "new"),
        ];
        assert_eq!(
            decide(
                &VerificationClaim::Passed(vec!["call_id:new".into()]),
                &runs,
                &[],
                3,
                true,
            ),
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Verified),
                warnings: Vec::new(),
            }
        );
        let failed = decide(
            &VerificationClaim::Passed(vec!["call_id:old".into()]),
            &runs,
            &[],
            3,
            true,
        );
        let VerificationDecision::Refuse(message) = failed else {
            panic!("the failed instance is not redeemed by a later one");
        };
        assert!(message.contains("command failed"), "{message}");
        assert_eq!(
            decide(
                &VerificationClaim::Passed(vec!["cargo test --lib".into()]),
                &runs,
                &[],
                3,
                true,
            ),
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Verified),
                warnings: Vec::new(),
            },
            "text citation still names the latest matching run"
        );
    }

    #[test]
    fn a_call_id_from_another_task_does_not_exist_here() {
        let runs = [run_id("cargo test --lib", true, 2, 1, "ours")];
        let decision = decide(
            &VerificationClaim::Passed(vec!["call_id:theirs".into()]),
            &runs,
            &[],
            1,
            true,
        );
        let VerificationDecision::Refuse(message) = decision else {
            panic!("another task's call id is not this task's evidence");
        };
        assert!(message.contains("citation does not exist"), "{message}");
        assert!(!message.contains("never ran"), "{message}");
    }

    #[test]
    fn a_malformed_call_id_is_a_format_error() {
        let runs = [run_id("cargo test --lib", true, 2, 1, "ours")];
        // An appended result note is presentation and states the same
        // execution, so it resolves. An unrelated trailing word is not a note
        // and stays a format error.
        for cited in [
            "call_id:ours（21 passed）",
            "call_id:ours(exit 0)",
            "call_id:ours -> exit 0",
            "call_id:ours=>21 passed",
        ] {
            let decision = decide(
                &VerificationClaim::Passed(vec![cited.into()]),
                &runs,
                &[],
                1,
                false,
            );
            assert!(
                matches!(
                    decision,
                    VerificationDecision::Accept {
                        status: Some(VerificationStatus::Verified),
                        ..
                    }
                ),
                "{cited} names the recorded execution: {decision:?}"
            );
        }
        for cited in ["call_id:", "call_id:ours extra"] {
            let decision = decide(
                &VerificationClaim::Passed(vec![cited.into()]),
                &runs,
                &[],
                1,
                false,
            );
            let VerificationDecision::Refuse(message) = decision else {
                panic!("{cited} must be a format error");
            };
            assert!(message.contains("citation format is invalid"), "{message}");
        }
    }

    /// A real session cited a recorded call by its bare id with a result note
    /// (`call_abc(2 failed before the fix)`). The id exists; the citation is
    /// missing the `call_id:` form. Answering "does not exist" named the wrong
    /// fact and hid the one-line fix.
    #[test]
    fn a_bare_recorded_call_id_names_the_call_id_form() {
        let runs = [run_id(
            "cargo test --lib",
            true,
            2,
            1,
            "call_a2ecb2579cf542ef9f5c65",
        )];
        let cited = "call_a2ecb2579cf542ef9f5c65(跑红:2 个新/改用例因目标行为缺失失败)";
        let decision = decide(
            &VerificationClaim::Passed(vec![cited.into()]),
            &runs,
            &[],
            1,
            false,
        );
        let VerificationDecision::Refuse(message) = decision else {
            panic!("a bare call id must be refused");
        };
        assert!(message.contains("call_id:<id>"), "{message}");
        assert!(
            message.contains("call_id:call_a2ecb2579cf542ef9f5c65"),
            "{message}"
        );
        assert!(!message.contains("never ran"), "{message}");
    }

    /// A passing call id stays a record of THAT execution, but an older pass
    /// is not the command's current state: a later run of the same command
    /// failed, and citing the older id would hide it. This is a mechanical
    /// comparison of two recorded executions, not a reading of either name.
    #[test]
    fn an_older_pass_is_not_current_when_the_same_command_later_failed() {
        let runs = [
            run_id("make check", true, 3, 4, "pass"),
            run_id("make check", false, 9, 4, "fail"),
        ];
        match decide(
            &VerificationClaim::Passed(vec!["call_id:pass".into()]),
            &runs,
            &[],
            4,
            true,
        ) {
            VerificationDecision::Refuse(message) => {
                assert!(message.contains("ran again"), "{message}");
                assert!(message.contains("step 9"), "{message}");
            }
            other => panic!("a later failure makes the older pass stale: {other:?}"),
        }
    }

    #[test]
    fn a_stale_call_id_is_expired_even_though_the_run_exists() {
        let runs = [run_id("cargo test --lib", true, 2, 1, "probe")];
        let decision = decide(
            &VerificationClaim::Passed(vec!["call_id:probe".into()]),
            &runs,
            &[],
            4,
            true,
        );
        let VerificationDecision::Refuse(message) = decision else {
            panic!("a pass from before the file change is expired");
        };
        assert!(message.contains("verification expired"), "{message}");
        // The refusal names the mechanical facts: which version the run judged
        // and how far the workspace moved since. It does not invent changed
        // paths the ledger cannot attribute to this version.
        assert!(
            message.contains("passed at workspace version 1"),
            "{message}"
        );
        assert!(message.contains("now at version 4"), "{message}");
        assert!(message.contains("3 later changes"), "{message}");
        // A stale citation must not order a one-shot action to run again.
        assert!(message.contains("do not repeat it"), "{message}");
        assert!(message.contains("effect"), "{message}");
        assert!(
            message.contains("same requirement id and target"),
            "the stale-citation refusal names the actionable in-place correction: {message}"
        );
        assert!(message.contains("report blocked"), "{message}");
        assert!(!message.contains(".rs"), "no invented path: {message}");
    }

    #[test]
    fn a_failed_command_citation_names_the_failure() {
        let runs = [run("cargo test --lib", false, 2, 1)];
        let decision = decide(
            &VerificationClaim::Passed(vec!["cargo test --lib".into()]),
            &runs,
            &[],
            1,
            true,
        );
        let VerificationDecision::Refuse(message) = decision else {
            panic!("a failed command is not a pass");
        };
        assert!(message.contains("command failed"), "{message}");
    }

    #[test]
    fn an_arrow_argument_stays_part_of_the_executed_command() {
        let command = "printf %s 'alpha → beta'";
        let runs = [run(command, true, 4, 0)];
        assert_eq!(
            decide(
                &VerificationClaim::Passed(vec![command.into()]),
                &runs,
                &[],
                0,
                false,
            ),
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Verified),
                warnings: Vec::new(),
            }
        );
        assert!(matches!(
            decide(
                &VerificationClaim::Passed(vec!["printf %s 'alpha → gamma'".into()]),
                &runs,
                &[],
                0,
                false,
            ),
            VerificationDecision::Refuse(_)
        ));
    }

    /// The T6 shape: the model cites one segment of a compound shell command.
    /// The runtime recorded the whole script, and the separator is glued to
    /// the last argument, so the segment is not an execution record. The
    /// refusal must name that full command and the correction, and must not
    /// pretend the script never ran.
    /// The real DevOrder refusal said "it never ran in this task" about
    /// `make up`, which HAD started as background task `bg-1` and was still
    /// running. The missing fact was its result, not its existence; naming that
    /// (and the task to wait on) is what makes the refusal actionable.
    fn pending_start(label: &str, task_id: &str, call_id: &str) -> PendingCommand {
        PendingCommand {
            bound_effect: None,
            label: label.to_string(),
            argv: None,
            shell: None,
            cwd: None,
            task_id: Some(task_id.to_string()),
            call_id: Some(call_id.to_string()),
            started_mutation_ops: Some(0),
            outcome_unknown: false,
            check_start: None,
        }
    }

    fn background_fact(
        task_id: &str,
        call_id: &str,
        label: &str,
        ok: bool,
        evidence: bool,
    ) -> BackgroundResultFact {
        BackgroundResultFact {
            task_id: task_id.to_string(),
            start_call_id: Some(call_id.to_string()),
            label: Some(label.to_string()),
            argv: None,
            ok,
            exit_code: Some(if ok { 0 } else { 1 }),
            evidence,
        }
    }

    #[test]
    fn one_background_execution_registers_once_across_notice_and_poll() {
        let mut runs = Vec::new();
        let mut pending = vec![pending_start("go test ./... -count=1", "task-a", "call-a")];
        let mut recorded = HashSet::new();
        let fact = || background_fact("task-a", "call-a", "go test ./... -count=1", true, true);

        assert!(record_background_result(
            &mut runs,
            &mut pending,
            &mut recorded,
            fact(),
            4,
            7,
            None
        ));
        // The second observation is the same execution, even when it arrives
        // through the other route (auto-delivery then `wait_task`, or the
        // reverse). It must not add a run.
        assert!(!record_background_result(
            &mut runs,
            &mut pending,
            &mut recorded,
            fact(),
            5,
            7,
            None
        ));
        assert_eq!(runs.len(), 1);
        assert!(pending.is_empty(), "a terminal result retires its start");
        assert_eq!(runs[0].call_id.as_deref(), Some("call-a"));
        assert_eq!(runs[0].model_step, 4, "the first observation owns the step");
    }

    #[test]
    fn two_real_executions_of_one_command_keep_two_records() {
        let mut runs = Vec::new();
        let mut pending = Vec::new();
        let mut recorded = HashSet::new();
        let label = "go test ./...";

        assert!(record_background_result(
            &mut runs,
            &mut pending,
            &mut recorded,
            background_fact("task-a", "call-a", label, true, true),
            4,
            7,
            None
        ));
        assert!(record_background_result(
            &mut runs,
            &mut pending,
            &mut recorded,
            background_fact("task-b", "call-b", label, true, true),
            9,
            7,
            None
        ));
        assert_eq!(
            runs.len(),
            2,
            "command text plus exit status is not identity"
        );
        assert_eq!(
            runs.iter()
                .map(|run| run.call_id.as_deref().unwrap())
                .collect::<Vec<_>>(),
            vec!["call-a", "call-b"]
        );
    }

    #[test]
    fn a_failed_background_result_is_recorded_as_failed_evidence() {
        let mut runs = Vec::new();
        let mut pending = vec![pending_start("cargo test", "task-a", "call-a")];
        let mut recorded = HashSet::new();

        assert!(record_background_result(
            &mut runs,
            &mut pending,
            &mut recorded,
            background_fact("task-a", "call-a", "cargo test", false, true),
            6,
            3,
            None
        ));
        assert_eq!(runs.len(), 1);
        assert!(!runs[0].ok);
        assert_eq!(runs[0].exit_code, Some(1));
        assert!(pending.is_empty());
    }

    #[test]
    fn a_cancelled_background_task_is_not_pass_or_failure_evidence() {
        let mut runs = Vec::new();
        let mut pending = vec![pending_start("npm run dev", "task-a", "call-a")];
        let mut recorded = HashSet::new();

        assert!(!record_background_result(
            &mut runs,
            &mut pending,
            &mut recorded,
            background_fact("task-a", "call-a", "npm run dev", false, false),
            6,
            3,
            None
        ));
        assert!(runs.is_empty(), "a cancel has no command result to cite");
        assert!(
            pending.is_empty(),
            "the cancelled task will produce no later result"
        );
        assert!(recorded.contains("task-a"));
    }

    #[test]
    fn a_run_rebuilt_from_the_log_is_not_registered_twice() {
        let mut runs = vec![run_id("go test ./...", true, 2, 1, "call-a")];
        let mut pending = vec![pending_start("go test ./...", "task-a", "call-a")];
        let mut recorded = HashSet::new();

        assert!(!record_background_result(
            &mut runs,
            &mut pending,
            &mut recorded,
            background_fact("task-a", "call-a", "go test ./...", true, true),
            8,
            4,
            None
        ));
        assert_eq!(runs.len(), 1);
        assert!(pending.is_empty());
    }

    #[test]
    fn a_rebuilt_run_is_credited_with_its_own_unknown_settlement() {
        // Window 1 launched the command and stopped; window 2 rebuilt its run
        // from the durable log, whose exit row carries no change set. The
        // terminal therefore contributes one unknown mutation of its own
        // (current version 1). The rebuilt record and the live registration
        // describe the same execution: the settlement belongs to it, so the
        // run closes at version 1 instead of being refused as expired.
        let mut runs = vec![run_id("go test ./...", true, 2, 0, "call-a")];
        let mut pending = Vec::new();
        let mut recorded = HashSet::new();

        assert!(!record_background_result(
            &mut runs,
            &mut pending,
            &mut recorded,
            background_fact("task-a", "call-a", "go test ./...", true, true),
            8,
            1,
            Some(1)
        ));
        assert_eq!(runs.len(), 1, "the same execution is not registered twice");
        assert_eq!(runs[0].mutation_ops, 1);
        // The settlement is the execution's own one operation: the durable
        // window (launch and finish both at 0) is not rewritten by it.
        assert_eq!(execution_window(&runs[0]), Some((0, 0)));
        assert_eq!(
            version_applicability(&runs[0], 1),
            VersionApplicability::Current
        );
    }

    #[test]
    fn a_late_reobservation_does_not_recredit_a_rebuilt_run() {
        // The settlement was established at version 1; another real change
        // then moved the tree to version 2. Re-reading the same terminal is
        // the same settlement, not a fresh observation: the run stays at its
        // own version and the later change still expires it.
        let mut runs = vec![run_id("go test ./...", true, 2, 0, "call-a")];
        let mut pending = Vec::new();
        let mut recorded = HashSet::new();

        assert!(!record_background_result(
            &mut runs,
            &mut pending,
            &mut recorded,
            background_fact("task-a", "call-a", "go test ./...", true, true),
            8,
            2,
            Some(1)
        ));
        assert_eq!(runs[0].mutation_ops, 1);
        assert_eq!(execution_window(&runs[0]), Some((0, 0)));
        assert_eq!(
            version_applicability(&runs[0], 2),
            VersionApplicability::Stale
        );
    }

    #[test]
    fn a_settlement_does_not_hide_a_change_that_happened_during_the_run() {
        // The launch version is 0 and the durable terminal observed version
        // 1: the tree changed while the command ran. Its own unknown
        // settlement (version 2) contributes only its one operation; the
        // execution window still spans the concurrent change.
        let mut run = run_id("go test ./...", true, 2, 1, "call-a");
        run.started_mutation_ops = Some(0);
        run.finished_mutation_ops = Some(1);
        let mut runs = vec![run];
        let mut pending = Vec::new();
        let mut recorded = HashSet::new();

        assert!(!record_background_result(
            &mut runs,
            &mut pending,
            &mut recorded,
            background_fact("task-a", "call-a", "go test ./...", true, true),
            8,
            2,
            Some(2)
        ));
        assert_eq!(runs[0].mutation_ops, 2);
        assert_eq!(execution_window(&runs[0]), Some((0, 1)));
        assert_eq!(
            version_applicability(&runs[0], 2),
            VersionApplicability::ChangedDuringRun {
                started: 0,
                finished: 1
            }
        );
    }

    #[test]
    fn a_live_settlement_closes_at_the_launch_version() {
        // The live registration has the launch version but no later sample of
        // its own: the settlement is its one operation, so the window stays
        // closed at the launch version and the credited version is launch + 1.
        let mut runs = Vec::new();
        let mut pending = vec![pending_start("go test ./...", "task-a", "call-a")];
        let mut recorded = HashSet::new();

        assert!(record_background_result(
            &mut runs,
            &mut pending,
            &mut recorded,
            background_fact("task-a", "call-a", "go test ./...", true, true),
            8,
            1,
            Some(1)
        ));
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].mutation_ops, 1);
        assert_eq!(execution_window(&runs[0]), Some((0, 0)));
        assert_eq!(
            version_applicability(&runs[0], 1),
            VersionApplicability::Current
        );
    }

    #[test]
    fn a_settlement_without_a_start_version_invents_no_window() {
        // A legacy/edge record has neither a pending start nor a durable
        // launch version. The settlement still advances the ledger, but the
        // run cannot claim a window it never observed: the verdict is
        // UnknownStart, never a fabricated consistency.
        let mut runs = Vec::new();
        let mut pending = Vec::new();
        let mut recorded = HashSet::new();

        assert!(record_background_result(
            &mut runs,
            &mut pending,
            &mut recorded,
            background_fact("task-a", "call-a", "go test ./...", true, true),
            8,
            1,
            Some(1)
        ));
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].mutation_ops, 1);
        assert_eq!(execution_window(&runs[0]), None);
        assert_eq!(
            version_applicability(&runs[0], 1),
            VersionApplicability::UnknownStart
        );
    }

    #[test]
    fn a_start_of_a_different_task_is_not_retired_by_a_result() {
        let mut runs = Vec::new();
        let mut pending = vec![
            pending_start("go test ./...", "task-a", "call-a"),
            pending_start("go test ./...", "task-b", "call-b"),
        ];
        let mut recorded = HashSet::new();

        assert!(record_background_result(
            &mut runs,
            &mut pending,
            &mut recorded,
            background_fact("task-b", "call-b", "go test ./...", true, true),
            5,
            2,
            None
        ));
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].task_id.as_deref(), Some("task-a"));
    }

    #[test]
    fn a_citation_of_a_started_command_names_the_task_to_wait_for() {
        let pending = vec![PendingCommand {
            bound_effect: None,
            label: "make up CONFIG=probe.yaml".to_string(),
            argv: None,
            shell: None,
            cwd: None,
            task_id: Some("bg-1".to_string()),
            call_id: None,
            started_mutation_ops: Some(0),
            outcome_unknown: false,
            check_start: None,
        }];
        let decision = decide(
            &VerificationClaim::Passed(vec!["make up CONFIG=probe.yaml".into()]),
            &[],
            &pending,
            0,
            false,
        );
        let VerificationDecision::Refuse(message) = decision else {
            panic!("a start is not a pass");
        };
        assert!(message.contains("only STARTED"), "{message}");
        assert!(message.contains("bg-1"), "{message}");
        assert!(
            !message.contains("never ran"),
            "the command did run; its result is what is missing: {message}"
        );
    }

    /// The same identity rule applies before a result arrives: a start whose
    /// argv has one quoted argument is still the command the model cites.
    /// Reporting "never ran" would hide that its result is what is missing.
    #[test]
    fn a_pending_start_with_a_quoted_argument_is_reported_as_unfinished() {
        let pending = vec![PendingCommand {
            bound_effect: None,
            label: "python3 -c from pricing import quote_web, quote_store".to_string(),
            argv: Some(vec![
                "python3".to_string(),
                "-c".to_string(),
                "from pricing import quote_web, quote_store".to_string(),
            ]),
            shell: None,
            cwd: None,
            task_id: Some("bg-quoted".to_string()),
            call_id: None,
            started_mutation_ops: Some(0),
            outcome_unknown: false,
            check_start: None,
        }];
        let VerificationDecision::Refuse(message) = decide(
            &VerificationClaim::Passed(vec![
                "python3 -c \"from pricing import quote_web, quote_store\"".to_string(),
            ]),
            &[],
            &pending,
            0,
            false,
        ) else {
            panic!("a start is not a pass");
        };
        assert!(message.contains("only STARTED"), "{message}");
        assert!(message.contains("bg-quoted"), "{message}");
    }

    /// The result-note form the model writes for a real background run:
    /// `go test ./... -count=1 → …`. The command itself is still the same
    /// execution record, so a pending start must be recognized through the
    /// note and reported as unfinished, not as a command that never ran.
    #[test]
    fn a_pending_start_cited_with_a_result_note_is_reported_as_unfinished() {
        let pending = vec![PendingCommand {
            bound_effect: None,
            label: "go test ./... -count=1".to_string(),
            argv: None,
            shell: None,
            cwd: None,
            task_id: Some("host-42".to_string()),
            call_id: Some("call-start".to_string()),
            started_mutation_ops: Some(0),
            outcome_unknown: false,
            check_start: None,
        }];
        let decision = decide(
            &VerificationClaim::Passed(vec![
                "go test ./... -count=1 → 全部包 ok（含 internal/npc），退出码 0".into(),
            ]),
            &[],
            &pending,
            0,
            false,
        );
        let VerificationDecision::Refuse(message) = decision else {
            panic!("a start is not a pass");
        };
        assert!(message.contains("only STARTED"), "{message}");
        assert!(message.contains("host-42"), "{message}");
        assert!(
            !message.contains("never ran"),
            "the command did run; its result is what is missing: {message}"
        );
    }

    #[test]
    fn a_compound_shell_subcommand_is_refused_and_names_the_full_command() {
        let recorded = "/bin/sh ./verify.sh; echo marker";
        let runs = vec![run(recorded, true, 9, 2)];
        let decision = decide(
            &VerificationClaim::Passed(vec!["/bin/sh ./verify.sh".into()]),
            &runs,
            &[],
            2,
            true,
        );
        match decision {
            VerificationDecision::Refuse(message) => {
                assert!(
                    message.contains(recorded),
                    "the refusal must name the recorded command: {message}"
                );
                assert!(
                    message.contains("continues") || message.contains("subcommand"),
                    "the refusal must explain the mismatch: {message}"
                );
                assert!(
                    message.contains("in full") && message.contains("own command"),
                    "the refusal must say how to correct it: {message}"
                );
                assert!(
                    !message.contains("never ran"),
                    "the compound command did run: {message}"
                );
            }
            other => panic!("expected refusal, got {other:?}"),
        }
    }

    /// Citing the recorded script itself is the correction. The gate stays
    /// exact: only the full command matches.
    #[test]
    fn citing_the_full_compound_command_is_accepted() {
        let recorded = "/bin/sh ./verify.sh; echo marker";
        let runs = vec![run(recorded, true, 9, 2)];
        assert_eq!(
            decide(
                &VerificationClaim::Passed(vec![recorded.into()]),
                &runs,
                &[],
                2,
                true
            ),
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Verified),
                warnings: Vec::new(),
            }
        );
    }

    #[test]
    fn a_cited_command_may_quote_its_argument() {
        let runs = vec![run(
            "go test -v -run TestNamesOnly|TestRenderNamesIncludesInvalid ./cmd/... ./internal/report/...",
            true,
            4,
            2,
        )];
        assert_eq!(
            decide(
                &VerificationClaim::Passed(vec![
                    "go test -v -run 'TestNamesOnly|TestRenderNamesIncludesInvalid' ./cmd/... ./internal/report/..."
                        .into()
                ]),
                &runs, &[],
                2,
                true
            ),
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Verified),
                warnings: Vec::new(),
            }
        );
    }

    /// `run_command` stores an argument with spaces as one argv element, but
    /// its display label joins every argument with a space. The label alone
    /// cannot say whether `-c "from pricing import a, b"` was one argument or
    /// several. A citation that restores the quoting names the execution the
    /// runtime recorded; it must not be refused as a command that never ran.
    #[test]
    fn a_cited_run_command_with_a_quoted_argument_resolves() {
        let mut recorded = run(
            "python3 -c from pricing import quote_web, quote_store, quote_partner",
            true,
            6,
            2,
        );
        recorded.argv = Some(vec![
            "python3".to_string(),
            "-c".to_string(),
            "from pricing import quote_web, quote_store, quote_partner".to_string(),
        ]);
        assert_eq!(
            decide(
                &VerificationClaim::Passed(vec![
                    "python3 -c \"from pricing import quote_web, quote_store, quote_partner\""
                        .to_string()
                ]),
                &[recorded],
                &[],
                2,
                true
            ),
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Verified),
                warnings: Vec::new(),
            }
        );
    }

    /// A citation may carry the observation the model drew from the run:
    /// `cmd — it printed …`. The note is presentation, and the command before
    /// it is still the recorded argv even when one argument was quoted.
    #[test]
    fn a_cited_run_command_with_a_quoted_argument_and_a_result_note_resolves() {
        let mut recorded = run(
            "python3 -c from pricing import quote_web, quote_store, quote_partner",
            true,
            9,
            2,
        );
        recorded.argv = Some(vec![
            "python3".to_string(),
            "-c".to_string(),
            "from pricing import quote_web, quote_store, quote_partner".to_string(),
        ]);
        assert_eq!(
            decide(
                &VerificationClaim::Passed(vec![
                    "python3 -c \"from pricing import quote_web, quote_store, quote_partner\" \
                     — it printed the half-up quote"
                        .to_string()
                ]),
                &[recorded],
                &[],
                2,
                true
            ),
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Verified),
                warnings: Vec::new(),
            }
        );
    }

    /// The T8 shape: the model writes the command on one line and its
    /// observation on the next. The observation is presentation, not a second
    /// command — an `(exit 0; …)` line cannot be executed as one.
    #[test]
    fn an_observation_line_is_not_a_cited_command() {
        let runs = vec![run("go test -count=1 ./...", true, 4, 2)];
        let claim = parse_claim(
            &serde_json::json!({
                "verification": {
                    "status": "passed",
                    "detail": "go test -count=1 ./...\n(exit 0; every package ok, no FAIL)"
                }
            }),
            &runs,
        )
        .expect("valid claim");
        assert_eq!(
            decide(&claim, &runs, &[], 2, true),
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Verified),
                warnings: Vec::new(),
            }
        );
    }

    #[test]
    fn a_cited_command_may_carry_a_trailing_annotation() {
        let runs = vec![run("gofmt -l .", true, 4, 2)];
        assert_eq!(
            decide(
                &VerificationClaim::Passed(vec![
                    "gofmt -l . (only pre-existing internal/config/config.go flagged; touched files clean)"
                        .into()
                ]),
                &runs, &[],
                2,
                true
            ),
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Verified),
                warnings: Vec::new(),
            }
        );
    }

    #[test]
    fn a_cited_command_may_carry_a_cjk_annotation() {
        // The annotation is presentation over the command's own record. The
        // command must still be an execution record of its own: the same
        // words inside a redirected `;` line are not one (see below).
        let runs = vec![run("make up", true, 6, 0)];
        assert_eq!(
            decide(
                &VerificationClaim::Passed(vec![
                    "make up（退出码 0，五单元启动并探活 200）".into()
                ]),
                &runs,
                &[],
                0,
                false
            ),
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Verified),
                warnings: Vec::new(),
            }
        );

        // The DevOrder session cited `make up` while the record was a
        // redirected `bash -lc …; echo …` line. A window match used to accept
        // it; the command is not that line's own record, so it is refused.
        let contained = vec![run(
            "bash -lc make up > tmp/run/up.log 2>&1; echo \"make up 退出码: $?\"",
            true,
            6,
            0,
        )];
        assert!(matches!(
            decide(
                &VerificationClaim::Passed(vec!["make up".into()]),
                &contained,
                &[],
                0,
                false
            ),
            VerificationDecision::Refuse(_)
        ));
    }

    #[test]
    fn a_quoted_argument_does_not_match_a_different_unquoted_command() {
        let runs = vec![run("grep a b file", true, 4, 2)];
        assert!(matches!(
            decide(
                &VerificationClaim::Passed(vec!["grep 'a b' file".into()]),
                &runs, &[],
                2,
                true
            ),
            VerificationDecision::Refuse(message) if message.contains("never ran")
        ));
    }

    #[test]
    fn a_citation_whose_last_run_failed_is_refused() {
        let runs = vec![run("go test ./...", false, 4, 2)];
        assert!(matches!(
            decide(
                &VerificationClaim::Passed(vec!["go test ./...".into()]),
                &runs,
                &[],
                2,
                true
            ),
            VerificationDecision::Refuse(message) if message.contains("failed")
        ));
    }

    #[test]
    fn a_citation_that_predates_the_last_change_is_refused() {
        let runs = vec![run("go test ./...", true, 4, 1)];
        assert!(matches!(
            decide(
                &VerificationClaim::Passed(vec!["go test ./...".into()]),
                &runs,
                &[],
                3,
                true
            ),
            VerificationDecision::Refuse(message) if message.contains("verification expired")
        ));
    }

    /// A command's name does not decide whether it is verification: the
    /// model's own citation does. Freshness therefore applies to every cited
    /// run, and the runtime never needs a vocabulary of command names.
    #[test]
    fn a_cited_command_that_predates_the_last_change_is_refused_whatever_its_name() {
        let runs = vec![
            run("sleep 60", true, 3, 0),
            run("od -c done.txt", true, 5, 1),
        ];
        match decide(
            &VerificationClaim::Passed(vec!["sleep 60".into()]),
            &runs,
            &[],
            1,
            true,
        ) {
            VerificationDecision::Refuse(message) => {
                assert!(message.contains("verification expired"), "{message}")
            }
            other => panic!("a cited run from before the change is stale: {other:?}"),
        }
    }

    /// A completion that changed the workspace must state HOW it was checked.
    ///
    /// Accepting an undeclared completion with an "insufficient evidence"
    /// warning was the third path that let a real GLM run settle a goal it had
    /// not verified (P16-D20): the runtime itself said the evidence was
    /// insufficient and still recorded Completed. The model can still close a
    /// goal honestly — cite an execution, or declare `not_applicable` with the
    /// reason no executable check exists — but it must make that declaration.
    #[test]
    fn changed_files_without_a_verification_declaration_are_refused() {
        match decide(&VerificationClaim::Missing, &[], &[], 0, true) {
            VerificationDecision::Refuse(message) => {
                assert!(message.contains("no `verification`"), "{message}");
                assert!(message.contains("not_applicable"), "{message}");
            }
            other => panic!("a modified workspace without a declaration must refuse: {other:?}"),
        }
        // A read-only goal owes no executable fact; no declaration is required.
        assert_eq!(
            decide(&VerificationClaim::Missing, &[], &[], 0, false),
            VerificationDecision::Accept {
                status: None,
                warnings: Vec::new(),
            }
        );
    }

    /// A real passing run the model never cites cannot silently stand in for
    /// the declaration it omitted.
    #[test]
    fn an_undeclared_pass_after_a_change_is_refused() {
        let runs = vec![run("go test ./...", true, 4, 1)];
        assert!(matches!(
            decide(&VerificationClaim::Missing, &runs, &[], 3, true),
            VerificationDecision::Refuse(message) if message.contains("no `verification`")
        ));
    }

    /// `passed` with no citation names no execution. Treating it like an
    /// omission used to accept the completion as unverified; it is now
    /// unparseable evidence and refuses.
    #[test]
    fn a_passed_claim_with_no_citation_is_refused() {
        assert!(matches!(
            decide(&VerificationClaim::Passed(Vec::new()), &[], &[], 0, true),
            VerificationDecision::Refuse(message) if message.contains("names no execution")
        ));
    }

    #[test]
    fn not_applicable_without_a_reason_is_refused() {
        assert!(matches!(
            decide(
                &VerificationClaim::NotApplicable("   ".into()),
                &[],
                &[],
                0,
                true
            ),
            VerificationDecision::Refuse(message) if message.contains("needs the reason")
        ));
    }

    /// A background test's result is collected after it exits, which can be
    /// after the model edited the tree. The exit status is real; the current
    /// version was never established.
    #[test]
    fn a_run_that_finished_after_a_change_started_mid_execution_is_refused() {
        let mut across_change = run("sh run-tests.sh", true, 3, 1);
        across_change.started_mutation_ops = Some(0);
        across_change.finished_mutation_ops = Some(1);
        let decision = decide(
            &VerificationClaim::Passed(vec!["sh run-tests.sh".into()]),
            &[across_change],
            &[],
            1,
            true,
        );
        let VerificationDecision::Refuse(message) = decision else {
            panic!("a run that straddled a change is not current evidence");
        };
        assert!(
            message.contains("workspace changed while it was running"),
            "{message}"
        );
        assert!(
            message.contains("version 0") && message.contains("version 1"),
            "{message}"
        );
    }

    /// A run rebuilt from a record written before start versions existed has
    /// a real exit status but no established start version. The runtime must
    /// not assume the version it happened to observe when it read the result.
    #[test]
    fn a_run_without_a_recorded_start_version_cannot_claim_consistency() {
        let mut legacy = run("sh run-tests.sh", true, 3, 1);
        legacy.started_mutation_ops = None;
        legacy.finished_mutation_ops = None;
        let decision = decide(
            &VerificationClaim::Passed(vec!["sh run-tests.sh".into()]),
            &[legacy],
            &[],
            1,
            true,
        );
        let VerificationDecision::Refuse(message) = decision else {
            panic!("an unknown start version is not a consistency claim");
        };
        assert!(
            message.contains("no recorded execution start version"),
            "{message}"
        );
    }

    /// The ordinary background case: started and finished on the same version
    /// the completion judges. Nothing about this contract may make a normal
    /// background verification produce a warning.
    #[test]
    fn a_background_run_on_the_current_version_is_current_evidence() {
        let mut consistent = run("sh run-tests.sh", true, 3, 1);
        consistent.started_mutation_ops = Some(1);
        consistent.finished_mutation_ops = Some(1);
        assert_eq!(
            decide(
                &VerificationClaim::Passed(vec!["sh run-tests.sh".into()]),
                &[consistent],
                &[],
                1,
                true,
            ),
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Verified),
                warnings: Vec::new(),
            }
        );
    }

    /// A run that reported its own workspace write is credited with it, and
    /// its start/finish window stays consistent: the F-07 contract holds.
    #[test]
    fn a_self_mutating_run_keeps_its_credited_freshness() {
        let mut mutating = run("cargo fmt", true, 2, 2);
        mutating.started_mutation_ops = Some(1);
        mutating.finished_mutation_ops = Some(1);
        assert_eq!(
            decide(
                &VerificationClaim::Passed(vec!["cargo fmt".into()]),
                &[mutating],
                &[],
                2,
                true,
            ),
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Verified),
                warnings: Vec::new(),
            }
        );
    }

    #[test]
    fn an_explicit_not_applicable_is_accepted_with_a_warning() {
        match decide(
            &VerificationClaim::NotApplicable("  documentation only  ".into()),
            &[],
            &[],
            0,
            true,
        ) {
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Unverified),
                warnings,
            } => {
                assert!(
                    warnings
                        .iter()
                        .any(|warning| warning.contains("documentation only")),
                    "{warnings:?}"
                )
            }
            other => panic!("expected an accepted warning, got {other:?}"),
        }
    }

    /// A read-only goal has no workspace change to verify. `not_applicable`
    /// there is a normal model-judgement completion, not an evidence boundary.
    #[test]
    fn a_read_only_not_applicable_carries_no_boundary() {
        assert_eq!(
            decide(
                &VerificationClaim::NotApplicable("read-only investigation".into()),
                &[],
                &[],
                0,
                false,
            ),
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Reported),
                warnings: Vec::new(),
            }
        );
    }

    /// A structured citation names the execution by its own identity, so the
    /// model never has to reproduce command text (or the legacy `call_id:`
    /// spelling). Both identity forms resolve through the same record.
    #[test]
    fn structured_citations_resolve_by_call_id_and_command() {
        let mut by_id = vec![run("python3 -m pytest tests/ -v", true, 5, 1)];
        by_id[0].call_id = Some("call_abc".into());
        assert_eq!(
            parse_claim(
                &serde_json::json!({
                    "verification": {
                        "status": "passed",
                        "citations": [{"call_id": "call_abc"}]
                    }
                }),
                &by_id
            ),
            Ok(VerificationClaim::Passed(vec!["call_id:call_abc".into()]))
        );
        assert_eq!(
            parse_claim(
                &serde_json::json!({
                    "verification": {
                        "status": "passed",
                        "citations": [{"command": "python3 -m pytest tests/ -v"}]
                    }
                }),
                &by_id
            ),
            Ok(VerificationClaim::Passed(vec![
                "python3 -m pytest tests/ -v".into()
            ]))
        );
    }

    /// A raw tool-call id is whatever the provider minted. The identifier-token
    /// scanner must not truncate it at a character such as `:`; the recorded id
    /// is the authority, so a structured citation resolves verbatim.
    #[test]
    fn a_structured_citation_resolves_a_raw_id_verbatim() {
        let mut by_id = vec![run("sh check.sh", true, 2, 1)];
        by_id[0].call_id = Some("call:region:7".into());
        let claim = parse_claim(
            &serde_json::json!({
                "verification": {
                    "status": "passed",
                    "citations": [{"call_id": "call:region:7"}]
                }
            }),
            &by_id,
        )
        .expect("a structured raw id is well formed");
        assert_eq!(
            decide(&claim, &by_id, &[], 1, true),
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Verified),
                warnings: Vec::new(),
            }
        );
        // The same raw id with a presentation note still names that execution.
        let claim = parse_claim(
            &serde_json::json!({
                "verification": {
                    "status": "passed",
                    "citations": [{"call_id": "call:region:7 -> exit 0"}]
                }
            }),
            &by_id,
        )
        .expect_err("a structured call_id is one raw id, not a citation sentence");
        assert!(claim.contains("tool-call id"), "{claim}");
    }

    /// The structured shape is one identity per entry. A half-formed entry is
    /// a correction the model can make, never an implicit absence of evidence.
    #[test]
    fn a_structured_citation_names_exactly_one_identity() {
        for (entry, expected) in [
            (serde_json::json!({}), "exactly one"),
            (serde_json::json!({"call_id": "  "}), "call_id"),
            (serde_json::json!({"command": "  "}), "command"),
            (serde_json::json!({"path": "src/lib.rs"}), "call_id"),
            (
                serde_json::json!({"call_id": "call_id:call_abc"}),
                "raw tool-call id",
            ),
        ] {
            let error = parse_claim(
                &serde_json::json!({
                    "verification": {"status": "passed", "citations": [entry]}
                }),
                &[],
            )
            .expect_err("an invalid citation shape must be refused");
            assert!(
                error.contains(expected),
                "refusal must name the real shape problem `{expected}`: {error}"
            );
        }
    }

    /// A model may fill both identity fields for one execution. The raw call
    /// id is the primary identity when the record holds it; otherwise the
    /// exact command is. The recorded id is never bypassed: its pass or
    /// failure is still the gate's decision.
    #[test]
    fn a_dual_identity_citation_uses_the_recorded_identity() {
        let mut recorded = vec![run("sh check.sh", true, 2, 1)];
        recorded[0].call_id = Some("call_real".into());

        let claim = parse_claim(
            &serde_json::json!({
                "verification": {
                    "status": "passed",
                    "citations": [{"call_id": "call_real", "command": "echo other"}]
                }
            }),
            &recorded,
        )
        .expect("a dual entry is well formed");
        assert_eq!(
            claim,
            VerificationClaim::Passed(vec!["call_id:call_real".into()]),
            "the recorded id is the primary identity"
        );
        assert!(matches!(
            decide(&claim, &recorded, &[], 1, true),
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Verified),
                ..
            }
        ));

        let claim = parse_claim(
            &serde_json::json!({
                "verification": {
                    "status": "passed",
                    "citations": [{"call_id": "call_missing", "command": "sh check.sh"}]
                }
            }),
            &recorded,
        )
        .expect("the exact command is the usable identity");
        assert_eq!(
            claim,
            VerificationClaim::Passed(vec!["sh check.sh".into()]),
            "an unrecorded id falls back to the exact command"
        );
        assert!(matches!(
            decide(&claim, &recorded, &[], 1, true),
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Verified),
                ..
            }
        ));

        let mut failed = recorded.clone();
        failed[0].ok = false;
        failed[0].exit_code = Some(1);
        let claim = parse_claim(
            &serde_json::json!({
                "verification": {
                    "status": "passed",
                    "citations": [{"call_id": "call_real", "command": "echo other"}]
                }
            }),
            &failed,
        )
        .expect("a dual entry is well formed");
        assert!(
            matches!(
                decide(&claim, &failed, &[], 1, true),
                VerificationDecision::Refuse(_)
            ),
            "a recorded failed id is not replaced by the redundant command"
        );
    }

    /// `not_applicable` is a statement that no execution exists. Attaching
    /// citations to it is contradictory, and silently ignoring them would hide
    /// that contradiction.
    #[test]
    fn not_applicable_cannot_carry_execution_citations() {
        let error = parse_claim(
            &serde_json::json!({
                "verification": {
                    "status": "not_applicable",
                    "detail": "documentation only",
                    "citations": [{"command": "go test ./..."}]
                }
            }),
            &[],
        )
        .expect_err("contradictory declaration must be refused");
        assert!(error.contains("citations"), "{error}");
        assert!(error.contains("not_applicable"), "{error}");
    }

    /// Models append a short result note to an id exactly as they do to a
    /// command (`call_id:<id>: pytest (11 passed)`). The id is the identity;
    /// the note cannot change which execution is cited, so refusing it spent a
    /// real round for no evidence gain. Real GLM/DeepSeek P1.6a samples hit
    /// this five times.
    #[test]
    fn a_legacy_call_id_citation_may_carry_a_result_note() {
        let runs = vec![{
            let mut run = run("python3 -m pytest tests/ -v", true, 5, 1);
            run.call_id = Some("call_abc".into());
            run
        }];
        let claim = parse_claim(
            &serde_json::json!({
                "verification": {
                    "status": "passed",
                    "detail": "call_id:call_abc: python3 -m pytest tests/ -v (11 passed)"
                }
            }),
            &runs,
        )
        .expect("the id resolves; the note is presentation");
        assert_eq!(
            claim,
            VerificationClaim::Passed(vec![
                "call_id:call_abc: python3 -m pytest tests/ -v (11 passed)".into()
            ])
        );
        assert_eq!(
            decide(&claim, &runs, &[], 1, true),
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Verified),
                warnings: Vec::new(),
            }
        );
        // The id itself still has to exist. A note never makes an unknown id
        // into evidence.
        let unknown = parse_claim(
            &serde_json::json!({
                "verification": {
                    "status": "passed",
                    "detail": "call_id:call_missing: python3 -m pytest tests/ -v"
                }
            }),
            &runs,
        )
        .expect("a well-formed claim");
        assert!(matches!(
            decide(&unknown, &runs, &[], 1, true),
            VerificationDecision::Refuse(_)
        ));
    }

    #[test]
    fn claims_parse_only_their_two_explicit_shapes() {
        assert_eq!(
            parse_claim(&serde_json::json!({}), &[]),
            Ok(VerificationClaim::Missing)
        );
        assert_eq!(
            parse_claim(
                &serde_json::json!({
                    "verification": {"status": "passed", "detail": "go test ./...\ngo vet ./..."}
                }),
                &[]
            ),
            Ok(VerificationClaim::Passed(vec![
                "go test ./...".into(),
                "go vet ./...".into()
            ]))
        );
        assert_eq!(
            parse_claim(
                &serde_json::json!({
                    "verification": {"status": "not_applicable", "detail": "docs"}
                }),
                &[]
            ),
            Ok(VerificationClaim::NotApplicable("docs".into()))
        );
        assert!(
            parse_claim(
                &serde_json::json!({
                    "verification": {"status": "maybe"}
                }),
                &[]
            )
            .is_err()
        );
        assert!(parse_claim(&serde_json::json!({"verification": {}}), &[]).is_err());
    }

    /// The command turn 19 of the recorded session ran and then cited. It is
    /// one shell command whose text spans lines inside a double-quoted
    /// `python3 -c` argument.
    const TURN_19_COMMAND: &str = r#"rm -f frontend/scripts/__audit.mjs && echo "temp removed"; cd frontend && npm run typecheck 2>&1 | tail -3; for p in "/" "/announcements" "/opportunities" "/mission/first-site/0" "/auth/login" "/cocreate"; do printf "%-28s -> " "$p"; curl -sS -m 20 -o /tmp/pg.html -w "%{http_code}" "http://127.0.0.1:3000$p"; python3 -c "
import re,sys
h=open('/tmp/pg.html',encoding='utf-8',errors='ignore').read()
t=re.sub(r'<[^>]+>',' ',h); t=re.sub(r'\s+',' ',t).strip()
print(f'  text={len(t)}')
"; done"#;

    #[test]
    fn a_recorded_multiline_command_is_one_citation_and_resolves() {
        // Splitting `detail` by lines invented citations out of the middle of
        // the quoted argument (`import re,sys`) and refused a completion whose
        // check had really run under exactly this command.
        let runs = vec![run(TURN_19_COMMAND, true, 21, 5)];
        let claim = parse_claim(
            &serde_json::json!({
                "verification": {"status": "passed", "detail": TURN_19_COMMAND}
            }),
            &runs,
        )
        .expect("a well-formed claim");
        assert_eq!(
            claim,
            VerificationClaim::Passed(vec![TURN_19_COMMAND.to_string()])
        );
        assert_eq!(
            decide(&claim, &runs, &[], 5, true),
            VerificationDecision::Accept {
                status: Some(VerificationStatus::Verified),
                warnings: Vec::new(),
            }
        );
        // Without that execution record the same text is not evidence: the
        // grouping reads the record, never the shape of the shell text.
        let unrecorded = parse_claim(
            &serde_json::json!({
                "verification": {"status": "passed", "detail": TURN_19_COMMAND}
            }),
            &[],
        )
        .expect("a well-formed claim");
        assert!(matches!(
            decide(&unrecorded, &[], &[], 5, true),
            VerificationDecision::Refuse(_)
        ));
    }

    #[test]
    fn a_recorded_multiline_command_keeps_its_failure_and_freshness() {
        // Grouping changes how the detail is read, never whether the cited
        // execution passed or is current.
        let failed = vec![run(TURN_19_COMMAND, false, 21, 5)];
        let claim = parse_claim(
            &serde_json::json!({
                "verification": {"status": "passed", "detail": TURN_19_COMMAND}
            }),
            &failed,
        )
        .expect("a well-formed claim");
        assert!(matches!(
            decide(&claim, &failed, &[], 5, true),
            VerificationDecision::Refuse(message) if message.contains("failed")
        ));
        let stale = vec![run(TURN_19_COMMAND, true, 21, 4)];
        assert!(matches!(
            decide(&claim, &stale, &[], 5, true),
            VerificationDecision::Refuse(message) if message.contains("verification expired")
        ));
    }

    #[test]
    fn a_heredoc_command_is_one_citation_but_separate_lines_stay_separate() {
        let heredoc = "cat > /tmp/check.py <<'PY'\nimport sys\nprint('ok')\nPY";
        let script = format!("{heredoc}\npython3 /tmp/check.py");
        // One recorded execution for the whole script: the heredoc body and
        // the command after it belong to that execution.
        let whole = vec![run(&script, true, 4, 0)];
        assert_eq!(
            parse_claim(
                &serde_json::json!({
                    "verification": {"status": "passed", "detail": script}
                }),
                &whole
            ),
            Ok(VerificationClaim::Passed(vec![script.clone()]))
        );
        // Two recorded executions: the same text is two citations.
        let separate = vec![
            run(heredoc, true, 3, 0),
            run("python3 /tmp/check.py", true, 4, 0),
        ];
        assert_eq!(
            parse_claim(
                &serde_json::json!({
                    "verification": {"status": "passed", "detail": script}
                }),
                &separate
            ),
            Ok(VerificationClaim::Passed(vec![
                heredoc.to_string(),
                "python3 /tmp/check.py".to_string()
            ]))
        );
        // Only the heredoc ran: the second line stays its own citation and is
        // not silently absorbed into the recorded command.
        let only_heredoc = vec![run(heredoc, true, 3, 0)];
        let claim = parse_claim(
            &serde_json::json!({
                "verification": {"status": "passed", "detail": script}
            }),
            &only_heredoc,
        )
        .expect("a well-formed claim");
        assert_eq!(
            claim,
            VerificationClaim::Passed(vec![
                heredoc.to_string(),
                "python3 /tmp/check.py".to_string()
            ])
        );
        assert!(matches!(
            decide(&claim, &only_heredoc, &[], 0, true),
            VerificationDecision::Refuse(_)
        ));
    }

    /// An earlier combined script that passed cannot hide a later failure of
    /// one command inside it. Grouping reads the longest recorded window; when
    /// that window is an older pass, the component's newer failed execution is
    /// still the command's current state.
    #[test]
    fn a_later_failure_of_a_component_is_not_hidden_by_the_older_combined_pass() {
        let combined = "make lint\nmake test";
        let runs = vec![run(combined, true, 3, 1), run("make test", false, 7, 1)];
        let claim = parse_claim(
            &serde_json::json!({
                "verification": {"status": "passed", "detail": combined}
            }),
            &runs,
        )
        .expect("a well-formed claim");
        assert_eq!(
            claim,
            VerificationClaim::Passed(vec![combined.to_string()]),
            "the two lines are one recorded execution"
        );
        let decision = decide(&claim, &runs, &[], 1, true);
        let VerificationDecision::Refuse(message) = decision else {
            panic!("a later component failure must refuse the stale combined pass: {decision:?}");
        };
        assert!(message.contains("make test"), "{message}");
        assert!(message.contains("step 7"), "{message}");
    }

    /// The same record cited by identity: `call_id` names the older combined
    /// execution, so the component check must read that execution's own text.
    #[test]
    fn a_call_id_of_a_combined_pass_cannot_hide_a_later_component_failure() {
        let combined = "make lint\nmake test";
        let runs = vec![
            run_id(combined, true, 3, 1, "combined"),
            run_id("make test", false, 7, 1, "component"),
        ];
        let claim = VerificationClaim::Passed(vec!["call_id:combined".into()]);
        let decision = decide(&claim, &runs, &[], 1, true);
        let VerificationDecision::Refuse(message) = decision else {
            panic!("the older combined id is not current evidence: {decision:?}");
        };
        assert!(message.contains("make test"), "{message}");
        assert!(message.contains("step 7"), "{message}");
    }

    #[test]
    fn an_unrecorded_line_is_its_own_citation_not_absorbed_into_the_previous_one() {
        // A line that names no recorded execution is not a continuation of a
        // recorded command just because it follows one.
        let runs = vec![run("make lint", true, 4, 0)];
        let claim = parse_claim(
            &serde_json::json!({
                "verification": {
                    "status": "passed",
                    "detail": "echo start # don't retry\nmake lint"
                }
            }),
            &runs,
        )
        .expect("a well-formed claim");
        assert_eq!(
            claim,
            VerificationClaim::Passed(vec![
                "echo start # don't retry".to_string(),
                "make lint".to_string()
            ])
        );
        assert!(matches!(
            decide(&claim, &runs, &[], 0, true),
            VerificationDecision::Refuse(message) if message.contains("never ran")
        ));
    }

    /// A registered check and the run that proves it may differ in optional
    /// execution fields (a timeout, a display reason). The fingerprint is the
    /// command identity, not the whole argument object.
    #[test]
    fn a_registered_check_matches_the_same_command_with_a_timeout() {
        let declared = serde_json::json!({
            "command": "go test ./internal/modules/api_key/... -run 'Stats' -v"
        });
        let executed = serde_json::json!({
            "command": "go test ./internal/modules/api_key/... -run 'Stats' -v",
            "timeout_seconds": 300
        });
        assert_eq!(
            command_invocation("command", &declared),
            command_invocation("command", &executed)
        );
    }

    #[test]
    fn the_unified_command_tool_has_one_execution_identity() {
        let arguments = serde_json::json!({"command": "go test ./...", "cwd": "sub"});
        let identity = command_identity("command", &arguments).expect("identity");
        assert_eq!(identity.label, "go test ./...");
        assert_eq!(identity.argv, ["go", "test", "./..."]);
        assert_eq!(identity.cwd.as_deref(), Some("sub"));
        assert!(run_matches_command(
            &identity.label,
            Some(&identity.argv),
            "go test ./..."
        ));
        // The effect binding is goal metadata, not part of what ran: adding it
        // must not move the registered-check fingerprint.
        let with_effect = serde_json::json!({
            "command": "go test ./...",
            "cwd": "sub",
            "effect_id": "R4"
        });
        assert_eq!(
            command_invocation("command", &arguments),
            command_invocation("command", &with_effect)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_standalone_effect_includes_its_own_literal_output_redirect() {
        let action = "echo RUN-742 >> audit.log";
        assert!(leveler_execution::has_single_redirected_member(
            "true && echo RUN-742 >> audit.log",
            action
        ));
        assert!(!leveler_execution::has_single_redirected_member(
            "exit 0 && echo RUN-742 >> audit.log",
            action
        ));
        assert!(!leveler_execution::has_single_redirected_member(
            "true || echo RUN-742 >> audit.log",
            action
        ));

        assert!(command_line_requires_binding(
            "echo RUN-742>>audit.log",
            action
        ));
        assert!(command_line_requires_binding(
            "echo RUN-742 >>audit.log && true",
            action
        ));
        assert!(!command_line_requires_binding(
            "echo RUN-742 '>>' audit.log",
            action
        ));

        assert!(command_line_requires_binding(
            "echo RUN-742 >> audit.log && true",
            action
        ));
        assert!(command_line_requires_binding(
            "false || echo RUN-742 >> audit.log",
            action
        ));
        assert!(!command_line_requires_binding(
            "echo RUN-742 >> another.log",
            action
        ));
        assert!(!command_line_requires_binding(
            "echo 'echo RUN-742 >> audit.log'",
            action
        ));
        assert!(command_line_proves_member(
            "echo '*' >> file",
            "echo '*' >> file"
        ));
        assert!(!command_line_proves_member(
            "echo *.txt >> file",
            "echo *.txt >> file"
        ));
        assert!(command_line_proves_member(action, action));
        assert!(command_line_proves_member(
            "printf ok > 'file name'",
            "printf ok > 'file name'"
        ));
        for line in [
            "echo RUN-742",
            "echo RUN-742 >> another.log",
            "echo RUN-742 '>>' audit.log",
            "echo RUN-742 >> audit.log && true",
            "false || echo RUN-742 >> audit.log",
            "echo RUN-742 >> audit.log &",
        ] {
            assert!(!command_line_proves_member(line, action), "{line}");
        }
        for line in [
            "false || echo ok >> file",
            "echo ok >> file &",
            "echo ok | cat >> file",
            "echo ok >> file; true",
            "echo ok >> file\ntrue",
            "NAME=value echo ok >> file",
            "echo ok >> $FILE",
            "echo ok >> $(get-path)",
            "exit 0 >> file",
        ] {
            assert!(!command_line_proves_member(line, line), "{line}");
        }
    }

    /// The pre-execution shape check uses the same structural proof the
    /// settlement ledger uses. A one-time action must be the line itself or a
    /// member of an `&&` chain; a weaker operator proves nothing.
    #[test]
    fn only_a_provable_shape_can_bind_an_effect() {
        for line in [
            "sh record-once.sh",
            "sh record-once.sh && cat effect.log",
            "echo start && sh record-once.sh && echo done",
        ] {
            assert!(
                command_line_proves_member(line, "sh record-once.sh"),
                "must bind: {line}"
            );
        }
        for line in [
            "sh record-once.sh; echo done",
            "true || sh record-once.sh",
            "sh record-once.sh | tee effect.log",
            "sh record-once.sh > effect.log",
            "sh record-once.sh &",
            "echo sh record-once.sh",
            "GOFLAGS=-mod=mod sh record-once.sh",
        ] {
            assert!(
                !command_line_proves_member(line, "sh record-once.sh"),
                "must refuse: {line}"
            );
        }
        assert!(!command_line_proves_member(
            "sh other.sh",
            "sh record-once.sh"
        ));
    }

    #[test]
    fn command_labels_are_the_commands_the_tools_ran() {
        assert_eq!(
            command_label("command", &serde_json::json!({"command": "make ci"})),
            Some("make ci".to_string())
        );
        assert_eq!(command_label("read", &serde_json::json!({})), None);
        // Retired names have no command identity; they never execute.
        assert_eq!(
            command_label(
                "run_command",
                &serde_json::json!({"program": "go", "args": ["test", "./..."]})
            ),
            None
        );
        assert_eq!(
            command_label("shell_command", &serde_json::json!({"cmd": "make ci"})),
            None
        );
    }

    /// A quoted argument keeps its boundary in the execution identity even
    /// though the display label joins argv words with spaces.
    #[test]
    fn a_quoted_argument_matches_the_argv_the_process_received() {
        let arguments = serde_json::json!({
            "command": "python3 -c \"from pricing import quote_web, quote_store, quote_partner\""
        });
        let argv = command_argv("command", &arguments).expect("argv");
        assert_eq!(
            argv,
            [
                "python3",
                "-c",
                "from pricing import quote_web, quote_store, quote_partner"
            ]
        );
        assert!(run_matches_command(
            &command_label("command", &arguments).expect("label"),
            Some(&argv),
            "python3 -c \"from pricing import quote_web, quote_store, quote_partner\""
        ));
        // The same words without quoting are three arguments, not one.
        assert!(!run_matches_command(
            "grep a b file",
            Some(&["grep".into(), "a".into(), "b".into(), "file".into()]),
            "grep 'a b' file"
        ));
    }

    #[test]
    fn a_command_identity_uses_shell_quoting() {
        let arguments = serde_json::json!({"command": "python3 -c \"from pricing import x\""});
        let argv = command_argv("command", &arguments).expect("argv");
        assert_eq!(argv, ["python3", "-c", "from pricing import x"]);
        assert!(run_matches_command(
            "python3 -c 'from pricing import x'",
            Some(&argv),
            "python3 -c \"from pricing import x\""
        ));
    }

    /// The display label is the other way the runtime names a run, and it is
    /// the text a requirement copied from the UI carries. A run whose argv
    /// joins into that label still satisfies the requirement.
    #[test]
    fn a_display_label_names_the_execution_it_renders() {
        assert!(run_matches_command(
            "sh -c exit 0",
            Some(&["sh".into(), "-c".into(), "exit 0".into()]),
            "sh -c exit 0"
        ));
    }
}
