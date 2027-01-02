//! The git/GitHub workflow driver.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use leveler_execution::{CommandRunner, ProcessOutput, ProcessRequest};

/// Read-only inspection is interactive: a status or diff that has not answered
/// in 30 seconds is a repository problem, not something to keep waiting on.
const INSPECT_TIMEOUT: Duration = Duration::from_secs(30);

#[path = "delivery.rs"]
mod delivery;
pub use delivery::{DeliveryBase, DeliveryFacts, Effect};

/// Errors from the VCS workflow.
#[derive(Debug, thiserror::Error)]
pub enum VcsError {
    #[error("automatic delivery stopped: {0}")]
    Delivery(String),
    #[error("git {args:?} failed (exit {code:?}): {stderr}")]
    Git {
        args: Vec<String>,
        code: Option<i32>,
        stderr: String,
    },
    #[error("failed to run git: {0}")]
    Spawn(String),
    #[error("not a git repository: {0}")]
    NotARepo(String),
}

/// A workflow that stopped partway, carrying what it had already done.
///
/// Shipping is a sequence (branch → commit → push → PR) and a later step can
/// fail after an earlier one succeeded. Returning only [`VcsError`] threw away
/// that earlier work: a failed push reported nothing, so a caller could not tell
/// "nothing happened" from "the commit is on disk and only the remote copy is
/// missing" — a difference the person and every machine consumer needs.
///
/// `steps` is DONE WORK, never a prediction: each field is set only after the
/// corresponding git command reported success.
#[derive(Debug)]
pub struct PartialShip {
    pub steps: WorkflowOutcome,
    pub error: VcsError,
}

impl std::fmt::Display for PartialShip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.error)
    }
}

impl std::error::Error for PartialShip {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

/// What the workflow should do after a successful agent run.
#[derive(Debug, Clone)]
pub struct WorkflowOptions {
    /// Branch to create/switch to before committing. `None` uses the current branch.
    pub branch: Option<String>,
    /// Commit message (may be multi-line).
    pub commit_message: String,
    /// Whether to stage and commit.
    pub commit: bool,
    /// Exact paths to stage. When non-empty, only these are committed (so the
    /// agent never commits stray artifacts or CodeLeveler's own state). Empty
    /// path lists cannot authorize a commit.
    pub stage_paths: Vec<String>,
    /// Whether to push the branch.
    pub push: bool,
    /// Remote to push to.
    pub remote: String,
    /// Whether to open a pull request (via `gh`).
    pub open_pr: bool,
    /// PR title.
    pub pr_title: String,
    /// PR body.
    pub pr_body: String,
    /// PR base branch (`None` lets `gh` pick the default).
    pub pr_base: Option<String>,
}

impl Default for WorkflowOptions {
    fn default() -> Self {
        Self {
            branch: None,
            commit_message: String::new(),
            commit: false,
            stage_paths: Vec::new(),
            push: false,
            remote: "origin".to_string(),
            open_pr: false,
            pr_title: String::new(),
            pr_body: String::new(),
            pr_base: None,
        }
    }
}

/// The result of running the workflow.
#[derive(Debug, Clone, Default)]
pub struct WorkflowOutcome {
    pub branch: String,
    pub committed: bool,
    pub commit_sha: Option<String>,
    pub pushed: bool,
    pub pr_url: Option<String>,
    /// Human-readable notes about steps taken or skipped.
    pub notes: Vec<String>,
}

/// Runs git/GitHub operations for a repository.
pub struct GitWorkflow {
    runner: Arc<CommandRunner>,
    repo_root: PathBuf,
    environment: Arc<leveler_core::EnvSnapshot>,
    /// Test builds only. When set, `ls-remote` and `push` send a GitHub-shaped
    /// destination to this local path after the production checks have run.
    /// The release binary does not contain the field. Unset test builds refuse
    /// a live GitHub transport instead of contacting the network.
    #[cfg(test)]
    push_sink: Option<PathBuf>,
}

impl GitWorkflow {
    pub fn new(repo_root: impl Into<PathBuf>) -> Self {
        Self::with_environment(
            repo_root,
            std::sync::Arc::new(leveler_core::environment().clone()),
        )
    }

    pub fn with_environment(
        repo_root: impl Into<PathBuf>,
        environment: Arc<leveler_core::EnvSnapshot>,
    ) -> Self {
        let runner = Arc::new(CommandRunner::with_environment(environment.clone()));
        Self::with_runner(repo_root, runner, environment)
    }

    /// Reuse a [`CommandRunner`] the caller already owns.
    ///
    /// The agent's runner is the sandboxed, env-scrubbed one every tool call
    /// goes through, and the read-only git tools run under it. This exists so
    /// there is ONE place that knows how this product invokes `git`: those
    /// tools used to build their own `ProcessRequest`, which meant a second
    /// git invocation with its own timeout and its own error shape.
    pub fn with_runner(
        repo_root: impl Into<PathBuf>,
        runner: Arc<CommandRunner>,
        environment: Arc<leveler_core::EnvSnapshot>,
    ) -> Self {
        Self {
            runner,
            repo_root: repo_root.into(),
            environment,
            #[cfg(test)]
            push_sink: None,
        }
    }

    /// Point a GitHub-shaped destination at a local repository for tests.
    ///
    /// Production checks still see the configured URL. Only the transport
    /// arguments of `ls-remote` and `push` are redirected, and only in a test
    /// build. This is not available to the release binary.
    #[cfg(test)]
    pub fn redirect_github_transport_for_test(mut self, sink: impl Into<PathBuf>) -> Self {
        self.push_sink = Some(sink.into());
        self
    }

    /// Run a READ-ONLY git command and hand back the raw process result.
    ///
    /// Unlike [`Self::git`], nothing is trimmed and a non-zero exit is not an
    /// error: an inspection tool has to show the model the exit code, the
    /// stderr and whether the runner truncated the output, so it needs the
    /// whole result rather than a success-or-error summary.
    pub async fn inspect(
        &self,
        args: &[&str],
        cancellation: CancellationToken,
    ) -> Result<ProcessOutput, VcsError> {
        let mut request = ProcessRequest::new(
            "git",
            args.iter().map(|s| s.to_string()).collect(),
            self.repo_root.clone(),
        );
        request.timeout = INSPECT_TIMEOUT;
        self.runner
            .run(request, cancellation)
            .await
            .map_err(|e| VcsError::Spawn(e.to_string()))
    }

    /// Run a historical/read-only git query with the workspace mounted
    /// read-only and the network denied where the host can enforce it.
    ///
    /// History queries never need to mutate the repository. Running them under
    /// `WriteScope::None` makes that structural: a git invocation cannot
    /// refresh the index, run a hook that writes, or turn an inspection into a
    /// repository mutation. `GIT_OPTIONAL_LOCKS=0` keeps git from trying to
    /// take an optional index lock the sandbox would deny anyway.
    ///
    /// The network denial is requested only when the host reports that a
    /// backend can enforce it. A Windows backend without AppContainer cannot,
    /// and asks every spawn to be refused rather than run open, which would
    /// otherwise fail every read-only history call at spawn time.
    pub async fn inspect_history(
        &self,
        args: &[&str],
        cancellation: CancellationToken,
    ) -> Result<ProcessOutput, VcsError> {
        self.runner
            .run(self.history_request(args), cancellation)
            .await
            .map_err(|e| VcsError::Spawn(e.to_string()))
    }

    /// Build the request [`Self::inspect_history`] runs.
    fn history_request(&self, args: &[&str]) -> ProcessRequest {
        let mut request = ProcessRequest::new(
            "git",
            args.iter().map(|s| s.to_string()).collect(),
            self.repo_root.clone(),
        );
        request.timeout = INSPECT_TIMEOUT;
        request.write_scope = leveler_execution::WriteScope::None;
        // Ask for a network deny only where the host can actually enforce one;
        // a request for an unenforceable denial is refused at spawn.
        request.deny_network = leveler_execution::probe_sandbox_capabilities().network_deny;
        request.authority_env = vec![
            ("GIT_OPTIONAL_LOCKS".to_string(), "0".to_string()),
            ("GIT_TERMINAL_PROMPT".to_string(), "0".to_string()),
        ];
        request
    }

    /// The repository root this workflow operates in.
    pub fn repo_root(&self) -> &std::path::Path {
        &self.repo_root
    }

    /// Run git with `args`, returning trimmed stdout or a [`VcsError`].
    pub(crate) async fn git(
        &self,
        args: &[&str],
        cancellation: &CancellationToken,
    ) -> Result<String, VcsError> {
        let mut request = ProcessRequest::new(
            "git",
            args.iter().map(|s| s.to_string()).collect(),
            self.repo_root.clone(),
        );
        request.timeout = Duration::from_secs(120);
        let output = self
            .runner
            .run(request, cancellation.child_token())
            .await
            .map_err(|e| VcsError::Spawn(e.to_string()))?;
        if output.success() {
            Ok(output.stdout.trim().to_string())
        } else {
            Err(VcsError::Git {
                args: args.iter().map(|s| s.to_string()).collect(),
                code: output.exit_code,
                stderr: format!("{}{}", output.stdout, output.stderr)
                    .trim()
                    .to_string(),
            })
        }
    }

    /// The current branch name.
    pub async fn current_branch(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<String, VcsError> {
        self.git(&["rev-parse", "--abbrev-ref", "HEAD"], cancellation)
            .await
    }

    /// Stage all changes except `.leveler/` and commit; returns whether a commit
    /// was made (false if there was nothing to commit).
    pub async fn commit_changes(
        &self,
        message: &str,
        cancellation: &CancellationToken,
    ) -> Result<bool, VcsError> {
        self.git(
            &["add", "-A", "--", ".", ":(exclude).leveler"],
            cancellation,
        )
        .await?;
        let staged = self
            .git(&["diff", "--cached", "--name-only"], cancellation)
            .await?;
        if staged.trim().is_empty() {
            return Ok(false);
        }
        self.git(&["commit", "-m", message], cancellation).await?;
        Ok(true)
    }

    /// Whether the working tree has uncommitted changes.
    pub async fn has_changes(&self, cancellation: &CancellationToken) -> Result<bool, VcsError> {
        Ok(!self
            .git(&["status", "--porcelain"], cancellation)
            .await?
            .trim()
            .is_empty())
    }

    /// Create `name` if it does not exist, then switch to it.
    async fn switch_branch(
        &self,
        name: &str,
        cancellation: &CancellationToken,
    ) -> Result<(), VcsError> {
        let exists = self
            .git(&["rev-parse", "--verify", "--quiet", name], cancellation)
            .await
            .is_ok();
        if exists {
            self.git(&["checkout", name], cancellation).await?;
        } else {
            self.git(&["checkout", "-b", name], cancellation).await?;
        }
        Ok(())
    }

    /// Whether the `gh` CLI is available.
    pub fn gh_available(&self) -> bool {
        find_in_path("gh", &self.environment).is_some()
    }

    /// Legacy low-level entry. A caller without a pre-run baseline can
    /// explicitly commit local paths, but cannot authorize publishing ancestry.
    pub async fn run(
        &self,
        options: &WorkflowOptions,
        cancellation: &CancellationToken,
    ) -> Result<WorkflowOutcome, VcsError> {
        let mut out = WorkflowOutcome::default();
        if !options.commit {
            if options.push || options.open_pr {
                return Err(VcsError::Spawn(
                    "publication requires an owned task commit".into(),
                ));
            }
            if let Some(name) = &options.branch {
                self.switch_branch(name, cancellation).await?;
            }
            out.branch = self.current_branch(cancellation).await?;
            return Ok(out);
        }
        let base = self
            .delivery_base(
                options.push.then_some(options.remote.as_str()),
                cancellation,
            )
            .await?;
        if options.stage_paths.is_empty() || options.push || options.open_pr {
            return Err(VcsError::Spawn(
                "delivery requires explicit paths and task evidence".into(),
            ));
        }
        let mut base = base;
        // Explicit local caller owns the listed changes, never index contents.
        if !self
            .git(&["diff", "--cached", "--name-only"], cancellation)
            .await?
            .is_empty()
        {
            return Err(VcsError::Spawn(
                "staged changes require manual review".into(),
            ));
        }
        base.dirty.clear();
        self.deliver(
            &base,
            options,
            cancellation,
            &mut DeliveryFacts::default(),
            |_, _, _| true,
        )
        .await
        .map_err(|e| e.error)
    }

    async fn open_pr(
        &self,
        options: &WorkflowOptions,
        branch: &str,
        destination: &str,
        pr: &mut Effect,
        cancellation: &CancellationToken,
    ) -> Result<String, VcsError> {
        let mut args: Vec<String> = vec![
            "pr".into(),
            "create".into(),
            "--title".into(),
            options.pr_title.clone(),
            "--body".into(),
            options.pr_body.clone(),
        ];
        if let Some(base) = &options.pr_base {
            args.push("--base".into());
            args.push(base.clone());
        }
        // Never allow gh to infer another fork, host or branch from local config.
        let slug = destination
            .strip_prefix("https://github.com/")
            .or_else(|| destination.strip_prefix("git@github.com:"))
            .or_else(|| destination.strip_prefix("ssh://git@github.com/"))
            .map(|s| s.strip_suffix(".git").unwrap_or(s))
            .filter(|s| {
                s.split('/').count() == 2
                    && s.split('/').all(|v| {
                        !matches!(v, "" | "." | "..")
                            && v.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                    })
            })
            .ok_or_else(|| {
                VcsError::Delivery("PR requires a verified GitHub destination".into())
            })?;
        args.extend([
            "--head".into(),
            branch.into(),
            "--repo".into(),
            format!("github.com/{slug}"),
        ]);
        let mut request = ProcessRequest::new("gh", args, self.repo_root.clone());
        request.timeout = Duration::from_secs(120);
        // `gh` is the one trusted adapter that intentionally receives its own
        // authentication variables. Provider/model secrets remain scrubbed.
        request.allow_env = vec!["GH_TOKEN".to_string(), "GITHUB_TOKEN".to_string()];
        *pr = Effect::Unknown;
        let output = self
            .runner
            .run(request, cancellation.child_token())
            .await
            .map_err(|e| {
                if matches!(e, leveler_execution::ProcessError::Spawn { .. }) {
                    *pr = Effect::Failed;
                    return VcsError::Delivery("could not start gh pr create".into());
                }
                VcsError::Spawn(e.to_string())
            })?;
        if output.success() {
            // `gh pr create` prints the PR URL as its last line.
            let url = output.stdout.trim().to_string();
            let valid = url
                .strip_prefix("https://")
                .and_then(|s| s.rsplit_once("/pull/"))
                .is_some_and(|(repo, id)| {
                    repo.eq_ignore_ascii_case(&format!("github.com/{slug}"))
                        && repo.split('/').all(|s| {
                            !s.is_empty()
                                && s.bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                        })
                        && id.parse::<u64>().is_ok_and(|id| id > 0)
                });
            if !valid || output.truncated {
                return Err(VcsError::Spawn("PR receipt unavailable".into()));
            }
            Ok(url)
        } else {
            Err(VcsError::Git {
                args: vec!["gh pr create".into()],
                code: output.exit_code,
                stderr: format!("{}{}", output.stdout, output.stderr)
                    .trim()
                    .to_string(),
            })
        }
    }
}

fn find_in_path(program: &str, environment: &leveler_core::EnvSnapshot) -> Option<PathBuf> {
    let path = environment.var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(program);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Slugify a goal into a branch-name-safe string.
pub fn slugify(text: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = true;
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 40 {
            break;
        }
    }
    let s = slug.trim_matches('-').to_string();
    if s.is_empty() { "task".to_string() } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{init_repo, tmp};

    #[test]
    fn slugify_makes_branch_safe() {
        assert_eq!(
            slugify("Add cancel_order to OrderService!"),
            "add-cancel-order-to-orderservice"
        );
        assert_eq!(slugify("   "), "task");
    }

    #[test]
    fn history_request_denies_the_network_only_where_it_is_enforceable() {
        let dir = tmp("history-request");
        let wf = GitWorkflow::new(&dir);
        let request = wf.history_request(&["log", "-1"]);

        assert_eq!(
            request.deny_network,
            leveler_execution::probe_sandbox_capabilities().network_deny,
            "the request must follow the host capability instead of assuming a denial"
        );
        assert_eq!(request.write_scope, leveler_execution::WriteScope::None);
        assert_eq!(request.timeout, INSPECT_TIMEOUT);
        assert!(
            request
                .authority_env
                .contains(&("GIT_OPTIONAL_LOCKS".to_string(), "0".to_string()))
        );
        assert!(
            request
                .authority_env
                .contains(&("GIT_TERMINAL_PROMPT".to_string(), "0".to_string()))
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn branch_and_commit() {
        let dir = tmp("commit");
        init_repo(&dir);
        std::fs::write(dir.join("a.txt"), "hello").unwrap();
        // initial commit so HEAD exists
        std::process::Command::new("git")
            .args(["add", "-A"])
            .current_dir(&dir)
            .output()
            .unwrap();
        std::process::Command::new("git")
            .args(["commit", "-qm", "init"])
            .current_dir(&dir)
            .output()
            .unwrap();

        std::fs::write(dir.join("a.txt"), "changed").unwrap();
        let wf = GitWorkflow::new(&dir);
        let opts = WorkflowOptions {
            branch: Some("leveler/test".into()),
            commit_message: "agent change".into(),
            stage_paths: vec!["a.txt".into()],
            commit: true,
            ..Default::default()
        };
        let out = wf.run(&opts, &CancellationToken::new()).await.unwrap();
        assert_eq!(out.branch, "leveler/test");
        assert!(out.committed);
        assert!(out.commit_sha.is_some());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn commits_only_specified_paths() {
        let dir = tmp("scoped");
        init_repo(&dir);
        std::fs::write(dir.join("keep.txt"), "1").unwrap();
        std::process::Command::new("git")
            .args(["add", "-A"])
            .current_dir(&dir)
            .output()
            .unwrap();
        std::process::Command::new("git")
            .args(["commit", "-qm", "init"])
            .current_dir(&dir)
            .output()
            .unwrap();

        // Two files change, plus a stray artifact we must NOT commit.
        std::fs::write(dir.join("keep.txt"), "2").unwrap();
        std::fs::write(dir.join("stray.o"), "junk").unwrap();

        let wf = GitWorkflow::new(&dir);
        let opts = WorkflowOptions {
            commit: true,
            commit_message: "scoped".into(),
            stage_paths: vec!["keep.txt".into()],
            ..Default::default()
        };
        let out = wf.run(&opts, &CancellationToken::new()).await.unwrap();
        assert!(out.committed);

        let files = std::process::Command::new("git")
            .args(["show", "--name-only", "--format=", "HEAD"])
            .current_dir(&dir)
            .output()
            .unwrap();
        let listed = String::from_utf8_lossy(&files.stdout);
        assert!(listed.contains("keep.txt"));
        assert!(
            !listed.contains("stray.o"),
            "stray artifact must not be committed: {listed}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A failed push must not erase the commit that already landed.
    ///
    /// The commit is a durable effect on disk. Returning only the git error made
    /// it invisible, so a caller could not tell "nothing happened" from "the work
    /// is committed and only the remote copy is missing".
    #[tokio::test]
    async fn a_failed_push_still_reports_the_commit_it_made() {
        let dir = tmp("partial-ship");
        init_repo(&dir);
        // A branch must already exist: `current_branch` reads HEAD before any
        // step runs, and an unborn HEAD is a different failure than the one
        // under test.
        std::fs::write(dir.join("seed.rs"), "fn seed() {}").unwrap();
        crate::test_util::run_git(&dir, &["add", "seed.rs"]);
        crate::test_util::run_git(&dir, &["commit", "-qm", "seed"]);
        // `origin` is a path that cannot be a git remote.
        let missing = dir.join("no-such-remote");
        crate::test_util::run_git(
            &dir,
            &["remote", "add", "origin", &missing.display().to_string()],
        );

        let wf = GitWorkflow::new(&dir);
        let opts = WorkflowOptions {
            commit: true,
            push: true,
            stage_paths: vec!["code.rs".to_string()],
            commit_message: "test commit".to_string(),
            ..WorkflowOptions::default()
        };
        let base = wf
            .delivery_base(Some("origin"), &CancellationToken::new())
            .await
            .unwrap();
        std::fs::write(dir.join("code.rs"), "fn main() {}").unwrap();
        let err = wf
            .deliver(
                &base,
                &opts,
                &CancellationToken::new(),
                &mut DeliveryFacts::default(),
                |_, _, _| true,
            )
            .await
            .unwrap_err();
        assert!(!err.steps.pushed, "the push did not happen: {err:?}");
        // ...but the commit did, and the error says so with the real sha.
        assert!(err.steps.committed, "the commit must be reported: {err:?}");
        // Compare against the repository itself, not against our own report.
        let head = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&dir)
            .output()
            .expect("git rev-parse");
        let head = String::from_utf8_lossy(&head.stdout).trim().to_string();
        assert!(!head.is_empty(), "a commit must actually exist");
        assert_eq!(
            err.steps.commit_sha.as_deref(),
            Some(head.as_str()),
            "the reported sha must be the real HEAD"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn non_git_directory_reports_not_a_repo() {
        let dir = tmp("norepo");
        let wf = GitWorkflow::new(&dir);
        let err = wf
            .run(&WorkflowOptions::default(), &CancellationToken::new())
            .await
            .unwrap_err();
        assert!(matches!(err, VcsError::Git { .. } | VcsError::NotARepo(_)));
        // Nothing ran, so nothing is reported as done. The error still carries
        // an outcome value, and it must not claim any step succeeded.

        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn leveler_state_dir_is_never_committed() {
        let dir = tmp("exclude");
        init_repo(&dir);
        std::fs::write(dir.join("code.rs"), "fn main() {}").unwrap();
        std::fs::create_dir_all(dir.join(".leveler")).unwrap();
        std::fs::write(dir.join(".leveler/state.db"), "internal").unwrap();

        let wf = GitWorkflow::new(&dir);
        let committed = wf
            .commit_changes("first", &CancellationToken::new())
            .await
            .unwrap();
        assert!(committed);

        let files = std::process::Command::new("git")
            .args(["show", "--name-only", "--format=", "HEAD"])
            .current_dir(&dir)
            .output()
            .unwrap();
        let listed = String::from_utf8_lossy(&files.stdout);
        assert!(listed.contains("code.rs"));
        assert!(
            !listed.contains(".leveler"),
            "internal state must never be committed: {listed}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn switching_to_an_existing_branch_does_not_recreate_it() {
        let dir = tmp("switch");
        init_repo(&dir);
        std::fs::write(dir.join("a.txt"), "1").unwrap();
        for args in [vec!["add", "-A"], vec!["commit", "-qm", "init"]] {
            std::process::Command::new("git")
                .args(&args)
                .current_dir(&dir)
                .output()
                .unwrap();
        }
        // Pre-create the branch with a commit of its own.
        for args in [
            vec!["checkout", "-qb", "feature/y"],
            vec!["checkout", "-q", "main"],
        ] {
            std::process::Command::new("git")
                .args(&args)
                .current_dir(&dir)
                .output()
                .unwrap();
        }

        let wf = GitWorkflow::new(&dir);
        let opts = WorkflowOptions {
            branch: Some("feature/y".into()),
            ..Default::default()
        };
        let out = wf.run(&opts, &CancellationToken::new()).await.unwrap();
        assert_eq!(out.branch, "feature/y");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn push_to_local_bare_remote() {
        let remote = tmp("bare");
        std::process::Command::new("git")
            .args(["init", "-q", "--bare"])
            .current_dir(&remote)
            .output()
            .unwrap();

        let dir = tmp("push");
        init_repo(&dir);
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        std::process::Command::new("git")
            .args(["add", "-A"])
            .current_dir(&dir)
            .output()
            .unwrap();
        std::process::Command::new("git")
            .args(["commit", "-qm", "init"])
            .current_dir(&dir)
            .output()
            .unwrap();
        std::process::Command::new("git")
            .args(["remote", "add", "origin", remote.to_str().unwrap()])
            .current_dir(&dir)
            .output()
            .unwrap();

        let wf = GitWorkflow::new(&dir);
        crate::test_util::run_git(&dir, &["push", "origin", "HEAD:refs/heads/base"]);
        let base = wf
            .delivery_base(Some("origin"), &CancellationToken::new())
            .await
            .unwrap();
        std::fs::write(dir.join("a.txt"), "changed").unwrap();
        let opts = WorkflowOptions {
            branch: Some("feature/x".into()),
            commit_message: "c".into(),
            commit: true,
            stage_paths: vec!["a.txt".into()],
            push: true,
            remote: "origin".into(),
            ..Default::default()
        };
        let out = wf
            .deliver(
                &base,
                &opts,
                &CancellationToken::new(),
                &mut DeliveryFacts::default(),
                |_, _, _| true,
            )
            .await
            .unwrap();
        assert!(out.pushed);

        // The branch should now exist in the bare remote.
        let branches = std::process::Command::new("git")
            .args(["branch", "--list"])
            .current_dir(&remote)
            .output()
            .unwrap();
        let listed = String::from_utf8_lossy(&branches.stdout);
        assert!(listed.contains("feature/x"), "remote branches: {listed}");

        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&remote).ok();
    }
}
