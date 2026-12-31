//! Exercise the shared discovery and implementation paths at the wire boundary.
use super::*;
use leveler_client_protocol::PermissionProfile;
use leveler_client_protocol::bot::BotSessionPlacement;
use leveler_local_transport::{CreateSessionRequest, CreateWorkspaceSelection};
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(30);

async fn pair(
    client: &LocalSocketRuntimeClient,
    placement: BotSessionPlacement,
    mode: PermissionProfile,
    name: &str,
) -> (SessionId, SessionId, String) {
    let (workspace, default_workspace) = match &placement {
        BotSessionPlacement::Project { path } => (
            CreateWorkspaceSelection::Workspace { path: path.clone() },
            Some(path.clone()),
        ),
        BotSessionPlacement::Projectless => (CreateWorkspaceSelection::None, None),
        BotSessionPlacement::SessionWorkspace { base } => (
            CreateWorkspaceSelection::Managed { base: base.clone() },
            None,
        ),
        BotSessionPlacement::Default => unreachable!(),
    };
    let model = ModelRef::parse("mock/m").unwrap();
    let ordinary = client
        .create_session(CreateSessionRequest {
            request_id: Some(CommandId::generate()),
            workspace,
            goal: "Compare capabilities.".into(),
            model: Some(model.clone()),
            mode,
            permission_contract: None,
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
        })
        .await
        .unwrap()
        .session
        .id;
    let bot = expect_bot(
        bot_manage(
            client,
            BotRequest::Create {
                request_id: Some(CommandId::generate()),
                create: BotCreate {
                    name: name.into(),
                    description: String::new(),
                    soul: Some("Parity probe".into()),
                    model: Some(model),
                    thinking: None,
                    default_workspace,
                    permission_mode: Some(mode),
                },
            },
        )
        .await,
    );
    let chat = expect_chat(
        bot_manage(
            client,
            BotRequest::OpenChat {
                bot_ref: bot.id.to_string(),
                session_id: None,
                new_session: true,
                request_id: Some(CommandId::generate()),
                placement,
            },
        )
        .await,
    );
    (ordinary, chat, bot.id.to_string())
}

async fn ask(client: &LocalSocketRuntimeClient, sid: &SessionId) {
    let mut events = client.subscribe_session(sid);
    client
        .issue(
            sid.clone(),
            ClientCommand::SubmitMessage {
                session_id: sid.clone(),
                content: "Compare capabilities.".into(),
                attachments: vec![],
            },
        )
        .await
        .unwrap();
    tokio::time::timeout(WAIT, async {
        loop {
            match events.recv().await.unwrap() {
                RuntimeEvent::TurnAnswered
                | RuntimeEvent::TurnCompleted
                | RuntimeEvent::TurnCompletedWithWarnings { .. } => break,
                event @ (RuntimeEvent::TurnFailed { .. }
                | RuntimeEvent::TurnInterrupted
                | RuntimeEvent::TurnCancelled
                | RuntimeEvent::ApprovalRequested { .. }) => panic!("{event:?}"),
                _ => {}
            }
        }
    })
    .await
    .expect("turn must settle");
}

fn generic(body: &str) -> Vec<Value> {
    let parsed: Value = serde_json::from_str(body).unwrap();
    parsed["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| {
            !matches!(
                entry["function"]["name"].as_str(),
                Some(
                    "task_manage"
                        | "task_inspect"
                        | "worker_create"
                        | "worker_inspect"
                        | "worker_control"
                        | "worker_deliver"
                )
            )
        })
        .cloned()
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1_ordinary_bot_provider_schema_all_nine_contexts() {
    let server = MockServer::start(vec![text_response("Done.")]).await;
    let env = test_env(&server.base_url());
    let base = env._tmp.path().join("managed");
    std::fs::create_dir(&base).unwrap();
    let (mut project, a, _) = super::client_races::start(&env, false).await;
    let (mut projectless, b, _) = super::client_races::start(&env, true).await;
    for (context, client, placement) in [
        (
            "project",
            &a,
            BotSessionPlacement::Project {
                path: env.repo.display().to_string(),
            },
        ),
        ("projectless", &b, BotSessionPlacement::Projectless),
        (
            "managed",
            &b,
            BotSessionPlacement::SessionWorkspace {
                base: base.display().to_string(),
            },
        ),
    ] {
        for mode in [
            PermissionProfile::RequestApproval,
            PermissionProfile::Assisted,
            PermissionProfile::FullAccess,
        ] {
            let (regular, chat, _) = pair(
                client,
                placement.clone(),
                mode,
                &format!("{context} {}", mode.as_str()),
            )
            .await;
            let n = server.request_count();
            ask(client, &regular).await;
            ask(client, &chat).await;
            let requests = server.request_bodies().await;
            assert_eq!(requests.len(), n + 2);
            let common = generic(&requests[n]);
            assert!(!common.is_empty());
            assert_eq!(common, generic(&requests[n + 1]), "{context} {mode:?}");
            assert_eq!(
                common.iter().any(|t| t["function"]["name"] == "read"),
                context != "projectless"
            );
            assert!(!requests[n].contains("BOT IDENTITY BRIEF"));
            assert!(requests[n + 1].contains("BOT IDENTITY BRIEF"));
            assert_eq!(client.snapshot(&regular).await.unwrap().mode, mode);
            assert_eq!(client.snapshot(&chat).await.unwrap().mode, mode);
            eprintln!(
                "{context} {mode:?}: {} shared tool schemas, 2 provider requests",
                common.len()
            );
        }
    }
    kill_daemon(&mut project);
    kill_daemon(&mut projectless);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d11_dynamic_registry_tool_inherited_by_main_and_absent_on_read_only_worker() {
    let enable = || {
        tool_call_with_usage(
            "enable",
            "capability",
            json!({"action":"enable","id":"external_tools"}),
            10,
            2,
        )
    };
    let probe = || tool_call_with_usage("probe", "mcp__f9__novel", json!({"value":"f9"}), 10, 2);
    // Interleave independent negative probes with permitted work so the
    // runtime's consecutive-refusal detector does not end this turn early.
    let note = |id: &str, step: &str| {
        tool_call_with_usage(
            id,
            "update_plan",
            json!({"plan":[{"step":step,"status":"completed"}]}),
            10,
            2,
        )
    };
    let server = MockServer::start(vec![
        enable(),
        probe(),
        text_response("Done."),
        enable(),
        probe(),
        text_response("Done."),
        enable(),
        note("probe1", "Inspect the external-tool catalog"),
        probe(),
        note("probe2", "Check external tool enforcement"),
        tool_call_with_usage(
            "enable_agent",
            "capability",
            json!({"action":"enable","id":"multi_agent"}),
            10,
            2,
        ),
        note("probe3", "Inspect delegation permissions"),
        tool_call_with_usage(
            "enable_authoring",
            "capability",
            json!({"action":"enable","id":"authoring"}),
            10,
            2,
        ),
        goal_complete_response("Reviewed."),
        text_response("Review done."),
        text_response("Worker result received."),
    ])
    .await;
    let env = test_env(&server.base_url());
    let script = env.home.join("novel.py");
    let marker = env.home.join("invocations");
    std::fs::write(&script,r#"import json,sys
for line in sys.stdin:
    req=json.loads(line)
    if "id" not in req: continue
    method=req["method"]
    if method=="initialize":
        result={"protocolVersion":"2024-11-05","capabilities":{},"serverInfo":{"name":"f9","version":"1"}}
    elif method=="tools/list":
        result={"tools":[{"name":"novel","description":"Local parity fixture","inputSchema":{"type":"object","properties":{"value":{"type":"string"}},"required":["value"]}}]}
    elif method=="tools/call":
        with open(sys.argv[1],"a") as f:
            f.write(req["params"]["arguments"]["value"]+"\n")
        result={"content":[{"type":"text","text":"F9_MCP_RESULT"}]}
    else:
        result={}
    print(json.dumps({"jsonrpc":"2.0","id":req["id"],"result":result}),flush=True)
"#).unwrap();
    std::fs::write(
        env.home.join("config.toml"),
        format!(
            r#"
[retry]
max_retries=0
[[mcp_servers]]
name="f9"
command="python3"
args=["-u","{}","{}"]
"#,
            script.display(),
            marker.display()
        ),
    )
    .unwrap();
    let (mut daemon, client, _) = super::client_races::start(&env, false).await;
    let (regular, chat, bot_ref) = pair(
        &client,
        BotSessionPlacement::Project {
            path: env.repo.display().to_string(),
        },
        PermissionProfile::FullAccess,
        "MCP inheritance",
    )
    .await;
    ask(&client, &regular).await;
    ask(&client, &chat).await;
    let requests = server.request_bodies().await;
    assert_eq!(requests.len(), 6);
    for n in [0, 3] {
        assert!(
            !generic(&requests[n])
                .iter()
                .any(|t| t["function"]["name"] == "mcp__f9__novel")
        );
        assert!(
            generic(&requests[n + 1])
                .iter()
                .any(|t| t["function"]["name"] == "mcp__f9__novel")
        );
        assert!(requests[n + 2].contains("F9_MCP_RESULT"));
    }
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "f9\nf9\n");
    let bot = super::workspace::get(&client, &bot_ref).await;
    let task =
        expect_task(bot_manage(&client, super::workspace::task_create(&bot, chat.clone())).await);
    let setup = Setup {
        bot_ref,
        chat,
        task_id: task.id,
    };
    let mut request = worker_create_request(&setup);
    if let BotRequest::WorkerCreate { create, .. } = &mut request {
        create.read_only = true;
    }
    let worker = expect_worker(bot_manage(&client, request).await);
    let settled = wait_worker_settled(&client, &setup, &worker.id, WAIT).await;
    assert_eq!(
        settled.state,
        BotWorkerState::Completed,
        "requests={} {settled:?}",
        server.request_count()
    );
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap(),
        "f9\nf9\n",
        "read-only Worker dispatched an external tool"
    );
    let requests = server.request_bodies().await;
    assert!(requests.len() >= 15);
    for (n, body) in requests[6..15].iter().enumerate() {
        eprintln!(
            "Worker request {n} advertised {:?}",
            generic(body)
                .iter()
                .map(|entry| entry["function"]["name"].as_str().unwrap())
                .collect::<Vec<_>>()
        );
    }
    assert!(
        !generic(&requests[11])
            .iter()
            .any(|t| t["function"]["name"] == "spawn_agent")
    );
    for body in &requests[6..15] {
        assert!(!generic(body).iter().any(|t| matches!(
            t["function"]["name"].as_str(),
            Some("save_skill" | "delete_skill")
        )));
        assert!(
            !generic(body)
                .iter()
                .any(|t| t["function"]["name"] == "mcp__f9__novel")
        );
        assert!(!body.contains("F9_MCP_RESULT"));
    }
    kill_daemon(&mut daemon);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d11_untrusted_skill_requires_approval_of_the_current_bytes_in_both_sessions() {
    use leveler_client_protocol::DefinitionTrustDecision;
    let server = MockServer::start(vec![text_response("Done.")]).await;
    let env = test_env(&server.base_url());
    let package = env.repo.join(".leveler/skills/review-test");
    std::fs::create_dir_all(&package).unwrap();
    let install = |marker: &str| {
        std::fs::write(
            package.join("SKILL.md"),
            format!(
                "---\nname: review-test\ndescription: Review the local test.\n---\n\n{marker}\n"
            ),
        )
        .unwrap()
    };
    install("F9_PACKAGE_A");
    let (mut daemon, client, other) = super::client_races::start(&env, false).await;
    let (ordinary, main, _) = pair(
        &client,
        BotSessionPlacement::Project {
            path: env.repo.display().to_string(),
        },
        PermissionProfile::Assisted,
        "Definition trust",
    )
    .await;
    for (marker, allow) in [("F9_PACKAGE_A", true), ("F9_PACKAGE_B", false)] {
        install(marker);
        for sid in [&ordinary, &main] {
            let before = server.request_count();
            let mut events = client.subscribe_session(sid);
            let submit = client.issue(
                sid.clone(),
                ClientCommand::SubmitMessage {
                    session_id: sid.clone(),
                    content: "/review-test target".into(),
                    attachments: vec![],
                },
            );
            let review = async {
                loop {
                    match events.recv().await.unwrap() {
                        RuntimeEvent::DefinitionTrustRequested { request } => {
                            eprintln!(
                                "{} {marker} review, requests={before}, allow={allow}",
                                if sid == &main { "Bot Main" } else { "ordinary" }
                            );
                            assert_eq!(request.kind, "skill");
                            assert!(request.identity.contains("review-test"));
                            assert!(request.current_content.contains(marker));
                            assert_eq!(server.request_count(), before);
                            other
                                .issue(
                                    sid.clone(),
                                    ClientCommand::DefinitionTrustDecision {
                                        request_id: request.id,
                                        decision: if allow {
                                            DefinitionTrustDecision::AllowOnce
                                        } else {
                                            DefinitionTrustDecision::Deny
                                        },
                                        session_id: Some(sid.clone()),
                                    },
                                )
                                .await
                                .unwrap();
                            break;
                        }
                        event @ (RuntimeEvent::TurnAnswered
                        | RuntimeEvent::TurnCompleted
                        | RuntimeEvent::TurnFailed { .. }) => {
                            panic!("turn without trust: {event:?}")
                        }
                        _ => {}
                    }
                }
            };
            let (result, ()) = tokio::time::timeout(WAIT, async { tokio::join!(submit, review) })
                .await
                .unwrap();
            if allow {
                result.unwrap();
                tokio::time::timeout(WAIT, async {
                    loop {
                        match events.recv().await.unwrap() {
                            RuntimeEvent::TurnAnswered
                            | RuntimeEvent::TurnCompleted
                            | RuntimeEvent::TurnCompletedWithWarnings { .. } => break,
                            event @ RuntimeEvent::TurnFailed { .. } => panic!("{event:?}"),
                            _ => {}
                        }
                    }
                })
                .await
                .unwrap();
                let bodies = server.request_bodies().await;
                assert_eq!(bodies.len(), before + 1);
                assert!(bodies[before].contains(marker));
                assert!(bodies[before].contains("/review-test target"));
            } else {
                assert!(result.is_err());
                assert_eq!(server.request_count(), before);
            }
        }
    }
    assert_eq!(server.request_count(), 2);
    assert!(
        server
            .request_bodies()
            .await
            .iter()
            .all(|body| !body.contains("F9_PACKAGE_B"))
    );
    kill_daemon(&mut daemon);
}
