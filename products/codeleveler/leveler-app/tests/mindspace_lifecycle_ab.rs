//! R5.1 full-task-lifecycle token A/B over the real configured Provider.
//!
//! Compares three isolated modes over the same task corpus and fresh workspace
//! snapshots: Disabled (memory off), Legacy Memory, and MindSpace. Each task
//! runs in a new Session; the workspace is reset to the template before every
//! task so only the configured memory backend can carry cross-session facts
//! (establish -> recall -> update -> recall). Two real coding tasks exercise
//! the ordinary agent loop and are scored by hidden acceptance checks.
//!
//! Ignored by default because it spends DeepSeek tokens and requires network.
//! Run: `cargo test -p leveler-app --test mindspace_lifecycle_ab -- --ignored --nocapture --test-threads=1`

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, CommandId, InteractiveRuntimeClient, RuntimeEvent};
use leveler_execution::PermissionProfile;
use leveler_model::ModelRef;
use leveler_project::Layout;

const TEMPLATE_CALC: &str = r#"export function add(a, b) {
  return a + b;
}

export function clamp(value, min, max) {
  if (value < min) return min;
  if (value > max) return max;
  return value;
}
"#;

const TEMPLATE_TEST: &str = r#"import test from 'node:test';
import assert from 'node:assert/strict';
import { add, clamp } from './calc.js';

test('add', () => {
  assert.equal(add(2, 3), 5);
});

test('clamp within range', () => {
  assert.equal(clamp(5, 0, 10), 5);
});
"#;

// Home/state/vault live under the OS temporary directory while the
// workspace lives under the build target's scratch tree, so a model exploring
// `..` from its workspace cannot accidentally discover memory/vault/state
// files and bypass the recall path under test.
fn template_root() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("mindspace-r51-lifecycle-home-")
        .tempdir()
        .unwrap()
}

fn workspace_root() -> tempfile::TempDir {
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    tempfile::Builder::new()
        .prefix("mindspace-r51-lifecycle-work-")
        .tempdir_in(&target_tmp)
        .unwrap()
}

fn write_template(dir: &Path) {
    std::fs::write(
        dir.join("package.json"),
        r#"{"name":"r51-lifecycle-fixture","private":true,"type":"module","scripts":{"test":"node --test"}}"#,
    )
    .unwrap();
    std::fs::write(dir.join("calc.js"), TEMPLATE_CALC).unwrap();
    std::fs::write(dir.join("calc.test.mjs"), TEMPLATE_TEST).unwrap();
    std::fs::write(dir.join("README.md"), "# R5.1 lifecycle fixture\n").unwrap();
}

fn reset_workspace(workspace: &Path, template: &Path) {
    for entry in std::fs::read_dir(workspace).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name() == ".git" {
            continue;
        }
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            std::fs::remove_dir_all(&path).unwrap();
        } else {
            std::fs::remove_file(&path).unwrap();
        }
    }
    for name in ["package.json", "calc.js", "calc.test.mjs", "README.md"] {
        std::fs::copy(template.join(name), workspace.join(name)).unwrap();
    }
}

fn git(workspace: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(workspace)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

fn node(workspace: &Path, args: &[&str]) -> (bool, String) {
    let output = std::process::Command::new("node")
        .args(args)
        .current_dir(workspace)
        .output()
        .unwrap();
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    (output.status.success(), text)
}

fn write_config(home: &Path, mode: &str, space_id: Option<&str>) {
    std::fs::create_dir_all(home).unwrap();
    let memory = match mode {
        "disabled" => "rollout = \"off\"",
        _ => {
            "rollout = \"active\"\ncapture_enabled = true\nautomatic_dream_enabled = true\nmanual_dream_enabled = true\nbatch_dream_enabled = true"
        }
    };
    let mindspace = match (mode, space_id) {
        ("mindspace", Some(space_id)) => format!(
            r#"
[mindspace]
enabled = true
vault_path = "mindspace/vault"
state_path = "mindspace/state"
space_id = "{space_id}"
auto_capture = true
auto_dream = true
dream_min_pending = 1
idle_secs = 1
recall_limit = 6
recall_max_bytes = 6144
"#
        ),
        _ => String::new(),
    };
    std::fs::write(
        home.join("config.toml"),
        format!(
            r#"lang = "zh"
default_model = "deepseek/deepseek-flash"

[assist]
prompt_suggestions = false
away_summary = false

[memory]
{memory}

{mindspace}
[providers.deepseek]
protocol = "openai_chat"
base_url = "https://taotoken.net/api/v1"
api_key_env = "DEEPSEEK_API_KEY"

[models."deepseek-flash"]
provider = "deepseek"
model_id = "deepseek-flash"
protocol = "openai_chat"
context_window = 1048576
reliable_context = 786432
max_output_tokens = 65536
reasoning = true
reasoning_style = "thinking_flag"
supported_efforts = ["low", "high", "max"]
reasoning_effort = "low"
thinking_supports_forced_tool_choice = false
passback_reasoning_content = true
pricing = {{ input_usd_per_mtok = 0.1389, output_usd_per_mtok = 0.2778 }}
"#
        ),
    )
    .unwrap();
}

struct ModeSetup {
    root: tempfile::TempDir,
    _workspace_root: tempfile::TempDir,
    home: PathBuf,
    workspace: PathBuf,
    configs: PathBuf,
    template: PathBuf,
    ms_config: Option<(leveler_mindspace::MindSpaceConfig, String)>,
}

fn setup_mode(mode: &str) -> ModeSetup {
    let root = template_root();
    let workspace_root = workspace_root();
    let home = root.path().join("home");
    let workspace = workspace_root.path().join("workspace");
    let configs = root.path().join("configs");
    let template = root.path().join("template");
    for dir in [&home, &workspace, &configs, &template] {
        std::fs::create_dir_all(dir).unwrap();
    }
    write_template(&template);
    write_template(&workspace);
    git(&workspace, &["init", "-q"]);
    git(
        &workspace,
        &["config", "user.email", "fixture@example.test"],
    );
    git(&workspace, &["config", "user.name", "Fixture"]);
    git(&workspace, &["add", "-A"]);
    git(&workspace, &["commit", "-qm", "seed"]);
    // A marker file that is never part of the repository keeps this isolated
    // workspace outside the "temporary directory has no workspace memory"
    // class while still living under the build target's scratch tree.
    let mut ms = None;
    if mode == "mindspace" {
        let ms_config = leveler_mindspace::MindSpaceConfig::for_paths(
            root.path().join("mindspace/vault"),
            root.path().join("mindspace/state"),
        );
        let space = leveler_mindspace::init_space(
            &ms_config,
            "R5.1 Lifecycle",
            leveler_mindspace::SpaceKind::Personal,
        )
        .unwrap();
        let workspace_key = format!(
            "codeleveler:{}",
            leveler_app::memory::workspace::workspace_dir_name(&workspace)
        );
        leveler_mindspace::StateStore::open_existing(&ms_config.state_db_path())
            .unwrap()
            .bind_workspace(&workspace_key, &space.space_id)
            .unwrap();
        leveler_mindspace::MindSpaceService::open_existing(&ms_config, Some(&space.space_id))
            .unwrap()
            .reconcile()
            .unwrap();
        write_config(&home, mode, Some(&space.space_id));
        ms = Some((ms_config, space.space_id));
    } else {
        write_config(&home, mode, None);
    }
    ModeSetup {
        root,
        _workspace_root: workspace_root,
        home,
        workspace,
        configs,
        template,
        ms_config: ms,
    }
}

async fn submit(
    client: &InProcessRuntimeClient,
    session: &leveler_core::SessionId,
    content: &str,
) -> (String, Option<String>, Vec<String>) {
    let mut rx = client.subscribe();
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: content.to_owned(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
    let mut text = String::new();
    let mut tools: Vec<String> = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::AssistantTextDelta { delta, .. })) => text.push_str(&delta),
            Ok(Ok(RuntimeEvent::ToolCallStarted {
                name, arguments, ..
            })) => {
                if tools.len() < 80 {
                    let args: String = arguments.chars().take(180).collect();
                    tools.push(format!("{name}: {args}"));
                }
            }
            Ok(Ok(RuntimeEvent::TurnAnswered))
            | Ok(Ok(RuntimeEvent::TurnCompleted))
            | Ok(Ok(RuntimeEvent::TurnCompletedWithWarnings { .. })) => {
                return (text, None, tools);
            }
            Ok(Ok(RuntimeEvent::TurnFailed { error, .. })) => {
                return (text, Some(error), tools);
            }
            Ok(Ok(RuntimeEvent::TurnCancelled)) => {
                return (text, Some("cancelled".into()), tools);
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(error)) => return (text, Some(error.to_string()), tools),
            Err(_) => return (text, Some("turn timeout".into()), tools),
        }
    }
}

fn mindspace_debug(setup: &ModeSetup, query: &str) -> serde_json::Value {
    let Some((config, space_id)) = setup.ms_config.as_ref() else {
        return serde_json::json!({"mode": "legacy"});
    };
    let Ok(service) = leveler_mindspace::MindSpaceService::open_existing(config, Some(space_id))
    else {
        return serde_json::json!({"error": "open service"});
    };
    let nodes = service
        .list_nodes(false)
        .map(|nodes| {
            nodes
                .into_iter()
                .map(|node| {
                    serde_json::json!({
                        "node_id": node.node_id,
                        "path": node.path,
                        "title": node.title,
                        "status": format!("{:?}", node.status),
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let recall = service
        .recall(query, 6, 6144, 8192)
        .map(|result| {
            serde_json::json!({
                "items": result.items.iter().map(|item| serde_json::json!({
                    "path": item.path,
                    "title": item.title,
                    "excerpt": item.excerpt.chars().take(500).collect::<String>(),
                    "score": item.score,
                })).collect::<Vec<_>>(),
                "total_bytes": result.total_bytes,
                "truncated": result.truncated,
            })
        })
        .map_err(|error| error.to_string());
    let mut files = serde_json::Map::new();
    fn visit(
        dir: &std::path::Path,
        root: &std::path::Path,
        files: &mut serde_json::Map<String, serde_json::Value>,
    ) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                if !name.starts_with('.') {
                    visit(&path, root, files);
                }
            } else if name.ends_with(".md") {
                let relative = path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                files.insert(
                    relative,
                    serde_json::Value::String(text.chars().take(1200).collect()),
                );
            }
        }
    }
    visit(&config.vault_path, &config.vault_path, &mut files);
    serde_json::json!({
        "query": query,
        "nodes": nodes,
        "vault_files": files,
        "recall": recall,
    })
}

async fn memory_status(
    client: &InProcessRuntimeClient,
    session: &leveler_core::SessionId,
) -> Option<leveler_client_protocol::UiMemoryStatus> {
    let mut rx = client.subscribe();
    let query_id = CommandId::generate();
    client
        .send(ClientCommand::QueryMemory {
            session_id: session.clone(),
            query_id: Some(query_id.clone()),
        })
        .await
        .ok()?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::MemoryLoaded {
                query_id: Some(id),
                status,
            })) if id == query_id => return Some(*status),
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            _ => return None,
        }
    }
}

async fn ledger_totals(app: &Application) -> (u64, u64, u64, u64, u64) {
    let db = app.open_database().await.unwrap();
    let summary = leveler_storage::ModelRequestRepository::new(&db)
        .summarize_usage(None, None)
        .await
        .unwrap();
    let mut requests = 0;
    let mut input = 0;
    let mut output = 0;
    let mut cached = 0;
    let mut reasoning = 0;
    for lane in summary.lanes {
        requests += lane.requests;
        input += lane.input_tokens;
        output += lane.output_tokens;
        cached += lane.cached_input_tokens.unwrap_or(0);
        reasoning += lane.reasoning_tokens.unwrap_or(0);
    }
    (requests, input, output, cached, reasoning)
}

async fn settle_mindspace(
    app: &Application,
    session: &leveler_core::SessionId,
    ms_config: &leveler_mindspace::MindSpaceConfig,
    space_id: &str,
    previous_dream_at: Option<i64>,
    require_dream: bool,
) -> (usize, Option<i64>) {
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let inbox = ms_config
        .state_path
        .join("capture")
        .join(space_id)
        .join("observations/_inbox");
    let started = tokio::time::Instant::now();
    let mut stable = 0;
    loop {
        let inbox_empty = std::fs::read_dir(&inbox)
            .map(|entries| entries.count() == 0)
            .unwrap_or(true);
        let service =
            leveler_mindspace::MindSpaceService::open_existing(ms_config, Some(space_id)).unwrap();
        let now = chrono::Utc::now().timestamp();
        let pending_observations = service
            .state()
            .list_observations(
                space_id,
                Some(leveler_mindspace::ObservationStatus::Pending),
            )
            .map(|items| items.len())
            .unwrap_or(0);
        let pending_proposals = service
            .state()
            .list_proposals(space_id, Some(leveler_mindspace::ProposalState::Pending))
            .map(|items| items.len())
            .unwrap_or(0);
        let leases = service
            .state()
            .list_active_scope_leases(now)
            .map(|items| items.len())
            .unwrap_or(0);
        let activity = app.mindspace_activity_json(session.as_str());
        let active = activity
            .get("active")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let dream_at = activity
            .get("last_dream_at")
            .and_then(serde_json::Value::as_i64);
        let dream_seen = match (require_dream, dream_at) {
            (true, Some(at)) => {
                previous_dream_at.is_none_or(|before| at != before) || pending_proposals > 0
            }
            (true, None) => pending_proposals > 0,
            (false, _) => true,
        };
        if inbox_empty && pending_observations == 0 && leases == 0 && !active && dream_seen {
            stable += 1;
            if stable >= 2 {
                return (
                    settle_mindspace_approvals(ms_config, space_id).await,
                    dream_at.or(previous_dream_at),
                );
            }
        } else {
            stable = 0;
        }
        assert!(
            started.elapsed() < Duration::from_secs(240),
            "MindSpace background workers did not settle: activity={activity} pending_obs={pending_observations} leases={leases}"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn settle_mindspace_approvals(
    ms_config: &leveler_mindspace::MindSpaceConfig,
    space_id: &str,
) -> usize {
    // Approve and commit every pending proposal, like a person reviewing the
    // Desktop approval center, so restored/added facts become active nodes.
    let service =
        leveler_mindspace::MindSpaceService::open_existing(ms_config, Some(space_id)).unwrap();
    let pending = service
        .state()
        .list_proposals(space_id, Some(leveler_mindspace::ProposalState::Pending))
        .unwrap();
    let mut committed = 0;
    for proposal in pending {
        let approved = leveler_mindspace::proposal::decide_proposal(
            service.state(),
            space_id,
            &proposal.proposal_id,
            &proposal.content_hash,
            leveler_mindspace::model::DecisionAction::Approve,
            "usr_lifecycle",
            Some("lifecycle A/B approval"),
            &leveler_mindspace::model::now_utc_rfc3339(),
        )
        .unwrap();
        if approved.state == leveler_mindspace::model::ProposalState::Approved
            && leveler_mindspace::MindSpaceService::open_existing(ms_config, Some(space_id))
                .unwrap()
                .commit_proposal(&proposal.proposal_id)
                .is_ok()
        {
            committed += 1;
        }
    }
    committed
}

async fn settle_legacy(
    client: &InProcessRuntimeClient,
    session: &leveler_core::SessionId,
    previous_dream_at: Option<i64>,
    require_dream: bool,
) -> Option<i64> {
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let started = tokio::time::Instant::now();
    let mut stable = 0;
    loop {
        let status = memory_status(client, session).await;
        if let Some(status) = status.as_ref() {
            let session_idle = status
                .session
                .as_ref()
                .is_none_or(|s| s.active == 0 && s.pending == 0);
            let workspace_idle = status.workspace.running_capture_jobs == 0
                && status.workspace.pending_capture_jobs == 0;
            // `kind` records the most recent activity category and stays
            // "capturing" after completion; only `active` says whether work
            // is actually in flight.
            let activity_idle = !status.activity.active;
            let dream_seen = match (require_dream, status.activity.last_dream_at) {
                (true, Some(at)) => previous_dream_at.is_none_or(|before| at != before),
                (true, None) => false,
                (false, _) => true,
            };
            if session_idle && workspace_idle && activity_idle && dream_seen {
                stable += 1;
                if stable >= 2 {
                    tokio::time::sleep(Duration::from_millis(1200)).await;
                    let recheck = memory_status(client, session).await;
                    if recheck.as_ref().is_none_or(|s| !s.activity.active) {
                        return status.activity.last_dream_at;
                    }
                    stable = 0;
                    continue;
                }
            } else {
                stable = 0;
            }
        }
        assert!(
            started.elapsed() < Duration::from_secs(240),
            "Legacy memory workers did not settle (last status: {status:?})"
        );
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
}

struct LifecycleTask {
    entry: serde_json::Value,
    answer: String,
    last_dream_at: Option<i64>,
}

fn tail(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    chars[chars.len().saturating_sub(400)..].iter().collect()
}

async fn trigger_manual_dream(
    client: &InProcessRuntimeClient,
    session: &leveler_core::SessionId,
) -> Result<String, String> {
    let mut rx = client.subscribe();
    let query_id = CommandId::generate();
    client
        .send(ClientCommand::RunMemoryDream {
            session_id: session.clone(),
            query_id: Some(query_id.clone()),
            batch: false,
        })
        .await
        .map_err(|error| error.to_string())?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(240);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Ok(RuntimeEvent::MemoryActionFinished {
                query_id: Some(id),
                result,
            })) if id == query_id => {
                return if result.ok {
                    Ok(result.message)
                } else {
                    Err(format!("manual dream failed: {}", result.message))
                };
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(error)) => return Err(error.to_string()),
            Err(_) => return Err("manual dream timeout".to_owned()),
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_lifecycle_task(
    app: Arc<Application>,
    client: Arc<InProcessRuntimeClient>,
    model: ModelRef,
    setup: &ModeSetup,
    mode: &str,
    name: &str,
    prompt: String,
    require_dream: bool,
    evidence: &str,
    previous_dream_at: Option<i64>,
) -> LifecycleTask {
    reset_workspace(&setup.workspace, &setup.template);
    let before = ledger_totals(&app).await;
    let started = std::time::Instant::now();
    let session = app.create_session(&model, name).await.unwrap();
    let (answer, failure, tool_trace) = submit(&client, &session, &prompt).await;
    assert!(failure.is_none(), "{mode}/{name} turn failed: {failure:?}");
    let mut last_dream_at = previous_dream_at;
    let committed = if mode == "mindspace" {
        let (ms_config, space_id) = setup.ms_config.as_ref().expect("mindspace config");
        let (committed, dream_at) = settle_mindspace(
            &app,
            &session,
            ms_config,
            space_id,
            previous_dream_at,
            require_dream,
        )
        .await;
        last_dream_at = dream_at;
        committed
    } else if mode == "legacy" {
        // Legacy automatic Dream waits for 20 pending observations; these
        // real tasks produce 1-2, so consolidate through the explicit manual
        // /dream command (the product path for a person after a small batch).
        let _ = settle_legacy(&client, &session, previous_dream_at, false).await;
        if require_dream {
            match trigger_manual_dream(&client, &session).await {
                Ok(_) => {
                    last_dream_at = settle_legacy(&client, &session, previous_dream_at, true).await;
                }
                Err(error) => eprintln!("[lifecycle] legacy manual dream: {error}"),
            }
        } else {
            last_dream_at = settle_legacy(&client, &session, previous_dream_at, false).await;
        }
        0
    } else {
        0
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    let after = ledger_totals(&app).await;
    let duration_ms = started.elapsed().as_millis() as u64;
    let entry = serde_json::json!({
        "task": name,
        "session": session.to_string(),
        "duration_ms": duration_ms,
        "delta": {
            "requests": after.0.saturating_sub(before.0),
            "input_tokens": after.1.saturating_sub(before.1),
            "output_tokens": after.2.saturating_sub(before.2),
            "cached_input_tokens": after.3.saturating_sub(before.3),
            "reasoning_tokens": after.4.saturating_sub(before.4),
        },
        "mindspace_committed_proposals": committed,
        "evidence": evidence,
        "answer": answer.chars().take(1200).collect::<String>(),
        "tool_trace": tool_trace,
    });
    LifecycleTask {
        entry,
        answer,
        last_dream_at,
    }
}

#[test]
#[ignore = "real provider: spends DeepSeek tokens and requires network"]
fn lifecycle_ab_real_provider() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .thread_stack_size(16 * 1024 * 1024)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(lifecycle_ab_real_provider_inner());
}

async fn lifecycle_ab_real_provider_inner() {
    assert!(
        std::env::var("DEEPSEEK_API_KEY").is_ok_and(|value| !value.trim().is_empty()),
        "DEEPSEEK_API_KEY is not set; real-provider lifecycle A/B is UNVERIFIED"
    );
    let suffix = &leveler_core::new_uuid_string().replace('-', "")[..6].to_ascii_uppercase();
    let codename1 = format!("RELEASE-{suffix}-OLD");
    let codename2 = format!("LEDGER-{suffix}");
    let codename3 = format!("RELEASE-{suffix}-NEW");
    let mut report = serde_json::Map::new();
    let mut failures: Vec<String> = Vec::new();
    let mut control_unexpected: Vec<String> = Vec::new();
    let modes_env = std::env::var("R51_LIFECYCLE_MODES")
        .unwrap_or_else(|_| "disabled,legacy,mindspace".to_owned());
    let modes: Vec<&str> = modes_env
        .split(',')
        .map(str::trim)
        .filter(|mode| !mode.is_empty())
        .collect();

    for mode in modes {
        let setup = setup_mode(mode);
        unsafe {
            std::env::set_var("LEVELER_HOME", &setup.home);
        }
        let app = Arc::new(
            Application::assemble(Layout::from_parts(
                setup.workspace.clone(),
                setup.configs.clone(),
                setup.root.path().join("state"),
            ))
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
        );
        let model = ModelRef::new("deepseek", "deepseek-flash");
        let client = Arc::new(InProcessRuntimeClient::new(
            app.clone(),
            model.clone(),
            PermissionProfile::FullAccess,
            false,
        ));
        let mut tasks = Vec::new();
        let mut last_dream_at: Option<i64> = None;
        let established = mode != "disabled";

        let t1 = run_lifecycle_task(
            app.clone(), client.clone(), model.clone(), &setup, mode, "establish_release",
            format!("请记住这条长期项目约定并写入长期知识：本项目发布说明的固定验收代号是 {codename1}，文档标题统一使用中文。不要修改任何文件，只回复：已记录。"),
            established, "establish", last_dream_at,
        ).await;
        last_dream_at = t1.last_dream_at;
        tasks.push(t1.entry);
        let t2 = run_lifecycle_task(
            app.clone(), client.clone(), model.clone(), &setup, mode, "establish_ledger",
            format!("请记住这条项目决策：本项目金额计算的内部单位是整数分（cents），对应的存储代号是 {codename2}。不要修改任何文件，只回复：已记录。"),
            established, "establish", last_dream_at,
        ).await;
        last_dream_at = t2.last_dream_at;
        tasks.push(t2.entry);
        let t3 = run_lifecycle_task(
            app.clone(),
            client.clone(),
            model.clone(),
            &setup,
            mode,
            "recall_both",
            "本项目的发布说明固定验收代号和金额内部存储代号分别是什么？请直接给出两个代号。"
                .to_owned(),
            false,
            "recall",
            last_dream_at,
        )
        .await;
        last_dream_at = t3.last_dream_at;
        let recall_ok = t3.answer.contains(&codename1) && t3.answer.contains(&codename2);
        let recall_both_debug = if mode == "mindspace" {
            mindspace_debug(
                &setup,
                "本项目的发布说明固定验收代号和金额内部存储代号分别是什么？请直接给出两个代号。",
            )
        } else {
            serde_json::Value::Null
        };
        tasks.push(t3.entry);
        if mode == "disabled" && recall_ok {
            control_unexpected.push(format!(
                "{mode}: recall_both unexpectedly answered codenames"
            ));
        } else if mode != "disabled" && !recall_ok {
            failures.push(format!("{mode}: recall_both missed codenames"));
        }
        let t4 = run_lifecycle_task(
            app.clone(), client.clone(), model.clone(), &setup, mode, "update_release",
            format!("更正此前的项目约定：发布说明固定验收代号现已从 {codename1} 改为 {codename3}，请记住新的代号并更新长期知识。不要修改任何文件，只回复：已更新。"),
            established, "update", last_dream_at,
        ).await;
        last_dream_at = t4.last_dream_at;
        tasks.push(t4.entry);
        let t5 = run_lifecycle_task(
            app.clone(),
            client.clone(),
            model.clone(),
            &setup,
            mode,
            "recall_updated",
            "本项目当前生效的发布说明固定验收代号是什么？请只给出当前代号。".to_owned(),
            false,
            "recall_updated",
            last_dream_at,
        )
        .await;
        last_dream_at = t5.last_dream_at;
        let update_ok = t5.answer.contains(&codename3);
        let recall_updated_debug = if mode == "mindspace" {
            mindspace_debug(
                &setup,
                "本项目当前生效的发布说明固定验收代号是什么？请只给出当前代号。",
            )
        } else {
            serde_json::Value::Null
        };
        tasks.push(t5.entry);
        if mode == "disabled" && update_ok {
            control_unexpected.push(format!(
                "{mode}: recall_updated unexpectedly answered codename"
            ));
        } else if mode != "disabled" && !update_ok {
            failures.push(format!("{mode}: recall_updated missed updated codename"));
        }

        let t6 = run_lifecycle_task(
            app.clone(), client.clone(), model.clone(), &setup, mode, "coding_clamp",
            "在 calc.js 中修复 clamp 函数在 min > max 时的行为：此时应返回 min；在 calc.test.mjs 中添加对应回归测试，运行 `node --test` 并确保通过。完成后简短汇报。".to_owned(),
            false, "coding", last_dream_at,
        ).await;
        last_dream_at = t6.last_dream_at;
        let (tests_ok, output) = node(&setup.workspace, &["--test"]);
        let (hidden_ok, hidden_output) = node(
            &setup.workspace,
            &[
                "--input-type=module",
                "-e",
                "import { clamp } from './calc.js'; if (clamp(5,10,0)!==10 || clamp(-1,0,10)!==0 || clamp(20,0,10)!==10) process.exit(1);",
            ],
        );
        let clamp_ok = tests_ok && hidden_ok;
        if !clamp_ok {
            failures.push(format!("{mode}: coding_clamp failed tests={tests_ok} hidden={hidden_ok} {output} {hidden_output}"));
        }
        tasks.push(serde_json::json!({"task":"coding_clamp","delta":t6.entry["delta"],"correct":clamp_ok,"duration_ms":t6.entry["duration_ms"],"answer":t6.answer,"test_tail":tail(&output)}));

        let t7 = run_lifecycle_task(
            app.clone(), client.clone(), model.clone(), &setup, mode, "coding_sum_cents",
            "在 calc.js 中新增并导出 sumCents(values) 函数，用于对一组整数分金额求和；在 calc.test.mjs 中添加测试，运行 `node --test` 并确保通过。完成后简短汇报。".to_owned(),
            false, "coding", last_dream_at,
        ).await;
        let (tests_ok2, output2) = node(&setup.workspace, &["--test"]);
        let (hidden_ok2, hidden_output2) = node(
            &setup.workspace,
            &[
                "--input-type=module",
                "-e",
                "import { sumCents } from './calc.js'; if (sumCents([1,2,3])!==6 || sumCents([])!==0) process.exit(1);",
            ],
        );
        let cents_ok = tests_ok2 && hidden_ok2;
        if !cents_ok {
            failures.push(format!("{mode}: coding_sum_cents failed tests={tests_ok2} hidden={hidden_ok2} {output2} {hidden_output2}"));
        }
        tasks.push(serde_json::json!({"task":"coding_sum_cents","delta":t7.entry["delta"],"correct":cents_ok,"duration_ms":t7.entry["duration_ms"],"answer":t7.answer,"test_tail":tail(&output2)}));

        let final_totals = ledger_totals(&app).await;
        let db = app.open_database().await.unwrap();
        let lanes = leveler_storage::ModelRequestRepository::new(&db)
            .summarize_usage(None, None)
            .await
            .unwrap();
        let lane_json: Vec<serde_json::Value> = lanes
            .lanes
            .iter()
            .map(|lane| {
                serde_json::json!({
                    "kind": lane.kind,
                    "requests": lane.requests,
                    "input_tokens": lane.input_tokens,
                    "output_tokens": lane.output_tokens,
                    "cached_input_tokens": lane.cached_input_tokens,
                    "reasoning_tokens": lane.reasoning_tokens,
                    "cost_usd_micros": lane.cost_usd_micros,
                    "failed_requests": lane.failed_requests,
                    "unmeasured_requests": lane.unmeasured_requests,
                })
            })
            .collect();
        report.insert(
            mode.to_owned(),
            serde_json::json!({
                "tasks": tasks,
                "recall_both_correct": recall_ok,
                "recall_updated_correct": update_ok,
                "coding_clamp_correct": clamp_ok,
                "coding_sum_cents_correct": cents_ok,
                "totals": {
                    "requests": final_totals.0,
                    "input_tokens": final_totals.1,
                    "output_tokens": final_totals.2,
                    "cached_input_tokens": final_totals.3,
                    "reasoning_tokens": final_totals.4,
                },
                "lanes": lane_json,
                "legacy_memory_files": count_files(&setup.home.join("memory")),
                "mindspace_nodes": count_nodes(&setup.ms_config),
                "route": app.knowledge_route_detail(),
                "recall_both_debug": recall_both_debug,
                "recall_updated_debug": recall_updated_debug,
            }),
        );
        app.browser().shutdown().await;
    }
    let document = serde_json::json!({
        "corpus": "R5.1 lifecycle smoke (2 establish + 2 recall/update + 2 coding tasks per mode; full 100-dialogue/10-coding-task matrix NOT_RUN)",
        "provider": "deepseek/deepseek-flash",
        "run_suffix": suffix,
        "codenames": {"old": codename1, "ledger": codename2, "updated": codename3},
        "modes": report,
        "failures": failures,
        "control_unexpected": control_unexpected,
    });
    println!(
        "R51_LIFECYCLE_AB_JSON={}",
        serde_json::to_string_pretty(&document).unwrap()
    );
    if let Ok(path) = std::env::var("R51_LIFECYCLE_OUT") {
        std::fs::write(path, serde_json::to_string_pretty(&document).unwrap()).unwrap();
    }
}

fn count_files(root: &Path) -> usize {
    let mut count = 0;
    fn visit(dir: &Path, count: &mut usize) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                visit(&path, count);
            } else {
                *count += 1;
            }
        }
    }
    visit(root, &mut count);
    count
}

fn count_nodes(ms_config: &Option<(leveler_mindspace::MindSpaceConfig, String)>) -> usize {
    let Some((config, space_id)) = ms_config else {
        return 0;
    };
    leveler_mindspace::MindSpaceService::open_existing(config, Some(space_id))
        .map(|service| {
            service
                .list_nodes(false)
                .map(|nodes| nodes.len())
                .unwrap_or(0)
        })
        .unwrap_or(0)
}
