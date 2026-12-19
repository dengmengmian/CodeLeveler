//! `leveler init` — create `~/.leveler/config.toml` interactively.
//!
//! Deliberately explicit: startup never writes config on its own (a silent
//! `$HOME` write from an agent CLI is exactly what security-conscious users
//! audit for). Data directories are created on demand; configuration is
//! created only here, with the user answering the questions.

use std::io::{IsTerminal, Write};

use anyhow::Context;

use crate::output::Line;

/// Defaults offered at each prompt (empty answer accepts them).
const DEFAULT_PROVIDER: &str = "deepseek";
const DEFAULT_BASE_URL: &str = "https://api.deepseek.com";
const DEFAULT_MODEL: &str = "deepseek-flash";
const DEFAULT_CONTEXT_WINDOW: u64 = 1_048_576;

pub(crate) fn cmd_init() -> anyhow::Result<std::process::ExitCode> {
    let path = leveler_app::GlobalConfig::path()
        .context("cannot resolve a home directory for the global config")?;

    if path.exists() {
        println!(
            "{}",
            Line::warn(&format!("Global config already exists: {}", path.display()))
        );
        println!("  Edit it directly, or inspect it with: leveler config show");
        println!("  (init never overwrites an existing config.)");
        return Ok(std::process::ExitCode::from(1));
    }

    // Non-interactive: print the default template to stdout and touch nothing,
    // so `leveler init > somewhere` and scripted setups stay predictable.
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        print!(
            "{}",
            render_config(
                DEFAULT_PROVIDER,
                DEFAULT_BASE_URL,
                &default_key_env(DEFAULT_PROVIDER),
                DEFAULT_MODEL,
                DEFAULT_CONTEXT_WINDOW,
            )?
        );
        eprintln!("# non-interactive: template printed, nothing written.");
        eprintln!("# save it to: {}", path.display());
        return Ok(std::process::ExitCode::SUCCESS);
    }

    println!("{}", Line::heading("leveler init"));
    println!("  Creates {} (empty answer = default)\n", path.display());

    let provider = prompt("provider id", DEFAULT_PROVIDER)?;
    let base_url = prompt("base URL", DEFAULT_BASE_URL)?;
    let key_env = prompt("API key env var", &default_key_env(&provider))?;
    let model = prompt("model id", DEFAULT_MODEL)?;
    let window_raw = prompt(
        "context window (tokens)",
        &DEFAULT_CONTEXT_WINDOW.to_string(),
    )?;
    let context_window: u64 = window_raw
        .replace('_', "")
        .parse()
        .with_context(|| format!("context window must be a number, got `{window_raw}`"))?;

    let text = render_config(&provider, &base_url, &key_env, &model, context_window)?;

    // The starter document is created under the shared config lock and never
    // replaces a configuration another process already wrote.
    leveler_app::config_edit::create_new(&path, &text)
        .with_context(|| format!("write {}", path.display()))?;

    println!();
    println!("{}", Line::ok(&format!("Wrote {}", path.display())));
    println!("\nNext steps:");
    println!("  export {key_env}=…        # your API key");
    println!("  leveler doctor            # verify the setup");
    println!("  leveler run \"…\"           # or `leveler tui`");
    Ok(std::process::ExitCode::SUCCESS)
}

fn render_config(
    provider: &str,
    base_url: &str,
    key_env: &str,
    model: &str,
    context_window: u64,
) -> anyhow::Result<String> {
    // Normal configuration writes only user-specific facts: the default model,
    // the provider endpoint/credential reference when it differs from the
    // embedded preset, and an explicit context window only when the user chose
    // one different from the preset (or the model has no preset). Inherited
    // facts are never copied into the file.
    let preset = leveler_model_catalog::builtin_provider(provider);
    let write_base_url = preset.is_none_or(|preset| preset.config.base_url != base_url);
    let write_key_env = !key_env.trim().is_empty()
        && preset.is_none_or(|preset| preset.config.api_key_env != key_env);

    let mut doc = toml_edit::DocumentMut::new();
    doc["default_model"] = toml_edit::value(format!("{provider}/{model}"));
    if write_base_url || write_key_env {
        let mut provider_table = toml_edit::Table::new();
        if write_base_url {
            provider_table["base_url"] = toml_edit::value(base_url);
        }
        if write_key_env {
            provider_table["api_key_env"] = toml_edit::value(key_env);
        }
        let mut providers = toml_edit::Table::new();
        providers.set_implicit(true);
        providers[provider] = toml_edit::Item::Table(provider_table);
        doc["providers"] = toml_edit::Item::Table(providers);
    }
    let builtin_model = leveler_model_catalog::builtin_model_by_id(model);
    match builtin_model {
        Some(cfg) if u64::from(cfg.profile.limits.context_window) == context_window => {}
        Some(_) => {
            let mut table = toml_edit::Table::new();
            table["context_window"] = toml_edit::value(context_window as i64);
            let mut models = toml_edit::Table::new();
            models.set_implicit(true);
            models[model] = toml_edit::Item::Table(table);
            doc["models"] = toml_edit::Item::Table(models);
        }
        None => {
            let mut table = toml_edit::Table::new();
            table["provider"] = toml_edit::value(provider);
            table["context_window"] = toml_edit::value(context_window as i64);
            let mut models = toml_edit::Table::new();
            models.set_implicit(true);
            models[model] = toml_edit::Item::Table(table);
            doc["models"] = toml_edit::Item::Table(models);
        }
    }
    Ok(format!(
        "# CodeLeveler global config — created by `leveler init`.\n\
         # Reference: https://github.com/dengmengmian/CodeLeveler#configuration\n\
         {doc}"
    ))
}

/// `PROVIDER_API_KEY`, uppercased, non-alphanumerics folded to `_`.
fn default_key_env(provider: &str) -> String {
    let mut base: String = provider
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    if base.is_empty() {
        base.push_str("PROVIDER");
    }
    format!("{base}_API_KEY")
}

fn prompt(label: &str, default: &str) -> anyhow::Result<String> {
    print!("  {label} [{default}]: ");
    std::io::stdout().flush().ok();
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .context("read answer")?;
    let answer = line.trim();
    Ok(if answer.is_empty() {
        default.to_string()
    } else {
        answer.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_BASE_URL, DEFAULT_CONTEXT_WINDOW, DEFAULT_MODEL, default_key_env, render_config,
    };
    use toml_edit::DocumentMut;

    #[test]
    fn key_env_is_derived_from_the_provider_id() {
        assert_eq!(default_key_env("deepseek"), "DEEPSEEK_API_KEY");
        assert_eq!(default_key_env("my-provider"), "MY_PROVIDER_API_KEY");
        assert_eq!(default_key_env(""), "PROVIDER_API_KEY");
    }

    #[test]
    fn default_deepseek_template_is_minimal_and_resolves_the_complete_flash_profile() {
        let text = render_config(
            "deepseek",
            DEFAULT_BASE_URL,
            "DEEPSEEK_API_KEY",
            DEFAULT_MODEL,
            DEFAULT_CONTEXT_WINDOW,
        )
        .unwrap();
        let doc: DocumentMut = text.parse().unwrap();
        assert_eq!(
            doc["default_model"].as_str(),
            Some("deepseek/deepseek-flash")
        );
        assert!(doc.get("models").is_none(), "no model facts copied: {text}");
        assert!(
            doc.get("providers").is_none(),
            "official endpoint/key env are inherited: {text}"
        );
        // The minimal file still resolves the complete preset profile.
        let bundle = leveler_app::GlobalConfig::from_toml_str(&text)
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
        assert_eq!(profile.limits.max_output_tokens, 393_216);
        assert!(profile.capabilities.reasoning);
        assert!(profile.capabilities.vision);
        assert!(profile.capabilities.parallel_tool_calls);
        assert!(profile.compatibility.supports_temperature);
        assert_eq!(profile.limits.max_parallel_tool_calls, 0);
    }

    #[test]
    fn explicit_nondefault_context_window_is_written_alone() {
        let text = render_config(
            "deepseek",
            DEFAULT_BASE_URL,
            "DEEPSEEK_API_KEY",
            DEFAULT_MODEL,
            262_144,
        )
        .unwrap();
        let doc: DocumentMut = text.parse().unwrap();
        let model = &doc["models"]["deepseek-flash"];
        assert_eq!(model["context_window"].as_integer(), Some(262_144));
        assert!(
            model.get("provider").is_none(),
            "provider inferred from default_model"
        );
        for copied in [
            "model_id",
            "vision",
            "reasoning",
            "reasoning_style",
            "max_output_tokens",
        ] {
            assert!(model.get(copied).is_none(), "{copied} must stay inherited");
        }
    }
}
