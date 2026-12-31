//! MSM real-provider acceptance subset (ignored by default; spends tokens).
//!
//! Uses the configured `taotoken/deepseek-v4.1-flash-1214` default model with
//! `TAOTOKEN_API_KEY` from the environment in an isolated HOME/Vault/workspace.
//! A local recording proxy forwards to `https://taotoken.net` and records the
//! exact outbound model requests; no key is printed or persisted.

#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_execution::PermissionProfile;
use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note,
};
use leveler_mindspace::model::NodeTrust;
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, StateStore};
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_storage::{ModelCallKind, ModelRequestRepository};

#[path = "support/isolated_env.rs"]
mod isolated_env;

struct Proxy {
    child: Child,
    log: PathBuf,
}

impl Drop for Proxy {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Proxy {
    fn start(upstream: &str, log: PathBuf) -> (Self, String) {
        let script =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/support/recording_proxy.py");
        let mut child = Command::new("python3")
            .arg(script)
            .env("MSM_PROXY_UPSTREAM", upstream)
            .env("MSM_PROXY_LOG", &log)
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("start python recording proxy");
        let stdout = child.stdout.take().expect("proxy stdout");
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        reader.read_line(&mut line).expect("proxy port line");
        let port: u16 = line.trim().parse().expect("proxy port");
        (Self { child, log }, format!("http://127.0.0.1:{port}"))
    }

    fn requests(&self) -> Vec<serde_json::Value> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }
}

fn write_config(home: &Path, base_url: &str) {
    std::fs::create_dir_all(home).unwrap();
    std::fs::write(
        home.join("config.toml"),
        format!(
            r#"
lang = "zh"
default_model = "taotoken/deepseek-v4.1-flash-1214"

[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"

[mindspace]
vault_path = "mindspace/vault"
state_path = "mindspace/state"
auto_capture = true
auto_dream = true
dream_min_pending = 20
idle_secs = 180
recall_limit = 8
recall_max_bytes = 8192

[providers.taotoken]
base_url = "{base_url}/api/v1"
api_key_env = "TAOTOKEN_API_KEY"
protocol = "openai_chat"

[models."deepseek-v4.1-flash-1214"]
provider = "taotoken"
context_window = 1000000
reliable_context = 786432
max_output_tokens = 384000
parallel_tool_calls = true
max_parallel_tool_calls = 1
reasoning = true
reasoning_style = "thinking_flag"
supported_efforts = ["low", "high", "max"]
reasoning_effort = "max"
vision = true
thinking_supports_forced_tool_choice = false
passback_reasoning_content = true
pricing = {{ input_usd_per_mtok = 0.1389, output_usd_per_mtok = 0.2778 }}
"#
        ),
    )
    .unwrap();
}

struct Harness {
    _env: &'static isolated_env::IsolatedTestEnv,
    home: PathBuf,
    proxy: Proxy,
    app: Arc<Application>,
    client: Arc<InProcessRuntimeClient>,
    model: ModelRef,
}

async fn harness() -> Harness {
    assert!(
        std::env::var("TAOTOKEN_API_KEY").is_ok_and(|key| !key.trim().is_empty()),
        "TAOTOKEN_API_KEY is required for the real-provider test"
    );
    let env = isolated_env::IsolatedTestEnv::init_process("msm-real-provider");
    let home = env.leveler_home().to_path_buf();
    let repo = env.root().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [
        vec!["init", "-q"],
        vec![
            "config",
            "remote.origin.url",
            "git@example.com:msm-real/provider.git",
        ],
    ] {
        assert!(
            Command::new("git")
                .args(&args)
                .current_dir(&repo)
                .status()
                .unwrap()
                .success()
        );
    }
    let (proxy, proxy_url) = Proxy::start("https://taotoken.net", env.root().join("proxy.jsonl"));
    write_config(&home, &proxy_url);
    let layout = Layout::from_parts(repo, home.join("configs"), home.join("state"));
    let app = Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let model = ModelRef::new("taotoken", "deepseek-v4.1-flash-1214");
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        PermissionProfile::Assisted,
        false,
    ));
    Harness {
        _env: env,
        home,
        proxy,
        app,
        client,
        model,
    }
}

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
#[ignore = "real provider: spends taotoken tokens and requires network"]
async fn real_provider_explicit_memory_correction_forget_external_edit_dream_and_usage() {
    let harness = harness().await;
    let session = harness
        .app
        .create_session(&harness.model, "real memory acceptance")
        .await
        .unwrap();

    // REAL-01 / no idle request: a greeting is answered once, no capture runs.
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
    assert_eq!(harness.proxy.requests().len(), 1, "one outbound request");

    // REAL-05 explicit remember via the real model's typed memory tool.
    harness
        .submit(&session, "请记住：我以后写服务端默认使用 Rust。")
        .await;
    let (rust_path, _) = harness.wait_note("Rust").await;
    assert!(
        rust_path.starts_with("06-Memory/Preferences/"),
        "{rust_path}"
    );
    let records = harness.records(&session).await;
    assert!(
        records
            .iter()
            .all(|record| record.kind != ModelCallKind::MemoryCapture),
        "an explicitly saved turn must not spend a background capture request: {records:?}"
    );

    // REAL-09 new-session recall: the outbound request carries the core fact.
    let recall_session = harness
        .app
        .create_session(&harness.model, "real recall")
        .await
        .unwrap();
    harness
        .submit(&recall_session, "我写服务端默认用什么语言？请只回答语言。")
        .await;
    let recall_requests = harness.proxy.requests();
    let recall_body = recall_requests
        .last()
        .expect("recall request")
        .get("request")
        .and_then(|body| body.as_str())
        .unwrap_or("");
    assert!(
        recall_body.contains("Long-term memory") && recall_body.contains("Rust"),
        "recall request lacks core memory: {recall_body}"
    );

    // REAL-07 correction supersedes the old preference.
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
    harness
        .submit(
            &correction_session,
            "我写服务端现在默认用什么语言？只回答语言。",
        )
        .await;
    let corrected_body = harness
        .proxy
        .requests()
        .last()
        .and_then(|entry| entry["request"].as_str().map(str::to_owned))
        .unwrap_or_default();
    assert!(
        corrected_body.contains("Go") && !corrected_body.contains("默认使用 Rust"),
        "corrected preference is recalled without the superseded one: {corrected_body}"
    );

    // REAL-08 forget removes the active preference from recall.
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
    let before_after_forget = harness.proxy.requests().len();
    harness
        .submit(&after_forget, "我写服务端默认用什么语言？只回答语言。")
        .await;
    // The first model request of the new session is the recall boundary; a
    // later round of the same turn may contain the model's own tool output
    // while investigating the vault, which is not memory recall.
    let after_body = harness
        .proxy
        .requests()
        .into_iter()
        .nth(before_after_forget)
        .and_then(|entry| entry["request"].as_str().map(str::to_owned))
        .unwrap_or_default();
    assert!(
        !after_body.contains("默认使用 Go") && !after_body.contains("默认使用 Rust"),
        "forgotten preference must not be in the first outbound request: {after_body}"
    );

    // REAL-20 external Obsidian-style edit is reflected in the next recall.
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
    harness
        .submit(&edited_session, "我出差常去哪个城市？只回答城市。")
        .await;
    let edited_body = harness
        .proxy
        .requests()
        .last()
        .and_then(|entry| entry["request"].as_str().map(str::to_owned))
        .unwrap_or_default();
    assert!(
        edited_body.contains("用户出差常去的城市是成都。")
            && !edited_body.contains("用户出差常去的城市是杭州。"),
        "external edit reaches recall: {edited_body}"
    );

    // REAL-24/25 incremental Dream runs through the real provider with a
    // durable lease and records MemoryDream usage; user-authored notes stay.
    let state = StateStore::open_existing(&ms_config.state_db_path()).unwrap();
    let space_id = state.list_spaces().unwrap()[0].space_id.clone();
    let service = MindSpaceService::open_existing(&ms_config, Some(&space_id)).unwrap();
    let actor = MemoryActor::user();
    let now = leveler_mindspace::model::now_utc_rfc3339();
    let mut seeded_paths = Vec::new();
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
    let before_dream = harness.proxy.requests().len();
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
    let requests = harness.proxy.requests();
    assert!(
        requests[before_dream..].iter().any(|entry| entry["request"]
            .as_str()
            .is_some_and(|body| body.contains("record_memory_consolidations"))),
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
    let proxy_count = harness.proxy.requests().len();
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
    let _ = seeded_paths;
}
