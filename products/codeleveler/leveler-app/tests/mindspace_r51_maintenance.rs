//! R5.1 Desktop-facing Runtime maintenance contracts: controlled backend
//! cutover/rollback, consistent backup/verify/restore through the typed
//! command surface, and the Provider usage ledger projection.
//!
//! One isolated HOME keeps the global config file, state directory and
//! MindSpace Vault under one disposable root so the cutover writer and the
//! running ConfigManager read the same `config.toml`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{
    ClientCommand, InteractiveRuntimeClient, RuntimeEvent, UiMindSpaceCutoverDirection,
};
use leveler_core::SessionId;
use leveler_execution::PermissionProfile;
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, SpaceKind, init_space};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_storage::{ModelCallKind, ModelRequestRecord, ModelRequestRepository};
use leveler_test_support::MockServer;

fn write_global_config(root: &std::path::Path, enabled: bool, space_id: &str) {
    let text = format!(
        r#"
lang = "en"

[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"

[mindspace]
enabled = {enabled}
vault_path = "mindspace/vault"
state_path = "mindspace/state"
space_id = "{space_id}"
auto_capture = false
auto_dream = false
dream_min_pending = 99
idle_secs = 3600
recall_limit = 5
recall_max_bytes = 4096
"#
    );
    std::fs::write(root.join("config.toml"), text).unwrap();
}

async fn next_event_matching<F>(
    rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    mut predicate: F,
) -> RuntimeEvent
where
    F: FnMut(&RuntimeEvent) -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(event)) => {
                if predicate(&event) {
                    return event;
                }
            }
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("expected runtime event did not arrive: {other:?}"),
        }
    }
}

fn usage_record(
    id: &str,
    session: &SessionId,
    kind: ModelCallKind,
    input: u64,
    output: u64,
) -> ModelRequestRecord {
    ModelRequestRecord {
        budget_scope: None,
        estimated_tokens: None,
        id: id.to_owned(),
        provider_request_id: None,
        session_id: session.clone(),
        provider: "mock".to_owned(),
        model: "mock-model".to_owned(),
        input_tokens: input,
        output_tokens: output,
        cached_input_tokens: Some(input / 2),
        projected_input_tokens: None,
        projected_reasoning_tokens: None,
        cost_usd_micros: Some(500),
        agent_id: None,
        finish_reason: Some("stop".to_owned()),
        error_kind: None,
        latency_ms: Some(25),
        attempt_ms: Some(24),
        connect_ms: Some(5),
        ttft_ms: Some(8),
        max_event_gap_ms: Some(2),
        retry_count: 0,
        reasoning_tokens: Some(output / 2),
        reasoning_effort: None,
        error_detail: None,
        turn_id: None,
        created_at: leveler_core::now(),
        kind,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn maintenance_commands_backup_restore_cutover_and_usage() {
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    let root = tempfile::Builder::new()
        .prefix("mindspace-r51-maintenance-")
        .tempdir_in(&target_tmp)
        .unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", root.path());
    }
    let workspace = root.path().to_path_buf();
    std::fs::create_dir_all(root.path().join("configs/providers")).unwrap();
    std::fs::create_dir_all(root.path().join("configs/models")).unwrap();
    let server = MockServer::start(vec![]).await;
    std::fs::write(
        root.path().join("configs/providers/mock.yaml"),
        format!(
            "id: mock\nprotocol: openai_chat\nbase_url: {}\n",
            server.base_url()
        ),
    )
    .unwrap();
    std::fs::write(
        root.path().join("configs/models/m.yaml"),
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

    let ms_config = MindSpaceConfig::for_paths(
        root.path().join("mindspace/vault"),
        root.path().join("mindspace/state"),
    );
    let space = init_space(&ms_config, "R51 Maintenance", SpaceKind::Personal).unwrap();
    std::fs::create_dir_all(ms_config.vault_path.join("03-Knowledge")).unwrap();
    let note_path = ms_config.vault_path.join("03-Knowledge/r51-note.md");
    std::fs::write(
        &note_path,
        "# R51 Note\n\nR51_MAINTENANCE_TOKEN_8812 durable knowledge\n",
    )
    .unwrap();
    let workspace_key = format!(
        "codeleveler:{}",
        leveler_app::memory::workspace::workspace_dir_name(&workspace)
    );
    leveler_mindspace::StateStore::open_existing(&ms_config.state_db_path())
        .unwrap()
        .bind_workspace(&workspace_key, &space.space_id)
        .unwrap();
    MindSpaceService::open_existing(&ms_config, Some(&space.space_id))
        .unwrap()
        .reconcile()
        .unwrap();
    // Legacy memory sentinel that cutover and rollback must never move/delete.
    std::fs::create_dir_all(root.path().join("memory")).unwrap();
    std::fs::write(root.path().join("memory/topics.md"), "legacy sentinel\n").unwrap();
    write_global_config(root.path(), false, &space.space_id);

    let layout = Layout::from_parts(
        workspace.clone(),
        root.path().join("configs"),
        root.path().join("state"),
    );
    let app = Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    assert_eq!(app.knowledge_backend(), "disabled");
    let model = ModelRef::new("mock", "m");
    let session = app.create_session(&model, "r51 maintenance").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        PermissionProfile::Assisted,
        false,
    ));
    let mut rx = client.subscribe();

    // ---- Provider usage ledger projection (two lanes, provider/model groups)
    let db = app.open_database().await.unwrap();
    let repo = ModelRequestRepository::new(&db);
    repo.insert(&usage_record(
        "r51-req-1",
        &session,
        ModelCallKind::MemoryCapture,
        1000,
        100,
    ))
    .await
    .unwrap();
    repo.insert(&usage_record(
        "r51-req-2",
        &session,
        ModelCallKind::MemoryDream,
        2000,
        200,
    ))
    .await
    .unwrap();
    drop(db);
    let query_id = leveler_client_protocol::CommandId::generate();
    client
        .send(ClientCommand::QueryMindSpaceUsage {
            session_id: session.clone(),
            query_id: Some(query_id.clone()),
            since: None,
            until: None,
        })
        .await
        .unwrap();
    let event = next_event_matching(&mut rx, |event| {
        matches!(event, RuntimeEvent::MindSpaceUsageLoaded { query_id: Some(id), .. } if id == &query_id)
    })
    .await;
    let RuntimeEvent::MindSpaceUsageLoaded { usage, error, .. } = event else {
        unreachable!()
    };
    assert!(error.is_none(), "{error:?}");
    let usage = usage.expect("usage projection");
    assert!(usage.ledger_present);
    assert_eq!(usage.total.requests, 2);
    assert_eq!(usage.total.input_tokens, 3000);
    assert_eq!(usage.total.output_tokens, 300);
    assert_eq!(usage.total.cached_input_tokens, Some(1500));
    assert_eq!(usage.total.reasoning_tokens, Some(150));
    assert_eq!(usage.total.cost_usd_micros, Some(1000));
    let kinds: Vec<&str> = usage.lanes.iter().map(|lane| lane.kind.as_str()).collect();
    assert!(kinds.contains(&"memory_capture"), "{kinds:?}");
    assert!(kinds.contains(&"memory_dream"), "{kinds:?}");
    assert_eq!(usage.by_provider[0].key, "mock");
    assert_eq!(usage.by_provider[0].requests, 2);
    assert_eq!(usage.by_model[0].key, "mock-model");

    // Invalid timestamp is rejected by the runtime too.
    let query_id = leveler_client_protocol::CommandId::generate();
    client
        .send(ClientCommand::QueryMindSpaceUsage {
            session_id: session.clone(),
            query_id: Some(query_id.clone()),
            since: Some("not-a-time".to_owned()),
            until: None,
        })
        .await
        .unwrap();
    let event = next_event_matching(&mut rx, |event| {
        matches!(event, RuntimeEvent::MindSpaceUsageLoaded { query_id: Some(id), .. } if id == &query_id)
    })
    .await;
    let RuntimeEvent::MindSpaceUsageLoaded { usage, error, .. } = event else {
        unreachable!()
    };
    assert!(usage.is_none());
    assert!(
        error
            .as_deref()
            .is_some_and(|text| text.contains("invalid since")),
        "{error:?}"
    );

    // ---- Cutover preflight -> apply -> rollback -> re-apply
    let query_id = leveler_client_protocol::CommandId::generate();
    client
        .send(ClientCommand::QueryMindSpaceCutover {
            session_id: session.clone(),
            query_id: Some(query_id.clone()),
            direction: UiMindSpaceCutoverDirection::ToMindSpace,
        })
        .await
        .unwrap();
    let event = next_event_matching(&mut rx, |event| {
        matches!(event, RuntimeEvent::MindSpaceCutoverLoaded { query_id: Some(id), .. } if id == &query_id)
    })
    .await;
    let RuntimeEvent::MindSpaceCutoverLoaded { view, error, .. } = event else {
        unreachable!()
    };
    assert!(error.is_none(), "{error:?}");
    let view = view.expect("cutover view");
    assert_eq!(view.status.backend, "disabled");
    assert!(view.preflight.ok, "{:?}", view.preflight.blockers);
    assert_eq!(view.preflight.requested_backend, "mindspace");
    assert!(view.preflight.mindspace_initialized);

    let query_id = leveler_client_protocol::CommandId::generate();
    client
        .send(ClientCommand::ApplyMindSpaceCutover {
            session_id: session.clone(),
            query_id: Some(query_id.clone()),
            direction: UiMindSpaceCutoverDirection::ToMindSpace,
        })
        .await
        .unwrap();
    let event = next_event_matching(&mut rx, |event| {
        matches!(event, RuntimeEvent::MindSpaceCutoverFinished { query_id: Some(id), .. } if id == &query_id)
    })
    .await;
    let RuntimeEvent::MindSpaceCutoverFinished { outcome, error, .. } = event else {
        unreachable!()
    };
    assert!(error.is_none(), "{error:?}");
    let outcome = outcome.expect("cutover outcome");
    assert_eq!(outcome.status, "applied");
    assert_eq!(outcome.backend_from, "disabled");
    assert_eq!(outcome.backend_to, "mindspace");
    assert!(outcome.legacy_data_preserved && outcome.mindspace_data_preserved);
    let config_text = std::fs::read_to_string(root.path().join("config.toml")).unwrap();
    assert!(config_text.contains("enabled = true"), "{config_text}");
    assert_eq!(app.knowledge_backend(), "mindspace");
    assert_eq!(
        std::fs::read_to_string(root.path().join("memory/topics.md")).unwrap(),
        "legacy sentinel\n"
    );

    // Cutover starts the watcher, whose startup full reconcile owns the Space
    // commit lease until it finishes. Wait for that bounded scan so backup
    // does not race it (a user-facing backup during the scan fails closed).
    let mut watcher_ready = false;
    for _ in 0..100 {
        let status = app.mindspace_watcher_json();
        if status
            .get("reconciles")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
            >= 1
        {
            watcher_ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(watcher_ready, "watcher startup reconcile did not finish");

    // ---- Backup list/create/verify through the runtime
    let query_id = leveler_client_protocol::CommandId::generate();
    client
        .send(ClientCommand::QueryMindSpaceBackups {
            session_id: session.clone(),
            query_id: Some(query_id.clone()),
            space_id: None,
        })
        .await
        .unwrap();
    let event = next_event_matching(&mut rx, |event| {
        matches!(event, RuntimeEvent::MindSpaceBackupsLoaded { query_id: Some(id), .. } if id == &query_id)
    })
    .await;
    let RuntimeEvent::MindSpaceBackupsLoaded { list, error, .. } = event else {
        unreachable!()
    };
    assert!(error.is_none(), "{error:?}");
    assert!(list.expect("backup list").backups.is_empty());

    let query_id = leveler_client_protocol::CommandId::generate();
    client
        .send(ClientCommand::CreateMindSpaceBackup {
            session_id: session.clone(),
            query_id: Some(query_id.clone()),
            space_id: None,
        })
        .await
        .unwrap();
    let event = next_event_matching(&mut rx, |event| {
        matches!(event, RuntimeEvent::MindSpaceBackupFinished { query_id: Some(id), .. } if id == &query_id)
    })
    .await;
    let RuntimeEvent::MindSpaceBackupFinished { result, error, .. } = event else {
        unreachable!()
    };
    assert!(error.is_none(), "{error:?}");
    let created = result.expect("backup result");
    assert!(!created.backup_id.is_empty());
    assert!(created.file_count > 0);
    assert!(created.state_nodes >= 1);
    assert!(std::path::Path::new(&created.backup_path).is_dir());

    let query_id = leveler_client_protocol::CommandId::generate();
    client
        .send(ClientCommand::VerifyMindSpaceBackup {
            session_id: session.clone(),
            query_id: Some(query_id.clone()),
            space_id: None,
            backup_id: created.backup_id.clone(),
        })
        .await
        .unwrap();
    let event = next_event_matching(&mut rx, |event| {
        matches!(event, RuntimeEvent::MindSpaceBackupVerifyFinished { query_id: Some(id), .. } if id == &query_id)
    })
    .await;
    let RuntimeEvent::MindSpaceBackupVerifyFinished { report, error, .. } = event else {
        unreachable!()
    };
    assert!(error.is_none(), "{error:?}");
    let report = report.expect("verify report");
    assert!(report.valid, "{:?}", report.errors);
    assert!(report.checksum_ok && report.state_db_ok && report.state_space_present);

    // ---- Modify the Vault after the backup, then preview + apply restore
    let extra = ms_config.vault_path.join("03-Knowledge/after-backup.md");
    std::fs::write(&extra, "# After Backup\n\nR51_AFTER_BACKUP_TOKEN\n").unwrap();
    let service = MindSpaceService::open_existing(&ms_config, Some(&space.space_id)).unwrap();
    service.reconcile().unwrap();
    assert!(extra.is_file());

    let query_id = leveler_client_protocol::CommandId::generate();
    client
        .send(ClientCommand::PreviewMindSpaceRestore {
            session_id: session.clone(),
            query_id: Some(query_id.clone()),
            space_id: None,
            backup_id: created.backup_id.clone(),
            replace_existing: false,
            allow_forget_revival: false,
        })
        .await
        .unwrap();
    let event = next_event_matching(&mut rx, |event| {
        matches!(event, RuntimeEvent::MindSpaceRestorePreflightLoaded { query_id: Some(id), .. } if id == &query_id)
    })
    .await;
    let RuntimeEvent::MindSpaceRestorePreflightLoaded {
        preflight, error, ..
    } = event
    else {
        unreachable!()
    };
    assert!(error.is_none(), "{error:?}");
    let blocked = preflight.expect("preflight");
    assert!(!blocked.ok);
    assert!(blocked.target_vault_nonempty || blocked.target_state_present);

    let query_id = leveler_client_protocol::CommandId::generate();
    client
        .send(ClientCommand::PreviewMindSpaceRestore {
            session_id: session.clone(),
            query_id: Some(query_id.clone()),
            space_id: None,
            backup_id: created.backup_id.clone(),
            replace_existing: true,
            allow_forget_revival: false,
        })
        .await
        .unwrap();
    let event = next_event_matching(&mut rx, |event| {
        matches!(event, RuntimeEvent::MindSpaceRestorePreflightLoaded { query_id: Some(id), .. } if id == &query_id)
    })
    .await;
    let RuntimeEvent::MindSpaceRestorePreflightLoaded {
        preflight, error, ..
    } = event
    else {
        unreachable!()
    };
    assert!(error.is_none(), "{error:?}");
    let preflight = preflight.expect("preflight");
    assert!(
        preflight.ok,
        "{:?} {:?}",
        preflight.blockers, preflight.warnings
    );

    let query_id = leveler_client_protocol::CommandId::generate();
    client
        .send(ClientCommand::ApplyMindSpaceRestore {
            session_id: session.clone(),
            query_id: Some(query_id.clone()),
            space_id: None,
            backup_id: created.backup_id.clone(),
            replace_existing: true,
            allow_forget_revival: false,
        })
        .await
        .unwrap();
    let event = next_event_matching(&mut rx, |event| {
        matches!(event, RuntimeEvent::MindSpaceRestoreFinished { query_id: Some(id), .. } if id == &query_id)
    })
    .await;
    let RuntimeEvent::MindSpaceRestoreFinished { outcome, error, .. } = event else {
        unreachable!()
    };
    assert!(error.is_none(), "{error:?}");
    let outcome = outcome.expect("restore outcome");
    assert!(outcome.state_db_ok && outcome.state_space_present);
    assert!(outcome.restored_files > 0);
    assert!(outcome.displaced_vault.is_some());
    assert!(outcome.displaced_state.is_some());
    assert!(!extra.exists(), "restored Vault must match backup contents");
    assert!(note_path.is_file());
    let displaced_vault = PathBuf::from(outcome.displaced_vault.clone().unwrap());
    assert!(
        displaced_vault
            .join("03-Knowledge/after-backup.md")
            .is_file(),
        "displaced data must be preserved beside the restored Vault"
    );
    // The restored Space is immediately queryable (index rebuilt).
    let service = MindSpaceService::open_existing(&ms_config, Some(&space.space_id)).unwrap();
    let hits = service
        .search("R51_MAINTENANCE_TOKEN_8812", &Default::default())
        .unwrap();
    assert!(!hits.results.is_empty(), "restored node must be searchable");

    // ---- Rollback preserves both backends and disables MindSpace
    // The restore above can still leave the watcher's bounded reconcile
    // holding the scope lease; wait for its preflight to clear.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let query_id = leveler_client_protocol::CommandId::generate();
        client
            .send(ClientCommand::QueryMindSpaceCutover {
                session_id: session.clone(),
                query_id: Some(query_id.clone()),
                direction: UiMindSpaceCutoverDirection::ToLegacy,
            })
            .await
            .unwrap();
        let event = next_event_matching(&mut rx, |event| {
            matches!(event, RuntimeEvent::MindSpaceCutoverLoaded { query_id: Some(id), .. } if id == &query_id)
        })
        .await;
        let RuntimeEvent::MindSpaceCutoverLoaded { view, .. } = event else {
            unreachable!()
        };
        if view.as_ref().is_some_and(|view| view.preflight.ok) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "rollback preflight never cleared: {view:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let query_id = leveler_client_protocol::CommandId::generate();
    client
        .send(ClientCommand::ApplyMindSpaceCutover {
            session_id: session.clone(),
            query_id: Some(query_id.clone()),
            direction: UiMindSpaceCutoverDirection::ToLegacy,
        })
        .await
        .unwrap();
    let event = next_event_matching(&mut rx, |event| {
        matches!(event, RuntimeEvent::MindSpaceCutoverFinished { query_id: Some(id), .. } if id == &query_id)
    })
    .await;
    let RuntimeEvent::MindSpaceCutoverFinished { outcome, error, .. } = event else {
        unreachable!()
    };
    assert!(error.is_none(), "{error:?}");
    let outcome = outcome.expect("rollback outcome");
    assert_eq!(outcome.status, "rolled_back");
    assert_eq!(outcome.backend_to, "disabled");
    assert!(outcome.legacy_data_preserved && outcome.mindspace_data_preserved);
    let config_text = std::fs::read_to_string(root.path().join("config.toml")).unwrap();
    assert!(config_text.contains("enabled = false"), "{config_text}");
    assert_eq!(app.knowledge_backend(), "disabled");
    assert_eq!(
        std::fs::read_to_string(root.path().join("memory/topics.md")).unwrap(),
        "legacy sentinel\n"
    );
    assert!(ms_config.state_db_path().is_file());
    assert!(note_path.is_file());
}
