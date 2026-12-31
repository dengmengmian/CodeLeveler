//! Exercise real client envelopes and daemon-local approval waiters under
//! multiple connections sharing one isolated Bot store.
use super::*;
use leveler_client_protocol::bot::{BotSessionPlacement, BotUpdate, BotWorkspaceKind};
use leveler_client_protocol::bot_work::BotTaskEvidence;
use leveler_client_protocol::{
    ApprovalDecision, ApprovalId, PermissionProfile, UiPendingInteraction,
};
use leveler_storage::SessionRepository;

const WAIT: Duration = Duration::from_secs(25);

pub(super) async fn start(
    env: &Env,
    projectless: bool,
) -> (
    ManagedChild,
    LocalSocketRuntimeClient,
    LocalSocketRuntimeClient,
) {
    let ready = env.home.join(leveler_core::new_uuid_string());
    let mut daemon = if projectless {
        let mut command = Command::new(env!("CARGO_BIN_EXE_leveler"));
        command
            .arg("--config-dir")
            .arg(&env.config_dir)
            .args(["serve", "--no-workspace", "--ready-json"])
            .arg(&ready)
            .env("HOME", &env.home)
            .env("LEVELER_HOME", &env.home)
            .env("LEVELER_CONFIG_DIR", &env.config_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        ManagedChild::spawn(&mut command).unwrap()
    } else {
        spawn_daemon(env, &ready, None)
    };
    let identity = wait_ready(&ready, &mut daemon, WAIT);
    assert_eq!(identity["pid"], daemon.id());
    let socket = Path::new(identity["socket"].as_str().unwrap());
    (
        daemon,
        LocalSocketRuntimeClient::connect(socket).await.unwrap(),
        LocalSocketRuntimeClient::connect(socket).await.unwrap(),
    )
}

async fn chat(
    client: &LocalSocketRuntimeClient,
    bot: &str,
    placement: BotSessionPlacement,
) -> SessionId {
    expect_chat(
        bot_manage(
            client,
            BotRequest::OpenChat {
                bot_ref: bot.into(),
                session_id: None,
                new_session: true,
                request_id: Some(CommandId::generate()),
                placement,
            },
        )
        .await,
    )
}

async fn submit(client: &LocalSocketRuntimeClient, session: &SessionId, text: &str) {
    client
        .issue(
            session.clone(),
            ClientCommand::SubmitMessage {
                session_id: session.clone(),
                content: text.into(),
                attachments: vec![],
            },
        )
        .await
        .unwrap();
}

async fn pending(
    client: &LocalSocketRuntimeClient,
    session: &SessionId,
    old: Option<&ApprovalId>,
) -> ApprovalId {
    tokio::time::timeout(WAIT, async {
        loop {
            let snapshot = client.snapshot(session).await.unwrap();
            for item in snapshot.pending_interactions {
                if let UiPendingInteraction::Approval(request) = item
                    && Some(&request.id) != old
                {
                    assert_eq!(request.tool, "command");
                    return request.id;
                }
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("command did not park for approval")
}

pub(super) async fn park(
    env: &Env,
    server: &MockServer,
    client: &LocalSocketRuntimeClient,
    session: &SessionId,
    label: &str,
) -> ApprovalId {
    let owned = env.repo.join(format!("fixture-{label}"));
    std::fs::write(&owned, "fixture").unwrap();
    server
        .push(tool_call_with_usage(
            label,
            "command",
            serde_json::json!({
                "command":format!("rm -f '{}'; printf x >> '{label}.log'",owned.display()),
            }),
            10,
            2,
        ))
        .await;
    submit(client, session, "Run the isolated approval fixture.").await;
    let id = pending(client, session, None).await;
    server.clear().await;
    assert!(owned.exists());
    assert!(!env.repo.join(format!("{label}.log")).exists());
    id
}

async fn answer(
    client: &LocalSocketRuntimeClient,
    session: &SessionId,
    id: &ApprovalId,
    decision: ApprovalDecision,
) -> Result<(), leveler_client_protocol::ClientError> {
    client
        .issue(
            session.clone(),
            ClientCommand::ApprovalDecision {
                session_id: session.clone(),
                request_id: id.clone(),
                decision,
            },
        )
        .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn independent_clients_race_approval_then_reject_stale_cancel_pause_and_narrowing() {
    use ApprovalDecision::{ApproveOnce, Deny};
    let server = MockServer::start(vec![]).await;
    let env = test_env(&server.base_url());
    let (mut daemon, one, two) = start(&env, false).await;
    let bot = create_p8_bot(&env, &one, "Approver").await;
    for (label, choice) in [("both", ApproveOnce), ("split", Deny)] {
        let session = chat(&one, bot.id.as_str(), BotSessionPlacement::Default).await;
        let id = park(&env, &server, &one, &session, label).await;
        assert_eq!(pending(&two, &session, None).await, id);
        let before = server.request_count();
        server.push(text_response("settled")).await;
        let (a, b) = tokio::join!(
            answer(&one, &session, &id, ApproveOnce),
            answer(&two, &session, &id, choice)
        );
        assert_ne!(a.is_ok(), b.is_ok(), "one live answer: {a:?}, {b:?}");
        wait_snapshot_settled(&one, &session, WAIT).await;
        assert_eq!(server.request_count(), before + 1, "one tool-result turn");
        let allowed = a.is_ok() || choice == ApproveOnce;
        let effect = env.repo.join(format!("{label}.log"));
        if allowed {
            assert_eq!(std::fs::read(&effect).unwrap(), b"x");
        } else {
            assert!(!effect.exists());
        }
        assert_eq!(env.repo.join(format!("fixture-{label}")).exists(), !allowed);
        assert!(answer(&two, &session, &id, ApproveOnce).await.is_err());
        assert!(
            one.snapshot(&session)
                .await
                .unwrap()
                .pending_interactions
                .is_empty()
        );
        assert!(
            two.snapshot(&session)
                .await
                .unwrap()
                .pending_interactions
                .is_empty()
        );
        server.clear().await;
    }
    for label in ["cancel", "pause", "narrow"] {
        let session = chat(&one, bot.id.as_str(), BotSessionPlacement::Default).await;
        let id = park(&env, &server, &one, &session, label).await;
        assert_eq!(pending(&two, &session, None).await, id);
        match label {
            "cancel" => one
                .issue(
                    session.clone(),
                    ClientCommand::CancelCurrentTurn {
                        session_id: session.clone(),
                    },
                )
                .await
                .unwrap(),
            "pause" => {
                expect_bot(
                    bot_manage(
                        &one,
                        BotRequest::Pause {
                            bot_ref: bot.id.to_string(),
                            cancel_active: true,
                        },
                    )
                    .await,
                );
            }
            _ => {
                let current = expect_bot(
                    bot_manage(
                        &one,
                        BotRequest::Get {
                            bot_ref: bot.id.to_string(),
                        },
                    )
                    .await,
                );
                let mut config = current.config;
                config.permission_mode = PermissionProfile::RequestApproval;
                expect_bot(
                    bot_manage(
                        &one,
                        BotRequest::Update {
                            bot_ref: bot.id.to_string(),
                            expected_version: current.config_version,
                            update: BotUpdate {
                                name: current.name,
                                description: current.description,
                                config,
                                default_workspace_change: Default::default(),
                                clear_thinking: false,
                            },
                        },
                    )
                    .await,
                );
                assert!(answer(&two, &session, &id, ApproveOnce).await.is_err());
                let replacement = pending(&one, &session, Some(&id)).await;
                assert!(!env.repo.join("narrow.log").exists());
                server.push(text_response("denied")).await;
                answer(&one, &session, &replacement, Deny).await.unwrap();
            }
        }
        wait_snapshot_settled(&one, &session, WAIT).await;
        assert!(answer(&two, &session, &id, ApproveOnce).await.is_err());
        assert!(!env.repo.join(format!("{label}.log")).exists());
        assert!(env.repo.join(format!("fixture-{label}")).exists());
        if label == "pause" {
            expect_bot(
                bot_manage(
                    &one,
                    BotRequest::Resume {
                        bot_ref: bot.id.to_string(),
                    },
                )
                .await,
            );
        }
    }
    kill_daemon(&mut daemon);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_approval_is_bound_to_owning_host_even_on_session_collision_and_restart() {
    use ApprovalDecision::ApproveOnce;
    let server = MockServer::start(vec![]).await;
    let mut env = test_env(&server.base_url());
    let (mut da, a, _) = start(&env, false).await;
    let bot = create_p8_bot(&env, &a, "Owner").await;
    let sa = chat(&a, bot.id.as_str(), BotSessionPlacement::Default).await;
    let db_a = sessions_db_path(&env);
    let ida = park(&env, &server, &a, &sa, "alpha").await;
    let project_a = env.repo.clone();
    env.repo = env._tmp.path().join("other");
    std::fs::create_dir(&env.repo).unwrap();
    let (mut db, b, peer) = start(&env, false).await;
    let sb = chat(
        &b,
        bot.id.as_str(),
        BotSessionPlacement::Project {
            path: env.repo.display().to_string(),
        },
    )
    .await;
    let db_b = std::fs::read_dir(env.home.join("state/projects"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path().join("sessions.db"))
        .find(|path| path != &db_a && path.is_file())
        .unwrap();
    let source = Database::connect(&db_b).await.unwrap();
    let sessions = SessionRepository::new(&source);
    let mut other = sessions.get(&sb).await.unwrap().unwrap();
    other.id = sa.to_string();
    other.goal = "Independent colliding session".into();
    sessions.create(&other).await.unwrap();
    assert_eq!(peer.snapshot(&sa).await.unwrap().goal, other.goal);
    let idb = park(&env, &server, &b, &sb, "beta").await;
    assert!(answer(&b, &sa, &ida, ApproveOnce).await.is_err());
    assert!(answer(&b, &sb, &ida, ApproveOnce).await.is_err());
    assert!(answer(&a, &sa, &idb, ApproveOnce).await.is_err());
    assert_eq!(pending(&a, &sa, None).await, ida);
    assert_eq!(pending(&b, &sb, None).await, idb);
    kill_daemon(&mut da);
    server.push(text_response("beta done")).await;
    answer(&peer, &sb, &idb, ApproveOnce).await.unwrap();
    wait_snapshot_settled(&b, &sb, WAIT).await;
    assert_eq!(std::fs::read(env.repo.join("beta.log")).unwrap(), b"x");
    assert!(!env.repo.join("alpha.log").exists());
    env.repo = project_a;
    let (mut restarted, owner, _) = start(&env, false).await;
    assert!(answer(&owner, &sa, &ida, ApproveOnce).await.is_err());
    assert!(
        owner
            .snapshot(&sa)
            .await
            .unwrap()
            .pending_interactions
            .is_empty()
    );
    assert!(!env.repo.join("alpha.log").exists());
    assert!(env.repo.join("fixture-alpha").exists());
    assert_eq!(server.request_count(), 3);
    kill_daemon(&mut db);
    kill_daemon(&mut restarted);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn projectless_manual_acceptance_rejection_and_reopen_are_durable_across_clients() {
    let server = MockServer::start(vec![]).await;
    let env = test_env(&server.base_url());
    std::fs::write(env.repo.join("decoy.txt"), "not task evidence").unwrap();
    let (mut daemon, one, two) = start(&env, true).await;
    let bot = create_p8_bot(&env, &one, "Editor").await;
    assert!(bot.config.default_workspace.is_some());
    let session = chat(&one, bot.id.as_str(), BotSessionPlacement::Projectless).await;
    let task = expect_task(
        bot_manage(
            &one,
            BotRequest::TaskCreate {
                bot_ref: bot.id.to_string(),
                request_id: Some(CommandId::generate()),
                create: BotTaskCreate {
                    title: "Write an isolated summary".into(),
                    description: "Summarize for a human reviewer.".into(),
                    acceptance: vec![BotTaskAcceptance {
                        id: "review".into(),
                        description: "Reviewed by user".into(),
                        check: Some(BotTaskCheck::Manual {
                            description: "Approve summary".into(),
                        }),
                    }],
                    workspace: None,
                    session_id: Some(session.clone()),
                },
            },
        )
        .await,
    );
    let setup = Setup {
        bot_ref: bot.id.to_string(),
        task_id: task.id.clone(),
        chat: session.clone(),
    };
    assert_eq!(task.workspace_kind, BotWorkspaceKind::Projectless);
    assert_eq!(task.workspace, None);
    assert_eq!(task_get(&two, &setup).await.id, task.id);
    let start_task = |version| BotRequest::TaskStart {
        bot_ref: bot.id.to_string(),
        task_id: task.id.clone(),
        expected_version: version,
        session_id: Some(session.clone()),
    };
    let working = expect_task(bot_manage(&two, start_task(task.version)).await);
    let complete = |version, accept, evidence| BotRequest::TaskComplete {
        bot_ref: bot.id.to_string(),
        task_id: task.id.clone(),
        expected_version: version,
        evidence,
        user_acceptance: accept,
        session_id: Some(session.clone()),
    };
    let (_, reason) = expect_error(
        bot_manage(
            &one,
            complete(
                working.version,
                true,
                vec![BotTaskEvidence::WorkspaceFile {
                    path: "decoy.txt".into(),
                }],
            ),
        )
        .await,
    );
    assert!(reason.contains("projectless"), "{reason}");
    assert!(
        expect_error(bot_manage(&one, worker_create_request(&setup)).await)
            .1
            .contains("projectless")
    );
    assert_eq!(server.request_count(), 0);
    server.push(tool_call_with_usage("self-accept","task_manage",serde_json::json!({
        "action":"complete","task_id":task.id,"expected_version":working.version,"evidence":[]
    }),15,4)).await;
    server.push(text_response("DRAFT_READY_FOR_REVIEW")).await;
    submit(&one, &session, "Summarize for review.").await;
    wait_snapshot_settled(&two, &session, WAIT).await;
    let snapshot = two.snapshot(&session).await.unwrap();
    assert!(snapshot.repository.is_none());
    assert!(snapshot.execution_workspace.is_none());
    assert!(
        serde_json::to_string(&snapshot)
            .unwrap()
            .contains("DRAFT_READY_FOR_REVIEW")
    );
    let requests = server.request_bodies().await;
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1].contains("requires explicit trusted-user acceptance: Approve summary"),
        "model must see manual-acceptance rejection"
    );
    let review = task_get(&two, &setup).await;
    assert_eq!(review.state, BotTaskState::Working);
    assert!(review.completion.is_none());
    expect_error(bot_manage(&two, complete(review.version, false, vec![])).await);
    let rejected = expect_task(
        bot_manage(
            &two,
            BotRequest::TaskSetState {
                bot_ref: bot.id.to_string(),
                task_id: task.id.clone(),
                expected_version: review.version,
                state: BotTaskState::Failed,
                reason: Some("Reviewer rejected the draft".into()),
                session_id: Some(session.clone()),
            },
        )
        .await,
    );
    assert_eq!(task_get(&one, &setup).await.state, BotTaskState::Failed);
    let reopened = expect_task(
        bot_manage(
            &one,
            BotRequest::TaskReopen {
                bot_ref: bot.id.to_string(),
                task_id: task.id.clone(),
                expected_version: rejected.version,
                reason: Some("Revise it".into()),
            },
        )
        .await,
    );
    assert_eq!(reopened.state, BotTaskState::Planned);
    let active = expect_task(bot_manage(&two, start_task(reopened.version)).await);
    server.clear().await;
    server.push(text_response("REVISED_SUMMARY")).await;
    submit(&two, &session, "Revise the draft.").await;
    wait_snapshot_settled(&one, &session, WAIT).await;
    assert!(
        serde_json::to_string(&one.snapshot(&session).await.unwrap())
            .unwrap()
            .contains("REVISED_SUMMARY")
    );
    let done = expect_task(bot_manage(&one, complete(active.version, true, vec![])).await);
    assert_eq!(done.state, BotTaskState::Done);
    let acceptance = done.completion.as_ref().unwrap();
    assert!(acceptance.user_acceptance);
    assert_eq!(acceptance.completed_by, "user:local");
    assert_eq!(task_get(&two, &setup).await.completion, done.completion);
    kill_daemon(&mut daemon);
    let (mut restarted, client, _) = start(&env, true).await;
    let after = task_get(&client, &setup).await;
    assert_eq!(after.state, BotTaskState::Done);
    assert_eq!(after.completion, done.completion);
    assert_eq!(after.workspace, None);
    assert_eq!(after.workspace_kind, BotWorkspaceKind::Projectless);
    assert_eq!(
        after.execution_session_source,
        active.execution_session_source
    );
    assert!(after.execution_session_source.is_some());
    assert_eq!(
        std::fs::read(env.repo.join("decoy.txt")).unwrap(),
        b"not task evidence"
    );
    assert!(after.workers.is_empty());
    assert_eq!(after.execution_session_id, Some(session));
    assert_eq!(server.request_count(), 3);
    kill_daemon(&mut restarted);
}
