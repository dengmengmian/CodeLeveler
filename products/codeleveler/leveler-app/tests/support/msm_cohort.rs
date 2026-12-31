//! Run an isolated natural-language sample through the real agent, capture
//! boundary and a reopened Markdown reader. Labels stay in the outside scorer.
use super::*;
use leveler_mindspace::memory::{MemoryActor, MemoryCategory, MemoryNoteDraft, create_memory_note};
use leveler_mindspace::{SpaceKind, init_space};
use serde_json::{Value, json};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real provider: requires a frozen synthetic sample and recording proxy"]
async fn sample() {
    let sample: Value =
        serde_json::from_str(&std::env::var("LEVELER_MSM_SAMPLE").unwrap()).unwrap();
    let harness = Harness::new();
    let home = &harness.home;
    let cfg =
        MindSpaceConfig::for_paths(home.join("mindspace/vault"), home.join("mindspace/state"));
    let space = init_space(&cfg, "Synthetic", SpaceKind::Personal).unwrap();
    let repo = home.parent().unwrap().parent().unwrap().join("repo");
    let key = leveler_app::memory::workspace::workspace_dir_name(&repo);
    let scopes = [
        MemoryScope::Global,
        MemoryScope::Project {
            project_key: key.clone(),
        },
    ];
    let open = || MindSpaceService::open_existing(&cfg, Some(&space.space_id)).unwrap();
    let service = open();
    service
        .state()
        .bind_workspace(&format!("codeleveler:{key}"), &space.space_id)
        .unwrap();
    let mut prior = Vec::new();
    for (n, text) in sample["prior"].as_array().unwrap().iter().enumerate() {
        let draft = MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::General,
            &format!("Prior record {n}"),
            text.as_str().unwrap(),
        );
        let saved = create_memory_note(
            &service,
            draft,
            &MemoryActor::user(),
            &leveler_mindspace::model::now_utc_rfc3339(),
            false,
        )
        .unwrap();
        assert!(saved.applied());
        prior.push(saved.path);
    }
    let turns = sample["input"].as_array().unwrap();
    let query = turns.last().unwrap().as_str().unwrap();
    let retrieved = recall_memory(&service, query, &scopes, 8, 1024, 6144)
        .unwrap()
        .items
        .into_iter()
        .map(|item| item.path)
        .collect::<Vec<_>>();
    drop(service);
    let session = harness
        .app
        .create_session(&harness.model, "Synthetic")
        .await
        .unwrap();
    for turn in turns {
        let (_, failure) = submit(&harness.client, &session, turn.as_str().unwrap()).await;
        assert!(failure.is_none(), "the user turn failed: {failure:?}");
    }
    let flush = memory_action(
        &harness,
        ClientCommand::FlushMemory {
            session_id: session.clone(),
            query_id: None,
        },
    )
    .await;
    assert!(flush.ok, "{flush:?}");
    let reader = open();
    reader.reconcile().unwrap();
    let notes = list_memory_nodes(&reader, &scopes, None, None)
        .unwrap()
        .into_iter()
        .map(|item| {
            let p = &item.node.path;
            let text = std::fs::read_to_string(cfg.vault_path.join(p)).unwrap();
            let body = text.splitn(3, "---").nth(2).unwrap_or(&text);
            json!({"path":p,"id":item.node.node_id,"state":item.node.status.as_str(),
            "body":body,"scope":item.scope,"revision":item.node.current_revision_id})
        })
        .collect::<Vec<_>>();
    let hits = recall_memory(
        &reader,
        sample["query"].as_str().unwrap_or(query),
        &scopes,
        8,
        1024,
        6144,
    )
    .unwrap();
    let recalled = hits
        .items
        .into_iter()
        .map(|hit| json!({"path":hit.path,"excerpt":hit.excerpt}))
        .collect::<Vec<_>>();
    let mut core = Vec::new();
    if sample["verify_prompt"].as_bool() == Some(true) {
        let next = harness
            .app
            .create_session(&harness.model, "Subsequent recall")
            .await
            .unwrap();
        let before = harness.requests().len();
        let question = format!("What do you recall about this subject? {query}");
        let (_, error) = submit(&harness.client, &next, &question).await;
        assert!(error.is_none(), "{error:?}");
        let wire: Value = serde_json::from_str(&harness.first_turn(before, &question)).unwrap();
        for message in wire["messages"].as_array().unwrap() {
            if message["role"] == "system" || message["role"] == "developer" {
                core.push(message["content"].to_string());
            }
        }
    }
    let core = core.join("\n");
    let report =
        json!({"prior":prior,"retrieved":retrieved,"notes":notes,"recalled":recalled,"core":core});
    println!("MSM_SAMPLE {report}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real provider: sends a Dream request and cancels it after dispatch"]
async fn cancel_dream() {
    let h = Harness::new();
    let session = h
        .app
        .create_session(&h.model, "Cancellation")
        .await
        .unwrap();
    let cfg = MindSpaceConfig::for_paths(
        h.home.join("mindspace/vault"),
        h.home.join("mindspace/state"),
    );
    let space = init_space(&cfg, "Synthetic", SpaceKind::Personal).unwrap();
    let service = MindSpaceService::open_existing(&cfg, Some(&space.space_id)).unwrap();
    let repo = h.home.parent().unwrap().parent().unwrap().join("repo");
    let key = leveler_app::memory::workspace::workspace_dir_name(&repo);
    service
        .state()
        .bind_workspace(&format!("codeleveler:{key}"), &space.space_id)
        .unwrap();
    let mut snapshot = Vec::new();
    for (title, body) in [
        ("Paper", "Use linen paper for the weekly review."),
        ("Print", "Weekly reviews are printed on linen paper."),
    ] {
        let mut draft = MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            title,
            body,
        );
        draft.status = NodeStatus::Active;
        draft.trust = NodeTrust::EvidenceBacked;
        let actor = MemoryActor::new("capture", "usr_local");
        let path = create_memory_note(
            &service,
            draft,
            &actor,
            &leveler_mindspace::model::now_utc_rfc3339(),
            false,
        )
        .unwrap()
        .path;
        let file = cfg.vault_path.join(path);
        snapshot.push((file.clone(), std::fs::read(file).unwrap()));
    }
    let mut rx = h.client.subscribe();
    h.client
        .send(ClientCommand::RunMemoryDream {
            session_id: session.clone(),
            query_id: None,
            batch: false,
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(45), async {
        // Wait for the recording proxy to confirm forwarding the actual call.
        let dispatched = std::path::PathBuf::from(std::env::var_os("LEVELER_MSM_RUN_DIR").unwrap())
            .join("dream.dispatched");
        while !dispatched.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(h.app.memory().cancel_dream().await.unwrap());
        loop {
            if let RuntimeEvent::MemoryActionFinished { result, .. } = rx.recv().await.unwrap() {
                assert!(!result.ok, "{result:?}");
                break;
            }
        }
    })
    .await
    .unwrap();
    for (file, bytes) in snapshot {
        assert_eq!(std::fs::read(file).unwrap(), bytes);
    }
    let db = h.app.open_database().await.unwrap();
    let rows = ModelRequestRepository::new(&db)
        .load_for_session(&session)
        .await
        .unwrap();
    let calls = rows
        .iter()
        .filter(|r| r.kind == ModelCallKind::MemoryDream)
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].error_kind.as_deref(), Some("cancelled"));
    assert!(calls[0].provider_request_id.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real provider: exercise a multi-turn session before and after compaction"]
async fn compact_memory() {
    let h = Harness::new();
    let session = h
        .app
        .create_session(&h.model, "Review schedule")
        .await
        .unwrap();
    let marker = format!("Willow-{}", &leveler_core::new_uuid_string()[..8]);
    let initial = format!("Please remember my regular project review venue is {marker}.");
    let (_, error) = submit(&h.client, &session, &initial).await;
    assert!(error.is_none(), "{error:?}");
    for text in [
        "What should an agenda include?",
        "Can you expand the first item?",
        "Summarize in one sentence.",
    ] {
        let (_, error) = submit(&h.client, &session, text).await;
        assert!(error.is_none(), "{error:?}");
    }
    let mut rx = h.client.subscribe();
    h.client
        .send(ClientCommand::CompactContext {
            session_id: session.clone(),
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(180), async {
        loop {
            match rx.recv().await.unwrap() {
                RuntimeEvent::ContextCompacted { .. } => break,
                RuntimeEvent::TurnFailed { error, .. } => panic!("compaction failed {error}"),
                RuntimeEvent::TurnCancelled => panic!("compaction cancelled"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let before = h.requests().len();
    let query = "Where do we usually meet for project reviews?";
    let (answer, error) = submit(&h.client, &session, query).await;
    assert!(error.is_none(), "{error:?}");
    assert!(h.first_turn(before, query).contains(&marker));
    assert!(answer.contains(&marker));
}
