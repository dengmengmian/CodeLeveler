//! P5 Closure Phase B: a storage write failure at command admission leaves no
//! partial dispatch and a same-command retry succeeds after the fault clears.

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{
    ClientCommand, CommandEnvelope, CommandId, InteractiveRuntimeClient,
};
use leveler_execution::PermissionProfile;
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_test_support::{MockResponse, MockServer};
use sqlx::{Connection, SqliteConnection};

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

#[tokio::test]
async fn a_receipt_write_failure_does_not_dispatch_and_same_id_retries_cleanly() {
    isolate_global_config();
    let server = MockServer::start(vec![MockResponse::sse(&[
        r#"{"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}]}"#,
        r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":1}}"#,
    ])])
    .await;
    let tmp = tempfile::tempdir().unwrap();
    write_config(tmp.path(), &server.base_url());
    let layout = Layout::from_parts(
        tmp.path().to_path_buf(),
        tmp.path().join("configs"),
        tmp.path().join("state"),
    );
    let app = Arc::new(Application::assemble(layout).unwrap());
    let model = ModelRef::new("mock", "m");
    let session = app
        .create_session(&model, "storage failure window")
        .await
        .unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        PermissionProfile::Assisted,
        false,
    ));
    let command_id = CommandId::new("cmd-receipt-storage-fault");
    let envelope = CommandEnvelope {
        command_id: command_id.clone(),
        session_id: session.clone(),
        expected_version: None,
        issued_at: leveler_core::now().to_rfc3339(),
        command: ClientCommand::SubmitMessage {
            session_id: session.clone(),
            content: "durable input must not be faked".into(),
            attachments: vec![],
        },
    };
    let db_path = app.layout.database_path();
    let mut locker = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
        .await
        .expect("second SQLite connection");
    sqlx::query("BEGIN EXCLUSIVE")
        .execute(&mut locker)
        .await
        .expect("exclusive write lock");
    let rejected = client.deliver(envelope.clone()).await;
    sqlx::query("COMMIT")
        .execute(&mut locker)
        .await
        .expect("release lock");
    drop(locker);
    assert!(
        rejected.is_err(),
        "a receipt write failure must not acknowledge the command: {rejected:?}"
    );
    let db = app.open_database().await.unwrap();
    let turns = leveler_storage::TurnRepository::new(&db)
        .list(&session)
        .await
        .unwrap();
    assert_eq!(turns.len(), 0, "failed admission must not create a turn");
    let mut inspect = SqliteConnection::connect(&format!("sqlite://{}", db_path.display()))
        .await
        .unwrap();
    let receipts: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM command_receipts WHERE command_id = ?1")
            .bind(command_id.as_str())
            .fetch_one(&mut inspect)
            .await
            .unwrap();
    assert_eq!(
        receipts, 0,
        "failed insert must not leave a phantom receipt"
    );

    // After the fault clears, the same command id is accepted and dispatched.
    let retry = tokio::time::timeout(Duration::from_secs(10), client.deliver(envelope))
        .await
        .expect("retry finishes");
    assert!(
        retry.is_ok(),
        "same-id retry after storage recovery: {retry:?}"
    );
    let settle = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let turns = leveler_storage::TurnRepository::new(&db)
            .list(&session)
            .await
            .unwrap();
        if turns.len() == 1 && turns.iter().all(|turn| turn.status != "running") {
            break;
        }
        assert!(tokio::time::Instant::now() < settle, "turn did not settle");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let status: String =
        sqlx::query_scalar("SELECT status FROM command_receipts WHERE command_id = ?1")
            .bind(command_id.as_str())
            .fetch_one(&mut inspect)
            .await
            .unwrap();
    assert_eq!(status, "completed");
}
