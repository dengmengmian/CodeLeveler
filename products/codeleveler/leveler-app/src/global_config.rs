//! Global, single-file user config (`~/.leveler/config.toml`).
//!
//! A machine-global resident config so `leveler` works in any directory without a
//! per-repo `configs/` bundle. It defines the default model plus one or more
//! providers/models in one compact TOML. API keys may be set via
//! `api_key_env` (environment variable name) and/or plaintext `api_key`
//! (local convenience; preferred when non-empty). It is loaded first and then
//! the repo's `configs/` bundle (if any) is merged over it, so a project can
//! still override or add models.
//!
//! Example `~/.leveler/config.toml`:
//! ```toml
//! default_model = "deepseek/deepseek-flash"
//! lang = "zh"                 # optional UI language: zh | en (LEVELER_LANG overrides)
//!
//! [ui]
//! theme = "auto"               # optional TUI theme: auto | dark | light | high-contrast
//!
//! [browser]
//! default = "chrome"           # optional: safari | chrome | edge | chromium,
//!                              # a [[browser.custom]].id, or a host candidate id.
//!                              # Unset prefers a qualified auto-selectable browser.
//! # Advanced manual browser (native app/executable; no shell command):
//! # [[browser.custom]]
//! # id = "my-browser"
//! # name = "My Browser"
//! # executable = "/absolute/path/to/browser"
//!
//! [web.search]                 # optional; search backend, independent of models
//! provider = "deepseek"        # deepseek | tavily
//! api_key_env = "DEEPSEEK_API_KEY"
//! max_results = 5              # 1–50; the tool's own count is still capped at 10
//! timeout_ms = 15000
//! # base_url = "https://api.deepseek.com/v1/tools"
//!
//! [vcs]
//! co_author = true             # optional; append the CodeLeveler commit trailer (stable, no model name)
//!
//! [update]
//! auto_update = true           # optional; check + install stable releases at start-up
//! check_interval_hours = 0     # optional; 0 = check on every start
//!
//! [storage]
//! tool_cache_max_bytes = 1073741824 # optional; cache GC budget
//! ephemeral_ttl_hours = 24          # optional; crash residue TTL
//! media_max_bytes = 2147483648      # optional soft media budget (never deletes live images)
//! media_grace_hours = 24            # optional unreferenced-image grace before a sweep
//!
//! [limits]                     # optional global budget fallbacks; project config wins
//! max_model_tokens = 2000000
//! max_cost_usd_micros = 5000000
//! max_duration_seconds = 7200
//!
//! [providers.deepseek]
//! base_url = "https://api.deepseek.com"
//! api_key_env = "DEEPSEEK_API_KEY"
//! # api_key = "sk-..."        # optional plaintext; preferred over api_key_env
//!
//! [models."deepseek-flash"]
//! provider = "deepseek"
//! context_window = 131072
//! max_output_tokens = 16384   # optional; default 8192
//! # parallel_tool_calls = false # optional: force this model serial
//! # max_parallel_tool_calls = 1 # optional known hard limit
//! # max_tool_output_bytes = 16384 # optional per-tool-result cap; default 48 KiB
//!
//! [[mcp_servers]]             # optional; external MCP tool servers
//! name = "fs"
//! command = "npx"
//! args = ["-y", "@modelcontextprotocol/server-filesystem", "/path"]
//! # env values are *names* of environment variables to forward (never secrets):
//! # env = { GITHUB_TOKEN = "GITHUB_TOKEN" }
//! ```

use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::Deserialize;
use toml_edit::{DocumentMut, value};

use leveler_model::{ModelProfile, ProtocolKind, ReasoningEffort, ReasoningStyle, ThinkingLevel};
use leveler_model_catalog::ModelConfigFile;
use leveler_provider::ProviderConfig;
use leveler_tools::mcp::McpServerConfig;
use leveler_tools::search::SearchProviderKind;

/// Distinguishes the staging files of concurrent writers in this process.
static CONFIG_STAGE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// A parser message without the source line. TOML errors otherwise quote the
/// offending line, which can contain a credential in a config the user is
/// editing; the location and the parser's own message are enough to fix it.
pub(crate) fn safe_toml_parse_error(
    text: &str,
    message: &str,
    span: Option<std::ops::Range<usize>>,
) -> String {
    let Some(span) = span else {
        return format!("TOML parse error: {message}");
    };
    let prefix = text.get(..span.start).unwrap_or("");
    let line = prefix.matches('\n').count() + 1;
    let column = prefix
        .rsplit('\n')
        .next()
        .map(|line| line.chars().count() + 1)
        .unwrap_or(1);
    format!("TOML parse error at line {line}, column {column}: {message}")
}

/// `[limits]` — user-global defaults for the top-level task budget.
///
/// A project's own `.leveler/config.yaml` value wins when set; these fill the
/// gaps for every project that does not. Every field defaults to absent, which
/// means no hard cap: the runtime never invents a spend limit on the user's
/// behalf. Units match the project config: tokens, micro-USD, seconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobalLimits {
    #[serde(default)]
    pub max_model_tokens: Option<u64>,
    #[serde(default)]
    pub max_cost_usd_micros: Option<u64>,
    #[serde(default)]
    pub max_duration_seconds: Option<u64>,
    /// Soft reminder threshold (percentage of each configured cap). A
    /// reminder only; it never stops a run and never invents a cap.
    #[serde(default)]
    pub soft_limit_percent: Option<u8>,
}

/// The parsed global config.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobalConfig {
    /// Default model reference (`provider/model`) when none is given.
    #[serde(default)]
    pub default_model: Option<String>,
    /// Default Thinking Level for every model, in CodeLeveler's own words:
    /// `auto`, `off`, `minimal`, `low`, `medium`, `high` (the default), `max`.
    ///
    /// This is the only reasoning setting a user writes. A model may override
    /// it in `[models.<id>]`, and `/thinking` overrides either for one session.
    /// The provider's own spelling (`xhigh`, a thinking budget) is capability,
    /// declared by the model entry below, and never appears here.
    #[serde(default)]
    pub thinking: Option<ThinkingLevel>,
    /// TUI language: `zh` or `en`. Overridden by `LEVELER_LANG` when set.
    #[serde(default)]
    pub lang: Option<String>,
    /// UI preferences (theme, …).
    #[serde(default)]
    ui: GlobalUi,
    /// Harness context policy for every model.
    #[serde(default)]
    context: GlobalContext,
    /// Which browser the browser capability drives.
    #[serde(default)]
    browser: GlobalBrowser,
    /// Git commit attribution. Enabled unless explicitly disabled.
    #[serde(default)]
    vcs: GlobalVcs,
    #[serde(default)]
    providers: BTreeMap<String, GlobalProvider>,
    #[serde(default)]
    models: BTreeMap<String, GlobalModel>,
    /// External MCP (Model Context Protocol) servers whose tools are exposed to
    /// the model (spawned over stdio).
    #[serde(default)]
    mcp_servers: Vec<GlobalMcpServer>,
    /// Multi-agent product settings.
    #[serde(default)]
    agents: GlobalAgents,
    /// Idle UI affordances that spend a model call on the user's behalf.
    #[serde(default)]
    assist: GlobalAssist,
    /// Self-update preferences.
    #[serde(default)]
    update: GlobalUpdate,
    /// Local storage lifecycle preferences (cache budget, ephemeral TTL).
    #[serde(default)]
    storage: GlobalStorage,
    /// Web capability settings. Search is deliberately separate from every
    /// model provider: changing the conversation model never changes it.
    #[serde(default)]
    web: GlobalWeb,
    /// Bounded automatic recovery for transient model-provider failures.
    #[serde(default)]
    retry: leveler_model::RetryBudget,
    /// Cross-session memory. Absent means Active; set `rollout = "off"` to
    /// stop capture and injection. An explicit `/remember` still writes the
    /// note the user asked for, so it survives a later re-enable.
    #[serde(default)]
    memory: GlobalMemory,
    /// Optional MindSpace knowledge foundation. Disabled unless configured.
    #[serde(default)]
    mindspace: GlobalMindspace,
    /// Resource limits applied to every project that does not set its own
    /// `.leveler/config.yaml` value. Absent means no hard budget; a long task
    /// is bounded by progress guards, not by a default spend cap.
    #[serde(default)]
    limits: GlobalLimits,
}

/// `[memory]`: the cross-session memory pipeline.
///
/// Every field is optional so the resolved [`leveler_mindspace::memory_engine::config::MemoryConfig`]
/// keeps its own defaults as the single source of truth. `rollout` is the
/// master switch: `active` (default), `off`, `record_only`, or `shadow`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlobalMemory {
    #[serde(default)]
    rollout: Option<leveler_mindspace::memory_engine::config::MemoryRollout>,
    #[serde(default)]
    capture_enabled: Option<bool>,
    #[serde(default)]
    automatic_dream_enabled: Option<bool>,
    #[serde(default)]
    manual_dream_enabled: Option<bool>,
    #[serde(default)]
    batch_dream_enabled: Option<bool>,
    #[serde(default)]
    batch_dream_max_run_secs: Option<u64>,
    #[serde(default)]
    batch_dream_max_calls_per_batch: Option<usize>,
    #[serde(default)]
    batch_dream_max_batch_note_bytes: Option<usize>,
    #[serde(default)]
    compact_index_enabled: Option<bool>,
    #[serde(default)]
    file_writes_enabled: Option<bool>,
    #[serde(default)]
    archived_retention_days: Option<u64>,
    #[serde(default)]
    job_retention_days: Option<u64>,
    /// `provider/model` for capture and Dream extraction. Unset reuses the
    /// session's model (the route the turn actually ran on).
    #[serde(default)]
    model: Option<String>,
}

impl GlobalMemory {
    fn resolve(
        self,
    ) -> (
        leveler_mindspace::memory_engine::config::MemoryConfig,
        Option<String>,
    ) {
        let defaults = leveler_mindspace::memory_engine::config::MemoryConfig::default();
        (
            leveler_mindspace::memory_engine::config::MemoryConfig {
                rollout: self.rollout.unwrap_or(defaults.rollout),
                capture_enabled: self.capture_enabled.unwrap_or(defaults.capture_enabled),
                automatic_dream_enabled: self
                    .automatic_dream_enabled
                    .unwrap_or(defaults.automatic_dream_enabled),
                manual_dream_enabled: self
                    .manual_dream_enabled
                    .unwrap_or(defaults.manual_dream_enabled),
                batch_dream_enabled: self
                    .batch_dream_enabled
                    .unwrap_or(defaults.batch_dream_enabled),
                batch_dream_max_run_secs: self
                    .batch_dream_max_run_secs
                    .unwrap_or(defaults.batch_dream_max_run_secs),
                batch_dream_max_calls_per_batch: self
                    .batch_dream_max_calls_per_batch
                    .unwrap_or(defaults.batch_dream_max_calls_per_batch),
                batch_dream_max_batch_note_bytes: self
                    .batch_dream_max_batch_note_bytes
                    .unwrap_or(defaults.batch_dream_max_batch_note_bytes),
                compact_index_enabled: self
                    .compact_index_enabled
                    .unwrap_or(defaults.compact_index_enabled),
                file_writes_enabled: self
                    .file_writes_enabled
                    .unwrap_or(defaults.file_writes_enabled),
                archived_retention_days: self
                    .archived_retention_days
                    .unwrap_or(defaults.archived_retention_days),
                job_retention_days: self
                    .job_retention_days
                    .unwrap_or(defaults.job_retention_days),
            },
            self.model
                .map(|model| model.trim().to_owned())
                .filter(|model| !model.is_empty()),
        )
    }
}

/// `[mindspace]`: optional MindSpace knowledge foundation.
///
/// An absent enable flag allows setup on the first memory write. Ordinary
/// startup never creates a Vault or state, and explicit choices are sticky.
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlobalMindspace {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    vault_path: Option<std::path::PathBuf>,
    #[serde(default)]
    state_path: Option<std::path::PathBuf>,
    /// Explicit Project Space binding for this workspace's first use.
    #[serde(default)]
    space_id: Option<String>,
    #[serde(default)]
    auto_capture: Option<bool>,
    #[serde(default)]
    auto_dream: Option<bool>,
    #[serde(default)]
    dream_min_pending: Option<usize>,
    #[serde(default)]
    idle_secs: Option<u64>,
    #[serde(default)]
    recall_limit: Option<usize>,
    #[serde(default)]
    recall_max_bytes: Option<usize>,
    #[serde(default)]
    retrieval_mode: Option<leveler_mindspace::RetrievalMode>,
    #[serde(default)]
    embedding_model_dir: Option<std::path::PathBuf>,
}

impl GlobalMindspace {
    fn resolve(self) -> crate::mindspace::MindSpaceSettings {
        let defaults = crate::mindspace::MindSpaceSettings::default();
        crate::mindspace::MindSpaceSettings {
            enabled: self.enabled.unwrap_or(defaults.enabled),
            initialize_on_write: self.enabled.is_none() && self.space_id.is_none(),
            vault_path: self.vault_path,
            state_path: self.state_path,
            space_id: self
                .space_id
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty()),
            auto_capture: self.auto_capture.unwrap_or(defaults.auto_capture),
            auto_dream: self.auto_dream.unwrap_or(defaults.auto_dream),
            dream_min_pending: self.dream_min_pending.unwrap_or(defaults.dream_min_pending),
            idle_secs: self.idle_secs.unwrap_or(defaults.idle_secs),
            recall_limit: self.recall_limit.unwrap_or(defaults.recall_limit),
            recall_max_bytes: self.recall_max_bytes.unwrap_or(defaults.recall_max_bytes),
            retrieval_mode: self.retrieval_mode.unwrap_or(defaults.retrieval_mode),
            embedding_model_dir: self.embedding_model_dir,
        }
    }
}

/// `[storage]`. Bounds on what CodeLeveler may reclaim from its own home.
/// Absent fields fall back to the built-in policy in `leveler-project::hygiene`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlobalStorage {
    /// Maximum bytes for `cache/tools` before the GC reclaims oldest-first.
    #[serde(default)]
    tool_cache_max_bytes: Option<u64>,
    /// Hours a crash-orphaned ephemeral run must sit before it is reclaimed.
    #[serde(default)]
    ephemeral_ttl_hours: Option<u64>,
    /// Soft budget for `<state_dir>/media`. Reachable objects are never
    /// deleted to meet it; exceeding it is reported and asks the user to
    /// remove sessions. Absent uses the built-in 2 GiB policy.
    #[serde(default)]
    media_max_bytes: Option<u64>,
    /// Hours an unreferenced media object must sit before a sweep may remove
    /// it. Protects a just-staged attachment with no durable reference yet.
    /// Absent uses the built-in 24-hour window.
    #[serde(default)]
    media_grace_hours: Option<u64>,
}

/// `[update]`. Whether CodeLeveler keeps itself current, and how often it
/// checks. Two fields, no channel: only the stable GitHub release is tracked.
///
/// `auto_update` is on by default. A normal installation keeps itself on the
/// latest stable release; package-manager users can explicitly opt out with
/// `[update] auto_update = false`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlobalUpdate {
    /// Check for (and install) a newer stable release at start-up.
    #[serde(default = "default_true")]
    auto_update: bool,
    /// Hours between successful checks; `0` checks on every start.
    #[serde(default = "default_check_interval_hours")]
    check_interval_hours: u64,
}

impl Default for GlobalUpdate {
    fn default() -> Self {
        Self {
            auto_update: true,
            check_interval_hours: 0,
        }
    }
}

fn default_check_interval_hours() -> u64 {
    0
}

/// `[web]`. Today one child: the search backend.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlobalWeb {
    #[serde(default)]
    search: Option<GlobalWebSearch>,
}

/// `[web.search]`. The search backend is chosen here, independently of
/// `[providers.*]`: a model gateway URL is never a search endpoint.
///
/// This section is the ONLY way to enable web search. Absent means
/// `web_search` is unavailable; there is no environment-only legacy fallback.
/// A present table is the explicit opt-in that authorizes paid search requests.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlobalWebSearch {
    /// `deepseek` | `tavily`.
    provider: String,
    /// Environment variable holding the provider key. Defaults to
    /// `DEEPSEEK_API_KEY` for DeepSeek and `LEVELER_SEARCH_API_KEY` for Tavily.
    #[serde(default)]
    api_key_env: Option<String>,
    /// Preferred over the environment variable when non-empty.
    #[serde(default)]
    api_key: Option<SearchApiKey>,
    /// Search API base including the path prefix, excluding `/search`.
    #[serde(default)]
    base_url: Option<String>,
    /// Provider-side result bound (1–50).
    #[serde(default)]
    max_results: Option<usize>,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

/// The resolved `[web.search]` settings the runtime consumes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchSettings {
    pub provider: SearchProviderKind,
    pub api_key_env: String,
    pub(crate) api_key: Option<SearchApiKey>,
    pub base_url: Option<String>,
    pub max_results: usize,
    pub timeout: Duration,
}

impl WebSearchSettings {
    /// Whether the effective credential comes from `[web.search].api_key`.
    /// Diagnostics report its presence without exposing the value.
    pub fn has_configured_api_key(&self) -> bool {
        self.configured_api_key().is_some()
    }

    pub(crate) fn configured_api_key(&self) -> Option<&str> {
        self.api_key.as_ref().map(|key| key.0.as_str())
    }
}

#[derive(Clone, Deserialize, PartialEq, Eq)]
pub(crate) struct SearchApiKey(String);

impl std::fmt::Debug for SearchApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}

/// `[assist]`. The two idle, automatic model calls the UI makes on the user's
/// behalf. Both are pure UX; turning one off removes the call entirely and
/// never changes a turn's work. Explicit `/btw`, `/compact` and recap commands
/// the user types are NOT controlled here — they run only because the user
/// asked for them.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlobalAssist {
    /// Predict the user's likely next message while they are idle.
    #[serde(default = "default_true")]
    prompt_suggestions: bool,
    /// A one-line recap after each successful turn.
    #[serde(default = "default_true")]
    away_summary: bool,
}

impl Default for GlobalAssist {
    fn default() -> Self {
        Self {
            prompt_suggestions: true,
            away_summary: true,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlobalAgents {
    /// Advertise `spawn_agent` (default true).
    #[serde(default = "default_true")]
    delegation: bool,
    /// When the harness launches an independent reviewer. Default `auto`.
    #[serde(default)]
    independent_review: leveler_project::IndependentReview,
    /// Cross-model completion judge: `provider/model` used by the Completion
    /// Reconciliation Gate. Unset = the executor's own model.
    #[serde(default)]
    completion_judge_model: Option<String>,
    /// Legacy: the completion-reconciliation gate this bounded was deleted.
    /// Still accepted so an existing config file loads, and ignored.
    #[serde(default)]
    completion_judge_timeout_seconds: Option<u64>,
}

impl Default for GlobalAgents {
    fn default() -> Self {
        Self {
            delegation: true,
            independent_review: leveler_project::IndependentReview::default(),
            completion_judge_model: None,
            completion_judge_timeout_seconds: None,
        }
    }
}

/// A program path, never a shell command: absolute, bounded, no control bytes.
fn validate_absolute_program_path(value: &str, field: &str) -> Result<(), GlobalConfigError> {
    let trimmed = value.trim();
    let path = std::path::Path::new(trimmed);
    if trimmed.is_empty()
        || trimmed.len() > 4096
        || trimmed.chars().any(char::is_control)
        || !path.is_absolute()
        || trimmed.contains('\0')
    {
        return Err(GlobalConfigError::Parse(format!(
            "{field} must be an absolute executable path (no shell command); got `{value}`"
        )));
    }
    Ok(())
}

/// Host candidate ids are `prefix:hex` (preset/unknown/manual) or the legacy
/// PATH form `path-<product>-<hex>`. Paths and commands never match.
fn is_candidate_id(value: &str) -> bool {
    let is_hex = |s: &str| s.len() >= 8 && s.chars().all(|c| c.is_ascii_hexdigit());
    let prefix_ok = |s: &str| {
        !s.is_empty()
            && s.len() <= 80
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if let Some((prefix, hash)) = value.split_once(':') {
        return prefix_ok(prefix) && is_hex(hash);
    }
    for product in ["chrome", "edge", "chromium", "safari"] {
        if let Some(rest) = value.strip_prefix(&format!("path-{product}-")) {
            return is_hex(rest);
        }
    }
    false
}

/// `[browser]`. One key: which browser to drive.
///
/// Unset lets the host choose the first installed browser with the CDP
/// observation surface, in the stable Chrome, Edge, Chromium order. Safari is
/// opt-in because its WebDriver session cannot expose console, page-error, or
/// network inspection.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlobalBrowser {
    /// Built-in product id, a custom id from `[[browser.custom]]`, or a host
    /// candidate id (`prefix:hash`).
    #[serde(default)]
    default: Option<String>,
    /// Advanced manual browser definitions. The executable is always an
    /// absolute program path: no shell command, arguments or profile path.
    #[serde(default)]
    custom: Vec<GlobalCustomBrowser>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlobalCustomBrowser {
    id: String,
    name: String,
    executable: String,
    #[serde(default)]
    application: Option<String>,
}

/// `[context]`. Harness context policy for EVERY model.
///
/// The share is a percentage of the model's EFFECTIVE INPUT CAPACITY
/// (`context_window − completion reservation − safety headroom`), so one
/// number serves a 32K and a 1M route: no model needs its own threshold and no
/// provider computes one. A model entry may override it with
/// `soft_compaction_percent`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlobalContext {
    /// Soft compaction percent of the effective input capacity. Unset → the
    /// product default (`DEFAULT_CONTEXT_SOFT_PERCENT`).
    #[serde(default)]
    soft_percent: Option<u8>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlobalUi {
    /// TUI theme id: `auto` | `dark` | `light` | `high-contrast`.
    #[serde(default)]
    theme: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlobalVcs {
    #[serde(default = "default_true")]
    co_author: bool,
}

impl Default for GlobalVcs {
    fn default() -> Self {
        Self { co_author: true }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlobalMcpServer {
    name: String,
    /// Stdio launch program. Absent for a Streamable HTTP server.
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    /// `stdio` (default when `command` is set) or `streamable_http` / `http`.
    #[serde(default)]
    transport: Option<String>,
    /// Streamable HTTP endpoint. Absent for a stdio server.
    #[serde(default)]
    url: Option<String>,
    /// Header name → environment variable name. Values are resolved at load.
    #[serde(default)]
    headers: BTreeMap<String, String>,
    /// Environment variable holding a bearer token, without the `Bearer ` prefix.
    #[serde(default)]
    bearer_token_env: Option<String>,
    /// Whether the runtime should connect this server. Absent means enabled;
    /// a disabled entry stays configured and visible in `/mcp`.
    #[serde(default = "default_true")]
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GlobalProvider {
    /// Wire protocol. Absent inherits the embedded provider preset (or
    /// `openai_chat` for a custom provider).
    #[serde(default)]
    protocol: Option<String>,
    /// Endpoint. Absent inherits the embedded official preset; a custom
    /// provider must declare one.
    #[serde(default)]
    base_url: Option<String>,
    /// Name of an environment variable holding the API key.
    #[serde(default)]
    api_key_env: Option<String>,
    /// Optional plaintext API key (local convenience). Preferred over
    /// `api_key_env` when non-empty.
    #[serde(default)]
    api_key: Option<String>,
    /// Extra HTTP headers sent with every request to *this* provider only
    /// (e.g. a `user-agent` an endpoint gates on). Empty → nothing extra.
    #[serde(default)]
    headers: BTreeMap<String, String>,
    /// Request/stream timeouts. Compact-config users previously could NOT
    /// raise these off the tight defaults (60 s idle-read doubles as the
    /// time-to-first-header budget for huge continuation transcripts — a
    /// contributor to R006's window-boundary timeout, R6-P3).
    #[serde(default)]
    timeouts: Option<leveler_provider::Timeouts>,
}

impl std::fmt::Debug for GlobalProvider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GlobalProvider")
            .field("protocol", &self.protocol)
            .field("base_url", &self.base_url)
            .field("api_key_env", &self.api_key_env)
            .field(
                "api_key",
                &self
                    .api_key
                    .as_ref()
                    .map(|_| leveler_core::SECRET_PLACEHOLDER),
            )
            .field("headers", &self.headers.keys().collect::<Vec<_>>())
            .field("timeouts", &self.timeouts)
            .finish()
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GlobalModel {
    /// Owning provider. May be omitted when the table id matches `default_model`
    /// or an embedded preset whose provider is configured (the spec's
    /// single-field override form).
    #[serde(default)]
    provider: Option<String>,
    /// Provider-side model id; defaults to the table key.
    #[serde(default)]
    model_id: Option<String>,
    /// Explicit mapping to an embedded canonical model preset. Needed only when
    /// a gateway's model id does not exactly match any built-in id or alias.
    #[serde(default, alias = "canonical")]
    canonical_model: Option<String>,
    #[serde(default)]
    protocol: Option<String>,
    /// Factual model capabilities. Every field is optional: absent inherits the
    /// embedded preset for the exact model id, then endpoint discovery, then
    /// the documented safe default. An explicit `false` overrides an inherited
    /// `true`.
    #[serde(default)]
    streaming: Option<bool>,
    #[serde(default)]
    tool_calling: Option<bool>,
    /// Absent leaves the provider's native parallel-call behavior alone; an
    /// explicit `false` forces serial calls.
    #[serde(default)]
    parallel_tool_calls: Option<bool>,
    #[serde(default)]
    structured_output: Option<bool>,
    #[serde(default)]
    vision: Option<bool>,
    #[serde(default)]
    reasoning: Option<bool>,
    /// How to request reasoning, including explicit adaptive or budgeted
    /// thinking on Messages routes. Absent inherits the preset (or sends no
    /// reasoning field for an unknown model).
    #[serde(default)]
    reasoning_style: Option<ReasoningStyle>,
    /// Native efforts this model accepts. Absent inherits the preset; an
    /// explicit empty list is honored as written.
    #[serde(default)]
    supported_efforts: Option<Vec<ReasoningEffort>>,
    /// Whether the route keeps its earlier turns' thinking available to the
    /// model (`thinking: {type: "enabled", clear_thinking: false}`). Absent
    /// inherits the preset; `false` overrides an inherited `true`.
    #[serde(default)]
    preserved_thinking: Option<bool>,
    /// Whether the route always thinks and cannot be told to stop.
    #[serde(default)]
    forced: Option<bool>,
    /// RETIRED. Per-model system prompts were removed; every model shares the
    /// one CodeLeveler base prompt (`domains/coding/leveler-agent/prompts/base.md`).
    /// The field exists only so an old config still parses: it is never read,
    /// and [`GlobalConfig::retired_model_instructions`] lets `doctor` say so
    /// instead of ignoring it silently.
    #[serde(default)]
    instructions: Option<toml::Value>,
    /// CodeLeveler default: `minimal` | `low` | `medium` | `high` | `xhigh` | `max`.
    /// This is **not** the provider default. Absent inherits the preset.
    ///
    /// This is the route's spelling of the level, kept for the model registry
    /// that ships with the binary. A user writes [`GlobalModel::thinking`]
    /// instead, which names the level rather than the string a provider reads.
    #[serde(default)]
    reasoning_effort: Option<ReasoningEffort>,
    /// This model's Thinking Level, overriding the global `thinking`. Absent →
    /// the global default.
    #[serde(default)]
    pub thinking: Option<ThinkingLevel>,
    #[serde(default)]
    context_window: Option<u32>,
    /// Usable context before compaction. Absent inherits the preset, else half
    /// the effective window.
    #[serde(default)]
    reliable_context: Option<u32>,
    /// Optional gateway pricing (USD per million tokens) for eval cost
    /// accounting: `pricing: { input_usd_per_mtok = 0.27, output_usd_per_mtok = 1.10 }`.
    /// Omit and no cost is ever computed.
    #[serde(default)]
    pricing: Option<leveler_model::ModelPricing>,
    /// Max output tokens per request. Absent inherits the preset, else 8192.
    #[serde(default)]
    max_output_tokens: Option<u32>,
    /// Provider-published maximum input tokens, when official docs state it
    /// separately from the total context window. Absent inherits the preset.
    #[serde(default)]
    max_input_tokens: Option<u32>,
    #[serde(default)]
    max_tool_schema_bytes: Option<usize>,
    /// Known provider/model limit. Zero means unspecified when parallel tool
    /// calls are supported; non-parallel models default to one.
    #[serde(default)]
    max_parallel_tool_calls: Option<usize>,
    /// Per-tool-result byte budget fed to the executor's central output cap.
    /// Omitted → 48 KiB.
    #[serde(default)]
    max_tool_output_bytes: Option<usize>,
    /// This model's SOFT compaction percent, overriding `[context].soft_percent`.
    #[serde(default)]
    soft_compaction_percent: Option<u8>,
    /// Whether the provider accepts a caller-chosen `temperature`. Absent
    /// inherits the preset (true for an unknown model).
    #[serde(default)]
    supports_temperature: Option<bool>,
    /// Whether the provider accepts a forced `tool_choice` while thinking mode
    /// is active. Absent inherits the preset (true for an unknown model).
    #[serde(default)]
    thinking_supports_forced_tool_choice: Option<bool>,
    /// Whether the provider accepts a forced `tool_choice` at all. Absent
    /// inherits the preset (true for an unknown model).
    #[serde(default)]
    supports_forced_tool_choice: Option<bool>,
    /// Whether, and in which request shapes, historical assistant reasoning
    /// is replayed to this provider. Absent leaves the decision to the route's
    /// model family and then to the conservative `never` default.
    #[serde(
        default,
        alias = "passback_reasoning_content",
        deserialize_with = "leveler_model::profile::deserialize_reasoning_replay_scope"
    )]
    reasoning_replay_scope: Option<leveler_model::ReasoningReplayScope>,
    /// Whether a replayed assistant turn must carry the `reasoning_content`
    /// key even when it captured no reasoning. Absent leaves the decision to
    /// the route's model family.
    #[serde(default)]
    reasoning_content_key_required: Option<bool>,
    /// Whether the route accepts explicit prompt-cache breakpoints
    /// (`cache_control` on content blocks). Absent inherits the preset.
    #[serde(default)]
    prompt_cache_control: Option<bool>,
    /// Whether the route accepts a mid-conversation `role: "system"` message
    /// inside `messages`. Absent inherits the preset.
    #[serde(default)]
    mid_conversation_system: Option<bool>,
}

impl GlobalModel {
    fn overlay(&self, provider: String) -> crate::model_resolver::ModelOverlay {
        crate::model_resolver::ModelOverlay {
            provider,
            model_id: self.model_id.clone(),
            canonical_model: self.canonical_model.clone(),
            protocol: self.protocol.clone(),
            streaming: self.streaming,
            tool_calling: self.tool_calling,
            parallel_tool_calls: self.parallel_tool_calls,
            structured_output: self.structured_output,
            vision: self.vision,
            reasoning: self.reasoning,
            reasoning_style: self.reasoning_style,
            supported_efforts: self.supported_efforts.clone(),
            preserved_thinking: self.preserved_thinking,
            forced: self.forced,
            reasoning_effort: self.reasoning_effort,
            thinking: self.thinking,
            context_window: self.context_window,
            reliable_context: self.reliable_context,
            pricing: self.pricing,
            max_output_tokens: self.max_output_tokens,
            max_input_tokens: self.max_input_tokens,
            max_tool_schema_bytes: self.max_tool_schema_bytes,
            max_parallel_tool_calls: self.max_parallel_tool_calls,
            max_tool_output_bytes: self.max_tool_output_bytes,
            supports_temperature: self.supports_temperature,
            thinking_supports_forced_tool_choice: self.thinking_supports_forced_tool_choice,
            supports_forced_tool_choice: self.supports_forced_tool_choice,
            reasoning_replay_scope: self.reasoning_replay_scope,
            reasoning_content_key_required: self.reasoning_content_key_required,
            prompt_cache_control: self.prompt_cache_control,
            mid_conversation_system: self.mid_conversation_system,
        }
    }
}

impl GlobalProvider {
    fn overlay(&self) -> crate::model_resolver::ProviderOverlay {
        crate::model_resolver::ProviderOverlay {
            protocol: self.protocol.clone(),
            base_url: self.base_url.clone(),
            api_key_env: self.api_key_env.clone(),
            api_key: self.api_key.clone(),
            headers: self.headers.clone(),
            timeouts: self.timeouts,
        }
    }
}

fn default_true() -> bool {
    true
}

/// The bundle a [`GlobalConfig`] expands into.
#[derive(Debug)]
pub struct GlobalBundle {
    pub providers: Vec<ProviderConfig>,
    pub models: Vec<ModelConfigFile>,
    /// Per-field source of every resolved model, keyed `provider/model`.
    pub model_provenance: BTreeMap<String, crate::model_resolver::ModelProvenance>,
    pub default_model: Option<String>,
    pub lang: Option<String>,
    /// TUI theme id from `[ui].theme`, if set.
    pub theme: Option<String>,
    pub vcs_co_author: bool,
    pub mcp_servers: Vec<McpServerConfig>,
    /// Multi-agent: advertise `spawn_agent` when true (default).
    pub agents_delegation: bool,
    /// Whether the harness launches an independent reviewer (default Off).
    pub agents_independent_review: leveler_project::IndependentReview,
    /// `[browser].default`, parsed after validation rejects unrecognised values.
    pub browser_default: Option<leveler_browser::BrowserProduct>,
    /// Complete browser configuration: default selector plus manual browsers.
    pub browser: leveler_browser::BrowserConfiguration,
    /// Idle automatic affordances the user may switch off.
    pub assist_prompt_suggestions: bool,
    pub assist_away_summary: bool,
    /// Harness context policy: the global soft compaction percent, when set.
    pub context_soft_percent: Option<u8>,
    /// Per-model soft compaction percent, keyed by the table id as written
    /// (`[models.<id>].soft_compaction_percent`).
    pub model_soft_percent: Vec<(String, u8)>,
    /// `[web.search]`, resolved. `None` means web search is unavailable.
    pub web_search: Option<WebSearchSettings>,
    /// `[retry]`: the bounded recovery budget for one logical model request.
    pub retry: leveler_model::RetryBudget,
    /// `[memory]`, resolved. Active unless the user opts out.
    pub memory: leveler_mindspace::memory_engine::config::MemoryConfig,
    /// `[memory].model`: the route for capture and Dream extraction.
    pub memory_model: Option<String>,
    /// `[mindspace]`, resolved. Disabled unless explicitly enabled.
    pub(crate) mindspace: crate::mindspace::MindSpaceSettings,
}

/// A typed error from loading the global config, so callers and tests can tell
/// MCP secret rejections apart from ordinary parse failures.
#[derive(Debug, thiserror::Error)]
pub enum GlobalConfigError {
    #[error("{0}")]
    Parse(String),
    #[error(
        "global config MCP server `{server}` env `{key}` stores a plaintext secret; replace the value with an environment variable name reference (e.g. `{key} = \"{key}\"`)"
    )]
    McpSecretInConfig { server: String, key: String },
    #[error(
        "global config MCP server `{server}` env `{key}` must be a string UPPER_SNAKE environment variable name reference (e.g. `{key} = \"{key}\"`)"
    )]
    McpEnvNotString { server: String, key: String },
    #[error("global config MCP server `{server}`: {reason}")]
    McpInvalid { server: String, reason: String },
    #[error("{0}")]
    Write(String),
}
impl GlobalConfig {
    /// The config path: `<leveler-home>/config.toml`, or `None` when no home is
    /// known. Home resolution (incl. the Windows `USERPROFILE` fallback) is
    /// shared via [`leveler_core::leveler_home_dir_from`].
    pub fn path() -> Option<PathBuf> {
        leveler_core::leveler_home_dir_from(|k| std::env::var_os(k))
            .map(|root| leveler_core::LevelerHome::from_root(root).config_file())
    }

    /// Persist `default_model` in the user's config, preserving the rest of
    /// the document (comments, key order, unrelated tables) via `toml_edit`.
    ///
    /// This is the ONE write path for the persisted default model. It must only
    /// be reached from a user's explicit "use this model from now on" action —
    /// never from a runtime fallback, a retry, or a session-scoped override.
    /// Those only change the active session (see `ClientCommand::SelectModel`)
    /// and must not rewrite what the user starts with next time.
    pub fn save_default_model(model: &leveler_model::ModelRef) -> Result<(), GlobalConfigError> {
        let path = Self::path().ok_or_else(|| {
            GlobalConfigError::Write("no config path (set HOME or LEVELER_HOME)".to_string())
        })?;
        Self::save_default_model_at(&path, model)
    }

    /// [`Self::save_default_model`] against an explicit path (tests).
    pub fn save_default_model_at(
        path: &std::path::Path,
        model: &leveler_model::ModelRef,
    ) -> Result<(), GlobalConfigError> {
        // The default-model edit shares the config lock with MCP, provider and
        // search writes; the candidate is validated before it replaces the
        // file, so another writer cannot be half-overwritten.
        let model = model.to_string();
        let result = crate::config_edit::edit(
            path,
            |doc| {
                doc["default_model"] = value(model.clone());
                Ok(())
            },
            |candidate| {
                Self::from_toml_str(candidate)
                    .map(|_| ())
                    .map_err(|error| GlobalConfigError::Write(error.to_string()))
            },
        );
        match result {
            Ok(()) => Ok(()),
            Err(crate::config_edit::EditError::Apply(error)
            | crate::config_edit::EditError::Validate(error)) => Err(error),
            Err(crate::config_edit::EditError::Parse(message)) => {
                Err(GlobalConfigError::Write(format!("config is not valid TOML: {message}")))
            }
            Err(crate::config_edit::EditError::Io(error)) => {
                Err(GlobalConfigError::Write(error))
            }
            Err(crate::config_edit::EditError::ConcurrentModification) => {
                Err(GlobalConfigError::Write(
                    "the configuration kept changing while it was being updated; nothing was written"
                        .into(),
                ))
            }
        }
    }

    /// Resolve only the settings needed to re-check a write under the config lock.
    pub(crate) fn memory_settings(
        self,
    ) -> (
        leveler_mindspace::memory_engine::config::MemoryConfig,
        crate::mindspace::MindSpaceSettings,
    ) {
        let mut memory = self.memory.resolve().0;
        let mut mindspace = self.mindspace.resolve();
        reconcile_memory_and_mindspace_policy(&mut memory, &mut mindspace);
        (memory, mindspace)
    }

    /// Resolve the global `[mindspace]` settings to the same authoritative
    /// path rules used by the Runtime: explicit paths win, absent paths use
    /// the product defaults (`~/Documents/leveler-mindspace` and
    /// `<LevelerHome>/mindspace`). Relative explicit paths stay inside the
    /// Leveler home, matching `MindSpaceRuntime::resolve_config_path`.
    pub fn mindspace_config(&self, home_root: &Path) -> leveler_mindspace::MindSpaceConfig {
        let settings = self.mindspace.clone().resolve();
        let resolve = |path: Option<PathBuf>, fallback: PathBuf| -> PathBuf {
            match path {
                Some(path) if path.is_absolute() => path,
                Some(path) => home_root.join(path),
                None => fallback,
            }
        };
        let defaults = leveler_mindspace::MindSpaceConfig::default();
        leveler_mindspace::MindSpaceConfig {
            enabled: settings.enabled,
            vault_path: resolve(
                settings.vault_path,
                leveler_mindspace::config::default_vault_path(),
            ),
            state_path: resolve(settings.state_path, home_root.join("mindspace")),
            ..defaults
        }
    }

    /// Load the global config, or an empty one if the file is absent. A present
    /// but malformed file is a hard error (never silently ignored).
    pub fn load() -> Result<Self, GlobalConfigError> {
        let Some(path) = Self::path() else {
            return Ok(Self::default());
        };
        Self::load_from_file(&path)
    }

    /// Load the global config from an explicit file path (missing file means
    /// defaults). Used by product hosts whose home is explicit, so config
    /// resolution cannot drift from the validated `LEVELER_HOME`.
    pub fn load_from_file(path: &Path) -> Result<Self, GlobalConfigError> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::from_toml_str(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(GlobalConfigError::Parse(format!("{}: {e}", path.display()))),
        }
    }

    /// Parse global config from TOML text. Model and search API keys may be set
    /// in `api_key` or referenced through `api_key_env`. MCP `env`
    /// values must still be env-name references (never raw secrets).
    pub fn from_toml_str(text: &str) -> Result<Self, GlobalConfigError> {
        let value: toml::Value = toml::from_str(text).map_err(|error| {
            GlobalConfigError::Parse(safe_toml_parse_error(text, error.message(), error.span()))
        })?;
        reject_mcp_env_secrets(&value)?;
        reject_mcp_transport(&value)?;
        let cfg: Self = toml::from_str(text).map_err(|error| {
            GlobalConfigError::Parse(safe_toml_parse_error(text, error.message(), error.span()))
        })?;
        cfg.validate_browser()?;
        cfg.validate_providers()?;
        cfg.validate_reasoning()?;
        cfg.validate_context_soft_percent()?;
        cfg.validate_web_search()?;
        Ok(cfg)
    }

    /// A soft percent is a share of the effective input capacity. Out of range
    /// is a misdeclaration, not a preference: below 1 there is no threshold and
    /// above 100 would claim a bound past the hard capacity. Named at load, per
    /// model, where the user can see which entry is wrong.
    fn validate_context_soft_percent(&self) -> Result<(), GlobalConfigError> {
        if let Some(percent) = self.context.soft_percent
            && let Err(reason) =
                leveler_agent::coding::policy::validate_context_soft_percent(percent)
        {
            return Err(GlobalConfigError::Parse(format!("[context] {reason}")));
        }
        for (id, model) in &self.models {
            if let Some(percent) = model.soft_compaction_percent
                && let Err(reason) =
                    leveler_agent::coding::policy::validate_context_soft_percent(percent)
            {
                return Err(GlobalConfigError::Parse(format!(
                    "model `{id}` soft_compaction_percent: {reason}"
                )));
            }
        }
        Ok(())
    }

    /// The SOFT compaction percent to use for `model`: its own entry first, then
    /// `[context].soft_percent`. `None` leaves the product default in force.
    ///
    /// Accepts `provider/model` or the bare table id, like
    /// [`Self::context_window_for`].
    pub fn soft_percent_for(&self, model: &str) -> Option<u8> {
        let id = model
            .rsplit_once('/')
            .map(|(_, name)| name)
            .unwrap_or(model);
        self.models
            .get(id)
            .and_then(|entry| entry.soft_compaction_percent)
            .or(self.context.soft_percent)
    }

    /// `[web.search]` is an explicit backend choice, so a misspelling or an
    /// out-of-range bound is named at load instead of silently disabling
    /// search (or, worse, spending against the wrong provider).
    fn validate_web_search(&self) -> Result<(), GlobalConfigError> {
        let Some(search) = &self.web.search else {
            return Ok(());
        };
        if SearchProviderKind::parse(&search.provider).is_none() {
            return Err(GlobalConfigError::Parse(format!(
                "[web.search].provider must be deepseek or tavily; got `{}`",
                search.provider
            )));
        }
        if let Some(max_results) = search.max_results
            && !(1..=leveler_tools::search::DEEPSEEK_MAX_RESULTS).contains(&max_results)
        {
            return Err(GlobalConfigError::Parse(format!(
                "[web.search].max_results must be between 1 and {}; got {max_results}",
                leveler_tools::search::DEEPSEEK_MAX_RESULTS
            )));
        }
        if let Some(timeout_ms) = search.timeout_ms
            && !(1..=600_000).contains(&timeout_ms)
        {
            return Err(GlobalConfigError::Parse(format!(
                "[web.search].timeout_ms must be between 1 and 600000; got {timeout_ms}"
            )));
        }
        if let Some(name) = &search.api_key_env
            && name.trim().is_empty()
        {
            return Err(GlobalConfigError::Parse(
                "[web.search].api_key_env must not be blank".into(),
            ));
        }
        if let Some(base_url) = &search.base_url {
            let value = base_url.trim();
            if !(value.starts_with("http://") || value.starts_with("https://"))
                || value
                    .split_once("://")
                    .is_none_or(|(_, rest)| rest.is_empty())
            {
                return Err(GlobalConfigError::Parse(format!(
                    "[web.search].base_url must be an absolute http(s) URL; got `{base_url}`"
                )));
            }
        }
        Ok(())
    }

    fn validate_browser(&self) -> Result<(), GlobalConfigError> {
        let mut ids = std::collections::BTreeSet::new();
        for entry in &self.browser.custom {
            let id = entry.id.trim();
            if id.is_empty()
                || id.len() > 64
                || !id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            {
                return Err(GlobalConfigError::Parse(format!(
                    "[[browser.custom]].id must be 1-64 characters of [A-Za-z0-9._-]; got `{}`",
                    entry.id
                )));
            }
            if leveler_browser::BrowserProduct::parse(id).is_some() || id.contains(':') {
                return Err(GlobalConfigError::Parse(format!(
                    "[[browser.custom]].id `{id}` must not shadow a built-in product or candidate id"
                )));
            }
            if !ids.insert(id.to_string()) {
                return Err(GlobalConfigError::Parse(format!(
                    "duplicate [[browser.custom]].id `{id}`"
                )));
            }
            let name = entry.name.trim();
            if name.is_empty() || name.len() > 120 || name.chars().any(char::is_control) {
                return Err(GlobalConfigError::Parse(format!(
                    "[[browser.custom]] `{id}` needs a 1-120 character name without control characters"
                )));
            }
            validate_absolute_program_path(&entry.executable, "[browser.custom].executable")?;
            if let Some(application) = &entry.application {
                validate_absolute_program_path(application, "[browser.custom].application")?;
            }
        }
        if let Some(value) = self.browser.default.as_deref() {
            let value = value.trim();
            if value.is_empty() || value.len() > 160 || value.chars().any(char::is_control) {
                return Err(GlobalConfigError::Parse(
                    "[browser].default must be a non-empty browser id".into(),
                ));
            }
            let builtin = leveler_browser::BrowserProduct::parse(value).is_some();
            let custom = ids.contains(value);
            if !builtin && !custom && !is_candidate_id(value) {
                return Err(GlobalConfigError::Parse(format!(
                    "[browser].default must be safari, chrome, edge, chromium, a configured [[browser.custom]].id, or a discovered candidate id; got `{value}`"
                )));
            }
        }
        Ok(())
    }

    /// Validated browser configuration consumed by the capability handle.
    pub fn browser_configuration(&self) -> leveler_browser::BrowserConfiguration {
        leveler_browser::BrowserConfiguration {
            default: self
                .browser
                .default
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string),
            custom: self
                .browser
                .custom
                .iter()
                .map(|entry| leveler_browser::CustomBrowser {
                    id: entry.id.trim().to_string(),
                    name: entry.name.trim().to_string(),
                    executable: std::path::PathBuf::from(entry.executable.trim()),
                    application_path: entry
                        .application
                        .as_deref()
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(std::path::PathBuf::from),
                })
                .collect(),
        }
    }

    /// A custom provider must declare its endpoint. A built-in provider may
    /// omit `base_url` (and `protocol`) and inherit the embedded official
    /// preset.
    fn validate_providers(&self) -> Result<(), GlobalConfigError> {
        for (id, provider) in &self.providers {
            if provider.base_url.is_none() && leveler_model_catalog::builtin_provider(id).is_none()
            {
                return Err(GlobalConfigError::Parse(format!(
                    "provider `{id}` is not a built-in provider and has no base_url; \
                     set base_url in [providers.{id}]"
                )));
            }
        }
        Ok(())
    }

    fn provider_overlays(&self) -> BTreeMap<String, crate::model_resolver::ProviderOverlay> {
        self.providers
            .iter()
            .map(|(id, provider)| (id.clone(), provider.overlay()))
            .collect()
    }

    fn model_overlays(
        &self,
    ) -> Result<BTreeMap<String, crate::model_resolver::ModelOverlay>, GlobalConfigError> {
        let default_ref = self
            .default_model
            .as_deref()
            .and_then(leveler_model::ModelRef::parse);
        let mut overlays = BTreeMap::new();
        for (id, model) in &self.models {
            let provider = match &model.provider {
                Some(provider) => provider.clone(),
                None => {
                    let wire = model.model_id.as_deref().unwrap_or(id);
                    let from_default = default_ref.as_ref().and_then(|reference| {
                        (reference.model == *id || reference.model == wire)
                            .then(|| reference.provider.clone())
                    });
                    let from_preset = || {
                        leveler_model_catalog::builtin_model_by_id(id)
                            .or_else(|| leveler_model_catalog::builtin_model_by_id(wire))
                            .map(|cfg| cfg.profile.provider.clone())
                            .filter(|provider| self.providers.contains_key(provider))
                    };
                    let from_single = || {
                        (self.providers.len() == 1)
                            .then(|| self.providers.keys().next().cloned())
                            .flatten()
                    };
                    from_default
                        .or_else(from_preset)
                        .or_else(from_single)
                        .ok_or_else(|| {
                            GlobalConfigError::Parse(format!(
                                "model `{id}` must name `provider` (no default_model or \
                             built-in preset identifies it uniquely)"
                            ))
                        })?
                }
            };
            overlays.insert(id.clone(), model.overlay(provider));
        }
        Ok(overlays)
    }

    fn resolve_without_discovery(
        &self,
    ) -> Result<crate::model_resolver::ResolvedBundle, GlobalConfigError> {
        crate::model_resolver::resolve_bundle(
            &self.provider_overlays(),
            &self.model_overlays()?,
            self.default_model.as_deref(),
            self.thinking,
            Vec::new(),
            Vec::new(),
            &leveler_provider::CapabilityCache::default(),
        )
        .map_err(GlobalConfigError::Parse)
    }

    fn validate_reasoning(&self) -> Result<(), GlobalConfigError> {
        // Resolution fills inherited preset facts first and validates the
        // effective profile (reasoning config, limits, explicit Thinking
        // Level), so validation judges the effective profile, not a
        // half-written entry.
        self.resolve_without_discovery().map(|_| ())
    }

    /// The configured Thinking Level for a model, before any session override:
    /// the model's own setting, else the global default, else `high`.
    ///
    /// `auto` is a real answer here — "no preference" — not a missing value.
    pub fn thinking_level_for(&self, model: &str) -> ThinkingLevel {
        let id = model
            .rsplit_once('/')
            .map(|(_, name)| name)
            .unwrap_or(model);
        self.models
            .get(id)
            .and_then(|m| m.thinking)
            .or(self.thinking)
            .unwrap_or(ThinkingLevel::High)
    }

    /// The global Thinking Level default, before any model override.
    pub fn thinking_level(&self) -> ThinkingLevel {
        self.thinking.unwrap_or(ThinkingLevel::High)
    }

    /// Effective CodeLeveler default for a model (`provider/model` or a bare
    /// model id). `None` when the model has no controllable knob.
    pub fn reasoning_effort_for(&self, model: &str) -> Option<String> {
        let id = model
            .rsplit_once('/')
            .map(|(_, name)| name)
            .unwrap_or(model);
        let resolved = self.resolve_without_discovery().ok()?;
        let profile = resolved
            .models
            .iter()
            .find(|m| m.profile.id == id)
            .map(|m| &m.profile)?;
        leveler_model::resolve_reasoning_effort(None, &profile.reasoning)
            .effective
            .map(|e| e.as_wire().to_string())
    }

    /// The configured context window for a model (`provider/model` or a bare
    /// model id): an explicit user override, else the embedded preset's fact.
    ///
    /// A client that reopens a session through the daemon has no model
    /// registry of its own, and the snapshot carries the model's name but not
    /// its limits — so the context gauge had nothing to divide by and stayed
    /// blank for the rest of the session.
    pub fn context_window_for(&self, model: &str) -> Option<u32> {
        let id = model
            .rsplit_once('/')
            .map(|(_, name)| name)
            .unwrap_or(model);
        if let Some(window) = self.models.get(id).and_then(|entry| entry.context_window) {
            return Some(window);
        }
        leveler_model_catalog::builtin_model_by_id(id).map(|cfg| cfg.profile.limits.context_window)
    }

    /// `[update].auto_update` — whether start-up checks and installs by itself.
    pub fn update_auto(&self) -> bool {
        self.update.auto_update
    }

    /// `[update].check_interval_hours`; `0` means every start checks.
    pub fn update_check_interval_hours(&self) -> u64 {
        self.update.check_interval_hours
    }

    /// `[storage].tool_cache_max_bytes` — the tool-cache size budget, when set.
    pub fn tool_cache_max_bytes(&self) -> Option<u64> {
        self.storage.tool_cache_max_bytes
    }

    /// `[storage].ephemeral_ttl_hours` — the crash-residue TTL, when set.
    pub fn ephemeral_ttl_hours(&self) -> Option<u64> {
        self.storage.ephemeral_ttl_hours
    }

    /// `[storage].media_max_bytes` — the media-store soft budget, when set.
    pub fn media_max_bytes(&self) -> Option<u64> {
        self.storage.media_max_bytes
    }

    /// `[storage].media_grace_hours` — the unreferenced-object grace, when set.
    pub fn media_grace_hours(&self) -> Option<u64> {
        self.storage.media_grace_hours
    }

    /// `[limits]` — global fallbacks for a project that sets no own cap.
    pub fn limits(&self) -> GlobalLimits {
        self.limits
    }
}

/// Render the starter config `leveler init` writes. Lives next to the parser
/// so the generated document can never drift from the accepted schema (the
/// round-trip is unit-tested in this module).
pub fn render_init_config(
    provider_id: &str,
    base_url: &str,
    api_key_env: &str,
    model_id: &str,
    context_window: u64,
) -> String {
    // Built with toml_edit so user-supplied values are always escaped
    // correctly; the round-trip through the strict parser is unit-tested.
    // Explicit `[providers.x]` tables (not inline) — humans edit this file.
    let mut doc = DocumentMut::new();
    doc["default_model"] = value(format!("{provider_id}/{model_id}"));
    let mut update = toml_edit::Table::new();
    update["auto_update"] = value(true);
    update["check_interval_hours"] = value(0);
    doc["update"] = toml_edit::Item::Table(update);
    let mut provider = toml_edit::Table::new();
    provider["base_url"] = value(base_url);
    provider["api_key_env"] = value(api_key_env);
    let mut providers = toml_edit::Table::new();
    providers.set_implicit(true);
    providers[provider_id] = toml_edit::Item::Table(provider);
    doc["providers"] = toml_edit::Item::Table(providers);
    let mut model = toml_edit::Table::new();
    model["provider"] = value(provider_id);
    model["context_window"] = value(context_window as i64);
    let mut models = toml_edit::Table::new();
    models.set_implicit(true);
    models[model_id] = toml_edit::Item::Table(model);
    doc["models"] = toml_edit::Item::Table(models);
    annotate_generated_config(&mut doc);
    format!(
        "# CodeLeveler global config — created by `leveler init`.\n\
         # Reference: https://github.com/dengmengmian/CodeLeveler#configuration\n\
         {doc}"
    )
}

/// Render a starter config from an authoritative model profile.
///
/// Provider presets use this when the model YAML is bundled into the binary;
/// arbitrary `leveler init` input continues to use [`render_init_config`].
pub fn render_init_config_with_profile(
    provider_id: &str,
    base_url: &str,
    api_key_env: &str,
    profile: &ModelProfile,
) -> String {
    let text = render_init_config(
        provider_id,
        base_url,
        api_key_env,
        &profile.id,
        u64::from(profile.limits.context_window),
    );
    let mut doc: DocumentMut = text.parse().expect("render_init_config returns valid TOML");
    let model = doc["models"][&profile.id]
        .as_table_mut()
        .expect("starter model entry is a table");
    write_model_facts(model, profile);
    annotate_generated_config(&mut doc);
    format!(
        "# CodeLeveler global config — created by `leveler login`.\n\
         # Reference: https://github.com/dengmengmian/CodeLeveler#configuration\n\
         {doc}"
    )
}

/// Render the minimal first-run config written by `leveler login`.
///
/// Only user-specific facts live here: the default model and the provider's
/// credential (plus `base_url` / `protocol` for a custom gateway). Model
/// capabilities, the official endpoint and the protocol are inherited from the
/// embedded preset and resolved by the single resolver.
pub fn render_minimal_provider_config(
    provider_id: &str,
    model_id: &str,
    base_url: Option<&str>,
    protocol: Option<&str>,
    api_key: Option<&str>,
) -> String {
    let mut doc = DocumentMut::new();
    doc["default_model"] = value(format!("{provider_id}/{model_id}"));
    let mut provider = toml_edit::Table::new();
    if let Some(protocol) = protocol {
        provider["protocol"] = value(protocol);
    }
    if let Some(base_url) = base_url {
        provider["base_url"] = value(base_url);
    }
    if let Some(key) = api_key {
        provider["api_key"] = value(key);
    }
    let mut providers = toml_edit::Table::new();
    providers.set_implicit(true);
    providers[provider_id] = toml_edit::Item::Table(provider);
    doc["providers"] = toml_edit::Item::Table(providers);
    annotate_generated_config(&mut doc);
    format!(
        "# CodeLeveler global config — created by `leveler login`.\n\
         # Reference: https://github.com/dengmengmian/CodeLeveler#configuration\n\
         {doc}"
    )
}

/// Write every authoritative model fact into a `[models.<id>]` table.
///
/// Shared by `leveler login`'s starter config and the desktop provider editor,
/// so a model added from either surface carries the same facts.
pub(crate) fn write_model_facts(model: &mut toml_edit::Table, profile: &ModelProfile) {
    model["model_id"] = value(profile.model_id.clone());
    model["protocol"] = value(protocol_name(profile.protocol));
    model["streaming"] = value(profile.capabilities.streaming);
    model["tool_calling"] = value(profile.capabilities.tool_calling);
    model["parallel_tool_calls"] = value(profile.capabilities.parallel_tool_calls);
    model["structured_output"] = value(profile.capabilities.structured_output);
    model["vision"] = value(profile.capabilities.vision);
    model["reasoning"] = value(profile.capabilities.reasoning);
    model["reasoning_style"] = value(reasoning_style_value(profile.reasoning.style));
    let mut efforts = toml_edit::Array::new();
    for effort in &profile.reasoning.supported_efforts {
        efforts.push(effort.as_wire());
    }
    model["supported_efforts"] = value(efforts);
    if let Some(effort) = profile.reasoning.default_effort {
        model["reasoning_effort"] = value(effort.as_wire());
    }
    // Preserved thinking and forced thinking are MODEL/route facts, not
    // protocol details: a generated config that dropped them would silently
    // give the user a route that discards its own reasoning between turns.
    if let Some(preserved) = profile.reasoning.preserved_thinking {
        model["preserved_thinking"] = value(preserved);
    }
    if profile.reasoning.forced {
        model["forced"] = value(true);
    }
    model["context_window"] = value(i64::from(profile.limits.context_window));
    model["reliable_context"] = value(i64::from(profile.limits.reliable_context));
    model["max_output_tokens"] = value(i64::from(profile.limits.max_output_tokens));
    if let Some(max_input) = profile.limits.max_input_tokens {
        model["max_input_tokens"] = value(i64::from(max_input));
    }
    model["max_tool_schema_bytes"] = value(profile.limits.max_tool_schema_bytes as i64);
    model["max_parallel_tool_calls"] = value(profile.limits.max_parallel_tool_calls as i64);
    if let Some(limit) = profile.limits.max_tool_output_bytes {
        model["max_tool_output_bytes"] = value(limit as i64);
    }
    model["supports_temperature"] = value(profile.compatibility.supports_temperature);
    model["thinking_supports_forced_tool_choice"] =
        value(profile.compatibility.thinking_supports_forced_tool_choice);
    model["supports_forced_tool_choice"] = value(profile.compatibility.supports_forced_tool_choice);
    // The replay contract is NOT written here. It is a property of the route's
    // wire family (and, for an override, of this profile's own declaration),
    // resolved by `ReasoningReplayContract::for_route` at startup. Writing the
    // resolved values into a generated config would duplicate the fact and let
    // the two copies drift — and a user would have to understand a protocol
    // detail to get a working model. `reasoning_replay_scope` and
    // `reasoning_content_key_required` remain accepted as advanced overrides.
    if let Some(scope) = profile.compatibility.reasoning_replay_scope {
        model["reasoning_replay_scope"] = value(scope.as_str());
    }
    if let Some(required_key) = profile.compatibility.reasoning_content_key_required {
        model["reasoning_content_key_required"] = value(required_key);
    }
    if let Some(prompt_cache_control) = profile.compatibility.prompt_cache_control {
        model["prompt_cache_control"] = value(prompt_cache_control);
    }
    if let Some(mid_conversation_system) = profile.compatibility.mid_conversation_system {
        model["mid_conversation_system"] = value(mid_conversation_system);
    }
}

/// Replace the global config file atomically with owner-only permissions.
///
/// One implementation for every writer (the persisted default model and the
/// provider editor): the watcher and any other reader must never observe a
/// half-written configuration, and the file may carry plaintext keys.
pub(crate) fn write_global_config_atomic(
    path: &std::path::Path,
    text: &str,
) -> Result<(), GlobalConfigError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| GlobalConfigError::Write(format!("{}: {e}", parent.display())))?;
        // The home root holds config, state, logs and skills. Keep the whole
        // tree owner-only rather than relying on each child's mode.
        leveler_core::private_fs::restrict_dir(parent)
            .map_err(|e| GlobalConfigError::Write(format!("{}: {e}", parent.display())))?;
    }
    // Write a sibling file and rename it over the target: the watcher (and any
    // other reader) must never observe a half-written configuration. The
    // staging name is unique per writer so two processes replacing the file at
    // the same time cannot overwrite each other's half-written staging file.
    let sequence = CONFIG_STAGE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let staged = path.with_extension(format!("toml.{}.{sequence}.tmp", std::process::id()));
    std::fs::write(&staged, text)
        .map_err(|e| GlobalConfigError::Write(format!("{}: {e}", staged.display())))?;
    // Set the owner-only mode on the staged file so the rename publishes both
    // the content and its permissions atomically.
    leveler_core::private_fs::restrict_file(&staged)
        .map_err(|e| GlobalConfigError::Write(format!("{}: {e}", staged.display())))?;
    std::fs::rename(&staged, path).map_err(|e| {
        let _ = std::fs::remove_file(&staged);
        GlobalConfigError::Write(format!("{}: {e}", path.display()))
    })
}

/// Add bilingual explanations to every setting emitted by the first-run
/// generators. These comments are presentation only; the parsed values remain
/// the single source of truth.
fn annotate_generated_config(doc: &mut DocumentMut) {
    annotate_table_field(
        doc.as_table_mut(),
        "default_model",
        "默认使用的模型，格式为 provider/model。",
        "Default model, in provider/model form.",
    );
    if let Some(update) = doc.get_mut("update").and_then(|item| item.as_table_mut()) {
        annotate_table_field(
            update,
            "auto_update",
            "启动时自动检查并安装最新稳定版；设为 false 可关闭。",
            "Check for and install the latest stable release at startup; set false to disable.",
        );
        annotate_table_field(
            update,
            "check_interval_hours",
            "成功检查更新后的最短检查间隔（小时）；0 表示每次启动都检查。",
            "Minimum hours between successful update checks; 0 checks on every start.",
        );
    }

    if let Some(providers) = doc
        .get_mut("providers")
        .and_then(|item| item.as_table_mut())
    {
        for (_, provider) in providers.iter_mut() {
            let Some(provider) = provider.as_table_mut() else {
                continue;
            };
            annotate_table_field(
                provider,
                "protocol",
                "供应商使用的接口协议。",
                "API protocol used by this provider.",
            );
            annotate_table_field(
                provider,
                "base_url",
                "供应商 API 地址。",
                "Provider API base URL.",
            );
            annotate_table_field(
                provider,
                "api_key_env",
                "保存 API Key 的环境变量名。",
                "Environment variable containing the API key.",
            );
            annotate_table_field(
                provider,
                "api_key",
                "本机保存的 API Key，请勿提交到版本库。",
                "Locally stored API key; never commit this file.",
            );
        }
    }

    if let Some(models) = doc.get_mut("models").and_then(|item| item.as_table_mut()) {
        for (_, model) in models.iter_mut() {
            let Some(model) = model.as_table_mut() else {
                continue;
            };
            for (key, zh, en) in MODEL_SETTING_COMMENTS {
                annotate_table_field(model, key, zh, en);
            }
        }
    }
}

/// Whether `field` carries the bilingual comment emitted by the generated
/// first-run config for a known model setting. This is a generation marker
/// from the old writer; a hand-written field does not carry it.
pub(crate) fn field_has_generated_marker(table: &toml_edit::Table, field: &str) -> bool {
    let Some(decor) = table.get_key_value(field).map(|(key, _)| key.leaf_decor()) else {
        return false;
    };
    let Some(prefix) = decor.prefix().and_then(|raw| raw.as_str()) else {
        return false;
    };
    MODEL_SETTING_COMMENTS
        .iter()
        .any(|(key, _, english)| *key == field && prefix.contains(english))
}

fn annotate_table_field(table: &mut toml_edit::Table, key: &str, zh: &str, en: &str) {
    if let Some(mut key) = table.key_mut(key) {
        key.leaf_decor_mut().set_prefix(format!("# {zh}\n# {en}\n"));
    }
}

const MODEL_SETTING_COMMENTS: &[(&str, &str, &str)] = &[
    (
        "provider",
        "此模型所属的供应商。",
        "Provider used by this model.",
    ),
    (
        "model_id",
        "发送给供应商的真实模型 ID。",
        "Model ID sent to the provider.",
    ),
    (
        "protocol",
        "此模型使用的接口协议。",
        "API protocol used by this model.",
    ),
    (
        "streaming",
        "是否使用流式响应。",
        "Whether streaming responses are enabled.",
    ),
    (
        "tool_calling",
        "模型是否支持工具调用。",
        "Whether the model supports tool calls.",
    ),
    (
        "parallel_tool_calls",
        "模型是否支持并行工具调用。",
        "Whether the model supports parallel tool calls.",
    ),
    (
        "structured_output",
        "模型是否支持结构化输出。",
        "Whether the model supports structured output.",
    ),
    (
        "vision",
        "模型是否支持图片输入。",
        "Whether the model accepts image input.",
    ),
    (
        "reasoning",
        "模型是否支持推理模式。",
        "Whether the model supports reasoning mode.",
    ),
    (
        "reasoning_style",
        "供应商使用的推理参数格式。",
        "Provider-specific reasoning parameter style.",
    ),
    (
        "supported_efforts",
        "模型支持的推理强度。",
        "Reasoning effort levels supported by the model.",
    ),
    (
        "reasoning_effort",
        "默认推理强度。",
        "Default reasoning effort.",
    ),
    (
        "context_window",
        "模型的最大上下文长度（token）。",
        "Maximum model context window in tokens.",
    ),
    (
        "reliable_context",
        "触发压缩前可可靠使用的上下文长度。",
        "Reliable context size before compaction.",
    ),
    (
        "max_output_tokens",
        "单次响应允许的最大输出 token 数。",
        "Maximum output tokens per response.",
    ),
    (
        "max_input_tokens",
        "供应商公布的最大输入 token 数（独立于上下文窗口）。",
        "Provider-published maximum input tokens (separate from the context window).",
    ),
    (
        "max_tool_schema_bytes",
        "发送给模型的工具定义最大字节数。",
        "Maximum tool-schema bytes sent to the model.",
    ),
    (
        "max_parallel_tool_calls",
        "单轮允许的并行工具调用上限；0 表示不额外限制。",
        "Parallel tool-call limit per turn; 0 means no extra limit.",
    ),
    (
        "max_tool_output_bytes",
        "单个工具结果送回模型的最大字节数。",
        "Maximum bytes returned to the model for one tool result.",
    ),
    (
        "supports_temperature",
        "供应商是否接受 temperature 参数。",
        "Whether the provider accepts the temperature parameter.",
    ),
    (
        "thinking_supports_forced_tool_choice",
        "推理模式是否支持强制选择工具。",
        "Whether reasoning mode supports forced tool choice.",
    ),
    (
        "supports_forced_tool_choice",
        "模型是否接受强制 tool_choice（required/any/指定工具）。",
        "Whether the model accepts a forced tool_choice (required/any/named tool).",
    ),
    (
        "reasoning_replay_scope",
        "是否/何时回传历史 assistant 推理内容。",
        "Whether and when historical assistant reasoning content is replayed.",
    ),
    (
        "reasoning_content_key_required",
        "无推理的历史轮次是否仍需发送空的 reasoning_content 键。",
        "Whether a replayed assistant turn with no captured reasoning is sent an empty reasoning_content key.",
    ),
    (
        "preserved_thinking",
        "该路由是否保留历史轮次的思考（GLM：clear_thinking: false）。",
        "Whether the route preserves its earlier turns' thinking (GLM: clear_thinking: false).",
    ),
    (
        "forced",
        "该路由是否无法关闭思考；关闭时不会向用户提供 off。",
        "Whether the route cannot stop thinking; `off` is then not offered.",
    ),
];

fn protocol_name(protocol: ProtocolKind) -> &'static str {
    match protocol {
        ProtocolKind::OpenAiChat => "openai_chat",
        ProtocolKind::OpenAiResponses => "openai_responses",
        ProtocolKind::AnthropicMessages => "anthropic_messages",
        ProtocolKind::GeminiGenerateContent => "gemini_generate_content",
    }
}

fn reasoning_style_value(style: ReasoningStyle) -> toml_edit::Value {
    match style {
        ReasoningStyle::None => "none".into(),
        ReasoningStyle::OpenAiEffort => "open_ai_effort".into(),
        ReasoningStyle::ThinkingFlag => "thinking_flag".into(),
        ReasoningStyle::AdaptiveThinking => "adaptive_thinking".into(),
        ReasoningStyle::BudgetedThinking { budget_tokens } => {
            let mut budget = toml_edit::InlineTable::new();
            budget.insert("budget_tokens", i64::from(budget_tokens).into());
            let mut style = toml_edit::InlineTable::new();
            style.insert("budgeted_thinking", budget.into());
            style.into()
        }
    }
}

impl GlobalConfig {
    /// Model ids whose config still carries the retired `instructions` key.
    /// Used by `doctor` to warn about a silent misconfiguration.
    pub fn retired_model_instructions(&self) -> Vec<String> {
        self.models
            .iter()
            .filter(|(_, model)| model.instructions.is_some())
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Provider ids declared in the global config (not repository providers).
    pub fn provider_ids(&self) -> Vec<String> {
        self.providers.keys().cloned().collect()
    }

    /// Expand into provider/model/policy configs with sensible defaults filled.
    ///
    /// Resolves against the embedded presets only (no repository bundle, no
    /// discovery cache). The full loader uses [`Self::into_bundle_with`].
    pub fn into_bundle(self) -> GlobalBundle {
        self.into_bundle_with(
            Vec::new(),
            Vec::new(),
            &leveler_provider::CapabilityCache::default(),
        )
        .unwrap_or_else(|error| panic!("invalid global config: {error}"))
    }

    /// Expand with the repository bundle and capability cache participating in
    /// the same single resolution path.
    pub fn into_bundle_with(
        self,
        repo_providers: Vec<ProviderConfig>,
        repo_models: Vec<ModelConfigFile>,
        cache: &leveler_provider::CapabilityCache,
    ) -> Result<GlobalBundle, String> {
        let browser_configuration = self.browser_configuration();
        let browser_default = browser_configuration
            .default
            .as_deref()
            .and_then(leveler_browser::BrowserProduct::parse);
        let provider_overlays = self.provider_overlays();
        let model_overlays = self.model_overlays().map_err(|error| error.to_string())?;
        let default_model_for_resolve = self.default_model.clone();
        let retired = self.retired_model_instructions();
        if !retired.is_empty() {
            tracing::warn!(
                models = ?retired,
                "model.instructions is retired and ignored; all models now share the \
                 CodeLeveler base prompt"
            );
        }
        if self.agents.completion_judge_model.is_some()
            || self.agents.completion_judge_timeout_seconds.is_some()
        {
            tracing::warn!(
                "agents.completion_judge_model / completion_judge_timeout_seconds are legacy \
                 keys: the completion judge no longer exists and the values are ignored"
            );
        }

        // The per-model soft percent is harness policy, not a model fact, so it
        // is collected BEFORE the model entries are consumed into profiles.
        let model_soft_percent: Vec<(String, u8)> = self
            .models
            .iter()
            .filter_map(|(id, m)| {
                m.soft_compaction_percent
                    .map(|percent| (id.clone(), percent))
            })
            .collect();
        let context_soft_percent = self.context.soft_percent;
        let web_search = self.web.search.map(|search| {
            let provider = SearchProviderKind::parse(&search.provider)
                .expect("provider was validated at load");
            WebSearchSettings {
                provider,
                api_key_env: search
                    .api_key_env
                    .unwrap_or_else(|| default_search_key_env(provider).to_string()),
                api_key: search.api_key.and_then(|SearchApiKey(key)| {
                    let key = key.trim();
                    (!key.is_empty()).then(|| SearchApiKey(key.to_owned()))
                }),
                base_url: search
                    .base_url
                    .map(|base| base.trim().trim_end_matches('/').to_string()),
                max_results: search.max_results.unwrap_or(5),
                timeout: Duration::from_millis(search.timeout_ms.unwrap_or(15_000)),
            }
        });

        let resolved = crate::model_resolver::resolve_bundle(
            &provider_overlays,
            &model_overlays,
            default_model_for_resolve.as_deref(),
            self.thinking,
            repo_providers,
            repo_models,
            cache,
        )?;
        let mcp_servers = self
            .mcp_servers
            .into_iter()
            .filter(|server| server.enabled)
            .map(|s| {
                if mcp_server_is_http(&s) {
                    let headers = resolve_mcp_env_refs(&s.name, s.headers);
                    let bearer_token = s.bearer_token_env.as_deref().and_then(|source| {
                        resolve_mcp_env_refs(
                            &s.name,
                            BTreeMap::from([("bearer_token".to_string(), source.to_string())]),
                        )
                        .into_iter()
                        .next()
                        .map(|(_, value)| value)
                    });
                    McpServerConfig::streamable_http(
                        s.name,
                        s.url.unwrap_or_default(),
                        headers,
                        bearer_token,
                    )
                } else {
                    let env = resolve_mcp_env_refs(&s.name, s.env);
                    McpServerConfig::stdio(s.name, s.command.unwrap_or_default(), s.args, env)
                }
            })
            .collect();

        let (mut memory_config, memory_model) = self.memory.resolve();
        let mut mindspace = self.mindspace.resolve();
        reconcile_memory_and_mindspace_policy(&mut memory_config, &mut mindspace);
        Ok(GlobalBundle {
            providers: resolved.providers,
            models: resolved.models,
            model_provenance: resolved.provenance,
            default_model: self.default_model,
            lang: self.lang,
            theme: self.ui.theme,
            vcs_co_author: self.vcs.co_author,
            mcp_servers,
            agents_delegation: self.agents.delegation,
            agents_independent_review: self.agents.independent_review,
            browser_default,
            browser: browser_configuration,
            assist_prompt_suggestions: self.assist.prompt_suggestions,
            assist_away_summary: self.assist.away_summary,
            context_soft_percent,
            model_soft_percent,
            web_search,
            retry: self.retry,
            memory: memory_config,
            memory_model,
            mindspace,
        })
    }
}

/// The credential variable each provider uses when the user does not name one.
fn default_search_key_env(provider: SearchProviderKind) -> &'static str {
    match provider {
        SearchProviderKind::DeepSeek => "DEEPSEEK_API_KEY",
        SearchProviderKind::Tavily => "LEVELER_SEARCH_API_KEY",
    }
}

fn mcp_server_is_http(server: &GlobalMcpServer) -> bool {
    server.url.is_some()
        || matches!(
            server.transport.as_deref(),
            Some("streamable_http" | "http")
        )
}

fn mcp_ref_rejected(raw: &str) -> bool {
    crate::mcp_config::looks_like_secret_token(raw) || !crate::mcp_config::is_env_name_ref(raw)
}

/// Reject a Streamable HTTP block that is not a plain `http`/`https` URL, or
/// that mixes stdio fields into an HTTP server. Never echoes secret values.
fn reject_mcp_transport(value: &toml::Value) -> Result<(), GlobalConfigError> {
    let Some(servers) = value.get("mcp_servers").and_then(|v| v.as_array()) else {
        return Ok(());
    };
    for server in servers {
        let name = server
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("<unnamed>");
        let invalid = |reason: String| GlobalConfigError::McpInvalid {
            server: name.to_string(),
            reason,
        };
        let command = server
            .get("command")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        let url = server
            .get("url")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        let transport = server.get("transport").and_then(|v| v.as_str());
        let http = url.is_some() || matches!(transport, Some("streamable_http" | "http"));
        let stdio = command.is_some() || matches!(transport, Some("stdio") | None) && !http;
        if let Some(transport) = transport
            && !matches!(transport, "stdio" | "streamable_http" | "http")
        {
            return Err(invalid(format!(
                "unknown transport `{transport}`; use `stdio` or `streamable_http`"
            )));
        }
        if command.is_some() && url.is_some() {
            return Err(invalid(
                "set either `command` (stdio) or `url` (Streamable HTTP), not both".into(),
            ));
        }
        if http {
            let Some(url) = url else {
                return Err(invalid(
                    "Streamable HTTP requires `url` and does not use `command`".into(),
                ));
            };
            if command.is_some() || server.get("args").is_some() || server.get("env").is_some() {
                return Err(invalid(
                    "Streamable HTTP does not use `command`, `args`, or `env`".into(),
                ));
            }
            if let Err(reason) = leveler_tools::mcp::validate_streamable_http_url(url) {
                return Err(invalid(reason));
            }
            if let Some(headers) = server.get("headers").and_then(|v| v.as_table()) {
                for (key, val) in headers {
                    if key.eq_ignore_ascii_case("authorization") {
                        return Err(invalid(
                            "set Authorization with `bearer_token_env`, not `headers`".into(),
                        ));
                    }
                    let Some(raw) = val.as_str() else {
                        return Err(GlobalConfigError::McpEnvNotString {
                            server: name.to_string(),
                            key: key.clone(),
                        });
                    };
                    if mcp_ref_rejected(raw) {
                        return Err(GlobalConfigError::McpSecretInConfig {
                            server: name.to_string(),
                            key: key.clone(),
                        });
                    }
                }
            } else if server.get("headers").is_some() {
                return Err(invalid(
                    "`headers` must be a table of env-name references".into(),
                ));
            }
            if let Some(source) = server.get("bearer_token_env") {
                let Some(raw) = source.as_str() else {
                    return Err(GlobalConfigError::McpEnvNotString {
                        server: name.to_string(),
                        key: "bearer_token_env".into(),
                    });
                };
                if mcp_ref_rejected(raw) {
                    return Err(GlobalConfigError::McpSecretInConfig {
                        server: name.to_string(),
                        key: "bearer_token_env".into(),
                    });
                }
            }
        } else if stdio {
            if command.is_none() {
                return Err(invalid(
                    "stdio MCP requires `command`; Streamable HTTP requires `url`".into(),
                ));
            }
            if server.get("headers").is_some() || server.get("bearer_token_env").is_some() {
                return Err(invalid(
                    "stdio MCP does not use `headers` or `bearer_token_env`".into(),
                ));
            }
        }
    }
    Ok(())
}

/// Reject MCP `env` map values that are not UPPER_SNAKE name references.
/// Never echoes secret values.
fn reject_mcp_env_secrets(value: &toml::Value) -> Result<(), GlobalConfigError> {
    let Some(servers) = value.get("mcp_servers").and_then(|v| v.as_array()) else {
        return Ok(());
    };
    for server in servers {
        let name = server
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("<unnamed>");
        let Some(env) = server.get("env").and_then(|v| v.as_table()) else {
            continue;
        };
        for (key, val) in env {
            let Some(raw) = val.as_str() else {
                return Err(GlobalConfigError::McpEnvNotString {
                    server: name.to_string(),
                    key: key.clone(),
                });
            };
            // Same rules as `mcp add --env`: UPPER_SNAKE refs only; no tokens,
            // no lowercase literals like `password`.
            if crate::mcp_config::looks_like_secret_token(raw)
                || !crate::mcp_config::is_env_name_ref(raw)
            {
                return Err(GlobalConfigError::McpSecretInConfig {
                    server: name.to_string(),
                    key: key.clone(),
                });
            }
        }
    }
    Ok(())
}

/// Resolve MCP env map (`dest → source_env_name`) from the process environment.
/// Unset sources are omitted (doctor reports the gap; a warn log names key only).
fn resolve_mcp_env_refs(server: &str, env: BTreeMap<String, String>) -> Vec<(String, String)> {
    resolve_mcp_env_refs_with(server, env, |source| std::env::var(source).ok())
}

/// Testable resolver: looks up each source name via `lookup`.
fn resolve_mcp_env_refs_with(
    server: &str,
    env: BTreeMap<String, String>,
    mut lookup: impl FnMut(&str) -> Option<String>,
) -> Vec<(String, String)> {
    env.into_iter()
        .filter_map(|(dest, source)| {
            if !crate::mcp_config::is_env_name_ref(&source) {
                tracing::warn!(
                    server,
                    key = %dest,
                    "MCP env value is not a valid UPPER_SNAKE name reference; skipped"
                );
                return None;
            }
            match lookup(&source) {
                Some(v) => Some((dest, v)),
                None => {
                    tracing::warn!(
                        server,
                        key = %dest,
                        source = %source,
                        "MCP env source is unset; variable will not be forwarded"
                    );
                    None
                }
            }
        })
        .collect()
}

pub(crate) fn parse_protocol(s: &str) -> ProtocolKind {
    match s {
        "openai" => ProtocolKind::OpenAiChat,
        "openai_responses" => ProtocolKind::OpenAiResponses,
        "anthropic_messages" => ProtocolKind::AnthropicMessages,
        "gemini_generate_content" => ProtocolKind::GeminiGenerateContent,
        _ => ProtocolKind::OpenAiChat,
    }
}

/// Unified least-privilege reconciliation between `[memory]` and `[mindspace]`
/// automatic learning and Dream controls (V08 / M03): an explicit disable on
/// either section wins across enqueue, claim, model admission, commit, flush,
/// scheduler, and startup recovery.
fn reconcile_memory_and_mindspace_policy(
    memory: &mut leveler_mindspace::memory_engine::config::MemoryConfig,
    mindspace: &mut crate::mindspace::MindSpaceSettings,
) {
    use leveler_mindspace::memory_engine::config::MemoryRollout;
    if !mindspace.enabled || memory.rollout == MemoryRollout::Off {
        memory.capture_enabled = false;
        memory.automatic_dream_enabled = false;
        mindspace.auto_capture = false;
        mindspace.auto_dream = false;
    } else {
        let effective_capture = memory.capture_enabled && mindspace.auto_capture;
        memory.capture_enabled = effective_capture;
        mindspace.auto_capture = effective_capture;

        let effective_dream = memory.automatic_dream_enabled && mindspace.auto_dream;
        memory.automatic_dream_enabled = effective_dream;
        mindspace.auto_dream = effective_dream;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_model::{CompatibilityConfig, ContextLimitSource};
    use std::time::Duration;

    /// `[retry]` is the one configurable recovery budget. Absent means the
    /// product budget; present fields are read as declared, and a typo must not
    /// silently leave the default policy in force.
    #[test]
    fn the_retry_budget_defaults_and_parses() {
        let cfg: GlobalConfig = toml::from_str("").unwrap();
        assert_eq!(
            cfg.into_bundle().retry,
            leveler_model::RetryBudget::default()
        );

        let cfg: GlobalConfig =
            toml::from_str("[retry]\nmax_retries = 2\nrecovery_seconds = 30\n").unwrap();
        assert_eq!(
            cfg.into_bundle().retry,
            leveler_model::RetryBudget {
                max_retries: 2,
                recovery_seconds: Some(30),
            }
        );

        assert!(toml::from_str::<GlobalConfig>("[retry]\nmax_retry = 2\n").is_err());
        assert!(toml::from_str::<GlobalConfig>("[retry]\nmax_retries = -1\n").is_err());
    }

    /// Memory is on unless the user opts out, and a typo must not silently
    /// leave the pipeline disabled or enabled.
    #[test]
    fn memory_is_active_by_default_and_parses_its_rollout() {
        let bundle = toml::from_str::<GlobalConfig>("").unwrap().into_bundle();
        assert_eq!(
            bundle.memory,
            leveler_mindspace::memory_engine::config::MemoryConfig::default()
        );
        assert_eq!(
            bundle.memory.rollout,
            leveler_mindspace::memory_engine::config::MemoryRollout::Active
        );
        assert_eq!(bundle.memory_model, None);

        let bundle = toml::from_str::<GlobalConfig>(
            "[memory]\nrollout = \"off\"\nmodel = \"deepseek/deepseek-v4-pro\"\n\
             batch_dream_enabled = true\narchived_retention_days = 7\n",
        )
        .unwrap()
        .into_bundle();
        assert_eq!(
            bundle.memory.rollout,
            leveler_mindspace::memory_engine::config::MemoryRollout::Off
        );
        assert!(!bundle.memory.can_capture());
        assert!(!bundle.memory.can_run_automatic_dream());
        assert!(bundle.memory.batch_dream_enabled);
        assert_eq!(bundle.memory.archived_retention_days, 7);
        assert_eq!(
            bundle.memory_model.as_deref(),
            Some("deepseek/deepseek-v4-pro")
        );

        let disabled = toml::from_str::<GlobalConfig>(
            "[memory]\nrollout = \"active\"\ncapture_enabled = false\n\
             file_writes_enabled = false\n",
        )
        .unwrap()
        .into_bundle();
        assert!(!disabled.memory.can_capture());
        assert!(!disabled.memory.can_run_automatic_dream());

        assert!(toml::from_str::<GlobalConfig>("[memory]\nrollout = \"sometimes\"\n").is_err());
        assert!(toml::from_str::<GlobalConfig>("[memory]\nrolout = \"active\"\n").is_err());
    }

    // ── Thinking Level: one vocabulary, three places it can be set ──────────

    /// Missing configuration uses High; explicit Auto still asks for no override.
    #[test]
    fn the_thinking_default_is_high() {
        let cfg: GlobalConfig = toml::from_str("[models.m]\nprovider = \"p\"\n").unwrap();
        assert_eq!(cfg.thinking_level(), ThinkingLevel::High);
        assert_eq!(cfg.thinking_level_for("m"), ThinkingLevel::High);
        assert_eq!(cfg.thinking_level_for("p/m"), ThinkingLevel::High);
        assert_eq!(
            cfg.into_bundle().models[0].profile.thinking,
            Some(ThinkingLevel::High)
        );
        let explicit: GlobalConfig =
            toml::from_str("thinking = \"auto\"\n[models.m]\nprovider = \"p\"\n").unwrap();
        assert_eq!(explicit.thinking_level(), ThinkingLevel::Auto);
        assert_eq!(
            explicit.into_bundle().models[0].profile.thinking,
            Some(ThinkingLevel::Auto)
        );
    }

    /// The configured level reaches the model profile the harness resolves
    /// against: a model's own value wins over the global default, and the level
    /// is the canonical word rather than a provider string.
    #[test]
    fn the_configured_level_reaches_the_profile() {
        let toml = r#"
            thinking = "low"

            [models.inherit]
            provider = "p"
            reasoning = true
            reasoning_style = "thinking_flag"
            supported_efforts = ["low", "high"]
            reasoning_effort = "high"

            [models.own]
            provider = "p"
            reasoning = true
            reasoning_style = "thinking_flag"
            supported_efforts = ["low", "high"]
            reasoning_effort = "high"
            thinking = "high"
        "#;
        let bundle = GlobalConfig::from_toml_str(toml).unwrap().into_bundle();
        let level = |id: &str| {
            bundle
                .models
                .iter()
                .find(|m| m.profile.id == id)
                .unwrap()
                .profile
                .thinking
        };
        assert_eq!(level("inherit"), Some(ThinkingLevel::Low));
        assert_eq!(level("own"), Some(ThinkingLevel::High));
    }

    /// The global default is read, and reaches every model that does not set
    /// its own.
    #[test]
    fn a_global_level_reaches_a_model_that_sets_none() {
        let cfg: GlobalConfig =
            toml::from_str("thinking = \"max\"\n[models.m]\nprovider = \"p\"\n").unwrap();
        assert_eq!(cfg.thinking_level(), ThinkingLevel::Max);
        assert_eq!(cfg.thinking_level_for("m"), ThinkingLevel::Max);
    }

    /// A model's own level wins, including when it says `auto`: `auto` is a
    /// choice, not an absence, so it overrides a stricter global default.
    #[test]
    fn a_model_level_overrides_the_global_one() {
        let toml = "thinking = \"medium\"\n\
                    [models.low]\nprovider = \"p\"\nthinking = \"low\"\n\
                    [models.auto]\nprovider = \"p\"\nthinking = \"auto\"\n";
        let cfg: GlobalConfig = toml::from_str(toml).unwrap();
        assert_eq!(cfg.thinking_level_for("low"), ThinkingLevel::Low);
        assert_eq!(cfg.thinking_level_for("auto"), ThinkingLevel::Auto);
    }

    /// The provider's own spelling is not a public value: a user writing
    /// `xhigh` is told the real vocabulary instead of getting a parse error
    /// about an internal enum.
    #[test]
    fn the_providers_own_level_is_not_a_user_value() {
        let err = toml::from_str::<GlobalConfig>("thinking = \"xhigh\"\n").unwrap_err();
        let text = err.to_string();
        for level in ThinkingLevel::ALL {
            assert!(text.contains(level.as_str()), "{text}");
        }
        assert!(text.contains("unknown variant"), "{text}");
    }

    /// A per-model level that the model cannot express is a configuration
    /// error naming the levels it can — not a silent rounding.
    #[test]
    fn an_impossible_model_level_names_the_real_options() {
        let toml = r#"
            [models."deepseek-chat"]
            provider = "deepseek"
            reasoning = true
            reasoning_style = "thinking_flag"
            supported_efforts = ["low", "high"]
            reasoning_effort = "high"
            thinking = "minimal"
        "#;
        let err = GlobalConfig::from_toml_str(toml).unwrap_err().to_string();
        assert!(err.contains("cannot use thinking = \"minimal\""), "{err}");
        assert!(err.contains("auto, off, low, max"), "{err}");
    }

    /// A model with no reasoning at all says so in its own words.
    #[test]
    fn a_model_that_cannot_think_says_so() {
        let toml = "[models.m]\nprovider = \"p\"\nthinking = \"max\"\n";
        let err = GlobalConfig::from_toml_str(toml).unwrap_err().to_string();
        assert!(err.contains("does not reason"), "{err}");
    }

    #[test]
    fn explicit_auto_is_valid_for_unsupported_and_fixed_models() {
        for capability in ["", "reasoning = true\n"] {
            let config = format!("[models.m]\nprovider = \"p\"\n{capability}thinking = \"auto\"\n");
            assert!(GlobalConfig::from_toml_str(&config).is_ok(), "{config}");
        }
    }

    /// A level the model has to round is accepted for the *global* default: a
    /// preference that has to hold for every model cannot be an error on one.
    #[test]
    fn the_global_default_may_round_on_a_model_that_lacks_it() {
        let toml = r#"
            thinking = "medium"

            [models."deepseek-chat"]
            provider = "deepseek"
            reasoning = true
            reasoning_style = "thinking_flag"
            supported_efforts = ["low", "high"]
            reasoning_effort = "high"
        "#;
        let cfg: GlobalConfig = toml::from_str(toml).unwrap();
        assert_eq!(
            cfg.thinking_level_for("deepseek-chat"),
            ThinkingLevel::Medium
        );
    }

    /// The soft compaction percent is a SHARE of the effective input capacity,
    /// so one global number serves every model; a model entry overrides it and
    /// the lookup accepts `provider/model` or the bare id.
    #[test]
    fn the_soft_compaction_percent_resolves_global_then_model() {
        let toml = r#"
            [context]
            soft_percent = 75

            [models."deepseek-flash"]
            provider = "deepseek"
            soft_compaction_percent = 90

            [models."k3"]
            provider = "moonshot"
        "#;
        let cfg: GlobalConfig = toml::from_str(toml).unwrap();
        assert_eq!(cfg.soft_percent_for("deepseek/deepseek-flash"), Some(90));
        assert_eq!(cfg.soft_percent_for("deepseek-flash"), Some(90));
        assert_eq!(cfg.soft_percent_for("moonshot/k3"), Some(75));
        let bundle = cfg.into_bundle();
        assert_eq!(bundle.context_soft_percent, Some(75));
        assert_eq!(
            bundle.model_soft_percent,
            vec![("deepseek-flash".to_string(), 90)]
        );
    }

    /// Unset leaves the product default in force — the harness default is not a
    /// config value nobody wrote.
    #[test]
    fn an_unset_soft_percent_leaves_the_product_default() {
        let cfg: GlobalConfig = toml::from_str("[models.m]\nprovider = \"p\"\n").unwrap();
        assert_eq!(cfg.soft_percent_for("p/m"), None);
        assert_eq!(cfg.into_bundle().context_soft_percent, None);
    }

    /// Out of range is a misdeclaration named at load, per entry.
    #[test]
    fn an_impossible_soft_percent_is_refused_where_it_is_written() {
        for (toml, needle) in [
            ("[context]\nsoft_percent = 0\n", "[context]"),
            ("[context]\nsoft_percent = 101\n", "[context]"),
            (
                "[models.m]\nprovider = \"p\"\nsoft_compaction_percent = 200\n",
                "model `m`",
            ),
        ] {
            let error = GlobalConfig::from_toml_str(toml)
                .err()
                .unwrap_or_else(|| panic!("{toml} must be refused"));
            assert!(error.to_string().contains(needle), "{toml}: {error}");
        }
        assert!(GlobalConfig::from_toml_str("[context]\nsoft_percent = 100\n").is_ok());
    }

    /// A model may not invent a key: the section is closed.
    #[test]
    fn the_context_section_rejects_unknown_keys() {
        assert!(
            GlobalConfig::from_toml_str("[context]\nsoft_pct = 85\n").is_err(),
            "an unknown key must not be silently ignored"
        );
    }

    /// The canonical words survive a config round-trip: the file a user writes
    /// holds `max`, never the provider's string.
    #[test]
    fn the_canonical_words_are_what_serializes() {
        let toml = "thinking = \"max\"\n[models.m]\nprovider = \"p\"\nthinking = \"off\"\n";
        let value: toml::Value = toml::from_str(toml).unwrap();
        let cfg: GlobalConfig = toml::from_str(toml).unwrap();
        assert_eq!(cfg.thinking_level(), ThinkingLevel::Max);
        // The file a user writes and the file they get back hold the canonical
        // word, never the provider's spelling.
        assert_eq!(value["thinking"].as_str(), Some("max"));
        assert_eq!(value["models"]["m"]["thinking"].as_str(), Some("off"));
        assert_eq!(
            serde_json::to_string(&cfg.thinking_level_for("m")).unwrap(),
            "\"off\""
        );
    }

    /// The retired per-model `instructions` key must be parsed (old configs
    /// keep loading) but never change behaviour, and it must be reportable so
    /// `doctor` can flag the silent misconfiguration.
    #[test]
    fn the_retired_instructions_key_is_parsed_ignored_and_reported() {
        let cfg: GlobalConfig = toml::from_str(
            "[models.m]\nprovider = \"p\"\ninstructions = \"You are a special snowflake.\"\n",
        )
        .unwrap();
        assert_eq!(cfg.retired_model_instructions(), vec!["m".to_string()]);
        let bundle = cfg.into_bundle();
        assert_eq!(bundle.models.len(), 1);
        let json = serde_json::to_string(&bundle.models[0].profile).unwrap();
        assert!(!json.contains("snowflake"), "{json}");

        let clean: GlobalConfig = toml::from_str("[models.m]\nprovider = \"p\"\n").unwrap();
        assert!(clean.retired_model_instructions().is_empty());
    }

    /// A fresh install keeps itself current unless the user explicitly opts out.
    #[test]
    fn startup_auto_update_is_on_unless_explicitly_disabled() {
        let cfg: GlobalConfig = toml::from_str("default_model = \"mock/m\"\n").unwrap();
        assert!(cfg.update_auto(), "startup auto-update must default on");

        let cfg: GlobalConfig = toml::from_str("[update]\nauto_update = false\n").unwrap();
        assert!(!cfg.update_auto(), "an explicit opt-out is honoured");
    }

    /// The `[storage]` budget and TTL are readable, and default to unset.
    #[test]
    fn storage_budget_is_optional_and_readable() {
        let cfg: GlobalConfig = toml::from_str("default_model = \"mock/m\"\n").unwrap();
        assert_eq!(cfg.tool_cache_max_bytes(), None);
        assert_eq!(cfg.ephemeral_ttl_hours(), None);
        assert_eq!(cfg.media_max_bytes(), None);
        assert_eq!(cfg.media_grace_hours(), None);

        let cfg: GlobalConfig = toml::from_str(
            "[storage]\ntool_cache_max_bytes = 123\nephemeral_ttl_hours = 6\n\
             media_max_bytes = 456\nmedia_grace_hours = 12\n",
        )
        .unwrap();
        assert_eq!(cfg.tool_cache_max_bytes(), Some(123));
        assert_eq!(cfg.ephemeral_ttl_hours(), Some(6));
        assert_eq!(cfg.media_max_bytes(), Some(456));
        assert_eq!(cfg.media_grace_hours(), Some(12));
    }

    #[test]
    fn global_limits_are_optional_and_do_not_invent_a_budget() {
        let cfg: GlobalConfig = toml::from_str("default_model = \"mock/m\"\n").unwrap();
        assert_eq!(cfg.limits(), GlobalLimits::default());

        let cfg: GlobalConfig = toml::from_str(
            "[limits]\nmax_model_tokens = 200000\n\
             max_cost_usd_micros = 500000\nmax_duration_seconds = 7200\n",
        )
        .unwrap();
        assert_eq!(
            cfg.limits(),
            GlobalLimits {
                max_model_tokens: Some(200_000),
                max_cost_usd_micros: Some(500_000),
                max_duration_seconds: Some(7_200),
                soft_limit_percent: None,
            }
        );
    }

    /// Config Debug output reaches logs and bug reports. A plaintext provider
    /// key must never be part of it, even though the config owns one.
    #[test]
    fn global_config_debug_never_prints_a_plaintext_provider_key() {
        let cfg: GlobalConfig = toml::from_str(
            "[providers.p]\nbase_url = \"https://example.test/v1\"\n\
             api_key = \"sk-live-canary-value\"\n",
        )
        .unwrap();
        let rendered = format!("{cfg:?}");
        assert!(!rendered.contains("sk-live-canary-value"), "{rendered}");
        assert!(rendered.contains("[REDACTED]"), "{rendered}");
    }

    /// Reopening a session through the daemon leaves the client without a
    /// model registry, and the snapshot names the model but not its limits —
    /// so the footer had nothing to divide by and the context gauge stayed
    /// blank for the rest of the session. The window the user configured is
    /// readable by model ref or bare id.
    #[test]
    fn the_configured_context_window_is_readable_by_model_ref() {
        let text = render_init_config(
            "deepseek",
            "https://api.deepseek.com",
            "DEEPSEEK_API_KEY",
            "deepseek-chat",
            131_072,
        );
        let parsed = GlobalConfig::from_toml_str(&text).expect("parses");
        assert_eq!(
            parsed.context_window_for("deepseek/deepseek-chat"),
            Some(131_072)
        );
        assert_eq!(parsed.context_window_for("deepseek-chat"), Some(131_072));
        // A model with no user override still reports its embedded preset's
        // window, so a resumed session's gauge has a real denominator.
        assert_eq!(parsed.context_window_for("kimi/k3"), Some(1_048_576));
    }

    #[test]
    fn init_rendering_round_trips_through_the_parser() {
        let text = render_init_config(
            "deepseek",
            "https://api.deepseek.com",
            "DEEPSEEK_API_KEY",
            "deepseek-chat",
            131_072,
        );
        let parsed = GlobalConfig::from_toml_str(&text)
            .expect("init output must parse with the strict (deny_unknown_fields) parser");
        assert_eq!(
            parsed.default_model.as_deref(),
            Some("deepseek/deepseek-chat")
        );
        assert!(parsed.update_auto(), "a first-run config enables updates");
        assert_eq!(parsed.update_check_interval_hours(), 0);
        let doc: DocumentMut = text.parse().unwrap();
        assert_eq!(doc["update"]["auto_update"].as_bool(), Some(true));
        assert_eq!(doc["update"]["check_interval_hours"].as_integer(), Some(0));
        let bundle = parsed.into_bundle();
        assert_eq!(bundle.providers.len(), 1, "one provider: {text}");
        assert_eq!(bundle.providers[0].id, "deepseek");
        assert_eq!(bundle.providers[0].base_url, "https://api.deepseek.com");
        assert_eq!(bundle.providers[0].api_key_env, "DEEPSEEK_API_KEY");
        let model = bundle
            .models
            .iter()
            .find(|m| m.profile.id == "deepseek-chat")
            .unwrap_or_else(|| panic!("deepseek-chat must resolve: {text}"));
        assert_eq!(model.profile.limits.context_window, 131_072);
        assert!(
            bundle
                .models
                .iter()
                .any(|m| m.profile.id == "deepseek-flash"),
            "embedded presets for a configured official provider are available"
        );
    }

    #[test]
    fn profile_rendering_preserves_builtin_glm_facts() {
        for model in ["glm-5.3", "glm-5.3-flash"] {
            let expected = leveler_model_catalog::builtin_model_profile("bigmodel", model)
                .unwrap()
                .unwrap();
            let text = render_init_config_with_profile(
                "bigmodel",
                "https://open.bigmodel.cn/api/coding/paas/v4",
                "BIGMODEL_API_KEY",
                &expected,
            );
            let bundle = GlobalConfig::from_toml_str(&text).unwrap().into_bundle();
            let actual = &bundle
                .models
                .iter()
                .find(|m| m.profile.id == model)
                .unwrap_or_else(|| panic!("{model} must resolve"))
                .profile;
            assert_eq!(actual.model_id, expected.model_id);
            assert_eq!(actual.capabilities, expected.capabilities);
            assert_eq!(actual.reasoning, expected.reasoning);
            assert_eq!(actual.limits, expected.limits);
            assert_eq!(actual.compatibility, expected.compatibility);
        }
    }

    /// The lab/dogfood config and the `leveler login` output must resolve to the
    /// SAME replay contract, and neither needs to write the two protocol fields:
    /// the route's model family is the capability source.
    #[test]
    fn a_hand_written_route_resolves_the_same_contract_as_login() {
        // Shape of the Release-lab config: a DeepSeek wire model with a
        // thinking style but no compatibility block at all.
        let lab = r#"
default_model = "deepseek/deepseek-v4-flash"

[providers.deepseek]
base_url = "https://gateway.invalid/api/v1"
api_key_env = "DEEPSEEK_API_KEY"

[models."deepseek-v4-flash"]
provider = "deepseek"
model_id = "deepseek-v4-flash"
context_window = 1048576
reliable_context = 786432
max_output_tokens = 393216
streaming = true
tool_calling = true
structured_output = true
reasoning = true
reasoning_style = "thinking_flag"
reasoning_effort = "max"
"#;
        let bundle = GlobalConfig::from_toml_str(lab).unwrap().into_bundle();
        let lab_profile = &bundle.models[0].profile;
        assert_eq!(lab_profile.compatibility.reasoning_replay_scope, None);
        assert_eq!(
            lab_profile.compatibility.reasoning_content_key_required,
            None
        );
        let lab_contract = leveler_model::ReasoningReplayContract::for_route(lab_profile);
        assert_eq!(lab_contract.arm_name(), "when_tools+empty");
        leveler_model::ReasoningReplayContract::check_route(lab_profile).unwrap();

        // Login renders model facts only. It must not write the resolved
        // protocol requirement, or a generated config would be a second copy
        // of the family table and the two could drift.
        let builtin = leveler_model_catalog::builtin_model_profile("deepseek", "deepseek-flash")
            .unwrap()
            .unwrap();
        let rendered = render_init_config_with_profile(
            "deepseek",
            "https://api.deepseek.com",
            "DEEPSEEK_API_KEY",
            &builtin,
        );
        let login_bundle = GlobalConfig::from_toml_str(&rendered)
            .unwrap()
            .into_bundle();
        let login_profile = &login_bundle.models[0].profile;
        let login_contract = leveler_model::ReasoningReplayContract::for_route(login_profile);
        assert_eq!(login_contract, lab_contract);
        assert_eq!(login_profile.compatibility.reasoning_replay_scope, None);
        assert_eq!(
            login_profile.compatibility.reasoning_content_key_required,
            None
        );
    }

    /// A route that weakens its provider's required protocol must fail at
    /// startup with the model and field named — not on the first tool request.
    #[test]
    fn a_weakening_declaration_is_refused_when_the_registry_is_built() {
        let text = r#"
[providers.deepseek]
base_url = "https://gateway.invalid/api/v1"
api_key_env = "DEEPSEEK_API_KEY"

[models."deepseek-flash"]
provider = "deepseek"
model_id = "deepseek-flash"
context_window = 131072
reliable_context = 65536
max_output_tokens = 8192
streaming = true
tool_calling = true
reasoning = true
reasoning_style = "thinking_flag"
reasoning_effort = "high"
reasoning_replay_scope = "never"
"#;
        let bundle = GlobalConfig::from_toml_str(text).unwrap().into_bundle();
        let error = leveler_provider::ProviderRegistry::build(leveler_provider::RegistryInputs {
            providers: Vec::new(),
            models: bundle
                .models
                .iter()
                .map(|model| model.profile.clone())
                .collect(),
        })
        .err()
        .expect("the illegal declaration is refused");
        let message = error.to_string();
        assert!(message.contains("deepseek-flash"), "{message}");
        assert!(message.contains("reasoning_replay_scope"), "{message}");
        assert!(message.contains("HTTP 400"), "{message}");
    }

    /// The exact configuration a user reaches for when they want to stop paying
    /// for replayed reasoning on a preserved-thinking GLM route: the two settings
    /// contradict each other, and the refusal must name the mode rather than the
    /// generic protocol rule.
    #[test]
    fn a_preserved_thinking_route_cannot_disable_replay_from_a_user_config() {
        let text = r#"
[providers.bigmodel]
base_url = "https://open.bigmodel.cn/api/coding/paas/v4"
api_key_env = "BIGMODEL_API_KEY"

[models."glm-5.3"]
provider = "bigmodel"
model_id = "glm-5.3"
context_window = 1048576
reliable_context = 786432
max_output_tokens = 131072
streaming = true
reasoning = true
reasoning_style = "thinking_flag"
supported_efforts = ["low", "high", "max"]
reasoning_effort = "max"
preserved_thinking = true
forced = true
passback_reasoning_content = false
"#;
        let bundle = GlobalConfig::from_toml_str(text).unwrap().into_bundle();
        let error = leveler_provider::ProviderRegistry::build(leveler_provider::RegistryInputs {
            providers: Vec::new(),
            models: bundle
                .models
                .iter()
                .map(|model| model.profile.clone())
                .collect(),
        })
        .err()
        .expect("preserved thinking without replay is refused");
        let message = error.to_string();
        assert!(message.contains("glm-5.3"), "{message}");
        assert!(message.contains("preserved_thinking"), "{message}");

        // The same route with the mode turned off is a legal exit: the request
        // then really clears prior thinking instead of only not returning it.
        let cleared = text.replace("preserved_thinking = true", "preserved_thinking = false");
        let bundle = GlobalConfig::from_toml_str(&cleared).unwrap().into_bundle();
        let profile = bundle.models[0].profile.clone();
        leveler_provider::ProviderRegistry::build(leveler_provider::RegistryInputs {
            providers: Vec::new(),
            models: bundle
                .models
                .iter()
                .map(|model| model.profile.clone())
                .collect(),
        })
        .expect("a cleared mode may stop replaying");
        let contract = leveler_model::ReasoningReplayContract::for_route(&profile);
        assert_eq!(contract.arm_name(), "never");
    }

    /// A generated config writes no replay fields at all, and a provider with no
    /// historical-reasoning channel never receives fields it never asked for.
    #[test]
    fn a_non_replay_route_keeps_writing_no_replay_fields() {
        let profile = leveler_model_catalog::builtin_model_profile("bigmodel", "glm-5.3")
            .unwrap()
            .unwrap();
        let text = render_init_config_with_profile(
            "bigmodel",
            "https://open.bigmodel.cn/api/coding/paas/v4",
            "BIGMODEL_API_KEY",
            &profile,
        );
        let doc: DocumentMut = text.parse().unwrap();
        assert!(
            doc["models"]["glm-5.3"]
                .get("reasoning_replay_scope")
                .is_none(),
            "{text}"
        );
        assert!(
            doc["models"]["glm-5.3"]
                .get("reasoning_content_key_required")
                .is_none(),
            "{text}"
        );
        // The facts that ARE the route's own are written.
        assert_eq!(
            doc["models"]["glm-5.3"]["preserved_thinking"].as_bool(),
            Some(true)
        );
        assert_eq!(doc["models"]["glm-5.3"]["forced"].as_bool(), Some(true));

        let mut plain = profile.clone();
        plain.model_id = "gpt-4o".into();
        plain.provider = "openai".into();
        plain.compatibility = CompatibilityConfig::default();
        let text = render_init_config_with_profile(
            "openai",
            "https://api.openai.com/v1",
            "OPENAI_API_KEY",
            &plain,
        );
        let doc: DocumentMut = text.parse().unwrap();
        assert!(
            doc["models"]["glm-5.3"]
                .get("reasoning_replay_scope")
                .is_none(),
            "{text}"
        );
        assert!(
            doc["models"]["glm-5.3"]
                .get("reasoning_content_key_required")
                .is_none(),
            "{text}"
        );
    }

    #[test]
    fn profile_rendering_preserves_explicit_anthropic_thinking_modes() {
        let mut profile =
            leveler_model_catalog::builtin_model_profile("deepseek", "deepseek-flash")
                .unwrap()
                .unwrap();
        profile.protocol = ProtocolKind::AnthropicMessages;
        for style in [
            ReasoningStyle::AdaptiveThinking,
            ReasoningStyle::BudgetedThinking {
                budget_tokens: 2048,
            },
        ] {
            profile.reasoning.style = style;
            let text = render_init_config_with_profile(
                "deepseek",
                "https://example.invalid",
                "TEST_KEY",
                &profile,
            );
            let bundle = GlobalConfig::from_toml_str(&text).unwrap().into_bundle();
            assert_eq!(bundle.models[0].profile.reasoning.style, style);
        }
    }

    #[test]
    fn first_run_config_explains_every_setting_in_chinese_and_english() {
        let profile = leveler_model_catalog::builtin_model_profile("deepseek", "deepseek-flash")
            .unwrap()
            .unwrap();
        let text = render_init_config_with_profile(
            "deepseek",
            "https://api.deepseek.com",
            "DEEPSEEK_API_KEY",
            &profile,
        );
        let lines = text.lines().collect::<Vec<_>>();
        for (index, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('[') {
                continue;
            }
            assert!(trimmed.contains('='), "unexpected generated line: {line}");
            assert!(index >= 2, "setting has no bilingual comment: {line}");
            let zh = lines[index - 2].trim();
            let en = lines[index - 1].trim();
            assert!(
                zh.starts_with("# ") && !zh.is_ascii(),
                "missing Chinese comment before: {line}"
            );
            assert!(
                en.starts_with("# ") && en.is_ascii(),
                "missing English comment before: {line}"
            );
        }
    }

    #[test]
    fn minimal_provider_config_renders_and_resolves_a_custom_gateway() {
        let text = render_minimal_provider_config(
            "custom",
            "deepseek-flash",
            Some("https://example.com/v1"),
            Some("openai_chat"),
            Some("sk-test"),
        );
        assert!(!text.contains("[models"), "{text}");
        let bundle = GlobalConfig::from_toml_str(&text)
            .unwrap()
            .into_bundle_with(
                Vec::new(),
                Vec::new(),
                &leveler_provider::CapabilityCache::default(),
            )
            .unwrap();
        let provider = &bundle.providers[0];
        assert_eq!(provider.base_url, "https://example.com/v1");
        assert_eq!(provider.protocol, ProtocolKind::OpenAiChat);
        assert_eq!(provider.api_key.as_deref(), Some("sk-test"));
        let profile = &bundle
            .models
            .iter()
            .find(|m| m.profile.provider == "custom" && m.profile.id == "deepseek-flash")
            .expect("default model resolves")
            .profile;
        assert_eq!(profile.limits.context_window, 1_048_576);
        assert!(profile.capabilities.vision);
    }

    #[test]
    fn a_model_override_without_provider_is_inferred_only_when_unambiguous() {
        // Single-field override form from the docs: provider inferred from the
        // configured official preset.
        let toml = r#"
            default_model = "deepseek/deepseek-flash"

            [providers.deepseek]
            api_key = "sk-test"

            [models."deepseek-flash"]
            vision = false
        "#;
        let bundle = GlobalConfig::from_toml_str(toml).unwrap().into_bundle();
        let flash = &bundle
            .models
            .iter()
            .find(|m| m.profile.provider == "deepseek" && m.profile.id == "deepseek-flash")
            .unwrap()
            .profile;
        assert!(!flash.capabilities.vision);
        assert_eq!(flash.limits.context_window, 1_048_576);

        // Two providers and no default naming the model: ambiguous, must name
        // the provider instead of guessing.
        let ambiguous = r#"
            [providers.a]
            base_url = "https://a.example/v1"

            [providers.b]
            base_url = "https://b.example/v1"

            [models."mystery"]
            context_window = 8192
        "#;
        let error = GlobalConfig::from_toml_str(ambiguous)
            .unwrap_err()
            .to_string();
        assert!(error.contains("must name `provider`"), "{error}");
    }

    #[test]
    fn init_rendering_escapes_awkward_values() {
        // Values are user input; a quote or backslash must not corrupt the TOML.
        let text = render_init_config(
            "my-provider",
            "https://例子.example/v1?a=\"b\"",
            "MY_KEY",
            "model.v1",
            8192,
        );
        GlobalConfig::from_toml_str(&text).expect("escaped values must still parse");
    }

    /// The completion judge is gone. Its keys are still accepted so an
    /// existing config file keeps parsing under `deny_unknown_fields`, and
    /// they reach nothing.
    #[test]
    fn legacy_completion_judge_keys_still_parse_and_are_ignored() {
        let legacy = GlobalConfig::from_toml_str(
            "[agents]
completion_judge_model = \"deepseek/deepseek-v4-pro\"
completion_judge_timeout_seconds = 180
",
        )
        .expect("legacy judge keys must still parse");
        let _ = legacy.into_bundle();
    }

    #[test]
    fn expands_a_compact_toml_into_a_full_bundle() {
        let toml = r#"
            default_model = "deepseek/deepseek-v4-pro"

            [providers.deepseek]
            base_url = "https://api.deepseek.com"
            api_key_env = "DEEPSEEK_API_KEY"

            [models."deepseek-v4-pro"]
            provider = "deepseek"
            context_window = 131072
            vision = true
        "#;
        let cfg: GlobalConfig = toml::from_str(toml).unwrap();
        let bundle = cfg.into_bundle();

        assert_eq!(
            bundle.default_model.as_deref(),
            Some("deepseek/deepseek-v4-pro")
        );
        assert_eq!(bundle.providers.len(), 1);
        assert_eq!(bundle.providers[0].id, "deepseek");
        assert_eq!(bundle.providers[0].protocol, ProtocolKind::OpenAiChat);

        let m = &bundle
            .models
            .iter()
            .find(|m| m.profile.id == "deepseek-v4-pro")
            .expect("deepseek-v4-pro must resolve");
        assert_eq!(m.profile.id, "deepseek-v4-pro");
        assert_eq!(m.profile.model_id, "deepseek-v4-pro");
        assert_eq!(m.profile.provider, "deepseek");
        assert!(m.profile.capabilities.vision);
        assert!(m.profile.capabilities.streaming);
        assert!(m.profile.capabilities.tool_calling);
        assert!(m.profile.capabilities.parallel_tool_calls);
        assert!(m.profile.capabilities.structured_output);
        assert_eq!(m.profile.limits.context_window, 131072);
        assert_eq!(m.profile.limits.reliable_context, 65536);
        assert_eq!(
            m.profile.limits.limits_source,
            ContextLimitSource::DefaultReliable,
            "reliable_context omitted -> loader half-window assumption"
        );
        assert_eq!(m.profile.limits.max_tool_schema_bytes, 32768);
        assert_eq!(m.profile.limits.max_parallel_tool_calls, 0);
        // Not set in the TOML above → defaults to 8192.
        assert_eq!(m.profile.limits.max_output_tokens, 8192);
        // Tier bindings are retired: global models never carry a policy ref.
        assert_eq!(m.policy, None);
    }

    #[test]
    fn reasoning_style_and_effort_reach_the_profile() {
        let toml = r#"
            [providers.deepseek]
            base_url = "https://api.deepseek.com"

            [models."deepseek-v4-pro"]
            provider = "deepseek"
            reasoning = true
            reasoning_style = "thinking_flag"
            reasoning_effort = "high"
        "#;
        let cfg: GlobalConfig = toml::from_str(toml).unwrap();
        let bundle = cfg.into_bundle();
        let r = &bundle
            .models
            .iter()
            .find(|m| m.profile.id == "deepseek-v4-pro")
            .expect("deepseek-v4-pro must resolve")
            .profile
            .reasoning;
        assert_eq!(r.style, ReasoningStyle::ThinkingFlag);
        assert_eq!(r.default_effort, Some(ReasoningEffort::High));
        // The preset's capability list is inherited; only the user's declared
        // default changed.
        assert_eq!(
            r.supported_efforts,
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::High,
                ReasoningEffort::Max
            ]
        );
    }

    #[test]
    fn invalid_custom_reasoning_is_a_load_error() {
        let toml = r#"
            [providers.deepseek]
            base_url = "https://api.deepseek.com"

            [models.broken]
            provider = "deepseek"
            reasoning = true
            reasoning_style = "thinking_flag"
            reasoning_effort = "medium"
            supported_efforts = ["high", "max"]
        "#;
        let err = GlobalConfig::from_toml_str(toml).unwrap_err().to_string();
        assert!(err.contains("not in supported_efforts"), "{err}");
    }

    #[test]
    fn reasoning_defaults_to_sending_nothing() {
        let toml = r#"
            [providers.deepseek]
            base_url = "https://api.deepseek.com"

            [models."deepseek-chat"]
            provider = "deepseek"
        "#;
        let cfg: GlobalConfig = toml::from_str(toml).unwrap();
        let bundle = cfg.into_bundle();
        let r = &bundle.models[0].profile.reasoning;
        assert_eq!(r.style, ReasoningStyle::None);
        assert_eq!(r.default_effort, None);
    }

    #[test]
    fn global_model_accepts_complete_capability_and_limit_facts() {
        let toml = r#"
            [providers.openai]
            base_url = "https://api.openai.com"

            [models."capable"]
            provider = "openai"
            streaming = false
            tool_calling = false
            parallel_tool_calls = true
            structured_output = false
            context_window = 200000
            reliable_context = 180000
            max_output_tokens = 32000
            max_tool_schema_bytes = 65536
            max_parallel_tool_calls = 8
        "#;
        let bundle = toml::from_str::<GlobalConfig>(toml).unwrap().into_bundle();
        let profile = &bundle
            .models
            .iter()
            .find(|m| m.profile.id == "capable")
            .expect("capable model must resolve")
            .profile;
        assert!(!profile.capabilities.streaming);
        assert!(!profile.capabilities.tool_calling);
        assert!(profile.capabilities.parallel_tool_calls);
        assert!(!profile.capabilities.structured_output);
        assert_eq!(profile.limits.reliable_context, 180000);
        assert_eq!(profile.limits.max_tool_schema_bytes, 65536);
        assert_eq!(profile.limits.max_parallel_tool_calls, 8);
        assert_eq!(
            profile.limits.limits_source,
            ContextLimitSource::Declared,
            "both window and reliable declared"
        );
    }

    #[test]
    fn omitted_context_limits_are_reported_as_loader_defaults_not_declared_facts() {
        let toml = r#"
            [providers.xfyun]
            base_url = "https://example.invalid/v2"

            [models."gateway-model"]
            provider = "xfyun"
            reasoning = true
        "#;
        let bundle = toml::from_str::<GlobalConfig>(toml).unwrap().into_bundle();
        let profile = &bundle.models[0].profile;
        assert_eq!(profile.limits.context_window, 131_072);
        assert_eq!(profile.limits.reliable_context, 65_536);
        assert_eq!(
            profile.limits.limits_source,
            ContextLimitSource::DefaultBoth,
            "omitting both limits must not look like a declared provider fact"
        );
    }

    #[test]
    fn mcp_servers_parse_env_as_name_references() {
        let toml = r#"
            [[mcp_servers]]
            name = "fs"
            command = "npx"
            args = ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
            env = { FOO = "LEVELER_TEST_MCP_FOO", MISSING = "LEVELER_TEST_MCP_MISSING_XYZ" }
        "#;
        let cfg = GlobalConfig::from_toml_str(toml).unwrap();
        assert_eq!(cfg.mcp_servers.len(), 1);
        let s = &cfg.mcp_servers[0];
        assert_eq!(s.name, "fs");
        assert_eq!(s.command.as_deref(), Some("npx"));
        assert_eq!(s.args.len(), 3);
        assert_eq!(
            s.env.get("FOO").map(String::as_str),
            Some("LEVELER_TEST_MCP_FOO")
        );
        assert_eq!(
            s.env.get("MISSING").map(String::as_str),
            Some("LEVELER_TEST_MCP_MISSING_XYZ")
        );
        // into_bundle resolves from process env; without those vars set, env is empty.
        // Pure resolve logic is covered by `resolve_mcp_env_refs_with_lookup`.
        let bundle = GlobalConfig::from_toml_str(toml).unwrap().into_bundle();
        assert_eq!(bundle.mcp_servers[0].name, "fs");
    }

    #[test]
    fn resolve_mcp_env_refs_with_lookup() {
        let mut refs = BTreeMap::new();
        refs.insert("FOO".into(), "SRC_FOO".into());
        refs.insert("BAR".into(), "SRC_BAR".into());
        let resolved = resolve_mcp_env_refs_with("svc", refs, |source| match source {
            "SRC_FOO" => Some("resolved-value".into()),
            _ => None,
        });
        assert_eq!(
            resolved,
            vec![("FOO".to_string(), "resolved-value".to_string())]
        );
    }

    #[test]
    fn mcp_env_plaintext_secret_is_rejected_without_echoing() {
        let secret = "sk-supersecret-mcp-value";
        let toml = format!(
            r#"
            [[mcp_servers]]
            name = "gh"
            command = "gh-mcp"
            env = {{ GITHUB_TOKEN = "{secret}" }}
        "#
        );
        let err = GlobalConfig::from_toml_str(&toml).unwrap_err();
        assert!(
            matches!(
                &err,
                GlobalConfigError::McpSecretInConfig { server, key }
                    if server == "gh" && key == "GITHUB_TOKEN"
            ),
            "expected McpSecretInConfig, got {err:?}"
        );
        assert!(
            !err.to_string().contains(secret),
            "must never echo the secret value"
        );
    }

    #[test]
    fn mcp_env_identifier_shaped_plaintext_is_rejected_without_echoing() {
        // Avoid substrings of the error template itself (e.g. the word "secret").
        for literal in ["password", "hunter2", "s3cr3tvalue"] {
            let toml = format!(
                r#"
                [[mcp_servers]]
                name = "svc"
                command = "echo"
                env = {{ API_KEY = "{literal}" }}
            "#
            );
            let err = GlobalConfig::from_toml_str(&toml).unwrap_err();
            assert!(
                matches!(
                    &err,
                    GlobalConfigError::McpSecretInConfig { server, key }
                        if server == "svc" && key == "API_KEY"
                ),
                "literal {literal:?} must be rejected, got {err:?}"
            );
            assert!(
                !err.to_string().contains(literal),
                "must never echo the literal in: {err}"
            );
        }
    }

    #[test]
    fn streamable_http_mcp_resolves_header_refs_and_rejects_secrets() {
        let toml = r#"
            [[mcp_servers]]
            name = "devorder"
            transport = "streamable_http"
            url = "http://127.0.0.1:8081/mcp"
            headers = { "X-API-Key" = "DEVORDER_MCP_API_KEY" }
            bearer_token_env = "DEVORDER_MCP_TOKEN"
        "#;
        let cfg = GlobalConfig::from_toml_str(toml).unwrap();
        let server = &cfg.mcp_servers[0];
        assert_eq!(server.url.as_deref(), Some("http://127.0.0.1:8081/mcp"));
        assert_eq!(
            server.headers.get("X-API-Key").map(String::as_str),
            Some("DEVORDER_MCP_API_KEY")
        );
        assert_eq!(
            server.bearer_token_env.as_deref(),
            Some("DEVORDER_MCP_TOKEN")
        );
        let bundle = GlobalConfig::from_toml_str(toml).unwrap().into_bundle();
        let resolved = &bundle.mcp_servers[0];
        assert!(resolved.is_streamable_http());
        assert!(resolved.headers.is_empty(), "unset env refs are omitted");
        assert!(resolved.bearer_token.is_none());

        let secret = "sk-http-mcp-must-not-echo";
        let bad = format!(
            r#"
            [[mcp_servers]]
            name = "devorder"
            url = "https://example.com/mcp"
            headers = {{ "X-API-Key" = "{secret}" }}
            "#
        );
        let err = GlobalConfig::from_toml_str(&bad).unwrap_err();
        assert!(
            matches!(err, GlobalConfigError::McpSecretInConfig { .. }),
            "{err:?}"
        );
        assert!(!err.to_string().contains(secret));

        let both = r#"
            [[mcp_servers]]
            name = "mixed"
            command = "npx"
            url = "http://127.0.0.1/mcp"
        "#;
        assert!(matches!(
            GlobalConfig::from_toml_str(both),
            Err(GlobalConfigError::McpInvalid { .. })
        ));
        let creds = r#"
            [[mcp_servers]]
            name = "creds"
            url = "http://user:pass@127.0.0.1/mcp"
        "#;
        let err = GlobalConfig::from_toml_str(creds).unwrap_err();
        assert!(
            matches!(err, GlobalConfigError::McpInvalid { .. }),
            "{err:?}"
        );
        assert!(!err.to_string().contains("pass"));
    }

    #[test]
    fn mcp_env_non_string_value_is_rejected_as_not_string() {
        let toml = r#"
            [[mcp_servers]]
            name = "svc"
            command = "echo"
            env = { API_KEY = 123 }
        "#;
        let err = GlobalConfig::from_toml_str(toml).unwrap_err();
        assert!(
            matches!(
                &err,
                GlobalConfigError::McpEnvNotString { server, key }
                    if server == "svc" && key == "API_KEY"
            ),
            "got {err:?}"
        );
    }

    #[test]
    fn max_output_tokens_is_read_from_config() {
        let toml = r#"
            [providers.deepseek]
            base_url = "https://api.deepseek.com"

            [models."m"]
            provider = "deepseek"
            max_output_tokens = 16384
        "#;
        let bundle = toml::from_str::<GlobalConfig>(toml).unwrap().into_bundle();
        let model = bundle
            .models
            .iter()
            .find(|m| m.profile.id == "m")
            .expect("m must resolve");
        assert_eq!(model.profile.limits.max_output_tokens, 16384);
    }

    #[test]
    fn explicit_context_limits_are_reported_as_declared() {
        let toml = r#"
            [providers.xfyun]
            base_url = "https://example.invalid/v2"

            [models."m"]
            provider = "xfyun"
            context_window = 65536
            reliable_context = 24576
        "#;
        let bundle = toml::from_str::<GlobalConfig>(toml).unwrap().into_bundle();
        assert_eq!(bundle.models[0].profile.limits.context_window, 65_536);
        assert_eq!(bundle.models[0].profile.limits.reliable_context, 24_576);
        assert_eq!(
            bundle.models[0].profile.limits.limits_source,
            leveler_model::ContextLimitSource::Declared
        );
    }

    #[test]
    fn one_sided_limits_report_which_side_was_defaulted() {
        let window_only = r#"
            [providers.xfyun]
            base_url = "https://example.invalid/v2"

            [models."m"]
            provider = "xfyun"
            context_window = 200000
        "#;
        let bundle = toml::from_str::<GlobalConfig>(window_only)
            .unwrap()
            .into_bundle();
        assert_eq!(
            bundle.models[0].profile.limits.limits_source,
            leveler_model::ContextLimitSource::DefaultReliable
        );

        let reliable_only = r#"
            [providers.xfyun]
            base_url = "https://example.invalid/v2"

            [models."m"]
            provider = "xfyun"
            reliable_context = 24576
        "#;
        let bundle = toml::from_str::<GlobalConfig>(reliable_only)
            .unwrap()
            .into_bundle();
        assert_eq!(
            bundle.models[0].profile.limits.limits_source,
            leveler_model::ContextLimitSource::DefaultWindow
        );
    }

    #[test]
    fn a_zero_window_is_unknown_not_a_loader_default() {
        let toml = r#"
            [providers.xfyun]
            base_url = "https://example.invalid/v2"

            [models."m"]
            provider = "xfyun"
            context_window = 0
        "#;
        let bundle = toml::from_str::<GlobalConfig>(toml).unwrap().into_bundle();
        assert_eq!(
            bundle.models[0].profile.limits.limits_source,
            leveler_model::ContextLimitSource::Unknown
        );
    }

    #[test]
    fn empty_config_yields_empty_bundle() {
        let bundle = GlobalConfig::default().into_bundle();
        assert!(bundle.providers.is_empty());
        assert!(bundle.models.is_empty());
        assert!(bundle.default_model.is_none());
        assert!(bundle.lang.is_none());
    }

    #[test]
    fn lang_is_read_from_config() {
        let toml = r#"
            default_model = "deepseek/m"
            lang = "zh"
            [providers.deepseek]
            base_url = "https://api.deepseek.com"
            [models.m]
            provider = "deepseek"
        "#;
        let cfg: GlobalConfig = toml::from_str(toml).unwrap();
        assert_eq!(cfg.lang.as_deref(), Some("zh"));
        assert_eq!(cfg.into_bundle().lang.as_deref(), Some("zh"));
    }

    #[test]
    fn ui_theme_is_read_from_config() {
        let toml = r#"
            [ui]
            theme = "night"
        "#;
        let cfg: GlobalConfig = toml::from_str(toml).unwrap();
        assert_eq!(cfg.into_bundle().theme.as_deref(), Some("night"));
    }

    #[test]
    fn vcs_co_author_can_be_disabled() {
        let config = GlobalConfig::from_toml_str("[vcs]\nco_author = false\n")
            .expect("vcs.co_author must be a valid setting");
        assert!(!config.into_bundle().vcs_co_author);
        assert!(GlobalConfig::default().into_bundle().vcs_co_author);
    }

    #[test]
    fn the_update_section_is_on_by_default_and_configurable() {
        let default = GlobalConfig::from_toml_str("").unwrap();
        assert!(default.update_auto());
        assert_eq!(default.update_check_interval_hours(), 0);

        let on = GlobalConfig::from_toml_str("[update]\nauto_update = true\n").unwrap();
        assert!(on.update_auto());

        let off = GlobalConfig::from_toml_str("[update]\nauto_update = false\n").unwrap();
        assert!(!off.update_auto());

        let hourly = GlobalConfig::from_toml_str("[update]\ncheck_interval_hours = 6\n").unwrap();
        assert_eq!(hourly.update_check_interval_hours(), 6);

        // Zero is the default: every start checks.
        let zero = GlobalConfig::from_toml_str("[update]\ncheck_interval_hours = 0\n").unwrap();
        assert_eq!(zero.update_check_interval_hours(), 0);
    }

    #[test]
    fn a_typo_in_the_update_section_is_rejected() {
        assert!(GlobalConfig::from_toml_str("[update]\nauto_updates = true\n").is_err());
    }

    #[test]
    fn unknown_field_is_rejected() {
        // deny_unknown_fields catches typos rather than silently ignoring them.
        assert!(toml::from_str::<GlobalConfig>("bogus_key = 1").is_err());
    }

    #[test]
    fn a_configured_browser_reaches_the_resolved_bundle_and_unset_stays_automatic() {
        let configured = GlobalConfig::from_toml_str("[browser]\ndefault = \"chrome\"\n")
            .unwrap()
            .into_bundle();
        assert_eq!(
            configured.browser_default,
            Some(leveler_browser::BrowserProduct::Chrome)
        );
        let automatic = GlobalConfig::from_toml_str("").unwrap().into_bundle();
        assert_eq!(automatic.browser_default, None);
    }

    #[test]
    fn unknown_browser_is_rejected_instead_of_selecting_another_product() {
        let err = GlobalConfig::from_toml_str("[browser]\ndefault = \"chorome\"\n")
            .expect_err("a browser typo must be an error");
        assert!(err.to_string().contains("[browser].default"), "{err}");
        assert!(err.to_string().contains("chorome"), "{err}");
    }

    #[test]
    fn provider_headers_reach_the_provider_config() {
        // Some endpoints gate on User-Agent; the global TOML must be able to set it.
        let toml = r#"
[providers.kimi]
base_url = "https://api.kimi.com/coding/v1"
headers = { user-agent = "custom-client/0.1.0" }
"#;
        let bundle = toml::from_str::<GlobalConfig>(toml).unwrap().into_bundle();
        let provider = &bundle.providers[0];
        assert_eq!(
            provider.headers.get("user-agent").map(String::as_str),
            Some("custom-client/0.1.0")
        );
    }

    #[test]
    fn plaintext_provider_api_key_is_accepted() {
        let toml = "[providers.kimi]\nbase_url = \"https://e\"\napi_key = \"sk-supersecret\"\napi_key_env = \"KIMI_API_KEY\"\n";
        let bundle = GlobalConfig::from_toml_str(toml).unwrap().into_bundle();
        let p = &bundle.providers[0];
        assert_eq!(p.id, "kimi");
        assert_eq!(p.api_key.as_deref(), Some("sk-supersecret"));
        assert_eq!(p.api_key_env, "KIMI_API_KEY");
    }

    #[test]
    fn supports_temperature_defaults_true_and_can_be_disabled() {
        let toml = r#"
[providers.kimi]
base_url = "https://api.kimi.com/coding/v1"

[models."kimi-for-coding"]
provider = "kimi"
supports_temperature = false

[models."normal"]
provider = "kimi"
"#;
        let bundle = toml::from_str::<GlobalConfig>(toml).unwrap().into_bundle();
        let find = |id: &str| {
            bundle
                .models
                .iter()
                .find(|m| m.profile.id == id)
                .unwrap()
                .profile
                .compatibility
                .supports_temperature
        };
        assert!(!find("kimi-for-coding"), "explicit false must be honored");
        assert!(find("normal"), "omitted must default to true");
    }

    #[test]
    fn thinking_forced_tool_choice_defaults_true_and_can_be_disabled() {
        let toml = r#"
[providers.deepseek]
base_url = "https://api.deepseek.com"

[models."thinking-forced-incompatible"]
provider = "deepseek"
thinking_supports_forced_tool_choice = false

[models."legacy"]
provider = "deepseek"
"#;
        let bundle = toml::from_str::<GlobalConfig>(toml).unwrap().into_bundle();
        let find = |id: &str| {
            bundle
                .models
                .iter()
                .find(|m| m.profile.id == id)
                .unwrap()
                .profile
                .compatibility
                .thinking_supports_forced_tool_choice
        };
        assert!(
            !find("thinking-forced-incompatible"),
            "explicit false must reach the profile"
        );
        assert!(
            find("legacy"),
            "legacy profiles keep the compatible default"
        );
    }

    #[test]
    fn reasoning_replay_scope_is_undeclared_by_default_and_accepts_both_spellings() {
        let toml = r#"
[providers.deepseek]
base_url = "https://api.deepseek.com"

[models."legacy-bool"]
provider = "deepseek"
passback_reasoning_content = true

[models."explicit-scope"]
provider = "deepseek"
reasoning_replay_scope = "always"

[models."legacy"]
provider = "deepseek"
"#;
        let bundle = toml::from_str::<GlobalConfig>(toml).unwrap().into_bundle();
        let find = |id: &str| {
            bundle
                .models
                .iter()
                .find(|m| m.profile.id == id)
                .unwrap()
                .profile
                .compatibility
                .reasoning_replay_scope
        };
        assert_eq!(
            find("legacy-bool"),
            Some(leveler_model::ReasoningReplayScope::WhenToolsPresent),
            "the pre-existing boolean keeps its exact meaning"
        );
        assert_eq!(
            find("explicit-scope"),
            Some(leveler_model::ReasoningReplayScope::Always),
            "a route may declare the unconditional channel"
        );
        assert_eq!(
            find("legacy"),
            None,
            "an undeclared route makes no claim; the model family decides"
        );
    }

    #[test]
    fn passback_reasoning_content_is_undeclared_by_default_and_can_be_enabled() {
        let toml = r#"
[providers.deepseek]
base_url = "https://api.deepseek.com"

[models."needs-passback"]
provider = "deepseek"
passback_reasoning_content = true

[models."legacy"]
provider = "deepseek"
"#;
        let bundle = toml::from_str::<GlobalConfig>(toml).unwrap().into_bundle();
        let find = |id: &str| {
            bundle
                .models
                .iter()
                .find(|m| m.profile.id == id)
                .unwrap()
                .profile
                .compatibility
                .reasoning_replay_scope
                == Some(leveler_model::ReasoningReplayScope::WhenToolsPresent)
        };
        assert!(
            find("needs-passback"),
            "explicit true must reach the profile"
        );
        assert!(!find("legacy"), "legacy profiles never send the key");
    }

    #[test]
    fn save_default_model_preserves_unrelated_keys_and_comments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "# keep me\ndefault_model = \"old/a\"\n\n[providers.p]\nbase_url = \"http://x\"\n",
        )
        .unwrap();

        GlobalConfig::save_default_model_at(&path, &leveler_model::ModelRef::new("new", "b"))
            .unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# keep me"), "comments must survive: {text}");
        assert!(
            text.contains("[providers.p]") && text.contains("http://x"),
            "unrelated tables must survive: {text}"
        );
        let reloaded = GlobalConfig::from_toml_str(&text).unwrap();
        assert_eq!(reloaded.default_model.as_deref(), Some("new/b"));
    }

    #[test]
    fn a_parse_error_does_not_quote_the_offending_secret_line() {
        let secret = "sk-e2e-global-config-secret";
        let error = GlobalConfig::from_toml_str(&format!(
            "default_model = \"p/m\"\n[[mcp_servers]]\nname = \"broken\"\nenv = {{ API_KEY = \"{secret}\" \n"
        ))
        .unwrap_err();
        assert!(
            !error.to_string().contains(secret),
            "global config parse error leaked the value: {error}"
        );
        assert!(
            error.to_string().contains("line"),
            "the location was lost: {error}"
        );
    }

    #[test]
    fn save_default_model_creates_a_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/config.toml");

        GlobalConfig::save_default_model_at(&path, &leveler_model::ModelRef::new("p", "m"))
            .unwrap();

        assert_eq!(
            GlobalConfig::from_toml_str(&std::fs::read_to_string(&path).unwrap())
                .unwrap()
                .default_model
                .as_deref(),
            Some("p/m")
        );
    }

    /// The file can carry provider API keys and MCP environment blocks, so a
    /// config this process writes must not be readable by other local users.
    #[cfg(unix)]
    #[test]
    fn a_saved_config_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        GlobalConfig::save_default_model_at(&path, &leveler_model::ModelRef::new("p", "m"))
            .unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn save_default_model_reports_a_write_failure() {
        let dir = tempfile::tempdir().unwrap();
        // A directory where the config file belongs is never writable, so the
        // caller (and the TUI above it) sees a real failure instead of a
        // silently unchanged default.
        let path = dir.path().join("config.toml");
        std::fs::create_dir(&path).unwrap();

        let error =
            GlobalConfig::save_default_model_at(&path, &leveler_model::ModelRef::new("p", "m"))
                .unwrap_err();
        assert!(matches!(error, GlobalConfigError::Write(_)), "{error:?}");
    }

    // ── [web.search]: a search backend independent of every model ───────────

    #[test]
    fn plaintext_search_api_key_is_accepted_without_debug_exposure() {
        let cfg = GlobalConfig::from_toml_str(
            r#"
            [web.search]
            provider = "deepseek"
            api_key = "  search-key-fixture  "
            api_key_env = "MY_SEARCH_KEY"
            "#,
        )
        .expect("the search backend accepts a configured API key");
        assert!(!format!("{cfg:?}").contains("search-key-fixture"));
        let search = cfg.into_bundle().web_search.expect("configured");
        assert_eq!(search.api_key_env, "MY_SEARCH_KEY");
        assert_eq!(search.configured_api_key(), Some("search-key-fixture"));
        assert!(!format!("{search:?}").contains("search-key-fixture"));
    }

    #[test]
    fn a_deepseek_search_section_gets_the_documented_defaults() {
        let cfg = GlobalConfig::from_toml_str(
            r#"
            [web.search]
            provider = "deepseek"
            "#,
        )
        .unwrap();
        let search = cfg.into_bundle().web_search.expect("configured");
        assert_eq!(search.provider, SearchProviderKind::DeepSeek);
        assert_eq!(search.api_key_env, "DEEPSEEK_API_KEY");
        assert_eq!(search.base_url, None, "the provider default applies");
        assert_eq!(search.max_results, 5);
        assert_eq!(search.timeout, Duration::from_millis(15_000));
    }

    #[test]
    fn tavily_keeps_its_legacy_credential_variable() {
        let cfg = GlobalConfig::from_toml_str(
            r#"
            [web.search]
            provider = "tavily"
            "#,
        )
        .unwrap();
        let search = cfg.into_bundle().web_search.expect("configured");
        assert_eq!(search.provider, SearchProviderKind::Tavily);
        assert_eq!(search.api_key_env, "LEVELER_SEARCH_API_KEY");
    }

    /// No section means no search: the old environment-only Tavily path is
    /// gone, and no provider is enabled implicitly.
    #[test]
    fn an_absent_search_section_disables_search() {
        let cfg = GlobalConfig::from_toml_str("default_model = \"p/m\"\n").unwrap();
        assert!(cfg.into_bundle().web_search.is_none());
    }

    /// The search endpoint must never be inferred from a model provider's
    /// base URL — a gateway that serves chat need not serve `/v1/tools`.
    #[test]
    fn a_model_provider_base_url_never_becomes_the_search_endpoint() {
        let cfg = GlobalConfig::from_toml_str(
            r#"
            [providers.deepseek]
            base_url = "https://gateway.example/api/v1"
            api_key_env = "GATEWAY_KEY"

            [web.search]
            provider = "deepseek"
            "#,
        )
        .unwrap();
        let search = cfg.into_bundle().web_search.expect("configured");
        assert_eq!(search.base_url, None);
        assert_eq!(search.api_key_env, "DEEPSEEK_API_KEY");
        assert_eq!(
            leveler_tools::search::DEEPSEEK_SEARCH_BASE_URL,
            "https://api.deepseek.com/v1/tools"
        );
    }

    #[test]
    fn search_settings_accept_explicit_values() {
        let cfg = GlobalConfig::from_toml_str(
            r#"
            [web.search]
            provider = "deepseek"
            api_key_env = "MY_SEARCH_KEY"
            base_url = "https://search.example/v1/tools/"
            max_results = 12
            timeout_ms = 2500
            "#,
        )
        .unwrap();
        let search = cfg.into_bundle().web_search.expect("configured");
        assert_eq!(search.api_key_env, "MY_SEARCH_KEY");
        assert_eq!(
            search.base_url.as_deref(),
            Some("https://search.example/v1/tools")
        );
        assert_eq!(search.max_results, 12);
        assert_eq!(search.timeout, Duration::from_millis(2500));
    }

    #[test]
    fn an_unknown_search_provider_is_named_at_load() {
        let error = GlobalConfig::from_toml_str(
            r#"
            [web.search]
            provider = "openai"
            "#,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("deepseek or tavily"), "{error}");
        assert!(error.contains("openai"), "{error}");
    }

    #[test]
    fn out_of_range_search_bounds_are_rejected() {
        for body in [
            "[web.search]\nprovider = \"deepseek\"\nmax_results = 0\n",
            "[web.search]\nprovider = \"deepseek\"\nmax_results = 51\n",
            "[web.search]\nprovider = \"deepseek\"\ntimeout_ms = 0\n",
            "[web.search]\nprovider = \"deepseek\"\ntimeout_ms = 600001\n",
            "[web.search]\nprovider = \"deepseek\"\napi_key_env = \"  \"\n",
            "[web.search]\nprovider = \"deepseek\"\nbase_url = \"api.deepseek.com\"\n",
            "[web.search]\nprovider = \"deepseek\"\nbase_url = \"ftp://example.com\"\n",
        ] {
            assert!(
                GlobalConfig::from_toml_str(body).is_err(),
                "must reject: {body}"
            );
        }
    }

    #[test]
    fn explicit_mindspace_paths_are_kept_and_absent_paths_stay_unset_for_defaults() {
        let bundle = GlobalConfig::from_toml_str("").unwrap().into_bundle();
        assert_eq!(bundle.mindspace.vault_path, None);
        assert_eq!(bundle.mindspace.state_path, None);

        let bundle = GlobalConfig::from_toml_str(
            "[mindspace]\nenabled = true\nvault_path = \"/Users/example/Documents/MindSpace\"\nstate_path = \"/Users/example/.leveler/mindspace\"\n",
        )
        .unwrap()
        .into_bundle();
        assert_eq!(
            bundle.mindspace.vault_path.as_deref(),
            Some(std::path::Path::new("/Users/example/Documents/MindSpace"))
        );
        assert_eq!(
            bundle.mindspace.state_path.as_deref(),
            Some(std::path::Path::new("/Users/example/.leveler/mindspace"))
        );
    }
}
