//! MSM language behavior: generated memory filenames/bodies follow the task
//! language (Chinese content keeps a Chinese stem under stable English
//! category directories), and existing Vault notes are never renamed or
//! translated when configuration language changes.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use leveler_app::Application;
use leveler_app::config_manager::ReloadOrigin;
use leveler_mindspace::{MindSpaceConfig, SpaceKind, init_space};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};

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
auto_dream = false
dream_min_pending = 99
idle_secs = 3600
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

fn has_chinese(text: &str) -> bool {
    text.chars()
        .any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch))
}

fn vault_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "md") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn language_snapshot_and_existing_notes_stable_across_config_switch() {
    unsafe {
        std::env::remove_var("LEVELER_LANG");
    }
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    let root = tempfile::Builder::new()
        .prefix("mindspace-language-")
        .tempdir_in(&target_tmp)
        .unwrap();
    let workspace = root.path().join("repo");
    std::fs::create_dir_all(&workspace).unwrap();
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
    write_config(&home, "zh");
    let ms_config =
        MindSpaceConfig::for_paths(home.join("mindspace/vault"), home.join("mindspace/state"));
    let space = init_space(&ms_config, "Language", SpaceKind::Personal).unwrap();
    let workspace_key = format!(
        "codeleveler:{}",
        leveler_app::memory::workspace::workspace_dir_name(&workspace)
    );
    leveler_mindspace::StateStore::open_existing(&ms_config.state_db_path())
        .unwrap()
        .bind_workspace(&workspace_key, &space.space_id)
        .unwrap();
    let layout = Layout::from_parts(workspace, home.join("configs"), home.join("state"));
    let app = Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let model = ModelRef::new("mock", "m");
    let session = app.create_session(&model, "language test").await.unwrap();

    assert_eq!(app.knowledge_output_language(), "zh");
    assert_eq!(app.knowledge_route_detail()["output_language"], "zh");
    assert_eq!(app.knowledge_route_detail()["vault_layout"], "english");

    // 1. A zh turn captures into Vault: Chinese filename/body under a stable
    //    English directory tree.
    server.push(text_response("确认")).await;
    server
        .push(capture_response(
            "项目使用 SQLite 保存持久状态。",
            "存储",
            &["SQLite"],
        ))
        .await;
    // Submit through the in-process client.
    let client = Arc::new(leveler_app::InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    {
        use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
        let mut rx = client.subscribe();
        client
            .send(ClientCommand::SubmitMessage {
                session_id: session.clone(),
                content: "我们用什么数据库存储状态？".into(),
                attachments: vec![],
            })
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, rx.recv()).await {
                Ok(Ok(RuntimeEvent::TurnAnswered)) | Ok(Ok(RuntimeEvent::TurnCompleted)) => break,
                Ok(Ok(_)) => continue,
                other => panic!("turn did not settle: {other:?}"),
            }
        }
        client
            .send(ClientCommand::FlushMemory {
                session_id: session.clone(),
                query_id: None,
            })
            .await
            .unwrap();
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, rx.recv()).await {
                Ok(Ok(RuntimeEvent::MemoryActionFinished { result, .. })) => {
                    assert!(result.ok, "flush failed: {result:?}");
                    break;
                }
                Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                    continue;
                }
                other => panic!("flush did not settle: {other:?}"),
            }
        }
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let zh_note = loop {
        let files = vault_files(&ms_config.vault_path.join("06-Memory"));
        if let Some(path) = files.iter().find(|path| {
            std::fs::read_to_string(path)
                .is_ok_and(|text| text.contains("项目使用 SQLite 保存持久状态。"))
        }) {
            break path.clone();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "zh capture did not materialize into 06-Memory"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    let relative = zh_note
        .strip_prefix(&ms_config.vault_path)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    assert!(
        relative.starts_with("06-Memory/Projects/") && relative.contains("/Decisions/"),
        "stable English directory tree: {relative}"
    );
    let file_name = zh_note.file_name().unwrap().to_string_lossy();
    assert!(
        has_chinese(&file_name),
        "zh content keeps a Chinese filename: {relative}"
    );
    let zh_text = std::fs::read_to_string(&zh_note).unwrap();
    assert!(
        zh_text.contains("项目使用 SQLite 保存持久状态。"),
        "{zh_text}"
    );
    assert!(zh_text.contains("mkp_type: memory"), "{zh_text}");

    // 2. Switching config language to en keeps the existing zh note intact.
    write_config(&home, "en");
    let outcome = app.reload_config(ReloadOrigin::Command, true).await;
    assert!(matches!(
        outcome,
        leveler_app::config_manager::ReloadOutcome::Applied(_)
    ));
    assert_eq!(app.knowledge_output_language(), "en");
    assert!(zh_note.is_file());
    let service =
        leveler_mindspace::MindSpaceService::open_existing(&ms_config, Some(&space.space_id))
            .unwrap();
    let before = service
        .get_node(&relative)
        .unwrap_or_else(|error| panic!("existing zh note lookup failed: {error}"));

    // Next English remember writes an English filename while zh stays intact.
    let remembered = app
        .memory()
        .remember_in_scope_for_session(
            Some(session.as_str()),
            "global",
            Some("preferences"),
            "The project stores durable state in SQLite.",
            None,
        )
        .await
        .unwrap()
        .expect("remember outcome");
    let en_path = remembered.to_string_lossy().replace('\\', "/");
    assert!(
        en_path.starts_with("06-Memory/Preferences/") && !has_chinese(&en_path),
        "en content writes an English filename: {en_path}"
    );
    let after = service.get_node(&relative).unwrap();
    assert_eq!(after.node_id, before.node_id);
    assert_eq!(after.path, before.path);
    assert_eq!(after.current_revision_id, before.current_revision_id);
    assert_eq!(
        std::fs::read_to_string(&zh_note).unwrap(),
        zh_text,
        "existing zh note bytes are untouched by language change"
    );
}
