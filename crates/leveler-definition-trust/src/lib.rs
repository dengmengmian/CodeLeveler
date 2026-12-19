//! Trusted definition admission.
//!
//! `AGENTS.md` at any depth is standard coding-agent project context: it is
//! loaded by default in every mode and is not a trust item. Gated definitions
//! are `.leveler/instructions.md`, `.leveler/rules/*.md`, declarative agents
//! (`agent.yaml` + `instructions.md`) and skills (`SKILL.md`); the harness puts
//! them into the model's control context only after a human approves their
//! exact bytes. A sandboxed shell may be able to create such a file in a
//! workspace (Windows cannot name-fence a path that does not exist, and
//! creation of a missing `.leveler` directory is possible on every backend
//! that binds only existing protected paths). File existence therefore cannot
//! be the trust signal.
//!
//! The gate is content-addressed, exactly like the existing in-repo executable
//! config trust: a human approves a definition's exact bytes, and the store
//! records that digest. Any later byte change — by a teammate, `git pull`, the
//! agent, or a confined shell — invalidates the record. A missing store, a
//! corrupt store, a store that lives inside the project it grants for, and an
//! unreadable definition all resolve to *untrusted*. Nothing here trusts a
//! path because it exists, is git-tracked, or has a familiar name.
//!
//! Built-ins compiled into the binary are a separate source rule; callers do
//! not ask this gate about them.

mod diff;
mod discovery;
mod session;
mod store;
mod view;

pub use diff::{MAX_DIFF_CELLS, sanitize_line, unified_diff};

pub use discovery::{
    DefinitionCandidate, DiscoveryRoots, discover, discover_project, discover_user,
    read_candidate_digest,
};
pub use session::{
    BaselineProvenance, SessionDefinitionBaseline, SessionDefinitionTrust, SessionTrustSource,
};
pub use store::{
    ApprovalReport, ApprovalRequest, ApprovalSurface, DefinitionTrustStore, StoreLoad, StoreStatus,
    TrustStoreError, approve, read_snapshot, revoke_all, revoke_definition, store_path,
};
pub use view::{DefinitionTrust, DefinitionTrustView, TrustAuditEntry};

use serde::{Deserialize, Serialize};

/// Schema version of the definition trust store.
pub const STORE_VERSION: u32 = 1;

/// The store file name under the Leveler home.
pub const STORE_FILE_NAME: &str = "definition-trust.yaml";

/// What kind of definition this identity names.
///
/// The kind is an audit label; identity lives in [`DefinitionIdentity`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefinitionKind {
    /// The workspace-root `AGENTS.md`.
    RootAgents,
    /// An `AGENTS.md` below the workspace root.
    NestedAgents,
    /// `.leveler/instructions.md`.
    Instructions,
    /// `.leveler/rules/*.md`.
    RuleFile,
    /// One declarative agent (`agent.yaml` plus `instructions.md`).
    Agent,
    /// One skill (`SKILL.md`).
    Skill,
}

impl DefinitionKind {
    /// Stable store-key prefix. All rule documents share one namespace so the
    /// same file cannot be approved as one kind and loaded as another.
    pub fn key_prefix(self) -> &'static str {
        match self {
            Self::RootAgents | Self::NestedAgents | Self::Instructions | Self::RuleFile => "rule",
            Self::Agent => "agent",
            Self::Skill => "skill",
        }
    }

    /// Stable audit code (not a display string).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RootAgents => "root_agents",
            Self::NestedAgents => "nested_agents",
            Self::Instructions => "instructions",
            Self::RuleFile => "rule_file",
            Self::Agent => "agent",
            Self::Skill => "skill",
        }
    }

    /// Whether FullAccess may adopt this kind from the session baseline.
    ///
    /// Rules and skills are instruction/procedure text. A declarative agent
    /// definition configures a child execution with its own tool surface, so
    /// it keeps requiring the persistent human approval even in Full.
    pub fn is_full_adoptable(self) -> bool {
        !matches!(self, Self::Agent | Self::RootAgents | Self::NestedAgents)
    }

    /// Whether this kind is project instruction loaded without a trust
    /// approval.
    ///
    /// `AGENTS.md` is the standard coding-agent instruction entry point: it is
    /// project context, not an executable definition. It still goes through
    /// the same bounded, symlink-safe rule reader and structured error path;
    /// only the human approval gate is removed. Skills, `.leveler/rules/*.md`,
    /// `.leveler/instructions.md` and declarative agents keep their existing
    /// approval policy.
    pub fn is_default_loaded(self) -> bool {
        matches!(self, Self::RootAgents | Self::NestedAgents)
    }
}

/// Where a definition came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefinitionScope {
    /// Inside the workspace. A confined shell can reach these paths.
    Project,
    /// User configuration or user-wide compatibility roots. The execution
    /// sandbox does not grant writes there; the gate still binds the exact
    /// bytes so an editor change or an authoring tool does not inherit an old
    /// approval.
    User,
    /// Compiled into the binary. Never evaluated by this crate.
    Builtin,
}

impl DefinitionScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::User => "user",
            Self::Builtin => "builtin",
        }
    }
}

/// The stable identity of one authority-bearing definition.
///
/// The identity is the store key. It deliberately excludes the absolute path:
/// a project keeps its approvals when it moves, a copied tree does not inherit
/// another project's approvals (the domain key is the canonical project root),
/// and a path alias is a different identity unless it resolves to the same
/// approved key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DefinitionIdentity {
    pub scope: DefinitionScope,
    pub kind: DefinitionKind,
    /// Store key, e.g. `rule:src/AGENTS.md`, `agent:.leveler/agents/reviewer`,
    /// `skill:user:codex:foo`.
    pub id: String,
    /// Human-facing, workspace-relative (or user-root-relative) label.
    pub display: String,
}

impl DefinitionIdentity {
    /// A definition inside the workspace. `relative` is the workspace-relative
    /// path of the thing being approved: a rule document's path, an agent
    /// directory, or a skill directory.
    pub fn project(kind: DefinitionKind, relative: &str) -> Option<Self> {
        let display = clean_relative(relative)?;
        let normalized = if cfg!(windows) {
            display.to_lowercase()
        } else {
            display.clone()
        };
        Some(Self {
            scope: DefinitionScope::Project,
            kind,
            id: format!("{}:{normalized}", kind.key_prefix()),
            display,
        })
    }

    /// A user-scope agent under `<leveler-home>/agents/<name>`.
    pub fn user_agent(name: &str) -> Option<Self> {
        let display = clean_relative(name)?;
        let normalized = if cfg!(windows) {
            display.to_lowercase()
        } else {
            display.clone()
        };
        Some(Self {
            scope: DefinitionScope::User,
            kind: DefinitionKind::Agent,
            id: format!("agent:user:{normalized}"),
            display: format!("agents/{display}"),
        })
    }

    /// A user-scope skill. `source` is the ecosystem root label (`leveler`,
    /// `codex`, `agents`, `claude`).
    pub fn user_skill(source: &str, name: &str) -> Option<Self> {
        let display_name = clean_relative(name)?;
        let display_source = clean_relative(source)?;
        let normalized_name = if cfg!(windows) {
            display_name.to_lowercase()
        } else {
            display_name.clone()
        };
        let normalized_source = if cfg!(windows) {
            display_source.to_lowercase()
        } else {
            display_source.clone()
        };
        Some(Self {
            scope: DefinitionScope::User,
            kind: DefinitionKind::Skill,
            id: format!("skill:user:{normalized_source}:{normalized_name}"),
            display: format!("{display_source}/skills/{display_name}"),
        })
    }

    pub fn single_digest(bytes: &[u8]) -> String {
        leveler_extensions::single_digest(bytes)
    }

    pub fn agent_digest(manifest: &[u8], instructions: &[u8]) -> String {
        leveler_extensions::agent_digest(manifest, instructions)
    }

    pub fn skill_package_digest(parts: &[SkillPackagePart]) -> String {
        leveler_extensions::skill_package_digest(parts)
    }
}

pub use leveler_extensions::{
    MAX_SKILL_PACKAGE_BYTES, MAX_SKILL_PACKAGE_FILES, SkillPackagePart, clean_relative,
    normalize_relative, read_skill_package,
};

/// The domain key a project's approvals are stored under. Canonicalized so
/// `.`, relative and symlinked spellings of one checkout agree; case-folded on
/// Windows for the same reason as relative paths.
pub fn project_domain(root: &std::path::Path) -> String {
    let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    normalize_absolute(&canonical)
}

/// The user domain is one global namespace: user agents and user-wide skills
/// follow the person, not a project.
pub const USER_DOMAIN: &str = "user";

/// Resolve a possibly relative path against the process cwd before comparing.
/// A relative `LEVELER_HOME` otherwise compares as "outside" every absolute
/// project even when it lands inside the current checkout.
fn resolve_for_compare(path: &std::path::Path) -> std::path::PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    canonicalize_lenient(&absolute)
}

/// Canonicalize the deepest ancestor that exists and re-append the components
/// that do not.
///
/// `std::fs::canonicalize` refuses a path that has not been created yet. Keeping
/// the caller's spelling for that case disagrees with every existing root the
/// result is compared against: on macOS `/var` is a symlink to `/private/var`,
/// so a missing store inside a temp-rooted project read as outside it, and a
/// missing snapshot under the trust store read as an ordinary file. Both are
/// the fail-open direction for the trust and runtime-control boundaries.
fn canonicalize_lenient(path: &std::path::Path) -> std::path::PathBuf {
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    let mut cursor = path;
    loop {
        if let Ok(canonical) = cursor.canonicalize() {
            let mut resolved = canonical;
            for name in missing.iter().rev() {
                resolved.push(name);
            }
            return resolved;
        }
        match (cursor.parent(), cursor.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_owned());
                cursor = parent;
            }
            // No component of the path resolves (or this is a filesystem
            // root): the caller's spelling is the only one available.
            _ => return path.to_path_buf(),
        }
    }
}

fn normalize_absolute(path: &std::path::Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = text.trim_end_matches('/');
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text.to_string()
    }
}

/// Compare spelling for the trust-store namespace. `std::fs::canonicalize`
/// returns a Windows verbatim `\\?\` path while an agent-supplied spelling
/// does not; stripping the marker here keeps the store identity stable without
/// changing the persisted project-domain keys.
fn compare_absolute(path: &std::path::Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = text.trim_end_matches('/');
    let text = if cfg!(windows) {
        if let Some(rest) = text.strip_prefix("//?/UNC/") {
            format!("//{rest}")
        } else {
            text.strip_prefix("//?/").unwrap_or(text).to_string()
        }
    } else {
        text.to_string()
    };
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

/// Whether `store_root` (the Leveler home) is outside `project_root`. A store
/// inside the project could be authored by the same sandboxed shell the gate
/// defends against, so such an arrangement grants nothing.
pub fn store_is_outside_project(
    store_root: &std::path::Path,
    project_root: &std::path::Path,
) -> bool {
    let store = resolve_for_compare(store_root);
    let project = resolve_for_compare(project_root);
    if !cfg!(windows) {
        return !store.starts_with(&project);
    }
    let store = compare_absolute(&store);
    let project = compare_absolute(&project);
    !(store == project
        || store
            .strip_prefix(&project)
            .is_some_and(|rest| rest.starts_with('/')))
}

/// Whether `candidate` names the definition trust store, its lock file, or a
/// file under its snapshot directory.
///
/// Tool-facing writes must never author these files: a forged approval record
/// is equivalent to a human approval. The comparison resolves the deepest
/// existing ancestor of an existing or not-yet-created candidate, so a
/// junction/symlink alias inside a writable workspace cannot spell the store
/// as an innocent relative path.
pub fn is_trust_store_path(store_root: &std::path::Path, candidate: &std::path::Path) -> bool {
    let store = resolve_for_compare(store_root);
    let candidate = resolve_for_compare(candidate);
    if paths_equal(&candidate, &store.join(STORE_FILE_NAME))
        || paths_equal(&candidate, &crate::store::lock_path(&store))
    {
        return true;
    }
    if path_is_under(&crate::store::snapshot_root(&store), &candidate) {
        return true;
    }
    // Atomic writes leave a `.definition-trust.yaml.tmp-*` beside the store.
    // No tool may author one: a later rename would make it the store.
    candidate
        .parent()
        .is_some_and(|parent| paths_equal(parent, &store))
        && candidate
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(&format!(".{STORE_FILE_NAME}.tmp-")))
}

/// Whether `candidate` is, is under, or contains the runtime's local-control
/// namespace (`<home>/run/sockets`).
///
/// That namespace holds the daemon's access token, ownership lock and Unix
/// socket. A sandboxed agent must not read the token (it could authenticate as
/// a trusted local client) and must not be able to search a parent directory
/// that recursively exposes it. File tools call this before any content read;
/// the OS sandbox masks the same directory for child commands.
pub fn is_runtime_control_path(home_root: &std::path::Path, candidate: &std::path::Path) -> bool {
    let control = resolve_for_compare(home_root).join("run").join("sockets");
    let candidate = resolve_for_compare(candidate);
    path_is_under(&control, &candidate) || path_is_under(&candidate, &control)
}

/// Whether `candidate` names a host-authored security configuration file:
/// the global hook list, the global permission rules, or the per-project
/// rule file the runtime maintains under its own state directory.
///
/// These files grant code execution (hooks) and standing Allow rules
/// (permissions) on the next engine build. A restricted Agent that could
/// write them would author its own approval, so file tools and Agent command
/// sandboxes treat them as controls, exactly like the trust store.
pub fn is_host_security_config_path(
    home_root: &std::path::Path,
    candidate: &std::path::Path,
) -> bool {
    let home = resolve_for_compare(home_root);
    let candidate = resolve_for_compare(candidate);
    if paths_equal(&candidate, &home.join("hooks.yaml"))
        || paths_equal(&candidate, &home.join("permissions.yaml"))
    {
        return true;
    }
    path_is_under(&home.join("state").join("projects"), &candidate)
}

/// Whether `candidate` names the host-generated credential store
/// (`<home>/secrets`). Values there were delivered to one session's
/// environment; another session's Agent reading them would be a credential
/// leak that its own scrub does not cover.
pub fn is_host_credential_store_path(
    home_root: &std::path::Path,
    candidate: &std::path::Path,
) -> bool {
    let store = resolve_for_compare(home_root).join("secrets");
    let candidate = resolve_for_compare(candidate);
    path_is_under(&store, &candidate) || path_is_under(&candidate, &store)
}

fn paths_equal(left: &std::path::Path, right: &std::path::Path) -> bool {
    if cfg!(windows) {
        compare_absolute(left) == compare_absolute(right)
    } else {
        left == right
    }
}

fn path_is_under(root: &std::path::Path, candidate: &std::path::Path) -> bool {
    if cfg!(windows) {
        let root = compare_absolute(root);
        let candidate = compare_absolute(candidate);
        candidate == root
            || candidate
                .strip_prefix(&root)
                .is_some_and(|rest| rest.starts_with('/'))
    } else {
        candidate.starts_with(root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_identities_reject_escapes_and_absolute_paths() {
        assert!(normalize_relative("../AGENTS.md").is_none());
        assert!(normalize_relative("a/../../AGENTS.md").is_none());
        assert!(normalize_relative("C:/Windows/AGENTS.md").is_none());
        assert!(normalize_relative("/etc/AGENTS.md").is_none());
        assert_eq!(
            normalize_relative("./src//AGENTS.md").as_deref(),
            Some(if cfg!(windows) {
                "src/agents.md"
            } else {
                "src/AGENTS.md"
            })
        );
    }

    #[test]
    fn agent_digest_covers_both_files_and_resists_concatenation() {
        let a = DefinitionIdentity::agent_digest(b"m1", b"i1");
        assert_ne!(a, DefinitionIdentity::agent_digest(b"m1", b"i2"));
        assert_ne!(a, DefinitionIdentity::agent_digest(b"m2", b"i1"));
        // Length framing keeps ("ab","c") distinct from ("a","bc").
        assert_ne!(
            DefinitionIdentity::agent_digest(b"ab", b"c"),
            DefinitionIdentity::agent_digest(b"a", b"bc")
        );
    }

    #[test]
    fn user_identities_are_global_and_source_tagged() {
        let codex = DefinitionIdentity::user_skill("codex", "foo").unwrap();
        let native = DefinitionIdentity::user_skill("leveler", "foo").unwrap();
        assert_ne!(codex.id, native.id);
        assert_eq!(codex.scope, DefinitionScope::User);
        assert!(DefinitionIdentity::user_agent("reviewer").is_some());
    }

    #[test]
    fn a_skill_package_digest_binds_names_and_contents() {
        let plain = vec![
            SkillPackagePart {
                relative: "SKILL.md".into(),
                path: "SKILL.md".into(),
                bytes: b"body".to_vec(),
            },
            SkillPackagePart {
                relative: "references/a.md".into(),
                path: "references/a.md".into(),
                bytes: b"A".to_vec(),
            },
        ];
        let mut renamed = plain.clone();
        renamed[1].relative = "references/b.md".into();
        let mut changed = plain.clone();
        changed[1].bytes = b"B".to_vec();
        let baseline = DefinitionIdentity::skill_package_digest(&plain);
        assert_ne!(baseline, DefinitionIdentity::skill_package_digest(&renamed));
        assert_ne!(baseline, DefinitionIdentity::skill_package_digest(&changed));
        // Framing keeps a reference that starts like the previous one distinct.
        let split = vec![
            SkillPackagePart {
                relative: "references/a".into(),
                path: "references/a".into(),
                bytes: b"bc".to_vec(),
            },
            SkillPackagePart {
                relative: "references/b".into(),
                path: "references/b".into(),
                bytes: b"".to_vec(),
            },
        ];
        let joined = vec![
            SkillPackagePart {
                relative: "references/a".into(),
                path: "references/a".into(),
                bytes: b"b".to_vec(),
            },
            SkillPackagePart {
                relative: "references/b".into(),
                path: "references/b".into(),
                bytes: b"c".to_vec(),
            },
        ];
        assert_ne!(
            DefinitionIdentity::skill_package_digest(&split),
            DefinitionIdentity::skill_package_digest(&joined)
        );
    }

    #[test]
    fn reading_a_skill_package_includes_nested_references() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("SKILL.md"), "---\nname: x\n---\nbody\n").unwrap();
        std::fs::create_dir_all(dir.path().join("references/nested")).unwrap();
        std::fs::write(dir.path().join("references/a.md"), "A").unwrap();
        std::fs::write(dir.path().join("references/nested/b.md"), "B").unwrap();
        let package = read_skill_package(&dir.path().join("SKILL.md")).unwrap();
        let names: Vec<_> = package.iter().map(|part| part.relative.as_str()).collect();
        assert_eq!(
            names,
            vec!["SKILL.md", "references/a.md", "references/nested/b.md"]
        );
        assert_eq!(package[0].bytes, b"---\nname: x\n---\nbody\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_reference_is_refused() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("SKILL.md"), "---\nname: x\n---\nbody\n").unwrap();
        std::fs::write(outside.path().join("secret.md"), "SECRET").unwrap();
        std::fs::create_dir_all(dir.path().join("references")).unwrap();
        symlink(
            outside.path().join("secret.md"),
            dir.path().join("references/alias.md"),
        )
        .unwrap();
        let error = read_skill_package(&dir.path().join("SKILL.md")).unwrap_err();
        assert!(error.contains("symlink"), "{error}");
    }
}

#[cfg(test)]
mod path_boundary_tests {
    use super::*;

    #[test]
    fn a_relative_store_inside_the_project_is_refused() {
        let base = std::path::PathBuf::from("target")
            .join(format!("leveler-relative-trust-{}", std::process::id()));
        let project = base.join("project");
        let store = project.join("nested-home");
        std::fs::create_dir_all(project.join("nested-home")).unwrap();
        assert!(
            !store_is_outside_project(&store, &project),
            "a relative store that lands inside the project must be refused"
        );
        // The same spelling for a sibling is outside.
        let sibling = base.join("other-home");
        std::fs::create_dir_all(&sibling).unwrap();
        assert!(store_is_outside_project(&sibling, &project));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_missing_store_inside_the_project_is_still_refused() {
        let project = tempfile::tempdir().unwrap();
        let store = project.path().join("not-created-yet");
        assert!(!store_is_outside_project(&store, project.path()));
        let view = DefinitionTrustView::load(&store, Some(project.path()));
        assert_eq!(view.status(), crate::store::StoreStatus::InsideProject);
    }

    #[test]
    fn the_runtime_control_namespace_is_recognized_in_both_directions() {
        let home = tempfile::tempdir().unwrap();
        let sockets = home.path().join("run/sockets");
        assert!(is_runtime_control_path(home.path(), &sockets));
        assert!(is_runtime_control_path(
            home.path(),
            &sockets.join("repo.sock")
        ));
        assert!(is_runtime_control_path(
            home.path(),
            &sockets.join("repo.token")
        ));
        // A directory the token could be searched from names the boundary too.
        assert!(is_runtime_control_path(home.path(), home.path()));
        assert!(is_runtime_control_path(
            home.path(),
            &home.path().join("run")
        ));
        assert!(!is_runtime_control_path(
            home.path(),
            &home.path().join("cache/tools")
        ));
        assert!(!is_runtime_control_path(
            home.path(),
            &home.path().join("run/sandboxes/x")
        ));
    }

    #[test]
    fn the_definition_store_namespace_is_recognized() {
        let home = tempfile::tempdir().unwrap();
        let store = home.path().join(STORE_FILE_NAME);
        assert!(is_trust_store_path(home.path(), &store));
        assert!(is_trust_store_path(
            home.path(),
            &home.path().join("definition-trust.lock")
        ));
        assert!(is_trust_store_path(
            home.path(),
            &home.path().join("definition-trust/snapshots/abc")
        ));
        assert!(is_trust_store_path(
            home.path(),
            &home.path().join(format!(".{STORE_FILE_NAME}.tmp-1-2"))
        ));
        assert!(!is_trust_store_path(
            home.path(),
            &home.path().join("config.toml")
        ));
        assert!(!is_trust_store_path(
            home.path(),
            &home.path().join("other/definition-trust.yaml")
        ));
    }
}
