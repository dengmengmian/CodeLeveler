//! Host-side resolution of a session's Bot identity and runtime constraints.

use std::path::PathBuf;

use leveler_client_protocol::UiSessionIdentity;
use leveler_client_protocol::bot::{BotId, BotLifecycle};
use leveler_core::SessionId;
use leveler_storage::{SessionIdentity, SessionRepository};

use crate::{AppError, Application};

use super::policy::BotRuntimeContext;
use super::store::BotRecord;

pub(crate) const BOT_IDENTITY_KIND: &str = "bot";

impl Application {
    /// Resolve the durable identity reference attached to a session.
    pub(crate) async fn session_identity_ref(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<SessionIdentity>, AppError> {
        let db = self.open_database().await?;
        Ok(SessionRepository::new(&db).identity(session_id).await?)
    }

    /// Load the Bot record owning this session. `None` for ordinary sessions;
    /// a dangling identity fails closed instead of falling back to Chat.
    pub(crate) async fn session_bot_record(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<BotRecord>, AppError> {
        let Some(identity) = self.session_identity_ref(session_id).await? else {
            return Ok(None);
        };
        if identity.kind != BOT_IDENTITY_KIND {
            return Ok(None);
        }
        let id = BotId::new(identity.id);
        let store = self
            .bot_store()
            .map_err(|error| AppError::Bot(error.to_string()))?;
        let record = store
            .get(&id)
            .map_err(|error| AppError::Bot(error.to_string()))?
            .ok_or_else(|| {
                AppError::Bot(format!(
                    "this session belongs to Bot {id}, which no longer exists; refusing to run it as Chat"
                ))
            })?;
        Ok(Some(record))
    }

    /// Identity snapshot for clients. A Bot that was deleted keeps its session
    /// visible as an orphaned identity with a clear name; it is never runnable.
    pub(crate) async fn session_identity_view(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<UiSessionIdentity>, AppError> {
        let Some(identity) = self.session_identity_ref(session_id).await? else {
            return Ok(None);
        };
        if identity.kind != BOT_IDENTITY_KIND {
            return Ok(Some(UiSessionIdentity {
                kind: identity.kind,
                id: identity.id,
                name: String::new(),
            }));
        }
        let id = BotId::new(identity.id.clone());
        let name = match self
            .bot_store()
            .ok()
            .and_then(|store| store.get(&id).ok().flatten())
        {
            Some(record) => record.name,
            None => format!("deleted Bot {id}"),
        };
        Ok(Some(UiSessionIdentity {
            kind: BOT_IDENTITY_KIND.to_owned(),
            id: identity.id,
            name,
        }))
    }

    /// Fail early when a Bot session may not accept new execution work.
    /// `None` means the session is ordinary Chat or its Bot is active.
    pub(crate) async fn bot_submission_blocker(&self, session_id: &SessionId) -> Option<String> {
        let record = match self.session_bot_record(session_id).await {
            Ok(Some(record)) => record,
            Ok(None) => return None,
            Err(error) => return Some(error.to_string()),
        };
        match record.lifecycle {
            BotLifecycle::Active => {}
            BotLifecycle::Paused => {
                return Some(format!(
                    "Bot {} is paused; resume it before sending new work",
                    record.name
                ));
            }
            BotLifecycle::Archived => {
                return Some(format!(
                    "Bot {} is archived; resume it before sending new work",
                    record.name
                ));
            }
        }
        if let Ok(store) = self.bot_store()
            && let Err(error) = store.read_soul(&record)
        {
            return Some(error.to_string());
        }
        if let Err(reason) = self.bot_workspace_matches(&record) {
            return Some(reason);
        }
        if let Err(error) = self.sync_bot_mindspace_policy(&record) {
            return Some(format!(
                "Bot {} knowledge access policy cannot be verified: {error}",
                record.name
            ));
        }
        None
    }

    /// Whether this runtime serves the workspace the Bot configuration names.
    pub(crate) fn bot_workspace_matches(&self, record: &BotRecord) -> Result<PathBuf, String> {
        let workspace = self
            .layout
            .primary_workspace()
            .ok_or_else(|| {
                format!(
                    "Bot {} requires a workspace; this runtime has no primary workspace",
                    record.name
                )
            })?
            .to_path_buf();
        let workspace = dunce::canonicalize(&workspace).unwrap_or(workspace);
        let configured = dunce::canonicalize(&record.config.workspace)
            .unwrap_or_else(|_| std::path::PathBuf::from(&record.config.workspace));
        if configured != workspace {
            return Err(format!(
                "Bot {} belongs to workspace {}, but this runtime serves {}; open it from the runtime that owns its workspace",
                record.name,
                configured.display(),
                workspace.display()
            ));
        }
        Ok(workspace)
    }

    /// Apply the Bot's current configured MindSpace read/write prefixes to
    /// every registered Space. Failure is returned, never logged and ignored:
    /// callers fail the operation closed so a stale wider policy can never be
    /// used after a config change.
    pub(crate) fn sync_bot_mindspace_policy(&self, record: &BotRecord) -> Result<(), String> {
        if !self.mindspace.enabled() {
            return Ok(());
        }
        let principal = BotRuntimeContext::principal_id(record);
        self.mindspace.sync_bot_access_policy(
            &principal,
            &record.config.knowledge_read,
            &record.config.knowledge_write,
        )
    }

    /// Build the resolved Bot execution context for a turn. An ordinary session
    /// returns `None`; a Bot session fails closed when missing, inactive,
    /// detached from its workspace or carrying unverified SOUL content.
    pub(crate) async fn bot_runtime_context(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<BotRuntimeContext>, AppError> {
        let Some(record) = self.session_bot_record(session_id).await? else {
            return Ok(None);
        };
        match record.lifecycle {
            BotLifecycle::Active => {}
            BotLifecycle::Paused => {
                return Err(AppError::Bot(format!(
                    "Bot {} is paused; resume it before starting a turn",
                    record.name
                )));
            }
            BotLifecycle::Archived => {
                return Err(AppError::Bot(format!(
                    "Bot {} is archived; resume it before starting a turn",
                    record.name
                )));
            }
        }
        let store = self
            .bot_store()
            .map_err(|error| AppError::Bot(error.to_string()))?;
        let soul = store
            .read_soul(&record)
            .map_err(|error| AppError::Bot(error.to_string()))?;
        let workspace = self.bot_workspace_matches(&record).map_err(AppError::Bot)?;
        let db = self.open_database().await?;
        let session = SessionRepository::new(&db)
            .get(session_id)
            .await?
            .ok_or_else(|| AppError::NotFound(session_id.to_string()))?;
        if let Some(repository) = session.repository.as_deref() {
            let recorded = dunce::canonicalize(repository)
                .unwrap_or_else(|_| std::path::PathBuf::from(repository));
            if recorded != workspace {
                return Err(AppError::Bot(format!(
                    "Bot session {session_id} belongs to workspace {}, but this runtime serves {}; \
                     open it from the runtime that owns its workspace",
                    recorded.display(),
                    workspace.display()
                )));
            }
        }
        let principal = BotRuntimeContext::principal_id(&record);
        // Knowledge access must be synchronized before a turn can recall or
        // use the shared Vault. If this fails, the turn fails closed instead
        // of running against a stale or absent policy.
        self.sync_bot_mindspace_policy(&record).map_err(|error| {
            AppError::Bot(format!(
                "Bot {} knowledge access policy cannot be verified: {error}",
                record.name
            ))
        })?;
        Ok(Some(BotRuntimeContext {
            record,
            soul,
            workspace,
            principal,
        }))
    }
}

/// Durable projection writer handed to the runtime's approval/clarifier
/// channels for Bot sessions. It records only what the Runtime actually asks
/// or settles; it never manufactures a decision.
pub(crate) struct StoreInteractionRecorder {
    store: std::sync::Arc<super::store::BotStore>,
    bot_id: BotId,
}

impl StoreInteractionRecorder {
    pub(crate) fn new(store: std::sync::Arc<super::store::BotStore>, bot_id: BotId) -> Self {
        Self { store, bot_id }
    }
}

impl crate::prompt_bridge::InteractionRecorder for StoreInteractionRecorder {
    fn record_pending(
        &self,
        session_id: &SessionId,
        kind: leveler_client_protocol::bot::BotInteractionKind,
        request_id: &str,
        tool: Option<&str>,
        summary: &str,
    ) {
        if let Err(error) = self.store.record_interaction_pending(
            &self.bot_id,
            session_id,
            kind,
            request_id,
            tool,
            summary,
        ) {
            tracing::error!(%error, session = %session_id, "could not persist Bot pending interaction");
        }
    }

    fn record_resolved(
        &self,
        session_id: &SessionId,
        kind: leveler_client_protocol::bot::BotInteractionKind,
        request_id: &str,
        state: leveler_client_protocol::bot::BotInteractionState,
    ) {
        if let Err(error) = self
            .store
            .resolve_interaction(session_id, kind, request_id, state)
        {
            tracing::error!(%error, session = %session_id, "could not persist Bot interaction settlement");
        }
    }
}
