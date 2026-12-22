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

use leveler_app::browser_config;
use leveler_browser::{Browser, BrowserConfiguration, BrowserSelection};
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
    Arc::new(Browser::new_with_config(
        leveler_core::environment().clone(),
        home.root()
            .join("cache")
            .join("browser-verification-profile"),
        config,
    ))
}

fn refresh_probe_configuration(home: &LevelerHome, browser: &Browser) {
    if let Ok(config) = browser_config::current_configuration(&home.config_file()) {
        browser.set_configuration(config);
    }
}

pub(crate) fn view(home: &LevelerHome, browser: &Browser) -> anyhow::Result<Value> {
    Ok(serde_json::to_value(browser_config::view_for_browser(
        &home.config_file(),
        leveler_core::environment(),
        browser,
    )?)?)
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
