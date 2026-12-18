//! `leveler-provider` — provider wiring and the concrete model runtime.
//!
//! Owns provider configuration (with env expansion), the embedded provider and
//! model catalog, capability discovery and its cache, HTTP transport with
//! retry, the [`ProviderRegistry`] that implements
//! [`leveler_model::ModelRuntime`], and basic model probing.
#![forbid(unsafe_code)]

pub mod capability_cache;
pub mod catalog;
pub mod config;
pub mod discovery;
pub mod official_facts;
pub mod presets;
pub mod probe;
pub mod registry;
mod transport;

pub use capability_cache::{
    CACHE_SCHEMA_VERSION, CacheIdentity, CachedCapabilities, CapabilityCache, ProviderFailure,
    RefreshOutcome, cache_path, provider_route_key_for, record_discovered_at,
    refresh_provider_capabilities, refresh_provider_capabilities_at,
};
pub use catalog::{
    BuiltinProvider, ModelConfigFile, ModelEvidence, builtin_model_by_id, builtin_model_profile,
    builtin_models, builtin_provider, builtin_provider_official_endpoint, builtin_providers,
    load_model_config,
};
pub use config::{
    ConfigError, ProviderConfig, Timeouts, expand_env, expand_env_with, load_provider_config,
    resolve_api_key,
};
pub use discovery::{
    DiscoveredCapabilities, DiscoveredModel, DiscoveryError, DiscoverySchema, fetch_remote_models,
    list_remote_models, parse_models_response_for,
};
pub use official_facts::{
    OfficialCompatFacts, OfficialFacts, official_facts_table, official_model_facts,
};
pub use probe::{BasicProbeReport, probe_basic};
pub use registry::{ProviderRegistry, RegistryError, RegistryInputs};
