//! Two workspaces share the Bot store but own separate Runtime databases.
use super::*;
use crate::bot::automation_store::NewAutomationRun;
use leveler_client_protocol::PermissionProfile;
use leveler_client_protocol::bot::BotConfig;
use leveler_client_protocol::bot_automation::{
    BotAutomationBudget, BotAutomationId, BotAutomationRunState,
};

#[tokio::test]
async fn foreign_driver_cannot_settle_another_workspaces_worker_or_run() {
    let home = tempfile::tempdir().unwrap();
    let owner = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let layout = leveler_project::Layout::from_parts(
        other.path().to_path_buf(),
        home.path().join("config"),
        home.path().join("other-state"),
    );
    let unbound = leveler_project::Layout::no_workspace(layout.home().clone(), None);
    let app = Arc::new(crate::Application::assemble_for_home(layout).unwrap());
    assert!(app.bot_workspace_key().is_some());
    let no_workspace = crate::Application::assemble_for_home(unbound).unwrap();
    assert!(no_workspace.bot_workspace_key().is_none());
    let host = Arc::new(InProcessRuntimeClient::new(
        app,
        leveler_model::ModelRef::parse("mock/m").unwrap(),
        leveler_execution::PermissionProfile::RequestApproval,
        false,
    ));
    let store = host.bot_store().unwrap();
    let workspace = owner
        .path()
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let config = BotConfig {
        workspace: workspace.clone(),
        model: None,
        permission_mode: PermissionProfile::RequestApproval,
        allowed_tools: vec![],
        allowed_skills: vec![],
        allowed_mcp: vec![],
        knowledge_read: vec![],
        knowledge_write: vec![],
    };
    let (bot, _) = store
        .create_with_receipt("Owner", "", config, None, USER_ACTOR, None)
        .unwrap();
    assert!(!host.bot_accessible(&bot));
    let (task, _) = store
        .insert_task_with_receipt(
            &bot.id,
            "Report",
            "",
            &[],
            Some(&workspace),
            None,
            USER_ACTOR,
            None,
        )
        .unwrap();
    let (worker, _) = store
        .insert_worker_with_receipt(
            &NewBotWorker {
                id: BotWorkerId::generate(),
                bot_id: bot.id.clone(),
                task_id: task.id,
                title: "Review".into(),
                brief: "Read".into(),
                session_request_id: "worker-session".into(),
                workspace_kind: BotWorkerWorkspaceKind::Directory,
                workspace_path: other
                    .path()
                    .canonicalize()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
                workspace_managed: false,
                workspace_branch: None,
                workspace_base_ref: None,
                workspace_base_commit: None,
                workspace_repo: None,
                model: None,
                permission_mode: bot.config.permission_mode,
                config_snapshot: bot.config.clone(),
                read_only: true,
                timeout_secs: None,
                created_by: USER_ACTOR.into(),
                create_request_id: None,
                create_fingerprint: None,
            },
            None,
            None,
        )
        .unwrap();
    // This session exists only in the owner's database. A foreign driver
    // cannot interpret its absence here as a failed Worker submission.
    let prepared = store
        .update_worker(
            &worker.id,
            Some(worker.version),
            true,
            &WorkerPatch {
                expected_states: Some(vec![BotWorkerState::Created]),
                state: Some(BotWorkerState::Preparing),
                workspace_state: Some("ready".into()),
                session_id: Some(SessionId::new("owned-by-another-host")),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    let run = store
        .enqueue_automation_run(
            &NewAutomationRun {
                id: BotAutomationRunId::generate(),
                bot_id: bot.id,
                automation_id: BotAutomationId::generate(),
                automation_name: "Report".into(),
                source: BotAutomationSource::Manual,
                source_key: "manual:test".into(),
                trigger_detail: None,
                chain: vec![],
                chain_depth: 0,
                initial_state: BotAutomationRunState::Queued,
                budget: BotAutomationBudget::default(),
                session_request_id: "run-session".into(),
                prompt_text: "Inspect".into(),
                marker: "run".into(),
            },
            None,
            4,
        )
        .unwrap()
        .run;
    assert_eq!(store.active_workers(&workspace).unwrap().len(), 1);
    assert_eq!(store.pending_automation_runs(&workspace).unwrap().len(), 1);
    host.drive_bot_work().await;
    let after = store.worker(&prepared.id).unwrap().unwrap();
    let run_after = store.automation_run(&run.id).unwrap().unwrap();
    assert_eq!(
        (after.state, after.version, run_after.state),
        (prepared.state, prepared.version, run.state)
    );
    assert!(run_after.session_id.is_none());
    other.close().unwrap();
    assert!(host.app.bot_workspace_key().is_none());
}
