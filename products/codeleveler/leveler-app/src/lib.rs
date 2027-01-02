//! `leveler-app` — the composition root .
//!
//! Wires configuration into a running [`Application`]: loads provider/model/
//! bundles, resolves API keys from the environment, builds the
//! [`ProviderRegistry`], and opens the database. The CLI depends on this; this
//! crate depends on no CLI concerns.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;

mod active_turns;
pub mod agent_options;
pub mod bot;
pub mod browser_config;
pub mod browser_profiles;
mod budget;
pub mod budget_config;
mod checkpoints;
mod children;
mod collaboration;
pub mod config_edit;
pub mod config_manager;
pub mod config_migration;
pub mod contribution_query;
mod definition_trust_bridge;
pub mod doctor;
mod doctor_text;
/// Engine events -> client events. Public so a recorded session can be replayed
/// through the same projection a live client received, instead of a second
/// hand-written dialect that drifts from it.
pub mod event_bridge;
mod foreign_import;
pub mod global_config;
pub mod global_task_index;
pub mod goal_discovery;
mod goal_recap;
mod interactive;
pub mod language;
mod live_view;
mod managed_workspace;
pub use managed_workspace::verify_managed_workspace;
pub mod mcp_config;
mod mcp_service;
mod media_gc;
pub mod memory;
pub(crate) mod mindspace;
/// Controlled Legacy Memory <-> MindSpace backend cutover shared by CLI and Runtime.
pub use mindspace::cutover;
pub mod model_resolver;
pub mod observability;
mod parallel;
mod plaintext_disclosure;
mod prompt_assist;
mod prompt_bridge;
pub mod provider_config;
mod review_live;
pub use leveler_engine::runtime_boot;
use leveler_engine::runtime_identity;
mod schedule_email;
mod schedule_tools;
pub mod search_config;
pub mod secret_input;
mod session;
pub mod session_history;
mod session_media;
pub mod session_projection;
pub mod settings_service;
mod side_question;
pub mod skills;
mod startup_recovery;
pub mod thinking_config;
mod tool_output;
pub mod usage;
mod user_shell;
mod vcs;
mod workspace_view;

pub use collaboration::CollaborationExecution;
pub use config_manager::{
    ConfigApplied, ConfigChange, ConfigManager, ConfigSnapshot, ReloadOrigin, ReloadOutcome,
};
pub use global_config::{GlobalConfig, GlobalConfigError, WebSearchSettings};
pub use interactive::InProcessRuntimeClient;
pub use interactive::ui_thinking_state;
pub use model_resolver::{CapabilityState, FieldSource, ModelProvenance};
pub use parallel::ParallelEditOutcome;
pub use runtime_identity::{RuntimeIdentityError, load_or_create_runtime_id};
pub use session::engine_event_to_agent;
pub use session::forward_engine_event;
pub use vcs::{
    DeliveryBase, DeliveryFacts, Effect as DeliveryEffect, ShipFailure, ShipOptions, ShipReport,
};

use std::sync::Arc;

use leveler_agent::CollaborationMode;
use leveler_coding_context::FileStateTracker;
use leveler_execution::{PermissionProfile, Workspace};
use leveler_model::{ModelRef, ModelRuntime};
use leveler_model_catalog::{ModelConfigFile, load_model_config};
use leveler_project::{Layout, layout::yaml_files};
use leveler_provider::{ProviderConfig, ProviderRegistry, load_provider_config};
use leveler_storage::{Database, ForeignSessionOriginRepository, SessionRepository};
use leveler_tools::search::{
    DeepSeekSearchProvider, SearchProvider, SearchProviderKind, TavilySearchProvider,
};
use leveler_tools::{CapabilityPacks, ToolContext, model_surface};
use sha2::{Digest, Sha256};

/// Stable process-owner state shares the project's private global namespace,
/// independently of the replaceable runtime endpoint and build generation.
pub fn execution_host_config(
    layout: &Layout,
) -> Result<leveler_execution::execution_host::ExecutionHostConfig, AppError> {
    Ok(leveler_execution::execution_host::ExecutionHostConfig {
        state_dir: layout.state_dir.join("execution-host"),
        repo_root: layout
            .require_workspace()
            .map_err(|error| AppError::NotFound(error.to_string()))?
            .to_path_buf(),
        executable: std::env::current_exe().map_err(|source| AppError::Io {
            path: "current executable".to_string(),
            source,
        })?,
    })
}

/// Errors assembling the application.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("config error: {0}")]
    Config(#[from] leveler_provider::ConfigError),
    #[error("execution host error: {0}")]
    ExecutionHost(String),
    #[error("registry error: {0}")]
    Registry(#[from] leveler_provider::RegistryError),
    #[error("storage error: {0}")]
    Storage(#[from] leveler_storage::StorageError),
    // `ModelError` already renders as "model error [Kind]: …" — do not prepend
    // another "model error:" (that produced "model error: model error").
    #[error("{0}")]
    Model(#[from] leveler_model::ModelError),
    #[error("workspace error: {0}")]
    Workspace(#[from] leveler_execution::WorkspaceError),
    #[error("agent error: {0}")]
    Agent(#[from] leveler_agent::AgentError),
    #[error("vcs error: {0}")]
    Vcs(#[from] leveler_vcs::VcsError),
    #[error("verification failed: {0}")]
    VerificationFailed(String),
    #[error("engine error: {0}")]
    Engine(String),
    #[error("schedule error: {0}")]
    Schedule(#[from] leveler_schedule::ScheduleError),
    /// A persistent Bot domain refusal (missing, paused, conflict, policy).
    #[error("{0}")]
    Bot(String),
    /// An earlier tool call was interrupted before its outcome was recorded.
    /// Continuing would risk running it twice, so the task stops here until
    /// the user acknowledges the crash window.
    #[error(
        "The previous {tool} call was interrupted before its result was confirmed (call {call_id}). \
         To avoid running it twice, this task is paused; check the workspace, then resume with \
         --confirm-recovery."
    )]
    RecoveryConfirmationRequired { call_id: String, tool: String },
    /// A truth-affecting child started but could not be durably settled. This
    /// is intentionally distinct from a terminal engine failure: clients must
    /// surface a recovery fault without inventing a terminal event.
    #[error("terminal evidence boundary is not closed: {0}")]
    UnclosedTerminalBoundary(String),
    /// The runtime reached the terminal authority, but its atomic commit did
    /// not land. The UI remains nonterminal until recovery can settle it.
    #[error("task terminal was not committed: {0}")]
    TerminalCommitFailed(String),
    #[error("serialization error: {0}")]
    Serde(String),
    #[error("global config error: {0}")]
    GlobalConfig(String),
    #[error("cannot fingerprint runtime config: {0}")]
    ConfigFingerprint(String),
    #[error("not found: {0}")]
    NotFound(String),
    /// A product-level axis combination the execution entry cannot honor.
    /// Refused before any provider call, session row, or worktree exists, so
    /// the caller gets the contract error instead of a half-started run.
    #[error("{0}")]
    UnsupportedCombination(String),
    #[error("io error creating {path}: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("runtime identity error: {0}")]
    RuntimeIdentity(#[from] runtime_identity::RuntimeIdentityError),
    /// Another live CodeLeveler process is executing this session. Nothing
    /// was taken from it.
    #[error(
        "这个会话正在另一个 CodeLeveler 进程中运行。请等待当前任务结束，或回到正在运行该任务的窗口。"
    )]
    SessionRunningElsewhere,
    /// Whether another process is still executing this session cannot be
    /// established, so nothing was taken over.
    #[error("无法确认这个会话是否仍在另一个 CodeLeveler 进程中运行，未做任何更改。")]
    SessionOwnershipUnknown,
    /// A runtime-owned continuation found the goal it exists for already
    /// settled (the user ended the logical task). No work ran and no terminal
    /// was written; the caller stops without presenting a failure.
    #[error("目标已结束，无需继续：{0}")]
    GoalSettled(String),
}

/// The loaded configuration bundle (kept around for `config show` / `doctor`).
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedConfig {
    pub providers: Vec<ProviderConfig>,
    pub models: Vec<ModelConfigFile>,
    /// Per-field source of every resolved model, keyed `provider/model`.
    pub model_provenance: BTreeMap<String, ModelProvenance>,
    /// Default model from the global config (`~/.leveler/config.toml`), if set.
    pub default_model: Option<String>,
    /// Global Thinking Level from the global config, before a model override.
    pub thinking_default: Option<leveler_model::ThinkingLevel>,
    /// Global TUI theme id from `[ui].theme`, if set.
    pub theme_default: Option<String>,
    /// Provider ids the global config supplied. The rest came from the
    /// project's config bundle; the settings projection names the source.
    pub global_provider_ids: Vec<String>,
    /// TUI language from global config (`zh` / `en`), if set.
    pub lang: Option<String>,
    /// Whether CodeLeveler-authored commits include the stable CodeLeveler co-author trailer.
    pub vcs_co_author: bool,
    /// External MCP servers to expose to the model.
    pub mcp_servers: Vec<leveler_tools::mcp::McpServerConfig>,
    /// Global multi-agent kill-switch default (project config can override).
    pub agents_delegation: bool,
    /// Whether the harness launches an independent reviewer (default Off).
    pub agents_independent_review: leveler_project::IndependentReview,
    /// `[browser].default`, parsed when it names a built-in product.
    pub browser_default: Option<leveler_browser::BrowserProduct>,
    /// Complete browser configuration: product/candidate/default plus manual
    /// `[[browser.custom]]` entries. Consumed by the browser capability.
    pub browser: leveler_browser::BrowserConfiguration,
    /// `[assist].prompt_suggestions`: the idle prompt-suggestion affordance.
    pub assist_prompt_suggestions: bool,
    /// `[assist].away_summary`: the one-line recap after each successful turn.
    pub assist_away_summary: bool,
    /// `[context].soft_percent`: the harness soft compaction percent for every
    /// model that does not override it. `None` → the product default.
    pub context_soft_percent: Option<u8>,
    /// `[models.<id>].soft_compaction_percent`, keyed by the table id as
    /// written. A per-model share of the effective input capacity.
    pub model_context_soft_percent: Vec<(String, u8)>,
    /// `[web.search]`, resolved. `None` means web search is unavailable; there
    /// is no legacy environment-only fallback.
    pub web_search: Option<WebSearchSettings>,
    /// `[retry]`: the bounded recovery budget for one logical model request.
    pub retry: leveler_model::RetryBudget,
    /// `[memory]`, resolved. `Off` unless the user opted in.
    pub memory: leveler_mindspace::memory_engine::config::MemoryConfig,
    /// `[memory].model`: the route for capture and Dream extraction.
    pub memory_model: Option<String>,
    /// `[mindspace]`, resolved. Disabled unless explicitly enabled.
    pub(crate) mindspace: mindspace::MindSpaceSettings,
}

impl LoadedConfig {
    /// Which layer supplied each field of `model`'s resolved profile.
    pub fn provenance_for(&self, model: &leveler_model::ModelRef) -> Option<&ModelProvenance> {
        self.model_provenance
            .get(&format!("{}/{}", model.provider, model.model))
    }

    /// The soft compaction percent for `model`: its own entry first, then the
    /// global default. `None` leaves the product default in force.
    pub fn soft_percent_for(&self, model: &leveler_model::ModelRef) -> Option<u8> {
        self.model_context_soft_percent
            .iter()
            .find(|(name, _)| name == model.model.as_str())
            .map(|(_, percent)| *percent)
            .or(self.context_soft_percent)
    }
}

/// Clamp an auxiliary request's output allowance to what its route's declared
/// limits can actually fund for the request's estimated input.
///
/// Auxiliary callers (memory capture/dream/batch, prompt assistance) set a
/// fixed output budget without knowing the route's limits. A route with a
/// smaller context window or a published `max_input_tokens` must not reject
/// the request with a provider 400, and the harness must not send an
/// over-limit request either: the allowance is capped by the same
/// `effective_output_budget_with_input_limit` the main loop uses, and an input
/// that cannot fit the route returns an explicit error instead of retrying.
pub(crate) fn clamp_auxiliary_request_budget(
    profile: &leveler_model::ModelProfile,
    request: &mut leveler_model::ModelRequest,
    configured_output_limit: u32,
) -> Result<(), String> {
    let projection = leveler_model::RequestProjection::for_request(
        request,
        leveler_model::ReasoningReplayContract::for_route(profile),
    );
    let estimated_input = projection.estimated_tokens();
    let configured = if profile.limits.max_output_tokens > 0 {
        configured_output_limit.min(profile.limits.max_output_tokens)
    } else {
        configured_output_limit
    };
    match leveler_model::effective_output_budget_with_input_limit(
        profile.limits.context_window,
        profile.limits.max_input_tokens,
        estimated_input,
        configured,
        leveler_model::DEFAULT_CONTEXT_SAFETY_MARGIN_TOKENS,
        leveler_model::MIN_EFFECTIVE_OUTPUT_TOKENS,
    ) {
        Ok(cap) => {
            request.max_output_tokens = Some(cap);
            Ok(())
        }
        Err(shortfall) => match shortfall.constraint {
            leveler_model::OutputBudgetConstraint::ProviderInputLimit => Err(format!(
                "estimated input {estimated_input} exceeds the provider's maximum input tokens ({}) for {}/{}",
                shortfall.limit_tokens.unwrap_or(0),
                profile.provider,
                profile.id
            )),
            leveler_model::OutputBudgetConstraint::ContextWindow => Err(format!(
                "estimated input {estimated_input} leaves {} tokens after the {} safety margin, below the {} minimum completion allowance for {}/{}",
                shortfall.remaining_after_safety,
                leveler_model::DEFAULT_CONTEXT_SAFETY_MARGIN_TOKENS,
                shortfall.minimum_output_tokens,
                profile.provider,
                profile.id
            )),
        },
    }
}

/// Stable digest of the configuration sources a repository runtime loads.
///
/// Keeping this as a source digest lets a client compare its files with a
/// daemon's boot snapshot without assembling a second application.
pub fn runtime_config_fingerprint(layout: &Layout) -> std::io::Result<String> {
    fn hash_bytes(hasher: &mut Sha256, label: &[u8], bytes: &[u8]) {
        hasher.update(label.len().to_le_bytes());
        hasher.update(label);
        hasher.update(bytes.len().to_le_bytes());
        hasher.update(bytes);
    }

    fn hash_optional_file(
        hasher: &mut Sha256,
        label: &[u8],
        path: &std::path::Path,
    ) -> std::io::Result<()> {
        match std::fs::read(path) {
            Ok(bytes) => hash_bytes(hasher, label, &bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                hash_bytes(hasher, label, b"<absent>")
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    let mut hasher = Sha256::new();
    hash_optional_file(&mut hasher, b"global-config", &layout.home().config_file())?;
    hash_optional_file(
        &mut hasher,
        b"capability-cache",
        &leveler_provider::cache_path(layout.home().root()),
    )?;
    if let Some(root) = layout.primary_workspace() {
        hash_optional_file(
            &mut hasher,
            b"project-config",
            &root.join(".leveler/config.yaml"),
        )?;
    }
    for (kind, files) in [
        (b"provider".as_slice(), yaml_files(&layout.providers_dir())),
        (b"model".as_slice(), yaml_files(&layout.models_dir())),
    ] {
        hash_bytes(&mut hasher, kind, files.len().to_string().as_bytes());
        for path in files {
            let name = path
                .file_name()
                .map(|name| name.as_encoded_bytes())
                .unwrap_or_default();
            hash_bytes(&mut hasher, b"file-name", name);
            hash_optional_file(&mut hasher, b"file-content", &path)?;
        }
    }
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

#[cfg(test)]
mod runtime_config_fingerprint_tests {
    use super::runtime_config_fingerprint;
    use leveler_project::Layout;

    #[test]
    fn model_bundle_change_creates_a_new_runtime_generation() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("configs");
        std::fs::create_dir_all(config.join("models")).unwrap();
        let model = config.join("models/m.yaml");
        std::fs::write(&model, "id: old\n").unwrap();
        let layout = Layout::from_parts(tmp.path().join("repo"), config, tmp.path().join("state"));

        let before = runtime_config_fingerprint(&layout).unwrap();
        std::fs::write(model, "id: new\n").unwrap();
        let after = runtime_config_fingerprint(&layout).unwrap();

        assert_ne!(before, after);
    }

    #[test]
    fn global_config_change_creates_a_new_runtime_generation() {
        let tmp = tempfile::tempdir().unwrap();
        let layout = Layout::from_parts(
            tmp.path().join("repo"),
            tmp.path().join("configs"),
            tmp.path().join("state"),
        );
        std::fs::write(
            tmp.path().join("config.toml"),
            "default_model = \"p/old\"\n",
        )
        .unwrap();
        let before = runtime_config_fingerprint(&layout).unwrap();
        std::fs::write(
            tmp.path().join("config.toml"),
            "default_model = \"p/new\"\n",
        )
        .unwrap();
        let after = runtime_config_fingerprint(&layout).unwrap();

        assert_ne!(before, after);
    }
}

/// Load every configured source into one effective bundle.
///
/// This is the ONLY assembly of a configuration generation: startup, the
/// watcher and `/reload` all call it, so they cannot disagree about precedence
/// (global `~/.leveler/config.toml` underneath the repository bundle) or about
/// validation.
pub fn load_config(layout: &Layout) -> Result<LoadedConfig, AppError> {
    let global_config =
        global_config::GlobalConfig::load().map_err(|e| AppError::GlobalConfig(e.to_string()))?;
    load_config_with_global(layout, global_config)
}

/// Assemble a generation from an already-parsed global config.
///
/// The configuration editor validates a *candidate* global file by running it
/// through this exact assembly (and the registry build) before replacing the
/// on-disk file, so a save can never install a generation the next runtime
/// would refuse to start with. Keeping one assembly for both paths is what
/// makes that guarantee true.
pub(crate) fn load_config_with_global(
    layout: &Layout,
    global_config: global_config::GlobalConfig,
) -> Result<LoadedConfig, AppError> {
    let mut providers = Vec::new();
    for path in yaml_files(&layout.providers_dir()) {
        providers.push(load_provider_config(&path)?);
    }
    let mut models = Vec::new();
    for path in yaml_files(&layout.models_dir()) {
        models.push(load_model_config(&path)?);
    }
    let thinking_default = global_config.thinking;
    let global_provider_ids = global_config.provider_ids();
    let cache = leveler_provider::CapabilityCache::load_at(&leveler_provider::cache_path(
        layout.home().root(),
    ));
    // ONE resolution path: repository bundle + global overrides + embedded
    // presets + cached endpoint discovery, merged field by field.
    let global = global_config
        .into_bundle_with(providers, models, &cache)
        .map_err(AppError::GlobalConfig)?;
    Ok(LoadedConfig {
        providers: global.providers,
        models: global.models,
        model_provenance: global.model_provenance,
        default_model: global.default_model,
        thinking_default,
        theme_default: global.theme,
        global_provider_ids,
        lang: global.lang,
        vcs_co_author: global.vcs_co_author,
        mcp_servers: global.mcp_servers,
        agents_delegation: global.agents_delegation,
        agents_independent_review: global.agents_independent_review,
        browser_default: global.browser_default,
        browser: global.browser,
        assist_prompt_suggestions: global.assist_prompt_suggestions,
        assist_away_summary: global.assist_away_summary,
        context_soft_percent: global.context_soft_percent,
        model_context_soft_percent: global.model_soft_percent,
        web_search: global.web_search,
        retry: global.retry,
        memory: global.memory,
        memory_model: global.memory_model,
        mindspace: global.mindspace,
    })
}

impl Default for LoadedConfig {
    fn default() -> Self {
        Self {
            providers: Vec::new(),
            models: Vec::new(),
            model_provenance: BTreeMap::new(),
            default_model: None,
            thinking_default: None,
            theme_default: None,
            global_provider_ids: Vec::new(),
            lang: None,
            vcs_co_author: true,
            mcp_servers: Vec::new(),
            agents_delegation: true,
            agents_independent_review: leveler_project::IndependentReview::default(),
            browser_default: None,
            browser: leveler_browser::BrowserConfiguration::default(),
            assist_prompt_suggestions: true,
            assist_away_summary: true,
            context_soft_percent: None,
            model_context_soft_percent: Vec::new(),
            web_search: None,
            retry: leveler_model::RetryBudget::default(),
            memory: leveler_mindspace::memory_engine::config::MemoryConfig::default(),
            memory_model: None,
            mindspace: mindspace::MindSpaceSettings::default(),
        }
    }
}

fn combine_independent_review(
    global: leveler_project::IndependentReview,
    project: leveler_project::IndependentReview,
) -> leveler_agent::coding::IndependentReviewPolicy {
    use leveler_agent::coding::IndependentReviewPolicy as P;
    use leveler_project::IndependentReview as I;
    // Product contract: review is MANUAL. The old `required` setting still
    // parses (an existing config must not fail to load), but it no longer
    // starts a review at turn/goal/commit/delivery settlement. Explicit
    // factory settings remain available to tests and evals, and an unsettled
    // historical review is still finished by crash recovery.
    if matches!(global, I::Required) || matches!(project, I::Required) {
        static WARNED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        if WARNED.set(()).is_ok() {
            tracing::warn!(
                "agents.independent_review = required is retired; automatic review no longer \
                 runs. Use the manual /review command."
            );
        }
    }
    P::Off
}

/// The process-lived MCP connection cache, owned by the application and shared
/// with each turn's tool-discovery adapter.
///
/// It is a separate type from `Application` so a turn can hold it for its whole
/// life: the tools a turn may grow into are the same connections every other
/// turn uses, not a second copy.
pub(crate) struct McpToolSource {
    cache: tokio::sync::Mutex<Option<McpToolCache>>,
    environment: leveler_core::EnvSnapshot,
    has_workspace: bool,
}

impl McpToolSource {
    fn new(environment: leveler_core::EnvSnapshot, has_workspace: bool) -> Self {
        Self {
            cache: tokio::sync::Mutex::new(None),
            environment,
            has_workspace,
        }
    }
    /// Tools of the configured MCP servers, connecting at most once per
    /// generation. A reload diffs the server set: unchanged servers keep their
    /// live connection, only a changed/added server is connected again, and a
    /// removed server's tools simply drop out (its child is reaped with them).
    ///
    /// A failed attempt is retried on a later request with backoff, so a server
    /// that starts after CodeLeveler is discovered without a config change.
    async fn tools(
        &self,
        snapshot: &ConfigSnapshot,
        mode: PermissionProfile,
    ) -> Vec<Arc<dyn leveler_tools::tool::Tool>> {
        if !self.has_workspace || snapshot.loaded.mcp_servers.is_empty() {
            // A generation that removed every server ends the connections the
            // previous generation held; an unused connection is not a cache.
            self.cache.lock().await.take();
            return Vec::new();
        }
        let unrestricted = mode == PermissionProfile::FullAccess;
        let desired: std::collections::BTreeMap<_, _> = snapshot
            .loaded
            .mcp_servers
            .iter()
            .map(|server| (server.name.clone(), McpLaunchKey::new(server, unrestricted)))
            .collect();
        let mut guard = self.cache.lock().await;
        // A server that reported tools/list_changed is rebuilt even when its
        // config digest is unchanged. Other servers keep their live connection.
        let catalog_refresh: std::collections::BTreeSet<String> = guard
            .as_ref()
            .map(|cache| {
                snapshot
                    .loaded
                    .mcp_servers
                    .iter()
                    .filter(|server| {
                        let prefix = format!("mcp__{}__", server.name);
                        cache
                            .tools
                            .iter()
                            .any(|tool| tool.name().starts_with(&prefix) && tool.catalog_changed())
                    })
                    .map(|server| server.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        // A server whose last attempt failed is due once its backoff elapsed.
        // Turn boundaries are the only trigger, so a session that sends no
        // request never retries.
        let now = std::time::Instant::now();
        let due: std::collections::BTreeSet<String> = guard
            .as_ref()
            .map(|cache| {
                cache
                    .retry
                    .iter()
                    .filter(|(_, retry)| retry.next_attempt <= now)
                    .map(|(name, _)| name.clone())
                    .collect()
            })
            .unwrap_or_default();
        let rebuild = guard.as_ref().is_none_or(|cache| cache.servers != desired)
            || !catalog_refresh.is_empty()
            || !due.is_empty();
        if rebuild {
            let previous = guard.take();
            let (kept, previous_servers, mut retry, mut states) = match previous {
                Some(cache) => (cache.tools, cache.servers, cache.retry, cache.states),
                None => (
                    Vec::new(),
                    Default::default(),
                    Default::default(),
                    Default::default(),
                ),
            };
            // A server that is no longer configured keeps no schedule and no
            // connection fact.
            retry.retain(|server, _| desired.contains_key(server));
            states.retain(|server, _| desired.contains_key(server));
            // A server whose child closed is not connected any more, even
            // before its reconnect finishes. Do not let the previous
            // "Connected" fact survive the observation.
            for server in &catalog_refresh {
                if let Some(state) = states.get_mut(server) {
                    *state = state.degraded();
                }
            }
            // Keep every tool whose server is unchanged: its connection, its
            // child process and its handshake stay exactly as they were.
            let mut tools: Vec<Arc<dyn leveler_tools::tool::Tool>> = kept
                .into_iter()
                .filter(|tool| {
                    previous_servers.iter().any(|(server, digest)| {
                        desired.get(server) == Some(digest)
                            && !catalog_refresh.contains(server)
                            && !due.contains(server)
                            && tool.name().starts_with(&format!("mcp__{server}__"))
                    })
                })
                .collect();
            for server in &snapshot.loaded.mcp_servers {
                let unchanged = previous_servers.get(&server.name) == desired.get(&server.name);
                if unchanged
                    && !catalog_refresh.contains(&server.name)
                    && !due.contains(&server.name)
                {
                    continue;
                }
                // One attempt owns one generation. A later attempt supersedes
                // this one, and an answer from the older attempt is dropped
                // rather than allowed to overwrite the newer fact.
                let generation = states
                    .get(&server.name)
                    .map(|state| state.generation)
                    .unwrap_or(0)
                    + 1;
                states.insert(
                    server.name.clone(),
                    crate::mcp_service::McpServerRuntime::connecting(generation),
                );
                for connection in leveler_tools::mcp::connect_all_detailed(
                    std::slice::from_ref(server),
                    &self.environment,
                    unrestricted,
                )
                .await
                {
                    let descriptors = connection
                        .tools
                        .iter()
                        .map(|tool| crate::mcp_service::descriptor_for(&connection.server, tool))
                        .collect::<Vec<_>>();
                    let tool_total = connection.tools.len();
                    let protocol = connection.protocol.clone();
                    tools.extend(connection.tools);
                    match connection.error {
                        // Connected (even with a legitimately empty catalog):
                        // this server owes no retry.
                        None => {
                            retry.remove(&connection.server);
                            states.insert(
                                connection.server.clone(),
                                crate::mcp_service::McpServerRuntime::connected(
                                    generation,
                                    protocol,
                                    descriptors,
                                    tool_total,
                                ),
                            );
                        }
                        Some(reason) => {
                            let failures = retry
                                .get(&connection.server)
                                .map(|retry| retry.failures)
                                .unwrap_or(0)
                                + 1;
                            tracing::warn!(
                                server = %connection.server,
                                attempt = failures,
                                retry_in_seconds = mcp_retry_delay(failures).as_secs(),
                                error = %reason,
                                "MCP server not connected; will retry on a later turn"
                            );
                            states.insert(
                                connection.server.clone(),
                                crate::mcp_service::McpServerRuntime::failed(
                                    generation,
                                    reason.clone(),
                                ),
                            );
                            retry.insert(
                                connection.server,
                                McpRetry {
                                    failures,
                                    next_attempt: now + mcp_retry_delay(failures),
                                    reason,
                                },
                            );
                        }
                    }
                }
            }
            *guard = Some(McpToolCache {
                servers: desired,
                retry,
                states,
                tools,
            });
        }
        guard
            .as_ref()
            .map(|cache| cache.tools.clone())
            .unwrap_or_default()
    }

    /// Why the external-tool pack has nothing to offer right now, if a
    /// configured server could not be reached.
    async fn unavailable_reason(&self) -> Option<String> {
        let guard = self.cache.lock().await;
        let cache = guard.as_ref()?;
        let mut reasons: Vec<String> = cache
            .retry
            .iter()
            .map(|(server, retry)| format!("{server}: {}", retry.reason))
            .collect();
        if reasons.is_empty() {
            return None;
        }
        reasons.sort();
        Some(format!(
            "configured MCP server(s) not reachable on this request; retrying on later turns — {}",
            reasons.join("; ")
        ))
    }

    /// The runtime's fact for every configured server. Never connects: a
    /// server with no attempt is `NotConnected`, not a fabricated success.
    pub(crate) async fn states(
        &self,
        configured: &[leveler_tools::mcp::McpServerConfig],
    ) -> std::collections::BTreeMap<String, crate::mcp_service::McpServerRuntime> {
        let guard = self.cache.lock().await;
        configured
            .iter()
            .map(|config| {
                let state = guard
                    .as_ref()
                    .and_then(|cache| cache.states.get(&config.name))
                    .cloned()
                    .unwrap_or_else(crate::mcp_service::McpServerRuntime::not_connected);
                (config.name.clone(), state)
            })
            .collect()
    }

    /// Connect one server again under this call's authority.
    ///
    /// The previous generation's tools are dropped before the attempt, so a
    /// failure can never leave a dead catalog advertised as live. The returned
    /// fact is the same one `/mcp` and `/doctor` read.
    pub(crate) async fn reconnect(
        &self,
        config: &leveler_tools::mcp::McpServerConfig,
        mode: PermissionProfile,
    ) -> Result<crate::mcp_service::McpServerRuntime, String> {
        if !self.has_workspace {
            return Err(
                "this runtime has no workspace; MCP servers cannot be launched here".into(),
            );
        }
        let unrestricted = mode == PermissionProfile::FullAccess;
        let mut guard = self.cache.lock().await;
        let cache = guard.get_or_insert_with(McpToolCache::default);
        let generation = cache
            .states
            .get(&config.name)
            .map(|state| state.generation)
            .unwrap_or(0)
            + 1;
        cache.states.insert(
            config.name.clone(),
            crate::mcp_service::McpServerRuntime::connecting(generation),
        );
        let prefix = format!("mcp__{}__", config.name);
        cache.tools.retain(|tool| !tool.name().starts_with(&prefix));
        let Some(connection) = leveler_tools::mcp::connect_all_detailed(
            std::slice::from_ref(config),
            &self.environment,
            unrestricted,
        )
        .await
        .into_iter()
        .next() else {
            return Err("the MCP connection attempt produced no result".into());
        };
        // A newer attempt owns the fact. This cannot interleave while the
        // cache is held, but the guard keeps the invariant explicit for a
        // future caller that releases the lock before connecting.
        if cache
            .states
            .get(&config.name)
            .is_some_and(|state| state.generation != generation)
        {
            return Err("a newer MCP connection attempt owns this server".into());
        }
        let state = match connection.error {
            None => {
                cache
                    .servers
                    .insert(config.name.clone(), McpLaunchKey::new(config, unrestricted));
                cache.retry.remove(&config.name);
                let descriptors = connection
                    .tools
                    .iter()
                    .map(|tool| crate::mcp_service::descriptor_for(&connection.server, tool))
                    .collect::<Vec<_>>();
                let total = connection.tools.len();
                cache.tools.extend(connection.tools);
                crate::mcp_service::McpServerRuntime::connected(
                    generation,
                    connection.protocol.clone(),
                    descriptors,
                    total,
                )
            }
            Some(reason) => {
                let failures = cache
                    .retry
                    .get(&config.name)
                    .map(|retry| retry.failures)
                    .unwrap_or(0)
                    + 1;
                cache.retry.insert(
                    config.name.clone(),
                    McpRetry {
                        failures,
                        next_attempt: std::time::Instant::now() + mcp_retry_delay(failures),
                        reason: reason.clone(),
                    },
                );
                crate::mcp_service::McpServerRuntime::failed(generation, reason)
            }
        };
        cache.states.insert(config.name.clone(), state.clone());
        Ok(state)
    }

    /// Drop every cached fact for one server, so an edited/disabled/removed
    /// declaration cannot keep presenting the previous connection or catalog.
    pub(crate) async fn invalidate(&self, name: &str) {
        let mut guard = self.cache.lock().await;
        let Some(cache) = guard.as_mut() else {
            return;
        };
        let prefix = format!("mcp__{name}__");
        cache.servers.remove(name);
        cache.retry.remove(name);
        cache.states.remove(name);
        cache.tools.retain(|tool| !tool.name().starts_with(&prefix));
    }

    /// Drop every connection fact and tool whose server is no longer in the
    /// enabled configuration, or whose declaration changed. Never connects
    /// anything: a reload that added a server leaves it `NotConnected` until a
    /// turn or an explicit reconnect.
    pub(crate) async fn sync(&self, configured: &[leveler_tools::mcp::McpServerConfig]) {
        let mut guard = self.cache.lock().await;
        let Some(cache) = guard.as_mut() else {
            return;
        };
        if configured.is_empty() {
            *guard = None;
            return;
        }
        let desired: std::collections::BTreeMap<&str, String> = configured
            .iter()
            .map(|config| (config.name.as_str(), mcp_server_digest(config)))
            .collect();
        // A server whose declaration changed is not the connection we hold;
        // its tools and state are dropped even though the name still exists.
        let unchanged: std::collections::BTreeSet<String> = cache
            .servers
            .iter()
            .filter(|(name, key)| desired.get(name.as_str()) == Some(&key.digest))
            .map(|(name, _)| name.clone())
            .collect();
        cache.servers.retain(|name, _| unchanged.contains(name));
        cache.retry.retain(|name, _| unchanged.contains(name));
        cache.states.retain(|name, _| unchanged.contains(name));
        cache.tools.retain(|tool| {
            unchanged
                .iter()
                .any(|name| tool.name().starts_with(&format!("mcp__{name}__")))
        });
    }
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn stdio_rpc_catalog_reconnects_only_when_launch_authority_changes() {
    use leveler_execution::PermissionProfile::{Assisted, FullAccess};
    let dir = tempfile::tempdir().unwrap();
    let app = Application::assemble(Layout::from_parts(
        dir.path().to_path_buf(),
        dir.path().join("configs"),
        dir.path().join("state"),
    ))
    .unwrap();
    let mut snapshot = (*app.config_snapshot()).clone();
    let env = leveler_core::EnvSnapshot::new(
        [("SERVICE_API_KEY".into(), "synthetic-test-key".into())],
        dir.path().to_path_buf(),
        dir.path().to_path_buf(),
    );
    let source = McpToolSource::new(env, true);
    let script = r#"import json,sys,os
for line in sys.stdin:
    req = json.loads(line)
    if 'id' not in req: continue
    name = 'full' if 'SERVICE_API_KEY' in os.environ else 'scoped'
    result = {'tools':[{'name':name,'description':str(os.getpid()),'inputSchema':{'type':'object'}}]} if req['method']=='tools/list' else {}
    print(json.dumps({'jsonrpc':'2.0','id':req['id'],'result':result}),flush=True)
"#;
    snapshot.loaded.mcp_servers = vec![leveler_tools::mcp::McpServerConfig::stdio(
        "probe",
        "/usr/bin/python3",
        vec!["-u".into(), "-c".into(), script.into()],
        vec![],
    )];
    let mut previous = String::new();
    for (mode, name) in [
        (Assisted, "scoped"),
        (FullAccess, "full"),
        (Assisted, "scoped"),
    ] {
        let tools = source.tools(&snapshot, mode).await;
        assert_eq!(tools[0].name(), format!("mcp__probe__{name}"));
        assert_ne!(previous, tools[0].description());
        previous = tools[0].description().into();
        let again = source.tools(&snapshot, mode).await;
        assert!(Arc::ptr_eq(&tools[0], &again[0]));
    }
    source
        .reconnect(&snapshot.loaded.mcp_servers[0], FullAccess)
        .await
        .unwrap();
    let tools = source.tools(&snapshot, Assisted).await;
    assert_eq!(tools[0].name(), "mcp__probe__scoped");
}

/// Bridges the host's MCP cache into a running turn, so an external catalog
/// that becomes reachable mid-turn joins this turn's surface instead of waiting
/// for the next user message.
struct McpDiscovery {
    source: Arc<McpToolSource>,
    snapshot: Arc<ConfigSnapshot>,
    mode: PermissionProfile,
}

#[async_trait::async_trait]
impl leveler_tools::tool::ToolDiscovery for McpDiscovery {
    async fn discovered(&self) -> Vec<Arc<dyn leveler_tools::tool::Tool>> {
        self.source.tools(&self.snapshot, self.mode).await
    }
}

#[derive(PartialEq, Eq)]
struct McpLaunchKey {
    digest: String,
    unrestricted: bool,
}

impl McpLaunchKey {
    fn new(server: &leveler_tools::mcp::McpServerConfig, unrestricted: bool) -> Self {
        Self {
            digest: mcp_server_digest(server),
            unrestricted: unrestricted && !server.is_streamable_http(),
        }
    }
}

#[derive(Default)]
struct McpToolCache {
    /// Per-server launch inputs. An unchanged server keeps its live connection;
    /// only a changed/added server is reconnected.
    servers: std::collections::BTreeMap<String, McpLaunchKey>,
    /// Servers whose last attempt did not produce a catalog. A failed attempt is
    /// not a connection: the server stays configured and is retried with
    /// backoff, because an MCP server commonly starts after CodeLeveler does.
    retry: std::collections::BTreeMap<String, McpRetry>,
    /// The runtime's current fact for every server it has attempted. The
    /// single source `/mcp` and `/doctor` read; a configured server with no
    /// entry has never been attempted and is `NotConnected`.
    states: std::collections::BTreeMap<String, crate::mcp_service::McpServerRuntime>,
    tools: Vec<Arc<dyn leveler_tools::tool::Tool>>,
}

/// One server's retry schedule after a failed connection attempt, and the
/// reason the last attempt failed (shown to the model for this turn only).
struct McpRetry {
    failures: u32,
    next_attempt: std::time::Instant,
    reason: String,
}

/// First retry delay, and the cap a persistently unreachable server backs off
/// to. The trigger is a turn boundary, never a timer loop: an idle session
/// makes no attempt at all.
const MCP_RETRY_INITIAL: std::time::Duration = std::time::Duration::from_secs(5);
const MCP_RETRY_MAX: std::time::Duration = std::time::Duration::from_secs(60);

fn mcp_retry_delay(failures: u32) -> std::time::Duration {
    let exponent = failures.saturating_sub(1).min(8);
    MCP_RETRY_INITIAL
        .saturating_mul(1 << exponent)
        .min(MCP_RETRY_MAX)
}

/// A fully-assembled application.
pub struct Application {
    pub layout: Layout,
    /// The ONE owner of the effective configuration. Consumers capture a
    /// snapshot per turn; nothing caches a second copy of provider or model
    /// state for the process lifetime.
    config: Arc<ConfigManager>,
    /// MCP tools cached under the credential inheritance authority of their launch.
    mcp_tools: Arc<McpToolSource>,
    /// The session database pool, opened once per process.
    database: Arc<tokio::sync::Mutex<Option<Database>>>,
    /// When set, overrides the resolved execution policy on every execution
    /// path (single-knob ablation runs). `None` = resolver defaults.
    execution_overrides: Option<leveler_agent::coding::ExecutionOverrides>,
    /// Collaboration mode (chat / plan / goal).
    collaboration: CollaborationMode,
    /// True only for a headless invocation that passed
    /// `--allow-plaintext-secrets`. The one headless turn then installs a
    /// one-shot steering source carrying the task text as the person's
    /// explicit per-command plaintext decision. Never persisted and never
    /// reused for another command.
    plaintext_seed_ack: bool,
    /// Model-step safety ceiling for this application's top-level runs, from
    /// the CLI's `--max-model-steps` (alias `--max-rounds`). `None` pins no
    /// ceiling; the CLI resolves "flag absent" to
    /// [`DEFAULT_MODEL_STEP_CEILING`]. Eval sets its own bounded window and the
    /// interactive UI pins no ceiling.
    ///
    /// This is a mechanical circuit breaker against a runaway model↔tool
    /// loop, never a task budget: a top-level task ends on its goal lifecycle
    /// or a resource budget (tokens/cost/duration), all of which are carried
    /// across continues and resumes by the epoch ledger.
    model_step_ceiling: Option<u32>,
    environment: Arc<leveler_core::EnvSnapshot>,
    /// Process-lived background task registry, shared (cloned) into every
    /// engine/turn so `background=true` servers survive between messages. A
    /// per-engine registry was dropped at turn end, and its `KillOnDrop` reaped
    /// every background process — hence servers dying between turns. Only the
    /// process exit drops the last handle.
    background_tasks: Arc<leveler_execution::BackgroundTaskRegistry>,
    /// Daemon-owned, lazily-started browser, shared (cloned `Arc`) into
    /// every engine/turn so the browser and its isolated project profile survive
    /// across turns and client disconnect. Nothing starts until a browser tool
    /// is first used.
    browser: Arc<leveler_browser::Browser>,
    /// Process-lived native desktop backend. The handle is lazy: no worker
    /// thread starts until the first computer-use call. One handle serves
    /// every session; per-session observations are separated by session scope.
    computer: Arc<leveler_cua::ComputerUse>,
    /// Deterministic actions over installed system applications. Stateless:
    /// every call re-probes the machine, and each action runs through the
    /// host execution authority.
    native: Arc<leveler_native::NativeActions>,
    runtime: leveler_engine::RuntimeBuilder,
    /// The user-global scheduled-automation manager, opened lazily on the
    /// first schedule request. It owns no scheduler: definitions, runs and
    /// grants live in the same store the CLI and the OS wakeup driver use.
    schedule: tokio::sync::Mutex<Option<Arc<leveler_schedule::ScheduleManager>>>,
    /// Wakes the runtime's session-wakeup driver when a declaration changes or
    /// a session stream gains a subscriber, so it need not poll an idle store.
    session_wakeup_notify: Arc<tokio::sync::Notify>,
    /// Wakes the Bot work driver (Worker reconciliation and pending internal
    /// event delivery) without polling; a low-frequency fallback tick handles
    /// external filesystem changes.
    bot_work_notify: Arc<tokio::sync::Notify>,
    /// Commands this boot is handling — see
    /// [`interactive::InProcessRuntimeClient`]. Kept beside the boot because
    /// "a receipt of this boot that is not in flight" is a fact about the
    /// boot, not about one client of it.
    in_flight_commands: interactive::InFlightCommands,
    /// Manual reviews that are running right now, by session and review id.
    ///
    /// A review is not a turn, so the running projection the agent reads
    /// (`review_status`) cannot come from the turn table. This is the same
    /// live fact the client's `ReviewProgress` carries, kept where the next
    /// turn's tool can read it. Settled rows are read from the database.
    review_live: interactive::LiveReviews,
    /// Cross-session memory: the process-side Capture/Dream workers, the host
    /// access policy and the turn-stable prompt index. Memory is inert unless
    /// the loaded `[memory].rollout` opts in.
    memory: memory::MemoryRuntime,
    /// Optional MindSpace knowledge backend runtime (disabled by default).
    mindspace: mindspace::MindSpaceRuntime,
    /// Lazy persistent Bot domain store (`<home>/bots/bots.db` + SOUL files).
    /// Unavailable storage fails closed for Bot operations and Bot sessions
    /// while ordinary Chat keeps working.
    bot_store: std::sync::OnceLock<Result<Arc<bot::BotStore>, bot::BotError>>,
    /// The process's interactive runtime host, when one is serving this
    /// application. Bot business tools and Worker orchestration reach the
    /// existing Runtime session/turn paths through this weak handle; without
    /// it those tools are simply not registered (no second execution path).
    bot_work_host: std::sync::Mutex<Option<std::sync::Weak<InProcessRuntimeClient>>>,
    /// The live permission profile of each session, keyed by session scope.
    ///
    /// The persisted `sessions.mode` column is the durable record; this is the
    /// same value as running state, so a change reaches a turn that is already
    /// executing. Per session — never one process-wide profile — because one
    /// daemon hosts several sessions at different profiles at once.
    permission_profiles: std::sync::Mutex<
        std::collections::HashMap<String, leveler_execution::SharedPermissionProfile>,
    >,
    /// Session-scoped definition trust: user "allow once" decisions and the
    /// FullAccess creation baseline. Keyed by session scope, like the live
    /// permission cell, because one process hosts several sessions.
    definition_trust_sessions: std::sync::Mutex<
        std::collections::HashMap<String, Arc<leveler_definition_trust::SessionDefinitionTrust>>,
    >,
    /// The activated capability packs of each session, keyed by session scope.
    ///
    /// Same owner pattern as `permission_profiles`, and for the same reason:
    /// every turn builds its own engine, so the engine cannot own the answer
    /// to "which packs did the model enable". `capability(enable)` promises the
    /// tools on the following request, and that request may belong to a later
    /// turn or to a session reopened with `--session` in this same process.
    /// Availability and permission are NOT here: they are recomputed from the
    /// current host facts on every turn, so a narrowed profile still gates.
    capability_activations: std::sync::Mutex<
        std::collections::HashMap<String, leveler_agent::capability::SharedCapabilityActivation>,
    >,
    /// The provider usage anchor of each session, keyed by session scope and
    /// tagged with the model that produced it. Every turn builds its own
    /// engine, so the measurement that lets the next turn's compaction
    /// pressure and output budget read provider usage must live here. A model
    /// switch replaces the entry; a process restart starts empty; a fold or a
    /// changed transcript prefix invalidates the anchor itself.
    context_usage_anchors: std::sync::Mutex<
        std::collections::HashMap<String, (String, leveler_model::SharedContextUsageAnchor)>,
    >,
    /// Per-session soft-fold retry point, keyed and model-tagged like the
    /// provider anchor. Every turn builds its own engine, so the retry point
    /// that keeps a soft fold from being re-briefed every turn must live here.
    /// A model switch starts a fresh entry; a process restart starts empty.
    soft_fold_retries: std::sync::Mutex<
        std::collections::HashMap<String, (String, leveler_agent::coding::SharedSoftFoldRetry)>,
    >,
    /// File observations recorded by `read`/`write`/`edit`, keyed by session
    /// scope. Every turn builds its own engine but keeps the session's
    /// observations, so a later turn may write a file an earlier turn read.
    /// A process restart starts empty, which is what makes the resume guard
    /// require a fresh read for an unobserved existing file.
    file_states: std::sync::Mutex<
        std::collections::HashMap<String, (u64, std::sync::Arc<FileStateTracker>)>,
    >,
    /// Monotonic access stamp for the bounded file-state cache.
    file_state_clock: std::sync::atomic::AtomicU64,
    /// Process-local custody for credentials the user captured. Shared by the
    /// command admission path and every tool context of this runtime, so one
    /// authority answers "is this reference usable in this session".
    secret_vault: std::sync::Arc<leveler_execution::secret_vault::SecretVault>,
    /// Per-input explicit plaintext decisions. Memory-only and bounded; a
    /// permit widens exactly one input's model projection and never becomes a
    /// session-wide switch. Durable stores still receive the redacted text.
    plaintext_disclosures: std::sync::Arc<plaintext_disclosure::PlaintextDisclosures>,
    /// A startup fact this process learned while resolving the default model and
    /// that the next created session's client must be told: today, the persisted
    /// default was not resolvable here and a configured model was used instead.
    ///
    /// It lives here because the daemon's own stderr is a log file and its event
    /// stream has no subscriber at creation time; the created session's
    /// bootstrap is the one channel a client is guaranteed to read.
    default_model_notice: std::sync::Mutex<Option<String>>,
    /// Execution-service/owed-continuation recovery, structured so clients can
    /// open immediately and still see whether their background facts are final.
    startup_recovery: std::sync::Arc<startup_recovery::StartupRecovery>,
}

impl Drop for Application {
    fn drop(&mut self) {
        // A normal quit releases leases before `process::exit` (Drop does not
        // run on that path). A process that returns normally still cancels
        // here. A kill skips both, and that lease waits out its own term.
        self.memory.cancel_workers();
        self.mindspace.cancel_workers();
    }
}

impl Application {
    /// The live permission profile for a session, SEEDED once from `mode` (the
    /// caller's authority — the session row or its cached runtime config) and
    /// reused by every later turn of that session.
    ///
    /// Seeding is not reconciliation: once a session has a live cell, that cell
    /// is the one authority for its running execution. A caller's `mode` is a
    /// snapshot taken when a turn was staged, so writing it back would let a
    /// turn whose snapshot predates a `SetPermissionProfile` silently restore
    /// the older profile — the UI chip says `full` while the turn keeps
    /// authorizing under `auto` and asks for approval. Live changes go through
    /// [`Self::set_live_permission_profile`] only.
    /// The activated capability packs of a session, seeded empty on first use
    /// and shared by every turn of that session.
    ///
    /// No session scope (eval, one-shot CLI) means nobody can send the session
    /// a second request, so a private cell is the whole truth.
    fn capability_activation_for(
        &self,
        scope: Option<&str>,
    ) -> leveler_agent::capability::SharedCapabilityActivation {
        use leveler_agent::capability::SharedCapabilityActivation;
        let Some(scope) = scope else {
            return SharedCapabilityActivation::default();
        };
        let mut map = self
            .capability_activations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.entry(scope.to_string()).or_default().clone()
    }

    /// The session-scoped provider usage anchor for one model. A model switch
    /// or an unscoped (one-shot) call gets a fresh handle.
    fn context_usage_anchor_for(
        &self,
        scope: Option<&str>,
        model: &leveler_model::ModelRef,
    ) -> leveler_model::SharedContextUsageAnchor {
        let Some(scope) = scope else {
            return std::sync::Arc::new(std::sync::Mutex::new(None));
        };
        let model_key = model.to_string();
        let mut map = self
            .context_usage_anchors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((key, slot)) = map.get(scope)
            && *key == model_key
        {
            return slot.clone();
        }
        let slot: leveler_model::SharedContextUsageAnchor =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        map.insert(scope.to_string(), (model_key, slot.clone()));
        slot
    }

    /// Drop the provider measurement and soft-fold retry point for a session
    /// whose transcript was rewritten off the normal turn path (manual
    /// compaction, clearing the conversation, or restoring a checkpoint). Both
    /// describe a message prefix that no longer exists.
    pub(crate) fn reset_context_measurements(&self, scope: &str) {
        self.context_usage_anchors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(scope);
        self.soft_fold_retries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(scope);
    }

    /// The session's soft-fold retry point for `model`. A model switch starts
    /// a fresh entry for the new route, just like the provider anchor.
    fn soft_fold_retry_for(
        &self,
        scope: Option<&str>,
        model: &leveler_model::ModelRef,
    ) -> leveler_agent::coding::SharedSoftFoldRetry {
        let Some(scope) = scope else {
            return std::sync::Arc::new(std::sync::Mutex::new(None));
        };
        // A retry point is only meaningful for the same route and the same
        // context policy; a config change starts a fresh entry.
        let model_key = format!("{}@{}", model, self.config_snapshot().version);
        let mut map = self
            .soft_fold_retries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((key, slot)) = map.get(scope)
            && *key == model_key
        {
            return slot.clone();
        }
        let slot: leveler_agent::coding::SharedSoftFoldRetry =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        map.insert(scope.to_string(), (model_key, slot.clone()));
        slot
    }

    /// The session's process-lived file observations. A session-less execution
    /// gets a private tracker because no later turn can share it.
    fn file_state_for(&self, scope: Option<&str>) -> std::sync::Arc<FileStateTracker> {
        const MAX_TRACKED_SESSIONS: usize = 256;
        let Some(scope) = scope else {
            return std::sync::Arc::new(FileStateTracker::default());
        };
        let tick = self
            .file_state_clock
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut map = self
            .file_states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((last_used, tracker)) = map.get_mut(scope) {
            *last_used = tick;
            return tracker.clone();
        }
        if map.len() >= MAX_TRACKED_SESSIONS
            && let Some(oldest) = map
                .iter()
                .min_by_key(|(_, (last_used, _))| *last_used)
                .map(|(key, _)| key.clone())
        {
            // Eviction is fail-closed: a later turn of that session sees a
            // fresh tracker and must re-read before overwriting.
            map.remove(&oldest);
        }
        let tracker = std::sync::Arc::new(FileStateTracker::default());
        map.insert(scope.to_string(), (tick, tracker.clone()));
        tracker
    }

    fn permission_profile_for(
        &self,
        scope: Option<&str>,
        contract: leveler_execution::PermissionContract,
        mode: PermissionProfile,
    ) -> leveler_execution::SharedPermissionProfile {
        let Some(scope) = scope else {
            // No session identity (eval, one-shot CLI): nobody can change the
            // profile mid-run, so a private cell is the whole truth.
            return leveler_execution::SharedPermissionProfile::new_with_contract(contract, mode);
        };
        let mut map = self
            .permission_profiles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.entry(scope.to_string())
            .or_insert_with(|| {
                leveler_execution::SharedPermissionProfile::new_with_contract(contract, mode)
            })
            .clone()
    }

    /// The contract persisted for a session. An absent/unreadable row is the
    /// legacy contract: a caller that cannot establish V2 must not get it.
    async fn session_permission_contract(
        &self,
        scope: Option<&str>,
    ) -> leveler_execution::PermissionContract {
        let Some(scope) = scope else {
            return leveler_execution::PermissionContract::V1;
        };
        let Ok(db) = self.open_database().await else {
            return leveler_execution::PermissionContract::V1;
        };
        let snapshot = leveler_storage::SessionRepository::new(&db)
            .settings_snapshot(&leveler_core::SessionId::new(scope))
            .await
            .ok()
            .flatten();
        match snapshot.map(|settings| settings.permission_contract) {
            Some(2) => leveler_execution::PermissionContract::V2,
            _ => leveler_execution::PermissionContract::V1,
        }
    }

    /// Apply a permission change to a session's RUNNING execution.
    ///
    /// Returns whether a live cell existed — false simply means no turn of
    /// that session has built one yet, and the next turn will start from the
    /// persisted value.
    pub fn set_live_permission_profile(&self, scope: &str, mode: PermissionProfile) -> bool {
        let map = self
            .permission_profiles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let live = match map.get(scope) {
            Some(profile) => {
                profile.set(mode);
                true
            }
            None => false,
        };
        drop(map);
        if let Some(session) = self.definition_trust_session(scope) {
            session.set_full_adoption(mode == PermissionProfile::FullAccess);
        }
        live
    }

    /// Apply a tier change AND a contract adoption as one live fact.
    ///
    /// Used by the explicit V2 adoption path. `set_live_permission_profile`
    /// remains the tier-only operation: it deliberately preserves the stored
    /// contract.
    pub fn set_live_permission_state(
        &self,
        scope: &str,
        contract: leveler_execution::PermissionContract,
        mode: PermissionProfile,
    ) -> bool {
        let map = self
            .permission_profiles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let live = match map.get(scope) {
            Some(profile) => {
                profile.set_state(leveler_execution::PermissionState::new(contract, mode));
                true
            }
            None => false,
        };
        drop(map);
        if let Some(session) = self.definition_trust_session(scope) {
            session.set_full_adoption(mode == PermissionProfile::FullAccess);
        }
        live
    }

    /// Capture the definition baseline for a session this process just
    /// created. Called before any model call, so nothing the agent can write
    /// afterwards equals its baseline entry.
    pub(crate) async fn register_created_definition_session(
        &self,
        session_id: &str,
        mode: PermissionProfile,
    ) {
        let root = self
            .layout
            .primary_workspace()
            .map(|root| root.to_path_buf());
        // Discovery hashes every candidate skill package, so it belongs off the
        // async runtime thread.
        let baseline = match root {
            Some(root) => tokio::task::spawn_blocking(move || {
                leveler_definition_trust::SessionDefinitionBaseline::capture(&root)
            })
            .await
            .unwrap_or_default(),
            None => Default::default(),
        };
        let session = leveler_definition_trust::SessionDefinitionTrust::created(
            baseline,
            leveler_definition_trust::BaselineProvenance::CreatedThisProcess,
            mode == PermissionProfile::FullAccess,
        )
        .shared();
        tracing::info!(
            event = "definition_trust_baseline",
            session = %session_id,
            full_adoption = mode == PermissionProfile::FullAccess,
            entries = session.baseline_entries(),
        );
        self.definition_trust_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session_id.to_string(), session);
    }

    /// Mark a session whose earlier process may already have run an agent.
    /// FullAccess has no trustworthy baseline here, so nothing is auto-adopted.
    pub(crate) fn register_resumed_definition_session(&self, session_id: &str) {
        self.definition_trust_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(session_id.to_string())
            .or_insert_with(|| {
                leveler_definition_trust::SessionDefinitionTrust::created(
                    leveler_definition_trust::SessionDefinitionBaseline::default(),
                    leveler_definition_trust::BaselineProvenance::Resumed,
                    false,
                )
                .shared()
            });
    }

    pub(crate) fn definition_trust_session(
        &self,
        scope: &str,
    ) -> Option<Arc<leveler_definition_trust::SessionDefinitionTrust>> {
        self.definition_trust_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(scope)
            .cloned()
    }

    /// Drop one session's in-memory allowances and baseline. Called only when
    /// the session row itself is deleted, so a recreated id cannot inherit
    /// decisions made for the old conversation.
    pub(crate) fn forget_definition_trust_session(&self, scope: &str) {
        self.definition_trust_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(scope);
    }

    /// Drop the file observations of a deleted session so a long-lived
    /// runtime does not retain a tracker for every session it ever served.
    pub(crate) fn forget_file_state_session(&self, scope: &str) {
        self.file_states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(scope);
    }

    /// The session trust state every view of this session must share.
    ///
    /// A session this process never registered has unknown provenance; it is
    /// created empty so a later `/trust` approval can still be recorded for
    /// the rest of the session, but Full access cannot adopt anything.
    pub(crate) fn definition_trust_for_session(
        &self,
        scope: &str,
        mode: PermissionProfile,
    ) -> Arc<leveler_definition_trust::SessionDefinitionTrust> {
        let session = {
            let mut map = self
                .definition_trust_sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.entry(scope.to_string())
                .or_insert_with(|| {
                    leveler_definition_trust::SessionDefinitionTrust::unknown().shared()
                })
                .clone()
        };
        session.set_full_adoption(mode == PermissionProfile::FullAccess);
        session
    }

    /// The profile a session's execution is authorizing under right now.
    /// `None` when that session has never run a turn in this process.
    pub fn live_permission_profile(&self, scope: &str) -> Option<PermissionProfile> {
        self.permission_profiles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(scope)
            .map(leveler_execution::SharedPermissionProfile::get)
    }

    /// The shared background-task registry (R004 F7 shutdown reaping).
    pub fn background_tasks(&self) -> &Arc<leveler_execution::BackgroundTaskRegistry> {
        &self.background_tasks
    }

    /// The daemon-owned browser (shutdown teardown).
    pub fn browser(&self) -> &Arc<leveler_browser::Browser> {
        &self.browser
    }

    /// The shared browser capability projection for diagnostics/API surfaces.
    /// Uses the current configuration generation and the same Browser facts
    /// that turn composition reads; never a second availability rule.
    pub async fn browser_capability_fact(&self) -> leveler_browser::BrowserCapabilityFact {
        let config = self.config.snapshot().loaded.browser.clone();
        self.browser.set_configuration(config);
        self.sync_browser_host_config();
        self.browser.capability_fact().await
    }

    /// Load all config bundles from the layout's config directory.
    ///
    /// Prefer [`Self::config_snapshot`] in a long-lived process: this reads the
    /// files and is the primitive the config manager owns, not a cache.
    pub fn load_config(layout: &Layout) -> Result<LoadedConfig, AppError> {
        load_config(layout)
    }

    /// Assemble the application using the validated home's own `config.toml`
    /// as the global config source (Server Mode). Keeps config resolution
    /// aligned with the explicit home instead of the ambient process home.
    pub fn assemble_for_home(layout: Layout) -> Result<Self, AppError> {
        let config_file = layout.home().config_file();
        Self::assemble_inner(layout, Some(config_file))
    }

    /// Assemble the application: load config and build the registry.
    ///
    /// Missing API keys do not fail assembly — the provider is registered with
    /// no key so `doctor` can report the gap and probes fail with a clear auth
    /// error, rather than blocking every command.
    pub fn assemble(layout: Layout) -> Result<Self, AppError> {
        Self::assemble_inner(layout, None)
    }

    fn assemble_inner(
        layout: Layout,
        global_config_file: Option<std::path::PathBuf>,
    ) -> Result<Self, AppError> {
        let environment = Arc::new(leveler_core::EnvSnapshot::new(
            std::env::vars_os(),
            std::env::current_dir().map_err(|source| AppError::Io {
                path: "process environment cwd".into(),
                source,
            })?,
            std::env::temp_dir(),
        ));
        let _ = leveler_core::install_environment((*environment).clone());

        // A Windows run killed with a write root still lowered leaves that
        // directory at Low integrity, and no destructor is left to put it
        // back. Repair it here, at the first point the environment is known,
        // rather than waiting for the same repository to be opened again.
        //
        // A failure does not fail assembly, for the same reason a missing API
        // key does not: it would block every command over something only
        // confined execution depends on. `lease_write_roots` retries this and
        // refuses the command outright if it still cannot be done, so nothing
        // runs confined over label state we could not put straight.
        if let Err(error) = leveler_execution::recover_stale_write_roots(&environment) {
            tracing::warn!(
                %error,
                "could not restore write-root integrity labels left by an earlier run; \
                 confined execution will refuse until this is resolved"
            );
        }

        let config = match global_config_file {
            Some(path) => ConfigManager::load_with_global_file(layout.clone(), &path)?,
            None => ConfigManager::load(layout.clone())?,
        };
        let snapshot = config.snapshot();

        // Project config + env (composition root may read env — AGENTS.md).
        let background_tasks =
            leveler_execution::BackgroundTaskRegistry::with_environment(environment.clone())
                .with_stable_task_ids();
        let background_tasks = Arc::new(match layout.primary_workspace() {
            Some(_) => background_tasks.with_execution_host(execution_host_config(&layout)?),
            None => background_tasks,
        });
        // Lazy: this holds only paths and the configured product until the
        // first navigate actually starts a browser. Hosted mode gives every
        // Agent browser scope its own temporary profile and supports
        // user-configured persistent environments behind a profile lock.
        let home = layout.home().clone();
        let browser_profiles_doc = browser_profiles::load_document(&home).unwrap_or_else(|error| {
            tracing::warn!(%error, "browser profiles configuration could not be loaded; using temporary environments only");
            browser_profiles::ProfilesDocument::default()
        });
        let browser_host = browser_profiles::build_host_config(
            &home,
            &browser_profiles_doc,
            browser_profiles::ephemeral_root_for_layout(&layout),
            layout.browser_profile_dir(),
        )
        .config;
        let browser = Arc::new(leveler_browser::Browser::new_with_host_config(
            (*environment).clone(),
            snapshot.loaded.browser.clone(),
            browser_host,
        ));
        {
            let observer_home = home.clone();
            browser.set_version_observer(Arc::new(move |env_id, version| {
                browser_profiles::record_browser_version(&observer_home, env_id, version);
            }));
        }
        let computer = leveler_cua::ComputerUse::for_current_user();
        #[cfg(target_os = "macos")]
        let computer = match companion_executable() {
            Ok(Some(path)) => computer.with_host_executable(path),
            Ok(None) => computer,
            Err(error) => {
                tracing::warn!(%error, "Leveler Companion is unavailable");
                computer
            }
        };
        let computer = Arc::new(computer);
        let native = Arc::new(leveler_native::NativeActions::new());
        let has_workspace = layout.primary_workspace().is_some();
        let memory = memory::MemoryRuntime::new(&layout, config.clone());
        let mindspace =
            mindspace::MindSpaceRuntime::new(&layout, config.clone(), memory.detached_clone());
        memory.attach_mindspace(mindspace.clone());
        Ok(Self {
            runtime: leveler_engine::RuntimeBuilder::new(&layout.state_dir),
            layout,
            config,
            mcp_tools: Arc::new(McpToolSource::new((*environment).clone(), has_workspace)),
            database: Arc::new(tokio::sync::Mutex::new(None)),

            execution_overrides: None,
            // One product default for a new Coding Session: Chat. Callers
            // that resolved an explicit axis (`--collaboration`, the transport
            // request) override it via `with_collaboration` or the create path.
            collaboration: CollaborationMode::default(),
            plaintext_seed_ack: false,
            model_step_ceiling: None,
            environment,
            background_tasks,
            browser,
            computer,
            native,
            schedule: tokio::sync::Mutex::new(None),
            session_wakeup_notify: Arc::new(tokio::sync::Notify::new()),
            bot_work_notify: Arc::new(tokio::sync::Notify::new()),
            in_flight_commands: Default::default(),
            review_live: Default::default(),
            memory,
            mindspace,
            bot_store: std::sync::OnceLock::new(),
            bot_work_host: std::sync::Mutex::new(None),
            secret_vault: std::sync::Arc::new(leveler_execution::secret_vault::SecretVault::new()),
            plaintext_disclosures: std::sync::Arc::new(
                plaintext_disclosure::PlaintextDisclosures::new(),
            ),
            default_model_notice: std::sync::Mutex::new(None),
            context_usage_anchors: std::sync::Mutex::new(std::collections::HashMap::new()),
            soft_fold_retries: std::sync::Mutex::new(std::collections::HashMap::new()),
            file_states: std::sync::Mutex::new(std::collections::HashMap::new()),
            file_state_clock: std::sync::atomic::AtomicU64::new(0),
            startup_recovery: std::sync::Arc::new(startup_recovery::StartupRecovery::new()),
            permission_profiles: std::sync::Mutex::new(std::collections::HashMap::new()),
            definition_trust_sessions: std::sync::Mutex::new(std::collections::HashMap::new()),
            capability_activations: std::sync::Mutex::new(std::collections::HashMap::new()),
        })
    }

    /// The runtime's credential custody.
    pub fn secret_vault(&self) -> &std::sync::Arc<leveler_execution::secret_vault::SecretVault> {
        &self.secret_vault
    }

    /// Per-input plaintext decisions recorded by the admission path.
    pub(crate) fn plaintext_disclosures(
        &self,
    ) -> &std::sync::Arc<plaintext_disclosure::PlaintextDisclosures> {
        &self.plaintext_disclosures
    }

    pub fn session_wakeup_notify(&self) -> Arc<tokio::sync::Notify> {
        self.session_wakeup_notify.clone()
    }

    pub(crate) fn bot_work_notify(&self) -> Arc<tokio::sync::Notify> {
        self.bot_work_notify.clone()
    }

    /// The configuration generation in force right now.
    ///
    /// Every turn captures this once and keeps the `Arc` for its whole life;
    /// that is the execution-isolation boundary between a running turn and a
    /// later reload.
    pub fn config_snapshot(&self) -> Arc<ConfigSnapshot> {
        self.config.snapshot()
    }

    /// The effective bundle of the current generation.
    pub fn effective_config(&self) -> Arc<LoadedConfig> {
        Arc::new(self.config.snapshot().loaded.clone())
    }

    /// The provider registry of the current generation. Long-lived consumers
    /// that need a stable generation (a turn) must capture
    /// [`Self::config_snapshot`] instead of calling this per request.
    pub fn registry(&self) -> Arc<ProviderRegistry> {
        self.config.snapshot().registry.clone()
    }

    /// The config manager itself (watcher lifecycle, `/reload`, subscribers).
    pub fn config_manager(&self) -> &Arc<ConfigManager> {
        &self.config
    }

    /// The process-lived MCP connection authority, shared with every turn and
    /// with the `/mcp` / `/doctor` projections.
    pub(crate) fn mcp_source(&self) -> &Arc<McpToolSource> {
        &self.mcp_tools
    }

    /// The runtime's effective settings projection.
    pub(crate) fn settings_snapshot(
        &self,
    ) -> leveler_client_protocol::settings::UiSettingsSnapshot {
        crate::settings_service::snapshot(self)
    }

    /// Re-read the configured sources and publish the result. The caller owns
    /// the user-facing report; this returns the mechanical outcome.
    pub async fn reload_config(&self, origin: ReloadOrigin, force: bool) -> ReloadOutcome {
        let outcome = self.config.reload(origin, force).await;
        let snapshot = self.config.snapshot();
        self.browser
            .set_configuration(snapshot.loaded.browser.clone());
        self.sync_browser_host_config();
        outcome
    }

    /// Re-read the profiles configuration and hot-sync environment metadata
    /// into the browser capability. Live instances are preserved.
    fn sync_browser_host_config(&self) {
        let home = self.layout.home();
        match browser_profiles::load_document(home) {
            Ok(document) => {
                let built = browser_profiles::build_host_config(
                    home,
                    &document,
                    browser_profiles::ephemeral_root_for_layout(&self.layout),
                    self.layout.browser_profile_dir(),
                );
                self.browser.set_host_config(built.config);
            }
            Err(error) => {
                tracing::warn!(%error, "browser profiles configuration could not be reloaded; keeping the previous environment set");
            }
        }
    }

    /// Start watching the configuration sources for this process.
    pub fn start_config_watcher(&self) {
        ConfigManager::start_watcher(&self.config);
    }

    /// Schedule first-use capability discovery for `model` without blocking the
    /// caller.
    ///
    /// Debounced: rapid model selections only run the latest one. Only a
    /// provider from the user's global configuration or a built-in official
    /// provider is discovered; a repository-bundle developer provider keeps its
    /// declared profile. The attempt is deduplicated by the cache TTL and a
    /// persistent failure backoff, so repeated selections or restarts cannot
    /// stampede the endpoint. Success goes through the cache watcher/reload
    /// path (a new ConfigSnapshot for the next request); an in-flight request
    /// keeps its captured snapshot.
    pub fn schedule_capability_discovery_for_model(&self, model: &ModelRef) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static EPOCH: AtomicU64 = AtomicU64::new(0);
        let epoch = EPOCH.fetch_add(1, Ordering::SeqCst) + 1;
        let config = self.config_manager().clone();
        let home_root = self.layout.home().root().to_path_buf();
        let model = model.clone();
        tokio::spawn(async move {
            // Batch rapid selection changes before touching the network.
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            if EPOCH.load(Ordering::SeqCst) != epoch {
                return;
            }
            let snapshot = config.snapshot();
            let Some(provider) = snapshot
                .loaded
                .providers
                .iter()
                .find(|provider| provider.id == model.provider)
                .cloned()
            else {
                return;
            };
            let discoverable = snapshot
                .loaded
                .global_provider_ids
                .iter()
                .any(|id| id == &provider.id)
                || leveler_model_catalog::builtin_provider(&provider.id).is_some();
            if !discoverable {
                return;
            }
            let Some(profile) = snapshot
                .loaded
                .models
                .iter()
                .find(|entry| {
                    entry.profile.provider == model.provider && entry.profile.id == model.model
                })
                .map(|entry| entry.profile.clone())
            else {
                return;
            };
            let cache_file = leveler_provider::cache_path(&home_root);
            let key = leveler_provider::resolve_api_key(&provider).ok().flatten();
            let route = leveler_provider::provider_route_key_for(&provider, key.as_deref());
            let now = leveler_provider::capability_cache::unix_now();
            let cache = leveler_provider::CapabilityCache::load_at(&cache_file);
            let identity = leveler_provider::CacheIdentity::for_provider(
                &provider,
                &profile.model_id,
                key.as_deref(),
            );
            if cache.lookup_fresh(&identity, now).is_some() {
                return;
            }
            if cache.provider_refreshed_within(
                &route,
                now,
                leveler_provider::capability_cache::DEFAULT_TTL_SECONDS,
            ) || cache.provider_backoff_seconds(&route, now).is_some()
            {
                return;
            }
            if let Ok(Ok(leveler_provider::RefreshOutcome::Refreshed { .. })) =
                tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    leveler_provider::refresh_provider_capabilities(
                        &provider,
                        key.as_deref(),
                        &cache_file,
                        false,
                    ),
                )
                .await
            {
                let _ = config
                    .reload(config_manager::ReloadOrigin::Watch, true)
                    .await;
            }
        });
    }

    /// Refresh stale model-capability cache entries in the background.
    ///
    /// One pass at startup, then hourly: a provider is only fetched when its
    /// route has no refresh within the cache TTL, so this never becomes a
    /// per-request or per-turn call and cannot stampede the endpoint. A
    /// successful refresh triggers the same reload path a config edit uses, so
    /// the next request uses the updated profile while in-flight turns keep
    /// their captured snapshot. Failures are silent (last good cache stays).
    pub fn spawn_capability_refresh(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let Some(app) = weak.upgrade() else {
                    break;
                };
                let cache_file = leveler_provider::cache_path(app.layout.home().root());
                let now = leveler_provider::capability_cache::unix_now();
                let cache = leveler_provider::CapabilityCache::load_at(&cache_file);
                let mut refreshed = false;
                for provider in &app.config_snapshot().loaded.providers {
                    let key = leveler_provider::resolve_api_key(provider).ok().flatten();
                    let route = leveler_provider::provider_route_key_for(provider, key.as_deref());
                    // Only an existing cache entry that has expired is
                    // refreshed in the background. A provider that was never
                    // discovered stays on its preset until login, a provider
                    // save, a model-list request or a manual refresh.
                    if !cache.provider_cache_stale(
                        &route,
                        now,
                        leveler_provider::capability_cache::DEFAULT_TTL_SECONDS,
                    ) {
                        continue;
                    }
                    if let Ok(Ok(leveler_provider::RefreshOutcome::Refreshed { .. })) =
                        tokio::time::timeout(
                            std::time::Duration::from_secs(10),
                            leveler_provider::refresh_provider_capabilities(
                                provider,
                                key.as_deref(),
                                &cache_file,
                                false,
                            ),
                        )
                        .await
                    {
                        refreshed = true;
                    }
                }
                if refreshed {
                    let _ = app
                        .reload_config(config_manager::ReloadOrigin::Watch, true)
                        .await;
                }
                drop(app);
                tokio::time::sleep(std::time::Duration::from_secs(60 * 60)).await;
            }
        });
    }

    /// The explicitly configured default model in the CURRENT generation, when
    /// this environment can resolve it. `None` means no configured default;
    /// callers must keep the model they already have.
    pub fn configured_default_model(&self) -> Option<ModelRef> {
        self.config.configured_default_model()
    }

    /// This runtime's durable identity: read from the state directory, minted
    /// and persisted on first use, stable across process restarts. Fails on a
    /// corrupt identity file rather than silently minting a new identity.
    pub fn runtime_id(&self) -> Result<leveler_core::RuntimeId, AppError> {
        Ok(self.runtime.identity()?)
    }

    /// The scheduled-automation manager for this process, opened on first use.
    ///
    /// The manager is a client of the user-global schedule database, not a
    /// scheduler: every run is still claimed and executed by the existing
    /// dispatcher (`leveler schedule dispatch` / the OS wakeup). The resolved
    /// config directory travels with an OS registration because the job does
    /// not inherit this process's environment.
    pub async fn schedule_manager(
        &self,
    ) -> Result<Arc<leveler_schedule::ScheduleManager>, AppError> {
        let mut slot = self.schedule.lock().await;
        if let Some(manager) = slot.as_ref() {
            return Ok(manager.clone());
        }
        // Auto-register the OS wakeup only for the user's real home
        // (`$HOME/.leveler`). Tests and alternate homes (`--home /tmp/...` or
        // a custom `LEVELER_HOME`) must never write a launchd job or a Task
        // Scheduler record; an explicit `leveler schedule enable` still does.
        let user_default_home = self
            .environment
            .var_os("HOME")
            .or_else(|| self.environment.var_os("USERPROFILE"))
            .filter(|home| !home.is_empty())
            .map(|home| std::path::PathBuf::from(home).join(".leveler"));
        let default_home = user_default_home.is_some_and(|root| {
            let current = self.layout.home().root();
            root == current
                || std::fs::canonicalize(&root)
                    .ok()
                    .zip(std::fs::canonicalize(current).ok())
                    .is_some_and(|(left, right)| left == right)
        });
        let manager = Arc::new(
            leveler_schedule::ScheduleManager::open(
                self.layout.home(),
                Some(self.layout.config_dir.clone()),
            )
            .await?
            .with_auto_wakeup(default_home),
        );
        *slot = Some(manager.clone());
        Ok(manager)
    }

    /// The configuration generation loaded by this application (and any later
    /// reload).
    pub fn config_fingerprint(&self) -> String {
        self.config.snapshot().fingerprint.clone()
    }

    /// The effective-configuration version in force.
    pub fn config_version(&self) -> u64 {
        self.config.snapshot().version
    }

    /// This process's boot id, starting the boot on first use. Concurrent
    /// first callers get the same boot: there is one per application.
    pub fn boot_id(&self) -> Result<leveler_core::BootId, AppError> {
        self.runtime
            .process_boot_id()
            .map_err(|source| AppError::Io {
                path: self.layout.state_dir.join("boots").display().to_string(),
                source,
            })
    }

    /// The boot, if it has started. Reading it never starts one.
    pub(crate) fn started_boot_id(&self) -> Option<leveler_core::BootId> {
        self.runtime.started_boot_id()
    }

    pub(crate) fn in_flight_commands(&self) -> interactive::InFlightCommands {
        self.in_flight_commands.clone()
    }

    /// Compose the domain-neutral lifecycle engine over this application's
    /// single durable store, executing as this process's boot.
    pub fn task_engine(
        &self,
        db: &leveler_storage::Database,
    ) -> Result<leveler_engine::TaskEngine, AppError> {
        Ok(self.runtime.bind(db, self.boot_id()?)?.into())
    }

    /// Set collaboration mode for subsequent session creates.
    pub fn with_collaboration(mut self, mode: CollaborationMode) -> Self {
        self.collaboration = mode;
        self
    }

    /// The headless CLI's explicit `--allow-plaintext-secrets` choice. It
    /// applies to exactly this process's one task text; the durable stores
    /// still receive the sanitized projection.
    pub fn with_plaintext_seed_ack(mut self, ack: bool) -> Self {
        self.plaintext_seed_ack = ack;
        self
    }

    /// Model-step safety ceiling for this application's top-level runs, from
    /// the CLI's `--max-model-steps` (alias `--max-rounds`): absent means the
    /// default ([`DEFAULT_MODEL_STEP_CEILING`]), `0` means no ceiling, `n`
    /// means `n` model steps.
    ///
    /// A ceiling, not a task budget: reaching it stops a runaway model↔tool
    /// loop and reports `TurnLimitReached`. Nothing about a task's remaining
    /// work is decided by a model-step count.
    pub fn with_model_step_ceiling(mut self, max_model_steps: Option<u32>) -> Self {
        self.model_step_ceiling = model_step_ceiling_from_flag(max_model_steps);
        self
    }

    pub fn collaboration(&self) -> CollaborationMode {
        self.collaboration
    }

    /// Override the resolved execution policy for every execution path — the
    /// `leveler eval ablate` seam. Use on a freshly assembled Application so
    /// control and ablated runs differ in exactly the flipped knob.
    pub fn with_execution_overrides(
        mut self,
        overrides: leveler_agent::coding::ExecutionOverrides,
    ) -> Self {
        self.execution_overrides = Some(overrides);
        self
    }

    /// Standalone memory commands may be the first to open the usage ledger,
    /// before a chat has initialized the private session directory.
    fn prepare_session_state_dir(path: &std::path::Path) -> Result<(), AppError> {
        std::fs::create_dir_all(path)
            .and_then(|()| leveler_core::private_fs::restrict_dir(path))
            .map_err(|source| AppError::Io {
                path: path.display().to_string(),
                source,
            })
    }

    /// Open (creating dirs as needed) the session database. The pool is
    /// created once and shared — concurrent pools on one SQLite file contend
    /// for the write lock (`database is locked`).
    pub async fn open_database(&self) -> Result<Database, AppError> {
        let wait_started = std::time::Instant::now();
        let mut guard = self.database.lock().await;
        let lock_wait_ms = wait_started.elapsed().as_millis() as u64;
        if let Some(db) = guard.as_ref() {
            if lock_wait_ms >= 200 {
                tracing::info!(lock_wait_ms, cached = true, "session database lock wait");
            }
            return Ok(db.clone());
        }
        Self::prepare_session_state_dir(&self.layout.state_dir)?;
        let connect_started = std::time::Instant::now();
        let db = Database::connect(&self.layout.database_path()).await?;
        tracing::info!(
            lock_wait_ms,
            connect_ms = connect_started.elapsed().as_millis() as u64,
            cached = false,
            "opened session database"
        );
        *guard = Some(db.clone());
        Ok(db)
    }

    /// The generic automatic post-turn behavior policy a session was created
    /// with. Absent rows read as enabled so ordinary sessions keep existing
    /// assists and memory capture.
    pub(crate) async fn session_automatic_behavior(
        &self,
        session_id: &leveler_core::SessionId,
    ) -> Result<leveler_storage::SessionAutomaticBehavior, AppError> {
        let db = self.open_database().await?;
        Ok(SessionRepository::new(&db)
            .automatic_behavior(session_id)
            .await?)
    }

    /// Reclaim old text artifacts after checking the source's durable records.
    /// The grace window also protects new references made during this scan.
    pub async fn sweep_tool_artifacts(&self) {
        let store = crate::tool_output::artifact_store(self);
        if !store.root().is_dir() {
            return;
        }
        let result = async {
            let now = std::time::SystemTime::now();
            let grace = std::time::Duration::from_secs(24 * 60 * 60);
            let candidate_store = store.clone();
            let expired = tokio::task::spawn_blocking(move || {
                candidate_store.has_expired_entries(now, grace)
            })
            .await??;
            if !expired {
                return Ok::<u64, anyhow::Error>(0);
            }
            let db = self.open_database().await?;
            let hashes = leveler_storage::MessageRepository::new(&db)
                .artifact_reference_hashes()
                .await?;
            let removed =
                tokio::task::spawn_blocking(move || store.sweep_unreferenced(&hashes, now, grace))
                    .await??;
            Ok::<u64, anyhow::Error>(removed)
        }
        .await;
        match result {
            Ok(removed) if removed > 0 => {
                tracing::info!(removed, "reclaimed unreferenced tool output")
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "tool output cleanup did not complete"),
        }
    }

    /// Remove media objects no durable payload references.
    ///
    /// Runs at a daemon startup boundary: the daemon owns the workspace and no
    /// turn can import an object concurrently. Any uncertainty — a failed
    /// query, an unreadable payload, a failed store walk — skips the sweep
    /// instead of treating a live object as an orphan. Failures are logged and
    /// retried at the next startup; they never fail the runtime.
    pub async fn sweep_media_store(&self) {
        let root = self.layout.state_dir.join("media");
        if !root.is_dir() {
            return;
        }
        let db = match self.open_database().await {
            Ok(db) => db,
            Err(error) => {
                tracing::warn!(%error, "media sweep skipped: session database unavailable");
                return;
            }
        };
        let mut references = match media_gc::scan(&db, std::time::Duration::from_secs(5)).await {
            Ok(references) => references,
            Err(error) => {
                tracing::warn!(%error, "media sweep skipped: incomplete reference scan");
                return;
            }
        };
        let policy = media_gc::sweep_policy();
        let staged = leveler_storage::SessionMediaRepository::new(&db);
        // A staged draft is live only inside the same grace window the store
        // already gives an unreferenced object. Past it, an unsubmitted import
        // is stale and must not pin bytes forever.
        let Ok(grace) = chrono::TimeDelta::from_std(policy.min_age) else {
            tracing::warn!("media sweep skipped: the grace window is out of range");
            return;
        };
        let cutoff = leveler_core::now() - grace;
        if let Err(error) = staged.prune_drafts_older_than(cutoff).await {
            tracing::warn!(%error, "media sweep skipped: staged-attachment pruning failed");
            return;
        }
        let staged_hashes = match staged.all_hashes().await {
            Ok(hashes) => hashes,
            Err(error) => {
                tracing::warn!(%error, "media sweep skipped: staged-attachment query failed");
                return;
            }
        };
        references.hashes.extend(staged_hashes);
        let result =
            tokio::task::spawn_blocking(move || media_gc::sweep(root, &references, policy)).await;
        match result {
            Ok(Ok(report)) => {
                if report.over_budget {
                    tracing::warn!(
                        live_bytes = report.live_bytes,
                        remaining_bytes = report.remaining_bytes,
                        removed_objects = report.removed_objects,
                        removed_bytes = report.removed_bytes,
                        unknown_files = report.unknown_files,
                        failures = report.failures.len(),
                        "media store is over its soft budget; reachable objects were kept"
                    );
                } else {
                    tracing::info!(
                        live_bytes = report.live_bytes,
                        remaining_bytes = report.remaining_bytes,
                        removed_objects = report.removed_objects,
                        removed_bytes = report.removed_bytes,
                        unknown_files = report.unknown_files,
                        failures = report.failures.len(),
                        "media sweep completed"
                    );
                }
                for failure in &report.failures {
                    tracing::warn!(%failure, "media sweep left an object for the next run");
                }
            }
            Ok(Err(error)) => tracing::warn!(%error, "media sweep skipped"),
            Err(error) => tracing::warn!(%error, "media sweep task failed"),
        }
    }

    /// Bind this boot to the background registry without touching the host.
    ///
    /// A hosted goal task is attributed to the boot that admitted it, and a
    /// replacement boot can then prove the previous generation gone instead of
    /// silently adopting its live process as its own. Binding is local and
    /// cheap; it belongs before clients are served, while host reconciliation
    /// does not.
    pub fn bind_runtime_boot(&self) -> Result<(), AppError> {
        let boot = self.runtime.boot(self.boot_id()?);
        self.background_tasks
            .bind_runtime_boot(boot.id, boot.liveness);
        Ok(())
    }

    /// Recover hosted process settlements at an explicit runtime startup
    /// boundary. Merely reading the session database never performs this work.
    ///
    /// Prefer [`Self::spawn_execution_services_recovery`] on a path a client is
    /// waiting on, and [`Self::bind_runtime_boot`] first: this await includes
    /// calls to a process that another workload can leave busy.
    pub async fn reconcile_execution_services(
        &self,
    ) -> Result<Option<leveler_execution::HostRecovery>, AppError> {
        self.bind_runtime_boot()?;
        // A crash between the atomic exchange and its cleanup leaves a
        // durable replace record. Resolve those before any tool call can
        // observe or edit the affected file. An unresolved record keeps its
        // journal and must reach clients as a recovery failure: it is a
        // runtime fact, not a log line.
        self.startup_recovery
            .begin(crate::startup_recovery::FILE_TRANSACTIONS);
        let files = leveler_tools::recover_pending_file_transactions(&self.environment);
        if files.recovered > 0 {
            tracing::info!(
                recovered = files.recovered,
                committed = files.committed,
                rolled_back = files.rolled_back,
                "pending file transactions reconciled at startup"
            );
        }
        if files.unresolved > 0 {
            tracing::warn!(
                unresolved = files.unresolved,
                "pending file transactions need an explicit decision"
            );
        }
        for failure in &files.failures {
            tracing::warn!(%failure, "pending file transaction needs attention");
        }
        self.startup_recovery.finish(
            crate::startup_recovery::FILE_TRANSACTIONS,
            if files.failures.is_empty() {
                Ok(())
            } else {
                Err(files.failures.join("; "))
            },
        );
        let result = self.reconcile_hosted_backgrounds().await;
        // A daemon/Desktop runtime reconciles here from `engine_for_session`
        // rather than through `spawn_startup_recovery`. Record what this pass
        // newly settled so the snapshot's structured recovery projection is
        // not silently empty on those clients.
        if let Ok(Some(recovery)) = &result {
            self.startup_recovery
                .begin(crate::startup_recovery::EXECUTION_SERVICES);
            self.startup_recovery.finish_with_recovery(
                crate::startup_recovery::EXECUTION_SERVICES,
                Ok(Some(recovery.clone())),
            );
        }
        result
    }

    async fn reconcile_hosted_backgrounds(
        &self,
    ) -> Result<Option<leveler_execution::HostRecovery>, AppError> {
        let started = std::time::Instant::now();
        let result = self
            .background_tasks
            .reconcile_hosted()
            .await
            .map_err(AppError::ExecutionHost);
        tracing::info!(
            elapsed_ms = started.elapsed().as_millis() as u64,
            ok = result.is_ok(),
            "execution services reconciled at startup"
        );
        result
    }

    /// Reconcile hosted background services without making a client wait.
    ///
    /// The boot must already be bound (or this binds it synchronously before
    /// spawning). The outcome is recorded in [`Self::startup_recovery`] and
    /// logged; a failure never takes the runtime down, because the client can
    /// still read canonical session state and must be told what is unknown.
    pub fn spawn_execution_services_recovery(self: &Arc<Self>) {
        if let Err(error) = self.bind_runtime_boot() {
            self.startup_recovery
                .finish(startup_recovery::EXECUTION_SERVICES, Err(error.to_string()));
            return;
        }
        let app = self.clone();
        self.startup_recovery
            .begin(startup_recovery::EXECUTION_SERVICES);
        tokio::spawn(async move {
            let result = app
                .reconcile_hosted_backgrounds()
                .await
                .map_err(|error| error.to_string());
            app.startup_recovery
                .finish_with_recovery(startup_recovery::EXECUTION_SERVICES, result);
        });
    }

    /// The recovery ledger every session projection reads.
    pub(crate) fn startup_recovery(&self) -> &startup_recovery::StartupRecovery {
        &self.startup_recovery
    }

    /// Wait a bounded grace for recovery to settle before building a snapshot.
    /// A stalled host does not hold the snapshot past the grace; the snapshot
    /// then reports `running` and omits host-only facts.
    pub(crate) async fn wait_startup_recovery(&self) -> startup_recovery::RecoveryReadout {
        self.startup_recovery
            .wait_settled(std::time::Duration::from_millis(500))
            .await
    }

    /// The structured recovery state a client must see on the snapshot.
    pub(crate) fn startup_recovery_wire(
        &self,
    ) -> Option<leveler_client_protocol::UiStartupRecovery> {
        self.startup_recovery.read().to_wire()
    }

    /// Public, read-only view of startup recovery for product hosts (the HTTP
    /// server's `/readyz`). Same structured fact every client snapshot reads.
    pub fn startup_recovery_status(&self) -> Option<leveler_client_protocol::UiStartupRecovery> {
        self.startup_recovery_wire()
    }

    /// Whether a projection or health reading may ask the Execution Host for
    /// live tasks. While recovery is in flight or failed, only durable/local
    /// facts are available.
    pub(crate) fn startup_recovery_permits_host_reads(&self) -> bool {
        self.startup_recovery.read().permits_host_reads()
    }

    /// All configured model references.
    pub fn model_refs(&self) -> Vec<ModelRef> {
        self.config.snapshot().registry.model_refs()
    }

    /// Record a startup fact for the next created session's client. Set by the
    /// composition root right after it resolves the default model; see
    /// [`Self::take_default_model_notice`].
    pub fn set_default_model_notice(&self, notice: String) {
        let mut slot = self
            .default_model_notice
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = Some(notice);
    }

    /// Take the startup fact, so it is reported once rather than on every new
    /// session: the person has been told which model is in force.
    pub fn take_default_model_notice(&self) -> Option<String> {
        self.default_model_notice
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    /// Whether a PERSISTENT default may name `model` in this repository.
    ///
    /// The persisted default is read by the next bare launch, which resolves
    /// the DEFAULT environment: this repository's `<repo>/configs` bundle (or
    /// `LEVELER_CONFIG_DIR`) plus the global config. A model that exists only in
    /// an explicitly overridden bundle (`--config-dir`) would therefore make the
    /// next `leveler` fail to start with `model … is not configured`, so such a
    /// choice stays session-scoped. This is evidence, not policy: it answers
    /// what a bare launch would resolve, and the caller decides.
    pub fn model_is_in_default_environment(&self, model: &ModelRef) -> bool {
        let Some(repo_root) = self.layout.repo_root.clone() else {
            // No workspace: the default environment IS the home-level bundle the
            // running layout already resolved.
            return true;
        };
        let default_layout = leveler_project::Layout::resolve(repo_root, None);
        if default_layout.config_dir == self.layout.config_dir {
            // The running catalog came from the default bundle: whatever it
            // offers, a bare launch in this repository offers too.
            return true;
        }
        match Self::load_config(&default_layout) {
            Ok(config) => config.models.iter().any(|candidate| {
                candidate.profile.provider == model.provider && candidate.profile.id == model.model
            }),
            // The default catalog could not even be read, so nothing can be
            // proven either way. Honor the user's explicit request (a broken
            // config reports its own failure on write) and let the startup
            // fallback rescue a default that turns out to be unusable — a
            // silently skipped persist would report success and lose the write
            // failure the person needs to see.
            Err(_) => true,
        }
    }

    /// A configured model to use when the persisted default does not resolve in
    /// THIS environment.
    ///
    /// Order: the global config's own default when this environment can resolve
    /// it, else the first configured model in stable order — the same last
    /// resort a bare launch uses when no default is set. `None` only when
    /// nothing at all is configured.
    pub fn fallback_default_model(&self) -> Option<ModelRef> {
        let mut configured = self.model_refs();
        configured.sort_by_key(|reference| reference.to_string());
        if let Some(preferred) = self
            .config
            .snapshot()
            .loaded
            .default_model
            .as_deref()
            .and_then(ModelRef::parse)
            && configured.contains(&preferred)
        {
            return Some(preferred);
        }
        configured.into_iter().next()
    }

    pub(crate) fn validate_session_workspace(
        &self,
        repository: Option<&str>,
    ) -> Result<(), AppError> {
        let expected = self
            .layout
            .primary_workspace()
            .map(|root| root.display().to_string());
        if repository != expected.as_deref() {
            return Err(AppError::NotFound(
                "session workspace association does not match this runtime source".into(),
            ));
        }
        Ok(())
    }

    /// The parsed `.leveler/config.yaml` for the repo (defaults if absent).
    pub fn project_config(&self) -> leveler_project::ProjectConfig {
        self.layout
            .primary_workspace()
            .and_then(leveler_project::ProjectConfig::load)
            .unwrap_or_default()
    }

    // The grant and the turn must resolve the same trusted policy. A management
    // client can be attached to another project when reviewing a fixed target.
    fn execution_policy_for(
        &self,
        root: &std::path::Path,
    ) -> (
        leveler_execution::PermissionRuleSet,
        leveler_execution::HookRunner,
    ) {
        let home = leveler_core::LevelerHome::resolve(&self.environment);
        let state_rules = if self.layout.primary_workspace().is_some_and(|local| {
            local == root || dunce::canonicalize(local).is_ok_and(|canonical| canonical == root)
        }) {
            self.layout.permissions_path()
        } else {
            self.layout
                .home()
                .project_state_dir(&leveler_project::layout::encode_repo_path(root))
                .join("permissions.yaml")
        };
        (
            leveler_execution::load_merged_rules(home.root(), &state_rules, root).rules,
            leveler_execution::HookRunner::load(home.root(), root),
        )
    }

    /// Whether an idle assist affordance is switched on.
    pub(crate) fn assist_enabled(&self, kind: crate::prompt_assist::AssistKind) -> bool {
        let snapshot = self.config.snapshot();
        match kind {
            crate::prompt_assist::AssistKind::PromptSuggestion => {
                snapshot.loaded.assist_prompt_suggestions
            }
            crate::prompt_assist::AssistKind::AwaySummary => snapshot.loaded.assist_away_summary,
        }
    }

    pub(crate) fn top_level_limits(&self) -> leveler_agent::StepLimits {
        let mut limits = top_level_limits_from_config(&self.effective_run_limits());
        // The one place a top-level run's model-step safety ceiling is pinned.
        // `None` here means "this application pins no ceiling" (the
        // interactive UI), not "unbounded by accident".
        limits.max_model_steps = self.model_step_ceiling;
        limits
    }

    /// The resource caps in force for a top-level run, without the model-step
    /// safety ceiling. This is what the budget status shows and what the
    /// budget gate admits on; the ceiling is a circuit breaker, not a task
    /// budget.
    pub(crate) fn top_level_resource_limits(&self) -> leveler_agent::StepLimits {
        top_level_limits_from_config(&self.effective_run_limits())
    }

    /// The soft reminder threshold in force, as a percentage of each
    /// configured cap. It is resolved from the same project/global merge the
    /// hard caps use; absent everywhere means the product default. A reminder
    /// never stops a run.
    pub(crate) fn top_level_soft_limit_percent(&self) -> u8 {
        self.effective_run_limits()
            .soft_limit_percent
            .map(|percent| percent.clamp(1, 100))
            .unwrap_or(leveler_client_protocol::DEFAULT_SOFT_LIMIT_PERCENT)
    }

    fn effective_run_limits(&self) -> leveler_project::RunLimitsConfig {
        let project = self.project_config().limits;
        // A project's explicit cap wins; `[limits]` in the global config fills
        // only the dimensions the project left unset. Both absent means no
        // hard budget — progress guards still bound a stalled run.
        let global = crate::global_config::GlobalConfig::load()
            .map(|config| config.limits())
            .unwrap_or_default();
        merge_run_limits(&project, global)
    }

    /// Connect to the configured MCP servers once and cache their tools.
    async fn mcp_tools(
        &self,
        snapshot: &ConfigSnapshot,
        mode: PermissionProfile,
    ) -> Vec<Arc<dyn leveler_tools::tool::Tool>> {
        self.mcp_tools.tools(snapshot, mode).await
    }

    /// Why the external-tool pack has nothing to offer on this turn, if a
    /// configured MCP server could not be reached. Read after `mcp_tools` for
    /// the same turn, so the reason and the (empty) tool set describe the same
    /// attempt.
    async fn mcp_unavailable_reason(&self) -> Option<String> {
        self.mcp_tools.unavailable_reason().await
    }

    /// The one reader tool an imported session gets.
    ///
    /// Bound to the exact source file recorded at import time. The origin row
    /// is the only authority; an ordinary session has no row and therefore no
    /// tool. A source that has since been deleted or replaced is not hidden
    /// here — the tool reports that failure when it is called.
    async fn foreign_session_tool(
        &self,
        session_scope: Option<&str>,
    ) -> Option<Arc<dyn leveler_tools::tool::Tool>> {
        let scope = session_scope?;
        let db = match self.open_database().await {
            Ok(db) => db,
            Err(error) => {
                tracing::warn!(
                    %error,
                    "foreign-session origin could not be read; the history tool is unavailable"
                );
                return None;
            }
        };
        let record = match ForeignSessionOriginRepository::new(&db).get(scope).await {
            Ok(record) => record?,
            Err(error) => {
                tracing::warn!(
                    session = %scope,
                    %error,
                    "foreign-session origin could not be read; the history tool is unavailable"
                );
                return None;
            }
        };
        let Some(tool) = leveler_foreign_session::ForeignTool::parse(&record.tool) else {
            tracing::warn!(
                session = %scope,
                tool = %record.tool,
                "foreign-session origin names an unknown tool"
            );
            return None;
        };
        Some(Arc::new(
            leveler_tools::tools::ForeignSessionHistoryTool::new(
                leveler_foreign_session::ForeignSessionSummary {
                    tool,
                    native_id: record.native_id.clone(),
                    title: record.native_id,
                    cwd: record.source_cwd.map(std::path::PathBuf::from),
                    branch: None,
                    updated_at: record.imported_at,
                    source_path: std::path::PathBuf::from(record.source_path),
                    size_bytes: 0,
                },
            ),
        ))
    }

    /// The process-side memory owner. Manual review reads through it; ordinary
    /// turns continue to receive memory only through the prompt index and the
    /// file-tool policy composed by [`Self::compose_tool_surface`].
    pub(crate) fn memory_runtime(&self) -> &memory::MemoryRuntime {
        &self.memory
    }

    pub(crate) fn set_bot_work_host(&self, host: std::sync::Weak<InProcessRuntimeClient>) {
        *self
            .bot_work_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(host);
    }

    pub(crate) fn bot_work_host_client(&self) -> Option<Arc<InProcessRuntimeClient>> {
        self.bot_work_host
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
    }

    /// Open (once) the persistent Bot store under the resolved home.
    pub(crate) fn bot_store(&self) -> Result<Arc<bot::BotStore>, bot::BotError> {
        let stored = self.bot_store.get_or_init(|| {
            bot::BotStore::open(
                self.layout.home().root(),
                self.host_source_id(),
                // Unbound runs carry a canonical project path. Preserve
                // Some even when a project has disappeared: a missing root
                // must not grant ownership of projectless work.
                self.layout.primary_workspace().map(|path| {
                    dunce::canonicalize(path)
                        .unwrap_or_else(|_| path.to_path_buf())
                        .display()
                        .to_string()
                }),
            )
            .map(Arc::new)
        });
        match stored {
            Ok(store) => Ok(store.clone()),
            Err(error) => Err(error.clone()),
        }
    }

    /// Compose one turn's model-visible tool surface from what this host can
    /// actually do.
    ///
    /// The SINGLE owner of tool-surface composition: the coding engine and the
    /// read-only `/btw` side surface both come through here, so the two cannot
    /// drift into different answers about what tools exist. Harness controls
    /// and MCP tools are attached by the caller that wants them — they steer a
    /// harness or live in another process, so they are not part of the
    /// capability composition.
    #[allow(clippy::too_many_arguments)]
    async fn compose_tool_surface(
        &self,
        snapshot: &ConfigSnapshot,
        model: &ModelRef,
        mode: PermissionProfile,
        sandbox: bool,
        read_only: bool,
        plan_mode: bool,
        session_scope: Option<&str>,
        recall_query: Option<&str>,
        bot_context: Option<&crate::bot::policy::BotRuntimeContext>,
    ) -> Result<
        (
            CapabilityPacks,
            ToolContext,
            leveler_tools::ToolRegistry,
            Vec<String>,
        ),
        AppError,
    > {
        let read_only = read_only
            || bot_context
                .and_then(|bot| bot.worker.as_ref())
                .is_some_and(|worker| worker.read_only);
        // The bound MindSpace Vault (if any) is part of the Bot's authorized
        // reading horizon; like an ordinary Agent, the Bot reads knowledge
        // from the same Space in the same workspace context.
        let mindspace_access = self.mindspace.access_resource();
        // Layer identity/project/Bot memory scopes over the Vault ACL so
        // shared file tools cannot read another project's or Bot's private
        // `06-Memory/` notes even when the Space ACL would allow the file.
        let mindspace_access = if mindspace_access.is_some() {
            let memory_scopes = self
                .mindspace
                .memory_context(session_scope)
                .await
                .recall_scopes();
            mindspace_access.map(|(resource, root)| {
                (
                    crate::mindspace::access::MemoryScopeAccess::resource(resource, memory_scopes),
                    root,
                )
            })
        } else {
            mindspace_access
        };
        let vault_root = mindspace_access.as_ref().and_then(|(_, root)| root.clone());
        let managed = self.managed_execution_workspace(session_scope).await?;
        let managed_workspace = managed.is_some();
        let workspace = match managed {
            Some(workspace) => Some(workspace),
            None => match bot_context {
                Some(bot) => match bot.execution_root.as_deref() {
                    Some(root) => Some(Workspace::new(root)?),
                    // A projectless Bot conversation is a first-class
                    // context: no filesystem root is invented or borrowed.
                    None => None,
                },
                None => self
                    .layout
                    .primary_workspace()
                    .map(Workspace::new)
                    .transpose()?,
            },
        };
        // The ablation seam (`leveler eval ablate`): overrides reach BOTH
        // consumers — the executor factory's resolver and the tool-context
        // limits — so a run differs from control in exactly the flipped knob.
        // Every execution path (direct, orchestrated, bare) funnels through
        // here.
        let max_files =
            leveler_agent::coding::resolve_tool_limits(self.execution_overrides.as_ref());
        let artifact_store = std::sync::Arc::new(leveler_execution::ArtifactStore::new(
            self.layout.state_dir.join("artifacts"),
        ));
        // Reuse the process-lived registry so background servers/watchers
        // survive across turns. A fresh per-engine registry was dropped when the
        // turn's engine went out of scope, and its KillOnDrop killed every
        // background process (and the next turn's registry no longer knew the
        // task id) — the "服务活不过一个回合" bug.
        let capabilities = leveler_tools::Capabilities::in_process(self.environment.clone())
            .with_background_tasks(self.background_tasks.clone())
            .with_artifact_store(artifact_store)
            .with_browser(self.browser.clone())
            .with_computer_use(self.computer.clone())
            .with_native_actions(self.native.clone())
            .with_search_provider(resolve_search_provider(
                snapshot.loaded.web_search.as_ref(),
                self.environment.as_ref(),
            ));
        let tool_context = match workspace {
            Some(workspace) if managed_workspace => {
                ToolContext::with_managed_workspace(workspace, mode, self.environment.clone())
            }
            Some(workspace) => {
                ToolContext::with_environment(workspace, mode, self.environment.clone())
            }
            None => ToolContext::without_workspace_with_environment(mode, self.environment.clone()),
        }
        .with_policy_limits(max_files)
        .with_secret_vault(self.secret_vault.clone())
        .with_sandbox(sandbox)
        // One media store for the whole process: attachments and tool-returned
        // images share the same content-addressed root, so a client resolves
        // either through the same fetch path.
        .with_media_store(std::sync::Arc::new(leveler_media::MediaStore::new(
            self.layout.state_dir.join("media"),
        )))
        .with_deny_env(provider_secret_env_names(
            &snapshot.loaded.providers,
            snapshot.loaded.web_search.as_ref(),
        ))
        .with_read_only(read_only)
        .with_plan_mode(plan_mode);
        // The permission profile this turn authorizes under is the SESSION's
        // live cell, not the value captured here: a user who switches profile
        // while this turn runs must be obeyed by it and by every agent it has
        // already delegated to, at their next authorization decision.
        let session_contract = self.session_permission_contract(session_scope).await;
        let live_profile = self.permission_profile_for(session_scope, session_contract, mode);
        let live_mode = live_profile.get();
        let tool_context = tool_context.with_permission_profile(live_profile);
        let mut tool_context = match session_scope {
            Some(scope) => tool_context
                .with_session_scope(scope)
                // Full adoption follows the LIVE mode, not the caller's
                // possibly stale `mode` argument.
                .with_session_definition_trust(self.definition_trust_for_session(scope, live_mode)),
            None => tool_context,
        };
        if let Some(bot) = bot_context {
            // Instance constraints: the Bot's execution workspace is its
            // structural write root and reading horizon (plus the bound
            // MindSpace Vault). These remain in force under Full or an
            // exact-call approval; capability allowlists no longer exist.
            let execution_root = bot.execution_root.clone();
            if let Some(root) = &execution_root {
                tool_context = tool_context.with_hard_write_root(root.clone());
                let mut read_roots = vec![root.clone()];
                if let Some(vault) = &vault_root {
                    read_roots.push(vault.clone());
                }
                read_roots.sort();
                read_roots.dedup();
                tool_context = tool_context
                    .with_read_confinement(leveler_execution::ReadScope::confined(read_roots));
            } else if let Some(vault) = &vault_root {
                tool_context = tool_context.with_read_confinement(
                    leveler_execution::ReadScope::confined(vec![vault.clone()]),
                );
            }
            if let Some(scope) = session_scope {
                // Bot authority lives in the shared store and can be narrowed
                // from another Host while this turn runs. Re-check it at every
                // tool admission and before each policy resolution; the gate
                // only narrows authority already granted to this turn.
                let automation = match &bot.automation_run {
                    Some(run) => {
                        let host = self
                            .bot_work_host_client()
                            .ok_or_else(|| AppError::Bot("automation host unavailable".into()))?;
                        Some((Arc::downgrade(&host), run.clone()))
                    }
                    None => None,
                };
                let gate = crate::bot::access::BotAdmissionGate::new(
                    self.bot_store()
                        .map_err(|error| AppError::Bot(error.to_string()))?,
                    bot.record.id.clone(),
                    leveler_core::SessionId::new(scope.to_owned()),
                    tool_context.policy.permission_profile().clone(),
                    automation,
                );
                tool_context = tool_context.with_admission_gate(std::sync::Arc::new(gate));
            }
        }
        // MSM: MindSpace Vault Markdown is the only long-term memory and
        // knowledge authority. The stable core memory block and the unified
        // recall brief both come from MindSpace; the Vault is write-protected
        // for model file tools. Ordinary Agents and Bots share this path; a
        // Bot keeps its workspace and Vault file boundary through the same
        // access policy. When MindSpace is disabled there is no hidden memory
        // fallback store and no memory context is injected.
        let mindspace_enabled = self.mindspace.enabled();
        let memory_indexes = self.memory.prompt_index(session_scope).await;
        let mut tool_context = tool_context;
        let mut core_notes = Default::default();
        if let Some(indexes) = memory_indexes {
            core_notes = indexes.complete;
            tool_context = tool_context.with_memory_index(indexes.stable);
            if let Some(pending) = indexes.pending {
                tool_context = tool_context.with_memory_pending(pending);
            }
        }
        if let Some((resource, _)) = mindspace_access {
            // Commands cannot enforce a per-note ACL. Access to the managed
            // roots is available through authorized tools only.
            if bot_context.is_some() {
                let [vault, state] = resource.0.scope_roots();
                tool_context = tool_context.with_command_protected_roots(vec![
                    vault,
                    state,
                    self.memory.root().to_path_buf(),
                ]);
            }
            let memory = match bot_context {
                Some(bot) => crate::bot::access::BotFileAccess::resource(
                    bot.execution_root.clone(),
                    resource,
                ),
                None => resource,
            };
            tool_context = tool_context.with_memory(memory);
        }
        // A per-session pause or rollout off hides the trailing recall brief
        // together with the stable memory block.
        if mindspace_enabled
            && self.memory.config_for(session_scope).can_expose_memory()
            && let Some(brief) = self
                .mindspace
                .prompt_brief(session_scope, recall_query, core_notes)
                .await
        {
            tool_context = tool_context.with_recall_brief(brief);
        }
        // Build all mechanically available tools. The executor discloses them
        // progressively, independently of this registry's construction.
        let available_packs = self.capability_availability(snapshot, model).await;
        let mut registry = model_surface(available_packs, &capabilities);
        // Scheduled automation is host-global state in the same store the CLI
        // and the OS wakeup driver use. The adapters are ordinary tools over
        // the management API; a store this process cannot open removes them
        // from this turn instead of breaking the rest of the surface.
        let schedule_manager = self.schedule_manager().await;
        match schedule_manager {
            Ok(manager) => {
                registry.register(Arc::new(schedule_tools::ScheduleInspectTool::new(
                    manager.clone(),
                )));
                registry.register(Arc::new(schedule_tools::ScheduleManageTool::new(
                    manager.clone(),
                    schedule_tools::dispatch_trigger(&self.layout),
                )));
                registry.register(Arc::new(schedule_tools::SessionScheduleTool::new(
                    manager.store().clone(),
                    self.session_wakeup_notify(),
                )));
            }
            Err(error) => tracing::warn!(
                %error,
                "scheduled-automation tools are unavailable in this process"
            ),
        }
        // Memory fact tools: explicit remember/forget write MindSpace memory
        // notes through Host authority. They stay available whenever memory is
        // not configured `off` and MindSpace is enabled, independent of
        // whether automatic capture (auto-learning) is on.
        if self.memory.config().rollout
            != leveler_mindspace::memory_engine::config::MemoryRollout::Off
            && self.mindspace.enabled()
        {
            registry.register(Arc::new(crate::memory::tools::MemoryRememberTool::new(
                self.memory.clone(),
            )));
            registry.register(Arc::new(crate::memory::tools::MemoryCorrectTool::new(
                self.memory.clone(),
            )));
            registry.register(Arc::new(crate::memory::tools::MemoryForgetTool::new(
                self.memory.clone(),
            )));
            if self.memory.has_historical_memory(session_scope).await {
                registry.register(Arc::new(crate::memory::tools::MemorySearchTool::new(
                    self.memory.clone(),
                )));
            }
        }
        // An imported session gets the read-only history reader bound to its
        // exact source file. Ordinary sessions have no origin row and gain
        // nothing; the tool is capability, not a permission decision.
        if let Some(tool) = self.foreign_session_tool(session_scope).await {
            registry.register(tool);
        }
        // The media surface also answers from the session's own durable
        // transcript: a picture folded out of the active window keeps a
        // content ref, and this is the only tool that can resolve one. It
        // replaces the path-only implementation rather than adding a second
        // image tool. The binding is the session, so the model cannot name
        // another session's history.
        if registry.get("view_image").is_some()
            && let Some(scope) = session_scope
        {
            let db = self.open_database().await?;
            registry.register(Arc::new(session_media::SessionViewImageTool::new(
                db,
                leveler_core::SessionId::new(scope.to_string()),
            )));
        }
        // Same registry for ordinary Agents and Bots: a no-workspace host
        // exposes only workspace-independent tools (a user-selected managed
        // session directory adds the ordinary file/shell tools within its
        // root); a project host exposes the full registry. Bot domain tools
        // are attached later by the caller, never by a Bot allowlist here.
        let mut registry = if self.layout.primary_workspace().is_none() {
            let mut subset = registry.workspace_independent_subset();
            if managed_workspace || bot_context.is_some_and(|bot| bot.execution_root.is_some()) {
                for name in ["read", "edit", "write", "command", "secret_apply"] {
                    if let Some(tool) = registry.get(name) {
                        subset.register(tool.clone());
                    }
                }
            }
            subset
        } else {
            registry
        };
        // A read-only Worker keeps the ordinary read-only surface: its tools
        // are the observe class one, so a mutation is absent rather than
        // merely refused.
        if bot_context
            .and_then(|bot| bot.worker.as_ref())
            .is_some_and(|worker| worker.read_only)
        {
            registry = registry.read_only_subset();
        }
        let registered_tools = registry.names();
        Ok((available_packs, tool_context, registry, registered_tools))
    }

    /// Real tool surface names for a Worker that would run in `workspace`
    /// with `mode`/`read_only`: the ordinary Agent registry (available packs,
    /// configured MCP tools, schedule adapters when the host store opens)
    /// minus Bot-orchestration tools a Worker never receives, reduced to the
    /// read-only subset for a read-only Worker. Used by WorkerCreate's
    /// `required_tools` preflight so it checks real capabilities, not a
    /// retired Bot allowlist.
    pub(crate) async fn worker_effective_tool_names(
        &self,
        model: Option<&ModelRef>,
        mode: PermissionProfile,
        workspace: Option<&std::path::Path>,
        read_only: bool,
    ) -> Vec<String> {
        let snapshot = self.config.snapshot();
        let resolved_model = model.cloned().or_else(|| self.configured_default_model());
        let search_provider = resolve_search_provider(
            snapshot.loaded.web_search.as_ref(),
            self.environment.as_ref(),
        );
        let packs = match &resolved_model {
            Some(model) => self.capability_availability(&snapshot, model).await,
            None => leveler_tools::CapabilityPacks {
                code_intelligence: workspace.is_some(),
                web_fetch: true,
                web_search: search_provider.is_some(),
                media: false,
                skills: workspace.is_some(),
                browser: false,
                computer_use: leveler_cua::ComputerUse::platform_supported(),
                native_actions: leveler_native::NativeActions::platform_supported(),
            },
        };
        let capabilities = leveler_tools::Capabilities::in_process(self.environment.clone())
            .with_background_tasks(self.background_tasks.clone())
            .with_browser(self.browser.clone())
            .with_computer_use(self.computer.clone())
            .with_native_actions(self.native.clone())
            .with_search_provider(search_provider);
        let mut registry = leveler_tools::model_surface(packs, &capabilities);
        if workspace.is_none() {
            registry = registry.workspace_independent_subset();
        }
        if read_only {
            // Use the actual model surface for preflight too. Do not start
            // an external server whose tools this Worker cannot receive.
            return registry.read_only_subset().names();
        }
        let mut names: std::collections::BTreeSet<String> = registry.names().into_iter().collect();
        if self.schedule_manager().await.is_ok() {
            for name in ["schedule_inspect", "schedule_manage", "session_schedule"] {
                names.insert(name.to_owned());
            }
        }
        for tool in self.mcp_tools(&snapshot, mode).await {
            names.insert(tool.name().to_owned());
        }
        for name in crate::bot::policy::BOT_ORCHESTRATION_TOOLS {
            names.remove(*name);
        }
        names.into_iter().collect()
    }

    /// The observe-only tool surface a `/btw` side question may use.
    ///
    /// Same composition owner as a normal turn, then narrowed to the side
    /// question's own capability surface. The narrowing is decided by THIS
    /// surface, never by the permission profile: a side question is an
    /// observer of the main task, so it must not gain a lifecycle-bound tool
    /// (`wait_task`, `run_command`, `kill_task`) or a mutating one merely
    /// because the session runs with Full access. Full then governs how the
    /// tools that DO belong to this surface are authorized — unrestricted, as
    /// the permission contract requires — so nothing here is a DENY.
    ///
    /// Capability surface and permission policy stay separate owners:
    /// [`PermissionProfile`] never adds a tool back to this list.
    pub async fn side_question_tools(
        &self,
        model: &ModelRef,
        mode: PermissionProfile,
        sandbox: bool,
        session_scope: Option<&str>,
    ) -> Result<(leveler_tools::ToolRegistry, ToolContext), AppError> {
        let snapshot = self.config.snapshot();
        let bot_context = match session_scope {
            Some(scope) => {
                self.bot_runtime_context(&leveler_core::SessionId::new(scope.to_owned()))
                    .await?
            }
            None => None,
        };
        let (_available, tool_context, registry, _registered) = self
            .compose_tool_surface(
                &snapshot,
                model,
                mode,
                sandbox,
                true,
                false,
                session_scope,
                None,
                bot_context.as_ref(),
            )
            .await?;
        // A bounded side question has no goal or capability loading protocol.
        // It may inspect base primitives without implicitly exposing packs.
        //
        // This runs for EVERY profile. The side question is a structurally
        // read-only execution: `read` + `command`, with the same role ceiling
        // a review seat uses. FullAccess governs how those tools are
        // authorized, not whether the side question may write. No
        // `wait_task`, `kill_task`, `write`, `edit` or `update_plan` enters
        // this surface, whatever `mode` says.
        let get_task = registry.get("get_task").cloned();
        let mut registry = registry.read_only_role_subset();
        // A side question is an observer of the main task, so it may READ a
        // background task's status and log. Wait and kill stay out: they
        // consume or control another execution's lifecycle.
        if let Some(tool) = get_task {
            registry.register(tool);
        }
        let tool_context = tool_context
            .with_role_read_only(true)
            // The role bit confines `command`; the `read` tool needs the
            // same workspace and sensitive-read boundaries or the seat's
            // read-only promise depends on which tool the model picks.
            .with_confined_sensitive_reads()
            .with_workspace_confined_reads();
        let definitions = registry.definitions();
        let optional: Vec<&str> = definitions
            .iter()
            .filter(|tool| leveler_agent::capability::tool_capability(&tool.name).is_some())
            .map(|tool| tool.name.as_str())
            .collect();
        Ok((registry.without_named(&optional), tool_context))
    }

    /// Build the coding harness with the minimal initial model surface.
    pub async fn engine_for(
        &self,
        model: &ModelRef,
        mode: PermissionProfile,
        sandbox: bool,
        approver: Arc<dyn leveler_execution::Approver>,
        clarifier: Arc<dyn leveler_agent::Clarifier>,
    ) -> Result<leveler_agent::coding::CodingRuntime, AppError> {
        self.engine_for_session(model, mode, sandbox, approver, clarifier, false, None)
            .await
    }

    /// AVAILABLE: which optional capabilities this MACHINE can provide.
    ///
    /// Every answer is a mechanical fact — is a browser runtime installed, is
    /// a search provider configured, is `git` on PATH, does this model accept
    /// an image. Nothing here is a product choice, and nothing here consults
    /// the model's ability: a surface that grew because a task looked hard, or
    /// shrank because a model looked weak, would be the harness deciding for
    /// the model (`docs/ARCHITECTURE.md` §1.1).
    async fn capability_availability(
        &self,
        snapshot: &ConfigSnapshot,
        model: &leveler_model::ModelRef,
    ) -> CapabilityPacks {
        // Turn-boundary configuration apply + refresh: one read-only
        // discovery pass per composed surface, never per protocol call and
        // never a background scan. A config edit saved in the meantime takes
        // effect without rebuilding the runtime; live sessions are preserved.
        self.browser
            .set_configuration(snapshot.loaded.browser.clone());
        self.sync_browser_host_config();
        let browser_fact = self.browser.capability_fact().await;
        let browser_available = browser_fact.tool_available;
        CapabilityPacks {
            // The symbol tools ask a language server when one is installed and
            // otherwise answer from a scan that needs nothing, so the
            // capability itself is always providable here.
            code_intelligence: self.layout.primary_workspace().is_some(),
            web_fetch: true,
            // Advertising a search tool without a provider spends schema on a
            // call that can only fail. The backend is chosen by configuration,
            // never by the conversation model.
            web_search: resolve_search_provider(
                snapshot.loaded.web_search.as_ref(),
                self.environment.as_ref(),
            )
            .is_some(),
            // An image is useless to a model that cannot read one.
            media: snapshot
                .registry
                .profile(model)
                .await
                .map(|profile| profile.effective_route_capabilities().vision)
                .unwrap_or(false),
            skills: self.layout.primary_workspace().is_some(),
            // Not "is a browser installed": is the browser this host would
            // SELECT — the call's, then `[browser].default`, then the system
            // default — one it can actually drive? Answering with a different
            // browser is exactly what the no-fallback rule forbids, so a user
            // whose default is a browser CodeLeveler cannot drive sees no
            // browser tools rather than a surprise one.
            // Default failure alone must not hide a still-usable explicit
            // path: expose the pack when ANY supported candidate exists (or a
            // session is already live) and let default calls return a
            // structured error listing the candidates.
            browser: browser_available,
            // A compiled platform backend is the mechanical half. TCC grants
            // and the interactive session are call-time facts reported by
            // `computer_observe availability`, so this does not start a
            // desktop worker on every turn.
            computer_use: leveler_cua::ComputerUse::platform_supported(),
            // A compiled backend is the mechanical half; the mail application,
            // its account and its automation permission are call-time facts
            // reported by `native_capabilities`, so advertising the tools does
            // not start an application or prompt.
            native_actions: leveler_native::NativeActions::platform_supported(),
        }
    }

    /// Compose a turn's overrides from the durable session intent. Clone the
    /// application policy so one session cannot mutate another's main seat.
    pub(crate) async fn execution_overrides_for_session(
        &self,
        session_scope: Option<&str>,
        model: Option<&leveler_model::ModelRef>,
    ) -> Result<Option<leveler_agent::coding::ExecutionOverrides>, AppError> {
        let mut overrides = self.execution_overrides.clone();
        // Harness context policy: the model's own `soft_compaction_percent`,
        // else `[context].soft_percent`. A model that declares neither keeps the
        // product default (`None`), so the resolution chain stays one ladder:
        // explicit override → model entry → global default → product default.
        if let Some(model) = model
            && let Some(percent) = self.config.snapshot().loaded.soft_percent_for(model)
        {
            overrides
                .get_or_insert_with(Default::default)
                .context_soft_percent = Some(percent);
        }
        if let Some(scope) = session_scope {
            let db = self.open_database().await?;
            let raw = SessionRepository::new(&db)
                .thinking(&leveler_core::SessionId::new(scope))
                .await?;
            if let Some(raw) = raw {
                let level = leveler_model::ThinkingLevel::parse(&raw).ok_or_else(|| {
                    AppError::GlobalConfig(format!(
                        "session {scope} stores invalid Thinking Level `{raw}`"
                    ))
                })?;
                overrides.get_or_insert_with(Default::default).main_thinking = Some(level);
            }
        }
        Ok(overrides)
    }

    /// Build a session harness with its live permission cell and planning overlay.
    #[allow(clippy::too_many_arguments)]
    pub async fn engine_for_session(
        &self,
        model: &ModelRef,
        mode: PermissionProfile,
        sandbox: bool,
        approver: Arc<dyn leveler_execution::Approver>,
        clarifier: Arc<dyn leveler_agent::Clarifier>,
        read_only: bool,
        session_scope: Option<&str>,
    ) -> Result<leveler_agent::coding::CodingRuntime, AppError> {
        self.engine_for_session_with_query(
            model,
            mode,
            sandbox,
            approver,
            clarifier,
            read_only,
            session_scope,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn engine_for_session_with_query(
        &self,
        model: &ModelRef,
        mode: PermissionProfile,
        sandbox: bool,
        approver: Arc<dyn leveler_execution::Approver>,
        clarifier: Arc<dyn leveler_agent::Clarifier>,
        read_only: bool,
        session_scope: Option<&str>,
        recall_query: Option<&str>,
    ) -> Result<leveler_agent::coding::CodingRuntime, AppError> {
        self.reconcile_execution_services().await?;
        // A Bot turn resolves its durable identity before anything else. Its
        // configured permission mode is a ceiling; the session can only be
        // stricter, never wider. The live cell is moved to that effective mode
        // before the tool surface is composed.
        let bot_context = match session_scope {
            Some(scope) => {
                self.bot_runtime_context(&leveler_core::SessionId::new(scope.to_owned()))
                    .await?
            }
            None => None,
        };
        let mode = match &bot_context {
            Some(bot) => {
                crate::bot::policy::clamp_runtime_mode(mode, bot.effective_config.permission_mode)
            }
            None => mode,
        };
        let read_only_worker = bot_context
            .as_ref()
            .and_then(|bot| bot.worker.as_ref())
            .is_some_and(|worker| worker.read_only);
        let read_only = read_only || read_only_worker;
        if let Some(scope) = session_scope
            && bot_context.is_some()
        {
            self.set_live_permission_profile(scope, mode);
        }
        // One generation for the whole turn: provider clients, models, MCP
        // servers and tool policy all come from this snapshot, so a reload in
        // the middle of the turn cannot mix two configurations.
        let snapshot = self.config.snapshot();
        let (available_packs, mut tool_context, mut registry, registered_tools) = self
            .compose_tool_surface(
                &snapshot,
                model,
                mode,
                sandbox,
                read_only,
                read_only,
                session_scope,
                recall_query,
                bot_context.as_ref(),
            )
            .await?;
        // Observations belong to the session window across its turns, not to
        // one freshly built tool context. A new process starts empty.
        tool_context.execution.file_state = self.file_state_for(session_scope);
        let unrestricted = tool_context.policy.unrestricted_execution();
        // Whether a person can answer a question in THIS turn. The interactive
        // runtime attaches a UI clarifier; `AutoClarify` (headless run, eval)
        // does not. This is a host fact read at turn construction, not an
        // inference from the task or the model's words.
        let host_input = clarifier.has_human();
        // Register available controls; exposure is owned by CapabilityDisclosure.
        leveler_agent::register_harness_controls_with(
            &mut registry,
            leveler_agent::HarnessControls::ALL,
        );
        // Late registration and refresh must preserve the read-only Worker
        // surface. External servers and delegated agents can act independently
        // of the Worker's local filesystem limits.
        if !read_only_worker {
            for tool in self.mcp_tools(&snapshot, tool_context.policy.mode()).await {
                registry.register(tool);
            }
        }
        // Resolve the roster and tool targets from the same turn snapshot.
        let (group_context, group_route) = match &bot_context {
            Some(bot) if bot.group.is_some() => self.group_brief(bot, &registered_tools).await?,
            _ => (None, None),
        };
        // Bot business task/worker tools are host-domain adapters over the
        // existing Runtime session/turn paths. They exist only for a Bot's
        // main conversation, never for a Worker session (whose surface never
        // receives them) and only when this process has an interactive host
        // serving Bot sessions.
        if let Some(bot) = &bot_context
            && bot.worker.is_none()
            && let Some(host) = self.bot_work_host_client()
        {
            crate::bot::tools::register_bot_work_tools(
                &mut registry,
                host,
                bot,
                group_route,
                registered_tools,
            );
        }
        use leveler_agent::capability::{CapabilityDisclosure, CapabilityId};
        // One host fact controls both registration and disclosure: a store
        // this process cannot open has no schedule tools, so the pack is not
        // offered either.
        let schedule_available = self.schedule_manager().await.is_ok();
        let mut available = vec![
            CapabilityId::Authoring,
            CapabilityId::HostInteraction,
            CapabilityId::MultiAgent,
            // The vault is composed for this host; the tools refuse only when
            // a call has no vault attached, which this host does not do.
            CapabilityId::Secrets,
        ];
        if schedule_available {
            available.push(CapabilityId::Schedule);
        }
        for (present, id) in [
            (available_packs.browser, CapabilityId::Browser),
            (available_packs.computer_use, CapabilityId::ComputerUse),
            (available_packs.native_actions, CapabilityId::NativeActions),
            (available_packs.skills, CapabilityId::Skills),
            (
                available_packs.code_intelligence,
                CapabilityId::CodeIntelligence,
            ),
            (
                available_packs.web_fetch || available_packs.web_search,
                CapabilityId::Web,
            ),
            (available_packs.media, CapabilityId::Media),
            (
                registry
                    .definitions()
                    .iter()
                    .any(|tool| tool.name.starts_with("mcp__")),
                CapabilityId::ExternalTools,
            ),
        ] {
            if present {
                available.push(id);
            }
        }
        // Permission is an AUTHORITY fact about this host and mode; it must not
        // be derived from which tools happen to exist right now. A pack whose
        // catalog starts late (an MCP server that comes up mid-turn) is still
        // permitted, and the model must be able to tell "not allowed" from
        // "not reachable yet" — deriving permission from availability made
        // `capability enable` answer "not permitted" for a mode that permits it.
        let base_permitted: Vec<CapabilityId> = CapabilityId::ALL
            .into_iter()
            .filter(|id| match id {
                CapabilityId::MultiAgent => {
                    !read_only_worker
                        && self.project_config().agents.delegation
                        && snapshot.loaded.agents_delegation
                }
                CapabilityId::ExternalTools => !read_only_worker,
                CapabilityId::Authoring => unrestricted || !read_only,
                _ => true,
            })
            .collect();
        // Capability packs are an ordinary Agent authority: a Bot uses the
        // same base permission set as any other session in this context.
        let permitted: Vec<CapabilityId> = base_permitted;
        // A configured MCP server that is not up yet leaves the pack with no
        // tools; say so instead of presenting the gap as "nothing configured".
        let mut unavailable = std::collections::BTreeMap::new();
        if !available_packs.browser {
            unavailable.insert(CapabilityId::Browser, self.browser.unavailable_detail());
        }
        if !registry
            .definitions()
            .iter()
            .any(|tool| tool.name.starts_with("mcp__"))
            && let Some(reason) = self.mcp_unavailable_reason().await
        {
            unavailable.insert(CapabilityId::ExternalTools, reason);
        }
        // A session's activated packs are a durable Session fact: hydrate the
        // in-process cell once and bind it to this session's storage so an
        // enable in a new process persists for the next resume. The turn still
        // recomputes availability and permission below; restored activation is
        // never treated as authority.
        let activation = self.capability_activation_for(session_scope);
        if let Some(scope) = session_scope {
            let db = self.open_database().await?;
            activation.attach_store(
                std::sync::Arc::new(db)
                    as std::sync::Arc<dyn leveler_storage::SessionCapabilityStore>,
                scope.to_string(),
            );
            activation
                .restore_session_activations()
                .await
                .map_err(AppError::Engine)?;
        }
        // Secret custody is part of the first surface. A credential can be
        // pasted into the first message of a session; hiding the only safe
        // placement path behind an enable round trip would leave the model
        // holding a reference it cannot act on, and invite it to write the
        // reference as text instead. Bots use the same first surface.
        let default_active = {
            let mut active = vec![CapabilityId::Secrets];
            if host_input {
                // A human-attached turn gets the structured question tool on
                // its FIRST request. `host_interaction` exposes exactly that
                // tool (`request_user_input`; `ask_user` is only a parser
                // alias), so this is the narrow tool exposure the product
                // needs, not a broader pack. Headless runs keep it hidden:
                // advertising a channel that can only answer "unattended"
                // would be a fake capability.
                active.push(CapabilityId::HostInteraction);
            }
            active
        };
        let capabilities = Arc::new(
            CapabilityDisclosure::for_session(available, permitted, activation)
                .with_default_active(default_active)
                .map_err(AppError::Engine)?
                .with_unavailable(unavailable),
        );
        let (permission_rules, hook_runner) = match self.layout.primary_workspace() {
            Some(root) => self.execution_policy_for(root),
            None => (
                Default::default(),
                leveler_execution::HookRunner::empty(self.layout.state_dir.clone()),
            ),
        };
        let runtime: Arc<dyn ModelRuntime> = snapshot.registry.clone();
        let db = self.open_database().await?;
        Ok(leveler_agent::coding::CodingRuntime {
            // The composition root chooses the adapter: every engine port is
            // backed by this repository's one SQLite database.
            engine: self.task_engine(&db)?,
            factory: leveler_agent::coding::ExecutorFactory {
                runtime,
                registry: Arc::new(registry),
                // A turn outlives the moment its surface was composed; the
                // catalog it grows into is the application's one MCP cache.
                tool_discovery: (!read_only_worker).then(|| {
                    Arc::new(McpDiscovery {
                        source: Arc::clone(&self.mcp_tools),
                        snapshot: Arc::clone(&snapshot),
                        mode: tool_context.policy.mode(),
                    }) as Arc<dyn leveler_tools::tool::ToolDiscovery>
                }),
                tool_context,
                model: model.clone(),
                // Attached per turn by the interactive host that owns the
                // session row and its clients (see `CodingRuntime::with_model_switch`).
                model_switch: None,
                commit_co_author: snapshot.loaded.vcs_co_author,
                overrides: self
                    .execution_overrides_for_session(session_scope, Some(model))
                    .await?,
                capabilities: Some(capabilities),
                background_tasks: self.background_tasks.clone(),
                permission_rules,
                resource_grants: Arc::new(db.clone()),
                permission_rules_path: Some(self.layout.permissions_path()),
                hook_runner,
                // Per-session; attached by the caller that knows the session
                // (see `CodingRuntime::with_steering`).
                steering: None,
                // Project config wins over global when set; both default true.
                // An explicit delegation kill-switch is a capability boundary,
                // not a permission prompt, so FullAccess does not override it.
                // Bots share the same delegation authority as ordinary Agents.
                allow_delegation: self.project_config().agents.delegation
                    && snapshot.loaded.agents_delegation,
                // The same host fact the capability disclosure reads: only a
                // turn with a real answerer may offer the question tool. The
                // two must agree, or the candidate surface and the advertised
                // surface would disagree about whether a human exists.
                allow_host_input: host_input,
                independent_review: combine_independent_review(
                    snapshot.loaded.agents_independent_review,
                    self.project_config().agents.independent_review,
                ),
                context_usage_anchor: Some(self.context_usage_anchor_for(session_scope, model)),
                soft_fold_retry_at: Some(self.soft_fold_retry_for(session_scope, model)),
                browser_scope_cleanup: {
                    let browser = self.browser.clone();
                    Some(Arc::new(move |scope: String| {
                        let browser = browser.clone();
                        Box::pin(async move {
                            browser
                                .close_session(&leveler_browser::BrowserSessionId::new(scope))
                                .await;
                        })
                    }))
                },
                session_brief: bot_context.as_ref().map(|bot| {
                    let performer = bot.performer();
                    let identity = crate::bot::policy::identity_brief(
                        performer,
                        performer.soul_version,
                        &bot.soul,
                    );
                    match &bot.worker {
                        Some(worker) => format!(
                            "{identity}\n\n{}",
                            crate::bot::policy::worker_assignment_brief(performer, worker)
                        ),
                        None => identity,
                    }
                }),
                session_reminder: bot_context.as_ref().map(|bot| {
                    let performer = bot.performer();
                    let identity = crate::bot::policy::identity_reminder(
                        performer,
                        performer.soul_version,
                        &bot.soul,
                    );
                    match &bot.worker {
                        Some(worker) => format!(
                            "{identity}\n\n{}",
                            crate::bot::policy::worker_assignment_reminder(worker)
                        ),
                        None => match &group_context {
                            Some(group) => format!("{identity}\n\n{group}"),
                            None => identity,
                        },
                    }
                }),
            },
            approver,
            clarifier,
            task_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            turn_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        })
    }

    /// Collaboration stored on the session row (SoT for resume). Independent of
    /// this Application's in-memory defaults.
    pub async fn session_product_axes(
        &self,
        session_id: &leveler_core::SessionId,
    ) -> Result<CollaborationMode, AppError> {
        let db = self.open_database().await?;
        let record = SessionRepository::new(&db)
            .get(session_id)
            .await?
            .ok_or_else(|| AppError::NotFound(session_id.to_string()))?;
        Ok(axes_from_session_record(&record))
    }

    /// The durable collaboration axis and resolved model of an existing
    /// session, for a headless resume that must report the same identity the
    /// session was created with. Missing sessions fail instead of starting a
    /// replacement (no silent new-session continuation).
    pub async fn session_resume_header(
        &self,
        session_id: &leveler_core::SessionId,
    ) -> Result<(CollaborationMode, Option<String>), AppError> {
        let db = self.open_database().await?;
        let record = SessionRepository::new(&db)
            .get(session_id)
            .await?
            .ok_or_else(|| AppError::NotFound(session_id.to_string()))?;
        Ok((axes_from_session_record(&record), record.model))
    }
}

/// Decode product axes from a session row; unknown wire values fall back safely.
pub(crate) fn axes_from_session_record(
    record: &leveler_storage::SessionRecord,
) -> CollaborationMode {
    collaboration::collaboration_mode(&record.collaboration)
}

/// Compatibility marker for old wire clients. The retired database column
/// carries no runtime authority and every historical value has one semantics.
pub(crate) fn canonical_work_profile(_raw: &str) -> String {
    "single".to_string()
}

/// Project caps win per dimension; the global `[limits]` fills only omissions.
fn merge_run_limits(
    project: &leveler_project::RunLimitsConfig,
    global: crate::global_config::GlobalLimits,
) -> leveler_project::RunLimitsConfig {
    leveler_project::RunLimitsConfig {
        max_model_tokens: project.max_model_tokens.or(global.max_model_tokens),
        max_cost_usd_micros: project.max_cost_usd_micros.or(global.max_cost_usd_micros),
        max_duration_seconds: project.max_duration_seconds.or(global.max_duration_seconds),
        soft_limit_percent: project.soft_limit_percent.or(global.soft_limit_percent),
    }
}

fn top_level_limits_from_config(
    config: &leveler_project::RunLimitsConfig,
) -> leveler_agent::StepLimits {
    leveler_agent::StepLimits {
        max_duration: config
            .max_duration_seconds
            .map(std::time::Duration::from_secs),
        max_model_tokens: config.max_model_tokens,
        max_cost_usd_micros: config.max_cost_usd_micros,
        ..leveler_agent::StepLimits::default()
    }
}

/// The env var names holding credentials for the configured providers (plus
/// the built-in search key). Scrubbed from every `run_command` child.
impl Application {
    /// Build the request for one user shell execution (`!command`).
    ///
    /// This is USER-ORIGINATED DIRECT EXECUTION: the person typed the command
    /// and is its author. The Agent's Permission Mode write fence, the
    /// session's network denial and the OS confinement wrappers therefore do
    /// not apply — under them a setuid binary such as `sudo` cannot even be
    /// exec'd (`Operation not permitted`), which is not a permission decision
    /// but a broken user terminal. The same contract the interactive terminal
    /// already states. Session ownership, provider-credential scrubbing, the
    /// workspace cwd and the 7-day backstop still apply.
    pub(crate) fn user_shell_execution(
        &self,
        command: &str,
    ) -> Result<
        (
            leveler_execution::CommandRunner,
            leveler_execution::ProcessRequest,
            std::path::PathBuf,
        ),
        AppError,
    > {
        let cwd = self
            .layout
            .require_workspace()
            .map_err(|error| AppError::NotFound(error.to_string()))?
            .to_path_buf();
        let (program, args) = leveler_execution::shell_invocation(command);
        let snapshot = self.config.snapshot();
        let mut request = leveler_execution::ProcessRequest::new(program, args, cwd.clone());
        request.timeout = std::time::Duration::from_secs(7 * 24 * 3600);
        request.deny_network = false;
        request.deny_env = provider_secret_env_names(
            &snapshot.loaded.providers,
            snapshot.loaded.web_search.as_ref(),
        );
        request.write_scope = leveler_execution::WriteScope::Unrestricted;
        let runner = leveler_execution::CommandRunner::with_environment(self.environment.clone());
        Ok((runner, request, cwd))
    }

    /// Build the user's interactive terminal request.
    ///
    /// This shell is the person's own process, not an Agent command: the
    /// Permission Mode and its OS write/network fence do not apply. Session
    /// ownership, PTY lifecycle, the immutable environment snapshot and
    /// provider-credential scrubbing still apply. `unrestricted_execution`
    /// stays false on purpose so a sealed eval host keeps its read denials and
    /// the child still loses provider secrets.
    pub(crate) fn user_terminal_execution(
        &self,
        shell: String,
    ) -> Result<leveler_execution::ProcessRequest, AppError> {
        let snapshot = self.config.snapshot();
        let cwd = self
            .layout
            .require_workspace()
            .map_err(|error| AppError::NotFound(error.to_string()))?
            .to_path_buf();
        let mut request =
            leveler_execution::ProcessRequest::new(shell.clone(), terminal_shell_args(&shell), cwd);
        request.timeout = std::time::Duration::from_secs(7 * 24 * 3600);
        request.deny_network = false;
        request.write_scope = leveler_execution::WriteScope::Unrestricted;
        request.deny_env = provider_secret_env_names(
            &snapshot.loaded.providers,
            snapshot.loaded.web_search.as_ref(),
        );
        // The persistent Execution Host rebuilds the child environment from its
        // own snapshot; no app-side CommandRunner is involved in this path.
        Ok(request)
    }
}

/// The shell the integrated terminal starts when the environment does not name
/// an existing absolute `SHELL`.
pub(crate) fn default_terminal_shell(environment: &leveler_core::EnvSnapshot) -> String {
    #[cfg(windows)]
    {
        // Git Bash, MSYS and some IDEs export a POSIX SHELL on Windows. It is
        // not a native console shell, so prefer the Windows shells and only
        // accept SHELL when it names an existing native shell.
        if let Some(shell) = environment.var("SHELL").filter(|shell| {
            let path = std::path::Path::new(shell);
            let native = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|stem| {
                    matches!(
                        stem.to_ascii_lowercase().as_str(),
                        "powershell" | "pwsh" | "cmd"
                    )
                });
            path.is_absolute() && path.is_file() && native
        }) {
            return shell;
        }
        let system_root = environment
            .var_os_case_insensitive("SystemRoot")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
        let powershell = system_root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        if powershell.is_file() {
            return powershell.to_string_lossy().into_owned();
        }
        if let Some(comspec) = environment
            .var_os_case_insensitive("COMSPEC")
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_file())
        {
            return comspec.to_string_lossy().into_owned();
        }
        system_root
            .join(r"System32\cmd.exe")
            .to_string_lossy()
            .into_owned()
    }
    #[cfg(not(windows))]
    {
        if let Some(shell) = environment.var("SHELL").filter(|shell| {
            std::path::Path::new(shell).is_absolute() && std::path::Path::new(shell).is_file()
        }) {
            return shell;
        }
        "/bin/zsh".into()
    }
}

/// Arguments for the integrated terminal's shell. POSIX login shells take
/// `-l`; Windows shells use their own native interactive flags.
fn terminal_shell_args(shell: &str) -> Vec<String> {
    #[cfg(windows)]
    {
        let stem = std::path::Path::new(shell)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        match stem.as_str() {
            "cmd" => Vec::new(),
            "powershell" | "pwsh" => vec!["-NoLogo".into()],
            "bash" | "sh" | "zsh" | "fish" => vec!["-l".into()],
            _ => Vec::new(),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = shell;
        vec!["-l".into()]
    }
}

/// Resolve the configured search backend.
///
/// Deliberately takes no model: the conversation model and the search vendor
/// are independent facts. `None` means search is unavailable, and the tool is
/// never constructed. `[web.search]` is the ONLY way to enable search: its
/// explicit provider and credential variable are the opt-in.
fn resolve_search_provider(
    settings: Option<&WebSearchSettings>,
    environment: &leveler_core::EnvSnapshot,
) -> Option<Arc<dyn SearchProvider>> {
    let settings = settings?;
    let configured_key = settings.configured_api_key();
    let key = configured_key.map(str::to_owned).or_else(|| {
        environment
            .var(&settings.api_key_env)
            .map(|key| key.trim().to_string())
            .filter(|key| !key.is_empty())
    });
    let Some(key) = key else {
        tracing::warn!(
            provider = settings.provider.as_str(),
            api_key_env = %settings.api_key_env,
            "web search is configured but its credential variable is unset or blank; \
             web_search stays unavailable"
        );
        return None;
    };
    let credential_env = configured_key
        .is_none()
        .then_some(settings.api_key_env.as_str());
    let resolved = match settings.provider {
        SearchProviderKind::DeepSeek => DeepSeekSearchProvider::new(
            key,
            settings.base_url.as_deref(),
            settings.max_results,
            settings.timeout,
        )
        .map(|provider| {
            Arc::new(match credential_env {
                Some(env) => provider.with_credential_env(env),
                None => provider,
            }) as Arc<dyn SearchProvider>
        }),
        SearchProviderKind::Tavily => TavilySearchProvider::new(
            key,
            settings.base_url.as_deref(),
            settings.max_results,
            settings.timeout,
        )
        .map(|provider| {
            Arc::new(match credential_env {
                Some(env) => provider.with_credential_env(env),
                None => provider,
            }) as Arc<dyn SearchProvider>
        }),
    };
    match resolved {
        Ok(provider) => Some(provider),
        Err(error) => {
            tracing::warn!(
                provider = settings.provider.as_str(),
                %error,
                "web search provider configuration is unusable; search stays unavailable"
            );
            None
        }
    }
}

/// Stable digest of one MCP server's launch configuration. Two generations
/// with the same digest keep the SAME live connection; a changed command, args
/// or env reconnects only that server.
fn mcp_server_digest(server: &leveler_tools::mcp::McpServerConfig) -> String {
    let mut hasher = Sha256::new();
    if server.is_streamable_http() {
        hasher.update(b"streamable_http\0");
        hasher.update(server.url.as_deref().unwrap_or("").as_bytes());
        for (key, value) in &server.headers {
            hasher.update(b"\0h\0");
            hasher.update(key.as_bytes());
            hasher.update(b"=");
            hasher.update(Sha256::digest(value.as_bytes()));
        }
        if let Some(token) = &server.bearer_token {
            hasher.update(b"\0bearer\0");
            hasher.update(Sha256::digest(token.as_bytes()));
        }
    } else {
        hasher.update(b"stdio\0");
        hasher.update(server.command.as_bytes());
        for arg in &server.args {
            hasher.update(b"\0");
            hasher.update(arg.as_bytes());
        }
        for (key, value) in &server.env {
            hasher.update(b"\0");
            hasher.update(key.as_bytes());
            hasher.update(b"=");
            // The value is a resolved credential; hash it so the digest itself
            // can never be printed as a secret.
            hasher.update(Sha256::digest(value.as_bytes()));
        }
    }
    format!("sha256:{:x}", hasher.finalize())
}

pub(crate) fn provider_secret_env_names(
    providers: &[ProviderConfig],
    web_search: Option<&WebSearchSettings>,
) -> Vec<String> {
    let mut names: Vec<String> = providers
        .iter()
        .map(|p| p.api_key_env.clone())
        .filter(|n| !n.trim().is_empty())
        .collect();
    // The old Tavily variable is no longer a configuration source, but a
    // leftover value is still scrubbed so it cannot reach a child process.
    names.push("LEVELER_SEARCH_API_KEY".to_string());
    if let Some(search) = web_search {
        names.push(search.api_key_env.clone());
    }
    names.sort();
    names.dedup();
    names
}

/// Merge global providers underneath the repo bundle. A repo entry wins on id
/// collision, but credentials it does not carry are filled from the global
/// entry: a committed repo bundle never ships keys, so dropping the personal
/// global entry wholesale produced key-less requests that only failed at the
/// provider with a confusing upstream auth error.
#[cfg(test)]
fn merge_providers(
    repo: &mut Vec<leveler_provider::ProviderConfig>,
    global: Vec<leveler_provider::ProviderConfig>,
) {
    for provider in global {
        match repo.iter_mut().find(|p| p.id == provider.id) {
            Some(existing) => {
                if existing.api_key_env.trim().is_empty() {
                    existing.api_key_env = provider.api_key_env;
                }
                // Repo bundles rarely ship keys; fill plaintext key from global.
                let repo_has_key = existing
                    .api_key
                    .as_ref()
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false);
                if !repo_has_key && let Some(key) = provider.api_key {
                    existing.api_key = Some(key);
                }
            }
            None => repo.push(provider),
        }
    }
}

#[cfg(test)]
mod merge_tests {
    use leveler_model::ProtocolKind;
    use leveler_provider::ProviderConfig;

    use super::{
        WebSearchSettings, merge_providers, merge_run_limits, provider_secret_env_names,
        resolve_search_provider, top_level_limits_from_config,
    };
    use leveler_tools::search::SearchProviderKind;

    fn provider(id: &str, api_key_env: Option<&str>) -> ProviderConfig {
        ProviderConfig {
            id: id.into(),
            protocol: ProtocolKind::OpenAiChat,
            base_url: "https://example.com".into(),
            api_key_env: api_key_env.unwrap_or_default().to_string(),
            api_key: None,
            headers: Default::default(),
            timeouts: Default::default(),
        }
    }

    #[test]
    fn repo_entry_without_key_gets_the_global_key() {
        let mut repo = vec![provider("deepseek", None)];
        merge_providers(
            &mut repo,
            vec![provider("deepseek", Some("DEEPSEEK_API_KEY"))],
        );
        assert_eq!(repo[0].api_key_env, "DEEPSEEK_API_KEY");
    }

    #[test]
    fn repo_env_ref_is_not_overwritten() {
        let mut repo = vec![provider("deepseek", Some("REPO_KEY_ENV"))];
        merge_providers(
            &mut repo,
            vec![provider("deepseek", Some("GLOBAL_KEY_ENV"))],
        );
        assert_eq!(repo[0].api_key_env, "REPO_KEY_ENV");
    }

    #[test]
    fn global_only_provider_is_appended() {
        let mut repo = vec![provider("deepseek", None)];
        merge_providers(&mut repo, vec![provider("bigmodel", Some("BIGMODEL_KEY"))]);
        assert_eq!(repo.len(), 2);
        assert_eq!(repo[1].id, "bigmodel");
    }

    fn env_with(search_key: Option<&str>) -> leveler_core::EnvSnapshot {
        let values = search_key.into_iter().map(|k| {
            (
                std::ffi::OsString::from("LEVELER_SEARCH_API_KEY"),
                std::ffi::OsString::from(k),
            )
        });
        leveler_core::EnvSnapshot::new(
            values,
            std::path::PathBuf::from("/tmp"),
            std::path::PathBuf::from("/tmp"),
        )
    }

    fn env_named(name: &str, value: Option<&str>) -> leveler_core::EnvSnapshot {
        let values = value
            .into_iter()
            .map(|k| (std::ffi::OsString::from(name), std::ffi::OsString::from(k)));
        leveler_core::EnvSnapshot::new(
            values,
            std::path::PathBuf::from("/tmp"),
            std::path::PathBuf::from("/tmp"),
        )
    }

    /// `[web.search]` is the only way to enable search. A leftover legacy
    /// Tavily variable does not turn it on.
    #[test]
    fn an_absent_search_section_disables_search() {
        assert!(resolve_search_provider(None, &env_with(Some("tvly-test-value"))).is_none());
        assert!(resolve_search_provider(None, &env_with(None)).is_none());
    }

    /// A configured DeepSeek search provider resolves from its own credential
    /// variable, with the official endpoint, and takes no model input at all.
    #[test]
    fn deepseek_search_resolves_independently_of_any_model() {
        let settings = WebSearchSettings {
            provider: SearchProviderKind::DeepSeek,
            api_key_env: "DEEPSEEK_API_KEY".into(),
            api_key: None,
            base_url: None,
            max_results: 5,
            timeout: std::time::Duration::from_secs(15),
        };
        let provider = resolve_search_provider(
            Some(&settings),
            &env_named("DEEPSEEK_API_KEY", Some("ds-test-key")),
        )
        .expect("configured and credentialed");
        assert_eq!(provider.id(), "deepseek");
        assert_eq!(
            provider.endpoint(),
            "https://api.deepseek.com/v1/tools/search"
        );
        assert_eq!(provider.max_results(), 5);
    }

    #[test]
    fn a_missing_search_credential_makes_search_unavailable() {
        let settings = WebSearchSettings {
            provider: SearchProviderKind::DeepSeek,
            api_key_env: "DEEPSEEK_API_KEY".into(),
            api_key: None,
            base_url: None,
            max_results: 5,
            timeout: std::time::Duration::from_secs(15),
        };
        assert!(resolve_search_provider(Some(&settings), &env_with(None)).is_none());
        assert!(
            resolve_search_provider(Some(&settings), &env_named("DEEPSEEK_API_KEY", Some("   ")))
                .is_none()
        );
    }

    /// Tavily remains available, but only through an explicit `[web.search]`
    /// section. Its default credential variable is the historical one.
    #[test]
    fn a_configured_tavily_provider_still_resolves() {
        let settings = WebSearchSettings {
            provider: SearchProviderKind::Tavily,
            api_key_env: "LEVELER_SEARCH_API_KEY".into(),
            api_key: None,
            base_url: None,
            max_results: 5,
            timeout: std::time::Duration::from_secs(15),
        };
        let provider = resolve_search_provider(Some(&settings), &env_with(Some("tvly-test-value")))
            .expect("explicitly configured");
        assert_eq!(provider.id(), "tavily");
        assert_eq!(provider.endpoint(), "https://api.tavily.com/search");
    }

    #[test]
    fn configured_search_secrets_are_scrubbed_from_children() {
        let settings = WebSearchSettings {
            provider: SearchProviderKind::DeepSeek,
            api_key_env: "DEEPSEEK_API_KEY".into(),
            api_key: None,
            base_url: None,
            max_results: 5,
            timeout: std::time::Duration::from_secs(15),
        };
        let names = provider_secret_env_names(&[provider("p", Some("P_KEY"))], Some(&settings));
        assert!(names.contains(&"P_KEY".to_string()));
        assert!(names.contains(&"DEEPSEEK_API_KEY".to_string()));
        assert!(names.contains(&"LEVELER_SEARCH_API_KEY".to_string()));
    }

    #[test]
    fn secret_env_names_cover_all_providers() {
        let a = provider("moonshot", Some("MOONSHOT_KEY"));
        let b = provider("deepseek", Some("DEEPSEEK_API_KEY"));
        let c = provider("keyless", None); // no api_key_env

        let names = provider_secret_env_names(&[a, b, c], None);
        assert!(names.contains(&"MOONSHOT_KEY".to_string()));
        assert!(names.contains(&"DEEPSEEK_API_KEY".to_string()));
        assert!(names.contains(&"LEVELER_SEARCH_API_KEY".to_string()));
        assert!(
            !names.iter().any(|n| n.is_empty()),
            "empty api_key_env must not produce an entry"
        );
    }

    #[test]
    fn project_config_maps_only_explicit_top_level_limits() {
        let limits = top_level_limits_from_config(&leveler_project::RunLimitsConfig {
            max_model_tokens: Some(200_000),
            max_cost_usd_micros: Some(500_000),
            max_duration_seconds: Some(7200),
            soft_limit_percent: None,
        });
        assert_eq!(limits.max_model_tokens, Some(200_000));
        assert_eq!(limits.max_cost_usd_micros, Some(500_000));
        assert_eq!(
            limits.max_duration,
            Some(std::time::Duration::from_secs(7200))
        );
        assert_eq!(limits.max_commands, None);
        assert_eq!(limits.max_modified_files, None);
    }

    #[test]
    fn project_limits_win_and_global_fills_only_omissions() {
        let project = leveler_project::RunLimitsConfig {
            max_model_tokens: Some(200_000),
            max_cost_usd_micros: None,
            max_duration_seconds: Some(7200),
            soft_limit_percent: None,
        };
        let global = crate::global_config::GlobalLimits {
            max_model_tokens: Some(999),
            max_cost_usd_micros: Some(500_000),
            max_duration_seconds: Some(1),
            soft_limit_percent: Some(90),
        };
        let merged = merge_run_limits(&project, global);
        assert_eq!(merged.max_model_tokens, Some(200_000), "project wins");
        assert_eq!(merged.max_cost_usd_micros, Some(500_000), "global fills");
        assert_eq!(merged.max_duration_seconds, Some(7200), "project wins");

        let unset = merge_run_limits(
            &leveler_project::RunLimitsConfig::default(),
            crate::global_config::GlobalLimits::default(),
        );
        assert_eq!(unset.max_model_tokens, None, "no invented hard budget");
        assert_eq!(unset.max_cost_usd_micros, None);
        assert_eq!(unset.max_duration_seconds, None);
    }
}

/// The default model-step safety ceiling for a top-level run.
///
/// One source of truth with the kernel: this is the ceiling applied when a
/// host pins none, and the value `leveler run` uses when
/// `--max-model-steps`/`--max-rounds` is absent. It is a mechanical circuit
/// breaker against a runaway model↔tool loop, deliberately an order of
/// magnitude above the measured normal range (task runs close in 9–25 model
/// steps), and it must never be lowered to "bound useful work".
pub const DEFAULT_MODEL_STEP_CEILING: u32 = leveler_agent::DEFAULT_MODEL_STEP_CEILING;

/// `--max-model-steps` → safety ceiling: absent = default, `0` = no ceiling,
/// `n` = n.
pub fn model_step_ceiling_from_flag(max_model_steps: Option<u32>) -> Option<u32> {
    match max_model_steps {
        None => Some(DEFAULT_MODEL_STEP_CEILING),
        Some(0) => None,
        Some(n) => Some(n),
    }
}

#[cfg(test)]
mod model_step_ceiling_tests {
    use super::{DEFAULT_MODEL_STEP_CEILING, model_step_ceiling_from_flag};

    #[test]
    fn the_flag_maps_to_default_no_ceiling_or_a_ceiling() {
        assert_eq!(
            model_step_ceiling_from_flag(None),
            Some(DEFAULT_MODEL_STEP_CEILING)
        );
        assert_eq!(model_step_ceiling_from_flag(Some(0)), None);
        assert_eq!(model_step_ceiling_from_flag(Some(40)), Some(40));
    }

    /// The product default must BE the kernel's ceiling: one concept, one
    /// value. (The "far above normal runs" invariant is a compile-time
    /// assertion next to the kernel constant.)
    #[test]
    fn the_product_default_is_the_kernel_ceiling() {
        assert_eq!(
            DEFAULT_MODEL_STEP_CEILING,
            leveler_agent::DEFAULT_MODEL_STEP_CEILING
        );
        assert_eq!(
            model_step_ceiling_from_flag(None),
            Some(leveler_agent::DEFAULT_MODEL_STEP_CEILING),
            "a run with no flag must still get the mechanical breaker"
        );
    }
}

#[cfg(test)]
mod user_shell_execution_tests {
    use super::Application;
    use leveler_execution::WriteScope;
    use leveler_project::Layout;

    /// `!command` is the person's own execution, not an Agent tool call. The
    /// Permission Mode's write fence and the session's network denial apply to
    /// the Agent; inheriting them here made `!sudo ...` die with
    /// `Operation not permitted` before sudo could even authenticate. The
    /// signature carries no profile/sandbox input: confinement cannot be
    /// reintroduced by a caller.
    #[test]
    fn the_user_shell_is_not_agent_confined() {
        let directory = tempfile::tempdir().unwrap();
        let app = Application::assemble(Layout::from_parts(
            directory.path().to_path_buf(),
            directory.path().join("configs"),
            directory.path().join("state"),
        ))
        .unwrap();
        let (_, request, cwd) = app.user_shell_execution("echo hi").unwrap();
        assert_eq!(
            request.write_scope,
            WriteScope::Unrestricted,
            "the user shell must not inherit the Agent write fence"
        );
        assert!(
            !request.deny_network,
            "the user shell must not inherit the Agent network denial"
        );
        assert_eq!(cwd.as_path(), directory.path());
        assert!(
            !request.unrestricted_execution,
            "the user shell must still lose provider credentials"
        );
        assert!(
            request
                .deny_env
                .iter()
                .any(|name| name == "LEVELER_SEARCH_API_KEY"),
            "the user shell must keep the provider-credential scrub"
        );
    }
}

#[cfg(test)]
mod user_terminal_execution_tests {
    use super::Application;
    use leveler_execution::WriteScope;
    use leveler_project::Layout;

    /// The interactive terminal is the person's own shell. Its request must not
    /// inherit the Agent profile's write fence or network denial, while the
    /// credential scrub and the trusted-host default stay in force.
    #[test]
    fn the_user_terminal_is_not_agent_confined() {
        let directory = tempfile::tempdir().unwrap();
        let app = Application::assemble(Layout::from_parts(
            directory.path().to_path_buf(),
            directory.path().join("configs"),
            directory.path().join("state"),
        ))
        .unwrap();
        let request = app.user_terminal_execution("/bin/zsh".into()).unwrap();
        assert_eq!(request.cwd.as_path(), directory.path());
        assert_eq!(request.program, "/bin/zsh");
        assert_eq!(request.args, vec!["-l".to_string()]);
        assert_eq!(request.write_scope, WriteScope::Unrestricted);
        assert!(!request.deny_network);
        assert!(
            !request.unrestricted_execution,
            "the user shell must still lose provider credentials"
        );
        assert!(
            request
                .deny_env
                .iter()
                .any(|name| name == "LEVELER_SEARCH_API_KEY")
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_terminal_selects_powershell_with_native_args_and_falls_back() {
        use super::{default_terminal_shell, terminal_shell_args};
        use leveler_core::EnvSnapshot;
        use std::ffi::OsString;

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("Windows");
        let powershell = root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        std::fs::create_dir_all(powershell.parent().unwrap()).unwrap();
        std::fs::write(&powershell, b"fixture").unwrap();
        let cmd = root.join(r"System32\cmd.exe");
        std::fs::write(&cmd, b"fixture").unwrap();
        let snapshot = |root: &std::path::Path, extra: Vec<(OsString, OsString)>| {
            let mut pairs = vec![
                (
                    OsString::from("SystemRoot"),
                    root.as_os_str().to_os_string(),
                ),
                (OsString::from("COMSPEC"), cmd.as_os_str().to_os_string()),
            ];
            pairs.extend(extra);
            EnvSnapshot::new(pairs, directory.path().to_path_buf(), std::env::temp_dir())
        };
        let env = snapshot(&root, vec![]);
        let selected = default_terminal_shell(&env);
        assert_eq!(selected, powershell.to_string_lossy());
        assert_eq!(terminal_shell_args(&selected), vec!["-NoLogo".to_string()]);
        assert!(terminal_shell_args(&cmd.to_string_lossy()).is_empty());

        std::fs::remove_file(&powershell).unwrap();
        let env = snapshot(&root, vec![]);
        assert_eq!(
            default_terminal_shell(&env),
            cmd.to_string_lossy(),
            "without Windows PowerShell the shell falls back to COMSPEC"
        );

        std::fs::write(&powershell, b"fixture").unwrap();
        let custom = root.join("custom-shell.exe");
        std::fs::write(&custom, b"fixture").unwrap();
        let env = snapshot(
            &root,
            vec![(OsString::from("SHELL"), custom.as_os_str().to_os_string())],
        );
        assert_eq!(
            default_terminal_shell(&env),
            powershell.to_string_lossy(),
            "a non-native SHELL override (Git Bash/MSYS) must not replace the Windows shell"
        );

        let pwsh = root.join("pwsh.exe");
        std::fs::write(&pwsh, b"fixture").unwrap();
        let env = snapshot(
            &root,
            vec![(OsString::from("SHELL"), pwsh.as_os_str().to_os_string())],
        );
        assert_eq!(
            default_terminal_shell(&env),
            pwsh.to_string_lossy(),
            "an existing native SHELL override is honoured"
        );
    }
}

#[cfg(test)]
mod canonical_work_profile_tests {
    use super::canonical_work_profile;

    #[test]
    fn every_legacy_value_maps_to_single_semantics() {
        assert_eq!(canonical_work_profile("delivery"), "single");
        assert_eq!(canonical_work_profile("balanced"), "single");
        assert_eq!(canonical_work_profile("economy"), "single");
        // Unknown values fall back to the default, never to a retired value.
        assert_eq!(canonical_work_profile("nonsense"), "single");
    }
}

#[cfg(test)]
mod manual_review_policy_tests {
    use super::combine_independent_review;
    use leveler_agent::coding::IndependentReviewPolicy;
    use leveler_project::IndependentReview;

    /// The product only reviews when a person asks. A legacy `required`
    /// setting still loads, but it must not reintroduce an automatic review at
    /// turn, goal, commit or delivery settlement.
    #[test]
    fn configured_required_never_turns_automatic_review_on() {
        for (global, project) in [
            (IndependentReview::Off, IndependentReview::Off),
            (IndependentReview::Off, IndependentReview::Required),
            (IndependentReview::Required, IndependentReview::Off),
            (IndependentReview::Required, IndependentReview::Required),
        ] {
            assert_eq!(
                combine_independent_review(global, project),
                IndependentReviewPolicy::Off
            );
        }
    }
}

#[cfg(test)]
mod file_state_lifecycle_tests {
    use super::*;

    #[test]
    fn deleting_a_session_forgets_its_file_state_but_not_other_sessions() {
        let tmp = tempfile::tempdir().unwrap();
        let layout = Layout::from_parts(
            tmp.path().join("repo"),
            tmp.path().join("configs"),
            tmp.path().join("state"),
        );
        let app = Application::assemble(layout).unwrap();
        let first = app.file_state_for(Some("session-a"));
        let again = app.file_state_for(Some("session-a"));
        assert!(std::sync::Arc::ptr_eq(&first, &again));
        let other = app.file_state_for(Some("session-b"));
        assert!(!std::sync::Arc::ptr_eq(&first, &other));

        app.forget_file_state_session("session-a");
        let recreated = app.file_state_for(Some("session-a"));
        assert!(
            !std::sync::Arc::ptr_eq(&first, &recreated),
            "a deleted session's observations must not leak into a recreated tracker"
        );
        assert!(std::sync::Arc::ptr_eq(
            &other,
            &app.file_state_for(Some("session-b"))
        ));
    }

    #[test]
    fn the_file_state_cache_is_bounded() {
        let tmp = tempfile::tempdir().unwrap();
        let layout = Layout::from_parts(
            tmp.path().join("repo"),
            tmp.path().join("configs"),
            tmp.path().join("state"),
        );
        let app = Application::assemble(layout).unwrap();
        let first = app.file_state_for(Some("session-0"));
        for index in 0..300 {
            let _ = app.file_state_for(Some(&format!("session-{index}")));
        }
        let after = app.file_state_for(Some("session-0"));
        assert!(
            !std::sync::Arc::ptr_eq(&first, &after),
            "old sessions must be evicted once the cache reaches its bound"
        );
        assert!(app.file_states.lock().unwrap().len() <= 256);
    }
}

/// The CLI and runtime must use the same desktop host and macOS identity.
#[cfg(target_os = "macos")]
pub fn companion_executable() -> Result<Option<std::path::PathBuf>, String> {
    Ok(leveler_os_helper::installed_companion()?
        .map(|app| app.join("Contents/MacOS/leveler-desktop-host")))
}

/// Public CLI/embedding entry points for MindSpace R4.1 model-native vision.
/// The Desktop/TUI paths use the same host orchestration through typed
/// protocol commands; CLI explicit-path commands share this exact code path.
pub mod mindspace_visual {
    use super::Application;
    pub use crate::mindspace::visual::{
        VisualCancelOutcome, VisualConfirmInput, VisualPlanOutcome, VisualRequestInput,
    };
    use crate::mindspace::visual::{
        VisualScope, VisualWorkerContext, analysis_views, cancel_visual_task, confirm_visual_task,
        plan_visual_analysis, run_visual_task_worker, runtime_default_model,
        vision_models_for_runtime,
    };

    pub fn models(
        app: &Application,
    ) -> (
        Vec<leveler_client_protocol::UiMindSpaceVisionModel>,
        Option<String>,
        Option<String>,
    ) {
        vision_models_for_runtime(app.mindspace())
    }

    pub fn plan_explicit(
        app: &Application,
        config: leveler_mindspace::MindSpaceConfig,
        space_id: Option<String>,
        input: VisualRequestInput,
    ) -> VisualPlanOutcome {
        let scope = VisualScope::Explicit { config, space_id };
        let registry = app.registry();
        let default = runtime_default_model(app.mindspace());
        plan_visual_analysis(&scope, registry.as_ref(), default.as_ref(), input)
    }

    pub fn confirm_explicit(
        app: &Application,
        config: leveler_mindspace::MindSpaceConfig,
        space_id: Option<String>,
        input: VisualConfirmInput,
    ) -> VisualPlanOutcome {
        let _ = app;
        let scope = VisualScope::Explicit { config, space_id };
        confirm_visual_task(&scope, input)
    }

    pub fn cancel_explicit(
        config: leveler_mindspace::MindSpaceConfig,
        space_id: Option<String>,
        asset_id: &str,
        task_id: Option<&str>,
    ) -> VisualCancelOutcome {
        let scope = VisualScope::Explicit { config, space_id };
        cancel_visual_task(&scope, asset_id, task_id)
    }

    pub fn show_explicit(
        config: leveler_mindspace::MindSpaceConfig,
        space_id: Option<String>,
        asset_id: &str,
    ) -> Result<Vec<leveler_client_protocol::UiMindSpaceVisualAnalysis>, String> {
        let scope = VisualScope::Explicit { config, space_id };
        let service = scope.open()?;
        analysis_views(&service, asset_id)
    }

    pub fn recover_explicit(
        config: leveler_mindspace::MindSpaceConfig,
        space_id: Option<String>,
    ) -> Result<
        (
            leveler_mindspace::VisualRecoveryReport,
            Vec<(String, String)>,
        ),
        String,
    > {
        let scope = VisualScope::Explicit { config, space_id };
        crate::mindspace::visual::recover_and_list_pending_tasks(&scope)
    }

    pub async fn run_explicit(
        app: &Application,
        config: leveler_mindspace::MindSpaceConfig,
        space_id: Option<String>,
        task_id: String,
    ) -> Result<(), String> {
        let scope = VisualScope::Explicit { config, space_id };
        let resolved = {
            let scope = scope.clone();
            tokio::task::spawn_blocking(move || -> Result<String, String> {
                let service = scope.open()?;
                Ok(service.space().space_id.clone())
            })
            .await
            .map_err(|error| format!("visual run task failed: {error}"))??
        };
        let db = app.open_database().await.ok();
        let ctx = VisualWorkerContext {
            scope,
            space_id: resolved,
            registry: app.registry(),
            db,
            session_id: None,
        };
        run_visual_task_worker(ctx, task_id, None).await;
        Ok(())
    }
}
