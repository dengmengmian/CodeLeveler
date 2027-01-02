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
    if prior.is_empty() {
        service.rebuild_index().unwrap();
    }
    let turns = sample["input"].as_array().unwrap();
    let query = turns
        .last()
        .and_then(|v| v.as_str())
        .or_else(|| sample["query"].as_str())
        .or_else(|| sample["verify_question"].as_str())
        .expect("sample must provide at least one input turn or query");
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
    let mut answers: Vec<String> = Vec::new();
    let mut tools: Vec<serde_json::Value> = Vec::new();
    for turn in turns {
        let text = turn.as_str().unwrap();
        if sample["capture_transcript"].as_bool() == Some(true) {
            // Controlled extraction: supply only the synthetic transcript. No
            // foreground tools or labels preempt the relation being measured.
            // The normal flush owns retrieval, inference, writes and usage.
            use leveler_model::{Message, Role};
            use leveler_storage::{MemoryCaptureDisposition, MessageRepository, TurnRepository};
            let db = harness.app.open_database().await.unwrap();
            let repository = TurnRepository::new(&db);
            let now = leveler_core::now();
            let record = repository.start(&session, "user", None, now).await.unwrap();
            let id = leveler_core::TurnId::new(record.id.clone());
            let input = serde_json::to_string(&Message::text(Role::User, text)).unwrap();
            MessageRepository::new(&db)
                .append_in_turn(&session, &id, &[input], now)
                .await
                .unwrap();
            repository.finish(&id, "completed", now).await.unwrap();
            assert!(
                harness
                    .app
                    .memory()
                    .config_for(Some(session.as_str()))
                    .can_capture()
            );
            repository
                .admit_memory_capture(
                    &session,
                    &record.id,
                    MemoryCaptureDisposition::Eligible,
                    now,
                )
                .await
                .unwrap();
        } else {
            let (answer, failure, calls) =
                super::submit_traced(&harness.client, &session, text).await;
            answers.push(answer);
            tools.extend(calls);
            assert!(failure.is_none(), "the user turn failed: {failure:?}");
        }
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
    let mut prefix = Vec::new();
    let mut recall = Vec::new();
    let mut verify_answer = String::new();
    if sample["verify_prompt"].as_bool() == Some(true) {
        let next = harness
            .app
            .create_session(&harness.model, "Subsequent recall")
            .await
            .unwrap();
        let before = harness.requests().len();
        let question = sample["verify_question"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("What do you recall about this subject? {query}"));
        let (answer, error, verify_calls) =
            super::submit_traced(&harness.client, &next, &question).await;
        verify_answer = answer;
        tools.extend(verify_calls);
        assert!(error.is_none(), "{error:?}");
        let wire: Value = serde_json::from_str(&harness.first_turn(before, &question)).unwrap();
        let mut asked = false;
        for message in wire["messages"].as_array().unwrap() {
            if message["role"] == "user" {
                asked |= message["content"].as_str() == Some(&question);
            }
            if message["role"] == "system" || message["role"] == "developer" {
                let content = message["content"].as_str().unwrap_or_default();
                for note in &notes {
                    let id = note["id"].as_str().unwrap();
                    if content.contains(id) {
                        core.push(id.to_owned());
                        if !asked && content.contains("## Long-term memory") {
                            prefix.push(id.to_owned());
                        }
                        if asked && content.contains("MindSpace memory and knowledge recall") {
                            recall.push(id.to_owned());
                        }
                    }
                }
            }
        }
    }
    let core = core.join("\n");
    let report = json!({"prior":prior,"retrieved":retrieved,"notes":notes,"recalled":recalled,"core":core,
               "prefix":prefix,"recall":recall,"answers":answers,"verify_answer":verify_answer,"tools":tools});
    println!("MSM_SAMPLE {report}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real provider: sends a Dream request and cancels it after dispatch"]
async fn cancel_dream() {
    run_dream(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real provider: compare incremental consolidation across releases"]
async fn incremental_dream() {
    run_dream(false).await;
}

async fn run_dream(cancel: bool) {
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
    if !cancel {
        let result = memory_action(
            &h,
            ClientCommand::RunMemoryDream {
                session_id: session.clone(),
                query_id: None,
                batch: false,
            },
        )
        .await;
        assert!(result.ok, "{result:?}");
        let db = h.app.open_database().await.unwrap();
        let records = ModelRequestRepository::new(&db)
            .load_for_session(&session)
            .await
            .unwrap();
        assert!(records.iter().any(|r| r.kind == ModelCallKind::MemoryDream
            && r.input_tokens > 0
            && r.output_tokens > 0
            && r.error_kind.is_none()));
        service.reconcile().unwrap();
        let notes = list_memory_nodes(&service, &[MemoryScope::Global], None, None).unwrap();
        assert!(notes.iter().any(|n| {
            n.node.status == NodeStatus::Active
                && std::fs::read_to_string(cfg.vault_path.join(&n.node.path))
                    .unwrap()
                    .contains("linen")
        }));
        return;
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
