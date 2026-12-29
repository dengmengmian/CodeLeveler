//! Mechanical completion accounting for the structured requirement set.
//!
//! The model declares requirements at `commit_task` and changes them through
//! `declare_scope`; the runtime never re-derives them from prose. This gate
//! enforces only what the declaration and the execution record can prove:
//!
//! - every active deliverable has one account, keyed by its stable id;
//! - an account declared `not_done` refuses completion;
//! - an `artifact`, `artifact_absent`, `content` or `command` requirement is
//!   checked against the current workspace or the recorded command runs;
//! - a `tests` requirement declares its exact test command in `target` and
//!   needs a passing recorded run of that exact line (or of a top-level `&&`
//!   member) after the last change; a different command or a weaker shell
//!   operator is not its record, and the newest matching execution is the
//!   command's current state. The runtime does not recognise a runner's name,
//!   and the declared command's execution record is its evidence contract;
//! - a `named` requirement is a model judgement: a delivered `done` account is
//!   recorded as `Reported`, a normal completion. A registered acceptance check
//!   makes it mechanical instead.
//! - an owed requirement with no establishable evidence refuses completion.
//!   `unverifiable` is an honest statement, but it is not success: the model
//!   must establish the fact or report blocked. A completion with unverified
//!   mandatory evidence never settles as Completed.
//!
//! The model's `done` claim never overrides a fact the runtime can observe.
//! A supplied account must name a requirement this goal recorded. A
//! `check_call_id` is checked against the execution record only where it is
//! the evidence — a registered check or a model-judgement `named`
//! requirement. Mechanical kinds are decided by their own target and the
//! runtime's record; a redundant id there is ignored rather than turning
//! bookkeeping into a refusal.

use crate::executor::goal_verification::{PendingCommand, VerificationRun, registered_run};
use leveler_coding_workflow::{
    RequirementItem, RequirementKind, VerificationRecord, VerificationRecordState,
    VerificationReport, VerificationStatus,
};

/// The floor for accounting capacity. A goal with fewer deliverables may still
/// carry this many entries; the caller raises it to the number of owed items so
/// a legitimate long task can account for every one.
pub(crate) const MIN_ACCOUNTING_ENTRIES: usize = 20;

/// The accounting capacity for a requirement set.
pub(crate) fn entry_limit(owed: usize) -> usize {
    owed.max(MIN_ACCOUNTING_ENTRIES)
}

/// How the model says one requirement stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AccountStatus {
    Done,
    NotDone,
    /// Delivered work the runtime cannot prove. Never an exemption from a fact
    /// the runtime *can* prove.
    Unverifiable,
}

/// One account from `update_goal(complete).requirements`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RequirementAccount {
    pub id: String,
    pub status: AccountStatus,
    /// The model's own account. Optional: the runtime records its own fact
    /// when the requirement's evidence is one it can observe.
    pub evidence: Option<String>,
    pub check_call_id: Option<String>,
}

/// What the runtime could observe about one artifact path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArtifactState {
    Present,
    Absent,
    /// No workspace, an absolute path outside it, or a path that escapes it.
    Unknown,
}

/// Which question an artifact requirement asks the workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArtifactCheck {
    /// The path (or a recorded file that shares its basename) must exist.
    Present,
    /// The path itself must be gone. A recorded change that shares its
    /// basename is history — the file may have been deleted since — so it is
    /// not evidence that the path is still there.
    Absent,
}

/// What the runtime could observe about a content literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LiteralState {
    /// A line of the target file holds the literal.
    Present,
    /// The target exists and no line holds the literal.
    Absent,
    /// The file could not be read (no workspace, outside it, or unreadable).
    Unknown,
}

/// Everything [`decide`] needs. Pure data so the gate is unit-testable.
pub(crate) struct ScopeFacts<'a> {
    pub requirements: &'a [RequirementItem],
    pub accounting: Option<&'a [RequirementAccount]>,
    pub runs: &'a [VerificationRun],
    /// Commands this task started and has not seen a result for. They are not
    /// evidence in either direction; naming one as satisfied is refused for
    /// the real reason (no result yet) instead of "no run".
    pub pending: &'a [PendingCommand],
    pub mutation_ops: u64,
    pub artifact: &'a dyn Fn(&str, ArtifactCheck) -> ArtifactState,
    /// Reads the workspace for a `content` requirement:
    /// `(target path, literal) -> state`.
    pub literal: &'a dyn Fn(&str, &str) -> LiteralState,
}

/// The model's evidence text, or the fact that it supplied none. The runtime's
/// own detail is authoritative when the model omits it; this text is only the
/// account shown to the user.
fn account_evidence(account: &RequirementAccount) -> &str {
    account
        .evidence
        .as_deref()
        .unwrap_or("no evidence text supplied")
}

/// The current state of one requirement's evidence, for the on-demand scope
/// projection and the incremental stale notice after a mutation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EvidenceStatus {
    /// The requirement's mechanical fact currently holds.
    Satisfied,
    /// A check passed, but the workspace changed after it. Its execution is
    /// real; it no longer establishes the current workspace.
    Stale,
    /// The newest execution failed, ran in another directory, or its order
    /// inside a compound line is unproven.
    Failed,
    /// A matching execution started and has no result yet.
    Pending,
    /// No matching execution or workspace fact exists.
    Missing,
    /// The runtime could not inspect the workspace fact.
    Unknown,
    /// Completion is the model's delivered judgement.
    ModelJudgement,
    /// The kind is not owed, so it has no completion contract.
    NotCheckable,
}

impl EvidenceStatus {
    /// The compact spelling shown to the model.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Satisfied => "satisfied",
            Self::Stale => "stale",
            Self::Failed => "failed",
            Self::Pending => "pending",
            Self::Missing => "missing",
            Self::Unknown => "unknown",
            Self::ModelJudgement => "model_judgement",
            Self::NotCheckable => "not_owed",
        }
    }
}

/// The host's current evidence view for one requirement.
pub(crate) fn evidence_status(facts: &ScopeFacts<'_>, item: &RequirementItem) -> EvidenceStatus {
    if let Some(check) = &item.verification {
        if item.kind == RequirementKind::TestsExecuted {
            return EvidenceStatus::Failed;
        }
        return registered_status(check, facts);
    }
    match item.kind {
        RequirementKind::Tests | RequirementKind::TestsExecuted | RequirementKind::Command => {
            match successful_run(facts, item) {
                RunCheck::Found(_) => EvidenceStatus::Satisfied,
                RunCheck::Stale(_) | RunCheck::Inconsistent(_) | RunCheck::UnknownVersion(_) => {
                    EvidenceStatus::Stale
                }
                RunCheck::Failed(_)
                | RunCheck::WrongDirectory(_)
                | RunCheck::UnprovenOrder(_)
                | RunCheck::Ambiguous { .. } => EvidenceStatus::Failed,
                RunCheck::Pending(_) => EvidenceStatus::Pending,
                RunCheck::Missing => EvidenceStatus::Missing,
            }
        }
        RequirementKind::Effect => match effect_execution(facts, item) {
            RunCheck::Found(_) => EvidenceStatus::Satisfied,
            RunCheck::Failed(_) | RunCheck::Ambiguous { .. } => EvidenceStatus::Failed,
            RunCheck::Pending(_) => EvidenceStatus::Pending,
            _ => EvidenceStatus::Missing,
        },
        RequirementKind::Artifact => {
            let target = item.target.as_deref().unwrap_or("");
            match (facts.artifact)(target, ArtifactCheck::Present) {
                ArtifactState::Present => EvidenceStatus::Satisfied,
                ArtifactState::Absent => EvidenceStatus::Missing,
                ArtifactState::Unknown => EvidenceStatus::Unknown,
            }
        }
        RequirementKind::ArtifactAbsent => {
            let target = item.target.as_deref().unwrap_or("");
            match (facts.artifact)(target, ArtifactCheck::Absent) {
                ArtifactState::Absent => EvidenceStatus::Satisfied,
                ArtifactState::Present => EvidenceStatus::Missing,
                ArtifactState::Unknown => EvidenceStatus::Unknown,
            }
        }
        RequirementKind::Content => {
            let target = item.target.as_deref().unwrap_or("");
            match (facts.literal)(target, &item.text) {
                LiteralState::Present => EvidenceStatus::Satisfied,
                LiteralState::Absent => EvidenceStatus::Missing,
                LiteralState::Unknown => EvidenceStatus::Unknown,
            }
        }
        RequirementKind::Named => EvidenceStatus::ModelJudgement,
        RequirementKind::Forbidden
        | RequirementKind::Baseline
        | RequirementKind::Preparation
        | RequirementKind::Constraint => EvidenceStatus::NotCheckable,
    }
}

fn registered_status(
    check: &leveler_coding_workflow::RequirementVerification,
    facts: &ScopeFacts<'_>,
) -> EvidenceStatus {
    let matches = |start: &crate::executor::goal_verification::RegisteredCheckStart| {
        start.fingerprint == check.fingerprint && start.registrations.contains(&check.registered_by)
    };
    let latest = facts
        .runs
        .iter()
        .filter_map(|run| {
            run.check_start
                .as_ref()
                .filter(|start| matches(start))
                .map(|start| (start, run))
        })
        .max_by_key(|(start, _)| start.order);
    if facts.pending.iter().any(|pending| {
        pending.check_start.as_ref().is_some_and(|start| {
            matches(start) && latest.is_none_or(|(previous, _)| start.order >= previous.order)
        })
    }) {
        return EvidenceStatus::Pending;
    }
    let Some((start, run)) = latest else {
        return EvidenceStatus::Missing;
    };
    if !run.ok || run.exit_code != Some(0) {
        return EvidenceStatus::Failed;
    }
    if start.mutation_ops != facts.mutation_ops || run.mutation_ops != facts.mutation_ops {
        return EvidenceStatus::Stale;
    }
    EvidenceStatus::Satisfied
}

/// The gate's answer for one `update_goal(complete)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ScopeDecision {
    /// Completion may proceed. `status` is `None` when nothing was owed;
    /// otherwise `Verified` when every owed requirement has a mechanical
    /// record, or `Reported` when the checks held and the rest are delivered
    /// model judgements. An owed requirement whose evidence is missing is a
    /// [`ScopeDecision::Refuse`], never an accepted `Unverified` status.
    /// `warnings` and `records` are persisted on the terminal.
    Accept {
        status: Option<VerificationStatus>,
        warnings: Vec<String>,
        records: Vec<VerificationRecord>,
    },
    /// Completion is refused; the goal stays active and the model sees exactly
    /// which requirement ids it did not account for.
    Refuse(String),
}

/// Parse the `requirements` accounting array from `update_goal`.
///
/// The entries are keyed by the stable requirement id, not by restating the
/// requirement text: identity is what makes an account unambiguous after an
/// amend or replace.
pub(crate) fn parse_accounting(
    arguments: &serde_json::Value,
    owed: usize,
) -> Result<Option<Vec<RequirementAccount>>, String> {
    let Some(value) = arguments.get("requirements") else {
        return Ok(None);
    };
    let Some(items) = value.as_array() else {
        return Err(
            "`requirements` must be an array of {id, status, evidence} objects".to_string(),
        );
    };
    let limit = entry_limit(owed);
    if items.len() > limit {
        return Err(format!(
            "`requirements` may list at most {limit} entries; account for the active \
             deliverable ids only"
        ));
    }
    let mut accounts = Vec::with_capacity(items.len());
    for item in items {
        let id = item
            .get("id")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|text| !text.is_empty() && text.chars().count() <= 64)
            .ok_or_else(|| {
                "each `requirements` entry needs the requirement `id` (for example \"R1\")"
                    .to_string()
            })?;
        let status = match item.get("status").and_then(|value| value.as_str()) {
            Some("done") => AccountStatus::Done,
            Some("not_done") => AccountStatus::NotDone,
            Some("unverifiable") => AccountStatus::Unverifiable,
            other => {
                return Err(format!(
                    "`requirements[].status` must be \"done\", \"not_done\" or \"unverifiable\" \
                     (got {})",
                    other
                        .map(|status| format!("\"{status}\""))
                        .unwrap_or_else(|| "no status".to_string())
                ));
            }
        };
        let evidence = match item.get("evidence") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(text)) => {
                let text = text.trim();
                if text.is_empty() {
                    None
                } else if text.chars().count() > 1000 {
                    return Err(
                        "each `requirements[].evidence` must be at most 1000 characters"
                            .to_string(),
                    );
                } else {
                    Some(text.to_string())
                }
            }
            Some(_) => {
                return Err(
                    "`requirements[].evidence` must be a string when it is present".to_string(),
                );
            }
        };
        accounts.push(RequirementAccount {
            id: id.to_string(),
            status,
            evidence,
            check_call_id: match item.get("check_call_id") {
                None | Some(serde_json::Value::Null) => None,
                Some(serde_json::Value::String(id))
                    if !id.is_empty()
                        && id.len() <= 256
                        && id.trim() == id
                        && !id.chars().any(char::is_whitespace) =>
                {
                    Some(id.clone())
                }
                _ => {
                    return Err(
                        "`requirements[].check_call_id` must name one tool call by its raw id \
                         (for example `call_abc`); a command or a `call_id:` citation belongs in \
                         `evidence`, not here"
                            .to_string(),
                    );
                }
            },
        });
    }
    Ok(Some(accounts))
}

/// Validate the model's accounts against the goal's recorded requirement set
/// and execution record. An account cannot create a requirement, name another
/// goal's call, or cite an execution the runtime never recorded.
pub(crate) fn validate_accounting(
    requirements: &[RequirementItem],
    accounts: &[RequirementAccount],
    runs: &[VerificationRun],
    pending: &[PendingCommand],
    resolution: &crate::executor::goal_verification::CitationResolution,
) -> Result<(), String> {
    if accounts.is_empty() {
        return Ok(());
    }
    let active: Vec<&RequirementItem> = requirements
        .iter()
        .filter(|item| item.state == leveler_coding_workflow::RequirementState::Active)
        .collect();
    if active.is_empty() {
        let ids: Vec<&str> = accounts.iter().map(|account| account.id.as_str()).collect();
        let checks: Vec<&str> = accounts
            .iter()
            .filter_map(|account| account.check_call_id.as_deref())
            .collect();
        let check_note = if checks.is_empty() {
            String::new()
        } else {
            format!(
                "; their `check_call_id` values ({}) name no execution record either",
                display_ids(&checks)
            )
        };
        return Err(format!(
            "update_goal(complete) was refused: the goal has no active deliverable \
             requirements, so `requirements` cannot be accounted as completion evidence.\n\
             - the goal recorded no requirement set; the account(s) {} name ids the runtime \
             does not hold{check_note}. A completion account cannot create requirements.\n\
             Declare the user's acceptance conditions with `declare_scope` (each anchored to the \
             user's verbatim `source_quote`), or omit `requirements` and cite real executions in \
             `verification.citations` (`{{\"call_id\":\"<id>\"}}` or \
             `{{\"command\":\"<exact command>\"}}`; the legacy `detail` form still works). The goal \
             remains active.",
            display_ids(&ids)
        ));
    }
    let active_ids: Vec<&str> = active.iter().map(|item| item.id.as_str()).collect();
    let mut refusals: Vec<String> = Vec::new();
    for account in accounts {
        if !active.iter().any(|item| item.id == account.id) {
            refusals.push(format!(
                "`{}` is not an active requirement of this goal; account only its active \
                 deliverable ids ({})",
                account.id,
                display_ids(&active_ids)
            ));
            continue;
        }
        let Some(cited) = account.check_call_id.as_deref() else {
            continue;
        };
        // A mechanical requirement's evidence is its own target and the
        // runtime's execution/workspace record; `check_mechanical` never reads
        // this id for those kinds. Validating a redundant id here refused a
        // completion the runtime could already prove, and real models then
        // spent rounds repairing bookkeeping the runtime owns. Keep the
        // anti-fabrication check only where the id can actually be the
        // evidence: a registered check or a model-judgement `named`
        // requirement. Artifact/tests/command/effect accounts are decided by
        // their own facts below.
        let id_is_evidence = active
            .iter()
            .find(|item| item.id == account.id)
            .is_some_and(|item| item.verification.is_some() || item.kind == RequirementKind::Named);
        if !id_is_evidence {
            continue;
        }
        if pending
            .iter()
            .any(|started| started.call_id.as_deref() == Some(cited))
        {
            refusals.push(format!(
                "requirement `{}` cites `{cited}`, which has only STARTED and reported no \
                 result yet; wait for its result or cite a finished execution",
                account.id
            ));
            continue;
        }
        if let Some(run) = runs
            .iter()
            .find(|run| run.call_id.as_deref() == Some(cited))
        {
            if !run.ok || run.exit_code != Some(0) {
                refusals.push(format!(
                    "requirement `{}` cites `{cited}`, but that execution failed (step {}); a \
                     failed run cannot prove a requirement",
                    account.id, run.model_step
                ));
            }
            continue;
        }
        let why = match resolution.get(cited) {
            Some(crate::executor::goal_verification::CitationMiss::OtherLineage) => format!(
                "`{cited}` belongs to another turn lineage, so it cannot vouch for this goal"
            ),
            _ => format!("no execution record in this goal has tool-call id `{cited}`"),
        };
        refusals.push(format!(
            "requirement `{}` cites `{cited}`, but {why}. Use the raw tool-call id the runtime \
             printed (for example `call_abc`), not a command or a `call_id:` citation form",
            account.id
        ));
    }
    if refusals.is_empty() {
        return Ok(());
    }
    let mut message = String::from(
        "update_goal(complete) was refused: the `requirements` account does not match this \
         goal's recorded evidence.\n",
    );
    for refusal in &refusals {
        message.push_str("- ");
        message.push_str(refusal);
        message.push('\n');
    }
    let citable = recent_call_ids(runs);
    if !citable.is_empty() {
        message.push_str(&format!(
            "Recorded tool calls that can be cited: {citable}. The runtime already holds the \
             execution; the id is only its name.\n"
        ));
    }
    message.push_str(
        "The goal remains active. Account only the ids this goal recorded, and cite executions \
         that exist, or omit `requirements` and use `verification.citations` for a goal without \
         a requirement set.",
    );
    Err(message)
}

fn display_ids(ids: &[&str]) -> String {
    let listed: Vec<String> = ids.iter().take(8).map(|id| format!("`{id}`")).collect();
    if ids.len() > listed.len() {
        format!(
            "{}, …and {} more",
            listed.join(", "),
            ids.len() - listed.len()
        )
    } else {
        listed.join(", ")
    }
}

/// The newest recorded executions the model can cite, for an actionable
/// refusal. Bounded: the model's transcript holds the full record.
fn recent_call_ids(runs: &[VerificationRun]) -> String {
    let mut seen: Vec<&str> = Vec::new();
    let mut listed: Vec<String> = Vec::new();
    for run in runs.iter().rev() {
        let Some(id) = run.call_id.as_deref() else {
            continue;
        };
        if seen.contains(&id) {
            continue;
        }
        seen.push(id);
        listed.push(format!(
            "`{id}` = `{}` (step {})",
            run.label, run.model_step
        ));
        if listed.len() >= 5 {
            break;
        }
    }
    listed.join("; ")
}

/// Decide whether the completion accounts for every active deliverable.
pub(crate) fn decide(facts: &ScopeFacts<'_>) -> ScopeDecision {
    let owed: Vec<&RequirementItem> = facts
        .requirements
        .iter()
        .filter(|item| item.is_owed())
        .collect();
    if owed.is_empty() {
        return ScopeDecision::Accept {
            status: None,
            warnings: Vec::new(),
            records: Vec::new(),
        };
    }
    let accounting = facts.accounting.unwrap_or(&[]);
    let mut refusals: Vec<String> = Vec::new();
    let warnings: Vec<String> = Vec::new();
    let mut records: Vec<VerificationRecord> = Vec::with_capacity(owed.len());

    for item in &owed {
        // Omission is the completion claim for a requirement the runtime can
        // check: the host already holds the fact, so the model is not asked to
        // restate the id, evidence text or execution id it owns. A model
        // judgement is not a host fact and still needs the model's account.
        let implicit;
        let account = match accounting.iter().find(|account| account.id == item.id) {
            Some(account) => account,
            None if matches!(item.kind, RequirementKind::Named) && item.verification.is_none() => {
                refusals.push(format!(
                    "`{}` [{}] `{}` has no account; its completion contract is model judgement, \
                     so the runtime cannot determine it. Add an entry with id `{}`: status `done` \
                     with your evidence, or `unverifiable` with the reason (the goal stays active \
                     until the requirement is established or reported blocked).",
                    item.id,
                    item.kind.label(),
                    clip(&item.text, 120),
                    item.id
                ));
                continue;
            }
            None => {
                implicit = RequirementAccount {
                    id: item.id.clone(),
                    status: AccountStatus::Done,
                    evidence: None,
                    check_call_id: None,
                };
                &implicit
            }
        };
        let duplicate = accounting
            .iter()
            .filter(|other| other.id == item.id)
            .count()
            > 1;
        if duplicate {
            refusals.push(format!(
                "requirement `{}` is accounted more than once; keep one entry per id",
                item.id
            ));
            continue;
        }
        match account.status {
            AccountStatus::NotDone => refusals.push(format!(
                "`{}` [{}] `{}` is accounted not_done ({})",
                item.id,
                item.kind.label(),
                clip(&item.text, 120),
                clip(account_evidence(account), 200)
            )),
            AccountStatus::Unverifiable => {
                if item.verification.is_some() {
                    refusals.push(format!(
                        "requirement `{}` needs its registered check to pass before completion",
                        item.id
                    ));
                } else if item.kind == RequirementKind::Effect
                    && let RunCheck::Ambiguous {
                        executions,
                        mention,
                    } = effect_execution(facts, item)
                {
                    // The model is not claiming exactly-once; it is stating the
                    // honest boundary. That is not a success: name the
                    // ambiguity so the model must establish the fact or report
                    // blocked.
                    let attempt = mention
                        .and_then(|run| run.call_id.as_deref())
                        .map(|id| format!("; command `{id}` may also have performed it"))
                        .unwrap_or_default();
                    refusals.push(format!(
                        "requirement `{}` [{}] `{}` is unverifiable ({}); exactly-once could \
                         not be established: at least {executions} matching execution(s){attempt}. \
                         Establish the one-time fact or report blocked.",
                        item.id,
                        item.kind.label(),
                        clip(&item.text, 120),
                        clip(account_evidence(account), 200)
                    ));
                } else if let Some(run) = unverifiable_execution(facts, item) {
                    // A recorded execution is a real historical fact, but the
                    // model is not claiming the current state. That boundary
                    // is not a successful settlement; the model must either
                    // re-establish the fact or report the real obstruction.
                    let execution = run
                        .call_id
                        .as_deref()
                        .map(|id| format!(" (execution `{id}`)"))
                        .unwrap_or_default();
                    refusals.push(format!(
                        "requirement `{}` [{}] `{}` is explicitly unverifiable ({}); the newest \
                         recorded execution `{}`{}{} at workspace version {} cannot establish \
                         the current workspace state. Re-run it against the current workspace \
                         and cite that execution, or report blocked if it cannot be repeated.",
                        item.id,
                        item.kind.label(),
                        clip(&item.text, 120),
                        clip(account_evidence(account), 200),
                        run.label,
                        execution,
                        exit_description(run),
                        run.mutation_ops
                    ));
                } else if let Some(refusal) = contradicted(facts, item, account) {
                    refusals.push(refusal);
                } else {
                    refusals.push(format!(
                        "requirement `{}` [{}] `{}` is explicitly unverifiable ({}); the \
                         completion cannot be recorded as done. Provide the evidence, or report \
                         blocked with the obstruction.",
                        item.id,
                        item.kind.label(),
                        clip(&item.text, 120),
                        clip(account_evidence(account), 200)
                    ));
                }
            }
            AccountStatus::Done => match check_mechanical(facts, item, account, "done") {
                Mechanical::Failed(refusal) => refusals.push(refusal),
                Mechanical::Satisfied(run) => {
                    let detail = match run {
                        Some(run) if item.kind == RequirementKind::TestsExecuted => format!(
                            "`{}` exited 0 with {} non-skipped tests passed at workspace version {}",
                            run.label,
                            run.executed_tests.expect("positive count checked"),
                            run.mutation_ops
                        ),
                        Some(run) if item.verification.is_some() => format!(
                            "the registered acceptance command reported exit 0 at workspace version {}",
                            run.mutation_ops
                        ),
                        Some(run) => format!(
                            "verified against the execution record: `{}` {} at workspace version {}",
                            run.label,
                            exit_description(run),
                            run.mutation_ops
                        ),
                        None => "verified against the current workspace".to_string(),
                    };
                    records.push(record(
                        item,
                        VerificationRecordState::Verified,
                        detail,
                        run,
                        facts.mutation_ops,
                    ));
                }
                Mechanical::Reported => {
                    let detail = "delivered on the model's account; this requirement's contract \
                                  is model judgement, so no mechanical check applies";
                    records.push(record(
                        item,
                        VerificationRecordState::Reported,
                        detail.to_string(),
                        None,
                        facts.mutation_ops,
                    ));
                }
                Mechanical::NotCheckable => {
                    refusals.push(format!(
                        "requirement `{}` [{}] `{}` has no completion contract the runtime can \
                         assess",
                        item.id,
                        item.kind.label(),
                        clip(&item.text, 120)
                    ));
                }
            },
        }
    }

    if !refusals.is_empty() {
        return ScopeDecision::Refuse(refusal_message(&refusals));
    }
    let status = if records
        .iter()
        .all(|record| record.state == VerificationRecordState::Verified)
    {
        VerificationStatus::Verified
    } else if records
        .iter()
        .any(|record| record.state == VerificationRecordState::Unverified)
    {
        VerificationStatus::Unverified
    } else {
        VerificationStatus::Reported
    };
    ScopeDecision::Accept {
        status: Some(status),
        warnings,
        records,
    }
}

/// Settle a `Reported` report against the terminal's delivery fact.
///
/// A reported requirement's contract is a delivered model judgement. The gate
/// decides it before the model writes the answer, so the terminal settlement
/// is where the delivery itself becomes observable. Without a final answer the
/// delivery did not happen: the record becomes an explicit unverified
/// boundary instead of claiming it.
pub(crate) fn settle_reported_delivery(report: &mut VerificationReport, delivered: bool) {
    if delivered {
        return;
    }
    let mut downgraded = false;
    for record in &mut report.records {
        if record.state != VerificationRecordState::Reported {
            continue;
        }
        record.state = VerificationRecordState::Unverified;
        record.detail = format!(
            "no final answer was delivered to the user, so this reported delivery is \
             unverified; {}",
            record.detail
        );
        downgraded = true;
    }
    if downgraded {
        report.status = VerificationStatus::Unverified;
    }
}

/// One requirement's place in the accepted completion. Evidence fields come
/// from the cited run when the requirement had one; otherwise the record says
/// plainly what the runtime could not check.
fn record(
    item: &RequirementItem,
    state: VerificationRecordState,
    detail: String,
    run: Option<&VerificationRun>,
    current_workspace_version: u64,
) -> VerificationRecord {
    let window = run.and_then(crate::executor::goal_verification::execution_window);
    VerificationRecord {
        requirement_id: item.id.clone(),
        requirement_text: Some(item.text.clone()),
        kind: item.kind.label().to_string(),
        state,
        detail,
        call_id: run.and_then(|run| run.call_id.clone()),
        command: run
            .filter(|_| item.verification.is_none())
            .map(|run| run.label.clone()),
        exit_code: run.and_then(|run| run.exit_code),
        workspace_version: run.map_or(current_workspace_version, |run| run.mutation_ops),
        started_workspace_version: window.map(|(started, _)| started),
        finished_workspace_version: window.map(|(_, finished)| finished),
        current_workspace_version: Some(current_workspace_version),
        model_step: run.map_or(0, |run| run.model_step),
    }
}

fn exit_description(run: &VerificationRun) -> String {
    match run.exit_code {
        Some(code) => format!("exited {code}"),
        None => "succeeded without a reported exit status".to_string(),
    }
}

/// A contradiction between the model's `unverifiable` boundary and a fact the
/// runtime can observe. Only kinds with a mechanical check can contradict.
fn contradicted(
    facts: &ScopeFacts<'_>,
    item: &RequirementItem,
    account: &RequirementAccount,
) -> Option<String> {
    match check_mechanical(facts, item, account, "unverifiable") {
        Mechanical::Failed(refusal) => Some(refusal),
        _ => None,
    }
}

enum Mechanical<'a> {
    /// The runtime observed the declared fact. The run is present when the
    /// check was an execution record.
    Satisfied(Option<&'a VerificationRun>),
    /// The requirement's completion contract is model judgement and the model
    /// accounted it as delivered.
    Reported,
    NotCheckable,
    /// The fact is observable and contradicts the account.
    Failed(String),
}

fn check_mechanical<'a>(
    facts: &ScopeFacts<'a>,
    item: &RequirementItem,
    account: &RequirementAccount,
    claim: &str,
) -> Mechanical<'a> {
    if let Some(check) = &item.verification {
        if item.kind == RequirementKind::TestsExecuted {
            return Mechanical::Failed(format!(
                "requirement `{}` [tests_executed] cannot use a registered check",
                item.id
            ));
        }
        // A cited id must be the newest matching execution. When the model
        // omits the id, the registration's own identity and the execution
        // record already determine the answer; the model does not have to
        // carry a call id the runtime minted.
        let result = match account.check_call_id.as_deref() {
            Some(id) => registered_run(check, id, facts.runs, facts.pending, facts.mutation_ops),
            None => crate::executor::goal_verification::latest_registered_run(
                check,
                facts.runs,
                facts.pending,
                facts.mutation_ops,
            ),
        };
        return match result {
            Ok(run) => Mechanical::Satisfied(Some(run)),
            Err(reason) => Mechanical::Failed(format!(
                "requirement `{}` registered check: {reason}",
                item.id
            )),
        };
    }
    match item.kind {
        RequirementKind::Artifact => {
            let Some(target) = item.target.as_deref() else {
                return Mechanical::Failed(format!(
                    "requirement `{}` [artifact] names no path; the declaration is missing `target`",
                    item.id
                ));
            };
            match (facts.artifact)(target, ArtifactCheck::Present) {
                ArtifactState::Present => Mechanical::Satisfied(None),
                ArtifactState::Absent => Mechanical::Failed(format!(
                    "`{}` [artifact] `{}` is accounted {claim}, but `{target}` does not exist in \
                     the workspace and no recorded change created it",
                    item.id,
                    clip(&item.text, 120)
                )),
                ArtifactState::Unknown => Mechanical::Failed(format!(
                    "requirement `{}` [artifact] `{}` is accounted {claim}, but the runtime could \
                     not inspect `{target}`. The goal cannot settle on an unobservable fact; \
                     make the path inspectable or report blocked.",
                    item.id,
                    clip(&item.text, 120)
                )),
            }
        }
        RequirementKind::ArtifactAbsent => {
            let Some(target) = item.target.as_deref() else {
                return Mechanical::Failed(format!(
                    "requirement `{}` [absent-artifact] names no path; the declaration is \
                     missing `target`",
                    item.id
                ));
            };
            match (facts.artifact)(target, ArtifactCheck::Absent) {
                ArtifactState::Absent => Mechanical::Satisfied(None),
                ArtifactState::Present => Mechanical::Failed(format!(
                    "`{}` [absent-artifact] `{}` is accounted deleted, but `{target}` still exists",
                    item.id,
                    clip(&item.text, 120)
                )),
                ArtifactState::Unknown => Mechanical::Failed(format!(
                    "requirement `{}` [absent-artifact] `{}` is accounted deleted, but the \
                     runtime could not inspect `{target}`. The goal cannot settle on an \
                     unobservable fact; make the path inspectable or report blocked.",
                    item.id,
                    clip(&item.text, 120)
                )),
            }
        }
        RequirementKind::Content => {
            let target = item.target.as_deref().unwrap_or("");
            match (facts.literal)(target, &item.text) {
                LiteralState::Present => Mechanical::Satisfied(None),
                LiteralState::Absent => Mechanical::Failed(format!(
                    "`{}` [content] `{}` is accounted {claim}, but no line of `{target}` equals \
                     that `text`. `content` compares the requirement's `text` to one whole file \
                     line after trimming surrounding whitespace — a final line without a \
                     trailing newline still counts, and a substring inside a longer line does \
                     not. If the record holds a description instead of the literal, amend \
                     `text` to the exact line; if the user's words describe an outcome rather \
                     than a literal, amend the kind to `named` with a registered `verification` \
                     command before any evidence exists, then run that check.",
                    item.id,
                    clip(&item.text, 120)
                )),
                LiteralState::Unknown => Mechanical::Failed(format!(
                    "requirement `{}` [content] `{}` is accounted {claim}, but the runtime could \
                     not read `{target}`. The goal cannot settle on an unobservable fact; make \
                     the file readable or report blocked.",
                    item.id,
                    clip(&item.text, 120)
                )),
            }
        }
        RequirementKind::Command => {
            let Some(target) = item.target.as_deref() else {
                return Mechanical::Failed(format!(
                    "requirement `{}` [command] names no command; the declaration is missing \
                     `target`",
                    item.id
                ));
            };
            match successful_run(facts, item) {
                RunCheck::Found(run) => Mechanical::Satisfied(Some(run)),
                RunCheck::Pending(started) => {
                    Mechanical::Failed(pending_refusal(item, target, started))
                }
                RunCheck::Stale(run) => Mechanical::Failed(format!(
                    "`{}` [command] `{target}` last passed at workspace version {}; the \
                     workspace is now at version {} (step {}). If this is a current-state \
                     check, run it against the current workspace. If the user asked for a \
                     one-time or irreversible action, do not rerun it: amend its kind to \
                     `effect` in place with the same requirement id and target, so the recorded \
                     execution is the evidence, or report blocked if its outcome cannot be \
                     established.",
                    item.id, run.mutation_ops, facts.mutation_ops, run.model_step
                )),
                RunCheck::Ambiguous { .. } => Mechanical::Failed(
                    "the execution record for this requirement is ambiguous; rerun the "
                        .to_string(),
                ),
                RunCheck::Failed(run) => Mechanical::Failed(format!(
                    "`{}` [command] `{target}` was accounted {claim}, but its last recorded run \
                     failed (step {})",
                    item.id, run.model_step
                )),
                RunCheck::Inconsistent(run) => Mechanical::Failed(version_inconsistent_message(
                    item,
                    target,
                    run,
                    facts.mutation_ops,
                )),
                RunCheck::UnknownVersion(run) => Mechanical::Failed(version_unknown_message(
                    item,
                    target,
                    run,
                    facts.mutation_ops,
                )),
                RunCheck::WrongDirectory(run) => {
                    Mechanical::Failed(wrong_directory_message(item, target, run))
                }
                RunCheck::UnprovenOrder(run) => {
                    Mechanical::Failed(unproven_order_message(item, target, run))
                }
                RunCheck::Missing => Mechanical::Failed(format!(
                    "`{}` [command] `{target}` is accounted {claim}, but no successful run after \
                     the last change matches it. Run the declared command exactly as written, or \
                     as a member of a successful top-level `&&` chain, against the current \
                     workspace; a different command or a weaker shell operator (`;`, `||`, a \
                     pipeline) is not its execution record.",
                    item.id
                )),
            }
        }
        RequirementKind::Effect => {
            let Some(target) = item.target.as_deref() else {
                return Mechanical::Failed(format!(
                    "requirement `{}` [effect] names no command; the declaration is missing \
                     `target`",
                    item.id
                ));
            };
            match effect_execution(facts, item) {
                RunCheck::Found(run) => Mechanical::Satisfied(Some(run)),
                RunCheck::Pending(started) if started.outcome_unknown => {
                    Mechanical::Failed(format!(
                        "`{}` [effect] `{target}` was interrupted by a runtime crash after it \
                         started; its outcome is unknown and it was not replayed. The runtime \
                         cannot establish that this one-time action ran exactly once, so it \
                         cannot be marked done or repeated. Report blocked naming the unknown \
                         outcome.",
                        item.id
                    ))
                }
                RunCheck::Pending(_) => Mechanical::Failed(format!(
                    "`{}` [effect] `{target}` has only STARTED and reported no result yet. \
                     Wait for it to finish before accounting for this one-time action.",
                    item.id
                )),
                RunCheck::Ambiguous {
                    executions,
                    mention,
                } => {
                    let attempt = mention
                        .and_then(|run| run.call_id.as_deref())
                        .map(|id| format!(" Command `{id}` may also have performed it."))
                        .unwrap_or_default();
                    Mechanical::Failed(format!(
                        "`{}` [effect] `{target}` was matched by at least {executions} recorded \
                         execution(s).{attempt} The runtime cannot establish that this one-time \
                         action ran exactly once, so it cannot be marked done. Report blocked \
                         naming the recorded executions; `unverifiable` alone cannot complete \
                         the goal.",
                        item.id
                    ))
                }
                RunCheck::Stale(run)
                | RunCheck::Inconsistent(run)
                | RunCheck::WrongDirectory(run)
                | RunCheck::UnknownVersion(run)
                | RunCheck::UnprovenOrder(run) => {
                    // Effect evidence is the execution fact, not the current
                    // workspace version or directory. effect_execution does not
                    // produce these variants; accepting the recorded run keeps
                    // the match honest if that changes.
                    Mechanical::Satisfied(Some(run))
                }
                RunCheck::Failed(run) => Mechanical::Failed(format!(
                    "`{}` [effect] `{target}` was accounted {claim}, but its newest recorded run \
                     failed (step {}). The one-time action is not proven.",
                    item.id, run.model_step
                )),
                RunCheck::Missing => Mechanical::Failed(format!(
                    "`{}` [effect] `{target}` is accounted {claim}, but no execution of it was \
                     recorded. Run the one-time action exactly as written (once), or report \
                     blocked if it cannot run in this environment.",
                    item.id
                )),
            }
        }
        RequirementKind::Tests | RequirementKind::TestsExecuted => {
            let kind = item.kind.label();
            // A requirement persisted before `tests` required a `target`
            // cannot be matched to a run. It is not a pass: the model must
            // amend the declaration with the exact command (or report blocked).
            let Some(target) = item.target.as_deref() else {
                return Mechanical::Failed(format!(
                    "requirement `{}` [{kind}] `{}` was recorded without a declared test \
                     command, so no recorded run can be matched to it. Amend the declaration \
                     with the exact command, or report blocked.",
                    item.id,
                    clip(&item.text, 120)
                ));
            };
            match successful_run(facts, item) {
                // The execution proof, including any required count, is
                // shared with get_goal_scope via successful_run.
                RunCheck::Found(run) => Mechanical::Satisfied(Some(run)),
                RunCheck::Pending(started) => {
                    Mechanical::Failed(pending_refusal(item, target, started))
                }
                RunCheck::Stale(run) => Mechanical::Failed(format!(
                    "`{}` [{kind}] `{target}` last passed at workspace version {}; the \
                     workspace is now at version {} (step {}). Run the declared test command \
                     against the current workspace",
                    item.id, run.mutation_ops, facts.mutation_ops, run.model_step
                )),
                RunCheck::Ambiguous { .. } => Mechanical::Failed(
                    "the execution record for this requirement is ambiguous; rerun the "
                        .to_string(),
                ),
                RunCheck::Failed(run)
                    if item.kind == RequirementKind::TestsExecuted
                        && run.ok
                        && run.exit_code == Some(0)
                        && run.executed_tests == Some(0) =>
                {
                    Mechanical::Failed(format!(
                        "`{}` [{kind}] `{target}` has zero non-skipped tests passed. Run the declared suite with real tests or report blocked.",
                        item.id
                    ))
                }
                RunCheck::Failed(run) => Mechanical::Failed(format!(
                    "`{}` [{kind}] `{target}` was accounted {claim}, but its last recorded run \
                     failed (step {})",
                    item.id, run.model_step
                )),
                RunCheck::Inconsistent(run) => Mechanical::Failed(version_inconsistent_message(
                    item,
                    target,
                    run,
                    facts.mutation_ops,
                )),
                RunCheck::UnknownVersion(run) => Mechanical::Failed(version_unknown_message(
                    item,
                    target,
                    run,
                    facts.mutation_ops,
                )),
                RunCheck::WrongDirectory(run) => {
                    Mechanical::Failed(wrong_directory_message(item, target, run))
                }
                RunCheck::UnprovenOrder(run) => {
                    Mechanical::Failed(unproven_order_message(item, target, run))
                }
                RunCheck::Missing if item.kind == RequirementKind::TestsExecuted => {
                    Mechanical::Failed(format!(
                        "`{}` [{kind}] requires a successful standalone `{target}` with a trusted positive count of non-skipped tests. Exit 0 alone is insufficient. Run the exact declared command or report blocked if the runner cannot supply this evidence.",
                        item.id
                    ))
                }
                RunCheck::Missing => Mechanical::Failed(format!(
                    "`{}` [{kind}] is accounted {claim}, but no passing run of the declared test \
                     command `{target}` was recorded after the last change. Run the declared \
                     command exactly as written, or as a member of a successful top-level `&&` \
                     chain, against the current workspace; a different command or a weaker shell \
                     operator (`;`, `||`, a pipeline) is not its execution record.",
                    item.id
                )),
            }
        }
        // A `named` deliverable's completion contract is the model's delivered
        // account. With a registered check the branch above made it mechanical.
        RequirementKind::Named => Mechanical::Reported,
        // Not owed (`RequirementItem::is_owed` filters them out), so this arm
        // is a guard rather than a reachable verdict.
        RequirementKind::Forbidden
        | RequirementKind::Baseline
        | RequirementKind::Preparation
        | RequirementKind::Constraint => Mechanical::NotCheckable,
    }
}

/// The command exited 0, but the tree changed between its start and its end.
/// The execution is real; its applicability to the current workspace is not.
fn version_inconsistent_message(
    item: &RequirementItem,
    command: &str,
    run: &VerificationRun,
    current: u64,
) -> String {
    let (started, finished) = crate::executor::goal_verification::execution_window(run)
        .expect("RunCheck::Inconsistent is only produced from a known execution window");
    let execution = run
        .call_id
        .as_deref()
        .map(|id| format!(" (execution `{id}`)"))
        .unwrap_or_default();
    format!(
        "`{}` [{}] `{command}`{execution} started at workspace version {started} but finished at \
         workspace version {finished} (current: {current}): the workspace changed while it was \
         running, so this execution cannot establish verification for the current workspace \
         version. Run the declared command again against the current workspace.",
        item.id,
        item.kind.label()
    )
}

/// The execution record predates durable start-version capture. Its exit
/// status is real; which workspace version it observed is not established.
fn version_unknown_message(
    item: &RequirementItem,
    command: &str,
    run: &VerificationRun,
    current: u64,
) -> String {
    let execution = run
        .call_id
        .as_deref()
        .map(|id| format!(" (execution `{id}`)"))
        .unwrap_or_default();
    format!(
        "`{}` [{}] `{command}`{execution} has no recorded execution start version, so the runtime \
         cannot establish which workspace version it verified (current: {current}). Run the \
         declared command again against the current workspace.",
        item.id,
        item.kind.label()
    )
}

/// The execution ran in a different directory than the requirement declares.
/// Its exit status is real, but it observed another workspace location.
fn wrong_directory_message(item: &RequirementItem, command: &str, run: &VerificationRun) -> String {
    let dir = run.cwd.as_deref().unwrap_or("(workspace root)");
    let expected = item.cwd.as_deref().unwrap_or("(workspace root)");
    format!(
        "`{}` [{}] `{command}` ran with working directory `{dir}`, not the declared `{expected}`. \
         The working directory is part of the check's execution identity; run the declared \
         command in the declared directory before marking it complete.",
        item.id,
        item.kind.label()
    )
}

/// The command is a member of a successful compound line that also changed
/// the workspace. The record cannot prove the member ran after that change.
fn unproven_order_message(item: &RequirementItem, command: &str, run: &VerificationRun) -> String {
    format!(
        "`{}` [{}] `{command}` appears inside the successful compound line `{}` (step {}), but \
         that line also changed the workspace and a later member may have run after `{command}`. \
         Run the declared command on its own against the current workspace.",
        item.id,
        item.kind.label(),
        run.label,
        run.model_step
    )
}

/// A command that has only started is not a satisfied requirement: its result
/// is unknown. Name the real missing fact and the exact action that resolves it.
///
/// A resident service never produces that result. Saying only "wait for it"
/// would describe an exit that cannot happen, so the refusal also names the
/// two honest ways to express a running service — a finite probe as this
/// requirement's command, or a `named` deliverable whose registered check is
/// that probe. This is guidance keyed on a structured fact (a started command
/// with no result), not a classification of the command's name.
fn pending_refusal(item: &RequirementItem, command: &str, started: &PendingCommand) -> String {
    let task = match started.task_id.as_deref() {
        Some(id) => format!(" as background task {id}"),
        None => String::new(),
    };
    let wait = match started.task_id.as_deref() {
        Some(id) => format!("wait_task with task_id {id}"),
        None => "wait_task for that task".to_string(),
    };
    format!(
        "`{}` [{}] `{command}` has only STARTED{task} and reported no result yet. If it will \
         exit, wait for it ({wait}) and account for it again once it exits. If it is a resident \
         service that never exits, this requirement can never be satisfied by the process \
         itself: replace its `target` with a finite probe that exits 0 when the service is \
         healthy (for example `curl -sf http://127.0.0.1:<port>/health`, or the e2e suite), or \
         make the deliverable `named` and register that finite probe as its check. \
         `wait_task(until: match)` readiness is an observation, not a terminal result.",
        item.id,
        item.kind.label()
    )
}

enum RunCheck<'a> {
    Found(&'a VerificationRun),
    /// The command started and has no result yet.
    Pending(&'a PendingCommand),
    Stale(&'a VerificationRun),
    /// The tree changed while the command was running. Its exit status is a
    /// real execution fact, but it cannot establish the current version.
    Inconsistent(&'a VerificationRun),
    /// The record has no start version, so which version it verified is
    /// unknown. The runtime must not guess.
    UnknownVersion(&'a VerificationRun),
    /// The command ran in a subdirectory, not the workspace root.
    WrongDirectory(&'a VerificationRun),
    /// The command is one member of a successful compound line that also
    /// changed the workspace; a later member may have run after it.
    UnprovenOrder(&'a VerificationRun),
    /// A one-time action has more than one matching execution, or a failed
    /// line names it at a command position without proving it ran. Exactly
    /// once cannot be established from the record.
    Ambiguous {
        executions: usize,
        mention: Option<&'a VerificationRun>,
    },
    Failed(&'a VerificationRun),
    Missing,
}

/// The execution's working directory, normalized for comparison. `None`,
/// empty, `"."` and a trailing slash all mean the workspace root, matching the
/// spelling the execution record uses. Redundant separators and `.` components
/// collapse; the identity always uses `/`, like the declaration side.
fn normalized_directory(dir: Option<&str>) -> Option<String> {
    let raw = dir?.trim();
    if raw.is_empty() {
        return None;
    }
    let path = std::path::Path::new(raw);
    if path.is_absolute() {
        return Some(raw.to_string());
    }
    let mut parts: Vec<String> = Vec::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::Normal(part) => {
                parts.push(part.to_string_lossy().into_owned());
            }
            std::path::Component::ParentDir
            | std::path::Component::RootDir
            | std::path::Component::Prefix(_) => return Some(raw.to_string()),
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn cwd_matches(required: Option<&str>, recorded: Option<&str>) -> bool {
    normalized_directory(required) == normalized_directory(recorded)
}

/// A structured test report belongs to the standalone invocation that
/// produced it. Never transfer a count to a mentioned shell segment.
fn matches_target(item: &RequirementItem, label: &str, argv: Option<&[String]>) -> bool {
    let Some(target) = item.target.as_deref() else {
        return false;
    };
    if item.kind == RequirementKind::TestsExecuted {
        return !target.is_empty() && label == target;
    }
    crate::executor::goal_verification::run_matches_command(label, argv, target)
}

/// The current state of the command the requirement names.
///
/// The newest exact execution or structurally proven member is the command's
/// current state: citing an older pass cannot hide a later failure of the same
/// command, and a later passing rerun is the repair. A different line that
/// merely contains the command is not its record. The working directory is
/// part of that identity: a run from `src-tauri` is not the same check as the
/// same command from the workspace root.
fn successful_run<'a>(facts: &ScopeFacts<'a>, item: &RequirementItem) -> RunCheck<'a> {
    let command = item.target.as_deref().unwrap_or("");
    let strict = item.kind == RequirementKind::TestsExecuted;
    let matching = |started: &PendingCommand| {
        cwd_matches(item.cwd.as_deref(), started.cwd.as_deref())
            && matches_target(item, &started.label, started.argv.as_deref())
    };
    if strict && let Some(started) = facts.pending.iter().rev().find(|started| matching(started)) {
        return RunCheck::Pending(started);
    }
    let mut wrong_directory = None;
    for run in facts.runs.iter().rev() {
        let exact = matches_target(item, &run.label, run.argv.as_deref());
        let member = if strict {
            None
        } else {
            crate::executor::goal_verification::member_proof(run, command)
        };
        if !exact && member.is_none() {
            continue;
        }
        if !cwd_matches(item.cwd.as_deref(), run.cwd.as_deref()) {
            // The command ran, but not where the requirement says it must.
            // Keep looking for a run in the declared directory; remember the
            // newest wrong-directory run to explain the refusal.
            wrong_directory.get_or_insert(run);
            continue;
        }
        let checked = classify_run(run, member, facts.mutation_ops);
        if strict && matches!(checked, RunCheck::Found(_)) {
            // Counts are host observations. Neither an exit-only receipt nor
            // model-supplied accounting can establish that any test ran.
            if run.mutation_ops != facts.mutation_ops {
                return RunCheck::Stale(run);
            }
            if run.exit_code != Some(0) || run.executed_tests == Some(0) {
                return RunCheck::Failed(run);
            }
            if run.executed_tests.is_none() {
                return RunCheck::Missing;
            }
        }
        return checked;
    }
    if let Some(run) = wrong_directory {
        return RunCheck::WrongDirectory(run);
    }
    if let Some(started) = facts.pending.iter().rev().find(|started| matching(started)) {
        return RunCheck::Pending(started);
    }
    RunCheck::Missing
}

fn classify_run(
    run: &VerificationRun,
    member: Option<crate::executor::goal_verification::MemberProof>,
    mutation_ops: u64,
) -> RunCheck<'_> {
    use crate::executor::goal_verification::VersionApplicability;
    if !run.ok {
        return RunCheck::Failed(run);
    }
    if let Some(proof) = member
        && crate::executor::goal_verification::member_may_precede_own_write(run, proof)
    {
        return RunCheck::UnprovenOrder(run);
    }
    match crate::executor::goal_verification::version_applicability(run, mutation_ops) {
        VersionApplicability::Current => RunCheck::Found(run),
        VersionApplicability::Stale => RunCheck::Stale(run),
        VersionApplicability::ChangedDuringRun { .. } => RunCheck::Inconsistent(run),
        VersionApplicability::UnknownStart => RunCheck::UnknownVersion(run),
    }
}

/// The current state of a one-time action named by an `effect` requirement.
///
/// An effect is an execution fact, not a check of the current tree. The newest
/// exact execution (or a structurally proven `&&` member) decides whether the
/// action is proven done; workspace version, directory and the action's own
/// writes do not make a successful execution stale. A still-running start is
/// not a result in either direction.
fn effect_execution<'a>(facts: &ScopeFacts<'a>, item: &RequirementItem) -> RunCheck<'a> {
    if let Some(started) = effect_pending_start(facts.pending, item) {
        return RunCheck::Pending(started);
    }
    let matching = effect_matching_runs(facts.runs, item);
    // A failed line that names the action at a command position may have run
    // it: `;`, `||`, a pipeline and a subshell say nothing about the member,
    // so a later, successful binding must not make the earlier attempt
    // disappear. This is the rq06 shape: the one-time script ran inside a
    // compound command whose overall exit was nonzero.
    let mention = item.target.as_deref().and_then(|target| {
        facts.runs.iter().rev().find(|run| {
            !matching.iter().any(|matched| std::ptr::eq(*matched, *run))
                && ((!run.ok
                    && crate::executor::goal_verification::effect_line_mentions_command(
                        &run.label, target,
                    ))
                    || crate::executor::goal_verification::may_perform_redirect(&run.label, target))
        })
    });
    if matching.len() > 1 || mention.is_some() {
        return RunCheck::Ambiguous {
            executions: matching.len(),
            mention,
        };
    }
    match matching.last() {
        Some(run) if run.ok => RunCheck::Found(run),
        Some(run) => RunCheck::Failed(run),
        None => RunCheck::Missing,
    }
}

/// Every run that is evidence for this effect requirement, oldest first.
///
/// An explicitly bound run belongs to exactly one effect requirement. An
/// unbound run keeps the historical target rule, so records written before the
/// binding existed still count. More than one entry means the action may have
/// been spent twice.
pub(crate) fn effect_matching_runs<'a>(
    runs: &'a [VerificationRun],
    item: &RequirementItem,
) -> Vec<&'a VerificationRun> {
    let Some(command) = item.target.as_deref() else {
        return Vec::new();
    };
    runs.iter()
        .filter(|run| {
            run.bound_effect
                .as_deref()
                .is_none_or(|bound| bound == item.id)
                && crate::executor::goal_verification::effect_run_matches(run, command)
        })
        .collect()
}

/// Block a retry even if a past redirect cannot establish exactly one execution.
pub(crate) fn effect_matching_run<'a>(
    runs: &'a [VerificationRun],
    item: &RequirementItem,
) -> Option<&'a VerificationRun> {
    let target = item.target.as_deref()?;
    effect_matching_runs(runs, item)
        .last()
        .copied()
        .or_else(|| {
            runs.iter().rev().find(|run| {
                crate::executor::goal_verification::may_perform_redirect(&run.label, target)
            })
        })
}

/// A still-running start of this effect requirement's command.
pub(crate) fn effect_pending_start<'a>(
    pending: &'a [PendingCommand],
    item: &RequirementItem,
) -> Option<&'a PendingCommand> {
    let command = item.target.as_deref()?;
    pending.iter().rev().find(|started| {
        crate::executor::goal_verification::run_matches_command(
            &started.label,
            started.argv.as_deref(),
            command,
        ) || crate::executor::goal_verification::effect_pending_member_proof(
            &started.label,
            command,
        )
    })
}

/// Whether the host already holds evidence for this requirement's CURRENT
/// identity.
///
/// This is the input to C1b's metadata-repair rule: an unevidenced mechanical
/// requirement may correct its kind/target/cwd through `amend`; once the host
/// has observed the identity, the same change is a contract rewrite and must
/// retire the requirement through `replace`. Deliberately coarse:
///
/// - a matching successful run counts even if a later edit made it stale — the
///   identity was observed, and re-pointing it would erase that fact;
/// - a failed run does NOT count: fixing a mistyped command after a failure is
///   exactly the metadata repair this rule exists for;
/// - a pending matching start DOES count, so the identity cannot move under a
///   live command;
/// - artifact/content evidence is the current workspace state.
pub(crate) fn requirement_has_evidence(
    item: &RequirementItem,
    runs: &[VerificationRun],
    pending: &[PendingCommand],
    artifact: &dyn Fn(&str, ArtifactCheck) -> ArtifactState,
    literal: &dyn Fn(&str, &str) -> LiteralState,
) -> bool {
    let Some(target) = item.target.as_deref() else {
        return false;
    };
    let command_evidence = |run: &VerificationRun| {
        run.ok
            && cwd_matches(item.cwd.as_deref(), run.cwd.as_deref())
            && (matches_target(item, &run.label, run.argv.as_deref())
                || (item.kind != RequirementKind::TestsExecuted
                    && crate::executor::goal_verification::member_proof(run, target).is_some()))
    };
    let start_evidence = |started: &PendingCommand| {
        cwd_matches(item.cwd.as_deref(), started.cwd.as_deref())
            && matches_target(item, &started.label, started.argv.as_deref())
    };
    match item.kind {
        RequirementKind::Command | RequirementKind::Tests | RequirementKind::TestsExecuted => {
            runs.iter().any(command_evidence) || pending.iter().any(start_evidence)
        }
        RequirementKind::Effect => {
            if pending.iter().any(|started| {
                crate::executor::goal_verification::run_matches_command(
                    &started.label,
                    started.argv.as_deref(),
                    target,
                ) || crate::executor::goal_verification::effect_pending_member_proof(
                    &started.label,
                    target,
                )
            }) {
                return true;
            }
            runs.iter().any(|run| {
                run.ok
                    && run
                        .bound_effect
                        .as_deref()
                        .is_none_or(|bound| bound == item.id)
                    && crate::executor::goal_verification::effect_run_matches(run, target)
            })
        }
        RequirementKind::Artifact => {
            artifact(target, ArtifactCheck::Present) == ArtifactState::Present
        }
        RequirementKind::ArtifactAbsent => {
            artifact(target, ArtifactCheck::Absent) == ArtifactState::Absent
        }
        RequirementKind::Content => literal(target, &item.text) == LiteralState::Present,
        RequirementKind::Named => false,
        RequirementKind::Forbidden
        | RequirementKind::Baseline
        | RequirementKind::Preparation
        | RequirementKind::Constraint => false,
    }
}

/// The newest recorded execution of a command requirement, whatever its exit
/// status or workspace version. Used only to preserve a real historical fact
/// when the model explicitly accounts the requirement as `unverifiable`.
fn observed_execution<'a>(
    facts: &ScopeFacts<'a>,
    item: &RequirementItem,
) -> Option<&'a VerificationRun> {
    let command = item.target.as_deref()?;
    facts.runs.iter().rev().find(|run| {
        cwd_matches(item.cwd.as_deref(), run.cwd.as_deref())
            && (matches_target(item, &run.label, run.argv.as_deref())
                || (item.kind != RequirementKind::TestsExecuted
                    && crate::executor::goal_verification::member_proof(run, command).is_some()))
    })
}

/// The newest recorded execution of an `effect` requirement, whatever its
/// exit status. A one-time action can also be a `&&` member whose redirect
/// would disqualify it as a current-state proof.
fn observed_effect_execution<'a>(
    facts: &ScopeFacts<'a>,
    item: &RequirementItem,
) -> Option<&'a VerificationRun> {
    let command = item.target.as_deref()?;
    facts.runs.iter().rev().find(|run| {
        run.bound_effect
            .as_deref()
            .is_none_or(|bound| bound == item.id)
            && crate::executor::goal_verification::effect_run_matches(run, command)
    })
}

fn unverifiable_execution<'a>(
    facts: &ScopeFacts<'a>,
    item: &RequirementItem,
) -> Option<&'a VerificationRun> {
    item.target.as_ref()?;
    match item.kind {
        RequirementKind::Command | RequirementKind::Tests | RequirementKind::TestsExecuted => {
            observed_execution(facts, item)
        }
        RequirementKind::Effect => observed_effect_execution(facts, item),
        _ => None,
    }
}

fn refusal_message(refusals: &[String]) -> String {
    let mut message = String::from(
        "update_goal(complete) was refused: the recorded requirement set is not fully accounted \
         for.\n",
    );
    for refusal in refusals.iter().take(8) {
        message.push_str("- ");
        message.push_str(refusal);
        message.push('\n');
    }
    if refusals.len() > 8 {
        message.push_str(&format!("- …and {} more\n", refusals.len() - 8));
    }
    message.push_str(
        "The goal remains active. Resolve each item above, then call \
         update_goal(status=\"complete\", summary=...) again. `requirements` is optional: the \
         runtime accounts mechanically checkable requirements from its own record, so add an \
         entry only for a model-judgement item, or to report a requirement `not_done` or \
         `unverifiable`. Do not narrow the user's scope to what you already did.",
    );
    message
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut clipped: String = text.chars().take(max).collect();
    clipped.push('…');
    clipped
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_coding_workflow::RequirementState;

    fn item(id: &str, kind: RequirementKind, text: &str, target: Option<&str>) -> RequirementItem {
        RequirementItem {
            id: id.to_string(),
            kind,
            text: text.to_string(),
            target: target.map(str::to_string),
            cwd: None,
            source_quote: text.to_string(),
            check: None,
            verification: None,
            state: RequirementState::Active,
            superseded_by: None,
        }
    }

    fn run(label: &str, ok: bool, mutation_ops: u64, call_id: &str) -> VerificationRun {
        VerificationRun {
            label: label.to_string(),
            argv: None,
            shell: None,
            cwd: None,
            ok,
            exit_code: Some(if ok { 0 } else { 1 }),
            executed_tests: None,
            model_step: 1,
            mutation_ops,
            started_mutation_ops: Some(mutation_ops),
            finished_mutation_ops: Some(mutation_ops),
            call_id: Some(call_id.to_string()),
            bound_effect: None,
            check_start: None,
        }
    }

    fn account(id: &str, status: AccountStatus, evidence: &str) -> RequirementAccount {
        RequirementAccount {
            id: id.to_string(),
            status,
            evidence: Some(evidence.to_string()),
            check_call_id: None,
        }
    }

    fn accept_with(
        requirements: &[RequirementItem],
        accounts: &[RequirementAccount],
        runs: &[VerificationRun],
        mutation_ops: u64,
        artifact: &dyn Fn(&str, ArtifactCheck) -> ArtifactState,
        literal: &dyn Fn(&str, &str) -> LiteralState,
    ) -> ScopeDecision {
        decide(&ScopeFacts {
            requirements,
            accounting: Some(accounts),
            runs,
            pending: &[],
            mutation_ops,
            artifact,
            literal,
        })
    }

    fn absent(_: &str, _: ArtifactCheck) -> ArtifactState {
        ArtifactState::Absent
    }

    fn accept_verified(decision: ScopeDecision) -> Vec<VerificationRecord> {
        match decision {
            ScopeDecision::Accept {
                status: Some(VerificationStatus::Verified),
                warnings,
                records,
            } => {
                assert!(warnings.is_empty(), "{warnings:?}");
                records
            }
            other => panic!("expected a verified acceptance, got {other:?}"),
        }
    }

    fn unknown_literal(_: &str, _: &str) -> LiteralState {
        LiteralState::Unknown
    }

    #[test]
    fn every_active_deliverable_needs_an_account_keyed_by_id() {
        let requirements = [
            item("R1", RequirementKind::Named, "docs", None),
            item("R2", RequirementKind::Named, "benchmark", None),
        ];
        let accounts = [account(
            "R1",
            AccountStatus::Unverifiable,
            "wrote docs/README.md",
        )];
        let decision = accept_with(&requirements, &accounts, &[], 0, &absent, &unknown_literal);
        let ScopeDecision::Refuse(message) = decision else {
            panic!("an unaccounted requirement must refuse completion");
        };
        assert!(message.contains("R2"), "{message}");
        assert!(
            !message.contains("`R1` [deliverable] `docs` has no account"),
            "{message}"
        );
        assert!(message.contains("no account"), "{message}");
    }

    /// The runtime already holds every mechanical fact. A completion no longer
    /// has to restate the requirement ids, evidence text or call ids it owns:
    /// the gate accounts those requirements from its own record.
    #[test]
    fn runtime_facts_account_mechanical_requirements_without_model_repetition() {
        let requirements = [
            item(
                "R1",
                RequirementKind::Tests,
                "the suite passes",
                Some("sh test.sh"),
            ),
            item(
                "R2",
                RequirementKind::Artifact,
                "the report",
                Some("report.md"),
            ),
        ];
        let runs = [run("sh test.sh", true, 2, "call-1")];
        let present = |_: &str, _: ArtifactCheck| ArtifactState::Present;
        let decision = decide(&ScopeFacts {
            requirements: &requirements,
            accounting: None,
            runs: &runs,
            pending: &[],
            mutation_ops: 2,
            artifact: &present,
            literal: &unknown_literal,
        });
        let records = accept_verified(decision);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].call_id.as_deref(), Some("call-1"));
        assert_eq!(records[1].state, VerificationRecordState::Verified);
    }

    /// Model judgement is not a runtime fact. Omitting its account must still
    /// refuse; the runtime never invents the model's reading.
    #[test]
    fn a_model_judgement_requirement_needs_an_explicit_account() {
        let requirements = [item(
            "R1",
            RequirementKind::Named,
            "the report reads well",
            None,
        )];
        let decision = decide(&ScopeFacts {
            requirements: &requirements,
            accounting: None,
            runs: &[],
            pending: &[],
            mutation_ops: 0,
            artifact: &absent,
            literal: &unknown_literal,
        });
        let ScopeDecision::Refuse(message) = decision else {
            panic!("a model-judgement requirement cannot be auto-accounted");
        };
        assert!(message.contains("R1"), "{message}");
        assert!(message.contains("model judgement"), "{message}");
        assert!(message.contains("no account"), "{message}");
    }

    /// `update_goal(complete).requirements` is account data for a recorded
    /// set. Supplying accounts when the goal never declared one used to be
    /// silently ignored — the exact P16-D20 shape: eight requirements with
    /// `check_call_id: "call:doc"` were dropped and the goal settled. The
    /// runtime now refuses and names the two honest paths.
    #[test]
    fn accounts_without_a_recorded_requirement_set_are_refused() {
        let accounts = [RequirementAccount {
            id: "R1".to_string(),
            status: AccountStatus::Done,
            evidence: Some("stats CLI prints exact output".to_string()),
            check_call_id: Some("call:doc".to_string()),
        }];
        let error = validate_accounting(
            &[],
            &accounts,
            &[],
            &[],
            &crate::executor::goal_verification::CitationResolution::new(),
        )
        .expect_err("accounts cannot create a requirement set");
        assert!(error.contains("no active deliverable"), "{error}");
        assert!(error.contains("declare_scope"), "{error}");
        assert!(error.contains("verification"), "{error}");
    }

    #[test]
    fn an_account_for_an_unknown_requirement_is_refused() {
        let requirements = [item(
            "R1",
            RequirementKind::Command,
            "the check passes",
            Some("sh test.sh"),
        )];
        let accounts = [account("R9", AccountStatus::Done, "it ran")];
        let error = validate_accounting(
            &requirements,
            &accounts,
            &[],
            &[],
            &crate::executor::goal_verification::CitationResolution::new(),
        )
        .expect_err("an account must name an active requirement");
        assert!(error.contains("R9"), "{error}");
        assert!(error.contains("not an active requirement"), "{error}");
    }

    /// A real passing command does not make a fabricated citation valid. The
    /// citation is a claim about an execution, and an id the record does not
    /// hold is not evidence of one.
    #[test]
    fn a_fabricated_check_call_id_is_refused() {
        let requirements = [item(
            "R1",
            RequirementKind::Named,
            "the report reads well",
            None,
        )];
        let mut with_check = account("R1", AccountStatus::Done, "it ran");
        with_check.check_call_id = Some("call:doc".to_string());
        let runs = [run("sh test.sh", true, 0, "call-real")];
        let error = validate_accounting(
            &requirements,
            &[with_check],
            &runs,
            &[],
            &crate::executor::goal_verification::CitationResolution::new(),
        )
        .expect_err("a nonexistent call id is not evidence");
        assert!(error.contains("call:doc"), "{error}");
        assert!(error.contains("no execution record"), "{error}");
    }

    /// A mechanical requirement is decided by its own target and the runtime's
    /// record. A redundant `check_call_id` on that account is not evidence in
    /// this gate, so it must not turn a provable completion into a bookkeeping
    /// refusal. Real GLM P2-A sample: every active requirement was mechanical,
    /// the model restated a fabricated id, and the goal stopped Incomplete
    /// although the runtime could check every target itself.
    #[test]
    fn a_mechanical_requirement_ignores_a_redundant_check_call_id() {
        let requirements = [item(
            "R1",
            RequirementKind::Command,
            "the check passes",
            Some("sh test.sh"),
        )];
        let mut with_check = account("R1", AccountStatus::Done, "it ran");
        with_check.check_call_id = Some("call-invented".to_string());
        let runs = [run("sh test.sh", true, 0, "call-real")];
        validate_accounting(
            &requirements,
            &[with_check.clone()],
            &runs,
            &[],
            &crate::executor::goal_verification::CitationResolution::new(),
        )
        .expect("the mechanical record is the evidence, not the redundant id");
        let decision = decide(&ScopeFacts {
            requirements: &requirements,
            accounting: Some(&[with_check]),
            runs: &runs,
            pending: &[],
            mutation_ops: 0,
            artifact: &absent,
            literal: &unknown_literal,
        });
        let ScopeDecision::Accept { records, .. } = decision else {
            panic!("the target passed; the redundant id cannot refuse it: {decision:?}");
        };
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].state, VerificationRecordState::Verified);
        assert!(records[0].detail.contains("sh test.sh"), "{records:?}");
    }

    /// Ignoring the redundant id does not lower the mechanical contract. A
    /// recorded passing call of a different command is not the requirement's
    /// evidence; its own target still has to appear in the record.
    #[test]
    fn a_redundant_check_call_id_cannot_stand_in_for_mechanical_evidence() {
        let requirements = [item(
            "R1",
            RequirementKind::Command,
            "the check passes",
            Some("sh test.sh"),
        )];
        let mut with_check = account("R1", AccountStatus::Done, "it ran");
        with_check.check_call_id = Some("call-real".to_string());
        let runs = [run("sh other.sh", true, 0, "call-real")];
        let decision = decide(&ScopeFacts {
            requirements: &requirements,
            accounting: Some(&[with_check]),
            runs: &runs,
            pending: &[],
            mutation_ops: 0,
            artifact: &absent,
            literal: &unknown_literal,
        });
        let ScopeDecision::Refuse(message) = decision else {
            panic!(
                "an unrelated passing call is not the declared command's evidence: {decision:?}"
            );
        };
        assert!(message.contains("no successful run"), "{message}");
    }

    #[test]
    fn a_real_check_call_id_is_accepted() {
        let requirements = [item(
            "R1",
            RequirementKind::Named,
            "the report reads well",
            None,
        )];
        let mut with_check = account("R1", AccountStatus::Done, "it ran");
        with_check.check_call_id = Some("call-real".to_string());
        let runs = [run("sh test.sh", true, 0, "call-real")];
        validate_accounting(
            &requirements,
            &[with_check],
            &runs,
            &[],
            &crate::executor::goal_verification::CitationResolution::new(),
        )
        .expect("a recorded call id is valid evidence attribution");
    }

    #[test]
    fn a_failed_check_call_id_is_refused() {
        let requirements = [item(
            "R1",
            RequirementKind::Named,
            "the report reads well",
            None,
        )];
        let mut with_check = account("R1", AccountStatus::Done, "it ran");
        with_check.check_call_id = Some("call-failed".to_string());
        let runs = [run("sh check.sh", false, 0, "call-failed")];
        let error = validate_accounting(
            &requirements,
            &[with_check],
            &runs,
            &[],
            &crate::executor::goal_verification::CitationResolution::new(),
        )
        .expect_err("a failed execution is not evidence");
        assert!(error.contains("failed"), "{error}");
    }

    #[test]
    fn a_check_call_id_from_another_lineage_is_refused() {
        use crate::executor::goal_verification::{CitationMiss, CitationResolution};
        let requirements = [item(
            "R1",
            RequirementKind::Named,
            "the report reads well",
            None,
        )];
        let mut with_check = account("R1", AccountStatus::Done, "it ran");
        with_check.check_call_id = Some("call-foreign".to_string());
        let mut resolution = CitationResolution::new();
        resolution.insert("call-foreign".to_string(), CitationMiss::OtherLineage);
        let error = validate_accounting(&requirements, &[with_check], &[], &[], &resolution)
            .expect_err("another lineage cannot vouch for this goal");
        assert!(error.contains("another"), "{error}");
    }

    /// Auto-accounting is not a lowered gate: a stale run is still refused for
    /// the real fact.
    #[test]
    fn auto_accounting_still_refuses_a_stale_test_run() {
        let requirements = [item(
            "R1",
            RequirementKind::Tests,
            "the suite passes",
            Some("sh test.sh"),
        )];
        let runs = [run("sh test.sh", true, 1, "call-1")];
        let decision = decide(&ScopeFacts {
            requirements: &requirements,
            accounting: None,
            runs: &runs,
            pending: &[],
            mutation_ops: 2,
            artifact: &absent,
            literal: &unknown_literal,
        });
        let ScopeDecision::Refuse(message) = decision else {
            panic!("a stale run became fresh evidence: {decision:?}");
        };
        assert!(
            message.contains("last passed at workspace version"),
            "a stale run must not become fresh evidence: {message}"
        );
    }

    #[test]
    fn auto_accounting_refuses_a_missing_artifact() {
        let requirements = [item(
            "R1",
            RequirementKind::Artifact,
            "the report",
            Some("report.md"),
        )];
        let decision = decide(&ScopeFacts {
            requirements: &requirements,
            accounting: None,
            runs: &[],
            pending: &[],
            mutation_ops: 0,
            artifact: &absent,
            literal: &unknown_literal,
        });
        assert!(
            matches!(decision, ScopeDecision::Refuse(message) if message.contains("does not exist")),
            "an absent artifact cannot be accounted by omission"
        );
    }

    /// A registered check has one identity: the invocation fingerprint plus
    /// its registration. When the model omits `check_call_id`, the latest
    /// matching execution is the runtime's own answer — no search, no guess.
    #[test]
    fn a_registered_check_is_auto_accounted_from_its_latest_run() {
        let mut item = item("R1", RequirementKind::Named, "the database is clean", None);
        item.verification = Some(leveler_coding_workflow::RequirementVerification {
            fingerprint: "v1:abc".to_string(),
            registered_by: "reg-1".to_string(),
        });
        let mut verified = run("sh check.sh", true, 4, "call-9");
        verified.check_start = Some(crate::executor::goal_verification::RegisteredCheckStart {
            fingerprint: "v1:abc".to_string(),
            registrations: vec!["reg-1".to_string()],
            order: 3,
            mutation_ops: 4,
        });
        let decision = decide(&ScopeFacts {
            requirements: std::slice::from_ref(&item),
            accounting: None,
            runs: &[verified],
            pending: &[],
            mutation_ops: 4,
            artifact: &absent,
            literal: &unknown_literal,
        });
        let records = accept_verified(decision);
        assert_eq!(records[0].call_id.as_deref(), Some("call-9"));
    }

    #[test]
    fn a_forged_call_id_cannot_cite_an_unknown_execution() {
        let mut item = item("R1", RequirementKind::Named, "the database is clean", None);
        item.verification = Some(leveler_coding_workflow::RequirementVerification {
            fingerprint: "v1:abc".to_string(),
            registered_by: "reg-1".to_string(),
        });
        let mut verified = run("sh check.sh", true, 4, "call-real");
        verified.check_start = Some(crate::executor::goal_verification::RegisteredCheckStart {
            fingerprint: "v1:abc".to_string(),
            registrations: vec!["reg-1".to_string()],
            order: 3,
            mutation_ops: 4,
        });
        let accounts = [RequirementAccount {
            id: "R1".to_string(),
            status: AccountStatus::Done,
            evidence: None,
            check_call_id: Some("call-forged".to_string()),
        }];
        let decision = accept_with(
            std::slice::from_ref(&item),
            &accounts,
            &[verified],
            4,
            &absent,
            &unknown_literal,
        );
        let ScopeDecision::Refuse(message) = decision else {
            panic!("a forged citation was accepted: {decision:?}");
        };
        assert!(
            message.contains("cite the latest matching execution"),
            "{message}"
        );
    }

    #[test]
    fn a_registered_check_without_a_cited_id_binds_the_latest_matching_run() {
        let mut item = item("R1", RequirementKind::Named, "the database is clean", None);
        item.verification = Some(leveler_coding_workflow::RequirementVerification {
            fingerprint: "v1:abc".to_string(),
            registered_by: "reg-1".to_string(),
        });
        let mut verified = run("sh check.sh", true, 3, "call-7");
        verified.check_start = Some(crate::executor::goal_verification::RegisteredCheckStart {
            fingerprint: "v1:abc".to_string(),
            registrations: vec!["reg-1".to_string()],
            order: 1,
            mutation_ops: 3,
        });
        let accounts = [RequirementAccount {
            id: "R1".to_string(),
            status: AccountStatus::Done,
            evidence: None,
            check_call_id: None,
        }];
        let decision = accept_with(
            std::slice::from_ref(&item),
            &accounts,
            &[verified],
            3,
            &absent,
            &unknown_literal,
        );
        let records = accept_verified(decision);
        assert_eq!(records[0].call_id.as_deref(), Some("call-7"));
    }

    #[test]
    fn a_not_done_account_refuses_completion() {
        let requirements = [item("R1", RequirementKind::Named, "docs", None)];
        let accounts = [account("R1", AccountStatus::NotDone, "not written yet")];
        let decision = accept_with(&requirements, &accounts, &[], 0, &absent, &unknown_literal);
        assert!(matches!(decision, ScopeDecision::Refuse(message) if message.contains("not_done")));
    }

    #[test]
    fn an_existing_artifact_confirms_a_done_claim() {
        let requirements = [item(
            "R1",
            RequirementKind::Artifact,
            "report",
            Some("done.txt"),
        )];
        let accounts = [account("R1", AccountStatus::Done, "created done.txt")];
        let present = |_: &str, _: ArtifactCheck| ArtifactState::Present;
        let decision = accept_with(&requirements, &accounts, &[], 0, &present, &unknown_literal);
        let records = accept_verified(decision);
        assert_eq!(records.len(), 1);
    }

    #[test]
    fn a_missing_artifact_contradicts_a_done_claim() {
        let requirements = [item(
            "R1",
            RequirementKind::Artifact,
            "report",
            Some("done.txt"),
        )];
        let accounts = [account("R1", AccountStatus::Done, "created done.txt")];
        let decision = accept_with(&requirements, &accounts, &[], 0, &absent, &unknown_literal);
        let ScopeDecision::Refuse(message) = decision else {
            panic!("a missing artifact must refuse completion");
        };
        assert!(message.contains("does not exist"), "{message}");
    }

    #[test]
    fn an_absent_artifact_must_really_be_gone() {
        let requirements = [item(
            "R1",
            RequirementKind::ArtifactAbsent,
            "old config",
            Some("old.toml"),
        )];
        let accounts = [account("R1", AccountStatus::Done, "deleted old.toml")];
        let present = |_: &str, _: ArtifactCheck| ArtifactState::Present;
        let decision = accept_with(&requirements, &accounts, &[], 0, &present, &unknown_literal);
        assert!(
            matches!(decision, ScopeDecision::Refuse(message) if message.contains("still exists"))
        );
    }

    /// The two artifact kinds ask opposite questions. An absent-artifact
    /// requirement must be checked for absence; a "present" check here would
    /// let a recorded-but-deleted file block the goal forever.
    #[test]
    fn an_absent_artifact_asks_the_workspace_for_absence() {
        use std::cell::RefCell;
        let requirements = [item(
            "R1",
            RequirementKind::ArtifactAbsent,
            "dogfood is gone",
            Some("dogfood"),
        )];
        let accounts = [account("R1", AccountStatus::Done, "deleted dogfood")];
        let seen = RefCell::new(Vec::new());
        let probe = |_: &str, check: ArtifactCheck| {
            seen.borrow_mut().push(check);
            ArtifactState::Absent
        };
        let decision = accept_with(&requirements, &accounts, &[], 0, &probe, &unknown_literal);
        accept_verified(decision);
        assert_eq!(seen.borrow().as_slice(), &[ArtifactCheck::Absent]);
    }

    #[test]
    fn a_content_literal_is_checked_against_its_target() {
        let requirements = [item(
            "R1",
            RequirementKind::Content,
            "Verified.",
            Some("README.md"),
        )];
        let accounts = [account("R1", AccountStatus::Done, "appended the line")];
        let present = |_: &str, _: &str| LiteralState::Present;
        let decision = accept_with(&requirements, &accounts, &[], 0, &absent, &present);
        let records = accept_verified(decision);
        assert_eq!(records.len(), 1);

        let missing = |_: &str, _: &str| LiteralState::Absent;
        let decision = accept_with(&requirements, &accounts, &[], 0, &absent, &missing);
        assert!(
            matches!(decision, ScopeDecision::Refuse(ref message) if message.contains("no line of")
                && message.contains("trailing newline still counts")),
            "{decision:?}"
        );
    }

    #[test]
    fn tests_executed_needs_positive_host_evidence_even_for_implicit_accounting() {
        let target = "go test -json -count=1 ./...";
        let mut strict = item(
            "R1",
            RequirementKind::TestsExecuted,
            "run actual tests",
            Some(target),
        );
        let mut passing = run(target, true, 4, "pass");
        passing.executed_tests = Some(2);
        let done = [account("R1", AccountStatus::Done, "all tests passed")];
        let check = |item: &RequirementItem, runs: &[VerificationRun], expected: EvidenceStatus| {
            let mut facts = ScopeFacts {
                requirements: std::slice::from_ref(item),
                accounting: None,
                runs,
                pending: &[],
                mutation_ops: 4,
                artifact: &absent,
                literal: &unknown_literal,
            };
            assert_eq!(evidence_status(&facts, item), expected);
            for accounting in [None, Some(done.as_slice())] {
                facts.accounting = accounting;
                let decision = decide(&facts);
                if expected == EvidenceStatus::Satisfied {
                    let records = accept_verified(decision);
                    assert_eq!(records[0].call_id.as_deref(), Some("pass"));
                    if item.kind == RequirementKind::TestsExecuted {
                        assert!(records[0].detail.contains("2 non-skipped"));
                    }
                } else {
                    assert!(matches!(decision, ScopeDecision::Refuse(_)), "{decision:?}");
                }
            }
        };
        let mut missing = passing.clone();
        missing.executed_tests = None;
        check(
            &strict,
            &[passing.clone(), missing.clone()],
            EvidenceStatus::Missing,
        );
        let mut zero = passing.clone();
        zero.executed_tests = Some(0);
        check(
            &strict,
            &[passing.clone(), zero.clone()],
            EvidenceStatus::Failed,
        );
        check(
            &strict,
            &[zero.clone(), passing.clone()],
            EvidenceStatus::Satisfied,
        );
        for kind in [RequirementKind::Tests, RequirementKind::Command] {
            let ordinary = item("R1", kind, "command must pass", Some(target));
            check(
                &ordinary,
                std::slice::from_ref(&missing),
                EvidenceStatus::Satisfied,
            );
            check(
                &ordinary,
                std::slice::from_ref(&zero),
                EvidenceStatus::Satisfied,
            );
        }
        let mut compound = shell_run(&format!("true && {target}"), true, 4, "chain");
        compound.executed_tests = Some(2);
        check(&strict, &[compound], EvidenceStatus::Missing);
        let mut failed = passing.clone();
        failed.ok = false;
        failed.exit_code = Some(1);
        check(&strict, &[passing.clone(), failed], EvidenceStatus::Failed);
        let mut stale = passing.clone();
        stale.mutation_ops = 3;
        check(&strict, &[stale], EvidenceStatus::Stale);
        let mut changed = passing.clone();
        changed.started_mutation_ops = Some(3);
        check(&strict, &[changed], EvidenceStatus::Stale);
        let mut unknown = passing.clone();
        unknown.started_mutation_ops = None;
        check(&strict, &[unknown], EvidenceStatus::Stale);
        strict.cwd = Some("service".into());
        check(
            &strict,
            std::slice::from_ref(&passing),
            EvidenceStatus::Failed,
        );
        passing.cwd = Some("./service".into());
        check(&strict, &[passing], EvidenceStatus::Satisfied);
    }

    #[test]
    fn tests_executed_cannot_be_bypassed_by_a_registered_check_or_prose() {
        let mut strict = item(
            "R1",
            RequirementKind::TestsExecuted,
            "exercise tests",
            Some("python3 -m unittest"),
        );
        let mut attempt = run("python3 -m unittest", true, 4, "registered");
        attempt.check_start = Some(crate::executor::goal_verification::RegisteredCheckStart {
            fingerprint: "v1:abc".into(),
            registrations: vec!["reg-1".into()],
            order: 1,
            mutation_ops: 4,
        });
        let claims = [account("R1", AccountStatus::Done, "Ran 10 tests OK")];
        for verification in [
            None,
            Some(leveler_coding_workflow::RequirementVerification {
                fingerprint: "v1:abc".into(),
                registered_by: "reg-1".into(),
            }),
        ] {
            strict.verification = verification;
            let facts = ScopeFacts {
                requirements: std::slice::from_ref(&strict),
                accounting: Some(&claims),
                runs: std::slice::from_ref(&attempt),
                pending: &[],
                mutation_ops: 4,
                artifact: &absent,
                literal: &unknown_literal,
            };
            assert_ne!(evidence_status(&facts, &strict), EvidenceStatus::Satisfied);
            assert!(matches!(decide(&facts), ScopeDecision::Refuse(_)));
        }
    }

    #[test]
    fn a_command_requirement_needs_a_current_successful_run() {
        let requirements = [item(
            "R1",
            RequirementKind::Command,
            "run the verifier",
            Some("sh verify.sh"),
        )];
        let accounts = [account("R1", AccountStatus::Done, "sh verify.sh")];
        let passed = [run("sh verify.sh", true, 3, "call-1")];
        let decision = accept_with(
            &requirements,
            &accounts,
            &passed,
            3,
            &absent,
            &unknown_literal,
        );
        let records = accept_verified(decision);
        assert_eq!(records.len(), 1);

        let decision = accept_with(&requirements, &accounts, &[], 3, &absent, &unknown_literal);
        assert!(
            matches!(decision, ScopeDecision::Refuse(message) if message.contains("no successful run"))
        );

        let stale = [run("sh verify.sh", true, 2, "call-1")];
        let decision = accept_with(
            &requirements,
            &accounts,
            &stale,
            3,
            &absent,
            &unknown_literal,
        );
        assert!(
            matches!(decision, ScopeDecision::Refuse(message) if message.contains("last passed at workspace version"))
        );
    }

    #[test]
    fn effect_evidence_survives_the_ordinary_citation_window() {
        use super::super::goal_verification::{MAX_VERIFICATION_RUNS, retain_verification_runs};
        let effect = item(
            "R1",
            RequirementKind::Effect,
            "record once",
            Some("sh record.sh"),
        );
        for (bound, executions) in [(true, 1), (false, 1), (true, 8), (false, 8)] {
            let mut runs = Vec::new();
            for index in 0..executions {
                let mut action = run("sh record.sh", true, 0, &format!("action-{index}"));
                action.bound_effect = bound.then(|| effect.id.clone());
                runs.push(action);
            }
            for index in 0..MAX_VERIFICATION_RUNS {
                runs.push(run("cargo test", true, 0, &format!("test-{index}")));
            }
            let mut live = Vec::new();
            let items = std::slice::from_ref(&effect);
            for run in &runs {
                live.push(run.clone());
                retain_verification_runs(&mut live, items, &Default::default());
            }
            retain_verification_runs(&mut runs, items, &Default::default());
            assert_eq!(live, runs);
            let matching = effect_matching_runs(&runs, &effect);
            assert_eq!(matching.len(), executions.min(2), "bound={bound}");
            assert_eq!(runs.len(), MAX_VERIFICATION_RUNS + matching.len());
            assert!(effect_matching_run(&runs, &effect).is_some());
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_uncertain_redirect_survives_hydrating_an_old_citation() {
        use super::super::goal_verification::{MAX_VERIFICATION_RUNS, retain_verification_runs};
        let effect = item(
            "R1",
            RequirementKind::Effect,
            "record once",
            Some("echo ok >> output"),
        );
        let mut runs = vec![
            run("cargo test", true, 0, "cited"),
            shell_run("echo ok >> output || true", true, 0, "uncertain"),
            // A failed line with quoted data must not mask the actual redirect.
            shell_run("echo ok '>>' output && false", false, 0, "quoted"),
        ];
        for index in 0..MAX_VERIFICATION_RUNS {
            runs.push(run("cargo check", true, 0, &format!("check-{index}")));
        }
        retain_verification_runs(&mut runs, std::slice::from_ref(&effect), &["cited"].into());
        assert_eq!(runs[0].call_id.as_deref(), Some("cited"));
        assert!(effect_matching_runs(&runs, &effect).is_empty());
        let prior = effect_matching_run(&runs, &effect).expect("a retry would risk a second write");
        assert_eq!(prior.call_id.as_deref(), Some("uncertain"));
    }

    /// A one-time action is an execution fact, not a current-state check.
    /// Its successful run stays the evidence after unrelated later edits; the
    /// goal must not force the same irreversible command to run again.
    #[test]
    fn an_effect_requirement_keeps_its_execution_after_later_changes() {
        let requirements = [item(
            "R2",
            RequirementKind::Effect,
            "append the proof line once",
            Some("printf 'proof\\n' >> evidence.log"),
        )];
        let accounts = [account("R2", AccountStatus::Done, "appended once")];
        let executed = [run(
            "printf 'proof\\n' >> evidence.log",
            true,
            2,
            "call-append",
        )];
        let decision = accept_with(
            &requirements,
            &accounts,
            &executed,
            5,
            &absent,
            &unknown_literal,
        );
        let records = accept_verified(decision);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].call_id.as_deref(), Some("call-append"));
        assert_eq!(records[0].workspace_version, 2);
    }

    /// The effect itself changes the workspace, so its execution window
    /// legitimately starts and ends at different versions.
    #[test]
    fn an_effect_accepts_a_run_that_changed_the_tree() {
        let requirements = [item(
            "R2",
            RequirementKind::Effect,
            "append the proof line once",
            Some("printf 'proof\\n' >> evidence.log"),
        )];
        let accounts = [account("R2", AccountStatus::Done, "appended once")];
        let mut executed = run("printf 'proof\\n' >> evidence.log", true, 2, "call-append");
        executed.finished_mutation_ops = Some(3);
        let decision = accept_with(
            &requirements,
            &accounts,
            &[executed],
            3,
            &absent,
            &unknown_literal,
        );
        accept_verified(decision);
    }

    /// The newest exact execution is the action's current state. A later
    /// failed attempt means the action is not proven done.
    #[test]
    fn an_effect_refuses_a_failed_newest_run() {
        let requirements = [item(
            "R2",
            RequirementKind::Effect,
            "append the proof line once",
            Some("printf 'proof\\n' >> evidence.log"),
        )];
        let accounts = [account("R2", AccountStatus::Done, "appended once")];
        let failed = [run(
            "printf 'proof\\n' >> evidence.log",
            false,
            3,
            "call-append",
        )];
        let decision = accept_with(
            &requirements,
            &accounts,
            &failed,
            3,
            &absent,
            &unknown_literal,
        );
        assert!(matches!(decision, ScopeDecision::Refuse(message) if message.contains("failed")));
    }

    /// A started process has no result in either direction. It cannot satisfy
    /// a one-time action.
    #[test]
    fn an_effect_refuses_a_pending_start() {
        let requirements = [item(
            "R2",
            RequirementKind::Effect,
            "append the proof line once",
            Some("printf 'proof\\n' >> evidence.log"),
        )];
        let accounts = [account("R2", AccountStatus::Done, "appended once")];
        let pending = [PendingCommand {
            bound_effect: None,
            label: "printf 'proof\\n' >> evidence.log".to_string(),
            argv: None,
            shell: Some(true),
            cwd: None,
            task_id: None,
            call_id: Some("call-append".to_string()),
            started_mutation_ops: Some(2),
            outcome_unknown: false,
            check_start: None,
        }];
        let decision = decide(&ScopeFacts {
            requirements: &requirements,
            accounting: Some(&accounts),
            runs: &[],
            pending: &pending,
            mutation_ops: 2,
            artifact: &absent,
            literal: &unknown_literal,
        });
        assert!(matches!(decision, ScopeDecision::Refuse(message) if message.contains("STARTED")));
    }

    /// Two recorded executions of the same one-time action cannot establish
    /// exactly-once, even when both succeeded. The action is real, so an
    /// explicit `unverifiable` boundary is the honest terminal.
    #[test]
    fn a_second_effect_execution_is_not_exactly_once() {
        let requirements = [item(
            "R1",
            RequirementKind::Effect,
            "append the proof line once",
            Some("sh record-once.sh"),
        )];
        let mut first = run("sh record-once.sh", true, 2, "call-1");
        first.bound_effect = Some("R1".to_string());
        let mut second = run("sh record-once.sh", true, 2, "call-2");
        second.bound_effect = Some("R1".to_string());
        let runs = [first, second];

        let done = [account("R1", AccountStatus::Done, "done")];
        let decision = accept_with(&requirements, &done, &runs, 2, &absent, &unknown_literal);
        assert!(
            matches!(decision, ScopeDecision::Refuse(ref message)
                if message.contains("exactly once") && message.contains("2 recorded")),
            "a repeated effect must not be marked done: {decision:?}"
        );

        let boundary = [account(
            "R1",
            AccountStatus::Unverifiable,
            "the script ran twice",
        )];
        let decision = accept_with(
            &requirements,
            &boundary,
            &runs,
            2,
            &absent,
            &unknown_literal,
        );
        let ScopeDecision::Refuse(message) = decision else {
            panic!("an ambiguous one-time action cannot settle success: {decision:?}");
        };
        assert!(
            message.contains("exactly-once"),
            "the refusal must carry the reason: {message}"
        );
    }

    /// The rq06 shape: a failed compound command ran the one-time action
    /// between two `&&` members, then a later bound run succeeded. The failed
    /// line does not prove the action ran, but it may have; a successful
    /// binding after it cannot make the completion "exactly once".
    #[test]
    fn a_failed_compound_mention_makes_a_later_binding_ambiguous() {
        let requirements = [item(
            "R7",
            RequirementKind::Effect,
            "append the proof line once",
            Some("sh record-once.sh"),
        )];
        let failed = run(
            "cd ws && sh record-once.sh && cat effect.log && ls report.md",
            false,
            2,
            "call-517",
        );
        let mut bound = run("sh record-once.sh", true, 2, "call-559");
        bound.bound_effect = Some("R7".to_string());
        let runs = [failed, bound];

        let done = [account("R7", AccountStatus::Done, "done")];
        let decision = accept_with(&requirements, &done, &runs, 2, &absent, &unknown_literal);
        assert!(
            matches!(decision, ScopeDecision::Refuse(ref message)
                if message.contains("call-517") && message.contains("exactly once")),
            "the failed compound mention must surface: {decision:?}"
        );
    }

    /// A line that merely prints the action's name did not run it. The mention
    /// test is command-position based, not a substring search.
    #[test]
    fn printing_the_action_name_is_not_a_mention() {
        let requirements = [item(
            "R1",
            RequirementKind::Effect,
            "append the proof line once",
            Some("sh record-once.sh"),
        )];
        let echoed = run("echo sh record-once.sh", false, 2, "call-echo");
        let mut bound = run("sh record-once.sh", true, 2, "call-run");
        bound.bound_effect = Some("R1".to_string());
        let runs = [echoed, bound];
        let done = [account("R1", AccountStatus::Done, "done")];
        let decision = accept_with(&requirements, &done, &runs, 2, &absent, &unknown_literal);
        let records = accept_verified(decision);
        assert_eq!(records[0].call_id.as_deref(), Some("call-run"));
    }

    /// An explicit binding belongs to exactly one effect requirement. Two
    /// effect requirements may name the same command line (a declaration
    /// mistake), but one execution must not silently satisfy both.
    #[test]
    fn an_explicit_effect_binding_is_exclusive() {
        let requirements = [
            item(
                "R1",
                RequirementKind::Effect,
                "first one-time action",
                Some("sh record-once.sh"),
            ),
            item(
                "R2",
                RequirementKind::Effect,
                "second one-time action",
                Some("sh record-once.sh"),
            ),
        ];
        let accounts = [
            account("R1", AccountStatus::Done, "done"),
            account("R2", AccountStatus::Done, "done"),
        ];
        let mut bound = run("sh record-once.sh", true, 2, "call-once");
        bound.bound_effect = Some("R2".to_string());
        let runs = [bound];
        let decision = decide(&ScopeFacts {
            requirements: &requirements,
            accounting: Some(&accounts),
            runs: &runs,
            pending: &[],
            mutation_ops: 2,
            artifact: &absent,
            literal: &unknown_literal,
        });
        assert!(
            matches!(decision, ScopeDecision::Refuse(ref message) if message.contains("R1")),
            "the run belongs to R2 and must not satisfy R1: {decision:?}"
        );

        let mut bound = run("sh record-once.sh", true, 2, "call-once");
        bound.bound_effect = Some("R1".to_string());
        let runs = [bound];
        let decision = decide(&ScopeFacts {
            requirements: &requirements,
            accounting: Some(&accounts),
            runs: &runs,
            pending: &[],
            mutation_ops: 2,
            artifact: &absent,
            literal: &unknown_literal,
        });
        assert!(
            matches!(decision, ScopeDecision::Refuse(ref message) if message.contains("R2")),
            "the run belongs to R1 and must not satisfy R2: {decision:?}"
        );
    }

    /// A record written before explicit bindings existed still counts by
    /// target, so historical Goals and resumed sessions are not invalidated.
    #[test]
    fn an_unbound_run_keeps_the_historical_target_rule() {
        let requirements = [item(
            "R1",
            RequirementKind::Effect,
            "one-time action",
            Some("sh record-once.sh"),
        )];
        let accounts = [account("R1", AccountStatus::Done, "done")];
        let runs = [run("sh record-once.sh", true, 2, "call-once")];
        let decision = decide(&ScopeFacts {
            requirements: &requirements,
            accounting: Some(&accounts),
            runs: &runs,
            pending: &[],
            mutation_ops: 2,
            artifact: &absent,
            literal: &unknown_literal,
        });
        assert!(
            !matches!(decision, ScopeDecision::Refuse(_)),
            "an unbound exact execution must still satisfy the effect: {decision:?}"
        );
    }

    /// A pending compound line that contains the effect as a proven member is
    /// still an in-flight attempt: the action may be running a second time.
    /// Do not accept the older success while it is unresolved.
    #[test]
    fn an_effect_refuses_a_pending_compound_member() {
        let requirements = [item(
            "R2",
            RequirementKind::Effect,
            "append the proof line once",
            Some("printf 'proof\\n' >> evidence.log"),
        )];
        let accounts = [account("R2", AccountStatus::Done, "appended once")];
        let older = [run(
            "printf 'proof\\n' >> evidence.log",
            true,
            2,
            "call-older",
        )];
        let pending = [PendingCommand {
            bound_effect: None,
            label: "printf 'proof\\n' >> evidence.log && tail -1 evidence.log".to_string(),
            argv: None,
            shell: Some(true),
            cwd: None,
            task_id: None,
            call_id: Some("call-pending".to_string()),
            started_mutation_ops: Some(3),
            outcome_unknown: false,
            check_start: None,
        }];
        let decision = decide(&ScopeFacts {
            requirements: &requirements,
            accounting: Some(&accounts),
            runs: &older,
            pending: &pending,
            mutation_ops: 3,
            artifact: &absent,
            literal: &unknown_literal,
        });
        assert!(
            matches!(decision, ScopeDecision::Refuse(ref message) if message.contains("STARTED")),
            "{decision:?}"
        );
    }

    /// An explicit `unverifiable` account on a command that really ran names a
    /// historical fact but not the current workspace state. That is not a
    /// success: the model must re-establish the fact, declare the action as an
    /// `effect` when its semantics are one-time, or report blocked rather than
    /// repeat an irreversible action.
    #[test]
    fn an_unverifiable_stale_command_is_refused_with_the_recorded_execution_named() {
        let requirements = [item(
            "R2",
            RequirementKind::Command,
            "append the proof line once",
            Some("printf 'proof\\n' >> evidence.log"),
        )];
        let accounts = [account(
            "R2",
            AccountStatus::Unverifiable,
            "executed once; the current state cannot be re-established without a second append",
        )];
        let stale = [run(
            "printf 'proof\\n' >> evidence.log",
            true,
            2,
            "call-append",
        )];
        let decision = accept_with(
            &requirements,
            &accounts,
            &stale,
            5,
            &absent,
            &unknown_literal,
        );
        let ScopeDecision::Refuse(message) = decision else {
            panic!("a stale one-time command cannot settle success: {decision:?}");
        };
        assert!(message.contains("call-append"), "{message}");
        assert!(
            message.contains("cannot establish the current workspace state"),
            "{message}"
        );
        assert!(message.contains("report blocked"), "{message}");
    }

    /// Without any observed execution there is no historical fact to preserve;
    /// `unverifiable` must not become an exemption from ever running the
    /// declared command.
    #[test]
    fn an_unverifiable_command_with_no_run_is_still_refused() {
        let requirements = [item(
            "R2",
            RequirementKind::Command,
            "run the verifier",
            Some("sh verify.sh"),
        )];
        let accounts = [account("R2", AccountStatus::Unverifiable, "not run")];
        let decision = accept_with(&requirements, &accounts, &[], 5, &absent, &unknown_literal);
        let ScopeDecision::Refuse(message) = decision else {
            panic!("an unrun command cannot be excused");
        };
        assert!(message.contains("no successful run"), "{message}");
        assert!(
            message.contains("accounted unverifiable"),
            "the refusal must name the status the model actually claimed: {message}"
        );
        assert!(
            !message.contains("accounted done"),
            "a misleading status is a correctness bug: {message}"
        );
    }

    /// A stale `done` claim is still refused, but the refusal must not order a
    /// one-shot or irreversible action to run again. It names the safe path.
    #[test]
    fn a_stale_done_command_names_the_safe_alternative() {
        let requirements = [item(
            "R2",
            RequirementKind::Command,
            "append the proof line once",
            Some("printf 'proof\\n' >> evidence.log"),
        )];
        let accounts = [account("R2", AccountStatus::Done, "appended once")];
        let stale = [run(
            "printf 'proof\\n' >> evidence.log",
            true,
            2,
            "call-append",
        )];
        let decision = accept_with(
            &requirements,
            &accounts,
            &stale,
            5,
            &absent,
            &unknown_literal,
        );
        let ScopeDecision::Refuse(message) = decision else {
            panic!("a stale done claim must be refused");
        };
        assert!(message.contains("unverifiable"), "{message}");
        assert!(message.contains("effect"), "{message}");
        assert!(message.contains("do not rerun"), "{message}");
    }

    #[cfg(unix)]
    #[test]
    fn a_quoted_redirect_argument_does_not_prove_a_write() {
        let target = item(
            "R2",
            RequirementKind::Effect,
            "append once",
            Some("echo ok >> output"),
        );
        for label in [
            "echo ok '>>' output",
            "echo ok '>>' output && true",
            "echo ok >> output && echo ok >> output",
        ] {
            let runs = [shell_run(label, true, 3, "call-append")];
            assert!(effect_matching_runs(&runs, &target).is_empty(), "{label}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_uncertain_redirect_history_never_authorizes_a_retry() {
        let target = item(
            "R2",
            RequirementKind::Effect,
            "append once",
            Some("echo ok >> output"),
        );
        for label in [
            "echo ok >> output && echo ok >> output",
            "echo ok >> output && echo ok >> second",
            "echo ok >> output && exit 0",
            "echo ok >> output || true",
        ] {
            let runs = [
                shell_run(label, true, 3, "call-first"),
                shell_run("echo ok >> output", true, 4, "call-next"),
            ];
            assert!(
                effect_matching_run(&runs[..1], &target).is_some(),
                "{label}"
            );
            let decision = accept_with(
                std::slice::from_ref(&target),
                &[account("R2", AccountStatus::Done, "once")],
                &runs,
                4,
                &absent,
                &unknown_literal,
            );
            assert!(matches!(decision, ScopeDecision::Refuse(_)), "{label}");
        }
    }

    /// A one-time action is often verified in the same successful line that
    /// performs it. The member proof is the execution fact; the line's own
    /// workspace write does not make it stale.
    #[test]
    fn an_effect_accepts_a_proven_member_of_its_successful_line() {
        let requirements = [item(
            "R2",
            RequirementKind::Effect,
            "append the proof line once",
            Some("printf 'proof\\n' >> evidence.log"),
        )];
        let accounts = [account("R2", AccountStatus::Done, "appended once")];
        let chain = [shell_run(
            "printf 'proof\\n' >> evidence.log && tail -1 evidence.log",
            true,
            3,
            "call-append",
        )];
        let decision = accept_with(
            &requirements,
            &accounts,
            &chain,
            3,
            &absent,
            &unknown_literal,
        );
        let records = accept_verified(decision);
        assert_eq!(records[0].call_id.as_deref(), Some("call-append"));
    }

    /// A later failed attempt after an older success is two executions of a
    /// one-time action. The older success cannot hide the later attempt, and
    /// the newest failure cannot erase the older one: together they refuse the
    /// exactly-once claim.
    #[test]
    fn a_later_failed_attempt_makes_the_effect_ambiguous() {
        let requirements = [item(
            "R2",
            RequirementKind::Effect,
            "append the proof line once",
            Some("printf 'proof\\n' >> evidence.log"),
        )];
        let accounts = [account("R2", AccountStatus::Done, "appended once")];
        let mut older = run("printf 'proof\\n' >> evidence.log", true, 2, "call-older");
        older.model_step = 1;
        let mut newer = run("printf 'proof\\n' >> evidence.log", false, 3, "call-newer");
        newer.model_step = 2;
        let decision = accept_with(
            &requirements,
            &accounts,
            &[older, newer],
            3,
            &absent,
            &unknown_literal,
        );
        assert!(
            matches!(decision, ScopeDecision::Refuse(ref message)
                if message.contains("exactly once") && message.contains("2 recorded")),
            "{decision:?}"
        );
    }

    /// A one-time append plus the current state it was supposed to produce.
    /// Later unrelated edits do not disturb either fact.
    #[test]
    fn an_effect_and_its_state_survive_unrelated_later_changes() {
        let requirements = [
            item(
                "R2",
                RequirementKind::Effect,
                "append the proof line once",
                Some("printf 'proof\\n' >> evidence.log"),
            ),
            item(
                "R3",
                RequirementKind::Content,
                "proof",
                Some("evidence.log"),
            ),
        ];
        let accounts = [
            account("R2", AccountStatus::Done, "appended once"),
            account("R3", AccountStatus::Done, "the line is present"),
        ];
        let executed = [run(
            "printf 'proof\\n' >> evidence.log",
            true,
            2,
            "call-append",
        )];
        let present = |_: &str, _: &str| LiteralState::Present;
        let decision = accept_with(&requirements, &accounts, &executed, 9, &absent, &present);
        accept_verified(decision);
    }

    /// The execution happened, but the state it was supposed to leave is gone.
    /// The effect fact cannot mask the missing current state: the state
    /// requirement still refuses completion.
    #[test]
    fn a_deleted_effect_outcome_still_fails_its_state_requirement() {
        let requirements = [
            item(
                "R2",
                RequirementKind::Effect,
                "append the proof line once",
                Some("printf 'proof\\n' >> evidence.log"),
            ),
            item(
                "R3",
                RequirementKind::Content,
                "proof",
                Some("evidence.log"),
            ),
        ];
        let accounts = [
            account("R2", AccountStatus::Done, "appended once"),
            account("R3", AccountStatus::Done, "the line is present"),
        ];
        let executed = [run(
            "printf 'proof\\n' >> evidence.log",
            true,
            2,
            "call-append",
        )];
        let absent_literal = |_: &str, _: &str| LiteralState::Absent;
        let decision = accept_with(
            &requirements,
            &accounts,
            &executed,
            4,
            &absent,
            &absent_literal,
        );
        assert!(
            matches!(decision, ScopeDecision::Refuse(ref message) if message.contains("no line of")
                && message.contains("trailing newline still counts")),
            "{decision:?}"
        );
    }

    fn shell_run(label: &str, ok: bool, mutation_ops: u64, call_id: &str) -> VerificationRun {
        let mut run = run(label, ok, mutation_ops, call_id);
        run.shell = Some(true);
        run
    }

    /// Production session 127d4780: `gofmt -w … && go build ./...` exited 0
    /// at the current workspace version, but the requirement named only
    /// `go build ./...`. The `&&` chain structurally proves both members ran
    /// and exited zero, so the requirement is satisfied. The same line failing,
    /// an `echo` that merely contains the text, a `;` chain, and a pipeline
    /// prove nothing.
    #[test]
    fn a_successful_and_chain_proves_its_member_but_containment_does_not() {
        let requirements = [item(
            "R5",
            RequirementKind::Command,
            "the build passes",
            Some("go build ./..."),
        )];
        let accounts = [account("R5", AccountStatus::Done, "go build ./...")];

        let chained = [shell_run(
            "gofmt -w internal/commerce/commerce.go && go build ./... && echo build-ok",
            true,
            0,
            "call-chain",
        )];
        let decision = accept_with(
            &requirements,
            &accounts,
            &chained,
            0,
            &absent,
            &unknown_literal,
        );
        accept_verified(decision);

        let failed = [shell_run(
            "gofmt -w internal/commerce/commerce.go && go build ./... && echo build-ok",
            false,
            0,
            "call-failed",
        )];
        let decision = accept_with(
            &requirements,
            &accounts,
            &failed,
            0,
            &absent,
            &unknown_literal,
        );
        assert!(
            matches!(
                decision,
                ScopeDecision::Refuse(message)
                    if message.contains("no successful run")
            ),
            "a failed chain does not prove the member ran, so the refusal must say \
             the evidence is missing rather than claim the member failed"
        );

        for label in [
            "echo go build ./...",
            "go build ./...; echo done",
            "true || go build ./...",
            "go build ./... | tee build.log",
            "(go build ./...)",
        ] {
            let runs = [shell_run(label, true, 0, "call-other")];
            let decision = accept_with(
                &requirements,
                &accounts,
                &runs,
                0,
                &absent,
                &unknown_literal,
            );
            assert!(
                matches!(decision, ScopeDecision::Refuse(_)),
                "`{label}` must not prove `go build ./...`"
            );
        }
    }

    /// A requirement may declare the directory its command must run in. The
    /// same command from another directory is a different execution identity:
    /// it neither proves the declared check nor is erased by it.
    #[test]
    fn a_declared_working_directory_is_part_of_the_execution_identity() {
        let mut requirement = item(
            "R6",
            RequirementKind::Tests,
            "the Rust tests pass",
            Some("cargo test --lib"),
        );
        requirement.cwd = Some("src-tauri".into());
        let accounts = [account("R6", AccountStatus::Done, "cargo test --lib")];

        let mut declared_dir = [shell_run("cargo test --lib", true, 3, "call-in-dir")];
        declared_dir[0].cwd = Some("src-tauri".into());
        let decision = accept_with(
            &[requirement.clone()],
            &accounts,
            &declared_dir,
            3,
            &absent,
            &unknown_literal,
        );
        let accepted = matches!(&decision, ScopeDecision::Accept { .. });
        assert!(
            accepted,
            "a pass in the declared directory is this requirement's evidence: {decision:?}"
        );

        let root_run = [shell_run("cargo test --lib", true, 3, "call-at-root")];
        let decision = accept_with(
            &[requirement],
            &accounts,
            &root_run,
            3,
            &absent,
            &unknown_literal,
        );
        let wrong_directory = matches!(
            &decision,
            ScopeDecision::Refuse(message) if message.contains("not the declared `src-tauri`")
        );
        assert!(
            wrong_directory,
            "a workspace-root run is not the declared subdirectory check: {decision:?}"
        );
    }

    /// C1b's evidence view. A failed run is a real attempt but not evidence:
    /// the model may still correct a mistyped command. A successful run or a
    /// live start freezes the identity; so does current workspace evidence for
    /// artifact/content requirements.
    #[test]
    fn the_evidence_view_freezes_only_identities_the_host_actually_observed() {
        let requirement = item(
            "R1",
            RequirementKind::Tests,
            "the tests pass",
            Some("cargo test"),
        );
        let absent_literal = |_: &str, _: &str| LiteralState::Absent;
        assert!(
            !requirement_has_evidence(
                &requirement,
                &[shell_run("cargo test", false, 1, "call-failed")],
                &[],
                &absent,
                &absent_literal,
            ),
            "a failed run does not prove the declared check"
        );
        assert!(
            requirement_has_evidence(
                &requirement,
                &[shell_run("cargo test", true, 1, "call-passed")],
                &[],
                &absent,
                &absent_literal,
            ),
            "a successful run of the exact identity is evidence"
        );
        assert!(
            requirement_has_evidence(
                &requirement,
                &[],
                &[PendingCommand {
                    bound_effect: None,
                    label: "cargo test".into(),
                    argv: None,
                    shell: None,
                    cwd: None,
                    task_id: None,
                    call_id: None,
                    started_mutation_ops: None,
                    outcome_unknown: false,
                    check_start: None,
                }],
                &absent,
                &absent_literal,
            ),
            "a live start freezes the identity it was launched with"
        );

        let mut in_dir = requirement.clone();
        in_dir.cwd = Some("src-tauri".into());
        let mut wrong_dir = shell_run("cargo test", true, 1, "call-root");
        wrong_dir.cwd = None;
        assert!(
            !requirement_has_evidence(&in_dir, &[wrong_dir], &[], &absent, &absent_literal),
            "the same command in another directory is a different identity"
        );
        let mut right_dir = shell_run("cargo test", true, 1, "call-dir");
        right_dir.cwd = Some("./src-tauri/".into());
        assert!(requirement_has_evidence(
            &in_dir,
            &[right_dir],
            &[],
            &absent,
            &absent_literal
        ));
        assert!(cwd_matches(Some("src-tauri"), Some("./src-tauri/")));
        assert!(cwd_matches(Some("src//tauri"), Some("src/tauri")));
        assert!(!cwd_matches(Some("src-tauri"), Some("src")));

        let artifact = item(
            "R2",
            RequirementKind::Artifact,
            "report.md exists",
            Some("report.md"),
        );
        let present = |_: &str, _: ArtifactCheck| ArtifactState::Present;
        assert!(requirement_has_evidence(
            &artifact,
            &[],
            &[],
            &present,
            &absent_literal
        ));
        let content = item("R3", RequirementKind::Content, "done", Some("README.md"));
        let literal_present = |_: &str, _: &str| LiteralState::Present;
        assert!(requirement_has_evidence(
            &content,
            &[],
            &[],
            &absent,
            &literal_present
        ));
    }

    /// A run from a subdirectory and a member that may have preceded its own
    /// line's write are both refusals with their own honest reason.
    #[test]
    fn a_wrong_directory_or_unproven_member_order_is_refused_with_its_real_reason() {
        let requirements = [item(
            "R5",
            RequirementKind::Command,
            "the build passes",
            Some("go build ./..."),
        )];
        let accounts = [account("R5", AccountStatus::Done, "go build ./...")];

        let mut wrong_dir = [shell_run("go build ./...", true, 3, "call-dir")];
        wrong_dir[0].cwd = Some("sub".into());
        let decision = accept_with(
            &requirements,
            &accounts,
            &wrong_dir,
            3,
            &absent,
            &unknown_literal,
        );
        assert!(
            matches!(
                decision,
                ScopeDecision::Refuse(message) if message.contains("working directory `sub`")
            ),
            "a subdirectory run is not the workspace check"
        );

        // The line wrote the workspace; the build is not its last member, so
        // the record cannot prove the build observed the final tree.
        let mut written = [shell_run(
            "go build ./... && gofmt -w x",
            true,
            4,
            "call-order",
        )];
        written[0].started_mutation_ops = Some(3);
        written[0].finished_mutation_ops = Some(3);
        let decision = accept_with(
            &requirements,
            &accounts,
            &written,
            4,
            &absent,
            &unknown_literal,
        );
        assert!(
            matches!(
                decision,
                ScopeDecision::Refuse(message) if message.contains("later member may have run after")
            ),
            "a self-mutating chain only proves its last member"
        );

        // The D1 production shape: the writer runs first, the check last.
        let mut writer_first = [shell_run(
            "gofmt -w x && go build ./...",
            true,
            4,
            "call-order-ok",
        )];
        writer_first[0].started_mutation_ops = Some(3);
        writer_first[0].finished_mutation_ops = Some(3);
        let decision = accept_with(
            &requirements,
            &accounts,
            &writer_first,
            4,
            &absent,
            &unknown_literal,
        );
        accept_verified(decision);
    }

    #[test]
    fn a_quoted_command_argument_is_the_declared_execution() {
        let target = "python3 -c \"from pricing import quote_web, quote_store, quote_partner\"";
        let label = crate::executor::goal_verification::command_label(
            "command",
            &serde_json::json!({
                "command": "python3 -c \"from pricing import quote_web, quote_store, quote_partner\""
            }),
        )
        .expect("a command has a label");
        let requirements = [item(
            "R7",
            RequirementKind::Command,
            "the import check passes",
            Some(target),
        )];
        let accounts = [account("R7", AccountStatus::Done, "call_id:call-1")];
        let mut passed = [run(&label, true, 1, "call-1")];
        passed[0].argv = crate::executor::goal_verification::command_argv(
            "command",
            &serde_json::json!({
                "command": "python3 -c \"from pricing import quote_web, quote_store, quote_partner\""
            }),
        );
        let decision = accept_with(
            &requirements,
            &accounts,
            &passed,
            1,
            &absent,
            &unknown_literal,
        );
        accept_verified(decision);
    }

    /// A command that only started has no result yet. Accounting for it as
    /// done is refused for the real missing fact, and the refusal names the
    /// background task to wait on.
    #[test]
    fn a_started_command_is_not_a_satisfied_command_requirement() {
        let requirements = [item(
            "R1",
            RequirementKind::Command,
            "run the verifier",
            Some("sh verify.sh"),
        )];
        let accounts = [account("R1", AccountStatus::Done, "sh verify.sh")];
        let pending = [PendingCommand {
            bound_effect: None,
            label: "sh verify.sh".to_string(),
            argv: None,
            shell: Some(true),
            cwd: None,
            task_id: Some("bg-1".to_string()),
            call_id: Some("call-1".to_string()),
            started_mutation_ops: Some(0),
            outcome_unknown: false,
            check_start: None,
        }];
        let decision = decide(&ScopeFacts {
            requirements: &requirements,
            accounting: Some(&accounts),
            runs: &[],
            pending: &pending,
            mutation_ops: 0,
            artifact: &absent,
            literal: &unknown_literal,
        });
        let ScopeDecision::Refuse(message) = decision else {
            panic!("a start is not a pass");
        };
        assert!(message.contains("only STARTED"), "{message}");
        assert!(message.contains("bg-1"), "{message}");
        assert!(message.contains("wait_task"), "{message}");
    }

    /// The record is the boundary between the declaration and the evidence:
    /// it names the exact execution, its exit status, and the workspace
    /// version it judged.
    #[test]
    fn an_accepted_record_carries_the_execution_evidence() {
        let requirements = [item(
            "R1",
            RequirementKind::Command,
            "the verifier must pass",
            Some("make regression"),
        )];
        let accounts = [account("R1", AccountStatus::Done, "call_id:call-9")];
        let passed = [run("make regression", true, 4, "call-9")];
        let decision = accept_with(
            &requirements,
            &accounts,
            &passed,
            4,
            &absent,
            &unknown_literal,
        );
        let records = accept_verified(decision);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].requirement_id, "R1");
        assert_eq!(records[0].kind, "command");
        assert_eq!(records[0].call_id.as_deref(), Some("call-9"));
        assert_eq!(records[0].command.as_deref(), Some("make regression"));
        assert_eq!(records[0].exit_code, Some(0));
        assert_eq!(records[0].workspace_version, 4);
        assert_eq!(records[0].model_step, 1);
    }

    /// An owed requirement whose evidence the runtime cannot establish is an
    /// incomplete completion, not a success with a boundary. P16-D20 settled a
    /// goal whose own claims were unverified; the gate now keeps it active so
    /// the model must produce evidence or report the real obstruction.
    #[test]
    fn one_unverified_owed_requirement_refuses_completion() {
        let requirements = [
            item("R1", RequirementKind::Artifact, "report", Some("done.txt")),
            item("R2", RequirementKind::Named, "nice messages", None),
        ];
        let accounts = [
            account("R1", AccountStatus::Done, "created done.txt"),
            account("R2", AccountStatus::Unverifiable, "rewrote the message"),
        ];
        let present = |_: &str, _: ArtifactCheck| ArtifactState::Present;
        let decision = accept_with(&requirements, &accounts, &[], 0, &present, &unknown_literal);
        let ScopeDecision::Refuse(message) = decision else {
            panic!("an unverified owed requirement must not settle success: {decision:?}");
        };
        assert!(message.contains("R2"), "{message}");
        assert!(message.contains("unverifiable"), "{message}");
        assert!(message.contains("cannot be recorded as done"), "{message}");
    }

    /// A `tests` requirement declares the command whose passing run is its
    /// evidence. The runtime records that exact execution and treats the
    /// declaration as the contract; it never classifies the command name.
    #[test]
    fn a_declared_test_command_that_passed_satisfies_its_contract() {
        let requirements = [item(
            "R1",
            RequirementKind::Tests,
            "the suite must pass",
            Some("make regression"),
        )];
        let accounts = [account("R1", AccountStatus::Done, "call_id:call-9")];
        let passed = [run("make regression", true, 4, "call-9")];
        let decision = accept_with(
            &requirements,
            &accounts,
            &passed,
            4,
            &absent,
            &unknown_literal,
        );
        let records = accept_verified(decision);
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(record.kind, "tests");
        assert_eq!(record.state, VerificationRecordState::Verified);
        assert_eq!(record.call_id.as_deref(), Some("call-9"));
        assert_eq!(record.command.as_deref(), Some("make regression"));
        assert_eq!(record.exit_code, Some(0));
        assert_eq!(record.workspace_version, 4);
        assert!(
            record.detail.contains("`make regression` exited 0"),
            "the record states the execution it verified: {}",
            record.detail
        );
        assert_eq!(record.started_workspace_version, Some(4));
        assert_eq!(record.finished_workspace_version, Some(4));
        assert_eq!(record.current_workspace_version, Some(4));
    }

    /// A tests run that exited 0 while the tree changed cannot satisfy the
    /// requirement for the version being completed. Its exit status stays a
    /// real fact; the refusal names the command, its execution, both versions
    /// and the current version.
    #[test]
    fn a_tests_run_that_straddled_a_change_is_refused() {
        let requirements = [item(
            "R1",
            RequirementKind::Tests,
            "the suite must pass",
            Some("sh run-tests.sh"),
        )];
        let accounts = [account("R1", AccountStatus::Done, "call_id:call-9")];
        let mut across_change = run("sh run-tests.sh", true, 1, "call-9");
        across_change.started_mutation_ops = Some(0);
        across_change.finished_mutation_ops = Some(1);
        let mut refusals = Vec::new();
        let decision = decide(&ScopeFacts {
            requirements: &requirements,
            accounting: Some(&accounts),
            runs: &[across_change],
            pending: &[],
            mutation_ops: 1,
            artifact: &absent,
            literal: &unknown_literal,
        });
        let ScopeDecision::Refuse(message) = decision else {
            panic!("a run that straddled a change cannot satisfy a tests requirement");
        };
        refusals.push(message);
        let message = &refusals[0];
        assert!(message.contains("sh run-tests.sh"), "{message}");
        assert!(message.contains("call-9"), "{message}");
        assert!(
            message.contains("workspace changed while it was running"),
            "{message}"
        );
        assert!(
            message.contains("version 0")
                && message.contains("version 1")
                && message.contains("current: 1"),
            "{message}"
        );
    }

    /// An old record without a start version is not upgraded into a
    /// consistency claim. The model is told to run the command again.
    #[test]
    fn a_tests_run_without_a_start_version_is_refused() {
        let requirements = [item(
            "R1",
            RequirementKind::Tests,
            "the suite must pass",
            Some("sh run-tests.sh"),
        )];
        let accounts = [account("R1", AccountStatus::Done, "call_id:legacy")];
        let mut legacy = run("sh run-tests.sh", true, 1, "legacy");
        legacy.started_mutation_ops = None;
        legacy.finished_mutation_ops = None;
        let decision = decide(&ScopeFacts {
            requirements: &requirements,
            accounting: Some(&accounts),
            runs: &[legacy],
            pending: &[],
            mutation_ops: 1,
            artifact: &absent,
            literal: &unknown_literal,
        });
        let ScopeDecision::Refuse(message) = decision else {
            panic!("an unknown start version cannot satisfy a tests requirement");
        };
        assert!(
            message.contains("no recorded execution start version"),
            "{message}"
        );
    }

    /// The declared command is the contract, whatever its text: the runtime
    /// does not recognise runner names, so it cannot and does not rule that a
    /// declared check is "not really a test". The record still says exactly
    /// what ran.
    #[test]
    fn the_declared_command_is_the_test_contract() {
        let requirements = [item(
            "R1",
            RequirementKind::Tests,
            "the suite must pass",
            Some("true"),
        )];
        let accounts = [account("R1", AccountStatus::Done, "call_id:call-7")];
        let passed = [run("true", true, 1, "call-7")];
        let decision = accept_with(
            &requirements,
            &accounts,
            &passed,
            1,
            &absent,
            &unknown_literal,
        );
        let records = accept_verified(decision);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].state, VerificationRecordState::Verified);
        assert_eq!(records[0].command.as_deref(), Some("true"));
        assert_eq!(records[0].exit_code, Some(0));
        // `verified` here means the declared command contract held. The
        // record states the execution it observed, not a test count or a
        // coverage claim the runtime never established.
        assert!(
            records[0].detail.contains("`true` exited 0"),
            "{}",
            records[0].detail
        );
        assert!(
            !records[0].detail.contains("test coverage")
                && !records[0].detail.contains("tests passed"),
            "the record must not claim test coverage: {}",
            records[0].detail
        );
    }

    /// The declared test command defines the evidence. Another command's
    /// success — including `cat` or `echo` — cannot satisfy it.
    #[test]
    fn an_unrelated_passing_command_cannot_satisfy_a_tests_requirement() {
        let requirements = [item(
            "R1",
            RequirementKind::Tests,
            "the suite must pass",
            Some("make regression"),
        )];
        let accounts = [account("R1", AccountStatus::Done, "echo ok")];
        let passed = [run("echo ok", true, 1, "call-2")];
        let decision = accept_with(
            &requirements,
            &accounts,
            &passed,
            1,
            &absent,
            &unknown_literal,
        );
        let ScopeDecision::Refuse(message) = decision else {
            panic!("an unrelated command satisfied a tests requirement");
        };
        assert!(message.contains("make regression"), "{message}");
    }

    /// Custom test commands remain first-class: the declared command is
    /// matched exactly, with no runner-name vocabulary.
    #[test]
    fn a_declared_custom_test_command_is_matched_by_its_declaration() {
        let requirements = [item(
            "R1",
            RequirementKind::Tests,
            "the project's own check must pass",
            Some("project-own-check --all"),
        )];
        let accounts = [account(
            "R1",
            AccountStatus::Done,
            "project-own-check --all",
        )];
        let passed = [run("project-own-check --all", true, 1, "call-3")];
        let decision = accept_with(
            &requirements,
            &accounts,
            &passed,
            1,
            &absent,
            &unknown_literal,
        );
        let records = accept_verified(decision);
        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0].command.as_deref(),
            Some("project-own-check --all")
        );
    }

    /// A recorded command that merely contains the declared test command is
    /// not a run of it. `echo make regression` exits 0 without running the
    /// suite, so it must never satisfy the `tests` contract.
    #[test]
    fn a_recorded_command_that_merely_contains_the_declared_test_command_is_not_its_run() {
        let requirements = [item(
            "R1",
            RequirementKind::Tests,
            "the suite must pass",
            Some("make regression"),
        )];
        let accounts = [account("R1", AccountStatus::Done, "call_id:call-2")];
        let passed = [run("echo make regression", true, 1, "call-2")];
        let decision = accept_with(
            &requirements,
            &accounts,
            &passed,
            1,
            &absent,
            &unknown_literal,
        );
        let ScopeDecision::Refuse(message) = decision else {
            panic!(
                "an unrelated command that merely contains the target satisfied the tests contract"
            );
        };
        assert!(message.contains("make regression"), "{message}");
        assert!(message.contains("no passing run"), "{message}");
    }

    /// The command's current state is its newest execution. An older pass
    /// cannot be cited after the same command ran again and failed, even when
    /// no file changed in between.
    #[test]
    fn a_later_failure_of_the_declared_test_command_refuses_an_older_pass() {
        let requirements = [item(
            "R1",
            RequirementKind::Tests,
            "the suite must pass",
            Some("make regression"),
        )];
        let accounts = [account("R1", AccountStatus::Done, "call_id:call-1")];
        let runs = [
            run("make regression", true, 1, "call-1"),
            run("make regression", false, 2, "call-2"),
        ];
        let decision = accept_with(
            &requirements,
            &accounts,
            &runs,
            1,
            &absent,
            &unknown_literal,
        );
        let ScopeDecision::Refuse(message) = decision else {
            panic!("an older passing run hid the command's later failure");
        };
        assert!(message.contains("failed"), "{message}");
        assert!(message.contains("make regression"), "{message}");
    }

    /// The newest execution is the one that decides, even when the evidence
    /// cites an older failed one: a repair followed by a passing rerun is a
    /// satisfied contract.
    #[test]
    fn a_passing_rerun_satisfies_the_declared_test_command_after_a_failure() {
        let requirements = [item(
            "R1",
            RequirementKind::Tests,
            "the suite must pass",
            Some("make regression"),
        )];
        let accounts = [account("R1", AccountStatus::Done, "call_id:call-1")];
        let runs = [
            run("make regression", false, 1, "call-1"),
            run("make regression", true, 2, "call-2"),
        ];
        let decision = accept_with(
            &requirements,
            &accounts,
            &runs,
            1,
            &absent,
            &unknown_literal,
        );
        let records = accept_verified(decision);
        assert_eq!(records[0].call_id.as_deref(), Some("call-2"));
    }

    #[test]
    fn a_tests_requirement_without_a_declared_run_refuses() {
        let requirements = [item(
            "R1",
            RequirementKind::Tests,
            "the suite must pass",
            Some("make regression"),
        )];
        let accounts = [account("R1", AccountStatus::Done, "I ran the tests")];
        let decision = accept_with(&requirements, &accounts, &[], 1, &absent, &unknown_literal);
        let ScopeDecision::Refuse(message) = decision else {
            panic!("a tests requirement was satisfied without a run");
        };
        assert!(message.contains("make regression"), "{message}");
        assert!(message.contains("no passing run"), "{message}");
    }

    #[test]
    fn a_failed_declared_test_command_refuses_a_done_claim() {
        let requirements = [item(
            "R1",
            RequirementKind::Tests,
            "the suite must pass",
            Some("make regression"),
        )];
        let accounts = [account("R1", AccountStatus::Done, "call_id:call-3")];
        let failed = [run("make regression", false, 1, "call-3")];
        let decision = accept_with(
            &requirements,
            &accounts,
            &failed,
            1,
            &absent,
            &unknown_literal,
        );
        assert!(matches!(decision, ScopeDecision::Refuse(message) if message.contains("failed")));
    }

    #[test]
    fn a_stale_declared_test_command_refuses_a_done_claim() {
        let requirements = [item(
            "R1",
            RequirementKind::Tests,
            "the suite must pass",
            Some("make regression"),
        )];
        let accounts = [account("R1", AccountStatus::Done, "call_id:call-3")];
        let passed = [run("make regression", true, 1, "call-3")];
        let decision = accept_with(
            &requirements,
            &accounts,
            &passed,
            2,
            &absent,
            &unknown_literal,
        );
        assert!(
            matches!(decision, ScopeDecision::Refuse(message) if message.contains("last passed at workspace version"))
        );
    }

    /// Requirements persisted before `tests` required a `target` cannot be
    /// matched to a run. That is not a pass with a boundary: the model must
    /// repair the declaration or report the real obstruction.
    #[test]
    fn a_legacy_tests_requirement_without_a_target_is_refused() {
        let requirements = [item(
            "R1",
            RequirementKind::Tests,
            "the suite must pass",
            None,
        )];
        let accounts = [account("R1", AccountStatus::Done, "call_id:call-9")];
        let passed = [run("make regression", true, 1, "call-9")];
        let decision = accept_with(
            &requirements,
            &accounts,
            &passed,
            1,
            &absent,
            &unknown_literal,
        );
        let ScopeDecision::Refuse(message) = decision else {
            panic!("a targetless tests requirement cannot settle success: {decision:?}");
        };
        assert!(
            message.contains("without a declared test command"),
            "{message}"
        );
    }

    /// A `named` requirement is a model judgement: a delivered account is the
    /// completion contract. It is neither refused nor warned about, and the
    /// record keeps the difference from a mechanically verified requirement.
    #[test]
    fn a_delivered_named_requirement_is_reported_without_a_warning() {
        let requirements = [item(
            "R1",
            RequirementKind::Named,
            "用中文总结每个类别的金额、总计和测试结果",
            None,
        )];
        let accounts = [account("R1", AccountStatus::Done, "已用中文总结并交付")];
        let decision = accept_with(&requirements, &accounts, &[], 0, &absent, &unknown_literal);
        match decision {
            ScopeDecision::Accept {
                status: Some(VerificationStatus::Reported),
                warnings,
                records,
            } => {
                assert!(warnings.is_empty(), "{warnings:?}");
                assert_eq!(records.len(), 1);
                assert_eq!(records[0].state, VerificationRecordState::Reported);
                assert_eq!(
                    records[0].requirement_text.as_deref(),
                    Some("用中文总结每个类别的金额、总计和测试结果")
                );
                assert_eq!(records[0].kind, "deliverable");
            }
            other => panic!("a delivered model judgement is a normal completion: {other:?}"),
        }
    }

    /// `unverifiable` is the model's own explicit boundary. It is not a
    /// successful settlement: the requirement was not delivered on the
    /// model's account and has no mechanical evidence.
    #[test]
    fn an_explicitly_unverifiable_named_requirement_is_refused() {
        let requirements = [item("R1", RequirementKind::Named, "页面视觉效果", None)];
        let accounts = [account(
            "R1",
            AccountStatus::Unverifiable,
            "no executable check exists",
        )];
        let decision = accept_with(&requirements, &accounts, &[], 0, &absent, &unknown_literal);
        let ScopeDecision::Refuse(message) = decision else {
            panic!("an explicit boundary cannot settle success: {decision:?}");
        };
        assert!(message.contains("unverifiable"), "{message}");
        assert!(message.contains("R1"), "{message}");
    }

    /// A mechanical requirement and a delivered model judgement aggregate to
    /// `Reported`, not to an evidence gap: every check that applies held, and
    /// the remaining requirement is complete under its own contract.
    #[test]
    fn a_verified_check_and_a_reported_delivery_aggregate_as_reported() {
        let requirements = [
            item("R1", RequirementKind::Artifact, "report", Some("done.txt")),
            item("R2", RequirementKind::Named, "中文总结", None),
        ];
        let accounts = [
            account("R1", AccountStatus::Done, "created done.txt"),
            account("R2", AccountStatus::Done, "总结已交付"),
        ];
        let present = |_: &str, _: ArtifactCheck| ArtifactState::Present;
        let decision = accept_with(&requirements, &accounts, &[], 0, &present, &unknown_literal);
        match decision {
            ScopeDecision::Accept {
                status: Some(VerificationStatus::Reported),
                warnings,
                records,
            } => {
                assert!(warnings.is_empty(), "{warnings:?}");
                assert_eq!(records[0].state, VerificationRecordState::Verified);
                assert_eq!(records[1].state, VerificationRecordState::Reported);
            }
            other => panic!("expected a reported acceptance, got {other:?}"),
        }
    }

    /// A reported delivery never masks a requirement whose evidence
    /// contradicts its account.
    #[test]
    fn a_reported_delivery_cannot_mask_a_contradicted_requirement() {
        let requirements = [
            item("R1", RequirementKind::Named, "中文总结", None),
            item("R2", RequirementKind::Artifact, "report", Some("done.txt")),
        ];
        let accounts = [
            account("R1", AccountStatus::Done, "总结已交付"),
            account("R2", AccountStatus::Done, "created done.txt"),
        ];
        let decision = accept_with(&requirements, &accounts, &[], 0, &absent, &unknown_literal);
        let ScopeDecision::Refuse(message) = decision else {
            panic!("a contradicted artifact must still refuse completion: {decision:?}");
        };
        assert!(message.contains("R2"), "{message}");
        assert!(message.contains("does not exist"), "{message}");
    }

    /// Several model judgements aggregate to one normal `Reported`
    /// completion; their number never turns into a warning.
    #[test]
    fn several_reported_deliveries_stay_normal_completions() {
        let requirements = [
            item("R1", RequirementKind::Named, "中文总结", None),
            item("R2", RequirementKind::Named, "英文摘要", None),
            item("R3", RequirementKind::Named, "架构说明", None),
        ];
        let accounts = [
            account("R1", AccountStatus::Done, "delivered"),
            account("R2", AccountStatus::Done, "delivered"),
            account("R3", AccountStatus::Done, "delivered"),
        ];
        let decision = accept_with(&requirements, &accounts, &[], 0, &absent, &unknown_literal);
        match decision {
            ScopeDecision::Accept {
                status: Some(VerificationStatus::Reported),
                warnings,
                records,
            } => {
                assert!(warnings.is_empty(), "{warnings:?}");
                assert!(
                    records
                        .iter()
                        .all(|record| record.state == VerificationRecordState::Reported)
                );
            }
            other => panic!("several model judgements are still a normal completion: {other:?}"),
        }
    }

    /// An explicit `unverifiable` account is a boundary for work the runtime
    /// cannot prove. It is never an exemption from a fact the runtime can
    /// observe: a `tests` requirement with no recorded run still refuses.
    #[test]
    fn an_unverifiable_account_cannot_excuse_a_missing_test_run() {
        let requirements = [item(
            "R1",
            RequirementKind::Tests,
            "the suite must pass",
            Some("make regression"),
        )];
        let accounts = [account(
            "R1",
            AccountStatus::Unverifiable,
            "the suite could not be run",
        )];
        let decision = accept_with(&requirements, &accounts, &[], 0, &absent, &unknown_literal);
        let ScopeDecision::Refuse(message) = decision else {
            panic!("unverifiable excused a missing test run: {decision:?}");
        };
        assert!(message.contains("make regression"), "{message}");
        assert!(message.contains("no passing run"), "{message}");
    }

    /// The same boundary cannot excuse a missing artifact.
    #[test]
    fn an_unverifiable_account_cannot_excuse_a_missing_artifact() {
        let requirements = [item(
            "R1",
            RequirementKind::Artifact,
            "report",
            Some("done.txt"),
        )];
        let accounts = [account(
            "R1",
            AccountStatus::Unverifiable,
            "could not check the file",
        )];
        let decision = accept_with(&requirements, &accounts, &[], 0, &absent, &unknown_literal);
        let ScopeDecision::Refuse(message) = decision else {
            panic!("unverifiable excused a missing artifact: {decision:?}");
        };
        assert!(message.contains("does not exist"), "{message}");
    }

    /// A registered acceptance check is mechanical. `unverifiable` cannot
    /// replace a passing run of that check.
    #[test]
    fn an_unverifiable_account_cannot_excuse_a_registered_check() {
        let mut registered = item(
            "R1",
            RequirementKind::Named,
            "the database has no demo accounts",
            None,
        );
        registered.verification = Some(leveler_coding_workflow::RequirementVerification {
            fingerprint: "v1:check".to_string(),
            registered_by: "call-commit".to_string(),
        });
        let accounts = [account(
            "R1",
            AccountStatus::Unverifiable,
            "the check could not be run",
        )];
        let decision = accept_with(&[registered], &accounts, &[], 0, &absent, &unknown_literal);
        let ScopeDecision::Refuse(message) = decision else {
            panic!("unverifiable excused a registered check: {decision:?}");
        };
        assert!(message.contains("registered check"), "{message}");
    }

    /// Auto-binding picks the newest matching execution. A model that cites an
    /// older one is refused: the newest run is the command's current state.
    #[test]
    fn a_cited_id_that_is_not_the_latest_matching_execution_is_refused() {
        let mut registered = item(
            "R1",
            RequirementKind::Named,
            "the database has no demo accounts",
            None,
        );
        registered.verification = Some(leveler_coding_workflow::RequirementVerification {
            fingerprint: "v1:check".to_string(),
            registered_by: "call-commit".to_string(),
        });
        let mut older = run("registered", true, 0, "call-check-1");
        older.check_start = Some(crate::executor::goal_verification::RegisteredCheckStart {
            fingerprint: "v1:check".to_string(),
            registrations: vec!["call-commit".to_string()],
            order: 7,
            mutation_ops: 0,
        });
        let mut newest = run("registered", true, 0, "call-check-2");
        newest.check_start = Some(crate::executor::goal_verification::RegisteredCheckStart {
            fingerprint: "v1:check".to_string(),
            registrations: vec!["call-commit".to_string()],
            order: 8,
            mutation_ops: 0,
        });
        let accounts = [RequirementAccount {
            id: "R1".to_string(),
            status: AccountStatus::Done,
            evidence: Some("ran it".to_string()),
            check_call_id: Some("call-check-1".to_string()),
        }];
        let decision = accept_with(
            &[registered],
            &accounts,
            &[older, newest],
            0,
            &absent,
            &unknown_literal,
        );
        let ScopeDecision::Refuse(message) = decision else {
            panic!("an older citation was accepted: {decision:?}");
        };
        assert!(
            message.contains("cite the latest matching execution"),
            "the refusal must name the stale citation: {message}"
        );
    }

    /// A reported delivery never masks a requirement whose evidence is
    /// missing: the goal stays active until that requirement is either
    /// evidenced or reported blocked.
    #[test]
    fn a_reported_delivery_does_not_mask_an_unverified_requirement() {
        let requirements = [
            item("R1", RequirementKind::Named, "中文总结", None),
            item("R2", RequirementKind::Named, "视觉检查", None),
        ];
        let accounts = [
            account("R1", AccountStatus::Done, "总结已交付"),
            account("R2", AccountStatus::Unverifiable, "no executable check"),
        ];
        let decision = accept_with(&requirements, &accounts, &[], 0, &absent, &unknown_literal);
        let ScopeDecision::Refuse(message) = decision else {
            panic!("a reported delivery cannot cover an unverified requirement: {decision:?}");
        };
        assert!(message.contains("R2"), "{message}");
    }

    /// The reported contract is a delivery. When the terminal has no final
    /// answer, the delivery fact is false and the record must say so.
    #[test]
    fn a_reported_delivery_without_a_final_answer_becomes_unverified() {
        let mut report = VerificationReport::new(
            VerificationStatus::Reported,
            vec![
                record(
                    &item("R1", RequirementKind::Named, "总结", None),
                    VerificationRecordState::Reported,
                    "delivered on the model's account".to_string(),
                    None,
                    0,
                ),
                record(
                    &item("R2", RequirementKind::Artifact, "report", Some("done.txt")),
                    VerificationRecordState::Verified,
                    "verified against the current workspace".to_string(),
                    None,
                    0,
                ),
            ],
        );
        settle_reported_delivery(&mut report, false);
        assert_eq!(report.status, VerificationStatus::Unverified);
        assert_eq!(report.records[0].state, VerificationRecordState::Unverified);
        assert!(
            report.records[0].detail.contains("no final answer"),
            "{}",
            report.records[0].detail
        );
        assert_eq!(report.records[1].state, VerificationRecordState::Verified);
        assert_eq!(
            report.records[1].detail,
            "verified against the current workspace"
        );
    }

    #[test]
    fn a_delivered_reported_report_is_left_intact() {
        let mut report = VerificationReport::new(
            VerificationStatus::Reported,
            vec![record(
                &item("R1", RequirementKind::Named, "总结", None),
                VerificationRecordState::Reported,
                "delivered on the model's account".to_string(),
                None,
                0,
            )],
        );
        settle_reported_delivery(&mut report, true);
        assert_eq!(report.status, VerificationStatus::Reported);
        assert_eq!(report.records[0].state, VerificationRecordState::Reported);
    }

    #[test]
    fn constraints_are_not_owed_and_need_no_account() {
        let requirements = [item(
            "R1",
            RequirementKind::Constraint,
            "keep the public API stable",
            None,
        )];
        let decision = accept_with(&requirements, &[], &[], 0, &absent, &unknown_literal);
        assert_eq!(
            decision,
            ScopeDecision::Accept {
                status: None,
                warnings: Vec::new(),
                records: Vec::new(),
            }
        );
    }

    #[test]
    fn a_waived_requirement_is_not_owed() {
        let mut waived = item("R1", RequirementKind::Named, "docs", None);
        waived.state = RequirementState::Waived;
        let decision = accept_with(&[waived], &[], &[], 0, &absent, &unknown_literal);
        assert_eq!(
            decision,
            ScopeDecision::Accept {
                status: None,
                warnings: Vec::new(),
                records: Vec::new(),
            }
        );
    }

    #[test]
    fn duplicate_accounts_for_one_id_are_refused() {
        let requirements = [item("R1", RequirementKind::Named, "docs", None)];
        let accounts = [
            account("R1", AccountStatus::Done, "first"),
            account("R1", AccountStatus::Done, "second"),
        ];
        let decision = accept_with(&requirements, &accounts, &[], 0, &absent, &unknown_literal);
        assert!(
            matches!(decision, ScopeDecision::Refuse(message) if message.contains("more than once"))
        );
    }

    #[test]
    fn the_accounting_shape_is_validated() {
        // Evidence text is optional: the runtime records its own fact when the
        // model does not restate one.
        let arguments = serde_json::json!({"requirements": [{"id": "R1", "status": "done"}]});
        let parsed = parse_accounting(&arguments, 1)
            .expect("parses")
            .expect("present");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].evidence, None);
        let arguments =
            serde_json::json!({"requirements": [{"id": "", "status": "done", "evidence": "x"}]});
        assert!(parse_accounting(&arguments, 1).is_err());
        let arguments = serde_json::json!({"requirements": [
            {"id": "R1", "status": "done", "evidence": "created it"}
        ]});
        assert_eq!(
            parse_accounting(&arguments, 1)
                .expect("parses")
                .expect("present")
                .len(),
            1
        );
        let arguments = serde_json::json!({"requirements": (0..21)
            .map(|index| serde_json::json!({
                "id": format!("R{index}"),
                "status": "done",
                "evidence": "done",
            }))
            .collect::<Vec<_>>()});
        assert!(parse_accounting(&arguments, 1).is_err());
        // `check_call_id` is the raw tool-call id. A command or the
        // `call_id:` citation form is not an id and would never resolve.
        let arguments = serde_json::json!({"requirements": [{
            "id": "R1",
            "status": "done",
            "check_call_id": "call_id:sh record-once.sh"
        }]});
        assert!(parse_accounting(&arguments, 1).is_err());
        let arguments = serde_json::json!({"requirements": [{
            "id": "R1",
            "status": "done",
            "check_call_id": "call_ab12"
        }]});
        assert_eq!(
            parse_accounting(&arguments, 1)
                .expect("parses")
                .expect("present")[0]
                .check_call_id
                .as_deref(),
            Some("call_ab12")
        );
    }
}
