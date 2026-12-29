//! Application-level multi-host routing for the interactive TUI.
//!
//! The TUI is one long-lived application. A Bot or Group conversation may
//! live in the no-workspace Host, the current project Host or another project
//! Host. This router owns the target resolution (using the same Layout and
//! global task-index authority as the CLI), lazily connects each Host through
//! the existing daemon runtime, and keeps every session subscription attached
//! to the Host that actually owns it.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use leveler_client_protocol::bot::{
    BotRequest, BotResponse, BotSessionPlacement, BotWorkspaceKind,
};
use leveler_client_protocol::{
    ClientCommand, ClientError, CommandEnvelope, CommandId, InteractiveRuntimeClient,
    ProtocolEnvelope, RuntimeEvent, SessionId, UiSessionSnapshot,
};
use leveler_local_transport::LocalSocketRuntimeClient;
use leveler_project::Layout;
use tokio::sync::{Mutex as AsyncMutex, broadcast};

use crate::run_cmds::ensure_tui_runtime;

type HostKey = Option<PathBuf>;
type SessionRoutes = Arc<RwLock<HashMap<SessionId, HostKey>>>;
// Only successful chat replies nominate the next source. A list of global
// sessions does not prove that the Host answering the list owns them.
struct PendingOpen {
    query: CommandId,
    host: HostKey,
    sessions: HashSet<SessionId>,
}
type PendingOpens = Arc<Mutex<HashMap<SessionId, PendingOpen>>>;
type SessionChannels = Arc<Mutex<HashMap<SessionId, broadcast::Sender<RuntimeEvent>>>>;

fn canonical_key(label: &str) -> Result<HostKey, ClientError> {
    let path = std::fs::canonicalize(label)
        .map_err(|_| ClientError::Runtime(format!("project directory {label} is unavailable")))?;
    if !path.is_dir() {
        return Err(ClientError::Runtime(format!(
            "project directory {label} is unavailable"
        )));
    }
    Ok(Some(path))
}

/// Routes TUI commands and subscriptions across project and no-workspace Hosts.
pub struct TuiRouterClient {
    layout: Layout,
    initial_key: HostKey,
    initial_session: SessionId,
    hosts: AsyncMutex<HashMap<HostKey, Arc<LocalSocketRuntimeClient>>>,
    routes: SessionRoutes,
    channels: SessionChannels,
    forwarders: Arc<Mutex<HashSet<(SessionId, HostKey)>>>,
    pending_opens: PendingOpens,
    all_events: broadcast::Sender<RuntimeEvent>,
}

impl TuiRouterClient {
    pub fn new(
        layout: Layout,
        initial_session: SessionId,
        initial: Arc<LocalSocketRuntimeClient>,
    ) -> Arc<Self> {
        let initial_key = layout
            .primary_workspace()
            .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()));
        let mut hosts = HashMap::new();
        hosts.insert(initial_key.clone(), initial);
        let mut routes = HashMap::new();
        routes.insert(initial_session.clone(), initial_key.clone());
        let (all_events, _) = broadcast::channel(2048);
        Arc::new(Self {
            layout,
            initial_key,
            initial_session,
            hosts: AsyncMutex::new(hosts),
            routes: Arc::new(RwLock::new(routes)),
            channels: Arc::new(Mutex::new(HashMap::new())),
            pending_opens: Default::default(),
            forwarders: Arc::new(Mutex::new(HashSet::new())),
            all_events,
        })
    }

    fn config_dir(&self) -> PathBuf {
        self.layout.config_dir.clone()
    }

    async fn ensure_host(
        &self,
        key: HostKey,
    ) -> Result<Arc<LocalSocketRuntimeClient>, ClientError> {
        if let Some(existing) = self.hosts.lock().await.get(&key).cloned() {
            return Ok(existing);
        }
        let mut hosts = self.hosts.lock().await;
        if let Some(existing) = hosts.get(&key).cloned() {
            return Ok(existing);
        }
        let config_dir = self.config_dir();
        let target = match &key {
            Some(path) => Layout::resolve(path.clone(), Some(config_dir)),
            None => Layout::no_workspace(self.layout.home().clone(), Some(config_dir)),
        };
        let client = ensure_tui_runtime(&target).await.map_err(|error| {
            ClientError::Runtime(format!("cannot reach the project runtime: {error}"))
        })?;
        let client = Arc::new(client);
        hosts.insert(key, client.clone());
        Ok(client)
    }

    fn known_key(&self, session: &SessionId) -> Option<HostKey> {
        self.routes
            .read()
            .ok()
            .and_then(|routes| routes.get(session).cloned())
    }

    fn bind(&self, session: SessionId, key: HostKey) {
        if let Ok(mut routes) = self.routes.write() {
            routes.entry(session).or_insert(key);
        }
    }

    async fn resolve_session_key(&self, session: &SessionId) -> Option<HostKey> {
        if let Some(key) = self.known_key(session) {
            return Some(key);
        }
        let (tasks, identities) =
            leveler_app::global_task_index::query_global_tasks_with_identities(
                self.layout.home(),
                true,
            )
            .await;
        let mut matched = tasks
            .tasks
            .iter()
            .filter(|task| {
                task.id == *session
                    && identities.contains_key(&(task.source_id.clone(), task.id.clone()))
            })
            .map(|task| {
                task.primary_workspace
                    .as_deref()
                    .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| PathBuf::from(p)))
            });
        let first = matched.next()?;
        if matched.next().is_some() {
            return None;
        }
        if let Ok(mut routes) = self.routes.write() {
            routes.insert(session.clone(), first.clone());
        }
        Some(first)
    }

    fn channel(&self, session: &SessionId) -> broadcast::Sender<RuntimeEvent> {
        let mut channels = self.channels.lock().unwrap();
        channels
            .entry(session.clone())
            .or_insert_with(|| broadcast::channel(4096).0)
            .clone()
    }

    fn start_forwarder(
        &self,
        session: SessionId,
        key: HostKey,
        host: Arc<LocalSocketRuntimeClient>,
    ) {
        let first = {
            let mut forwarders = self.forwarders.lock().unwrap();
            forwarders.insert((session.clone(), key.clone()))
        };
        if !first {
            return;
        }
        let tx = self.channel(&session);
        let routes = self.routes.clone();
        let opens = self.pending_opens.clone();
        let mut rx = host.subscribe_session(&session);
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => {
                        // The UI subscribes to the visible ID. Serialize source
                        // changes with publication so a previous Host cannot
                        // append events after SessionOpened for a namesake.
                        let active = routes.read().unwrap();
                        if active.get(&session) != Some(&key) {
                            continue;
                        }
                        if let RuntimeEvent::BotManaged {
                            query_id, response, ..
                        } = &event
                        {
                            Self::nominate_open(&session, query_id, response, &key, &opens);
                        }
                        let _ = tx.send(event);
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            tracing::debug!(%session, ?key, "TUI router Host event forwarder ended");
        });
    }

    async fn bind_and_start(
        &self,
        session: &SessionId,
        key: HostKey,
    ) -> Result<Arc<LocalSocketRuntimeClient>, ClientError> {
        let host = self.ensure_host(key.clone()).await?;
        self.bind(session.clone(), key.clone());
        if self.channels.lock().unwrap().contains_key(session) {
            self.start_forwarder(session.clone(), key, host.clone());
        }
        Ok(host)
    }

    async fn bot_default_key(&self, bot_ref: &str) -> Result<HostKey, ClientError> {
        let host = self.ensure_host(self.initial_key.clone()).await?;
        let response = query_bots_on(
            &host,
            self.initial_session.clone(),
            BotRequest::Get {
                bot_ref: bot_ref.to_owned(),
            },
        )
        .await?;
        match response {
            BotResponse::Bot { bot } => match bot.config.default_workspace.as_deref() {
                Some(path) => canonical_key(path),
                None => Ok(None),
            },
            BotResponse::Error { message, .. } => Err(ClientError::Runtime(message)),
            other => Err(ClientError::Runtime(format!(
                "unexpected Bot answer: {other:?}"
            ))),
        }
    }

    async fn placement_key(
        &self,
        bot_ref: &str,
        placement: &BotSessionPlacement,
    ) -> Result<HostKey, ClientError> {
        match placement {
            BotSessionPlacement::Project { path } => canonical_key(path),
            BotSessionPlacement::Projectless | BotSessionPlacement::SessionWorkspace { .. } => {
                Ok(None)
            }
            BotSessionPlacement::Default => self.bot_default_key(bot_ref).await,
        }
    }

    async fn group_conversation_key(
        &self,
        group_id: &str,
        conversation_id: &str,
    ) -> Result<Option<HostKey>, ClientError> {
        let host = self.ensure_host(self.initial_key.clone()).await?;
        let response = query_bots_on(
            &host,
            self.initial_session.clone(),
            BotRequest::GroupGet {
                group_id: group_id.to_owned(),
            },
        )
        .await?;
        let BotResponse::Group { group } = response else {
            return Ok(None);
        };
        let Some(conversation) = group
            .conversations
            .iter()
            .find(|conversation| conversation.id == conversation_id)
        else {
            return Ok(None);
        };
        match conversation.workspace.as_deref() {
            Some(path) => canonical_key(path).map(Some),
            None => Ok(Some(None)),
        }
    }

    fn nominate_open(
        requester: &SessionId,
        query: &CommandId,
        response: &BotResponse,
        key: &HostKey,
        opens: &PendingOpens,
    ) {
        let mut pending = opens.lock().unwrap();
        let Some(selection) = pending.get_mut(requester) else {
            return;
        };
        if &selection.query != query || &selection.host != key {
            return;
        }
        selection.sessions = match response {
            BotResponse::Chat { session_id, .. } => HashSet::from([session_id.clone()]),
            BotResponse::Group { group } => group.sessions.values().cloned().collect(),
            _ => {
                pending.remove(requester);
                return;
            }
        };
    }

    async fn open_session_for(
        &self,
        requester: &SessionId,
        target: &SessionId,
    ) -> Result<(), ClientError> {
        let selection = self.pending_opens.lock().unwrap().remove(requester);
        let key = match selection {
            Some(selection) if selection.sessions.contains(target) => selection.host,
            _ => self
                .resolve_session_key(target)
                .await
                .ok_or_else(|| ClientError::SessionNotFound(target.clone()))?,
        };
        let host = self.ensure_host(key.clone()).await?;
        let snapshot = host.snapshot(target).await?;
        let requester_tx = self.channel(requester);
        self.start_forwarder(target.clone(), key.clone(), host);
        let mut routes = self.routes.write().unwrap();
        routes.insert(target.clone(), key);
        let _ = requester_tx.send(RuntimeEvent::SessionOpened { session: snapshot });
        Ok(())
    }

    /// Merge `BotRequest::List` across every Host this TUI has connected to.
    /// Each Host includes global history and its own active interactions.
    /// Preserve source identities even for identical IDs in different stores.
    async fn aggregate_list(
        &self,
        query_id: CommandId,
        requester: SessionId,
    ) -> Result<(), ClientError> {
        let hosts: Vec<(HostKey, Arc<LocalSocketRuntimeClient>)> = {
            let map = self.hosts.lock().await;
            map.iter()
                .map(|(key, host)| (key.clone(), host.clone()))
                .collect()
        };
        let mut merged: Vec<leveler_client_protocol::bot::BotView> = Vec::new();
        for (key, host) in hosts {
            let response = match query_bots_on(
                &host,
                self.initial_session.clone(),
                BotRequest::List,
            )
            .await
            {
                Ok(response) => response,
                Err(error) => {
                    tracing::warn!(?key, %error, "TUI router skipped an unavailable Host during Bot list");
                    continue;
                }
            };
            let BotResponse::List { bots } = response else {
                continue;
            };
            for bot in bots {
                if let Some(existing) = merged.iter_mut().find(|item| item.id == bot.id) {
                    for session in bot.sessions {
                        if !existing.sessions.iter().any(|s| {
                            s.source_id == session.source_id && s.session_id == session.session_id
                        }) {
                            existing.sessions.push(session);
                        }
                    }
                    for pending in bot.pending {
                        if !existing.pending.iter().any(|p| {
                            p.source_id == pending.source_id
                                && p.interaction_id == pending.interaction_id
                        }) {
                            existing.pending.push(pending);
                        }
                    }
                    match (&mut existing.attention, bot.attention) {
                        (Some(items), Some(more)) => {
                            for item in more {
                                if !items
                                    .iter()
                                    .any(|i| i.key == item.key && i.source_id == item.source_id)
                                {
                                    items.push(item);
                                }
                            }
                        }
                        (None, Some(more)) => existing.attention = Some(more),
                        _ => {}
                    }
                    existing.accessible_here |= bot.accessible_here;
                } else {
                    merged.push(bot);
                }
            }
        }
        let response = BotResponse::List { bots: merged };
        let tx = self.channel(&requester);
        let _ = tx.send(RuntimeEvent::BotManaged {
            requester_session_id: requester,
            query_id,
            response: Box::new(response),
        });
        Ok(())
    }

    async fn route_manage_bots(
        &self,
        query_id: CommandId,
        requester: SessionId,
        request: Box<BotRequest>,
        envelope: CommandEnvelope,
    ) -> Result<(), ClientError> {
        if matches!(request.as_ref(), BotRequest::List) {
            return self.aggregate_list(query_id, requester).await;
        }
        let requester_key = self
            .resolve_session_key(&requester)
            .await
            .unwrap_or_else(|| self.initial_key.clone());
        let target_key = match request.as_ref() {
            BotRequest::OpenChat {
                bot_ref,
                session_id,
                placement,
                ..
            } => {
                if let Some(existing) = session_id
                    && matches!(placement, BotSessionPlacement::Default)
                {
                    // TUI history sends an explicit placement for projects
                    // and projectless sessions. Only an existing managed
                    // directory has no new placement. Verify its owning
                    // store instead of following a cached namesake.
                    let home = self.layout.home();
                    let source = home.no_workspace_state_dir().join("sessions.db");
                    let (sessions, _) =
                        leveler_app::global_task_index::query_bot_sessions(home, bot_ref).await?;
                    if !sessions.iter().any(|s| {
                        s.session_id == *existing
                            && s.workspace_kind == BotWorkspaceKind::Managed
                            && std::path::Path::new(&s.source_id) == source
                    }) {
                        return Err(ClientError::SessionNotFound(existing.clone()));
                    }
                    None
                } else {
                    self.placement_key(bot_ref, placement).await?
                }
            }
            BotRequest::GroupOpen {
                group_id,
                member,
                conversation_id,
                placement,
                ..
            } => {
                let default_placement = BotSessionPlacement::Default;
                let placement_ref = placement.as_ref().unwrap_or(&default_placement);
                if let Some(conversation_id) = conversation_id {
                    match self
                        .group_conversation_key(group_id, conversation_id)
                        .await?
                    {
                        Some(key) => key,
                        None => self.placement_key(member.as_str(), placement_ref).await?,
                    }
                } else {
                    self.placement_key(member.as_str(), placement_ref).await?
                }
            }
            _ => requester_key.clone(),
        };
        let target = self.ensure_host(target_key.clone()).await?;
        if matches!(
            request.as_ref(),
            BotRequest::OpenChat { .. } | BotRequest::GroupOpen { .. }
        ) {
            self.pending_opens.lock().unwrap().insert(
                requester.clone(),
                PendingOpen {
                    query: query_id.clone(),
                    host: target_key.clone(),
                    sessions: HashSet::new(),
                },
            );
        }
        if target_key == requester_key {
            return target
                .deliver_protocol(ProtocolEnvelope::wrap(envelope))
                .await;
        }
        // Different Host: its answer must be relayed into the requester's TUI
        // event stream because the requester's view is subscribed elsewhere.
        let mut probe = target.subscribe_session(&requester);
        let delivered = target
            .deliver_protocol(ProtocolEnvelope::wrap(envelope))
            .await;
        delivered?;
        let opens = self.pending_opens.clone();
        let channels = self.channels.clone();
        tokio::spawn(async move {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
            loop {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    tracing::warn!(%query_id, "TUI router timed out waiting for Bot response");
                    return;
                }
                match tokio::time::timeout(remaining, probe.recv()).await {
                    Ok(Ok(RuntimeEvent::BotManaged {
                        query_id: answered,
                        response,
                        ..
                    })) if answered == query_id => {
                        let response = *response;
                        Self::nominate_open(&requester, &query_id, &response, &target_key, &opens);
                        let tx = channels
                            .lock()
                            .unwrap()
                            .entry(requester.clone())
                            .or_insert_with(|| broadcast::channel(4096).0)
                            .clone();
                        let _ = tx.send(RuntimeEvent::BotManaged {
                            requester_session_id: requester.clone(),
                            query_id,
                            response: Box::new(response),
                        });
                        return;
                    }
                    Ok(Ok(_)) | Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                    Ok(Err(broadcast::error::RecvError::Closed)) => return,
                    Err(_) => return,
                }
            }
        });
        Ok(())
    }

    async fn route_envelope(&self, envelope: CommandEnvelope) -> Result<(), ClientError> {
        match &envelope.command {
            ClientCommand::OpenSessionFor {
                requester_session_id,
                session_id,
            } => {
                self.open_session_for(requester_session_id, session_id)
                    .await
            }
            ClientCommand::ManageBots {
                requester_session_id,
                query_id,
                request,
            } => {
                self.route_manage_bots(
                    query_id.clone(),
                    requester_session_id.clone(),
                    request.clone(),
                    envelope,
                )
                .await
            }
            _ => {
                let key = match self.resolve_session_key(&envelope.session_id).await {
                    Some(key) => key,
                    None => self.initial_key.clone(),
                };
                let target = self.bind_and_start(&envelope.session_id, key).await?;
                target
                    .deliver_protocol(ProtocolEnvelope::wrap(envelope))
                    .await
            }
        }
    }
}

async fn query_bots_on(
    host: &Arc<LocalSocketRuntimeClient>,
    requester: SessionId,
    request: BotRequest,
) -> Result<BotResponse, ClientError> {
    let query_id = CommandId::generate();
    let mut probe = host.subscribe_session(&requester);
    let envelope = CommandEnvelope {
        command_id: CommandId::generate(),
        session_id: requester.clone(),
        expected_version: None,
        issued_at: leveler_core::now().to_rfc3339(),
        command: ClientCommand::ManageBots {
            requester_session_id: requester,
            query_id: query_id.clone(),
            request: Box::new(request),
        },
    };
    host.deliver_protocol(ProtocolEnvelope::wrap(envelope))
        .await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(ClientError::Runtime(
                "Bot management query timed out".into(),
            ));
        }
        match tokio::time::timeout(remaining, probe.recv()).await {
            Ok(Ok(RuntimeEvent::BotManaged {
                query_id: answered,
                response,
                ..
            })) if answered == query_id => return Ok(*response),
            Ok(Ok(_)) | Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(broadcast::error::RecvError::Closed)) => {
                return Err(ClientError::Runtime("runtime event stream closed".into()));
            }
            Err(_) => {
                return Err(ClientError::Runtime(
                    "Bot management query timed out".into(),
                ));
            }
        }
    }
}

fn envelope_session(command: &ClientCommand, fallback: &SessionId) -> SessionId {
    match command {
        ClientCommand::OpenSessionFor {
            requester_session_id,
            ..
        } => requester_session_id.clone(),
        ClientCommand::SubmitMessage { session_id, .. }
        | ClientCommand::CancelCurrentTurn { session_id }
        | ClientCommand::CancelTask { session_id }
        | ClientCommand::ManageBots {
            requester_session_id: session_id,
            ..
        }
        | ClientCommand::OpenSession { session_id }
        | ClientCommand::CompactContext { session_id }
        | ClientCommand::ClearConversation { session_id }
        | ClientCommand::RememberMemory { session_id, .. } => session_id.clone(),
        _ => fallback.clone(),
    }
}

#[async_trait]
impl InteractiveRuntimeClient for TuiRouterClient {
    async fn send(&self, command: ClientCommand) -> Result<(), ClientError> {
        let session_id = envelope_session(&command, &self.initial_session);
        self.route_envelope(CommandEnvelope {
            command_id: CommandId::generate(),
            session_id,
            expected_version: None,
            issued_at: leveler_core::now().to_rfc3339(),
            command,
        })
        .await
    }

    async fn deliver(&self, envelope: CommandEnvelope) -> Result<(), ClientError> {
        self.route_envelope(envelope).await
    }

    async fn deliver_protocol(
        &self,
        envelope: ProtocolEnvelope<CommandEnvelope>,
    ) -> Result<(), ClientError> {
        let body = envelope
            .clone()
            .into_body()
            .map_err(|error| ClientError::Runtime(error.to_string()))?;
        self.route_envelope(body).await
    }

    fn subscribe(&self) -> broadcast::Receiver<RuntimeEvent> {
        let initial = self
            .hosts
            .try_lock()
            .ok()
            .and_then(|hosts| hosts.get(&self.initial_key).cloned());
        if let Some(host) = initial {
            let initial_session = self.initial_session.clone();
            let all = self.all_events.clone();
            let mut rx = host.subscribe_session(&initial_session);
            tokio::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(event) => {
                            let _ = all.send(event);
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
        }
        self.all_events.subscribe()
    }

    fn subscribe_session(&self, session_id: &SessionId) -> broadcast::Receiver<RuntimeEvent> {
        let tx = self.channel(session_id);
        if let Some(key) = self.known_key(session_id)
            && let Ok(hosts) = self.hosts.try_lock()
            && let Some(host) = hosts.get(&key).cloned()
        {
            self.start_forwarder(session_id.clone(), key, host);
        }
        tx.subscribe()
    }

    async fn snapshot(&self, session_id: &SessionId) -> Result<UiSessionSnapshot, ClientError> {
        let key = self
            .resolve_session_key(session_id)
            .await
            .unwrap_or_else(|| self.initial_key.clone());
        let host = self.bind_and_start(session_id, key).await?;
        host.snapshot(session_id).await
    }
}
