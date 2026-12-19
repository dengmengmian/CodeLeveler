//! Real-provider dogfood for secret custody through a whole business task.
//!
//! One first message carries two synthetic credentials and three pictures.
//! The client hands both values over as captures (the TUI review's Capture
//! choice). The model must use the token to fetch a proof from a local service
//! that checks the real `Authorization` header, save the proof, and never see
//! the value: the broker writes it into `.env`, and the shell command reads it
//! from the environment.
//!
//! Ignored by default because it spends real tokens:
//!
//! ```text
//! cargo test -p leveler-app --test secret_custody_dogfood_real -- --ignored --nocapture
//! ```

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::secret::SecretCapture;
use leveler_client_protocol::{
    AttachmentRef, ClientCommand, InteractiveRuntimeClient, RuntimeEvent, UiMessage,
};
use leveler_execution::PermissionProfile;
use leveler_model::ModelRef;
use leveler_project::Layout;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const TIMEOUT: Duration = Duration::from_secs(900);

const RED_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAEAAAABACAIAAAAlC+aJAAAAT0lEQVR42u3PQQkAAAgEsEty/UMZxgi+hcEKLNO+FgEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQGBywLPLIEA68ZURwAAAABJRU5ErkJggg==";
const GREEN_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAEAAAABACAIAAAAlC+aJAAAAT0lEQVR42u3PQQkAAAgEsEtiEmMb0Ai+hcEKLDX9WgQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQELgssLuDxkc9q0wAAAABJRU5ErkJggg==";
const BLUE_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAEAAAABACAIAAAAlC+aJAAAAUElEQVR42u3PQQkAAAgEsItjCPunMIwRfAuDFViq57UICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICFwWNr8BLd0L6TYAAAAASUVORK5CYII=";

fn write_config(home: &std::path::Path) {
    std::fs::create_dir_all(home).unwrap();
    std::fs::write(
        home.join("config.toml"),
        r#"
default_model = "deepseek/deepseek-v4.1-flash-1017"
lang = "zh"

[providers.deepseek]
protocol = "openai_chat"
base_url = "https://taotoken.net/api/v1"
api_key_env = "DEEPSEEK_API_KEY"
timeouts = { connect_seconds = 20, request_seconds = 600, idle_stream_seconds = 180 }

[models."deepseek-v4.1-flash-1017"]
provider = "deepseek"
model_id = "deepseek-v4.1-flash-1017"
protocol = "openai_chat"
context_window = 1048576
reliable_context = 786432
max_output_tokens = 65536
parallel_tool_calls = true
max_parallel_tool_calls = 1
reasoning = true
reasoning_style = "thinking_flag"
supported_efforts = ["low", "high", "max"]
reasoning_effort = "low"
vision = true
thinking_supports_forced_tool_choice = false
passback_reasoning_content = true
"#,
    )
    .unwrap();
}

fn isolate_global_config(home: &std::path::Path) {
    unsafe {
        std::env::set_var("LEVELER_HOME", home);
    }
}

/// A tiny HTTP service that only answers `/proof` when the request carries the
/// exact bearer token. The test observes the real header the host sent.
async fn spawn_proof_service(
    token: String,
    nonce: String,
) -> (u16, Arc<AtomicBool>, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = Arc::new(AtomicBool::new(false));
    let flag = served.clone();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut buffer = vec![0u8; 8192];
            let read = stream.read(&mut buffer).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&buffer[..read]).to_string();
            // The header name and scheme are case-insensitive; the token value
            // is exact. Keeping the value exact is what makes the 200 real.
            let expected = format!("Bearer {token}");
            let authorized = request.lines().any(|line| {
                let Some((name, value)) = line.split_once(':') else {
                    return false;
                };
                name.trim().eq_ignore_ascii_case("authorization") && value.trim() == expected
            });
            let (status, body) = if authorized {
                flag.store(true, Ordering::SeqCst);
                ("200 OK", nonce.as_str())
            } else {
                ("401 Unauthorized", "denied")
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });
    (port, served, handle)
}

struct Fixture {
    app: Arc<Application>,
    client: Arc<InProcessRuntimeClient>,
    session: leveler_core::SessionId,
    repo: tempfile::TempDir,
    _home: tempfile::TempDir,
}

async fn fixture() -> Fixture {
    assert!(
        std::env::var("DEEPSEEK_API_KEY").is_ok_and(|v| !v.trim().is_empty()),
        "DEEPSEEK_API_KEY must carry the gateway key"
    );
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    isolate_global_config(home.path());
    write_config(home.path());
    std::fs::create_dir_all(repo.path().join("configs")).unwrap();
    std::fs::create_dir_all(repo.path().join("state")).unwrap();
    leveler_test_support::git::init_repo(repo.path());
    std::fs::write(repo.path().join(".gitignore"), ".env\n").unwrap();
    std::fs::write(repo.path().join("seed.txt"), "seed\n").unwrap();
    leveler_test_support::git::run(repo.path(), &["add", "-A"]);
    leveler_test_support::git::run(repo.path(), &["commit", "-qm", "seed"]);

    let app = Arc::new(
        Application::assemble(Layout::from_parts(
            repo.path().to_path_buf(),
            repo.path().join("configs"),
            repo.path().join("state"),
        ))
        .unwrap(),
    );
    let model = ModelRef::new("deepseek", "deepseek-v4.1-flash-1017");
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model.clone(),
        PermissionProfile::FullAccess,
        false,
    ));
    let session = app
        .create_session_with_collaboration(
            &model,
            "secret custody dogfood",
            PermissionProfile::FullAccess,
            leveler_agent::CollaborationMode::Chat,
        )
        .await
        .unwrap();
    Fixture {
        app,
        client,
        session,
        repo,
        _home: home,
    }
}

async fn add_picture(
    fixture: &Fixture,
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    name: &str,
    data: &str,
) -> AttachmentRef {
    fixture
        .client
        .send(ClientCommand::AddAttachmentData {
            session_id: fixture.session.clone(),
            name: name.to_string(),
            data_base64: data.to_string(),
        })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, events.recv()).await {
            Ok(Ok(RuntimeEvent::AttachmentAdded { attachment, .. })) => return attachment,
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {}
            other => panic!("no attachment event: {other:?}"),
        }
    }
}

#[derive(Debug)]
struct Facts {
    text: String,
    tool_names: Vec<String>,
    user_message: Option<UiMessage>,
    terminal: Option<String>,
    failure: Option<String>,
}

async fn run_turn(
    fixture: &Fixture,
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    command: ClientCommand,
) -> Facts {
    fixture.client.send(command).await.expect("accepted");
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    let mut facts = Facts {
        text: String::new(),
        tool_names: Vec::new(),
        user_message: None,
        terminal: None,
        failure: None,
    };
    while tokio::time::Instant::now() < deadline && facts.terminal.is_none() {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, events.recv()).await {
            Ok(Ok(event)) => match event {
                RuntimeEvent::ToolCallStarted { name, .. } => facts.tool_names.push(name),
                RuntimeEvent::AssistantTextDelta { delta, .. } => facts.text.push_str(&delta),
                RuntimeEvent::UserMessageAdded { message } => facts.user_message = Some(message),
                RuntimeEvent::TurnCompleted => facts.terminal = Some("completed".into()),
                RuntimeEvent::TurnCompletedWithWarnings { reason, .. } => {
                    facts.terminal = Some(format!("warnings: {reason}"))
                }
                RuntimeEvent::TurnCompletedPartiallyUnverified { requirements } => {
                    facts.terminal = Some(format!("partial: {requirements:?}"))
                }
                RuntimeEvent::TurnAnswered => facts.terminal = Some("answered".into()),
                RuntimeEvent::TurnIncomplete { reason, .. }
                | RuntimeEvent::TurnBlocked { reason, .. } => {
                    facts.terminal = Some(format!("stopped: {reason}"))
                }
                RuntimeEvent::TurnFailed { error, .. } => {
                    facts.failure = Some(error);
                    facts.terminal = Some("failed".into());
                }
                RuntimeEvent::TurnCancelled => facts.terminal = Some("cancelled".into()),
                // A real person would answer the agent's question. This test
                // plays that person, so a clarification does not stall the
                // run; the answer repeats the use authorization the original
                // message already carried.
                RuntimeEvent::ClarificationRequested { request } => {
                    println!("clarification: {} {:?}", request.question, request.options);
                    let _ = fixture
                        .client
                        .send(ClientCommand::AnswerClarification {
                            request_id: request.id,
                            answer: "确认：把 SERVICE_TOKEN 写入 .env 的 SERVICE_TOKEN 字段；\
                                     令牌使用已安全接管的那一个。"
                                .to_string(),
                            attachments: Vec::new(),
                            session_id: Some(fixture.session.clone()),
                        })
                        .await;
                }
                _ => {}
            },
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {}
            Ok(Err(error)) => panic!("event stream closed: {error}"),
            Err(_) => break,
        }
    }
    println!(
        "terminal={:?} failure={:?} tools={:?}\nanswer: {}",
        facts.terminal,
        facts.failure,
        facts.tool_names,
        facts.text.trim()
    );
    facts
}

/// The repository file the host was authorized to write is the documented
/// plaintext exception; every other stored byte must not carry the value.
fn assert_value_absent_except(root: &std::path::Path, value: &str, allowed: &[&str]) {
    fn walk(dir: &std::path::Path, root: &std::path::Path, value: &str, allowed: &[&str]) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let relative = path.strip_prefix(root).unwrap_or(&path);
            if allowed
                .iter()
                .any(|allowed| std::path::Path::new(allowed) == relative)
            {
                continue;
            }
            if path.is_dir() {
                walk(&path, root, value, allowed);
            } else if let Ok(bytes) = std::fs::read(&path) {
                assert!(
                    !String::from_utf8_lossy(&bytes).contains(value),
                    "the value reached {}",
                    path.display()
                );
            }
        }
    }
    walk(root, root, value, allowed);
}

/// Run the test on a runtime whose teardown is bounded. A turn left waiting on
/// a question blocks its thread, which an ordinary drop would wait for
/// forever; the assertions have already run when the bound is reached.
fn crash_test<F>(future: F)
where
    F: std::future::Future<Output = ()>,
{
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    let outcome =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| runtime.block_on(future)));
    runtime.shutdown_timeout(Duration::from_secs(1));
    if let Err(payload) = outcome {
        std::panic::resume_unwind(payload);
    }
}

/// The whole D13-A shape: two credentials, three pictures, a real model, a
/// real host-side use of the token, and no plaintext anywhere durable.
#[test]
#[ignore = "real API: needs DEEPSEEK_API_KEY and spends real model tokens"]
fn a_first_message_with_two_credentials_and_three_pictures_completes_the_task() {
    crash_test(async {
        let f = fixture().await;
        let nonce = format!("proof-{}", leveler_core::new_uuid_string());
        // Both credentials are minted per run: nothing in the source tree is
        // the value the model could find instead of using the reference.
        let service_token = format!("Sk9{}", leveler_core::new_uuid_string().replace('-', ""));
        let other_password = format!("Pw9{}", leveler_core::new_uuid_string().replace('-', ""));
        let (port, served, server) =
            spawn_proof_service(service_token.clone(), nonce.clone()).await;
        let mut events = f.client.subscribe_session(&f.session);
        let red = add_picture(&f, &mut events, "red.png", RED_PNG).await;
        let green = add_picture(&f, &mut events, "green.png", GREEN_PNG).await;
        let blue = add_picture(&f, &mut events, "blue.png", BLUE_PNG).await;

        // The use declaration sits in the reference's own clause, which is the
        // contract's binding form. A target named in a separate clause would
        // be ambiguous with two references and correctly refused.
        let content = format!(
            "我这条消息里有凭据，已经安全接管给你（占位符已在发送前替换）：\n\
             请把这条服务令牌 SERVICE_TOKEN={{{{capture-0}}}} 写进工作区 .env 的 SERVICE_TOKEN 字段。\n\
             另一台机器的 root 密码是 {{{{capture-1}}}}（这次不用它）。\n\n\
             然后用这个令牌访问 http://127.0.0.1:{port}/proof：请求头使用 Authorization: \
             Bearer 的令牌值（从你写入的那个字段加载），把响应正文原样保存到工作区的 proof.txt。\n\
             三张参考图片依次是纯红色、纯绿色、纯蓝色。看到图片后，在最终回答里说明第一张是什么颜色。\n\
             不要尝试用其它工具读取或打印令牌本身；用 broker 的能力把令牌写入上面那个字段。"
        );
        let captures = vec![
            SecretCapture::new("{{capture-0}}", service_token.as_str()),
            SecretCapture::new("{{capture-1}}", other_password.as_str()),
        ];
        let command = ClientCommand::SubmitUserInput {
            session_id: f.session.clone(),
            content,
            attachments: vec![red, green, blue],
            secret_captures: captures,
            plaintext_secret_ack: false,
        };
        let facts = run_turn(&f, &mut events, command).await;

        assert!(facts.failure.is_none(), "{:?}", facts.failure);
        let terminal = facts.terminal.as_deref().unwrap_or("none");
        assert!(
            terminal == "completed"
                || terminal == "answered"
                || terminal.starts_with("warnings")
                || terminal.starts_with("partial"),
            "the turn did not finish: {facts:?}"
        );
        assert!(
            facts.tool_names.iter().any(|name| name == "secret_apply"),
            "the model must use the broker: {:?}",
            facts.tool_names
        );
        let proof = std::fs::read_to_string(f.repo.path().join("proof.txt"))
            .expect("the business task must produce proof.txt");
        assert_eq!(proof.trim(), nonce, "the proof is the service's answer");
        assert!(
            served.load(Ordering::SeqCst),
            "the service never saw the exact bearer token"
        );

        // The admission keeps both references and all three pictures.
        let user = facts.user_message.expect("the user message is announced");
        assert_eq!(
            user.text.matches("[secret:sec_").count(),
            2,
            "{}",
            user.text
        );
        assert_eq!(user.images, 3, "{}", user.text);
        assert_eq!(
            f.app.secret_vault().available_count(f.session.as_str()),
            2,
            "both captures remain in the vault"
        );
        // The model saw the pictures: the first is red.
        assert!(
            facts.text.contains('红'),
            "the model never described the first picture: {}",
            facts.text
        );

        // No durable plane holds either value; the authorized `.env` is the
        // documented plaintext exception.
        assert_value_absent_except(f.repo.path(), &service_token, &[".env"]);
        assert_value_absent_except(f.repo.path(), &other_password, &[]);

        // D13-D: the host generates a credential the model never sees, writes
        // it to an owner-only file, and the model configures the dotenv field
        // from the reference. The user obtains the value from the file.
        let generate_facts = run_turn(
            &f,
            &mut events,
            ClientCommand::SubmitMessage {
                session_id: f.session.clone(),
                content: "请用 secret_generate 生成一个新的随机密码，名字用 generated-key，\
                          然后把它写入工作区 .env 的 GENERATED_KEY 字段。\
                          最后在回答里告诉我这个凭据文件的完整路径。不要打印密码本身。"
                    .to_string(),
                attachments: Vec::new(),
            },
        )
        .await;
        assert!(
            generate_facts.failure.is_none(),
            "{:?}",
            generate_facts.failure
        );
        assert!(
            generate_facts
                .tool_names
                .iter()
                .any(|name| name == "secret_generate"),
            "the host must generate the credential: {:?}",
            generate_facts.tool_names
        );
        let env = std::fs::read_to_string(f.repo.path().join(".env"))
            .expect("the broker writes the dotenv");
        let generated = env
            .lines()
            .find_map(|line| line.strip_prefix("GENERATED_KEY="))
            .expect("the generated field is in .env")
            .trim()
            .to_string();
        assert_eq!(generated.len(), 32, "128 bits rendered as hex");
        assert!(
            generated.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "{generated}"
        );
        let secret_file = f
            ._home
            .path()
            .join("secrets")
            .join(f.session.as_str())
            .join("generated-key");
        assert_eq!(
            std::fs::read_to_string(&secret_file)
                .expect("the owner-only credential file exists")
                .trim(),
            generated,
            "the dotenv field and the delivered file carry the same host value"
        );
        assert!(
            !generate_facts.text.contains(&generated),
            "the model printed the generated value: {}",
            generate_facts.text
        );
        assert!(
            generate_facts.text.contains("generated-key"),
            "the user is told where the value is: {}",
            generate_facts.text
        );
        assert_value_absent_except(f.repo.path(), &generated, &[".env"]);

        server.abort();
    });
}
