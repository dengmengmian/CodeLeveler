//! Process-death cuts around durable Bot state and cross-store boundaries.
use super::*;
use leveler_client_protocol::PermissionProfile;
use leveler_client_protocol::bot::{
    BotDefaultWorkspaceChange, BotGroup, BotLifecycle, BotSessionPlacement, BotUpdate, BotView,
};
use leveler_storage::{MessageRepository, SessionRepository};
use std::os::unix::fs::MetadataExt;

const WAIT: Duration = Duration::from_secs(30);

async fn start(
    env: &Env,
    barrier: Option<(&str, &Path)>,
) -> (ManagedChild, Arc<LocalSocketRuntimeClient>) {
    let ready = env.home.join(leveler_core::new_uuid_string());
    let mut child = spawn_daemon(env, &ready, barrier);
    let json = wait_ready(&ready, &mut child, WAIT);
    assert_eq!(json["pid"], child.id());
    let path = Path::new(json["socket"].as_str().unwrap());
    let client = LocalSocketRuntimeClient::connect(path).await.unwrap();
    (child, Arc::new(client))
}

fn cut(
    client: Arc<LocalSocketRuntimeClient>,
    request: BotRequest,
    barrier: &Path,
    daemon: &mut ManagedChild,
) {
    let pending = tokio::spawn(async move {
        client
            .send(ClientCommand::ManageBots {
                requester_session_id: SessionId::new(WORKSPACE_CHANNEL),
                query_id: CommandId::generate(),
                request: Box::new(request),
            })
            .await
    });
    wait_barrier(barrier, daemon, WAIT);
    kill_daemon(daemon);
    pending.abort();
}

fn create(env: &Env) -> BotRequest {
    BotRequest::Create {
        request_id: Some(CommandId::generate()),
        create: BotCreate {
            name: "Durable identity".into(),
            description: String::new(),
            soul: Some("# Durable SOUL".into()),
            model: Some(ModelRef::parse("mock/m").unwrap()),
            thinking: None,
            default_workspace: Some(env.repo.display().to_string()),
            permission_mode: Some(PermissionProfile::FullAccess),
        },
    }
}

pub(super) async fn get(client: &LocalSocketRuntimeClient, bot_ref: &str) -> BotView {
    expect_bot(
        bot_manage(
            client,
            BotRequest::Get {
                bot_ref: bot_ref.to_owned(),
            },
        )
        .await,
    )
}

fn open(bot_ref: &str, placement: BotSessionPlacement) -> BotRequest {
    BotRequest::OpenChat {
        bot_ref: bot_ref.to_owned(),
        session_id: None,
        new_session: true,
        placement,
        request_id: Some(CommandId::generate()),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k01_sigkill_after_create_replays_same_identity_without_chat() {
    let server = MockServer::start(vec![]).await;
    let env = test_env(&server.base_url());
    let (mut d, client) = start(&env, None).await;
    let request = create(&env);
    let original = expect_bot(bot_manage(&client, request.clone()).await);
    kill_daemon(&mut d);
    let (mut d, client) = start(&env, None).await;
    let again = expect_bot(bot_manage(&client, request).await);
    assert_eq!(again.id, original.id);
    assert_eq!(again.config, original.config);
    assert_eq!(again.soul_sha256, original.soul_sha256);
    assert!(again.sessions.is_empty());
    let BotResponse::List { bots } = bot_manage(&client, BotRequest::List).await else {
        panic!("list")
    };
    assert_eq!(bots.len(), 1);
    let chat = open_chat(&client, again.id.as_str()).await;
    assert_eq!(open_chat(&client, again.id.as_str()).await, chat);
    assert_eq!(server.request_count(), 0);
    kill_daemon(&mut d);
}

async fn check_identity(db: &Database, sid: &SessionId, expected: Option<&str>) {
    let repo = SessionRepository::new(db);
    assert!(repo.get(sid).await.unwrap().is_some());
    let id = repo.identity(sid).await.unwrap();
    assert_eq!(id.as_ref().map(|i| i.id.as_str()), expected);
    if let Some(id) = id {
        assert_eq!(id.kind, "bot");
    }
}

fn group(reply: BotResponse) -> BotGroup {
    let BotResponse::Group { group } = reply else {
        panic!("group: {reply:?}")
    };
    group
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k02_sigkill_after_session_before_bot_identity() {
    recover_open(false, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k03_sigkill_after_conversation_before_member_reservation() {
    recover_open(true, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k04_sigkill_after_member_session_before_binding() {
    recover_open(true, true).await;
}

async fn recover_open(member: bool, created: bool) {
    let server = MockServer::start(vec![]).await;
    let env = test_env(&server.base_url());
    let marker = env.home.join(crash_marker());
    let boundary = if created {
        "LEVELER_TEST_AFTER_BOT_SESSION_CREATE_BARRIER"
    } else {
        "LEVELER_TEST_AFTER_GROUP_CONVERSATION_BARRIER"
    };
    let (mut d, client) = start(&env, Some((boundary, &marker))).await;
    let bot = create_p8_bot(&env, &client, "Recovery member").await;
    let request = if member {
        let peer = create_p8_bot(&env, &client, "Other member").await;
        let team = group(
            bot_manage(
                &client,
                BotRequest::GroupCreate {
                    request_id: CommandId::generate(),
                    name: "Crash Team".into(),
                    members: vec![bot.id.clone(), peer.id],
                },
            )
            .await,
        );
        BotRequest::GroupOpen {
            group_id: team.id,
            member: bot.id.clone(),
            conversation_id: None,
            placement: None,
            new_conversation: false,
        }
    } else {
        open(bot.id.as_str(), BotSessionPlacement::Default)
    };
    cut(client, request.clone(), &marker, &mut d);
    let db = Database::connect(&sessions_db_path(&env)).await.unwrap();
    let repo = SessionRepository::new(&db);
    let before = repo.list().await.unwrap();
    assert_eq!(before.len(), usize::from(created));
    if let Some(row) = before.first() {
        check_identity(&db, &SessionId::new(&row.id), None).await;
    }
    let (mut d, client) = start(&env, None).await;
    let mut id = None;
    for _ in 0..2 {
        let reply = bot_manage(&client, request.clone()).await;
        let session = if member {
            let team = group(reply);
            assert_eq!(team.conversations.len(), 1);
            let convo = &team.conversations[0];
            assert_eq!(convo.workspace, bot.config.default_workspace);
            assert_eq!(convo.member_sessions.len(), 1);
            assert_eq!(convo.member_sessions, team.sessions);
            team.sessions[&bot.id].clone()
        } else {
            expect_chat(reply)
        };
        if let Some(row) = before.first() {
            assert_eq!(session.as_str(), row.id);
        }
        if let Some(prev) = id.replace(session.clone()) {
            assert_eq!(session, prev);
        }
        check_identity(&db, &session, Some(bot.id.as_str())).await;
        assert_eq!(repo.list().await.unwrap().len(), 1);
    }
    assert_eq!(server.request_count(), 0);
    kill_daemon(&mut d);
}

pub(super) fn task_create(bot: &BotView, chat: SessionId) -> BotRequest {
    BotRequest::TaskCreate {
        bot_ref: bot.id.to_string(),
        request_id: Some(CommandId::generate()),
        create: BotTaskCreate {
            title: "Recover task".into(),
            description: "Create the declared delivery file".into(),
            acceptance: vec![BotTaskAcceptance {
                id: "file".into(),
                description: "result.txt present".into(),
                check: Some(BotTaskCheck::WorkspaceFile {
                    path: "result.txt".into(),
                    min_bytes: 1,
                }),
            }],
            workspace: None,
            session_id: Some(chat),
        },
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k05_sigkill_after_task_commit_before_start() {
    let server = MockServer::start(vec![]).await;
    let env = test_env(&server.base_url());
    let (mut d, client) = start(&env, None).await;
    let bot = create_p8_bot(&env, &client, "Recovery").await;
    let chat = open_chat(&client, bot.id.as_str()).await;
    let request = task_create(&bot, chat.clone());
    let original = expect_task(bot_manage(&client, request.clone()).await);
    kill_daemon(&mut d);
    let (mut d, client) = start(&env, None).await;
    let task = expect_task(bot_manage(&client, request).await);
    assert_eq!(task.id, original.id);
    assert_eq!(task.version, original.version);
    assert_eq!(task.workspace, bot.config.default_workspace);
    assert_eq!(task.execution_session_id, Some(chat));
    assert_eq!(task.state, BotTaskState::Planned);
    assert!(task.workers.is_empty() && task.completion.is_none() && task.started_at.is_none());
    assert_eq!(server.request_count(), 0);
    kill_daemon(&mut d);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k11_sigkill_after_worker_file_write_retry_preserves_inode_and_digest() {
    let server = MockServer::start(vec![
        tool_call_with_usage(
            "write-result",
            "write",
            serde_json::json!({"path":"result.txt","content":"controlled result\n"}),
            100,
            20,
        ),
        goal_complete_response("Delivered the declared result"),
        text_response("Worker done."),
        text_response("Main observed the result."),
    ])
    .await;
    let env = test_env(&server.base_url());
    leveler_test_support::git::init_repo(&env.repo);
    leveler_test_support::git::run(&env.repo, &["commit", "--allow-empty", "-qm", "init"]);
    let marker = env.home.join(crash_marker());
    let (mut d, client) = start(
        &env,
        Some(("LEVELER_TEST_AFTER_WORKER_DELIVERY_WRITE_BARRIER", &marker)),
    )
    .await;
    let bot = create_p8_bot(&env, &client, "Recovery").await;
    let chat = open_chat(&client, bot.id.as_str()).await;
    let task = expect_task(bot_manage(&client, task_create(&bot, chat.clone())).await);
    let setup = Setup {
        bot_ref: bot.id.to_string(),
        task_id: task.id,
        chat,
    };
    let worker = expect_worker(bot_manage(&client, worker_create_request(&setup)).await);
    let done = wait_worker_settled(&client, &setup, &worker.id, WAIT).await;
    assert_eq!(done.state, BotWorkerState::Completed, "{done:?}");
    wait_wake_marker_count(&client, &setup.chat, 1, WAIT).await;
    wait_snapshot_settled(&client, &setup.chat, WAIT).await;
    let path = env.repo.join("result.txt");
    assert!(!path.exists());
    let req = BotRequest::WorkerDeliver {
        bot_ref: setup.bot_ref.clone(),
        task_id: setup.task_id.clone(),
        worker_id: worker.id.clone(),
        paths: vec!["result.txt".into()],
        overwrite: false,
        request_id: Some(CommandId::generate()),
        session_id: None,
    };
    cut(client, req.clone(), &marker, &mut d);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "controlled result\n"
    );
    let inode = std::fs::metadata(&path).unwrap().ino();
    let (mut d, client) = start(&env, None).await;
    let reply = bot_manage(&client, req).await;
    let BotResponse::WorkerDelivery { delivery } = reply else {
        panic!("delivery {reply:?}")
    };
    assert_eq!(delivery.files.len(), 1);
    assert_eq!(delivery.files[0].status, "already_current");
    assert_eq!(std::fs::metadata(&path).unwrap().ino(), inode);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "controlled result\n"
    );
    assert_eq!(task_get(&client, &setup).await.state, BotTaskState::Waiting);
    assert_eq!(
        worker_get(&client, &setup, &worker.id).await.usage,
        done.usage
    );
    assert_eq!(server.request_count(), 4);
    kill_daemon(&mut d);
}

fn swap_project(env: &mut Env, project: &Path) -> PathBuf {
    std::fs::create_dir_all(project).unwrap();
    std::mem::replace(&mut env.repo, project.to_path_buf())
}

fn update(bot: &BotView, mode: PermissionProfile, change: BotDefaultWorkspaceChange) -> BotRequest {
    let mut config = bot.config.clone();
    config.permission_mode = mode;
    BotRequest::Update {
        bot_ref: bot.id.to_string(),
        expected_version: bot.config_version,
        update: BotUpdate {
            name: bot.name.clone(),
            description: bot.description.clone(),
            config,
            default_workspace_change: change,
            clear_thinking: false,
        },
    }
}

// Freeze only this test's peer until the writing daemon dies. Seeing state T
// makes the "before remote observation" side of the crash cut deterministic.
fn peer_signal(daemon: &mut ManagedChild, signal: &str) {
    assert!(daemon.try_wait().unwrap().is_none());
    let pid = daemon.id().to_string();
    assert!(
        Command::new("kill")
            .args([signal, &pid])
            .status()
            .unwrap()
            .success()
    );
    if signal == "-STOP" {
        let deadline = Instant::now() + WAIT;
        loop {
            let status = Command::new("ps")
                .args(["-o", "state=", "-p", &pid])
                .output()
                .unwrap();
            assert!(status.status.success());
            if String::from_utf8_lossy(&status.stdout)
                .trim()
                .starts_with('T')
            {
                break;
            }
            assert!(Instant::now() < deadline, "peer did not stop");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k19_sigkill_after_pause_before_remote_cancel() {
    remote_enforcement(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k20_sigkill_after_narrowing_before_remote_tool_authorization() {
    remote_enforcement(false).await;
}

async fn remote_enforcement(pause: bool) {
    let release = Arc::new(tokio::sync::Notify::new());
    let server = MockServer::start(vec![]).await;
    let mut env = test_env(&server.base_url());
    let outside = env._tmp.path().join("outside.txt");
    let call = serde_json::json!({"choices":[{"delta":{"tool_calls":[{
        "index":0,"id":"outside","type":"function",
        "function":{"name":"command","arguments":serde_json::json!({"command":format!("echo guarded > '{}'",outside.display())}).to_string()}
    }]}}]});
    server.push(MockResponse::GatedSse{
        first:"data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n".into(),
        tail:format!("data: {call}\n\ndata: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\ndata: [DONE]\n\n"),
        release:release.clone(),
    }).await;
    let (mut peer, owner) = start(&env, None).await;
    let bot = expect_bot(bot_manage(&owner, create(&env)).await);
    let chat = open_chat(&owner, bot.id.as_str()).await;
    let mut events = owner.subscribe_session(&chat);
    let other = env._tmp.path().join("control");
    swap_project(&mut env, &other);
    let marker = env.home.join(crash_marker());
    let boundary = if pause {
        "LEVELER_TEST_AFTER_BOT_PAUSE_BARRIER"
    } else {
        "LEVELER_TEST_AFTER_BOT_CONFIG_UPDATE_BARRIER"
    };
    let (mut d, controller) = start(&env, Some((boundary, &marker))).await;
    owner
        .send(ClientCommand::SubmitMessage {
            session_id: chat.clone(),
            content: "Run the isolated authorization check.".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let deadline = Instant::now() + WAIT;
    while server.request_count() == 0 {
        assert!(Instant::now() < deadline, "peer did not run");
        tokio::task::yield_now().await;
    }
    peer_signal(&mut peer, "-STOP");
    let request = if pause {
        BotRequest::Pause {
            bot_ref: bot.id.to_string(),
            cancel_active: true,
        }
    } else {
        update(
            &bot,
            PermissionProfile::RequestApproval,
            BotDefaultWorkspaceChange::Keep,
        )
    };
    cut(controller, request, &marker, &mut d);
    peer_signal(&mut peer, "-CONT");
    if !pause {
        release.notify_one();
    }
    tokio::time::timeout(WAIT, async {
        loop {
            match events.recv().await.unwrap() {
                RuntimeEvent::TurnCancelled | RuntimeEvent::TurnInterrupted if pause => break,
                RuntimeEvent::ApprovalRequested { .. } if !pause => break,
                _ => {}
            }
        }
    })
    .await
    .expect("peer must enforce durable change without the writer");
    let (mut d, controller) = start(&env, None).await;
    let current = get(&controller, bot.id.as_str()).await;
    if pause {
        assert_eq!(current.lifecycle, BotLifecycle::Paused);
        assert!(
            owner
                .send(ClientCommand::SubmitMessage {
                    session_id: chat,
                    content: "blocked".into(),
                    attachments: vec![]
                })
                .await
                .is_err()
        );
    } else {
        assert_eq!(
            current.config.permission_mode,
            PermissionProfile::RequestApproval
        );
        assert!(!current.pending.is_empty());
    }
    assert!(!outside.exists());
    assert_eq!(server.request_count(), 1);
    kill_daemon(&mut peer);
    kill_daemon(&mut d);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k21_sigkill_after_default_commit_before_ack_preserves_fixed_context() {
    let server = MockServer::start(vec![]).await;
    let mut env = test_env(&server.base_url());
    let marker = env.home.join(crash_marker());
    let (mut d, client) = start(
        &env,
        Some(("LEVELER_TEST_AFTER_BOT_CONFIG_UPDATE_BARRIER", &marker)),
    )
    .await;
    let bot = create_p8_bot(&env, &client, "Fixed target").await;
    let setup = bound(&client, &bot).await;
    let project = env._tmp.path().join("next");
    std::fs::create_dir_all(&project).unwrap();
    let change = update(
        &bot,
        bot.config.permission_mode,
        BotDefaultWorkspaceChange::Set {
            path: project.display().to_string(),
        },
    );
    cut(client, change.clone(), &marker, &mut d);
    let (mut d, client) = start(&env, None).await;
    let updated = get(&client, bot.id.as_str()).await;
    assert_eq!(updated.config_version, bot.config_version + 1);
    assert_eq!(
        updated.config.default_workspace,
        Some(project.canonicalize().unwrap().display().to_string())
    );
    expect_error(bot_manage(&client, change).await);
    assert_eq!(updated.sessions[0].session_id, setup.chat);
    assert_eq!(updated.sessions[0].workspace, bot.config.default_workspace);
    let task = task_get(&client, &setup).await;
    assert_eq!(task.execution_session_id, Some(setup.chat.clone()));
    assert_eq!(task.workspace, bot.config.default_workspace);
    swap_project(&mut env, &project);
    let (mut peer, other) = start(&env, None).await;
    assert_ne!(open_chat(&other, bot.id.as_str()).await, setup.chat);
    assert_eq!(server.request_count(), 0);
    kill_daemon(&mut peer);
    kill_daemon(&mut d);
}

async fn bound(client: &LocalSocketRuntimeClient, bot: &BotView) -> Setup {
    let chat = open_chat(client, bot.id.as_str()).await;
    let task = expect_task(bot_manage(client, task_create(bot, chat.clone())).await);
    Setup {
        bot_ref: bot.id.to_string(),
        task_id: task.id,
        chat,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k22_sigkill_before_wake_after_project_switch_never_routes_to_new_default() {
    let server = MockServer::start(vec![
        goal_complete_response("Worker finished"),
        text_response("Result recorded."),
        text_response("Main observed the single event."),
    ])
    .await;
    let mut env = test_env(&server.base_url());
    let marker = env.home.join(crash_marker());
    let (mut d, client) = start(
        &env,
        Some(("LEVELER_TEST_BEFORE_BOT_WAKE_BARRIER", &marker)),
    )
    .await;
    let bot = create_p8_bot(&env, &client, "Switch").await;
    let setup = bound(&client, &bot).await;
    let project = env._tmp.path().join("next");
    let original = swap_project(&mut env, &project);
    let (mut peer, other) = start(&env, None).await;
    let change = update(
        &bot,
        bot.config.permission_mode,
        BotDefaultWorkspaceChange::Set {
            path: project.display().to_string(),
        },
    );
    expect_bot(bot_manage(&other, change).await);
    let wrong = open_chat(&other, bot.id.as_str()).await;
    let worker = expect_worker(bot_manage(&client, worker_create_request(&setup)).await);
    wait_barrier(&marker, &mut d, WAIT);
    kill_daemon(&mut d);
    assert_eq!(server.request_count(), 2);
    swap_project(&mut env, &original);
    let (mut d, client) = start(&env, None).await;
    assert_eq!(
        wait_wake_marker_count(&client, &setup.chat, 1, WAIT).await,
        1
    );
    wait_snapshot_settled(&client, &setup.chat, WAIT).await;
    let task = task_get(&client, &setup).await;
    assert_eq!(task.workspace, bot.config.default_workspace);
    assert_eq!(task.execution_session_id, Some(setup.chat));
    assert_eq!(task.state, BotTaskState::Waiting);
    assert_eq!(task.workers.len(), 1);
    assert_eq!(task.workers[0].id, worker.id);
    assert_eq!(task.workers[0].attempt, 1);
    assert_eq!(task.workers[0].state, BotWorkerState::Completed);
    assert!(other.snapshot(&wrong).await.unwrap().messages.is_empty());
    assert_eq!(server.request_count(), 3);
    kill_daemon(&mut peer);
    kill_daemon(&mut d);
}

async fn database_for(env: &Env, session: &SessionId) -> Database {
    let stores = std::fs::read_dir(env.home.join("state/projects")).unwrap();
    for entry in stores {
        let file = entry.unwrap().path().join("sessions.db");
        if file.is_file() {
            let db = Database::connect(&file).await.unwrap();
            if SessionRepository::new(&db)
                .get(session)
                .await
                .unwrap()
                .is_some()
            {
                return db;
            }
        }
    }
    panic!("session not found")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k24_sigkill_archive_then_delete_across_two_session_stores() {
    let server = MockServer::start(vec![]).await;
    let mut env = test_env(&server.base_url());
    let marker = env.home.join(crash_marker());
    let (mut d, client) = start(
        &env,
        Some(("LEVELER_TEST_AFTER_BOT_ARCHIVE_BARRIER", &marker)),
    )
    .await;
    let bot = create_p8_bot(&env, &client, "Retired").await;
    let first = open_chat(&client, bot.id.as_str()).await;
    let other = env._tmp.path().join("next");
    let original = swap_project(&mut env, &other);
    let (mut peer, remote) = start(&env, None).await;
    let second = expect_chat(
        bot_manage(
            &remote,
            open(
                bot.id.as_str(),
                BotSessionPlacement::Project {
                    path: other.display().to_string(),
                },
            ),
        )
        .await,
    );
    let local_db = database_for(&env, &first).await;
    let remote_db = database_for(&env, &second).await;
    swap_project(&mut env, &original);
    cut(
        client,
        BotRequest::Archive {
            bot_ref: bot.id.to_string(),
        },
        &marker,
        &mut d,
    );
    let marker = env.home.join(crash_marker());
    let (mut d, client) = start(
        &env,
        Some((
            "LEVELER_TEST_AFTER_BOT_LOCAL_IDENTITY_CLEAR_BARRIER",
            &marker,
        )),
    )
    .await;
    assert_eq!(
        get(&client, bot.id.as_str()).await.lifecycle,
        BotLifecycle::Archived
    );
    check_identity(&local_db, &first, Some(bot.id.as_str())).await;
    check_identity(&remote_db, &second, Some(bot.id.as_str())).await;
    let resume = BotRequest::Resume {
        bot_ref: bot.id.to_string(),
    };
    assert_eq!(
        expect_bot(bot_manage(&client, resume.clone()).await).lifecycle,
        BotLifecycle::Active
    );
    let delete = BotRequest::Delete {
        bot_ref: bot.id.to_string(),
    };
    cut(client, delete.clone(), &marker, &mut d);
    check_identity(&local_db, &first, None).await;
    check_identity(&remote_db, &second, Some(bot.id.as_str())).await;
    let (mut d, client) = start(&env, None).await;
    assert_eq!(
        get(&client, bot.id.as_str()).await.lifecycle,
        BotLifecycle::Archived
    );
    let (code, _) = expect_error(bot_manage(&remote, resume).await);
    assert_eq!(code, "blocked");
    assert!(
        matches!(bot_manage(&client,delete).await,BotResponse::Deleted{bot_id} if bot_id==bot.id)
    );
    check_identity(&local_db, &first, None).await;
    check_identity(&remote_db, &second, None).await;
    expect_error(
        bot_manage(
            &remote,
            BotRequest::Get {
                bot_ref: bot.id.to_string(),
            },
        )
        .await,
    );
    assert_eq!(server.request_count(), 0);
    kill_daemon(&mut peer);
    kill_daemon(&mut d);
}

fn cli(env: &Env, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_leveler"))
        .arg("--repo")
        .arg(&env.repo)
        .args(args)
        .env("LEVELER_HOME", &env.home)
        .env("HOME", &env.home)
        .env("LEVELER_CONFIG_DIR", &env.config_dir)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cold_store_history_and_same_session_ids_keep_worker_and_group_authority_local() {
    let server = MockServer::start(vec![
        goal_complete_response("Review complete"),
        text_response("Result recorded."),
        text_response("Wake consumed."),
        tool_call_with_usage(
            "local_read",
            "read",
            serde_json::json!({"path":"local.txt"}),
            10,
            1,
        ),
        text_response("Private project B."),
    ])
    .await;
    let mut env = test_env(&server.base_url());
    let model = env.config_dir.join("models/m.yaml");
    std::fs::write(
        &model,
        std::fs::read_to_string(&model)
            .unwrap()
            .replace("vision: false", "vision: true"),
    )
    .unwrap();
    let (mut a, client) = start(&env, None).await;
    let bot = create_p8_bot(&env, &client, "Collision").await;
    let peer = create_p8_bot(&env, &client, "Another member").await;
    let setup = bound(&client, &bot).await;
    let worker = expect_worker(bot_manage(&client, worker_create_request(&setup)).await);
    let worker = wait_worker_settled(&client, &setup, &worker.id, WAIT).await;
    assert_eq!(worker.state, BotWorkerState::Completed);
    let worker_sid = worker.session_id.clone().unwrap();
    wait_wake_marker_count(&client, &setup.chat, 1, WAIT).await;
    wait_snapshot_settled(&client, &setup.chat, WAIT).await;
    let team = group(
        bot_manage(
            &client,
            BotRequest::GroupCreate {
                request_id: CommandId::generate(),
                name: "Store A Team".into(),
                members: vec![bot.id.clone(), peer.id],
            },
        )
        .await,
    );
    let team = group(
        bot_manage(
            &client,
            BotRequest::GroupOpen {
                group_id: team.id,
                member: bot.id.clone(),
                conversation_id: None,
                placement: None,
                new_conversation: false,
            },
        )
        .await,
    );
    let group_sid = team.sessions[&bot.id].clone();
    let db_a = database_for(&env, &setup.chat).await;
    let other = env._tmp.path().join("offline");
    let original = swap_project(&mut env, &other);
    let (mut b, remote) = start(&env, None).await;
    let second = expect_chat(
        bot_manage(
            &remote,
            open(
                bot.id.as_str(),
                BotSessionPlacement::Project {
                    path: other.display().to_string(),
                },
            ),
        )
        .await,
    );
    let db_b = database_for(&env, &second).await;
    let repo_b = SessionRepository::new(&db_b);
    let template = repo_b.get(&second).await.unwrap().unwrap();
    let identity = repo_b.identity(&second).await.unwrap().unwrap();
    // Distinct databases can hold equally named sessions. Seed ordinary Bot
    // chats without importing any of A's Worker/group/turn relationships.
    for sid in [&worker_sid, &group_sid] {
        let mut record = template.clone();
        record.id = sid.to_string();
        repo_b.create(&record).await.unwrap();
        repo_b
            .set_identity(sid, &identity, leveler_core::now())
            .await
            .unwrap();
    }
    kill_daemon(&mut b);
    kill_daemon(&mut a);
    swap_project(&mut env, &original);
    let offline = env._tmp.path().join("unavailable");
    std::fs::rename(&other, &offline).unwrap();
    let (mut a, client) = start(&env, None).await;
    let check = cli(&env, &["bot", "show", bot.id.as_str(), "--json"]);
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let listing: BotView = serde_json::from_slice(&check.stdout).unwrap();
    let stores = listing
        .sessions
        .iter()
        .filter(|s| s.session_id == worker_sid)
        .collect::<Vec<_>>();
    assert_eq!(stores.len(), 2, "offline history is still discoverable");
    assert_ne!(stores[0].source_id, stores[1].source_id);
    let owner = stores
        .iter()
        .find(|s| s.workspace == bot.config.default_workspace)
        .unwrap();
    let other_store = stores
        .iter()
        .find(|s| s.workspace != bot.config.default_workspace)
        .unwrap();
    assert_eq!(owner.worker_id.as_ref(), Some(&worker.id));
    assert!(
        other_store.worker_id.is_none(),
        "another store's main session is not a Worker"
    );
    assert!(listing.pending.is_empty());
    let conflict = cli(
        &env,
        &[
            "bot",
            "chat",
            bot.id.as_str(),
            "--session",
            worker_sid.as_str(),
        ],
    );
    assert!(!conflict.status.success());
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("multiple stores"));
    for (sid, reason) in [
        (second.as_str(), "is unavailable"),
        ("missing-f9-session", "was not found"),
    ] {
        let attempt = cli(&env, &["bot", "chat", bot.id.as_str(), "--session", sid]);
        assert!(!attempt.status.success());
        let error = String::from_utf8_lossy(&attempt.stderr);
        assert!(error.contains(reason), "{error}");
    }
    assert!(!other.exists());
    assert_eq!(repo_b.list().await.unwrap().len(), 3);
    std::fs::rename(&offline, &other).unwrap();
    swap_project(&mut env, &other);
    let (mut b, remote) = start(&env, None).await;
    let recovered = group(
        bot_manage(
            &client,
            BotRequest::GroupGet {
                group_id: team.id.clone(),
            },
        )
        .await,
    );
    assert_eq!(recovered.conversations, team.conversations);
    for sid in [&worker_sid, &group_sid] {
        let id = remote.snapshot(sid).await.unwrap().identity.unwrap();
        assert_eq!(id.name, bot.name);
        assert!(id.worker_id.is_none());
        let chat = expect_chat(
            bot_manage(
                &remote,
                BotRequest::OpenChat {
                    bot_ref: bot.id.to_string(),
                    session_id: Some(sid.clone()),
                    new_session: false,
                    placement: BotSessionPlacement::Default,
                    request_id: None,
                },
            )
            .await,
        );
        assert_eq!(&chat, sid);
        let independent = expect_task(bot_manage(&remote, task_create(&bot, chat)).await);
        assert_eq!(
            independent.execution_session_source.as_deref(),
            Some(other_store.source_id.as_str())
        );
        assert!(independent.origin_run_id.is_none() && independent.group_budget.is_none());
    }
    let original_messages = MessageRepository::new(&db_a)
        .load(&worker_sid)
        .await
        .unwrap();
    let mut events = remote.subscribe_session(&worker_sid);
    remote.send(ClientCommand::AddAttachmentData{
        session_id:worker_sid.clone(), name:"pixel.png".into(),
        data_base64:"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4//8/AAX+Av4N70a4AAAAAElFTkSuQmCC".into(),
    }).await.unwrap();
    let image = tokio::time::timeout(WAIT, async {
        loop {
            match events.recv().await.unwrap() {
                RuntimeEvent::AttachmentAdded { attachment, .. } => break attachment,
                RuntimeEvent::AttachmentProcessingFailed { error, .. } => panic!("{error}"),
                _ => {}
            }
        }
    })
    .await
    .expect("image imported in B");
    std::fs::write(env.repo.join("local.txt"), "STORE_B_ONLY_TOOL_RESULT").unwrap();
    remote
        .send(ClientCommand::SubmitMessage {
            session_id: worker_sid.clone(),
            content: "B_ONLY_MESSAGE".into(),
            attachments: vec![image],
        })
        .await
        .unwrap();
    let deadline = Instant::now() + WAIT;
    while server.request_count() < 5 {
        assert!(Instant::now() < deadline);
        tokio::task::yield_now().await;
    }
    wait_snapshot_settled(&remote, &worker_sid, WAIT).await;
    let private = remote.snapshot(&worker_sid).await.unwrap().messages;
    assert!(
        private
            .iter()
            .any(|m| m.text.contains("B_ONLY_MESSAGE") && m.images == 1)
    );
    let requests = server.request_bodies().await;
    assert!(requests[3].contains("image_url"));
    assert!(requests[4].contains("STORE_B_ONLY_TOOL_RESULT"));
    assert!(
        requests[..3]
            .iter()
            .all(|body| !body.contains("STORE_B_ONLY_TOOL_RESULT") && !body.contains("image_url"))
    );
    assert_eq!(
        MessageRepository::new(&db_a)
            .load(&worker_sid)
            .await
            .unwrap(),
        original_messages
    );
    assert!(
        client
            .snapshot(&group_sid)
            .await
            .unwrap()
            .identity
            .unwrap()
            .name
            .contains("Store A Team")
    );
    assert_eq!(repo_b.list().await.unwrap().len(), 3);
    check_identity(&db_a, &worker_sid, Some(bot.id.as_str())).await;
    assert_eq!(server.request_count(), 5);
    let persisted = MessageRepository::new(&db_b)
        .load(&worker_sid)
        .await
        .unwrap();
    assert!(
        persisted
            .iter()
            .any(|row| row.contains("STORE_B_ONLY_TOOL_RESULT"))
    );
    // The projection generates fresh UI message IDs. Compare durable transcript
    // rows byte for byte, and verify the image remains in the reopened view.
    kill_daemon(&mut b);
    let (mut b, remote) = start(&env, None).await;
    assert_eq!(
        MessageRepository::new(&db_b)
            .load(&worker_sid)
            .await
            .unwrap(),
        persisted
    );
    assert!(
        remote
            .snapshot(&worker_sid)
            .await
            .unwrap()
            .messages
            .iter()
            .any(|m| m.text.contains("B_ONLY_MESSAGE") && m.images == 1)
    );
    // A refusal on the peer must precede both local Session access and
    // creation of a durable continuation attempt in the shared store.
    let before = worker_get(&remote, &setup, &worker.id).await;
    let wrong = BotRequest::WorkerContinue {
        bot_ref: setup.bot_ref.clone(),
        worker_id: worker.id.clone(),
        request_id: Some(CommandId::generate()),
        content: "This belongs only to A.".into(),
    };
    assert_eq!(
        expect_error(bot_manage(&remote, wrong).await).0,
        "wrong_workspace"
    );
    let after = worker_get(&remote, &setup, &worker.id).await;
    assert_eq!(after.attempt, before.attempt);
    assert_eq!(after.state, before.state);
    assert_eq!(after.version, before.version);
    assert_eq!(server.request_count(), 5);
    server.clear().await;
    let approval =
        super::client_races::park(&env, &server, &remote, &worker_sid, "collision").await;
    assert!(
        client
            .snapshot(&worker_sid)
            .await
            .unwrap()
            .pending_interactions
            .is_empty()
    );
    let projected = worker_get(&remote, &setup, &worker.id).await;
    assert_eq!(
        projected.pending_count, 0,
        "A's Worker must not inherit B's approval"
    );
    assert!(
        projected.usage.is_none(),
        "B cannot reconcile A's Worker usage from a local session with the same ID"
    );
    assert!(task_get(&client, &setup).await.pending.is_empty());
    let local = get(&client, bot.id.as_str()).await;
    let pending = local
        .pending
        .iter()
        .find(|p| p.request_id == approval.as_str())
        .unwrap();
    assert_eq!(pending.source_id, other_store.source_id);
    for session in local.sessions.iter().filter(|s| s.session_id == worker_sid) {
        assert_eq!(
            session.pending_count,
            u32::from(session.source_id == other_store.source_id)
        );
    }
    remote
        .send(ClientCommand::CancelCurrentTurn {
            session_id: worker_sid.clone(),
        })
        .await
        .unwrap();
    tokio::time::timeout(WAIT, async {
        loop {
            let after = remote.snapshot(&worker_sid).await.unwrap();
            if after.status != "running" && after.pending_interactions.is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("approval and turn cancelled in B");
    assert!(env.repo.join("fixture-collision").exists());
    assert!(!env.repo.join("collision.log").exists());
    remote
        .send(ClientCommand::DeleteSession {
            session_id: group_sid.clone(),
        })
        .await
        .unwrap();
    assert!(repo_b.get(&group_sid).await.unwrap().is_none());
    check_identity(&db_a, &group_sid, Some(bot.id.as_str())).await;
    assert!(
        client
            .snapshot(&group_sid)
            .await
            .unwrap()
            .identity
            .unwrap()
            .name
            .contains("Store A Team")
    );
    assert_eq!(server.request_count(), 6);
    kill_daemon(&mut a);
    kill_daemon(&mut b);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn g07_reject_illegal_placement_before_session_or_group_creation() {
    let server = MockServer::start(vec![]).await;
    let env = test_env(&server.base_url());
    let (mut daemon, client) = start(&env, None).await;
    let bot = create_p8_bot(&env, &client, "Placement").await;
    let peer = create_p8_bot(&env, &client, "Peer").await;
    let chat = open_chat(&client, bot.id.as_str()).await;
    let db = database_for(&env, &chat).await;
    let sessions = SessionRepository::new(&db);
    let project = |path: &Path| BotSessionPlacement::Project {
        path: path.display().to_string(),
    };
    let alias = env._tmp.path().join("data-alias");
    std::os::unix::fs::symlink(&env.home, &alias).unwrap();
    let file = env._tmp.path().join("plain-file");
    std::fs::write(&file, b"untouched").unwrap();
    let other = env._tmp.path().join("other-project");
    std::fs::create_dir(&other).unwrap();
    let managed = BotSessionPlacement::SessionWorkspace {
        base: other.display().to_string(),
    };
    for (placement, code) in [
        (project(Path::new("relative")), "invalid"),
        (project(Path::new("/")), "invalid"),
        (project(&env._tmp.path().join("missing")), "invalid"),
        (project(&file), "invalid"),
        (project(&env.home), "invalid"),
        (project(&alias), "invalid"),
        (
            BotSessionPlacement::SessionWorkspace {
                base: alias.display().to_string(),
            },
            "invalid",
        ),
        (project(&other), "wrong_workspace"),
        (BotSessionPlacement::Projectless, "wrong_workspace"),
        (managed.clone(), "wrong_workspace"),
    ] {
        let request = open(bot.id.as_str(), placement.clone());
        let failure = expect_error(bot_manage(&client, request).await);
        assert_eq!(failure.0, code, "{placement:?} => {failure:?}");
    }
    let request = BotRequest::OpenChat {
        bot_ref: bot.id.to_string(),
        new_session: false,
        session_id: Some(chat.clone()),
        request_id: None,
        placement: project(&other),
    };
    assert_eq!(
        expect_error(bot_manage(&client, request).await).0,
        "invalid"
    );
    let team = group(
        bot_manage(
            &client,
            BotRequest::GroupCreate {
                request_id: CommandId::generate(),
                name: "Placement group".into(),
                members: vec![bot.id.clone(), peer.id],
            },
        )
        .await,
    );
    let invalid_group = BotRequest::GroupOpen {
        group_id: team.id.clone(),
        member: bot.id.clone(),
        conversation_id: None,
        new_conversation: true,
        placement: Some(managed),
    };
    assert_eq!(
        expect_error(bot_manage(&client, invalid_group).await).0,
        "invalid"
    );
    let recovered = group(bot_manage(&client, BotRequest::GroupGet { group_id: team.id }).await);
    assert!(recovered.conversations.is_empty());
    assert_eq!(sessions.list().await.unwrap().len(), 1);
    check_identity(&db, &chat, Some(bot.id.as_str())).await;
    assert_eq!(open_chat(&client, bot.id.as_str()).await, chat);
    assert!(std::fs::read_dir(&other).unwrap().next().is_none());
    assert_eq!(std::fs::read(&file).unwrap(), b"untouched");
    assert_eq!(server.request_count(), 0);
    kill_daemon(&mut daemon);
}
