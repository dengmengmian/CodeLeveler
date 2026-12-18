//! Persistent model-capability cache for remote discovery.
//!
//! Discovered capabilities are runtime data, never user configuration: they
//! live in `<leveler-home>/cache/model_capabilities.json`, separate from
//! `config.toml`, and are keyed by the full route identity
//! (`provider`, canonical endpoint, protocol, model id, account scope). A
//! different endpoint, protocol, provider or account can never read another
//! route's cached facts.
//!
//! Writes are atomic (sibling temp file + rename) and owner-only. A corrupt or
//! missing cache is an empty cache, never a startup error. A failed refresh
//! leaves the last good entries untouched.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use fs2::FileExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::ProviderConfig;
use crate::discovery::{DiscoveredCapabilities, DiscoveryError, fetch_remote_models};

/// Cache schema version. Bumping it invalidates every entry instead of
/// misreading an older layout.
pub const CACHE_SCHEMA_VERSION: u32 = 1;
/// How long a discovered entry is considered fresh.
pub const DEFAULT_TTL_SECONDS: u64 = 24 * 60 * 60;
/// A non-forced refresh of the same provider route within this window is
/// treated as the same refresh (concurrent-refresh dedupe).
pub const REFRESH_DEDUPE_SECONDS: u64 = 5;

/// The cache file path under a Leveler home root.
pub fn cache_path(home_root: &Path) -> PathBuf {
    home_root.join("cache").join("model_capabilities.json")
}

/// Identity of one model route. Every component that can change what the
/// endpoint actually offers is part of the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheIdentity {
    pub provider: String,
    pub endpoint: String,
    pub protocol: leveler_model::ProtocolKind,
    pub model_id: String,
    pub account_scope: String,
    /// Fingerprint of route-affecting headers (e.g. `anthropic-version`),
    /// excluding the user-agent. Empty when no such header is set.
    pub variant: String,
}

impl CacheIdentity {
    pub fn new(
        provider: &str,
        endpoint: &str,
        protocol: leveler_model::ProtocolKind,
        model_id: &str,
        api_key: Option<&str>,
    ) -> Self {
        Self {
            provider: provider.trim().to_string(),
            endpoint: canonical_endpoint(endpoint),
            protocol,
            model_id: model_id.trim().to_string(),
            account_scope: account_scope(api_key),
            variant: String::new(),
        }
    }

    /// Identity derived from a live provider config: same as [`Self::new`] plus
    /// a hash of headers that can change capabilities or API version behavior
    /// (for example `anthropic-version`). Changing a version header invalidates
    /// the cached facts; the raw header values are never stored.
    pub fn for_provider(provider: &ProviderConfig, model_id: &str, api_key: Option<&str>) -> Self {
        let mut identity = Self::new(
            &provider.id,
            &provider.base_url,
            provider.protocol,
            model_id,
            api_key,
        );
        identity.variant = header_variant(&provider.headers);
        identity
    }

    /// Stable hex key. Never contains the API key; only a short digest of it
    /// scopes the entry to the account that fetched it.
    pub fn key(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(format!("schema:{CACHE_SCHEMA_VERSION}\0"));
        hasher.update(self.provider.as_bytes());
        hasher.update(b"\0");
        hasher.update(self.endpoint.as_bytes());
        hasher.update(b"\0");
        hasher.update(format!("{:?}", self.protocol).as_bytes());
        hasher.update(b"\0");
        hasher.update(self.model_id.as_bytes());
        hasher.update(b"\0");
        hasher.update(self.account_scope.as_bytes());
        hasher.update(b"\0");
        hasher.update(self.variant.as_bytes());
        format!("{:x}", hasher.finalize())
    }
}

/// Normalize an endpoint for identity comparison: trim whitespace, drop
/// trailing slashes and lowercase the scheme/host.
pub fn canonical_endpoint(endpoint: &str) -> String {
    let trimmed = endpoint.trim().trim_end_matches('/');
    match trimmed.split_once("://") {
        Some((scheme, rest)) => {
            let (host, path) = match rest.find('/') {
                Some(index) => (&rest[..index], &rest[index..]),
                None => (rest, ""),
            };
            format!(
                "{}://{}{}",
                scheme.to_ascii_lowercase(),
                host.to_ascii_lowercase(),
                path
            )
        }
        None => trimmed.to_string(),
    }
}

/// A short, non-reversible account fingerprint used only to keep two accounts
/// on the same endpoint from sharing cached capabilities. Never the key itself.
pub fn account_scope(api_key: Option<&str>) -> String {
    match api_key.map(str::trim).filter(|key| !key.is_empty()) {
        Some(key) => {
            let digest = Sha256::digest(key.as_bytes());
            digest[..8]
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect()
        }
        None => String::new(),
    }
}

/// Non-empty digest of route-affecting headers other than `user-agent`.
fn header_variant(headers: &BTreeMap<String, String>) -> String {
    let mut hasher = Sha256::new();
    let mut any = false;
    for (key, value) in headers {
        if key.eq_ignore_ascii_case("user-agent") {
            continue;
        }
        any = true;
        hasher.update(key.to_ascii_lowercase().as_bytes());
        hasher.update(b"=");
        hasher.update(value.as_bytes());
        hasher.update(b"\0");
    }
    if !any {
        return String::new();
    }
    let digest = hasher.finalize();
    digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// One cached model capability entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedCapabilities {
    pub provider: String,
    pub endpoint: String,
    pub protocol: leveler_model::ProtocolKind,
    pub model_id: String,
    #[serde(default)]
    pub capabilities: DiscoveredCapabilities,
    /// Unix seconds when this entry was fetched.
    pub fetched_at: u64,
    pub ttl_seconds: u64,
    /// The URL the entry came from (never contains credentials).
    pub source: String,
}

impl CachedCapabilities {
    pub fn is_fresh(&self, now: u64) -> bool {
        now.saturating_sub(self.fetched_at) < self.ttl_seconds
    }
}

/// The on-disk cache document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityCache {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub entries: BTreeMap<String, CachedCapabilities>,
    /// Last successful refresh per provider route key (endpoint+protocol+account).
    #[serde(default)]
    pub provider_refreshes: BTreeMap<String, u64>,
    /// Per-route failure history for bounded automatic-discovery backoff.
    #[serde(default)]
    pub provider_failures: BTreeMap<String, ProviderFailure>,
}

/// Last failure/success of an automatic discovery attempt for one route.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderFailure {
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub last_failed_at: u64,
    #[serde(default)]
    pub last_success_at: u64,
}

impl ProviderFailure {
    fn latest_event(&self) -> u64 {
        self.last_failed_at.max(self.last_success_at)
    }

    /// Whether this attempt record still carries an active failure newer than
    /// the last success.
    fn failing(&self) -> bool {
        self.last_failed_at > self.last_success_at
    }
}

fn default_schema_version() -> u32 {
    CACHE_SCHEMA_VERSION
}

impl Default for CapabilityCache {
    fn default() -> Self {
        Self {
            schema_version: CACHE_SCHEMA_VERSION,
            entries: BTreeMap::new(),
            provider_refreshes: BTreeMap::new(),
            provider_failures: BTreeMap::new(),
        }
    }
}

impl CapabilityCache {
    /// Load a cache from disk. Missing, unreadable, corrupt or wrong-schema
    /// files yield an empty cache: cached discovery is an optimization, never a
    /// reason to fail a load.
    pub fn load_at(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        match serde_json::from_str::<Self>(&text) {
            Ok(cache) if cache.schema_version == CACHE_SCHEMA_VERSION => cache,
            _ => Self::default(),
        }
    }

    /// Look up an entry regardless of age (resolution may use the last known
    /// good facts while a refresh is pending or offline).
    pub fn lookup(&self, identity: &CacheIdentity) -> Option<&CachedCapabilities> {
        let entry = self.entries.get(&identity.key())?;
        // Defend against a hand-edited cache or hash collision: the stored
        // identity fields must match the requested route.
        (entry.provider == identity.provider
            && entry.endpoint == identity.endpoint
            && entry.protocol == identity.protocol
            && entry.model_id == identity.model_id)
            .then_some(entry)
    }

    /// Look up a fresh entry only.
    pub fn lookup_fresh(&self, identity: &CacheIdentity, now: u64) -> Option<&CachedCapabilities> {
        self.lookup(identity).filter(|entry| entry.is_fresh(now))
    }

    /// Record one discovered model under its identity.
    pub fn record(
        &mut self,
        identity: &CacheIdentity,
        capabilities: DiscoveredCapabilities,
        fetched_at: u64,
        ttl_seconds: u64,
        source: String,
    ) {
        self.entries.insert(
            identity.key(),
            CachedCapabilities {
                provider: identity.provider.clone(),
                endpoint: identity.endpoint.clone(),
                protocol: identity.protocol,
                model_id: identity.model_id.clone(),
                capabilities,
                fetched_at,
                ttl_seconds,
                source,
            },
        );
    }

    /// Whether this provider route was refreshed within `ttl_seconds`.
    pub fn provider_refreshed_within(&self, route_key: &str, now: u64, ttl_seconds: u64) -> bool {
        self.provider_refreshes
            .get(route_key)
            .is_some_and(|at| now.saturating_sub(*at) < ttl_seconds)
    }

    /// Whether this provider route has a recorded refresh that is older than
    /// `ttl_seconds`. A provider that was never discovered (no entry) is NOT
    /// stale: background refresh must not make unsolicited network calls for a
    /// route the user has not refreshed or logged in to.
    pub fn provider_cache_stale(&self, route_key: &str, now: u64, ttl_seconds: u64) -> bool {
        self.provider_refreshes
            .get(route_key)
            .is_some_and(|at| now.saturating_sub(*at) >= ttl_seconds)
    }

    /// Whether this provider route was refreshed within the dedupe window.
    pub fn recently_refreshed(&self, route_key: &str, now: u64, dedupe_seconds: u64) -> bool {
        self.provider_refreshes
            .get(route_key)
            .is_some_and(|at| now.saturating_sub(*at) < dedupe_seconds)
    }

    /// Remaining backoff seconds for this route after recent failed discovery
    /// attempts. `None` when there is no active failure.
    ///
    /// Backoff is exponential from 60s: 60s, 120s, 240s, ... capped at 1h.
    /// A success newer than the failure clears it.
    pub fn provider_backoff_seconds(&self, route_key: &str, now: u64) -> Option<u64> {
        let failure = self.provider_failures.get(route_key)?;
        if !failure.failing() {
            return None;
        }
        let attempts = failure.attempts.clamp(1, 6);
        let base = 60u64.saturating_mul(1u64 << (attempts - 1));
        let backoff = base.min(60 * 60);
        let elapsed = now.saturating_sub(failure.last_failed_at);
        (elapsed < backoff).then(|| backoff - elapsed)
    }

    /// Record a failed refresh attempt (does not modify capability entries).
    pub fn record_failure_at(&mut self, route_key: &str, now: u64) {
        let entry = self
            .provider_failures
            .entry(route_key.to_string())
            .or_default();
        let previous_success = entry.last_success_at;
        entry.attempts = entry.attempts.saturating_add(1).min(16);
        entry.last_failed_at = now.max(previous_success);
        entry.last_success_at = previous_success;
    }

    /// Record a successful refresh: clears any active failure while leaving a
    /// timestamp so a concurrent stale failure cannot be resurrected by merge.
    pub fn record_success_at(&mut self, route_key: &str, now: u64) {
        let entry = self
            .provider_failures
            .entry(route_key.to_string())
            .or_default();
        entry.attempts = 0;
        entry.last_failed_at = 0;
        entry.last_success_at = entry.last_success_at.max(now);
    }

    /// Write the cache atomically with owner-only permissions. Existing
    /// entries on disk are merged first so two processes refreshing different
    /// providers do not lose each other's updates; an entry already present is
    /// only replaced when this cache's copy is at least as new.
    pub fn save_merged_at(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
            leveler_core::private_fs::restrict_dir(parent)?;
        }
        // Cross-process read-merge-write under an exclusive advisory lock: two
        // writers refreshing different providers/accounts cannot lose each
        // other's entries to a lost-update race.
        let lock_path = path.with_extension("json.lock");
        let lock_file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)?;
        let _ = leveler_core::private_fs::restrict_file(&lock_path);
        lock_file.lock_exclusive()?;
        let result = {
            let mut merged = Self::load_at(path);
            for (key, entry) in &self.entries {
                match merged.entries.get(key) {
                    Some(existing) if existing.fetched_at > entry.fetched_at => {}
                    _ => {
                        merged.entries.insert(key.clone(), entry.clone());
                    }
                }
            }
            for (key, at) in &self.provider_refreshes {
                let slot = merged.provider_refreshes.entry(key.clone()).or_insert(0);
                *slot = (*slot).max(*at);
            }
            for (key, failure) in &self.provider_failures {
                match merged.provider_failures.get(key) {
                    Some(existing) if existing.latest_event() > failure.latest_event() => {}
                    Some(existing) if existing.latest_event() == failure.latest_event() => {
                        let mut merged_entry = existing.clone();
                        merged_entry.attempts = existing.attempts.max(failure.attempts);
                        merged.provider_failures.insert(key.clone(), merged_entry);
                    }
                    _ => {
                        merged
                            .provider_failures
                            .insert(key.clone(), failure.clone());
                    }
                }
            }
            merged.schema_version = CACHE_SCHEMA_VERSION;
            write_atomic(
                path,
                &serde_json::to_vec_pretty(&merged).unwrap_or_default(),
            )
        };
        let _ = FileExt::unlock(&lock_file);
        result
    }
}

static STAGE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        leveler_core::private_fs::restrict_dir(parent)?;
    }
    let sequence = STAGE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let staged = path.with_extension(format!("json.{}.{sequence}.tmp", std::process::id()));
    std::fs::write(&staged, bytes)?;
    leveler_core::private_fs::restrict_file(&staged)?;
    std::fs::rename(&staged, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&staged);
    })
}

/// Unix seconds, saturating to 0 before the epoch.
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Outcome of one refresh attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshOutcome {
    /// The listing was fetched and `models` entries were written.
    Refreshed { models: usize },
    /// Another refresh of the same provider route completed inside the dedupe
    /// window; no network request was made.
    Deduped,
    /// A recent attempt failed; automatic discovery is waiting out its backoff
    /// window. No network request was made.
    BackedOff { retry_after_seconds: u64 },
}

/// Identity of the provider route (without a model id) for refresh dedupe.
pub fn provider_route_key(
    provider: &str,
    endpoint: &str,
    protocol: leveler_model::ProtocolKind,
    api_key: Option<&str>,
) -> String {
    let identity = CacheIdentity::new(provider, endpoint, protocol, "", api_key);
    identity.key()
}

/// Provider route key for a live provider config (includes header variant).
pub fn provider_route_key_for(provider: &ProviderConfig, api_key: Option<&str>) -> String {
    CacheIdentity::for_provider(provider, "", api_key).key()
}

/// Serializes refreshes in this process so concurrent callers cannot stampede
/// the same provider listing.
static REFRESH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Fetch a provider's model listing and persist the discovered capabilities.
///
/// `force = false` skips the network when this provider route was refreshed
/// within [`REFRESH_DEDUPE_SECONDS`]. A failure never overwrites existing
/// entries: the cache file is only written after a successful listing.
pub async fn refresh_provider_capabilities_at(
    provider: &ProviderConfig,
    api_key: Option<&str>,
    cache_path: &Path,
    now: u64,
    force: bool,
) -> Result<RefreshOutcome, DiscoveryError> {
    let _guard = REFRESH_LOCK.lock().await;
    let route_key = provider_route_key_for(provider, api_key);
    let cache = CapabilityCache::load_at(cache_path);
    if !force {
        if cache.provider_refreshed_within(&route_key, now, DEFAULT_TTL_SECONDS) {
            return Ok(RefreshOutcome::Deduped);
        }
        if let Some(retry_after_seconds) = cache.provider_backoff_seconds(&route_key, now) {
            return Ok(RefreshOutcome::BackedOff {
                retry_after_seconds,
            });
        }
    }
    // Discovery resolves the key from the provider config; pass the resolved
    // key explicitly so an env-only credential works without re-reading env.
    let mut probe = provider.clone();
    if let Some(key) = api_key.map(str::trim).filter(|key| !key.is_empty()) {
        probe.api_key = Some(key.to_string());
        probe.api_key_env = String::new();
    }
    let source = crate::discovery::models_url(provider.protocol, &provider.base_url);
    let models = match fetch_remote_models(&probe).await {
        Ok(models) => models,
        Err(error) => {
            // Failure never touches capability entries; only the backoff record
            // is updated so repeated selections/restarts cannot storm.
            let mut latest = CapabilityCache::load_at(cache_path);
            latest.record_failure_at(&route_key, now);
            let _ = latest.save_merged_at(cache_path);
            return Err(error);
        }
    };
    let recorded =
        record_discovered_at(provider, api_key, &models, cache_path, now).map_err(|error| {
            DiscoveryError::Malformed {
                url: source,
                detail: format!("writing capability cache failed: {error}"),
            }
        })?;
    Ok(RefreshOutcome::Refreshed { models: recorded })
}

/// Persist one already-fetched listing. Login uses this after a single
/// `/models` request so it neither fetches twice nor leaves the cache empty.
pub fn record_discovered_at(
    provider: &ProviderConfig,
    api_key: Option<&str>,
    models: &[crate::discovery::DiscoveredModel],
    cache_path: &Path,
    now: u64,
) -> std::io::Result<usize> {
    let mut cache = CapabilityCache::load_at(cache_path);
    let source = crate::discovery::models_url(provider.protocol, &provider.base_url);
    let mut recorded = 0usize;
    for model in models {
        if model.capabilities.is_empty() {
            continue;
        }
        let identity = CacheIdentity::for_provider(provider, &model.id, api_key);
        cache.record(
            &identity,
            model.capabilities.clone(),
            now,
            DEFAULT_TTL_SECONDS,
            source.clone(),
        );
        recorded += 1;
    }
    let route_key = provider_route_key_for(provider, api_key);
    cache.provider_refreshes.insert(route_key.clone(), now);
    cache.record_success_at(&route_key, now);
    cache.save_merged_at(cache_path)?;
    Ok(recorded)
}

/// Convenience wrapper with the system clock.
pub async fn refresh_provider_capabilities(
    provider: &ProviderConfig,
    api_key: Option<&str>,
    cache_path: &Path,
    force: bool,
) -> Result<RefreshOutcome, DiscoveryError> {
    refresh_provider_capabilities_at(provider, api_key, cache_path, unix_now(), force).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_model::ProtocolKind;
    use leveler_test_support::{MockResponse, MockServer};

    fn provider(base_url: &str) -> ProviderConfig {
        ProviderConfig {
            id: "p".to_string(),
            protocol: ProtocolKind::OpenAiChat,
            base_url: base_url.to_string(),
            api_key_env: String::new(),
            api_key: Some("sk-account-a".to_string()),
            headers: Default::default(),
            timeouts: Default::default(),
        }
    }

    #[test]
    fn identity_separates_every_route_dimension() {
        let base = CacheIdentity::new(
            "p",
            "https://api.example.com/v1",
            ProtocolKind::OpenAiChat,
            "m",
            Some("sk-a"),
        );
        let same = CacheIdentity::new(
            "p",
            "https://API.example.com/v1/",
            ProtocolKind::OpenAiChat,
            "m",
            Some("sk-a"),
        );
        assert_eq!(base.key(), same.key());

        let variants = [
            CacheIdentity::new(
                "q",
                "https://api.example.com/v1",
                ProtocolKind::OpenAiChat,
                "m",
                Some("sk-a"),
            ),
            CacheIdentity::new(
                "p",
                "https://other.example.com/v1",
                ProtocolKind::OpenAiChat,
                "m",
                Some("sk-a"),
            ),
            CacheIdentity::new(
                "p",
                "https://api.example.com/v1",
                ProtocolKind::AnthropicMessages,
                "m",
                Some("sk-a"),
            ),
            CacheIdentity::new(
                "p",
                "https://api.example.com/v1",
                ProtocolKind::OpenAiChat,
                "m2",
                Some("sk-a"),
            ),
            CacheIdentity::new(
                "p",
                "https://api.example.com/v1",
                ProtocolKind::OpenAiChat,
                "m",
                Some("sk-b"),
            ),
        ];
        for variant in &variants {
            assert_ne!(base.key(), variant.key(), "{variant:?} collided");
        }
        assert!(
            !base.key().contains("sk-a"),
            "the key must never appear in the cache identity"
        );
    }

    #[test]
    fn endpoint_change_does_not_read_the_old_entry() {
        let mut cache = CapabilityCache::default();
        let old = CacheIdentity::new(
            "p",
            "https://old.example.com/v1",
            ProtocolKind::OpenAiChat,
            "m",
            None,
        );
        cache.record(
            &old,
            DiscoveredCapabilities {
                vision: Some(true),
                ..Default::default()
            },
            10,
            100,
            "u".into(),
        );
        let new = CacheIdentity::new(
            "p",
            "https://new.example.com/v1",
            ProtocolKind::OpenAiChat,
            "m",
            None,
        );
        assert!(cache.lookup(&old).is_some());
        assert!(cache.lookup(&new).is_none());
    }

    #[test]
    fn ttl_controls_freshness_not_lookup() {
        let mut cache = CapabilityCache::default();
        let identity = CacheIdentity::new("p", "https://e", ProtocolKind::OpenAiChat, "m", None);
        cache.record(
            &identity,
            DiscoveredCapabilities {
                vision: Some(true),
                ..Default::default()
            },
            1000,
            100,
            "u".into(),
        );
        assert!(cache.lookup_fresh(&identity, 1099).is_some());
        assert!(cache.lookup_fresh(&identity, 1100).is_none());
        assert!(
            cache.lookup(&identity).is_some(),
            "stale entries stay usable offline"
        );
    }

    #[test]
    fn corrupt_cache_file_recovers_as_empty_and_is_replaced() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("cache/model_capabilities.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{ not json").unwrap();
        let cache = CapabilityCache::load_at(&path);
        assert!(cache.entries.is_empty());

        let identity = CacheIdentity::new("p", "https://e", ProtocolKind::OpenAiChat, "m", None);
        let mut fresh = CapabilityCache::default();
        fresh.record(
            &identity,
            DiscoveredCapabilities::default(),
            10,
            100,
            "u".into(),
        );
        fresh.save_merged_at(&path).unwrap();
        assert!(CapabilityCache::load_at(&path).lookup(&identity).is_some());
    }

    #[test]
    fn save_merges_entries_from_two_writers() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("model_capabilities.json");
        let a = CacheIdentity::new("a", "https://a", ProtocolKind::OpenAiChat, "m", None);
        let b = CacheIdentity::new("b", "https://b", ProtocolKind::OpenAiChat, "m", None);
        let mut first = CapabilityCache::default();
        first.record(&a, DiscoveredCapabilities::default(), 10, 100, "u".into());
        first.save_merged_at(&path).unwrap();
        let mut second = CapabilityCache::default();
        second.record(&b, DiscoveredCapabilities::default(), 20, 100, "u".into());
        second.save_merged_at(&path).unwrap();
        let loaded = CapabilityCache::load_at(&path);
        assert!(loaded.lookup(&a).is_some());
        assert!(loaded.lookup(&b).is_some());
    }

    #[tokio::test]
    async fn refresh_records_capabilities_and_dedupes_concurrent_calls() {
        let server = MockServer::start_one(MockResponse::json_ok(
            r#"{"data":[{"id":"m","context_length":128000,"max_output_tokens":4096,"vision":true},{"id":"plain"}]}"#,
        ))
        .await;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("cache/model_capabilities.json");
        let cfg = provider(&server.base_url());
        let key = cfg.api_key.clone();

        // Two concurrent non-forced refreshes of the same route: one request.
        let (left, right) = tokio::join!(
            refresh_provider_capabilities_at(&cfg, key.as_deref(), &path, 100, false),
            refresh_provider_capabilities_at(&cfg, key.as_deref(), &path, 100, false),
        );
        let outcomes = [left.unwrap(), right.unwrap()];
        assert!(
            outcomes
                .iter()
                .any(|o| matches!(o, RefreshOutcome::Refreshed { models: 1 }))
        );
        assert!(
            outcomes
                .iter()
                .any(|o| matches!(o, RefreshOutcome::Deduped)),
            "{outcomes:?}"
        );
        assert_eq!(server.request_count(), 1);

        let cache = CapabilityCache::load_at(&path);
        let identity =
            CacheIdentity::new(&cfg.id, &cfg.base_url, cfg.protocol, "m", key.as_deref());
        let entry = cache.lookup(&identity).expect("entry stored");
        assert_eq!(entry.capabilities.context_window, Some(128_000));
        assert_eq!(entry.capabilities.vision, Some(true));
        // A model whose listing carried no metadata is not recorded as a
        // fabricated empty-capability entry.
        let plain = CacheIdentity::new(
            &cfg.id,
            &cfg.base_url,
            cfg.protocol,
            "plain",
            key.as_deref(),
        );
        assert!(cache.lookup(&plain).is_none());
    }

    #[tokio::test]
    async fn failed_refresh_keeps_the_last_good_cache() {
        let ok = MockServer::start_one(MockResponse::json_ok(
            r#"{"data":[{"id":"m","context_length":128000}]}"#,
        ))
        .await;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("model_capabilities.json");
        let cfg = provider(&ok.base_url());
        let key = cfg.api_key.clone();
        refresh_provider_capabilities_at(&cfg, key.as_deref(), &path, 100, true)
            .await
            .unwrap();
        let identity =
            CacheIdentity::new(&cfg.id, &cfg.base_url, cfg.protocol, "m", key.as_deref());
        assert!(CapabilityCache::load_at(&path).lookup(&identity).is_some());

        let failing = MockServer::start_one(MockResponse::server_error()).await;
        let failing_cfg = provider(&failing.base_url());
        // Same route identity except endpoint; to test the same entry we point
        // a route with the same key at a failing endpoint and verify the old
        // route's cache is untouched.
        let outcome =
            refresh_provider_capabilities_at(&failing_cfg, key.as_deref(), &path, 200, true).await;
        assert!(outcome.is_err());
        let loaded = CapabilityCache::load_at(&path);
        assert!(loaded.lookup(&identity).is_some());
    }

    #[tokio::test]
    async fn endpoint_change_after_refresh_does_not_reuse_old_cache() {
        let server = MockServer::start_one(MockResponse::json_ok(
            r#"{"data":[{"id":"m","context_length":128000}]}"#,
        ))
        .await;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("model_capabilities.json");
        let cfg = provider(&server.base_url());
        let key = cfg.api_key.clone();
        refresh_provider_capabilities_at(&cfg, key.as_deref(), &path, 100, true)
            .await
            .unwrap();

        let mut moved = cfg.clone();
        moved.base_url = format!("{}/moved", server.base_url());
        let moved_identity = CacheIdentity::new(
            &moved.id,
            &moved.base_url,
            moved.protocol,
            "m",
            key.as_deref(),
        );
        let cache = CapabilityCache::load_at(&path);
        assert!(cache.lookup(&moved_identity).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn cache_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("model_capabilities.json");
        CapabilityCache::default().save_merged_at(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[cfg(test)]
mod concurrency_and_backoff_tests {
    use super::*;
    use leveler_model::ProtocolKind;
    use leveler_test_support::{MockResponse, MockServer};

    fn provider(base_url: &str) -> ProviderConfig {
        ProviderConfig {
            id: "p".to_string(),
            protocol: ProtocolKind::OpenAiChat,
            base_url: base_url.to_string(),
            api_key_env: String::new(),
            api_key: Some("sk-account-a".to_string()),
            headers: Default::default(),
            timeouts: Default::default(),
        }
    }

    #[test]
    fn concurrent_writers_do_not_lose_each_others_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("model_capabilities.json");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let mut handles = Vec::new();
        for worker in 0..2u32 {
            let path = path.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                for round in 0..20u64 {
                    let identity = CacheIdentity::new(
                        &format!("provider-{worker}"),
                        "https://api.example.com/v1",
                        ProtocolKind::OpenAiChat,
                        &format!("model-{round}"),
                        Some(&format!("sk-{worker}")),
                    );
                    let mut cache = CapabilityCache::default();
                    cache.record(
                        &identity,
                        DiscoveredCapabilities {
                            context_window: Some(100_000 + round as u32),
                            ..Default::default()
                        },
                        100 + round,
                        86_400,
                        "https://api.example.com/v1/models".into(),
                    );
                    cache.save_merged_at(&path).unwrap();
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let loaded = CapabilityCache::load_at(&path);
        for worker in 0..2u32 {
            for round in 0..20u64 {
                let identity = CacheIdentity::new(
                    &format!("provider-{worker}"),
                    "https://api.example.com/v1",
                    ProtocolKind::OpenAiChat,
                    &format!("model-{round}"),
                    Some(&format!("sk-{worker}")),
                );
                assert!(
                    loaded.lookup(&identity).is_some(),
                    "worker {worker} model {round} was lost"
                );
            }
        }
    }

    #[test]
    fn an_older_fetch_never_overwrites_a_newer_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("model_capabilities.json");
        let identity = CacheIdentity::new(
            "p",
            "https://api.example.com/v1",
            ProtocolKind::OpenAiChat,
            "m",
            None,
        );
        let mut newer = CapabilityCache::default();
        newer.record(
            &identity,
            DiscoveredCapabilities {
                context_window: Some(200_000),
                ..Default::default()
            },
            200,
            86_400,
            "u".into(),
        );
        newer.save_merged_at(&path).unwrap();
        let mut older = CapabilityCache::default();
        older.record(
            &identity,
            DiscoveredCapabilities {
                context_window: Some(100_000),
                ..Default::default()
            },
            100,
            86_400,
            "u".into(),
        );
        older.save_merged_at(&path).unwrap();
        let loaded = CapabilityCache::load_at(&path);
        assert_eq!(
            loaded
                .lookup(&identity)
                .unwrap()
                .capabilities
                .context_window,
            Some(200_000)
        );
    }

    #[test]
    fn header_variant_change_invalidates_the_cache_entry() {
        let mut with_version = provider("https://api.example.com/v1");
        with_version
            .headers
            .insert("anthropic-version".to_string(), "2023-06-01".to_string());
        let first = CacheIdentity::for_provider(&with_version, "m", Some("sk-a"));
        let same = CacheIdentity::for_provider(&with_version, "m", Some("sk-a"));
        assert_eq!(first.key(), same.key());
        let mut bumped = with_version.clone();
        bumped
            .headers
            .insert("anthropic-version".to_string(), "2025-01-01".to_string());
        let changed = CacheIdentity::for_provider(&bumped, "m", Some("sk-a"));
        assert_ne!(first.key(), changed.key());
        assert!(!first.variant.is_empty());
        // user-agent alone does not create a variant.
        let mut ua = provider("https://api.example.com/v1");
        ua.headers
            .insert("user-agent".to_string(), "CodeLeveler/test".to_string());
        assert!(
            CacheIdentity::for_provider(&ua, "m", Some("sk-a"))
                .variant
                .is_empty()
        );
    }

    #[test]
    fn account_change_on_the_same_endpoint_is_a_separate_cache_entry() {
        let cfg = provider("https://api.example.com/v1");
        let a = CacheIdentity::for_provider(&cfg, "m", Some("sk-account-a"));
        let b = CacheIdentity::for_provider(&cfg, "m", Some("sk-account-b"));
        assert_ne!(a.key(), b.key());
        let mut cache = CapabilityCache::default();
        cache.record(
            &a,
            DiscoveredCapabilities {
                vision: Some(true),
                ..Default::default()
            },
            10,
            100,
            "u".into(),
        );
        assert!(cache.lookup(&a).is_some());
        assert!(cache.lookup(&b).is_none());
    }

    #[tokio::test]
    async fn failed_auto_refresh_backs_off_and_does_not_hammer_the_endpoint() {
        let server = MockServer::start(vec![
            MockResponse::server_error(),
            MockResponse::json_ok(r#"{"data":[{"id":"m","context_length":128000}]}"#),
        ])
        .await;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("model_capabilities.json");
        let cfg = provider(&server.base_url());
        let key = cfg.api_key.clone();

        // First non-forced attempt fails and records backoff.
        let first = refresh_provider_capabilities_at(&cfg, key.as_deref(), &path, 100, false).await;
        assert!(first.is_err());
        assert_eq!(server.request_count(), 1);
        let cache = CapabilityCache::load_at(&path);
        let route = provider_route_key_for(&cfg, key.as_deref());
        assert_eq!(cache.provider_backoff_seconds(&route, 120), Some(40));

        // Within backoff: no network request at all.
        let second = refresh_provider_capabilities_at(&cfg, key.as_deref(), &path, 120, false)
            .await
            .unwrap();
        assert!(matches!(
            second,
            RefreshOutcome::BackedOff {
                retry_after_seconds: 40
            }
        ));
        assert_eq!(server.request_count(), 1);

        // After backoff expires the next attempt succeeds and clears the failure.
        let third = refresh_provider_capabilities_at(&cfg, key.as_deref(), &path, 161, false)
            .await
            .unwrap();
        assert!(matches!(third, RefreshOutcome::Refreshed { models: 1 }));
        assert_eq!(server.request_count(), 2);
        let cache = CapabilityCache::load_at(&path);
        assert_eq!(cache.provider_backoff_seconds(&route, 162), None);

        // Fresh cache: another non-forced trigger is deduped without a request.
        let fourth = refresh_provider_capabilities_at(&cfg, key.as_deref(), &path, 162, false)
            .await
            .unwrap();
        assert!(matches!(fourth, RefreshOutcome::Deduped));
        assert_eq!(server.request_count(), 2);

        // Forced manual refresh ignores both freshness and backoff.
        let fifth = refresh_provider_capabilities_at(&cfg, key.as_deref(), &path, 163, true)
            .await
            .unwrap();
        assert!(matches!(fifth, RefreshOutcome::Refreshed { .. }));
        assert_eq!(server.request_count(), 3);
    }

    #[test]
    fn failure_record_does_not_touch_capability_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("model_capabilities.json");
        let identity = CacheIdentity::new("p", "https://e", ProtocolKind::OpenAiChat, "m", None);
        let mut cache = CapabilityCache::default();
        cache.record(
            &identity,
            DiscoveredCapabilities {
                vision: Some(true),
                ..Default::default()
            },
            10,
            100,
            "u".into(),
        );
        cache.save_merged_at(&path).unwrap();
        let mut failing = CapabilityCache::load_at(&path);
        failing.record_failure_at("route", 200);
        failing.save_merged_at(&path).unwrap();
        let loaded = CapabilityCache::load_at(&path);
        assert_eq!(
            loaded.lookup(&identity).unwrap().capabilities.vision,
            Some(true)
        );
        assert_eq!(loaded.provider_backoff_seconds("route", 210), Some(50));
    }
}
