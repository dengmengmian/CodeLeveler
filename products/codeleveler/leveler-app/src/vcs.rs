//! Shipping an agent's changes: branch → commit → push → PR.

use tokio_util::sync::CancellationToken;

use leveler_model::ModelRef;
use leveler_vcs::{GitWorkflow, WorkflowOptions, WorkflowOutcome, slugify};

use crate::{AppError, Application};

/// What to do with the changes after a successful run.
#[derive(Debug, Clone, Default)]
pub struct ShipOptions {
    /// Explicit branch name (else auto-generated from the goal when needed).
    pub branch: Option<String>,
    pub commit: bool,
    pub push: bool,
    pub open_pr: bool,
    pub pr_base: Option<String>,
}

impl ShipOptions {
    /// Whether any VCS action was requested.
    pub fn any(&self) -> bool {
        self.commit || self.push || self.open_pr
    }
}

/// The result of a delivery attempt, success or not.
///
/// Delivery is a sequence, and a later step can fail after an earlier one
/// landed. Reporting only an error discarded that: a failed push looked
/// identical to a run that never committed, even though the commit was on disk.
/// Every caller — the JSONL stream, the terminal summary and the exit code — now
/// reads this one value, so they cannot disagree about what happened.
#[derive(Debug)]
pub struct ShipReport {
    /// Work that actually completed. Always present, possibly all-default.
    pub steps: WorkflowOutcome,
    /// `None` when every requested step succeeded.
    pub failure: Option<ShipFailure>,
}

/// Where delivery stopped, and why.
#[derive(Debug)]
pub struct ShipFailure {
    /// Human-readable cause for the terminal and the event stream.
    pub message: String,
    /// The requested PR was never created even though every earlier step
    /// succeeded. This is a distinct outcome from a git error: the push is
    /// known to have happened, only the PR is missing.
    pub missing_pull_request: bool,
}

impl ShipReport {
    /// True when every requested step completed.
    pub fn succeeded(&self) -> bool {
        self.failure.is_none()
    }

    /// Turn a failed report into the error the caller propagates.
    ///
    /// Returns `None` for a successful report, so a caller cannot accidentally
    /// fail a run that delivered.
    pub fn into_error(self) -> Option<String> {
        self.failure.map(|failure| failure.message)
    }
}

impl Application {
    fn delivery_options(
        &self,
        goal: &str,
        modified_files: &[String],
        options: &ShipOptions,
    ) -> WorkflowOptions {
        let title = commit_title(goal);
        let body = commit_body(goal, modified_files);

        // Any VCS action implies a dedicated branch unless the user chose one.
        let branch = options
            .branch
            .clone()
            .or_else(|| options.any().then(|| format!("leveler/{}", slugify(goal))));

        WorkflowOptions {
            branch,
            commit_message: commit_message(
                &title,
                &body,
                self.config.snapshot().loaded.vcs_co_author,
            ),
            commit: options.commit,
            stage_paths: modified_files.to_vec(),
            push: options.push,
            remote: "origin".to_string(),
            open_pr: options.open_pr,
            pr_title: title,
            pr_body: body,
            pr_base: options.pr_base.clone(),
        }
    }

    /// Explicit local paths only. Automatic publication needs a pre-task
    /// baseline and the tool witnesses supplied to deliver_changes.
    pub async fn ship_changes(
        &self,
        goal: &str,
        modified_files: &[String],
        _model: &ModelRef,
        options: &ShipOptions,
        cancellation: CancellationToken,
    ) -> Result<WorkflowOutcome, AppError> {
        let workflow_options = self.delivery_options(goal, modified_files, options);

        let workflow = GitWorkflow::with_environment(
            self.layout
                .require_workspace()
                .map_err(|error| AppError::NotFound(error.to_string()))?,
            self.environment.clone(),
        );
        Ok(workflow.run(&workflow_options, &cancellation).await?)
    }
}

pub use leveler_vcs::{DeliveryBase, DeliveryFacts, Effect};

impl Application {
    pub async fn begin_delivery(
        &self,
        options: &ShipOptions,
        cancel: &CancellationToken,
    ) -> Result<DeliveryBase, String> {
        let root = self
            .layout
            .require_workspace()
            .map_err(|_| "delivery requires a workspace")?;
        GitWorkflow::with_environment(root, self.environment.clone())
            .delivery_base(options.push.then_some("origin"), cancel)
            .await
            .map_err(delivery_baseline_error)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn deliver_changes(
        &self,
        goal: &str,
        modified_files: &[String],
        options: &ShipOptions,
        base: Result<DeliveryBase, String>,
        diffs: &[String],
        facts: &mut DeliveryFacts,
        cancellation: CancellationToken,
    ) -> ShipReport {
        facts.commit = Effect::Skipped;
        if options.push {
            facts.push = Effect::Skipped;
        }
        if options.open_pr {
            facts.pr = Effect::Skipped;
        }
        let base = match base {
            Ok(base) => base,
            Err(message) => {
                facts.interrupted = cancellation.is_cancelled();
                return ShipReport {
                    steps: WorkflowOutcome::default(),
                    failure: Some(ShipFailure {
                        message,
                        missing_pull_request: false,
                    }),
                };
            }
        };
        let workflow_options = self.delivery_options(goal, modified_files, options);

        let workspace = match self.layout.require_workspace() {
            Ok(workspace) => workspace,
            Err(error) => {
                return ShipReport {
                    steps: WorkflowOutcome::default(),
                    failure: Some(ShipFailure {
                        message: AppError::NotFound(error.to_string()).to_string(),
                        missing_pull_request: false,
                    }),
                };
            }
        };
        let workflow = GitWorkflow::with_environment(workspace, self.environment.clone());

        let verify = |path: &str, before: &str, after: &str| {
            // Match the exact host-generated diff against the staged objects.
            // Unknown mutations and multi-step edits without an exact witness
            // require review; a modified path alone is never sufficient.
            leveler_tools::tools::applied_diff::file_diff(path, before, after)
                .is_some_and(|actual| diffs.contains(&actual))
        };
        match workflow
            .deliver(&base, &workflow_options, &cancellation, facts, verify)
            .await
        {
            Ok(steps) => ShipReport {
                steps,
                failure: None,
            },
            Err(partial) => ShipReport {
                steps: partial.steps,
                failure: Some(ShipFailure {
                    message: match partial.error {
                        leveler_vcs::VcsError::Delivery(reason) => {
                            format!("automatic delivery stopped: {reason}")
                        }
                        _ => String::from(concat!(
                            "Git delivery was not confirmed. ",
                            "Inspect the local branch and remote before retrying."
                        )),
                    },
                    missing_pull_request: options.open_pr
                        && facts.push == Effect::Succeeded
                        && facts.pr != Effect::Unknown,
                }),
            },
        }
    }
}

/// A concise, imperative commit title from the goal (<= 72 chars).
/// Keep the typed delivery reason. Replacing every baseline failure with one
/// generic sentence hid a detached HEAD, a busy repository, and an ambiguous
/// remote from both the operator and the JSONL error field.
pub(crate) fn delivery_baseline_error(error: leveler_vcs::VcsError) -> String {
    error.to_string()
}

fn commit_title(goal: &str) -> String {
    let first = goal
        .lines()
        .next()
        .unwrap_or(goal)
        .split(['.', '\n'])
        .next()
        .unwrap_or(goal)
        .trim();
    let mut title = first.to_string();
    if title.len() > 72 {
        title = leveler_core::truncate_head_bytes(&title, 69, "…");
    }
    title
}

fn commit_body(goal: &str, modified_files: &[String]) -> String {
    let mut s = String::new();
    s.push_str(goal.trim());
    s.push_str("\n\n");
    if !modified_files.is_empty() {
        s.push_str("Files changed:\n");
        for f in modified_files {
            s.push_str(&format!("- {f}\n"));
        }
        s.push('\n');
    }
    s.push_str("Verification: unknown (no independent verification evidence attached).\n");
    s
}

fn commit_message(title: &str, body: &str, co_author: bool) -> String {
    let mut message = format!("{title}\n\n{body}");
    if co_author {
        // Stable tool identity only. Model/provider names are mutable runtime
        // details and must not leak into permanent commit attribution.
        message.push_str("\n\nCo-Authored-By: CodeLeveler <noreply@codeleveler.com>");
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baseline_failure_keeps_the_coded_delivery_reason() {
        let message = delivery_baseline_error(leveler_vcs::VcsError::Delivery(
            "ambiguous remote configuration".to_owned(),
        ));
        assert!(
            message.contains("ambiguous remote configuration"),
            "{message}"
        );
        assert!(
            !message.contains("cannot establish a clean Git delivery baseline"),
            "{message}"
        );
    }

    #[test]
    fn title_takes_first_sentence_and_bounds_length() {
        assert_eq!(
            commit_title("Add cancel order. And more."),
            "Add cancel order"
        );
        let long = "x".repeat(100);
        assert!(commit_title(&long).chars().count() <= 70);
    }

    #[test]
    fn body_lists_files_and_verification() {
        let b = commit_body("goal", &["a.rs".into()]);
        assert!(b.contains("- a.rs"));
        assert!(!b.contains("Verification: passed"));
        assert!(b.contains("Verification: unknown"));
    }

    #[test]
    fn commit_message_adds_stable_co_author_by_default() {
        let message = commit_message("feat: goal", "body", true);
        assert!(message.ends_with("Co-Authored-By: CodeLeveler <noreply@codeleveler.com>"));
        assert!(!message.contains("deepseek"));
        assert!(!message.contains("model"));
    }

    #[test]
    fn commit_message_omits_co_author_when_disabled() {
        let message = commit_message("feat: goal", "body", false);
        assert!(!message.contains("Co-Authored-By:"));
    }
}
