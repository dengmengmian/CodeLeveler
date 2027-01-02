//! Historical Git identity and directory policy for Coding memory.
use leveler_mindspace::memory_engine::MemoryStorage;
use std::path::Path;

pub fn for_workspace(cwd: &Path, root: &Path) -> MemoryStorage {
    MemoryStorage::scoped(
        root,
        root.join("workspaces").join(workspace_dir_name(cwd)),
        cwd,
        is_ephemeral_cwd(cwd),
    )
}

/// Human-friendly workspace directory name: `{slug}-{hash8}`.
pub fn workspace_dir_name(cwd: &Path) -> String {
    let (slug, hash_input) = match repo_identity(cwd) {
        Some(repo_id) => {
            let slug_source = repo_id.rsplit('/').next().unwrap_or(&repo_id);
            (slugify(slug_source, 40), repo_id)
        }
        None => {
            let canonical = dunce::canonicalize(cwd).unwrap_or_else(|_| {
                tracing::warn!(
                    path = %cwd.display(),
                    "could not canonicalize workspace path for memory hash; using raw path"
                );
                cwd.to_path_buf()
            });
            let dir_name = canonical
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("workspace");
            (
                slugify(dir_name, 40),
                canonical.to_string_lossy().into_owned(),
            )
        }
    };
    let slug = if slug.is_empty() { "workspace" } else { &slug };
    let hash = blake3::hash(hash_input.as_bytes());
    let hex = hash.to_hex();
    let hash8 = hex.get(..8).unwrap_or(&*hex);
    format!("{slug}-{hash8}")
}

/// Normalized `org/repo` identity of the git repository containing `cwd`.
///
/// Uses the `git` CLI rather than a linked libgit2: the workspace already owns
/// a subprocess-based VCS layer, and a subdirectory must resolve to its
/// repository so memory follows the project rather than the launch directory.
fn repo_identity(cwd: &Path) -> Option<String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["config", "--get", "remote.origin.url"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let url = String::from_utf8(output.stdout).ok()?;
    normalize_remote_url(url.trim())
}

/// Normalize a git remote URL to `org/repo` form.
/// Strips protocol prefix, host, and trailing `.git`.
fn normalize_remote_url(url: &str) -> Option<String> {
    let path = if let Some(colon_pos) = url.find(':') {
        // SSH format: git@github.com:org/repo.git
        if url
            .get(..colon_pos)
            .is_some_and(|head| head.contains('@') && !head.contains('/'))
        {
            url.get(colon_pos + 1..)?
        } else {
            // HTTPS/SSH-with-scheme: https://github.com/org/repo.git
            url.split("//")
                .nth(1)
                .and_then(|after_scheme| after_scheme.split_once('/'))
                .map(|(_, path)| path)?
        }
    } else {
        return None;
    };

    let cleaned = path
        .trim_end_matches(".git")
        .trim_end_matches('/')
        .trim_start_matches('/');

    if cleaned.is_empty() || !cleaned.contains('/') {
        return None;
    }
    Some(cleaned.to_string())
}

/// URL-safe slug: lowercase, non-alphanumerics become `-`, consecutive dashes
/// collapse, truncated to `max_len` characters and trimmed of edge dashes.
pub fn slugify(input: &str, max_len: usize) -> String {
    let slug: String = input
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let mut collapsed = String::with_capacity(slug.len());
    let mut last_dash = false;
    for c in slug.chars() {
        if c == '-' {
            if !last_dash {
                collapsed.push(c);
            }
            last_dash = true;
        } else {
            collapsed.push(c);
            last_dash = false;
        }
    }
    collapsed
        .trim_matches('-')
        .chars()
        .take(max_len)
        .collect::<String>()
        .trim_end_matches('-')
        .to_string()
}

/// True when `cwd` resides under a system temp directory.
pub(crate) fn is_ephemeral_cwd(cwd: &Path) -> bool {
    let canonical = dunce::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let canonical_text = canonical.to_string_lossy();
    let raw_text = cwd.to_string_lossy();

    let temp = std::env::temp_dir();
    let temp_canonical = dunce::canonicalize(&temp).unwrap_or(temp);

    canonical.starts_with(&temp_canonical)
        || raw_text.starts_with("/tmp/")
        || raw_text.starts_with("/var/tmp/")
        || (raw_text.contains("/var/folders/") && raw_text.contains("/T/"))
        || canonical_text.starts_with("/private/tmp/")
        || canonical_text.starts_with("/private/var/tmp/")
        || (canonical_text.contains("/private/var/folders/") && canonical_text.contains("/T/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_mindspace::memory_engine::{
        ManifestBudget, MemoryScope, regenerate_scope_manifest,
    };
    use tempfile::TempDir;

    #[test]
    fn remote_urls_normalize_to_org_repo() {
        for url in [
            "git@github.com:org/repo.git",
            "https://github.com/org/repo.git",
            "ssh://git@github.com/org/repo.git",
            "https://github.com/org/repo",
        ] {
            assert_eq!(
                normalize_remote_url(url).as_deref(),
                Some("org/repo"),
                "{url}"
            );
        }
        assert_eq!(normalize_remote_url("nonsense"), None);
        assert_eq!(normalize_remote_url("https://github.com/only"), None);
    }

    #[test]
    fn slugify_collapses_and_truncates() {
        assert_eq!(slugify("Hello, World!", 40), "hello-world");
        assert_eq!(slugify("a---b", 40), "a-b");
        assert_eq!(slugify("abcdef", 3), "abc");
        assert_eq!(slugify("---", 40), "");
    }

    #[test]
    fn workspace_name_is_stable_for_the_same_path() {
        let dir = tempfile::tempdir().unwrap();
        let first = workspace_dir_name(dir.path());
        let second = workspace_dir_name(dir.path());
        assert_eq!(first, second);
        assert!(first.contains('-'));
    }

    /// An ephemeral workspace gets no workspace scope of its own, but both
    /// scope roots are still handed to the access policy that guards global
    /// reads and writes. A missing workspace directory must not make the
    /// global scope unusable.
    #[test]
    fn an_ephemeral_workspace_still_roots_the_access_policy() {
        let cwd = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let storage = for_workspace(cwd.path(), root.path());
        assert!(storage.is_ephemeral());
        storage.ensure_initialized().unwrap();
        let policy = leveler_mindspace::memory_engine::MemoryAccessPolicy::new(
            storage.global_dir(),
            storage.workspace_dir(),
        )
        .expect("an ephemeral workspace root is still a valid access-policy root");
        assert!(policy.classify_path(&storage.global_memory_file()).is_ok());
    }

    /// Two workspaces under one memory root share the global scope but own
    /// disjoint workspace scopes. A topic written for A must never be listed or
    /// readable from B, while a global note is visible to both.
    #[test]
    fn two_workspaces_share_global_but_not_workspace_memory() {
        // A durable workspace: the system temp directory is deliberately treated
        // as ephemeral and gets no workspace scope. The checkout itself can live
        // under a temp directory (an isolated release copy), and the build target
        // under it inherits that location, so anchor the fixture at the user's
        // home instead of the build directory.
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .expect("workspace-memory tests need a durable home directory");
        let durable_tmp = std::path::PathBuf::from(home).join(".leveler-test-tmp");
        std::fs::create_dir_all(&durable_tmp).unwrap();
        let temp = tempfile::Builder::new()
            .prefix("scope-isolation-")
            .tempdir_in(&durable_tmp)
            .unwrap();
        let root = temp.path().join("memory");
        let ws_a = temp.path().join("ws-a");
        let ws_b = temp.path().join("ws-b");
        std::fs::create_dir_all(&ws_a).unwrap();
        std::fs::create_dir_all(&ws_b).unwrap();
        // Distinct remotes make distinct workspace identities. Without one, git
        // would report the repository that ENCLOSES this build directory for both.
        for (dir, url) in [
            (&ws_a, "https://github.com/org-a/repo.git"),
            (&ws_b, "https://github.com/org-b/repo.git"),
        ] {
            assert!(
                std::process::Command::new("git")
                    .args(["init", "-q"])
                    .arg(dir)
                    .status()
                    .unwrap()
                    .success()
            );
            assert!(
                std::process::Command::new("git")
                    .current_dir(dir)
                    .args(["remote", "add", "origin", url])
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let a = for_workspace(&ws_a, &root);
        let b = for_workspace(&ws_b, &root);
        assert_ne!(a.workspace_dir(), b.workspace_dir());
        assert_eq!(a.global_dir(), b.global_dir());
        a.ensure_initialized().unwrap();
        b.ensure_initialized().unwrap();

        std::fs::write(
            a.workspace_dir().join("topics/private-a.md"),
            "# A\nOnly workspace A knows this.",
        )
        .unwrap();
        regenerate_scope_manifest(
            a.workspace_dir(),
            MemoryScope::Workspace,
            ManifestBudget::compact(),
        )
        .unwrap();
        let a_manifest = std::fs::read_to_string(a.workspace_dir().join("MEMORY.md")).unwrap();
        assert!(a_manifest.contains("topics/private-a.md"));
        let b_manifest = std::fs::read_to_string(b.workspace_dir().join("MEMORY.md")).unwrap();
        assert!(
            !b_manifest.contains("private-a"),
            "workspace B must not list workspace A's topic: {b_manifest}"
        );
        assert!(!b.workspace_dir().join("topics/private-a.md").exists());

        // The global scope is one store; a note published there is visible from
        // either workspace's storage handle.
        std::fs::write(
            a.global_dir().join("topics/global-note.md"),
            "# Global\nShared by every workspace.",
        )
        .unwrap();
        regenerate_scope_manifest(
            a.global_dir(),
            MemoryScope::Global,
            ManifestBudget::compact(),
        )
        .unwrap();
        let global_from_b = std::fs::read_to_string(b.global_dir().join("MEMORY.md")).unwrap();
        assert!(global_from_b.contains("topics/global-note.md"));
    }

    /// Same repo name under two different remotes is two workspace identities;
    /// the normalized remote (not the directory name) is what separates them.
    #[test]
    fn two_remotes_with_the_same_repo_name_get_distinct_workspace_names() {
        let git = |dir: &std::path::Path, url: &str| {
            assert!(
                std::process::Command::new("git")
                    .args(["init", "-q"])
                    .arg(dir)
                    .status()
                    .unwrap()
                    .success()
            );
            assert!(
                std::process::Command::new("git")
                    .current_dir(dir)
                    .args(["remote", "add", "origin", url])
                    .status()
                    .unwrap()
                    .success()
            );
        };
        let a = TempDir::new().unwrap();
        let b = TempDir::new().unwrap();
        git(a.path(), "https://github.com/org-a/repo.git");
        git(b.path(), "https://github.com/org-b/repo.git");
        let name_a = workspace_dir_name(a.path());
        let name_b = workspace_dir_name(b.path());
        assert_ne!(name_a, name_b, "different remotes are different workspaces");
    }
    #[test]
    fn scope_paths_live_under_the_configured_root() {
        let temp = TempDir::new().unwrap();
        let storage = for_workspace(Path::new("/home/user/project"), &temp.path().join("memory"));

        assert_eq!(
            storage.global_dir(),
            temp.path().join("memory").join("global")
        );
        assert!(
            storage
                .workspace_dir()
                .starts_with(temp.path().join("memory").join("workspaces")),
            "workspace memory must stay under the storage root"
        );
        assert!(
            storage
                .workspace_dir()
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("project-")),
            "workspace memory directory must be slugged from the project name"
        );
    }
}
