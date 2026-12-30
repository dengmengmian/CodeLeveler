//! Read-only informational subcommands: doctor, config show, models
//! list/show, and model probe.

use tokio_util::sync::CancellationToken;

use leveler_app::Application;
use leveler_model::ModelRuntime;
use leveler_project::Layout;
use leveler_provider::probe_basic;

use crate::common::parse_model_ref;
use crate::output::{Line, print_finding};
use leveler_client_protocol::{
    DiagnosticCategory, DiagnosticFinding, DiagnosticReport, DiagnosticSeverity, DiagnosticStatus,
    finding_id,
};

pub(crate) fn cmd_doctor(layout: Layout, json: bool) -> anyhow::Result<std::process::ExitCode> {
    // Load config leniently so doctor can report problems instead of aborting.
    let config = Application::load_config(&layout).unwrap_or_default();

    let mut findings = leveler_app::doctor::run(&config);
    if let Some(root) = layout.primary_workspace() {
        let home = leveler_core::LevelerHome::resolve(leveler_core::environment());
        let trust = leveler_definition_trust::DefinitionTrustView::load(home.root(), Some(root));
        findings.push(leveler_app::doctor::definitions_check(
            &leveler_definition_trust::DiscoveryRoots::resolve(
                leveler_core::environment(),
                Some(root.to_path_buf()),
            ),
            &trust,
        ));
    }
    // Terminal observations are real local facts; the CLI can collect them
    // without a runtime. The live runtime checks exist only in the TUI's
    // `/doctor`, and this finding says so instead of guessing.
    let terminal = leveler_tui::terminal_diagnostics::TerminalDiagnostics::detect();
    findings.push(DiagnosticFinding {
        id: finding_id::TERMINAL_CAPABILITY.into(),
        subject: None,
        category: DiagnosticCategory::Terminal,
        severity: DiagnosticSeverity::Info,
        status: DiagnosticStatus::Pass,
        evidence: terminal.describe().lines().map(str::to_string).collect(),
        action: None,
        checked_at: leveler_core::now().to_rfc3339(),
    });
    findings.push(DiagnosticFinding {
        id: finding_id::RUNTIME_CONNECTION.into(),
        subject: None,
        category: DiagnosticCategory::Runtime,
        severity: DiagnosticSeverity::Info,
        status: DiagnosticStatus::NotChecked,
        evidence: vec![
            "no live runtime was consulted; open the TUI and run /doctor for runtime checks".into(),
        ],
        action: None,
        checked_at: leveler_core::now().to_rfc3339(),
    });

    if json {
        let report = DiagnosticReport {
            generated_at: leveler_core::now().to_rfc3339(),
            findings: findings.clone(),
        };
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(exit_for(&findings));
    }

    println!("{}", Line::heading("leveler doctor"));
    println!(
        "  repo:    {}",
        layout
            .primary_workspace()
            .map(|p| leveler_core::path::display_path(p).into_owned())
            .unwrap_or_else(|| "No Workspace".to_string())
    );
    println!(
        "  config:  {}",
        leveler_core::path::display_path(&layout.config_dir)
    );
    println!();

    for finding in &findings {
        // The text view prints the full terminal observations once, in their
        // own section; only the JSON report needs the terminal finding.
        if finding.id == finding_id::TERMINAL_CAPABILITY {
            continue;
        }
        print_finding(finding);
    }
    println!();
    println!("{}", Line::heading("Terminal observations"));
    println!("{}", terminal.describe());

    // Crashes are otherwise invisible: the TUI tears the screen down and the
    // message scrolls away. Point at the records rather than reprinting them.
    let crashes = crate::crash::recent(3);
    if !crashes.is_empty() {
        println!();
        println!(
            "{}",
            Line::warn(&format!("{} recent crash record(s):", crashes.len()))
        );
        for path in &crashes {
            println!("    {}", leveler_core::path::display_path(path));
        }
        println!("  Local only — nothing was sent anywhere.");
    }
    println!();
    if leveler_app::doctor::has_failure(&findings) {
        println!("{}", Line::warn("Some checks failed. See details above."));
    } else {
        println!("{}", Line::ok("No failed checks."));
    }
    Ok(exit_for(&findings))
}

fn exit_for(findings: &[DiagnosticFinding]) -> std::process::ExitCode {
    if leveler_app::doctor::has_failure(findings) {
        std::process::ExitCode::FAILURE
    } else {
        std::process::ExitCode::SUCCESS
    }
}

pub(crate) fn cmd_config_show(layout: Layout) -> anyhow::Result<std::process::ExitCode> {
    let config = Application::load_config(&layout)?;
    // A confined command's LEVELER_HOME is an isolated scratch home, not the
    // operator's runtime home. Say so instead of presenting the empty sandbox
    // copy as the resolved host configuration.
    let sandbox_home = std::env::var_os("LEVELER_SANDBOX_HOME").is_some();
    if sandbox_home {
        println!(
            "{}",
            Line::warn(
                "Sandbox home: this CLI is running inside a confined command. Host runtime configuration is not visible."
            )
        );
    }
    println!("{}", Line::heading("Providers"));
    for p in &config.providers {
        println!(
            "  {} [{:?}]  {}  (key: ${})",
            p.id, p.protocol, p.base_url, p.api_key_env
        );
    }
    println!("\n{}", Line::heading("Models"));
    for m in &config.models {
        println!(
            "  {}/{}  -> model_id={}",
            m.profile.provider, m.profile.id, m.profile.model_id
        );
    }
    println!("\n{}", Line::heading("Web Search"));
    match &config.web_search {
        Some(search) => {
            println!("  provider: {}", search.provider.as_str());
            println!(
                "  base_url: {}",
                search.base_url.as_deref().unwrap_or("(provider default)")
            );
            if search.has_configured_api_key() {
                println!("  api_key: configured (value hidden)");
            } else {
                let key_state = if sandbox_home {
                    "not visible from the sandbox home"
                } else if std::env::var(&search.api_key_env)
                    .ok()
                    .is_some_and(|value| !value.trim().is_empty())
                {
                    "set"
                } else {
                    "not set"
                };
                println!("  api_key_env: ${} ({key_state})", search.api_key_env);
            }
        }
        None if sandbox_home => println!("  not visible from the sandbox home"),
        None => println!("  disabled — add [web.search] in ~/.leveler/config.toml"),
    }
    println!("\n{}", Line::heading("VCS"));
    println!(
        "  co-author trailer: {}",
        if config.vcs_co_author {
            "enabled"
        } else {
            "disabled"
        }
    );
    Ok(std::process::ExitCode::SUCCESS)
}

/// Print a semantic-token preview. No live TUI session.
pub(crate) fn cmd_theme_preview(id: Option<String>) -> anyhow::Result<std::process::ExitCode> {
    use std::io::IsTerminal;

    use leveler_tui::{Theme, ThemeId, preview_theme};

    let color = std::io::stdout().is_terminal();
    let ids = match id.as_deref() {
        None => vec![ThemeId::Dark, ThemeId::Light, ThemeId::HighContrast],
        Some(raw) => {
            let Some(parsed) = ThemeId::parse(raw) else {
                anyhow::bail!(
                    "unknown theme `{raw}`; expected auto | dark | light | high-contrast"
                );
            };
            vec![parsed]
        }
    };
    for (i, theme_id) in ids.iter().enumerate() {
        if i > 0 {
            println!();
        }
        print!("{}", preview_theme(&Theme::named(*theme_id), color));
    }
    Ok(std::process::ExitCode::SUCCESS)
}

pub(crate) fn cmd_models_list(layout: Layout) -> anyhow::Result<std::process::ExitCode> {
    let app = Application::assemble(layout)?;
    let mut refs = app.model_refs();
    refs.sort_by_key(|r| r.to_string());
    if refs.is_empty() {
        println!("{}", Line::warn("No models configured."));
        println!(
            "  Add providers/models in ~/.leveler/config.toml \
             (or $LEVELER_HOME/config.toml), then re-run `leveler doctor`."
        );
    } else {
        println!("{}", Line::heading("Models"));
        for r in refs {
            println!("  {r}");
        }
    }
    Ok(std::process::ExitCode::SUCCESS)
}

pub(crate) async fn cmd_models_show(
    layout: Layout,
    model: &str,
) -> anyhow::Result<std::process::ExitCode> {
    let app = Application::assemble(layout)?;
    let model_ref = parse_model_ref(model)?;
    let profile = app.registry().profile(&model_ref).await?;
    let snapshot = app.config_snapshot();
    let provenance = snapshot.loaded.provenance_for(&model_ref);
    println!("{}", Line::heading(&format!("{model_ref}")));
    println!("  provider:  {}", profile.provider);
    println!("  model_id:  {}", profile.model_id);
    println!("  protocol:  {:?}", profile.protocol);
    let effective = profile.effective_route_capabilities();
    println!("  streaming: {}", effective.streaming);
    let tools = match effective.tool_calling {
        leveler_model::ToolCallingCondition::Always => "true".to_string(),
        leveler_model::ToolCallingCondition::RequiresReasoningOff => {
            "conditional (requires reasoning off)".to_string()
        }
        leveler_model::ToolCallingCondition::Never => "false".to_string(),
    };
    println!("  tools:     {tools}");
    println!("  vision:    {}", effective.vision);
    match profile.limits.max_output_tokens {
        0 => println!("  output:    no model ceiling configured (0), runtime budget applies"),
        limit => println!("  output:    {limit} max tokens"),
    }
    if provenance.is_some_and(|p| p.is_safe_default("max_output_tokens")) {
        println!(
            "             SAFE_DEFAULT request budget. The route's output capacity is unknown."
        );
        println!(
            "             Set a verified max_output_tokens in [models.{:?}]",
            profile.id
        );
        println!("             or use canonical_model for a confirmed equivalent preset.");
    }
    let reliable_basis = match &profile.context_quality {
        Some(quality) => format!("measured at {}", quality.measured_at),
        None => "nominal quality bound, not measured".to_string(),
    };
    println!(
        "  context:   {} (reliable {} — {}) [source: {}]",
        profile.limits.context_window,
        profile.limits.reliable_context,
        reliable_basis,
        profile.limits.limits_source.label()
    );
    if let Some(max_input) = profile.limits.max_input_tokens {
        let source = provenance
            .map(|provenance| provenance.source("max_input_tokens").label())
            .unwrap_or("unknown");
        println!("  max input: {max_input} [source: {source}]");
    }
    if let Some(provenance) = provenance {
        println!();
        println!("{}", Line::heading("Capabilities"));
        println!("  field                runtime  state       source");
        for (field, effective) in [
            ("streaming", profile.capabilities.streaming),
            ("tool_calling", profile.capabilities.tool_calling),
            (
                "parallel_tool_calls",
                profile.capabilities.parallel_tool_calls,
            ),
            ("structured_output", profile.capabilities.structured_output),
            ("vision", profile.capabilities.vision),
            ("reasoning", profile.capabilities.reasoning),
        ] {
            let state = provenance.capability_state(field, effective);
            let policy = if state == leveler_app::CapabilityState::Unknown {
                format!("{effective} (safe-default policy)")
            } else {
                effective.to_string()
            };
            println!(
                "  {field:<20} {policy:<24} {:<11} {}",
                state.label(),
                provenance.source(field).label()
            );
        }
        if profile.capabilities.reasoning {
            println!(
                "  reasoning_style      {:?}  source {}",
                profile.reasoning.style,
                provenance.source("reasoning_style").label()
            );
        }
        if let Some(types) = &provenance.thinking_types {
            println!("  discovered thinking types: {}", types.join(", "));
        }
        if let Some(disable) = provenance.reasoning_disable_supported {
            println!("  discovered thinking disable supported: {disable}");
        }
        if profile.limits.max_input_tokens.is_none()
            && let Some(max_input) = provenance.max_input_tokens
        {
            println!(
                "  max_input_tokens:    {max_input}  source {}",
                provenance.source("max_input_tokens").label()
            );
        }
        if !provenance.protocol_capabilities.is_empty() {
            for (protocol, fields) in &provenance.protocol_capabilities {
                let rendered = fields
                    .iter()
                    .map(|(key, value)| format!("{key}={value}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                println!("  protocol capability [{protocol}]: {rendered}");
            }
        }
        for conflict in &provenance.conflicts {
            println!("  override note: {conflict}");
        }
    }
    println!();
    println!("{}", Line::heading("Reasoning"));
    if !profile.capabilities.reasoning {
        println!("  capable:    false");
    } else {
        let resolved = leveler_model::resolve_reasoning_effort(None, &profile.reasoning);
        let supported = if profile.reasoning.supported_efforts.is_empty() {
            "(none)".to_string()
        } else {
            profile
                .reasoning
                .supported_efforts
                .iter()
                .map(|e| e.as_wire())
                .collect::<Vec<_>>()
                .join(", ")
        };
        println!("  capable:    true");
        println!("  style:      {:?}", profile.reasoning.style);
        println!("  supported:  {supported}");
        println!(
            "  default:    {}",
            profile
                .reasoning
                .default_effort
                .map(|e| e.as_wire().to_string())
                .unwrap_or_else(|| "n/a".into())
        );
        println!(
            "  provider default: {}",
            profile
                .reasoning
                .provider_default_effort
                .map(|e| {
                    if matches!(e, leveler_model::ProviderDefaultEffort::None) {
                        "none (thinking off)".to_string()
                    } else {
                        e.as_wire().to_string()
                    }
                })
                .unwrap_or_else(|| "not documented".into())
        );
        println!(
            "  thinking off: {}",
            effective
                .thinking_off
                .map(|mode| mode.as_wire().to_string())
                .unwrap_or_else(|| {
                    if profile.reasoning.forced {
                        "not supported (always on)".to_string()
                    } else {
                        "not supported".to_string()
                    }
                })
        );
        println!(
            "  harness default: {}  (when the caller requests the model default)",
            resolved
                .effective
                .map(|e| e.as_wire().to_string())
                .unwrap_or_else(|| "n/a".into())
        );
        if let Some(state) = leveler_app::ui_thinking_state(Some(&profile), None) {
            println!(
                "  user seat:  {}  (configured {}, /thinking overrides for this session)",
                state.effective, state.configured
            );
        }
    }
    // Curated catalog evidence behind a built-in preset (official source,
    // verification date, lifecycle and what remains unverified). Prefer the
    // preset recorded by the resolver so a user table alias still finds the
    // embedded evidence.
    let evidence_cfg = provenance
        .and_then(|provenance| provenance.preset.as_deref())
        .and_then(leveler_model_catalog::builtin_model_by_id)
        .or_else(|| leveler_model_catalog::builtin_model_by_id(&profile.id))
        .or_else(|| leveler_model_catalog::builtin_model_by_id(&profile.model_id));
    if let Some(cfg) = evidence_cfg
        && let Some(evidence) = &cfg.evidence
    {
        println!();
        println!("{}", Line::heading("Catalog evidence"));
        println!(
            "  verified:   {}",
            evidence.verified_at.as_deref().unwrap_or("unknown")
        );
        let lifecycle = evidence.lifecycle.as_deref().unwrap_or("unknown");
        if evidence.is_unrecommendable() {
            println!(
                "{}",
                Line::warn(&format!(
                    "  lifecycle:  {lifecycle} — provider no longer recommends this model for new users{}",
                    evidence
                        .retires_at
                        .as_deref()
                        .map(|at| format!(" (retires_at {at})"))
                        .unwrap_or_default()
                ))
            );
        } else {
            println!("  lifecycle:  {lifecycle}");
        }
        if let Some(version) = &evidence.model_version {
            println!("  version:    {version}");
        }
        for source in &evidence.sources {
            println!("  source:     {source}");
        }
        if !evidence.declared.is_empty() {
            println!("  declared:   {}", evidence.declared.join("; "));
        }
        if !evidence.measured.is_empty() {
            println!("  measured:   {}", evidence.measured.join("; "));
        }
        if !evidence.unverified.is_empty() {
            println!("  unverified: {}", evidence.unverified.join("; "));
        }
    }
    // Per-field provenance: explains which layer supplied each resolved fact
    // without making the user re-read config.toml.
    if let Some(provenance) = provenance {
        println!();
        println!("{}", Line::heading("Sources"));
        if let Some(preset) = &provenance.preset {
            println!("  preset:     {preset}");
        }
        for (field, source) in &provenance.fields {
            println!("  {field:<32} {}", source.label());
        }
        if let Some(at) = provenance.discovered_at {
            println!(
                "  discovery:  {} (fetched_at {at})",
                provenance
                    .discovery_source
                    .as_deref()
                    .unwrap_or("(unknown endpoint)")
            );
        }
        if !provenance.unknown.is_empty() {
            println!("  unknown:    {}", provenance.unknown.join(", "));
        }
    }
    Ok(std::process::ExitCode::SUCCESS)
}

/// Refresh cached model capabilities from the configured endpoint's `/models`
/// listing. Failure is reported per provider and never prevents other
/// providers (or existing models) from working.
pub(crate) async fn cmd_models_refresh(
    layout: Layout,
    model: Option<&str>,
) -> anyhow::Result<std::process::ExitCode> {
    let loaded = Application::load_config(&layout)?;
    let cache_file = leveler_provider::cache_path(layout.home().root());
    let targets: Vec<&leveler_provider::ProviderConfig> = match model {
        Some(reference) => {
            let model_ref = parse_model_ref(reference)?;
            loaded
                .providers
                .iter()
                .filter(|provider| provider.id == model_ref.provider)
                .collect()
        }
        None => loaded.providers.iter().collect(),
    };
    if targets.is_empty() {
        println!("{}", Line::warn("No matching provider is configured."));
        return Ok(std::process::ExitCode::from(1));
    }
    println!("{}", Line::heading("Refreshing model capabilities"));
    let mut failed = false;
    for provider in targets {
        let key = match leveler_provider::resolve_api_key(provider) {
            Ok(key) => key,
            Err(error) => {
                println!("  {}: {error}", provider.id);
                failed = true;
                continue;
            }
        };
        match leveler_provider::refresh_provider_capabilities(
            provider,
            key.as_deref(),
            &cache_file,
            true,
        )
        .await
        {
            Ok(leveler_provider::RefreshOutcome::Refreshed { models }) => {
                println!(
                    "  {}: refreshed ({models} model(s) with capability metadata)",
                    provider.id
                );
            }
            Ok(leveler_provider::RefreshOutcome::Deduped) => {
                println!("  {}: already refreshed moments ago", provider.id);
            }
            Ok(leveler_provider::RefreshOutcome::BackedOff {
                retry_after_seconds,
            }) => {
                println!(
                    "  {}: recent failure — retry in {retry_after_seconds}s",
                    provider.id
                );
            }
            Err(error) => {
                println!("  {}: could not refresh — {error}", provider.id);
                failed = true;
            }
        }
    }
    println!("  cache: {}", cache_file.display());
    Ok(if failed {
        std::process::ExitCode::from(1)
    } else {
        std::process::ExitCode::SUCCESS
    })
}

/// Preview or apply the explicit migration of model facts copied by older
/// login versions. Never modifies the config without `--apply`.
pub(crate) fn cmd_config_migrate(
    layout: Layout,
    apply: bool,
    restore: Option<std::path::PathBuf>,
) -> anyhow::Result<std::process::ExitCode> {
    let path = layout.home().config_file();
    if let Some(backup) = restore {
        match leveler_app::config_migration::restore_at(&path, &backup) {
            Ok(()) => {
                println!(
                    "{}",
                    Line::ok(&format!(
                        "Restored {} from {}",
                        path.display(),
                        backup.display()
                    ))
                );
                return Ok(std::process::ExitCode::SUCCESS);
            }
            Err(error) => {
                println!("{}", Line::warn(&error));
                return Ok(std::process::ExitCode::from(1));
            }
        }
    }
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            println!(
                "{}",
                Line::warn(&format!("No config at {}", path.display()))
            );
            return Ok(std::process::ExitCode::from(1));
        }
        Err(error) => {
            println!(
                "{}",
                Line::warn(&format!("Cannot read {}: {error}", path.display()))
            );
            return Ok(std::process::ExitCode::from(1));
        }
    };
    let plan = match leveler_app::config_migration::plan_for_layout(&layout, &text) {
        Ok(plan) => plan,
        Err(error) => {
            println!("{}", Line::warn(&error));
            return Ok(std::process::ExitCode::from(1));
        }
    };
    println!("{}", Line::heading("Config migration preview"));
    println!("  {}", path.display());
    if plan.models.is_empty() {
        println!("  No model entry matches an embedded preset.");
    }
    let escape = |value: &str| value.replace('|', "\\|").replace('\n', " ");
    for model in &plan.models {
        if model.fields.is_empty() {
            continue;
        }
        println!("\n  [models.{}] (preset {})", model.model_id, model.preset);
        println!("  | 字段 | 原始配置值 | 当前生效值 | 移除后生效值 | 来源变化 | 判定 |");
        println!("  | --- | --- | --- | --- | --- | --- |");
        for field in &model.fields {
            println!(
                "  | {} | {} | {} | {} | {} | {} |",
                escape(&field.field),
                escape(&field.original),
                escape(&field.current_effective),
                escape(&field.after_effective),
                escape(&field.source_change()),
                field.origin.label()
            );
        }
        if !model.kept_other.is_empty() {
            println!("  kept unchanged: {}", model.kept_other.join(", "));
        }
    }
    if !plan.has_changes() {
        println!("\n  Nothing to migrate.");
        return Ok(std::process::ExitCode::SUCCESS);
    }
    println!(
        "\n  {} field(s) removable ({} confirmed generated, {} candidates with unproven origin).",
        plan.removable_count(),
        plan.confirmed_count(),
        plan.candidate_count()
    );
    println!(
        "  Candidate fields have no generation marker; removing them requires this explicit --apply."
    );
    if !apply {
        println!("  Preview only — re-run with `--apply` to migrate (a backup is written first).");
        return Ok(std::process::ExitCode::SUCCESS);
    }
    match leveler_app::config_migration::apply_at_with_layout(&path, &layout) {
        Ok(applied) => {
            println!(
                "{}",
                Line::ok(&format!(
                    "Removed {} field(s) so the preset/discovery/safe default is inherited again",
                    applied.removed_fields
                ))
            );
            if let Some(backup) = applied.backup {
                println!("  backup: {}", backup.display());
                println!(
                    "  restore with: leveler config migrate --restore {}",
                    backup.display()
                );
            }
            Ok(std::process::ExitCode::SUCCESS)
        }
        Err(error) => {
            println!("{}", Line::warn(&error));
            Ok(std::process::ExitCode::from(1))
        }
    }
}

pub(crate) async fn cmd_model_probe(
    layout: Layout,
    model: &str,
) -> anyhow::Result<std::process::ExitCode> {
    let app = Application::assemble(layout)?;
    let model_ref = parse_model_ref(model)?;

    println!("{}", Line::heading(&format!("Probing {model_ref}")));
    let cancellation = CancellationToken::new();
    let report = probe_basic(app.registry().as_ref(), &model_ref, cancellation).await;
    // A probe can be billed: record each exchange in the unified ledger as an
    // ownerless `provider_probe` row instead of leaving it invisible.
    match app.open_database().await {
        Ok(db) => {
            let profile = app.registry().profile(&model_ref).await.ok();
            if let Err(error) = leveler_app::observability::record_provider_probe_attempts(
                &db,
                &model_ref,
                profile.as_ref(),
                leveler_storage::ModelCallKind::ProviderProbe,
                &report.attempts,
            )
            .await
            {
                eprintln!("warning: probe usage was not recorded in the ledger: {error}");
            }
        }
        Err(error) => {
            eprintln!("warning: probe usage ledger database unavailable: {error}");
        }
    }

    print_bool("text response", report.text_ok);
    print_bool("streaming", report.stream_ok);
    if !report.streamed_text.trim().is_empty() {
        println!(
            "  streamed text: {:?}",
            truncate(report.streamed_text.trim(), 80)
        );
    }
    if !report.streamed_reasoning.trim().is_empty() {
        println!(
            "  reasoning:     {:?}",
            truncate(report.streamed_reasoning.trim(), 80)
        );
    }
    if let Some(reason) = report.finish_reason {
        println!("  finish reason: {reason:?}");
    }
    if report.usage.total() > 0 {
        println!(
            "  usage: {} in / {} out",
            report.usage.input_tokens, report.usage.output_tokens
        );
        // The provider's reasoning breakdown, when it reported one. Showing it
        // here is what makes "the wire said X" checkable without a database.
        if let Some(reasoning) = report.usage.reasoning_tokens {
            let visible = report
                .usage
                .visible_output_tokens()
                .map(|visible| visible.to_string())
                .unwrap_or_else(|| "n/a".to_string());
            println!("         reasoning: {reasoning} (visible out: {visible})");
        }
    }
    if let Some(err) = &report.error {
        println!("{}", Line::fail(&format!("error: {err}")));
    }

    if report.healthy() {
        println!("\n{}", Line::ok("Model is reachable and behaving."));
        Ok(std::process::ExitCode::SUCCESS)
    } else {
        println!("\n{}", Line::warn("Probe did not fully succeed."));
        Ok(std::process::ExitCode::FAILURE)
    }
}

fn print_bool(label: &str, value: bool) {
    if value {
        println!("  {} {label}", console::style("✓").green());
    } else {
        println!("  {} {label}", console::style("✗").red());
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let truncated: String = s.chars().take(max).collect();
        format!("{truncated}…")
    }
}
