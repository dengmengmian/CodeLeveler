//! MindSpace R4.1 model-native vision & OCR integration over the real runtime
//! and a scripted OpenAI-compatible multimodal provider.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_core::SessionId;
use leveler_execution::PermissionProfile;
use leveler_mindspace::{
    MindSpaceConfig, MindSpaceService, SpaceKind, VisualAnalysisStatus, init_space,
};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};
use serde_json::json;

fn install_config() {
    use std::sync::OnceLock;
    static HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = HOME.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            r#"
lang = "zh"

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
dream_min_pending = 1
idle_secs = 3600
recall_limit = 5
recall_max_bytes = 4096
"#,
        )
        .unwrap();
        unsafe {
            std::env::set_var("LEVELER_HOME", dir.path());
        }
        dir
    });
    let _ = dir;
}

fn visual_response(output: serde_json::Value) -> MockResponse {
    MockResponse::SilentThenJson {
        silent_ms: 0,
        body: json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_visual",
                        "type": "function",
                        "function": {
                            "name": "record_visual_analysis",
                            "arguments": output.to_string()
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": {
                "prompt_tokens": 120,
                "completion_tokens": 30,
                "total_tokens": 150,
                "prompt_tokens_details": {"cached_tokens": 10}
            }
        })
        .to_string(),
    }
}

fn ocr_output(text: &str) -> serde_json::Value {
    json!({
        "visible_text": text,
        "has_readable_text": true,
        "text_regions": [text],
        "visual_description": "",
        "elements": [],
        "interpretations": [],
        "unknowns": [],
        "unreadable_regions": []
    })
}

fn understand_output(description: &str) -> serde_json::Value {
    json!({
        "visible_text": "VISIBLE_LABEL",
        "has_readable_text": true,
        "text_regions": ["VISIBLE_LABEL"],
        "visual_description": description,
        "elements": [{"kind": "diagram_node", "label": "Node A", "detail": "connected to Node B"}],
        "interpretations": ["The diagram appears to describe a process"],
        "unknowns": ["small caption unreadable"],
        "unreadable_regions": [],
        "answer": null
    })
}

fn fixture_root() -> tempfile::TempDir {
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    tempfile::Builder::new()
        .prefix("mindspace-r41-visual-")
        .tempdir_in(&target_tmp)
        .unwrap()
}

struct Harness {
    root: tempfile::TempDir,
    space_id: String,
    ms_config: MindSpaceConfig,
    server: MockServer,
    client: Arc<InProcessRuntimeClient>,
    session: SessionId,
}

async fn harness(responses: Vec<MockResponse>) -> Harness {
    scoped_harness(responses, false).await
}

async fn scoped_harness(responses: Vec<MockResponse>, standalone: bool) -> Harness {
    install_config();
    let root = fixture_root();
    let workspace = root.path().to_path_buf();
    std::fs::create_dir_all(root.path().join("configs/providers")).unwrap();
    std::fs::create_dir_all(root.path().join("configs/models")).unwrap();
    let server = MockServer::start(responses).await;
    std::fs::write(
        root.path().join("configs/providers/mock.yaml"),
        format!(
            "id: mock\nprotocol: openai_chat\nbase_url: {}\n",
            server.base_url()
        ),
    )
    .unwrap();
    std::fs::write(
        root.path().join("configs/models/m.yaml"),
        r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: false }
limits: { context_window: 131072, reliable_context: 65536, max_output_tokens: 4096, max_tool_schema_bytes: 65536, max_parallel_tool_calls: 1 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
"#,
    )
    .unwrap();
    std::fs::write(
        root.path().join("configs/models/mr.yaml"),
        r#"
id: mr
provider: mock
model_id: mock-responses-vision
protocol: openai_responses
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: true }
limits: { context_window: 131072, reliable_context: 65536, max_output_tokens: 4096, max_tool_schema_bytes: 65536, max_parallel_tool_calls: 1 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
"#,
    )
    .unwrap();
    std::fs::write(
        root.path().join("configs/models/mv.yaml"),
        r#"
id: mv
provider: mock
model_id: mock-vision
protocol: openai_chat
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: true }
limits: { context_window: 131072, reliable_context: 65536, max_output_tokens: 4096, max_tool_schema_bytes: 65536, max_parallel_tool_calls: 1 }
pricing: { input_usd_per_mtok: 1.0, output_usd_per_mtok: 2.0 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
"#,
    )
    .unwrap();
    let ms_config = MindSpaceConfig::for_paths(
        root.path().join("mindspace/vault"),
        root.path().join("mindspace/state"),
    );
    let space = init_space(&ms_config, "R41 fixture", SpaceKind::Personal).unwrap();
    let workspace_key = format!(
        "codeleveler:{}",
        leveler_app::memory::workspace::workspace_dir_name(&workspace)
    );
    leveler_mindspace::StateStore::open_existing(&ms_config.state_db_path())
        .unwrap()
        .bind_workspace(&workspace_key, &space.space_id)
        .unwrap();
    let layout = Layout::from_parts(
        workspace.clone(),
        root.path().join("configs"),
        root.path().join("state"),
    );
    let app = Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let model = ModelRef::new("mock", "m");
    let session = if standalone {
        SessionId::new(leveler_client_protocol::mindspace::WORKSPACE_CHANNEL)
    } else {
        app.create_session(&model, "mindspace visual integration")
            .await
            .unwrap()
    };
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        PermissionProfile::Assisted,
        false,
    ));
    Harness {
        root,
        space_id: space.space_id,
        ms_config,
        server,
        client,
        session,
    }
}

impl Harness {
    fn service(&self) -> MindSpaceService {
        MindSpaceService::open_existing(&self.ms_config, Some(&self.space_id)).unwrap()
    }

    async fn wait_event<F>(
        &self,
        rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
        mut matches: F,
    ) -> RuntimeEvent
    where
        F: FnMut(&RuntimeEvent) -> bool,
    {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, rx.recv()).await {
                Ok(Ok(event)) => {
                    if matches(&event) {
                        return event;
                    }
                }
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(error)) => panic!("event stream failed: {error}"),
                Err(_) => panic!("timed out waiting for MindSpace event"),
            }
        }
    }

    async fn import(&self, path: &std::path::Path) -> (String, String) {
        let mut rx = self.client.subscribe_session(&self.session);
        let query = leveler_core::CommandId::new("r41-import".to_owned());
        self.client
            .send(ClientCommand::ImportMindSpaceAsset {
                session_id: self.session.clone(),
                query_id: Some(query.clone()),
                space_id: None,
                path: path.to_string_lossy().into_owned(),
                reference_only: false,
            })
            .await
            .unwrap();
        let event = self
            .wait_event(&mut rx, |event| {
                matches!(event, RuntimeEvent::MindSpaceActionFinished { query_id, .. } if query_id.as_ref() == Some(&query))
            })
            .await;
        let RuntimeEvent::MindSpaceActionFinished { result, .. } = event else {
            unreachable!()
        };
        assert!(result.ok, "import failed: {result:?}");
        (result.asset_id.unwrap(), result.content_hash.unwrap())
    }

    async fn request(
        &self,
        command: ClientCommand,
        query: &str,
    ) -> leveler_client_protocol::UiMindSpaceActionResult {
        let mut rx = self.client.subscribe_session(&self.session);
        let query_id = leveler_core::CommandId::new(query.to_owned());
        let command = with_query(command, query_id.clone());
        self.client.send(command).await.unwrap();
        let event = self
            .wait_event(&mut rx, |event| {
                matches!(event, RuntimeEvent::MindSpaceActionFinished { query_id: Some(id), .. } if *id == query_id)
            })
            .await;
        let RuntimeEvent::MindSpaceActionFinished { result, .. } = event else {
            unreachable!()
        };
        *result
    }

    async fn wait_completed_update(
        &self,
        rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
        task_id: &str,
    ) -> leveler_client_protocol::UiMindSpaceVisualAnalysis {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, rx.recv()).await {
                Ok(Ok(RuntimeEvent::MindSpaceVisualAnalysisUpdated {
                    analysis: Some(analysis),
                    ..
                })) if analysis.task_id == task_id && analysis.status == "completed" => {
                    return *analysis;
                }
                Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                    continue;
                }
                Ok(Err(error)) => panic!("event stream failed: {error}"),
                Err(_) => panic!("timed out waiting for completed visual analysis update"),
            }
        }
    }
}

fn with_query(command: ClientCommand, query_id: leveler_core::CommandId) -> ClientCommand {
    match command {
        ClientCommand::RequestMindSpaceVisualAnalysis {
            session_id,
            space_id,
            asset_id,
            expected_content_hash,
            kind,
            pages,
            page_range,
            all_pages,
            model,
            question,
            consent,
            reanalyze,
            allow_unknown_remote_retry,
            operation_id,
            ..
        } => ClientCommand::RequestMindSpaceVisualAnalysis {
            session_id,
            query_id: Some(query_id),
            space_id,
            asset_id,
            expected_content_hash,
            kind,
            pages,
            page_range,
            all_pages,
            model,
            question,
            consent,
            reanalyze,
            allow_unknown_remote_retry,
            operation_id,
        },
        ClientCommand::ConsentMindSpaceVisualAnalysis {
            session_id,
            space_id,
            asset_id,
            task_id,
            expected_content_hash,
            ..
        } => ClientCommand::ConsentMindSpaceVisualAnalysis {
            session_id,
            query_id: Some(query_id),
            space_id,
            asset_id,
            task_id,
            expected_content_hash,
        },
        ClientCommand::CancelMindSpaceVisualAnalysis {
            session_id,
            space_id,
            asset_id,
            task_id,
            ..
        } => ClientCommand::CancelMindSpaceVisualAnalysis {
            session_id,
            query_id: Some(query_id),
            space_id,
            asset_id,
            task_id,
        },
        ClientCommand::ReadMindSpaceAsset {
            session_id,
            space_id,
            asset_id,
            max_original_bytes,
            max_chunks,
            ..
        } => ClientCommand::ReadMindSpaceAsset {
            session_id,
            query_id: Some(query_id),
            space_id,
            asset_id,
            max_original_bytes,
            max_chunks,
        },
        other => panic!("unexpected command in test helper: {other:?}"),
    }
}

fn diagram_png() -> PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../capabilities/leveler-mindspace/tests/fixtures/r4/diagram.png")
}

fn manual_pdf() -> PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../capabilities/leveler-mindspace/tests/fixtures/r4/manual-zh.pdf")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn visual_requires_consent_then_sends_real_image_and_indexes_result() {
    let harness = harness(vec![
        visual_response(ocr_output("R41_MOCK_OCR_ALPHA")),
        visual_response(ocr_output("R41_MOCK_OCR_BETA")),
    ])
    .await;
    let (asset_id, hash) = harness.import(&diagram_png()).await;

    // 1. Explicit vision check: a configured non-vision model is refused with
    // a stable code and no provider request.
    let unsupported = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: hash.clone(),
                kind: "ocr".to_owned(),
                pages: None,
                page_range: None,
                all_pages: false,
                model: Some("mock/m".to_owned()),
                question: None,
                consent: false,
                reanalyze: false,
                allow_unknown_remote_retry: false,
                operation_id: None,
            },
            "r41-unsupported",
        )
        .await;
    assert!(!unsupported.ok);
    assert_eq!(
        unsupported.error_code.as_deref(),
        Some("MODEL_VISION_UNSUPPORTED")
    );
    assert_eq!(harness.server.request_count(), 0);

    // 2. Request without consent creates waiting rows only.
    let pending = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: hash.clone(),
                kind: "ocr".to_owned(),
                pages: None,
                page_range: None,
                all_pages: false,
                model: Some("mock/mv".to_owned()),
                question: None,
                consent: false,
                reanalyze: false,
                allow_unknown_remote_retry: false,
                operation_id: Some("r41-consent-run".to_owned()),
            },
            "r41-waiting",
        )
        .await;
    assert!(pending.ok, "pending: {pending:?}");
    assert_eq!(pending.status, "consent_required");
    assert!(pending.consent_required);
    let task_id = pending.visual_task_id.clone().expect("task id");
    let consent = pending.visual_consent.clone().expect("consent summary");
    assert_eq!(consent.provider, "mock");
    assert_eq!(consent.model, "mv");
    assert_eq!(consent.page_count, 1);
    assert!(consent.estimated_upload_bytes > 0);
    assert!(consent.action_description.contains("mock"));
    assert!(consent.cost_estimate_note.contains("估算"));
    assert!(consent.estimated_cost_usd_micros.is_some());
    assert_eq!(harness.server.request_count(), 0);
    let waiting_rows = harness.service().visual_analyses(&asset_id).unwrap();
    assert_eq!(waiting_rows.len(), 1);
    assert_eq!(
        waiting_rows[0].status,
        VisualAnalysisStatus::WaitingForConsent
    );

    // 3. Asset detail projects waiting state and configured vision models.
    let mut rx = harness.client.subscribe();
    let read_query = leveler_core::CommandId::new("r41-read-before".to_owned());
    harness
        .client
        .send(ClientCommand::ReadMindSpaceAsset {
            session_id: harness.session.clone(),
            query_id: Some(read_query.clone()),
            space_id: None,
            asset_id: asset_id.clone(),
            max_original_bytes: Some(0),
            max_chunks: Some(20),
        })
        .await
        .unwrap();
    let detail_event = harness
        .wait_event(&mut rx, |event| {
            matches!(event, RuntimeEvent::MindSpaceAssetLoaded { query_id, .. } if query_id.as_ref() == Some(&read_query))
        })
        .await;
    let RuntimeEvent::MindSpaceAssetLoaded { asset, error, .. } = detail_event else {
        unreachable!()
    };
    assert!(error.is_none());
    let detail = asset.expect("asset detail");
    assert_eq!(detail.visual_analyses.len(), 1);
    assert_eq!(detail.visual_analyses[0].status, "waiting_for_consent");
    assert!(
        detail
            .vision_models
            .iter()
            .any(|model| model.model_ref == "mock/mv")
    );
    assert!(
        !detail
            .vision_models
            .iter()
            .any(|model| model.model_ref == "mock/m")
    );
    assert_eq!(detail.default_vision_model.as_deref(), Some("mock/mv"));

    // 4. Explicit consent starts the worker and the provider receives a real
    // image content part, not a local path or a text-only prompt.
    let _ = harness.client.subscribe();
    let mut rx = harness.client.subscribe();
    let consent_query = leveler_core::CommandId::new("r41-consent".to_owned());
    harness
        .client
        .send(ClientCommand::ConsentMindSpaceVisualAnalysis {
            session_id: harness.session.clone(),
            query_id: Some(consent_query.clone()),
            space_id: None,
            asset_id: asset_id.clone(),
            task_id: task_id.clone(),
            expected_content_hash: hash.clone(),
        })
        .await
        .unwrap();
    let consent_event = harness
        .wait_event(&mut rx, |event| {
            matches!(event, RuntimeEvent::MindSpaceActionFinished { query_id, .. } if query_id.as_ref() == Some(&consent_query))
        })
        .await;
    let RuntimeEvent::MindSpaceActionFinished { result, .. } = consent_event else {
        unreachable!()
    };
    assert!(result.ok, "consent failed: {result:?}");
    let completed = harness.wait_completed_update(&mut rx, &task_id).await;
    assert_eq!(completed.status, "completed");
    assert_eq!(
        completed.result.as_ref().unwrap().visible_text,
        "R41_MOCK_OCR_ALPHA"
    );
    assert_eq!(completed.usage.requests, 1);
    assert_eq!(completed.usage.input_tokens, 120);
    assert_eq!(completed.usage.output_tokens, 30);
    assert_eq!(completed.usage.cached_input_tokens, 10);
    assert_eq!(completed.usage.total_tokens, 150);
    assert_eq!(completed.usage.estimated_cost_usd_micros, Some(180));
    assert!(completed.model_derived);
    assert!(!completed.source_ids.is_empty());
    assert_eq!(harness.server.request_count(), 1);
    let bodies = harness.server.request_bodies().await;
    let body = &bodies[0];
    assert!(
        body.contains("image_url"),
        "request body lacks image_url: {body}"
    );
    assert!(
        body.contains("data:image/png;base64,"),
        "request body lacks PNG data URI"
    );
    assert!(!body.contains(&harness.root.path().to_string_lossy().to_string()));
    assert!(body.contains("record_visual_analysis"));
    let value: serde_json::Value = serde_json::from_str(body).unwrap();
    assert!(value.to_string().contains("image/png"));

    // 5. Result is searchable as model-derived OCR text with source lineage.
    let service = harness.service();
    let hits = service.search_assets("R41_MOCK_OCR_ALPHA", 10, 0).unwrap();
    assert_eq!(hits.results.len(), 1);
    assert_eq!(hits.results[0].origin.as_deref(), Some("ocr"));
    assert!(hits.results[0].source_id.is_some());
    let row = service.visual_analyses(&asset_id).unwrap().pop().unwrap();
    assert_eq!(row.status, VisualAnalysisStatus::Completed);
    let stored_chunks = service
        .state()
        .list_asset_chunks(&service.space().space_id, &asset_id)
        .unwrap();
    let ocr_chunk = stored_chunks
        .iter()
        .find(|chunk| chunk.origin.as_str() == "ocr")
        .expect("ocr chunk");
    assert_eq!(ocr_chunk.locator["analysis_id"], row.analysis_id);
    assert_eq!(ocr_chunk.locator["model_derived"], true);

    // 6. Identical request dedups onto the completed row; no second provider
    // call is made.
    let duplicate = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: hash.clone(),
                kind: "ocr".to_owned(),
                pages: None,
                page_range: None,
                all_pages: false,
                model: Some("mock/mv".to_owned()),
                question: None,
                consent: true,
                reanalyze: false,
                allow_unknown_remote_retry: false,
                operation_id: None,
            },
            "r41-dedup",
        )
        .await;
    assert!(duplicate.ok, "dup: {duplicate:?}");
    assert_eq!(duplicate.status, "unchanged");
    assert_eq!(harness.server.request_count(), 1);

    // 7. Explicit reanalysis creates a new run; old derived chunks are
    // replaced and the prior row becomes superseded.
    let mut rx = harness.client.subscribe();
    let reanalyze = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: hash.clone(),
                kind: "ocr".to_owned(),
                pages: None,
                page_range: None,
                all_pages: false,
                model: Some("mock/mv".to_owned()),
                question: None,
                consent: true,
                reanalyze: true,
                allow_unknown_remote_retry: false,
                operation_id: None,
            },
            "r41-reanalyze",
        )
        .await;
    assert!(reanalyze.ok, "reanalyze: {reanalyze:?}");
    let reanalyze_task = reanalyze.visual_task_id.clone().expect("reanalyze task id");
    let completed2 = harness
        .wait_completed_update(&mut rx, &reanalyze_task)
        .await;
    assert_eq!(completed2.run_index, 2);
    assert_eq!(
        completed2.result.as_ref().unwrap().visible_text,
        "R41_MOCK_OCR_BETA"
    );
    assert_eq!(harness.server.request_count(), 2);
    let rows = harness.service().visual_analyses(&asset_id).unwrap();
    assert_eq!(
        rows.iter()
            .filter(|row| row.status == VisualAnalysisStatus::Superseded)
            .count(),
        1
    );
    assert!(
        harness
            .service()
            .search_assets("R41_MOCK_OCR_ALPHA", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );
    assert_eq!(
        harness
            .service()
            .search_assets("R41_MOCK_OCR_BETA", 10, 0)
            .unwrap()
            .results
            .len(),
        1
    );

    // 8. Understanding creates a waiting row that can be cancelled without a
    // provider call; cancelling retains completed pages and removes nothing.
    let waiting_understand = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: hash.clone(),
                kind: "understand".to_owned(),
                pages: None,
                page_range: None,
                all_pages: false,
                model: Some("mock/mv".to_owned()),
                question: Some("这个图说明了什么？".to_owned()),
                consent: false,
                reanalyze: false,
                allow_unknown_remote_retry: false,
                operation_id: None,
            },
            "r41-understand-wait",
        )
        .await;
    assert!(waiting_understand.ok);
    let task2 = waiting_understand.visual_task_id.clone().unwrap();
    let cancelled = harness
        .request(
            ClientCommand::CancelMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                task_id: Some(task2.clone()),
            },
            "r41-cancel",
        )
        .await;
    assert!(cancelled.ok, "cancel: {cancelled:?}");
    assert_eq!(harness.server.request_count(), 2);
    let understand_row = harness
        .service()
        .visual_analyses(&asset_id)
        .unwrap()
        .into_iter()
        .find(|row| row.task_id == task2)
        .unwrap();
    assert_eq!(understand_row.status, VisualAnalysisStatus::Cancelled);

    // 9. Unknown remote outcome needs explicit duplicate-charge confirmation.
    let mut mutated = understand_row.clone();
    mutated.status = VisualAnalysisStatus::UnknownRemoteResult;
    mutated.remote_result_unknown = true;
    mutated.error_code = Some("VISUAL_REMOTE_RESULT_UNKNOWN".to_owned());
    harness.service().update_visual_analysis(&mutated).unwrap();
    let refused = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: hash.clone(),
                kind: "understand".to_owned(),
                pages: None,
                page_range: None,
                all_pages: false,
                model: Some("mock/mv".to_owned()),
                question: Some("这个图说明了什么？".to_owned()),
                consent: true,
                reanalyze: false,
                allow_unknown_remote_retry: false,
                operation_id: Some("r41-confirm-run".to_owned()),
            },
            "r41-unknown-refused",
        )
        .await;
    assert!(!refused.ok);
    assert_eq!(
        refused.error_code.as_deref(),
        Some("VISUAL_UNKNOWN_REMOTE_RESULT_REQUIRES_CONFIRMATION")
    );
    assert_eq!(harness.server.request_count(), 2);

    harness.server.clear().await;
    harness
        .server
        .push(visual_response(understand_output(
            "A flow diagram with two nodes.",
        )))
        .await;
    let mut rx = harness.client.subscribe();
    let confirmed = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: hash.clone(),
                kind: "understand".to_owned(),
                pages: None,
                page_range: None,
                all_pages: false,
                model: Some("mock/mv".to_owned()),
                question: Some("这个图说明了什么？".to_owned()),
                consent: true,
                reanalyze: false,
                allow_unknown_remote_retry: true,
                operation_id: Some("r41-confirm-run".to_owned()),
            },
            "r41-unknown-allowed",
        )
        .await;
    assert!(confirmed.ok, "confirmed: {confirmed:?}");
    let task3 = confirmed.visual_task_id.clone().unwrap();
    let completed3 = harness.wait_completed_update(&mut rx, &task3).await;
    assert_eq!(completed3.kind, "understand");
    let result = completed3.result.as_ref().unwrap();
    assert_eq!(result.visual_description, "A flow diagram with two nodes.");
    assert_eq!(result.elements.len(), 1);
    assert_eq!(result.interpretations.len(), 1);
    assert_eq!(result.unknowns.len(), 1);
    assert_eq!(harness.server.request_count(), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pdf_text_pages_skip_ocr_but_render_for_understanding() {
    let harness = harness(vec![visual_response(understand_output("Page two layout."))]).await;
    let (asset_id, hash) = harness.import(&manual_pdf()).await;

    // Text-layer pages are not sent to a vision model for OCR.
    let skipped = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: hash.clone(),
                kind: "ocr".to_owned(),
                pages: Some(vec![1, 2]),
                page_range: None,
                all_pages: false,
                model: Some("mock/mv".to_owned()),
                question: None,
                consent: true,
                reanalyze: false,
                allow_unknown_remote_retry: false,
                operation_id: None,
            },
            "r41-pdf-skip-ocr",
        )
        .await;
    assert!(skipped.ok, "skipped: {skipped:?}");
    assert_eq!(skipped.status, "skipped_text_layer");
    assert_eq!(skipped.skipped_text_pages, vec![1, 2]);
    assert_eq!(harness.server.request_count(), 0);
    assert!(
        harness
            .service()
            .visual_analyses(&asset_id)
            .unwrap()
            .is_empty()
    );

    // Explicit understanding of page 2 renders the real PDF page to PNG and
    // binds the result to host page identity and a page-grounded source chunk.
    let mut rx = harness.client.subscribe();
    let understood = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: hash.clone(),
                kind: "understand".to_owned(),
                pages: Some(vec![2]),
                page_range: None,
                all_pages: false,
                model: Some("mock/mv".to_owned()),
                question: None,
                consent: true,
                reanalyze: false,
                allow_unknown_remote_retry: false,
                operation_id: None,
            },
            "r41-pdf-understand",
        )
        .await;
    assert!(understood.ok, "understand: {understood:?}");
    let task = understood.visual_task_id.clone().unwrap();
    let completed = harness.wait_completed_update(&mut rx, &task).await;
    assert_eq!(completed.page_number, Some(2));
    assert_eq!(completed.page_identity, "page:2");
    assert_eq!(completed.kind, "understand");
    let body = harness.server.request_bodies().await.remove(0);
    let value: serde_json::Value = serde_json::from_str(&body).unwrap();
    let serialized = value.to_string();
    assert!(serialized.contains("data:image/png;base64,"));
    assert!(!body.contains(&harness.root.path().to_string_lossy().to_string()));
    let service = harness.service();
    let chunks = service
        .state()
        .list_asset_chunks(&service.space().space_id, &asset_id)
        .unwrap();
    let visual_chunk = chunks
        .iter()
        .find(|chunk| chunk.origin.as_str() == "model_description")
        .expect("model description chunk");
    assert_eq!(visual_chunk.page_number, Some(2));
    assert_eq!(visual_chunk.locator["page"], 2);
    assert_eq!(visual_chunk.locator["model_derived"], true);
    let hits = service.search_assets("Page two layout", 10, 0).unwrap();
    assert!(hits.results.iter().any(|hit| {
        hit.page_number == Some(2) && hit.origin.as_deref() == Some("model_description")
    }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn visual_request_validation_and_budgets_are_explicit() {
    let harness = harness(vec![]).await;
    let (asset_id, hash) = harness.import(&manual_pdf()).await;

    // >20 explicit pages is refused before any provider call.
    let too_many = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: hash.clone(),
                kind: "understand".to_owned(),
                pages: None,
                page_range: Some(leveler_client_protocol::UiMindSpacePageRange {
                    start: 1,
                    end: 30,
                }),
                all_pages: false,
                model: Some("mock/mv".to_owned()),
                question: None,
                consent: true,
                reanalyze: false,
                allow_unknown_remote_retry: false,
                operation_id: None,
            },
            "r41-too-many-pages",
        )
        .await;
    assert!(!too_many.ok);
    assert_eq!(
        too_many.error_code.as_deref(),
        Some("VISUAL_BUDGET_EXCEEDED")
    );

    // Stale hash is rejected explicitly.
    let stale = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: "0".repeat(64),
                kind: "understand".to_owned(),
                pages: Some(vec![1]),
                page_range: None,
                all_pages: false,
                model: Some("mock/mv".to_owned()),
                question: None,
                consent: true,
                reanalyze: false,
                allow_unknown_remote_retry: false,
                operation_id: None,
            },
            "r41-stale",
        )
        .await;
    assert!(!stale.ok);
    assert_eq!(stale.error_code.as_deref(), Some("VISUAL_ASSET_STALE"));

    // OCR rejects a question (only understanding accepts one).
    let ocr_question = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: hash.clone(),
                kind: "ocr".to_owned(),
                pages: Some(vec![1]),
                page_range: None,
                all_pages: false,
                model: Some("mock/mv".to_owned()),
                question: Some("what is this?".to_owned()),
                consent: true,
                reanalyze: false,
                allow_unknown_remote_retry: false,
                operation_id: None,
            },
            "r41-ocr-question",
        )
        .await;
    assert!(!ocr_question.ok);
    assert_eq!(
        ocr_question.error_code.as_deref(),
        Some("VISUAL_INVALID_REQUEST")
    );
    assert_eq!(harness.server.request_count(), 0);
    assert!(
        harness
            .service()
            .visual_analyses(&asset_id)
            .unwrap()
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn visual_schema_retry_provider_failure_and_recovery_are_explicit() {
    let invalid = MockResponse::SilentThenJson {
        silent_ms: 0,
        body: json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_invalid",
                        "type": "function",
                        "function": {
                            "name": "record_visual_analysis",
                            "arguments": serde_json::json!({"visible_text": "x", "has_readable_text": true, "asset_id": "ast_forged"}).to_string()
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": {"prompt_tokens": 100, "completion_tokens": 10, "total_tokens": 110}
        })
        .to_string(),
    };
    let harness = harness(vec![
        invalid.clone(),
        visual_response(ocr_output("R41_RETRY_OK")),
        invalid.clone(),
        invalid,
    ])
    .await;
    let (asset_id, hash) = harness.import(&diagram_png()).await;

    // First output fails schema validation; one bounded retry succeeds and the
    // usage of both calls is recorded.
    let mut rx = harness.client.subscribe();
    let first = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: hash.clone(),
                kind: "ocr".to_owned(),
                pages: None,
                page_range: None,
                all_pages: false,
                model: Some("mock/mv".to_owned()),
                question: None,
                consent: true,
                reanalyze: false,
                allow_unknown_remote_retry: false,
                operation_id: Some("r41-schema-retry".to_owned()),
            },
            "r41-schema-retry",
        )
        .await;
    assert!(first.ok);
    let task_id = first.visual_task_id.clone().unwrap();
    let completed = harness.wait_completed_update(&mut rx, &task_id).await;
    assert_eq!(completed.status, "completed");
    assert_eq!(completed.usage.requests, 2);
    assert_eq!(completed.usage.input_tokens, 220);
    assert_eq!(
        completed.result.as_ref().unwrap().visible_text,
        "R41_RETRY_OK"
    );
    assert_eq!(harness.server.request_count(), 2);

    // Two invalid outputs settle as an explicit schema failure (no fake text).
    let mut rx = harness.client.subscribe();
    let second = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: hash.clone(),
                kind: "ocr".to_owned(),
                pages: None,
                page_range: None,
                all_pages: false,
                model: Some("mock/mv".to_owned()),
                question: None,
                consent: true,
                reanalyze: true,
                allow_unknown_remote_retry: false,
                operation_id: Some("r41-schema-fail".to_owned()),
            },
            "r41-schema-fail",
        )
        .await;
    assert!(second.ok);
    let task_id = second.visual_task_id.clone().unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let failed = loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::MindSpaceVisualAnalysisUpdated {
                analysis: Some(analysis),
                ..
            })) if analysis.task_id == task_id && analysis.status == "failed" => break *analysis,
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            _ => panic!("timed out waiting for schema failure"),
        }
    };
    assert_eq!(
        failed.error_code.as_deref(),
        Some("VISUAL_OUTPUT_SCHEMA_INVALID")
    );
    assert!(failed.result.is_none());
    assert!(!failed.model_derived);
    assert_eq!(failed.usage.requests, 2);
    assert_eq!(harness.server.request_count(), 4);

    // A definitive provider HTTP rejection is failed, not unknown.
    harness.server.clear().await;
    harness
        .server
        .push(MockResponse::Status {
            code: 500,
            body: r#"{"error":{"message":"upstream failure","type":"server_error"}}"#.to_owned(),
        })
        .await;
    let mut rx = harness.client.subscribe();
    let rejected = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: hash.clone(),
                kind: "ocr".to_owned(),
                pages: None,
                page_range: None,
                all_pages: false,
                model: Some("mock/mv".to_owned()),
                question: None,
                consent: true,
                reanalyze: true,
                allow_unknown_remote_retry: false,
                operation_id: Some("r41-provider-reject".to_owned()),
            },
            "r41-provider-reject",
        )
        .await;
    assert!(rejected.ok);
    let task_id = rejected.visual_task_id.clone().unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let provider_failed = loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::MindSpaceVisualAnalysisUpdated {
                analysis: Some(analysis),
                ..
            })) if analysis.task_id == task_id && analysis.status == "failed" => break *analysis,
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            _ => panic!("timed out waiting for provider rejection"),
        }
    };
    assert_eq!(
        provider_failed.error_code.as_deref(),
        Some("VISUAL_PROVIDER_REJECTED")
    );
    assert!(!provider_failed.remote_result_unknown);
    assert_eq!(harness.server.request_count(), 5);

    // Crash recovery: a dispatched Running row becomes unknown_remote_result
    // and is never counted as success; an undispatched Running row becomes
    // interrupted and resumes as pending only with consent.
    let service = harness.service();
    let mut dispatched = service.visual_analyses(&asset_id).unwrap().pop().unwrap();
    dispatched.status = VisualAnalysisStatus::Running;
    dispatched.request_dispatched = true;
    dispatched.consent_scope = Some("asset:crash".to_owned());
    service.update_visual_analysis(&dispatched).unwrap();
    let report = leveler_app::mindspace_visual::recover_explicit(
        harness.ms_config.clone(),
        Some(harness.space_id.clone()),
    )
    .unwrap();
    assert!(report.0.unknown_remote.contains(&dispatched.analysis_id));
    let recovered = service
        .visual_analysis(&dispatched.analysis_id)
        .unwrap()
        .unwrap();
    assert_eq!(recovered.status, VisualAnalysisStatus::UnknownRemoteResult);
    assert!(recovered.remote_result_unknown);
    assert!(recovered.error_code.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vision_fail_closed_on_transport_format_rejection_and_missing_consent() {
    let harness = harness(vec![
        MockResponse::Status {
            code: 400,
            body: r#"{"error":{"message":"image input is not supported by this model","type":"invalid_request_error"}}"#.to_owned(),
        },
        MockResponse::SilentThenJson {
            silent_ms: 0,
            body: "{}".to_owned(),
        },
    ])
    .await;
    let (asset_id, hash) = harness.import(&diagram_png()).await;

    // 1. Model catalog declares vision, but its configured transport protocol
    // cannot carry image parts: refuse before creating a job or calling out.
    let transport = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: hash.clone(),
                kind: "ocr".to_owned(),
                pages: None,
                page_range: None,
                all_pages: false,
                model: Some("mock/mr".to_owned()),
                question: None,
                consent: true,
                reanalyze: false,
                allow_unknown_remote_retry: false,
                operation_id: Some("r41-transport-unavailable".to_owned()),
            },
            "r41-transport-unavailable",
        )
        .await;
    assert!(!transport.ok, "transport: {transport:?}");
    assert_eq!(
        transport.error_code.as_deref(),
        Some("MODEL_VISION_TRANSPORT_UNAVAILABLE")
    );
    assert_eq!(harness.server.request_count(), 0, "must fail before upload");
    assert!(
        harness
            .service()
            .visual_analyses(&asset_id)
            .unwrap()
            .is_empty()
    );

    // 2. Unknown model reference fails closed without provider traffic.
    let missing_model = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: hash.clone(),
                kind: "ocr".to_owned(),
                pages: None,
                page_range: None,
                all_pages: false,
                model: Some("mock/not-configured".to_owned()),
                question: None,
                consent: true,
                reanalyze: false,
                allow_unknown_remote_retry: false,
                operation_id: Some("r41-missing-model".to_owned()),
            },
            "r41-missing-model",
        )
        .await;
    assert!(!missing_model.ok);
    assert_eq!(
        missing_model.error_code.as_deref(),
        Some("MODEL_NOT_CONFIGURED")
    );
    assert_eq!(harness.server.request_count(), 0);

    // 3. Unauthorized request creates only a waiting row; no bytes leave.
    let waiting = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: hash.clone(),
                kind: "ocr".to_owned(),
                pages: None,
                page_range: None,
                all_pages: false,
                model: Some("mock/mv".to_owned()),
                question: None,
                consent: false,
                reanalyze: false,
                allow_unknown_remote_retry: false,
                operation_id: Some("r41-no-consent".to_owned()),
            },
            "r41-no-consent",
        )
        .await;
    assert!(waiting.ok);
    assert!(waiting.consent_required);
    assert_eq!(waiting.status, "consent_required");
    assert_eq!(harness.server.request_count(), 0);
    assert!(
        harness
            .service()
            .search_assets("R41", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );

    // 4. Provider explicitly rejects image content: terminal explicit failure,
    // no fallback text request and no derived evidence.
    let mut rx = harness.client.subscribe();
    let rejected = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: hash.clone(),
                kind: "ocr".to_owned(),
                pages: None,
                page_range: None,
                all_pages: false,
                model: Some("mock/mv".to_owned()),
                question: None,
                consent: true,
                reanalyze: true,
                allow_unknown_remote_retry: false,
                operation_id: Some("r41-image-rejected".to_owned()),
            },
            "r41-image-rejected",
        )
        .await;
    assert!(rejected.ok, "rejected: {rejected:?}");
    let task_id = rejected.visual_task_id.clone().unwrap();
    let failed = loop {
        let left = (tokio::time::Instant::now() + Duration::from_secs(30))
            .saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::MindSpaceVisualAnalysisUpdated {
                analysis: Some(analysis),
                ..
            })) if analysis.task_id == task_id
                && matches!(analysis.status.as_str(), "failed" | "unknown_remote_result") =>
            {
                break *analysis;
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            _ => panic!("timed out waiting for image rejection"),
        }
    };
    assert_eq!(failed.status, "failed");
    assert_eq!(
        failed.error_code.as_deref(),
        Some("VISUAL_PROVIDER_REJECTED")
    );
    assert!(!failed.model_derived);
    assert!(failed.result.is_none());
    assert_eq!(harness.server.request_count(), 1);
    assert!(
        harness
            .service()
            .search_assets("R41", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );

    // 5. Incompatible provider response shape (200 with no choices/tool call)
    // cannot be accepted as OCR and does not yield derived chunks.
    harness.server.clear().await;
    harness
        .server
        .push(MockResponse::SilentThenJson {
            silent_ms: 0,
            body: "{}".to_owned(),
        })
        .await;
    let mut rx = harness.client.subscribe();
    let incompatible = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: hash.clone(),
                kind: "ocr".to_owned(),
                pages: None,
                page_range: None,
                all_pages: false,
                model: Some("mock/mv".to_owned()),
                question: None,
                consent: true,
                reanalyze: true,
                allow_unknown_remote_retry: false,
                operation_id: Some("r41-incompatible-response".to_owned()),
            },
            "r41-incompatible-response",
        )
        .await;
    assert!(incompatible.ok, "incompatible: {incompatible:?}");
    let task_id = incompatible.visual_task_id.clone().unwrap();
    let failed = loop {
        let left = (tokio::time::Instant::now() + Duration::from_secs(30))
            .saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::MindSpaceVisualAnalysisUpdated {
                analysis: Some(analysis),
                ..
            })) if analysis.task_id == task_id
                && matches!(analysis.status.as_str(), "failed" | "unknown_remote_result") =>
            {
                break *analysis;
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            _ => panic!("timed out waiting for incompatible response failure"),
        }
    };
    assert_ne!(failed.status, "completed");
    assert!(failed.error_code.is_some());
    assert!(!failed.model_derived);
    assert!(failed.result.is_none());
    assert!(
        harness
            .service()
            .visual_analyses(&asset_id)
            .unwrap()
            .iter()
            .all(|row| row.status != VisualAnalysisStatus::Completed)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn visual_requires_authorized_external_asset_and_active_asset() {
    let harness = harness(vec![]).await;
    let source = harness.root.path().join("external-diagram.png");
    std::fs::copy(diagram_png(), &source).unwrap();
    let mut rx = harness.client.subscribe();
    let query = leveler_core::CommandId::new("r41-ref-import".to_owned());
    harness
        .client
        .send(ClientCommand::ImportMindSpaceAsset {
            session_id: harness.session.clone(),
            query_id: Some(query.clone()),
            space_id: None,
            path: source.to_string_lossy().into_owned(),
            reference_only: true,
        })
        .await
        .unwrap();
    let event = harness
        .wait_event(&mut rx, |event| {
            matches!(event, RuntimeEvent::MindSpaceActionFinished { query_id, .. } if query_id.as_ref() == Some(&query))
        })
        .await;
    let RuntimeEvent::MindSpaceActionFinished { result, .. } = event else {
        unreachable!()
    };
    assert!(result.ok);
    let asset_id = result.asset_id.unwrap();
    let hash = result.content_hash.unwrap();
    let refused = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: hash.clone(),
                kind: "ocr".to_owned(),
                pages: None,
                page_range: None,
                all_pages: false,
                model: Some("mock/mv".to_owned()),
                question: None,
                consent: true,
                reanalyze: false,
                allow_unknown_remote_retry: false,
                operation_id: None,
            },
            "r41-external-refused",
        )
        .await;
    assert!(!refused.ok);
    assert_eq!(
        refused.error_code.as_deref(),
        Some("VISUAL_ASSET_UNAVAILABLE")
    );
    assert_eq!(harness.server.request_count(), 0);
}

fn organizer_response(items: serde_json::Value) -> MockResponse {
    MockResponse::SilentThenJson {
        silent_ms: 0,
        body: json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_organizer",
                        "type": "function",
                        "function": {
                            "name": "record_mindspace_proposals",
                            "arguments": json!({"items": items}).to_string()
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": {
                "prompt_tokens": 300,
                "completion_tokens": 60,
                "total_tokens": 360
            }
        })
        .to_string(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn visual_ocr_chunks_enter_organizer_proposals_with_model_derived_lineage() {
    check_ocr_proposal(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_ocr_and_organizer_record_usage_without_creating_a_chat() {
    check_ocr_proposal(true).await;
}

async fn check_ocr_proposal(standalone: bool) {
    let harness = scoped_harness(
        vec![visual_response(ocr_output("R41_PROPOSAL_TOKEN 部署说明"))],
        standalone,
    )
    .await;
    let (asset_id, hash) = harness.import(&diagram_png()).await;
    let mut rx = harness.client.subscribe_session(&harness.session);
    let plan = harness
        .request(
            ClientCommand::RequestMindSpaceVisualAnalysis {
                session_id: harness.session.clone(),
                query_id: None,
                space_id: None,
                asset_id: asset_id.clone(),
                expected_content_hash: hash.clone(),
                kind: "ocr".to_owned(),
                pages: None,
                page_range: None,
                all_pages: false,
                model: Some("mock/mv".to_owned()),
                question: None,
                consent: true,
                reanalyze: false,
                allow_unknown_remote_retry: false,
                operation_id: Some("r41-proposal-visual".to_owned()),
            },
            "r41-proposal-visual",
        )
        .await;
    assert!(plan.ok, "visual plan: {plan:?}");
    let task = plan.visual_task_id.clone().unwrap();
    let completed = harness.wait_completed_update(&mut rx, &task).await;
    assert_eq!(completed.status, "completed");
    let db = leveler_storage::Database::connect(&harness.root.path().join("state/sessions.db"))
        .await
        .unwrap();
    let ledger = leveler_storage::ModelRequestRepository::new(&db)
        .summarize_usage(None, None)
        .await
        .unwrap();
    assert_eq!(
        ledger.lanes.len(),
        1,
        "OCR must be recorded before proposal generation"
    );
    assert_eq!(ledger.lanes[0].cost_usd_micros, Some(180));
    let service = harness.service();
    let chunks = service
        .state()
        .list_asset_chunks(&harness.space_id, &asset_id)
        .unwrap();
    let visual_chunk = chunks
        .iter()
        .find(|chunk| chunk.origin.as_str() == "ocr")
        .expect("visual OCR chunk");
    let operation_id = leveler_mindspace::ids::deterministic_id(
        "op",
        "mkp-asset-proposal-op-v1",
        format!(
            "{}\0{}\0{}\0",
            harness.space_id,
            asset_id,
            harness.session.as_str()
        )
        .as_bytes(),
    )
    .unwrap();
    let observation_id = leveler_mindspace::ids::deterministic_id(
        "obs",
        "mkp-asset-observation-v1",
        format!(
            "{}\0{}\0{}\0{}",
            harness.space_id, operation_id, asset_id, visual_chunk.chunk_id
        )
        .as_bytes(),
    )
    .unwrap();
    harness.server.clear().await;
    harness
        .server
        .push(organizer_response(json!([{
            "decision": "create_new",
            "category": "knowledge",
            "title": "视觉识别结论",
            "filename": "视觉识别结论",
            "content": "图片中识别出 R41_PROPOSAL_TOKEN 部署说明。",
            "evidence": [observation_id]
        }])))
        .await;
    let propose_query = leveler_core::CommandId::new("r41-propose".to_owned());
    harness
        .client
        .send(ClientCommand::ProposeMindSpaceAsset {
            session_id: harness.session.clone(),
            query_id: Some(propose_query.clone()),
            space_id: None,
            asset_id: asset_id.clone(),
            focus: None,
        })
        .await
        .unwrap();
    let finished = harness
        .wait_event(&mut rx, |event| {
            matches!(event, RuntimeEvent::MindSpaceAssetProposalFinished { query_id, .. } if query_id.as_ref() == Some(&propose_query))
        })
        .await;
    let RuntimeEvent::MindSpaceAssetProposalFinished { result, .. } = finished else {
        unreachable!()
    };
    assert!(result.ok, "proposal result: {result:?}");
    assert_eq!(result.proposal_ids.len(), 1, "{result:?}");
    let proposal_id = &result.proposal_ids[0];
    let proposal = service
        .state()
        .get_proposal(&harness.space_id, proposal_id)
        .unwrap()
        .unwrap();
    assert!(proposal.source_ids.contains(&visual_chunk.source_id));
    assert_eq!(
        proposal.evidence_observation_ids,
        vec![observation_id.clone()]
    );
    let observation = service
        .state()
        .get_observation(&harness.space_id, &observation_id)
        .unwrap()
        .unwrap();
    assert_eq!(observation.origin["model_derived"], true);
    assert_eq!(observation.origin["chunk_origin"], "ocr");
    assert_eq!(
        observation.source_id.as_deref(),
        Some(visual_chunk.source_id.as_str())
    );
    let bodies = harness.server.request_bodies().await;
    let organizer_body = bodies
        .iter()
        .find(|body| body.contains("record_mindspace_proposals"))
        .expect("organizer request body");
    let envelope: serde_json::Value = serde_json::from_str(organizer_body).unwrap();
    let user_content = envelope["messages"][1]["content"].as_str().unwrap();
    let payload: serde_json::Value = serde_json::from_str(user_content).unwrap();
    assert_eq!(payload["claimed_observations"][0]["model_derived"], true);
    assert_eq!(payload["claimed_observations"][0]["chunk_origin"], "ocr");
    assert!(user_content.contains("R41_PROPOSAL_TOKEN"));

    let rows = sqlx::query_as::<_, (String, Option<String>, i64, i64, Option<i64>)>(
        "SELECT kind, session_id, input_tokens, output_tokens, cost_usd_micros FROM model_requests ORDER BY rowid",
    ).fetch_all(db.pool()).await.unwrap();
    let owner = (!standalone).then(|| harness.session.as_str().to_owned());
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(
        rows[0],
        ("mindspace_visual".into(), owner.clone(), 120, 30, Some(180))
    );
    assert_eq!(rows[1].0, "mindspace_asset_proposal");
    assert_eq!(rows[1].1, owner);
    assert_eq!((rows[1].2, rows[1].3), (300, 60));
    let report = leveler_app::usage::query_usage(
        &db,
        &harness.session,
        leveler_client_protocol::UiUsageScope::All,
        0,
    )
    .await
    .unwrap();
    assert_eq!(report.requests, 2);
    assert_eq!((report.input_tokens, report.output_tokens), (420, 90));
    if standalone {
        assert!(
            leveler_storage::SessionRepository::new(&db)
                .list()
                .await
                .unwrap()
                .is_empty()
        );
    }
}
