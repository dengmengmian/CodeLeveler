//! File-tool policy for a persistent Bot execution.
//!
//! A Bot is bounded to its workspace and its explicitly authorized MindSpace
//! read roots. The same boundary covers direct file reads, writes and command
//! read confinement; it is a host-fixed instance constraint, not an approval.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use leveler_client_protocol::{bot::BotId, bot_work::BotWorkerId};
use leveler_memory::{MemoryAccess, MemoryAccessResource, MemoryWrite};

use super::{BotError, BotStore};
use crate::mindspace::access::canonical_best;

#[derive(Debug)]
pub(crate) struct BotFileAccess {
    /// Explicit execution root (project session or managed session directory).
    /// `None` for a projectless conversation: only authorized MindSpace reads
    /// are possible and every filesystem write is refused.
    workspace: Option<PathBuf>,
    vault: Option<PathBuf>,
    allowed_roots: Vec<PathBuf>,
    store: Arc<BotStore>,
    bot_id: BotId,
    worker_id: Option<BotWorkerId>,
}

impl BotFileAccess {
    pub(crate) fn resource(
        workspace: Option<PathBuf>,
        vault: Option<PathBuf>,
        allowed_roots: Vec<PathBuf>,
        store: Arc<BotStore>,
        bot_id: BotId,
        worker_id: Option<BotWorkerId>,
    ) -> MemoryAccessResource {
        let workspace = workspace.map(|workspace| canonical_best(&workspace));
        MemoryAccessResource(Arc::new(Self {
            workspace,
            vault,
            allowed_roots,
            store,
            bot_id,
            worker_id,
        }))
    }

    fn still_authorized(&self, vault: &Path, resolved: &Path) -> Result<bool, BotError> {
        let permits = |prefixes: &[String]| {
            prefixes
                .iter()
                .any(|prefix| prefix == "*" || resolved.starts_with(vault.join(prefix)))
        };
        let Some(owner) = self.store.get(&self.bot_id)? else {
            return Ok(false);
        };
        if !permits(&owner.config.knowledge_read) {
            return Ok(false);
        }
        if let Some(worker) = &self.worker_id
            && let Some((id, conversation, source, target)) = self.store.delegated_worker(worker)?
        {
            let Some(group) = self.store.groups(Some(&id))?.pop() else {
                return Ok(false);
            };
            let conversation_ok = self
                .store
                .group_conversation(&conversation)?
                .is_some_and(|item| item.group_id == group.id);
            if !conversation_ok {
                return Ok(false);
            }
            let member = self
                .store
                .current_recipient(&group, &source, &owner.id, &target)?;
            return Ok(permits(&member.config.knowledge_read));
        }
        Ok(true)
    }

    fn knowledge_read_denial(&self, resolved: &Path) -> Option<String> {
        let vault = self.vault.as_deref()?;
        if !resolved.starts_with(vault) {
            return None;
        }
        // Retain the turn's ceiling (including any Worker snapshot), but
        // honor a revocation while a provider or approval was in flight.
        if self
            .allowed_roots
            .iter()
            .any(|root| resolved.starts_with(root))
            && matches!(self.still_authorized(vault, resolved), Ok(true))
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
        if self
            .workspace
            .as_ref()
            .is_some_and(|workspace| resolved.starts_with(workspace))
        {
            return Ok(false);
        }
        Err(self.outside_denial(&resolved))
    }

    fn record_read(&self, path: &Path, _contents: &[u8]) -> Result<(), String> {
        self.validate_read(path).map(|_| ())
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
        if self
            .workspace
            .as_ref()
            .is_some_and(|workspace| resolved.starts_with(workspace))
        {
            return Ok(false);
        }
        Err(match &self.workspace {
            Some(_) => format!(
                "{} is outside this Bot's workspace; writes are confined to the Bot workspace",
                resolved.display()
            ),
            None => "a projectless Bot has no filesystem execution root; choose a project or managed session directory before writing files".to_owned(),
        })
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
        if self
            .workspace
            .as_ref()
            .is_some_and(|workspace| resolved.starts_with(workspace))
        {
            return Ok(MemoryWrite::Outside);
        }
        Err(match &self.workspace {
            Some(_) => format!(
                "{} is outside this Bot's workspace; writes are confined to the Bot workspace",
                resolved.display()
            ),
            None => "a projectless Bot has no filesystem execution root; choose a project or managed session directory before writing files".to_owned(),
        })
    }

    fn scope_roots(&self) -> [PathBuf; 2] {
        let workspace = self.workspace.clone().unwrap_or_default();
        [
            self.vault.clone().unwrap_or_else(|| workspace.clone()),
            workspace,
        ]
    }
}
