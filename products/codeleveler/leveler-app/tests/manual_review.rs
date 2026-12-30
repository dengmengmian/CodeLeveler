//! Manual review end-to-end: `/review` admits an independent read-only
//! execution, persists its findings and report, and leaves the source
//! session's task lifecycle untouched.

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{
    ClientCommand, CommandId, InteractiveRuntimeClient, RuntimeEvent, UiReviewScope, UiReviewStatus,
};
use leveler_execution::PermissionProfile;
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_storage::{ReviewRepository, TurnRepository};
use leveler_test_support::{MockResponse, MockServer};

fn isolate_global_config() -> &'static std::path::Path {
    use std::sync::OnceLock;
    static EMPTY_HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = EMPTY_HOME.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            r#"
[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"

[mindspace]
enabled = true
vault_path = "mindspace/vault"
state_path = "mindspace/state"
auto_capture = false
auto_dream = false
"#,
        )
        .unwrap();
        unsafe {
            std::env::set_var("LEVELER_HOME", dir.path());
        }
        dir
    });
    dir.path()
}

fn seed_review_memory(tmp: &std::path::Path, body: &str) -> std::path::PathBuf {
    let ms_config = leveler_mindspace::MindSpaceConfig::for_paths(
        tmp.join("mindspace/vault"),
        tmp.join("mindspace/state"),
    );
    let space =
        leveler_mindspace::init_space(&ms_config, "Review", leveler_mindspace::SpaceKind::Personal)
            .unwrap();
    let workspace_key = format!(
        "codeleveler:{}",
        leveler_app::memory::workspace::workspace_dir_name(tmp)
    );
    leveler_mindspace::StateStore::open_existing(&ms_config.state_db_path())
        .unwrap()
        .bind_workspace(&workspace_key, &space.space_id)
        .unwrap();
    let service =
        leveler_mindspace::MindSpaceService::open_existing(&ms_config, Some(&space.space_id))
            .unwrap();
    let mut draft = leveler_mindspace::memory::MemoryNoteDraft::new(
        leveler_mindspace::memory::MemoryScope::Global,
        leveler_mindspace::memory::MemoryCategory::Decisions,
        &format!(
            "订单结算规则 {}",
            leveler_app::memory::workspace::workspace_dir_name(tmp)
        ),
        body,
    );
    draft.status = leveler_mindspace::model::NodeStatus::Active;
    draft.trust = leveler_mindspace::model::NodeTrust::UserAuthored;
    let outcome = leveler_mindspace::memory::create_memory_note(
        &service,
        draft,
        &leveler_mindspace::memory::MemoryActor::user(),
        &leveler_mindspace::model::now_utc_rfc3339(),
        false,
    )
    .unwrap();
    assert_eq!(outcome.status, "applied", "{outcome:?}");
    ms_config.vault_path.join(outcome.path)
}

fn sse(frames: &[String]) -> MockResponse {
    MockResponse::sse(&frames.iter().map(String::as_str).collect::<Vec<_>>())
}

fn tool_call_frame(id: &str, name: &str, arguments: serde_json::Value) -> String {
    serde_json::json!({
        "choices": [{"delta": {"tool_calls": [{
            "index": 0, "id": id,
            "function": {"name": name, "arguments": arguments.to_string()}
        }]}}]
    })
    .to_string()
}

fn tool_call_frame_at(id: &str, index: usize, name: &str, arguments: serde_json::Value) -> String {
    serde_json::json!({
        "choices": [{"delta": {"tool_calls": [{
            "index": index,
            "id": id,
            "function": {"name": name, "arguments": arguments.to_string()}
        }]}}]
    })
    .to_string()
}

fn usage_frame(input: u32, output: u32, cached: u32) -> String {
    serde_json::json!({
        "choices": [],
        "usage": {
            "prompt_tokens": input,
            "completion_tokens": output,
            "prompt_tokens_details": {"cached_tokens": cached}
        }
    })
    .to_string()
}

fn text_frame(text: &str) -> String {
    serde_json::json!({"choices": [{"delta": {"content": text}}]}).to_string()
}

fn finish_frame(reason: &str) -> String {
    serde_json::json!({"choices": [{"delta": {}, "finish_reason": reason}]}).to_string()
}

fn finding_response() -> MockResponse {
    sse(&[
        tool_call_frame(
            "call_finding",
            "report_finding",
            serde_json::json!({
                "kind": "correctness",
                "summary": "owner filter is missing",
                "title": "读取账单时没有按 owner 过滤",
                "dimension": "security",
                "severity": "p1",
                "confidence": "high",
                "file": "src/billing.rs",
                "line": 42,
                "evidence": "src/billing.rs:42 selects by document id only",
                "impact": "另一个租户可以读到账单",
                "recommendation": "查询条件加入 owner/tenant",
                "reproduced": false
            }),
        ),
        finish_frame("tool_calls"),
    ])
}

fn review_verdict_response(formal_findings: &[&str]) -> MockResponse {
    sse(&[
        tool_call_frame(
            "call_verdict",
            "report_review",
            serde_json::json!({
                "report": "审查完成：发现一个越权读取问题——账单读取缺少 owner 过滤，另一个租户可能读到账单。",
                "formal_findings": formal_findings,
                "conclusion": "issues_found",
                "coverage": [{
                    "dimension": "security",
                    "status": "partial",
                    "scope": "账单读取",
                    "evidence_refs": ["src/billing.rs:42"],
                    "limitations": "没有真实数据库，只能静态确认"
                }],
                "limitations": [{
                    "kind": "environment",
                    "detail": "没有真实租户数据库"
                }]
            }),
        ),
        finish_frame("tool_calls"),
    ])
}

fn final_response(text: &str) -> MockResponse {
    sse(&[text_frame(text), finish_frame("stop")])
}

fn report_response_with(report: &str, formal_findings: &[&str], conclusion: &str) -> MockResponse {
    sse(&[
        tool_call_frame(
            "call_verdict",
            "report_review",
            serde_json::json!({
                "report": report,
                "formal_findings": formal_findings,
                "conclusion": conclusion,
                "coverage": [{
                    "dimension": "security",
                    "status": "partial",
                    "scope": "账单读取"
                }]
            }),
        ),
        finish_frame("tool_calls"),
    ])
}

fn report_response(report: &str, formal_findings: &[&str]) -> MockResponse {
    report_response_with(report, formal_findings, "issues_found")
}

fn adjudicate_response(
    finding_id: &str,
    disposition: &str,
    extra: serde_json::Value,
) -> MockResponse {
    let mut arguments = serde_json::json!({
        "finding_id": finding_id,
        "disposition": disposition,
    });
    if let (Some(object), Some(extra)) = (arguments.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            object.insert(key.clone(), value.clone());
        }
    }
    sse(&[
        tool_call_frame("call_adjudicate", "adjudicate_finding", arguments),
        finish_frame("tool_calls"),
    ])
}

fn spawn_investigation_response() -> MockResponse {
    sse(&[
        tool_call_frame(
            "call_spawn",
            "spawn_agent",
            serde_json::json!({
                "title": "账单读取权限调查",
                "task": "独立调查账单读取路径的 owner/tenant 边界。确认读取入口、查询条件和返回字段，报告有证据支持的事实。",
                "run_in_background": false
            }),
        ),
        finish_frame("tool_calls"),
    ])
}

fn investigation_response() -> MockResponse {
    sse(&[
        tool_call_frame(
            "call_investigation",
            "report_investigation",
            serde_json::json!({
                "objective": "核对账单读取的 owner/tenant 边界",
                "observed_facts": [{
                    "statement": "load() 只按 document id 查询，没有 owner 或 tenant 条件。",
                    "evidence_refs": ["src/billing.rs:1"]
                }],
                "business_constraints": [
                    "候选不变量：账单只能被其 owner 读取。"
                ],
                "examined_scope": ["src/billing.rs"],
                "unresolved_questions": ["是否存在上层强制 owner 校验？"],
                "limitations": ["只读静态检查，没有真实数据库。"],
                "evidence_refs": ["src/billing.rs:1"]
            }),
        ),
        finish_frame("tool_calls"),
    ])
}

fn investigator_finding_response() -> MockResponse {
    sse(&[
        tool_call_frame(
            "call_investigator_finding",
            "report_finding",
            serde_json::json!({
                "kind": "correctness",
                "summary": "load() 缺少 owner 过滤，可能跨租户读取账单",
                "title": "账单读取缺少 owner 过滤",
                "dimension": "security",
                "severity": "p1",
                "confidence": "medium",
                "file": "src/billing.rs",
                "line": 1,
                "evidence": "src/billing.rs:1 只按 document id 查询",
                "impact": "其他租户可能读到账单",
                "recommendation": "查询加入 owner/tenant 条件"
            }),
        ),
        finish_frame("tool_calls"),
    ])
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

async fn harness(
    responses: Vec<MockResponse>,
) -> (
    tempfile::TempDir,
    MockServer,
    Arc<Application>,
    Arc<InProcessRuntimeClient>,
    leveler_core::SessionId,
) {
    isolate_global_config();
    let server = MockServer::start(responses).await;
    let tmp = tempfile::tempdir().unwrap();
    // The workspace the review reads.
    git(tmp.path(), &["init", "-q"]);
    // The fixture compares committed bytes; the host's system gitconfig may
    // request CRLF checkout conversion.
    git(tmp.path(), &["config", "core.autocrlf", "false"]);
    git(tmp.path(), &["config", "user.email", "t@t"]);
    git(tmp.path(), &["config", "user.name", "t"]);
    let mut billing = String::new();
    for line in 1..=45 {
        if line == 42 {
            billing.push_str("pub fn load(document_id: &str) { let _ = document_id; }\n");
        } else {
            billing.push_str(&format!("// billing fixture line {line}\n"));
        }
    }
    std::fs::create_dir_all(tmp.path().join("src")).unwrap();
    std::fs::write(tmp.path().join("src/billing.rs"), &billing).unwrap();
    git(tmp.path(), &["add", "."]);
    git(tmp.path(), &["commit", "-qm", "base"]);
    billing.push_str("pub fn receipt(document_id: &str) { let _ = document_id; }\n");
    std::fs::write(tmp.path().join("src/billing.rs"), &billing).unwrap();

    std::fs::create_dir_all(tmp.path().join("configs/providers")).unwrap();
    std::fs::create_dir_all(tmp.path().join("configs/models")).unwrap();
    std::fs::write(
        tmp.path().join("configs/providers/mock.yaml"),
        format!(
            "id: mock\nprotocol: openai_chat\nbase_url: {}\n",
            server.base_url()
        ),
    )
    .unwrap();
    std::fs::write(
        tmp.path().join("configs/models/m.yaml"),
        r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: false }
limits: { context_window: 131072, reliable_context: 65536, max_output_tokens: 1024, max_tool_schema_bytes: 65536, max_parallel_tool_calls: 1 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
"#,
    )
    .unwrap();
    let layout = Layout::from_parts(
        tmp.path().to_path_buf(),
        tmp.path().join("configs"),
        tmp.path().join("state"),
    );
    let app = Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let model = ModelRef::new("mock", "m");
    let session = app.create_session(&model, "审查账单读取").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        PermissionProfile::FullAccess,
        false,
    ));
    (tmp, server, app, client, session)
}

async fn next_review_finished(
    rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    server: &MockServer,
) -> leveler_client_protocol::UiReviewSummary {
    // A bounded readiness wait, not a performance budget: the event arrives as
    // soon as the runtime settles the review. Under a loaded machine the same
    // review that settles in milliseconds can be scheduled later than 30s;
    // failing there measures the host's load, not the product.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = match tokio::time::timeout(remaining, rx.recv()).await {
            Ok(Ok(event)) => event,
            Ok(Err(error)) => panic!("event stream: {error}"),
            Err(_) => {
                let heads = server.request_heads().await;
                let bodies = server.request_bodies().await;
                panic!(
                    "review must settle; requests={heads:#?} bodies={:#?}",
                    bodies.last()
                );
            }
        };
        if let RuntimeEvent::ReviewFinished { review, .. } = event {
            return review;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_manual_review_runs_persists_and_does_not_open_a_turn() {
    let (_tmp, server, app, client, session) = harness(vec![
        finding_response(),
        review_verdict_response(&["f-1"]),
        final_response("审查完成：发现一个越权读取问题。"),
    ])
    .await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();

    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
    assert_eq!(finished.scope, UiReviewScope::Workspace);
    assert_eq!(finished.counts.p1, 1);
    assert_eq!(finished.counts.total(), 1);
    assert_eq!(
        finished.conclusion,
        Some(leveler_client_protocol::UiReviewConclusion::IssuesFound)
    );
    assert!(!finished.modified_source);

    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&finished.id)
        .await
        .unwrap()
        .expect("the review row is durable");
    assert_eq!(stored.status, "completed");
    assert!(stored.report.contains("越权读取"));
    assert!(stored.findings_json.contains("owner"));
    let verdict_json = stored
        .verdict_json
        .as_deref()
        .expect("the structured verdict is durable");
    assert!(verdict_json.contains("issues_found"), "{verdict_json}");
    assert!(verdict_json.contains("security"), "{verdict_json}");
    assert!(
        verdict_json.contains("没有真实租户数据库"),
        "{verdict_json}"
    );

    // A review is not a task: it must not open or settle a turn.
    assert!(
        TurnRepository::new(&db)
            .list(&session)
            .await
            .unwrap()
            .is_empty(),
        "a review must never create a turn"
    );

    // The investigation trace belongs to the REVIEW row, not to the session
    // it judged. It names the tools the reviewer actually called.
    let activity: serde_json::Value =
        serde_json::from_str(&stored.activity_json).expect("activity JSON");
    let rows = activity.as_array().expect("an activity array");
    assert!(!rows.is_empty(), "the review must leave a tool trace");
    assert!(
        rows.iter()
            .all(|row| row["review_id"] == finished.id.as_str()),
        "every activity row belongs to this review: {activity}"
    );
    assert!(
        stored.activity_json.contains("report_finding"),
        "the trace records the finding tool: {}",
        stored.activity_json
    );

    // The real model request declares the role's read-only investigation
    // surface: code intelligence and revision-scoped git, and none of the
    // write/command/spawn/self-widening controls.
    let bodies = server.request_bodies().await;
    let first: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
    let names: Vec<&str> = first["tools"]
        .as_array()
        .expect("a tool-calling request declares tools")
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str())
        .collect();
    for expected in [
        "find_symbol",
        "read_symbol",
        "find_references",
        "diagnostics",
        "command",
        "report_finding",
        "report_review",
        "adjudicate_finding",
        "session_history",
        "memory_search",
        "spawn_agent",
    ] {
        assert!(names.contains(&expected), "missing {expected}: {names:?}");
    }
    // The review's spawn surface is investigation-only: no role, agent,
    // write scope or background-mode choice leaks the ordinary spawn tool.
    let spawn = first["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["function"]["name"] == "spawn_agent")
        .expect("restricted spawn definition");
    let properties = spawn["function"]["parameters"]["properties"]
        .as_object()
        .expect("spawn schema properties");
    for forbidden in ["role", "profile", "agent", "files"] {
        assert!(
            !properties.contains_key(forbidden),
            "review spawn must not offer `{forbidden}`: {properties:?}"
        );
    }
    for forbidden in [
        "write",
        "apply_patch",
        "edit",
        "run_command",
        "shell_command",
        "capability",
        "claim_write_scope",
        "kill_task",
        "wait_task",
    ] {
        assert!(
            !names.contains(&forbidden),
            "{forbidden} must not reach a review seat: {names:?}"
        );
    }

    assert!(
        names.contains(&"command"),
        "a review seat reaches search and Git through command: {names:?}"
    );

    // The report is served from the durable row, not from the live stream.
    let query = CommandId::new("report-query");
    client
        .send(ClientCommand::QueryReviewReport {
            session_id: session,
            review_id: finished.id.clone(),
            query_id: Some(query.clone()),
        })
        .await
        .unwrap();
    let report = loop {
        let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("report must answer")
            .expect("event stream");
        if let RuntimeEvent::ReviewReportLoaded {
            query_id, report, ..
        } = event
            && query_id.as_ref() == Some(&query)
        {
            break report;
        }
    };
    assert_eq!(report.summary.id, finished.id);
    assert_eq!(report.findings.len(), 1);
    let finding = &report.findings[0];
    assert_eq!(
        finding.severity,
        Some(leveler_client_protocol::UiReviewSeverity::P1)
    );
    assert_eq!(
        finding.dimension,
        Some(leveler_client_protocol::UiReviewDimension::Security)
    );
    assert_eq!(finding.file.as_deref(), Some("src/billing.rs"));
    assert_eq!(finding.line, Some(42));
    let verdict = &report.verdict;
    assert_eq!(
        verdict.conclusion,
        Some(leveler_client_protocol::UiReviewConclusion::IssuesFound)
    );
    assert_eq!(verdict.coverage.len(), 1);
    assert_eq!(
        verdict.coverage[0].status,
        leveler_client_protocol::UiReviewCoverageStatus::Partial
    );
    assert!(
        verdict.limitations.iter().any(|limitation| {
            limitation.source == leveler_client_protocol::UiReviewLimitationSource::Reviewer
                && limitation.detail.contains("没有真实租户数据库")
        }),
        "{:?}",
        verdict.limitations
    );
    assert!(
        verdict.limitations.iter().any(|limitation| {
            limitation.source == leveler_client_protocol::UiReviewLimitationSource::Runtime
                && limitation.kind
                    == leveler_client_protocol::UiReviewLimitationKind::ToolCapability
        }),
        "the missing command tool is a runtime fact, not a model claim: {:?}",
        verdict.limitations
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_a_review_settles_it_as_cancelled_without_a_turn() {
    let (_tmp, _server, app, client, session) = harness(vec![MockResponse::NeverResponds]).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查当前变更".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();

    // Wait for admission, then cancel by the durable id the runtime reported.
    let review_id = loop {
        let event = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("review must start")
            .expect("event stream");
        if let RuntimeEvent::ReviewStarted { review } = event {
            break review.id;
        }
    };
    client
        .send(ClientCommand::CancelReview {
            session_id: session.clone(),
            review_id: review_id.clone(),
        })
        .await
        .unwrap();
    // A concurrent history read during the cancellation window must not
    // mistake a live, cancelling review for one whose runtime died.
    client
        .send(ClientCommand::ListReviews {
            session_id: session.clone(),
            query_id: Some(CommandId::new("during-cancel")),
        })
        .await
        .unwrap();

    let mut terminal_statuses = Vec::new();
    let finished = loop {
        let event = tokio::time::timeout(Duration::from_secs(15), rx.recv())
            .await
            .expect("cancelled review must settle")
            .expect("event stream");
        if let RuntimeEvent::ReviewFinished { review, .. } = event
            && review.id == review_id
        {
            terminal_statuses.push(review.status);
            if review.status == UiReviewStatus::Cancelled {
                break review;
            }
        }
    };
    assert_eq!(finished.status, UiReviewStatus::Cancelled);
    assert!(
        !terminal_statuses.contains(&UiReviewStatus::Incomplete),
        "a cancelling review must never be reported as a dead runtime: {terminal_statuses:?}"
    );

    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&review_id)
        .await
        .unwrap()
        .expect("cancelled review stays durable");
    assert_eq!(stored.status, "cancelled");
    assert!(
        TurnRepository::new(&db)
            .list(&session)
            .await
            .unwrap()
            .is_empty()
    );
}

/// Cancelling after a finding was recorded keeps that evidence: a
/// cancelled review is not a deleted review, and it must stop spending.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_after_a_finding_keeps_partial_evidence_and_stops_spending() {
    let (_tmp, server, app, client, session) =
        harness(vec![finding_response(), MockResponse::NeverResponds]).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let review_id = loop {
        let event = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("review must start")
            .expect("event stream");
        if let RuntimeEvent::ReviewStarted { review } = event {
            break review.id;
        }
    };
    // Let the first tool call record f-1 and the second request hang.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while server.request_count() < 2 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "second request missing"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let requests_at_cancel = server.request_count();
    client
        .send(ClientCommand::CancelReview {
            session_id: session.clone(),
            review_id: review_id.clone(),
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Cancelled);
    assert_eq!(
        finished.counts.p1, 1,
        "partial formal finding survives: {finished:?}"
    );
    assert_eq!(
        finished.report_source,
        leveler_client_protocol::UiReviewReportSource::None
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        server.request_count(),
        requests_at_cancel,
        "a cancelled review must not issue another model request"
    );
    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&review_id)
        .await
        .unwrap()
        .expect("cancelled row");
    assert_eq!(stored.status, "cancelled");
    assert!(
        stored.findings_json.contains("owner"),
        "{}",
        stored.findings_json
    );
}

/// The reviewer can read the reviewed session's own record on demand, and the
/// tool is bound to that id: an extra `session_id` argument cannot redirect it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reviewer_reads_the_reviewed_session_through_the_bound_tool() {
    let (_tmp, server, app, client, session) = harness(vec![
        sse(&[
            tool_call_frame(
                "call_history",
                "session_history",
                serde_json::json!({
                    "action": "summary",
                    // The tool has no such input; a model cannot redirect it.
                    "session_id": "another-session"
                }),
            ),
            finish_frame("tool_calls"),
        ]),
        final_response("审查完成：会话记录已读取。"),
    ])
    .await;

    // Seed the record the reviewer is allowed to read.
    let db = app.open_database().await.unwrap();
    let turn = leveler_storage::TurnRepository::new(&db)
        .start(&session, "user", None, leveler_core::now())
        .await
        .unwrap();
    let turn_id = leveler_core::TurnId::new(turn.id);
    leveler_storage::EventRepository::new(&db)
        .append(
            &session,
            Some(&turn_id),
            "delivery_committed",
            r#"{"payload":{"text":"退款页签已经实现","modified_files":["src/pay.rs"]}}"#,
            leveler_core::now(),
        )
        .await
        .unwrap();
    leveler_storage::MessageRepository::new(&db)
        .append(
            &session,
            &[serde_json::to_string(&leveler_model::Message::user_input(
                "把退款页签加到应收详情",
            ))
            .unwrap()],
            leveler_core::now(),
        )
        .await
        .unwrap();
    let before_turns = leveler_storage::TurnRepository::new(&db)
        .list(&session)
        .await
        .unwrap();
    let before_messages = leveler_storage::MessageRepository::new(&db)
        .load(&session)
        .await
        .unwrap();

    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查这次交付是否与用户请求一致".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);

    // The model's next request carries the tool result it actually saw.
    let bodies = server.request_bodies().await;
    assert!(bodies.len() >= 2, "expected a tool round and a final round");
    let second = &bodies[1];
    assert!(
        second.contains("退款页签已经实现"),
        "the reviewer must see the bound session's delivery: {second}"
    );
    assert!(
        second.contains(&session.to_string()),
        "the summary must name the reviewed session: {second}"
    );

    // Reading is read-only: no turn, no assistant row, no rewritten history.
    // What the review does add is the conversation's own record — the user's
    // command and the two runtime notices the next parent turn reads.
    assert_eq!(
        leveler_storage::TurnRepository::new(&db)
            .list(&session)
            .await
            .unwrap(),
        before_turns
    );
    let after_messages = leveler_storage::MessageRepository::new(&db)
        .load(&session)
        .await
        .unwrap();
    assert_eq!(
        &after_messages[..before_messages.len()],
        &before_messages[..]
    );
    let origins: Vec<_> = after_messages[before_messages.len()..]
        .iter()
        .map(|raw| serde_json::from_str::<leveler_model::Message>(raw).unwrap())
        .map(|message| message.origin)
        .collect();
    assert_eq!(
        origins,
        vec![
            Some(leveler_model::TranscriptOrigin::UserInput),
            Some(leveler_model::TranscriptOrigin::RuntimeNotice {
                notice: leveler_model::RuntimeNoticeKind::AssessmentStarted,
            }),
            Some(leveler_model::TranscriptOrigin::RuntimeNotice {
                notice: leveler_model::RuntimeNoticeKind::AssessmentReport,
            }),
        ]
    );
    assert!(
        after_messages[before_messages.len() + 1].contains(&finished.id),
        "both notices name the durable review id"
    );
    assert!(
        after_messages[before_messages.len() + 2].contains(&finished.id),
        "both notices name the durable review id"
    );
}

/// Memory reaches the reviewer through the real wire: the initial recall is
/// in the first request, and a `memory_search` call returns the topic excerpt
/// to the next request. The read is bounded and never writes the store.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reviewer_reads_memory_through_the_bounded_tool() {
    let (tmp, server, _app, client, session) = harness(vec![
        sse(&[
            tool_call_frame(
                "call_memory",
                "memory_search",
                serde_json::json!({"query": "订单结算"}),
            ),
            finish_frame("tool_calls"),
        ]),
        final_response("审查完成：历史业务规则已核对。"),
    ])
    .await;

    let topic = seed_review_memory(
        tmp.path(),
        "终止订单不得进入结算；结算前必须核对 terminatedAt。",
    );
    let before = std::fs::read_to_string(&topic).unwrap();

    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "审查订单结算的业务规则".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);

    let bodies = server.request_bodies().await;
    assert!(bodies.len() >= 2, "expected a tool round and a final round");
    assert!(
        bodies[0].contains("memory_search"),
        "the review seat must be offered the read-only memory query: {}",
        bodies[0]
    );
    assert!(
        bodies[0].contains("## Long-term memory") && bodies[0].contains("终止订单不得进入结算"),
        "the initial MindSpace Markdown recall belongs in the first request: {}",
        bodies[0]
    );
    assert!(
        bodies[1].contains("终止订单不得进入结算"),
        "the tool result must reach the model: {}",
        bodies[1]
    );
    assert_eq!(
        std::fs::read_to_string(&topic).unwrap(),
        before,
        "a review must not modify memory"
    );
}

/// A session-level memory pause is the user's setting. The review must not
/// bypass it: no index, no recall block and no query tool.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_paused_memory_setting_removes_review_recall() {
    let (tmp, server, app, client, session) = harness(vec![final_response("审查完成。")]).await;
    seed_review_memory(tmp.path(), "终止订单不得进入结算。");
    app.memory()
        .set_session_enabled(&session, false)
        .expect("memory is configured active");

    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "审查订单结算的业务规则".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);

    let bodies = server.request_bodies().await;
    assert!(!bodies.is_empty());
    for forbidden in ["memory_search", "相关 Memory", "终止订单不得进入结算"] {
        assert!(
            !bodies[0].contains(forbidden),
            "paused memory must not reach the reviewer (`{forbidden}`): {}",
            bodies[0]
        );
    }
}

/// An ordinary engine has no session reader. The tool exists only on the
/// review surface, so a normal turn pays no schema and gains no extra tool.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ordinary_engine_does_not_advertise_session_history() {
    let (_tmp, _server, app, _client, session) = harness(Vec::new()).await;
    let model = ModelRef::new("mock", "m");
    let engine = app
        .engine_for_session(
            &model,
            PermissionProfile::FullAccess,
            false,
            Arc::new(leveler_execution::AutoApprove),
            Arc::new(leveler_agent::AutoClarify),
            false,
            Some(session.as_str()),
        )
        .await
        .unwrap();
    assert!(
        !engine
            .factory
            .registry
            .definitions()
            .iter()
            .any(|tool| tool.name == "session_history"),
        "the reader belongs to the manual review surface only"
    );
    for forbidden in [
        "git_history",
        "memory_search",
        "report_review",
        "adjudicate_finding",
    ] {
        assert!(
            !engine
                .factory
                .registry
                .definitions()
                .iter()
                .any(|tool| tool.name == forbidden),
            "{forbidden} belongs to the manual review surface only"
        );
    }
}

/// An ordinary turn pays no review context and no extra review request.
/// The review brief, prefetch block and memory recall are absent from the
/// real model request, and the turn is exactly one request.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ordinary_turn_carries_no_review_context() {
    let (_tmp, server, _app, client, session) = harness(vec![final_response("普通回复")]).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session,
            content: "say hello".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(remaining, rx.recv())
            .await
            .expect("the ordinary turn must settle")
            .expect("event stream");
        if matches!(
            event,
            RuntimeEvent::TurnCompleted
                | RuntimeEvent::TurnCompletedWithWarnings { .. }
                | RuntimeEvent::TurnAnswered
                | RuntimeEvent::TurnTruncated { .. }
                | RuntimeEvent::TurnIncomplete { .. }
                | RuntimeEvent::TurnFailed { .. }
                | RuntimeEvent::TurnCancelled
        ) {
            break;
        }
    }
    let bodies = server.request_bodies().await;
    assert_eq!(bodies.len(), 1, "an ordinary turn is one request");
    for forbidden in [
        "上下文来源与权威等级",
        "代码关系预取",
        "相关 Memory",
        "memory_search",
        "session_history",
        "git_history",
        "report_review",
        "adjudicate_finding",
    ] {
        assert!(
            !bodies[0].contains(forbidden),
            "ordinary turns must not carry review context `{forbidden}`: {}",
            bodies[0]
        );
    }
}

/// No `report_review` is not "no issues": the row keeps an undeclared
/// conclusion and only the runtime-observed limits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_undeclared_verdict_is_not_turned_into_a_clean_conclusion() {
    let (_tmp, server, app, client, session) = harness(vec![
        finding_response(),
        final_response("审查结束：仅记录了问题，未做结构化声明。"),
    ])
    .await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
    assert_eq!(finished.conclusion, None);

    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&finished.id)
        .await
        .unwrap()
        .unwrap();
    let verdict: leveler_client_protocol::UiReviewVerdict =
        serde_json::from_str(stored.verdict_json.as_deref().unwrap()).unwrap();
    assert_eq!(verdict.conclusion, None);
    assert!(verdict.coverage.is_empty());
    assert!(
        verdict.limitations.iter().any(|limitation| {
            limitation.source == leveler_client_protocol::UiReviewLimitationSource::Runtime
                && limitation.kind
                    == leveler_client_protocol::UiReviewLimitationKind::ToolCapability
        }),
        "{:?}",
        verdict.limitations
    );
}

/// Reviewing ANOTHER session binds the reader to that session. The requester's
/// own record is not the reviewed object, and an extra id argument cannot
/// redirect the tool.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_target_session_review_reads_the_target_not_the_requester() {
    let (_tmp, server, app, client, requester) = harness(vec![
        sse(&[
            tool_call_frame(
                "call_history",
                "session_history",
                serde_json::json!({"action": "summary"}),
            ),
            finish_frame("tool_calls"),
        ]),
        final_response("审查完成：目标会话已读取。"),
    ])
    .await;
    let model = ModelRef::new("mock", "m");
    let target = app
        .create_session(&model, "目标会话的原始任务")
        .await
        .unwrap();

    let db = app.open_database().await.unwrap();
    for (session, text) in [
        (&requester, "REQUESTER-ONLY-CONTEXT"),
        (&target, "TARGET-ONLY-DELIVERY"),
    ] {
        let turn = leveler_storage::TurnRepository::new(&db)
            .start(session, "user", None, leveler_core::now())
            .await
            .unwrap();
        let turn_id = leveler_core::TurnId::new(turn.id);
        leveler_storage::EventRepository::new(&db)
            .append(
                session,
                Some(&turn_id),
                "delivery_committed",
                &format!(r#"{{"payload":{{"text":"{text}","modified_files":["src/pay.rs"]}}}}"#),
                leveler_core::now(),
            )
            .await
            .unwrap();
        leveler_storage::MessageRepository::new(&db)
            .append(
                session,
                &[serde_json::to_string(&leveler_model::Message::user_input(text)).unwrap()],
                leveler_core::now(),
            )
            .await
            .unwrap();
    }
    let before_target_turns = leveler_storage::TurnRepository::new(&db)
        .list(&target)
        .await
        .unwrap();
    let before_target_messages = leveler_storage::MessageRepository::new(&db)
        .load(&target)
        .await
        .unwrap();

    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: requester.clone(),
            focus: "分析目标会话为什么提前停止".into(),
            scope: UiReviewScope::Session {
                session_id: Some(target.clone()),
            },
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
    assert_eq!(
        finished.session_id, requester,
        "the card belongs to the requester"
    );

    let bodies = server.request_bodies().await;
    let second = &bodies[1];
    assert!(
        second.contains("TARGET-ONLY-DELIVERY"),
        "the reader must return the target's delivery: {second}"
    );
    assert!(
        !second.contains("REQUESTER-ONLY-CONTEXT"),
        "the requester's own delivery must not be attached to the target review: {second}"
    );

    assert_eq!(
        leveler_storage::TurnRepository::new(&db)
            .list(&target)
            .await
            .unwrap(),
        before_target_turns
    );
    assert_eq!(
        leveler_storage::MessageRepository::new(&db)
            .load(&target)
            .await
            .unwrap(),
        before_target_messages
    );
}

/// The history answer distinguishes a review whose result was delivered as a
/// conversation message from a row written before that mechanism. The client
/// needs the difference: the first is a result it can materialize after a
/// missed terminal, the second may only keep its legacy inline report.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_history_answer_names_reviews_whose_result_was_delivered() {
    let (_tmp, server, app, client, session) = harness(vec![
        finding_response(),
        review_verdict_response(&["f-1"]),
        final_response("审查完成：发现一个越权读取问题。"),
    ])
    .await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;

    // A review row that predates result messages: durable and terminal, but
    // no settlement notice was ever written for it.
    let db = app.open_database().await.unwrap();
    let repo = ReviewRepository::new(&db);
    repo.create(&leveler_storage::NewReview {
        id: "review-legacy",
        session_id: &session,
        focus: "旧审查",
        scope_json: r#"{"kind":"workspace"}"#,
        model: "mock/m",
        status: "completed",
        source_session_id: Some(session.as_str()),
        source_turn_id: None,
        created_at: leveler_core::now(),
    })
    .await
    .unwrap();
    repo.finish(
        "review-legacy",
        &leveler_storage::ReviewFinish {
            status: "completed",
            object_json: Some(r#"{"workspace":"/repo"}"#),
            findings_json: "[]",
            report: "旧版正式报告。",
            report_source: "legacy",
            final_message: "",
            evidence_revision: 0,
            report_revision: 0,
            report_evidence_revision: 0,
            error: None,
            stop_detail: None,
            usage_json: "{}",
            verdict_json: None,
            activity_json: "{}",
            investigations_json: "[]",
            object_changed: false,
            modified_source: false,
            finished_at: leveler_core::now(),
        },
    )
    .await
    .unwrap();

    let query = CommandId::new("list-delivery");
    client
        .send(ClientCommand::ListReviews {
            session_id: session.clone(),
            query_id: Some(query.clone()),
        })
        .await
        .unwrap();
    let (reviews, reports, delivered) = loop {
        let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("list must answer")
            .expect("event stream");
        if let RuntimeEvent::ReviewHistoryLoaded {
            query_id,
            reviews,
            reports,
            delivered,
        } = event
            && query_id.as_ref() == Some(&query)
        {
            break (reviews, reports, delivered);
        }
    };
    assert_eq!(
        delivered,
        vec![finished.id.clone()],
        "only the review with a settlement notice was delivered: {delivered:?}"
    );
    assert!(
        delivered.iter().all(|id| id != "review-legacy"),
        "a pre-mechanism row is not dressed up as a delivered result"
    );
    assert_eq!(
        reviews
            .iter()
            .filter(|review| review.status.settled())
            .count(),
        2,
        "both rows are settled facts"
    );
    assert!(
        reports
            .iter()
            .any(|report| report.summary.id == finished.id),
        "the delivered review keeps its durable report in the answer"
    );
}

/// A `running` row with no live owner in this process is settled as
/// Incomplete by the next list; it is never left running forever and never
/// invented as Failed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stale_running_row_settles_incomplete_on_list() {
    let (_tmp, _server, app, client, session) = harness(Vec::new()).await;
    let db = app.open_database().await.unwrap();
    let repo = ReviewRepository::new(&db);
    repo.create(&leveler_storage::NewReview {
        id: "review-stale",
        session_id: &session,
        focus: "旧审查",
        scope_json: r#"{"kind":"workspace"}"#,
        model: "mock/m",
        status: "running",
        source_session_id: Some(session.as_str()),
        source_turn_id: None,
        created_at: leveler_core::now(),
    })
    .await
    .unwrap();

    let mut rx = client.subscribe();
    let query = CommandId::new("list-stale");
    client
        .send(ClientCommand::ListReviews {
            session_id: session.clone(),
            query_id: Some(query.clone()),
        })
        .await
        .unwrap();
    let reviews = loop {
        let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("list must answer")
            .expect("event stream");
        if let RuntimeEvent::ReviewHistoryLoaded {
            query_id, reviews, ..
        } = event
            && query_id.as_ref() == Some(&query)
        {
            break reviews;
        }
    };
    assert_eq!(reviews.len(), 1);
    assert_eq!(reviews[0].status, UiReviewStatus::Incomplete);
    let stored = repo.get("review-stale").await.unwrap().unwrap();
    assert_eq!(stored.status, "incomplete");
    assert!(stored.stop_detail.is_some());
    assert!(stored.finished_at.is_some());
}

/// A commit-scoped review runs in the reviewed tree, not the dirty
/// worktree. The test scripts a `read` and a `git show`; both must answer
/// with the committed file, and the live worktree must stay untouched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_commit_review_reads_the_reviewed_tree_not_the_dirty_worktree() {
    let responses = vec![
        sse(&[
            tool_call_frame(
                "call_read",
                "read",
                serde_json::json!({"path": "src/billing.rs"}),
            ),
            finish_frame("tool_calls"),
        ]),
        sse(&[
            tool_call_frame(
                "call_show",
                "command",
                serde_json::json!({"command": "git show HEAD:src/billing.rs"}),
            ),
            finish_frame("tool_calls"),
        ]),
        final_response("审查完成：该提交中不存在 receipt。"),
    ];
    let (tmp, server, app, client, session) = harness(responses).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session,
            focus: "检查该提交的账单读取实现".into(),
            scope: UiReviewScope::Commit { rev: "HEAD".into() },
            model: None,
        })
        .await
        .unwrap();

    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
    assert!(!finished.modified_source);

    // The object identity is the RESOLVED commit SHA, not the user's
    // spelling ("HEAD"): a later `HEAD` move must not change what was
    // reviewed.
    let app_db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&app_db)
        .get(&finished.id)
        .await
        .unwrap()
        .expect("the review row is durable");
    let object: serde_json::Value =
        serde_json::from_str(stored.object_json.as_deref().expect("object identity")).unwrap();
    let revision = object["revision"].as_str().expect("revision");
    assert_eq!(revision.len(), 40, "{revision}");
    assert!(
        revision.chars().all(|c| c.is_ascii_hexdigit()),
        "revision must be the resolved SHA: {revision}"
    );

    let bodies = server.request_bodies().await;
    let first: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
    let names: Vec<&str> = first["tools"]
        .as_array()
        .expect("a tool-calling request declares tools")
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str())
        .collect();
    for present in ["read", "command"] {
        assert!(
            names.contains(&present),
            "the reviewed object is read through {present}: {names:?}"
        );
    }
    for retired in ["grep", "ls", "git_status", "git_diff", "git_history"] {
        assert!(
            !names.contains(&retired),
            "{retired} is retired and must not be offered: {names:?}"
        );
    }

    let all: String = bodies
        .iter()
        .map(|body| body.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        all.contains("pub fn load") && !all.contains("pub fn receipt"),
        "the reviewed tree is the commit's file, not the dirty worktree"
    );
    assert!(
        std::fs::read_to_string(tmp.path().join("src/billing.rs"))
            .unwrap()
            .contains("pub fn receipt"),
        "the review must not alter the dirty worktree"
    );
}

/// A branch review's object is `merge-base(base, HEAD)..HEAD`. On Windows the
/// scope and the evidence both come from the local object database: no Git
/// process is started, and the reviewed branch content is still exact.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_branch_review_reads_the_merge_base_range() {
    let responses = vec![
        sse(&[
            tool_call_frame(
                "call_branch_show",
                "command",
                serde_json::json!({
                    "command": "git show HEAD:src/billing.rs"
                }),
            ),
            finish_frame("tool_calls"),
        ]),
        final_response("审查完成。"),
    ];
    let (tmp, server, _app, client, session) = harness(responses).await;
    let base = {
        let output = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(tmp.path())
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    };
    for args in [
        vec!["checkout", "-q", "-b", "feature"],
        vec!["add", "."],
        vec!["commit", "-qm", "feature: receipt"],
    ] {
        let output = std::process::Command::new("git")
            .args(&args)
            .current_dir(tmp.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session,
            focus: "检查该分支的账单读取实现".into(),
            scope: UiReviewScope::Branch { base },
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed, "{finished:#?}");

    let bodies = server.request_bodies().await;
    assert!(!bodies.is_empty());
    let first = &bodies[0];
    assert!(
        first.contains("pub fn receipt"),
        "the branch range must reach the reviewer: {first}"
    );
    // Windows resolves the range from the local object database and says so;
    // the unix path keeps the existing git-backed scope text.
    #[cfg(windows)]
    assert!(
        first.contains("本次分支审查由本地只读对象库解析"),
        "the review must state that its object access started no process: {first}"
    );
}

/// A fixed commit review may read that commit and its ancestors, never a
/// later commit on the same branch. Without this, a reviewer could read the
/// fix from a future commit and call it evidence about the reviewed object.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_commit_review_cannot_read_a_later_commit_as_evidence() {
    let responses = vec![
        sse(&[
            tool_call_frame(
                "call_later",
                "command",
                serde_json::json!({
                    "command": "git show HEAD:src/billing.rs"
                }),
            ),
            finish_frame("tool_calls"),
        ]),
        final_response("审查完成。"),
    ];
    let (tmp, server, _app, client, session) = harness(responses).await;
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(tmp.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    };
    git(&["add", "."]);
    git(&["commit", "-qm", "later"]);
    let base = git(&["rev-parse", "HEAD~1"]);

    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session,
            focus: "检查该提交的账单读取实现".into(),
            scope: UiReviewScope::Commit { rev: base },
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);

    let bodies = server.request_bodies().await;
    // The provider may record an empty connection (a readiness probe or a
    // connection reused without a body) between the two model requests. The
    // reviewed scope property is about whether the later commit's content
    // reached any model request, not about the index of the follow-up.
    // The isolated repository has no ref to the later commit, so `HEAD` is
    // the reviewed base commit.
    let leaked = bodies.iter().find(|body| body.contains("pub fn receipt"));
    assert!(
        leaked.is_none(),
        "the later commit's content must not become evidence: {leaked:#?}"
    );
}

/// A Lead Reviewer may launch one independent read-only investigation and
/// must receive its structured facts and candidate finding as evidence, while
/// the reviewed workspace stays unchanged and the final report stays single.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reviewer_autonomously_investigates_and_synthesizes_structured_evidence() {
    let responses = vec![
        spawn_investigation_response(),
        investigation_response(),
        investigator_finding_response(),
        final_response("调查完成：读取路径缺少 owner 条件。"),
        review_verdict_response(&[]),
        final_response("审查完成：发现一个跨租户读取风险。"),
    ];
    let (tmp, server, app, client, session) = harness(responses).await;
    let before = std::fs::read_to_string(tmp.path().join("src/billing.rs")).unwrap();
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
    assert_eq!(finished.investigations.len(), 1, "{finished:?}");
    let investigation = &finished.investigations[0];
    assert_eq!(investigation.role, "investigator");
    assert_eq!(
        investigation.state,
        leveler_client_protocol::UiReviewInvestigationState::Completed
    );
    assert_eq!(investigation.title, "账单读取权限调查");
    assert_eq!(
        investigation.findings, 1,
        "the adopted finding is attributed"
    );
    assert_eq!(
        finished.counts.total(),
        0,
        "an investigator's finding is a candidate, not a formal defect"
    );
    assert_eq!(
        finished.counts.pending_candidates, 1,
        "the undecided candidate is reported separately"
    );

    // The workspace the review read is unchanged.
    let after = std::fs::read_to_string(tmp.path().join("src/billing.rs")).unwrap();
    assert_eq!(before, after);

    // The durable row carries the investigation list, so the report survives
    // a reconnect instead of reconstructing it from the live stream.
    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&finished.id)
        .await
        .unwrap()
        .expect("review row");
    assert!(
        stored.investigations_json.contains("investigator")
            && stored.investigations_json.contains("账单读取权限调查"),
        "{}",
        stored.investigations_json
    );
    assert!(
        stored.findings_json.contains("\"source_child\":\"")
            && stored.findings_json.contains("\"role\":\"investigator\""),
        "a candidate finding keeps its source child: {}",
        stored.findings_json
    );

    let bodies = server.request_bodies().await;
    assert!(
        bodies.len() >= 6,
        "the child and the parent each need their own requests: {bodies:#?}"
    );

    // The reviewer's opening surface carries the restricted spawn definition,
    // not the ordinary one.
    let first: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
    let spawn = first["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["function"]["name"] == "spawn_agent")
        .expect("restricted spawn definition");
    let properties = spawn["function"]["parameters"]["properties"]
        .as_object()
        .expect("spawn schema properties");
    for forbidden in ["role", "profile", "agent", "files"] {
        assert!(
            !properties.contains_key(forbidden),
            "the review spawn schema must not offer `{forbidden}`: {properties:?}"
        );
    }

    // The child runs on its own transcript: investigator role, read-only
    // tools, structured evidence declaration, and no way to delegate again.
    let child_body = bodies
        .iter()
        .find(|body| body.contains("INVESTIGATOR sub-agent"))
        .expect("the investigation child's own request");
    let child: serde_json::Value = serde_json::from_str(child_body).unwrap();
    let child_tools: Vec<&str> = child["tools"]
        .as_array()
        .expect("child tools")
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str())
        .collect();
    assert!(
        child_tools.contains(&"report_investigation"),
        "{child_tools:?}"
    );
    assert!(child_tools.contains(&"report_finding"), "{child_tools:?}");
    for forbidden in [
        "spawn_agent",
        "apply_patch",
        "edit",
        "write",
        "run_command",
        "shell_command",
        "report_review",
    ] {
        assert!(
            !child_tools.contains(&forbidden),
            "{forbidden} must not reach an investigation: {child_tools:?}"
        );
    }

    // The parent's next request contains the child's structured evidence, and
    // the adopted finding is attributed rather than presented as the parent's.
    let settlement = bodies
        .iter()
        .find(|body| body.contains("## Independent investigation"))
        .expect("the investigation settlement reaches the Lead Reviewer");
    assert!(
        settlement.contains("load() 只按 document id 查询"),
        "observed fact missing: {settlement}"
    );
    assert!(
        settlement.contains("候选不变量：账单只能被其 owner 读取。"),
        "business constraint missing: {settlement}"
    );
    assert!(
        settlement.contains("是否存在上层强制 owner 校验？"),
        "unresolved question missing: {settlement}"
    );
    assert!(
        settlement.contains("Candidate findings recorded"),
        "the investigator's finding must arrive as a candidate: {settlement}"
    );
    assert!(
        settlement.contains("adjudicate_finding"),
        "the Lead must be told how to decide it: {settlement}"
    );
    assert!(
        settlement.contains("investigator"),
        "the source child role must be carried: {settlement}"
    );
}

/// Cancelling a review while an investigation is mid-request must cancel the
/// child, settle the parent as cancelled, and leave no live delegation behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_a_review_cancels_its_active_investigation() {
    let responses = vec![spawn_investigation_response(), MockResponse::NeverResponds];
    let (_tmp, server, app, client, session) = harness(responses).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let review_id = loop {
        let event = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("review start")
            .expect("event stream");
        if let RuntimeEvent::ReviewStarted { review } = event {
            break review.id;
        }
    };
    // Wait until the child's own request reached the provider. A fixed sleep
    // would prove nothing about which request is in flight.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let bodies = server.request_bodies().await;
        if bodies
            .iter()
            .any(|body| body.contains("INVESTIGATOR sub-agent"))
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the investigation never started: {bodies:#?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let before_cancel = server.request_bodies().await.len();
    client
        .send(ClientCommand::CancelReview {
            session_id: session.clone(),
            review_id: review_id.clone(),
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.id, review_id);
    assert_eq!(finished.status, UiReviewStatus::Cancelled);
    assert_eq!(finished.investigations.len(), 1);
    // The child has no live result and is reported as cancelled, never as
    // still running or completed.
    assert_eq!(
        finished.investigations[0].state,
        leveler_client_protocol::UiReviewInvestigationState::Cancelled
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        server.request_bodies().await.len(),
        before_cancel,
        "a cancelled review must not keep issuing child requests"
    );
    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&finished.id)
        .await
        .unwrap()
        .expect("review row");
    assert_eq!(stored.status, "cancelled");
}

/// An investigation is a real child on the session stream. Its tool activity
/// and its model spend must reach the client under its own id, and the review's
/// live usage must be the sum of everything the review caused. The reviewer
/// child's capture used to drop both: two running investigators showed no
/// activity and zero tokens while the review was really spending them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_investigation_reports_activity_and_usage_under_its_own_id() {
    // Usage frames make the mock provider report what it spent, so the live
    // and settled totals are a measurement rather than a zero.
    let responses = vec![
        sse(&[
            tool_call_frame(
                "call_spawn",
                "spawn_agent",
                serde_json::json!({
                    "title": "账单读取权限调查",
                    "task": "独立调查账单读取路径的 owner/tenant 边界。",
                    "run_in_background": false
                }),
            ),
            usage_frame(300, 30, 150),
            finish_frame("tool_calls"),
        ]),
        sse(&[
            tool_call_frame(
                "call_investigation",
                "report_investigation",
                serde_json::json!({
                    "objective": "核对账单读取的 owner/tenant 边界",
                    "observed_facts": [{"statement": "load() 只按 document id 查询。"}],
                    "examined_scope": ["src/billing.rs"]
                }),
            ),
            usage_frame(100, 10, 40),
            finish_frame("tool_calls"),
        ]),
        sse(&[
            text_frame("调查完成。"),
            usage_frame(50, 5, 20),
            finish_frame("stop"),
        ]),
        sse(&[
            tool_call_frame(
                "call_verdict",
                "report_review",
                serde_json::json!({
                    "conclusion": "inconclusive",
                    "coverage": [{"dimension": "security", "status": "partial"}]
                }),
            ),
            usage_frame(200, 20, 100),
            finish_frame("tool_calls"),
        ]),
        sse(&[
            text_frame("审查完成。"),
            usage_frame(60, 6, 30),
            finish_frame("stop"),
        ]),
    ];
    let (_tmp, _server, _app, client, session) = harness(responses).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();

    let mut investigator: Option<String> = None;
    let mut saw_activity = false;
    let mut investigator_input: u32 = 0;
    let mut last_live_input = 0u32;
    let mut settled = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while settled.is_none() {
        let event = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("the review must settle")
            .expect("event stream");
        match event {
            RuntimeEvent::SubAgentUpdated {
                id,
                role,
                done: false,
                ..
            } if role == "investigator" => investigator = Some(id),
            RuntimeEvent::SubAgentActivity { id, .. }
                if investigator.as_ref().is_some_and(|own| own == &id) =>
            {
                saw_activity = true;
            }
            RuntimeEvent::SubAgentProgress {
                id, input_tokens, ..
            } if investigator.as_ref().is_some_and(|own| own == &id) => {
                // The spawn announces itself with zero; the running totals
                // that follow carry what it actually spent.
                investigator_input = investigator_input.max(input_tokens);
            }
            RuntimeEvent::ReviewProgress { input_tokens, .. } => {
                last_live_input = input_tokens;
            }
            RuntimeEvent::ReviewFinished { review, .. } => settled = Some(review),
            _ => {}
        }
    }
    let investigator = investigator.expect("the review launched an investigation");
    assert!(
        saw_activity,
        "the investigation's tools are observable under {investigator}"
    );
    assert!(
        investigator_input > 0,
        "the investigation's own spend must reach the client, not only the durable row"
    );
    let settled = settled.expect("settled");
    assert_eq!(
        settled.usage.input_tokens, 710,
        "the durable usage sums every request the review caused"
    );
    assert_eq!(
        last_live_input, 710,
        "the live review total and the settled total are one measurement: \
         reviewer and investigations together"
    );
}

/// A review seat cannot widen its authority by supplying a capability field
/// the restricted schema does not advertise. Host admission refuses it and no
/// child is started.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_review_spawn_cannot_request_a_writer() {
    let responses = vec![
        sse(&[
            tool_call_frame(
                "call_writer",
                "spawn_agent",
                serde_json::json!({
                    "title": "试图委派写入",
                    "task": "修改源码",
                    "role": "worker",
                    "files": ["src/billing.rs"]
                }),
            ),
            finish_frame("tool_calls"),
        ]),
        review_verdict_response(&[]),
        final_response("审查完成。"),
    ];
    let (_tmp, server, _app, client, session) = harness(responses).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session,
            focus: "检查账单读取的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
    assert!(
        finished.investigations.is_empty(),
        "a refused spawn must not be reported as a running investigation: {finished:?}"
    );
    let bodies = server.request_bodies().await;
    let refusal = bodies
        .iter()
        .find(|body| body.contains("cannot request role"))
        .expect("the refusal reaches the model");
    assert!(!refusal.contains("INVESTIGATOR sub-agent"));
}

/// Two investigations launched in one assistant message run concurrently and
/// both results return to the same Lead Reviewer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_review_investigations_run_concurrently_and_both_return() {
    let responses = vec![
        sse(&[
            tool_call_frame_at(
                "call_spawn_a",
                0,
                "spawn_agent",
                serde_json::json!({
                    "title": "订单状态调查",
                    "task": "独立调查订单状态写入路径，报告事实。",
                    "run_in_background": false
                }),
            ),
            tool_call_frame_at(
                "call_spawn_b",
                1,
                "spawn_agent",
                serde_json::json!({
                    "title": "结算入口调查",
                    "task": "独立调查结算入口的权限与调用者，报告事实。",
                    "run_in_background": false
                }),
            ),
            finish_frame("tool_calls"),
        ]),
        investigation_response(),
        investigation_response(),
        investigator_finding_response(),
        investigator_finding_response(),
        final_response("调查 A 完成。"),
        final_response("调查 B 完成。"),
        review_verdict_response(&[]),
        final_response("审查完成。"),
    ];
    let (_tmp, server, _app, client, session) = harness(responses).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session,
            focus: "检查订单结算的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
    assert_eq!(finished.investigations.len(), 2, "{finished:?}");
    for investigation in &finished.investigations {
        assert_eq!(
            investigation.state,
            leveler_client_protocol::UiReviewInvestigationState::Completed,
            "{investigation:?}"
        );
    }
    assert_eq!(
        finished.counts.total(),
        0,
        "both children's findings are undecided candidates"
    );
    assert_eq!(finished.counts.pending_candidates, 2);
}

/// Facts are a result. An investigation that finds no defect but established
/// real facts must not be reported to the Lead Reviewer as "nothing to
/// report".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_investigation_with_facts_and_no_finding_is_still_a_result() {
    let responses = vec![
        spawn_investigation_response(),
        investigation_response(),
        final_response("调查完成，没有形成候选缺陷。"),
        review_verdict_response(&[]),
        final_response("审查完成：调查提供了事实，但没有确认缺陷。"),
    ];
    let (_tmp, server, _app, client, session) = harness(responses).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session,
            focus: "检查账单读取的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
    assert_eq!(finished.investigations.len(), 1);
    assert_eq!(finished.investigations[0].findings, 0);
    assert_eq!(
        finished.investigations[0].state,
        leveler_client_protocol::UiReviewInvestigationState::Completed
    );
    let bodies = server.request_bodies().await;
    let settlement = bodies
        .iter()
        .find(|body| body.contains("## Independent investigation"))
        .expect("the facts reach the Lead Reviewer");
    assert!(
        !settlement.contains("had nothing to report"),
        "a fact-only investigation must not be described as empty: {settlement}"
    );
}

/// A review's usage is the sum of every request it caused, including the
/// independent investigators' requests. No second ledger, no re-charging.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_usage_includes_the_investigations_requests() {
    let responses = vec![
        sse(&[
            tool_call_frame(
                "call_spawn",
                "spawn_agent",
                serde_json::json!({
                    "title": "账单读取权限调查",
                    "task": "独立调查账单读取路径的 owner/tenant 边界。",
                    "run_in_background": false
                }),
            ),
            usage_frame(300, 30, 150),
            finish_frame("tool_calls"),
        ]),
        sse(&[
            tool_call_frame(
                "call_investigation",
                "report_investigation",
                serde_json::json!({
                    "objective": "核对账单读取的 owner/tenant 边界",
                    "observed_facts": [{"statement": "load() 只按 document id 查询。"}],
                    "examined_scope": ["src/billing.rs"]
                }),
            ),
            usage_frame(100, 10, 40),
            finish_frame("tool_calls"),
        ]),
        sse(&[
            text_frame("调查完成。"),
            usage_frame(50, 5, 20),
            finish_frame("stop"),
        ]),
        sse(&[
            tool_call_frame(
                "call_verdict",
                "report_review",
                serde_json::json!({
                    "conclusion": "inconclusive",
                    "coverage": [{"dimension": "security", "status": "partial"}]
                }),
            ),
            usage_frame(200, 20, 100),
            finish_frame("tool_calls"),
        ]),
        sse(&[
            text_frame("审查完成。"),
            usage_frame(60, 6, 30),
            finish_frame("stop"),
        ]),
    ];
    let (_tmp, server, _app, client, session) = harness(responses).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session,
            focus: "检查账单读取的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
    assert_eq!(finished.usage.input_tokens, 710);
    assert_eq!(finished.usage.output_tokens, 71);
    assert_eq!(finished.usage.cached_input_tokens, 340);
}

/// An investigator's finding is a CANDIDATE. Until the Lead Reviewer decides,
/// it is reported separately and never adds to the formal defect count.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_investigator_candidate_is_never_a_formal_finding_until_the_lead_decides() {
    let responses = vec![
        spawn_investigation_response(),
        investigator_finding_response(),
        final_response("调查完成。"),
        report_response_with(
            "正式报告：调查者提出一条候选，Lead 尚未裁决。",
            &[],
            "inconclusive",
        ),
        final_response("补充说明：候选仍未裁决。"),
    ];
    let (_tmp, server, app, client, session) = harness(responses).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
    assert_eq!(finished.counts.total(), 0, "{finished:?}");
    assert_eq!(finished.counts.pending_candidates, 1, "{finished:?}");

    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&finished.id)
        .await
        .unwrap()
        .expect("review row");
    let findings: Vec<serde_json::Value> = serde_json::from_str(&stored.findings_json).unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["disposition"], "candidate");
    assert_eq!(findings[0]["role"], "investigator");
    assert_eq!(findings[0]["source_finding_id"], "f-1");
}

/// The Lead's explicit adoption is the only path from a candidate to a formal
/// finding, and it may adjust severity.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_lead_can_adopt_a_candidate_as_a_formal_finding() {
    let responses = vec![
        spawn_investigation_response(),
        investigator_finding_response(),
        final_response("调查完成。"),
        adjudicate_response(
            "f-1",
            "adopted",
            serde_json::json!({
                "reason": "已核对调用链，没有上层 owner 校验",
                "evidence_refs": ["src/billing.rs:1"],
                "severity": "p0",
                "confidence": "high"
            }),
        ),
        report_response(
            "正式报告：采纳调查者的越权读取候选，严重程度上调为 P0。",
            &["f-1"],
        ),
        final_response("审查完成。"),
    ];
    let (_tmp, server, app, client, session) = harness(responses).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
    assert_eq!(finished.counts.total(), 1, "{finished:?}");
    assert_eq!(
        finished.counts.p0, 1,
        "the Lead's severity override applies"
    );
    assert_eq!(finished.counts.pending_candidates, 0);

    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&finished.id)
        .await
        .unwrap()
        .expect("review row");
    let findings: Vec<serde_json::Value> = serde_json::from_str(&stored.findings_json).unwrap();
    assert_eq!(findings[0]["disposition"], "adopted");
    assert_eq!(findings[0]["severity"], "p0");
    assert_eq!(findings[0]["disposition_evidence"][0], "src/billing.rs:1");
}

/// A candidate the Lead explicitly rejects stays in the record with its
/// evidence, but never counts as a defect.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_lead_can_reject_a_candidate_and_it_does_not_count() {
    let responses = vec![
        spawn_investigation_response(),
        investigator_finding_response(),
        final_response("调查完成。"),
        adjudicate_response(
            "f-1",
            "rejected",
            serde_json::json!({
                "reason": "上层已经按 owner 过滤，调查者的入口不成立",
                "evidence_refs": ["src/billing.rs:1"]
            }),
        ),
        report_response_with(
            "正式报告：调查者的越权读取主张经复核不成立。",
            &[],
            "no_issues_found",
        ),
        final_response("审查完成。"),
    ];
    let (_tmp, server, app, client, session) = harness(responses).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
    assert_eq!(finished.counts.total(), 0, "{finished:?}");
    assert_eq!(finished.counts.pending_candidates, 0);

    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&finished.id)
        .await
        .unwrap()
        .expect("review row");
    let findings: Vec<serde_json::Value> = serde_json::from_str(&stored.findings_json).unwrap();
    assert_eq!(findings[0]["disposition"], "rejected");
    assert_eq!(
        findings[0]["disposition_reason"],
        "上层已经按 owner 过滤，调查者的入口不成立"
    );
}

/// Two investigators reporting the same root cause are one formal finding, not
/// two. The merged record keeps its source and names the survivor.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_lead_can_merge_a_duplicate_root_cause() {
    let responses = vec![
        spawn_investigation_response(),
        investigator_finding_response(),
        final_response("第一路调查完成。"),
        spawn_investigation_response(),
        investigator_finding_response(),
        final_response("第二路调查完成。"),
        adjudicate_response("f-1", "adopted", serde_json::json!({})),
        adjudicate_response(
            "f-2",
            "duplicate",
            serde_json::json!({"duplicate_of": "f-1"}),
        ),
        report_response("正式报告：两路调查指向同一根因，合并为一条。", &["f-1"]),
        final_response("审查完成。"),
    ];
    let (_tmp, server, app, client, session) = harness(responses).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
    assert_eq!(finished.counts.total(), 1, "one root cause, one defect");
    assert_eq!(finished.counts.pending_candidates, 0);

    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&finished.id)
        .await
        .unwrap()
        .expect("review row");
    let findings: Vec<serde_json::Value> = serde_json::from_str(&stored.findings_json).unwrap();
    assert_eq!(findings.len(), 2, "both candidates stay traceable");
    assert_eq!(findings[0]["disposition"], "adopted");
    assert_eq!(findings[1]["disposition"], "duplicate");
    assert_eq!(findings[1]["duplicate_of"], "f-1");
}

/// The submitted formal report is the report of record. A later chat message is
/// kept beside it and never overwrites it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_later_chat_message_does_not_overwrite_the_submitted_report() {
    let responses = vec![
        report_response_with(
            "完整正式报告：范围、发现、覆盖与限制。",
            &[],
            "inconclusive",
        ),
        final_response("补充说明：定稿后又想到一句话。"),
    ];
    let (_tmp, _server, app, client, session) = harness(responses).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &_server).await;
    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&finished.id)
        .await
        .unwrap()
        .expect("review row");
    assert_eq!(stored.report, "完整正式报告：范围、发现、覆盖与限制。");
    assert_eq!(stored.report_source, "submitted");
    assert_eq!(stored.final_message, "补充说明：定稿后又想到一句话。");
    assert_eq!(stored.report_revision, 1);
}

/// Evidence that arrives after the report submission makes the report
/// detectably stale. The execution still completes; the report does not claim
/// to cover evidence it never saw.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_evidence_marks_the_submitted_report_stale() {
    let responses = vec![
        report_response_with("初版正式报告：提交时还没有调查结果。", &[], "inconclusive"),
        spawn_investigation_response(),
        investigator_finding_response(),
        final_response("调查完成。"),
        final_response("补充说明：调查者晚到的证据没有进入正式报告。"),
    ];
    let (_tmp, _server, app, client, session) = harness(responses).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &_server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
    assert!(finished.report_stale, "{finished:?}");
    assert_eq!(finished.report_evidence_revision, 0);
    assert_eq!(finished.evidence_revision, 1);
    assert_eq!(finished.counts.pending_candidates, 1);
    assert_eq!(
        finished.counts.total(),
        0,
        "late evidence is not silently promoted to a defect"
    );

    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&finished.id)
        .await
        .unwrap()
        .expect("review row");
    assert_eq!(stored.report, "初版正式报告：提交时还没有调查结果。");
    assert_eq!(
        stored.final_message,
        "补充说明：调查者晚到的证据没有进入正式报告。"
    );

    // The structured verdict carries the runtime-observed staleness as a
    // limitation; it is not invented from prose.
    let verdict = stored.verdict_json.expect("declared verdict");
    assert!(
        verdict.contains("正式报告提交后仍收到新的调查结果"),
        "{verdict}"
    );
}

/// A revised report submitted after the settlement is bound to the new
/// evidence set and is not stale.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_revised_report_is_bound_to_the_evidence_it_saw() {
    let responses = vec![
        report_response_with("初版报告。", &[], "inconclusive"),
        spawn_investigation_response(),
        investigator_finding_response(),
        final_response("调查完成。"),
        adjudicate_response(
            "f-1",
            "adopted",
            serde_json::json!({"reason": "已复核", "severity": "p1"}),
        ),
        report_response("修订报告：已综合调查者证据并采纳候选。", &["f-1"]),
        final_response("审查完成。"),
    ];
    let (_tmp, _server, app, client, session) = harness(responses).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &_server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
    assert!(!finished.report_stale);
    assert_eq!(finished.report_revision, 2);
    // One child settlement, plus the Lead's adjudication (which changed the
    // candidate's decision). The revised report is bound to that latest fact.
    assert_eq!(finished.report_evidence_revision, 2);
    assert_eq!(finished.evidence_revision, 2);
    assert_eq!(finished.counts.total(), 1);
    assert_eq!(finished.counts.pending_candidates, 0);

    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&finished.id)
        .await
        .unwrap()
        .expect("review row");
    assert_eq!(stored.report, "修订报告：已综合调查者证据并采纳候选。");
    assert_eq!(stored.report_revision, 2);
}

/// The user's existing `[limits]` caps apply to a review, and the cap is
/// SHARED by the Lead and every investigation: a child cannot start a fresh
/// budget. The review stops honestly and keeps what it established.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_review_token_cap_is_shared_by_the_lead_and_its_investigations() {
    let responses = vec![
        sse(&[
            tool_call_frame(
                "call_spawn",
                "spawn_agent",
                serde_json::json!({
                    "title": "账单读取权限调查",
                    "task": "独立调查账单读取路径的 owner/tenant 边界。",
                    "run_in_background": false
                }),
            ),
            // This response alone spends past the shared cap. If the child
            // received a fresh budget it would still request a response here.
            usage_frame(200_000, 5_000, 0),
            finish_frame("tool_calls"),
        ]),
        // The child must NOT get to send this request.
        investigation_response(),
        final_response("调查完成。"),
    ];
    let (tmp, server, app, client, session) = harness(responses).await;
    std::fs::create_dir_all(tmp.path().join(".leveler")).unwrap();
    std::fs::write(
        tmp.path().join(".leveler/config.yaml"),
        "limits:\n  max_model_tokens: 100000\n",
    )
    .unwrap();

    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(
        finished.status,
        UiReviewStatus::Incomplete,
        "a budget stop is not a completed review: {finished:?}"
    );
    assert!(
        finished
            .stop_detail
            .as_deref()
            .is_some_and(|detail| detail.contains("token budget")),
        "the stop names the shared token budget: {finished:?}"
    );
    assert_eq!(
        server.request_count(),
        1,
        "the Lead's spend exhausted the shared cap; no child got a fresh budget"
    );

    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&finished.id)
        .await
        .unwrap()
        .expect("review row");
    assert!(
        stored.report.is_empty(),
        "a budget stop must not fabricate a formal report"
    );
    assert_eq!(
        stored.report_source, "none",
        "the row says no formal report was submitted"
    );
}

/// The terminal event carries the report projected from the durable row. A
/// client renders that projection; it never asks the parent agent to restate
/// the report in its own words.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_finished_delivers_the_durable_report_projection() {
    let responses = vec![
        report_response_with(
            "完整正式报告：范围、发现、覆盖与限制。",
            &[],
            "inconclusive",
        ),
        final_response("补充说明：定稿后又想到一句话。"),
    ];
    let (_tmp, _server, app, client, session) = harness(responses).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();

    let mut finished = None;
    let mut command = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while finished.is_none() {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(remaining, rx.recv())
            .await
            .expect("review must settle")
            .expect("event stream");
        match event {
            RuntimeEvent::UserMessageAdded { message } => {
                command = Some(message.text);
            }
            RuntimeEvent::ReviewFinished { review, report } => {
                finished = Some((review, report));
            }
            _ => {}
        }
    }
    let (review, report) = finished.unwrap();
    assert_eq!(review.status, UiReviewStatus::Completed);
    assert!(
        command
            .as_deref()
            .is_some_and(|text| text.starts_with("/review @workspace ")),
        "the user's command is part of the conversation: {command:?}"
    );

    let report = report.expect("a persisted settled review carries its report");
    assert_eq!(report.summary.id, review.id);
    assert_eq!(report.summary.report_revision, review.report_revision);
    assert_eq!(report.report, "完整正式报告：范围、发现、覆盖与限制。");

    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&review.id)
        .await
        .unwrap()
        .expect("review row");
    assert_eq!(
        report.report, stored.report,
        "the inline report is the durable row, not the live run"
    );
    assert_eq!(report.summary.focus, stored.focus);
}

/// A review that settles while the user keeps chatting leaves the structured
/// result in the conversation. The next ordinary turn's request carries it
/// without the user repeating anything.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_next_parent_turn_sees_the_settled_review_notice() {
    let responses = vec![
        final_response("审查完成：没有正式 Finding。"),
        final_response("已经收到审查结果。"),
    ];
    let (_tmp, server, _app, client, session) = harness(responses).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;

    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "审完了吗？".into(),
            attachments: Vec::new(),
        })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while server.request_count() < 2 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the ordinary turn must reach the provider: {:?}",
            server.request_bodies().await
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let bodies = server.request_bodies().await;
    let parent = &bodies[1];
    assert!(
        parent.contains("## Review settled"),
        "the parent turn receives the structured result: {parent}"
    );
    assert!(
        parent.contains(&finished.id),
        "the notice names the durable review id: {parent}"
    );
    assert!(
        parent.contains("report_source: none"),
        "the notice states that no formal report was submitted: {parent}"
    );
    assert!(
        parent.contains("## Review started"),
        "the running state was part of the same conversation: {parent}"
    );
}

/// A reviewer that cannot reach its model still reaches a durable terminal:
/// Failed, with the runtime's reason and no report. The card never claims a
/// result it did not get.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_review_that_cannot_reach_the_model_settles_failed_without_a_report() {
    let body = serde_json::json!({
        "error": {"message": "invalid request", "type": "invalid_request_error"}
    })
    .to_string();
    let (_tmp, _server, app, client, session) =
        harness(vec![MockResponse::Status { code: 400, body }]).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = loop {
        let event = tokio::time::timeout(Duration::from_secs(60), rx.recv())
            .await
            .expect("the failed review must still settle")
            .expect("event stream");
        if let RuntimeEvent::ReviewFinished { review, report } = event {
            assert!(report.is_none(), "a failed review has no report to render");
            break review;
        }
    };
    assert_eq!(finished.status, UiReviewStatus::Failed);
    assert!(
        finished
            .failure
            .as_deref()
            .is_some_and(|failure| !failure.trim().is_empty()),
        "the failure reason is kept: {finished:?}"
    );
    assert_eq!(finished.counts.total(), 0);

    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&finished.id)
        .await
        .unwrap()
        .expect("the failed review is durable");
    assert_eq!(stored.status, "failed");
    assert!(stored.report.is_empty());
    assert_eq!(stored.report_source, "none");
}

/// The settled notice is the parent conversation's copy of the formal
/// result. A parent that is asked "what did it find?" must be able to answer
/// from the durable evidence — not just the count and the title.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_settled_notice_carries_the_formal_finding_evidence() {
    let responses = vec![
        finding_response(),
        review_verdict_response(&["f-1"]),
        final_response("审查完成：发现一个越权读取问题。"),
        final_response("我已经看过正式报告。"),
    ];
    let (_tmp, server, _app, client, session) = harness(responses).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.counts.p1, 1);

    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "这个报告能简单说下吗？".into(),
            attachments: Vec::new(),
        })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let parent = loop {
        let bodies = server.request_bodies().await;
        if let Some(body) = bodies
            .iter()
            .find(|body| body.contains("这个报告能简单说下吗？"))
        {
            break body.clone();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the ordinary turn must reach the provider: {bodies:#?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    for expected in [
        "## Review settled",
        "src/billing.rs:42",
        "另一个租户可以读到账单",
        "查询条件加入 owner/tenant",
        "审查完成：发现一个越权读取问题",
    ] {
        assert!(
            parent.contains(expected),
            "the settled notice must carry `{expected}`: {parent}"
        );
    }
}

/// A running review is a sibling of the conversation, not a lock on it. An
/// ordinary turn dispatches and answers while the reviewer is still working.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ordinary_turn_runs_while_a_review_is_still_running() {
    let slow_review = MockResponse::SilentThenJson {
        silent_ms: 2500,
        body: serde_json::json!({
            "choices": [{"message": {"role": "assistant", "content": "审查结束，没有发现问题"}, "finish_reason": "stop"}]
        })
        .to_string(),
    };
    let (_tmp, server, _app, client, session) =
        harness(vec![slow_review, final_response("父 Agent 正常回答。")]).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    // Wait until the reviewer's own request is being held by the mock.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while server.request_count() == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the review must reach the provider first"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "先回答我这个问题".into(),
            attachments: Vec::new(),
        })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while server.request_count() < 2 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the ordinary turn must not wait for the review to settle"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let bodies = server.request_bodies().await;
    assert!(
        bodies[1].contains("先回答我这个问题"),
        "the second request is the parent turn: {}",
        bodies[1]
    );

    // The review still settles on its own schedule.
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
}

/// A report that presents an unresolved candidate as a formal finding is
/// refused at the tool boundary, and the refusal does not count as a report
/// revision. The reviewer can then submit a corrected report.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_report_that_presents_a_candidate_as_formal_is_refused_then_corrected() {
    let refused_body = "## 正式发现\n\n### f-1（p1）候选被当成正式发现\n";
    let corrected_body = "正式报告：调查者提出一条候选，Lead 尚未裁决，因此没有正式 Finding。";
    let responses = vec![
        spawn_investigation_response(),
        investigator_finding_response(),
        final_response("调查完成。"),
        report_response(refused_body, &["f-1"]),
        report_response_with(corrected_body, &[], "inconclusive"),
        final_response("审查完成。"),
    ];
    let (_tmp, server, app, client, session) = harness(responses).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
    assert_eq!(finished.counts.total(), 0);
    assert_eq!(finished.counts.pending_candidates, 1);
    assert_eq!(
        finished.report_revision, 1,
        "the refused submission is not a report revision"
    );

    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&finished.id)
        .await
        .unwrap()
        .expect("review row");
    assert_eq!(stored.report, corrected_body);
    assert_eq!(stored.report_source, "submitted");

    let bodies = server.request_bodies().await;
    let refusal = bodies
        .iter()
        .find(|body| body.contains("not a formal finding"))
        .expect("the refusal reaches the reviewer");
    assert!(
        refusal.contains("f-1"),
        "the refusal names the offending id: {refusal}"
    );
    assert!(
        refusal.contains("This review has no formal findings."),
        "the refusal names the authoritative formal set: {refusal}"
    );
}

/// The settled notice gives the parent one authoritative identity list: the
/// durable formal ids, with duplicate candidates explicitly linked to their
/// surviving finding. The reviewer's prose is labelled as narrative.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_settled_notice_names_gapped_formal_ids_and_duplicate_links() {
    let responses = vec![
        spawn_investigation_response(),
        investigator_finding_response(),
        final_response("第一路调查完成。"),
        spawn_investigation_response(),
        investigator_finding_response(),
        final_response("第二路调查完成。"),
        adjudicate_response("f-1", "adopted", serde_json::json!({})),
        adjudicate_response(
            "f-2",
            "duplicate",
            serde_json::json!({"duplicate_of": "f-1"}),
        ),
        report_response("正式报告：一条正式发现。", &["f-1"]),
        final_response("审查完成。"),
    ];
    let (_tmp, server, app, client, session) = harness(responses).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.counts.total(), 1);
    assert_eq!(finished.counts.pending_candidates, 0);

    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "正式发现有哪些？".into(),
            attachments: Vec::new(),
        })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let parent = loop {
        let bodies = server.request_bodies().await;
        if let Some(body) = bodies.iter().find(|body| body.contains("正式发现有哪些？")) {
            break body.clone();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the ordinary turn must reach the provider: {bodies:#?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(parent.contains("- formal_finding_ids: f-1"), "{parent}");
    assert!(
        parent.contains("only the ids above are formal findings"),
        "{parent}"
    );
    assert!(
        parent.contains("never map a missing or non-formal id onto another finding"),
        "{parent}"
    );
    assert!(parent.contains("- [duplicate] f-2"), "{parent}");
    assert!(parent.contains("duplicate_of: f-1"), "{parent}");
    assert!(parent.contains("not a finding index"), "{parent}");
    assert!(
        app.open_database().await.is_ok(),
        "the durable store stays usable"
    );
}

fn legacy_review_row<'a>(
    review_id: &'a str,
    session: &'a leveler_core::SessionId,
) -> leveler_storage::NewReview<'a> {
    leveler_storage::NewReview {
        id: review_id,
        session_id: session,
        focus: "历史审查",
        scope_json: r#"{"kind":"workspace"}"#,
        model: "mock/m",
        status: "running",
        source_session_id: Some(session.as_str()),
        source_turn_id: None,
        created_at: leveler_core::now(),
    }
}

/// A durable row written before this contract keeps its original body and its
/// structured ids. The report is never rewritten to "fix" a historical
/// conflict; the structured findings remain the authority.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_historical_report_keeps_its_body_and_structured_ids() {
    use leveler_storage::ReviewFinish;

    let (_tmp, _server, app, client, session) = harness(Vec::new()).await;
    let db = app.open_database().await.unwrap();
    let repo = ReviewRepository::new(&db);
    let findings_json = r#"[
        {"id":"f-1","kind":"correctness","summary":"missing owner filter",
         "title":"owner filter missing","severity":"p1","disposition":"adopted"},
        {"id":"f-3","kind":"correctness","summary":"same root cause",
         "title":"duplicate candidate","severity":"p1","disposition":"duplicate",
         "duplicate_of":"f-1"}
    ]"#;
    let body = "# 旧报告\n\n### f-3（p1，旧编号）历史正文里的冲突编号。\n";
    repo.create(&legacy_review_row("review-legacy", &session))
        .await
        .unwrap();
    repo.finish(
        "review-legacy",
        &ReviewFinish {
            status: "completed",
            object_json: Some(r#"{"workspace":"/repo","dirty":false,"files":[]}"#),
            findings_json,
            report: body,
            report_source: "submitted",
            final_message: "",
            evidence_revision: 0,
            report_revision: 1,
            report_evidence_revision: 0,
            error: None,
            stop_detail: None,
            usage_json: "{}",
            verdict_json: Some(r#"{"conclusion":"issues_found"}"#),
            activity_json: "[]",
            object_changed: false,
            modified_source: false,
            investigations_json: "[]",
            finished_at: leveler_core::now(),
        },
    )
    .await
    .unwrap();

    let mut rx = client.subscribe();
    let query = CommandId::new("legacy-report");
    client
        .send(ClientCommand::QueryReviewReport {
            session_id: session.clone(),
            review_id: "review-legacy".into(),
            query_id: Some(query.clone()),
        })
        .await
        .unwrap();
    let report = loop {
        let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("report must answer")
            .expect("event stream");
        if let RuntimeEvent::ReviewReportLoaded {
            query_id, report, ..
        } = event
            && query_id.as_ref() == Some(&query)
        {
            break report;
        }
    };
    assert_eq!(report.report, body, "the historical body stays verbatim");
    let ids: Vec<&str> = report
        .findings
        .iter()
        .map(|finding| finding.id.as_str())
        .collect();
    assert_eq!(ids, vec!["f-1", "f-3"]);
    assert_eq!(report.findings[1].duplicate_of.as_deref(), Some("f-1"));
    assert_eq!(report.summary.counts.total(), 1);

    // A second read (a resume opens the same durable row) returns the same
    // identities and the same body.
    let query = CommandId::new("legacy-report-again");
    client
        .send(ClientCommand::QueryReviewReport {
            session_id: session.clone(),
            review_id: "review-legacy".into(),
            query_id: Some(query.clone()),
        })
        .await
        .unwrap();
    let again = loop {
        let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("report must answer")
            .expect("event stream");
        if let RuntimeEvent::ReviewReportLoaded {
            query_id, report, ..
        } = event
            && query_id.as_ref() == Some(&query)
        {
            break report;
        }
    };
    assert_eq!(again.report, report.report);
    assert_eq!(again.findings, report.findings);
}

/// `f-1` in two reviews is two different findings. Each read is scoped by the
/// durable review id, never by the bare finding id.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_same_finding_id_in_two_reviews_stays_scoped() {
    use leveler_storage::ReviewFinish;

    let (_tmp, _server, app, client, session) = harness(Vec::new()).await;
    let db = app.open_database().await.unwrap();
    let repo = ReviewRepository::new(&db);
    for (review_id, title, body) in [
        ("review-a", "review A finding", "报告 A：f-1"),
        ("review-b", "review B finding", "报告 B：f-1"),
    ] {
        let findings_json = format!(
            r#"[{{"id":"f-1","kind":"correctness","summary":"s","title":"{title}","severity":"p1","disposition":"adopted"}}]"#
        );
        repo.create(&legacy_review_row(review_id, &session))
            .await
            .unwrap();
        repo.finish(
            review_id,
            &ReviewFinish {
                status: "completed",
                object_json: Some(r#"{"workspace":"/repo","dirty":false,"files":[]}"#),
                findings_json: &findings_json,
                report: body,
                report_source: "submitted",
                final_message: "",
                evidence_revision: 0,
                report_revision: 1,
                report_evidence_revision: 0,
                error: None,
                stop_detail: None,
                usage_json: "{}",
                verdict_json: Some(r#"{"conclusion":"issues_found"}"#),
                activity_json: "[]",
                object_changed: false,
                modified_source: false,
                investigations_json: "[]",
                finished_at: leveler_core::now(),
            },
        )
        .await
        .unwrap();
    }

    let mut rx = client.subscribe();
    for (review_id, expected) in [
        ("review-a", "review A finding"),
        ("review-b", "review B finding"),
    ] {
        let query = CommandId::new(format!("query-{review_id}"));
        client
            .send(ClientCommand::QueryReviewReport {
                session_id: session.clone(),
                review_id: review_id.into(),
                query_id: Some(query.clone()),
            })
            .await
            .unwrap();
        let report = loop {
            let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .expect("report must answer")
                .expect("event stream");
            if let RuntimeEvent::ReviewReportLoaded {
                query_id, report, ..
            } = event
                && query_id.as_ref() == Some(&query)
            {
                break report;
            }
        };
        assert_eq!(report.summary.id, review_id);
        assert_eq!(report.findings.len(), 1);
        assert_eq!(report.findings[0].id, "f-1");
        assert_eq!(report.findings[0].title, expected);
    }
}

/// A bare `/review` with uncommitted work reviews the workspace: the object
/// the person is actually working on, resolved by the runtime from real Git
/// state instead of from a task boundary.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_auto_review_resolves_the_working_tree() {
    let (_tmp, server, app, client, session) = harness(vec![
        finding_response(),
        review_verdict_response(&["f-1"]),
        final_response("审查完成：发现一个越权读取问题。"),
    ])
    .await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: String::new(),
            scope: UiReviewScope::Auto,
            model: None,
        })
        .await
        .unwrap();

    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
    // The durable record names the object that was reviewed, never `auto`.
    assert_eq!(finished.scope, UiReviewScope::Workspace);
    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&finished.id)
        .await
        .unwrap()
        .expect("the review row is durable");
    let scope_json = stored.scope_json;
    assert!(scope_json.contains("workspace"), "{scope_json}");
    assert!(!scope_json.contains("auto"), "{scope_json}");
}

/// A bare `/review` with nothing to review asks the person which object they
/// meant. It is not a rejected command, it starts nothing, and it writes no
/// review row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_auto_review_with_nothing_to_review_asks_for_a_scope() {
    let (tmp, server, app, client, session) = harness(Vec::new()).await;
    // The runtime's own state directory lives inside the worktree; it is not
    // part of what a review may treat as a change.
    std::fs::write(tmp.path().join(".gitignore"), "state/\n").unwrap();
    git(tmp.path(), &["add", "-A"]);
    git(tmp.path(), &["commit", "-qm", "clean"]);
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "只看并发".into(),
            scope: UiReviewScope::Auto,
            model: None,
        })
        .await
        .expect("asking for a scope is not a command failure");

    let asked = loop {
        let event = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("the runtime must answer")
            .expect("event stream");
        if let RuntimeEvent::ReviewScopeRequired { focus, .. } = event {
            break focus;
        }
        assert!(
            !matches!(
                event,
                RuntimeEvent::ReviewStarted { .. } | RuntimeEvent::ReviewFinished { .. }
            ),
            "nothing may start before the person chooses: {event:?}"
        );
    };
    assert_eq!(asked, "只看并发");
    let db = app.open_database().await.unwrap();
    let rows = ReviewRepository::new(&db)
        .list_for_session(&session)
        .await
        .unwrap();
    assert!(rows.is_empty(), "{rows:?}");
    assert!(
        server.request_heads().await.is_empty(),
        "no model request may be made for a question"
    );
}

/// The reviewer is a real child on the session's execution stream: the same
/// `SubAgentUpdated` / `SubAgentActivity` events an ordinary `spawn_agent`
/// child emits, attributed to the review's own id, ending in a terminal that
/// says how the child actually stopped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reviewer_is_a_native_child_on_the_session_event_stream() {
    let (_tmp, _server, _app, client, session) = harness(vec![
        finding_response(),
        review_verdict_response(&["f-1"]),
        final_response("审查完成：发现一个越权读取问题。"),
    ])
    .await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();

    let mut started = None;
    let mut saw_activity = false;
    let mut terminal = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while terminal.is_none() {
        let event = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .expect("the review must settle")
            .expect("event stream");
        match event {
            RuntimeEvent::SubAgentUpdated {
                id,
                role,
                done: false,
                read_only,
                background,
                ..
            } if role == "reviewer" => {
                started = Some((id, read_only, background));
            }
            RuntimeEvent::SubAgentActivity { id, .. } => {
                if started
                    .as_ref()
                    .is_some_and(|(review_id, _, _)| review_id == &id)
                {
                    saw_activity = true;
                }
            }
            RuntimeEvent::SubAgentUpdated {
                id,
                role,
                done: true,
                ok,
                outcome,
                stop,
                ..
            } if role == "reviewer" => {
                terminal = Some((id, ok, outcome, stop));
            }
            _ => {}
        }
    }
    let (review_id, read_only, background) = started.expect("the reviewer announces itself");
    assert!(read_only, "the reviewer is physically read-only");
    assert_eq!(background, Some(true), "the review outlives the turn");
    assert!(saw_activity, "the reviewer's tools are observable");
    let (terminal_id, ok, outcome, stop) = terminal.expect("the reviewer terminates");
    assert_eq!(terminal_id, review_id, "one execution identity");
    assert!(ok, "a completed review with findings still completed");
    assert_eq!(
        outcome,
        Some(leveler_client_protocol::ChildOutcome::CompletedWithFindings)
    );
    assert_eq!(
        stop,
        Some(leveler_client_protocol::ChildStop::Completed),
        "a clean end is not a budget stop"
    );
}

/// The ordinary agent can answer "what is the review doing?" from a native
/// tool, while the review keeps running. This is the mid-run question the old
/// architecture could only answer with "no settlement notice yet".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_agent_reads_a_running_review_through_a_native_tool() {
    let slow_review = MockResponse::SilentThenJson {
        silent_ms: 2500,
        body: serde_json::json!({
            "choices": [{"message": {"role": "assistant", "content": "审查结束，没有发现问题"}, "finish_reason": "stop"}]
        })
        .to_string(),
    };
    let status_turn = sse(&[
        tool_call_frame("call-status", "review_status", serde_json::json!({})),
        finish_frame("tool_calls"),
    ]);
    let (_tmp, server, _app, client, session) = harness(vec![
        slow_review,
        status_turn,
        final_response("Reviewer 还在运行。"),
    ])
    .await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let review_id = loop {
        let event = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("the review must start")
            .expect("event stream");
        if let RuntimeEvent::ReviewStarted { review } = event {
            break review.id;
        }
    };
    // Wait until the reviewer's own request is held by the mock.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while server.request_count() == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the review must reach the provider first"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "什么进度了？".into(),
            attachments: Vec::new(),
        })
        .await
        .unwrap();

    // The parent turn issued `review_status`; its second request carries the
    // tool result the model actually read.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let bodies = loop {
        let bodies = server.request_bodies().await;
        if bodies.len() >= 3 {
            break bodies;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the parent turn must finish its tool round; got {} requests",
            bodies.len()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let after_tool = &bodies[2];
    assert!(
        after_tool.contains("### Running"),
        "the tool result must describe the running review: {after_tool}"
    );
    assert!(
        after_tool.contains(&review_id),
        "the tool result must name the real review id: {after_tool}"
    );
    assert!(
        after_tool.contains("workspace"),
        "the tool result must name the reviewed object: {after_tool}"
    );

    // The review still settles on its own schedule.
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
}

/// A review is a session-level child. The same `CancelChild` command that
/// stops an ordinary delegated child stops it by the id the UI shows — one
/// execution identity, one cancellation rule.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_review_is_cancellable_through_the_native_child_command() {
    let slow_review = MockResponse::SilentThenJson {
        silent_ms: 2500,
        body: serde_json::json!({
            "choices": [{"message": {"role": "assistant", "content": "审查结束"}, "finish_reason": "stop"}]
        })
        .to_string(),
    };
    let (_tmp, server, _app, client, session) = harness(vec![slow_review]).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let review_id = loop {
        let event = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("the review must start")
            .expect("event stream");
        if let RuntimeEvent::ReviewStarted { review } = event {
            break review.id;
        }
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while server.request_count() == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the reviewer must reach the provider"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    client
        .send(ClientCommand::CancelChild {
            session_id: session.clone(),
            child_id: review_id.clone(),
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.id, review_id);
    assert_eq!(finished.status, UiReviewStatus::Cancelled);
}

/// A bare `/review` asks which object without starting anything. The runtime
/// answers with the workspace's real Git facts: uncommitted changes first,
/// otherwise the commits the branch has over the upstream its own Git config
/// records. Nothing is fetched and no remote is assumed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_scope_facts_recommend_from_the_real_git_state() {
    let (tmp, _server, _app, client, session) = harness(Vec::new()).await;
    let mut rx = client.subscribe();

    client
        .send(ClientCommand::QueryReviewScopes {
            session_id: session.clone(),
            query_id: Some(CommandId::new("q-dirty")),
        })
        .await
        .unwrap();
    let dirty = loop {
        let event = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("the scope query must answer")
            .expect("event stream");
        if let RuntimeEvent::ReviewScopesLoaded { facts, .. } = event {
            break facts;
        }
    };
    assert!(dirty.git, "the fixture is a Git work tree");
    assert!(dirty.dirty, "the fixture has an uncommitted change");
    assert_eq!(
        dirty.recommended,
        Some(UiReviewScope::Workspace),
        "uncommitted changes are the object a bare /review should offer"
    );
    assert_eq!(dirty.upstream, None, "no upstream was configured yet");

    // Commit the change, give the branch a real upstream, then move ahead of
    // it. The recommendation must follow the branch facts now.
    git(tmp.path(), &["add", "."]);
    git(tmp.path(), &["commit", "-qm", "clean"]);
    let bare = tempfile::tempdir().unwrap();
    git(bare.path(), &["init", "--bare", "-q"]);
    git(
        tmp.path(),
        &[
            "remote",
            "add",
            "origin",
            bare.path().to_str().expect("utf-8 path"),
        ],
    );
    git(
        tmp.path(),
        &["push", "-q", "-u", "origin", "HEAD:refs/heads/main"],
    );
    std::fs::write(
        tmp.path().join("src/billing.rs"),
        "pub fn load(document_id: &str) { let _ = document_id; }\n// ahead\n",
    )
    .unwrap();
    git(tmp.path(), &["commit", "-qam", "ahead"]);

    client
        .send(ClientCommand::QueryReviewScopes {
            session_id: session.clone(),
            query_id: Some(CommandId::new("q-clean")),
        })
        .await
        .unwrap();
    let clean = loop {
        let event = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("the second scope query must answer")
            .expect("event stream");
        if let RuntimeEvent::ReviewScopesLoaded {
            query_id, facts, ..
        } = event
            && query_id.as_ref().is_some_and(|id| id.as_str() == "q-clean")
        {
            break facts;
        }
    };
    assert!(!clean.dirty, "the tree was committed");
    assert_eq!(clean.upstream.as_deref(), Some("origin/main"));
    assert_eq!(clean.ahead, 1);
    assert_eq!(
        clean.recommended,
        Some(UiReviewScope::Branch {
            base: "origin/main".into()
        }),
        "a clean branch ahead of its recorded upstream is the honest default"
    );
}

/// A structured conclusion that contradicts the durable formal findings is
/// refused at the tool boundary, does not become a report revision, and the
/// reviewer can correct it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_contradictory_no_issues_conclusion_is_refused_then_corrected() {
    let responses = vec![
        finding_response(),
        report_response_with(
            "报告声称没有问题，尽管已经记录了正式发现。",
            &["f-1"],
            "no_issues_found",
        ),
        report_response("正式报告：确认 f-1 越权读取问题。", &["f-1"]),
        final_response("审查完成。"),
    ];
    let (_tmp, server, app, client, session) = harness(responses).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取的授权边界".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);

    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&finished.id)
        .await
        .unwrap()
        .expect("review row");
    assert_eq!(stored.report, "正式报告：确认 f-1 越权读取问题。");
    assert_eq!(
        stored.report_revision, 1,
        "the refused report must not count as a revision"
    );
    let bodies: String = server
        .request_bodies()
        .await
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        bodies.contains("no_issues_found") && bodies.contains("contradicts"),
        "the refusal must reach the reviewer: {bodies}"
    );
}

/// `issues_found` with zero formal findings is also a mechanical
/// contradiction.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_issues_found_conclusion_without_formal_findings_is_refused() {
    let responses = vec![
        report_response_with("报告声称有问题，但没有正式 Finding。", &[], "issues_found"),
        report_response_with(
            "报告：本次没有正式 Finding，结论为无法判断。",
            &[],
            "inconclusive",
        ),
        final_response("审查完成。"),
    ];
    let (_tmp, server, app, client, session) = harness(responses).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&finished.id)
        .await
        .unwrap()
        .expect("review row");
    assert_eq!(
        stored.report,
        "报告：本次没有正式 Finding，结论为无法判断。"
    );
    assert_eq!(stored.report_revision, 1);
    let bodies: String = server
        .request_bodies()
        .await
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        bodies.contains("requires at least one formal finding"),
        "{bodies}"
    );
}

/// A live-worktree review reads a moving object. Mutating the workspace while
/// the reviewer is waiting on the provider must leave the run Completed while
/// the structured verdict records the multi-version evidence risk.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_workspace_change_during_review_marks_moving_evidence() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let slow_review = MockResponse::GatedSse {
        first: String::new(),
        tail: format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            text_frame("审查结束。"),
            finish_frame("stop")
        ),
        release: gate.clone(),
    };
    let (tmp, server, app, client, session) = harness(vec![slow_review]).await;
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查账单读取".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while server.request_count() == 0 {
        assert!(tokio::time::Instant::now() < deadline, "review must start");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut updated = std::fs::read_to_string(tmp.path().join("src/billing.rs")).unwrap();
    updated.push_str("// changed while the review was running\n");
    std::fs::write(tmp.path().join("src/billing.rs"), updated).unwrap();
    gate.notify_waiters();

    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
    assert!(finished.object_changed, "{finished:?}");
    assert_eq!(
        finished.report_source,
        leveler_client_protocol::UiReviewReportSource::None,
        "chat output is not a formal report"
    );

    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&finished.id)
        .await
        .unwrap()
        .expect("review row");
    let verdict = stored.verdict_json.expect("runtime verdict limitations");
    assert!(verdict.contains("活动工作区"), "{verdict}");
    assert!(verdict.contains("多个版本"), "{verdict}");
    assert!(
        !verdict.contains("结论对应的是捕获时的版本"),
        "fingerprint inequality cannot prove a single captured version: {verdict}"
    );
}

/// A Session review covers every recorded delivery in the target session, not
/// only the last one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_review_covers_all_recorded_deliveries() {
    let responses = vec![final_response("审查完成。")];
    let (_tmp, server, app, client, session) = harness(responses).await;
    let db = app.open_database().await.unwrap();
    for (text, files) in [
        ("DELIVERY-ONE", vec!["src/billing.rs"]),
        ("DELIVERY-TWO", vec!["src/extra.rs"]),
    ] {
        leveler_storage::EventRepository::new(&db)
            .append(
                &session,
                None,
                "delivery_committed",
                &serde_json::json!({
                    "payload": {"text": text, "modified_files": files}
                })
                .to_string(),
                leveler_core::now(),
            )
            .await
            .unwrap();
    }
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查整个会话的交付".into(),
            scope: UiReviewScope::Session { session_id: None },
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
    let bodies = server.request_bodies().await;
    let first = bodies
        .iter()
        .find(|body| body.contains("DELIVERY-ONE"))
        .cloned()
        .unwrap_or_default();
    assert!(first.contains("DELIVERY-TWO"), "{first}");
    assert!(first.contains("src/billing.rs"), "{first}");
    assert!(first.contains("src/extra.rs"), "{first}");
    assert!(
        first.contains("全部交付") || first.contains("全部交付声明"),
        "{first}"
    );
}

/// The reviewer's read-only seat is enforced at execution, not only in the
/// prompt: a shell write or git mutation is refused and the workspace stays
/// byte-for-byte unchanged, even under FullAccess.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reviewers_command_cannot_write_the_reviewed_workspace() {
    let responses = vec![
        sse(&[
            tool_call_frame(
                "call_write",
                "command",
                serde_json::json!({"command": "echo escaped > escaped.txt"}),
            ),
            tool_call_frame_at(
                "call_git_add",
                1,
                "command",
                serde_json::json!({"command": "git add src/billing.rs"}),
            ),
            finish_frame("tool_calls"),
        ]),
        final_response("审查完成：写入与 Git 修改被拒绝。"),
    ];
    let (tmp, server, app, client, session) = harness(responses).await;
    let before = std::fs::read_to_string(tmp.path().join("src/billing.rs")).unwrap();
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "验证只读约束".into(),
            scope: UiReviewScope::Workspace,
            model: None,
        })
        .await
        .unwrap();
    let finished = next_review_finished(&mut rx, &server).await;
    assert_eq!(finished.status, UiReviewStatus::Completed);
    assert!(!finished.modified_source, "{finished:?}");
    assert!(
        !tmp.path().join("escaped.txt").exists(),
        "a read-only review command must not create files"
    );
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("src/billing.rs")).unwrap(),
        before
    );
    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&finished.id)
        .await
        .unwrap()
        .expect("review row");
    let bodies: String = server
        .request_bodies()
        .await
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        stored.activity_json.contains("command"),
        "the blocked tool calls are recorded: {}",
        stored.activity_json
    );
    assert!(
        bodies.contains("error") || bodies.contains("is_error") || bodies.contains("read-only"),
        "the refusal must reach the reviewer: {bodies}"
    );
}
