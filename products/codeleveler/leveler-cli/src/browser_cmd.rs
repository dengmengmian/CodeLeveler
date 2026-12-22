//! `leveler browser`: candidate diagnostics and on-demand verification.
//!
//! Reuses the same Browser capability/discovery/verification path as the
//! agent tools and Desktop settings. `list`/`rescan` are read-only and never
//! start a browser; `test` launches one isolated candidate with a temporary
//! profile, verifies its protocol/capabilities, then reaps it and removes the
//! profile.

use leveler_app::browser_config;
use leveler_browser::{Browser, BrowserSelection, VerificationResult, VerificationState};
use leveler_project::Layout;

use crate::cli::BrowserCommand;

pub(crate) async fn run(
    layout: Layout,
    command: BrowserCommand,
) -> anyhow::Result<std::process::ExitCode> {
    let _ = layout;
    let env = leveler_core::environment().clone();
    let home = leveler_core::LevelerHome::resolve(&env);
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
            browser.refresh_discovery();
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
