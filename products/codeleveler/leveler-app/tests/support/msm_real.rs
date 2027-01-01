//! Shared real-provider test setup. The validation runner owns the isolated
//! directory and the recording proxy so even failed tests leave a ledger.

use std::path::PathBuf;
use std::sync::Arc;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_execution::PermissionProfile;
use leveler_model::ModelRef;
use leveler_project::Layout;

fn required_path(variable: &str) -> PathBuf {
    let value = std::env::var_os(variable).unwrap_or_else(|| panic!("missing {variable}"));
    let path = PathBuf::from(value);
    assert!(path.is_absolute(), "{variable} must be an absolute path");
    path
}

pub struct Harness {
    pub home: PathBuf,
    pub app: Arc<Application>,
    pub client: Arc<InProcessRuntimeClient>,
    pub model: ModelRef,
    wire: PathBuf,
}

impl Harness {
    pub fn init_workspace(&self) {
        use leveler_mindspace::{MindSpaceConfig, SpaceKind, StateStore, init_space};
        let config = MindSpaceConfig::for_paths(
            self.home.join("mindspace/vault"),
            self.home.join("mindspace/state"),
        );
        let space = init_space(&config, "Acceptance", SpaceKind::Personal).unwrap();
        let repo = self.home.parent().unwrap().parent().unwrap().join("repo");
        let key = leveler_app::memory::workspace::workspace_dir_name(&repo);
        StateStore::open_existing(&config.state_db_path())
            .unwrap()
            .bind_workspace(&format!("codeleveler:{key}"), &space.space_id)
            .unwrap();
        assert_eq!(self.app.knowledge_backend(), "mindspace");
    }

    pub fn new() -> Self {
        let root = required_path("LEVELER_MSM_RUN_DIR").canonicalize().unwrap();
        let case = root.join("msm");
        let home = case.join("home/.leveler");
        let wire = required_path("LEVELER_MSM_WIRE");
        assert_eq!(required_path("HOME"), case.join("home"));
        assert_eq!(required_path("LEVELER_HOME"), home);
        assert_eq!(home.canonicalize().unwrap(), home);
        assert!(
            home.read_dir().unwrap().next().is_none(),
            "LEVELER_HOME must be fresh"
        );
        let repo = case.join("repo");
        std::fs::create_dir(&repo).unwrap();
        leveler_test_support::git::init_repo(&repo);
        std::fs::write(repo.join("README.md"), "# Acceptance fixture\n").unwrap();
        leveler_test_support::git::run(&repo, &["add", "README.md"]);
        leveler_test_support::git::run(&repo, &["commit", "-qm", "seed"]);
        let config = std::fs::read_to_string(required_path("LEVELER_MSM_CONFIG")).unwrap();
        let mut source = config
            .parse::<toml::Table>()
            .expect("invalid fixture configuration");
        source.retain(|key, _| {
            matches!(
                key,
                "providers" | "models" | "default_model" | "thinking" | "lang"
            )
        });
        for provider in source["providers"].as_table().unwrap().values() {
            let url = provider["base_url"].as_str().unwrap();
            let port = url
                .strip_prefix("http://127.0.0.1:")
                .and_then(|tail| tail.split('/').next())
                .and_then(|raw| raw.parse::<u16>().ok());
            assert!(
                port.is_some_and(|value| value != 0),
                "an isolated recording proxy is required"
            );
        }
        let memory = r#"
[memory]
rollout = "active"

[mindspace]
enabled = true
vault_path = "mindspace/vault"
state_path = "mindspace/state"
auto_capture = true
auto_dream = true
"#;
        std::fs::write(
            home.join("config.toml"),
            format!("{}{memory}", toml::to_string(&source).unwrap()),
        )
        .unwrap();
        let layout = Layout::from_parts(repo, home.join("configs"), home.join("state"));
        let app = Arc::new(
            Application::assemble(layout)
                .unwrap()
                .with_collaboration(leveler_agent::CollaborationMode::Chat),
        );
        let model = app
            .configured_default_model()
            .expect("configured default model");
        assert!(app.model_refs().contains(&model));
        let client = Arc::new(InProcessRuntimeClient::new(
            app.clone(),
            model.clone(),
            PermissionProfile::Assisted,
            false,
        ));
        Self {
            home,
            app,
            client,
            model,
            wire,
        }
    }

    pub fn requests(&self) -> Vec<String> {
        std::fs::read_to_string(&self.wire)
            .expect("read recording proxy log")
            .lines()
            .map(|line| {
                let value: serde_json::Value =
                    serde_json::from_str(line).expect("wire request JSON");
                value.to_string()
            })
            .collect()
    }

    /// Select the first request for the user turn, never a later round
    /// containing the assistant's own words or an unrelated background call.
    pub fn first_turn(&self, from: usize, question: &str) -> String {
        self.requests()
            .into_iter()
            .skip(from)
            .find(|request| request.contains(question))
            .expect("missing first user request")
    }
}
