//! File-tool policy for a persistent Bot execution.
//!
//! A Bot is bounded to its workspace and its explicitly authorized MindSpace
//! read roots. The same boundary covers direct file reads, writes and command
//! read confinement; it is a host-fixed instance constraint, not an approval.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use leveler_memory::{MemoryAccess, MemoryAccessResource, MemoryWrite};

use crate::mindspace::access::canonical_best;

#[derive(Debug)]
pub(crate) struct BotFileAccess {
    workspace: PathBuf,
    vault: Option<PathBuf>,
    allowed_roots: Vec<PathBuf>,
}

impl BotFileAccess {
    pub(crate) fn resource(
        workspace: PathBuf,
        vault: Option<PathBuf>,
        allowed_roots: Vec<PathBuf>,
    ) -> MemoryAccessResource {
        let workspace = canonical_best(&workspace);
        let vault = vault.map(|path| canonical_best(&path));
        let allowed_roots = allowed_roots
            .into_iter()
            .map(|path| canonical_best(&path))
            .collect();
        MemoryAccessResource(Arc::new(Self {
            workspace,
            vault,
            allowed_roots,
        }))
    }

    fn knowledge_read_denial(&self, resolved: &Path) -> Option<String> {
        let vault = self.vault.as_deref()?;
        if !resolved.starts_with(vault) {
            return None;
        }
        if self
            .allowed_roots
            .iter()
            .any(|root| resolved.starts_with(root))
        {
            return None;
        }
        Some(format!(
            "{} is outside this Bot's authorized MindSpace scope",
            resolved.display()
        ))
    }

    fn outside_denial(&self, resolved: &Path) -> String {
        format!(
            "{} is outside this Bot's workspace and authorized MindSpace scope",
            resolved.display()
        )
    }
}

impl MemoryAccess for BotFileAccess {
    fn validate_read(&self, path: &Path) -> Result<bool, String> {
        let resolved = canonical_best(path);
        if resolved.starts_with(&self.workspace) {
            return Ok(false);
        }
        if let Some(denial) = self.knowledge_read_denial(&resolved) {
            return Err(denial);
        }
        if self
            .vault
            .as_ref()
            .is_some_and(|vault| resolved.starts_with(vault))
        {
            return Ok(true);
        }
        Err(self.outside_denial(&resolved))
    }

    fn record_read(&self, _path: &Path, _contents: &[u8]) -> Result<(), String> {
        Ok(())
    }

    fn preflight_write(&self, path: &Path, _contents: &[u8]) -> Result<bool, String> {
        let resolved = canonical_best(path);
        if self
            .vault
            .as_ref()
            .is_some_and(|vault| resolved.starts_with(vault))
        {
            return Err(
                "the shared MindSpace Vault is write-protected for tools; contribute through \
                 the Bot knowledge path (session /remember or `leveler bot remember`)"
                    .to_owned(),
            );
        }
        if resolved.starts_with(&self.workspace) {
            return Ok(false);
        }
        Err(format!(
            "{} is outside this Bot's workspace; writes are confined to the Bot workspace",
            resolved.display()
        ))
    }

    fn write(&self, path: &Path, _contents: &[u8]) -> Result<MemoryWrite, String> {
        let resolved = canonical_best(path);
        if self
            .vault
            .as_ref()
            .is_some_and(|vault| resolved.starts_with(vault))
        {
            return Err("the shared MindSpace Vault is write-protected for tools".to_owned());
        }
        if resolved.starts_with(&self.workspace) {
            return Ok(MemoryWrite::Outside);
        }
        Err(format!(
            "{} is outside this Bot's workspace; writes are confined to the Bot workspace",
            resolved.display()
        ))
    }

    fn scope_roots(&self) -> [PathBuf; 2] {
        [
            self.vault.clone().unwrap_or_else(|| self.workspace.clone()),
            self.workspace.clone(),
        ]
    }
}
