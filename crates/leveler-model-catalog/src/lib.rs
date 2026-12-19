//! Optional shared model/provider catalog for the generic Agent Runtime.
//!
//! This crate owns the first-party provider and model preset data, aliases,
//! evidence, official facts and the self-contained YAML assets compiled into
//! consumers. The generic provider runtime (`leveler-provider`) does not depend
//! on this crate: a product that does not want the built-in catalog injects its
//! own `ProviderConfig` and `ModelProfile` values through `RegistryInputs`.
//!
//! The canonical assets live inside this crate under `assets/models` and
//! `assets/providers`, so a copy of the crate closure builds without the
//! CodeLeveler source checkout or a repository-level `configs/` directory.
#![forbid(unsafe_code)]

pub mod catalog;
pub mod official_facts;
pub mod presets;

pub use catalog::{
    BuiltinProvider, ModelConfigFile, ModelEvidence, PROVIDER_PRESET_ORDER, builtin_model_by_id,
    builtin_model_profile, builtin_models, builtin_provider, builtin_provider_official_endpoint,
    builtin_providers, load_model_config,
};
pub use official_facts::{
    OfficialCompatFacts, OfficialFacts, official_facts_table, official_model_facts,
};
pub use presets::{ProviderPreset, preset, presets};
