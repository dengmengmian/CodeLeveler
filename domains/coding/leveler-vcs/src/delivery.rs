//! Pin a delivery to the repository observed before execution. Prepare the
//! candidate outside the user's index. Only verified objects enter the commit.
use super::*;
use std::path::Path;

pub struct DeliveryBase {
    head: String,
    branch: String,
    git_dir: PathBuf,
    pub(super) dirty: Vec<String>,
    index: String,
    destination: Option<String>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    #[default]
    NotRequested,
    Skipped,
    InProgress,
    Succeeded,
    Failed,
    Cancelled,
    Unknown,
}

impl Effect {
    pub fn label(self) -> &'static str {
        match self {
            Self::NotRequested => "not_requested",
            Self::Skipped => "skipped",
            Self::InProgress => "in_progress",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct DeliveryFacts {
    pub commit: Effect,
    pub push: Effect,
    pub pr: Effect,
    pub remote_verified: bool,
    pub interrupted: bool,
}

fn push_rejected(stdout: &str, spec: &str) -> bool {
    let mut rows = stdout
        .lines()
        .filter(|line| line.as_bytes().get(1) == Some(&b'\t'));
    let Some(row) = rows.next() else { return false };
    let mut fields = row.splitn(3, '\t');
    rows.next().is_none()
        && fields.next() == Some("!")
        && fields.next() == Some(spec)
        && fields.next().is_some_and(|status| {
            status.starts_with("[remote rejected]") || status.starts_with("[rejected]")
        })
}

fn refuse(reason: &str) -> VcsError {
    VcsError::Delivery(reason.to_owned())
}

fn coded(code: &str, detail: &str) -> VcsError {
    VcsError::Delivery(format!("{code}: {detail}"))
}

/// A GitHub-shaped transport URL. This is a scheme and host check, not a
/// guess about what the user meant to publish. Release builds never rewrite
/// or special-case that URL; only the test transport stand-in reads it.
#[cfg(test)]
fn github_transport(value: &str) -> bool {
    value.starts_with("https://github.com/")
        || value.starts_with("git@github.com:")
        || value.starts_with("ssh://git@github.com/")
}

fn require(ok: bool, reason: &str) -> Result<(), VcsError> {
    if ok { Ok(()) } else { Err(refuse(reason)) }
}

struct IndexLock(PathBuf, bool);
impl Drop for IndexLock {
    fn drop(&mut self) {
        if !self.1 {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

impl GitWorkflow {
    fn git_request(&self, args: &[&str], index: Option<&Path>) -> Result<ProcessRequest, VcsError> {
        let mut request = ProcessRequest::new(
            "git",
            args.iter().map(|arg| self.transport_target(arg)).collect(),
            self.repo_root.clone(),
        );
        request.timeout = INSPECT_TIMEOUT;
        request.authority_env = vec![
            ("GIT_OPTIONAL_LOCKS".into(), "0".into()),
            ("GIT_NO_REPLACE_OBJECTS".into(), "1".into()),
            ("GIT_TERMINAL_PROMPT".into(), "0".into()),
            ("GIT_LITERAL_PATHSPECS".into(), "1".into()),
        ];
        if let Some(index) = index {
            request.authority_env.push((
                "GIT_INDEX_FILE".into(),
                index
                    .to_str()
                    .ok_or_else(|| refuse("unsupported index path"))?
                    .into(),
            ));
        }
        Ok(request)
    }

    /// Test builds may retarget a GitHub URL at a local sink. Release builds
    /// pass the argument through unchanged.
    fn transport_target(&self, value: &str) -> String {
        #[cfg(test)]
        if github_transport(value)
            && let Some(sink) = &self.push_sink
        {
            return sink.display().to_string();
        }
        // `self` stays in the signature so the test build can read `push_sink`.
        let _ = self.repo_root.as_os_str();
        value.to_string()
    }

    async fn ancestor(
        &self,
        ancestor: &str,
        descendant: &str,
        cancel: &CancellationToken,
    ) -> Result<bool, VcsError> {
        let output = self
            .inspect(
                &["merge-base", "--is-ancestor", ancestor, descendant],
                cancel.child_token(),
            )
            .await?;
        match output.exit_code {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(refuse("could not compare commit history")),
        }
    }

    async fn checked(
        &self,
        args: &[&str],
        index: Option<&Path>,
        cancel: &CancellationToken,
    ) -> Result<String, VcsError> {
        let request = self.git_request(args, index)?;
        let result = self
            .runner
            .run(request, cancel.child_token())
            .await
            .map_err(|_| refuse("could not run Git"))?;
        require(
            result.success() && !result.truncated && !result.stdout.contains('\u{fffd}'),
            "Git evidence unavailable or incomplete",
        )?;
        Ok(result.stdout)
    }

    async fn destination(
        &self,
        remote: &str,
        cancel: &CancellationToken,
    ) -> Result<String, VcsError> {
        require(
            !remote.starts_with('-') && !remote.is_empty(),
            "invalid remote",
        )?;
        let urls = self
            .checked(
                &["remote", "get-url", "--push", "--all", remote],
                None,
                cancel,
            )
            .await?;
        let url = urls.trim_end_matches('\n');
        require(
            !url.is_empty() && !url.starts_with('-') && !url.contains(['\n', '\r']),
            "a single push URL is required",
        )?;
        let config = self
            .checked(&["config", "--name-only", "--list"], None, cancel)
            .await?;
        for key in config.lines() {
            let lower = key.to_ascii_lowercase();
            require(
                !lower.starts_with("url.")
                    && !lower.ends_with(".mirror")
                    && !lower.ends_with(".receivepack")
                    && !lower.ends_with(".push")
                    && lower != "push.pushoption",
                "ambiguous remote configuration",
            )?;
        }
        Ok(url.to_string())
    }

    pub async fn delivery_base(
        &self,
        remote: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<DeliveryBase, VcsError> {
        let branch = self
            .git(&["symbolic-ref", "--short", "HEAD"], cancel)
            .await?;
        let head = self.git(&["rev-parse", "--verify", "HEAD"], cancel).await?;
        let git_dir = PathBuf::from(
            self.git(&["rev-parse", "--absolute-git-dir"], cancel)
                .await?,
        );
        require(
            self.git(&["rev-parse", "--show-prefix"], cancel)
                .await?
                .is_empty(),
            "run from the repository root",
        )?;
        for entry in [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "rebase-merge",
            "rebase-apply",
            "sequencer",
            "index.lock",
        ] {
            require(!git_dir.join(entry).exists(), "repository is busy")?;
        }
        let index = self
            .checked(
                &[
                    "diff",
                    "--cached",
                    "--no-ext-diff",
                    "--raw",
                    "--no-abbrev",
                    "--no-renames",
                    "-z",
                    "HEAD",
                    "--",
                ],
                None,
                cancel,
            )
            .await?;
        let dirty = self
            .checked(
                &[
                    "status",
                    "--porcelain=v1",
                    "--no-renames",
                    "--untracked-files=all",
                    "--ignored=matching",
                    "-z",
                ],
                None,
                cancel,
            )
            .await?;
        let dirty = dirty
            .split_terminator('\0')
            .map(|s| {
                s.get(3..)
                    .map(str::to_owned)
                    .ok_or_else(|| refuse("incomplete status"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let destination = match remote {
            Some(name) => Some(self.destination(name, cancel).await?),
            None => None,
        };
        Ok(DeliveryBase {
            head,
            branch,
            git_dir,
            dirty,
            index,
            destination,
        })
    }

    // Never run a user commit hook against a synthetic index or silently
    // bypass a required hook. Such repositories require manual delivery.
    async fn check_hooks(&self, cancel: &CancellationToken) -> Result<(), VcsError> {
        for hook in [
            "pre-commit",
            "prepare-commit-msg",
            "commit-msg",
            "post-commit",
            "reference-transaction",
            "post-checkout",
        ] {
            let path = self
                .git(
                    &["rev-parse", "--git-path", &format!("hooks/{hook}")],
                    cancel,
                )
                .await?;
            require(
                !self.repo_root.join(path).exists(),
                "commit hooks require manual delivery",
            )?;
        }
        Ok(())
    }

    async fn prepare_tree(
        &self,
        base: &DeliveryBase,
        paths: &[String],
        index: &Path,
        cancel: &CancellationToken,
        verify: &impl Fn(&str, &str, &str) -> bool,
    ) -> Result<String, VcsError> {
        require(!paths.is_empty(), "no owned paths")?;
        self.checked(&["read-tree", &base.head], Some(index), cancel)
            .await?;
        for name in paths {
            let path = Path::new(name);
            require(
                !name.is_empty()
                    && !name.contains(['\n', '\r', '\0'])
                    && path
                        .components()
                        .all(|part| matches!(part, std::path::Component::Normal(_)))
                    && !path.starts_with(".git")
                    && !path.starts_with(".leveler"),
                "invalid delivery path",
            )?;
            require(
                !base
                    .dirty
                    .iter()
                    .any(|d| d == name || (d.ends_with('/') && name.starts_with(d))),
                "target contains pre-existing changes",
            )?;
            let full = self.repo_root.join(path);
            let mut prefix = self.repo_root.clone();
            for part in path.components() {
                prefix.push(part);
                require(
                    !prefix.is_symlink() && !prefix.join(".git").exists(),
                    "link or nested repository",
                )?;
            }
            require(!full.is_dir(), "directory path cannot be committed")?;
            self.checked(&["add", "--", name], Some(index), cancel)
                .await?;
            let mut texts = Vec::new();
            let mut modes = Vec::new();
            for args in [
                vec!["ls-tree", "-z", &base.head, "--", name],
                vec!["ls-files", "--stage", "-z", "--", name],
            ] {
                let row = self.checked(&args, Some(index), cancel).await?;
                if row.is_empty() {
                    texts.push(String::new());
                    continue;
                }
                let (header, file) = row
                    .split_once('\t')
                    .ok_or_else(|| refuse("missing object"))?;
                require(file.strip_suffix('\0') == Some(name), "ambiguous path")?;
                let parts = header.split_whitespace().collect::<Vec<_>>();
                require(
                    parts.len() == 3 && matches!(parts[0], "100644" | "100755"),
                    "unsupported file mode",
                )?;
                modes.push(parts[0].to_string());
                let oid = if parts[1] == "blob" {
                    parts[2]
                } else {
                    parts[1]
                };
                texts.push(
                    self.checked(&["cat-file", "blob", oid], None, cancel)
                        .await?,
                );
            }
            require(
                modes.len() == 2 && modes[0] == modes[1]
                    || modes.len() == 1 && modes[0] == "100644",
                "mode change requires review",
            )?;
            require(
                verify(name, &texts[0], &texts[1]),
                "file contents do not match the task edits",
            )?;
        }
        let tree = self
            .checked(&["write-tree"], Some(index), cancel)
            .await?
            .trim()
            .to_string();
        require(
            tree != self.git(&["rev-parse", "HEAD^{tree}"], cancel).await?,
            "no net changes",
        )?;
        Ok(tree)
    }

    async fn land_tree(
        &self,
        base: &DeliveryBase,
        tree: &str,
        options: &WorkflowOptions,
        out: &mut WorkflowOutcome,
        commit: &mut Effect,
        cancel: &CancellationToken,
    ) -> Result<(), VcsError> {
        self.check_hooks(cancel).await?;
        let branch = options.branch.as_deref().unwrap_or(&base.branch);
        self.git(&["check-ref-format", "--branch", branch], cancel)
            .await?;
        let target = format!("refs/heads/{branch}");
        require(!cancel.is_cancelled(), "cancelled before branch selection")?;
        if branch != base.branch {
            let exists = self
                .inspect(
                    &["show-ref", "--verify", "--quiet", &target],
                    cancel.child_token(),
                )
                .await?;
            require(exists.exit_code == Some(1), "target branch already exists")?;
            self.git(&["switch", "-c", branch], cancel).await?;
        }
        out.branch = branch.to_string();
        let file = base.git_dir.join("index");
        let lock_path = base.git_dir.join("index.lock");
        let mut writer = std::fs::File::create_new(&lock_path).map_err(|_| refuse("index busy"))?;
        let mut lock = IndexLock(lock_path, false);
        require(
            self.checked(
                &[
                    "diff",
                    "--cached",
                    "--no-ext-diff",
                    "--raw",
                    "--no-abbrev",
                    "--no-renames",
                    "-z",
                    "HEAD",
                    "--",
                ],
                None,
                cancel,
            )
            .await?
                == base.index,
            "index changed during task",
        )?;
        require(
            self.git(&["symbolic-ref", "HEAD"], cancel).await? == target
                && self.git(&["rev-parse", "HEAD"], cancel).await? == base.head,
            "branch or parent changed",
        )?;
        let mut reader = std::fs::File::open(&file).map_err(|_| refuse("cannot read index"))?;
        std::io::copy(&mut reader, &mut writer).map_err(|_| refuse("cannot prepare index"))?;
        drop(writer);
        // Two-tree merge carries unrelated staged entries forward. No worktree
        // update is requested. The lock is published only after a successful CAS.
        self.checked(
            &["read-tree", "-i", "-m", &base.head, tree],
            Some(&lock.0),
            cancel,
        )
        .await?;
        let sha = self
            .git(
                &[
                    "commit-tree",
                    tree,
                    "-p",
                    &base.head,
                    "-m",
                    &options.commit_message,
                ],
                cancel,
            )
            .await?;
        require(!cancel.is_cancelled(), "cancelled before commit")?;
        *commit = Effect::InProgress;
        let landed = self
            .git(
                &[
                    "update-ref",
                    "-m",
                    "leveler delivery",
                    &target,
                    &sha,
                    &base.head,
                ],
                cancel,
            )
            .await;
        if landed.is_err()
            && self
                .git(&["rev-parse", &target], &CancellationToken::new())
                .await
                .ok()
                .as_deref()
                != Some(sha.as_str())
        {
            return Err(refuse(
                "ref update unconfirmed; inspect the branch before retrying",
            ));
        }
        out.committed = true;
        out.commit_sha = Some(sha);
        std::fs::rename(&lock.0, file).map_err(|_| refuse("commit recorded; inspect index"))?;
        lock.1 = true;
        Ok(())
    }
}

impl GitWorkflow {
    async fn remote_refs(
        &self,
        url: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<(String, String)>, VcsError> {
        let lines = self
            .checked(&["ls-remote", "--heads", "--", url], None, cancel)
            .await?;
        lines
            .lines()
            .map(|line| {
                let (oid, name) = line
                    .split_once('\t')
                    .ok_or_else(|| refuse("invalid remote reference"))?;
                require(
                    matches!(oid.len(), 40 | 64)
                        && oid.bytes().all(|b| b.is_ascii_hexdigit())
                        && name.starts_with("refs/heads/"),
                    "invalid remote reference",
                )?;
                Ok((oid.to_owned(), name.to_owned()))
            })
            .collect()
    }

    async fn hook_installed(
        &self,
        name: &str,
        cancel: &CancellationToken,
    ) -> Result<bool, VcsError> {
        let path = self
            .git(
                &["rev-parse", "--git-path", &format!("hooks/{name}")],
                cancel,
            )
            .await?;
        Ok(self.repo_root.join(path).exists())
    }

    /// Explain a refusal that exact tip equality has already decided.
    /// Ancestor checks never authorize a push.
    async fn blocked_parent(
        &self,
        head: &str,
        prior: Option<&str>,
        refs: &[(String, String)],
        url: &str,
        target: &str,
        cancel: &CancellationToken,
    ) -> VcsError {
        const LOCAL: &str = "the current branch contains local commits that are not on the remote. Automatic push stopped so those commits are not published. Local changes were kept; inspect the history and the target branch before publishing";
        // The refusal is already decided. Fetching the target ref only loads
        // objects so the message can name the topology. It stores no local
        // branch and it cannot make the push legal.
        if prior.is_some() {
            let _ = self
                .checked(
                    &[
                        "fetch",
                        "--no-tags",
                        "--no-write-fetch-head",
                        "--recurse-submodules=no",
                        "--",
                        url,
                        target,
                    ],
                    None,
                    cancel,
                )
                .await;
        }
        if let Some(old) = prior {
            let old_before_head = self.ancestor(old, head, cancel).await;
            let head_before_old = self.ancestor(head, old, cancel).await;
            return match (old_before_head, head_before_old) {
                (Ok(true), _) => coded("local_history_not_published", LOCAL),
                (_, Ok(true)) => coded(
                    "remote_ahead",
                    "the remote branch contains commits that are not in the local delivery parent. Automatic push stopped. Local changes were kept",
                ),
                (Ok(false), Ok(false)) => coded(
                    "remote_diverged",
                    "local history and the remote branch have diverged. Automatic push stopped. Local changes were kept",
                ),
                _ => coded(
                    "delivery_base_mismatch",
                    "the delivery parent is not the published tip of the target ref. Automatic push stopped. Local changes were kept",
                ),
            };
        }
        let mut contained = false;
        let mut unknown = false;
        for (oid, _) in refs {
            match self.ancestor(head, oid, cancel).await {
                Ok(true) => contained = true,
                Ok(false) => {}
                Err(_) => unknown = true,
            }
        }
        if contained {
            return coded(
                "delivery_base_mismatch",
                "automatic publication only fast-forwards a remote branch from its current tip. The delivery parent is not that tip. Local changes were kept",
            );
        }
        if !unknown {
            return coded("local_history_not_published", LOCAL);
        }
        coded(
            "delivery_base_mismatch",
            "the delivery parent is not the published tip of the target ref. Automatic push stopped. Local changes were kept",
        )
    }

    async fn confirm_published(
        &self,
        url: &str,
        sha: &str,
        target: &str,
        out: &mut WorkflowOutcome,
        facts: &mut DeliveryFacts,
    ) -> Result<(), VcsError> {
        // A late cancellation must not erase a push that already completed.
        // This read uses its own token and never starts another push.
        let now = self.remote_refs(url, &CancellationToken::new()).await.ok();
        if now.is_some_and(|refs| refs.iter().any(|(id, name)| id == sha && name == target)) {
            out.pushed = true;
            facts.remote_verified = true;
            facts.push = Effect::Succeeded;
            return Ok(());
        }
        facts.push = Effect::Unknown;
        Err(coded(
            "push_unconfirmed",
            "the push result could not be checked against the remote ref. Inspect that ref before pushing again. The local commit was kept",
        ))
    }

    async fn publish(
        &self,
        base: &DeliveryBase,
        options: &WorkflowOptions,
        out: &mut WorkflowOutcome,
        facts: &mut DeliveryFacts,
        cancel: &CancellationToken,
    ) -> Result<(), VcsError> {
        let url = self.destination(&options.remote, cancel).await?;
        if base.destination.as_deref() != Some(url.as_str()) {
            return Err(coded(
                "remote_destination_changed",
                "the push URL changed after the delivery baseline. Automatic push stopped. Local changes were kept",
            ));
        }
        #[cfg(test)]
        if github_transport(&url) && self.push_sink.is_none() {
            return Err(refuse("refusing a live GitHub push from a test build"));
        }
        if self.hook_installed("pre-push", cancel).await? {
            return Err(coded(
                "pre_push_hook",
                "a pre-push hook is installed, so automatic push stopped before it could change the published result. The local commit was kept",
            ));
        }
        let sha = out
            .commit_sha
            .clone()
            .ok_or_else(|| refuse("no verified task commit"))?;
        let target = format!("refs/heads/{}", out.branch);
        let refs = self.remote_refs(&url, cancel).await?;
        let prior = refs
            .iter()
            .find(|(_, name)| *name == target)
            .map(|(oid, _)| oid.clone());
        if prior.as_deref() == Some(sha.as_str()) {
            out.pushed = true;
            facts.remote_verified = true;
            facts.push = Effect::Succeeded;
            return Ok(());
        }
        // Exact tip equality is the authorization check. History shape only
        // chooses the explanation after the push has already been refused.
        let parent_is_tip = match prior.as_deref() {
            Some(old) => old == base.head,
            None => refs.iter().any(|(id, _)| id == &base.head),
        };
        if !parent_is_tip {
            return Err(self
                .blocked_parent(&base.head, prior.as_deref(), &refs, &url, &target, cancel)
                .await);
        }
        require(
            self.git(&["rev-parse", "HEAD"], cancel).await? == sha
                && self.git(&["symbolic-ref", "HEAD"], cancel).await? == target,
            "local branch changed before push",
        )?;
        require(!cancel.is_cancelled(), "cancelled before push")?;
        // Exact lease only after proving a one-parent fast-forward or creation.
        // Pin the source object too, so local branch movement cannot expand it.
        let lease = format!(
            "--force-with-lease={target}:{}",
            prior.as_deref().unwrap_or("")
        );
        let spec = format!("{sha}:{target}");
        facts.push = Effect::InProgress;
        let mut request = self.git_request(
            &[
                "push",
                "--porcelain",
                "--no-follow-tags",
                "--recurse-submodules=no",
                &lease,
                "--",
                &url,
                &spec,
            ],
            None,
        )?;
        request.authority_env.push(("LC_ALL".into(), "C".into()));
        let sent = self.runner.run(request, cancel.child_token()).await;
        // A transport failure may follow a successful ref update. Only a
        // complete, single-ref rejection receipt proves a negative outcome.
        if matches!(sent, Err(leveler_execution::ProcessError::Spawn { .. })) {
            facts.push = Effect::Failed;
            return Err(refuse("could not start git push"));
        }
        if let Ok(output) = &sent
            && output.exit_code.is_some_and(|code| code != 0)
            && !output.timed_out
            && !output.truncated
            && push_rejected(&output.stdout, &spec)
        {
            facts.push = Effect::Failed;
            return Err(refuse("Git rejected the target ref update"));
        }
        if sent
            .as_ref()
            .is_ok_and(|output| output.success() && !output.truncated)
        {
            return self
                .confirm_published(&url, &sha, &target, out, facts)
                .await;
        }
        facts.push = Effect::Unknown;
        self.confirm_published(&url, &sha, &target, out, facts)
            .await
    }

    pub async fn deliver(
        &self,
        base: &DeliveryBase,
        options: &WorkflowOptions,
        cancel: &CancellationToken,
        facts: &mut DeliveryFacts,
        verify: impl Fn(&str, &str, &str) -> bool,
    ) -> Result<WorkflowOutcome, PartialShip> {
        *facts = DeliveryFacts::default();
        let mut steps = WorkflowOutcome::default();
        facts.commit = Effect::Skipped;
        if options.push {
            facts.push = Effect::Skipped;
        }
        if options.open_pr {
            facts.pr = Effect::Skipped;
        }
        let result = async {
            let current = self.delivery_base(None, cancel).await?;
            require(
                current.head == base.head
                    && current.branch == base.branch
                    && current.index == base.index
                    && current.git_dir == base.git_dir,
                "task baseline changed",
            )?;
            let temp =
                tempfile::tempdir_in(&base.git_dir).map_err(|_| refuse("cannot isolate index"))?;
            let tree = self
                .prepare_tree(
                    base,
                    &options.stage_paths,
                    &temp.path().join("candidate"),
                    cancel,
                    &verify,
                )
                .await?;
            self.land_tree(base, &tree, options, &mut steps, &mut facts.commit, cancel)
                .await?;
            facts.commit = Effect::Succeeded;
            if options.push {
                self.publish(base, options, &mut steps, facts, cancel)
                    .await?;
            }
            if options.open_pr {
                require(
                    steps.pushed && !cancel.is_cancelled(),
                    "PR requires confirmed push",
                )?;
                if !self.gh_available() {
                    return Err(coded(
                        "gh_unavailable",
                        "gh is not on PATH, so pull request creation was skipped",
                    ));
                }
                let url = self
                    .open_pr(
                        options,
                        &steps.branch,
                        base.destination.as_deref().unwrap_or_default(),
                        &mut facts.pr,
                        cancel,
                    )
                    .await?;
                steps.pr_url = Some(url);
                facts.pr = Effect::Succeeded;
            }
            Ok(())
        }
        .await;
        match result {
            Ok(()) => Ok(steps),
            Err(error) => {
                facts.interrupted = cancel.is_cancelled()
                    && facts.push != Effect::Failed
                    && facts.pr != Effect::Failed;
                if steps.committed {
                    facts.commit = Effect::Succeeded;
                } else if facts.commit == Effect::InProgress {
                    facts.commit = Effect::Unknown;
                } else {
                    facts.commit = if facts.interrupted {
                        Effect::Cancelled
                    } else {
                        Effect::Failed
                    };
                }
                Err(PartialShip { steps, error })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::push_rejected;

    #[test]
    fn only_the_target_refs_definitive_rejection_is_a_negative_receipt() {
        let spec = "abc:refs/heads/task";
        let receipt = format!("To origin\n!\t{spec}\t[remote rejected] (hook declined)\nDone\n");
        assert!(push_rejected(&receipt, spec));
        assert!(!push_rejected(&receipt, "abc:refs/heads/other"));
        assert!(!push_rejected(
            &receipt.replace("remote rejected", "remote failure"),
            spec
        ));
        assert!(!push_rejected(&receipt.repeat(2), spec));
        assert!(!push_rejected("fatal: disconnected", spec));
    }
}

#[cfg(all(test, unix))]
#[path = "delivery_safety_tests.rs"]
mod delivery_safety_tests;
