//! Developer tooling for the built-in model catalog lifecycle.
//!
//! `leveler catalog validate` checks preset structure, references,
//! recommendations and embedded packaging offline.
//! `leveler catalog check` fetches available model listings through the same
//! discovery stack the runtime uses and reports NEW / CHANGED / UNLISTED
//! candidates. `leveler catalog refresh` writes reviewable candidate YAML files
//! under `.dev/catalog/candidates/`; it never modifies the canonical catalog assets. No API key
//! is ever printed or written to a report.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use leveler_model::ProtocolKind;
use leveler_model_catalog::ModelEvidence;
use leveler_provider::ProviderConfig;
use leveler_provider::discovery::{
    DiscoveredCapabilities, DiscoveredModel, DiscoveryError, fetch_remote_models,
};

use crate::output::Line;

/// Model evidence older than this is flagged as stale by `catalog validate`
/// and `catalog check`; the weekly workflow and release gate therefore surface
/// a directory that has not been re-verified against vendor sources.
const EVIDENCE_MAX_AGE_DAYS: i64 = 90;

#[derive(Debug, Clone)]
struct ProviderFile {
    id: String,
    protocol: ProtocolKind,
    suggested_model: Option<String>,
}

#[derive(Debug, Clone)]
struct ModelFile {
    id: String,
    provider: String,
    profile: leveler_model::ModelProfile,
    aliases: Vec<String>,
    evidence: Option<ModelEvidence>,
    path: PathBuf,
}

#[derive(Debug, Clone, Default)]
struct Validation {
    blocks: Vec<String>,
    warnings: Vec<String>,
    providers: usize,
    models: usize,
    recommended: Vec<(String, String)>,
    provider_files: BTreeMap<String, ProviderFile>,
    model_files: BTreeMap<String, ModelFile>,
}

#[derive(Debug, Clone)]
struct Change {
    catalog_id: String,
    field: String,
    current: String,
    discovered: String,
}

#[derive(Debug, Clone)]
struct NewModel {
    provider: String,
    endpoint: String,
    id: String,
    capabilities: DiscoveredCapabilities,
}

/// One qualification dimension of a provider for this release.
#[derive(Debug, Clone, Default)]
struct QualificationDimension {
    status: String,
    required: bool,
    reason: String,
}

/// Per-provider release qualification state.
///
/// Three certification dimensions are kept apart so a successful model
/// listing can never stand in for runtime behaviour or product acceptance:
/// catalog (official listing/lifecycle), runtime (actual protocol requests),
/// and product (real CLI/TUI/Desktop flows).
#[derive(Debug, Clone)]
struct ProviderCheck {
    id: String,
    endpoint: String,
    official_endpoint: bool,
    required: bool,
    status: String,
    models_listed: usize,
    reason: String,
    catalog: QualificationDimension,
    runtime: QualificationDimension,
    product: QualificationDimension,
}

/// Result of the combined catalog check.
#[derive(Debug, Default)]
struct CatalogRun {
    validation: Validation,
    providers: Vec<ProviderCheck>,
    changes: BTreeMap<(String, String), Change>,
    new_models: BTreeMap<String, NewModel>,
    unlisted: BTreeSet<(String, String)>,
    /// Deterministic integrity-gate failures only. A non-empty list means the
    /// integrity gate result is FAIL and the release is blocked.
    blocks: Vec<String>,
    warnings: Vec<String>,
    /// Reasons the release policy blocked the candidate. Empty with ALLOW.
    release_reasons: Vec<String>,
    release_decision: &'static str,
    surveillance: &'static str,
    blocked_providers: Vec<(String, String)>,
    discovered: BTreeMap<String, Vec<DiscoveredModel>>,
    targets: BTreeMap<String, ProviderConfig>,
}

impl CatalogRun {
    /// Deterministic integrity gate: PASS or FAIL only.
    fn integrity_status(&self) -> &'static str {
        if self.blocks.is_empty() {
            "PASS"
        } else {
            "FAIL"
        }
    }

    /// Release disposition: PASS only when integrity is PASS and the release
    /// policy allows the candidate.
    fn status(&self) -> &'static str {
        if self.integrity_status() == "PASS" && self.release_decision == "ALLOW" {
            "PASS"
        } else {
            "FAIL"
        }
    }
}

/// Historical official-endpoint qualification evidence kept under
/// `.dev/catalog` (never committed and never carrying secrets). Each record is
/// a minimal, non-sensitive description of WHAT was verified, WHEN, with WHICH
/// binary, and against WHICH protocol/model contract fingerprint so a later
/// check or CI machine can decide whether the evidence is still equivalent.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct QualificationLedger {
    #[serde(default)]
    schema: Option<String>,
    #[serde(default)]
    entries: Vec<QualificationEntry>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct QualificationEntry {
    provider: String,
    model: String,
    protocol: String,
    endpoint: String,
    verified_at: String,
    #[serde(default)]
    source: String,
    /// Certification dimensions covered: `catalog`, `runtime`, `product`.
    /// Legacy v1 records carry no scopes; an `official_live_listing` record
    /// implies `catalog` only.
    #[serde(default)]
    scopes: Vec<String>,
    /// Capabilities actually exercised for this record (for example `text`,
    /// `streaming`, `usage`, `effort:high`, `thinking_off:between_tools`,
    /// `tool_call`, `tool_result_replay`, or product surfaces `cli`/`tui`/
    /// `desktop`).
    #[serde(default)]
    capabilities: Vec<String>,
    /// SHA-256 of the protocol/model contract implementation this evidence
    /// covered. Required for `runtime` and `product` reuse: time alone cannot
    /// prove equivalence after a protocol semantic change.
    #[serde(default)]
    contract_fingerprint: Option<String>,
    /// Diagnostic identity of the binary that produced the evidence.
    #[serde(default)]
    binary: Option<String>,
    /// SHA-256 of the binary that produced the evidence.
    #[serde(default)]
    binary_sha256: Option<String>,
    /// Evidence file path (relative to the repository root).
    #[serde(default)]
    evidence: Option<String>,
    /// `PASS` or `FAIL`. Legacy listing entries without a result are PASS.
    #[serde(default)]
    result: Option<String>,
    #[serde(default)]
    failure_reason: Option<String>,
    /// Last date this record remains valid (YYYY-MM-DD). Absent falls back to
    /// the 90-day window from `verified_at`.
    #[serde(default)]
    expires_at: Option<String>,
}

const QUALIFICATION_LEDGER_SCHEMA: &str = "leveler.catalog.qualification_ledger.v2";
const QUALIFICATION_LEGACY_SCHEMA: &str = "leveler.catalog.qualification_ledger.v1";
const QUALIFICATION_MAX_AGE_DAYS: i64 = 90;
const QUALIFICATION_SCOPES: &[&str] = &["catalog", "runtime", "product"];

#[derive(Debug, Clone, Default)]
struct ChangeScope {
    request_encoding_changed: bool,
    providers: BTreeSet<String>,
    unknown: bool,
}

/// Options for one qualification/check run.
#[derive(Debug, Clone, Default)]
struct CheckOptions {
    /// Run live official runtime probes for every provider that has
    /// credentials, even outside the release's changed scope (`catalog
    /// qualify`).
    force_runtime: bool,
    /// Restrict probing to one provider id.
    only_provider: Option<String>,
    /// Session database that records live probe exchanges in the unified
    /// usage ledger. `None` in offline/unit tests.
    ledger_db: Option<PathBuf>,
}

fn repo_root(layout: &leveler_project::Layout) -> PathBuf {
    layout
        .primary_workspace()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn catalog_assets_dir(repo: &Path) -> PathBuf {
    repo.join("capabilities/leveler-model-catalog/assets")
}

fn yaml_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("yaml"))
        .collect();
    files.sort();
    files
}

fn is_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit())
}

fn valid_https_url(text: &str) -> bool {
    text.starts_with("https://") && !text.contains(char::is_whitespace)
}

/// Protocols with an implementation in the provider registry. A preset whose
/// recommended model asks for an unimplemented protocol would fail at runtime;
/// `catalog validate` blocks it instead of shipping a dead recommendation.
fn protocol_implemented(protocol: ProtocolKind) -> bool {
    matches!(
        protocol,
        ProtocolKind::OpenAiChat | ProtocolKind::AnthropicMessages
    )
}

/// Evidence older than the freshness window is flagged for re-verification.
fn evidence_age_days(verified_at: &str, today: NaiveDate) -> Option<i64> {
    let verified = NaiveDate::parse_from_str(verified_at, "%Y-%m-%d").ok()?;
    Some((today - verified).num_days())
}

fn safe_endpoint(endpoint: &str) -> String {
    // Strip any userinfo and query/fragment so a report never carries a
    // credential-shaped component of a configured URL.
    let without_query = endpoint
        .split(['?', '#'])
        .next()
        .unwrap_or(endpoint)
        .to_string();
    match without_query.split_once("://") {
        Some((scheme, rest)) => {
            let host = rest
                .rsplit_once('@')
                .map(|(_, after)| after)
                .unwrap_or(rest);
            format!("{scheme}://{host}")
        }
        None => without_query,
    }
}

fn builtin_model_files() -> BTreeMap<String, ModelFile> {
    // Used by validation to prove packaging: every compiled preset comes from
    // a source file that exists in capabilities/leveler-model-catalog/assets/models.
    leveler_model_catalog::builtin_models()
        .iter()
        .map(|cfg| {
            (
                cfg.profile.id.clone(),
                ModelFile {
                    id: cfg.profile.id.clone(),
                    provider: cfg.profile.provider.clone(),
                    profile: cfg.profile.clone(),
                    aliases: cfg.aliases.clone(),
                    evidence: cfg.evidence.clone(),
                    path: PathBuf::new(),
                },
            )
        })
        .collect()
}

/// Fail-closed self-check for the release gate: an explicit user override for
/// each recommended model must survive the resolver merge. If a preset or a
/// code change starts overwriting explicit user fields, `catalog validate`
/// and `catalog check` fail instead of shipping that regression.
fn resolver_override_contract_holds(recommended: &[(String, String)]) -> Result<(), String> {
    for (provider, model) in recommended {
        let text = format!(
            r#"default_model = "{provider}/{model}"

[providers.{provider}]
api_key = "catalog-gate"

[models."{model}"]
provider = "{provider}"
context_window = 32768
vision = false
"#
        );
        let global = leveler_app::GlobalConfig::from_toml_str(&text)
            .map_err(|error| format!("{provider}/{model}: config parse failed: {error}"))?;
        let bundle = global
            .into_bundle_with(
                Vec::new(),
                Vec::new(),
                &leveler_provider::CapabilityCache::default(),
            )
            .map_err(|error| format!("{provider}/{model}: resolve failed: {error}"))?;
        let profile = bundle
            .models
            .iter()
            .find(|cfg| cfg.profile.provider == *provider && cfg.profile.id == *model)
            .ok_or_else(|| format!("{provider}/{model}: recommended model did not resolve"))?;
        if profile.profile.limits.context_window != 32_768 {
            return Err(format!(
                "{provider}/{model}: explicit context_window=32768 was overwritten with {}",
                profile.profile.limits.context_window
            ));
        }
        if profile.profile.capabilities.vision {
            return Err(format!(
                "{provider}/{model}: explicit vision=false was overwritten"
            ));
        }
    }
    Ok(())
}

/// Compare the shipped presets with the pinned official facts table. Every
/// recommended model must carry pinned facts, and any model with a pinned
/// entry must match it field by field. The gate runs offline: the table is
/// compiled into the binary from the official documentation captured in the
/// catalog audit.
fn official_facts_conflicts(
    _providers: &BTreeMap<String, ProviderFile>,
    models: &BTreeMap<String, ModelFile>,
    recommended: &[(String, String)],
) -> Vec<String> {
    let mut blocks = Vec::new();
    for (provider, model_id) in recommended {
        if leveler_model_catalog::official_model_facts(model_id).is_none() {
            blocks.push(format!(
                "recommended model `{provider}/{model_id}` has no pinned official facts; add its official evidence to the facts table"
            ));
        }
    }
    for cfg in models.values() {
        let Some(facts) = leveler_model_catalog::official_model_facts(&cfg.id) else {
            continue;
        };
        let id = &cfg.id;
        let mut mismatch = |field: &str, catalog: String, official: String| {
            blocks.push(format!(
                "model `{id}` conflicts with pinned official facts on {field}: catalog={catalog} official={official}"
            ));
        };
        if cfg.provider != facts.provider {
            mismatch("provider", cfg.provider.clone(), facts.provider.to_string());
        }
        let lifecycle = cfg
            .evidence
            .as_ref()
            .and_then(|evidence| evidence.lifecycle.clone())
            .unwrap_or_default();
        if lifecycle != facts.lifecycle {
            mismatch("lifecycle", lifecycle, facts.lifecycle.to_string());
        }
        if cfg.profile.limits.context_window != facts.context_window {
            mismatch(
                "context_window",
                cfg.profile.limits.context_window.to_string(),
                facts.context_window.to_string(),
            );
        }
        let catalog_input = cfg
            .profile
            .limits
            .max_input_tokens
            .map(|v| v.to_string())
            .unwrap_or_else(|| "none".to_string());
        let official_input = facts
            .max_input_tokens
            .map(|v| v.to_string())
            .unwrap_or_else(|| "none".to_string());
        if catalog_input != official_input {
            mismatch("max_input_tokens", catalog_input, official_input);
        }
        if cfg.profile.limits.max_output_tokens != facts.max_output_tokens {
            mismatch(
                "max_output_tokens",
                cfg.profile.limits.max_output_tokens.to_string(),
                facts.max_output_tokens.to_string(),
            );
        }
        let supported: Vec<&str> = cfg
            .profile
            .reasoning
            .supported_efforts
            .iter()
            .map(|effort| effort.as_wire())
            .collect();
        if supported != facts.supported_efforts {
            mismatch(
                "supported_efforts",
                supported.join(","),
                facts.supported_efforts.join(","),
            );
        }
        let catalog_default = cfg
            .profile
            .reasoning
            .provider_default_effort
            .map(|effort| effort.as_wire());
        if catalog_default != facts.provider_default_effort {
            mismatch(
                "provider_default_effort",
                catalog_default.unwrap_or("absent").to_string(),
                facts
                    .provider_default_effort
                    .unwrap_or("absent")
                    .to_string(),
            );
        }
        if let Some(compat) = facts.compat {
            let catalog_off = cfg
                .profile
                .reasoning
                .thinking_off
                .map(|mode| mode.as_wire().to_string())
                .unwrap_or_else(|| "none".to_string());
            let official_off = compat
                .thinking_off
                .map(str::to_string)
                .unwrap_or_else(|| "none".to_string());
            if catalog_off != official_off {
                mismatch("thinking_off", catalog_off, official_off);
            }
            if cfg.profile.reasoning.forced != compat.forced_thinking {
                mismatch(
                    "forced_thinking",
                    cfg.profile.reasoning.forced.to_string(),
                    compat.forced_thinking.to_string(),
                );
            }
            if cfg.profile.compatibility.supports_temperature != compat.supports_temperature {
                mismatch(
                    "supports_temperature",
                    cfg.profile.compatibility.supports_temperature.to_string(),
                    compat.supports_temperature.to_string(),
                );
            }
            if cfg.profile.compatibility.supports_forced_tool_choice
                != compat.supports_forced_tool_choice
            {
                mismatch(
                    "supports_forced_tool_choice",
                    cfg.profile
                        .compatibility
                        .supports_forced_tool_choice
                        .to_string(),
                    compat.supports_forced_tool_choice.to_string(),
                );
            }
            if cfg.profile.capabilities.tool_calling != compat.tool_calling {
                mismatch(
                    "tool_calling",
                    cfg.profile.capabilities.tool_calling.to_string(),
                    compat.tool_calling.to_string(),
                );
            }
            if cfg.profile.capabilities.vision != compat.vision {
                mismatch(
                    "vision",
                    cfg.profile.capabilities.vision.to_string(),
                    compat.vision.to_string(),
                );
            }
        }
    }
    blocks
}

fn validate_repo(repo: &Path) -> Validation {
    validate_repo_at(repo, Utc::now())
}

fn validate_repo_at(repo: &Path, now: DateTime<Utc>) -> Validation {
    let mut out = Validation::default();
    let assets = catalog_assets_dir(repo);
    let provider_dir = assets.join("providers");
    let model_dir = assets.join("models");

    let mut providers = BTreeMap::new();
    for path in yaml_files(&provider_dir) {
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(error) => {
                out.blocks
                    .push(format!("provider {}: cannot read: {error}", path.display()));
                continue;
            }
        };
        let expanded = match leveler_provider::expand_env_with(&raw, |_| None) {
            Ok(expanded) => expanded,
            Err(error) => {
                out.blocks
                    .push(format!("provider {}: {error}", path.display()));
                continue;
            }
        };
        let config = match leveler_provider::config::parse_provider_config(
            &expanded,
            &path.display().to_string(),
        ) {
            Ok(config) => config,
            Err(error) => {
                out.blocks
                    .push(format!("provider {}: {error}", path.display()));
                continue;
            }
        };
        let yaml: serde_yaml::Value = match serde_yaml::from_str(&raw) {
            Ok(yaml) => yaml,
            Err(error) => {
                out.blocks.push(format!(
                    "provider {}: invalid YAML: {error}",
                    path.display()
                ));
                continue;
            }
        };
        let suggested_model = yaml
            .get("suggested_model")
            .and_then(serde_yaml::Value::as_str)
            .map(str::to_string);
        if providers.contains_key(&config.id) {
            out.blocks.push(format!(
                "duplicate provider id `{}` in {}",
                config.id,
                path.display()
            ));
            continue;
        }
        providers.insert(
            config.id.clone(),
            ProviderFile {
                id: config.id.clone(),
                protocol: config.protocol,
                suggested_model,
            },
        );
    }
    if providers.is_empty() {
        out.blocks
            .push("no provider presets were found".to_string());
    }

    let mut models = BTreeMap::new();
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    for path in yaml_files(&model_dir) {
        let cfg = match leveler_model_catalog::load_model_config(&path) {
            Ok(cfg) => cfg,
            Err(error) => {
                out.blocks
                    .push(format!("model {}: {error}", path.display()));
                continue;
            }
        };
        let id = cfg.profile.id.clone();
        if models.contains_key(&id) {
            out.blocks.push(format!("duplicate model id `{id}`"));
            continue;
        }
        if !providers.contains_key(&cfg.profile.provider) {
            out.blocks.push(format!(
                "model `{id}` references unknown provider `{}`",
                cfg.profile.provider
            ));
        }
        let mut claim_names = vec![id.clone(), cfg.profile.model_id.clone()];
        claim_names.extend(cfg.aliases.iter().cloned());
        for name in &claim_names {
            if let Some(owner) = names.insert(name.clone(), id.clone())
                && owner != id
            {
                out.blocks.push(format!(
                    "model name/alias `{name}` is claimed by both `{owner}` and `{id}`"
                ));
            }
        }
        // Evidence requirements: every shipped preset states sources, a
        // verification date, lifecycle and what remains unverified.
        match &cfg.evidence {
            None => out
                .blocks
                .push(format!("model `{id}` has no evidence block")),
            Some(evidence) => {
                if evidence.sources.is_empty() {
                    out.blocks
                        .push(format!("model `{id}` evidence has no sources"));
                }
                for source in &evidence.sources {
                    if !valid_https_url(source) {
                        out.blocks.push(format!(
                            "model `{id}` evidence source is not an https URL: {source}"
                        ));
                    }
                }
                match evidence.verified_at.as_deref() {
                    Some(date) if is_date(date) => {}
                    Some(date) => out.blocks.push(format!(
                        "model `{id}` evidence verified_at is not YYYY-MM-DD: {date}"
                    )),
                    None => out
                        .blocks
                        .push(format!("model `{id}` evidence has no verified_at")),
                }
                match evidence.lifecycle.as_deref() {
                    Some("active" | "legacy" | "deprecated" | "retired") => {}
                    Some(other) => out.blocks.push(format!(
                        "model `{id}` evidence lifecycle is invalid: `{other}`"
                    )),
                    None => out
                        .blocks
                        .push(format!("model `{id}` evidence has no lifecycle")),
                }
                if let Some(retires_at) = evidence.retires_at.as_deref() {
                    match DateTime::parse_from_rfc3339(retires_at) {
                        Ok(instant) => {
                            if instant.with_timezone(&Utc) <= now
                                && evidence.lifecycle.as_deref() != Some("retired")
                            {
                                out.blocks.push(format!(
                                    "model `{id}` retirement time {retires_at} has passed but lifecycle is `{}`; update it to `retired`",
                                    evidence.lifecycle.as_deref().unwrap_or("unknown")
                                ));
                            }
                        }
                        Err(_) => out.blocks.push(format!(
                            "model `{id}` evidence retires_at is not an RFC 3339 timestamp: {retires_at}"
                        )),
                    }
                }
                if let Some(date) = evidence.verified_at.as_deref()
                    && let Some(age) = evidence_age_days(date, now.date_naive())
                    && age > EVIDENCE_MAX_AGE_DAYS
                {
                    let provider_recommends = providers
                        .get(&cfg.profile.provider)
                        .and_then(|provider| provider.suggested_model.as_deref())
                        .is_some_and(|suggested| {
                            suggested == id
                                || suggested == cfg.profile.model_id
                                || cfg.aliases.iter().any(|alias| alias == suggested)
                        });
                    let message = format!(
                        "model `{id}` evidence verified_at {date} is {age} days old (freshness limit {EVIDENCE_MAX_AGE_DAYS} days); re-verify official sources"
                    );
                    if provider_recommends {
                        out.blocks.push(format!("recommended {message}"));
                    } else {
                        out.warnings.push(message);
                    }
                }
                if evidence.declared.is_empty()
                    && evidence.measured.is_empty()
                    && evidence.unverified.is_empty()
                {
                    out.blocks
                        .push(format!("model `{id}` evidence lists no capability facts"));
                }
            }
        }
        if !protocol_implemented(cfg.profile.protocol) {
            out.blocks.push(format!(
                "model `{id}` uses protocol {:?}, which has no implemented provider adapter",
                cfg.profile.protocol
            ));
        }
        if let Err(conflict) = leveler_model::ReasoningReplayContract::check_route(&cfg.profile) {
            out.blocks.push(format!(
                "model `{id}` declares an invalid reasoning/replay contract: {}",
                conflict.detail
            ));
        }
        // Route constraints are structured protocol-scoped limits; a duplicate
        // entry for the same protocol or one naming an unimplemented protocol is
        // a catalog defect, not a usable restriction.
        let mut constraint_protocols: Vec<ProtocolKind> = Vec::new();
        for constraint in &cfg.profile.compatibility.route_constraints {
            if constraint_protocols.contains(&constraint.protocol) {
                out.blocks.push(format!(
                    "model `{id}` declares duplicate route_constraints for protocol {:?}",
                    constraint.protocol
                ));
            }
            constraint_protocols.push(constraint.protocol);
            if !protocol_implemented(constraint.protocol) {
                out.blocks.push(format!(
                    "model `{id}` route_constraints names protocol {:?}, which has no implemented provider adapter",
                    constraint.protocol
                ));
            }
            if constraint.tool_calling == Some(true)
                && !constraint.tool_calling_requires_reasoning_off
            {
                out.blocks.push(format!(
                    "model `{id}` route_constraints entry for {:?} sets tool_calling: true, which is not a restriction; omit the entry instead",
                    constraint.protocol
                ));
            }
        }
        if cfg.profile.limits.reliable_context >= cfg.profile.limits.context_window {
            out.blocks.push(format!(
                "model `{id}` reliable_context must be below context_window"
            ));
        }
        if let Some(max_input) = cfg.profile.limits.max_input_tokens
            && max_input > cfg.profile.limits.context_window
        {
            out.blocks.push(format!(
                "model `{id}` max_input_tokens ({max_input}) must not exceed context_window ({})",
                cfg.profile.limits.context_window
            ));
        }
        if cfg.profile.context_quality.is_some()
            && cfg
                .evidence
                .as_ref()
                .is_none_or(|evidence| evidence.verified_at.is_none())
        {
            out.warnings.push(format!(
                "model `{id}` declares measured context_quality without evidence date"
            ));
        }
        models.insert(
            id.clone(),
            ModelFile {
                id,
                provider: cfg.profile.provider.clone(),
                profile: cfg.profile,
                aliases: cfg.aliases,
                evidence: cfg.evidence,
                path,
            },
        );
    }
    if models.is_empty() {
        out.blocks.push("no model presets were found".to_string());
    }

    // Recommendations must exist in the corresponding provider catalog and
    // must not point at a deprecated entry.
    for provider in providers.values() {
        match &provider.suggested_model {
            None => out
                .blocks
                .push(format!("provider `{}` has no suggested_model", provider.id)),
            Some(suggested) => {
                let found = models.values().find(|model| {
                    model.provider == provider.id
                        && (model.id == *suggested
                            || model.profile.model_id == *suggested
                            || model.aliases.iter().any(|alias| alias == suggested))
                });
                match found {
                    None => out.blocks.push(format!(
                        "provider `{}` recommends `{suggested}`, which is not in the catalog for that provider",
                        provider.id
                    )),
                    Some(model) => {
                        out.recommended
                            .push((provider.id.clone(), model.id.clone()));
                        match model.evidence.as_ref().and_then(|e| e.lifecycle.as_deref()) {
                            Some("deprecated") => out.blocks.push(format!(
                                "provider `{}` recommends deprecated model `{}`",
                                provider.id, model.id
                            )),
                            Some("retired") => out.blocks.push(format!(
                                "provider `{}` recommends retired model `{}`",
                                provider.id, model.id
                            )),
                            Some("legacy") => out.blocks.push(format!(
                                "provider `{}` recommends legacy model `{}`; update the recommendation",
                                provider.id, model.id
                            )),
                            _ => {}
                        }
                        if let Some(evidence) = model.evidence.as_ref()
                            && evidence.has_key_provisional_fields()
                        {
                            out.blocks.push(format!(
                                "provider `{}` recommends `{}` whose key fields are still provisional",
                                provider.id, model.id
                            ));
                        }
                        if model.profile.protocol != provider.protocol {
                            out.blocks.push(format!(
                                "provider `{}` recommends `{}` with protocol {:?}, but the provider preset speaks {:?}",
                                provider.id, model.id, model.profile.protocol, provider.protocol
                            ));
                        }
                        if !protocol_implemented(model.profile.protocol) {
                            out.blocks.push(format!(
                                "provider `{}` recommends `{}` on unimplemented protocol {:?}",
                                provider.id, model.id, model.profile.protocol
                            ));
                        }
                        // A Coding Agent default recommendation must have an
                        // effective route that can call tools and stream.
                        let effective = model.profile.effective_route_capabilities();
                        if !effective.streaming {
                            out.blocks.push(format!(
                                "provider `{}` recommends `{}`, whose effective route cannot stream",
                                provider.id, model.id
                            ));
                        }

                    }
                }
            }
        }
    }

    // Packaging: the binary's embedded set must match the source tree exactly.
    let embedded_models = builtin_model_files();
    let disk_ids: BTreeSet<&String> = models.keys().collect();
    let embedded_ids: BTreeSet<&String> = embedded_models.keys().collect();
    if disk_ids != embedded_ids {
        let missing: Vec<_> = disk_ids
            .difference(&embedded_ids)
            .cloned()
            .cloned()
            .collect();
        let extra: Vec<_> = embedded_ids
            .difference(&disk_ids)
            .cloned()
            .cloned()
            .collect();
        out.blocks.push(format!(
            "embedded model presets do not match capabilities/leveler-model-catalog/assets/models (missing in binary: {missing:?}; extra in binary: {extra:?})"
        ));
    }
    let builtin_provider_ids: BTreeSet<String> = leveler_model_catalog::builtin_providers()
        .iter()
        .map(|provider| provider.config.id.clone())
        .collect();
    let disk_provider_ids: BTreeSet<String> = providers.keys().cloned().collect();
    if builtin_provider_ids != disk_provider_ids {
        out.blocks.push(format!(
            "embedded provider presets do not match capabilities/leveler-model-catalog/assets/providers (binary: {builtin_provider_ids:?}; disk: {disk_provider_ids:?})"
        ));
    }

    out.blocks.extend(official_facts_conflicts(
        &providers,
        &models,
        &out.recommended,
    ));

    if let Err(error) = resolver_override_contract_holds(&out.recommended) {
        out.blocks
            .push(format!("resolver override contract failed: {error}"));
    }

    out.providers = providers.len();
    out.models = models.len();
    out.provider_files = providers;
    out.model_files = models;
    out
}

fn integrity_report_json(run: &CatalogRun, mode: &str) -> Value {
    let now = leveler_provider::capability_cache::unix_now();
    json!({
        "schema": "leveler.catalog.integrity.v1",
        "generated_at_unix": now,
        "mode": mode,
        "gate": "integrity",
        "status": run.integrity_status(),
        "blocks": run.blocks,
        "warnings": run.warnings,
        "catalog": {
            "providers": run.validation.providers,
            "models": run.validation.models,
        },
    })
}

fn report_json(run: &CatalogRun, mode: &str) -> Value {
    let now = leveler_provider::capability_cache::unix_now();
    json!({
        "schema": "leveler.catalog.gate.v1",
        "generated_at_unix": now,
        "mode": mode,
        "status": run.status(),
        "integrity": {
            "gate": "integrity",
            "status": run.integrity_status(),
            "blocks": run.blocks,
            "warnings": run.warnings,
            "catalog": {
                "providers": run.validation.providers,
                "models": run.validation.models,
            },
        },
        "release_policy": {
            "decision": if run.release_decision.is_empty() { "BLOCK" } else { run.release_decision },
            "reasons": run.release_reasons,
        },
        "surveillance": {
            "status": if run.surveillance.is_empty() { "INCOMPLETE" } else { run.surveillance },
            "blocked_providers": run.blocked_providers.iter().map(|(id, status)| json!({
                "provider": id,
                "status": status,
            })).collect::<Vec<_>>(),
            "new_models": run.new_models.values().map(|m| json!({
                "provider": m.provider,
                "endpoint": m.endpoint,
                "id": m.id,
                "declared": discovered_summary(&m.capabilities),
            })).collect::<Vec<_>>(),
            "changed_models": run.changes.values().map(|c| json!({
                "model": c.catalog_id,
                "field": c.field,
                "current": c.current,
                "discovered": c.discovered,
            })).collect::<Vec<_>>(),
            "unlisted_models": run.unlisted.iter().map(|(provider, model)| json!({
                "provider": provider,
                "model": model,
            })).collect::<Vec<_>>(),
        },
        "providers": run.providers.iter().map(|p| json!({
            "id": p.id,
            "endpoint": p.endpoint,
            "official_endpoint": p.official_endpoint,
            "required": p.required,
            "status": p.status,
            "models_listed": p.models_listed,
            "reason": p.reason,
            "qualifications": {
                "catalog": {
                    "status": p.catalog.status,
                    "required": p.catalog.required,
                    "reason": p.catalog.reason,
                },
                "runtime": {
                    "status": p.runtime.status,
                    "required": p.runtime.required,
                    "reason": p.runtime.reason,
                },
                "product": {
                    "status": p.product.status,
                    "required": p.product.required,
                    "reason": p.product.reason,
                },
            },
        })).collect::<Vec<_>>(),
    })
}

fn write_report(
    repo: &Path,
    run: &CatalogRun,
    mode: &str,
    validation_only: bool,
) -> Option<PathBuf> {
    let dir = repo.join(".dev/catalog");
    if std::fs::create_dir_all(&dir).is_err() {
        return None;
    }
    let now = leveler_provider::capability_cache::unix_now();
    let report = if validation_only {
        integrity_report_json(run, mode)
    } else {
        report_json(run, mode)
    };
    let latest = dir.join("latest.json");
    let _ = std::fs::write(
        &latest,
        serde_json::to_vec_pretty(&report).unwrap_or_default(),
    );
    let _ = std::fs::write(
        dir.join(format!("{mode}-{now}.json")),
        serde_json::to_vec_pretty(&report).unwrap_or_default(),
    );
    Some(latest)
}

fn discovered_summary(caps: &DiscoveredCapabilities) -> Value {
    json!({
        "context_window": caps.context_window,
        "max_input_tokens": caps.max_input_tokens,
        "max_output_tokens": caps.max_output_tokens,
        "vision": caps.vision,
        "reasoning": caps.reasoning,
        "input_modalities": caps.input_modalities,
        "output_modalities": caps.output_modalities,
        "supported_efforts": caps.supported_efforts,
        "default_effort": caps.default_effort,
        "thinking_types": caps.thinking_types,
        "tool_calling": caps.tool_calling,
        "parallel_tool_calls": caps.parallel_tool_calls,
        "structured_output": caps.structured_output,
        "protocol_capabilities": caps.protocol_capabilities,
    })
}

fn catalog_names(validation: &Validation) -> BTreeMap<String, String> {
    let mut names = BTreeMap::new();
    for model in validation.model_files.values() {
        names.insert(model.id.clone(), model.id.clone());
        names.insert(model.profile.model_id.clone(), model.id.clone());
        for alias in &model.aliases {
            names.insert(alias.clone(), model.id.clone());
        }
    }
    names
}

fn qualification_ledger_path(repo: &Path) -> PathBuf {
    repo.join(".dev/catalog/qualification-ledger.json")
}

fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether a ledger record is a legacy v1 listing-only record.
fn is_legacy_listing_entry(entry: &QualificationEntry) -> bool {
    entry.scopes.is_empty() && (entry.source.is_empty() || entry.source == "official_live_listing")
}

/// The certification dimensions a ledger record covers. A legacy listing-only
/// record (v1 schema) covers catalog qualification and nothing else.
fn entry_scopes(entry: &QualificationEntry) -> Vec<&'static str> {
    if is_legacy_listing_entry(entry) {
        return vec!["catalog"];
    }
    entry
        .scopes
        .iter()
        .filter_map(|scope| {
            QUALIFICATION_SCOPES
                .iter()
                .copied()
                .find(|known| *known == scope)
        })
        .collect()
}

/// The recorded result. Legacy listing records predate the result field and
/// were only ever written after a successful listing check.
fn entry_result(entry: &QualificationEntry) -> &str {
    match entry.result.as_deref() {
        Some(result) => result,
        None if is_legacy_listing_entry(entry) => "PASS",
        None => "FAIL",
    }
}

fn load_qualification_ledger(repo: &Path) -> Result<QualificationLedger, String> {
    let path = qualification_ledger_path(repo);
    if !path.exists() {
        return Ok(QualificationLedger::default());
    }
    let raw = std::fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let ledger: QualificationLedger = serde_json::from_str(&raw)
        .map_err(|error| format!("cannot parse {}: {error}", path.display()))?;
    if let Some(schema) = ledger.schema.as_deref()
        && schema != QUALIFICATION_LEDGER_SCHEMA
        && schema != QUALIFICATION_LEGACY_SCHEMA
    {
        return Err(format!(
            "unrecognized qualification ledger schema `{schema}` (expected {QUALIFICATION_LEDGER_SCHEMA})"
        ));
    }
    for (index, entry) in ledger.entries.iter().enumerate() {
        let label = format!(
            "ledger entry {index} ({} / {})",
            entry.provider, entry.model
        );
        for (field, value) in [
            ("provider", &entry.provider),
            ("model", &entry.model),
            ("protocol", &entry.protocol),
            ("endpoint", &entry.endpoint),
            ("verified_at", &entry.verified_at),
        ] {
            if value.trim().is_empty() {
                return Err(format!("{label}: missing required field `{field}`"));
            }
        }
        if NaiveDate::parse_from_str(&entry.verified_at, "%Y-%m-%d").is_err() {
            return Err(format!(
                "{label}: verified_at is not YYYY-MM-DD: {}",
                entry.verified_at
            ));
        }
        if let Some(expires_at) = entry.expires_at.as_deref()
            && NaiveDate::parse_from_str(expires_at, "%Y-%m-%d").is_err()
        {
            return Err(format!(
                "{label}: expires_at is not YYYY-MM-DD: {expires_at}"
            ));
        }
        if !entry.scopes.is_empty() {
            for scope in &entry.scopes {
                if !QUALIFICATION_SCOPES.contains(&scope.as_str()) {
                    return Err(format!("{label}: unknown qualification scope `{scope}`"));
                }
            }
            match entry.result.as_deref() {
                Some("PASS" | "FAIL") => {}
                Some(other) => {
                    return Err(format!("{label}: unknown qualification result `{other}`"));
                }
                None => {
                    return Err(format!(
                        "{label}: scoped qualification entry has no `result`"
                    ));
                }
            }
        } else if let Some(result) = entry.result.as_deref()
            && !matches!(result, "PASS" | "FAIL")
        {
            return Err(format!("{label}: unknown qualification result `{result}`"));
        }
        if let Some(fingerprint) = entry.contract_fingerprint.as_deref() {
            if fingerprint.trim().is_empty() {
                return Err(format!(
                    "{label}: contract_fingerprint is present but empty"
                ));
            }
            if !is_sha256_hex(fingerprint) {
                return Err(format!(
                    "{label}: contract_fingerprint is not a 64-hex SHA-256 digest"
                ));
            }
        }
        let requires_fingerprint = entry
            .scopes
            .iter()
            .any(|scope| scope == "runtime" || scope == "product");
        if requires_fingerprint
            && entry_result(entry) == "PASS"
            && entry.contract_fingerprint.is_none()
        {
            return Err(format!(
                "{label}: runtime/product PASS evidence is missing contract_fingerprint"
            ));
        }
    }
    Ok(ledger)
}

fn save_qualification_ledger(repo: &Path, ledger: &QualificationLedger) -> Result<(), String> {
    let path = qualification_ledger_path(repo);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    let mut value = ledger.clone();
    value.schema = Some(QUALIFICATION_LEDGER_SCHEMA.to_string());
    let rendered = serde_json::to_vec_pretty(&value)
        .map_err(|error| format!("cannot serialize qualification ledger: {error}"))?;
    std::fs::write(&path, rendered)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))
}

/// Paths that change request encoding or reasoning/replay/tool compatibility
/// for every provider: modifying them requires a fresh official-endpoint
/// verification for each provider before a release may proceed.
const REQUEST_ENCODING_PATHS: &[&str] = &[
    "runtime/leveler-protocol/src/",
    "runtime/leveler-model/src/thinking.rs",
    "runtime/leveler-model/src/profile.rs",
    "runtime/leveler-model/src/projection.rs",
    "runtime/leveler-model/src/protocol.rs",
    "runtime/leveler-model/src/message.rs",
    "runtime/leveler-model/src/request.rs",
    "runtime/leveler-model/src/reasoning_route.rs",
    "runtime/leveler-provider/src/registry.rs",
    "runtime/leveler-provider/src/transport.rs",
    "domains/coding/leveler-agent/src/coding/policy.rs",
];

/// Changed paths in the repository: commits since the latest release tag plus
/// staged/unstaged/untracked working-tree changes. `None` means the scope is
/// unknown (git unavailable or the command failed), which callers treat
/// conservatively as "every provider changed".
fn repo_changed_paths(repo: &Path) -> Option<Vec<String>> {
    let git = |args: &[&str]| -> Option<String> {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).to_string())
    };
    let mut paths: BTreeSet<String> = BTreeSet::new();
    // Without a release tag the changed scope of committed work cannot be
    // bounded; return unknown so every provider is treated as required.
    let tag_out = git(&["describe", "--tags", "--abbrev=0"])?;
    let tag = tag_out.trim().to_string();
    if tag.is_empty() {
        return None;
    }
    let diff = git(&["diff", "--name-only", &format!("{tag}..HEAD")])?;
    for line in diff.lines() {
        if !line.trim().is_empty() {
            paths.insert(line.trim().to_string());
        }
    }
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["status", "--porcelain", "-z", "--untracked-files=all"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut tokens = text.split('\0').peekable();
    while let Some(entry) = tokens.next() {
        if entry.len() < 4 {
            continue;
        }
        let status_byte = entry.as_bytes()[0];
        let path = &entry[3..];
        if matches!(status_byte, b'R' | b'C') {
            let _original = tokens.next();
        }
        if !path.is_empty() {
            paths.insert(path.to_string());
        }
    }
    Some(paths.into_iter().collect())
}

fn classify_changed_paths(validation: &Validation, paths: &[String]) -> ChangeScope {
    let mut scope = ChangeScope::default();
    for path in paths {
        if REQUEST_ENCODING_PATHS
            .iter()
            .any(|prefix| path == prefix || path.starts_with(prefix))
        {
            scope.request_encoding_changed = true;
            continue;
        }
        if let Some(rest) = path.strip_prefix("capabilities/leveler-model-catalog/assets/models/") {
            let Some(file_name) = rest.split('/').next_back() else {
                scope.unknown = true;
                continue;
            };
            let matched = validation.model_files.values().find(|model| {
                model.path.file_name().and_then(|name| name.to_str()) == Some(file_name)
                    || model.id == file_name.trim_end_matches(".yaml")
            });
            match matched {
                Some(model) => {
                    scope.providers.insert(model.provider.clone());
                }
                None => scope.unknown = true,
            }
            continue;
        }
        if let Some(rest) =
            path.strip_prefix("capabilities/leveler-model-catalog/assets/providers/")
        {
            let id = rest
                .split('/')
                .next_back()
                .unwrap_or(rest)
                .trim_end_matches(".yaml");
            if validation.provider_files.contains_key(id) {
                scope.providers.insert(id.to_string());
            } else {
                scope.unknown = true;
            }
            continue;
        }
    }
    scope
}

fn ledger_recommended_ids(provider: &ProviderFile, validation: &Validation) -> Vec<String> {
    let model = validation.model_files.values().find(|model| {
        model.provider == provider.id
            && provider
                .suggested_model
                .as_deref()
                .is_some_and(|suggested| {
                    suggested == model.id
                        || suggested == model.profile.model_id
                        || model.aliases.iter().any(|alias| alias == suggested)
                })
    });
    let mut ids = Vec::new();
    if let Some(model) = model {
        ids.push(model.id.clone());
        ids.push(model.profile.model_id.clone());
        ids.extend(model.aliases.iter().cloned());
    }
    if let Some(suggested) = &provider.suggested_model
        && !ids.contains(suggested)
    {
        ids.push(suggested.clone());
    }
    ids
}

/// The protocol/model contract implementation files whose content decides
/// whether previous runtime or product evidence is still equivalent.
const MODEL_CONTRACT_FILES: &[&str] = &[
    "runtime/leveler-model/src/profile.rs",
    "runtime/leveler-model/src/thinking.rs",
    "runtime/leveler-model/src/projection.rs",
    "runtime/leveler-model/src/protocol.rs",
    "runtime/leveler-model/src/message.rs",
    "runtime/leveler-model/src/request.rs",
    "runtime/leveler-model/src/reasoning_route.rs",
    "runtime/leveler-model/src/route_capabilities.rs",
    "runtime/leveler-model/src/context_budget.rs",
    "runtime/leveler-provider/src/registry.rs",
    "runtime/leveler-provider/src/transport.rs",
    "runtime/leveler-provider/src/config.rs",
    "domains/coding/leveler-agent/src/coding/policy.rs",
];

fn protocol_adapter_files(protocol: ProtocolKind) -> &'static [&'static str] {
    match protocol {
        ProtocolKind::OpenAiChat => &[
            "runtime/leveler-protocol/src/openai_chat/mod.rs",
            "runtime/leveler-protocol/src/openai_chat/stream.rs",
            "runtime/leveler-protocol/src/openai_chat/wire.rs",
            "runtime/leveler-protocol/src/sse.rs",
        ],
        ProtocolKind::AnthropicMessages => &[
            "runtime/leveler-protocol/src/anthropic_messages/mod.rs",
            "runtime/leveler-protocol/src/anthropic_messages/stream.rs",
            "runtime/leveler-protocol/src/anthropic_messages/wire.rs",
            "runtime/leveler-protocol/src/sse.rs",
        ],
        ProtocolKind::OpenAiResponses | ProtocolKind::GeminiGenerateContent => &[],
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hash_file_into(hasher: &mut Sha256, repo: &Path, relative: &str) {
    hasher.update(relative.as_bytes());
    hasher.update(b"\0");
    match std::fs::read(repo.join(relative)) {
        Ok(bytes) => {
            hasher.update(b"present\0");
            hasher.update((bytes.len() as u64).to_le_bytes());
            hasher.update(&bytes);
        }
        Err(_) => hasher.update(b"missing\0"),
    }
}

/// The fingerprint of everything that determines this provider/model/protocol
/// route's request encoding and capability contract: the adapter, the shared
/// model contract, registry/transport wiring, the resolved model profile facts
/// and the provider's declared protocol facts.
fn contract_fingerprint(repo: &Path, provider: &ProviderFile, model: &ModelFile) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"leveler.contract.v1\0");
    for relative in MODEL_CONTRACT_FILES {
        hash_file_into(&mut hasher, repo, relative);
    }
    for relative in protocol_adapter_files(provider.protocol) {
        hash_file_into(&mut hasher, repo, relative);
    }
    hasher.update(b"model-profile\0");
    // Parsed facts only: comments and evidence text do not change behaviour
    // and must not invalidate equivalent runtime evidence.
    let profile_bytes = serde_json::to_vec(&model.profile).unwrap_or_default();
    hasher.update((profile_bytes.len() as u64).to_le_bytes());
    hasher.update(&profile_bytes);
    hasher.update(b"model-aliases\0");
    for alias in &model.aliases {
        hasher.update(alias.as_bytes());
        hasher.update(b"\0");
    }
    hasher.update(b"provider\0");
    hasher.update(provider.id.as_bytes());
    hasher.update(b"\0");
    hasher.update(format!("{:?}", provider.protocol).as_bytes());
    hasher.update(b"\0");
    hasher.update(provider.suggested_model.as_deref().unwrap_or("").as_bytes());
    hasher.update(b"\0");
    hasher.update(
        leveler_model_catalog::builtin_provider_official_endpoint(&provider.id)
            .unwrap_or_default()
            .as_bytes(),
    );
    hasher.update(b"\0");
    sha256_hex(&hasher.finalize())
}

fn current_binary_sha256() -> String {
    static CACHE: OnceLock<String> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            std::env::current_exe()
                .ok()
                .and_then(|path| std::fs::read(path).ok())
                .map(|bytes| sha256_hex(&bytes))
                .unwrap_or_else(|| "unknown".to_string())
        })
        .clone()
}

fn current_binary_identity() -> (String, String) {
    (
        leveler_core::BuildIdentity::current().diagnostic(),
        current_binary_sha256(),
    )
}

/// A capability request matches an exact recorded name or a `name:detail`
/// form (for example `effort:high`, `thinking_off:between_tools`).
fn entry_covers_capability(entry: &QualificationEntry, required: &str) -> bool {
    entry.capabilities.iter().any(|capability| {
        capability == required
            || capability
                .strip_prefix(required)
                .is_some_and(|rest| rest.starts_with(':'))
    })
}

fn entry_validity(entry: &QualificationEntry, today: NaiveDate) -> Result<(), String> {
    let Some(verified) = NaiveDate::parse_from_str(&entry.verified_at, "%Y-%m-%d").ok() else {
        return Err("verified_at is not a date".to_string());
    };
    let age = (today - verified).num_days();
    if !(0..=QUALIFICATION_MAX_AGE_DAYS).contains(&age) {
        return Err(format!(
            "verified_at {} is {age} days old (freshness limit {QUALIFICATION_MAX_AGE_DAYS} days)",
            entry.verified_at
        ));
    }
    if let Some(expires_at) = entry.expires_at.as_deref() {
        let Some(expires) = NaiveDate::parse_from_str(expires_at, "%Y-%m-%d").ok() else {
            return Err(format!("expires_at {expires_at} is not a date"));
        };
        if expires < today {
            return Err(format!("expires_at {expires_at} has passed"));
        }
    }
    Ok(())
}

fn entry_matches_route(
    entry: &QualificationEntry,
    provider: &ProviderFile,
    model_ids: &[String],
    endpoint: &str,
) -> bool {
    let canonical = leveler_provider::capability_cache::canonical_endpoint(endpoint);
    entry.provider == provider.id
        && model_ids.iter().any(|id| id == &entry.model)
        && entry.protocol == protocol_slug(provider.protocol)
        && leveler_provider::capability_cache::canonical_endpoint(&entry.endpoint) == canonical
}

/// Assess one qualification dimension for a provider from the ledger.
///
/// Precedence:
/// 1. Records matching provider/model/protocol/endpoint and covering `scope`
///    are considered.
/// 2. For `runtime` and `product`, only records whose contract fingerprint
///    matches the current implementation count as equivalent; time alone is
///    never sufficient after a protocol/model contract change.
/// 3. The newest relevant record decides PASS/FAIL. A newest FAIL is a
///    definitive failure; a newest PASS must also cover every required
///    capability and be inside its validity window.
/// 4. Without a usable record a required dimension is BLOCKED_EXTERNAL (or
///    STALE when an older/mismatched record exists); an unrequired dimension
///    is NOT_REQUIRED when no record exists.
#[allow(clippy::too_many_arguments)]
fn assess_qualification(
    ledger: &QualificationLedger,
    provider: &ProviderFile,
    model_ids: &[String],
    endpoint: &str,
    scope: &'static str,
    required: bool,
    require_fingerprint: bool,
    fingerprint: Option<&str>,
    required_capabilities: &[&str],
    today: NaiveDate,
) -> QualificationDimension {
    let matching: Vec<&QualificationEntry> = ledger
        .entries
        .iter()
        .filter(|entry| {
            entry_matches_route(entry, provider, model_ids, endpoint)
                && entry_scopes(entry).contains(&scope)
        })
        .collect();
    if matching.is_empty() {
        return QualificationDimension {
            status: "BLOCKED_EXTERNAL".to_string(),
            required,
            reason: if required {
                format!("no official {scope} qualification evidence")
            } else {
                format!(
                    "{scope} qualification not required by this release's changed scope; no official evidence"
                )
            },
        };
    }
    let relevant: Vec<&QualificationEntry> = matching
        .iter()
        .copied()
        .filter(|entry| {
            !require_fingerprint
                || (fingerprint.is_some() && entry.contract_fingerprint.as_deref() == fingerprint)
        })
        .collect();
    if relevant.is_empty() {
        let latest = matching
            .iter()
            .copied()
            .max_by(|a, b| a.verified_at.cmp(&b.verified_at))
            .expect("matching is not empty");
        return QualificationDimension {
            status: "STALE".to_string(),
            required,
            reason: format!(
                "official {scope} evidence contract fingerprint mismatch (evidence: {}, current: {}); contract semantics changed",
                latest.contract_fingerprint.as_deref().unwrap_or("missing"),
                fingerprint.unwrap_or("unknown")
            ),
        };
    }
    let latest = relevant
        .iter()
        .copied()
        .max_by(|a, b| a.verified_at.cmp(&b.verified_at))
        .expect("relevant is not empty");
    if entry_result(latest) == "FAIL" {
        return QualificationDimension {
            status: "FAILED".to_string(),
            required,
            reason: format!(
                "official {scope} qualification failed: {}",
                latest
                    .failure_reason
                    .as_deref()
                    .unwrap_or("probe reported failure")
            ),
        };
    }
    let missing: Vec<&str> = required_capabilities
        .iter()
        .copied()
        .filter(|capability| !entry_covers_capability(latest, capability))
        .collect();
    if !missing.is_empty() {
        return QualificationDimension {
            status: if required {
                "BLOCKED_EXTERNAL".to_string()
            } else {
                "STALE".to_string()
            },
            required,
            reason: format!(
                "official {scope} evidence (verified_at {}) does not cover required capabilities: {}",
                latest.verified_at,
                missing.join(", ")
            ),
        };
    }
    if let Err(reason) = entry_validity(latest, today) {
        return QualificationDimension {
            status: "STALE".to_string(),
            required,
            reason: format!("official {scope} evidence expired: {reason}"),
        };
    }
    QualificationDimension {
        status: if required {
            "VERIFIED".to_string()
        } else {
            "NOT_REQUIRED".to_string()
        },
        required,
        reason: if required {
            format!(
                "official {scope} qualification evidence (verified_at {}; {}{})",
                latest.verified_at,
                if latest.source.is_empty() {
                    "official_listing"
                } else {
                    &latest.source
                },
                latest
                    .contract_fingerprint
                    .as_deref()
                    .map(|fp| format!("; fingerprint {}", fp.get(..12).unwrap_or(fp)))
                    .unwrap_or_default()
            )
        } else {
            format!(
                "fresh historical official {scope} evidence (verified_at {}) reused; not required by this release's changed scope",
                latest.verified_at
            )
        },
    }
}

fn release_policy_decision(
    providers: &[ProviderCheck],
    ledger_error: Option<&str>,
) -> (Vec<String>, &'static str) {
    let mut reasons = Vec::new();
    if let Some(error) = ledger_error {
        reasons.push(format!("qualification ledger invalid: {error}"));
    }
    for provider in providers {
        for (name, dimension) in [
            ("catalog", &provider.catalog),
            ("runtime", &provider.runtime),
            ("product", &provider.product),
        ] {
            if dimension.status == "FAILED" {
                reasons.push(format!(
                    "provider `{}` {name} qualification FAILED: {}",
                    provider.id, dimension.reason
                ));
            }
            if dimension.required && dimension.status != "VERIFIED" {
                reasons.push(format!(
                    "required provider `{}` {name} qualification is {}: {}",
                    provider.id, dimension.status, dimension.reason
                ));
            }
        }
        // Defensive: an overall FAILED must never pass merely because the
        // dimension records were missing from an older report shape.
        if provider.status == "FAILED"
            && ![
                &provider.catalog.status,
                &provider.runtime.status,
                &provider.product.status,
            ]
            .iter()
            .any(|status| *status == "FAILED")
        {
            reasons.push(format!(
                "provider `{}` FAILED official verification: {}",
                provider.id, provider.reason
            ));
        }
    }
    let decision = if reasons.is_empty() { "ALLOW" } else { "BLOCK" };
    (reasons, decision)
}

fn surveillance_status(providers: &[ProviderCheck]) -> &'static str {
    if providers.iter().any(|provider| provider.status == "FAILED") {
        "FAILED"
    } else if providers
        .iter()
        .all(|provider| provider.status == "VERIFIED")
    {
        "COMPLETE"
    } else {
        "INCOMPLETE"
    }
}

fn recommended_model_file<'a>(
    provider: &ProviderFile,
    validation: &'a Validation,
) -> Option<&'a ModelFile> {
    validation.model_files.values().find(|model| {
        model.provider == provider.id
            && provider
                .suggested_model
                .as_deref()
                .is_some_and(|suggested| {
                    suggested == model.id
                        || suggested == model.profile.model_id
                        || model.aliases.iter().any(|alias| alias == suggested)
                })
    })
}

fn required_runtime_capabilities(profile: &leveler_model::ModelProfile) -> Vec<&'static str> {
    let effective = profile.effective_route_capabilities();
    let mut caps = vec!["text", "streaming", "usage"];
    if effective.reasoning && !effective.supported_efforts.is_empty() {
        caps.push("effort");
    }
    if effective.thinking_off.is_some() {
        caps.push("thinking_off");
    }
    if effective.tool_calling != leveler_model::ToolCallingCondition::Never {
        caps.push("tool_call");
        caps.push("tool_result_replay");
    }
    caps
}

fn required_product_capabilities(scope: &ChangeScope) -> &'static [&'static str] {
    if scope.request_encoding_changed || !scope.providers.is_empty() {
        &["cli", "tui", "desktop"]
    } else {
        &[]
    }
}

#[derive(Debug, Default)]
struct RuntimeProbeOutcome {
    passed: bool,
    capabilities: Vec<String>,
    failure_reason: Option<String>,
    steps: serde_json::Map<String, Value>,
    attempts: Vec<leveler_provider::ProbedAttempt>,
}

fn probe_request(route: &leveler_model::ModelRef, prompt: &str) -> leveler_model::ModelRequest {
    let mut request = leveler_model::ModelRequest::new(
        route.clone(),
        vec![
            leveler_model::Message::text(
                leveler_model::Role::System,
                "You are a qualification probe. Answer concisely.",
            ),
            leveler_model::Message::text(leveler_model::Role::User, prompt),
        ],
    );
    request.max_output_tokens = Some(256);
    request.temperature = Some(0.0);
    request
}

fn sanitize_probe_text(text: &str) -> String {
    let (clean, _) = leveler_core::sanitize_model_visible(text);
    leveler_core::truncate_head_bytes(&clean, 200, "…")
}

async fn probe_generate(
    registry: &leveler_provider::ProviderRegistry,
    request: leveler_model::ModelRequest,
    cancel: &tokio_util::sync::CancellationToken,
    label: &str,
    attempts: &mut Vec<leveler_provider::ProbedAttempt>,
) -> Result<leveler_model::ModelResponse, String> {
    use leveler_model::ModelRuntime as _;
    let started = std::time::Instant::now();
    let estimated_input_tokens = leveler_model::estimate_tokens(&request.messages)
        + leveler_model::estimate_tool_definitions(&request.tools);
    let latency_ms = |started: std::time::Instant| {
        started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
    };
    match tokio::time::timeout(
        std::time::Duration::from_secs(60),
        registry.generate(request, cancel.clone()),
    )
    .await
    {
        Ok(Ok(response)) => {
            attempts.push(leveler_provider::ProbedAttempt {
                kind: leveler_provider::ProbeAttemptKind::Generate,
                usage: response.usage,
                finish_reason: Some(response.finish_reason),
                provider_request_id: Some(response.request_id.to_string()),
                error: None,
                latency_ms: latency_ms(started),
                estimated_input_tokens,
            });
            Ok(response)
        }
        Ok(Err(error)) => {
            attempts.push(leveler_provider::ProbedAttempt {
                kind: leveler_provider::ProbeAttemptKind::Generate,
                usage: leveler_model::TokenUsage::default(),
                finish_reason: None,
                provider_request_id: None,
                error: Some(error.clone()),
                latency_ms: latency_ms(started),
                estimated_input_tokens,
            });
            Err(format!("{label}: {error}"))
        }
        Err(_) => {
            let error = leveler_model::ModelError::new(
                leveler_model::ModelErrorKind::Timeout,
                format!("{label}: timed out after 60s"),
            );
            attempts.push(leveler_provider::ProbedAttempt {
                kind: leveler_provider::ProbeAttemptKind::Generate,
                usage: leveler_model::TokenUsage::default(),
                finish_reason: None,
                provider_request_id: None,
                error: Some(error),
                latency_ms: latency_ms(started),
                estimated_input_tokens,
            });
            Err(format!("{label}: timed out after 60s"))
        }
    }
}

fn capability_matches(capabilities: &[String], required: &str) -> bool {
    capabilities.iter().any(|capability| {
        capability == required
            || capability
                .strip_prefix(required)
                .is_some_and(|rest| rest.starts_with(':'))
    })
}

/// Build a temporary registry for live qualification probes. The resolved
/// credential must be passed to the registry entry itself, not only stored in
/// the provider config: the transport reads the entry's key, so a `None` here
/// sends unauthenticated requests even when the config looks configured.
fn build_probe_registry(
    provider_config: &ProviderConfig,
    api_key: &str,
    model: &ModelFile,
) -> Result<leveler_provider::ProviderRegistry, String> {
    let mut probe_config = provider_config.clone();
    probe_config.api_key = Some(api_key.to_string());
    probe_config.api_key_env = String::new();
    probe_config.timeouts.request_seconds = 60;
    probe_config.timeouts.connect_seconds = 15;
    probe_config.timeouts.idle_stream_seconds = 30;
    leveler_provider::ProviderRegistry::build(leveler_provider::RegistryInputs {
        providers: vec![(probe_config, Some(api_key.to_string()))],
        models: vec![model.profile.clone()],
    })
    .map_err(|error| format!("could not build provider registry: {error}"))
}

/// Exercise the affected runtime capabilities against an official endpoint:
/// text, streaming, usage, one declared effort, thinking off (when offered),
/// tool calling (with a deterministic forced call when the route supports it)
/// and one tool-result replay round.
async fn runtime_probe(
    provider_config: &ProviderConfig,
    api_key: &str,
    model: &ModelFile,
    route: &leveler_model::ModelRef,
) -> RuntimeProbeOutcome {
    use leveler_model::{
        ContentPart, Message, ModelRequest, Role, ThinkingOffMode, ToolCallingCondition,
        ToolChoice, ToolDefinition, ToolResultContent,
    };

    let mut outcome = RuntimeProbeOutcome::default();
    let registry = match build_probe_registry(provider_config, api_key, model) {
        Ok(registry) => registry,
        Err(error) => {
            outcome.failure_reason = Some(error);
            return outcome;
        }
    };
    let profile = &model.profile;
    let effective = profile.effective_route_capabilities();
    let cancel = tokio_util::sync::CancellationToken::new();

    // 1. Text (non-stream), streaming and usage.
    let basic = match tokio::time::timeout(
        std::time::Duration::from_secs(90),
        leveler_provider::probe_basic_with_timeout(
            &registry,
            route,
            cancel.clone(),
            Some(std::time::Duration::from_secs(35)),
        ),
    )
    .await
    {
        Ok(report) => report,
        Err(_) => {
            outcome.failure_reason = Some("basic text/streaming probe timed out after 90s".into());
            outcome
                .steps
                .insert("basic".into(), json!({"ok": false, "error": "timed out"}));
            return outcome;
        }
    };
    outcome.attempts.extend(basic.attempts.clone());
    outcome.steps.insert(
        "basic".into(),
        json!({
            "text_ok": basic.text_ok,
            "stream_ok": basic.stream_ok,
            "finish_reason": basic.finish_reason.map(|reason| format!("{reason:?}")),
            "usage": {
                "input": basic.usage.input_tokens,
                "output": basic.usage.output_tokens,
                "cached": basic.usage.cached_input_tokens,
                "reasoning": basic.usage.reasoning_tokens,
            },
            "error": basic.error.as_deref().map(sanitize_probe_text),
            "error_kind": basic.error_kind.map(|kind| format!("{kind:?}")),
        }),
    );
    if basic.text_ok {
        outcome.capabilities.push("text".into());
    }
    if basic.stream_ok {
        outcome.capabilities.push("streaming".into());
    }
    if basic.usage.total() > 0 {
        outcome.capabilities.push("usage".into());
    }
    if let Some(error) = &basic.error {
        outcome.failure_reason = Some(format!(
            "text/streaming probe failed: {}",
            sanitize_probe_text(error)
        ));
        return outcome;
    }
    if !basic.text_ok || !basic.stream_ok {
        outcome.failure_reason = Some(format!(
            "text/streaming probe incomplete (text_ok={}, stream_ok={})",
            basic.text_ok, basic.stream_ok
        ));
        return outcome;
    }

    // 2. Effort.
    let mut chosen_effort = None;
    if effective.reasoning && !effective.supported_efforts.is_empty() {
        let effort = profile
            .reasoning
            .default_effort
            .filter(|effort| effective.supported_efforts.contains(effort))
            .unwrap_or(effective.supported_efforts[0]);
        let mut request = probe_request(route, "Reply with the single word: OK");
        request.reasoning_effort = Some(effort);
        match probe_generate(
            &registry,
            request,
            &cancel,
            "effort probe",
            &mut outcome.attempts,
        )
        .await
        {
            Ok(response) => {
                outcome
                    .capabilities
                    .push(format!("effort:{}", effort.as_wire()));
                outcome.steps.insert(
                    "effort".into(),
                    json!({
                        "level": effort.as_wire(),
                        "ok": true,
                        "finish_reason": format!("{:?}", response.finish_reason),
                    }),
                );
                chosen_effort = Some(effort);
            }
            Err(error) => {
                let clean = sanitize_probe_text(&error);
                outcome.failure_reason = Some(clean.clone());
                outcome.steps.insert(
                    "effort".into(),
                    json!({"level": effort.as_wire(), "ok": false, "error": clean}),
                );
                return outcome;
            }
        }
    } else {
        outcome.steps.insert(
            "effort".into(),
            json!({"required": false, "reason": "route declares no adjustable effort"}),
        );
    }

    // 3. Thinking off, only when the route offers a real off mode.
    if let Some(mode) = effective.thinking_off {
        let mut request = probe_request(route, "Reply with the single word: OK");
        request.thinking_disabled = true;
        match probe_generate(
            &registry,
            request,
            &cancel,
            "thinking-off probe",
            &mut outcome.attempts,
        )
        .await
        {
            Ok(response) => {
                outcome
                    .capabilities
                    .push(format!("thinking_off:{}", mode.as_wire()));
                outcome.steps.insert(
                    "thinking_off".into(),
                    json!({
                        "mode": mode.as_wire(),
                        "ok": true,
                        "finish_reason": format!("{:?}", response.finish_reason),
                    }),
                );
            }
            Err(error) => {
                let clean = sanitize_probe_text(&error);
                outcome.failure_reason = Some(clean.clone());
                outcome.steps.insert(
                    "thinking_off".into(),
                    json!({"mode": mode.as_wire(), "ok": false, "error": clean}),
                );
                return outcome;
            }
        }
    } else {
        outcome.steps.insert(
            "thinking_off".into(),
            json!({"required": false, "reason": "route declares no thinking-off mode (always on)"}),
        );
    }

    // 4. Tool call + tool-result replay when the effective route can call tools.
    if effective.tool_calling != ToolCallingCondition::Never {
        let reasoning_off = effective.tool_calling == ToolCallingCondition::RequiresReasoningOff;
        if reasoning_off && effective.thinking_off != Some(ThinkingOffMode::EffortNone) {
            outcome.failure_reason = Some(
                "route requires reasoning off for tool calling but declares no effort-none off mode"
                    .into(),
            );
            outcome.steps.insert(
                "tool_call".into(),
                json!({"ok": false, "reason": "reasoning-off required but unavailable"}),
            );
            return outcome;
        }
        let tool = ToolDefinition {
            name: "catalog_probe".into(),
            description: "Record the probe value exactly as requested.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {"value": {"type": "string"}},
                "required": ["value"],
                "additionalProperties": false
            }),
        };
        let tool_prompt =
            "Call the catalog_probe tool once with value \"PROBE_OK\". Do not answer in text.";
        let mut request = probe_request(route, tool_prompt);
        request.tools = vec![tool.clone()];
        request.tool_choice = if effective.forced_tool_choice {
            ToolChoice::Tool("catalog_probe".into())
        } else {
            ToolChoice::Auto
        };
        request.thinking_disabled = reasoning_off;
        request.reasoning_effort = if reasoning_off { None } else { chosen_effort };
        match probe_generate(
            &registry,
            request,
            &cancel,
            "tool probe",
            &mut outcome.attempts,
        )
        .await
        {
            Ok(response) => {
                let call = response.message.content.iter().find_map(|part| match part {
                    ContentPart::ToolCall { call }
                        if call.name == "catalog_probe"
                            && call.arguments.get("value").and_then(Value::as_str)
                                == Some("PROBE_OK") =>
                    {
                        Some(call.clone())
                    }
                    _ => None,
                });
                if let Some(call) = call {
                    outcome.capabilities.push("tool_call".into());
                    outcome.steps.insert(
                        "tool_call".into(),
                        json!({
                            "ok": true,
                            "forced": effective.forced_tool_choice,
                            "reasoning_off": reasoning_off,
                            "call_id": call.id.as_str(),
                            "finish_reason": format!("{:?}", response.finish_reason),
                        }),
                    );
                    let mut replay = ModelRequest::new(
                        route.clone(),
                        vec![
                            Message::text(
                                Role::System,
                                "You are a qualification probe. Use the provided tool when asked.",
                            ),
                            Message::text(Role::User, tool_prompt),
                            Message::from_parts(
                                Role::Assistant,
                                vec![ContentPart::ToolCall { call: call.clone() }],
                                None,
                            ),
                            Message::from_parts(
                                Role::Tool,
                                vec![ContentPart::ToolResult {
                                    result: ToolResultContent {
                                        call_id: call.id.clone(),
                                        content: "PROBE_TOOL_OK".into(),
                                        is_error: false,
                                    },
                                }],
                                None,
                            ),
                        ],
                    );
                    replay.tools = vec![tool];
                    replay.tool_choice = ToolChoice::Auto;
                    replay.max_output_tokens = Some(256);
                    replay.temperature = Some(0.0);
                    replay.thinking_disabled = reasoning_off;
                    replay.reasoning_effort = if reasoning_off { None } else { chosen_effort };
                    match probe_generate(
                        &registry,
                        replay,
                        &cancel,
                        "tool result replay probe",
                        &mut outcome.attempts,
                    )
                    .await
                    {
                        Ok(replayed) => {
                            outcome.capabilities.push("tool_result_replay".into());
                            outcome.steps.insert(
                                "tool_result_replay".into(),
                                json!({
                                    "ok": true,
                                    "finish_reason": format!("{:?}", replayed.finish_reason),
                                    "text": sanitize_probe_text(&replayed.message.text_content()),
                                }),
                            );
                        }
                        Err(error) => {
                            let clean = sanitize_probe_text(&error);
                            outcome.failure_reason = Some(clean.clone());
                            outcome.steps.insert(
                                "tool_result_replay".into(),
                                json!({"ok": false, "error": clean}),
                            );
                            return outcome;
                        }
                    }
                } else {
                    let text = sanitize_probe_text(&response.message.text_content());
                    let reason = format!(
                        "tool probe did not return the expected catalog_probe call (finish {:?}, text {:?})",
                        response.finish_reason, text
                    );
                    outcome.failure_reason = Some(reason.clone());
                    outcome.steps.insert(
                        "tool_call".into(),
                        json!({
                            "ok": false,
                            "finish_reason": format!("{:?}", response.finish_reason),
                            "text": text,
                        }),
                    );
                    return outcome;
                }
            }
            Err(error) => {
                let clean = sanitize_probe_text(&error);
                outcome.failure_reason = Some(clean.clone());
                outcome
                    .steps
                    .insert("tool_call".into(), json!({"ok": false, "error": clean}));
                return outcome;
            }
        }
    } else {
        outcome.steps.insert(
            "tool_calling".into(),
            json!({"required": false, "reason": "effective route declares tool calling unavailable"}),
        );
    }

    let required = required_runtime_capabilities(profile);
    let missing: Vec<&str> = required
        .iter()
        .copied()
        .filter(|required_cap| !capability_matches(&outcome.capabilities, required_cap))
        .collect();
    if !missing.is_empty() {
        outcome.failure_reason = Some(format!(
            "runtime probe did not verify required capabilities: {}",
            missing.join(", ")
        ));
    } else {
        outcome.passed = true;
    }
    outcome
}

/// Record live qualification probe exchanges in the unified usage ledger as
/// ownerless `catalog_qualification` rows.
async fn record_qualification_probe_usage(
    db_path: &Path,
    route: &leveler_model::ModelRef,
    profile: &leveler_model::ModelProfile,
    attempts: &[leveler_provider::ProbedAttempt],
) -> Result<(), String> {
    if attempts.is_empty() {
        return Ok(());
    }
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let db = leveler_storage::Database::connect(db_path)
        .await
        .map_err(|error| error.to_string())?;
    leveler_app::observability::record_provider_probe_attempts(
        &db,
        route,
        Some(profile),
        leveler_storage::ModelCallKind::CatalogQualification,
        attempts,
    )
    .await
    .map(|_| ())
    .map_err(|error| error.to_string())
}

fn sanitize_evidence_id(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

fn write_probe_evidence(
    repo: &Path,
    provider: &str,
    model: &str,
    route: &str,
    outcome: &RuntimeProbeOutcome,
    fingerprint: Option<&str>,
    binary: &str,
    binary_sha256: &str,
) -> Option<String> {
    let dir = repo.join(".dev/catalog/evidence");
    std::fs::create_dir_all(&dir).ok()?;
    let now = leveler_provider::capability_cache::unix_now();
    let file_name = format!(
        "{}-{}-{now}.json",
        sanitize_evidence_id(provider),
        sanitize_evidence_id(model)
    );
    let path = dir.join(&file_name);
    let value = json!({
        "schema": "leveler.catalog.qualification_evidence.v1",
        "provider": provider,
        "model": model,
        "route": route,
        "tested_at": Utc::now().to_rfc3339(),
        "result": if outcome.passed { "PASS" } else { "FAIL" },
        "failure_reason": outcome.failure_reason,
        "capabilities": outcome.capabilities,
        "steps": Value::Object(outcome.steps.clone()),
        "contract_fingerprint": fingerprint,
        "binary": binary,
        "binary_sha256": binary_sha256,
    });
    std::fs::write(&path, serde_json::to_vec_pretty(&value).ok()?).ok()?;
    Some(format!(".dev/catalog/evidence/{file_name}"))
}

#[cfg(test)]
async fn run_check(repo: &Path, offline: bool) -> CatalogRun {
    run_check_with(repo, offline, CheckOptions::default()).await
}

async fn run_check_with(repo: &Path, offline: bool, options: CheckOptions) -> CatalogRun {
    let validation = validate_repo(repo);
    let mut run = CatalogRun {
        blocks: validation.blocks.clone(),
        warnings: validation.warnings.clone(),
        validation: validation.clone(),
        ..Default::default()
    };
    if !run.blocks.is_empty() {
        run.release_decision = "BLOCK";
        run.release_reasons
            .push("deterministic catalog integrity gate failed".to_string());
        run.surveillance = "FAILED";
        return run;
    }

    // Build provider targets from the user's global config plus built-in
    // providers whose environment credential resolves. Repository-local
    // providers are not part of the catalog lifecycle check.
    let mut targets: BTreeMap<String, ProviderConfig> = BTreeMap::new();
    if !offline {
        if let Ok(global) = leveler_app::GlobalConfig::load()
            && let Ok(bundle) = global.into_bundle_with(
                Vec::new(),
                Vec::new(),
                &leveler_provider::CapabilityCache::default(),
            )
        {
            for provider in bundle.providers {
                targets.insert(provider.id.clone(), provider);
            }
        }
        for preset in leveler_model_catalog::builtin_providers() {
            if targets.contains_key(&preset.config.id) {
                continue;
            }
            if leveler_provider::resolve_api_key(&preset.config)
                .ok()
                .flatten()
                .is_some()
            {
                targets.insert(preset.config.id.clone(), preset.config.clone());
            }
        }
    }
    run.targets = targets.clone();
    let names = catalog_names(&validation);

    let changed_paths = repo_changed_paths(repo);
    let scope = match &changed_paths {
        Some(paths) => classify_changed_paths(&validation, paths),
        None => ChangeScope {
            request_encoding_changed: true,
            providers: validation.provider_files.keys().cloned().collect(),
            unknown: true,
        },
    };
    let scope = if scope.unknown {
        ChangeScope {
            request_encoding_changed: true,
            providers: validation.provider_files.keys().cloned().collect(),
            unknown: true,
        }
    } else {
        scope
    };
    if scope.unknown {
        run.warnings.push(
            "changed-path scope could not be fully determined; all providers were treated as required"
                .to_string(),
        );
    }

    let today = Utc::now().date_naive();
    let expiry_date = (today + chrono::Duration::days(QUALIFICATION_MAX_AGE_DAYS))
        .format("%Y-%m-%d")
        .to_string();
    let (ledger, ledger_error) = match load_qualification_ledger(repo) {
        Ok(ledger) => (ledger, None),
        Err(error) => (QualificationLedger::default(), Some(error)),
    };
    if let Some(error) = &ledger_error {
        run.warnings
            .push(format!("qualification ledger unreadable: {error}"));
    }
    let (binary_identity, binary_sha256) = current_binary_identity();
    let mut updated_entries: Vec<QualificationEntry> = Vec::new();

    for provider in validation.provider_files.values() {
        let allowed_by_filter = options
            .only_provider
            .as_deref()
            .is_none_or(|only| only == provider.id);
        let official_base = leveler_model_catalog::builtin_provider_official_endpoint(&provider.id);
        let target = targets.get(&provider.id);
        // An ambient ${VAR:-default} override must not turn a non-official
        // host into "official evidence": compare against the preset's declared
        // default endpoint, never its environment-expanded value.
        let endpoint_base = target
            .map(|provider| provider.base_url.clone())
            .or_else(|| official_base.clone())
            .unwrap_or_default();
        let official_endpoint = official_base.as_deref().is_some_and(|base| {
            !endpoint_base.is_empty()
                && leveler_provider::capability_cache::canonical_endpoint(base)
                    == leveler_provider::capability_cache::canonical_endpoint(&endpoint_base)
        });
        let endpoint_safe = safe_endpoint(&endpoint_base);
        let model_ids = ledger_recommended_ids(provider, &validation);
        let recommended_model = recommended_model_file(provider, &validation);
        let fingerprint =
            recommended_model.map(|model| contract_fingerprint(repo, provider, model));
        let required_runtime_caps: Vec<&str> = recommended_model
            .map(|model| required_runtime_capabilities(&model.profile))
            .unwrap_or_default();
        let provider_changed = scope.providers.contains(&provider.id);
        let pre_catalog = assess_qualification(
            &ledger,
            provider,
            &model_ids,
            &endpoint_base,
            "catalog",
            false,
            false,
            None,
            &[],
            today,
        );
        let fresh_catalog_exists = pre_catalog.status == "NOT_REQUIRED";
        let catalog_required =
            scope.request_encoding_changed || (provider_changed && !fresh_catalog_exists);
        let runtime_required = scope.request_encoding_changed || provider_changed;
        let product_required = scope.request_encoding_changed || provider_changed;
        let required = catalog_required || runtime_required || product_required;

        // Resolve the credential once. It is only ever placed on a temporary
        // probe config, never printed or written to reports.
        let resolved_key = match target {
            None => Ok(None),
            Some(provider_config) => leveler_provider::resolve_api_key(provider_config)
                .map_err(|error| format!("credentials unavailable ({error})")),
        };

        // Live official listing (Catalog Qualification). Only attempted online
        // and for the selected provider when a filter is set.
        let mut live_models: Option<Vec<DiscoveredModel>> = None;
        let mut live_failure: Option<String> = None;
        let mut catalog_live: Option<QualificationDimension> = None;
        let probe_key = match &resolved_key {
            Ok(Some(key)) => Some(key.clone()),
            Ok(None) => None,
            Err(error) => {
                live_failure = Some(error.clone());
                None
            }
        };
        if offline {
            live_failure = Some("offline mode: live capability discovery skipped".to_string());
        } else if !allowed_by_filter {
            live_failure = Some(format!(
                "skipped: restricted to provider {}",
                options.only_provider.as_deref().unwrap_or("")
            ));
        } else if let (Some(provider_config), Some(key)) = (target, probe_key.clone()) {
            let mut probe = provider_config.clone();
            probe.api_key = Some(key);
            probe.api_key_env = String::new();
            let outcome = tokio::time::timeout(
                std::time::Duration::from_secs(20),
                fetch_remote_models(&probe),
            )
            .await;
            match outcome {
                Err(_) => {
                    live_failure = Some("official listing timed out".to_string());
                    run.warnings.push(format!(
                        "provider `{}`: model listing timed out; skipped",
                        provider.id
                    ));
                }
                Ok(Err(error)) => {
                    let message = discovery_error_text(&error);
                    live_failure = Some(format!("official listing unavailable: {message}"));
                    run.warnings.push(format!(
                        "provider `{}`: model listing unavailable ({message}); skipped",
                        provider.id
                    ));
                }
                Ok(Ok(models)) => {
                    live_models = Some(models);
                }
            }
        }

        let mut provider_failures: Vec<String> = Vec::new();
        let mut models_listed = 0usize;
        if let Some(models) = live_models.take() {
            models_listed = models.len();
            run.discovered.insert(provider.id.clone(), models.clone());
            if official_endpoint {
                for model in &models {
                    let Some(catalog_id) = names.get(&model.id).filter(|catalog_id| {
                        validation
                            .model_files
                            .get(*catalog_id)
                            .is_some_and(|cfg| cfg.provider == provider.id)
                    }) else {
                        run.new_models
                            .entry(model.id.clone())
                            .or_insert_with(|| NewModel {
                                provider: provider.id.clone(),
                                endpoint: endpoint_safe.clone(),
                                id: model.id.clone(),
                                capabilities: model.capabilities.clone(),
                            });
                        continue;
                    };
                    let Some(cfg) = validation.model_files.get(catalog_id) else {
                        continue;
                    };
                    let caps = &model.capabilities;
                    let mut pending: Vec<(String, String, String)> = Vec::new();
                    {
                        let mut record = |field: &str, current: String, discovered: String| {
                            if current != discovered {
                                pending.push((field.to_string(), current, discovered));
                            }
                        };
                        if let Some(value) = caps.context_window {
                            record(
                                "context_window",
                                cfg.profile.limits.context_window.to_string(),
                                value.to_string(),
                            );
                        }
                        if let Some(value) = caps.max_output_tokens {
                            record(
                                "max_output_tokens",
                                cfg.profile.limits.max_output_tokens.to_string(),
                                value.to_string(),
                            );
                        }
                        if let Some(value) = caps.max_input_tokens {
                            record(
                                "max_input_tokens",
                                cfg.profile
                                    .limits
                                    .max_input_tokens
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "none".to_string()),
                                value.to_string(),
                            );
                        }
                        if let Some(value) = caps.vision {
                            record(
                                "vision",
                                cfg.profile.capabilities.vision.to_string(),
                                value.to_string(),
                            );
                        }
                        if let Some(value) = caps.reasoning {
                            record(
                                "reasoning",
                                cfg.profile.capabilities.reasoning.to_string(),
                                value.to_string(),
                            );
                        }
                        if let Some(value) = caps.tool_calling {
                            record(
                                "tool_calling",
                                cfg.profile.capabilities.tool_calling.to_string(),
                                value.to_string(),
                            );
                        }
                        if let Some(value) = caps.parallel_tool_calls {
                            record(
                                "parallel_tool_calls",
                                cfg.profile.capabilities.parallel_tool_calls.to_string(),
                                value.to_string(),
                            );
                        }
                        if let Some(value) = caps.structured_output {
                            record(
                                "structured_output",
                                cfg.profile.capabilities.structured_output.to_string(),
                                value.to_string(),
                            );
                        }
                        if let Some(levels) = &caps.supported_efforts
                            && cfg.profile.reasoning.style != leveler_model::ReasoningStyle::None
                            && !levels.is_empty()
                        {
                            let current = cfg
                                .profile
                                .reasoning
                                .supported_efforts
                                .iter()
                                .map(|effort| effort.as_wire().to_string())
                                .collect::<Vec<_>>()
                                .join(",");
                            record("supported_efforts", current, levels.join(","));
                        }
                    }
                    let recommended = validation
                        .provider_files
                        .get(&provider.id)
                        .and_then(|provider| provider.suggested_model.as_deref())
                        .is_some_and(|suggested| {
                            suggested == cfg.id
                                || suggested == cfg.profile.model_id
                                || cfg.aliases.iter().any(|alias| alias == suggested)
                        });
                    for (field, current, discovered) in pending {
                        if recommended {
                            provider_failures.push(format!(
                                "recommended model `{catalog_id}` conflicts with the official listing on {field} (catalog={current} live={discovered})"
                            ));
                        }
                        run.changes
                            .entry((catalog_id.clone(), field.clone()))
                            .or_insert(Change {
                                catalog_id: catalog_id.clone(),
                                field,
                                current,
                                discovered,
                            });
                    }
                }
                for cfg in validation.model_files.values() {
                    if cfg.provider != provider.id {
                        continue;
                    }
                    if cfg
                        .evidence
                        .as_ref()
                        .and_then(|evidence| evidence.lifecycle.as_deref())
                        == Some("retired")
                    {
                        continue;
                    }
                    let canonical_listed = models
                        .iter()
                        .any(|model| model.id == cfg.id || model.id == cfg.profile.model_id);
                    let listed = canonical_listed
                        || cfg
                            .aliases
                            .iter()
                            .any(|alias| models.iter().any(|model| &model.id == alias));
                    if !listed {
                        run.unlisted.insert((provider.id.clone(), cfg.id.clone()));
                    } else if !canonical_listed {
                        let listed_aliases: Vec<&str> = cfg
                            .aliases
                            .iter()
                            .filter(|alias| models.iter().any(|model| &model.id == *alias))
                            .map(String::as_str)
                            .collect();
                        if !listed_aliases.is_empty() {
                            run.warnings.push(format!(
                                "provider `{}`: {} is listed only under alias id(s) {}; verify canonical id / alias remapping",
                                provider.id,
                                cfg.id,
                                listed_aliases.join(", ")
                            ));
                        }
                    }
                }
                if let Some(suggested) = provider.suggested_model.as_deref() {
                    if models.is_empty() {
                        provider_failures
                            .push("official model listing returned no models".to_string());
                    } else {
                        let present = models.iter().any(|model| {
                            model.id == suggested
                                || validation.model_files.values().any(|cfg| {
                                    cfg.provider == provider.id
                                        && (cfg.id == suggested
                                            || cfg.profile.model_id == suggested
                                            || cfg.aliases.iter().any(|alias| alias == suggested))
                                        && (model.id == cfg.id
                                            || model.id == cfg.profile.model_id
                                            || cfg.aliases.iter().any(|alias| alias == &model.id))
                                })
                        });
                        if !present {
                            provider_failures.push(format!(
                                "recommended model `{suggested}` is confirmed absent from the official model listing"
                            ));
                        }
                    }
                }
                if provider_failures.is_empty() {
                    catalog_live = Some(QualificationDimension {
                        status: "VERIFIED".to_string(),
                        required: catalog_required,
                        reason: "official model listing verified".to_string(),
                    });
                    if let Some(suggested) = provider.suggested_model.as_deref() {
                        updated_entries.push(QualificationEntry {
                            provider: provider.id.clone(),
                            model: suggested.to_string(),
                            protocol: protocol_slug(provider.protocol),
                            endpoint: endpoint_safe.clone(),
                            verified_at: today.format("%Y-%m-%d").to_string(),
                            source: "official_live_listing".to_string(),
                            scopes: vec!["catalog".to_string()],
                            capabilities: vec!["model_listing".to_string()],
                            contract_fingerprint: fingerprint.clone(),
                            binary: Some(binary_identity.clone()),
                            binary_sha256: Some(binary_sha256.clone()),
                            evidence: None,
                            result: Some("PASS".to_string()),
                            failure_reason: None,
                            expires_at: Some(expiry_date.clone()),
                        });
                    }
                } else {
                    catalog_live = Some(QualificationDimension {
                        status: "FAILED".to_string(),
                        required: catalog_required,
                        reason: provider_failures.join("; "),
                    });
                }
            } else {
                // A configured gateway route is not official evidence. Record
                // its diffs as warnings and an explicit third-party scope note,
                // but never qualify the provider.
                run.warnings.push(format!(
                    "provider `{}`: live data came from a configured third-party route; it is not official catalog/runtime/product qualification",
                    provider.id
                ));
                for model in &models {
                    let Some(catalog_id) = names.get(&model.id).filter(|catalog_id| {
                        validation
                            .model_files
                            .get(*catalog_id)
                            .is_some_and(|cfg| cfg.provider == provider.id)
                    }) else {
                        continue;
                    };
                    let Some(cfg) = validation.model_files.get(catalog_id) else {
                        continue;
                    };
                    let caps = &model.capabilities;
                    let mut compare = |field: &str, current: String, discovered: String| {
                        if current != discovered {
                            run.warnings.push(format!(
                                "provider `{}` (configured route (not applied to the built-in catalog)): {catalog_id} (listed as `{}`) {field} catalog={current} route={discovered}",
                                provider.id, model.id
                            ));
                        }
                    };
                    if let Some(value) = caps.context_window {
                        compare(
                            "context_window",
                            cfg.profile.limits.context_window.to_string(),
                            value.to_string(),
                        );
                    }
                    if let Some(value) = caps.max_output_tokens {
                        compare(
                            "max_output_tokens",
                            cfg.profile.limits.max_output_tokens.to_string(),
                            value.to_string(),
                        );
                    }
                    if let Some(value) = caps.tool_calling {
                        compare(
                            "tool_calling",
                            cfg.profile.capabilities.tool_calling.to_string(),
                            value.to_string(),
                        );
                    }
                    if let Some(levels) = &caps.supported_efforts
                        && cfg.profile.reasoning.style != leveler_model::ReasoningStyle::None
                        && !levels.is_empty()
                    {
                        let current = cfg
                            .profile
                            .reasoning
                            .supported_efforts
                            .iter()
                            .map(|effort| effort.as_wire().to_string())
                            .collect::<Vec<_>>()
                            .join(",");
                        compare("supported_efforts", current, levels.join(","));
                    }
                }
            }
        }

        let catalog_dim = match catalog_live {
            Some(dimension) => dimension,
            None => {
                let mut dimension = assess_qualification(
                    &ledger,
                    provider,
                    &model_ids,
                    &endpoint_base,
                    "catalog",
                    catalog_required,
                    false,
                    None,
                    &[],
                    today,
                );
                if dimension.status == "BLOCKED_EXTERNAL"
                    && let Some(failure) = live_failure.as_deref()
                {
                    dimension.reason = format!("{} ({failure})", dimension.reason);
                }
                dimension
            }
        };

        // Live official runtime qualification (Runtime Qualification) for
        // providers that require it, the listing verified, and credentials
        // exist. Missing credentials never fall through to PASS: the ledger
        // assessment below either supplies equivalent fingerprint-matched
        // evidence or returns BLOCKED_EXTERNAL/STALE.
        let mut runtime_live: Option<RuntimeProbeOutcome> = None;
        if (runtime_required || options.force_runtime)
            && allowed_by_filter
            && !offline
            && official_endpoint
            && catalog_dim.status == "VERIFIED"
            && let (Some(provider_config), Some(key), Some(model_file)) =
                (target, probe_key, recommended_model)
        {
            let route = leveler_model::ModelRef::new(provider.id.clone(), model_file.id.clone());
            let mut outcome = runtime_probe(provider_config, &key, model_file, &route).await;
            if let Some(db_path) = options.ledger_db.as_deref() {
                if let Err(error) = record_qualification_probe_usage(
                    db_path,
                    &route,
                    &model_file.profile,
                    &outcome.attempts,
                )
                .await
                {
                    outcome.steps.insert(
                        "usage_ledger".into(),
                        json!({
                            "ok": false,
                            "error": sanitize_probe_text(&error),
                        }),
                    );
                }
            }
            let evidence = write_probe_evidence(
                repo,
                &provider.id,
                &model_file.id,
                &route.to_string(),
                &outcome,
                fingerprint.as_deref(),
                &binary_identity,
                &binary_sha256,
            );
            updated_entries.push(QualificationEntry {
                provider: provider.id.clone(),
                model: provider
                    .suggested_model
                    .clone()
                    .unwrap_or_else(|| model_file.id.clone()),
                protocol: protocol_slug(provider.protocol),
                endpoint: endpoint_safe.clone(),
                verified_at: today.format("%Y-%m-%d").to_string(),
                source: "official_runtime_probe".to_string(),
                scopes: vec!["runtime".to_string()],
                capabilities: outcome.capabilities.clone(),
                contract_fingerprint: fingerprint.clone(),
                binary: Some(binary_identity.clone()),
                binary_sha256: Some(binary_sha256.clone()),
                evidence,
                result: Some(if outcome.passed { "PASS" } else { "FAIL" }.to_string()),
                failure_reason: outcome.failure_reason.clone(),
                expires_at: Some(expiry_date.clone()),
            });
            runtime_live = Some(outcome);
        }
        let runtime_dim = match runtime_live {
            Some(outcome) if outcome.passed => QualificationDimension {
                status: "VERIFIED".to_string(),
                required: runtime_required,
                reason: format!(
                    "official runtime probe verified: {}",
                    outcome.capabilities.join(", ")
                ),
            },
            Some(outcome) => QualificationDimension {
                status: "FAILED".to_string(),
                required: runtime_required,
                reason: outcome
                    .failure_reason
                    .unwrap_or_else(|| "official runtime probe failed".to_string()),
            },
            None => assess_qualification(
                &ledger,
                provider,
                &model_ids,
                &endpoint_base,
                "runtime",
                runtime_required,
                true,
                fingerprint.as_deref(),
                &required_runtime_caps,
                today,
            ),
        };

        let product_dim = assess_qualification(
            &ledger,
            provider,
            &model_ids,
            &endpoint_base,
            "product",
            product_required,
            true,
            fingerprint.as_deref(),
            required_product_capabilities(&scope),
            today,
        );

        let failed_dimension = [&catalog_dim, &runtime_dim, &product_dim]
            .into_iter()
            .find(|dimension| dimension.status == "FAILED");
        let missing_required = [
            ("catalog", &catalog_dim, catalog_required),
            ("runtime", &runtime_dim, runtime_required),
            ("product", &product_dim, product_required),
        ]
        .into_iter()
        .find(|(_, dimension, dim_required)| *dim_required && dimension.status != "VERIFIED");
        let status = if failed_dimension.is_some() {
            "FAILED".to_string()
        } else if required {
            match missing_required {
                Some((_, dimension, _)) => dimension.status.clone(),
                None => "VERIFIED".to_string(),
            }
        } else {
            catalog_dim.status.clone()
        };
        let reason = if let Some(dimension) = failed_dimension {
            dimension.reason.clone()
        } else if let Some((_, dimension, _)) = missing_required {
            dimension.reason.clone()
        } else {
            catalog_dim.reason.clone()
        };
        if !required && status == "BLOCKED_EXTERNAL" {
            run.warnings.push(format!(
                "provider `{}`: official qualification not verified ({}); not required by this release's changed scope",
                provider.id, reason
            ));
        }
        run.providers.push(ProviderCheck {
            id: provider.id.clone(),
            endpoint: endpoint_safe,
            official_endpoint,
            required,
            status,
            models_listed,
            reason,
            catalog: catalog_dim,
            runtime: runtime_dim,
            product: product_dim,
        });
    }

    if !updated_entries.is_empty() {
        let mut merged = ledger;
        for entry in updated_entries {
            merged.entries.retain(|existing| {
                !(existing.provider == entry.provider && existing.source == entry.source)
            });
            merged.entries.push(entry);
        }
        if let Err(error) = save_qualification_ledger(repo, &merged) {
            run.warnings
                .push(format!("qualification ledger not updated: {error}"));
        }
    }

    if !run.new_models.is_empty() {
        run.warnings.push(format!(
            "{} official model id(s) are not in the built-in catalog",
            run.new_models.len()
        ));
    }
    if !run.changes.is_empty() {
        run.warnings.push(format!(
            "{} capability field(s) differ between the catalog and live listings",
            run.changes.len()
        ));
    }
    if !run.unlisted.is_empty() {
        run.warnings.push(format!(
            "{} catalog model(s) were not listed by their official endpoint",
            run.unlisted.len()
        ));
    }

    // Release policy: integrity PASS (checked above), no qualification
    // dimension FAILED, and every dimension required by the changed scope is
    // VERIFIED (live or fingerprint-equivalent historical evidence).
    let (reasons, decision) = release_policy_decision(&run.providers, ledger_error.as_deref());
    run.release_reasons = reasons;
    run.release_decision = decision;
    run.blocked_providers = run
        .providers
        .iter()
        .filter(|provider| provider.status != "VERIFIED")
        .map(|provider| (provider.id.clone(), provider.status.clone()))
        .collect();
    run.surveillance = surveillance_status(&run.providers);
    run
}

fn discovery_error_text(error: &DiscoveryError) -> String {
    // DiscoveryError never carries a key. Redact long token-like substrings
    // defensively so a gateway error body cannot leak credentials into reports.
    let text = error.to_string();
    leveler_core::sanitize_model_visible(&text).0
}

fn summary_json(run: &CatalogRun, validation_only: bool, mode: &str) -> Value {
    if validation_only {
        integrity_report_json(run, mode)
    } else {
        report_json(run, mode)
    }
}

fn print_summary(
    run: &CatalogRun,
    report: Option<&Path>,
    validation_only: bool,
    json_output: bool,
    mode: &str,
) {
    if json_output {
        let value = summary_json(run, validation_only, mode);
        println!(
            "{}",
            serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string())
        );
        return;
    }
    let heading = if validation_only {
        "Model catalog validation"
    } else {
        match mode {
            "qualify" => "Model catalog qualification",
            "refresh" => "Model catalog refresh",
            _ => "Model catalog check",
        }
    };
    println!("{}", Line::heading(heading));
    // `validate` reports the deterministic integrity gate only; release
    // policy and surveillance belong to `check`. Its status must match the
    // structured JSON gate result, not the combined release disposition.
    let status = if validation_only {
        run.integrity_status()
    } else {
        run.status()
    };
    println!("  status: {status}");
    if !validation_only {
        println!("  integrity: {}", run.integrity_status());
        println!(
            "  release policy: {}",
            if run.release_decision.is_empty() {
                "BLOCK"
            } else {
                run.release_decision
            }
        );
        println!("  surveillance: {}", run.surveillance);
    }
    println!(
        "  catalog: {} providers, {} models",
        run.validation.providers, run.validation.models
    );
    if !validation_only {
        for provider in &run.providers {
            println!(
                "  provider {}: {} (required={}) ({} models) endpoint={} — {}",
                provider.id,
                provider.status,
                provider.required,
                provider.models_listed,
                provider.endpoint,
                provider.reason
            );
            println!(
                "    qualifications: catalog={} runtime={} product={}",
                provider.catalog.status, provider.runtime.status, provider.product.status
            );
        }
    }
    for block in &run.blocks {
        println!("  FAIL: {block}");
    }
    for reason in &run.release_reasons {
        println!("  RELEASE BLOCK: {reason}");
    }
    for warning in &run.warnings {
        println!("  WARN: {warning}");
    }
    if !run.new_models.is_empty() {
        let ids: Vec<&str> = run.new_models.keys().map(String::as_str).collect();
        println!("  new models (not in catalog): {}", ids.join(", "));
    }
    for change in run.changes.values() {
        println!(
            "  changed: {} {}: catalog={} live={}",
            change.catalog_id, change.field, change.current, change.discovered
        );
    }
    for (provider, model) in &run.unlisted {
        println!("  unlisted: {provider}/{model}");
    }
    if let Some(report) = report {
        println!("  report: {}", report.display());
    }
}

pub(crate) fn cmd_catalog_validate(
    layout: leveler_project::Layout,
    json_output: bool,
) -> anyhow::Result<std::process::ExitCode> {
    let repo = repo_root(&layout);
    let validation = validate_repo(&repo);
    let run = CatalogRun {
        blocks: validation.blocks.clone(),
        warnings: validation.warnings.clone(),
        validation,
        ..Default::default()
    };
    let report = write_report(&repo, &run, "validate", true);
    print_summary(&run, report.as_deref(), true, json_output, "validate");
    Ok(if run.blocks.is_empty() {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::from(2)
    })
}

fn check_passes(run: &CatalogRun, surveillance_only: bool) -> bool {
    if surveillance_only {
        // Weekly surveillance fails only on deterministic severe problems:
        // integrity failure or a definitive provider verification failure.
        run.integrity_status() == "PASS" && run.surveillance != "FAILED"
    } else {
        run.status() == "PASS"
    }
}

pub(crate) async fn cmd_catalog_check(
    layout: leveler_project::Layout,
    offline: bool,
    json_output: bool,
    surveillance_only: bool,
) -> anyhow::Result<std::process::ExitCode> {
    let repo = repo_root(&layout);
    let run = run_check_with(
        &repo,
        offline,
        CheckOptions {
            ledger_db: Some(layout.database_path()),
            ..Default::default()
        },
    )
    .await;
    let report = write_report(&repo, &run, "check", false);
    print_summary(&run, report.as_deref(), false, json_output, "check");
    Ok(if check_passes(&run, surveillance_only) {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::from(2)
    })
}

/// The config-file spelling of a protocol (`openai_chat`, not `openaichat`),
/// used by refresh candidates so a reviewed candidate can pass `catalog
/// validate` unchanged after review.
fn protocol_slug(protocol: ProtocolKind) -> String {
    serde_json::to_value(protocol)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| format!("{protocol:?}").to_ascii_lowercase())
}

fn steering_notes(run: &CatalogRun) -> Vec<String> {
    let mut notes = Vec::new();
    for change in run.changes.values() {
        notes.push(format!(
            "{}: {} {} -> {}",
            change.catalog_id, change.field, change.current, change.discovered
        ));
    }
    notes
}

pub(crate) async fn cmd_catalog_qualify(
    layout: leveler_project::Layout,
    offline: bool,
    json_output: bool,
    provider: Option<String>,
) -> anyhow::Result<std::process::ExitCode> {
    let repo = repo_root(&layout);
    let run = run_check_with(
        &repo,
        offline,
        CheckOptions {
            force_runtime: true,
            only_provider: provider,
            ledger_db: Some(layout.database_path()),
        },
    )
    .await;
    let report = write_report(&repo, &run, "qualify", false);
    print_summary(&run, report.as_deref(), false, json_output, "qualify");
    let failed = !run.blocks.is_empty()
        || run.providers.iter().any(|provider| {
            [
                &provider.catalog.status,
                &provider.runtime.status,
                &provider.product.status,
            ]
            .iter()
            .any(|status| status.as_str() == "FAILED")
        });
    Ok(if failed {
        std::process::ExitCode::from(2)
    } else {
        std::process::ExitCode::SUCCESS
    })
}

pub(crate) async fn cmd_catalog_refresh(
    layout: leveler_project::Layout,
    offline: bool,
    json_output: bool,
) -> anyhow::Result<std::process::ExitCode> {
    let repo = repo_root(&layout);
    let run = run_check_with(
        &repo,
        offline,
        CheckOptions {
            ledger_db: Some(layout.database_path()),
            ..Default::default()
        },
    )
    .await;
    let report = write_report(&repo, &run, "refresh", false);
    print_summary(&run, report.as_deref(), false, json_output, "refresh");
    if !run.blocks.is_empty() {
        return Ok(std::process::ExitCode::from(2));
    }
    if offline {
        if !json_output {
            println!("  offline refresh: no candidates generated");
        }
        return Ok(std::process::ExitCode::SUCCESS);
    }

    let candidates_dir = repo.join(".dev/catalog/candidates");
    let _ = std::fs::create_dir_all(&candidates_dir);
    let mut written = Vec::new();
    let now = leveler_provider::capability_cache::unix_now();
    let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();

    // Changed existing presets: apply only discovered capacity/vision/reasoning
    // fields to a candidate copy; never touch reliable_context (nominal),
    // compatibility/replay contracts or the source YAML.
    let mut by_model: BTreeMap<String, Vec<&Change>> = BTreeMap::new();
    for change in run.changes.values() {
        by_model
            .entry(change.catalog_id.clone())
            .or_default()
            .push(change);
    }
    for (model_id, changes) in &by_model {
        let Some(model_file) = run.validation.model_files.get(model_id) else {
            continue;
        };
        let Ok(raw) = std::fs::read_to_string(&model_file.path) else {
            continue;
        };
        let Ok(mut value) = serde_yaml::from_str::<serde_yaml::Value>(&raw) else {
            continue;
        };
        let mut notes = Vec::new();
        for change in changes {
            match change.field.as_str() {
                "context_window" => {
                    if let Ok(number) = change.discovered.parse::<u32>()
                        && let Some(limits) =
                            value.get_mut("limits").and_then(|v| v.as_mapping_mut())
                    {
                        limits.insert("context_window".into(), (number as u64).into());
                        if let Some(reliable) = limits
                            .get("reliable_context")
                            .and_then(serde_yaml::Value::as_u64)
                            && reliable >= u64::from(number)
                        {
                            limits.insert(
                                "reliable_context".into(),
                                (u64::from(number) * 3 / 4).into(),
                            );
                            notes.push(
                                "reliable_context adjusted to nominal 75% of the new window; review whether a measured value exists"
                                    .to_string(),
                            );
                        }
                    }
                }
                "max_input_tokens" => {
                    if let Ok(number) = change.discovered.parse::<u32>()
                        && let Some(limits) =
                            value.get_mut("limits").and_then(|v| v.as_mapping_mut())
                    {
                        limits.insert("max_input_tokens".into(), (number as u64).into());
                    }
                }
                "max_output_tokens" => {
                    if let Ok(number) = change.discovered.parse::<u32>()
                        && let Some(limits) =
                            value.get_mut("limits").and_then(|v| v.as_mapping_mut())
                    {
                        let window = limits
                            .get("context_window")
                            .and_then(serde_yaml::Value::as_u64)
                            .unwrap_or(u64::from(number).saturating_add(1));
                        let mut proposed = u64::from(number);
                        if proposed >= window {
                            proposed = (window / 2).max(1);
                            notes.push(
                                "max_output_tokens clamped below context_window; review the endpoint declaration"
                                    .to_string(),
                            );
                        }
                        limits.insert("max_output_tokens".into(), proposed.into());
                    }
                }
                "vision" | "tool_calling" | "parallel_tool_calls" | "structured_output" => {
                    if let Some(caps) = value
                        .get_mut("capabilities")
                        .and_then(|v| v.as_mapping_mut())
                        && let Ok(flag) = change.discovered.parse::<bool>()
                    {
                        caps.insert(change.field.clone().into(), flag.into());
                    }
                }
                "reasoning" => {
                    if let Some(caps) = value
                        .get_mut("capabilities")
                        .and_then(|v| v.as_mapping_mut())
                        && let Ok(flag) = change.discovered.parse::<bool>()
                    {
                        caps.insert("reasoning".into(), flag.into());
                        if !flag {
                            value.as_mapping_mut().map(|map| map.remove("reasoning"));
                            notes.push(
                                "reasoning disabled per live listing; review the reasoning block"
                                    .to_string(),
                            );
                        }
                    }
                }
                "supported_efforts" => {
                    if let Some(reasoning) =
                        value.get_mut("reasoning").and_then(|v| v.as_mapping_mut())
                    {
                        let levels: Vec<serde_yaml::Value> = change
                            .discovered
                            .split(',')
                            .filter(|level| !level.is_empty())
                            .map(|level| serde_yaml::Value::String(level.to_string()))
                            .collect();
                        reasoning.insert("supported_efforts".into(), levels.into());
                        let default = reasoning
                            .get("default_effort")
                            .and_then(serde_yaml::Value::as_str)
                            .map(str::to_string);
                        if let Some(default) = default
                            && !change.discovered.split(',').any(|level| level == default)
                        {
                            let fallback = change
                                .discovered
                                .split(',')
                                .next_back()
                                .unwrap_or(default.as_str())
                                .to_string();
                            reasoning.insert("default_effort".into(), fallback.into());
                            notes.push(
                                "default_effort moved to a discovered supported level; review"
                                    .to_string(),
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        let header = format!(
            "# CANDIDATE generated by `leveler catalog refresh` at unix {now} from live listing.\n\
             # Review before merging into capabilities/leveler-model-catalog/assets/models/{model_id}.yaml; never auto-merged.\n\
             # Source: {}\n{}{}",
            changes
                .first()
                .map(|_| "configured provider listing")
                .unwrap_or("live listing"),
            notes
                .iter()
                .map(|note| format!("# NOTE: {note}\n"))
                .collect::<String>(),
            ""
        );
        let rendered = serde_yaml::to_string(&value).unwrap_or_default();
        let dir = candidates_dir.join(&model_file.provider);
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(format!("{model_id}.yaml"));
        if std::fs::write(&path, format!("{header}{rendered}")).is_ok() {
            written.push(path);
        }
    }

    // New models: only from an official provider endpoint (a compatible
    // gateway listing covers many vendors and cannot assign an owner safely).
    for model in run.new_models.values() {
        let official =
            leveler_model_catalog::builtin_provider(&model.provider).is_some_and(|preset| {
                leveler_provider::capability_cache::canonical_endpoint(&preset.config.base_url)
                    == leveler_provider::capability_cache::canonical_endpoint(&model.endpoint)
            });
        if !official {
            continue;
        }
        let Some(provider_file) = run.validation.provider_files.get(&model.provider) else {
            continue;
        };
        let caps = &model.capabilities;
        let context = caps.context_window.unwrap_or(131_072);
        let mut max_output = caps.max_output_tokens.unwrap_or(8_192);
        if max_output >= context {
            max_output = (context / 2).max(1);
        }
        let mut mapping = serde_yaml::Mapping::new();
        let id = serde_yaml::Value::String(model.id.clone());
        mapping.insert("id".into(), id.clone());
        mapping.insert(
            "provider".into(),
            serde_yaml::Value::String(model.provider.clone()),
        );
        mapping.insert("model_id".into(), id);
        mapping.insert(
            "protocol".into(),
            serde_yaml::Value::String(protocol_slug(provider_file.protocol)),
        );
        let mut capabilities = serde_yaml::Mapping::new();
        capabilities.insert("streaming".into(), true.into());
        capabilities.insert(
            "tool_calling".into(),
            caps.tool_calling.unwrap_or(true).into(),
        );
        capabilities.insert(
            "parallel_tool_calls".into(),
            caps.parallel_tool_calls.unwrap_or(true).into(),
        );
        capabilities.insert(
            "structured_output".into(),
            caps.structured_output.unwrap_or(true).into(),
        );
        capabilities.insert("reasoning".into(), caps.reasoning.unwrap_or(false).into());
        capabilities.insert("vision".into(), caps.vision.unwrap_or(false).into());
        mapping.insert("capabilities".into(), capabilities.into());
        let mut limits = serde_yaml::Mapping::new();
        limits.insert("context_window".into(), (context as u64).into());
        limits.insert(
            "reliable_context".into(),
            (u64::from(context) * 3 / 4).into(),
        );
        limits.insert("max_output_tokens".into(), (max_output as u64).into());
        if let Some(max_input) = caps.max_input_tokens {
            limits.insert("max_input_tokens".into(), (max_input as u64).into());
        }
        limits.insert("max_tool_schema_bytes".into(), 32768u64.into());
        limits.insert(
            "max_parallel_tool_calls".into(),
            u64::from(!caps.parallel_tool_calls.unwrap_or(true)).into(),
        );
        mapping.insert("limits".into(), limits.into());
        if caps.reasoning == Some(true) {
            let mut reasoning = serde_yaml::Mapping::new();
            reasoning.insert("style".into(), "none".into());
            mapping.insert("reasoning".into(), reasoning.into());
        }
        let mut evidence = serde_yaml::Mapping::new();
        evidence.insert(
            "sources".into(),
            vec![serde_yaml::Value::String(format!(
                "{}/models",
                model.endpoint.trim_end_matches('/')
            ))]
            .into(),
        );
        evidence.insert(
            "verified_at".into(),
            serde_yaml::Value::String(today.clone()),
        );
        evidence.insert(
            "lifecycle".into(),
            serde_yaml::Value::String("active".into()),
        );
        evidence.insert(
            "declared".into(),
            serde_yaml::Value::Sequence(vec![serde_yaml::Value::String(
                "fields from live model listing; review before merge".into(),
            )]),
        );
        evidence.insert("measured".into(), serde_yaml::Value::Sequence(vec![]));
        evidence.insert(
            "unverified".into(),
            serde_yaml::Value::Sequence(vec![serde_yaml::Value::String(
                "not mergeable without review: protocol compatibility, reliable_context (nominal)"
                    .into(),
            )]),
        );
        mapping.insert("evidence".into(), evidence.into());
        let rendered =
            serde_yaml::to_string(&serde_yaml::Value::Mapping(mapping)).unwrap_or_default();
        let dir = candidates_dir.join(&model.provider);
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(format!("{}.yaml", model.id));
        let header = format!(
            "# CANDIDATE generated by `leveler catalog refresh` at unix {now} from {}\n\
             # New model discovered; review and validate before merging into capabilities/leveler-model-catalog/assets/models/.\n",
            model.endpoint
        );
        if std::fs::write(&path, format!("{header}{rendered}")).is_ok() {
            written.push(path);
        }
    }

    let summary_path = candidates_dir.join("summary.json");
    let _ = std::fs::write(
        &summary_path,
        serde_json::to_vec_pretty(&json!({
            "generated_at_unix": now,
            "candidates": written.iter().map(|path| path.display().to_string()).collect::<Vec<_>>(),
            "notes": steering_notes(&run),
            "unchanged_guarantee": "canonical catalog assets were not modified; reliable_context and compatibility/replay contracts are never auto-updated",
        }))
        .unwrap_or_default(),
    );
    if !json_output {
        println!(
            "  candidates: {} file(s) under {}",
            written.len(),
            candidates_dir.display()
        );
        for path in &written {
            println!("    {}", path.display());
        }
        if let Some(report) = report {
            println!("  report: {}", report.display());
        }
    }
    Ok(std::process::ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_repo() -> tempfile::TempDir {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let temp = tempfile::tempdir().unwrap();
        for dir in ["providers", "models"] {
            let from = root
                .join("capabilities/leveler-model-catalog/assets")
                .join(dir);
            let to = temp
                .path()
                .join("capabilities/leveler-model-catalog/assets")
                .join(dir);
            std::fs::create_dir_all(&to).unwrap();
            for entry in std::fs::read_dir(from).unwrap() {
                let path = entry.unwrap().path();
                if path.extension().and_then(|ext| ext.to_str()) == Some("yaml") {
                    std::fs::copy(&path, to.join(path.file_name().unwrap())).unwrap();
                }
            }
        }
        temp
    }

    /// A fixture that is also a clean git repository with a release tag at
    /// HEAD, so changed-path scope is deterministically "nothing changed".
    fn git_fixture_repo() -> tempfile::TempDir {
        let temp = fixture_repo();
        let run = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(temp.path())
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
        };
        run(&["init", "-q"]);
        run(&["add", "-A"]);
        run(&[
            "-c",
            "user.name=Catalog Test",
            "-c",
            "user.email=catalog@example.invalid",
            "commit",
            "-q",
            "-m",
            "fixture",
        ]);
        run(&["tag", "v0.0.1"]);
        temp
    }

    fn edit_file(path: &Path, from: &str, to: &str) {
        let raw = std::fs::read_to_string(path).unwrap();
        assert!(
            raw.contains(from),
            "fixture text `{from}` missing in {}",
            path.display()
        );
        std::fs::write(path, raw.replace(from, to)).unwrap();
    }

    fn provider_check(id: &str, status: &str, required: bool) -> ProviderCheck {
        let dimension = QualificationDimension {
            status: status.to_string(),
            required,
            reason: "test".to_string(),
        };
        ProviderCheck {
            id: id.to_string(),
            endpoint: "https://api.example.invalid/v1".to_string(),
            official_endpoint: true,
            required,
            status: status.to_string(),
            models_listed: 1,
            reason: "test".to_string(),
            catalog: dimension.clone(),
            runtime: dimension.clone(),
            product: dimension,
        }
    }

    #[test]
    fn integrity_gate_status_is_only_pass_or_fail() {
        let pass = CatalogRun {
            validation: validate_repo(fixture_repo().path()),
            ..Default::default()
        };
        assert!(pass.blocks.is_empty(), "{:?}", pass.blocks);
        assert_eq!(pass.integrity_status(), "PASS");

        let fail = CatalogRun {
            blocks: vec!["schema invalid".to_string()],
            ..Default::default()
        };
        assert_eq!(fail.integrity_status(), "FAIL");
    }

    #[test]
    fn release_policy_and_surveillance_decisions_are_separate_dimensions() {
        // Unmodified provider without credentials: BLOCKED_EXTERNAL, required
        // is false, release policy still ALLOW.
        let providers = vec![provider_check("openai", "BLOCKED_EXTERNAL", false)];
        let (reasons, decision) = release_policy_decision(&providers, None);
        assert!(reasons.is_empty(), "{reasons:?}");
        assert_eq!(decision, "ALLOW");
        assert_eq!(surveillance_status(&providers), "INCOMPLETE");

        // Modified recommended model without credentials: required provider
        // BLOCKED_EXTERNAL blocks the release.
        let providers = vec![provider_check("openai", "BLOCKED_EXTERNAL", true)];
        let (reasons, decision) = release_policy_decision(&providers, None);
        assert_eq!(decision, "BLOCK");
        assert!(
            reasons
                .first()
                .is_some_and(|reason| reason.contains("required provider `openai`")),
            "{reasons:?}"
        );

        // A definitive official-listing failure blocks regardless of required.
        let providers = vec![provider_check("openai", "FAILED", false)];
        let (_, decision) = release_policy_decision(&providers, None);
        assert_eq!(decision, "BLOCK");
        assert_eq!(surveillance_status(&providers), "FAILED");

        // Fresh historical evidence on an unmodified provider: NOT_REQUIRED.
        let providers = vec![provider_check("openai", "NOT_REQUIRED", false)];
        let (_, decision) = release_policy_decision(&providers, None);
        assert_eq!(decision, "ALLOW");
        assert_eq!(surveillance_status(&providers), "INCOMPLETE");

        let providers = vec![provider_check("openai", "VERIFIED", true)];
        let (_, decision) = release_policy_decision(&providers, None);
        assert_eq!(decision, "ALLOW");
        assert_eq!(surveillance_status(&providers), "COMPLETE");
    }

    #[tokio::test]
    async fn clean_fixture_with_missing_credentials_passes_integrity_and_does_not_block_release() {
        let repo = git_fixture_repo();
        let run = run_check(repo.path(), true).await;
        assert_eq!(run.integrity_status(), "PASS", "{:?}", run.blocks);
        assert!(
            run.providers
                .iter()
                .all(|provider| provider.status == "BLOCKED_EXTERNAL" && !provider.required),
            "unmodified providers without credentials must be BLOCKED_EXTERNAL, not required: {:?}",
            run.providers
        );
        assert!(
            !run.providers
                .iter()
                .any(|provider| provider.status == "VERIFIED"),
            "missing credentials must never be reported as VERIFIED"
        );
        assert_eq!(run.release_decision, "ALLOW", "{:?}", run.release_reasons);
        assert_eq!(run.status(), "PASS");
        assert_eq!(run.surveillance, "INCOMPLETE");
        assert!(!run.blocked_providers.is_empty());
        assert!(
            run.warnings
                .iter()
                .any(|warning| warning.contains("not required by this release")),
            "diagnostics must explain why the missing credential is not blocking: {:?}",
            run.warnings
        );
    }

    #[tokio::test]
    async fn offline_check_with_unknown_scope_blocks_required_providers() {
        let repo = fixture_repo();
        let run = run_check(repo.path(), true).await;
        assert_eq!(run.integrity_status(), "PASS", "{:?}", run.blocks);
        assert_eq!(run.status(), "FAIL");
        assert_eq!(run.release_decision, "BLOCK");
        assert!(run.providers.iter().all(|provider| provider.required));
        assert!(
            run.providers
                .iter()
                .all(|provider| provider.status == "BLOCKED_EXTERNAL")
        );
        assert!(
            run.release_reasons
                .iter()
                .any(|reason| reason.contains("required provider")),
            "{:?}",
            run.release_reasons
        );
    }

    #[tokio::test]
    async fn modifying_a_recommended_model_requires_official_qualification_and_blocks_without_credentials()
     {
        let repo = git_fixture_repo();
        let path = repo
            .path()
            .join("capabilities/leveler-model-catalog/assets/models/gpt-6.2-sol.yaml");
        let raw = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{raw}\n# release edit\n")).unwrap();
        let run = run_check(repo.path(), true).await;
        assert_eq!(run.integrity_status(), "PASS", "{:?}", run.blocks);
        let openai = run
            .providers
            .iter()
            .find(|provider| provider.id == "openai")
            .unwrap();
        assert!(
            openai.required,
            "modified recommended model must require qualification"
        );
        assert_eq!(openai.status, "BLOCKED_EXTERNAL");
        assert_eq!(run.release_decision, "BLOCK");
        assert!(
            run.release_reasons
                .iter()
                .any(|reason| reason.contains("required provider `openai`")),
            "{:?}",
            run.release_reasons
        );
        // Other providers are unmodified and stay non-required.
        assert!(
            run.providers
                .iter()
                .filter(|provider| provider.id != "openai")
                .all(|provider| !provider.required)
        );
    }

    fn ledger_write(repo: &Path, entries: Value) {
        let ledger_path = repo.join(".dev/catalog/qualification-ledger.json");
        std::fs::create_dir_all(ledger_path.parent().unwrap()).unwrap();
        let ledger = json!({
            "schema": QUALIFICATION_LEDGER_SCHEMA,
            "entries": entries,
        });
        std::fs::write(&ledger_path, serde_json::to_vec(&ledger).unwrap()).unwrap();
    }

    fn fixture_fingerprint(repo: &Path, provider: &str, model: &str) -> String {
        let validation = validate_repo(repo);
        let provider_file = validation.provider_files.get(provider).unwrap();
        let model_file = validation.model_files.get(model).unwrap();
        contract_fingerprint(repo, provider_file, model_file)
    }

    fn qualification_entry(
        provider: &str,
        model: &str,
        protocol: &str,
        endpoint: &str,
        verified_at: &str,
        source: &str,
        scopes: &[&str],
        capabilities: &[&str],
        fingerprint: Option<&str>,
    ) -> Value {
        json!({
            "provider": provider,
            "model": model,
            "protocol": protocol,
            "endpoint": endpoint,
            "verified_at": verified_at,
            "source": source,
            "scopes": scopes,
            "capabilities": capabilities,
            "contract_fingerprint": fingerprint,
            "binary": "test-binary",
            "binary_sha256": "a".repeat(64),
            "evidence": null,
            "result": "PASS",
            "failure_reason": null,
            "expires_at": null
        })
    }

    #[tokio::test]
    async fn qualification_probe_registry_sends_the_resolved_credential() {
        use leveler_model::ModelRuntime;
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut raw = Vec::new();
            let mut buffer = [0u8; 512];
            while !raw.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream.read(&mut buffer).unwrap();
                if read == 0 {
                    break;
                }
                raw.extend_from_slice(&buffer[..read]);
            }
            let body = r#"{"id":"probe_1","choices":[{"message":{"content":"OK"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1}}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).unwrap();
            sender
                .send(String::from_utf8_lossy(&raw).to_string())
                .unwrap();
        });

        let repo = fixture_repo();
        let validation = validate_repo(repo.path());
        let model = validation.model_files.get("glm-5.4").unwrap().clone();
        let config = ProviderConfig {
            id: model.provider.clone(),
            protocol: ProtocolKind::OpenAiChat,
            base_url: format!("http://{addr}/v1"),
            api_key_env: String::new(),
            api_key: None,
            headers: BTreeMap::new(),
            timeouts: leveler_provider::Timeouts::default(),
        };
        let registry = build_probe_registry(&config, "probe-secret", &model).unwrap();
        let route = leveler_model::ModelRef::new(model.provider.clone(), model.id.clone());
        let cancel = tokio_util::sync::CancellationToken::new();
        let response = registry
            .generate(probe_request(&route, "Reply OK"), cancel)
            .await
            .expect("probe request succeeds");
        assert_eq!(response.message.text_content(), "OK");

        let head = receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("probe sent a request");
        assert!(
            head.to_ascii_lowercase()
                .contains("authorization: bearer probe-secret"),
            "the probe registry must authenticate with the resolved key: {head}"
        );
        server.join().unwrap();
    }

    #[tokio::test]
    async fn fresh_historical_evidence_is_not_required_and_stale_evidence_is_flagged() {
        let repo = git_fixture_repo();
        let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();
        // Legacy v1 listing-only evidence: it covers catalog qualification for
        // an unchanged provider, and nothing else.
        ledger_write(
            repo.path(),
            json!([{
                "provider": "openai",
                "model": "gpt-6.2-sol",
                "protocol": "openai_chat",
                "endpoint": "https://api.openai.com/v1",
                "verified_at": today,
                "source": "official_live_listing"
            }]),
        );
        let run = run_check(repo.path(), true).await;
        let openai = run
            .providers
            .iter()
            .find(|provider| provider.id == "openai")
            .unwrap();
        assert_eq!(openai.status, "NOT_REQUIRED", "{}", openai.reason);
        assert!(!openai.required);
        assert_eq!(openai.catalog.status, "NOT_REQUIRED");
        assert_eq!(run.release_decision, "ALLOW");

        // A modified provider cannot reuse listing-only evidence as runtime
        // or product qualification: low-level evidence cannot impersonate
        // higher-level certification.
        let path = repo
            .path()
            .join("capabilities/leveler-model-catalog/assets/models/gpt-6.2-sol.yaml");
        let raw = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{raw}\n# release edit\n")).unwrap();
        let run = run_check(repo.path(), true).await;
        let openai = run
            .providers
            .iter()
            .find(|provider| provider.id == "openai")
            .unwrap();
        assert_eq!(openai.status, "BLOCKED_EXTERNAL", "{}", openai.reason);
        assert!(openai.required);
        assert_eq!(openai.catalog.status, "NOT_REQUIRED");
        assert_eq!(openai.runtime.status, "BLOCKED_EXTERNAL");
        assert_eq!(openai.product.status, "BLOCKED_EXTERNAL");
        assert_eq!(run.release_decision, "BLOCK");
        assert!(run.release_reasons.iter().any(|reason| {
            reason.contains("required provider `openai` runtime qualification is BLOCKED_EXTERNAL")
        }));

        // Fingerprint-matched runtime and product evidence for the same model
        // contract is reusable even when the binary differs, because the
        // equivalence basis is the contract fingerprint rather than the TTL.
        let fingerprint = fixture_fingerprint(repo.path(), "openai", "gpt-6.2-sol");
        let product_caps = ["cli", "tui", "desktop"];
        ledger_write(
            repo.path(),
            json!([
                {
                    "provider": "openai",
                    "model": "gpt-6.2-sol",
                    "protocol": "openai_chat",
                    "endpoint": "https://api.openai.com/v1",
                    "verified_at": today,
                    "source": "official_live_listing",
                    "scopes": ["catalog"],
                    "capabilities": ["model_listing"],
                    "contract_fingerprint": fingerprint,
                    "result": "PASS",
                    "expires_at": null
                },
                qualification_entry(
                    "openai",
                    "gpt-6.2-sol",
                    "openai_chat",
                    "https://api.openai.com/v1",
                    &today,
                    "official_runtime_probe",
                    &["runtime"],
                    &["text", "streaming", "usage", "effort:medium", "thinking_off:effort_none"],
                    Some(&fingerprint),
                ),
                qualification_entry(
                    "openai",
                    "gpt-6.2-sol",
                    "openai_chat",
                    "https://api.openai.com/v1",
                    &today,
                    "product_acceptance",
                    &["product"],
                    &product_caps,
                    Some(&fingerprint),
                ),
            ]),
        );
        let run = run_check(repo.path(), true).await;
        let openai = run
            .providers
            .iter()
            .find(|provider| provider.id == "openai")
            .unwrap();
        assert_eq!(openai.status, "VERIFIED", "{}", openai.reason);
        assert!(openai.required);
        assert_eq!(openai.runtime.status, "VERIFIED");
        assert_eq!(openai.product.status, "VERIFIED");
        assert_eq!(run.release_decision, "ALLOW", "{:?}", run.release_reasons);
        assert!(
            openai.runtime.reason.contains("fingerprint"),
            "reason should disclose the equivalence basis: {}",
            openai.runtime.reason
        );

        // Expiring the evidence (stale) flips the dimensions to STALE and
        // blocks a required provider.
        let stale_today = "2020-01-01";
        ledger_write(
            repo.path(),
            json!([
                qualification_entry(
                    "openai",
                    "gpt-6.2-sol",
                    "openai_chat",
                    "https://api.openai.com/v1",
                    stale_today,
                    "official_runtime_probe",
                    &["runtime"],
                    &["text", "streaming", "usage"],
                    Some(&fingerprint),
                ),
                qualification_entry(
                    "openai",
                    "gpt-6.2-sol",
                    "openai_chat",
                    "https://api.openai.com/v1",
                    stale_today,
                    "product_acceptance",
                    &["product"],
                    &product_caps,
                    Some(&fingerprint),
                ),
                {
                    "provider": "openai",
                    "model": "gpt-6.2-sol",
                    "protocol": "openai_chat",
                    "endpoint": "https://api.openai.com/v1",
                    "verified_at": "2020-01-01",
                    "source": "official_live_listing"
                }
            ]),
        );
        let run = run_check(repo.path(), true).await;
        let openai = run
            .providers
            .iter()
            .find(|provider| provider.id == "openai")
            .unwrap();
        assert_eq!(openai.status, "STALE", "{}", openai.reason);
        assert!(openai.required);
        assert_eq!(run.release_decision, "BLOCK");
        assert!(
            run.release_reasons
                .iter()
                .any(|reason| reason.contains("expired"))
        );
    }

    #[tokio::test]
    async fn contract_fingerprint_mismatch_blocks_reused_evidence() {
        let repo = git_fixture_repo();
        let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();
        // Put the model file in the changed scope without changing its facts.
        let model_path = repo
            .path()
            .join("capabilities/leveler-model-catalog/assets/models/gpt-6.2-sol.yaml");
        let raw = std::fs::read_to_string(&model_path).unwrap();
        std::fs::write(&model_path, format!("{raw}\n# release edit\n")).unwrap();
        let fingerprint = fixture_fingerprint(repo.path(), "openai", "gpt-6.2-sol");
        // A different 64-hex digest stands for a changed protocol/model contract.
        let other = "b".repeat(64);
        assert_ne!(fingerprint, other);
        ledger_write(
            repo.path(),
            json!([
                {
                    "provider": "openai",
                    "model": "gpt-6.2-sol",
                    "protocol": "openai_chat",
                    "endpoint": "https://api.openai.com/v1",
                    "verified_at": today,
                    "source": "official_live_listing"
                },
                qualification_entry(
                    "openai",
                    "gpt-6.2-sol",
                    "openai_chat",
                    "https://api.openai.com/v1",
                    &today,
                    "official_runtime_probe",
                    &["runtime"],
                    &["text", "streaming", "usage"],
                    Some(&other),
                )
            ]),
        );
        let run = run_check(repo.path(), true).await;
        let openai = run
            .providers
            .iter()
            .find(|provider| provider.id == "openai")
            .unwrap();
        // Expired/mismatched evidence does not satisfy a required runtime
        // dimension even though it is within the 90-day TTL.
        assert_eq!(openai.runtime.status, "STALE");
        assert!(openai.runtime.reason.contains("fingerprint mismatch"));
        assert_eq!(run.release_decision, "BLOCK");

        // Changing a contract source file changes the computed fingerprint.
        let source = repo.path().join("runtime/leveler-model/src/profile.rs");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, "// contract source v1\n").unwrap();
        let before = fixture_fingerprint(repo.path(), "openai", "gpt-6.2-sol");
        std::fs::write(&source, "// contract source v2\n").unwrap();
        let after = fixture_fingerprint(repo.path(), "openai", "gpt-6.2-sol");
        assert_ne!(
            before, after,
            "source changes must invalidate the contract fingerprint"
        );

        // A model-profile fact change changes it too; a comment-only YAML edit
        // does not (parsed facts are hashed).
        std::fs::write(&model_path, format!("{raw}\n# comment only\n")).unwrap();
        assert_eq!(
            fixture_fingerprint(repo.path(), "openai", "gpt-6.2-sol"),
            after,
            "comment-only YAML edits must not invalidate equivalent evidence"
        );
        std::fs::write(
            &model_path,
            raw.replace("context_window: 1050000", "context_window: 1048576"),
        )
        .unwrap();
        assert_ne!(
            fixture_fingerprint(repo.path(), "openai", "gpt-6.2-sol"),
            after,
            "model fact changes must invalidate the contract fingerprint"
        );
    }

    #[tokio::test]
    async fn listing_success_but_runtime_failure_blocks_and_third_party_never_verifies() {
        let repo = git_fixture_repo();
        let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();
        // Changed scope: the provider requires all qualification dimensions.
        let model_path = repo
            .path()
            .join("capabilities/leveler-model-catalog/assets/models/gpt-6.2-sol.yaml");
        let raw = std::fs::read_to_string(&model_path).unwrap();
        std::fs::write(&model_path, format!("{raw}\n# release edit\n")).unwrap();
        let fingerprint = fixture_fingerprint(repo.path(), "openai", "gpt-6.2-sol");
        // A failed runtime probe recorded for the current contract is a
        // definitive failure even if catalog evidence is fresh.
        ledger_write(
            repo.path(),
            json!([
                {
                    "provider": "openai",
                    "model": "gpt-6.2-sol",
                    "protocol": "openai_chat",
                    "endpoint": "https://api.openai.com/v1",
                    "verified_at": today,
                    "source": "official_live_listing"
                },
                {
                    "provider": "openai",
                    "model": "gpt-6.2-sol",
                    "protocol": "openai_chat",
                    "endpoint": "https://api.openai.com/v1",
                    "verified_at": today,
                    "source": "official_runtime_probe",
                    "scopes": ["runtime"],
                    "capabilities": ["text", "streaming"],
                    "contract_fingerprint": fingerprint,
                    "result": "FAIL",
                    "failure_reason": "tool call rejected with HTTP 400",
                    "expires_at": null
                }
            ]),
        );
        let run = run_check(repo.path(), true).await;
        let openai = run
            .providers
            .iter()
            .find(|provider| provider.id == "openai")
            .unwrap();
        assert_eq!(openai.runtime.status, "FAILED");
        assert_eq!(openai.status, "FAILED");
        assert_eq!(run.release_decision, "BLOCK");
        assert!(openai.runtime.reason.contains("tool call rejected"));

        // Runtime success without product qualification is still blocked for
        // a required provider.
        ledger_write(
            repo.path(),
            json!([
                {
                    "provider": "openai",
                    "model": "gpt-6.2-sol",
                    "protocol": "openai_chat",
                    "endpoint": "https://api.openai.com/v1",
                    "verified_at": today,
                    "source": "official_live_listing",
                    "scopes": ["catalog"],
                    "capabilities": ["model_listing"],
                    "contract_fingerprint": fingerprint,
                    "result": "PASS",
                    "expires_at": null
                },
                qualification_entry(
                    "openai",
                    "gpt-6.2-sol",
                    "openai_chat",
                    "https://api.openai.com/v1",
                    &today,
                    "official_runtime_probe",
                    &["runtime"],
                    &["text"],
                    Some(&fingerprint),
                )
            ]),
        );
        let run = run_check(repo.path(), true).await;
        let openai = run
            .providers
            .iter()
            .find(|provider| provider.id == "openai")
            .unwrap();
        assert_eq!(
            openai.runtime.status, "BLOCKED_EXTERNAL",
            "{}",
            openai.runtime.reason
        );
        assert_eq!(openai.product.status, "BLOCKED_EXTERNAL");
        assert_eq!(run.release_decision, "BLOCK");
        assert!(run.release_reasons.iter().any(|reason| {
            reason.contains("runtime qualification is BLOCKED_EXTERNAL")
                && reason.contains("does not cover required capabilities")
        }));

        // Third-party gateway evidence stored under an official provider id
        // never counts: its endpoint does not match the official endpoint.
        ledger_write(
            repo.path(),
            json!([
                {
                    "provider": "openai",
                    "model": "gpt-6.2-sol",
                    "protocol": "openai_chat",
                    "endpoint": "https://api.openai.com/v1",
                    "verified_at": today,
                    "source": "official_live_listing",
                    "scopes": ["catalog"],
                    "capabilities": ["model_listing"],
                    "contract_fingerprint": fingerprint,
                    "result": "PASS",
                    "expires_at": null
                },
                qualification_entry(
                    "openai",
                    "gpt-6.2-sol",
                    "openai_chat",
                    "https://gateway.example.invalid/v1",
                    &today,
                    "official_runtime_probe",
                    &["runtime"],
                    &["text", "streaming", "usage", "effort", "tool_call", "tool_result_replay"],
                    Some(&fingerprint),
                )
            ]),
        );
        let run = run_check(repo.path(), true).await;
        let openai = run
            .providers
            .iter()
            .find(|provider| provider.id == "openai")
            .unwrap();
        assert_ne!(openai.runtime.status, "VERIFIED");
        assert_eq!(run.release_decision, "BLOCK");
    }

    #[test]
    fn corrupted_or_unknown_ledger_records_are_rejected_fail_closed() {
        let repo = fixture_repo();
        let ledger_path = repo.path().join(".dev/catalog/qualification-ledger.json");
        std::fs::create_dir_all(ledger_path.parent().unwrap()).unwrap();
        let base = json!({
            "provider": "openai",
            "model": "gpt-6.2-sol",
            "protocol": "openai_chat",
            "endpoint": "https://api.openai.com/v1",
            "verified_at": "2026-12-18",
            "source": "official_runtime_probe",
            "scopes": ["runtime"],
            "capabilities": ["text"],
            "contract_fingerprint": "a".repeat(64),
            "result": "PASS",
            "expires_at": null
        });
        let write = |value: Value| {
            std::fs::write(&ledger_path, serde_json::to_vec(&value).unwrap()).unwrap();
            load_qualification_ledger(repo.path())
        };
        assert!(write(json!({"schema": QUALIFICATION_LEDGER_SCHEMA, "entries": [base]})).is_ok());

        // Wrong schema version.
        let err =
            write(json!({"schema": "leveler.catalog.qualification_ledger.v999", "entries": []}))
                .unwrap_err();
        assert!(
            err.contains("unrecognized qualification ledger schema"),
            "{err}"
        );
        // Unknown result status.
        let mut bad = base.clone();
        bad["result"] = json!("MAYBE");
        let err =
            write(json!({"schema": QUALIFICATION_LEDGER_SCHEMA, "entries": [bad]})).unwrap_err();
        assert!(err.contains("unknown qualification result"), "{err}");
        // Unknown scope.
        let mut bad = base.clone();
        bad["scopes"] = json!(["runtime", "telepathy"]);
        let err =
            write(json!({"schema": QUALIFICATION_LEDGER_SCHEMA, "entries": [bad]})).unwrap_err();
        assert!(err.contains("unknown qualification scope"), "{err}");
        // Missing required field.
        let mut bad = base.clone();
        bad.as_object_mut().unwrap().remove("provider");
        let err =
            write(json!({"schema": QUALIFICATION_LEDGER_SCHEMA, "entries": [bad]})).unwrap_err();
        assert!(err.contains("missing field"), "{err}");
        // Runtime PASS without contract fingerprint.
        let mut bad = base.clone();
        bad.as_object_mut().unwrap().remove("contract_fingerprint");
        let err =
            write(json!({"schema": QUALIFICATION_LEDGER_SCHEMA, "entries": [bad]})).unwrap_err();
        assert!(err.contains("missing contract_fingerprint"), "{err}");
        // Malformed JSON / duplicate field.
        std::fs::write(
            &ledger_path,
            r#"{"schema":"leveler.catalog.qualification_ledger.v2","entries":[{"provider":"a","provider":"b"}]}"#,
        )
        .unwrap();
        assert!(load_qualification_ledger(repo.path()).is_err());

        // A corrupt ledger blocks the release policy.
        let providers = vec![provider_check("openai", "VERIFIED", false)];
        let (reasons, decision) = release_policy_decision(&providers, Some("bad json"));
        assert_eq!(decision, "BLOCK");
        assert!(
            reasons
                .iter()
                .any(|reason| reason.contains("qualification ledger invalid"))
        );
    }

    #[tokio::test]
    async fn weekly_surveillance_without_credentials_is_incomplete_not_pass() {
        let repo = git_fixture_repo();
        // Offline is the hermetic equivalent of "no provider credentials in
        // this environment": no network, no host config, same qualification
        // statuses as a skipped live probe.
        let run = run_check(repo.path(), true).await;
        // No official credentials exist in a hermetic test environment; even if
        // the host has some, the report must never claim a missing provider is
        // PASS/VERIFIED.
        for provider in &run.providers {
            assert_ne!(provider.status, "PASS");
        }
        if run
            .providers
            .iter()
            .any(|provider| provider.status != "VERIFIED")
        {
            assert_eq!(run.surveillance, "INCOMPLETE");
            assert!(!run.blocked_providers.is_empty());
        }
        let report = report_json(&run, "check");
        assert_eq!(report["schema"], "leveler.catalog.gate.v1");
        assert!(report["surveillance"]["status"].is_string());
        assert_ne!(report["surveillance"]["status"], "PASS");
        assert!(
            check_passes(&run, true),
            "weekly surveillance must not fail merely because credentials are missing"
        );
        let failed = CatalogRun {
            blocks: vec!["recommended model retired".into()],
            release_reasons: vec!["integrity failed".into()],
            release_decision: "BLOCK",
            surveillance: "FAILED",
            ..Default::default()
        };
        assert!(!check_passes(&failed, true));
        assert!(!check_passes(&failed, false));
    }

    #[test]
    fn summary_json_preserves_the_command_mode() {
        let run = CatalogRun::default();
        assert_eq!(summary_json(&run, false, "qualify")["mode"], "qualify");
        assert_eq!(summary_json(&run, false, "check")["mode"], "check");
        assert_eq!(summary_json(&run, false, "refresh")["mode"], "refresh");
        assert_eq!(summary_json(&run, true, "validate")["mode"], "validate");
        assert_eq!(summary_json(&run, true, "validate")["gate"], "integrity");
    }

    #[test]
    fn changed_path_classification_marks_provider_or_request_encoding_scope() {
        let validation = validate_repo(fixture_repo().path());
        let model_edit = classify_changed_paths(
            &validation,
            &["capabilities/leveler-model-catalog/assets/models/gpt-6.2-sol.yaml".to_string()],
        );
        assert!(!model_edit.request_encoding_changed);
        assert!(model_edit.providers.contains("openai"));
        assert!(!model_edit.unknown);

        let adapter_edit = classify_changed_paths(
            &validation,
            &["runtime/leveler-protocol/src/openai_chat/mod.rs".to_string()],
        );
        assert!(adapter_edit.request_encoding_changed);
        assert!(!adapter_edit.unknown);

        let provider_edit = classify_changed_paths(
            &validation,
            &["capabilities/leveler-model-catalog/assets/providers/kimi.yaml".to_string()],
        );
        assert!(!provider_edit.request_encoding_changed);
        assert!(provider_edit.providers.contains("kimi"));

        let unrelated = classify_changed_paths(&validation, &["docs/USAGE.md".to_string()]);
        assert!(!unrelated.request_encoding_changed);
        assert!(unrelated.providers.is_empty());
        assert!(!unrelated.unknown);

        let unknown = classify_changed_paths(
            &validation,
            &[
                "capabilities/leveler-model-catalog/assets/models/not-a-catalog-file.yaml"
                    .to_string(),
            ],
        );
        assert!(unknown.unknown);
    }

    #[test]
    fn validate_rejects_deprecated_and_retired_recommendations() {
        let repo = fixture_repo();
        edit_file(
            &repo
                .path()
                .join("capabilities/leveler-model-catalog/assets/models/k3-256k.yaml"),
            "lifecycle: \"retired\"",
            "lifecycle: \"deprecated\"",
        );
        edit_file(
            &repo
                .path()
                .join("capabilities/leveler-model-catalog/assets/providers/kimi.yaml"),
            "suggested_model: k3.1-pro",
            "suggested_model: k3-256k",
        );
        let validation = validate_repo(repo.path());
        assert!(
            validation
                .blocks
                .iter()
                .any(|block| block.contains("recommends deprecated model `k3-256k`")),
            "deprecated recommendation must fail: {:?}",
            validation.blocks
        );

        let repo = fixture_repo();
        edit_file(
            &repo
                .path()
                .join("capabilities/leveler-model-catalog/assets/models/glm-5.4.yaml"),
            "lifecycle: \"active\"",
            "lifecycle: \"retired\"",
        );
        let validation = validate_repo(repo.path());
        assert!(
            validation
                .blocks
                .iter()
                .any(|block| block.contains("recommends retired model `glm-5.4`")),
            "retired recommendation must fail: {:?}",
            validation.blocks
        );
    }

    #[test]
    fn validate_checks_retires_at_format_and_blocks_overdue_lifecycle() {
        let repo = fixture_repo();
        let before = DateTime::parse_from_rfc3339("2026-12-18T19:59:59+08:00")
            .unwrap()
            .with_timezone(&Utc);
        let at = DateTime::parse_from_rfc3339("2026-12-18T20:00:00+08:00")
            .unwrap()
            .with_timezone(&Utc);
        let after = DateTime::parse_from_rfc3339("2026-12-18T20:00:01+08:00")
            .unwrap()
            .with_timezone(&Utc);

        // The checked-in k3 presets crossed their retirement instant and are
        // retired, so the gate passes before, at and after the cutoff.
        for now in [before, at, after] {
            let validation = validate_repo_at(repo.path(), now);
            assert!(
                !validation
                    .blocks
                    .iter()
                    .any(|block| block.contains("retirement time")),
                "retired presets must not trip the retirement gate at {now}: {:?}",
                validation.blocks
            );
        }

        // A deprecated model stays valid strictly before the cutoff and fails
        // at and after the exact retirement instant (`retires_at <= now`).
        let repo = fixture_repo();
        for file in ["k3.yaml", "k3-256k.yaml"] {
            edit_file(
                &repo
                    .path()
                    .join("capabilities/leveler-model-catalog/assets/models")
                    .join(file),
                "lifecycle: \"retired\"",
                "lifecycle: \"deprecated\"",
            );
        }
        let validation = validate_repo_at(repo.path(), before);
        assert!(
            !validation
                .blocks
                .iter()
                .any(|block| block.contains("retirement time")),
            "before the cutoff deprecated is current: {:?}",
            validation.blocks
        );
        for now in [at, after] {
            let validation = validate_repo_at(repo.path(), now);
            for id in ["k3", "k3-256k"] {
                assert!(
                    validation.blocks.iter().any(|block| {
                        block.contains(&format!("model `{id}` retirement time"))
                            && block.contains("update it to `retired`")
                    }),
                    "at/after the cutoff {id} stale lifecycle must fail: {:?}",
                    validation.blocks
                );
            }
        }

        // Malformed retirement timestamps never pass.
        let repo = fixture_repo();
        edit_file(
            &repo
                .path()
                .join("capabilities/leveler-model-catalog/assets/models/k3.yaml"),
            "retires_at: \"2026-12-18T20:00:00+08:00\"",
            "retires_at: \"2026-12-18 20:00\"",
        );
        let validation = validate_repo_at(repo.path(), after);
        assert!(
            validation
                .blocks
                .iter()
                .any(|block| block.contains("retires_at is not an RFC 3339")),
            "bad retires_at must block: {:?}",
            validation.blocks
        );
    }

    #[test]
    fn validate_flags_stale_evidence_and_protocol_contract_violations() {
        let repo = fixture_repo();
        edit_file(
            &repo
                .path()
                .join("capabilities/leveler-model-catalog/assets/models/deepseek-flash.yaml"),
            "verified_at: \"2026-12-18\"",
            "verified_at: \"2000-01-01\"",
        );
        let validation = validate_repo(repo.path());
        assert!(
            validation
                .blocks
                .iter()
                .any(|block| block.contains("days old") && block.contains("freshness limit")),
            "stale recommended evidence must fail the integrity gate: {:?}",
            validation.blocks
        );

        let repo = fixture_repo();
        edit_file(
            &repo
                .path()
                .join("capabilities/leveler-model-catalog/assets/models/deepseek-flash.yaml"),
            "protocol: openai_chat",
            "protocol: openai_responses",
        );
        let validation = validate_repo(repo.path());
        assert!(
            validation
                .blocks
                .iter()
                .any(|block| block.contains("no implemented provider adapter")),
            "unimplemented protocol must fail: {:?}",
            validation.blocks
        );
    }

    #[test]
    fn validate_blocks_official_fact_conflicts_and_provisional_recommended_fields() {
        let repo = fixture_repo();
        edit_file(
            &repo
                .path()
                .join("capabilities/leveler-model-catalog/assets/models/gpt-6.2-sol.yaml"),
            "context_window: 1050000",
            "context_window: 1000000",
        );
        let validation = validate_repo(repo.path());
        assert!(
            validation.blocks.iter().any(|block| {
                block.contains("conflicts with pinned official facts on context_window")
            }),
            "{:?}",
            validation.blocks
        );

        let repo = fixture_repo();
        edit_file(
            &repo
                .path()
                .join("capabilities/leveler-model-catalog/assets/models/gpt-5.5.yaml"),
            "provider_default_effort: medium",
            "provider_default_effort: high",
        );
        let validation = validate_repo(repo.path());
        assert!(
            validation.blocks.iter().any(|block| {
                block.contains("conflicts with pinned official facts on provider_default_effort")
            }),
            "{:?}",
            validation.blocks
        );

        let repo = fixture_repo();
        edit_file(
            &repo
                .path()
                .join("capabilities/leveler-model-catalog/assets/models/claude-sonnet-5-5.yaml"),
            "  verified_at: \"2026-12-18\"",
            "  provisional_fields: [max_output_tokens]\n  verified_at: \"2026-12-18\"",
        );
        let validation = validate_repo(repo.path());
        assert!(
            validation.blocks.iter().any(|block| {
                block.contains("claude-sonnet-5-5") && block.contains("still provisional")
            }),
            "{:?}",
            validation.blocks
        );
    }

    #[test]
    fn validate_fails_closed_on_duplicate_missing_and_unknown_state() {
        // Duplicate provider id.
        let repo = fixture_repo();
        std::fs::copy(
            repo.path()
                .join("capabilities/leveler-model-catalog/assets/providers/kimi.yaml"),
            repo.path()
                .join("capabilities/leveler-model-catalog/assets/providers/kimi-copy.yaml"),
        )
        .unwrap();
        let validation = validate_repo(repo.path());
        assert!(
            validation
                .blocks
                .iter()
                .any(|block| block.contains("duplicate provider id `kimi`")),
            "{:?}",
            validation.blocks
        );

        // Duplicate model id.
        let repo = fixture_repo();
        std::fs::copy(
            repo.path()
                .join("capabilities/leveler-model-catalog/assets/models/deepseek-flash.yaml"),
            repo.path()
                .join("capabilities/leveler-model-catalog/assets/models/deepseek-flash-copy.yaml"),
        )
        .unwrap();
        let validation = validate_repo(repo.path());
        assert!(
            validation
                .blocks
                .iter()
                .any(|block| block.contains("duplicate model id `deepseek-flash`")),
            "{:?}",
            validation.blocks
        );

        // Missing lifecycle.
        let repo = fixture_repo();
        edit_file(
            &repo
                .path()
                .join("capabilities/leveler-model-catalog/assets/models/glm-5.4.yaml"),
            "  lifecycle: \"active\"\n",
            "",
        );
        let validation = validate_repo(repo.path());
        assert!(
            validation
                .blocks
                .iter()
                .any(|block| block.contains("has no lifecycle")),
            "{:?}",
            validation.blocks
        );

        // Unknown lifecycle state.
        let repo = fixture_repo();
        edit_file(
            &repo
                .path()
                .join("capabilities/leveler-model-catalog/assets/models/glm-5.4.yaml"),
            "lifecycle: \"active\"",
            "lifecycle: \"zombie\"",
        );
        let validation = validate_repo(repo.path());
        assert!(
            validation
                .blocks
                .iter()
                .any(|block| block.contains("lifecycle is invalid: `zombie`")),
            "{:?}",
            validation.blocks
        );
    }

    #[test]
    fn catalog_names_maps_wire_ids_and_aliases_exactly() {
        let validation = validate_repo(fixture_repo().path());
        let names = catalog_names(&validation);
        assert_eq!(
            names.get("deepseek-v4-flash").map(String::as_str),
            Some("deepseek-flash")
        );
        assert_eq!(
            names.get("deepseek-v4.1-flash-1214").map(String::as_str),
            Some("deepseek-flash")
        );
        assert_eq!(
            names.get("deepseek-flash").map(String::as_str),
            Some("deepseek-flash")
        );
        assert_eq!(names.get("deepseek-flash-lite"), None);
    }

    #[test]
    fn current_repository_catalog_validates_without_failures() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let validation = validate_repo(&root);
        assert!(
            validation.blocks.is_empty(),
            "repository catalog validation failed: {:?}",
            validation.blocks
        );
        // Every recommended model must carry pinned official facts.
        for (provider, model) in &validation.recommended {
            assert!(
                leveler_model_catalog::official_model_facts(model).is_some(),
                "recommended {provider}/{model} lacks pinned official facts"
            );
        }
    }

    #[test]
    fn refresh_candidate_protocol_uses_the_config_spelling() {
        assert_eq!(protocol_slug(ProtocolKind::OpenAiChat), "openai_chat");
        assert_eq!(
            protocol_slug(ProtocolKind::AnthropicMessages),
            "anthropic_messages"
        );
    }
}
