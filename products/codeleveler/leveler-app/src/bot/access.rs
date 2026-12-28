//! File-tool policy and live admission gate for a persistent Bot execution.
//!
//! A Bot shares the ordinary Agent capability registry and permission policy.
//! What remains Bot-specific here is identity and lifecycle safety:
//!  - a Bot's files are bounded to its execution workspace (plus the managed
//!    MindSpace Vault, which is read-only through file tools) — a host-fixed
//!    boundary no profile or approval lifts;
//!  - the live admission gate re-reads the committed Bot row so a pause /
//!    archive / permission-mode narrowing committed by another Host reaches an
//!    already-running turn before its next tool admission.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use leveler_client_protocol::bot::{BotId, BotLifecycle};
use leveler_core::SessionId;
use leveler_memory::{MemoryAccess, MemoryAccessResource, MemoryWrite};

use super::BotStore;
use crate::bot::policy::{
    authority_tool_denial, clamp_runtime_mode, current_bot_authority, mode_rank,
    runtime_mode_to_wire,
};
use crate::mindspace::access::canonical_best;

/// Live per-admission authority gate for one running Bot turn.
///
/// The turn keeps its frozen model context and SOUL, and the ordinary Agent
/// registry keeps its own capability/Skills/MCP/trust rules. This gate only
/// re-asserts Bot-governed authority that can be narrowed while the turn runs:
///  - `sync_authority` clamps the live permission cell to the current Bot
///    ceiling (owner, Worker snapshot, delegated member) before policy reads
///    it for a call;
///  - `check` refuses all tools once the Bot is archived or paused with an
///    active cancellation, before policy, approval or the Full shortcut.
pub(crate) struct BotAdmissionGate {
    store: Arc<BotStore>,
    bot_id: BotId,
    session_id: SessionId,
    profile: leveler_execution::SharedPermissionProfile,
}

impl BotAdmissionGate {
    pub(crate) fn new(
        store: Arc<BotStore>,
        bot_id: BotId,
        session_id: SessionId,
        profile: leveler_execution::SharedPermissionProfile,
    ) -> Self {
        Self {
            store,
            bot_id,
            session_id,
            profile,
        }
    }

    fn current(&self) -> Result<(String, crate::bot::policy::CurrentBotAuthority), String> {
        let record = self
            .store
            .get(&self.bot_id)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("Bot {} no longer exists", self.bot_id))?;
        let authority = current_bot_authority(&self.store, &record, &self.session_id)?;
        Ok((record.name, authority))
    }
}

impl leveler_tools::ToolAdmissionGate for BotAdmissionGate {
    fn sync_authority(&self) {
        let Ok((_name, authority)) = self.current() else {
            // An unreadable or vanished Bot is refused by `check`; a failed
            // sync must never widen the live cell.
            return;
        };
        let ceiling = if authority.lifecycle == BotLifecycle::Archived || authority.paused_cancelled
        {
            leveler_client_protocol::PermissionProfile::RequestApproval
        } else {
            authority.permission_mode
        };
        let live = self.profile.get();
        let clamped = clamp_runtime_mode(live, ceiling);
        if mode_rank(runtime_mode_to_wire(clamped)) < mode_rank(runtime_mode_to_wire(live)) {
            self.profile.set(clamped);
        }
    }

    fn check(&self, _name: &str, _arguments: &serde_json::Value) -> Result<(), String> {
        let (bot_name, authority) = self.current()?;
        match authority_tool_denial(&authority, &bot_name) {
            Some(reason) => Err(reason),
            None => Ok(()),
        }
    }
}

/// Memory/file boundary for a Bot execution: the session workspace and the
/// bound MindSpace Vault. Both come from the execution context, never from a
/// per-Bot allowlist. Vault writes stay blocked (contributions go through the
/// ordinary knowledge path); non-vault writes are bounded to the workspace.
#[derive(Debug)]
pub(crate) struct BotFileAccess {
    /// Explicit execution root (project session, Worker workspace or managed
    /// session directory). `None` for a projectless conversation: only the
    /// authorized MindSpace read surface remains and every write is refused.
    workspace: Option<PathBuf>,
    vault: Option<PathBuf>,
}

impl BotFileAccess {
    pub(crate) fn resource(
        workspace: Option<PathBuf>,
        vault: Option<PathBuf>,
    ) -> MemoryAccessResource {
        let workspace = workspace.map(|workspace| canonical_best(&workspace));
        MemoryAccessResource(Arc::new(Self {
            workspace,
            vault: vault.map(|vault| canonical_best(&vault)),
        }))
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
