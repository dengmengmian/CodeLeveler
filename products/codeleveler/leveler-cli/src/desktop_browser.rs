//! Host-side Agent browser settings for the desktop bridge.
//!
//! Browser configuration is hot-applied: a save/add/remove updates the shared
//! verification handle and asks the attached runtime to reload, so the next
//! turn uses the new generation without restarting the runtime. Test
//! connections run through the same Browser capability with an isolated
//! temporary profile, are cancellable, and record facts in the probe handle's
//! in-process cache.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use leveler_app::{browser_config, browser_profiles};
use leveler_browser::{Browser, BrowserConfiguration, BrowserMode, BrowserSelection};
use leveler_core::LevelerHome;
use leveler_local_transport::LocalSocketRuntimeClient;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub(crate) type BrowserTests = Arc<Mutex<HashMap<String, Arc<CancellationToken>>>>;

/// Construct the long-lived verification handle owned by the bridge process.
/// Its discovery snapshot and verification cache persist across settings
/// opens and repeated test connections.
pub(crate) fn probe_browser(home: &LevelerHome) -> Arc<Browser> {
    let config = browser_config::current_configuration(&home.config_file())
        .unwrap_or_else(|_| BrowserConfiguration::default());
    let document = browser_profiles::load_document(home).unwrap_or_else(|error| {
        tracing::warn!(%error, "desktop browser profiles configuration could not be loaded");
        browser_profiles::ProfilesDocument::default()
    });
    let host = browser_profiles::build_host_config(
        home,
        &document,
        browser_profiles::ephemeral_root_for_home(home),
        home.root()
            .join("cache")
            .join("browser-profiles-legacy-unused"),
    )
    .config;
    let browser = Arc::new(Browser::new_with_host_config(
        leveler_core::environment().clone(),
        config,
        host,
    ));
    let observer_home = home.clone();
    browser.set_version_observer(Arc::new(move |env_id, version| {
        browser_profiles::record_browser_version(&observer_home, env_id, version);
    }));
    browser
}

/// Sync probe configuration from disk. Returns true when the browser
/// configuration changed and `set_configuration` already refreshed discovery,
/// so callers that also want a fresh scan do not trigger a second one.
fn refresh_probe_configuration(home: &LevelerHome, browser: &Browser) -> bool {
    let mut configuration_changed = false;
    if let Ok(config) = browser_config::current_configuration(&home.config_file()) {
        if browser.configuration() != config {
            configuration_changed = true;
            browser.set_configuration(config);
        }
    }
    match browser_profiles::load_document(home) {
        Ok(document) => {
            let host = browser_profiles::build_host_config(
                home,
                &document,
                browser_profiles::ephemeral_root_for_home(home),
                home.root()
                    .join("cache")
                    .join("browser-profiles-legacy-unused"),
            )
            .config;
            browser.set_host_config(host);
        }
        Err(error) => {
            tracing::warn!(%error, "desktop browser profiles could not be reloaded; keeping previous environments");
        }
    }
    configuration_changed
}

fn parse_mode(raw: &str) -> anyhow::Result<BrowserMode> {
    BrowserMode::parse(raw).ok_or_else(|| anyhow::anyhow!("mode must be headless or headed"))
}

fn parse_kind(raw: &str) -> anyhow::Result<browser_profiles::ProfileKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "persistent" => Ok(browser_profiles::ProfileKind::Persistent),
        "temporary" => Ok(browser_profiles::ProfileKind::Temporary),
        _ => anyhow::bail!("kind must be persistent or temporary"),
    }
}

async fn profiles_payload(home: &LevelerHome, browser: &Browser) -> anyhow::Result<Value> {
    let view = browser_profiles::view_profiles(
        home,
        browser_profiles::ephemeral_root_for_home(home),
        home.root()
            .join("cache")
            .join("browser-profiles-legacy-unused"),
        Some(browser),
    )
    .await?;
    Ok(serde_json::to_value(view)?)
}

pub(crate) async fn profiles_view(home: &LevelerHome, browser: &Browser) -> anyhow::Result<Value> {
    refresh_probe_configuration(home, browser);
    profiles_payload(home, browser).await
}

pub(crate) async fn profiles_create(
    home: &LevelerHome,
    client: Option<&Arc<LocalSocketRuntimeClient>>,
    browser: &Browser,
    params: &Value,
) -> anyhow::Result<Value> {
    refresh_probe_configuration(home, browser);
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("name must be a nonempty string"))?;
    let selector = params
        .get("browser")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("browser must name a supported browser"))?;
    let binding = browser_profiles::resolve_binding_for_selector(browser, selector)?;
    let mode = params
        .get("mode")
        .and_then(Value::as_str)
        .map(parse_mode)
        .transpose()?
        .unwrap_or(BrowserMode::Headless);
    let kind = params
        .get("kind")
        .and_then(Value::as_str)
        .map(parse_kind)
        .transpose()?
        .unwrap_or(browser_profiles::ProfileKind::Persistent);
    let agent_accessible = params
        .get("agent_accessible")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let created = browser_profiles::create_profile(
        home,
        browser_profiles::ProfileCreateSpec {
            display_name: name.to_string(),
            binding,
            preferred_mode: mode,
            kind,
            agent_accessible,
        },
    )?;
    refresh_probe_configuration(home, browser);
    let reloaded = crate::desktop_provider::reload(client).await;
    let mut payload = profiles_payload(home, browser).await?;
    payload["created"] = serde_json::to_value(&created)?;
    payload["runtime_reload"] = reloaded;
    Ok(payload)
}

pub(crate) async fn profiles_update(
    home: &LevelerHome,
    client: Option<&Arc<LocalSocketRuntimeClient>>,
    browser: &Browser,
    params: &Value,
) -> anyhow::Result<Value> {
    refresh_probe_configuration(home, browser);
    let id = params
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("id must name a browser environment"))?;
    let display_name = params
        .get("display_name")
        .and_then(Value::as_str)
        .map(str::to_string);
    let preferred_mode = params
        .get("preferred_mode")
        .and_then(Value::as_str)
        .map(parse_mode)
        .transpose()?;
    let agent_accessible = params.get("agent_accessible").and_then(Value::as_bool);
    let binding = match params.get("browser").and_then(Value::as_str) {
        Some(selector) => Some(browser_profiles::resolve_binding_for_selector(
            browser, selector,
        )?),
        None => None,
    };
    let updated = browser_profiles::update_profile(
        home,
        id,
        browser_profiles::ProfileUpdate {
            display_name,
            preferred_mode,
            agent_accessible,
            binding,
        },
    )?;
    refresh_probe_configuration(home, browser);
    let reloaded = crate::desktop_provider::reload(client).await;
    let mut payload = profiles_payload(home, browser).await?;
    payload["updated"] = serde_json::to_value(&updated)?;
    payload["runtime_reload"] = reloaded;
    Ok(payload)
}

pub(crate) async fn profiles_remove(
    home: &LevelerHome,
    client: Option<&Arc<LocalSocketRuntimeClient>>,
    browser: &Browser,
    params: &Value,
) -> anyhow::Result<Value> {
    refresh_probe_configuration(home, browser);
    let id = params
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("id must name a browser environment"))?;
    let removed = browser_profiles::remove_profile_config(home, id)?;
    refresh_probe_configuration(home, browser);
    let reloaded = crate::desktop_provider::reload(client).await;
    let mut payload = profiles_payload(home, browser).await?;
    payload["removed"] = serde_json::to_value(&removed)?;
    payload["runtime_reload"] = reloaded;
    Ok(payload)
}

pub(crate) async fn profiles_delete_data(
    home: &LevelerHome,
    browser: &Browser,
    params: &Value,
) -> anyhow::Result<Value> {
    refresh_probe_configuration(home, browser);
    let id = params
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("id must name a browser environment"))?;
    let confirm = params
        .get("confirm")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let deleted = browser_profiles::delete_profile_data(home, id, confirm)?;
    let mut payload = profiles_payload(home, browser).await?;
    payload["deleted"] = serde_json::to_value(&deleted)?;
    Ok(payload)
}

pub(crate) async fn profiles_open(
    home: &LevelerHome,
    browser: &Browser,
    params: &Value,
) -> anyhow::Result<Value> {
    refresh_probe_configuration(home, browser);
    let id = params
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("id must name a browser environment"))?;
    let document = browser_profiles::load_document(home)?;
    let profile = browser_profiles::find_profile(&document, id)?.clone();
    let mode = params
        .get("mode")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(parse_mode)
        .transpose()?;
    browser_profiles::prepare_profile_open(home, &profile)?;
    refresh_probe_configuration(home, browser);
    let opened = browser
        .open_environment(&profile.id, mode, "desktop", true)
        .await?;
    let mut payload = profiles_payload(home, browser).await?;
    payload["opened"] = serde_json::to_value(&opened)?;
    Ok(payload)
}

pub(crate) async fn profiles_close(
    home: &LevelerHome,
    browser: &Browser,
    params: &Value,
) -> anyhow::Result<Value> {
    refresh_probe_configuration(home, browser);
    let id = params
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("id must name a browser environment"))?;
    let closed = browser.close_environment(id).await?;
    let mut payload = profiles_payload(home, browser).await?;
    payload["closed"] = serde_json::to_value(&closed)?;
    Ok(payload)
}

pub(crate) async fn profiles_settings(
    home: &LevelerHome,
    client: Option<&Arc<LocalSocketRuntimeClient>>,
    browser: &Browser,
    params: &Value,
) -> anyhow::Result<Value> {
    refresh_probe_configuration(home, browser);
    if let Some(default) = params.get("default_environment").and_then(Value::as_str) {
        browser_profiles::set_default_environment(home, default)?;
    }
    if let Some(mode) = params.get("ephemeral_mode").and_then(Value::as_str) {
        browser_profiles::set_ephemeral_mode(home, parse_mode(mode)?)?;
    }
    refresh_probe_configuration(home, browser);
    let reloaded = crate::desktop_provider::reload(client).await;
    let mut payload = profiles_payload(home, browser).await?;
    payload["runtime_reload"] = reloaded;
    Ok(payload)
}

pub(crate) async fn profiles_enable_legacy(
    home: &LevelerHome,
    client: Option<&Arc<LocalSocketRuntimeClient>>,
    browser: &Browser,
    params: &Value,
) -> anyhow::Result<Value> {
    refresh_probe_configuration(home, browser);
    let project = params
        .get("project_key")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("project_key must name detected legacy data"))?;
    let selector = params
        .get("browser")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("browser must name a supported browser"))?;
    let binding = browser_profiles::resolve_binding_for_selector(browser, selector)?;
    let mode = params
        .get("mode")
        .and_then(Value::as_str)
        .map(parse_mode)
        .transpose()?
        .unwrap_or(BrowserMode::Headed);
    let agent_accessible = params
        .get("agent_accessible")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let display_name = params
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let created = browser_profiles::enable_legacy_profile(
        home,
        project,
        display_name,
        binding,
        mode,
        agent_accessible,
    )?;
    refresh_probe_configuration(home, browser);
    let reloaded = crate::desktop_provider::reload(client).await;
    let mut payload = profiles_payload(home, browser).await?;
    payload["created"] = serde_json::to_value(&created)?;
    payload["runtime_reload"] = reloaded;
    Ok(payload)
}

pub(crate) fn view(home: &LevelerHome, browser: &Browser) -> anyhow::Result<Value> {
    let changed = refresh_probe_configuration(home, browser);
    if !changed {
        // An explicit settings open/rescan owns one fresh discovery pass; a
        // configuration change already refreshed inside set_configuration.
        browser.refresh_discovery();
    }
    Ok(serde_json::to_value(
        browser_config::view_for_browser_snapshot(
            &home.config_file(),
            leveler_core::environment(),
            browser,
        )?,
    )?)
}

pub(crate) async fn save(
    home: &LevelerHome,
    client: Option<&Arc<LocalSocketRuntimeClient>>,
    browser: &Browser,
    params: &Value,
) -> anyhow::Result<Value> {
    // `default` is the R2 selector (product/custom/candidate id). Legacy
    // `product` is still accepted and parsed as the same selector string.
    let raw = match params.get("default") {
        Some(value) => value,
        None => params.get("product").unwrap_or(&Value::Null),
    };
    let default = match raw {
        Value::Null => None,
        Value::String(value) => Some(value.trim().to_string()),
        _ => anyhow::bail!("default must be a string or null"),
    };
    if let Some(value) = &default
        && value.is_empty()
    {
        anyhow::bail!("default browser must not be blank");
    }
    browser_config::save_default(&home.config_file(), default.as_deref())?;
    refresh_probe_configuration(home, browser);
    let reloaded = crate::desktop_provider::reload(client).await;
    let mut payload = view(home, browser)?;
    payload["runtime_reload"] = reloaded;
    Ok(payload)
}

pub(crate) async fn add_custom(
    home: &LevelerHome,
    client: Option<&Arc<LocalSocketRuntimeClient>>,
    browser: &Browser,
    params: &Value,
) -> anyhow::Result<Value> {
    let raw = params
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("path must name an application or executable"))?;
    if raw.len() > 4096 || raw.contains('\0') || raw.chars().any(char::is_control) {
        anyhow::bail!("path is invalid");
    }
    let chosen = PathBuf::from(raw);
    if !chosen.is_absolute() {
        anyhow::bail!("path must be absolute");
    }
    browser.refresh_discovery();
    let report = browser.discovery_snapshot();
    let added = browser_config::add_custom_from_path(&home.config_file(), &chosen, Some(&report))?;
    refresh_probe_configuration(home, browser);
    let reloaded = crate::desktop_provider::reload(client).await;
    let mut payload = view(home, browser)?;
    payload["added"] = json!({
        "id": added.id,
        "name": added.name,
        "executable": added.executable.to_string_lossy(),
        "application": added.application_path.as_ref().map(|p| p.to_string_lossy().to_string()),
    });
    payload["runtime_reload"] = reloaded;
    Ok(payload)
}

pub(crate) async fn remove_custom(
    home: &LevelerHome,
    client: Option<&Arc<LocalSocketRuntimeClient>>,
    browser: &Browser,
    params: &Value,
) -> anyhow::Result<Value> {
    let id = params
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("id must name a configured custom browser"))?;
    let outcome = browser_config::remove_custom(&home.config_file(), id)?;
    refresh_probe_configuration(home, browser);
    let reloaded = crate::desktop_provider::reload(client).await;
    let mut payload = view(home, browser)?;
    payload["removed"] = json!({
        "id": outcome.removed_id,
        "default_cleared": outcome.default_cleared,
    });
    payload["runtime_reload"] = reloaded;
    Ok(payload)
}

pub(crate) fn start_test(
    home: &LevelerHome,
    browser: &Arc<Browser>,
    tests: &BrowserTests,
    output: mpsc::Sender<Value>,
    params: &Value,
) -> anyhow::Result<Value> {
    let _ = home;
    let test_id = params
        .get("test_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 80)
        .ok_or_else(|| anyhow::anyhow!("test_id must be a non-empty identifier"))?;
    if !test_id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        anyhow::bail!("test_id contains invalid characters");
    }
    let candidate = params
        .get("candidate")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 160)
        .ok_or_else(|| anyhow::anyhow!("candidate must be a product or candidate id"))?;
    if candidate.contains('/') || candidate.contains('\\') || candidate.contains("..") {
        anyhow::bail!("candidate must not be a path");
    }
    let token = Arc::new(CancellationToken::new());
    {
        let mut map = tests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(previous) = map.insert(test_id.to_string(), token.clone()) {
            previous.cancel();
        }
    }
    let browser = browser.clone();
    let tests = tests.clone();
    let test_id_owned = test_id.to_string();
    let candidate_owned = candidate.to_string();
    tokio::spawn(async move {
        let selection = BrowserSelection::parse(&candidate_owned);
        let result = browser
            .test_candidate(selection, Some((*token).clone()))
            .await;
        {
            let mut map = tests
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if map
                .get(&test_id_owned)
                .is_some_and(|current| Arc::ptr_eq(current, &token))
            {
                map.remove(&test_id_owned);
            }
        }
        let result_json = serde_json::to_value(&result).unwrap_or_else(
            |_| json!({"state": "failed", "message": "could not serialize verification result"}),
        );
        let _ = output
            .send(json!({
                "event": "browser_test",
                "data": {
                    "test_id": test_id_owned,
                    "candidate": candidate_owned,
                    "result": result_json,
                }
            }))
            .await;
    });
    Ok(json!({"test_id": test_id, "started": true}))
}

pub(crate) fn cancel_test(tests: &BrowserTests, params: &Value) -> anyhow::Result<Value> {
    let test_id = params
        .get("test_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 80)
        .ok_or_else(|| anyhow::anyhow!("test_id must be a non-empty identifier"))?;
    let token = tests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(test_id);
    let cancelled = match token {
        Some(token) => {
            token.cancel();
            true
        }
        None => false,
    };
    Ok(json!({"test_id": test_id, "cancelled": cancelled}))
}
