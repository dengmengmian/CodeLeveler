//! Real built-binary MindSpace R2 product acceptance on a live local daemon.
//!
//! Ignored by default because it spends real provider tokens and starts real
//! processes. Run with a real provider key in the environment:
//! `cargo test -p leveler-cli --test mindspace_real_product -- --ignored --nocapture --test-threads=1`

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_local_transport::{CollaborationMode, CreateSessionRequest, LocalSocketRuntimeClient};
use leveler_mindspace::model::ProposalState;
use leveler_mindspace::{MindSpaceConfig, MindSpaceService};
use leveler_test_support::ManagedChild;

const MODEL_REF: &str = "deepseek/deepseek-flash";

struct Environment {
    _temp: tempfile::TempDir,
    home: PathBuf,
    config: PathBuf,
    repo: PathBuf,
    vault: PathBuf,
    state: PathBuf,
}

impl Environment {
    fn new() -> Self {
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
        std::fs::write(repo.join("tracked.txt"), "before").unwrap();
        Self {
            _temp: temp,
            vault: home.join("mindspace/vault"),
            state: home.join("mindspace/state"),
            home,
            config,
            repo,
        }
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

    fn run_cli(&self, args: &[&str]) -> serde_json::Value {
        let output = self.command().args(args).output().unwrap();
        assert!(
            output.status.success(),
            "leveler {args:?} failed: stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "not JSON ({error}): {}",
                String::from_utf8_lossy(&output.stdout)
            )
        })
    }

    fn write_config(&self, space_id: &str) {
        std::fs::write(
            self.home.join("config.toml"),
            format!(
                r#"
lang = "zh"
default_model = "{MODEL_REF}"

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
auto_capture = true
auto_dream = true
dream_min_pending = 1
idle_secs = 120
recall_limit = 6
recall_max_bytes = 6144

[update]
auto_update = false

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
"#
            ),
        )
        .unwrap();
    }

    fn serve(&self) -> (ManagedChild, PathBuf) {
        let ready = self.home.join("ready.json");
        let stderr = self.home.join("daemon-stderr.txt");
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
        assert_eq!(sockets.len(), 1, "one runtime socket");
        sockets[0].clone()
    }
}

async fn wait_ready(path: &Path, child: &mut ManagedChild) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if path.exists() {
            return;
        }
        if let Some(status) = child.try_wait().unwrap() {
            let stderr = path.with_file_name("daemon-stderr.txt");
            panic!(
                "daemon exited before ready ({status}); stderr={}",
                std::fs::read_to_string(stderr).unwrap_or_default()
            );
        }
        assert!(Instant::now() < deadline, "daemon never became ready");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn create_session(client: &LocalSocketRuntimeClient, goal: &str) -> leveler_core::SessionId {
    client
        .create_session(CreateSessionRequest {
            request_id: None,
            collaboration: CollaborationMode::Chat,
            workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
            approval_policy: leveler_client_protocol::ApprovalPolicy::AutoApprove,
            goal: goal.to_owned(),
            model: None,
            mode: leveler_client_protocol::PermissionProfile::Assisted,
            permission_contract: None,
        })
        .await
        .unwrap()
        .session
        .id
}

async fn submit_and_collect(
    client: &LocalSocketRuntimeClient,
    session: &leveler_core::SessionId,
    content: &str,
    budget: Duration,
) -> (String, String) {
    let mut events = client.subscribe_session(session);
    client
        .send(ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: content.to_owned(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let deadline = Instant::now() + budget;
    let mut text = String::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(left, events.recv()).await {
            Ok(Ok(RuntimeEvent::AssistantTextDelta { delta, .. })) => text.push_str(&delta),
            Ok(Ok(RuntimeEvent::TurnAnswered)) | Ok(Ok(RuntimeEvent::TurnCompleted)) => {
                return (text, "answered".into());
            }
            Ok(Ok(RuntimeEvent::TurnFailed { error, .. })) => {
                return (text, format!("failed: {error}"));
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(error)) => return (text, format!("closed: {error}")),
            Err(_) => return (text, "timeout".into()),
        }
    }
}

#[test]
#[ignore = "real product acceptance: needs DEEPSEEK_API_KEY and spends tokens"]
fn real_binary_daemon_mindspace_capture_dream_cli_commit_and_recall() {
    leveler_test_support::bounded_test(
        "real_binary_daemon_mindspace_capture_dream_cli_commit_and_recall",
        Duration::from_secs(420),
        || async {
            assert!(
                std::env::var("DEEPSEEK_API_KEY").is_ok_and(|value| !value.trim().is_empty()),
                "DEEPSEEK_API_KEY is not set; real product acceptance is UNVERIFIED"
            );
            let env = Environment::new();
            let vault = env.vault.to_string_lossy().into_owned();
            let state = env.state.to_string_lossy().into_owned();
            let init = env.run_cli(&[
                "mindspace",
                "init",
                "--vault",
                &vault,
                "--state",
                &state,
                "--name",
                "Real Product R2",
                "--kind",
                "project",
                "--json",
            ]);
            let space_id = init["space_id"].as_str().unwrap().to_owned();
            env.write_config(&space_id);

            let (mut daemon, ready) = env.serve();
            wait_ready(&ready, &mut daemon).await;
            let client = LocalSocketRuntimeClient::connect(&env.socket())
                .await
                .unwrap();
            let session = create_session(&client, "mindspace real product").await;
            let codename = format!(
                "ORCHID-{}",
                &leveler_core::new_uuid_string().replace('-', "")[..12].to_ascii_uppercase()
            );
            let prompt = format!(
                "Remember this long-term project fact: the R2 real product verification codename \
                 is {codename}. The verification command is `cargo test -p mindspace_real --product`. \
                 Preserve the full codename {codename} character-for-character when recording it. \
                 Briefly confirm."
            );
            let (_, outcome) =
                submit_and_collect(&client, &session, &prompt, Duration::from_secs(180)).await;
            assert_eq!(outcome, "answered", "first real turn failed: {outcome}");

            let ms_config = MindSpaceConfig::for_paths(env.vault.clone(), env.state.clone());
            let deadline = Instant::now() + Duration::from_secs(180);
            let inbox = env
                .state
                .join("capture")
                .join(&space_id)
                .join("observations/_inbox");
            let proposals = loop {
                let archived = std::fs::read_dir(&inbox)
                    .map(|entries| entries.count() == 0)
                    .unwrap_or(false);
                if archived
                    && let Ok(service) =
                        MindSpaceService::open_existing(&ms_config, Some(&space_id))
                    && let Ok(proposals) = service.state().list_proposals(&space_id, None)
                    && !proposals.is_empty()
                {
                    break proposals;
                }
                assert!(
                    Instant::now() < deadline,
                    "daemon never produced and settled a MindSpace proposal"
                );
                tokio::time::sleep(Duration::from_millis(300)).await;
            };
            let service = MindSpaceService::open_existing(&ms_config, Some(&space_id)).unwrap();
            let mut committed = false;
            let mut committed_path: Option<String> = None;
            let mut seen = Vec::new();
            for proposal in proposals {
                let current = proposal.clone();
                if current.state == ProposalState::Pending {
                    let approved = env.run_cli(&[
                        "mindspace",
                        "proposals",
                        "approve",
                        &current.proposal_id,
                        "--hash",
                        &current.content_hash,
                        "--vault",
                        &vault,
                        "--state",
                        &state,
                        "--space",
                        &space_id,
                        "--json",
                    ]);
                    assert_eq!(approved["state"], "approved");
                }
                if current.state == ProposalState::Approved
                    || current.state == ProposalState::Pending
                {
                    let commit = env.run_cli(&[
                        "mindspace",
                        "proposals",
                        "commit",
                        &current.proposal_id,
                        "--vault",
                        &vault,
                        "--state",
                        &state,
                        "--space",
                        &space_id,
                        "--json",
                    ]);
                    let mut has_codename = false;
                    if commit["outcome"] == "applied" {
                        let refreshed = service
                            .state()
                            .get_proposal(&space_id, &current.proposal_id)
                            .unwrap()
                            .unwrap();
                        has_codename = refreshed.changes.iter().any(|change| match change {
                            leveler_mindspace::model::Change::WriteNode {
                                content, path, ..
                            } => {
                                if content.contains(&codename) {
                                    committed_path = Some(path.clone());
                                }
                                content.contains(&codename)
                            }
                            _ => false,
                        });
                        if has_codename {
                            committed = true;
                            break;
                        }
                    }
                    seen.push(format!(
                        "{} kind={} state={} risk={} commit={} codename={}",
                        current.proposal_id,
                        current.kind.as_str(),
                        current.state.as_str(),
                        current.risk.as_str(),
                        commit["outcome"],
                        has_codename
                    ));
                }
            }
            assert!(
                committed,
                "real daemon proposal carrying the codename was not committed: {seen:?}"
            );
            let committed_path = committed_path.expect("committed path");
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
                "en generated node uses English system directory: {committed_path}"
            );
            let filename = std::path::Path::new(&committed_path)
                .file_name()
                .unwrap()
                .to_string_lossy();
            assert!(
                filename.is_ascii(),
                "en generated filename is ASCII/English (config zh overridden by LEVELER_LANG=en): {committed_path}"
            );

            let recall = service.recall(&codename, 6, 2000, 6144).unwrap();
            assert!(
                recall
                    .items
                    .iter()
                    .any(|item| item.excerpt.contains(&codename)),
                "committed real product node is not recallable: {recall:?}"
            );

            let second = create_session(&client, "mindspace real recall").await;
            let (answer, outcome) = submit_and_collect(
                &client,
                &second,
                "What is this project's R2 real product verification codename? Reply with the single codename only.",
                Duration::from_secs(180),
            )
            .await;
            assert_eq!(outcome, "answered", "second real turn failed: {outcome}");
            assert!(
                answer.contains(&codename),
                "a fresh daemon session did not receive MindSpace recall: {answer}"
            );
            assert!(
                !env.home.join("memory").exists(),
                "real product MindSpace run must not create legacy memory"
            );
            drop(daemon);

            // R5 real-product closure: provider usage accounting by lane, a
            // consistent backup/restore of the real committed knowledge, and
            // controlled cutover rollback/re-apply on the persisted config.
            let layout = leveler_project::Layout::ephemeral(
                env.repo.clone(),
                Some(env.config.clone()),
                &env.home,
            );
            let db_path = layout.database_path();
            assert!(db_path.is_file(), "runtime ledger missing at {db_path:?}");
            let db = leveler_storage::Database::connect_read_only(&db_path)
                .await
                .unwrap();
            let lanes = leveler_storage::ModelRequestRepository::new(&db)
                .summarize_by_kind()
                .await
                .unwrap();
            println!(
                "R5_REAL_USAGE_LANES={}",
                serde_json::to_string(&lanes).unwrap()
            );
            let lane_names: Vec<&str> = lanes.iter().map(|lane| lane.kind.as_str()).collect();
            assert!(
                lane_names.contains(&"round"),
                "real usage ledger must account agent rounds: {lanes:?}"
            );
            assert!(
                lanes.iter().any(|lane| lane.requests > 0),
                "real usage ledger has no calls: {lanes:?}"
            );
            let service = MindSpaceService::open_existing(&ms_config, Some(&space_id)).unwrap();
            let created =
                leveler_mindspace::backup::create_backup(&ms_config, Some(&space_id)).unwrap();
            println!("R5_REAL_BACKUP_ID={}", created.backup_id);
            let verified = leveler_mindspace::backup::verify_backup(
                &ms_config.backup_dir(),
                &created.backup_id,
            )
            .unwrap();
            assert!(verified.valid, "{verified:?}");
            let restore_dir = env.home.join("r5-restored");
            let restored_config =
                MindSpaceConfig::for_paths(restore_dir.join("vault"), restore_dir.join("state"));
            let options = leveler_mindspace::backup::RestoreOptions::default();
            let preflight = leveler_mindspace::backup::restore_preflight(
                &restored_config,
                &ms_config.backup_dir(),
                &created.backup_id,
                &options,
            )
            .unwrap();
            assert!(preflight.ok, "{preflight:?}");
            let restored = leveler_mindspace::backup::restore_backup(
                &restored_config,
                &ms_config.backup_dir(),
                &created.backup_id,
                &options,
            )
            .unwrap();
            assert!(restored.state_db_ok && restored.state_space_present);
            let restored_service =
                MindSpaceService::open_existing(&restored_config, Some(&space_id)).unwrap();
            restored_service.reconcile().unwrap();
            let restored_hits = restored_service.recall(&codename, 6, 2000, 6144).unwrap();
            assert!(
                restored_hits
                    .items
                    .iter()
                    .any(|item| item.excerpt.contains(&codename)),
                "restored backup must recall the real codename: {restored_hits:?}"
            );
            let original_nodes = service.list_nodes(false).unwrap().len();
            let restored_nodes = restored_service.list_nodes(false).unwrap().len();
            assert_eq!(restored_nodes, original_nodes);

            let rolled = env.run_cli(&["mindspace", "cutover", "rollback", "--json"]);
            assert_eq!(rolled["status"], "rolled_back", "{rolled}");
            assert!(env.vault.join("03-Knowledge").is_dir());
            assert!(env.state.join("state.sqlite").is_file());
            assert!(!env.home.join("memory").exists());
            let reapplied = env.run_cli(&["mindspace", "cutover", "apply", "--json"]);
            assert_eq!(reapplied["status"], "applied", "{reapplied}");
            let backend = env.run_cli(&["mindspace", "cutover", "status", "--json"]);
            assert_eq!(backend["backend"], "mindspace", "{backend}");
            assert!(!env.home.join("memory").exists());
        },
    );
}
