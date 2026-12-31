//! The settings projection through the client protocol.
//!
//! The answer is built from the runtime's current configuration generation and
//! must never carry a secret. A reload changes the generation, and the next
//! answer must describe the new one.

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::settings::UiSettingSource;
use leveler_client_protocol::{
    ClientCommand, CommandId, InteractiveRuntimeClient, RuntimeEvent, SessionId, UiThinkingAccess,
};
use leveler_execution::PermissionProfile;
use leveler_model::{ModelRef, ThinkingLevel};
use leveler_project::Layout;

static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn write_home_config(home: &std::path::Path) -> std::path::PathBuf {
    let config = home.join("config.toml");
    std::fs::write(
        &config,
        r#"
default_model = "deepseek/m"
thinking = "high"

[ui]
theme = "dark"

[providers.deepseek]
base_url = "https://api.deepseek.com"
api_key_env = "DEEPSEEK_API_KEY"

[models."m"]
provider = "deepseek"
"#,
    )
    .unwrap();
    config
}

async fn ask_settings(
    client: &Arc<InProcessRuntimeClient>,
    session: &SessionId,
) -> leveler_client_protocol::settings::UiSettingsSnapshot {
    let query_id = CommandId::generate();
    let mut events = client.subscribe();
    client
        .send(ClientCommand::QuerySettings {
            requester_session_id: session.clone(),
            query_id: query_id.clone(),
        })
        .await
        .expect("send QuerySettings");
    loop {
        match tokio::time::timeout(Duration::from_secs(10), events.recv()).await {
            Ok(Ok(RuntimeEvent::SettingsLoaded {
                query_id: answered,
                settings,
                ..
            })) if answered == query_id => return *settings,
            Ok(Ok(_)) | Ok(Err(_)) => continue,
            Err(error) => panic!("no settings answer: {error}"),
        }
    }
}

#[tokio::test]
async fn the_settings_projection_names_its_sources_without_secrets() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "planted-settings-secret");
    }
    let config = write_home_config(home.path());
    let tmp = tempfile::tempdir().unwrap();
    let layout = Layout::from_parts(
        tmp.path().to_path_buf(),
        tmp.path().join("configs"),
        tmp.path().join("state"),
    );
    let app = Arc::new(Application::assemble(layout).unwrap());
    let model = ModelRef::parse("deepseek/m").unwrap();
    let session = app.create_session(&model, "settings").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        PermissionProfile::Assisted,
        false,
    ));

    let settings = ask_settings(&client, &session).await;
    assert_eq!(settings.config_version, 1);
    assert_eq!(settings.default_model.as_deref(), Some("deepseek/m"));
    assert_eq!(settings.resolved_default_model.as_ref(), Some(&model));
    assert_eq!(settings.thinking_default, Some(ThinkingLevel::High));
    assert_eq!(settings.theme_default.as_deref(), Some("dark"));
    assert_eq!(settings.context_soft_percent, None);
    let provider = settings
        .providers
        .iter()
        .find(|provider| provider.id == "deepseek")
        .expect("provider is projected");
    assert_eq!(provider.protocol, "openai_chat");
    assert_eq!(provider.api_key_env.as_deref(), Some("DEEPSEEK_API_KEY"));
    assert!(provider.api_key_configured);
    // The configured official provider exposes its two embedded presets
    // (deepseek-flash, deepseek-v4-pro) alongside the explicit `m` model.
    assert_eq!(provider.model_count, 3);
    assert_eq!(provider.source, UiSettingSource::GlobalConfig);
    // Thinking capability is carried per configured model, from the profile's
    // real capability rather than a model-name guess. A model from another
    // workspace is never included.
    let thinking = settings
        .thinking_by_model
        .iter()
        .find(|entry| entry.model == model)
        .expect("the configured model carries a thinking projection");
    let state = thinking
        .ui_thinking_state
        .as_ref()
        .expect("a configured profile projects a thinking state");
    assert!(
        matches!(
            state.access,
            UiThinkingAccess::Adjustable
                if state.choices.first() == Some(&ThinkingLevel::Auto)
        ) || (!matches!(state.access, UiThinkingAccess::Adjustable) && state.choices.is_empty()),
        "choices come from the profile's capability: {:?}",
        state
    );
    assert!(
        settings
            .thinking_by_model
            .windows(2)
            .all(|pair| pair[0].model.to_string() <= pair[1].model.to_string()),
        "thinking projections stay in stable model order"
    );
    assert!(
        settings
            .sources
            .iter()
            .any(|source| source.kind == "global" && source.path == config.display().to_string())
    );
    assert!(
        settings
            .sources
            .iter()
            .any(|source| source.kind == "project")
    );
    let wire = serde_json::to_string(&settings).unwrap();
    assert!(
        !wire.contains("planted-settings-secret"),
        "the settings answer leaked a key: {wire}"
    );

    // A reload changes the generation; the next answer describes the new one.
    std::fs::write(
        &config,
        r#"
default_model = "deepseek/m"
thinking = "low"

[ui]
theme = "dark"

[providers.deepseek]
base_url = "https://api.deepseek.com"
api_key_env = "DEEPSEEK_API_KEY"

[models."m"]
provider = "deepseek"
"#,
    )
    .unwrap();
    let query_id = CommandId::generate();
    let mut events = client.subscribe();
    client
        .send(ClientCommand::ReloadConfig {
            query_id: Some(query_id.clone()),
        })
        .await
        .expect("send ReloadConfig");
    loop {
        match tokio::time::timeout(Duration::from_secs(10), events.recv()).await {
            Ok(Ok(RuntimeEvent::ConfigReloaded {
                query_id: answered,
                outcome,
                ..
            })) if answered.as_ref() == Some(&query_id) => {
                assert!(
                    outcome == "applied" || outcome == "unchanged",
                    "reload outcome: {outcome}"
                );
                break;
            }
            Ok(Ok(_)) | Ok(Err(_)) => continue,
            Err(error) => panic!("no reload answer: {error}"),
        }
    }
    let settings = ask_settings(&client, &session).await;
    assert_eq!(settings.thinking_default, Some(ThinkingLevel::Low));
    assert!(settings.config_version >= 2);

    unsafe {
        std::env::remove_var("DEEPSEEK_API_KEY");
    }
}

fn write_two_model_home_config(home: &std::path::Path) -> std::path::PathBuf {
    let config = home.join("config.toml");
    std::fs::write(
        &config,
        r#"
default_model = "deepseek/a"
thinking = "high"

[providers.deepseek]
base_url = "https://api.deepseek.com"
api_key_env = "DEEPSEEK_API_KEY"

[models."a"]
provider = "deepseek"

[models."b"]
provider = "deepseek"
"#,
    )
    .unwrap();
    config
}

#[tokio::test]
async fn the_settings_projection_uses_the_host_project_default_without_rewriting_global() {
    let _guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
        std::env::set_var("DEEPSEEK_API_KEY", "planted-settings-secret");
    }
    write_two_model_home_config(home.path());
    let workspace = tempfile::tempdir().unwrap();
    let project_config = workspace.path().join(".leveler/config.yaml");
    std::fs::create_dir_all(workspace.path().join(".leveler")).unwrap();
    std::fs::write(&project_config, "model: \"deepseek/b\"\n").unwrap();
    let state = tempfile::tempdir().unwrap();
    let layout = Layout::from_parts(
        workspace.path().to_path_buf(),
        workspace.path().join("configs"),
        state.path().join("state"),
    );
    let app = Arc::new(Application::assemble(layout).unwrap());
    let a = ModelRef::parse("deepseek/a").unwrap();
    let b = ModelRef::parse("deepseek/b").unwrap();
    let session = app.create_session(&a, "project settings").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        a.clone(),
        PermissionProfile::Assisted,
        false,
    ));

    let settings = ask_settings(&client, &session).await;
    assert_eq!(
        settings.default_model.as_deref(),
        Some("deepseek/a"),
        "the global default_model field stays as written"
    );
    assert_eq!(
        settings.resolved_default_model.as_ref(),
        Some(&b),
        "the settings projection resolves the current host project's default"
    );
    let thinking_count = settings.thinking_by_model.len();
    assert!(
        settings
            .thinking_by_model
            .iter()
            .any(|entry| entry.model == a)
            && settings
                .thinking_by_model
                .iter()
                .any(|entry| entry.model == b),
        "configured model thinking projections remain available"
    );

    std::fs::write(&project_config, "{}\n").unwrap();
    let settings = ask_settings(&client, &session).await;
    assert_eq!(
        settings.resolved_default_model.as_ref(),
        Some(&a),
        "a project without a model override falls back to the ordinary host default"
    );

    for (yaml, why) in [
        ("model: \"not-a-model-reference\"\n", "invalid reference"),
        ("model: \"deepseek/missing\"\n", "unconfigured reference"),
        ("model: [unclosed\n", "malformed project config"),
    ] {
        std::fs::write(&project_config, yaml).unwrap();
        let settings = ask_settings(&client, &session).await;
        assert_eq!(
            settings.default_model.as_deref(),
            Some("deepseek/a"),
            "{why}: the global field stays as written"
        );
        assert_eq!(
            settings.resolved_default_model, None,
            "{why}: must not silently fall back to the global default"
        );
        assert_eq!(
            settings.thinking_by_model.len(),
            thinking_count,
            "{why}: the list must not invent thinking entries"
        );
        assert!(
            settings
                .thinking_by_model
                .iter()
                .any(|entry| entry.model == a),
            "{why}: configured models stay available for repair"
        );
        assert!(
            settings
                .providers
                .iter()
                .any(|provider| provider.id == "deepseek"),
            "{why}: providers stay available for repair"
        );
    }

    unsafe {
        std::env::remove_var("DEEPSEEK_API_KEY");
    }
}
