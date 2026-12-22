//! Real-provider MindSpace R2 acceptance. Ignored by default; spends tokens.
//!
//! Run with the existing real-provider environment:
//! `cargo test -p leveler-app --test mindspace_real_provider -- --ignored
//! --nocapture --test-threads=1`
//!
//! No secret value is read or printed by this test; the provider key is
//! resolved by the production `api_key_env` path from `DEEPSEEK_API_KEY`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_execution::PermissionProfile;
use leveler_mindspace::model::{DecisionAction, ProposalState, now_utc_rfc3339};
use leveler_mindspace::proposal::{CommitOutcome, decide_proposal};
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, SpaceKind, init_space};
use leveler_model::ModelRef;
use leveler_project::Layout;

fn write_config(home: &std::path::Path) {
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
        .prefix("mindspace-r2-real-")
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
            Ok(Ok(RuntimeEvent::TurnAnswered)) => return (text, None),
            Ok(Ok(RuntimeEvent::TurnCompleted)) => return (text, None),
            Ok(Ok(RuntimeEvent::TurnCompletedWithWarnings { .. })) => return (text, None),
            Ok(Ok(RuntimeEvent::TurnFailed { error, .. })) => return (text, Some(error)),
            Ok(Ok(RuntimeEvent::TurnCancelled)) => return (text, Some("cancelled".into())),
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(error)) => return (text, Some(error.to_string())),
            Err(_) => return (text, Some("turn timeout".into())),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real provider: spends DeepSeek tokens and requires network"]
async fn real_provider_capture_dream_proposal_commit_and_cross_session_recall() {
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
    let space = init_space(&ms_config, "Real R2", SpaceKind::Personal).unwrap();
    leveler_test_support::git::init_repo(&workspace);
    std::fs::write(workspace.join("README.md"), "# real fixture\n").unwrap();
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
            workspace,
            root.path().join("configs"),
            root.path().join("state"),
        ))
        .unwrap()
        .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let model = ModelRef::new("deepseek", "deepseek-flash");
    let session = app.create_session(&model, "real r2").await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        PermissionProfile::Assisted,
        false,
    ));
    assert_eq!(
        app.knowledge_backend(),
        "mindspace",
        "detail={}",
        app.knowledge_route_detail()
    );

    let codename = format!(
        "ZEPHYR-{}",
        &leveler_core::new_uuid_string().replace('-', "")[..12].to_ascii_uppercase()
    );
    let prompt = format!(
        "请记录一条可长期复用的项目事实：本项目的 R2 真实验收代号是 {codename}，\
         验收入口命令是 `cargo test -p mindspace_selftest --real`。请简短确认。"
    );
    let (_, failure) = submit(&client, &session, &prompt).await;
    assert!(failure.is_none(), "first real turn failed: {failure:?}");

    let service = MindSpaceService::open_existing(&ms_config, Some(&space.space_id)).unwrap();
    let inbox = root
        .path()
        .join("mindspace/state/capture")
        .join(&space.space_id)
        .join("observations/_inbox");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    let proposals = loop {
        let archived = std::fs::read_dir(&inbox)
            .map(|entries| entries.count() == 0)
            .unwrap_or(false);
        let proposals = service
            .state()
            .list_proposals(&space.space_id, None)
            .unwrap();
        if archived && !proposals.is_empty() {
            break proposals;
        }
        let activity = app.mindspace_activity_json(session.as_str());
        if activity.get("kind").and_then(|value| value.as_str()) == Some("failed") {
            let observations = service
                .state()
                .list_observations(&space.space_id, None)
                .unwrap();
            if !observations.is_empty() {
                panic!("real Dream failed after capture: {activity}");
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no real-provider proposal settled: {activity}"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    };

    // Approve any pending high-risk proposal the model chose, then commit the
    // proposal whose new node carries the codename.
    let mut committed_node_text = None;
    let mut committed_path = None;
    for proposal in &proposals {
        let mut current = proposal.clone();
        if current.state == ProposalState::Pending {
            current = decide_proposal(
                service.state(),
                &space.space_id,
                &proposal.proposal_id,
                &proposal.content_hash,
                DecisionAction::Approve,
                "usr_local",
                Some("real acceptance approval"),
                &now_utc_rfc3339(),
            )
            .unwrap();
        }
        if current.state != ProposalState::Approved {
            continue;
        }
        let outcome = service.commit_proposal(&current.proposal_id).unwrap();
        if let CommitOutcome::Applied {
            proposal: applied, ..
        } = outcome
        {
            let has_codename = applied.changes.iter().any(|change| match change {
                leveler_mindspace::model::Change::WriteNode { content, .. } => {
                    content.contains(&codename)
                }
                _ => false,
            });
            if has_codename {
                let node_id = applied.changes[0].target_node_id().unwrap().to_owned();
                let node = service
                    .state()
                    .get_node(&space.space_id, &node_id)
                    .unwrap()
                    .unwrap();
                let text =
                    std::fs::read_to_string(root.path().join("mindspace/vault").join(&node.path))
                        .unwrap();
                committed_path = Some(node.path.clone());
                committed_node_text = Some(text);
                break;
            }
        }
    }
    let committed = committed_node_text.expect(
        "real Dream did not produce a committable node carrying the fresh fact; see proposals",
    );
    assert!(committed.contains(&codename), "{committed}");
    let committed_path = committed_path.expect("committed node path");
    let top = committed_path.split('/').next().unwrap_or_default();
    assert!(
        [
            "00-Inbox",
            "01-Projects",
            "02-Areas",
            "03-Knowledge",
            "04-Resources",
            "05-Navigation",
            "90-Templates",
        ]
        .contains(&top),
        "zh generated node uses English system directory: {committed_path}"
    );
    let stem = std::path::Path::new(&committed_path)
        .file_stem()
        .unwrap()
        .to_string_lossy();
    assert!(
        stem.chars().any(|c| matches!(c, '\u{4E00}'..='\u{9FFF}')),
        "zh generated filename contains Chinese characters: {committed_path}"
    );

    // The derived recall query returns the committed node and Source.
    let recall = service.recall(&codename, 6, 2000, 6144).unwrap();
    assert!(
        recall
            .items
            .iter()
            .any(|item| item.excerpt.contains(&codename)),
        "real MindSpace recall missed the committed node: {recall:?}"
    );
    assert!(
        recall.items.iter().any(|item| !item.sources.is_empty()),
        "recall includes stable Source refs: {recall:?}"
    );

    // A fresh session with no transcript history can only know the random
    // codename if the real prompt carried the MindSpace recall brief.
    let second = app.create_session(&model, "real recall").await.unwrap();
    let (answer, failure) = submit(
        &client,
        &second,
        "本项目的 R2 真实验收代号是什么？请直接给出代号。",
    )
    .await;
    assert!(failure.is_none(), "second real turn failed: {failure:?}");
    assert!(
        answer.contains(&codename),
        "second session answer did not use MindSpace recall: {answer}"
    );
    assert!(
        !root.path().join("memory").exists(),
        "real MindSpace run must not create legacy memory"
    );
}
