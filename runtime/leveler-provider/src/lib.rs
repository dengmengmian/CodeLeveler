//! `leveler-provider` — provider wiring and the concrete model runtime.
//!
//! Owns provider configuration (with env expansion), capability discovery and
//! its cache, HTTP transport with retry, the [`ProviderRegistry`] that
//! implements [`leveler_model::ModelRuntime`], and basic model probing. The
//! optional shared catalog (presets/assets) lives in `leveler-model-catalog`;
//! callers inject their own `ProviderConfig` and `ModelProfile` values.
#![forbid(unsafe_code)]

pub mod capability_cache;
pub mod config;
pub mod discovery;
pub mod probe;
pub mod registry;
mod transport;

pub use capability_cache::{
    CACHE_SCHEMA_VERSION, CacheIdentity, CachedCapabilities, CapabilityCache, ProviderFailure,
    RefreshOutcome, cache_path, provider_route_key_for, record_discovered_at,
    refresh_provider_capabilities, refresh_provider_capabilities_at,
};
pub use config::{
    ConfigError, ProviderConfig, Timeouts, expand_env, expand_env_with, load_provider_config,
    resolve_api_key,
};
pub use discovery::{
    DiscoveredCapabilities, DiscoveredModel, DiscoveryError, DiscoverySchema, fetch_remote_models,
    list_remote_models, parse_models_response_for,
};
pub use probe::{
    BasicProbeReport, ProbeAttemptKind, ProbedAttempt, probe_basic, probe_basic_with_timeout,
};
pub use registry::{ProviderRegistry, RegistryError, RegistryInputs};
