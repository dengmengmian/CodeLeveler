//! Real CodeLeveler Runtime (`leveler serve`) SIGKILL recovery for MindSpace
//! R4.1 visual jobs. Uses the real built binary, real local IPC, real state
//! journal/index, and a scripted local multimodal provider.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_local_transport::{CreateSessionRequest, LocalSocketRuntimeClient};
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, VisualAnalysisStatus};
use leveler_test_support::{ManagedChild, MockResponse, MockServer};
use serde_json::json;

struct Environment {
    _temp: tempfile::TempDir,
    home: PathBuf,
    config: PathBuf,
    repo: PathBuf,
    vault: PathBuf,
    state: PathBuf,
    space_id: String,
}

impl Environment {
    fn new(model_url: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();
        let home = root.join("home");
        let config = root.join("config");
        let repo = root.join("repo");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(config.join("providers")).unwrap();
        std::fs::create_dir_all(config.join("models")).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .arg(&repo)
                .status()
                .unwrap()
                .success()
        );
        std::fs::write(repo.join("tracked.txt"), "seed").unwrap();
        std::fs::write(
            config.join("providers/mock.yaml"),
            format!("id: mock\nprotocol: openai_chat\nbase_url: {model_url}\n"),
        )
        .unwrap();
        std::fs::write(
            config.join("models/mv.yaml"),
            r#"id: mv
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
        let vault = home.join("mindspace/vault");
        let state = home.join("mindspace/state");
        let mut env = Self {
            _temp: temp,
            home,
            config,
            repo,
            vault,
            state,
            space_id: String::new(),
        };
        let output = env
            .command()
            .args([
                "mindspace",
                "init",
                "--vault",
                env.vault.to_str().unwrap(),
                "--state",
                env.state.to_str().unwrap(),
                "--name",
                "R4.1 Kill Recovery",
                "--json",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "init failed: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let space_id = value["space_id"].as_str().unwrap().to_owned();
        env.space_id = space_id.clone();
        std::fs::write(
            env.home.join("config.toml"),
            format!(
                r#"lang = "zh"
default_model = "mock/mv"

[update]
auto_update = false

[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"

[mindspace]
enabled = true
vault_path = "mindspace/vault"
state_path = "mindspace/state"
space_id = "{space_id}"
auto_capture = false
auto_dream = false
dream_min_pending = 1
idle_secs = 3600
recall_limit = 5
recall_max_bytes = 4096
"#
            ),
        )
        .unwrap();
        env
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_leveler"));
        command
            .arg("--repo")
            .arg(&self.repo)
            .env("HOME", &self.home)
            .env("LEVELER_HOME", &self.home)
            .env("LEVELER_CONFIG_DIR", &self.config)
            .env("LEVELER_LANG", "en")
            .env("NO_COLOR", "1")
            .stdin(Stdio::null());
        command
    }

    fn import(&self, path: &Path) -> (String, String) {
        let output = self
            .command()
            .args([
                "mindspace",
                "assets",
                "import",
                "--vault",
                self.vault.to_str().unwrap(),
                "--state",
                self.state.to_str().unwrap(),
                path.to_str().unwrap(),
                "--json",
            ])
            .output()
            .unwrap();
        let value: serde_json::Value =
            serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
                panic!(
                    "import output not JSON: {} {}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                )
            });
        let asset = &value["outcome"]["asset"];
        (
            asset["asset_id"].as_str().unwrap().to_owned(),
            asset["content_hash"].as_str().unwrap().to_owned(),
        )
    }

    fn serve(&self, tag: &str) -> (ManagedChild, PathBuf) {
        let ready = self.home.join(format!("ready-{tag}.json"));
        let _ = std::fs::remove_file(&ready);
        let stderr = self.home.join(format!("daemon-{tag}.log"));
        let mut command = self.command();
        command
            .args(["serve", "--ready-json"])
            .arg(&ready)
            .stdout(Stdio::null())
            .stderr(Stdio::from(std::fs::File::create(&stderr).unwrap()));
        (ManagedChild::spawn(&mut command).unwrap(), ready)
    }

    fn socket(&self) -> PathBuf {
        let sockets: Vec<_> = std::fs::read_dir(self.home.join("run/sockets"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "sock"))
            .collect();
        assert_eq!(sockets.len(), 1, "one runtime socket expected: {sockets:?}");
        sockets[0].clone()
    }

    fn service(&self) -> MindSpaceService {
        let config = MindSpaceConfig::for_paths(self.vault.clone(), self.state.clone());
        MindSpaceService::open_existing(&config, Some(&self.space_id)).unwrap()
    }
}

async fn wait_ready(path: &Path, child: &mut ManagedChild) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if path.exists() {
            return;
        }
        if let Some(status) = child.try_wait().unwrap() {
            panic!("daemon exited before ready: {status}");
        }
        assert!(Instant::now() < deadline, "daemon never became ready");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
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
                        "function": { "name": "record_visual_analysis", "arguments": output.to_string() }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": { "prompt_tokens": 140, "completion_tokens": 40, "total_tokens": 180 }
        })
        .to_string(),
    }
}

fn ocr_output(text: &str) -> serde_json::Value {
    json!({
        "visible_text": text,
        "has_readable_text": true,
        "text_regions": [text],
        "visual_description": "scripted OCR fixture page",
        "elements": [],
        "interpretations": [],
        "unknowns": [],
        "unreadable_regions": []
    })
}

async fn wait_until<F>(label: &str, timeout: Duration, mut check: F) -> bool
where
    F: FnMut() -> bool,
{
    let deadline = Instant::now() + timeout;
    loop {
        if check() {
            return true;
        }
        if Instant::now() >= deadline {
            eprintln!("timeout waiting for {label}");
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn send_and_wait_action(
    client: &LocalSocketRuntimeClient,
    session: &leveler_core::SessionId,
    command: ClientCommand,
    query: &str,
) -> leveler_client_protocol::UiMindSpaceActionResult {
    let mut events = client.subscribe_session(session);
    let query_id = leveler_core::CommandId::new(query.to_owned());
    let command = match command {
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
            query_id: Some(query_id.clone()),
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
        ClientCommand::ForgetMindSpaceAsset {
            session_id,
            space_id,
            asset_id,
            expected_content_hash,
            remove_original,
            ..
        } => ClientCommand::ForgetMindSpaceAsset {
            session_id,
            query_id: Some(query_id.clone()),
            space_id,
            asset_id,
            expected_content_hash,
            remove_original,
        },
        other => panic!("unexpected command in kill test: {other:?}"),
    };
    client.send(command).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, events.recv()).await {
            Ok(Ok(RuntimeEvent::MindSpaceActionFinished {
                query_id: Some(id),
                result,
                ..
            })) if id == query_id => {
                return *result;
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(error)) => panic!("event stream failed: {error}"),
            Err(_) => panic!("timed out waiting for {query} action"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_runtime_sigkill_preserves_completed_pages_and_forget_blocks_writeback() {
    let server = MockServer::start(vec![
        visual_response(ocr_output("KILL_PAGE_ONE_DONE_431")),
        MockResponse::NeverResponds,
    ])
    .await;
    let env = Environment::new(&server.base_url());
    let fixture_root =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../docs/dev/mindspace-r4-1/fixtures");
    let (asset_id, hash) = env.import(&fixture_root.join("samples/scanned-2pages.pdf"));

    let (mut daemon, ready) = env.serve("one");
    wait_ready(&ready, &mut daemon).await;
    let pid = daemon.id();
    let client = LocalSocketRuntimeClient::connect(&env.socket())
        .await
        .unwrap();
    let session = client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: leveler_local_transport::CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::AutoApprove,
            goal: "r4.1 sigkill recovery".to_owned(),
            model: None,
            mode: leveler_client_protocol::PermissionProfile::Assisted,
            permission_contract: None,
        })
        .await
        .unwrap()
        .session
        .id;

    let result = send_and_wait_action(
        &client,
        &session,
        ClientCommand::RequestMindSpaceVisualAnalysis {
            session_id: session.clone(),
            query_id: None,
            space_id: Some(env.space_id.clone()),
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
            operation_id: Some("r41-kill-task".to_owned()),
        },
        "r41-kill-plan",
    )
    .await;
    assert!(result.ok, "plan failed: {result:?}");
    let task_id = result.visual_task_id.unwrap();

    assert!(
        wait_until(
            "page1 completed and page2 dispatched",
            Duration::from_secs(30),
            || {
                let rows = env.service().visual_analyses(&asset_id).unwrap_or_default();
                let p1 = rows.iter().any(|row| {
                    row.page_identity == "page:1" && row.status == VisualAnalysisStatus::Completed
                });
                let p2 = rows.iter().any(|row| {
                    row.page_identity == "page:2"
                        && row.status == VisualAnalysisStatus::Running
                        && row.request_dispatched
                });
                p1 && p2 && server.request_count() >= 2
            }
        )
        .await,
        "daemon never reached page1 completed / page2 running-dispatched"
    );
    assert_eq!(
        server.request_count(),
        2,
        "page 1 and in-flight page 2 requests"
    );
    let requests_before_kill = server.request_count();
    let rows_before = env.service().visual_analyses(&asset_id).unwrap();
    let page1_before = rows_before
        .iter()
        .find(|row| row.page_identity == "page:1")
        .unwrap();
    eprintln!(
        "SIGKILL pid={pid} task={task_id} requests={requests_before_kill} page1={:?} page2={:?}",
        page1_before.status,
        rows_before
            .iter()
            .find(|row| row.page_identity == "page:2")
            .map(|row| (row.status, row.request_dispatched))
    );

    daemon.kill().unwrap();
    assert!(daemon.wait_for_exit(Duration::from_secs(10)));
    assert_eq!(
        server.request_count(),
        2,
        "no replay before recovery/restart"
    );

    // Restart the real runtime. Recovery must settle the dispatched unknown
    // page without calling the provider again and keep completed page 1.
    let (mut daemon, ready) = env.serve("two");
    wait_ready(&ready, &mut daemon).await;
    assert!(
        wait_until(
            "recovered unknown_remote_result",
            Duration::from_secs(30),
            || {
                env.service()
                    .visual_analyses(&asset_id)
                    .map(|rows| {
                        rows.iter().any(|row| {
                            row.page_identity == "page:2"
                                && row.status == VisualAnalysisStatus::UnknownRemoteResult
                                && row.remote_result_unknown
                        })
                    })
                    .unwrap_or(false)
            }
        )
        .await,
        "page 2 did not recover to unknown_remote_result"
    );
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(
        server.request_count(),
        2,
        "recovery must not replay an already-dispatched unknown request"
    );
    let rows = env.service().visual_analyses(&asset_id).unwrap();
    let page1 = rows
        .iter()
        .find(|row| row.page_identity == "page:1")
        .unwrap();
    let page2 = rows
        .iter()
        .find(|row| row.page_identity == "page:2")
        .unwrap();
    assert_eq!(page1.status, VisualAnalysisStatus::Completed);
    assert_eq!(
        page1.result.as_ref().unwrap().visible_text,
        "KILL_PAGE_ONE_DONE_431"
    );
    assert_eq!(page2.status, VisualAnalysisStatus::UnknownRemoteResult);
    assert!(page2.remote_result_unknown);
    assert!(page2.result.is_none());
    assert!(page2.error_code.is_some());
    let service = env.service();
    let hits = service
        .search_assets("KILL_PAGE_ONE_DONE_431", 10, 0)
        .unwrap();
    assert_eq!(
        hits.results.len(),
        1,
        "completed page 1 result stays indexed once"
    );
    assert_eq!(hits.results[0].page_number, Some(1));
    assert!(
        service
            .search_assets("unknown_retry_token", 10, 0)
            .unwrap()
            .results
            .is_empty()
    );

    // Controlled retry with explicit unknown-result confirmation completes the
    // second page, without duplicating page 1 chunks/sources.
    server.clear().await;
    server
        .push(visual_response(ocr_output("KILL_PAGE_TWO_RETRY_872")))
        .await;
    let client = LocalSocketRuntimeClient::connect(&env.socket())
        .await
        .unwrap();
    let retry = send_and_wait_action(
        &client,
        &session,
        ClientCommand::RequestMindSpaceVisualAnalysis {
            session_id: session.clone(),
            query_id: None,
            space_id: Some(env.space_id.clone()),
            asset_id: asset_id.clone(),
            expected_content_hash: hash.clone(),
            kind: "ocr".to_owned(),
            pages: Some(vec![2]),
            page_range: None,
            all_pages: false,
            model: Some("mock/mv".to_owned()),
            question: None,
            consent: true,
            reanalyze: false,
            allow_unknown_remote_retry: true,
            operation_id: Some("r41-kill-task".to_owned()),
        },
        "r41-kill-retry",
    )
    .await;
    assert!(retry.ok, "explicit retry failed: {retry:?}");
    assert!(
        wait_until("page2 retry completed", Duration::from_secs(30), || {
            env.service()
                .visual_analyses(&asset_id)
                .map(|rows| {
                    rows.iter().any(|row| {
                        row.page_identity == "page:2"
                            && row.status == VisualAnalysisStatus::Completed
                            && row.result.as_ref().is_some_and(|result| {
                                result.visible_text == "KILL_PAGE_TWO_RETRY_872"
                            })
                    })
                })
                .unwrap_or(false)
        })
        .await,
        "page 2 retry never completed"
    );
    let service = env.service();
    let chunks = service
        .state()
        .list_asset_chunks(&service.space().space_id, &asset_id)
        .unwrap();
    assert_eq!(chunks.len(), 2, "one OCR chunk per page, no duplicates");
    assert_eq!(
        service
            .search_assets("KILL_PAGE_ONE_DONE_431", 10, 0)
            .unwrap()
            .results
            .len(),
        1
    );
    let page2_hits = service
        .search_assets("KILL_PAGE_TWO_RETRY_872", 10, 0)
        .unwrap();
    assert_eq!(page2_hits.results.len(), 1);
    assert_eq!(page2_hits.results[0].page_number, Some(2));

    // Forget while a visual request is in flight: the delayed provider answer
    // must not resurrect derived content or index entries.
    server.clear().await;
    server
        .push(MockResponse::SilentThenJson {
            silent_ms: 4000,
            body: match visual_response(ocr_output("FORGOTTEN_MUST_NOT_REAPPEAR_555")) {
                MockResponse::SilentThenJson { body, .. } => body,
                _ => unreachable!(),
            },
        })
        .await;
    let (forgot_asset, forgot_hash) = env.import(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../docs/dev/mindspace-r4-1/fixtures/scan-zh-p1.pdf"),
    );
    let start = send_and_wait_action(
        &client,
        &session,
        ClientCommand::RequestMindSpaceVisualAnalysis {
            session_id: session.clone(),
            query_id: None,
            space_id: Some(env.space_id.clone()),
            asset_id: forgot_asset.clone(),
            expected_content_hash: forgot_hash.clone(),
            kind: "ocr".to_owned(),
            pages: Some(vec![1]),
            page_range: None,
            all_pages: false,
            model: Some("mock/mv".to_owned()),
            question: None,
            consent: true,
            reanalyze: false,
            allow_unknown_remote_retry: false,
            operation_id: Some("r41-forget-inflight".to_owned()),
        },
        "r41-forget-start",
    )
    .await;
    assert!(start.ok, "forget start failed: {start:?}");
    assert!(
        wait_until(
            "forgot asset job dispatched",
            Duration::from_secs(20),
            || {
                env.service()
                    .visual_analyses(&forgot_asset)
                    .map(|rows| {
                        rows.iter().any(|row| {
                            row.status == VisualAnalysisStatus::Running && row.request_dispatched
                        })
                    })
                    .unwrap_or(false)
            }
        )
        .await,
        "forget test job never reached running/dispatched"
    );
    let forget = send_and_wait_action(
        &client,
        &session,
        ClientCommand::ForgetMindSpaceAsset {
            session_id: session.clone(),
            query_id: None,
            space_id: Some(env.space_id.clone()),
            asset_id: forgot_asset.clone(),
            expected_content_hash: forgot_hash.clone(),
            remove_original: None,
        },
        "r41-forget-action",
    )
    .await;
    assert!(forget.ok, "forget failed: {forget:?}");
    tokio::time::sleep(Duration::from_millis(5500)).await;
    let service = env.service();
    assert!(
        service
            .visual_analyses(&forgot_asset)
            .unwrap_or_default()
            .is_empty(),
        "forgotten asset must not retain visual analysis rows"
    );
    assert!(
        service
            .search_assets("FORGOTTEN_MUST_NOT_REAPPEAR_555", 10, 0)
            .unwrap()
            .results
            .is_empty(),
        "delayed provider answer must not be written back after forget"
    );
    let remaining = service
        .search_assets("KILL_PAGE_TWO_RETRY_872", 10, 0)
        .unwrap();
    assert_eq!(
        remaining.results.len(),
        1,
        "unrelated asset results stay intact"
    );

    daemon.kill().unwrap();
    assert!(daemon.wait_for_exit(Duration::from_secs(10)));
}
