#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use leveler_client_protocol::PermissionProfile;
use leveler_core::EnvSnapshot;
use leveler_project::Layout;
use leveler_server::config::{ServerConfig, ServerOptions};
use leveler_server::host::ServerHost;
use reqwest::StatusCode;
use serde_json::Value;

pub const READ_TOKEN: &str = "reader-token-aaaaaaaaaaaaaaaaaaaaaaaa";
pub const WRITE_TOKEN: &str = "write-token-bbbbbbbbbbbbbbbbbbbbbbbbb";
pub const ADMIN_TOKEN: &str = "admin-token-cccccccccccccccccccccccc";

pub struct Fixture {
    pub tmp: tempfile::TempDir,
    pub home_path: PathBuf,
    pub repo: PathBuf,
    pub env: EnvSnapshot,
    pub layout: Layout,
    pub allow_full_access: bool,
}

pub struct Running {
    pub host: ServerHost,
    pub base: String,
    pub client: reqwest::Client,
}

pub fn free_addr() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    format!("127.0.0.1:{}", listener.local_addr().unwrap().port())
}

pub fn fixture() -> Fixture {
    let tmp = tempfile::Builder::new()
        .prefix("lvl-srv-")
        .tempdir_in("/tmp")
        .unwrap();
    let home_path = tmp.path().join("home");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(repo.join("configs/providers")).unwrap();
    std::fs::create_dir_all(repo.join("configs/models")).unwrap();
    let home_value = home_path.to_string_lossy().into_owned();
    let env = EnvSnapshot::new(
        vec![("LEVELER_HOME".into(), home_value.into())],
        tmp.path().to_path_buf(),
        tmp.path().to_path_buf(),
    );
    let layout = Layout::resolve_with_environment(repo.clone(), None, &env);
    Fixture {
        tmp,
        home_path,
        repo,
        env,
        layout,
        allow_full_access: false,
    }
}

pub fn write_tokens(home: &Path) {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt as _;
    let secrets = home.join("secrets");
    std::fs::create_dir_all(&secrets).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&secrets, std::fs::Permissions::from_mode(0o700)).unwrap();
    let body = serde_json::json!({"tokens": [
        {"name": "reader", "scopes": ["read"], "token": READ_TOKEN},
        {"name": "writer", "scopes": ["read", "write"], "token": WRITE_TOKEN},
        {"name": "root", "scopes": ["admin"], "token": ADMIN_TOKEN},
    ]});
    let path = secrets.join("tokens.json");
    std::fs::write(&path, serde_json::to_vec_pretty(&body).unwrap()).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// Write a minimal config.toml with a keyless mock provider serving `base_url`.
pub fn write_mock_config(home: &Path, base_url: &str) {
    std::fs::create_dir_all(home).unwrap();
    let text = format!(
        r#"default_model = "mock/m"

[providers.mock]
base_url = "{base_url}"

[models."m"]
provider = "mock"
model_id = "mock-model"
context_window = 131072
reliable_context = 65536
max_output_tokens = 2048
streaming = true
tool_calling = true
parallel_tool_calls = false
structured_output = true
vision = false
reasoning = false

[models."m2"]
provider = "mock"
model_id = "mock-model-2"
context_window = 131072
reliable_context = 65536
max_output_tokens = 2048
streaming = true
tool_calling = true
parallel_tool_calls = false
structured_output = true
vision = false
reasoning = false
"#
    );
    std::fs::write(home.join("config.toml"), text).unwrap();
}

pub fn write_empty_config(home: &Path) {
    std::fs::create_dir_all(home).unwrap();
    std::fs::write(home.join("config.toml"), "").unwrap();
}

pub fn config_for(fx: &Fixture, listen: &str) -> ServerConfig {
    ServerConfig::resolve(
        ServerOptions {
            listen: Some(listen.into()),
            token_file: Some(fx.home_path.join("secrets/tokens.json")),
            model: None,
            mode: Some(PermissionProfile::Assisted),
            allow_full_access: fx.allow_full_access,
            auto_approve: false,
            deny_network: false,
            shutdown_grace_secs: Some(2),
            ready_file: None,
        },
        &fx.env,
    )
    .unwrap()
}

pub async fn start_fixture(fx: &Fixture) -> Running {
    write_tokens(&fx.home_path);
    let host = ServerHost::start(
        fx.layout.clone(),
        config_for(fx, &free_addr()),
        fx.env.clone(),
    )
    .await
    .expect("server host starts");
    let base = format!("http://{}", host.listen_addr);
    let client = reqwest::Client::new();
    for _ in 0..100 {
        if let Ok(response) = client.get(format!("{base}/readyz")).send().await
            && response.status() == StatusCode::OK
        {
            return Running { host, base, client };
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("server never became ready");
}

pub async fn create_session(run: &Running, key: &str, goal: &str) -> Value {
    let response = run
        .client
        .post(format!("{}/v1/sessions", run.base))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", key)
        .json(&serde_json::json!({"goal": goal}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::CREATED,
        "{}",
        response.text().await.unwrap()
    );
    response.json().await.unwrap()
}

pub async fn snapshot(run: &Running, session_id: &str) -> Value {
    let response = run
        .client
        .get(format!("{}/v1/sessions/{session_id}", run.base))
        .bearer_auth(READ_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    response.json().await.unwrap()
}

pub async fn wait_snapshot<F>(run: &Running, session_id: &str, mut predicate: F) -> Value
where
    F: FnMut(&Value) -> bool,
{
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let snap = snapshot(run, session_id).await;
        if predicate(&snap) {
            return snap;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "snapshot did not reach condition: {snap}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
