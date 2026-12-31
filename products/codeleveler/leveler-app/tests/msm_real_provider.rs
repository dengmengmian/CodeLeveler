//! Opt-in real-provider memory journeys. The shared fixture requires a fresh
//! runner directory, a loopback proxy config and the per-run request log.

use std::path::PathBuf;
use std::time::Duration;

use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note,
};
use leveler_mindspace::model::NodeTrust;
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, StateStore};
use leveler_storage::{ModelCallKind, ModelRequestRepository};

#[path = "support/msm_real.rs"]
mod msm_real;
use msm_real::Harness;

impl Harness {
    fn vault_root(&self) -> PathBuf {
        self.home.join("mindspace/vault")
    }

    fn memory_files(&self) -> Vec<(String, String)> {
        let root = self.vault_root().join("06-Memory");
        let mut files = Vec::new();
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|ext| ext == "md") {
                    files.push((
                        path.strip_prefix(self.vault_root())
                            .unwrap()
                            .to_string_lossy()
                            .replace('\\', "/"),
                        std::fs::read_to_string(&path).unwrap_or_default(),
                    ));
                }
            }
        }
        files.sort();
        files
    }

    async fn submit(&self, session: &leveler_core::SessionId, content: &str) {
        let mut rx = self.client.subscribe();
        self.client
            .send(ClientCommand::SubmitMessage {
                session_id: session.clone(),
                content: content.to_owned(),
                attachments: vec![],
            })
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, rx.recv()).await {
                Ok(Ok(RuntimeEvent::TurnAnswered))
                | Ok(Ok(RuntimeEvent::TurnCompleted))
                | Ok(Ok(RuntimeEvent::TurnCompletedWithWarnings { .. })) => return,
                Ok(Ok(RuntimeEvent::TurnFailed { error, .. })) => {
                    panic!("real turn failed: {error}")
                }
                Ok(Ok(RuntimeEvent::ClarificationRequested { request })) => {
                    // The real model may ask a clarifying question instead of
                    // answering; answer it so the turn settles.
                    self.client
                        .send(ClientCommand::AnswerClarification {
                            request_id: request.id.clone(),
                            answer: "请直接回答当前问题，不要追问。".to_owned(),
                            attachments: vec![],
                            session_id: Some(session.clone()),
                        })
                        .await
                        .unwrap();
                }
                Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                    continue;
                }
                other => panic!("real turn did not settle: {other:?}"),
            }
        }
    }

    async fn wait_note(&self, needle: &str) -> (String, String) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
        loop {
            if let Some(found) = self
                .memory_files()
                .into_iter()
                .find(|(_, content)| content.contains(needle))
            {
                return found;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "memory note `{needle}` never appeared: {:?}",
                self.memory_files()
                    .iter()
                    .map(|(path, content)| (path, content.chars().take(120).collect::<String>()))
                    .collect::<Vec<_>>()
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    async fn records(
        &self,
        session: &leveler_core::SessionId,
    ) -> Vec<leveler_storage::ModelRequestRecord> {
        let db = self.app.open_database().await.unwrap();
        ModelRequestRepository::new(&db)
            .load_for_session(session)
            .await
            .unwrap()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real provider: requires the isolated validation runner and spends tokens"]
async fn real_provider_explicit_memory_correction_forget_external_edit_dream_and_usage() {
    let harness = Harness::new();
    harness.init_workspace();
    let session = harness
        .app
        .create_session(&harness.model, "real memory acceptance")
        .await
        .unwrap();

    // / no idle request: a greeting is answered once, no capture runs.
    harness.submit(&session, "你好。请只回复：你好。").await;
    tokio::time::sleep(Duration::from_secs(27)).await;
    let records = harness.records(&session).await;
    assert_eq!(
        records
            .iter()
            .filter(|record| record.kind == ModelCallKind::Round)
            .count(),
        1,
        "greeting used one main request: {records:?}"
    );
    assert!(
        records
            .iter()
            .all(|record| record.kind != ModelCallKind::MemoryCapture),
        "a lone greeting must not trigger capture while idle: {records:?}"
    );
    assert!(
        harness.memory_files().is_empty(),
        "greeting stored no memory note"
    );
    assert!(
        !harness.requests().is_empty(),
        "expected a real outbound request"
    );

    // explicit remember via the real model's typed memory tool.
    harness
        .submit(&session, "请记住：我以后写服务端默认使用 Rust。")
        .await;
    let (rust_path, _) = harness.wait_note("Rust").await;
    assert!(
        rust_path.starts_with("06-Memory/Preferences/"),
        "{rust_path}"
    );
    assert!(
        harness.memory_files().iter().any(|(path, content)| {
            path == &rust_path && content.contains("mkp_status: active")
        })
    );

    // new-session recall: the outbound request carries the core fact.
    let recall_session = harness
        .app
        .create_session(&harness.model, "real recall")
        .await
        .unwrap();
    let question = "我写服务端默认用什么语言？请只回答语言。";
    let before = harness.requests().len();
    harness.submit(&recall_session, question).await;
    let recall_body = harness.first_turn(before, question);
    assert!(
        recall_body.contains("Long-term memory") && recall_body.contains("Rust"),
        "recall request lacks core memory: {recall_body}"
    );

    // correction supersedes the old preference.
    harness
        .submit(
            &session,
            "更正：我以后写服务端默认使用 Go。请用 memory_remember 的 supersedes 替换之前那条 Rust 记忆。",
        )
        .await;
    let (_go_path, _) = harness.wait_note("Go").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let files = harness.memory_files();
        let old = files
            .iter()
            .find(|(path, _)| path == &rust_path)
            .map(|(_, content)| content.clone())
            .unwrap_or_default();
        let go_active = files
            .iter()
            .any(|(_, content)| content.contains("Go") && content.contains("mkp_status: active"));
        if old.contains("mkp_status: superseded") && go_active {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "correction did not supersede Rust: {old}\nfiles={:?}",
            files.iter().map(|(path, _)| path).collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let correction_session = harness
        .app
        .create_session(&harness.model, "real correction recall")
        .await
        .unwrap();
    let question = "我写服务端现在默认用什么语言？只回答语言。";
    let before = harness.requests().len();
    harness.submit(&correction_session, question).await;
    let corrected_body = harness.first_turn(before, question);
    assert!(
        corrected_body.contains("Go") && !corrected_body.contains("默认使用 Rust"),
        "corrected preference is recalled without the superseded one: {corrected_body}"
    );

    // forget removes the active preference from recall.
    harness
        .submit(
            &session,
            "请忘记我写服务端默认使用什么语言的那条记忆（用 memory_forget）。",
        )
        .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        if harness
            .memory_files()
            .iter()
            .all(|(_, content)| !content.contains("Go"))
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "forget tool did not remove the Go preference"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let after_forget = harness
        .app
        .create_session(&harness.model, "real after forget")
        .await
        .unwrap();
    let question = "我写服务端默认用什么语言？只回答语言。";
    let before = harness.requests().len();
    harness.submit(&after_forget, question).await;
    let after_body = harness.first_turn(before, question);
    assert!(
        !after_body.contains("默认使用 Go") && !after_body.contains("默认使用 Rust"),
        "forgotten preference must not be in the first outbound request: {after_body}"
    );

    // external Obsidian-style edit is reflected in the next recall.
    harness
        .submit(&session, "请记住：我出差常去的城市是杭州。")
        .await;
    let (city_path, city_content) = harness.wait_note("杭州").await;
    let absolute = harness.vault_root().join(&city_path);
    let edited = city_content.replace("杭州", "成都");
    std::fs::write(&absolute, &edited).unwrap();
    let ms_config = MindSpaceConfig::for_paths(
        harness.home.join("mindspace/vault"),
        harness.home.join("mindspace/state"),
    );
    let service = MindSpaceService::open_existing(&ms_config, None).unwrap();
    service.reconcile().unwrap();
    let edited_session = harness
        .app
        .create_session(&harness.model, "real external edit")
        .await
        .unwrap();
    let question = "我出差常去哪个城市？只回答城市。";
    let before = harness.requests().len();
    harness.submit(&edited_session, question).await;
    let edited_body = harness.first_turn(before, question);
    assert!(
        edited_body.contains("成都") && !edited_body.contains("杭州"),
        "external edit reaches recall: {edited_body}"
    );

    // incremental Dream runs through the real provider with a
    // durable lease and records MemoryDream usage; user-authored notes stay.
    let state = StateStore::open_existing(&ms_config.state_db_path()).unwrap();
    let space_id = state.list_spaces().unwrap()[0].space_id.clone();
    let service = MindSpaceService::open_existing(&ms_config, Some(&space_id)).unwrap();
    let actor = MemoryActor {
        actor: "capture".to_owned(),
        ..MemoryActor::user()
    };
    let now = leveler_mindspace::model::now_utc_rfc3339();
    let mut seeded_paths = Vec::<String>::new();
    for (idx, statement) in [
        "The release fixture builds with cargo build.",
        "The release fixture also builds with cargo build.",
    ]
    .into_iter()
    .enumerate()
    {
        let mut draft = MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Decisions,
            &format!("Release fixture build note {idx}"),
            statement,
        );
        draft.trust = NodeTrust::EvidenceBacked;
        draft.status = leveler_mindspace::model::NodeStatus::Active;
        let outcome = create_memory_note(&service, draft, &actor, &now, false).unwrap();
        seeded_paths.push(outcome.path);
    }
    let before_dream = harness.requests().len();
    let mut rx = harness.client.subscribe();
    harness
        .client
        .send(ClientCommand::RunMemoryDream {
            session_id: session.clone(),
            query_id: None,
            batch: false,
        })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::MemoryActionFinished { result, .. })) => {
                assert!(result.ok, "real memory Dream failed: {result:?}");
                break;
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            other => panic!("real Dream did not settle: {other:?}"),
        }
    }
    let requests = harness.requests();
    assert!(
        requests[before_dream..].iter().any(|body| {
            body.contains("record_memory_consolidations")
                && seeded_paths.iter().all(|path| body.contains(path))
                && !body.contains(&city_path)
        }),
        "a real incremental Dream model request was sent"
    );
    let records = harness.records(&session).await;
    let dream_records: Vec<_> = records
        .iter()
        .filter(|record| record.kind == ModelCallKind::MemoryDream)
        .collect();
    assert!(!dream_records.is_empty(), "Dream usage is attributed");
    assert!(
        dream_records
            .iter()
            .all(|record| record.input_tokens > 0 && record.output_tokens > 0),
        "Dream usage has real provider tokens: {dream_records:?}"
    );
    // User-authored notes remain untouched by Dream.
    assert!(
        harness
            .memory_files()
            .iter()
            .any(|(path, _)| path == &city_path)
    );

    // Usage reconciliation: every outbound provider request has one product
    // ledger record across the test's sessions, with non-zero tokens.
    let mut all_records = Vec::new();
    for session_id in [
        &session,
        &recall_session,
        &correction_session,
        &after_forget,
        &edited_session,
    ] {
        all_records.extend(harness.records(session_id).await);
    }
    let proxy_count = harness.requests().len();
    assert_eq!(
        all_records.len(),
        proxy_count,
        "product usage ledger matches externally observed provider requests"
    );
    assert!(
        all_records
            .iter()
            .all(|record| record.input_tokens > 0 && record.output_tokens > 0),
        "no unknown/zero usage rows: {all_records:?}"
    );
    let total_in: u64 = all_records.iter().map(|r| r.input_tokens).sum();
    let total_out: u64 = all_records.iter().map(|r| r.output_tokens).sum();
    let cached: u64 = all_records
        .iter()
        .filter_map(|r| r.cached_input_tokens)
        .sum();
    eprintln!(
        "REAL_PROVIDER_REQUESTS={} INPUT={} CACHED={} OUTPUT={}",
        proxy_count, total_in, cached, total_out
    );
}
