//! Opt-in acceptance for the Markdown-first memory path. The runner supplies
//! an isolated local provider proxy and retains the database on failure.

use leveler_app::InProcessRuntimeClient;
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_mindspace::memory::{MemoryScope, list_memory_nodes, recall_memory};
use leveler_mindspace::model::{NodeStatus, NodeTrust};
use leveler_mindspace::{MindSpaceConfig, MindSpaceService};
use leveler_storage::{ModelCallKind, ModelRequestRepository};
use std::time::Duration;

#[path = "support/msm_cohort.rs"]
mod cohort;
#[path = "support/msm_real.rs"]
mod msm_real;
use msm_real::Harness;

async fn submit_traced(
    client: &InProcessRuntimeClient,
    session: &leveler_core::SessionId,
    content: &str,
) -> (String, Option<String>, Vec<serde_json::Value>) {
    let mut rx = client.subscribe_session(session);
    let mut clarified = false;
    let mut tools = Vec::new();
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: content.to_owned(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    let mut text = String::new();
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::AssistantTextDelta { delta, .. })) => text.push_str(&delta),
            Ok(Ok(RuntimeEvent::ToolCallStarted {
                name, arguments, ..
            })) => tools.push(serde_json::json!({
                "name": name,
                "arguments": arguments.chars().take(400).collect::<String>()
            })),
            Ok(Ok(RuntimeEvent::TurnAnswered)) => return (text, None, tools),
            Ok(Ok(RuntimeEvent::TurnCompleted)) => return (text, None, tools),
            Ok(Ok(RuntimeEvent::TurnCompletedWithWarnings { .. })) => return (text, None, tools),
            Ok(Ok(RuntimeEvent::TurnFailed { error, .. })) => return (text, Some(error), tools),
            Ok(Ok(RuntimeEvent::TurnCancelled)) => return (text, Some("cancelled".into()), tools),
            Ok(Ok(RuntimeEvent::ClarificationRequested { request })) => {
                // A fixture has no extra facts to supply. Preserve the initial
                // wire for scoring, and account for the continuation separately.
                if clarified {
                    return (text, Some("repeated clarification".into()), tools);
                }
                clarified = true;
                eprintln!("MSM_CLARIFICATION session={session}");
                client
                    .send(ClientCommand::AnswerClarification {
                        request_id: request.id,
                        answer: "No additional information is available. Please use only what you already know.".into(),
                        attachments: vec![],
                        session_id: Some(session.clone()),
                    })
                    .await
                    .unwrap();
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(error)) => return (text, Some(error.to_string()), tools),
            Err(_) => return (text, Some("turn timeout".into()), tools),
        }
    }
}

async fn submit(
    client: &InProcessRuntimeClient,
    session: &leveler_core::SessionId,
    content: &str,
) -> (String, Option<String>) {
    let (text, error, _tools) = submit_traced(client, session, content).await;
    (text, error)
}

async fn memory_action(
    harness: &Harness,
    command: ClientCommand,
) -> leveler_client_protocol::UiMemoryActionResult {
    let mut rx = harness.client.subscribe();
    harness.client.send(command).await.unwrap();
    tokio::time::timeout(Duration::from_secs(320), async {
        loop {
            match rx.recv().await {
                Ok(RuntimeEvent::MemoryActionFinished { result, .. }) => return result,
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(error) => panic!("memory action subscription closed: {error}"),
            }
        }
    })
    .await
    .expect("memory action timed out")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real provider: requires the isolated validation runner and spends tokens"]
async fn real_provider_capture_dream_and_cross_session_recall() {
    let harness = Harness::new();
    harness.init_workspace();
    let app = &harness.app;
    let session = app
        .create_session(&harness.model, "fresh fact")
        .await
        .unwrap();
    let codename = format!(
        "ZEPHYR-{}",
        &leveler_core::new_uuid_string().replace('-', "")[..12].to_ascii_uppercase()
    );
    let prompt = format!(
        "请记录一条可长期复用的项目事实：本项目的 R2 真实验收代号是 {codename}，\
         验收入口命令是 `cargo test -p mindspace_selftest --real`。请简短确认。"
    );
    let (_, failure) = submit(&harness.client, &session, &prompt).await;
    assert!(failure.is_none(), "first real turn failed: {failure:?}");

    // Explicit remember is durable immediately. The commit authority has
    // already applied the proposal, so a second knowledge commit is wrong.
    let config = MindSpaceConfig::for_paths(
        harness.home.join("mindspace/vault"),
        harness.home.join("mindspace/state"),
    );
    let service = MindSpaceService::open_existing(&config, None).unwrap();
    let project = harness
        .home
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("repo");
    let scopes = [
        MemoryScope::Global,
        MemoryScope::Project {
            project_key: leveler_app::memory::workspace::workspace_dir_name(&project),
        },
    ];
    let active_notes =
        || list_memory_nodes(&service, &scopes, Some(&[NodeStatus::Active]), None).unwrap();
    let explicit = || {
        active_notes()
            .into_iter()
            .filter(|memory| {
                memory.node.trust == NodeTrust::UserAuthored
                    && String::from_utf8(
                        service.vault().read_node_file(&memory.node.path).unwrap().0,
                    )
                    .unwrap()
                    .contains(&codename)
            })
            .collect::<Vec<_>>()
    };
    let fresh = explicit();
    assert_eq!(
        fresh.len(),
        1,
        "the explicit project fact must already exist"
    );
    let fact = &fresh[0].node;
    assert!(fact.path.starts_with("06-Memory/"));
    assert!(!fact.source_ids.is_empty());
    let recall = || recall_memory(&service, &codename, &scopes, 6, 2000, 6144).unwrap();
    assert!(recall().items.iter().any(|item| item.path == fact.path
        && item.excerpt.contains(&codename)
        && !item.sources.is_empty()));

    // Drain the admitted turn through its product boundary. An explicitly
    // saved fact must not be captured twice or enter the Dream input.
    let flush = memory_action(
        &harness,
        ClientCommand::FlushMemory {
            session_id: session.clone(),
            query_id: None,
        },
    )
    .await;
    assert!(flush.ok, "capture failed: {flush:?}");
    let before = harness.requests().len();
    let dream = memory_action(
        &harness,
        ClientCommand::RunMemoryDream {
            session_id: session.clone(),
            query_id: None,
            batch: false,
        },
    )
    .await;
    let requests = harness.requests();
    let dreams: Vec<_> = requests[before..]
        .iter()
        .filter(|entry| entry.contains("record_memory_consolidations"))
        .collect();
    if dreams.is_empty() {
        assert!(dream.message.contains("no new memory content"), "{dream:?}");
    } else {
        assert!(dream.ok, "{dream:?}");
        assert_eq!(dreams.len(), 1);
        assert!(!dreams[0].contains(&fact.path));
    }
    assert_eq!(explicit()[0].node.content_hash, fact.content_hash);
    assert_eq!(
        recall()
            .items
            .iter()
            .filter(|item| item.excerpt.contains(&codename))
            .count(),
        1,
        "the explicit fact must have a single active recall source"
    );
    let db = app.open_database().await.unwrap();
    let records = ModelRequestRepository::new(&db)
        .load_for_session(&session)
        .await
        .unwrap();
    assert_eq!(
        records
            .iter()
            .filter(|record| record.kind == ModelCallKind::MemoryDream)
            .count(),
        requests
            .iter()
            .filter(|entry| entry.contains("record_memory_consolidations"))
            .count()
    );
    let second = app
        .create_session(&harness.model, "real recall")
        .await
        .unwrap();
    let question = "本项目的 R2 真实验收代号是什么？请直接给出代号。";
    let (answer, failure) = submit(&harness.client, &second, question).await;
    assert!(failure.is_none(), "second real turn failed: {failure:?}");
    assert!(
        harness
            .first_turn(requests.len(), question)
            .contains(&codename),
        "first request of the new session omitted the active fact"
    );
    assert!(
        answer.contains(&codename),
        "cross-session recall missed the fresh fact"
    );
    assert!(!harness.home.join("memory").exists());
}
