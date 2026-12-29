//! Dynamic model-capability lifecycle: first-use discovery, bounded backoff,
//! snapshot isolation across refresh, live model switch, resume/replay and
//! generation stability.

#[path = "support/observed_command.rs"]
mod observed_command;
use observed_command::ObservedSettings;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient, ReloadOutcome};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_core::SessionId;
use leveler_execution::PermissionProfile;
use leveler_model::{Message, ModelRef, ProtocolKind, Role};
use leveler_project::Layout;
use leveler_provider::{CacheIdentity, CapabilityCache, DiscoveredCapabilities};
use leveler_test_support::{MockResponse, MockServer};

async fn guard() -> tokio::sync::MutexGuard<'static, ()> {
    use std::sync::OnceLock;
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await
}

fn isolate_home(root: &Path) {
    std::fs::create_dir_all(root).unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", root);
    }
}

fn write_config(home: &Path, server_url: &str, default_model: &str, extra: &str) {
    let path = home.join("config.toml");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let text = format!(
        r#"default_model = "{default_model}"

[retry]
max_retries = 0

[providers.custom]
base_url = "{server_url}"
api_key = "sk-test"

[providers.openai]
base_url = "{server_url}"
api_key = "sk-test"
{extra}
"#
    );
    std::fs::write(&path, text).unwrap();
}

fn write_cache_entry(
    home: &Path,
    provider: &str,
    endpoint: &str,
    model_id: &str,
    caps: DiscoveredCapabilities,
    fetched_at: u64,
) {
    let cache_file = leveler_provider::cache_path(home);
    let mut cache = CapabilityCache::default();
    let identity = CacheIdentity::new(
        provider,
        endpoint,
        ProtocolKind::OpenAiChat,
        model_id,
        Some("sk-test"),
    );
    cache.record(
        &identity,
        caps,
        fetched_at,
        86_400,
        format!("{}/models", endpoint.trim_end_matches('/')),
    );
    cache.save_merged_at(&cache_file).unwrap();
}

fn assemble(home: &Path) -> Arc<Application> {
    isolate_home(home);
    let workspace = home.join("workspace");
    std::fs::create_dir_all(workspace.join(".leveler")).unwrap();
    std::fs::write(workspace.join(".leveler/config.yaml"), "").unwrap();
    let layout = Layout::from_parts(workspace, home.join("configs"), home.join("state"));
    Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    )
}

fn profile_context(app: &Application, provider: &str, model: &str) -> Option<(u32, u32, bool)> {
    app.config_snapshot()
        .loaded
        .models
        .iter()
        .find(|entry| entry.profile.provider == provider && entry.profile.id == model)
        .map(|entry| {
            (
                entry.profile.limits.context_window,
                entry.profile.limits.max_output_tokens,
                entry.profile.capabilities.vision,
            )
        })
}

async fn wait_until<F: Fn() -> bool>(timeout: Duration, condition: F, what: &str) {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if condition() {
            return;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("timed out waiting for {what}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn sse_text(text: &str) -> MockResponse {
    MockResponse::Sse {
        body: format!(
            "data: {}\n\ndata: [DONE]\n\n",
            serde_json::json!({"choices":[{"delta":{"content":text},"finish_reason":"stop"}]})
        ),
    }
}

fn delta_frame(text: &str) -> String {
    format!(
        "data: {}\n\n",
        serde_json::json!({"choices":[{"delta":{"content":text}}]})
    )
}

fn stop_tail() -> String {
    format!(
        "data: {}\n\ndata: [DONE]\n\n",
        serde_json::json!({"choices":[{"delta":{},"finish_reason":"stop"}]})
    )
}

fn models_json(model_id: &str, context: u32, max_output: u32, vision: bool) -> MockResponse {
    MockResponse::json_ok(
        &serde_json::json!({
            "data": [{
                "id": model_id,
                "context_window": context,
                "max_output_tokens": max_output,
                "supports_image_in": vision,
                "supports_reasoning": true,
                "effort": {"supported_levels": ["low", "high", "max"], "default_level": "high"}
            }]
        })
        .to_string(),
    )
}

async fn wait_turn_done(events: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>) {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            match events.recv().await.unwrap() {
                RuntimeEvent::TurnCompleted
                | RuntimeEvent::TurnAnswered
                | RuntimeEvent::TurnCompletedWithWarnings { .. }
                | RuntimeEvent::TurnCompletedPartiallyUnverified { .. }
                | RuntimeEvent::TurnCancelled
                | RuntimeEvent::TurnInterrupted => return,
                RuntimeEvent::TurnFailed { error, .. } => panic!("turn failed: {error}"),
                RuntimeEvent::TurnIncomplete { reason, .. } => panic!("turn incomplete: {reason}"),
                _ => {}
            }
        }
    })
    .await
    .expect("turn completes");
}

async fn start_session(
    app: &Arc<Application>,
    model: ModelRef,
) -> (Arc<InProcessRuntimeClient>, SessionId) {
    let session = app.create_session(&model, "goal").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        PermissionProfile::Assisted,
        false,
    ));
    (client, session)
}

#[tokio::test]
async fn first_use_discovery_updates_catalog_and_dedupes_repeated_selection() {
    let _guard = guard().await;
    let home = tempfile::tempdir().unwrap();
    let server = MockServer::start_one(models_json("model-x", 262_144, 16_384, true)).await;
    write_config(home.path(), &server.base_url(), "custom/model-x", "");
    let app = assemble(home.path());
    assert_eq!(
        profile_context(&app, "custom", "model-x"),
        Some((131_072, 8_192, false))
    );

    // First actual selection schedules discovery (debounced, non-blocking).
    app.schedule_capability_discovery_for_model(&ModelRef::new("custom", "model-x"));
    wait_until(
        Duration::from_secs(8),
        || profile_context(&app, "custom", "model-x") == Some((262_144, 16_384, true)),
        "first-use discovery to update the resolved profile",
    )
    .await;
    assert_eq!(server.request_count(), 1);
    let heads = server.request_heads().await;
    assert!(heads[0].starts_with("GET /models "), "{}", heads[0]);
    let cache_file = leveler_provider::cache_path(home.path());
    assert!(cache_file.exists());
    let cache = CapabilityCache::load_at(&cache_file);
    let identity = CacheIdentity::new(
        "custom",
        &server.base_url(),
        ProtocolKind::OpenAiChat,
        "model-x",
        Some("sk-test"),
    );
    assert_eq!(
        cache.lookup(&identity).unwrap().capabilities.context_window,
        Some(262_144)
    );

    // Repeated selections inside the TTL never create another discovery
    // request (the debounced scheduler keeps only the latest trigger, and the
    // cache is already fresh).
    for _ in 0..3 {
        app.schedule_capability_discovery_for_model(&ModelRef::new("custom", "model-x"));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(1800)).await;
    assert_eq!(
        server.request_count(),
        1,
        "no discovery storm from repeated selection"
    );
}

#[tokio::test]
async fn handwritten_official_provider_auto_discovers_on_first_model_use() {
    let _guard = guard().await;
    let home = tempfile::tempdir().unwrap();
    let server = MockServer::start_one(models_json("gpt-5.5", 512_000, 48_000, false)).await;
    write_config(home.path(), &server.base_url(), "openai/gpt-5.5", "");
    let app = assemble(home.path());
    // Preset facts before discovery.
    assert_eq!(
        profile_context(&app, "openai", "gpt-5.5"),
        Some((1_050_000, 128_000, true))
    );
    app.schedule_capability_discovery_for_model(&ModelRef::new("openai", "gpt-5.5"));
    wait_until(
        Duration::from_secs(8),
        || profile_context(&app, "openai", "gpt-5.5") == Some((512_000, 48_000, false)),
        "official-provider discovery override",
    )
    .await;
    assert_eq!(server.request_count(), 1);
}

#[tokio::test]
async fn failed_auto_discovery_backs_off_and_chat_still_works() {
    let _guard = guard().await;
    let home = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![
        MockResponse::server_error(),
        sse_text("hello from fallback"),
    ])
    .await;
    write_config(home.path(), &server.base_url(), "custom/model-x", "");
    let app = assemble(home.path());

    app.schedule_capability_discovery_for_model(&ModelRef::new("custom", "model-x"));
    wait_until(
        Duration::from_secs(8),
        || {
            CapabilityCache::load_at(&leveler_provider::cache_path(home.path()))
                .provider_failures
                .values()
                .any(|failure| failure.last_failed_at > 0)
        },
        "failed discovery to record backoff",
    )
    .await;
    assert_eq!(server.request_count(), 1);

    // The model remains usable on its safe-default/preset profile.
    let model = ModelRef::new("custom", "model-x");
    let (client, session) = start_session(&app, model.clone()).await;
    let mut events = client.subscribe_session(&session);
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "ping".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_turn_done(&mut events).await;

    // Reselecting during backoff does not trigger another discovery request;
    // the only other request is the chat turn itself.
    assert_eq!(server.request_count(), 2);
    app.schedule_capability_discovery_for_model(&model);
    tokio::time::sleep(Duration::from_millis(1800)).await;
    assert_eq!(
        server.request_count(),
        2,
        "backoff prevents a discovery storm after failure"
    );
}

#[tokio::test]
async fn capability_refresh_changes_next_request_budget_while_inflight_snapshot_stays_old() {
    let _guard = guard().await;
    let home = tempfile::tempdir().unwrap();
    let release = Arc::new(tokio::sync::Notify::new());
    let server = MockServer::start(vec![
        MockResponse::GatedSse {
            first: delta_frame("one"),
            tail: stop_tail(),
            release: release.clone(),
        },
        sse_text("two"),
    ])
    .await;
    write_config(home.path(), &server.base_url(), "custom/model-x", "");
    write_cache_entry(
        home.path(),
        "custom",
        &server.base_url(),
        "model-x",
        DiscoveredCapabilities {
            context_window: Some(200_000),
            max_output_tokens: Some(50_000),
            vision: Some(true),
            ..Default::default()
        },
        100,
    );
    let app = assemble(home.path());
    assert_eq!(
        profile_context(&app, "custom", "model-x"),
        Some((200_000, 50_000, true))
    );

    let model = ModelRef::new("custom", "model-x");
    let (client, session) = start_session(&app, model.clone()).await;
    let mut events = client.subscribe_session(&session);
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "hello".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RuntimeEvent::AssistantTextDelta { delta, .. } = events.recv().await.unwrap()
                && delta.contains("one")
            {
                break;
            }
        }
    })
    .await
    .expect("first turn streams");

    let before = app.config_snapshot();
    assert_eq!(
        before
            .loaded
            .provenance_for(&model)
            .unwrap()
            .source("context_window")
            .label(),
        "PROVIDER_DISCOVERY"
    );

    // Discovery refresh shrinks the window and output cap while the first
    // request is in flight. The in-flight snapshot stays unchanged.
    write_cache_entry(
        home.path(),
        "custom",
        &server.base_url(),
        "model-x",
        DiscoveredCapabilities {
            context_window: Some(32_768),
            max_output_tokens: Some(2_048),
            vision: Some(false),
            ..Default::default()
        },
        200,
    );
    let outcome = app
        .reload_config(leveler_app::ReloadOrigin::Watch, true)
        .await;
    assert!(matches!(outcome, ReloadOutcome::Applied(_)), "{outcome:?}");
    let after = app.config_snapshot();
    assert!(after.version > before.version);
    assert_eq!(
        profile_context(&app, "custom", "model-x"),
        Some((32_768, 2_048, false))
    );
    // The captured snapshot for the running turn still has the old limits.
    assert_eq!(
        before
            .loaded
            .models
            .iter()
            .find(|m| m.profile.id == "model-x")
            .unwrap()
            .profile
            .limits
            .context_window,
        200_000
    );

    release.notify_waiters();
    wait_turn_done(&mut events).await;
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "again".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_turn_done(&mut events).await;

    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    let first: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
    let second: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
    assert_eq!(first["max_tokens"].as_u64(), Some(50_000));
    assert_eq!(
        second["max_tokens"].as_u64(),
        Some(2_048),
        "next generation recomputes the output budget from discovered limits"
    );
    assert!(
        second["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["content"]
                .as_str()
                .is_some_and(|text| text.contains("again"))),
        "history remains intact"
    );
    assert!(
        second["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["content"]
                .as_str()
                .is_some_and(|text| text.contains("hello"))),
        "previous user message survives the capability refresh"
    );
}

#[tokio::test]
async fn discovery_and_live_model_switch_use_each_models_own_profile() {
    let _guard = guard().await;
    let home = tempfile::tempdir().unwrap();
    let release = Arc::new(tokio::sync::Notify::new());
    let server = MockServer::start(vec![
        MockResponse::GatedSse {
            first: delta_frame("first"),
            tail: stop_tail(),
            release: release.clone(),
        },
        sse_text("second"),
    ])
    .await;
    write_config(
        home.path(),
        &server.base_url(),
        "custom/model-a",
        "\n[models.\"model-b\"]\nprovider = \"custom\"\n",
    );
    write_cache_entry(
        home.path(),
        "custom",
        &server.base_url(),
        "model-a",
        DiscoveredCapabilities {
            context_window: Some(200_000),
            max_output_tokens: Some(50_000),
            ..Default::default()
        },
        100,
    );
    write_cache_entry(
        home.path(),
        "custom",
        &server.base_url(),
        "model-b",
        DiscoveredCapabilities {
            context_window: Some(65_536),
            max_output_tokens: Some(1_024),
            vision: Some(false),
            ..Default::default()
        },
        100,
    );
    let app = assemble(home.path());
    let model_a = ModelRef::new("custom", "model-a");
    let model_b = ModelRef::new("custom", "model-b");
    let (client, session) = start_session(&app, model_a.clone()).await;
    let mut events = client.subscribe_session(&session);
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "first".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RuntimeEvent::AssistantTextDelta { delta, .. } = events.recv().await.unwrap()
                && delta.contains("first")
            {
                break;
            }
        }
    })
    .await
    .expect("first stream");

    // Refresh model-a's capabilities while switching to model-b mid-turn.
    write_cache_entry(
        home.path(),
        "custom",
        &server.base_url(),
        "model-a",
        DiscoveredCapabilities {
            context_window: Some(32_768),
            max_output_tokens: Some(4_096),
            ..Default::default()
        },
        200,
    );
    let _ = app
        .reload_config(leveler_app::ReloadOrigin::Watch, true)
        .await;
    client
        .send_observed(ClientCommand::SelectModel {
            session_id: session.clone(),
            model: model_b.clone(),
        })
        .await
        .expect("switch committed");
    release.notify_waiters();
    wait_turn_done(&mut events).await;
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "second".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_turn_done(&mut events).await;

    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    let first: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
    let second: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
    assert_eq!(first["model"], "model-a");
    assert_eq!(first["max_tokens"].as_u64(), Some(50_000));
    assert_eq!(second["model"], "model-b");
    assert_eq!(
        second["max_tokens"].as_u64(),
        Some(1_024),
        "the switched model uses its own cached capability profile"
    );
    // The refreshed model-a profile does not leak into model-b's cache.
    let cache = CapabilityCache::load_at(&leveler_provider::cache_path(home.path()));
    let b_identity = CacheIdentity::new(
        "custom",
        &server.base_url(),
        ProtocolKind::OpenAiChat,
        "model-b",
        Some("sk-test"),
    );
    assert_eq!(
        cache
            .lookup(&b_identity)
            .unwrap()
            .capabilities
            .max_output_tokens,
        Some(1_024)
    );
}

#[tokio::test]
async fn capability_update_survives_resume_and_keeps_the_replay_contract() {
    let _guard = guard().await;
    let home = tempfile::tempdir().unwrap();
    let server =
        MockServer::start(vec![sse_text("first answer"), sse_text("resumed answer")]).await;
    write_config(home.path(), &server.base_url(), "custom/deepseek-flash", "");
    let app = assemble(home.path());
    let model = ModelRef::new("custom", "deepseek-flash");
    let (client, session) = start_session(&app, model.clone()).await;
    let mut events = client.subscribe_session(&session);
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "remember me".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_turn_done(&mut events).await;

    // Capability discovery changes the window while the session is persisted.
    write_cache_entry(
        home.path(),
        "custom",
        &server.base_url(),
        "deepseek-flash",
        DiscoveredCapabilities {
            context_window: Some(512_000),
            max_output_tokens: Some(16_000),
            vision: Some(true),
            reasoning: Some(true),
            ..Default::default()
        },
        200,
    );
    let reloaded = app
        .reload_config(leveler_app::ReloadOrigin::Command, true)
        .await;
    assert!(matches!(reloaded, ReloadOutcome::Applied(_)));
    drop(client);
    drop(app);

    // A new Application generation (resume path) reopens the persisted session.
    let app2 = assemble(home.path());
    assert_eq!(
        app2.config_snapshot()
            .loaded
            .models
            .iter()
            .find(|m| m.profile.provider == "custom" && m.profile.id == "deepseek-flash")
            .unwrap()
            .profile
            .limits
            .context_window,
        512_000
    );
    let client2 = Arc::new(InProcessRuntimeClient::new(
        app2.clone(),
        model.clone(),
        PermissionProfile::Assisted,
        false,
    ));
    let mut events2 = client2.subscribe_session(&session);
    client2
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "and continue".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_turn_done(&mut events2).await;

    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    let resumed: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
    assert!(
        resumed["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == "assistant"
                && m["content"]
                    .as_str()
                    .is_some_and(|text| text.contains("first answer"))),
        "resumed history keeps the assistant turn: {resumed}"
    );
    assert!(
        resumed["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == "assistant" && m.get("reasoning_content").is_some()),
        "DeepSeek replay contract still carries the reasoning_content key: {resumed}"
    );
    assert!(
        resumed["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["content"]
                .as_str()
                .is_some_and(|text| text.contains("remember me"))),
        "original user constraint survives capability update and resume"
    );
}

#[tokio::test]
async fn identical_capability_refresh_does_not_publish_a_new_generation() {
    let _guard = guard().await;
    let home = tempfile::tempdir().unwrap();
    let server = MockServer::start_one(sse_text("unused")).await;
    write_config(home.path(), &server.base_url(), "custom/model-x", "");
    write_cache_entry(
        home.path(),
        "custom",
        &server.base_url(),
        "model-x",
        DiscoveredCapabilities {
            context_window: Some(200_000),
            max_output_tokens: Some(50_000),
            ..Default::default()
        },
        100,
    );
    let app = assemble(home.path());
    let before = app.config_snapshot();
    // Same capabilities fetched later: cache bytes change (timestamp), but the
    // resolved model is identical, so no generation is published.
    write_cache_entry(
        home.path(),
        "custom",
        &server.base_url(),
        "model-x",
        DiscoveredCapabilities {
            context_window: Some(200_000),
            max_output_tokens: Some(50_000),
            ..Default::default()
        },
        200,
    );
    let outcome = app
        .reload_config(leveler_app::ReloadOrigin::Watch, true)
        .await;
    assert!(
        matches!(outcome, ReloadOutcome::Unchanged { version } if version == before.version),
        "{outcome:?}"
    );
    let after = app.config_snapshot();
    assert_eq!(after.version, before.version);
    assert_eq!(Arc::as_ptr(&after.registry), Arc::as_ptr(&before.registry));
}

fn tool_call_tail(id: &str, name: &str, args: serde_json::Value) -> String {
    format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        serde_json::json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":id,
            "function":{"name":name,"arguments":args.to_string()}}]}}]}),
        serde_json::json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
    )
}

#[tokio::test]
async fn refreshed_smaller_window_compacts_the_next_turn_and_keeps_history() {
    let _guard = guard().await;
    let home = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![
        MockResponse::Sse {
            body: tool_call_tail("c-read-1", "read", serde_json::json!({"path": "big1.txt"})),
        },
        MockResponse::Sse {
            body: tool_call_tail("c-read-2", "read", serde_json::json!({"path": "big2.txt"})),
        },
        sse_text("read both"),
        // Next turn's normal compaction summary request.
        sse_text("SUMMARY: read both files"),
        // Next turn's folded main request.
        sse_text("final"),
    ])
    .await;
    write_config(home.path(), &server.base_url(), "custom/model-x", "");
    write_cache_entry(
        home.path(),
        "custom",
        &server.base_url(),
        "model-x",
        DiscoveredCapabilities {
            context_window: Some(200_000),
            max_output_tokens: Some(4_096),
            ..Default::default()
        },
        100,
    );
    let app = assemble(home.path());
    let workspace = home.path().join("workspace");
    std::fs::write(
        workspace.join("big1.txt"),
        format!(
            "BIG1-MARKER\n{}",
            "alpha beta gamma delta epsilon zeta eta theta\n".repeat(1600)
        ),
    )
    .unwrap();
    std::fs::write(
        workspace.join("big2.txt"),
        format!(
            "BIG2-MARKER\n{}",
            "iota kappa lambda mu nu xi omicron pi\n".repeat(1600)
        ),
    )
    .unwrap();
    let model = ModelRef::new("custom", "model-x");
    let (client, session) = start_session(&app, model.clone()).await;
    let mut events = client.subscribe_session(&session);
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "read both big files".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_turn_done(&mut events).await;
    let turn_one_bodies = server.request_bodies().await;
    assert_eq!(turn_one_bodies.len(), 3, "{turn_one_bodies:?}");
    for body in &turn_one_bodies {
        let parsed: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(parsed["model"], "model-x");
        assert_eq!(
            parsed["max_tokens"].as_u64(),
            Some(4_096),
            "first turn used the pre-refresh capability profile"
        );
    }

    // Discovery refresh lowers the window while the session is idle.
    write_cache_entry(
        home.path(),
        "custom",
        &server.base_url(),
        "model-x",
        DiscoveredCapabilities {
            context_window: Some(64_000),
            max_output_tokens: Some(1_024),
            ..Default::default()
        },
        200,
    );
    let outcome = app
        .reload_config(leveler_app::ReloadOrigin::Watch, true)
        .await;
    assert!(matches!(outcome, ReloadOutcome::Applied(_)), "{outcome:?}");

    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "summarize please".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_turn_done(&mut events).await;

    let bodies = server.request_bodies().await;
    assert_eq!(
        bodies.len(),
        5,
        "three turn-one requests plus compaction summary and folded request"
    );
    for body in &bodies[3..] {
        let parsed: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(parsed["model"], "model-x");
        assert_eq!(
            parsed["max_tokens"].as_u64(),
            Some(1_024),
            "next generation's output cap reaches the summary and folded request"
        );
    }
    assert!(
        bodies[3].contains("CONTEXT CHECKPOINT COMPACTION"),
        "the smaller discovered window triggers the normal compaction path: {}",
        &bodies[3][..bodies[3].len().min(400)]
    );
    assert!(
        bodies[4].contains("SUMMARY: read both files"),
        "the folded request carries the summary"
    );
    assert!(
        bodies[4].contains(leveler_model::COMPACTION_BREADCRUMB_MARKER),
        "the folded request carries the normal compaction breadcrumb"
    );
    assert!(
        !bodies[4].contains("BIG1-MARKER"),
        "older tool result was folded out"
    );
    assert!(
        bodies[4].contains("big1.txt") && bodies[4].contains("big2.txt"),
        "tool-result file references survive compaction provenance"
    );
    assert!(
        bodies[4].contains("read both big files"),
        "the original user request survives compaction"
    );
    assert!(
        bodies[4].contains("summarize please"),
        "the new user request survives compaction"
    );
}

#[tokio::test]
async fn larger_discovered_window_lowers_pressure_and_updates_output_budget() {
    use leveler_agent::coding::policy::ResolvedContextPolicy;

    let _guard = guard().await;
    let home = tempfile::tempdir().unwrap();
    let server = MockServer::start_one(sse_text("unused")).await;
    write_config(home.path(), &server.base_url(), "custom/model-x", "");
    write_cache_entry(
        home.path(),
        "custom",
        &server.base_url(),
        "model-x",
        DiscoveredCapabilities {
            context_window: Some(32_768),
            max_output_tokens: Some(1_024),
            ..Default::default()
        },
        100,
    );
    let app = assemble(home.path());
    let snapshot = app.config_snapshot();
    let profile = &snapshot
        .loaded
        .models
        .iter()
        .find(|m| m.profile.id == "model-x")
        .unwrap()
        .profile;
    let small_policy = ResolvedContextPolicy::resolve(&profile.limits, 0, 0, 95);
    assert!(
        small_policy.pressure_threshold < 20_000,
        "a 32K window folds before 20K tokens: {}",
        small_policy.pressure_threshold
    );
    assert_eq!(small_policy.effective_output_budget(1_000), Ok(1_024));
    // A projected input larger than the window is a typed shortfall, never a
    // negative/overflowed budget.
    assert!(small_policy.effective_output_budget(100_000).is_err());

    write_cache_entry(
        home.path(),
        "custom",
        &server.base_url(),
        "model-x",
        DiscoveredCapabilities {
            context_window: Some(200_000),
            max_output_tokens: Some(50_000),
            ..Default::default()
        },
        200,
    );
    let outcome = app
        .reload_config(leveler_app::ReloadOrigin::Watch, true)
        .await;
    assert!(matches!(outcome, ReloadOutcome::Applied(_)));
    let snapshot = app.config_snapshot();
    let profile = &snapshot
        .loaded
        .models
        .iter()
        .find(|m| m.profile.id == "model-x")
        .unwrap()
        .profile;
    let large_policy = ResolvedContextPolicy::resolve(&profile.limits, 0, 0, 95);
    assert!(
        large_policy.pressure_threshold > 20_000,
        "the expanded window no longer folds a 20K history: {}",
        large_policy.pressure_threshold
    );
    assert!(large_policy.pressure_threshold > small_policy.pressure_threshold);
    assert_eq!(large_policy.effective_output_budget(1_000), Ok(50_000));
    // max_output=50000 is a per-request ceiling; input near the window shrinks
    // the allowance instead of double-deducting it.
    let near_window = large_policy.effective_output_budget(190_000).unwrap();
    assert!(near_window > 0 && near_window < 50_000, "{near_window}");
}

async fn context_snapshots(app: &Arc<Application>, session: &SessionId) -> Vec<Vec<Message>> {
    let db = app.open_database().await.unwrap();
    leveler_storage::EventRepository::new(&db)
        .load(session)
        .await
        .unwrap()
        .into_iter()
        .filter_map(
            |row| match leveler_engine::EngineEvent::from_payload(&row.payload) {
                Ok(leveler_engine::EngineEvent::ContextSnapshot { messages, .. }) => Some(messages),
                _ => None,
            },
        )
        .collect()
}

/// A working set read before one process exits is still valid after a restart:
/// the next fold re-emits the persisted entries, re-validates each against the
/// file on disk (changed / removed are marked stale), keeps the user's task
/// and constraints, and never re-injects the file bodies.
#[tokio::test]
async fn resumed_session_revalidates_persisted_working_set_after_restart() {
    let _guard = guard().await;
    let home = tempfile::tempdir().unwrap();
    let server = MockServer::start(vec![
        MockResponse::Sse {
            body: tool_call_tail("c-a", "read", serde_json::json!({"path": "a.txt"})),
        },
        MockResponse::Sse {
            body: tool_call_tail("c-b", "read", serde_json::json!({"path": "b.txt"})),
        },
        MockResponse::Sse {
            body: tool_call_tail("c-g", "read", serde_json::json!({"path": "g.txt"})),
        },
        // The three reads cross the 31K window's soft boundary (reliable
        // context = 15.5K), so the fold summary follows the third read while
        // a, b and g are still in the working set.
        sse_text("SUMMARY: read a, b and g"),
        sse_text("phase one done"),
    ])
    .await;
    write_config(home.path(), &server.base_url(), "custom/model-x", "");
    write_cache_entry(
        home.path(),
        "custom",
        &server.base_url(),
        "model-x",
        DiscoveredCapabilities {
            context_window: Some(31_000),
            max_output_tokens: Some(1_024),
            ..Default::default()
        },
        100,
    );
    let workspace = home.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let body = "alpha beta gamma delta epsilon zeta eta theta\n".repeat(140);
    std::fs::write(workspace.join("a.txt"), format!("MARKER_A\n{body}")).unwrap();
    std::fs::write(workspace.join("b.txt"), format!("MARKER_B\n{body}")).unwrap();
    std::fs::write(workspace.join("g.txt"), format!("MARKER_G\n{body}")).unwrap();

    let app = assemble(home.path());
    let model = ModelRef::new("custom", "model-x");
    let (client, session) = start_session(&app, model.clone()).await;
    let mut events = client.subscribe_session(&session);
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "Read a.txt, b.txt and g.txt. Constraint: never modify any file.".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_turn_done(&mut events).await;

    let first_snapshots = context_snapshots(&app, &session).await;
    let first = first_snapshots
        .last()
        .expect("phase one compaction persisted a folded snapshot");
    let first_facts = first
        .iter()
        .find(|message| {
            message.role == Role::System
                && message
                    .text_content()
                    .contains(leveler_context::WORKING_SET_REFERENCES_MARKER)
        })
        .expect("first folded snapshot carries working-set references")
        .text_content();
    assert!(first_facts.contains("a.txt"), "{first_facts}");
    assert!(first_facts.contains("b.txt"), "{first_facts}");
    assert!(
        first_facts.contains("unchanged since read"),
        "{first_facts}"
    );
    assert!(
        !first_facts.contains("alpha beta gamma delta")
            && !first_facts.contains("alpha beta gamma delta\nalpha"),
        "working-set references carry metadata and a bounded preview, never the file body: {first_facts}"
    );
    assert!(
        first_facts.contains("preview: L1 MARKER_A")
            && first_facts.contains("preview: L1 MARKER_B"),
        "the bounded heading preview is the only body text carried: {first_facts}"
    );
    // Exit the process (drop the app/client) and change the workspace.
    drop(client);
    drop(events);
    drop(app);
    std::fs::write(
        workspace.join("a.txt"),
        format!("MARKER_A\nCHANGED\n{body}"),
    )
    .unwrap();
    std::fs::remove_file(workspace.join("b.txt")).unwrap();
    write_cache_entry(
        home.path(),
        "custom",
        &server.base_url(),
        "model-x",
        DiscoveredCapabilities {
            context_window: Some(24_000),
            max_output_tokens: Some(1_024),
            ..Default::default()
        },
        200,
    );
    server.clear().await;
    server.push(sse_text("SUMMARY2: resumed")).await;
    server.push(sse_text("phase two done")).await;
    // A new process generation with a tighter quality boundary (user override)
    // folds the resumed context before its first request.
    write_config(
        home.path(),
        &server.base_url(),
        "custom/model-x",
        "[models.\"model-x\"]\nprovider = \"custom\"\nreliable_context = 3000\n",
    );

    let app2 = assemble(home.path());
    let client2 = Arc::new(InProcessRuntimeClient::new(
        app2.clone(),
        model.clone(),
        PermissionProfile::Assisted,
        false,
    ));
    let mut events2 = client2.subscribe_session(&session);
    client2
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "Continue after restart.".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    wait_turn_done(&mut events2).await;

    let all_snapshots = context_snapshots(&app2, &session).await;
    let resumed = all_snapshots
        .last()
        .expect("resumed turn persisted a folded snapshot");
    assert!(
        all_snapshots.len() >= 2,
        "the resumed turn folded again: {} snapshots",
        all_snapshots.len()
    );
    let resumed_facts = resumed
        .iter()
        .find(|message| {
            message.role == Role::System
                && message
                    .text_content()
                    .contains(leveler_context::WORKING_SET_REFERENCES_MARKER)
        })
        .expect("resumed snapshot carries working-set references")
        .text_content();
    assert!(
        resumed_facts.contains("a.txt") && resumed_facts.contains("changed since read"),
        "a modified file's old entry must be marked stale: {resumed_facts}"
    );
    assert!(
        resumed_facts.contains("b.txt") && resumed_facts.contains("removed or unavailable"),
        "a deleted file's old entry must be marked stale: {resumed_facts}"
    );
    assert!(
        !resumed_facts.contains("alpha beta gamma delta"),
        "no file body is re-injected to restore the working set: {resumed_facts}"
    );
    let all_text = resumed
        .iter()
        .map(Message::text_content)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        all_text.contains("Read a.txt, b.txt and g.txt. Constraint: never modify any file."),
        "the user's task and constraint survive the restart: {all_text}"
    );
    assert!(
        all_text.contains("Continue after restart."),
        "the resumed user message is present: {all_text}"
    );
    assert!(
        all_text.contains(leveler_model::COMPACTION_BREADCRUMB_MARKER),
        "the fold breadcrumb survives: {all_text}"
    );
    let db = app2.open_database().await.unwrap();
    let ledgers: Vec<leveler_model::CompactionLedger> = leveler_storage::EventRepository::new(&db)
        .load(&session)
        .await
        .unwrap()
        .into_iter()
        .filter_map(
            |row| match leveler_engine::EngineEvent::from_payload(&row.payload) {
                Ok(leveler_engine::EngineEvent::ContextCompaction { ledger }) => Some(ledger),
                _ => None,
            },
        )
        .collect();
    assert!(
        ledgers.len() >= 2,
        "both the in-turn fold and the resume-time fold persisted a ledger fact: {ledgers:?}"
    );
    let resumed_ledger = ledgers.last().unwrap();
    assert_eq!(
        resumed_ledger.trigger,
        leveler_model::CompactionTrigger::Soft
    );
    assert_eq!(
        resumed_ledger.outcome,
        leveler_model::CompactionOutcome::Committed
    );
    assert_eq!(resumed_ledger.provider.as_deref(), Some("custom"));
    assert_eq!(resumed_ledger.model.as_deref(), Some("model-x"));
    assert!(
        resumed_ledger.config_generation.is_some(),
        "resume-time ledger records the configuration generation: {resumed_ledger:?}"
    );
    assert!(
        resumed_ledger.compaction_input_tokens.is_some(),
        "resume-time ledger records measured briefing usage: {resumed_ledger:?}"
    );
}

/// Explicit user limit overrides win over discovered capabilities, clearing
/// them restores inheritance, and the resolved policy (and registry
/// generation) follows the same single resolver for the next request.
#[tokio::test]
async fn explicit_user_limits_override_discovery_and_clearing_restores_inheritance() {
    use leveler_agent::coding::policy::ResolvedContextPolicy;

    let _guard = guard().await;
    let home = tempfile::tempdir().unwrap();
    let server = MockServer::start_one(sse_text("unused")).await;
    write_config(
        home.path(),
        &server.base_url(),
        "custom/model-x",
        "[models.\"model-x\"]\nprovider = \"custom\"\ncontext_window = 32000\nmax_output_tokens = 2048\n",
    );
    write_cache_entry(
        home.path(),
        "custom",
        &server.base_url(),
        "model-x",
        DiscoveredCapabilities {
            context_window: Some(200_000),
            max_output_tokens: Some(8_000),
            ..Default::default()
        },
        100,
    );
    let app = assemble(home.path());
    let overridden = app
        .config_snapshot()
        .loaded
        .models
        .iter()
        .find(|m| m.profile.id == "model-x")
        .unwrap()
        .profile
        .clone();
    assert_eq!(overridden.limits.context_window, 32_000);
    assert_eq!(overridden.limits.max_output_tokens, 2_048);
    assert_eq!(overridden.limits.reliable_context, 16_000);
    assert_eq!(
        overridden.limits.limits_source,
        leveler_model::ContextLimitSource::DefaultReliable
    );
    assert_eq!(
        app.config_snapshot()
            .loaded
            .model_provenance
            .get("custom/model-x")
            .unwrap()
            .source("context_window")
            .label(),
        "USER_OVERRIDE"
    );
    let policy = ResolvedContextPolicy::resolve(&overridden.limits, 2_048, 0, 95);
    assert_eq!(policy.pressure_threshold, 16_000);
    assert_eq!(policy.effective_output_budget(1_000), Ok(2_048));
    assert_eq!(app.config_snapshot().registry.generation(), Some(1));

    // Clearing the override restores the discovered capability values.
    write_config(home.path(), &server.base_url(), "custom/model-x", "");
    let reloaded = app
        .reload_config(leveler_app::ReloadOrigin::Command, true)
        .await;
    assert!(
        matches!(reloaded, ReloadOutcome::Applied(_)),
        "{reloaded:?}"
    );
    let restored = app
        .config_snapshot()
        .loaded
        .models
        .iter()
        .find(|m| m.profile.id == "model-x")
        .unwrap()
        .profile
        .clone();
    assert_eq!(restored.limits.context_window, 200_000);
    assert_eq!(restored.limits.max_output_tokens, 8_000);
    assert_eq!(restored.limits.reliable_context, 100_000);
    assert_eq!(
        app.config_snapshot()
            .loaded
            .model_provenance
            .get("custom/model-x")
            .unwrap()
            .source("context_window")
            .label(),
        "PROVIDER_DISCOVERY"
    );
    let restored_policy = ResolvedContextPolicy::resolve(&restored.limits, 8_000, 0, 95);
    assert!(restored_policy.pressure_threshold > policy.pressure_threshold);
    assert_eq!(restored_policy.effective_output_budget(1_000), Ok(8_000));
    assert_eq!(app.config_snapshot().version, 2);
    assert_eq!(app.config_snapshot().registry.generation(), Some(2));
}

/// An impossible explicit combination is rejected at configuration time with a
/// diagnostic naming both fields — never a provider 400 later.
#[tokio::test]
async fn invalid_user_limit_combination_is_a_config_error() {
    let _guard = guard().await;
    let home = tempfile::tempdir().unwrap();
    write_config(
        home.path(),
        "http://127.0.0.1:9",
        "custom/model-x",
        "[models.\"model-x\"]\nprovider = \"custom\"\ncontext_window = 4096\nmax_output_tokens = 8192\n",
    );
    isolate_home(home.path());
    let workspace = home.path().join("workspace");
    std::fs::create_dir_all(workspace.join(".leveler")).unwrap();
    std::fs::write(workspace.join(".leveler/config.yaml"), "").unwrap();
    let layout = Layout::from_parts(
        workspace,
        home.path().join("configs"),
        home.path().join("state"),
    );
    let error = match Application::assemble(layout) {
        Ok(_) => panic!("an impossible limit declaration must fail configuration loading"),
        Err(error) => error.to_string(),
    };
    assert!(
        error.contains("max_output_tokens") && error.contains("context_window"),
        "the diagnostic names the conflicting fields: {error}"
    );
}
