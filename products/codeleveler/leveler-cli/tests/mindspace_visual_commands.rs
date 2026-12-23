//! CLI contract for MindSpace R4.1 model-native visual analysis commands over
//! explicit paths and a real local OpenAI-compatible mock endpoint.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

fn scratch(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "lvl-mindspace-visual-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(path.join("home/leveler")).unwrap();
    std::fs::create_dir_all(path.join("repo")).unwrap();
    path
}

struct MockEndpoint {
    port: u16,
    bodies: Arc<Mutex<Vec<String>>>,
}

fn start_mock_endpoint() -> MockEndpoint {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let recorded = bodies.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut data = Vec::new();
            let mut buf = [0u8; 4096];
            let mut header_end = None;
            let mut content_length = 0usize;
            loop {
                let Ok(read) = stream.read(&mut buf) else {
                    break;
                };
                if read == 0 {
                    break;
                }
                data.extend_from_slice(&buf[..read]);
                if header_end.is_none()
                    && let Some(pos) = data.windows(4).position(|window| window == b"\r\n\r\n")
                {
                    header_end = Some(pos + 4);
                    let head = String::from_utf8_lossy(&data[..pos]);
                    for line in head.lines() {
                        if let Some((name, value)) = line.split_once(':')
                            && name.eq_ignore_ascii_case("content-length")
                        {
                            content_length = value.trim().parse().unwrap_or(0);
                        }
                    }
                }
                if let Some(start) = header_end
                    && data.len() >= start + content_length
                {
                    break;
                }
            }
            let body = if let Some(start) = header_end {
                String::from_utf8_lossy(&data[start..(start + content_length).min(data.len())])
                    .into_owned()
            } else {
                String::new()
            };
            recorded.lock().unwrap().push(body);
            let arguments = serde_json::json!({
                "visible_text": "CLI_MOCK_VISUAL_TOKEN",
                "has_readable_text": true,
                "text_regions": ["CLI_MOCK_VISUAL_TOKEN"],
                "visual_description": "",
                "elements": [],
                "interpretations": [],
                "unknowns": [],
                "unreadable_regions": []
            });
            let response = serde_json::json!({
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [{
                            "id": "call_cli_visual",
                            "type": "function",
                            "function": {
                                "name": "record_visual_analysis",
                                "arguments": arguments.to_string()
                            }
                        }]
                    },
                    "finish_reason": "tool_calls"
                }],
                "usage": {
                    "prompt_tokens": 200,
                    "completion_tokens": 40,
                    "total_tokens": 240,
                    "prompt_tokens_details": {"cached_tokens": 0}
                }
            })
            .to_string();
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response.len(),
                response
            );
            let _ = stream.write_all(reply.as_bytes());
            let _ = stream.flush();
        }
    });
    MockEndpoint { port, bodies }
}

fn write_config(root: &Path, port: u16) {
    std::fs::write(
        root.join("home/leveler/config.toml"),
        format!(
            r#"
default_model = "mock/mv"

[providers.mock]
protocol = "openai_chat"
base_url = "http://127.0.0.1:{port}"

[models.mv]
provider = "mock"
model_id = "mock-vision"
protocol = "openai_chat"
streaming = true
tool_calling = true
vision = true
context_window = 131072
reliable_context = 65536
max_output_tokens = 4096
max_parallel_tool_calls = 1
pricing = {{ input_usd_per_mtok = 1.0, output_usd_per_mtok = 2.0 }}
"#
        ),
    )
    .unwrap();
}

fn leveler(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_leveler"))
        .args(args)
        .current_dir(root.join("repo"))
        .env("HOME", root.join("home"))
        .env("LEVELER_HOME", root.join("home/leveler"))
        .env("LEVELER_LANG", "en")
        .env("NO_COLOR", "1")
        .env_remove("LEVELER_CONFIG_DIR")
        .env_remove("DEEPSEEK_API_KEY")
        .output()
        .unwrap_or_else(|error| panic!("could not run leveler {args:?}: {error}"))
}

fn json(output: &Output) -> serde_json::Value {
    assert!(
        output.status.success(),
        "command failed\nstdout: {}\nstderr: {}",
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

#[test]
fn visual_analyze_consent_show_and_cancel_over_cli() {
    let root = scratch("commands");
    let mock = start_mock_endpoint();
    write_config(&root, mock.port);
    let vault = root.join("vault");
    let state = root.join("state");
    let vault_s = vault.to_string_lossy().into_owned();
    let state_s = state.to_string_lossy().into_owned();

    json(&leveler(
        &root,
        &[
            "mindspace",
            "init",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--name",
            "Visual CLI",
            "--json",
        ],
    ));
    let source = root.join("source/diagram.png");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../docs/dev/mindspace-r4/fixtures/diagram.png"),
        &source,
    )
    .unwrap();
    let imported = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "import",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            &source.to_string_lossy(),
            "--json",
        ],
    ));
    let asset_id = imported["outcome"]["asset"]["asset_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let hash = imported["outcome"]["asset"]["content_hash"]
        .as_str()
        .unwrap()
        .to_owned();

    // Without --consent: creates waiting row and prints consent summary; no
    // provider request is sent.
    let planned = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "visual-analyze",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            &asset_id,
            "--kind",
            "ocr",
            "--model",
            "mock/mv",
            "--hash",
            &hash,
            "--json",
        ],
    ));
    assert_eq!(planned["result"]["status"], "consent_required");
    assert_eq!(planned["result"]["consent_required"], true);
    let task_id = planned["result"]["visual_task_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        planned["result"]["visual_consent"]["provider"],
        serde_json::json!("mock")
    );
    assert_eq!(
        planned["result"]["visual_consent"]["model"],
        serde_json::json!("mv")
    );
    assert!(mock.bodies.lock().unwrap().is_empty());

    let shown = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "visual-show",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            &asset_id,
            "--json",
        ],
    ));
    assert_eq!(shown["analyses"][0]["status"], "waiting_for_consent");
    assert_eq!(shown["analyses"][0]["task_id"], serde_json::json!(task_id));

    // Consent runs the worker; the mock receives a real PNG data URI.
    let confirmed = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "visual-consent",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            &asset_id,
            "--task",
            &task_id,
            "--hash",
            &hash,
            "--json",
        ],
    ));
    let analysis = &confirmed["analyses"][0];
    assert_eq!(analysis["status"], "completed", "{confirmed}");
    assert_eq!(analysis["result"]["visible_text"], "CLI_MOCK_VISUAL_TOKEN");
    assert_eq!(analysis["usage"]["requests"], 1);
    assert_eq!(analysis["usage"]["total_tokens"], 240);
    assert_eq!(analysis["usage"]["estimated_cost_usd_micros"], 280);
    assert_eq!(analysis["model_derived"], true);
    let bodies = mock.bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 1);
    assert!(bodies[0].contains("data:image/png;base64,"));
    assert!(bodies[0].contains("record_visual_analysis"));

    // assets show projects visual analyses too.
    let asset_show = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "show",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            &asset_id,
            "--json",
        ],
    ));
    assert_eq!(asset_show["visual_analyses"][0]["status"], "completed");

    // A second waiting understand task can be cancelled without a provider call.
    let waiting = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "visual-analyze",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            &asset_id,
            "--kind",
            "understand",
            "--question",
            "这张图说明了什么？",
            "--model",
            "mock/mv",
            "--json",
        ],
    ));
    let understand_task = waiting["result"]["visual_task_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(waiting["result"]["status"], "consent_required");
    let cancelled = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "visual-cancel",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            &asset_id,
            "--task",
            &understand_task,
            "--json",
        ],
    ));
    assert_eq!(cancelled["ok"], true);
    assert_eq!(cancelled["status"], "cancel_requested");
    let shown_after = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "visual-show",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            &asset_id,
            "--task",
            &understand_task,
            "--json",
        ],
    ));
    assert_eq!(shown_after["analyses"][0]["status"], "cancelled");
    assert_eq!(mock.bodies.lock().unwrap().len(), 1);
}

#[test]
fn visual_analyze_rejects_unsupported_model_and_bad_selection() {
    let root = scratch("rejects");
    let mock = start_mock_endpoint();
    write_config(&root, mock.port);
    let vault = root.join("vault");
    let state = root.join("state");
    let vault_s = vault.to_string_lossy().into_owned();
    let state_s = state.to_string_lossy().into_owned();
    json(&leveler(
        &root,
        &[
            "mindspace",
            "init",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    let source = root.join("source/manual.pdf");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../docs/dev/mindspace-r4/fixtures/manual-zh.pdf"),
        &source,
    )
    .unwrap();
    let imported = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "import",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            &source.to_string_lossy(),
            "--json",
        ],
    ));
    let asset_id = imported["outcome"]["asset"]["asset_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let unsupported = Command::new(env!("CARGO_BIN_EXE_leveler"))
        .args([
            "mindspace",
            "assets",
            "visual-analyze",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            &asset_id,
            "--kind",
            "ocr",
            "--model",
            "mock/nope",
            "--json",
        ])
        .current_dir(root.join("repo"))
        .env("HOME", root.join("home"))
        .env("LEVELER_HOME", root.join("home/leveler"))
        .env("LEVELER_LANG", "en")
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert_eq!(unsupported.status.code(), Some(2));
    let value: serde_json::Value = serde_json::from_slice(&unsupported.stdout).unwrap();
    assert_eq!(value["error_code"], "MODEL_NOT_CONFIGURED");

    // Text-layer OCR is skipped locally.
    let skipped = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "visual-analyze",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            &asset_id,
            "--kind",
            "ocr",
            "--pages",
            "1,2",
            "--model",
            "mock/mv",
            "--json",
        ],
    ));
    assert_eq!(skipped["result"]["status"], "skipped_text_layer");
    assert_eq!(
        skipped["result"]["skipped_text_pages"],
        serde_json::json!([1, 2])
    );
    assert!(mock.bodies.lock().unwrap().is_empty());
}
