//! F5: `leveler model probe` exchanges are real billable provider calls. They
//! must enter the unified model-request ledger as ownerless `provider_probe`
//! rows with the provider-reported usage, cache split and cost, without
//! creating an impersonating session row.

use std::path::{Path, PathBuf};
use std::process::Command;

use leveler_storage::{Database, ModelCallKind, ModelRequestRepository};
use leveler_test_support::{MockResponse, MockServer};

fn find_file(root: &Path, name: &str) -> Option<PathBuf> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().and_then(|value| value.to_str()) == Some(name) {
                return Some(path);
            }
        }
    }
    None
}

fn jaon_text(text: &str) -> MockResponse {
    MockResponse::SilentThenJson {
        silent_ms: 0,
        body: serde_json::json!({
            "choices": [{
                "message": {"role": "assistant", "content": text},
                "finish_reason": "stop"
            }],
            "usage": {
                "prompt_tokens": 120,
                "completion_tokens": 8,
                "prompt_tokens_details": {"cached_tokens": 40}
            }
        })
        .to_string(),
    }
}

fn stream_text_with_usage(text: &str) -> MockResponse {
    let frame = serde_json::json!({
        "choices": [{"delta": {"content": text}, "finish_reason": "stop"}],
        "usage": {
            "prompt_tokens": 130,
            "completion_tokens": 6,
            "prompt_tokens_details": {"cached_tokens": 50}
        }
    })
    .to_string();
    MockResponse::sse(&[&frame])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_probe_requests_are_recorded_as_ownerless_ledger_rows() {
    let server = MockServer::start(vec![jaon_text("OK"), stream_text_with_usage("OK")]).await;
    let tmp = tempfile::Builder::new()
        .prefix("lvl-probe-usage-")
        .tempdir_in("/tmp")
        .unwrap();
    let home = tmp.path().join("home");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(home.join("configs/providers")).unwrap();
    std::fs::create_dir_all(home.join("configs/models")).unwrap();
    std::fs::write(
        home.join("config.toml"),
        format!(
            r#"default_model = "mock/m"

[providers.mock]
base_url = "{}"
api_key = "test-key"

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
pricing = {{ input_usd_per_mtok = 0.15, output_usd_per_mtok = 0.60 }}
"#,
            server.base_url()
        ),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_leveler"))
        .args(["model", "probe", "mock/m"])
        .current_dir(&repo)
        .env("HOME", tmp.path())
        .env("LEVELER_HOME", &home)
        .env("NO_COLOR", "1")
        .env("LEVELER_LANG", "zh")
        .output()
        .unwrap();
    let rendered = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "{rendered}");
    assert!(!rendered.contains("test-key"), "{rendered}");

    let db_path = find_file(&home, "sessions.db")
        .or_else(|| find_file(tmp.path(), "sessions.db"))
        .expect("probe opened the state database");
    let db = Database::connect(&db_path).await.unwrap();
    let rows = ModelRequestRepository::new(&db)
        .load_usage_window(None, None, None)
        .await
        .unwrap();
    assert_eq!(
        rows.len(),
        2,
        "generate + stream each have a ledger row: {rows:?}"
    );
    for row in &rows {
        assert_eq!(row.record.kind, ModelCallKind::ProviderProbe);
        assert!(
            row.session_id.is_none(),
            "probe rows are ownerless, not a fake session: {row:?}"
        );
        assert_eq!(row.record.provider, "mock");
        assert_eq!(row.record.model, "mock-model");
        assert_eq!(row.record.finish_reason.as_deref(), Some("stop"));
        assert!(row.record.error_kind.is_none());
        assert_eq!(row.record.reasoning_effort.as_deref(), Some("low"));
        assert!(
            row.record.cost_usd_micros.is_some_and(|cost| cost > 0),
            "configured pricing yields a cost: {row:?}"
        );
    }
    assert_eq!(rows[0].record.input_tokens, 120, "generate usage");
    assert_eq!(rows[0].record.output_tokens, 8);
    assert_eq!(rows[0].record.cached_input_tokens, Some(40));
    assert_eq!(rows[1].record.input_tokens, 130, "stream usage");
    assert_eq!(rows[1].record.output_tokens, 6);
    assert_eq!(rows[1].record.cached_input_tokens, Some(50));
}
