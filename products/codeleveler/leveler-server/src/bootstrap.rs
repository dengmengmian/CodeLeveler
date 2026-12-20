//! Startup defaults shared with the local CLI composition: model resolution
//! (with the same abandonment notice and provider-key preflight) and the
//! project permission default bounded by server policy.

use leveler_app::Application;
use leveler_client_protocol::{ModelRef, PermissionContract, PermissionProfile};
use leveler_project::Layout;
use leveler_provider::ProviderConfig;

use crate::policy::Policy;

/// The project's configured `(mode, contract)` default, mirroring
/// `leveler-cli`'s `project_permission_default`.
pub fn project_permission_default(layout: &Layout) -> (PermissionProfile, PermissionContract) {
    let Some(root) = layout.primary_workspace() else {
        return (PermissionProfile::Assisted, PermissionContract::V2);
    };
    let trusted = leveler_execution::read_trusted_project_file(
        layout.home().root(),
        root,
        leveler_execution::PROJECT_CONFIG_RELATIVE,
    );
    let configured = match &trusted {
        leveler_execution::TrustedRead::Trusted(raw) => leveler_project::ProjectConfig::parse(raw),
        leveler_execution::TrustedRead::Untrusted { .. }
        | leveler_execution::TrustedRead::Absent => leveler_project::ProjectConfig::load(root),
    };
    let Some(config) = configured else {
        return (PermissionProfile::Assisted, PermissionContract::V2);
    };
    let Some((mode, legacy_name)) = config.mode.as_deref().and_then(parse_mode_name) else {
        return (PermissionProfile::Assisted, PermissionContract::V2);
    };
    if mode == PermissionProfile::FullAccess
        && !matches!(trusted, leveler_execution::TrustedRead::Trusted(_))
    {
        return (PermissionProfile::Assisted, PermissionContract::V2);
    }
    if legacy_name {
        return (mode, PermissionContract::V1);
    }
    let contract = config
        .permission_contract
        .as_deref()
        .and_then(PermissionContract::parse)
        .unwrap_or(PermissionContract::V1);
    (mode, contract)
}

/// Parse a configured mode name and say whether it is a pre-V2 name.
pub fn parse_mode_name(raw: &str) -> Option<(PermissionProfile, bool)> {
    match raw.trim() {
        "plan" => Some((PermissionProfile::RequestApproval, true)),
        "workspace_write" => Some((PermissionProfile::Assisted, true)),
        value => PermissionProfile::parse(value).map(|mode| (mode, false)),
    }
}

/// Resolved default mode and permission contract for sessions created by this
/// server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedDefaults {
    pub mode: PermissionProfile,
    pub contract: PermissionContract,
}

/// Resolve the server's default permission mode, capped by deployment policy.
pub fn resolve_defaults(
    layout: &Layout,
    cli_mode: Option<PermissionProfile>,
    policy: &Policy,
) -> Result<ResolvedDefaults, String> {
    let (project_mode, contract) = project_permission_default(layout);
    if let Some(mode) = cli_mode {
        if mode == PermissionProfile::FullAccess && !policy.allow_full_access {
            return Err("--permission full-access requires --allow-full-access".to_string());
        }
        return Ok(ResolvedDefaults { mode, contract });
    }
    let mut mode = project_mode;
    if mode == PermissionProfile::FullAccess && !policy.allow_full_access {
        tracing::warn!(
            "project default requests full_access but server policy does not allow it; using assisted"
        );
        mode = PermissionProfile::Assisted;
    }
    Ok(ResolvedDefaults { mode, contract })
}

/// Refuse plaintext credentials in the effective configuration. The Server's
/// non-Full sandbox can read `config.toml` (it protects secrets/control paths,
/// not ordinary configuration), so a plaintext key would be reachable from an
/// Agent command. `api_key_env` + an environment-injected secret is the only
/// supported deployment configuration; the local CLI keeps its existing
/// plaintext-config behavior.
pub fn refuse_plaintext_credentials(config: &leveler_app::LoadedConfig) -> Result<(), String> {
    for provider in &config.providers {
        if provider
            .api_key
            .as_deref()
            .is_some_and(|key| !key.trim().is_empty())
        {
            return Err(format!(
                "server refuses to start with plaintext credentials: provider `{}` sets `api_key`; remove it from config and use `api_key_env` with the secret injected at runtime",
                provider.id
            ));
        }
    }
    if config
        .web_search
        .as_ref()
        .is_some_and(leveler_app::WebSearchSettings::has_configured_api_key)
    {
        return Err(
            "server refuses to start with plaintext credentials: `[web.search]` sets `api_key`; remove it from config and use `api_key_env` with the secret injected at runtime".into(),
        );
    }
    Ok(())
}

/// Refuse a route whose provider declares an API key environment variable that
/// is unset (or otherwise has no usable key), before any model request.
pub fn ensure_provider_key(providers: &[ProviderConfig], model: &ModelRef) -> Result<(), String> {
    let Some(config) = providers
        .iter()
        .find(|provider| provider.id == model.provider)
    else {
        return Ok(());
    };
    match leveler_provider::resolve_api_key(config) {
        Ok(_) => Ok(()),
        Err(leveler_provider::ConfigError::MissingEnv(var)) => Err(format!(
            "provider `{}` has no API key: ${var} is not set\n\n\
             Set it for this shell, or store one:\n\n\
             \x20   export {var}=<your key>\n\
             \x20   leveler login {}\n\n\
             `leveler doctor` lists every provider and which key each one wants.",
            config.id, config.id
        )),
        Err(other) => Err(format!(
            "provider `{}` has no usable API key: {other}\n\n\
             Run `leveler doctor` to see which key it wants.",
            config.id
        )),
    }
}

/// CLI-compatible optional model resolution for the server host.
pub fn resolve_optional_model_with_notice(
    app: &Application,
    model: Option<String>,
) -> anyhow::Result<(Option<ModelRef>, Option<String>)> {
    if model.is_none() && app.model_refs().is_empty() {
        return Ok((None, None));
    }
    if let Some(raw) = model {
        let chosen = ModelRef::parse(&raw).ok_or_else(|| {
            anyhow::anyhow!("invalid model reference `{raw}` (expected `provider/model`)")
        })?;
        ensure_provider_key(&app.effective_config().providers, &chosen)
            .map_err(|error| anyhow::anyhow!(error))?;
        return Ok((Some(chosen), None));
    }
    let configured = app.model_refs();
    let effective = app.effective_config();
    let persisted = [
        app.project_config()
            .model
            .as_deref()
            .and_then(ModelRef::parse),
        effective.default_model.as_deref().and_then(ModelRef::parse),
    ];
    let mut abandoned: Vec<String> = Vec::new();
    for candidate in persisted.into_iter().flatten() {
        if configured.contains(&candidate) {
            ensure_provider_key(&effective.providers, &candidate)
                .map_err(|error| anyhow::anyhow!(error))?;
            let notice = notice_for(&abandoned, &candidate);
            return Ok((Some(candidate), notice));
        }
        abandoned.push(candidate.to_string());
    }
    let mut refs = configured;
    refs.sort_by_key(|reference| reference.to_string());
    let chosen = refs.into_iter().next().ok_or_else(|| {
        anyhow::anyhow!(
            "no models configured\n\n\
             Run `leveler login` to set this up interactively, or configure a provider in \
             <LEVELER_HOME>/config.toml. Then: leveler doctor"
        )
    })?;
    ensure_provider_key(&effective.providers, &chosen).map_err(|error| anyhow::anyhow!(error))?;
    let notice = notice_for(&abandoned, &chosen);
    Ok((Some(chosen), notice))
}

fn notice_for(abandoned: &[String], chosen: &ModelRef) -> Option<String> {
    if abandoned.is_empty() {
        return None;
    }
    Some(format!(
        "默认模型 {} 在本环境不可用（已从配置中移除？），本次改用 {chosen}；\
         用 /model 选择一个可用的模型",
        abandoned.join("、")
    ))
}

/// Map the wire permission profile onto the runtime's execution profile.
pub fn to_execution_mode(mode: PermissionProfile) -> leveler_execution::PermissionProfile {
    match mode {
        PermissionProfile::RequestApproval => leveler_execution::PermissionProfile::RequestApproval,
        PermissionProfile::Assisted => leveler_execution::PermissionProfile::Assisted,
        PermissionProfile::FullAccess => leveler_execution::PermissionProfile::FullAccess,
    }
}

/// Whether this server's default model is usable for agent turns.
pub fn model_configured(app: &Application, default_model: &Option<ModelRef>) -> bool {
    if default_model.is_some() {
        return true;
    }
    !app.model_refs().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_core::EnvSnapshot;

    fn layout_for(tmp: &tempfile::TempDir, config_yaml: Option<&str>) -> Layout {
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        if let Some(text) = config_yaml {
            std::fs::create_dir_all(repo.join(".leveler")).unwrap();
            std::fs::write(repo.join(".leveler/config.yaml"), text).unwrap();
        }
        let home = tmp.path().join("home");
        let value = home.to_string_lossy().into_owned();
        let env = EnvSnapshot::new(
            vec![("LEVELER_HOME".into(), value.into())],
            tmp.path().to_path_buf(),
            tmp.path().to_path_buf(),
        );
        Layout::resolve_with_environment(repo, None, &env)
    }

    #[test]
    fn absent_or_legacy_project_config_defaults_to_assisted_v2_or_v1() {
        let tmp = tempfile::tempdir().unwrap();
        let layout = layout_for(&tmp, None);
        assert_eq!(
            project_permission_default(&layout),
            (PermissionProfile::Assisted, PermissionContract::V2)
        );

        let tmp = tempfile::tempdir().unwrap();
        let layout = layout_for(
            &tmp,
            Some("mode: request_approval\npermission_contract: v2\n"),
        );
        assert_eq!(
            project_permission_default(&layout),
            (PermissionProfile::RequestApproval, PermissionContract::V2)
        );

        let tmp = tempfile::tempdir().unwrap();
        let layout = layout_for(&tmp, Some("mode: workspace_write\n"));
        assert_eq!(
            project_permission_default(&layout),
            (PermissionProfile::Assisted, PermissionContract::V1)
        );
    }

    #[test]
    fn untrusted_project_cannot_widen_default_to_full_access() {
        let tmp = tempfile::tempdir().unwrap();
        let layout = layout_for(&tmp, Some("mode: full_access\npermission_contract: v2\n"));
        assert_eq!(
            project_permission_default(&layout),
            (PermissionProfile::Assisted, PermissionContract::V2)
        );
    }

    #[test]
    fn resolve_defaults_enforces_the_deployment_full_access_switch() {
        let tmp = tempfile::tempdir().unwrap();
        let layout = layout_for(&tmp, Some("mode: assisted\npermission_contract: v2\n"));
        let closed = Policy::default();
        assert_eq!(
            resolve_defaults(&layout, Some(PermissionProfile::FullAccess), &closed).unwrap_err(),
            "--permission full-access requires --allow-full-access".to_string()
        );
        let open = Policy {
            allow_full_access: true,
            ..Policy::default()
        };
        let defaults =
            resolve_defaults(&layout, Some(PermissionProfile::FullAccess), &open).unwrap();
        assert_eq!(defaults.mode, PermissionProfile::FullAccess);
        assert_eq!(defaults.contract, PermissionContract::V2);

        let defaults = resolve_defaults(&layout, None, &closed).unwrap();
        assert_eq!(defaults.mode, PermissionProfile::Assisted);
        assert_eq!(defaults.contract, PermissionContract::V2);
    }

    #[test]
    fn provider_key_preflight_names_the_variable_and_accepts_keyless_or_configured() {
        let provider = |id: &str, env: &str, key: Option<&str>| ProviderConfig {
            id: id.into(),
            base_url: "https://example.test/v1".into(),
            api_key_env: env.into(),
            api_key: key.map(str::to_string),
            protocol: leveler_model::ProtocolKind::OpenAiChat,
            headers: Default::default(),
            timeouts: Default::default(),
        };
        let var = "LEVELER_SERVER_TEST_KEY_MISSING";
        assert!(std::env::var(var).is_err());
        let err =
            ensure_provider_key(&[provider("p", var, None)], &ModelRef::new("p", "m")).unwrap_err();
        assert!(err.contains(var), "{err}");
        assert!(
            ensure_provider_key(
                &[provider("p", var, Some("local-key"))],
                &ModelRef::new("p", "m")
            )
            .is_ok()
        );
        assert!(ensure_provider_key(&[provider("p", "", None)], &ModelRef::new("p", "m")).is_ok());
        assert!(ensure_provider_key(&[], &ModelRef::new("unconfigured", "m")).is_ok());
    }
}
