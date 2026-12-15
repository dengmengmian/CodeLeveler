//! P5 Closure Phase A: file-observation integrity across turns and external changes.
//!
//! These tests drive the real in-process runtime with a mock provider and real
//! files on disk. They verify that a valid observation recorded in an earlier
//! turn is reused (no forced re-read), while stale, retargeted or externally
//! modified files are refused and preserved.

#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{ClientCommand, InteractiveRuntimeClient, RuntimeEvent};
use leveler_execution::PermissionProfile;
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};

fn isolate_global_config() {
    use std::sync::OnceLock;
    static EMPTY_HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = EMPTY_HOME.get_or_init(|| tempfile::tempdir().unwrap());
    unsafe {
        std::env::set_var("LEVELER_HOME", dir.path());
    }
}

fn write_config(root: &std::path::Path, base_url: &str) {
    std::fs::create_dir_all(root.join("configs/providers")).unwrap();
    std::fs::create_dir_all(root.join("configs/models")).unwrap();
    std::fs::write(
        root.join("configs/providers/mock.yaml"),
        format!("id: mock\nprotocol: openai_chat\nbase_url: {base_url}\n"),
    )
    .unwrap();
    std::fs::write(
        root.join("configs/models/m.yaml"),
        r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities:
  streaming: true
  tool_calling: true
  parallel_tool_calls: false
  structured_output: true
  reasoning: false
  vision: false
limits:
  context_window: 131072
  reliable_context: 65536
  max_output_tokens: 1024
  max_tool_schema_bytes: 8192
  max_parallel_tool_calls: 1
compatibility:
  synthesize_tool_call_ids: true
  drop_unsupported_fields: true
"#,
    )
    .unwrap();
}

fn text_response(text: &str) -> MockResponse {
    MockResponse::sse(&[
        &format!(r#"{{"choices":[{{"delta":{{"content":{text:?}}}}}]}}"#),
        r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
        r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":1}}"#,
    ])
}

fn tool_call_response(id: &str, name: &str, arguments: serde_json::Value) -> MockResponse {
    let (name, arguments) = leveler_test_support::normalize_tool_call(name, arguments);
    let name = name.as_str();
    MockResponse::sse(&[
        &serde_json::json!({
            "choices": [{"delta": {"tool_calls": [{
                "index": 0, "id": id,
                "function": {"name": name, "arguments": arguments.to_string()}
            }]}}]
        })
        .to_string(),
        r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":1}}"#,
    ])
}

struct Fixture {
    app: Arc<Application>,
    session: leveler_core::SessionId,
    client: Arc<InProcessRuntimeClient>,
    events: tokio::sync::broadcast::Receiver<RuntimeEvent>,
    tmp: tempfile::TempDir,
    _server: MockServer,
}

async fn fixture(responses: Vec<MockResponse>) -> Fixture {
    isolate_global_config();
    let server = MockServer::start(responses).await;
    let tmp = tempfile::tempdir().unwrap();
    write_config(tmp.path(), &server.base_url());
    let layout = Layout::from_parts(
        tmp.path().to_path_buf(),
        tmp.path().join("configs"),
        tmp.path().join("state"),
    );
    let app = Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let model = ModelRef::new("mock", "m");
    let session = app
        .create_session_with_collaboration(
            &model,
            "file observation integrity",
            PermissionProfile::FullAccess,
            leveler_agent::CollaborationMode::Chat,
        )
        .await
        .unwrap();
    let client = Arc::new(InProcessRuntimeClient::new_with_options(
        app.clone(),
        model,
        PermissionProfile::FullAccess,
        false,
        false,
    ));
    let events = client.subscribe_session(&session);
    Fixture {
        app,
        session,
        client,
        events,
        tmp,
        _server: server,
    }
}

async fn next_terminal(
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    deadline: tokio::time::Instant,
) -> Vec<(String, bool, String)> {
    let mut completed = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(remaining, events.recv())
            .await
            .expect("runtime keeps reporting")
            .expect("event stream open");
        match event {
            RuntimeEvent::ToolCallCompleted {
                id, ok, preview, ..
            } => completed.push((id.as_str().to_string(), ok, preview)),
            RuntimeEvent::TurnAnswered | RuntimeEvent::TurnCompleted => return completed,
            RuntimeEvent::TurnFailed { error, .. } => panic!("turn failed: {error}"),
            _ => {}
        }
    }
}

async fn run_turn(
    f: &mut Fixture,
    text: &str,
    expected_turns: usize,
) -> Vec<(String, bool, String)> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    f.client
        .send(ClientCommand::SubmitMessage {
            session_id: f.session.clone(),
            content: text.into(),
            attachments: vec![],
        })
        .await
        .expect("turn admitted");
    let completed = next_terminal(&mut f.events, deadline).await;
    let settle = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let db = f.app.open_database().await.unwrap();
        let rows = leveler_storage::TurnRepository::new(&db)
            .list(&f.session)
            .await
            .unwrap();
        if rows.len() >= expected_turns && rows.iter().all(|r| r.status != "running") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < settle,
            "turn did not settle: {rows:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    completed
}

fn read_turn(id: &str, path: &str) -> [MockResponse; 2] {
    [
        tool_call_response(id, "read", serde_json::json!({"path": path})),
        text_response("read done"),
    ]
}

fn write_turn(id: &str, path: &str, content: &str) -> [MockResponse; 2] {
    [
        tool_call_response(
            id,
            "write",
            serde_json::json!({"path": path, "content": content}),
        ),
        text_response("write done"),
    ]
}

#[tokio::test]
async fn external_modification_between_turns_refuses_write_and_preserves_content() {
    let mut responses = Vec::new();
    responses.extend(read_turn("r1", "file.txt"));
    responses.extend(write_turn("w2", "file.txt", "agent\n"));
    let mut f = fixture(responses).await;
    std::fs::write(f.tmp.path().join("file.txt"), "original\n").unwrap();

    let first = run_turn(&mut f, "read file.txt", 1).await;
    assert_eq!(first.len(), 1);
    assert!(first[0].1, "read failed: {}", first[0].2);

    // User edits the file through an external process between turns.
    std::fs::write(f.tmp.path().join("file.txt"), "user edit\n").unwrap();

    let second = run_turn(&mut f, "now replace file.txt", 2).await;
    assert_eq!(second.len(), 1);
    assert!(
        !second[0].1,
        "stale write must be refused, got success: {}",
        second[0].2
    );
    assert!(
        second[0].2.contains("changed since you read it"),
        "refusal should name the changed content: {}",
        second[0].2
    );
    assert_eq!(
        std::fs::read_to_string(f.tmp.path().join("file.txt")).unwrap(),
        "user edit\n"
    );
}

#[tokio::test]
async fn external_modification_between_turns_refuses_edit() {
    let mut responses = Vec::new();
    responses.extend(read_turn("r1", "file.txt"));
    responses.extend([
        tool_call_response(
            "e2",
            "edit",
            serde_json::json!({"path":"file.txt","old_text":"original","new_text":"agent"}),
        ),
        text_response("edit done"),
    ]);
    let mut f = fixture(responses).await;
    std::fs::write(f.tmp.path().join("file.txt"), "original\n").unwrap();
    let _ = run_turn(&mut f, "read file.txt", 1).await;
    std::fs::write(f.tmp.path().join("file.txt"), "user edit\n").unwrap();
    let second = run_turn(&mut f, "now edit file.txt", 2).await;
    assert_eq!(second.len(), 1);
    assert!(!second[0].1, "stale edit must be refused: {}", second[0].2);
    assert!(
        second[0].2.contains("changed since you read it"),
        "unexpected refusal: {}",
        second[0].2
    );
    assert_eq!(
        std::fs::read_to_string(f.tmp.path().join("file.txt")).unwrap(),
        "user edit\n"
    );
}

#[tokio::test]
async fn delete_recreate_and_atomic_replace_between_turns_refuse_write() {
    let mut responses = Vec::new();
    responses.extend(read_turn("r1", "file.txt"));
    responses.extend(write_turn("w2", "file.txt", "agent\n"));
    responses.extend(read_turn("r3", "file.txt"));
    responses.extend(write_turn("w4", "file.txt", "agent2\n"));
    let mut f = fixture(responses).await;
    let path = f.tmp.path().join("file.txt");
    std::fs::write(&path, "original\n").unwrap();
    let _ = run_turn(&mut f, "read file.txt", 1).await;

    // Delete and recreate with different content.
    std::fs::remove_file(&path).unwrap();
    std::fs::write(&path, "recreated\n").unwrap();
    let second = run_turn(&mut f, "replace file.txt", 2).await;
    assert!(
        !second[0].1,
        "recreated file write must be refused: {}",
        second[0].2
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "recreated\n");

    // Read the recreated file, then atomically replace it externally.
    let third = run_turn(&mut f, "read file.txt again", 3).await;
    assert!(third[0].1, "read failed: {}", third[0].2);
    let temp = f.tmp.path().join("file.txt.tmp");
    std::fs::write(&temp, "atomic replace\n").unwrap();
    std::fs::rename(&temp, &path).unwrap();
    let fourth = run_turn(&mut f, "replace file.txt again", 4).await;
    assert!(
        !fourth[0].1,
        "atomically replaced file write must be refused: {}",
        fourth[0].2
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "atomic replace\n");
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_retarget_between_turns_refuses_write() {
    let mut responses = Vec::new();
    responses.extend(read_turn("r1", "link.txt"));
    responses.extend(write_turn("w2", "link.txt", "agent\n"));
    let mut f = fixture(responses).await;
    let a = f.tmp.path().join("a.txt");
    let b = f.tmp.path().join("b.txt");
    std::fs::write(&a, "alpha\n").unwrap();
    std::fs::write(&b, "beta\n").unwrap();
    let link = f.tmp.path().join("link.txt");
    symlink("a.txt", &link).unwrap();
    let _ = run_turn(&mut f, "read link.txt", 1).await;

    // User retargets the symlink to another file with different content.
    std::fs::remove_file(&link).unwrap();
    symlink("b.txt", &link).unwrap();
    let second = run_turn(&mut f, "replace link.txt", 2).await;
    assert_eq!(second.len(), 1);
    assert!(
        !second[0].1,
        "retargeted symlink write must be refused: {}",
        second[0].2
    );
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "beta\n");
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "alpha\n");
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_retarget_to_an_observed_file_still_refuses_write() {
    let mut responses = Vec::new();
    responses.extend(read_turn("r1", "link.txt"));
    responses.extend(read_turn("r2", "b.txt"));
    responses.extend(write_turn("w3", "link.txt", "agent\n"));
    let mut f = fixture(responses).await;
    let a = f.tmp.path().join("a.txt");
    let b = f.tmp.path().join("b.txt");
    std::fs::write(&a, "alpha\n").unwrap();
    std::fs::write(&b, "beta\n").unwrap();
    let link = f.tmp.path().join("link.txt");
    symlink("a.txt", &link).unwrap();
    let _ = run_turn(&mut f, "read link.txt", 1).await;
    let _ = run_turn(&mut f, "also read b.txt", 2).await;

    std::fs::remove_file(&link).unwrap();
    symlink("b.txt", &link).unwrap();
    let third = run_turn(&mut f, "replace link.txt", 3).await;
    assert_eq!(third.len(), 1);
    assert!(
        !third[0].1,
        "retargeted symlink to an earlier-read object must still be refused: {}",
        third[0].2
    );
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "beta\n");
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_retarget_to_an_observed_file_still_refuses_edit() {
    let mut responses = Vec::new();
    responses.extend(read_turn("r1", "link.txt"));
    responses.extend([
        tool_call_response(
            "e2",
            "edit",
            serde_json::json!({"path":"link.txt","old_text":"alpha","new_text":"agent"}),
        ),
        text_response("edit done"),
    ]);
    let mut f = fixture(responses).await;
    let a = f.tmp.path().join("a.txt");
    let b = f.tmp.path().join("b.txt");
    std::fs::write(&a, "alpha\n").unwrap();
    std::fs::write(&b, "beta\n").unwrap();
    let link = f.tmp.path().join("link.txt");
    symlink("a.txt", &link).unwrap();
    let _ = run_turn(&mut f, "read link.txt", 1).await;
    std::fs::remove_file(&link).unwrap();
    symlink("b.txt", &link).unwrap();
    let second = run_turn(&mut f, "edit link.txt", 2).await;
    assert_eq!(second.len(), 1);
    assert!(
        !second[0].1,
        "retargeted symlink edit must be refused: {}",
        second[0].2
    );
    assert!(
        second[0].2.contains("different file"),
        "unexpected refusal: {}",
        second[0].2
    );
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "beta\n");
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_retarget_within_first_turn_refuses_write() {
    let mut responses = Vec::new();
    responses.extend([
        tool_call_response("r1", "read", serde_json::json!({"path": "link.txt"})),
        tool_call_response(
            "cmd",
            "command",
            serde_json::json!({"command": "ln -sfn b.txt link.txt"}),
        ),
        tool_call_response(
            "w1",
            "write",
            serde_json::json!({"path":"link.txt","content":"agent\n"}),
        ),
        text_response("done"),
    ]);
    let mut f = fixture(responses).await;
    let a = f.tmp.path().join("a.txt");
    let b = f.tmp.path().join("b.txt");
    std::fs::write(&a, "alpha\n").unwrap();
    std::fs::write(&b, "beta\n").unwrap();
    let link = f.tmp.path().join("link.txt");
    symlink("a.txt", &link).unwrap();
    let results = run_turn(&mut f, "read link then replace it", 1).await;
    let write_result = results.iter().find(|(id, _, _)| id == "w1");
    assert!(
        write_result.is_some(),
        "write tool did not run: {results:?}"
    );
    let write_result = write_result.unwrap();
    assert!(
        !write_result.1,
        "symlink retargeted in the same turn must not allow an unobserved overwrite: {}",
        write_result.2
    );
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "beta\n");
}

#[tokio::test]
async fn a_renamed_file_replaced_by_another_file_refuses_write() {
    let mut responses = Vec::new();
    responses.extend(read_turn("r1", "file.txt"));
    responses.extend(write_turn("w2", "file.txt", "agent\n"));
    let mut f = fixture(responses).await;
    let path = f.tmp.path().join("file.txt");
    let other = f.tmp.path().join("other.txt");
    std::fs::write(&path, "original\n").unwrap();
    let _ = run_turn(&mut f, "read file.txt", 1).await;

    std::fs::rename(&path, f.tmp.path().join("file.txt.bak")).unwrap();
    std::fs::write(&other, "replacement file\n").unwrap();
    std::fs::rename(&other, &path).unwrap();
    let second = run_turn(&mut f, "replace file.txt", 2).await;
    assert_eq!(second.len(), 1);
    assert!(
        !second[0].1,
        "renamed replacement write must be refused: {}",
        second[0].2
    );
    assert!(
        second[0].2.contains("changed since you read it"),
        "{}",
        second[0].2
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "replacement file\n"
    );
}

#[tokio::test]
async fn background_command_modification_between_turns_refuses_write() {
    let mut responses = Vec::new();
    responses.extend(read_turn("r1", "file.txt"));
    responses.extend([
        tool_call_response(
            "cmd",
            "command",
            serde_json::json!({"command": "printf 'command edit\\n' > file.txt"}),
        ),
        text_response("command done"),
    ]);
    responses.extend(write_turn("w3", "file.txt", "agent\n"));
    let mut f = fixture(responses).await;
    std::fs::write(f.tmp.path().join("file.txt"), "original\n").unwrap();
    let _ = run_turn(&mut f, "read file.txt", 1).await;
    let second = run_turn(&mut f, "modify it with a command", 2).await;
    assert_eq!(second.len(), 1);
    assert!(second[0].1, "command failed: {}", second[0].2);
    let third = run_turn(&mut f, "replace file.txt", 3).await;
    assert_eq!(third.len(), 1);
    assert!(
        !third[0].1,
        "write after a command modified the file must be refused: {}",
        third[0].2
    );
    assert_eq!(
        std::fs::read_to_string(f.tmp.path().join("file.txt")).unwrap(),
        "command edit\n"
    );
}

#[tokio::test]
async fn two_sessions_do_not_share_file_observations() {
    let mut responses = Vec::new();
    responses.extend(read_turn("r1", "file.txt"));
    responses.push(text_response("session b greeting"));
    responses.extend(write_turn("w2", "file.txt", "agent\n"));
    let mut f = fixture(responses).await;
    let path = f.tmp.path().join("file.txt");
    std::fs::write(&path, "original\n").unwrap();

    // Session A observes the file.
    let _ = run_turn(&mut f, "read file.txt", 1).await;

    // Session B is a different session in the same workspace. Its first turn
    // is plain text (so a later turn is a continuing window); its second turn
    // tries to overwrite the file without reading it. Session A's observation
    // must not authorize Session B.
    let model = ModelRef::new("mock", "m");
    let other = f
        .app
        .create_session_with_collaboration(
            &model,
            "other session",
            PermissionProfile::FullAccess,
            leveler_agent::CollaborationMode::Chat,
        )
        .await
        .unwrap();
    let other_client = InProcessRuntimeClient::new_with_options(
        f.app.clone(),
        model.clone(),
        PermissionProfile::FullAccess,
        false,
        false,
    );
    let mut events = other_client.subscribe_session(&other);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    other_client
        .send(ClientCommand::SubmitMessage {
            session_id: other.clone(),
            content: "hello".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let greeting = next_terminal(&mut events, deadline).await;
    assert!(greeting.is_empty());
    // Wait for the plain turn to settle.
    let settle = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let db = f.app.open_database().await.unwrap();
        let rows = leveler_storage::TurnRepository::new(&db)
            .list(&other)
            .await
            .unwrap();
        if rows.len() == 1 && rows.iter().all(|r| r.status != "running") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < settle,
            "other session turn did not settle"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    other_client
        .send(ClientCommand::SubmitMessage {
            session_id: other.clone(),
            content: "write file.txt".into(),
            attachments: vec![],
        })
        .await
        .unwrap();
    let completed = next_terminal(&mut events, deadline).await;
    assert_eq!(completed.len(), 1, "write did not run: {completed:?}");
    assert!(
        !completed[0].1,
        "Session B must not inherit Session A's observation: {}",
        completed[0].2
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "original\n");
}

#[cfg(unix)]
#[tokio::test]
async fn permission_change_between_turns_refuses_write_and_preserves_mode() {
    use std::os::unix::fs::PermissionsExt;
    let mut responses = Vec::new();
    responses.extend(read_turn("r1", "file.txt"));
    responses.extend(write_turn("w2", "file.txt", "agent\n"));
    let mut f = fixture(responses).await;
    let path = f.tmp.path().join("file.txt");
    std::fs::write(&path, "original\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

    let first = run_turn(&mut f, "read file.txt", 1).await;
    assert!(first[0].1, "read failed: {}", first[0].2);

    // The user makes the file read-only through an external process without
    // changing its bytes. The agent's earlier observation no longer describes
    // the file's current access permissions, so overwriting must be refused.
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
    let second = run_turn(&mut f, "replace file.txt", 2).await;
    assert_eq!(second.len(), 1);
    assert!(
        !second[0].1,
        "write after an external permission change must be refused: {}",
        second[0].2
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "original\n");
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o444, "external permissions must be preserved");
}
