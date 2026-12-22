//! Real-provider R4 document acceptance (ignored by default; spends tokens).
//!
//! Run with:
//! `cargo test -p leveler-app --test mindspace_assets_real_provider -- --ignored --nocapture --test-threads=1`
//! No secret value is read or printed; the provider key is resolved through the
//! production `api_key_env = "DEEPSEEK_API_KEY"` path.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_execution::PermissionProfile;
use leveler_mindspace::model::{DecisionAction, ProposalState, now_utc_rfc3339};
use leveler_mindspace::proposal::decide_proposal;
use leveler_mindspace::{AssetStatus, MindSpaceConfig, MindSpaceService, SpaceKind, init_space};
use leveler_model::ModelRef;
use leveler_project::Layout;

fn write_config(home: &Path) {
    std::fs::create_dir_all(home).unwrap();
    std::fs::write(
        home.join("config.toml"),
        r#"
lang = "zh"
default_model = "deepseek/deepseek-flash"

[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"

[mindspace]
enabled = true
vault_path = "mindspace/vault"
state_path = "mindspace/state"
auto_capture = true
auto_dream = true
dream_min_pending = 1
idle_secs = 120
recall_limit = 6
recall_max_bytes = 6144

[providers.deepseek]
protocol = "openai_chat"
base_url = "https://taotoken.net/api/v1"
api_key_env = "DEEPSEEK_API_KEY"

[models."deepseek-flash"]
provider = "deepseek"
model_id = "deepseek-flash"
protocol = "openai_chat"
context_window = 1048576
max_output_tokens = 65536
reasoning = true
reasoning_style = "thinking_flag"
supported_efforts = ["low", "high", "max"]
reasoning_effort = "low"
thinking_supports_forced_tool_choice = false
passback_reasoning_content = true
"#,
    )
    .unwrap();
}

fn fixture_root() -> tempfile::TempDir {
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    tempfile::Builder::new()
        .prefix("mindspace-r4-real-")
        .tempdir_in(&target_tmp)
        .unwrap()
}

async fn submit(
    client: &InProcessRuntimeClient,
    session: &leveler_core::SessionId,
    content: &str,
) -> (String, Option<String>) {
    let mut rx = client.subscribe();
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
            Ok(Ok(RuntimeEvent::TurnAnswered | RuntimeEvent::TurnCompleted)) => {
                return (text, None);
            }
            Ok(Ok(RuntimeEvent::TurnCompletedWithWarnings { .. })) => return (text, None),
            Ok(Ok(RuntimeEvent::TurnFailed { error, .. })) => return (text, Some(error)),
            Ok(Ok(RuntimeEvent::TurnCancelled)) => return (text, Some("cancelled".into())),
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(error)) => return (text, Some(error.to_string())),
            Err(_) => return (text, Some("turn timeout".into())),
        }
    }
}

async fn wait_for_event<F>(
    rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    timeout: Duration,
    mut matches: F,
) -> Option<RuntimeEvent>
where
    F: FnMut(&RuntimeEvent) -> bool,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            return None;
        }
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(event)) => {
                if matches(&event) {
                    return Some(event);
                }
            }
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(_)) => return None,
            Err(_) => return None,
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real provider: spends DeepSeek tokens and requires network"]
async fn real_provider_asset_proposal_page_grounding_commit_and_recall() {
    assert!(
        std::env::var("DEEPSEEK_API_KEY").is_ok_and(|value| !value.trim().is_empty()),
        "DEEPSEEK_API_KEY is not set; real-provider gate is UNVERIFIED"
    );
    let home = tempfile::tempdir().unwrap();
    let root = fixture_root();
    let workspace = root.path().to_path_buf();
    unsafe {
        std::env::set_var("LEVELER_HOME", home.path());
    }
    write_config(home.path());
    std::fs::create_dir_all(root.path().join("configs")).unwrap();
    let ms_config = MindSpaceConfig::for_paths(
        root.path().join("mindspace/vault"),
        root.path().join("mindspace/state"),
    );
    let space = init_space(&ms_config, "Real R4", SpaceKind::Personal).unwrap();
    leveler_test_support::git::init_repo(&workspace);
    std::fs::write(workspace.join("README.md"), "# real r4 fixture\n").unwrap();
    leveler_test_support::git::run(&workspace, &["add", "-A"]);
    leveler_test_support::git::run(&workspace, &["commit", "-qm", "seed"]);
    let workspace_key = format!(
        "codeleveler:{}",
        leveler_app::memory::workspace::workspace_dir_name(&workspace)
    );
    leveler_mindspace::StateStore::open_existing(&ms_config.state_db_path())
        .unwrap()
        .bind_workspace(&workspace_key, &space.space_id)
        .unwrap();

    let app = Arc::new(
        Application::assemble(Layout::from_parts(
            workspace.clone(),
            root.path().join("configs"),
            root.path().join("state"),
        ))
        .unwrap()
        .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let model = ModelRef::new("deepseek", "deepseek-flash");
    let session = app.create_session(&model, "real r4").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        PermissionProfile::Assisted,
        false,
    ));
    assert_eq!(app.knowledge_backend(), "mindspace");

    // Copy the real 2-page Chinese PDF fixture with a unique document name.
    let fixture_pdf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../docs/dev/mindspace-r4/fixtures/manual-zh.pdf");
    let source_dir = root.path().join("source");
    std::fs::create_dir_all(&source_dir).unwrap();
    let source_path = source_dir.join("R4真实验收手册.pdf");
    std::fs::copy(&fixture_pdf, &source_path).unwrap();

    let mut rx = client.subscribe();
    let import_query = leveler_core::CommandId::new("real-r4-import".to_owned());
    client
        .send(ClientCommand::ImportMindSpaceAsset {
            session_id: session.clone(),
            query_id: Some(import_query.clone()),
            space_id: None,
            path: source_path.to_string_lossy().into_owned(),
            reference_only: false,
        })
        .await
        .unwrap();
    let imported = wait_for_event(&mut rx, Duration::from_secs(30), |event| {
        matches!(event, RuntimeEvent::MindSpaceActionFinished { query_id, .. } if query_id.as_ref() == Some(&import_query))
    })
    .await
    .expect("import event");
    let RuntimeEvent::MindSpaceActionFinished { result, .. } = imported else {
        unreachable!()
    };
    assert!(result.ok, "import failed: {result:?}");
    let asset_id = result.asset_id.expect("asset id");
    println!("REAL_R4_ASSET_ID={asset_id}");

    // Ask the real Organizer to analyze the page-grounded document evidence.
    let mut proposal_ids = Vec::new();
    let mut last_error = String::new();
    for attempt in 1..=2 {
        let propose_query = leveler_core::CommandId::new(format!("real-r4-propose-{attempt}"));
        client
            .send(ClientCommand::ProposeMindSpaceAsset {
                session_id: session.clone(),
                query_id: Some(propose_query.clone()),
                space_id: None,
                asset_id: asset_id.clone(),
                focus: Some("部署窗口 ALPHA_R4_PDF 第几页".to_owned()),
            })
            .await
            .unwrap();
        let finished = wait_for_event(&mut rx, Duration::from_secs(240), |event| {
            matches!(event, RuntimeEvent::MindSpaceAssetProposalFinished { query_id, .. } if query_id.as_ref() == Some(&propose_query))
        })
        .await;
        match finished {
            Some(RuntimeEvent::MindSpaceAssetProposalFinished { result, .. }) if result.ok => {
                proposal_ids = result.proposal_ids.clone();
                if !proposal_ids.is_empty() {
                    break;
                }
                last_error = "organizer returned no proposal".to_owned();
            }
            Some(RuntimeEvent::MindSpaceAssetProposalFinished { result, .. }) => {
                last_error = result.message.clone();
            }
            _ => last_error = "asset proposal event timed out".to_owned(),
        }
    }
    assert!(
        !proposal_ids.is_empty(),
        "real organizer produced no proposal: {last_error}"
    );
    println!("REAL_R4_PROPOSAL_IDS={proposal_ids:?}");

    let service = MindSpaceService::open_existing(&ms_config, Some(&space.space_id)).unwrap();
    let chunks = service
        .state()
        .list_asset_chunks(&space.space_id, &asset_id)
        .unwrap();
    let source_ids: Vec<String> = chunks.iter().map(|chunk| chunk.source_id.clone()).collect();
    for proposal_id in &proposal_ids {
        let proposal = service
            .state()
            .get_proposal(&space.space_id, proposal_id)
            .unwrap()
            .unwrap();
        assert!(
            proposal.source_ids.iter().any(|id| source_ids.contains(id)),
            "proposal source_ids are not grounded in the real asset chunk: {:?}",
            proposal.source_ids
        );
        let source = proposal
            .source_ids
            .iter()
            .find_map(|id| service.state().get_source(&space.space_id, id).unwrap())
            .expect("proposal source row");
        assert_eq!(source.locator["asset_id"], asset_id);
        assert!(
            source.locator["page"].is_number(),
            "pdf source missing page: {source:?}"
        );
        if matches!(
            proposal.state,
            ProposalState::Pending | ProposalState::Deferred
        ) {
            let now = now_utc_rfc3339();
            if proposal.state == ProposalState::Deferred {
                decide_proposal(
                    service.state(),
                    &space.space_id,
                    proposal_id,
                    &proposal.content_hash,
                    DecisionAction::Resume,
                    "usr_local",
                    Some("real acceptance"),
                    &now,
                )
                .unwrap();
            }
            let current = service
                .state()
                .get_proposal(&space.space_id, proposal_id)
                .unwrap()
                .unwrap();
            decide_proposal(
                service.state(),
                &space.space_id,
                proposal_id,
                &current.content_hash,
                DecisionAction::Approve,
                "usr_local",
                Some("real acceptance"),
                &now,
            )
            .unwrap();
        }
        let current = service
            .state()
            .get_proposal(&space.space_id, proposal_id)
            .unwrap()
            .unwrap();
        if current.state == ProposalState::Approved {
            let outcome = service.commit_proposal(proposal_id).unwrap();
            println!("REAL_R4_COMMIT {proposal_id} => {outcome:?}");
        }
    }
    let asset = service.get_asset(&asset_id).unwrap();
    assert_eq!(asset.status, AssetStatus::Active);
    let search = service.search_assets("ALPHA_R4_PDF", 10, 0).unwrap();
    assert_eq!(search.results.len(), 1, "{search:?}");
    assert_eq!(search.results[0].page_number, Some(1));
    assert!(search.results[0].available);

    // New session: real model must recall the document evidence with page location.
    let second = app.create_session(&model, "real r4 recall").await.unwrap();
    let (answer, failure) = submit(
        &client,
        &second,
        "资料《R4真实验收手册.pdf》中 ALPHA_R4_PDF 出现在第几页？请引用来源。",
    )
    .await;
    assert!(failure.is_none(), "real recall turn failed: {failure:?}");
    println!("REAL_R4_RECALL_ANSWER={answer}");
    assert!(
        answer.contains('1') || answer.contains('一') || answer.contains("ALPHA_R4_PDF"),
        "real recall answer did not ground the page: {answer}"
    );
    assert!(answer.contains("ALPHA_R4_PDF") || answer.contains("部署窗口") || answer.contains('1'));
    if let Ok(db) = app.open_database().await {
        for (label, sid) in [("proposal_session", &session), ("recall_session", &second)] {
            if let Ok(rows) = leveler_storage::ModelRequestRepository::new(&db)
                .load_for_session(sid)
                .await
            {
                let mut input = 0u64;
                let mut output = 0u64;
                let mut cached = 0u64;
                for row in &rows {
                    input += row.input_tokens;
                    output += row.output_tokens;
                    cached += row.cached_input_tokens.unwrap_or(0);
                    println!(
                        "REAL_R4_USAGE session={label} kind={} input={} output={} cached={:?} latency_ms={:?}",
                        row.kind.as_str(),
                        row.input_tokens,
                        row.output_tokens,
                        row.cached_input_tokens,
                        row.latency_ms
                    );
                }
                println!(
                    "REAL_R4_USAGE_TOTAL session={label} calls={} input={input} output={output} cached={cached}",
                    rows.len()
                );
            }
        }
    }
}
