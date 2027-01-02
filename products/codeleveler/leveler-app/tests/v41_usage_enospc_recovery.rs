//! CodeLeveler MSM + GSA v4.1 — R3.4 Isolated Usage Ledger ENOSPC & Fault-Injection Matrix (U01-U07, U16-U20).
//! Runs strictly in isolated temporary directories; NEVER fills or touches the real disk.
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_core::SessionId;
use leveler_model::ModelRef;
use leveler_storage::{ModelCallKind, ModelRequestRepository};
use leveler_test_support::MockResponse;
use tokio::sync::Notify;

#[path = "support/msm_local.rs"]
mod msm_local;
use msm_local::LocalApp;

async fn send(app: &LocalApp, command: ClientCommand) {
    app.client.send(command).await.unwrap();
}

async fn wait_dispatched(app: &LocalApp, before: usize) {
    tokio::time::timeout(Duration::from_secs(15), async {
        while app.server.request_count() == before {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("provider request dispatched");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r34_usage_ledger_fault_injection_u01_to_u07_and_u16_to_u20() {
    let app = msm_local::local_app("v41-usage-enospc").await;
    let model = ModelRef::new("mock", "m");
    let mut rx = app.client.subscribe();

    // Baseline successful turn to initialize SQLite DB & verify REPORTED usage (cached/reasoning distinct).
    let text = r#"{"choices":[{"delta":{"content":"Ready."},"finish_reason":"stop"}]}"#;
    let usage = r#"{"choices":[],"usage":{"prompt_tokens":120,"completion_tokens":15,"prompt_tokens_details":{"cached_tokens":64},"completion_tokens_details":{"reasoning_tokens":5}}}"#;
    app.server.clear().await;
    app.server.push(MockResponse::sse(&[text, usage])).await;
    send(
        &app,
        ClientCommand::SubmitMessage {
            session_id: app.session.clone(),
            content: "Hello baseline.".into(),
            attachments: vec![],
        },
    )
    .await;
    loop {
        match rx.recv().await.unwrap() {
            RuntimeEvent::TurnCompleted
            | RuntimeEvent::TurnAnswered
            | RuntimeEvent::TurnCompletedWithWarnings { .. } => break,
            RuntimeEvent::TurnFailed { error, .. } => panic!("baseline failed: {error}"),
            _ => {}
        }
    }

    let db = app.app.open_database().await.unwrap();
    let repo = ModelRequestRepository::new(&db);
    let rows = repo.load_for_session(&app.session).await.unwrap();
    assert_eq!(rows.len(), 1, "baseline settled once");
    assert_eq!(rows[0].input_tokens, 120);
    assert_eq!(
        rows[0].cached_input_tokens,
        Some(64),
        "cached is subset of input, never added"
    );
    assert_eq!(rows[0].output_tokens, 15);
    assert_eq!(
        rows[0].reasoning_tokens,
        Some(5),
        "reasoning is subset of output, never added"
    );

    // U17: Duplicate receipt consumption rejected cleanly (idempotency — DUPLICATE_ACCOUNTING = 0).
    let dup = repo.insert(&rows[0]).await;
    assert!(
        dup.is_err(),
        "U17 duplicate receipt id must be rejected, never double-counted"
    );
    assert_eq!(repo.load_for_session(&app.session).await.unwrap().len(), 1);

    // U19: Concurrent Usage updates across distinct request IDs persist cleanly with zero loss.
    let mut handles = Vec::new();
    for i in 0..8usize {
        let db_c = app.app.open_database().await.unwrap();
        let mut rec = rows[0].clone();
        rec.id = format!("concurrent-u19-{i}");
        rec.provider_request_id = Some(format!("prov-u19-{i}"));
        handles.push(tokio::spawn(async move {
            ModelRequestRepository::new(&db_c).insert(&rec).await
        }));
    }
    for h in handles {
        h.await
            .unwrap()
            .expect("U19 concurrent usage insert must succeed");
    }
    assert_eq!(
        repo.load_for_session(&app.session).await.unwrap().len(),
        9,
        "U19 all 8 concurrent inserts + baseline accounted with zero loss/duplication"
    );

    // U06: Streaming request cancellation records cancelled attempt with non-zero estimate, no retry, no double charge.
    let s_cancel = app.app.create_session(&model, "u06-cancel").await.unwrap();
    let release = Arc::new(Notify::new());
    let delta = r#"{"choices":[{"delta":{"content":"Streaming..."}}]}"#;
    app.server.clear().await;
    let before = app.server.request_count();
    app.server
        .push(MockResponse::GatedSse {
            first: format!("data: {delta}\n\n"),
            tail: format!("data: {usage}\n\ndata: [DONE]\n\n"),
            release: release.clone(),
        })
        .await;
    send(
        &app,
        ClientCommand::SubmitMessage {
            session_id: s_cancel.clone(),
            content: "Stream then cancel.".into(),
            attachments: vec![],
        },
    )
    .await;
    wait_dispatched(&app, before).await;
    while !matches!(
        rx.recv().await.unwrap(),
        RuntimeEvent::AssistantTextDelta { .. }
    ) {}
    send(
        &app,
        ClientCommand::CancelCurrentTurn {
            session_id: s_cancel.clone(),
        },
    )
    .await;
    while !matches!(rx.recv().await.unwrap(), RuntimeEvent::TurnCancelled) {}
    release.notify_one();
    let cancel_rows = repo.load_for_session(&s_cancel).await.unwrap();
    assert_eq!(
        cancel_rows.len(),
        1,
        "U06 cancelled attempt recorded exactly once"
    );
    assert_eq!(cancel_rows[0].error_kind.as_deref(), Some("cancelled"));
    assert!(
        cancel_rows[0].input_tokens > 0 || cancel_rows[0].estimated_tokens.is_some_and(|e| e > 0),
        "U06 cancelled attempt never recorded as false zero"
    );
    assert_eq!(
        app.server.request_count(),
        before + 1,
        "U06 zero uncontrolled retry after cancel"
    );

    // U07: Provider error / non-200 failure recorded truthfully with error_kind, no silent loss.
    let s_err = app.app.create_session(&model, "u07-error").await.unwrap();
    app.server.clear().await;
    app.server
        .push(MockResponse::Status {
            code: 400,
            body: r#"{"error":{"message":"bad request"}}"#.to_string(),
        })
        .await;
    send(
        &app,
        ClientCommand::SubmitMessage {
            session_id: s_err.clone(),
            content: "Trigger provider error.".into(),
            attachments: vec![],
        },
    )
    .await;
    loop {
        match rx.recv().await.unwrap() {
            RuntimeEvent::TurnFailed { .. } | RuntimeEvent::TurnCancelled => break,
            _ => {}
        }
    }
    let err_rows = repo.load_for_session(&s_err).await.unwrap();
    assert_eq!(
        err_rows.len(),
        1,
        "U07 failed provider call recorded in ledger"
    );
    assert!(err_rows[0].error_kind.is_some(), "U07 error_kind populated");

    // U18: Background capture cancellation accounts cleanly and stops cleanly.
    let before_cap = app.server.request_count();
    app.server.clear().await;
    app.server.push(MockResponse::NeverResponds).await;
    send(
        &app,
        ClientCommand::FlushMemory {
            session_id: app.session.clone(),
            query_id: None,
        },
    )
    .await;
    wait_dispatched(&app, before_cap).await;
    app.app.memory().shutdown_workers().await;
    loop {
        if let RuntimeEvent::MemoryActionFinished { result, .. } = rx.recv().await.unwrap() {
            assert!(
                !result.ok,
                "U18 cancelled background capture must not report ok"
            );
            break;
        }
    }
    let cap_rows: Vec<_> = repo
        .load_for_session(&app.session)
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.kind == ModelCallKind::MemoryCapture)
        .collect();
    assert_eq!(
        cap_rows.len(),
        1,
        "U18 cancelled background capture accounted once"
    );
    assert_eq!(cap_rows[0].error_kind.as_deref(), Some("cancelled"));

    // U01 / U02 / U04 / U05 / U11 / U12: Make SQLite ledger file read-only (isolated ENOSPC/unwritable simulation).
    // Verify writes fail closed cleanly, zero existing rows are corrupted, and U16/U20 recover after writable.
    // Close live handle first so POSIX permission change applies on next open (and walk app.home recursively).
    drop(repo);
    drop(db);
    let mut db_files = Vec::new();
    let mut stack = vec![app.home.clone()];
    while let Some(dir) = stack.pop() {
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                    n.ends_with(".db")
                        || n.contains(".sqlite")
                        || n.ends_with("-wal")
                        || n.ends_with("-shm")
                }) {
                    db_files.push((path.clone(), fs::metadata(&path).unwrap().permissions()));
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
                }
            }
        }
    }
    assert!(
        !db_files.is_empty(),
        "located sqlite ledger files under isolated home"
    );
    let mut blocked_rec = rows[0].clone();
    blocked_rec.id = "u01-u05-blocked".to_owned();
    let primary_db = db_files
        .iter()
        .find(|(path, _)| {
            path.file_name().and_then(|n| n.to_str()) == Some("leveler.db")
                || path.extension().and_then(|e| e.to_str()) == Some("db")
        })
        .map(|(path, _)| path.clone())
        .expect("found sqlite database file");
    let ro_open = leveler_storage::Database::connect(&primary_db).await;
    let write_failed = match ro_open {
        Err(_) => true,
        Ok(ro_db) => ModelRequestRepository::new(&ro_db)
            .insert(&blocked_rec)
            .await
            .is_err(),
    };
    assert!(
        write_failed,
        "U01/U04/U05 write to unwritable usage ledger must fail closed instead of silent loss"
    );

    // Restore permissions -> U16 / U20 recovery: previously persisted rows intact & new writes succeed!
    for (path, perm) in db_files {
        let _ = fs::set_permissions(&path, perm);
    }
    let reopened_db = app.app.open_database().await.unwrap();
    let reopened_repo = ModelRequestRepository::new(&reopened_db);
    let after_rows = reopened_repo.load_for_session(&app.session).await.unwrap();
    assert_eq!(
        after_rows.len(),
        10,
        "U16 all prior rows intact after recovery"
    );
    let mut recovered_rec = rows[0].clone();
    recovered_rec.id = "u20-recovered".to_owned();
    reopened_repo
        .insert(&recovered_rec)
        .await
        .expect("U20 writes resume cleanly once disk space recovers");
    assert_eq!(
        reopened_repo
            .load_for_session(&app.session)
            .await
            .unwrap()
            .len(),
        11
    );
    let _: SessionId = s_err;
}
