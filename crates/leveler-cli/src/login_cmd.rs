//! `leveler login` / `leveler logout` — put an API key into the global config.
//!
//! Before this, a working install still required knowing what an environment
//! variable is and re-exporting it in every shell. `init` only ever asked for
//! the *name* of that variable. This asks for the key itself and stores it, so
//! a fresh terminal just works.
//!
//! The key goes into `~/.leveler/config.toml` as plaintext `api_key` — the
//! format already supports it, and `leveler config show` prints only
//! `api_key_env`, never the key. The file is tightened to `0600` on write:
//! once it holds a secret, its old world-readable default is wrong.

use std::io::{IsTerminal, Write};

use anyhow::Context;
use toml_edit::{DocumentMut, value};

use crate::output::Line;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FirstRunAction {
    Continue,
    Guide,
    RefuseNonInteractive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterFirstRun {
    ReturnToShell,
    StartTui,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FirstRunLanguage {
    En,
    Zh,
}

impl FirstRunLanguage {
    fn pick(self, en: &'static str, zh: &'static str) -> &'static str {
        match self {
            Self::En => en,
            Self::Zh => zh,
        }
    }

    fn code(self) -> &'static str {
        self.pick("en", "zh")
    }
}

fn parse_first_run_language(answer: &str) -> Option<FirstRunLanguage> {
    match answer.trim().to_ascii_lowercase().as_str() {
        "" | "1" | "en" | "english" => Some(FirstRunLanguage::En),
        "2" | "zh" | "chinese" | "中文" => Some(FirstRunLanguage::Zh),
        _ => None,
    }
}

fn first_run_action(config_exists: bool, interactive: bool) -> FirstRunAction {
    if config_exists {
        FirstRunAction::Continue
    } else if interactive {
        FirstRunAction::Guide
    } else {
        FirstRunAction::RefuseNonInteractive
    }
}

fn choose_first_run_language() -> anyhow::Result<FirstRunLanguage> {
    println!("Choose your language:");
    println!("    1) English");
    println!("    2) 中文");
    loop {
        let answer = prompt_line("language [1]")?.unwrap_or_default();
        if let Some(language) = parse_first_run_language(&answer) {
            return Ok(language);
        }
        println!("  Please choose 1 for English or 2 for Chinese.");
    }
}

/// Reuse `leveler login`'s first-run flow before opening the TUI.
///
/// `None` means the caller can continue into the TUI. `Some(code)` means setup
/// was cancelled or cannot run safely and the caller should return that code.
pub(crate) async fn ensure_first_run_config_for_tui()
-> anyhow::Result<Option<std::process::ExitCode>> {
    let path = leveler_app::GlobalConfig::path()
        .context("cannot resolve a home directory for the global config")?;
    let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    match first_run_action(path.exists(), interactive) {
        FirstRunAction::Continue => Ok(None),
        FirstRunAction::RefuseNonInteractive => {
            eprintln!("No CodeLeveler config found / 未找到 CodeLeveler 配置。");
            eprintln!("  Run `leveler login` in a terminal to configure a provider and model.");
            eprintln!("  请在终端运行 `leveler login` 配置供应商和模型。");
            Ok(Some(std::process::ExitCode::FAILURE))
        }
        FirstRunAction::Guide => {
            let code = first_run_setup(&path, None, AfterFirstRun::StartTui).await?;
            if code != std::process::ExitCode::SUCCESS {
                Ok(Some(code))
            } else {
                Ok(None)
            }
        }
    }
}

/// Insert or replace `providers.<id>.api_key` in a config document.
///
/// Returns the rewritten TOML. Everything else — comments, ordering, other
/// providers, model tables — is preserved, because this edits a file people
/// hand-maintain.
pub(crate) fn upsert_api_key(
    config: &str,
    provider_id: &str,
    api_key: &str,
) -> anyhow::Result<String> {
    set_provider_field(config, provider_id, "api_key", api_key.trim())
}

/// Set one field on `providers.<id>`, preserving the rest of the document.
///
/// The edit itself belongs to the host-side provider configuration service so
/// the CLI and the desktop editor write the same file with the same rules.
pub(crate) fn set_provider_field(
    config: &str,
    provider_id: &str,
    field: &str,
    field_value: &str,
) -> anyhow::Result<String> {
    Ok(leveler_app::provider_config::set_provider_field_text(
        config,
        provider_id,
        field,
        field_value,
    )?)
}

/// A key edit shares the config lock with MCP, the Desktop provider editor
/// and the Desktop search editor. The candidate is parsed before it replaces
/// the file, so a login can never install an invalid document.
fn update_config_at<T>(
    path: &std::path::Path,
    mutate: impl FnMut(&str) -> Result<(T, String), leveler_app::provider_config::ProviderConfigError>,
) -> anyhow::Result<T> {
    Ok(leveler_app::provider_config::update_at(
        path,
        mutate,
        |candidate| {
            leveler_app::GlobalConfig::from_toml_str(candidate)
                .map(|_| ())
                .map_err(|error| {
                    leveler_app::provider_config::ProviderConfigError::Rejected(error.to_string())
                })
        },
    )?)
}

fn set_config_language(config: &str, language: FirstRunLanguage) -> anyhow::Result<String> {
    let mut doc: DocumentMut = config.parse().context("global config is not valid TOML")?;
    doc["lang"] = value(language.code());
    if let Some(mut key) = doc.as_table_mut().key_mut("lang") {
        key.leaf_decor_mut().set_prefix(
            "# 界面语言；环境变量 LEVELER_LANG 的优先级更高。\n# UI language; LEVELER_LANG takes precedence.\n",
        );
    }
    Ok(doc.to_string())
}

/// The wire-protocol name the global config parser expects.
///
/// `render_init_config` omits `protocol`, and the parser silently defaults a
/// missing value to `openai_chat` — so a preset on any other protocol has to
/// write it explicitly or it produces a config that talks the wrong wire format.
pub(crate) fn protocol_key(protocol: leveler_model::ProtocolKind) -> &'static str {
    use leveler_model::ProtocolKind;
    match protocol {
        ProtocolKind::OpenAiChat => "openai_chat",
        ProtocolKind::OpenAiResponses => "openai_responses",
        ProtocolKind::AnthropicMessages => "anthropic_messages",
        ProtocolKind::GeminiGenerateContent => "gemini_generate_content",
    }
}

/// Remove `providers.<id>.api_key`. Returns `None` when there was nothing to
/// remove, so the caller can say so instead of claiming a logout happened.
pub(crate) fn remove_api_key(config: &str, provider_id: &str) -> anyhow::Result<Option<String>> {
    Ok(leveler_app::provider_config::remove_provider_key_text(
        config,
        provider_id,
    )?)
}

pub(crate) async fn cmd_login(provider: Option<String>) -> anyhow::Result<std::process::ExitCode> {
    let path = leveler_app::GlobalConfig::path()
        .context("cannot resolve a home directory for the global config")?;
    // No config yet: this is someone's first run. Build one from a preset
    // rather than sending them to `init` to answer questions (base URL,
    // protocol, context window) that nobody can answer before using the tool.
    let existing = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(_) => {
            return first_run_setup(&path, provider.as_deref(), AfterFirstRun::ReturnToShell).await;
        }
    };

    let configured = configured_providers(&existing);
    let provider_id = match provider {
        Some(id) => id,
        None => match configured.as_slice() {
            [] => {
                println!("{}", Line::warn("No providers configured."));
                println!("  Add one with `leveler init`, or edit {}", path.display());
                return Ok(std::process::ExitCode::from(1));
            }
            [only] => only.clone(),
            many => {
                println!("Configured providers: {}", many.join(", "));
                prompt_line(&format!("provider [{}]", many[0]))?
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| many[0].clone())
            }
        },
    };
    if !configured.iter().any(|p| p == &provider_id) {
        println!(
            "{}",
            Line::warn(&format!("Provider `{provider_id}` is not in the config."))
        );
        println!("  Known: {}", configured.join(", "));
        return Ok(std::process::ExitCode::from(1));
    }

    let key = read_secret(&format!("API key for {provider_id}"))?;
    if key.trim().is_empty() {
        println!("{}", Line::warn("Empty key — nothing written."));
        return Ok(std::process::ExitCode::from(1));
    }

    update_config_at(&path, |current| {
        let next = upsert_api_key(current, &provider_id, &key).map_err(|error| {
            leveler_app::provider_config::ProviderConfigError::Rejected(error.to_string())
        })?;
        Ok(((), next))
    })
    .with_context(|| format!("write {}", path.display()))?;

    println!("{}", Line::ok(&format!("Saved key for {provider_id}")));
    println!("  {} (owner-only)", path.display());
    // Best-effort capability refresh: the key just changed, so the listing may
    // now expose new model facts. A failure never blocks login.
    if let Ok(global) = leveler_app::GlobalConfig::from_toml_str(
        &std::fs::read_to_string(&path).unwrap_or_default(),
    ) && let Ok(bundle) = global.into_bundle_with(
        Vec::new(),
        Vec::new(),
        &leveler_provider::CapabilityCache::default(),
    ) && let Some(provider) = bundle.providers.iter().find(|p| p.id == provider_id)
    {
        let cache_file = cache_file_for_config(&path);
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(8),
            leveler_provider::refresh_provider_capabilities(
                provider,
                provider.api_key.as_deref(),
                &cache_file,
                false,
            ),
        )
        .await;
    }
    println!("\nVerify with: leveler doctor");
    Ok(std::process::ExitCode::SUCCESS)
}

/// First-run setup: pick a provider (official preset or custom gateway),
/// paste a key, choose a model. Writes only the minimal user configuration:
/// the default model and the provider's credential (plus endpoint/protocol for
/// a custom gateway). Model facts are inherited from the embedded catalog and
/// resolved by the runtime.
async fn first_run_setup(
    path: &std::path::Path,
    provider: Option<&str>,
    after: AfterFirstRun,
) -> anyhow::Result<std::process::ExitCode> {
    use leveler_model_catalog::presets::{preset, presets};

    // This is deliberately the first user-facing output. No locale exists yet,
    // so the language question itself is always in English.
    let language = choose_first_run_language()?;
    let cache_file = cache_file_for_config(path);

    let custom = provider.is_some_and(|id| id == "custom");
    let chosen: Option<&leveler_model_catalog::presets::ProviderPreset> = if custom {
        None
    } else {
        match provider {
            Some(id) => match preset(id) {
                Some(p) => Some(p),
                None => {
                    println!(
                        "{}",
                        Line::warn(&format!(
                            "{} `{id}`.",
                            language.pick("Unknown provider", "未知供应商")
                        ))
                    );
                    println!(
                        "  {}: {}, custom",
                        language.pick("Built-in", "内置供应商"),
                        preset_ids().join(", ")
                    );
                    println!(
                        "  {}",
                        language.pick(
                            "For anything else, run `leveler init` and edit the config.",
                            "其他供应商请运行 `leveler init`，然后编辑配置文件。",
                        )
                    );
                    return Ok(std::process::ExitCode::from(1));
                }
            },
            None => {
                println!("{}", Line::heading("leveler login"));
                println!(
                    "  {}\n",
                    language.pick(
                        "No config yet — setting one up.",
                        "尚未找到配置，现在开始设置。"
                    )
                );
                for (i, p) in presets().iter().enumerate() {
                    println!("    {}) {}", i + 1, provider_label(p, language));
                }
                println!(
                    "    {}) {}",
                    presets().len() + 1,
                    language.pick(
                        "Custom gateway (base URL + key)",
                        "自定义网关（Base URL + Key）"
                    )
                );
                println!();
                let answer =
                    prompt_line(language.pick("provider [1]", "供应商 [1]"))?.unwrap_or_default();
                if answer == "custom"
                    || answer
                        .parse::<usize>()
                        .is_ok_and(|n| n == presets().len() + 1)
                {
                    None
                } else {
                    let index = if answer.is_empty() {
                        0
                    } else {
                        match answer.parse::<usize>() {
                            Ok(n) if (1..=presets().len()).contains(&n) => n - 1,
                            _ => match preset(answer.trim()) {
                                Some(p) => presets().iter().position(|x| x.id == p.id).unwrap_or(0),
                                None => {
                                    println!(
                                        "{}",
                                        Line::warn(language.pick(
                                            "Not one of the listed choices.",
                                            "输入不在可选列表中。"
                                        ))
                                    );
                                    return Ok(std::process::ExitCode::from(1));
                                }
                            },
                        }
                    };
                    Some(&presets()[index])
                }
            }
        }
    };

    let (provider_id, model, base_url, protocol, key) = match chosen {
        Some(chosen) => {
            println!();
            let chosen_label = provider_label(chosen, language);
            println!("  {chosen_label} · {}", chosen.base_url);
            println!(
                "\n  {}: {}",
                language.pick("Get an API key at", "获取 API Key"),
                chosen.console_url
            );
            let key = read_first_run_secret(chosen_label, language)?;
            if key.trim().is_empty() {
                println!(
                    "{}",
                    Line::warn(language.pick(
                        "Empty key — nothing written.",
                        "API Key 为空，未写入任何配置。"
                    ))
                );
                return Ok(std::process::ExitCode::from(1));
            }
            let model = choose_model(chosen, &key, language, &cache_file).await?;
            (chosen.id.clone(), model, None, None, key)
        }
        None => {
            println!();
            println!(
                "  {}",
                language.pick("Custom OpenAI-compatible gateway", "自定义 OpenAI 兼容网关")
            );
            let base_url = prompt_required(
                language.pick("base URL (https://…)", "Base URL（https://…）"),
                language,
            )?;
            let base_url = base_url.trim().trim_end_matches('/').to_string();
            if !(base_url.starts_with("https://") || base_url.starts_with("http://"))
                || base_url.contains(char::is_whitespace)
            {
                println!(
                    "{}",
                    Line::warn(language.pick(
                        "Base URL must start with http:// or https:// and contain no spaces.",
                        "Base URL 必须以 http:// 或 https:// 开头且不能包含空白。"
                    ))
                );
                return Ok(std::process::ExitCode::from(1));
            }
            let protocol_answer = prompt_line(&format!(
                "{} [openai_chat]",
                language.pick("protocol", "接口协议")
            ))?
            .unwrap_or_default();
            let protocol_kind = match protocol_answer.trim() {
                "" | "openai" | "openai_chat" => leveler_model::ProtocolKind::OpenAiChat,
                "anthropic" | "anthropic_messages" => {
                    leveler_model::ProtocolKind::AnthropicMessages
                }
                other => {
                    println!(
                        "{}",
                        Line::warn(&format!(
                            "{}: {other}",
                            language.pick(
                                "Supported protocols: openai_chat, anthropic_messages",
                                "支持的协议：openai_chat、anthropic_messages"
                            )
                        ))
                    );
                    return Ok(std::process::ExitCode::from(1));
                }
            };
            let key =
                read_first_run_secret(language.pick("custom gateway", "自定义网关"), language)?;
            if key.trim().is_empty() {
                println!(
                    "{}",
                    Line::warn(language.pick(
                        "Empty key — nothing written.",
                        "API Key 为空，未写入任何配置。"
                    ))
                );
                return Ok(std::process::ExitCode::from(1));
            }
            let protocol = protocol_key(protocol_kind);
            let probe = leveler_provider::ProviderConfig {
                id: "custom".to_string(),
                protocol: protocol_kind,
                base_url: base_url.clone(),
                api_key_env: String::new(),
                api_key: Some(key.clone()),
                headers: Default::default(),
                timeouts: Default::default(),
            };
            let model = choose_model_for_gateway(&probe, &key, language, &cache_file).await?;
            (
                "custom".to_string(),
                model,
                Some(base_url),
                Some(protocol.to_string()),
                key,
            )
        }
    };

    let template = leveler_app::global_config::render_minimal_provider_config(
        &provider_id,
        &model,
        base_url.as_deref(),
        protocol.as_deref(),
        None,
    );
    let with_language = set_config_language(&template, language)?;
    let with_key = upsert_api_key(&with_language, &provider_id, &key)?;
    // First-run setup writes a complete document, but a concurrent writer may
    // have created the file while the prompts were answered. It goes through
    // the same lock and refuses to replace that work instead of last-writer
    // winning.
    match leveler_app::config_edit::create_new(path, &with_key) {
        Ok(()) => {}
        Err(leveler_app::config_edit::CreateNewError::AlreadyExists) => {
            println!(
                "{}",
                Line::warn(language.pick(
                    "The configuration was created by another process; nothing was overwritten. Run `leveler login` again.",
                    "配置文件已被另一个进程创建；本次未覆盖。请重新运行 leveler login。"
                ))
            );
            return Ok(std::process::ExitCode::from(1));
        }
        Err(error) => {
            return Err(anyhow::Error::new(error))
                .with_context(|| format!("write {}", path.display()));
        }
    }

    println!();
    println!(
        "{}",
        Line::ok(&format!(
            "{} — {}/{}",
            language.pick("Ready", "配置完成"),
            provider_id,
            model
        ))
    );
    println!(
        "  {} ({})",
        path.display(),
        language.pick("owner-only", "仅当前用户可读写")
    );
    match after {
        AfterFirstRun::ReturnToShell => {
            println!("\n{}:", language.pick("Try it", "接下来可以运行"));
            println!(
                "  leveler            # {}",
                language.pick("interactive UI", "打开交互界面")
            );
            println!(
                "  leveler doctor     # {}",
                language.pick("verify the setup", "检查配置")
            );
        }
        AfterFirstRun::StartTui => {
            println!(
                "  {}",
                language.pick(
                    "Run `leveler doctor` later to verify the setup.",
                    "稍后可运行 `leveler doctor` 检查配置。"
                )
            );
            println!(
                "\n{}\n",
                language.pick("Starting CodeLeveler…", "正在启动 CodeLeveler…")
            );
        }
    }
    Ok(std::process::ExitCode::SUCCESS)
}

/// The capability cache file next to a global config path (`<home>/config.toml`).
fn cache_file_for_config(config_path: &std::path::Path) -> std::path::PathBuf {
    let home = config_path
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."));
    leveler_provider::cache_path(home)
}

/// The minimal config template for an official preset (no key yet — the key
/// is inserted by the same locked edit every login uses).
#[cfg(test)]
fn starter_config(
    preset: &leveler_model_catalog::presets::ProviderPreset,
    model_id: &str,
) -> anyhow::Result<String> {
    Ok(leveler_app::global_config::render_minimal_provider_config(
        &preset.id, model_id, None, None, None,
    ))
}

fn prompt_required(label: &str, language: FirstRunLanguage) -> anyhow::Result<String> {
    loop {
        let answer = prompt_line(label)?.unwrap_or_default();
        if !answer.trim().is_empty() {
            return Ok(answer);
        }
        println!(
            "  {}",
            language.pick("A value is required.", "此项不能为空。")
        );
    }
}

/// Fetch the model listing once, persist discovered capabilities, and choose a
/// model. The recommended preset model is preferred; when it is unavailable a
/// known built-in model for the provider is offered, and only otherwise is the
/// user asked to pick — the first listing entry is never silently selected.
async fn choose_model(
    preset: &leveler_model_catalog::presets::ProviderPreset,
    api_key: &str,
    language: FirstRunLanguage,
    cache_file: &std::path::Path,
) -> anyhow::Result<String> {
    let probe = leveler_provider::ProviderConfig {
        id: preset.id.clone(),
        protocol: preset.protocol,
        base_url: preset.base_url.clone(),
        api_key_env: String::new(),
        api_key: Some(api_key.to_string()),
        headers: Default::default(),
        timeouts: Default::default(),
    };
    let fetched = fetch_listing(&probe, api_key, language, cache_file).await;
    if fetched.is_empty() {
        return Ok(prompt_line(&format!(
            "{} [{}]",
            language.pick("model", "模型"),
            preset.suggested_model
        ))?
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| preset.suggested_model.to_string()));
    }
    let available: Vec<&str> = fetched.iter().map(|m| m.id.as_str()).collect();
    let choice = listing_choice(&preset.id, &preset.suggested_model, &available);
    if choice.recommended_available {
        // The embedded recommendation is offered by this endpoint.
    } else if let Some(fallback) = &choice.fallback {
        println!(
            "  {}",
            match language {
                FirstRunLanguage::En => format!(
                    "recommended model {} is not offered by this endpoint; using available alternative {}",
                    preset.suggested_model, fallback
                ),
                FirstRunLanguage::Zh => format!(
                    "推荐模型 {} 不在当前端点列表中，改用可用备选 {}",
                    preset.suggested_model, fallback
                ),
            }
        );
    } else {
        println!(
            "  {}",
            match language {
                FirstRunLanguage::En => format!(
                    "recommended model {} is not offered by this endpoint; choose from the available models listed below",
                    preset.suggested_model
                ),
                FirstRunLanguage::Zh => format!(
                    "推荐模型 {} 不在当前端点列表中，请从下方可用模型中选择",
                    preset.suggested_model
                ),
            }
        );
    }
    choose_from_listing(
        &available,
        choice.fallback.as_deref(),
        choice
            .recommended_available
            .then_some(preset.suggested_model.as_str()),
        language,
        &format!(
            "{} [{}]",
            language.pick("model", "模型"),
            preset.suggested_model
        ),
    )
}

/// Recommendation outcome for a provider listing: whether the embedded
/// recommended model is offered, and (only when it is not) the first active
/// built-in alternative that is. Never falls back to the first arbitrary
/// listing entry.
#[derive(Debug, PartialEq)]
struct ListingChoice {
    recommended_available: bool,
    fallback: Option<String>,
}

fn listing_choice(provider_id: &str, suggested: &str, available: &[&str]) -> ListingChoice {
    if available.contains(&suggested) {
        return ListingChoice {
            recommended_available: true,
            fallback: None,
        };
    }
    let fallback = leveler_model_catalog::builtin_models()
        .iter()
        .filter(|cfg| {
            cfg.profile.provider == provider_id
                && cfg
                    .evidence
                    .as_ref()
                    .is_none_or(|evidence| !evidence.is_unrecommendable())
        })
        .find_map(|cfg| {
            available.iter().copied().find(|listed| {
                *listed == cfg.profile.id
                    || *listed == cfg.profile.model_id
                    || cfg.aliases.iter().any(|alias| alias == listed)
            })
        })
        .map(str::to_string);
    ListingChoice {
        recommended_available: false,
        fallback,
    }
}

/// Same selection for a custom gateway: no built-in recommendation, so the
/// listing never picks its first entry on the user's behalf.
async fn choose_model_for_gateway(
    probe: &leveler_provider::ProviderConfig,
    api_key: &str,
    language: FirstRunLanguage,
    cache_file: &std::path::Path,
) -> anyhow::Result<String> {
    let fetched = fetch_listing(probe, api_key, language, cache_file).await;
    if fetched.is_empty() {
        return prompt_required(language.pick("model id", "模型 ID"), language);
    }
    let available: Vec<&str> = fetched.iter().map(|m| m.id.as_str()).collect();
    choose_from_listing(
        &available,
        None,
        None,
        language,
        language.pick("model", "模型"),
    )
}

async fn fetch_listing(
    probe: &leveler_provider::ProviderConfig,
    api_key: &str,
    language: FirstRunLanguage,
    cache_file: &std::path::Path,
) -> Vec<leveler_provider::DiscoveredModel> {
    println!(
        "\n  {}",
        language.pick("Fetching available models…", "正在获取可用模型…")
    );
    match leveler_provider::fetch_remote_models(probe).await {
        Ok(models) if !models.is_empty() => {
            let _ = leveler_provider::record_discovered_at(
                probe,
                Some(api_key),
                &models,
                cache_file,
                leveler_provider::capability_cache::unix_now(),
            );
            models
        }
        Ok(_) => {
            println!(
                "  ({})",
                language.pick(
                    "this key did not list any available models",
                    "这个 Key 没有列出可用模型"
                )
            );
            Vec::new()
        }
        Err(error) => {
            println!("  ({error})");
            Vec::new()
        }
    }
}

fn choose_from_listing(
    available: &[&str],
    default_model: Option<&str>,
    recommended: Option<&str>,
    language: FirstRunLanguage,
    fallback_label: &str,
) -> anyhow::Result<String> {
    let shown: Vec<&str> = available.iter().take(20).copied().collect();
    for (i, m) in shown.iter().enumerate() {
        let marker = if Some(*m) == recommended {
            language.pick("  (recommended)", "  （推荐）")
        } else {
            ""
        };
        println!("    {}) {m}{marker}", i + 1);
    }
    if available.len() > shown.len() {
        let more = match language {
            FirstRunLanguage::En => format!(
                "{} more not shown (type a name directly)",
                available.len() - shown.len()
            ),
            FirstRunLanguage::Zh => format!(
                "另有 {} 个未列出（可直接输入名称）",
                available.len() - shown.len()
            ),
        };
        println!("    … {more}");
    }
    let label = match default_model {
        Some(default) => format!("{} [{default}]", language.pick("model", "模型")),
        None => fallback_label.to_string(),
    };
    loop {
        let answer = prompt_line(&label)?.unwrap_or_default();
        if answer.is_empty() {
            if let Some(default) = default_model {
                return Ok(default.to_string());
            }
            println!(
                "  {}",
                language.pick(
                    "Choose a model from the list (number or id).",
                    "请从列表中选择模型（编号或名称）。"
                )
            );
            continue;
        }
        if let Ok(n) = answer.parse::<usize>()
            && (1..=shown.len()).contains(&n)
        {
            return Ok(shown[n - 1].to_string());
        }
        // A typed name is accepted verbatim — the listing may be truncated.
        return Ok(answer);
    }
}

fn provider_label(
    preset: &'static leveler_model_catalog::presets::ProviderPreset,
    language: FirstRunLanguage,
) -> &'static str {
    if preset.id == "bigmodel" {
        language.pick("Zhipu BigModel", "智谱 BigModel")
    } else {
        preset.label.as_str()
    }
}

fn read_first_run_secret(provider: &str, language: FirstRunLanguage) -> anyhow::Result<String> {
    let label = match language {
        FirstRunLanguage::En => format!("API key for {provider}"),
        FirstRunLanguage::Zh => format!("{provider} API Key"),
    };
    print!(
        "  {label} ({}): ",
        language.pick("input hidden", "输入已隐藏")
    );
    std::io::stdout().flush().ok();
    let key = console::Term::stdout()
        .read_secure_line()
        .context("read API key")?;
    println!();
    Ok(key)
}

fn preset_ids() -> Vec<&'static str> {
    leveler_model_catalog::presets::presets()
        .iter()
        .map(|p| p.id.as_str())
        .collect()
}

/// Read a secret without echoing it — a pasted key otherwise stays in
/// scrollback and in any terminal recording.
fn read_secret(label: &str) -> anyhow::Result<String> {
    print!("  {label} (input hidden): ");
    std::io::stdout().flush().ok();
    let key = console::Term::stdout()
        .read_secure_line()
        .context("read API key")?;
    println!();
    Ok(key)
}

pub(crate) fn cmd_logout(provider: String) -> anyhow::Result<std::process::ExitCode> {
    let path = leveler_app::GlobalConfig::path()
        .context("cannot resolve a home directory for the global config")?;
    // The read and the conditional write share the config lock, so a
    // concurrent login/provider/search edit cannot be silently replaced.
    let removed = update_config_at(&path, |current| {
        let updated = remove_api_key(current, &provider).map_err(|error| {
            leveler_app::provider_config::ProviderConfigError::Rejected(error.to_string())
        })?;
        match updated {
            Some(text) => Ok((true, text)),
            None => Ok((false, current.to_string())),
        }
    })
    .with_context(|| format!("write {}", path.display()))?;
    if removed {
        println!("{}", Line::ok(&format!("Removed key for {provider}")));
        Ok(std::process::ExitCode::SUCCESS)
    } else {
        println!(
            "{}",
            Line::warn(&format!("No stored key for `{provider}` — nothing to do."))
        );
        Ok(std::process::ExitCode::from(1))
    }
}

/// Provider ids declared in the config, in file order.
fn configured_providers(config: &str) -> Vec<String> {
    config
        .parse::<DocumentMut>()
        .ok()
        .and_then(|doc| {
            doc.get("providers")
                .and_then(|p| p.as_table())
                .map(|t| t.iter().map(|(k, _)| k.to_string()).collect())
        })
        .unwrap_or_default()
}

fn prompt_line(label: &str) -> anyhow::Result<Option<String>> {
    print!("  {label}: ");
    std::io::stdout().flush().ok();
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .context("read answer")?;
    Ok(Some(line.trim().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"default_model = "deepseek/deepseek-chat"

# Keep my notes
[providers.deepseek]
base_url = "https://api.deepseek.com"
api_key_env = "DEEPSEEK_API_KEY"

[providers.kimi]
base_url = "https://api.kimi.com"
api_key_env = "KIMI_API_KEY"

[models.deepseek-chat]
provider = "deepseek"
context_window = 131072
"#;

    #[test]
    fn first_tui_launch_guides_only_an_interactive_unconfigured_user() {
        assert_eq!(first_run_action(true, true), FirstRunAction::Continue);
        assert_eq!(first_run_action(true, false), FirstRunAction::Continue);
        assert_eq!(first_run_action(false, true), FirstRunAction::Guide);
        assert_eq!(
            first_run_action(false, false),
            FirstRunAction::RefuseNonInteractive
        );
    }

    #[test]
    fn language_is_the_first_explicit_first_run_choice() {
        assert_eq!(parse_first_run_language(""), Some(FirstRunLanguage::En));
        assert_eq!(parse_first_run_language("1"), Some(FirstRunLanguage::En));
        assert_eq!(
            parse_first_run_language("english"),
            Some(FirstRunLanguage::En)
        );
        assert_eq!(parse_first_run_language("2"), Some(FirstRunLanguage::Zh));
        assert_eq!(parse_first_run_language("中文"), Some(FirstRunLanguage::Zh));
        assert_eq!(parse_first_run_language("3"), None);
    }

    #[test]
    fn selected_language_is_persisted_with_bilingual_help() {
        for (language, expected) in [(FirstRunLanguage::En, "en"), (FirstRunLanguage::Zh, "zh")] {
            let text = set_config_language(SAMPLE, language).unwrap();
            let doc: DocumentMut = text.parse().unwrap();
            assert_eq!(doc["lang"].as_str(), Some(expected));
            assert!(text.contains("界面语言"), "{text}");
            assert!(text.contains("UI language"), "{text}");
        }
    }

    #[test]
    fn the_key_lands_under_the_right_provider() {
        let out = upsert_api_key(SAMPLE, "deepseek", "sk-abc").unwrap();
        let doc: DocumentMut = out.parse().unwrap();
        assert_eq!(
            doc["providers"]["deepseek"]["api_key"].as_str(),
            Some("sk-abc")
        );
        assert!(
            doc["providers"]["kimi"].get("api_key").is_none(),
            "only the named provider may be touched"
        );
        assert!(out.contains("本机保存的 API Key"), "{out}");
        assert!(out.contains("Locally stored API key"), "{out}");
    }

    /// This file is hand-maintained; a login must not reformat it or drop the
    /// user's comments.
    #[test]
    fn everything_else_survives_the_edit() {
        let out = upsert_api_key(SAMPLE, "deepseek", "sk-abc").unwrap();
        assert!(out.contains("# Keep my notes"), "{out}");
        assert!(out.contains("api_key_env = \"DEEPSEEK_API_KEY\""));
        assert!(out.contains("context_window = 131072"));
        assert!(out.contains("[providers.kimi]"));
    }

    #[test]
    fn logging_in_twice_replaces_the_key() {
        let once = upsert_api_key(SAMPLE, "deepseek", "sk-old").unwrap();
        let twice = upsert_api_key(&once, "deepseek", "sk-new").unwrap();
        let doc: DocumentMut = twice.parse().unwrap();
        assert_eq!(
            doc["providers"]["deepseek"]["api_key"].as_str(),
            Some("sk-new")
        );
        assert_eq!(twice.matches("api_key =").count(), 1, "no duplicate key");
    }

    #[test]
    fn a_key_with_special_characters_round_trips() {
        let weird = r#"sk-"quoted"\and\backslash"#;
        let out = upsert_api_key(SAMPLE, "deepseek", weird).unwrap();
        let doc: DocumentMut = out.parse().unwrap();
        assert_eq!(
            doc["providers"]["deepseek"]["api_key"].as_str(),
            Some(weird)
        );
    }

    #[test]
    fn listing_choice_prefers_the_recommended_model_and_never_the_first_entry() {
        let available = ["glm-4.5", "glm-5.3", "glm-5.4"];
        let recommended = listing_choice("bigmodel", "glm-5.4", &available);
        assert!(recommended.recommended_available);
        assert_eq!(recommended.fallback, None);

        // Recommended model absent: fall back to an active built-in model that
        // is actually listed, never to the first arbitrary listing entry.
        let without_recommended = ["glm-4.5", "glm-5.3", "random-other-model"];
        let fallback = listing_choice("bigmodel", "glm-5.4", &without_recommended);
        assert!(!fallback.recommended_available);
        assert_eq!(fallback.fallback.as_deref(), Some("glm-5.3"));

        // No active built-in model in the listing: no silent selection.
        let unknown_only = ["glm-4.5", "random-other-model"];
        let none = listing_choice("bigmodel", "glm-5.4", &unknown_only);
        assert!(!none.recommended_available);
        assert_eq!(none.fallback, None);

        // A deprecated builtin (kimi/k3) is never chosen as a fallback.
        let retiring = listing_choice("kimi", "k3.1-pro", &["k3", "kimi-for-coding"]);
        assert!(!retiring.recommended_available);
        assert_eq!(retiring.fallback.as_deref(), Some("kimi-for-coding"));
    }

    #[test]
    fn logout_removes_only_the_key() {
        let with_key = upsert_api_key(SAMPLE, "deepseek", "sk-abc").unwrap();
        let out = remove_api_key(&with_key, "deepseek")
            .unwrap()
            .expect("removed");
        let doc: DocumentMut = out.parse().unwrap();
        assert!(doc["providers"]["deepseek"].get("api_key").is_none());
        assert_eq!(
            doc["providers"]["deepseek"]["api_key_env"].as_str(),
            Some("DEEPSEEK_API_KEY"),
            "the env fallback must remain so the provider still works"
        );
    }

    /// Reporting a logout that removed nothing would tell the user their key is
    /// gone when it never was there.
    #[test]
    fn logging_out_without_a_stored_key_reports_nothing_removed() {
        assert!(remove_api_key(SAMPLE, "deepseek").unwrap().is_none());
        assert!(remove_api_key(SAMPLE, "nosuch").unwrap().is_none());
    }

    #[test]
    fn configured_providers_are_listed_in_file_order() {
        assert_eq!(configured_providers(SAMPLE), vec!["deepseek", "kimi"]);
    }

    /// Login writes only the default model and the provider key; the endpoint,
    /// protocol and full model facts are inherited from the embedded preset.
    #[test]
    fn every_preset_writes_a_minimal_config_that_resolves_its_protocol_and_facts() {
        use leveler_model_catalog::presets::presets;
        for p in presets() {
            let template = starter_config(p, &p.suggested_model).unwrap();
            let out = upsert_api_key(&template, &p.id, "sk-test").unwrap();
            let doc: DocumentMut = out.parse().unwrap();
            assert!(
                doc.get("models").is_none(),
                "{}: login must not copy model facts: {out}",
                p.id
            );
            assert_eq!(
                doc["default_model"].as_str(),
                Some(format!("{}/{}", p.id, p.suggested_model).as_str()),
                "{} must be selectable straight away",
                p.id
            );
            assert_eq!(doc["providers"][&p.id]["api_key"].as_str(), Some("sk-test"));
            assert!(
                doc["providers"][&p.id].get("base_url").is_none(),
                "{}: official endpoint is inherited",
                p.id
            );
            assert!(out.contains("本机保存的 API Key"), "{out}");
            assert!(out.contains("Locally stored API key"), "{out}");

            let bundle = leveler_app::GlobalConfig::from_toml_str(&out)
                .unwrap()
                .into_bundle_with(
                    Vec::new(),
                    Vec::new(),
                    &leveler_provider::CapabilityCache::default(),
                )
                .unwrap();
            let provider = bundle
                .providers
                .iter()
                .find(|provider| provider.id == p.id)
                .unwrap_or_else(|| panic!("{} provider must resolve", p.id));
            assert_eq!(provider.base_url, p.base_url, "{}", p.id);
            assert_eq!(provider.protocol, p.protocol, "{}", p.id);
            assert_eq!(provider.api_key_env, p.key_env, "{}", p.id);
            let profile = bundle
                .models
                .iter()
                .find(|m| m.profile.provider == p.id && m.profile.id == p.suggested_model)
                .unwrap_or_else(|| panic!("{} model must resolve", p.id));
            assert_eq!(
                profile.profile.protocol, p.protocol,
                "{} must resolve its provider's wire protocol",
                p.id
            );
        }
    }

    #[test]
    fn login_resolves_inherited_model_facts_without_writing_them() {
        use leveler_model_catalog::presets::preset;

        for (provider, model, vision, context, max_output, reasoning) in [
            ("bigmodel", "glm-5.3", false, 1_000_000, 131_072, true),
            ("bigmodel", "glm-5.3-flash", true, 1_000_000, 131_072, true),
            ("deepseek", "deepseek-flash", true, 1_048_576, 393_216, true),
            (
                "deepseek",
                "deepseek-v4-pro",
                false,
                1_048_576,
                393_216,
                true,
            ),
        ] {
            let text = starter_config(preset(provider).unwrap(), model).unwrap();
            assert!(!text.contains("[models"), "no model facts written: {text}");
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
                .find(|m| m.profile.provider == provider && m.profile.id == model)
                .unwrap_or_else(|| panic!("{provider}/{model} must resolve"))
                .profile;
            assert_eq!(profile.capabilities.vision, vision, "{model}");
            assert_eq!(profile.capabilities.reasoning, reasoning, "{model}");
            assert_eq!(profile.limits.context_window, context, "{model}");
            assert_eq!(profile.limits.max_output_tokens, max_output, "{model}");
        }
    }

    /// Whatever login writes must resolve exactly what the wire family requires.
    #[test]
    fn login_output_resolves_the_family_replay_contract() {
        use leveler_model_catalog::presets::preset;

        // GLM's bundled facts declare preserved thinking; the minimal config
        // inherits it, so the generated route asks the endpoint to keep prior
        // turns' thinking and therefore owes it back on every request.
        for (provider, model, arm) in [
            ("deepseek", "deepseek-flash", "when_tools+empty"),
            ("deepseek", "deepseek-v4-pro", "when_tools+empty"),
            ("bigmodel", "glm-5.3", "always"),
            ("bigmodel", "glm-5.3-flash", "always"),
        ] {
            let text = starter_config(preset(provider).unwrap(), model).unwrap();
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
                .find(|m| m.profile.provider == provider && m.profile.id == model)
                .unwrap_or_else(|| panic!("{provider}/{model} must resolve"))
                .profile;
            assert_eq!(
                leveler_model::ReasoningReplayContract::for_route(profile).arm_name(),
                arm,
                "{provider}/{model}: {text}"
            );
            leveler_model::ReasoningReplayContract::check_route(profile).unwrap();
        }
    }

    #[test]
    fn protocol_names_match_what_the_parser_accepts() {
        use leveler_model::ProtocolKind;
        assert_eq!(protocol_key(ProtocolKind::OpenAiChat), "openai_chat");
        assert_eq!(
            protocol_key(ProtocolKind::AnthropicMessages),
            "anthropic_messages"
        );
    }

    #[test]
    fn a_broken_config_is_refused_rather_than_overwritten() {
        assert!(upsert_api_key("not toml {{{", "deepseek", "sk").is_err());
    }
}
