//! File-tool policy for the managed MindSpace Vault and host state.
//!
//! Model file tools must never edit Vault Markdown or state directly: every
//! knowledge change goes through the Proposal state machine and the shared
//! `KnowledgeCommitAuthority`. The policy is installed only while MindSpace
//! is the selected backend; ordinary workspace paths keep normal behavior.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use leveler_memory::{MemoryAccess, MemoryAccessResource, MemoryWrite};

#[derive(Debug)]
pub(crate) struct MindSpaceVaultPolicy {
    vault_root: PathBuf,
    state_root: PathBuf,
    legacy_memory_root: PathBuf,
}

impl MindSpaceVaultPolicy {
    pub(crate) fn new(
        vault_root: PathBuf,
        state_root: PathBuf,
        legacy_memory_root: PathBuf,
    ) -> Self {
        Self {
            vault_root: canonical_best(&vault_root),
            state_root: canonical_best(&state_root),
            legacy_memory_root: canonical_best(&legacy_memory_root),
        }
    }

    pub(crate) fn resource(
        vault_root: PathBuf,
        state_root: PathBuf,
        legacy_memory_root: PathBuf,
    ) -> MemoryAccessResource {
        MemoryAccessResource(Arc::new(Self::new(
            vault_root,
            state_root,
            legacy_memory_root,
        )))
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
        Ok(resolved.starts_with(&self.vault_root))
    }

    fn record_read(&self, _path: &Path, _contents: &[u8]) -> Result<(), String> {
        Ok(())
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
