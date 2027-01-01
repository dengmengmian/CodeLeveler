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
    /// Commit / push / open a PR for the changes produced by a run.
    ///
    /// Returns [`ShipReport`] rather than `Result`: a delivery that failed
    /// halfway still has facts worth keeping, and the caller decides what to do
    /// with them. A repository that cannot be reached at all is reported as a
    /// `ShipFailure` with default steps, not as an `AppError` — it is a delivery
    /// outcome, not a broken application.
    pub async fn ship_changes(
        &self,
        goal: &str,
        modified_files: &[String],
        _model: &ModelRef,
        options: &ShipOptions,
        cancellation: CancellationToken,
    ) -> ShipReport {
        let title = commit_title(goal);
        let body = commit_body(goal, modified_files);

        // Any VCS action implies a dedicated branch unless the user chose one.
        let branch = options
            .branch
            .clone()
            .or_else(|| options.any().then(|| format!("leveler/{}", slugify(goal))));

        let workflow_options = WorkflowOptions {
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
        };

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

        let report = match workflow.run(&workflow_options, &cancellation).await {
            Ok(steps) => ShipReport {
                steps,
                failure: None,
            },
            Err(partial) => ShipReport {
                steps: partial.steps,
                failure: Some(ShipFailure {
                    message: partial.error.to_string(),
                    missing_pull_request: false,
                }),
            },
        };

        // A push that succeeded without the requested PR is a failure of the PR
        // step alone. It is detected HERE because the workflow treats a missing
        // `gh`/PR as a note rather than an error — the earlier steps are known
        // to have succeeded, so this is evidence, not a guess about the network.
        if report.failure.is_none() && options.open_pr && report.steps.pr_url.is_none() {
            return ShipReport {
                steps: report.steps,
                failure: Some(ShipFailure {
                    message: "ship failed: the requested pull request was not created".to_string(),
                    missing_pull_request: true,
                }),
            };
        }
        report
    }
}

/// A concise, imperative commit title from the goal (<= 72 chars).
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
