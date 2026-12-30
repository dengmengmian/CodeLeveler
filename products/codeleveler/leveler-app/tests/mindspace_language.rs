//! Language configuration for MindSpace generated filenames/body.
//!
//! Uses an immutable task snapshot resolved via the existing CodeLeveler
//! language rules (`LEVELER_LANG` > config `lang` > system > zh), and verifies
//! existing notes are never renamed/translated when the language changes.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use leveler_app::Application;
use leveler_app::InProcessRuntimeClient;
use leveler_app::config_manager::ReloadOrigin;
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_core::SessionId;
use leveler_execution::PermissionProfile;
use leveler_mindspace::model::ProposalState;
use leveler_mindspace::proposal::{CommitOutcome, decide_proposal};
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, SpaceKind, init_space};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};

fn fixture_root() -> tempfile::TempDir {
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    tempfile::Builder::new()
        .prefix("mindspace-language-")
        .tempdir_in(&target_tmp)
        .unwrap()
}

fn write_config(home: &Path, lang: &str) {
    std::fs::create_dir_all(home).unwrap();
    std::fs::write(
        home.join("config.toml"),
        format!(
            r#"
lang = "{lang}"

[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"

[mindspace]
enabled = true
vault_path = "mindspace/vault"
state_path = "mindspace/state"
auto_capture = true
auto_dream = true
dream_min_pending = 1
idle_secs = 120
recall_limit = 6
recall_max_bytes = 6144
"#
        ),
    )
    .unwrap();
}

fn text_response(content: &str) -> MockResponse {
    let frame = serde_json::json!({
        "choices": [{"delta": {"content": content}, "finish_reason": "stop"}]
    })
    .to_string();
    MockResponse::sse(&[&frame])
}

fn capture_response(statement: &str, topic: &str, keywords: &[&str]) -> MockResponse {
    let arguments = serde_json::json!({
        "outcome": "observations",
        "observations": [{
            "type": "project",
            "topic_hint": topic,
            "statement": statement,
            "keywords": keywords,
            "aliases": [],
            "body": null
        }]
    });
    MockResponse::SilentThenJson {
        silent_ms: 0,
        body: serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_language_capture",
                        "type": "function",
                        "function": {
                            "name": "record_memory_observations",
                            "arguments": arguments.to_string()
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        })
        .to_string(),
    }
}

fn organizer_response(items: serde_json::Value, silent_ms: u64) -> MockResponse {
    MockResponse::SilentThenJson {
        silent_ms,
        body: serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_language_organizer",
                        "type": "function",
                        "function": {
                            "name": "record_mindspace_proposals",
                            "arguments": serde_json::json!({"items": items}).to_string()
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        })
        .to_string(),
    }
}

struct Harness {
    root: tempfile::TempDir,
    home: PathBuf,
    ms_config: MindSpaceConfig,
    space_id: String,
    server: MockServer,
    app: Arc<Application>,
    client: Arc<InProcessRuntimeClient>,
    session: SessionId,
    model: ModelRef,
}

async fn harness(lang: &str) -> Harness {
    unsafe {
        std::env::remove_var("LEVELER_LANG");
    }
    let root = fixture_root();
    let workspace = root.path().to_path_buf();
    let home = root.path().join("home");
    std::fs::create_dir_all(home.join("configs/providers")).unwrap();
    std::fs::create_dir_all(home.join("configs/models")).unwrap();
    let server = MockServer::start(vec![]).await;
    std::fs::write(
        home.join("configs/providers/mock.yaml"),
        format!(
            "id: mock\nprotocol: openai_chat\nbase_url: {}\n",
            server.base_url()
        ),
    )
    .unwrap();
    std::fs::write(
        home.join("configs/models/m.yaml"),
        r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: false }
limits: { context_window: 131072, reliable_context: 65536, max_output_tokens: 4096, max_tool_schema_bytes: 65536, max_parallel_tool_calls: 1 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
"#,
    )
    .unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", &home);
    }
    write_config(&home, lang);
    let ms_config = MindSpaceConfig::for_paths(
        root.path().join("mindspace/vault"),
        root.path().join("mindspace/state"),
    );
    let space = init_space(&ms_config, "Language", SpaceKind::Personal).unwrap();
    let workspace_key = format!(
        "codeleveler:{}",
        leveler_app::memory::workspace::workspace_dir_name(&workspace)
    );
    leveler_mindspace::StateStore::open_existing(&ms_config.state_db_path())
        .unwrap()
        .bind_workspace(&workspace_key, &space.space_id)
        .unwrap();
    let layout = Layout::from_parts(workspace, home.join("configs"), root.path().join("state"));
    let app = Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let model = ModelRef::new("mock", "m");
    let session = app.create_session(&model, "language test").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        PermissionProfile::Assisted,
        false,
    ));
    Harness {
        root,
        home,
        ms_config,
        space_id: space.space_id,
        server,
        app,
        client,
        session,
        model,
    }
}

impl Harness {
    fn service(&self) -> MindSpaceService {
        MindSpaceService::open_existing(&self.ms_config, Some(&self.space_id)).unwrap()
    }
    fn vault_file(&self, relative: &str) -> PathBuf {
        self.ms_config.vault_path.join(relative)
    }
    async fn submit(&self, session: &SessionId, content: &str) {
        let mut rx = self.client.subscribe();
        self.client
            .send(ClientCommand::SubmitMessage {
                session_id: session.clone(),
                content: content.to_owned(),
                attachments: vec![],
            })
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, rx.recv()).await {
                Ok(Ok(RuntimeEvent::TurnAnswered))
                | Ok(Ok(RuntimeEvent::TurnCompleted))
                | Ok(Ok(RuntimeEvent::TurnCompletedWithWarnings { .. })) => return,
                Ok(Ok(RuntimeEvent::TurnFailed { error, .. })) => {
                    panic!("turn failed: {error}")
                }
                Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                    continue;
                }
                other => panic!("turn did not settle: {other:?}"),
            }
        }
    }
    async fn wait_for_dream(&self) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            let activity = self.app.mindspace_activity_json(self.session.as_str());
            if activity.get("last_dream_at").is_some_and(|v| !v.is_null()) {
                return;
            }
            if activity.get("kind").and_then(|v| v.as_str()) == Some("failed")
                && activity.get("last_error").is_some()
            {
                panic!("Dream failed: {activity}");
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "dream did not finish: {activity}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn language_snapshot_zh_en_env_override_and_existing_notes_stable() {
    let harness = harness("zh").await;
    assert_eq!(harness.app.knowledge_output_language(), "zh");
    assert_eq!(
        harness.app.knowledge_route_detail()["output_language"],
        "zh"
    );
    assert_eq!(
        harness.app.knowledge_route_detail()["vault_layout"],
        "english"
    );

    // 1. zh config generates a Chinese filename/body under English directories.
    let zh_evidence =
        "observations/_inbox/00000000-0000-0000-0000-000000000000__t000001-000001__n000.md"
            .replace(
                "00000000-0000-0000-0000-000000000000",
                &harness.session.as_str().to_ascii_lowercase(),
            );
    harness.server.push(text_response("确认")).await;
    harness
        .server
        .push(capture_response(
            "项目使用 SQLite 保存持久状态。",
            "存储",
            &["SQLite"],
        ))
        .await;
    harness
        .server
        .push(organizer_response(
            serde_json::json!([{
                "decision": "create_new",
                "category": "knowledge",
                "title": "数据库选型",
                "filename": "数据库选型",
                "content": "项目使用 SQLite 保存持久状态。",
                "evidence": [zh_evidence]
            }]),
            0,
        ))
        .await;
    harness
        .submit(&harness.session, "我们用什么数据库存储状态？")
        .await;
    harness.wait_for_dream().await;
    let service = harness.service();
    let zh_proposal = service
        .state()
        .list_proposals(&harness.space_id, None)
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(zh_proposal.state, ProposalState::Pending);
    let zh_change = serde_json::to_string(&zh_proposal.changes).unwrap();
    assert!(
        zh_change.contains("03-Knowledge/数据库选型.md"),
        "zh generated path is Chinese filename in English directory: {zh_change}"
    );
    assert!(!zh_change.contains("03-知识"), "{zh_change}");
    decide_proposal(
        service.state(),
        &harness.space_id,
        &zh_proposal.proposal_id,
        &zh_proposal.content_hash,
        leveler_mindspace::model::DecisionAction::Approve,
        "usr_local",
        None,
        &leveler_mindspace::model::now_utc_rfc3339(),
    )
    .unwrap();
    let CommitOutcome::Applied { .. } = service.commit_proposal(&zh_proposal.proposal_id).unwrap()
    else {
        panic!("zh proposal commit");
    };
    assert!(harness.vault_file("03-Knowledge/数据库选型.md").is_file());

    // 2. Existing zh note is not renamed or translated when config switches to en.
    write_config(&harness.home, "en");
    let outcome = harness.app.reload_config(ReloadOrigin::Command, true).await;
    assert!(matches!(
        outcome,
        leveler_app::config_manager::ReloadOutcome::Applied(_)
    ));
    assert_eq!(harness.app.knowledge_output_language(), "en");
    assert!(harness.vault_file("03-Knowledge/数据库选型.md").is_file());
    let existing = service.get_node("03-Knowledge/数据库选型.md").unwrap();
    let existing_path = existing.path.clone();
    let existing_revision = existing.current_revision_id.clone();

    // Next English task generates an English note while the zh note stays intact.
    let second = harness
        .app
        .create_session(&harness.model, "language en")
        .await
        .unwrap();
    let en_evidence =
        "observations/_inbox/00000000-0000-0000-0000-000000000000__t000001-000001__n000.md"
            .replace(
                "00000000-0000-0000-0000-000000000000",
                &second.as_str().to_ascii_lowercase(),
            );
    harness.server.push(text_response("Done.")).await;
    harness
        .server
        .push(capture_response(
            "The project stores durable state in SQLite.",
            "Storage",
            &["SQLite"],
        ))
        .await;
    harness
        .server
        .push(organizer_response(
            serde_json::json!([{
                "decision": "create_new",
                "category": "knowledge",
                "title": "Durable storage",
                "filename": "durable-storage",
                "content": "The project stores durable state in SQLite.",
                "evidence": [en_evidence]
            }]),
            0,
        ))
        .await;
    harness.submit(&second, "What stores durable state?").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let proposals = service
            .state()
            .list_proposals(&harness.space_id, None)
            .unwrap();
        if proposals.len() >= 2 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "en proposal not created: {:?}",
            harness.app.mindspace_activity_json(second.as_str())
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        !harness
            .vault_file("03-Knowledge/durable-storage.md")
            .is_file()
    );
    let en_proposal = service
        .state()
        .list_proposals(&harness.space_id, None)
        .unwrap()
        .into_iter()
        .find(|proposal| proposal.proposal_id != zh_proposal.proposal_id)
        .unwrap();
    let en_change = serde_json::to_string(&en_proposal.changes).unwrap();
    assert!(
        en_change.contains("03-Knowledge/durable-storage.md"),
        "{en_change}"
    );
    let still_existing = service.get_node("03-Knowledge/数据库选型.md").unwrap();
    assert_eq!(still_existing.node_id, existing.node_id);
    assert_eq!(still_existing.path, existing_path);
    assert_eq!(still_existing.current_revision_id, existing_revision);

    // 3. Mid-task config change: Dream captures `en` before the provider call.
    // (The LEVELER_LANG > config > system > zh environment rule is covered by
    // the pure `language::tests` resolver tests using an injected environment.
    // The process snapshot is fixed at startup, so it cannot be mutated here.)
    write_config(&harness.home, "en");
    let _ = harness.app.reload_config(ReloadOrigin::Command, true).await;
    assert_eq!(harness.app.knowledge_output_language(), "en");
    let third = harness
        .app
        .create_session(&harness.model, "language snapshot")
        .await
        .unwrap();
    let third_evidence =
        "observations/_inbox/00000000-0000-0000-0000-000000000000__t000001-000001__n000.md"
            .replace(
                "00000000-0000-0000-0000-000000000000",
                &third.as_str().to_ascii_lowercase(),
            );
    let statement = "The watcher uses debounce for file events.";
    harness.server.push(text_response("Done.")).await;
    harness
        .server
        .push(capture_response(statement, "Watcher", &["watcher"]))
        .await;
    harness
        .server
        .push(organizer_response(
            serde_json::json!([{
                "decision": "create_new",
                "category": "knowledge",
                "title": "Watcher debounce",
                "filename": "watcher-debounce",
                "content": statement,
                "evidence": [third_evidence]
            }]),
            1_200,
        ))
        .await;
    let requests_before_third = harness.server.request_bodies().await.len();
    harness
        .submit(&third, "How does the watcher coalesce events?")
        .await;
    // Wait until the delayed Dream request is in flight, then change config.
    // Capture waits for the 25s quiet window before Dream can start.
    let request_deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        // Other background requests can reach the shared server. Only this
        // observation in an organizer request proves Dream took its snapshot.
        let requests = harness.server.request_bodies().await;
        if requests.len() >= requests_before_third + 3
            && requests[requests_before_third..]
                .iter()
                .any(|body| body.contains("record_mindspace_proposals") && body.contains(statement))
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < request_deadline,
            "Dream request never started"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    write_config(&harness.home, "zh");
    let outcome = harness.app.reload_config(ReloadOrigin::Command, true).await;
    assert!(matches!(
        outcome,
        leveler_app::config_manager::ReloadOutcome::Applied(_)
    ));
    assert_eq!(harness.app.knowledge_output_language(), "zh");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let proposals = service
            .state()
            .list_proposals(&harness.space_id, None)
            .unwrap();
        if proposals.len() >= 3 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "in-flight en snapshot Dream did not finish: {:?}",
            harness.app.mindspace_activity_json(third.as_str())
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let snapshot_proposal = service
        .state()
        .list_proposals(&harness.space_id, None)
        .unwrap()
        .into_iter()
        .find(|proposal| {
            serde_json::to_string(&proposal.changes)
                .unwrap()
                .contains("watcher-debounce.md")
        })
        .expect("in-flight Dream used the en snapshot");
    assert_eq!(snapshot_proposal.state, ProposalState::Pending);
    let activity_deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let activity = loop {
        let activity = harness.app.mindspace_activity_json(third.as_str());
        if activity["last_plan_decisions"].is_object() {
            break activity;
        }
        assert!(
            tokio::time::Instant::now() < activity_deadline,
            "activity did not record the plan summary: {activity}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(
        activity["last_plan_decisions"]["language"], "en",
        "{activity}"
    );
    assert_eq!(
        activity["last_plan_decisions"]["prompt_version"],
        "knowledge-organizer-v1"
    );
    assert_eq!(
        activity["last_plan_decisions"]["evolution_prompt_version"],
        "knowledge-evolution-v1"
    );
    let _ = &harness.root;
}
