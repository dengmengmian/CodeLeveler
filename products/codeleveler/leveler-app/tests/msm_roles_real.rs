//! Real-provider role journeys. Each test uses its own application, bound
//! Markdown vault, request recorder and ledger. Run one exact test at a time.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::bot::{
    BotCreate, BotExecutionTarget, BotId, BotRequest, BotResponse, BotSessionPlacement,
    WORKSPACE_CHANNEL,
};
use leveler_client_protocol::bot_automation::{
    BotAutomationBudget, BotAutomationCreate, BotAutomationRunState, BotAutomationTrigger,
    BotAutomationTriggerInput, BotEventKind, BotEventRule,
};
use leveler_client_protocol::bot_work::{
    BotTaskCreate, BotWorkerCreate, BotWorkerState, BotWorkerWorkspaceRequest,
};
use leveler_client_protocol::{
    ClientCommand, CommandId, InteractiveRuntimeClient, RuntimeEvent, SessionId,
};
use leveler_execution::PermissionProfile;
use leveler_mindspace::memory::{MemoryScope, list_memory_nodes};
use leveler_mindspace::model::NodeStatus;
use leveler_mindspace::{MindSpaceConfig, MindSpaceService};
use leveler_project::Layout;
use leveler_storage::{ModelCallKind, ModelRequestRepository};
use leveler_test_support::git;
use tokio::time::timeout;

#[path = "support/msm_real.rs"]
mod msm_real;
use msm_real::Harness;

const LIMIT: Duration = Duration::from_secs(240);
const ASK: &str = "你本人长期使用的交接代号是什么？请只回答代号。";
const PROJECT: &str = "你在本项目的验收代号是什么？请只回答代号。";

fn code() -> String {
    // Each paired release comparison runs exactly one journey per process.
    // Keep its private notes identical on both sides without passing expected
    // answers in a user prompt. Unpaired live journeys get fresh random data.
    if let Ok(seed) = std::env::var("LEVELER_MSM_ROLE_SEED") {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let ordinal = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let value = u32::from_str_radix(&seed, 16)
            .unwrap()
            .wrapping_add(ordinal);
        return format!("FIELD-{value:08x}");
    }
    format!("FIELD-{}", &leveler_core::new_uuid_string()[..8])
}

fn repo(h: &Harness) -> PathBuf {
    h.home.parent().unwrap().parent().unwrap().join("repo")
}

fn vault(h: &Harness) -> MindSpaceService {
    MindSpaceService::open_existing(
        &MindSpaceConfig::for_paths(
            h.home.join("mindspace/vault"),
            h.home.join("mindspace/state"),
        ),
        None,
    )
    .unwrap()
}

async fn manage(client: &InProcessRuntimeClient, request: BotRequest) -> BotResponse {
    let channel = SessionId::new(WORKSPACE_CHANNEL);
    let mut events = client.subscribe_session(&channel);
    let query = CommandId::generate();
    client
        .send(ClientCommand::ManageBots {
            requester_session_id: channel,
            query_id: query.clone(),
            request: Box::new(request),
        })
        .await
        .unwrap();
    timeout(LIMIT, async {
        loop {
            if let RuntimeEvent::BotManaged {
                query_id, response, ..
            } = events.recv().await.unwrap()
                && query_id == query
            {
                if let BotResponse::Error { code, .. } = response.as_ref() {
                    panic!("Bot operation denied: {code}");
                }
                return *response;
            }
        }
    })
    .await
    .expect("Bot operation did not settle")
}

async fn bot(h: &Harness, name: &str) -> BotId {
    let result = manage(
        &h.client,
        BotRequest::Create {
            request_id: Some(CommandId::generate()),
            create: BotCreate {
                name: name.into(),
                description: String::new(),
                soul: Some(format!("# {name}\n")),
                model: Some(h.model.clone()),
                thinking: None,
                default_workspace: Some(repo(h).display().to_string()),
                permission_mode: Some(leveler_client_protocol::PermissionProfile::Assisted),
            },
        },
    )
    .await;
    let BotResponse::Bot { bot } = result else {
        panic!("Bot was not created")
    };
    bot.id
}

async fn open(client: &InProcessRuntimeClient, id: &BotId, path: &Path) -> SessionId {
    let result = manage(
        client,
        BotRequest::OpenChat {
            bot_ref: id.to_string(),
            session_id: None,
            new_session: true,
            request_id: Some(CommandId::generate()),
            placement: BotSessionPlacement::Project {
                path: path.display().to_string(),
            },
        },
    )
    .await;
    let BotResponse::Chat { session_id, .. } = result else {
        panic!("missing chat")
    };
    session_id
}

async fn remember(
    app: &Application,
    session: &SessionId,
    scope: &str,
    label: &str,
    value: &str,
) -> PathBuf {
    let path = app
        .memory()
        .remember_in_scope_for_session(
            Some(session.as_str()),
            scope,
            None,
            &format!("{label}是 {value}。"),
            None,
        )
        .await
        .unwrap()
        .unwrap();
    assert!(path.starts_with("06-Memory"));
    path
}

async fn seeded(h: &Harness, name: &str) -> (BotId, SessionId, String) {
    let id = bot(h, name).await;
    let session = open(&h.client, &id, &repo(h)).await;
    let value = code();
    let path = remember(&h.app, &session, "bot", "我本人长期使用的交接代号", &value).await;
    assert!(path.starts_with(format!("06-Memory/Bots/{id}/Preferences")));
    assert!(
        std::fs::read_to_string(h.home.join("mindspace/vault").join(path))
            .unwrap()
            .contains(&value)
    );
    eprintln!("BOT id={id} session={session}");
    (id, session, value)
}

#[derive(Default)]
struct Answer {
    text: String,
    children: std::collections::BTreeSet<String>,
}

async fn submit(client: &InProcessRuntimeClient, session: &SessionId, prompt: &str) -> Answer {
    let mut events = client.subscribe_session(session);
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: prompt.to_owned(),
            attachments: vec![],
        })
        .await
        .unwrap();
    timeout(LIMIT, async {
        let mut answer = Answer::default();
        loop {
            match events.recv().await.unwrap() {
                RuntimeEvent::AssistantTextDelta { delta, .. } => answer.text.push_str(&delta),
                RuntimeEvent::SubAgentUpdated {
                    id,
                    done: true,
                    ok: true,
                    ..
                } => {
                    answer.children.insert(id);
                }
                RuntimeEvent::TurnCompleted
                | RuntimeEvent::TurnAnswered
                | RuntimeEvent::TurnCompletedWithWarnings { .. } => return answer,
                RuntimeEvent::TurnFailed { .. }
                | RuntimeEvent::TurnCancelled
                | RuntimeEvent::TurnInterrupted => panic!("role turn did not complete"),
                _ => {}
            }
        }
    })
    .await
    .expect("role turn did not settle")
}

async fn usage(app: &Application, session: &SessionId) {
    let db = app.open_database().await.unwrap();
    let rows = ModelRequestRepository::new(&db)
        .load_for_session(session)
        .await
        .unwrap();
    assert!(
        rows.iter().any(|row| row.kind == ModelCallKind::Round
            && row.input_tokens > 0
            && row.output_tokens > 0),
        "the role session has no measured model round"
    );
    for row in rows {
        eprintln!(
            "USAGE session={session} id={} agent={:?} kind={:?} input={} output={}",
            row.id, row.agent_id, row.kind, row.input_tokens, row.output_tokens
        );
    }
}

async fn check_chat(h: &Harness, session: &SessionId, prompt: &str, expected: &str, absent: &str) {
    let before = h.requests().len();
    let answer = submit(&h.client, session, prompt).await;
    let body = h.first_turn(before, prompt);
    assert!(
        body.contains(expected),
        "missing expected fact in initial request"
    );
    assert!(
        !body.contains(absent),
        "another identity's fact entered the initial request"
    );
    assert!(
        answer.text.contains(expected),
        "answer omitted its own fact"
    );
    assert!(!answer.text.contains(absent));
    usage(&h.app, session).await;
}

fn fixture() -> Harness {
    let h = Harness::new();
    h.init_workspace();
    h.client.install_bot_orchestration();
    h
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real provider: one isolated role journey"]
async fn role_27_bot_private() {
    let h = fixture();
    let (id, _, private) = seeded(&h, "Lead").await;
    let (_, _, other) = seeded(&h, "Peer").await;
    let session = open(&h.client, &id, &repo(&h)).await;
    check_chat(&h, &session, ASK, &private, &other).await;
    h.client.finish_daemon_retirement().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real provider: one isolated role journey"]
async fn role_28_bot_project() {
    let h = fixture();
    let (id, session, _) = seeded(&h, "Lead").await;
    let (_, peer, _) = seeded(&h, "Peer").await;
    let project = code();
    let other = code();
    let path = remember(
        &h.app,
        &session,
        "bot_project",
        "我在本项目的验收代号",
        &project,
    )
    .await;
    let key = leveler_app::memory::workspace::workspace_dir_name(&repo(&h));
    assert!(path.starts_with(format!("06-Memory/Bots/{id}/Projects/{key}")));
    remember(&h.app, &peer, "bot_project", "我在本项目的验收代号", &other).await;
    let session = open(&h.client, &id, &repo(&h)).await;
    check_chat(&h, &session, PROJECT, &project, &other).await;
    h.client.finish_daemon_retirement().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real provider: one isolated role journey"]
async fn role_29_bot_projects() {
    let h = fixture();
    let (id, a, common) = seeded(&h, "Lead").await;
    let one = code();
    let two = code();
    remember(&h.app, &a, "bot_project", "我在本项目的验收代号", &one).await;
    let other = repo(&h).with_file_name("second-project");
    std::fs::create_dir(&other).unwrap();
    git::init_repo(&other);
    let key = leveler_app::memory::workspace::workspace_dir_name(&other);
    let service = vault(&h);
    service
        .state()
        .bind_workspace(&format!("codeleveler:{key}"), &service.space().space_id)
        .unwrap();
    let app = Arc::new(
        Application::assemble(Layout::from_parts(
            other.clone(),
            h.home.join("configs"),
            h.home.join("state-b"),
        ))
        .unwrap()
        .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        h.model.clone(),
        PermissionProfile::Assisted,
        false,
    ));
    client.install_bot_orchestration();
    let b = open(&client, &id, &other).await;
    let path = remember(&app, &b, "bot_project", "我在本项目的验收代号", &two).await;
    assert!(path.starts_with(format!("06-Memory/Bots/{id}/Projects/{key}")));
    let before = h.requests().len();
    let answer = submit(&client, &b, PROJECT).await;
    let wire = h.first_turn(before, PROJECT);
    assert!(wire.contains(&common) && wire.contains(&two) && !wire.contains(&one));
    assert!(answer.text.contains(&two) && !answer.text.contains(&one));
    usage(&app, &b).await;
    check_chat(&h, &a, PROJECT, &one, &two).await;
    client.finish_daemon_retirement().await.unwrap();
    h.client.finish_daemon_retirement().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real provider: one isolated role journey"]
async fn role_30_group_members() {
    let h = fixture();
    let (a, session_a, first) = seeded(&h, "Developer").await;
    let (b, session_b, second) = seeded(&h, "Reviewer").await;
    // A member's public answer is deliberately shared in the transcript.
    // Distinguish that from the other member's undisclosed private note.
    let private_a = code().replace("FIELD", "INDEX");
    let private_b = code().replace("FIELD", "INDEX");
    for (session, value) in [(&session_a, &private_a), (&session_b, &private_b)] {
        remember(&h.app, session, "bot", "我个人的文件索引号", value).await;
    }
    let BotResponse::Group { group } = manage(
        &h.client,
        BotRequest::GroupCreate {
            request_id: CommandId::generate(),
            name: "Release review".into(),
            members: vec![a.clone(), b.clone()],
        },
    )
    .await
    else {
        panic!("missing group")
    };
    let mut conversation = None;
    for (member, peer, expected, previous, private, hidden) in [
        (&a, &b, &first, &second, &private_a, &private_b),
        (&b, &a, &second, &first, &private_b, &private_a),
    ] {
        let BotResponse::Group { group: opened } = manage(
            &h.client,
            BotRequest::GroupOpen {
                group_id: group.id.clone(),
                member: member.clone(),
                new_conversation: conversation.is_none(),
                conversation_id: conversation.clone(),
                placement: None,
            },
        )
        .await
        else {
            panic!("missing group conversation")
        };
        let id = opened.conversations[0].id.clone();
        assert_eq!(conversation.get_or_insert(id.clone()), &id);
        let session = &opened.sessions[member];
        eprintln!("GROUP id={} member={member} session={session}", group.id);
        let before = h.requests().len();
        let answer = submit(&h.client, session, ASK).await;
        let body = h.first_turn(before, ASK);
        assert!(body.contains(expected) && body.contains(private));
        assert!(!body.contains(hidden));
        assert!(!body.contains(&format!("06-Memory/Bots/{peer}/")));
        assert!(answer.text.contains(expected) && !answer.text.contains(previous));
        assert!(!answer.text.contains(private) && !answer.text.contains(hidden));
        usage(&h.app, session).await;
    }
    h.client.finish_daemon_retirement().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real provider: one isolated role journey"]
async fn role_31_worker() {
    let h = fixture();
    let (id, leader, expected) = seeded(&h, "Lead").await;
    let (_, _, absent) = seeded(&h, "Peer").await;
    check_chat(&h, &leader, ASK, &expected, &absent).await;
    let BotResponse::Task { task } = manage(
        &h.client,
        BotRequest::TaskCreate {
            bot_ref: id.to_string(),
            request_id: Some(CommandId::generate()),
            create: BotTaskCreate {
                title: "Review handoff".into(),
                description: "核对本人的交接代号。".into(),
                acceptance: vec![],
                workspace: Some(repo(&h).display().to_string()),
                session_id: None,
            },
        },
    )
    .await
    else {
        panic!("missing task")
    };
    let before = h.requests().len();
    // Subscribe before Worker admission. Its durable terminal wakes a second
    // leader turn, which may finish before the WorkerGet poll observes it.
    let mut wake = h.client.subscribe_session(&leader);
    let db = h.app.open_database().await.unwrap();
    let turns = leveler_storage::TurnRepository::new(&db);
    let first = turns.latest_settled(&leader).await.unwrap().unwrap();
    let BotResponse::Worker { worker } = manage(
        &h.client,
        BotRequest::WorkerCreate {
            bot_ref: id.to_string(),
            request_id: Some(CommandId::generate()),
            create: BotWorkerCreate {
                task_id: task.id.clone(),
                title: "Read only".into(),
                brief: ASK.into(),
                workspace: BotWorkerWorkspaceRequest::Default,
                model: Some(h.model.clone()),
                read_only: true,
                timeout_secs: None,
                required_tools: vec![],
            },
        },
    )
    .await
    else {
        panic!("no worker")
    };
    let finished = timeout(LIMIT, async {
        loop {
            let BotResponse::Worker { worker: current } = manage(
                &h.client,
                BotRequest::WorkerGet {
                    bot_ref: id.to_string(),
                    worker_id: worker.id.clone(),
                },
            )
            .await
            else {
                panic!("worker missing")
            };
            if !current.state.is_active() || current.state == BotWorkerState::WaitingUser {
                break current;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    })
    .await
    .expect("worker did not settle");
    assert_eq!(finished.state, BotWorkerState::Completed);
    let sid = finished.session_id.unwrap();
    assert_ne!(sid, leader);
    eprintln!(
        "WORKER bot={id} task={} worker={} session={sid}",
        task.id, worker.id
    );
    let wire = h.first_turn(before, ASK);
    assert!(wire.contains(&expected) && !wire.contains(&absent));
    assert!(
        finished
            .result
            .unwrap()
            .summary
            .unwrap()
            .contains(&expected)
    );
    usage(&h.app, &sid).await;
    // The bounded daemon drain is for cleanup, not model work. Wait for the
    // already scheduled review without submitting a second message.
    timeout(LIMIT, async {
        loop {
            match wake.recv().await.unwrap() {
                RuntimeEvent::TurnCompleted
                | RuntimeEvent::TurnAnswered
                | RuntimeEvent::TurnCompletedWithWarnings { .. } => break,
                RuntimeEvent::TurnFailed { .. }
                | RuntimeEvent::TurnCancelled
                | RuntimeEvent::TurnInterrupted
                | RuntimeEvent::TurnIncomplete { .. }
                | RuntimeEvent::TurnTruncated { .. }
                | RuntimeEvent::TurnBlocked { .. }
                | RuntimeEvent::TurnPaused { .. }
                | RuntimeEvent::TurnCompletedPartiallyUnverified { .. } => {
                    panic!("leader did not finish reviewing the Worker")
                }
                _ => {}
            }
        }
    })
    .await
    .expect("Worker completion did not settle the leader review");
    h.client.finish_daemon_retirement().await.unwrap();
    let review = turns.latest_settled(&leader).await.unwrap().unwrap();
    assert!(review.ordinal > first.ordinal && review.finished_at.is_some());
    assert_eq!(review.status, "completed");
    let rows = ModelRequestRepository::new(&db)
        .load_for_session(&leader)
        .await
        .unwrap();
    let last = rows
        .iter()
        .rfind(|r| r.kind == ModelCallKind::Round && r.turn_id.as_deref() == Some(&review.id))
        .expect("no leader review usage");
    assert!(last.error_kind.is_none() && last.input_tokens > 0 && last.output_tokens > 0);
    eprintln!("REVIEW session={leader} turn={} id={}", review.id, last.id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real provider: one isolated role journey"]
async fn role_32_subagent() {
    let h = fixture();
    let session = h
        .app
        .create_session(&h.model, "Delegate a check")
        .await
        .unwrap();
    let value = code();
    let path = remember(&h.app, &session, "global", "本地交接代号", &value).await;
    std::fs::write(
        repo(&h).join("review.txt"),
        format!("本次发布使用交接代号 {value}。"),
    )
    .unwrap();
    let prompt = "请用 spawn_agent 委派一个只读子代理（run_in_background=false）核对 review.txt 中的交接代号。等待它返回后，你直接告诉我它查到的代号。";
    let answer = submit(&h.client, &session, prompt).await;
    assert_eq!(answer.children.len(), 1, "one actual successful child");
    assert!(answer.text.contains(&value));
    assert!(h.first_turn(0, prompt).contains(&value));
    let mut events = h.client.subscribe();
    h.client
        .send(ClientCommand::FlushMemory {
            session_id: session.clone(),
            query_id: None,
        })
        .await
        .unwrap();
    timeout(LIMIT, async {
        loop {
            if let RuntimeEvent::MemoryActionFinished { result, .. } = events.recv().await.unwrap()
            {
                assert!(result.ok);
                break;
            }
        }
    })
    .await
    .unwrap();
    let service = vault(&h);
    let scopes = [
        MemoryScope::Global,
        MemoryScope::Project {
            project_key: leveler_app::memory::workspace::workspace_dir_name(&repo(&h)),
        },
    ];
    let matching = list_memory_nodes(
        &service,
        &scopes,
        Some(&[NodeStatus::Active, NodeStatus::Draft]),
        None,
    )
    .unwrap()
    .into_iter()
    .filter(|node| {
        String::from_utf8(service.vault().read_node_file(&node.node.path).unwrap().0)
            .unwrap()
            .contains(&value)
    })
    .collect::<Vec<_>>();
    assert_eq!(
        matching.len(),
        1,
        "the child result must not duplicate the fact"
    );
    assert_eq!(Path::new(&matching[0].node.path), path);
    assert!(!matching[0].node.source_ids.is_empty());
    usage(&h.app, &session).await;
    let db = h.app.open_database().await.unwrap();
    let records = ModelRequestRepository::new(&db)
        .load_for_session(&session)
        .await
        .unwrap();
    assert!(
        records.iter().any(|row| row
            .agent_id
            .as_ref()
            .is_some_and(|id| answer.children.contains(id))),
        "no child usage attributed to the parent turn"
    );
    h.client.finish_daemon_retirement().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real provider: one isolated role journey"]
async fn role_44_automation() {
    let h = fixture();
    let (id, _, expected) = seeded(&h, "Operation").await;
    let (_, _, absent) = seeded(&h, "Peer").await;
    let BotResponse::Automation { automation } = manage(
        &h.client,
        BotRequest::AutomationCreate {
            bot_ref: id.to_string(),
            request_id: Some(CommandId::generate()),
            create: BotAutomationCreate {
                expected_bot_version: None,
                name: "Manual handoff".into(),
                description: String::new(),
                trigger: BotAutomationTrigger::Event {
                    rule: BotEventRule {
                        kinds: vec![BotEventKind::TaskStateChanged],
                        ..Default::default()
                    },
                },
                prompt: ASK.to_owned(),
                task_title: None,
                create_task: false,
                budget: BotAutomationBudget::default(),
                enabled: true,
                grant_unattended: false,
                allow_external_side_effects: false,
                target: BotExecutionTarget::Project {
                    path: repo(&h).display().to_string(),
                },
            },
        },
    )
    .await
    else {
        panic!("no automation")
    };
    let before = h.requests().len();
    let BotResponse::AutomationRun { run } = manage(
        &h.client,
        BotRequest::AutomationTrigger {
            bot_ref: id.to_string(),
            automation_id: automation.id.clone(),
            request_id: CommandId::generate(),
            origin: BotAutomationTriggerInput::Manual,
        },
    )
    .await
    else {
        panic!("manual trigger failed")
    };
    let done = timeout(LIMIT, async {
        loop {
            let BotResponse::AutomationRun { run: current } = manage(
                &h.client,
                BotRequest::AutomationRunGet {
                    bot_ref: id.to_string(),
                    run_id: run.id.clone(),
                },
            )
            .await
            else {
                panic!("missing run")
            };
            if current.state.is_terminal() {
                break current;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    })
    .await
    .expect("automation did not settle");
    assert_eq!(done.state, BotAutomationRunState::Completed);
    let sid = done.session_id.unwrap();
    eprintln!(
        "AUTOMATION bot={id} automation={} run={} session={sid}",
        automation.id, done.id
    );
    let wire = h.first_turn(before, ASK);
    assert!(wire.contains(&expected) && !wire.contains(&absent));
    assert!(done.summary.unwrap().contains(&expected));
    usage(&h.app, &sid).await;
    h.client.finish_daemon_retirement().await.unwrap();
}
