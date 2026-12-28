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
        default_workspace: Some(workspace.clone()),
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
            leveler_client_protocol::bot::BotWorkspaceKind::Project,
            None,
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
                target: leveler_client_protocol::bot::BotExecutionTarget::Project {
                    path: workspace.clone(),
                },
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
    assert_eq!(
        store
            .pending_automation_runs(Some(&workspace))
            .unwrap()
            .len(),
        1
    );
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

#[tokio::test]
async fn group_worker_results_are_bound_to_delivery_and_assignment() {
    use leveler_client_protocol::bot::BotGroupMode;
    let home = tempfile::tempdir().unwrap();
    let owner = tempfile::tempdir().unwrap();
    let isolated = tempfile::tempdir().unwrap();
    let root = owner.path().canonicalize().unwrap();
    let copy = isolated.path().canonicalize().unwrap();
    let layout = leveler_project::Layout::from_parts(
        root.clone(),
        home.path().join("config"),
        home.path().join("state"),
    );
    let host = InProcessRuntimeClient::new(
        Arc::new(crate::Application::assemble_for_home(layout).unwrap()),
        leveler_model::ModelRef::parse("mock/m").unwrap(),
        leveler_execution::PermissionProfile::RequestApproval,
        false,
    );
    let store = host.bot_store().unwrap();
    let workspace = root.to_str().unwrap();
    let config = BotConfig {
        default_workspace: Some(workspace.into()),
        model: None,
        permission_mode: PermissionProfile::RequestApproval,
        allowed_tools: vec!["read".into(), "worker_create".into()],
        allowed_skills: vec![],
        allowed_mcp: vec![],
        knowledge_read: vec![],
        knowledge_write: vec![],
    };
    let bot = store
        .create_with_receipt("Creator", "", config.clone(), None, USER_ACTOR, None)
        .unwrap()
        .0;
    let peer = store
        .create_with_receipt("Reviewer", "", config.clone(), None, USER_ACTOR, None)
        .unwrap()
        .0;
    let id = store
        .create_group(
            &CommandId::generate(),
            "Team",
            &[bot.id.clone(), peer.id.clone()],
        )
        .unwrap();
    let conversation = store
        .create_group_conversation(
            &id,
            Some(workspace),
            leveler_client_protocol::bot::BotWorkspaceKind::Project,
            "test",
        )
        .unwrap();
    let sid = SessionId::generate();
    let creation = CommandId::generate();
    store
        .conversation_member_creation_or_reserve(&conversation.id, &bot.id)
        .unwrap();
    store
        .bind_group_conversation_session(&conversation.id, &bot.id, &sid, "test", &creation)
        .unwrap();
    let mut group = host
        .app
        .local_group_conversation(&id, &conversation.id)
        .unwrap();
    group.mode = BotGroupMode::Collaborative;
    store.update_group(&mut group).unwrap();
    let (delegation, _) = host
        .app
        .resolve_delegation(&id, &sid, &bot.id, &peer.id)
        .unwrap();
    let check = BotTaskAcceptance {
        id: "deliver".into(),
        description: "deliver".into(),
        check: Some(BotTaskCheck::WorkspaceFile {
            path: "file.py".into(),
            min_bytes: 1,
        }),
    };
    let task = store
        .insert_task_with_receipt(
            &bot.id,
            "Deliver",
            "",
            &[check],
            Some(workspace),
            leveler_client_protocol::bot::BotWorkspaceKind::Project,
            Some("test"),
            Some(&sid),
            USER_ACTOR,
            None,
        )
        .unwrap()
        .0;
    let make = |n: usize| NewBotWorker {
        id: BotWorkerId::generate(),
        bot_id: bot.id.clone(),
        task_id: task.id.clone(),
        title: "Review".into(),
        brief: "Read file.py".into(),
        session_request_id: format!("session-{n}"),
        workspace_kind: BotWorkerWorkspaceKind::Directory,
        workspace_path: copy.to_str().unwrap().into(),
        workspace_managed: false,
        workspace_branch: None,
        workspace_base_ref: None,
        workspace_base_commit: None,
        workspace_repo: None,
        model: None,
        permission_mode: config.permission_mode,
        config_snapshot: config.clone(),
        read_only: true,
        timeout_secs: None,
        created_by: format!("bot:{}", bot.id),
        create_request_id: Some(format!("dispatch-{n}")),
        create_fingerprint: Some(format!("fingerprint-{n}")),
    };
    let new = make(0);
    let receipt = Some(("dispatch-0", "fingerprint-0"));
    let (worker, created) = store
        .insert_worker_with_receipt(&new, Some(&delegation), receipt)
        .unwrap();
    assert!(created);
    assert!(
        store
            .insert_worker_with_receipt(&make(1), Some(&delegation), None)
            .is_err()
    );
    for path in [&root, &copy] {
        std::fs::write(path.join("file.py"), "old").unwrap()
    }
    host.settle_worker_outcome(
        &store,
        &worker,
        None,
        BotWorkerState::Completed,
        "completed".into(),
        None,
        None,
        vec![],
        None,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    let proof = BotTaskEvidence::Worker {
        worker_id: worker.id.clone(),
    };
    host.verify_task_evidence(&store, &bot, &task, &proof)
        .await
        .unwrap();
    // Content binding lives in the unified settlement digest: file evidence
    // and the structured acceptance check both verify the current bytes
    // against the digest captured when the Worker settled.
    let file_proof = BotTaskEvidence::File {
        worker_id: worker.id.clone(),
        path: "file.py".into(),
    };
    host.verify_task_evidence(&store, &bot, &task, &file_proof)
        .await
        .unwrap();
    let check = host
        .verify_acceptance_item(&store, &bot, &task, &task.acceptance[0], USER_ACTOR, false)
        .await
        .unwrap();
    assert!(
        check.passed,
        "settled content must satisfy the acceptance check: {check:?}"
    );
    // Replacing both files after the test must not retroactively validate the new revision.
    for path in [&root, &copy] {
        std::fs::write(path.join("file.py"), "new").unwrap()
    }
    assert!(
        host.verify_task_evidence(&store, &bot, &task, &file_proof)
            .await
            .is_err(),
        "old Worker file evidence accepted new content"
    );
    let check = host
        .verify_acceptance_item(&store, &bot, &task, &task.acceptance[0], USER_ACTOR, false)
        .await
        .unwrap();
    assert!(
        !check.passed,
        "old Worker result accepted new content: {check:?}"
    );
    for n in 1..8 {
        let (w, _) = store
            .insert_worker_with_receipt(&make(n), Some(&delegation), None)
            .unwrap();
        host.settle_worker_outcome(
            &store,
            &w,
            None,
            BotWorkerState::Completed,
            "completed".into(),
            None,
            None,
            vec![],
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        host.verify_task_evidence(
            &store,
            &bot,
            &task,
            &BotTaskEvidence::Worker { worker_id: w.id },
        )
        .await
        .unwrap();
    }
    assert!(
        store
            .insert_worker_with_receipt(&make(8), None, None)
            .is_err()
    );
    let (replayed, created) = store
        .insert_worker_with_receipt(&new, Some(&delegation), receipt)
        .unwrap();
    assert!(!created);
    assert_eq!(replayed.id, worker.id);
    group.name = "Renamed".into();
    store.update_group(&mut group).unwrap();
    assert!(store.delegated_worker(&worker.id).unwrap().is_some());
    for mode in [BotGroupMode::Manual, BotGroupMode::Collaborative] {
        group.mode = mode;
        store.update_group(&mut group).unwrap();
        assert!(store.delegated_worker(&worker.id).is_err());
    }
}

/// P7.3-C: a terminal event emitted before the spawned watcher task first
/// runs must still be observed. Subscribing synchronously in
/// `ensure_session_watcher` is what closes the old spawn-then-subscribe gap
/// that left pending wake events waiting for the 20-second fallback tick.
#[tokio::test]
async fn watcher_subscribes_before_spawn_so_a_fast_terminal_is_not_lost() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let layout = leveler_project::Layout::from_parts(
        workspace.path().to_path_buf(),
        home.path().join("config"),
        home.path().join("state"),
    );
    let app = Arc::new(crate::Application::assemble_for_home(layout).unwrap());
    let host = Arc::new(InProcessRuntimeClient::new(
        app,
        leveler_model::ModelRef::parse("mock/m").unwrap(),
        leveler_execution::PermissionProfile::RequestApproval,
        false,
    ));
    let session = SessionId::new("watcher-race");
    let notify = host.app.bot_work_notify();
    let notified = notify.notified();
    tokio::pin!(notified);
    assert!(host.ensure_session_watcher(&session));
    // Emit before yielding to the spawned watcher task: only a subscription
    // created synchronously in ensure_session_watcher can observe it.
    let _ = host.events_for(&session).send(RuntimeEvent::TurnCompleted);
    tokio::time::timeout(Duration::from_millis(500), &mut notified)
        .await
        .expect("fast terminal event was lost until the fallback tick");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        host.bot_worker_watchers.lock().unwrap().is_empty(),
        "watcher exits after a terminal"
    );
}

/// P8-0: watcher installation is idempotent (no duplicate watcher or
/// notification source per session) and a later turn can reinstall a watcher
/// after the previous terminal ended it.
#[tokio::test]
async fn watcher_installation_is_idempotent_and_reinstalls_after_a_terminal() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let layout = leveler_project::Layout::from_parts(
        workspace.path().to_path_buf(),
        home.path().join("config"),
        home.path().join("state"),
    );
    let app = Arc::new(crate::Application::assemble_for_home(layout).unwrap());
    let host = Arc::new(InProcessRuntimeClient::new(
        app,
        leveler_model::ModelRef::parse("mock/m").unwrap(),
        leveler_execution::PermissionProfile::RequestApproval,
        false,
    ));
    let session = SessionId::new("watcher-idempotency");
    let notify = host.app.bot_work_notify();
    assert!(host.ensure_session_watcher(&session));
    assert!(
        !host.ensure_session_watcher(&session),
        "a second install must attach no duplicate watcher"
    );
    assert_eq!(host.bot_worker_watchers.lock().unwrap().len(), 1);
    let notified = notify.notified();
    tokio::pin!(notified);
    let _ = host.events_for(&session).send(RuntimeEvent::TurnCompleted);
    tokio::time::timeout(Duration::from_millis(500), &mut notified)
        .await
        .expect("terminal notification");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(host.bot_worker_watchers.lock().unwrap().is_empty());
    // The next turn installs a fresh watcher and receives its own terminal.
    let notified = notify.notified();
    tokio::pin!(notified);
    assert!(host.ensure_session_watcher(&session));
    let _ = host.events_for(&session).send(RuntimeEvent::TurnCompleted);
    tokio::time::timeout(Duration::from_millis(500), &mut notified)
        .await
        .expect("reinstalled watcher observes the next terminal");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(host.bot_worker_watchers.lock().unwrap().is_empty());
}
