//! Structured JSONL failures for headless `leveler run` / `--resume`.
//!
//! The Gateway (and CI consumers) must be able to classify a failure without
//! parsing stderr, and a bad model must fail before creating a session row.

use std::path::Path;
use std::process::Command;

fn binary() -> Command {
    Command::new(env!("CARGO_BIN_EXE_leveler"))
}

fn setup_home(home: &Path) {
    std::fs::create_dir_all(home).unwrap();
    std::fs::write(
        home.join("config.toml"),
        "default_model = \"deepseek/deepseek-chat\"\n\n[providers.deepseek]\napi_key = \"test-key\"\n",
    )
    .unwrap();
}

fn jsonl_events(stdout: &[u8]) -> Vec<serde_json::Value> {
    String::from_utf8_lossy(stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .collect()
}

#[tokio::test]
async fn unknown_model_emits_session_failed_and_creates_no_session() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let repo = tmp.path().join("repo");
    setup_home(&home);
    std::fs::create_dir_all(&repo).unwrap();

    let out = binary()
        .env("LEVELER_HOME", &home)
        .env("HOME", &home)
        .arg("--repo")
        .arg(&repo)
        .args([
            "run",
            "--output",
            "jsonl",
            "--collaboration",
            "plan",
            "--model",
            "nope/nope",
            "--",
            "say hi",
        ])
        .output()
        .expect("spawn leveler");
    assert_eq!(out.status.code(), Some(1), "{:?}", out);
    let events = jsonl_events(&out.stdout);
    assert!(
        !events
            .iter()
            .any(|event| event["type"] == "session_started"),
        "a bad model must not open a session first: {events:?}"
    );
    let failed = events
        .iter()
        .find(|event| event["type"] == "session_failed")
        .expect("missing session_failed event");
    assert_eq!(failed["error"]["code"], "local_configuration");
    assert!(
        failed["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("unknown model"),
        "{failed}"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("unknown model"),
        "the human stderr path stays intact"
    );
    let state = home.join("state").join("projects");
    for db_path in walk(&state)
        .into_iter()
        .filter(|path| path.file_name().and_then(|n| n.to_str()) == Some("sessions.db"))
    {
        let db = leveler_storage::Database::connect(&db_path).await.unwrap();
        let sessions = leveler_storage::SessionRepository::new(&db)
            .list()
            .await
            .unwrap();
        assert!(
            sessions.is_empty(),
            "no orphan session row may be left behind: {sessions:?}"
        );
    }
}

#[test]
fn missing_resume_session_emits_session_not_found() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let repo = tmp.path().join("repo");
    setup_home(&home);
    std::fs::create_dir_all(&repo).unwrap();

    let out = binary()
        .env("LEVELER_HOME", &home)
        .env("HOME", &home)
        .arg("--repo")
        .arg(&repo)
        .args([
            "run",
            "--resume",
            "00000000-0000-0000-0000-000000000000",
            "--output",
            "jsonl",
            "--max-model-steps",
            "2",
            "--",
            "continue",
        ])
        .output()
        .expect("spawn leveler");
    assert_eq!(out.status.code(), Some(1), "{:?}", out);
    let events = jsonl_events(&out.stdout);
    assert!(
        !events
            .iter()
            .any(|event| event["type"] == "session_started"),
        "a missing session must not report started: {events:?}"
    );
    let failed = events
        .iter()
        .find(|event| event["type"] == "session_failed")
        .expect("missing session_failed event");
    assert_eq!(failed["error"]["code"], "session_not_found");
    assert_eq!(failed["session_id"], "00000000-0000-0000-0000-000000000000");
}

fn walk(root: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}
