//! `leveler browser`: candidate diagnostics and on-demand verification.
//!
//! Reuses the same Browser capability/discovery/verification path as the
//! agent tools and Desktop settings. `list`/`rescan` are read-only and never
//! start a browser; `test` launches one isolated candidate with a temporary
//! profile, verifies its protocol/capabilities, then reaps it and removes the
//! profile.

use std::process::ExitCode;

use leveler_app::browser_config;
use leveler_app::browser_profiles::{self, ProfileError};
use leveler_browser::{
    Browser, BrowserError, BrowserMode, BrowserSelection, VerificationResult, VerificationState,
};
use leveler_core::LevelerHome;
use leveler_project::Layout;

use crate::cli::{BrowserCommand, BrowserModeArg, BrowserProfileCommand, BrowserProfileKindArg};

fn mode_from_arg(mode: BrowserModeArg) -> BrowserMode {
    match mode {
        BrowserModeArg::Headless => BrowserMode::Headless,
        BrowserModeArg::Headed => BrowserMode::Headed,
    }
}

fn kind_from_arg(kind: BrowserProfileKindArg) -> browser_profiles::ProfileKind {
    match kind {
        BrowserProfileKindArg::Persistent => browser_profiles::ProfileKind::Persistent,
        BrowserProfileKindArg::Temporary => browser_profiles::ProfileKind::Temporary,
    }
}

fn hosted_browser(home: &LevelerHome, layout: &Layout) -> Result<Browser, ProfileError> {
    let configuration = browser_config::current_configuration(&home.config_file())
        .map_err(|error| ProfileError::Rejected(error.to_string()))?;
    let document = browser_profiles::load_document(home)?;
    let host = browser_profiles::build_host_config(
        home,
        &document,
        browser_profiles::ephemeral_root_for_layout(layout),
        layout.browser_profile_dir(),
    )
    .config;
    Ok(Browser::new_with_host_config(
        leveler_core::environment().clone(),
        configuration,
        host,
    ))
}

fn profile_error_exit(error: &ProfileError) -> ExitCode {
    match error {
        ProfileError::Busy(_) => ExitCode::from(75),
        ProfileError::ConfirmationRequired(_) => ExitCode::from(2),
        ProfileError::NotFound => ExitCode::from(3),
        ProfileError::Rejected(_) | ProfileError::Parse(_) => ExitCode::from(2),
        ProfileError::Io(_) | ProfileError::ConcurrentModification => ExitCode::from(1),
    }
}

fn map_browser_error(error: BrowserError) -> ProfileError {
    match error {
        BrowserError::ProfileBusy(message) => ProfileError::Busy(message),
        BrowserError::ProfileUnavailable(message) => ProfileError::Rejected(message),
        other => ProfileError::Rejected(other.to_string()),
    }
}

fn print_profiles_human(view: &browser_profiles::BrowserProfilesView) {
    let default = if view.default_environment == "ephemeral" {
        "ephemeral (per-session temporary)".to_string()
    } else {
        view.profiles
            .iter()
            .find(|profile| profile.id == view.default_environment)
            .map(|profile| format!("{} ({})", profile.display_name, profile.id))
            .unwrap_or_else(|| view.default_environment.clone())
    };
    println!("Browser environments");
    println!("  default environment: {default}");
    println!("  temporary launch mode: {}", view.ephemeral_mode);
    if view.profiles.is_empty() {
        println!("  no configured environments");
    } else {
        println!("  environments:");
        for profile in &view.profiles {
            let state = match profile.state.as_str() {
                "closed" => "closed",
                "starting" => "starting",
                "in_use" => "in use",
                "busy" => "busy",
                "disconnected" => "disconnected",
                "invalid" => "invalid",
                other => other,
            };
            println!(
                "  - {} [{}] kind={} browser={}/{} mode={} state={}{}{}",
                profile.display_name,
                profile.id,
                profile.kind.as_str(),
                profile
                    .browser
                    .product
                    .map(|product| product.as_str().to_string())
                    .unwrap_or_else(|| profile.browser.family.clone()),
                profile.browser.channel,
                profile.preferred_mode,
                state,
                profile
                    .owner
                    .as_ref()
                    .map(|owner| format!(" owner={owner}"))
                    .unwrap_or_default(),
                profile
                    .reason
                    .as_ref()
                    .map(|reason| format!(" reason={reason}"))
                    .unwrap_or_default(),
            );
            if !profile.agent_accessible {
                println!("      hidden from Agent sessions");
            }
        }
    }
    let pending_legacy: Vec<_> = view
        .legacy_candidates
        .iter()
        .filter(|candidate| candidate.adopted_profile_id.is_none())
        .collect();
    if !pending_legacy.is_empty() {
        println!("  legacy data (kept in place, not enabled):");
        for candidate in pending_legacy {
            println!(
                "  - {} [project={}] (enable with `leveler browser profiles enable-legacy --project {} --browser <id>`)",
                candidate.repository_name, candidate.project_key, candidate.project_key
            );
        }
    }
    for issue in &view.issues {
        println!(
            "  issue: {}{}",
            issue
                .profile_id
                .as_ref()
                .map(|id| format!("{id}: "))
                .unwrap_or_default(),
            issue.message
        );
    }
}

async fn profile_command(
    home: &LevelerHome,
    layout: &Layout,
    command: BrowserProfileCommand,
) -> Result<ExitCode, ProfileError> {
    let ephemeral_root = browser_profiles::ephemeral_root_for_layout(layout);
    let legacy_unused = layout.browser_profile_dir();
    match command {
        BrowserProfileCommand::List { json } => {
            let browser = hosted_browser(home, layout)?;
            let view = browser_profiles::view_profiles(
                home,
                ephemeral_root,
                legacy_unused,
                Some(&browser),
            )
            .await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&view)
                        .map_err(|error| ProfileError::Io(error.to_string()))?
                );
            } else {
                print_profiles_human(&view);
            }
            browser.shutdown().await;
            Ok(ExitCode::SUCCESS)
        }
        BrowserProfileCommand::Create {
            name,
            browser: selector,
            mode,
            kind,
            hide_from_agents,
            json,
        } => {
            let browser = hosted_browser(home, layout)?;
            let binding = browser_profiles::resolve_binding_for_selector(&browser, &selector)?;
            let created = browser_profiles::create_profile(
                home,
                browser_profiles::ProfileCreateSpec {
                    display_name: name,
                    binding,
                    preferred_mode: mode_from_arg(mode),
                    kind: kind_from_arg(kind),
                    agent_accessible: !hide_from_agents,
                },
            )?;
            browser.shutdown().await;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&created)
                        .map_err(|error| ProfileError::Io(error.to_string()))?
                );
            } else {
                println!(
                    "Created environment {} [{}] ({} · {})",
                    created.display_name,
                    created.id,
                    created.kind.as_str(),
                    created.preferred_mode
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        BrowserProfileCommand::Show { selector, json } => {
            let browser = hosted_browser(home, layout)?;
            let document = browser_profiles::load_document(home)?;
            let id = browser_profiles::find_profile(&document, &selector)?
                .id
                .clone();
            let view = browser_profiles::view_profiles(
                home,
                ephemeral_root,
                legacy_unused,
                Some(&browser),
            )
            .await?;
            let profile = view
                .profiles
                .into_iter()
                .find(|profile| profile.id == id)
                .ok_or(ProfileError::NotFound)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&profile)
                        .map_err(|error| ProfileError::Io(error.to_string()))?
                );
            } else {
                println!("environment: {}", profile.display_name);
                println!("  id: {}", profile.id);
                println!("  kind: {}", profile.kind.as_str());
                println!(
                    "  browser: {}/{}",
                    profile
                        .browser
                        .product
                        .map(|product| product.as_str().to_string())
                        .unwrap_or_else(|| profile.browser.family.clone()),
                    profile.browser.channel
                );
                println!("  default mode: {}", profile.preferred_mode);
                println!("  agent accessible: {}", profile.agent_accessible);
                println!("  state: {}", profile.state);
                if let Some(owner) = &profile.owner {
                    println!("  owner: {owner}");
                }
                if let Some(reason) = &profile.reason {
                    println!("  reason: {reason}");
                }
                println!("  data present: {}", profile.data_present);
                if let Some(version) = &profile.last_browser_version {
                    println!("  last browser version: {version}");
                }
            }
            browser.shutdown().await;
            Ok(ExitCode::SUCCESS)
        }
        BrowserProfileCommand::Update {
            selector,
            name,
            mode,
            browser: browser_selector,
            agent_accessible,
            json,
        } => {
            let browser = match &browser_selector {
                Some(_) => Some(hosted_browser(home, layout)?),
                None => None,
            };
            let binding = match (&browser, &browser_selector) {
                (Some(browser), Some(selector)) => Some(
                    browser_profiles::resolve_binding_for_selector(browser, selector)?,
                ),
                _ => None,
            };
            let mode = mode.map(mode_from_arg);
            if name.is_none() && mode.is_none() && binding.is_none() && agent_accessible.is_none() {
                if let Some(browser) = browser {
                    browser.shutdown().await;
                }
                return Err(ProfileError::Rejected(
                    "no browser profile change was requested".into(),
                ));
            }
            let updated = browser_profiles::update_profile(
                home,
                &selector,
                browser_profiles::ProfileUpdate {
                    display_name: name,
                    preferred_mode: mode,
                    agent_accessible,
                    binding,
                },
            )?;
            if let Some(browser) = browser {
                browser.shutdown().await;
            }
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&updated)
                        .map_err(|error| ProfileError::Io(error.to_string()))?
                );
            } else {
                println!(
                    "Updated environment {} [{}] ({} · {} · agent_accessible={})",
                    updated.display_name,
                    updated.id,
                    updated.kind.as_str(),
                    updated.preferred_mode,
                    updated.agent_accessible
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        BrowserProfileCommand::SetDefault { selector } => {
            browser_profiles::set_default_environment(home, &selector)?;
            println!("Default browser environment set to {selector}");
            Ok(ExitCode::SUCCESS)
        }
        BrowserProfileCommand::SetEphemeralMode { mode } => {
            browser_profiles::set_ephemeral_mode(home, mode_from_arg(mode))?;
            println!("Temporary environment mode set to {}", mode_from_arg(mode));
            Ok(ExitCode::SUCCESS)
        }
        BrowserProfileCommand::Open {
            selector,
            headed,
            headless,
        } => {
            let document = browser_profiles::load_document(home)?;
            let profile = browser_profiles::find_profile(&document, &selector)?.clone();
            browser_profiles::prepare_profile_open(home, &profile)?;
            let browser = hosted_browser(home, layout)?;
            let mode = if headed {
                Some(BrowserMode::Headed)
            } else if headless {
                Some(BrowserMode::Headless)
            } else {
                None
            };
            let opened = browser
                .open_environment(&profile.id, mode, "cli", true)
                .await
                .map_err(map_browser_error)?;
            println!(
                "Opened environment {} [{}] in {} mode",
                profile.display_name, profile.id, opened.mode
            );
            if opened.mode == BrowserMode::Headed {
                println!("Close the browser window to finish; profile data is kept.");
                tokio::select! {
                    _ = browser.wait_environment_closed(&profile.id) => {}
                    _ = tokio::signal::ctrl_c() => {
                        let _ = browser.close_environment(&profile.id).await;
                    }
                }
                let _ = browser.close_environment(&profile.id).await;
                browser.shutdown().await;
                println!("Browser closed gracefully; environment data kept.");
            } else {
                let _ = browser
                    .close_environment(&profile.id)
                    .await
                    .map_err(map_browser_error)?;
                browser.shutdown().await;
                println!("Headless browser opened and closed cleanly; environment data kept.");
            }
            Ok(ExitCode::SUCCESS)
        }
        BrowserProfileCommand::Close { selector } => {
            let document = browser_profiles::load_document(home)?;
            let profile = browser_profiles::find_profile(&document, &selector)?.clone();
            let browser = hosted_browser(home, layout)?;
            let view = browser_profiles::view_profiles(
                home,
                ephemeral_root,
                legacy_unused,
                Some(&browser),
            )
            .await?;
            if let Some(profile_view) = view.profiles.iter().find(|item| item.id == profile.id)
                && matches!(profile_view.state.as_str(), "in_use" | "busy" | "starting")
            {
                browser.shutdown().await;
                return Err(ProfileError::Busy(format!(
                    "environment '{}' is still open in another process; close it from its owner or close the browser window",
                    profile.display_name
                )));
            }
            let _ = browser
                .close_environment(&profile.id)
                .await
                .map_err(map_browser_error)?;
            browser.shutdown().await;
            println!(
                "Environment {} has no browser open in this process",
                profile.display_name
            );
            Ok(ExitCode::SUCCESS)
        }
        BrowserProfileCommand::Remove { selector } => {
            let outcome = browser_profiles::remove_profile_config(home, &selector)?;
            println!(
                "Removed configuration {}; browser data preserved on disk",
                outcome.removed_id
            );
            if outcome.default_cleared {
                println!("Default environment reset to ephemeral");
            }
            Ok(ExitCode::SUCCESS)
        }
        BrowserProfileCommand::DeleteData { selector, confirm } => {
            let outcome = browser_profiles::delete_profile_data(home, &selector, confirm)?;
            println!(
                "Deleted browser data for {} ({} bytes freed); configuration retained",
                outcome.profile_id, outcome.freed_bytes
            );
            Ok(ExitCode::SUCCESS)
        }
        BrowserProfileCommand::EnableLegacy {
            project,
            name,
            browser: selector,
            mode,
            hide_from_agents,
        } => {
            let document = browser_profiles::load_document(home)?;
            let candidates: Vec<_> = browser_profiles::legacy_candidates(home, &document)
                .into_iter()
                .filter(|candidate| candidate.adopted_profile_id.is_none())
                .collect();
            let key = match project {
                Some(key) => {
                    if !candidates
                        .iter()
                        .any(|candidate| candidate.project_key == key)
                    {
                        return Err(ProfileError::Rejected(
                            "no matching enabled-pending legacy profile was detected".into(),
                        ));
                    }
                    key
                }
                None => match candidates.as_slice() {
                    [only] => only.project_key.clone(),
                    [] => {
                        return Err(ProfileError::NotFound);
                    }
                    _ => {
                        return Err(ProfileError::Rejected(
                            "multiple legacy profiles detected; choose one with --project".into(),
                        ));
                    }
                },
            };
            let browser = hosted_browser(home, layout)?;
            let binding = browser_profiles::resolve_binding_for_selector(&browser, &selector)?;
            let created = browser_profiles::enable_legacy_profile(
                home,
                &key,
                name.as_deref(),
                binding,
                mode_from_arg(mode),
                !hide_from_agents,
            )?;
            browser.shutdown().await;
            println!(
                "Enabled legacy data as environment {} [{}]; original files were not moved or copied",
                created.display_name, created.id
            );
            Ok(ExitCode::SUCCESS)
        }
    }
}

pub(crate) async fn run(
    layout: Layout,
    command: BrowserCommand,
) -> anyhow::Result<std::process::ExitCode> {
    let env = leveler_core::environment().clone();
    let home = leveler_core::LevelerHome::resolve(&env);
    if let BrowserCommand::Profiles { command } = command {
        return match profile_command(&home, &layout, command).await {
            Ok(code) => Ok(code),
            Err(error) => {
                eprintln!("{error}");
                Ok(profile_error_exit(&error))
            }
        };
    }
    let config_file = home.config_file();
    let configuration = browser_config::current_configuration(&config_file)
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    let browser = Browser::new_with_config(
        env.clone(),
        home.root()
            .join("cache")
            .join("browser-verification-profile"),
        configuration,
    );
    match command {
        BrowserCommand::List { json } | BrowserCommand::Rescan { json } => {
            // `view_for_browser` owns the single fresh discovery pass.
            let view = browser_config::view_for_browser(&config_file, &env, &browser)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&view)?);
            } else {
                print_human(&view);
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        BrowserCommand::Test { candidate, json } => {
            let cancel = tokio_util::sync::CancellationToken::new();
            let signal_token = cancel.clone();
            tokio::spawn(async move {
                if tokio::signal::ctrl_c().await.is_ok() {
                    signal_token.cancel();
                }
            });
            let result = browser
                .test_candidate(BrowserSelection::parse(&candidate), Some(cancel))
                .await;
            let success = matches!(
                result,
                VerificationResult::Verified(_) | VerificationResult::Partial(_)
            );
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                print_test_result(&candidate, &result);
            }
            Ok(if success {
                std::process::ExitCode::SUCCESS
            } else {
                std::process::ExitCode::from(1)
            })
        }
        BrowserCommand::Profiles { .. } => unreachable!("handled above"),
    }
}

fn print_human(view: &browser_config::BrowserSettingsView) {
    println!("leveler browser");
    println!(
        "  configured default: {}",
        match (&view.configured, &view.configured_label) {
            (Some(id), Some(label)) if id != label => format!("{label} ({id})"),
            (Some(id), _) => id.clone(),
            (None, _) => "auto".to_string(),
        }
    );
    println!(
        "  effective: {}",
        match (&view.effective, &view.effective_label) {
            (Some(id), Some(label)) if id != label => format!("{label} ({id})"),
            (Some(id), _) => id.clone(),
            (None, _) => "none available".to_string(),
        }
    );
    if view.discovered.is_empty() {
        println!("  no browser candidates discovered");
        return;
    }
    println!("  candidates:");
    for item in &view.discovered {
        let verification = match &item.verification.state[..] {
            "verified" => "VERIFIED",
            "partial" => "PARTIAL",
            "unsupported" => "UNSUPPORTED",
            "failed" => "FAILED",
            "verifying" => "VERIFYING",
            _ => "UNVERIFIED",
        };
        println!(
            "  - {} [{}] {} protocol={} verification={}{}{}",
            item.label,
            item.id,
            item.state,
            item.protocol_hint,
            verification,
            item.version
                .as_deref()
                .map(|v| format!(" version={v}"))
                .unwrap_or_default(),
            item.reason
                .as_deref()
                .map(|r| format!(" reason={r}"))
                .unwrap_or_default(),
        );
        if !item.auto_eligible
            && item.source != "manual"
            && let Some(reason) = &item.identity_reason
        {
            println!("      not auto-selected: {reason}");
        }
        if let Some(message) = &item.verification.message
            && matches!(item.verification.state.as_str(), "failed" | "unsupported")
        {
            println!(
                "      verification {}: {message}",
                item.verification.kind.as_deref().unwrap_or("failed")
            );
        }
        if let Some(protocol) = &item.verification.protocol {
            let unsupported: Vec<&str> = item
                .verification
                .capabilities
                .iter()
                .filter(|c| c.state == "unsupported")
                .map(|c| c.name.as_str())
                .collect();
            println!(
                "      verified protocol={protocol}{}{}",
                item.verification
                    .version
                    .as_deref()
                    .map(|v| format!(" version={v}"))
                    .unwrap_or_default(),
                if unsupported.is_empty() {
                    String::new()
                } else {
                    format!(" unsupported={}", unsupported.join(","))
                }
            );
        }
    }
}

fn print_test_result(candidate: &str, result: &VerificationResult) {
    match result {
        VerificationResult::Verified(fact) => {
            println!(
                "VERIFIED {} ({}) protocol={}{}",
                fact.candidate_id,
                candidate,
                fact.protocol,
                fact.version
                    .as_deref()
                    .map(|v| format!(" version={v}"))
                    .unwrap_or_default()
            );
            print_capabilities(&fact.capabilities);
        }
        VerificationResult::Partial(fact) => {
            println!(
                "PARTIAL {} ({}) protocol={}{}",
                fact.candidate_id,
                candidate,
                fact.protocol,
                fact.version
                    .as_deref()
                    .map(|v| format!(" version={v}"))
                    .unwrap_or_default()
            );
            print_capabilities(&fact.capabilities);
        }
        VerificationResult::Unsupported(failure) => {
            println!(
                "UNSUPPORTED {} [{}] {}",
                failure.candidate_id,
                failure.kind.as_str(),
                failure.message
            );
        }
        VerificationResult::Failed(failure) => {
            println!(
                "FAILED {} [{}] {}",
                failure.candidate_id,
                failure.kind.as_str(),
                failure.message
            );
        }
    }
}

fn print_capabilities(capabilities: &leveler_browser::BrowserCapabilities) {
    let supported: Vec<&str> = capabilities
        .facts
        .iter()
        .filter(|f| f.state == leveler_browser::CapabilityState::Supported)
        .map(|f| f.name.as_str())
        .collect();
    let unsupported: Vec<&str> = capabilities
        .facts
        .iter()
        .filter(|f| f.state == leveler_browser::CapabilityState::Unsupported)
        .map(|f| f.name.as_str())
        .collect();
    let unverified: Vec<&str> = capabilities
        .facts
        .iter()
        .filter(|f| f.state == leveler_browser::CapabilityState::Unverified)
        .map(|f| f.name.as_str())
        .collect();
    println!("  supported: {}", supported.join(", "));
    if !unsupported.is_empty() {
        println!("  unsupported: {}", unsupported.join(", "));
    }
    if !unverified.is_empty() {
        println!("  unverified: {}", unverified.join(", "));
    }
}

// Keep the VerificationState name referenced for docs/tests that inspect it.
#[allow(dead_code)]
fn _state_name(state: &VerificationState) -> &'static str {
    match state {
        VerificationState::Unverified { .. } => "unverified",
        VerificationState::Verifying => "verifying",
        VerificationState::Verified(_) => "verified",
        VerificationState::Partial(_) => "partial",
        VerificationState::Unsupported(_) => "unsupported",
        VerificationState::Failed(_) => "failed",
    }
}
