//! Desktop/knowledge-channel memory governance commands:
//! fact-level correction and forget, archive/restore, knowledge promotion,
//! Dream control and status, and index rebuild. Each command is sent on the
//! MindSpace knowledge channel (the channel the Desktop MindSpace window
//! uses) and every outcome is asserted from the runtime's structured result
//! and the resulting Vault Markdown, never from prose.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{
    ClientCommand, CommandId, InteractiveRuntimeClient, MemoryDreamControl, RuntimeEvent,
    UiMemoryActionResult,
};
use leveler_core::SessionId;
use leveler_execution::PermissionProfile;
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, StateStore};
use leveler_model::ModelRef;
use leveler_project::Layout;

#[path = "support/isolated_env.rs"]
mod isolated_env;

struct Harness {
    _env: &'static isolated_env::IsolatedTestEnv,
    home: PathBuf,
    app: Arc<Application>,
    client: Arc<InProcessRuntimeClient>,
    channel: SessionId,
}

async fn harness() -> Harness {
    let env = isolated_env::IsolatedTestEnv::init_process("msm-memory-governance");
    let home = env.leveler_home().to_path_buf();
    std::fs::write(
        home.join("config.toml"),
        r#"
lang = "en"
default_model = "mock/m"

[providers.mock]
protocol = "openai_chat"
base_url = "http://127.0.0.1:9"
api_key = "test-only"

[models.m]
provider = "mock"
model_id = "m"
context_window = 131072

[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"
capture_enabled = false
automatic_dream_enabled = false
manual_dream_enabled = true
batch_dream_enabled = true

[mindspace]
vault_path = "mindspace/vault"
state_path = "mindspace/state"
auto_capture = false
auto_dream = false
dream_min_pending = 1
idle_secs = 3600
"#,
    )
    .unwrap();
    let workspace = env.root().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let layout = Layout::from_parts(workspace, home.join("configs"), home.join("state"));
    let app = Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let model = ModelRef::new("mock", "m");
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        PermissionProfile::Assisted,
        false,
    ));
    let channel = SessionId::new(leveler_client_protocol::mindspace::WORKSPACE_CHANNEL);
    Harness {
        _env: env,
        home,
        app,
        client,
        channel,
    }
}

impl Harness {
    fn vault(&self) -> PathBuf {
        self.home.join("mindspace/vault")
    }

    fn service(&self) -> (String, MindSpaceService) {
        let config = MindSpaceConfig::for_paths(
            self.home.join("mindspace/vault"),
            self.home.join("mindspace/state"),
        );
        let state = StateStore::open_existing(&config.state_db_path()).unwrap();
        let space_id = state.list_spaces().unwrap()[0].space_id.clone();
        let service = MindSpaceService::open_existing(&config, Some(&space_id)).unwrap();
        (space_id, service)
    }

    fn read_note(&self, path: &str) -> String {
        std::fs::read_to_string(self.vault().join(path)).unwrap()
    }

    fn content_hash(&self, path: &str) -> String {
        let (_space, service) = self.service();
        service.get_node(path).unwrap().content_hash
    }

    async fn next_action(
        rx: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
        query_id: &CommandId,
    ) -> UiMemoryActionResult {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, rx.recv()).await {
                Ok(Ok(RuntimeEvent::MemoryActionFinished {
                    query_id: Some(id),
                    result,
                })) if &id == query_id => return result,
                Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                    continue;
                }
                other => panic!("memory action did not settle: {other:?}"),
            }
        }
    }

    async fn send(&self, command: ClientCommand, query_id: &CommandId) -> UiMemoryActionResult {
        let mut rx = self.client.subscribe_session(&self.channel);
        self.client.send(command).await.unwrap();
        Self::next_action(&mut rx, query_id).await
    }

    async fn remember(&self, content: &str) -> (String, UiMemoryActionResult) {
        let query_id = CommandId::generate();
        let result = self
            .send(
                ClientCommand::RememberMemory {
                    session_id: self.channel.clone(),
                    query_id: Some(query_id.clone()),
                    content: content.to_owned(),
                },
                &query_id,
            )
            .await;
        let path = result
            .message
            .strip_prefix("Saved to memory: ")
            .unwrap_or_default()
            .to_owned();
        (path, result)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn knowledge_channel_governs_memory_through_host_authority() {
    let harness = harness().await;

    // Multi-fact note through the image of the Desktop "remember" command.
    let (path, result) = harness
        .remember("事实一：喜欢 Rust。\n事实二：住在长沙。")
        .await;
    assert!(result.ok, "{result:?}");
    assert!(path.starts_with("06-Memory/Preferences/"), "{path}");
    let note = harness.read_note(&path);
    assert!(note.contains("事实一：喜欢 Rust。"), "{note}");
    assert!(note.contains("事实二：住在长沙。"), "{note}");

    // Fact-level correction replaces exactly one line and preserves the other
    // fact, the note identity and the heading derived from the old fact.
    let query_id = CommandId::generate();
    let result = harness
        .send(
            ClientCommand::CorrectMemoryFact {
                session_id: harness.channel.clone(),
                query_id: Some(query_id.clone()),
                path: path.clone(),
                fact: "事实一：喜欢 Rust。".to_owned(),
                new_fact: "事实一：喜欢 Go。".to_owned(),
            },
            &query_id,
        )
        .await;
    assert!(result.ok, "{result:?}");
    assert_eq!(result.action, "correct_fact");
    let corrected = harness.read_note(&path);
    assert!(corrected.contains("事实一：喜欢 Go。"), "{corrected}");
    assert!(!corrected.contains("事实一：喜欢 Rust。"), "{corrected}");
    assert!(corrected.contains("事实二：住在长沙。"), "{corrected}");
    assert!(corrected.contains("# 事实一：喜欢 Go。"), "{corrected}");
    let corrected_hash = harness.content_hash(&path);

    // A fact that matches no line is a structured refusal, not a rewrite.
    let query_id = CommandId::generate();
    let result = harness
        .send(
            ClientCommand::CorrectMemoryFact {
                session_id: harness.channel.clone(),
                query_id: Some(query_id.clone()),
                path: path.clone(),
                fact: "不存在的事实".to_owned(),
                new_fact: "新事实".to_owned(),
            },
            &query_id,
        )
        .await;
    assert!(!result.ok, "{result:?}");
    assert!(result.message.contains("no fact matching"), "{result:?}");
    assert_eq!(harness.content_hash(&path), corrected_hash);

    // Fact-level forget removes only the named line; the note and the other
    // fact stay.
    let query_id = CommandId::generate();
    let result = harness
        .send(
            ClientCommand::ForgetMemoryFact {
                session_id: harness.channel.clone(),
                query_id: Some(query_id.clone()),
                scope: "global".to_owned(),
                path: path.clone(),
                content_hash: corrected_hash,
                fact: "事实二：住在长沙。".to_owned(),
            },
            &query_id,
        )
        .await;
    assert!(result.ok, "{result:?}");
    assert_eq!(result.action, "forget_fact");
    let after_fact_forget = harness.read_note(&path);
    assert!(
        after_fact_forget.contains("事实一：喜欢 Go。"),
        "{after_fact_forget}"
    );
    assert!(
        !after_fact_forget.contains("事实二：住在长沙。"),
        "{after_fact_forget}"
    );

    // Archive and restore move the lifecycle state and keep the managed
    // frontmatter aligned with the Host state.
    let query_id = CommandId::generate();
    let archived = harness
        .send(
            ClientCommand::ArchiveMemory {
                session_id: harness.channel.clone(),
                query_id: Some(query_id.clone()),
                path: path.clone(),
            },
            &query_id,
        )
        .await;
    assert!(archived.ok, "{archived:?}");
    assert_eq!(archived.action, "archive");
    let (_space, service) = harness.service();
    assert_eq!(
        service.get_node(&path).unwrap().status,
        leveler_mindspace::model::NodeStatus::Archived
    );
    assert!(harness.read_note(&path).contains("mkp_status: archived"));
    let query_id = CommandId::generate();
    let restored = harness
        .send(
            ClientCommand::RestoreMemory {
                session_id: harness.channel.clone(),
                query_id: Some(query_id.clone()),
                path: path.clone(),
            },
            &query_id,
        )
        .await;
    assert!(restored.ok, "{restored:?}");
    assert_eq!(restored.action, "restore");
    assert_eq!(
        service.get_node(&path).unwrap().status,
        leveler_mindspace::model::NodeStatus::Active
    );

    // Knowledge promotion creates the knowledge note, archives the source
    // memory and records provenance.
    let query_id = CommandId::generate();
    let promoted = harness
        .send(
            ClientCommand::PromoteMemory {
                session_id: harness.channel.clone(),
                query_id: Some(query_id.clone()),
                paths: vec![path.clone()],
                title: "已提升的偏好知识".to_owned(),
                content: "正式知识正文：用户偏好 Go。".to_owned(),
                directory: None,
            },
            &query_id,
        )
        .await;
    assert!(promoted.ok, "{promoted:?}");
    assert_eq!(promoted.action, "promote");
    assert!(
        promoted.message.contains("Promoted to knowledge:"),
        "{promoted:?}"
    );
    let knowledge_path = promoted
        .message
        .strip_prefix("Promoted to knowledge: ")
        .and_then(|rest| rest.split(" (").next())
        .unwrap_or_default()
        .to_owned();
    assert!(
        knowledge_path.starts_with("03-Knowledge/"),
        "{knowledge_path}"
    );
    let knowledge = harness.read_note(&knowledge_path);
    assert!(
        knowledge.contains("正式知识正文：用户偏好 Go。"),
        "{knowledge}"
    );
    assert_eq!(
        service.get_node(&path).unwrap().status,
        leveler_mindspace::model::NodeStatus::Archived,
        "the promoted source memory is archived"
    );

    // Dream control returns the structured state of the bound Space.
    let query_id = CommandId::generate();
    let status = harness
        .send(
            ClientCommand::ControlMemoryDream {
                session_id: harness.channel.clone(),
                query_id: Some(query_id.clone()),
                action: MemoryDreamControl::Status,
            },
            &query_id,
        )
        .await;
    assert!(status.ok, "{status:?}");
    assert_eq!(status.action, "dream_status");
    let dream = status.dream.expect("status carries structured Dream state");
    assert!(
        !dream.paused && !dream.running && !dream.cancel_requested,
        "{dream:?}"
    );

    let query_id = CommandId::generate();
    let paused = harness
        .send(
            ClientCommand::ControlMemoryDream {
                session_id: harness.channel.clone(),
                query_id: Some(query_id.clone()),
                action: MemoryDreamControl::Pause,
            },
            &query_id,
        )
        .await;
    assert!(paused.ok, "{paused:?}");
    assert!(paused.dream.expect("pause returns state").paused);
    let persisted = harness.app.memory().dream_status().await.unwrap();
    assert_eq!(persisted["paused"], serde_json::json!(true));

    let query_id = CommandId::generate();
    let resumed = harness
        .send(
            ClientCommand::ControlMemoryDream {
                session_id: harness.channel.clone(),
                query_id: Some(query_id.clone()),
                action: MemoryDreamControl::Resume,
            },
            &query_id,
        )
        .await;
    assert!(resumed.ok, "{resumed:?}");
    assert!(!resumed.dream.expect("resume returns state").paused);

    let query_id = CommandId::generate();
    let cancelled = harness
        .send(
            ClientCommand::ControlMemoryDream {
                session_id: harness.channel.clone(),
                query_id: Some(query_id.clone()),
                action: MemoryDreamControl::Cancel,
            },
            &query_id,
        )
        .await;
    assert!(cancelled.ok, "{cancelled:?}");
    assert!(
        cancelled.message.contains("nothing to cancel"),
        "{cancelled:?}"
    );
    assert!(cancelled.dream.is_some(), "{cancelled:?}");

    // Rebuilding the derived index is a Host action with its own outcome.
    let query_id = CommandId::generate();
    let reindexed = harness
        .send(
            ClientCommand::ReindexMemory {
                session_id: harness.channel.clone(),
                query_id: Some(query_id.clone()),
            },
            &query_id,
        )
        .await;
    assert!(reindexed.ok, "{reindexed:?}");
    assert_eq!(reindexed.action, "reindex");
    assert!(!reindexed.message.trim().is_empty(), "{reindexed:?}");
}
