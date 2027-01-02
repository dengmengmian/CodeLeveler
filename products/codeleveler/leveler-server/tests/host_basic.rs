//! P1 host integration: startup, token auth, discovery, readiness, home lock,
//! ready file and drain admission.

use std::path::{Path, PathBuf};
use std::time::Duration;

use leveler_client_protocol::PermissionProfile;
use leveler_core::EnvSnapshot;
use leveler_project::Layout;
use leveler_server::config::{ServerConfig, ServerOptions};
use leveler_server::host::{ServerHost, ShutdownOutcome};
use reqwest::StatusCode;
use serde_json::Value;

const READ_TOKEN: &str = "reader-token-aaaaaaaaaaaaaaaaaaaaaaaa";
const WRITE_TOKEN: &str = "write-token-bbbbbbbbbbbbbbbbbbbbbbbbb";
const ADMIN_TOKEN: &str = "admin-token-cccccccccccccccccccccccc";

struct Fixture {
    _tmp: tempfile::TempDir,
    home_path: PathBuf,
    repo: PathBuf,
    env: EnvSnapshot,
    layout: Layout,
}

fn fixture() -> Fixture {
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
        _tmp: tmp,
        home_path,
        repo,
        env,
        layout,
    }
}

fn write_tokens(home: &Path) {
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

fn config_for(fx: &Fixture, listen: &str, ready_file: Option<PathBuf>) -> ServerConfig {
    ServerConfig::resolve(
        ServerOptions {
            listen: Some(listen.into()),
            token_file: Some(fx.home_path.join("secrets/tokens.json")),
            model: None,
            mode: Some(PermissionProfile::Assisted),
            allow_full_access: false,
            auto_approve: false,
            deny_network: false,
            shutdown_grace_secs: Some(2),
            ready_file,
        },
        &fx.env,
    )
    .unwrap()
}

fn free_addr() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    format!("127.0.0.1:{}", listener.local_addr().unwrap().port())
}

async fn start(fx: &Fixture, ready_file: Option<PathBuf>) -> ServerHost {
    write_tokens(&fx.home_path);
    ServerHost::start(
        fx.layout.clone(),
        config_for(fx, &free_addr(), ready_file),
        fx.env.clone(),
    )
    .await
    .expect("server host starts")
}

async fn wait_readyz(client: &reqwest::Client, base: &str) -> Value {
    for _ in 0..100 {
        let response = client.get(format!("{base}/readyz")).send().await.unwrap();
        if response.status() == StatusCode::OK {
            return response.json().await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("server never became ready");
}

#[tokio::test]
async fn health_and_ready_are_public_and_discovery_requires_a_token() {
    let fx = fixture();
    let host = start(&fx, None).await;
    let base = format!("http://{}", host.listen_addr);
    let client = reqwest::Client::new();

    let health = client.get(format!("{base}/healthz")).send().await.unwrap();
    assert_eq!(health.status(), StatusCode::OK);
    assert_eq!(health.json::<Value>().await.unwrap()["status"], "ok");

    let ready = wait_readyz(&client, &base).await;
    assert_eq!(ready["status"], "ready");
    assert_eq!(ready["checks"]["listening"], true);
    assert_eq!(ready["checks"]["ownership"], true);
    assert_eq!(ready["checks"]["recovery"], "settled");
    assert_eq!(ready["checks"]["draining"], false);
    assert_eq!(ready["model"]["configured"], false);

    let unauthorized = client.get(format!("{base}/v1/info")).send().await.unwrap();
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
    assert!(unauthorized.headers().contains_key("x-request-id"));
    let body = unauthorized.json::<Value>().await.unwrap();
    assert_eq!(body["error"]["code"], "unauthorized");
    assert!(body["request_id"].as_str().unwrap().starts_with("srv-"));
    assert!(!body.to_string().contains(READ_TOKEN));

    let bad_token = client
        .get(format!("{base}/v1/info"))
        .bearer_auth("not-a-real-token-not-a-real-token-not-a-real-token")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_token.status(), StatusCode::UNAUTHORIZED);

    // The fallback for an unknown path also requires authentication.
    let unknown_unauth = client
        .get(format!("{base}/v1/unknown"))
        .send()
        .await
        .unwrap();
    assert_eq!(unknown_unauth.status(), StatusCode::UNAUTHORIZED);

    let info = client
        .get(format!("{base}/v1/info"))
        .bearer_auth(READ_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(info.status(), StatusCode::OK);
    assert_eq!(
        info.headers().get("x-codeleveler-api-version").unwrap(),
        "1"
    );
    let info_body = info.json::<Value>().await.unwrap();
    assert_eq!(info_body["api_version"], "v1");
    assert_eq!(info_body["server"]["draining"], false);
    assert_eq!(info_body["runtime"]["runtime_id"], host.runtime_id);
    assert!(info_body["runtime"]["idle_eviction"].is_null());
    let rendered = info_body.to_string();
    for secret in [READ_TOKEN, WRITE_TOKEN, ADMIN_TOKEN, "tokens.json"] {
        assert!(
            !rendered.contains(secret),
            "info leaked {secret}: {rendered}"
        );
    }
    assert!(!rendered.contains(&fx.home_path.display().to_string()));

    let capabilities = client
        .get(format!("{base}/v1/capabilities"))
        .bearer_auth(READ_TOKEN)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(capabilities["features"]["sessions"], true);
    assert_eq!(capabilities["features"]["events_sse"], true);
    assert_eq!(capabilities["features"]["direct_execution"], false);
    assert_eq!(capabilities["features"]["terminal"], false);
    assert_eq!(capabilities["features"]["full_access_allowed"], false);
    assert_eq!(capabilities["features"]["auto_approve"], false);
    assert_eq!(capabilities["protocol"]["major"], 1);

    let models = client
        .get(format!("{base}/v1/models"))
        .bearer_auth(READ_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(models.status(), StatusCode::OK);
    assert_eq!(
        models.json::<Value>().await.unwrap()["models"],
        Value::Array(vec![])
    );

    let workspace = client
        .get(format!("{base}/v1/workspace"))
        .bearer_auth(READ_TOKEN)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        workspace["root"],
        fx.repo.canonicalize().unwrap().display().to_string()
    );
    assert_eq!(workspace["exists"], true);
    assert_eq!(workspace["is_repo"], false);

    let unknown = client
        .get(format!("{base}/v1/unknown"))
        .bearer_auth(READ_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        unknown.json::<Value>().await.unwrap()["error"]["code"],
        "not_found"
    );
}

#[tokio::test]
async fn ready_file_has_no_token_and_second_instance_on_same_home_is_refused() {
    let fx = fixture();
    write_tokens(&fx.home_path);
    let ready_path = fx.repo.join("ready.json");
    let host = ServerHost::start(
        fx.layout.clone(),
        config_for(&fx, &free_addr(), Some(ready_path.clone())),
        fx.env.clone(),
    )
    .await
    .unwrap();
    let ready = std::fs::read_to_string(&ready_path).unwrap();
    let json: Value = serde_json::from_str(&ready).unwrap();
    assert_eq!(json["runtime_id"], host.runtime_id);
    assert!(json["listen"].as_str().unwrap().starts_with("127.0.0.1:"));
    assert!(json["build"].is_object());
    assert!(!ready.contains(READ_TOKEN) && !ready.contains("token"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&ready_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    let second = ServerHost::start(
        fx.layout.clone(),
        config_for(&fx, &free_addr(), None),
        fx.env.clone(),
    )
    .await;
    let error = match second {
        Ok(_) => panic!("second instance on the same home must fail"),
        Err(error) => error.to_string(),
    };
    assert!(
        error.contains("already owns this LEVELER_HOME") || error.contains("cannot start server"),
        "{error}"
    );
}

#[tokio::test]
async fn drain_refuses_new_work_but_keeps_status_reads_available() {
    let fx = fixture();
    let base_host = start(&fx, None).await;
    let base = format!("http://{}", base_host.listen_addr);
    let client = reqwest::Client::new();
    wait_readyz(&client, &base).await;

    base_host.begin_drain().await.unwrap();

    let ready = client.get(format!("{base}/readyz")).send().await.unwrap();
    assert_eq!(ready.status(), StatusCode::SERVICE_UNAVAILABLE);
    let ready_body = ready.json::<Value>().await.unwrap();
    assert_eq!(ready_body["status"], "not_ready");
    assert_eq!(ready_body["checks"]["draining"], true);
    assert_eq!(ready_body["reasons"], serde_json::json!(["draining"]));

    // New work (including routes not yet implemented) is refused with
    // draining, not hidden behind 404/405.
    let create = client
        .post(format!("{base}/v1/sessions"))
        .bearer_auth(WRITE_TOKEN)
        .header("idempotency-key", "drain-create-1")
        .json(&serde_json::json!({"goal": "x"}))
        .send()
        .await
        .unwrap();
    assert_eq!(create.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        create.json::<Value>().await.unwrap()["error"]["code"],
        "draining"
    );

    // Status queries stay available while draining.
    let info = client
        .get(format!("{base}/v1/info"))
        .bearer_auth(READ_TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(info.status(), StatusCode::OK);
    assert_eq!(
        info.json::<Value>().await.unwrap()["server"]["draining"],
        true
    );

    let mut host = base_host;
    let drained = host.wait_for_quiescence(Duration::from_secs(2)).await;
    assert!(drained, "idle runtime should drain immediately");
    let outcome = host.finalize_shutdown(true).await.unwrap();
    assert_eq!(outcome, ShutdownOutcome::Drained);
}

#[tokio::test]
async fn home_lock_rejects_shared_home_across_workspaces() {
    let fx = fixture();
    let host = start(&fx, None).await;
    // A different workspace with the same home must still be refused.
    let other_repo = fx._tmp.path().join("other-repo");
    std::fs::create_dir_all(&other_repo).unwrap();
    let other_layout = Layout::resolve_with_environment(other_repo, None, &fx.env);
    let second = ServerHost::start(
        other_layout,
        config_for(&fx, &free_addr(), None),
        fx.env.clone(),
    )
    .await;
    assert!(
        second.is_err(),
        "same home lock must reject a second instance"
    );
    drop(host);
}
