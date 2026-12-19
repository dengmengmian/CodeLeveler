//! Explicit migration for model facts copied into `~/.leveler/config.toml` by
//! older `leveler login` versions.
//!
//! Newer versions write only the default model and provider credentials; model
//! facts are inherited from the embedded catalog. An old file still contains a
//! full `[models.<id>]` copy. That copy may have been edited by the user, so it
//! is never deleted automatically.
//!
//! Classification:
//!
//! * **confirmed generated**: the field still carries the bilingual comment
//!   marker emitted by the old generated-config writer and its value equals the
//!   embedded preset;
//! * **candidate**: the name is a generated field name and the value equals the
//!   preset, but there is no generation marker — its origin is unproven and it
//!   is only removed when the user explicitly runs `--apply`;
//! * **kept modified**: the value differs from the preset (treated as a user
//!   override);
//! * non-generated fields (`provider`, `pricing`, `thinking`, ...) are always
//!   kept untouched.
//!
//! The preview shows, per field, the original value, the current effective
//! value, the effective value after removal, and the source transition. The
//! config file is never modified by preview or startup; `--apply` writes a
//! timestamped backup and validates the candidate against the real loader
//! before replacing the file; `--restore` puts the backup back.

use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item, Table};

/// Fields older `leveler login` generated from the model preset.
const GENERATED_FIELDS: &[&str] = &[
    "model_id",
    "protocol",
    "streaming",
    "tool_calling",
    "parallel_tool_calls",
    "structured_output",
    "vision",
    "reasoning",
    "reasoning_style",
    "supported_efforts",
    "reasoning_effort",
    "preserved_thinking",
    "forced",
    "context_window",
    "reliable_context",
    "max_output_tokens",
    "max_input_tokens",
    "max_tool_schema_bytes",
    "max_parallel_tool_calls",
    "max_tool_output_bytes",
    "supports_temperature",
    "thinking_supports_forced_tool_choice",
    "supports_forced_tool_choice",
    "reasoning_replay_scope",
    "reasoning_content_key_required",
];

/// Where a fields's presence in the old config came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationOrigin {
    /// Generated writer marker present and value equals preset.
    ConfirmedGenerated,
    /// Value equals preset but no generation marker: origin unproven.
    Candidate,
    /// Value differs from preset (kept as a user override).
    KeptModified,
}

impl MigrationOrigin {
    pub fn label(self) -> &'static str {
        match self {
            Self::ConfirmedGenerated => "confirmed generated",
            Self::Candidate => "candidate (unproven origin)",
            Self::KeptModified => "kept (differs from preset)",
        }
    }

    pub fn removable(self) -> bool {
        matches!(self, Self::ConfirmedGenerated | Self::Candidate)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldChange {
    pub field: String,
    pub value: String,
}

/// Full comparison for one generated field in a model table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldMigration {
    pub field: String,
    pub origin: MigrationOrigin,
    pub original: String,
    pub current_effective: String,
    pub after_effective: String,
    pub current_source: String,
    pub after_source: String,
}

impl FieldMigration {
    /// e.g. `USER_OVERRIDE -> BUILTIN_PRESET`.
    pub fn source_change(&self) -> String {
        if self.current_source == self.after_source {
            self.current_source.clone()
        } else {
            format!("{} -> {}", self.current_source, self.after_source)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelMigration {
    pub model_id: String,
    pub preset: String,
    /// One row per generated field present in the config table.
    pub fields: Vec<FieldMigration>,
    /// Non-generated fields left untouched (`provider`, `pricing`, ...).
    pub kept_other: Vec<String>,
}

impl ModelMigration {
    pub fn removable_fields(&self) -> Vec<&FieldMigration> {
        self.fields
            .iter()
            .filter(|field| field.origin.removable())
            .collect()
    }

    pub fn confirmed_count(&self) -> usize {
        self.fields
            .iter()
            .filter(|field| field.origin == MigrationOrigin::ConfirmedGenerated)
            .count()
    }

    pub fn candidate_count(&self) -> usize {
        self.fields
            .iter()
            .filter(|field| field.origin == MigrationOrigin::Candidate)
            .count()
    }

    pub fn kept_modified_count(&self) -> usize {
        self.fields
            .iter()
            .filter(|field| field.origin == MigrationOrigin::KeptModified)
            .count()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationPlan {
    pub models: Vec<ModelMigration>,
    /// The candidate document when at least one field is removable.
    pub new_text: Option<String>,
}

impl MigrationPlan {
    pub fn removable_count(&self) -> usize {
        self.models
            .iter()
            .map(|model| model.removable_fields().len())
            .sum()
    }

    pub fn confirmed_count(&self) -> usize {
        self.models
            .iter()
            .map(|model| model.confirmed_count())
            .sum()
    }

    pub fn candidate_count(&self) -> usize {
        self.models
            .iter()
            .map(|model| model.candidate_count())
            .sum()
    }

    pub fn has_changes(&self) -> bool {
        self.removable_count() > 0
    }
}

fn table_as_toml_value(table: &Table) -> Result<toml::Value, String> {
    let mut doc = DocumentMut::new();
    let mut models = toml_edit::Table::new();
    models.set_implicit(true);
    models.insert("m", Item::Table(table.clone()));
    doc["models"] = Item::Table(models);
    let value: toml::Value = toml::from_str(&doc.to_string())
        .map_err(|error| format!("cannot read model table: {error}"))?;
    Ok(value
        .get("models")
        .and_then(|models| models.get("m"))
        .cloned()
        .unwrap_or(toml::Value::Table(Default::default())))
}

fn expected_facts(profile: &leveler_model::ModelProfile) -> Result<toml::Value, String> {
    let mut table = Table::new();
    crate::global_config::write_model_facts(&mut table, profile);
    table_as_toml_value(&table)
}

fn profile_facts(profile: &leveler_model::ModelProfile) -> toml::Value {
    expected_facts(profile).unwrap_or(toml::Value::Table(Default::default()))
}

fn formatted(value: Option<&toml::Value>) -> String {
    match value {
        Some(value) => value.to_string(),
        None => "(unset)".to_string(),
    }
}

struct RawRow {
    field: String,
    origin: MigrationOrigin,
    raw: String,
}

struct RawModel {
    model_id: String,
    preset_id: String,
    rows: Vec<RawRow>,
    kept_other: Vec<String>,
}

fn analyze(text: &str) -> Result<(Vec<RawModel>, Option<String>), String> {
    let doc: DocumentMut = text
        .parse()
        .map_err(|error: toml_edit::TomlError| format!("config is not valid TOML: {error}"))?;
    let Some(models) = doc.get("models").and_then(|item| item.as_table()) else {
        return Ok((Vec::new(), None));
    };

    let mut working = doc.clone();
    let mut entries = Vec::new();
    let mut removed_any = false;

    for (id, item) in models.iter() {
        let Some(table) = item.as_table() else {
            continue;
        };
        let lookup_id = table
            .get("model_id")
            .and_then(|item| item.as_str())
            .unwrap_or(id);
        let Some(preset) = leveler_model_catalog::builtin_model_by_id(lookup_id)
            .or_else(|| leveler_model_catalog::builtin_model_by_id(id))
        else {
            continue;
        };
        let expected = expected_facts(&preset.profile)?;
        let actual = table_as_toml_value(table)?;
        let mut rows = Vec::new();
        let mut kept_other = Vec::new();
        for (field, value) in table.iter() {
            let raw = value.to_string().trim().to_string();
            if field == "provider" || !GENERATED_FIELDS.contains(&field) {
                kept_other.push(field.to_string());
                continue;
            }
            let expected_value = expected.get(field);
            let actual_value = actual.get(field);
            let equals_preset = expected_value.is_some() && actual_value == expected_value;
            let origin = if equals_preset {
                if crate::global_config::field_has_generated_marker(table, field) {
                    MigrationOrigin::ConfirmedGenerated
                } else {
                    MigrationOrigin::Candidate
                }
            } else {
                MigrationOrigin::KeptModified
            };
            rows.push(RawRow {
                field: field.to_string(),
                origin,
                raw,
            });
        }
        let removable: Vec<&RawRow> = rows.iter().filter(|row| row.origin.removable()).collect();
        if !removable.is_empty()
            && let Some(table) = working
                .get_mut("models")
                .and_then(|item| item.as_table_mut())
                .and_then(|models| models.get_mut(id))
                .and_then(|item| item.as_table_mut())
        {
            for row in removable {
                table.remove(&row.field);
            }
            removed_any = true;
        }
        entries.push(RawModel {
            model_id: id.to_string(),
            preset_id: preset.profile.id.clone(),
            rows,
            kept_other,
        });
    }
    Ok((entries, removed_any.then(|| working.to_string())))
}

fn enrich_without_layout(raw: &RawModel) -> ModelMigration {
    let preset = leveler_model_catalog::builtin_model_by_id(&raw.preset_id);
    let expected = preset
        .map(|cfg| profile_facts(&cfg.profile))
        .unwrap_or(toml::Value::Table(Default::default()));
    let fields = raw
        .rows
        .iter()
        .map(|row| {
            let preset_value = formatted(expected.get(&row.field));
            let after_source = match row.origin {
                MigrationOrigin::KeptModified => "USER_OVERRIDE",
                _ => "BUILTIN_PRESET",
            };
            FieldMigration {
                field: row.field.clone(),
                origin: row.origin,
                original: row.raw.clone(),
                current_effective: row.raw.clone(),
                after_effective: preset_value,
                current_source: "USER_OVERRIDE".to_string(),
                after_source: after_source.to_string(),
            }
        })
        .collect();
    ModelMigration {
        model_id: raw.model_id.clone(),
        preset: raw.preset_id.clone(),
        fields,
        kept_other: raw.kept_other.clone(),
    }
}

/// Analyze a config document without resolving against a layout. Effective
/// values are taken from the embedded preset (no discovery participation).
pub fn plan(text: &str) -> Result<MigrationPlan, String> {
    let (raw, new_text) = analyze(text)?;
    Ok(MigrationPlan {
        models: raw.iter().map(enrich_without_layout).collect(),
        new_text,
    })
}

fn find_model<'a>(
    loaded: &'a crate::LoadedConfig,
    model_id: &str,
    provider_hint: Option<&str>,
) -> Option<&'a leveler_model::ModelProfile> {
    loaded
        .models
        .iter()
        .find(|model| {
            model.profile.id == model_id
                && provider_hint.is_none_or(|provider| model.profile.provider == provider)
        })
        .or_else(|| {
            loaded
                .models
                .iter()
                .find(|model| model.profile.id == model_id)
        })
        .map(|model| &model.profile)
}

fn resolve_text(
    layout: &leveler_project::Layout,
    text: &str,
) -> Result<crate::LoadedConfig, String> {
    let global = crate::GlobalConfig::from_toml_str(text)
        .map_err(|error| format!("config does not parse: {error}"))?;
    crate::load_config_with_global(layout, global)
        .map_err(|error| format!("config does not resolve: {error}"))
}

fn provider_hint_for(text: &str, model_id: &str) -> Option<String> {
    let doc: DocumentMut = text.parse().ok()?;
    doc.get("models")?
        .get(model_id)?
        .get("provider")?
        .as_str()
        .map(str::to_string)
}

/// Analyze a config document with the real resolution pipeline: effective
/// values include built-in presets, cached endpoint discovery and safe
/// defaults exactly as the runtime resolves them.
pub fn plan_for_layout(
    layout: &leveler_project::Layout,
    text: &str,
) -> Result<MigrationPlan, String> {
    let (raw, new_text) = analyze(text)?;
    let current = resolve_text(layout, text)?;
    let after = match &new_text {
        Some(candidate) => Some(resolve_text(layout, candidate)?),
        None => None,
    };
    let mut models = Vec::new();
    for raw_model in &raw {
        let provider_hint = provider_hint_for(text, &raw_model.model_id);
        let current_profile = find_model(&current, &raw_model.model_id, provider_hint.as_deref());
        let after_profile = after
            .as_ref()
            .and_then(|loaded| find_model(loaded, &raw_model.model_id, provider_hint.as_deref()));
        let current_facts = current_profile.map(profile_facts);
        let after_facts = after_profile.map(profile_facts);
        let provenance_key = |provider: &str| format!("{provider}/{}", raw_model.model_id);
        let current_provenance = current_profile.and_then(|profile| {
            current
                .model_provenance
                .get(&provenance_key(&profile.provider))
        });
        let after_provenance = after_profile.and_then(|profile| {
            after.as_ref().and_then(|loaded| {
                loaded
                    .model_provenance
                    .get(&provenance_key(&profile.provider))
            })
        });
        let fields = raw_model
            .rows
            .iter()
            .map(|row| {
                let current_value = current_facts
                    .as_ref()
                    .and_then(|facts| facts.get(&row.field));
                let after_value = after_facts.as_ref().and_then(|facts| facts.get(&row.field));
                let current_source = if row.origin == MigrationOrigin::KeptModified {
                    "USER_OVERRIDE".to_string()
                } else if current_provenance.is_some() {
                    current_provenance
                        .unwrap()
                        .source(&row.field)
                        .label()
                        .to_string()
                } else {
                    "USER_OVERRIDE".to_string()
                };
                let after_source = after_provenance
                    .map(|provenance| provenance.source(&row.field).label().to_string())
                    .unwrap_or_else(|| match row.origin {
                        MigrationOrigin::KeptModified => "USER_OVERRIDE".to_string(),
                        _ => "BUILTIN_PRESET".to_string(),
                    });
                FieldMigration {
                    field: row.field.clone(),
                    origin: row.origin,
                    original: row.raw.clone(),
                    current_effective: current_facts
                        .as_ref()
                        .map(|_| formatted(current_value))
                        .unwrap_or_else(|| row.raw.clone()),
                    after_effective: after_facts
                        .as_ref()
                        .map(|_| formatted(after_value))
                        .unwrap_or_else(|| "(unchanged)".to_string()),
                    current_source,
                    after_source,
                }
            })
            .collect();
        models.push(ModelMigration {
            model_id: raw_model.model_id.clone(),
            preset: raw_model.preset_id.clone(),
            fields,
            kept_other: raw_model.kept_other.clone(),
        });
    }
    Ok(MigrationPlan { models, new_text })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedMigration {
    pub removed_fields: usize,
    pub backup: Option<PathBuf>,
}

fn timestamp_suffix() -> String {
    format!("{}", leveler_provider::capability_cache::unix_now())
}

fn backup_path_for(path: &Path) -> PathBuf {
    let base = format!("{}.bak.migrate-{}", path.display(), timestamp_suffix());
    let mut candidate = PathBuf::from(base);
    let mut counter = 1u32;
    while candidate.exists() {
        candidate = PathBuf::from(format!(
            "{}.bak.migrate-{}-{counter}",
            path.display(),
            timestamp_suffix()
        ));
        counter += 1;
    }
    candidate
}

fn apply_with_validator(
    path: &Path,
    validate: impl FnOnce(&str) -> Result<(), String>,
) -> Result<AppliedMigration, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let plan = plan(&text)?;
    if !plan.has_changes() {
        return Ok(AppliedMigration {
            removed_fields: 0,
            backup: None,
        });
    }
    let new_text = plan.new_text.as_deref().unwrap_or(&text);
    validate(new_text)?;
    let backup = backup_path_for(path);
    std::fs::write(&backup, &text)
        .map_err(|error| format!("cannot write backup {}: {error}", backup.display()))?;
    leveler_core::private_fs::restrict_file(&backup)
        .map_err(|error| format!("cannot restrict backup {}: {error}", backup.display()))?;
    crate::global_config::write_global_config_atomic(path, new_text)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    Ok(AppliedMigration {
        removed_fields: plan.removable_count(),
        backup: Some(backup),
    })
}

/// Apply the migration with the runtime loader's own validation (presets only,
/// no layout/discovery cache). Used by tests and callers without a layout.
pub fn apply_at(path: &Path) -> Result<AppliedMigration, String> {
    apply_with_validator(path, |new_text| {
        let parsed = crate::GlobalConfig::from_toml_str(new_text)
            .map_err(|error| format!("migrated config is invalid: {error}"))?;
        parsed
            .into_bundle_with(
                Vec::new(),
                Vec::new(),
                &leveler_provider::CapabilityCache::default(),
            )
            .map_err(|error| format!("migrated config does not resolve: {error}"))?;
        Ok(())
    })
}

/// Apply with the real layout (repository bundle + capability cache)
/// participating in the candidate validation.
pub fn apply_at_with_layout(
    path: &Path,
    layout: &leveler_project::Layout,
) -> Result<AppliedMigration, String> {
    apply_with_validator(path, |new_text| resolve_text(layout, new_text).map(|_| ()))
}

/// Restore a config file from a backup written by [`apply_at`].
pub fn restore_at(path: &Path, backup: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(backup)
        .map_err(|error| format!("cannot read backup {}: {error}", backup.display()))?;
    crate::GlobalConfig::from_toml_str(&text)
        .map_err(|error| format!("backup is not a valid config: {error}"))?;
    crate::global_config::write_global_config_atomic(path, &text)
        .map_err(|error| format!("cannot restore {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn old_login_config(model: &str, provider: &str) -> String {
        let profile = leveler_model_catalog::builtin_model_profile(provider, model)
            .unwrap()
            .unwrap();
        let mut text = format!(
            "default_model = \"{provider}/{model}\"\n\n[providers.{provider}]\napi_key = \"sk-test\"\n\n"
        );
        let mut table = Table::new();
        table["provider"] = toml_edit::value(provider);
        crate::global_config::write_model_facts(&mut table, &profile);
        let mut doc = DocumentMut::new();
        doc["models"] = Item::Table(Table::new());
        if let Some(models) = doc["models"].as_table_mut() {
            models.insert(model, Item::Table(table));
        }
        text.push_str(&doc.to_string());
        text
    }

    #[test]
    fn preview_finds_generated_fields_without_modifying_the_file() {
        let text = old_login_config("deepseek-flash", "deepseek");
        let plan = plan(&text).unwrap();
        assert!(plan.has_changes());
        let entry = &plan.models[0];
        assert_eq!(entry.model_id, "deepseek-flash");
        assert_eq!(entry.preset, "deepseek-flash");
        let fields: Vec<&str> = entry
            .fields
            .iter()
            .map(|field| field.field.as_str())
            .collect();
        for expected in ["vision", "reasoning", "context_window", "max_output_tokens"] {
            assert!(fields.contains(&expected), "{expected} missing: {fields:?}");
        }
        assert!(entry.kept_modified_count() == 0);
        assert!(entry.kept_other.contains(&"provider".to_string()));
        // Hand-written fields have no generation marker: they are candidates,
        // not confirmed-generated.
        assert_eq!(entry.confirmed_count(), 0);
        assert_eq!(entry.candidate_count(), entry.removable_fields().len());
        assert!(plan.new_text.is_some());
    }

    #[test]
    fn bilingual_generator_comments_confirm_generated_origin() {
        let profile = leveler_model_catalog::builtin_model_profile("deepseek", "deepseek-flash")
            .unwrap()
            .unwrap();
        let text = crate::global_config::render_init_config_with_profile(
            "deepseek",
            "https://api.deepseek.com",
            "DEEPSEEK_API_KEY",
            &profile,
        );
        let generated_plan = plan(&text).unwrap();
        let entry = &generated_plan.models[0];
        assert!(entry.confirmed_count() > 0, "{:?}", entry.fields);
        assert_eq!(entry.candidate_count(), 0);
        // A hand-written field with the exact preset value in the same table
        // loses the marker only if written without the comment; build that
        // shape directly.
        let mut doc: DocumentMut = old_login_config("deepseek-flash", "deepseek")
            .parse()
            .unwrap();
        if let Some(table) = doc["models"]["deepseek-flash"].as_table_mut()
            && let Some(mut key) = table.key_mut("vision")
        {
            key.leaf_decor_mut().set_prefix("");
        }
        let handwritten_plan = plan(&doc.to_string()).unwrap();
        let fields = &handwritten_plan.models[0].fields;
        assert_eq!(
            fields
                .iter()
                .find(|field| field.field == "vision")
                .unwrap()
                .origin,
            MigrationOrigin::Candidate
        );
    }

    #[test]
    fn a_user_modified_field_is_kept_as_ambiguous() {
        let text = old_login_config("deepseek-flash", "deepseek")
            .replace("context_window = 1048576", "context_window = 524288");
        let plan = plan(&text).unwrap();
        let entry = &plan.models[0];
        let context = entry
            .fields
            .iter()
            .find(|field| field.field == "context_window")
            .unwrap();
        assert_eq!(context.origin, MigrationOrigin::KeptModified);
        // The candidate still contains the user's value.
        let candidate = plan.new_text.unwrap();
        assert!(candidate.contains("context_window = 524288"), "{candidate}");
        // And it still resolves with the user's override winning.
        let parsed = crate::GlobalConfig::from_toml_str(&candidate).unwrap();
        let bundle = parsed
            .into_bundle_with(
                Vec::new(),
                Vec::new(),
                &leveler_provider::CapabilityCache::default(),
            )
            .unwrap();
        let profile = &bundle
            .models
            .iter()
            .find(|m| m.profile.id == "deepseek-flash")
            .unwrap()
            .profile;
        assert_eq!(profile.limits.context_window, 524_288);
        // Fields equal to the preset were removed, so they inherit again.
        assert!(!candidate.contains("vision = true"));
    }

    #[test]
    fn unknown_models_are_left_completely_untouched() {
        let text = "[providers.custom]\nbase_url = \"https://e\"\n\n[models.mystery]\nprovider = \"custom\"\ncontext_window = 4096\n";
        let plan = plan(text).unwrap();
        assert!(!plan.has_changes());
        assert!(plan.models.is_empty());
    }

    #[test]
    fn layout_preview_shows_real_effective_values_and_discovery_takeover() {
        use leveler_model::ProtocolKind;
        use leveler_provider::{CacheIdentity, CapabilityCache, DiscoveredCapabilities};

        let tmp = tempfile::tempdir().unwrap();
        let layout = leveler_project::Layout::ephemeral(
            tmp.path().join("ws"),
            None,
            &tmp.path().join("home"),
        );
        let cache_file = leveler_provider::cache_path(layout.home().root());
        let identity = CacheIdentity::new(
            "deepseek",
            "https://api.deepseek.com",
            ProtocolKind::OpenAiChat,
            "deepseek-flash",
            Some("sk-test"),
        );
        let mut cache = CapabilityCache::default();
        cache.record(
            &identity,
            DiscoveredCapabilities {
                context_window: Some(1_000_000),
                max_output_tokens: Some(384_000),
                vision: Some(false),
                ..Default::default()
            },
            100,
            86_400,
            "https://api.deepseek.com/models".into(),
        );
        cache.save_merged_at(&cache_file).unwrap();

        let text = old_login_config("deepseek-flash", "deepseek");
        let plan = plan_for_layout(&layout, &text).unwrap();
        let entry = &plan.models[0];
        let field = |name: &str| {
            entry
                .fields
                .iter()
                .find(|field| field.field == name)
                .unwrap()
        };
        let context = field("context_window");
        assert_eq!(context.original, "1048576");
        assert_eq!(context.current_effective, "1048576");
        assert_eq!(context.after_effective, "1000000");
        assert_eq!(context.current_source, "USER_OVERRIDE");
        assert_eq!(context.after_source, "PROVIDER_DISCOVERY");
        assert_eq!(
            context.source_change(),
            "USER_OVERRIDE -> PROVIDER_DISCOVERY"
        );
        let vision = field("vision");
        assert_eq!(vision.after_effective, "false");
        assert_eq!(vision.after_source, "PROVIDER_DISCOVERY");
        // Preset takeover for a field discovery did not mention.
        let reasoning = field("reasoning_style");
        assert_eq!(reasoning.after_effective, "\"thinking_flag\"");
        assert_eq!(reasoning.after_source, "BUILTIN_PRESET");
    }

    #[test]
    fn apply_writes_a_backup_and_strips_only_provable_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let text = old_login_config("deepseek-flash", "deepseek");
        std::fs::write(&path, &text).unwrap();
        let applied = apply_at(&path).unwrap();
        assert!(applied.removed_fields > 0);
        let backup = applied.backup.expect("backup written");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), text);

        let migrated = std::fs::read_to_string(&path).unwrap();
        let doc: DocumentMut = migrated.parse().unwrap();
        let table = doc["models"]["deepseek-flash"].as_table().unwrap();
        assert_eq!(
            table.get("provider").and_then(|i| i.as_str()),
            Some("deepseek")
        );
        for removed in ["vision", "reasoning", "context_window", "max_output_tokens"] {
            assert!(table.get(removed).is_none(), "{removed} still present");
        }
        // The migrated config still resolves the full preset facts.
        let bundle = crate::GlobalConfig::from_toml_str(&migrated)
            .unwrap()
            .into_bundle_with(
                Vec::new(),
                Vec::new(),
                &leveler_provider::CapabilityCache::default(),
            )
            .unwrap();
        let profile = &bundle
            .models
            .iter()
            .find(|m| m.profile.id == "deepseek-flash")
            .unwrap()
            .profile;
        assert_eq!(profile.limits.context_window, 1_048_576);
        assert!(profile.capabilities.vision);
        assert!(profile.capabilities.reasoning);

        // Running again is a no-op: nothing left to remove.
        let again = apply_at(&path).unwrap();
        assert_eq!(again.removed_fields, 0);
        assert!(again.backup.is_none());

        // Restore brings the original bytes back.
        restore_at(&path, &backup).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn apply_preserves_api_key_provider_url_and_unrelated_preferences() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let text = format!(
            "thinking = \"low\"\n{}",
            old_login_config("deepseek-flash", "deepseek")
        );
        std::fs::write(&path, &text).unwrap();
        apply_at(&path).unwrap();
        let migrated = std::fs::read_to_string(&path).unwrap();
        assert!(migrated.contains("api_key = \"sk-test\""), "{migrated}");
        assert!(migrated.contains("thinking = \"low\""), "{migrated}");
        let doc: DocumentMut = migrated.parse().unwrap();
        assert_eq!(
            doc["models"]["deepseek-flash"]["provider"].as_str(),
            Some("deepseek")
        );
    }

    #[test]
    fn clearing_an_override_restores_inheritance() {
        let with_override = r#"
            default_model = "deepseek/deepseek-flash"

            [providers.deepseek]
            api_key = "sk-test"

            [models."deepseek-flash"]
            provider = "deepseek"
            context_window = 524288
            vision = false
        "#;
        let removed = r#"
            default_model = "deepseek/deepseek-flash"

            [providers.deepseek]
            api_key = "sk-test"

            [models."deepseek-flash"]
            provider = "deepseek"
        "#;
        let resolve = |text: &str| {
            let bundle = crate::GlobalConfig::from_toml_str(text)
                .unwrap()
                .into_bundle_with(
                    Vec::new(),
                    Vec::new(),
                    &leveler_provider::CapabilityCache::default(),
                )
                .unwrap();
            let profile = bundle
                .models
                .iter()
                .find(|m| m.profile.id == "deepseek-flash")
                .unwrap()
                .profile
                .clone();
            let provenance = bundle
                .model_provenance
                .get("deepseek/deepseek-flash")
                .unwrap()
                .clone();
            (profile, provenance)
        };
        let (overridden, provenance) = resolve(with_override);
        assert_eq!(overridden.limits.context_window, 524_288);
        assert!(!overridden.capabilities.vision);
        assert_eq!(
            provenance.source("context_window"),
            crate::FieldSource::UserOverride
        );
        let (inherited, provenance) = resolve(removed);
        assert_eq!(inherited.limits.context_window, 1_048_576);
        assert!(inherited.capabilities.vision);
        assert_eq!(
            provenance.source("context_window"),
            crate::FieldSource::BuiltinPreset
        );
    }
}
