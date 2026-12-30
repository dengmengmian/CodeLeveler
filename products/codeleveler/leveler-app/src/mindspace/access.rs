//! File-tool policy for the managed MindSpace Vault and host state.
//!
//! Model file tools must never edit Vault Markdown or state directly: every
//! knowledge change goes through the Proposal state machine and the shared
//! `KnowledgeCommitAuthority`. The policy is installed only while MindSpace
//! is the selected backend; ordinary workspace paths keep normal behavior.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use leveler_memory::{MemoryAccess, MemoryAccessResource, MemoryWrite};

use leveler_mindspace::memory::{MemoryScope, classify_memory_path};
use leveler_mindspace::{MindSpaceConfig, MindSpaceService};

#[derive(Debug)]
pub(crate) struct MindSpaceVaultPolicy {
    config: MindSpaceConfig,
    space_id: Option<String>,
    vault_root: PathBuf,
    state_root: PathBuf,
    legacy_memory_root: PathBuf,
}

impl MindSpaceVaultPolicy {
    pub(crate) fn resource(
        config: MindSpaceConfig,
        space_id: Option<String>,
        legacy_memory_root: PathBuf,
    ) -> MemoryAccessResource {
        MemoryAccessResource(Arc::new(Self {
            vault_root: canonical_best(&config.vault_path),
            state_root: canonical_best(&config.state_path),
            config,
            space_id,
            legacy_memory_root: canonical_best(&legacy_memory_root),
        }))
    }

    fn write_denial(&self, path: &Path) -> Option<String> {
        let resolved = canonical_best(path);
        if resolved.starts_with(&self.state_root) {
            return Some("MindSpace state is host-private; file tools cannot modify it".to_owned());
        }
        if resolved.starts_with(&self.vault_root) {
            return Some(
                "The managed MindSpace Vault is write-protected; propose a change through \
                 MindSpace Proposal/KnowledgeCommitAuthority instead of editing Vault files \
                 directly."
                    .to_owned(),
            );
        }
        if resolved.starts_with(&self.legacy_memory_root) {
            return Some(
                "Legacy memory is inactive while MindSpace is selected; file tools cannot \
                 modify it."
                    .to_owned(),
            );
        }
        None
    }
}

impl MemoryAccess for MindSpaceVaultPolicy {
    fn validate_read(&self, path: &Path) -> Result<bool, String> {
        let resolved = canonical_best(path);
        if resolved.starts_with(&self.state_root) {
            return Err("MindSpace state is host-private and cannot be read by file tools".into());
        }
        if resolved.starts_with(&self.legacy_memory_root) {
            return Err(
                "Legacy memory is inactive while MindSpace is selected and cannot be read by \
                 file tools."
                    .into(),
            );
        }
        let Ok(relative) = resolved.strip_prefix(&self.vault_root) else {
            return Ok(false);
        };
        // The workspace boundary identifies the Vault, not the reader's
        // authority. Reopen the bound Space so in-flight ACL changes apply
        // to file reads just as they do to recall.
        let id = self
            .space_id
            .as_deref()
            .ok_or("MindSpace read denied: no active Space")?;
        let relative = relative
            .to_str()
            .ok_or("MindSpace read denied: invalid path")?;
        let path = relative.replace(std::path::MAIN_SEPARATOR, "/");
        let allowed = MindSpaceService::open_existing(&self.config, Some(id))
            .and_then(|service| service.checked_access("read", Some(&path)))
            .map_err(|_| "MindSpace read denied: policy unavailable")?;
        if !allowed {
            return Err("MindSpace read denied by the current access policy".into());
        }
        Ok(true)
    }

    fn record_read(&self, path: &Path, _contents: &[u8]) -> Result<(), String> {
        self.validate_read(path).map(|_| ())
    }

    fn preflight_write(&self, path: &Path, _contents: &[u8]) -> Result<bool, String> {
        if let Some(reason) = self.write_denial(path) {
            return Err(reason);
        }
        Ok(false)
    }

    fn write(&self, path: &Path, _contents: &[u8]) -> Result<MemoryWrite, String> {
        if let Some(reason) = self.write_denial(path) {
            return Err(reason);
        }
        Ok(MemoryWrite::Outside)
    }

    fn scope_roots(&self) -> [PathBuf; 2] {
        [self.vault_root.clone(), self.state_root.clone()]
    }
}

/// Identity-scoped read policy layered over the Vault write/ACL policy.
///
/// Knowledge documents keep the existing Space ACL, but paths under
/// `06-Memory/` additionally require the note's path-derived scope to be one
/// this session identity/Bot/project may recall. Frontmatter never grants
/// access: scope comes from the stable directory layout only.
#[derive(Debug)]
pub(crate) struct MemoryScopeAccess {
    inner: MemoryAccessResource,
    scopes: Vec<MemoryScope>,
}

impl MemoryScopeAccess {
    pub(crate) fn resource(
        inner: MemoryAccessResource,
        scopes: Vec<MemoryScope>,
    ) -> MemoryAccessResource {
        MemoryAccessResource(Arc::new(Self { inner, scopes }))
    }

    fn memory_read_denial(&self, path: &Path) -> Option<String> {
        let resolved = canonical_best(path);
        let [vault, _] = self.inner.0.scope_roots();
        let relative = resolved.strip_prefix(&vault).ok()?;
        let relative = relative.to_string_lossy().replace('\\', "/");
        if relative != "06-Memory" && !relative.starts_with("06-Memory/") {
            return None;
        }
        match classify_memory_path(&relative) {
            Some(info) if self.scopes.contains(&info.scope) => None,
            Some(_) => Some(
                "Memory read denied: this note is outside the session identity's memory scopes"
                    .to_owned(),
            ),
            None => Some("Memory read denied: path is not a scoped memory note".to_owned()),
        }
    }
}

impl MemoryAccess for MemoryScopeAccess {
    fn validate_read(&self, path: &Path) -> Result<bool, String> {
        if let Some(reason) = self.memory_read_denial(path) {
            return Err(reason);
        }
        self.inner.0.validate_read(path)
    }

    fn record_read(&self, path: &Path, contents: &[u8]) -> Result<(), String> {
        if let Some(reason) = self.memory_read_denial(path) {
            return Err(reason);
        }
        self.inner.0.record_read(path, contents)
    }

    fn preflight_write(&self, path: &Path, contents: &[u8]) -> Result<bool, String> {
        self.inner.0.preflight_write(path, contents)
    }

    fn write(&self, path: &Path, contents: &[u8]) -> Result<MemoryWrite, String> {
        self.inner.0.write(path, contents)
    }

    fn scope_roots(&self) -> [PathBuf; 2] {
        self.inner.0.scope_roots()
    }
}

/// Resolve the deepest existing ancestor so a target that does not exist yet
/// (for example a first write) still compares through symlinked parents.
pub(crate) fn canonical_best(path: &Path) -> PathBuf {
    if let Ok(canonical) = dunce::canonicalize(path) {
        return canonical;
    }
    let mut tail = Vec::new();
    let mut cursor = path;
    while let Some(parent) = cursor.parent() {
        if let Some(name) = cursor.file_name() {
            tail.push(name.to_os_string());
        }
        if let Ok(mut canonical) = dunce::canonicalize(parent) {
            for component in tail.iter().rev() {
                canonical.push(component);
            }
            return canonical;
        }
        cursor = parent;
    }
    path.to_path_buf()
}

#[cfg(test)]
mod scope_tests {
    use super::*;
    use leveler_memory::{MemoryAccess, MemoryAccessResource, MemoryWrite};
    use std::sync::Arc;

    #[derive(Debug)]
    struct AllowVault(PathBuf, PathBuf);

    impl MemoryAccess for AllowVault {
        fn validate_read(&self, path: &Path) -> Result<bool, String> {
            Ok(canonical_best(path).starts_with(&self.0))
        }
        fn record_read(&self, _path: &Path, _contents: &[u8]) -> Result<(), String> {
            Ok(())
        }
        fn preflight_write(&self, _path: &Path, _contents: &[u8]) -> Result<bool, String> {
            Ok(false)
        }
        fn write(&self, _path: &Path, _contents: &[u8]) -> Result<MemoryWrite, String> {
            Ok(MemoryWrite::Outside)
        }
        fn scope_roots(&self) -> [PathBuf; 2] {
            [self.0.clone(), self.1.clone()]
        }
    }

    #[test]
    fn memory_read_scope_follows_directory_layout_and_identity() {
        let dir = tempfile::tempdir().unwrap();
        let vault = dir.path().join("vault");
        let state = dir.path().join("state");
        std::fs::create_dir_all(&vault).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        let base = MemoryAccessResource(Arc::new(AllowVault(
            canonical_best(&vault),
            canonical_best(&state),
        )));
        let scopes = vec![
            MemoryScope::Global,
            MemoryScope::Project {
                project_key: "repo-a".to_owned(),
            },
            MemoryScope::Bot {
                bot_id: "bot-a".to_owned(),
            },
        ];
        let policy = MemoryScopeAccess::resource(base, scopes);

        let global = vault.join("06-Memory/Preferences/rust.md");
        let own_project = vault.join("06-Memory/Projects/repo-a/Decisions/p.md");
        let own_bot = vault.join("06-Memory/Bots/bot-a/Preferences/b.md");
        let other_project = vault.join("06-Memory/Projects/repo-b/Decisions/p.md");
        let other_bot = vault.join("06-Memory/Bots/bot-b/Preferences/b.md");
        let other_bot_project = vault.join("06-Memory/Bots/bot-b/Projects/repo-a/Decisions/x.md");
        let knowledge = vault.join("03-Knowledge/shared.md");
        for path in [&global, &own_project, &own_bot, &knowledge] {
            assert!(
                policy.0.validate_read(path).is_ok(),
                "expected allowed: {}",
                path.display()
            );
        }
        for path in [&other_project, &other_bot, &other_bot_project] {
            let error = policy.0.validate_read(path).expect_err("denied");
            assert!(error.contains("outside"), "{error}");
        }
        // A knowledge document under frontmatter claiming another scope is
        // still governed by normal Vault ACL, not by memory scope claims.
        assert!(policy.0.validate_read(&knowledge).is_ok());
    }
}
