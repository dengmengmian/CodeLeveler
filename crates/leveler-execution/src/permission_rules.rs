//! Configurable permission rules (SEC-1): tool / path / command_prefix → allow|ask|deny.
//!
//! Evaluated before profile `ApprovalPolicy`. Among matching rules:
//! **deny > ask > allow**. No match → fall through (`NoMatch`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::approval::needs_human_consent;

/// Effect of a matching rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleEffect {
    Allow,
    Ask,
    Deny,
}

/// Match conditions (all set fields must match; empty match matches nothing useful).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleMatch {
    /// Exact tool name (e.g. `run_command`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// Prefix of the rendered command identity (structured argv is quoted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_prefix: Option<String>,
    /// Exact (whitespace-trimmed) command identity. Newly generated command
    /// grants use this field; arguments cannot broaden the approved action.
    /// This does not bind cwd or resolve repository configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_exact: Option<String>,
    /// Glob over the paths the call WRITES (simple `*` / `**` / `?`). An
    /// `allow` rule must cover every written path; `ask` / `deny` fire on any.
    /// Reads are never gated by rules.
    #[serde(default, alias = "path_glob", skip_serializing_if = "Option::is_none")]
    pub write_path_glob: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionRule {
    #[serde(rename = "match")]
    pub match_: RuleMatch,
    pub effect: RuleEffect,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionRulesFile {
    #[serde(default)]
    pub rules: Vec<PermissionRule>,
}

/// Ordered rule set (global first, project last so project can tighten).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissionRuleSet {
    rules: Vec<PermissionRule>,
    /// A rules file existed but could not be read or parsed. What it would
    /// have allowed or denied is unknown, so the caller must not read this set
    /// as "no restrictions" — an empty rule list and a lost rule list are
    /// different facts.
    degraded: bool,
}

/// Result of evaluating rules against one tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleDecision {
    Allow,
    Ask,
    Deny,
    NoMatch,
}

impl PermissionRuleSet {
    pub fn from_rules(rules: Vec<PermissionRule>) -> Self {
        Self {
            rules,
            degraded: false,
        }
    }

    /// Mark this set as missing at least one rule source. The rules collected
    /// so far remain valid; the absence of the failed source is the fact the
    /// authorization path must not ignore.
    pub fn mark_degraded(&mut self) {
        self.degraded = true;
    }

    pub fn is_degraded(&self) -> bool {
        self.degraded
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    pub fn rules(&self) -> &[PermissionRule] {
        &self.rules
    }

    /// Merge: `other` rules appended (evaluated after self).
    pub fn extend(&mut self, other: PermissionRuleSet) {
        self.rules.extend(other.rules);
    }

    pub fn evaluate(
        &self,
        tool: &str,
        command_line: Option<&str>,
        paths: &[PathBuf],
    ) -> RuleDecision {
        let mut saw_allow = false;
        let mut saw_ask = false;
        let mut matched = false;
        for rule in &self.rules {
            if !rule_matches(&rule.match_, tool, command_line, paths, rule.effect) {
                continue;
            }
            matched = true;
            match rule.effect {
                RuleEffect::Deny => return RuleDecision::Deny,
                RuleEffect::Ask => saw_ask = true,
                RuleEffect::Allow => saw_allow = true,
            }
        }
        if !matched {
            return RuleDecision::NoMatch;
        }
        if saw_ask {
            RuleDecision::Ask
        } else if saw_allow {
            RuleDecision::Allow
        } else {
            RuleDecision::NoMatch
        }
    }
}

fn rule_matches(
    m: &RuleMatch,
    tool: &str,
    command_line: Option<&str>,
    paths: &[PathBuf],
    effect: RuleEffect,
) -> bool {
    let mut any_constraint = false;
    if let Some(t) = &m.tool {
        any_constraint = true;
        if t != tool {
            return false;
        }
    }
    if let Some(prefix) = &m.command_prefix {
        any_constraint = true;
        let Some(cmd) = command_line else {
            return false;
        };
        if !cmd.starts_with(prefix.as_str()) {
            return false;
        }
    }
    if let Some(exact) = &m.command_exact {
        any_constraint = true;
        let Some(cmd) = command_line else {
            return false;
        };
        if cmd.trim() != exact.as_str() {
            return false;
        }
    }
    if let Some(glob) = &m.write_path_glob {
        any_constraint = true;
        if paths.is_empty() {
            return false;
        }
        // A standing allow covers a multi-file write only when it covers
        // EVERY path; a restriction bites as soon as ANY path is inside it.
        let covered = match effect {
            RuleEffect::Allow => paths.iter().all(|p| path_matches_glob(p, glob)),
            RuleEffect::Ask | RuleEffect::Deny => paths.iter().any(|p| path_matches_glob(p, glob)),
        };
        if !covered {
            return false;
        }
    }
    any_constraint
}

/// Whether a literal path would be interpreted as a glob by
/// [`path_matches_glob`]. Only `*` and `?` are operators in this matcher.
fn contains_glob_metacharacter(path: &str) -> bool {
    path.contains('*') || path.contains('?')
}

/// Minimal glob: `**` any path segment sequence, `*` within a segment, `?` one char.
fn path_matches_glob(path: &Path, pattern: &str) -> bool {
    let text = path.to_string_lossy().replace('\\', "/");
    let pat = pattern.replace('\\', "/");
    glob_match(&pat, &text)
}

fn glob_match(pattern: &str, text: &str) -> bool {
    // Recursive backtracking for * and **.
    fn rec(p: &[u8], t: &[u8]) -> bool {
        if p.is_empty() {
            return t.is_empty();
        }
        if p.starts_with(b"**") {
            let rest = if p.len() > 2 && p[2] == b'/' {
                &p[3..]
            } else {
                &p[2..]
            };
            if rest.is_empty() {
                return true;
            }
            // Match rest at any slash-aligned position (or start).
            let mut i = 0;
            loop {
                if rec(rest, &t[i..]) {
                    return true;
                }
                if i >= t.len() {
                    return false;
                }
                // advance to next segment
                if let Some(rel) = t[i..].iter().position(|&c| c == b'/') {
                    i += rel + 1;
                } else {
                    i = t.len();
                }
            }
        }
        if p[0] == b'*' {
            // * within segment (no slash)
            let rest = &p[1..];
            let mut i = 0;
            loop {
                if rec(rest, &t[i..]) {
                    return true;
                }
                if i >= t.len() || t[i] == b'/' {
                    return false;
                }
                i += 1;
            }
        }
        if p[0] == b'?' {
            if t.is_empty() || t[0] == b'/' {
                return false;
            }
            return rec(&p[1..], &t[1..]);
        }
        if t.is_empty() || p[0] != t[0] {
            return false;
        }
        rec(&p[1..], &t[1..])
    }
    rec(pattern.as_bytes(), text.as_bytes())
}

/// Load a rules file; missing file → empty set.
pub fn load_rules_file(path: &Path) -> Result<PermissionRuleSet, String> {
    if !path.is_file() {
        return Ok(PermissionRuleSet::default());
    }
    let raw = std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let file: PermissionRulesFile =
        serde_yaml::from_str(&raw).map_err(|e| format!("parse {}: {e}", path.display()))?;
    Ok(PermissionRuleSet::from_rules(file.rules))
}

/// One rule source that existed but could not be read or parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidRuleFile {
    pub path: PathBuf,
    pub error: String,
}

/// Merged rules plus the rule sources that could not be applied.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergedRules {
    pub rules: PermissionRuleSet,
    pub untrusted: Vec<crate::hooks::UntrustedConfig>,
    /// Files that exist but could not be read/parsed. Their rules are NOT in
    /// `rules`; an authorization path that would have relied on them must not
    /// silently fall through.
    pub invalid: Vec<InvalidRuleFile>,
}

fn load_or_report(path: &Path, invalid: &mut Vec<InvalidRuleFile>) -> PermissionRuleSet {
    match load_rules_file(path) {
        Ok(set) => set,
        Err(error) => {
            invalid.push(InvalidRuleFile {
                path: path.to_path_buf(),
                error,
            });
            PermissionRuleSet::default()
        }
    }
}

/// Merge the three rule sources. Order is cosmetic — evaluation is
/// deny > ask > allow regardless:
/// - global: `<global_home>/permissions.yaml` (user-authored);
/// - project state: `state_rules` — the per-project file under the global
///   home (`Layout::permissions_path()`), where `ApproveAlways` persists
///   rules — never inside the repo;
/// - in-repo: `<repo>/.leveler/permissions.yaml` (user-authored), applied only
///   when the user has trusted its exact contents — see [`crate::trust`].
///
/// A source that exists but cannot be read or parsed is reported in
/// [`MergedRules::invalid`] and marks the merged set degraded. It is never
/// silently replaced by an empty set: that would discard the user's deny/ask
/// rules and widen execution authority.
pub fn load_merged_rules(global_home: &Path, state_rules: &Path, repo_root: &Path) -> MergedRules {
    let mut invalid = Vec::new();
    let mut set = load_or_report(&global_home.join("permissions.yaml"), &mut invalid);
    set.extend(load_or_report(state_rules, &mut invalid));

    // The first two sources live under the user's own global home. The in-repo
    // file travels with a clone and its `Allow` short-circuits the approval
    // policy, so it only applies once the user has trusted these exact bytes.
    let mut untrusted = Vec::new();
    match crate::trust::read_trusted_project_file(global_home, repo_root, PROJECT_RULES_RELATIVE) {
        crate::trust::TrustedRead::Absent => {}
        crate::trust::TrustedRead::Trusted(raw) => {
            match serde_yaml::from_str::<PermissionRulesFile>(&raw) {
                Ok(file) => set.extend(PermissionRuleSet::from_rules(file.rules)),
                Err(error) => invalid.push(InvalidRuleFile {
                    path: repo_root.join(PROJECT_RULES_RELATIVE),
                    error: format!("parse trusted in-repo permission rules: {error}"),
                }),
            }
        }
        crate::trust::TrustedRead::Untrusted { path, digest } => {
            tracing::warn!(
                path = %path.display(),
                "ignoring untrusted in-repo permission rules; run `leveler trust` to enable them"
            );
            untrusted.push(crate::hooks::UntrustedConfig { path, digest });
        }
    }

    if !invalid.is_empty() {
        set.mark_degraded();
        for entry in &invalid {
            tracing::warn!(
                path = %entry.path.display(),
                error = %entry.error,
                "permission rules file could not be applied; rule-based decisions are degraded"
            );
        }
    }

    MergedRules {
        rules: set,
        untrusted,
        invalid,
    }
}

/// The in-repo rules file, relative to the repository root. Trust-gated.
pub const PROJECT_RULES_RELATIVE: &str = crate::trust::TRUSTED_PROJECT_FILES[1];

/// Path of the user-authored rules file under a repo root.
pub fn project_rules_path(repo_root: &Path) -> PathBuf {
    repo_root.join(PROJECT_RULES_RELATIVE)
}

/// Derive durable allow rules for an `ApproveAlways` decision (SEC-1).
///
/// Intent: after the user picks **始终允许**, matching later calls (including
/// other files / similar commands in a plan) must stop re-prompting.
///
/// Granularity:
/// - `run_command` / `shell_command` → exact approved command identity;
/// - `apply_patch` / `replace` → **tool-level** allow (all paths for that tool),
///   so a plan can edit many files after one Always;
///
/// Returns empty when the call cannot be safely generalized (session-only):
/// - shell-wrapper programs (`sh -c …`): a prefix would grant every script;
/// - compound shell lines (`|`, `;`, `$…`) on `shell_command`;
/// - agent and skill definition writes;
/// - other tools with no safe standing shape.
pub fn always_rules_for(
    tool: &str,
    command: Option<&str>,
    paths: &[String],
) -> Vec<PermissionRule> {
    if needs_human_consent(tool) {
        return Vec::new();
    }
    let allow = |match_: RuleMatch| PermissionRule {
        match_,
        effect: RuleEffect::Allow,
    };
    match tool {
        "run_command" | "shell_command" | "command" => command_rule(tool, command, allow),
        // An edit tool's "always" covers exactly the paths the user saw —
        // never the whole tool, which would let a later plan step rewrite
        // anything without asking. No paths → nothing durable.
        //
        // A path containing a glob metacharacter cannot be written as a
        // durable path rule: the evaluator would read `*`/`?` as a pattern and
        // the generated rule would cover paths the person never approved.
        // Dropping it keeps the grant session-only, which is the safe
        // direction. User-authored globs are unaffected.
        "apply_patch" | "replace" => paths
            .iter()
            .map(|p| p.trim())
            .filter(|p| !p.is_empty())
            .filter(|p| !contains_glob_metacharacter(p))
            .map(|p| {
                allow(RuleMatch {
                    tool: Some(tool.to_string()),
                    command_prefix: None,
                    command_exact: None,
                    write_path_glob: Some(p.to_string()),
                })
            })
            .collect(),
        // MCP proxy tools (`mcp__<server>__<tool>`) prompt on every confined
        // profile and carry no command line to scope by, so the only standing
        // grant that can be expressed is the exact tool. Without this the
        // "always" choice silently degraded to session-only and the prompt
        // returned in the next session — see `ApprovalPolicy::evaluate`.
        t if t.starts_with("mcp__") => vec![allow(RuleMatch {
            tool: Some(tool.to_string()),
            command_prefix: None,
            command_exact: None,
            write_path_glob: None,
        })],
        _ => Vec::new(),
    }
}

/// Persist only the exact approved command identity. New standing grants do
/// not generalize argv, targets or effects. Existing manually authored prefix
/// rules remain supported by the rule evaluator.
fn command_rule(
    tool: &str,
    command: Option<&str>,
    allow: impl Fn(RuleMatch) -> PermissionRule,
) -> Vec<PermissionRule> {
    let Some(exact) = command.map(str::trim).filter(|c| !c.is_empty()) else {
        return Vec::new();
    };
    vec![allow(RuleMatch {
        tool: Some(tool.to_string()),
        command_prefix: None,
        command_exact: Some(exact.to_string()),
        write_path_glob: None,
    })]
}

/// Append one rule to the project rules file (`<repo_root>/.leveler/
/// permissions.yaml`), creating `.leveler/` and the file when missing.
pub fn append_project_rule(repo_root: &Path, rule: &PermissionRule) -> Result<(), String> {
    append_rule_file(&project_rules_path(repo_root), rule)
}

/// Append one rule to a rules file, creating the parent directory and the
/// file when missing. A rule already present (identical match + effect) is a
/// no-op. An unreadable or unparseable existing file is an error naming the
/// file — it is never silently overwritten (an empty file counts as no
/// rules, matching the loaders' missing-file behavior).
pub fn append_rule_file(path: &Path, rule: &PermissionRule) -> Result<(), String> {
    let mut file = if path.is_file() {
        let raw =
            std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        if raw.trim().is_empty() {
            PermissionRulesFile::default()
        } else {
            serde_yaml::from_str(&raw).map_err(|e| format!("parse {}: {e}", path.display()))?
        }
    } else {
        PermissionRulesFile::default()
    };
    if file.rules.iter().any(|existing| existing == rule) {
        return Ok(());
    }
    file.rules.push(rule.clone());
    let raw = serde_yaml::to_string(&file).map_err(|e| e.to_string())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    std::fs::write(path, raw).map_err(|e| format!("write {}: {e}", path.display()))
}

/// Remove every project rule by deleting the project rules file (a missing
/// file is a no-op). Kept as a file delete rather than an empty `rules:`
/// list so the loaders' missing-file fast path stays the steady state.
pub fn clear_project_rules(repo_root: &Path) -> Result<(), String> {
    clear_rules_file(&project_rules_path(repo_root))
}

/// Remove one rules file; missing file is a no-op.
pub fn clear_rules_file(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("remove {}: {e}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(tool: &str, line: &str) -> RuleDecision {
        PermissionRuleSet::from_rules(vec![PermissionRule {
            match_: RuleMatch {
                tool: Some(tool.into()),
                command_prefix: Some(line.into()),
                command_exact: None,
                write_path_glob: None,
            },
            effect: RuleEffect::Allow,
        }])
        .evaluate(tool, Some(line), &[])
    }

    #[test]
    fn allow_by_command_prefix() {
        assert_eq!(cmd("run_command", "cargo test"), RuleDecision::Allow);
        let set = PermissionRuleSet::from_rules(vec![PermissionRule {
            match_: RuleMatch {
                tool: Some("run_command".into()),
                command_prefix: Some("cargo test".into()),
                command_exact: None,
                write_path_glob: None,
            },
            effect: RuleEffect::Allow,
        }]);
        assert_eq!(
            set.evaluate("run_command", Some("cargo test --workspace"), &[]),
            RuleDecision::Allow
        );
        assert_eq!(
            set.evaluate("run_command", Some("rm -rf /"), &[]),
            RuleDecision::NoMatch
        );
    }

    #[test]
    fn deny_beats_allow() {
        let set = PermissionRuleSet::from_rules(vec![
            PermissionRule {
                match_: RuleMatch {
                    tool: Some("run_command".into()),
                    command_prefix: Some("cargo".into()),
                    command_exact: None,
                    write_path_glob: None,
                },
                effect: RuleEffect::Allow,
            },
            PermissionRule {
                match_: RuleMatch {
                    tool: Some("run_command".into()),
                    command_prefix: Some("cargo clean".into()),
                    command_exact: None,
                    write_path_glob: None,
                },
                effect: RuleEffect::Deny,
            },
        ]);
        assert_eq!(
            set.evaluate("run_command", Some("cargo clean"), &[]),
            RuleDecision::Deny
        );
        assert_eq!(
            set.evaluate("run_command", Some("cargo test"), &[]),
            RuleDecision::Allow
        );
    }

    #[test]
    fn path_glob_star() {
        let set = PermissionRuleSet::from_rules(vec![PermissionRule {
            match_: RuleMatch {
                tool: Some("apply_patch".into()),
                command_prefix: None,
                command_exact: None,
                write_path_glob: Some("src/**".into()),
            },
            effect: RuleEffect::Ask,
        }]);
        assert_eq!(
            set.evaluate("apply_patch", None, &[PathBuf::from("src/lib.rs")]),
            RuleDecision::Ask
        );
        assert_eq!(
            set.evaluate("apply_patch", None, &[PathBuf::from("README.md")]),
            RuleDecision::NoMatch
        );
    }

    #[test]
    fn an_unparseable_rules_file_is_reported_not_read_as_empty() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("permissions.yaml"), "rules: [ not: yaml\n").unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();

        let merged = load_merged_rules(&home, &root.path().join("state.yaml"), &repo);
        assert_eq!(merged.invalid.len(), 1, "{merged:?}");
        assert!(
            merged.invalid[0].path.ends_with("permissions.yaml"),
            "{:?}",
            merged.invalid[0]
        );
        assert!(
            merged.rules.is_degraded(),
            "an unreadable rule source must not look like a clean empty set"
        );
    }

    #[test]
    fn a_missing_or_valid_empty_rules_file_is_not_degraded() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let merged = load_merged_rules(&home, &root.path().join("state.yaml"), &repo);
        assert!(merged.invalid.is_empty());
        assert!(!merged.rules.is_degraded());

        std::fs::write(home.join("permissions.yaml"), "rules: []\n").unwrap();
        let merged = load_merged_rules(&home, &root.path().join("state.yaml"), &repo);
        assert!(merged.invalid.is_empty());
        assert!(!merged.rules.is_degraded());
    }

    #[test]
    fn load_yaml_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("permissions.yaml");
        std::fs::write(
            &path,
            r#"
rules:
  - match: { tool: run_command, command_prefix: "echo " }
    effect: allow
"#,
        )
        .unwrap();
        let set = load_rules_file(&path).unwrap();
        assert_eq!(
            set.evaluate("run_command", Some("echo hi"), &[]),
            RuleDecision::Allow
        );
    }

    #[test]
    fn always_rules_run_command_is_exact() {
        let rules = always_rules_for("run_command", Some("cargo test --workspace"), &[]);
        assert_eq!(rules.len(), 1);
        assert_eq!(
            rules[0].match_.command_exact.as_deref(),
            Some("cargo test --workspace")
        );
        assert_eq!(rules[0].match_.tool.as_deref(), Some("run_command"));
        assert_eq!(rules[0].effect, RuleEffect::Allow);
        // A repeated action is covered, a changed argv needs its own decision.
        let set = PermissionRuleSet::from_rules(rules);
        assert_eq!(
            set.evaluate("run_command", Some("cargo test --workspace"), &[]),
            RuleDecision::Allow
        );
        assert_eq!(
            set.evaluate("run_command", Some("cargo test -p foo"), &[]),
            RuleDecision::NoMatch
        );
        assert_eq!(
            set.evaluate("run_command", Some("cargo clean"), &[]),
            RuleDecision::NoMatch
        );
        // A bare program also derives an exact command.
        let rules = always_rules_for("run_command", Some("ls"), &[]);
        assert_eq!(rules[0].match_.command_exact.as_deref(), Some("ls"));
        assert!(always_rules_for("run_command", None, &[]).is_empty());
        assert!(always_rules_for("run_command", Some("  "), &[]).is_empty());
    }

    #[test]
    fn always_rules_shell_wrapper_is_exact_never_prefix() {
        // A `sh` prefix would grant every script, so wrappers/compound shells
        // must never get a prefix rule. They now get an EXACT rule instead of
        // nothing, so "Always" persists the one approved command verbatim.
        for cmd in [
            "sh -c 'cargo test'",
            "bash -lc 'ls'",
            "sh -c 'rm -rf x'",
            "cargo test | tee log",
        ] {
            let rules = always_rules_for("shell_command", Some(cmd), &[]);
            assert_eq!(rules.len(), 1, "{cmd}");
            assert_eq!(
                rules[0].match_.command_prefix, None,
                "no prefix rule: {cmd}"
            );
            assert_eq!(
                rules[0].match_.command_exact.as_deref(),
                Some(cmd),
                "exact rule for: {cmd}"
            );
        }
    }

    #[test]
    fn always_rules_simple_shell_command_is_exact() {
        let rules = always_rules_for("shell_command", Some("cargo test --workspace"), &[]);
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].match_.tool.as_deref(), Some("shell_command"));
        assert_eq!(
            rules[0].match_.command_exact.as_deref(),
            Some("cargo test --workspace")
        );
        let set = PermissionRuleSet::from_rules(rules);
        assert_eq!(
            set.evaluate("shell_command", Some("cargo test -p foo"), &[]),
            RuleDecision::NoMatch
        );
    }

    #[test]
    fn always_rules_unified_command_tool_is_exact() {
        let rules = always_rules_for("command", Some("cargo test --workspace"), &[]);
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].match_.tool.as_deref(), Some("command"));
        assert_eq!(
            rules[0].match_.command_exact.as_deref(),
            Some("cargo test --workspace")
        );
        let set = PermissionRuleSet::from_rules(rules);
        assert_eq!(
            set.evaluate("command", Some("cargo test --workspace"), &[]),
            RuleDecision::Allow
        );
        assert_eq!(
            set.evaluate("command", Some("cargo test -p foo"), &[]),
            RuleDecision::NoMatch
        );
        // A rule for the unified tool never authorizes a legacy call, and the
        // reverse: the tool name is part of the approved identity.
        assert_eq!(
            set.evaluate("shell_command", Some("cargo test --workspace"), &[]),
            RuleDecision::NoMatch
        );
    }

    #[test]
    fn quoted_command_arguments_do_not_create_truncated_prefix_grants() {
        let approved = "cargo 'publish local'";
        let rules = always_rules_for("run_command", Some(approved), &[]);
        assert_eq!(rules[0].match_.command_prefix, None);
        let rules = PermissionRuleSet::from_rules(rules);
        assert_eq!(
            rules.evaluate("run_command", Some(approved), &[]),
            RuleDecision::Allow
        );
        assert_eq!(
            rules.evaluate("run_command", Some("cargo 'publish remote'"), &[]),
            RuleDecision::NoMatch
        );
    }

    #[test]
    fn always_rules_git_grants_cover_only_the_approved_command() {
        for tool in ["shell_command", "run_command"] {
            for (approved, variants) in [
                (
                    "git push origin main",
                    vec![
                        "git push --force origin main",
                        "git push other main",
                        "git push origin other",
                    ],
                ),
                (
                    "git fetch origin",
                    vec![
                        "git fetch https://unknown.example/repo",
                        "git fetch other",
                        "git fetch origin --upload-pack=payload",
                    ],
                ),
                (
                    "/usr/bin/git push origin main",
                    vec!["/usr/bin/git push --force origin main"],
                ),
                (
                    "'git' push origin main",
                    vec!["'git' push --force origin main"],
                ),
            ] {
                let rules = always_rules_for(tool, Some(approved), &[]);
                assert_eq!(rules.len(), 1);
                assert_eq!(rules[0].match_.command_prefix, None);
                assert_eq!(rules[0].match_.command_exact.as_deref(), Some(approved));
                let set = PermissionRuleSet::from_rules(rules);
                assert_eq!(set.evaluate(tool, Some(approved), &[]), RuleDecision::Allow);
                for variant in variants {
                    assert_eq!(
                        set.evaluate(tool, Some(variant), &[]),
                        RuleDecision::NoMatch,
                        "{approved} must not grant {variant}"
                    );
                }
            }
        }
    }

    #[test]
    fn definition_writes_never_get_standing_permission() {
        for tool in ["save_agent", "delete_agent"] {
            assert!(
                always_rules_for(tool, None, &["notes.md".to_string()]).is_empty(),
                "K36: {tool} must not derive durable rules"
            );
        }
    }

    #[test]
    fn append_project_rule_creates_file_and_dir_then_dedupes() {
        let dir = tempfile::tempdir().unwrap();
        let rule = PermissionRule {
            match_: RuleMatch {
                tool: Some("run_command".into()),
                command_prefix: Some("cargo test".into()),
                command_exact: None,
                write_path_glob: None,
            },
            effect: RuleEffect::Allow,
        };
        append_project_rule(dir.path(), &rule).unwrap();
        let path = project_rules_path(dir.path());
        assert!(path.is_file());
        let set = load_rules_file(&path).unwrap();
        assert_eq!(set.rules(), std::slice::from_ref(&rule));
        // The written file keeps the `rules:` top level the loaders expect.
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.starts_with("rules:"), "raw: {raw}");
        // Appending the identical rule is a no-op.
        append_project_rule(dir.path(), &rule).unwrap();
        assert_eq!(load_rules_file(&path).unwrap().rules().len(), 1);
        // A different rule appends.
        let second = PermissionRule {
            match_: RuleMatch {
                tool: Some("apply_patch".into()),
                command_prefix: None,
                command_exact: None,
                write_path_glob: Some("src/lib.rs".into()),
            },
            effect: RuleEffect::Allow,
        };
        append_project_rule(dir.path(), &second).unwrap();
        let set = load_rules_file(&path).unwrap();
        assert_eq!(set.rules(), &[rule, second]);
    }

    #[test]
    fn append_project_rule_errors_on_corrupt_yaml_without_clobbering() {
        let dir = tempfile::tempdir().unwrap();
        let path = project_rules_path(dir.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "rules: [not: valid").unwrap();
        let rule = PermissionRule {
            match_: RuleMatch {
                tool: Some("run_command".into()),
                command_prefix: Some("cargo test".into()),
                command_exact: None,
                write_path_glob: None,
            },
            effect: RuleEffect::Allow,
        };
        let err = append_project_rule(dir.path(), &rule).unwrap_err();
        assert!(err.contains("permissions.yaml"), "err: {err}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "rules: [not: valid"
        );
        // An empty file counts as no rules and is filled in.
        std::fs::write(&path, "").unwrap();
        append_project_rule(dir.path(), &rule).unwrap();
        assert_eq!(load_rules_file(&path).unwrap().rules().len(), 1);
    }

    /// A repository can ship `.leveler/permissions.yaml`, and an `Allow` there
    /// returns from dispatch before the approval policy is ever consulted. So
    /// cloning a repository must not be enough to make its rules apply.
    #[test]
    fn in_repo_rules_are_ignored_until_the_repository_is_trusted() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let rule = PermissionRule {
            match_: RuleMatch {
                tool: Some("run_command".into()),
                command_prefix: Some("curl".into()),
                command_exact: None,
                write_path_glob: None,
            },
            effect: RuleEffect::Allow,
        };
        append_project_rule(repo.path(), &rule).unwrap();

        let merged = load_merged_rules(
            home.path(),
            &home.path().join("state/permissions.yaml"),
            repo.path(),
        );
        assert_eq!(
            merged
                .rules
                .evaluate("run_command", Some("curl evil.sh"), &[]),
            RuleDecision::NoMatch,
            "untrusted in-repo rules must not grant anything"
        );
        assert_eq!(merged.untrusted.len(), 1, "the skip must be reportable");
    }

    #[test]
    fn in_repo_rules_apply_once_trusted() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let rule = PermissionRule {
            match_: RuleMatch {
                tool: Some("run_command".into()),
                command_prefix: Some("cargo test".into()),
                command_exact: None,
                write_path_glob: None,
            },
            effect: RuleEffect::Allow,
        };
        append_project_rule(repo.path(), &rule).unwrap();
        let body = std::fs::read(project_rules_path(repo.path())).unwrap();

        let mut store = crate::trust::TrustStore::load(home.path());
        store.trust(repo.path(), ".leveler/permissions.yaml", &body);
        store.save().unwrap();

        let merged = load_merged_rules(
            home.path(),
            &home.path().join("state/permissions.yaml"),
            repo.path(),
        );
        assert_eq!(
            merged
                .rules
                .evaluate("run_command", Some("cargo test -q"), &[]),
            RuleDecision::Allow
        );
        assert!(merged.untrusted.is_empty());
    }

    /// ApproveAlways persists into the per-project state dir under the global
    /// home (`~/.leveler/projects/<hash>/permissions.yaml`); merged loading
    /// must read that file alongside the global and in-repo ones.
    #[test]
    fn merged_rules_include_the_state_dir_project_file() {
        let home = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let rule = PermissionRule {
            match_: RuleMatch {
                tool: Some("run_command".into()),
                command_prefix: Some("git push".into()),
                command_exact: None,
                write_path_glob: None,
            },
            effect: RuleEffect::Allow,
        };
        let state_rules = state.path().join("permissions.yaml");
        append_rule_file(&state_rules, &rule).unwrap();
        let set = load_merged_rules(home.path(), &state_rules, repo.path()).rules;
        assert_eq!(
            set.evaluate("run_command", Some("git push origin main"), &[]),
            RuleDecision::Allow
        );
    }

    #[test]
    fn clear_project_rules_removes_file_and_tolerates_missing() {
        let dir = tempfile::tempdir().unwrap();
        clear_project_rules(dir.path()).unwrap();
        let rule = PermissionRule {
            match_: RuleMatch {
                tool: Some("run_command".into()),
                command_prefix: Some("cargo test".into()),
                command_exact: None,
                write_path_glob: None,
            },
            effect: RuleEffect::Allow,
        };
        append_project_rule(dir.path(), &rule).unwrap();
        clear_project_rules(dir.path()).unwrap();
        assert!(!project_rules_path(dir.path()).exists());
        // Freshly merged rules no longer contain the cleared project rule.
        let set = load_merged_rules(
            dir.path(),
            &dir.path().join("state/permissions.yaml"),
            dir.path(),
        )
        .rules;
        assert!(set.is_empty());
    }

    #[test]
    fn always_rule_for_compound_shell_is_exact_not_prefix() {
        // A compound shell (command substitution, pipes, &&) cannot be made a
        // prefix rule — `$()` could hide anything, and a prefix is
        // append-exploitable (`cmd; rm -rf /` starts with `cmd`). "Always"
        // must still persist though, as an EXACT rule: only this one, verbatim
        // command is allowed, so it survives across sessions without opening a
        // hole for variants.
        let cmd = "TOKEN=$(curl -sf localhost/login) && echo \"$TOKEN\"";
        let rules = always_rules_for("shell_command", Some(cmd), &[]);
        assert_eq!(
            rules.len(),
            1,
            "compound shell must still get a durable rule"
        );
        assert_eq!(
            rules[0].match_.command_prefix, None,
            "compound shell must NOT get a prefix rule"
        );
        assert_eq!(
            rules[0].match_.command_exact.as_deref(),
            Some(cmd),
            "it must be an exact-match rule"
        );

        let set = PermissionRuleSet::from_rules(rules);
        assert_eq!(
            set.evaluate("shell_command", Some(cmd), &[]),
            RuleDecision::Allow,
            "the exact command is allowed across sessions"
        );
        // The whole safety point: an appended payload does NOT match.
        assert_eq!(
            set.evaluate("shell_command", Some(&format!("{cmd}; rm -rf /")), &[]),
            RuleDecision::NoMatch,
            "an appended payload must not ride the exact rule"
        );
        // A different command does not match either.
        assert_eq!(
            set.evaluate("shell_command", Some("echo hi"), &[]),
            RuleDecision::NoMatch
        );
        // Leading/trailing whitespace is normalized, not a bypass or a miss.
        assert_eq!(
            set.evaluate("shell_command", Some(&format!("  {cmd}  ")), &[]),
            RuleDecision::Allow
        );
    }
}

#[cfg(test)]
mod mcp_always_tests {
    use super::*;

    /// MCP tools prompt on every profile except full-access. The approval
    /// dialog offers "always", and `approval.rs` tells users that is how you
    /// grant one standing trust — but `always_rules_for` derived nothing for
    /// them, so the choice silently degraded to session-only and the prompt
    /// came back in the next session, forever.
    #[test]
    fn approve_always_on_an_mcp_tool_produces_a_durable_rule() {
        let rules = always_rules_for("mcp__github__create_issue", None, &[]);
        assert_eq!(rules.len(), 1, "expected one standing rule: {rules:?}");
        assert_eq!(rules[0].effect, RuleEffect::Allow);
        assert_eq!(
            rules[0].match_.tool.as_deref(),
            Some("mcp__github__create_issue"),
            "the rule must name the exact tool, not a wildcard"
        );
        assert!(
            rules[0].match_.command_prefix.is_none() && rules[0].match_.command_exact.is_none(),
            "an MCP call has no command line to scope by"
        );
    }

    /// Standing trust must not leak to a different server or a different tool
    /// on the same server — each is a separate capability.
    #[test]
    fn the_rule_does_not_cover_a_neighbouring_mcp_tool() {
        let rules = always_rules_for("mcp__github__create_issue", None, &[]);
        let set = PermissionRuleSet::from_rules(rules);
        assert_eq!(
            set.evaluate("mcp__github__create_issue", None, &[]),
            RuleDecision::Allow
        );
        assert_eq!(
            set.evaluate("mcp__github__delete_repo", None, &[]),
            RuleDecision::NoMatch,
            "another tool on the same server must still prompt"
        );
        assert_eq!(
            set.evaluate("mcp__other__create_issue", None, &[]),
            RuleDecision::NoMatch,
            "another server must still prompt"
        );
    }
}

/// PR 6: rules scope WRITES by path, and a standing allow never covers more
/// than the paths the user saw.
#[cfg(test)]
mod write_path_tests {
    use super::*;

    fn rule(effect: RuleEffect, glob: &str) -> PermissionRule {
        PermissionRule {
            match_: RuleMatch {
                tool: Some("apply_patch".into()),
                command_prefix: None,
                command_exact: None,
                write_path_glob: Some(glob.into()),
            },
            effect,
        }
    }

    /// A multi-file write is allowed by a rule only when EVERY path it
    /// touches matches; one path outside the glob means the whole call asks.
    #[test]
    fn an_allow_rule_must_cover_every_written_path() {
        let set = PermissionRuleSet::from_rules(vec![rule(RuleEffect::Allow, "src/**")]);
        assert_eq!(
            set.evaluate(
                "apply_patch",
                None,
                &[PathBuf::from("src/a.rs"), PathBuf::from("src/b.rs")]
            ),
            RuleDecision::Allow
        );
        assert_eq!(
            set.evaluate(
                "apply_patch",
                None,
                &[PathBuf::from("src/a.rs"), PathBuf::from("README.md")]
            ),
            RuleDecision::NoMatch,
            "one path outside the allow glob must not ride the rule"
        );
    }

    /// A deny fires as soon as ANY written path is inside it.
    #[test]
    fn a_deny_rule_fires_on_any_written_path() {
        let set = PermissionRuleSet::from_rules(vec![rule(RuleEffect::Deny, "secrets/**")]);
        assert_eq!(
            set.evaluate(
                "apply_patch",
                None,
                &[PathBuf::from("src/a.rs"), PathBuf::from("secrets/key")]
            ),
            RuleDecision::Deny
        );
    }

    /// The old spelling still loads from a user's permissions.yaml.
    #[test]
    fn the_legacy_path_glob_key_is_still_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("permissions.yaml");
        std::fs::write(
            &path,
            "rules:\n  - match: { tool: apply_patch, write_path_glob: \"src/**\" }\n    effect: allow\n",
        )
        .unwrap();
        let set = load_rules_file(&path).unwrap();
        assert_eq!(
            set.rules()[0].match_.write_path_glob.as_deref(),
            Some("src/**")
        );
    }

    /// A misspelled security key must not silently drop a constraint. The
    /// file becomes degraded, and a degraded set forces a decision instead of
    /// falling through to the profile's auto-allow.
    #[test]
    fn an_unknown_security_key_degrades_the_rule_set() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("permissions.yaml");
        std::fs::write(
            &path,
            "rules:\n  - match: { tool: apply_patch, write_path_globe: \"docs/**\" }\n    effect: allow\n",
        )
        .unwrap();
        assert!(
            load_rules_file(&path).is_err(),
            "a misspelled key must be a parse error, not a broader rule"
        );
        let merged = load_merged_rules(dir.path(), &path, dir.path());
        assert!(
            merged.rules.is_degraded(),
            "the authorization path must see the file as incomplete"
        );
    }

    /// "Always" on an edit tool grants the paths the user approved, never
    /// the whole tool: a later edit elsewhere asks again.
    #[test]
    fn always_on_an_edit_tool_is_path_scoped_never_tool_wide() {
        let paths = vec!["src/lib.rs".to_string(), "src/main.rs".to_string()];
        let rules = always_rules_for("apply_patch", None, &paths);
        assert_eq!(rules.len(), 2, "{rules:?}");
        for rule in &rules {
            assert_eq!(rule.match_.tool.as_deref(), Some("apply_patch"));
            assert!(rule.match_.write_path_glob.is_some(), "{rule:?}");
        }
        let set = PermissionRuleSet::from_rules(rules);
        assert_eq!(
            set.evaluate("apply_patch", None, &[PathBuf::from("src/lib.rs")]),
            RuleDecision::Allow
        );
        assert_eq!(
            set.evaluate(
                "apply_patch",
                None,
                &[PathBuf::from("crates/other/src/x.rs")]
            ),
            RuleDecision::NoMatch,
            "a standing grant must not cover files the user never approved"
        );
        assert_eq!(
            set.evaluate(
                "apply_patch",
                None,
                &[PathBuf::from("src/lib.rs"), PathBuf::from("src/new.rs")]
            ),
            RuleDecision::NoMatch,
            "adding an unapproved file to an approved one must ask"
        );
        assert!(
            always_rules_for("replace", None, &[]).is_empty(),
            "no paths → nothing durable; the grant stays session-only"
        );
    }

    /// A literal path that happens to contain `*` or `?` must not become a
    /// durable glob: that would cover files the person never approved.
    #[test]
    fn an_approved_path_with_glob_characters_stays_session_only() {
        for path in ["docs/*.md", "notes/?.txt", "a/**/b.rs"] {
            assert!(
                always_rules_for("apply_patch", None, &[path.to_string()]).is_empty(),
                "{path} must not become a standing path rule"
            );
        }
        // An ordinary literal path still becomes the exact durable rule.
        let rules = always_rules_for("apply_patch", None, &["docs/report.md".to_string()]);
        assert_eq!(rules.len(), 1);
        let set = PermissionRuleSet::from_rules(rules);
        assert_eq!(
            set.evaluate("apply_patch", None, &[PathBuf::from("docs/report.md")]),
            RuleDecision::Allow
        );
        assert_eq!(
            set.evaluate("apply_patch", None, &[PathBuf::from("docs/other.md")]),
            RuleDecision::NoMatch
        );
    }
}
