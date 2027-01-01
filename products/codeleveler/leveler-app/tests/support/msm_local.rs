//! One isolated application per integration-test process. All HTTP
//! exchanges go to a local scripted server.
use std::path::PathBuf;
use std::sync::Arc;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_core::SessionId;
use leveler_execution::PermissionProfile;
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::MockServer;

#[path = "isolated_env.rs"]
mod isolated_env;

pub(super) struct LocalApp {
    pub home: PathBuf,
    pub app: Arc<Application>,
    pub client: Arc<InProcessRuntimeClient>,
    pub server: MockServer,
    pub session: SessionId,
}

pub(super) async fn local_app(prefix: &str) -> LocalApp {
    let env = isolated_env::IsolatedTestEnv::init_process(prefix);
    let home = env.leveler_home().to_path_buf();
    std::fs::write(
        home.join("config.toml"),
        r#"
lang = "en"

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
dream_min_pending = 1
idle_secs = 3600
recall_limit = 5
recall_max_bytes = 4096
"#,
    )
    .unwrap();
    let workspace = env.root().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(home.join("configs/providers")).unwrap();
    std::fs::create_dir_all(home.join("configs/models")).unwrap();
    let server = MockServer::start(vec![]).await;
    std::fs::write(
        home.join("configs/providers/mock.yaml"),
        format!(
            "id: mock\nprotocol: openai_chat\nbase_url: {}\n",
            server.base_url()
        ),
    )
    .unwrap();
    std::fs::write(
        home.join("configs/models/m.yaml"),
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
    let layout = Layout::from_parts(workspace.clone(), home.join("configs"), home.join("state"));
    let app = Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let model = ModelRef::new("mock", "m");
    let session = app.create_session(&model, prefix).await.unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        PermissionProfile::Assisted,
        false,
    ));
    LocalApp {
        home,
        app,
        client,
        server,
        session,
    }
}
