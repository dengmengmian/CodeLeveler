//! Real-model fixed-commit review on Windows.
//!
//! Ignored by default because it spends real tokens and needs the configured
//! provider. It drives the production in-process runtime with the real
//! provider: the runtime materializes the reviewed commit into an isolated
//! snapshot, and the reviewer investigates that snapshot through the current
//! `read` and read-only `command` tools (the retired `git_history` tool is
//! never offered). The live repository must stay byte-identical.
//!
//! ```text
//! LEVELER_HOME=C:\path\to\home cargo test -p leveler-app \
//!   --test real_review_windows -- --ignored --nocapture
//! ```

#![cfg(windows)]

use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{
    ClientCommand, InteractiveRuntimeClient, RuntimeEvent, UiReviewScope, UiReviewStatus,
};
use leveler_execution::PermissionProfile;
use leveler_model::ModelRef;
use leveler_project::Layout;
use leveler_storage::ReviewRepository;

const TIMEOUT: Duration = Duration::from_secs(900);

fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real API: spends real model tokens and needs the configured provider"]
async fn a_real_reviewer_reads_a_fixed_commit_through_the_isolated_snapshot() {
    let home =
        std::env::var_os("LEVELER_HOME").expect("LEVELER_HOME must point at a configured home");
    unsafe {
        std::env::set_var("LEVELER_HOME", &home);
    }
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    git(repo.path(), &["config", "user.email", "qa@example.test"]);
    git(repo.path(), &["config", "user.name", "QA"]);
    std::fs::create_dir_all(repo.path().join("src")).unwrap();
    std::fs::write(
        repo.path().join("src/billing.rs"),
        "pub fn load(document_id: &str) -> String {\n    \
         // BUG: no tenant/owner check before reading the document\n    \
         format!(\"document:{document_id}\")\n}\n",
    )
    .unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-qm", "introduce billing read"]);
    let reviewed = git(repo.path(), &["rev-parse", "HEAD"]);
    let fixed_source = "pub fn load(owner: &str, document_id: &str) -> String {\n    \
         // FIX (later commit): the caller must present the owner\n    \
         format!(\"document:{owner}:{document_id}\")\n}\n";
    std::fs::write(repo.path().join("src/billing.rs"), fixed_source).unwrap();
    git(repo.path(), &["commit", "-qam", "fix: require owner"]);
    let head_before = git(repo.path(), &["rev-parse", "HEAD"]);

    let layout = Layout::from_parts(
        repo.path().to_path_buf(),
        repo.path().join("configs"),
        repo.path().join("state"),
    );
    let app = Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    let model = ModelRef::new("taotoken", "deepseek-v4.1-flash-1017");
    let session = app
        .create_session(&model, "审查固定提交的账单读取")
        .await
        .unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        app.clone(),
        model,
        PermissionProfile::Assisted,
        false,
    ));
    let mut events = client.subscribe_session(&session);
    client
        .send(ClientCommand::RunReview {
            session_id: session.clone(),
            focus: "检查该提交的账单读取实现是否缺少 owner/租户校验".into(),
            scope: UiReviewScope::Commit {
                rev: reviewed.clone(),
            },
            model: None,
        })
        .await
        .unwrap();

    let summary = tokio::time::timeout(TIMEOUT, async {
        loop {
            match events.recv().await {
                Ok(RuntimeEvent::ReviewFinished { review, .. }) => return review,
                Ok(RuntimeEvent::Notification { message, .. }) => {
                    eprintln!("notification: {message}");
                }
                Ok(_) => continue,
                Err(error) => panic!("event stream closed: {error}"),
            }
        }
    })
    .await
    .expect("the real review must settle");
    assert_eq!(summary.status, UiReviewStatus::Completed, "{summary:?}");

    let db = app.open_database().await.unwrap();
    let stored = ReviewRepository::new(&db)
        .get(&summary.id)
        .await
        .unwrap()
        .expect("the review row is durable");
    assert!(
        summary
            .counts
            .p0
            .saturating_add(summary.counts.p1)
            .saturating_add(summary.counts.p2)
            .saturating_add(summary.counts.p3)
            >= 1,
        "the review must report at least one finding: {:?}",
        summary.counts
    );
    assert!(
        !summary.modified_source,
        "a review must never modify the reviewed source"
    );
    let report = stored.report.as_str();
    assert!(!report.trim().is_empty(), "the report must not be empty");
    let report_lower = report.to_lowercase();
    assert!(
        report_lower.contains("owner")
            || report_lower.contains("tenant")
            || report.contains("租户"),
        "the real reviewer must report the missing owner/tenant check: {report}"
    );
    let activity = stored.activity_json.clone();
    let records: Vec<serde_json::Value> =
        serde_json::from_str(&activity).expect("durable activity is a JSON array");
    let tools: Vec<&str> = records
        .iter()
        .filter_map(|record| record["tool"].as_str())
        .collect();
    assert!(
        tools
            .iter()
            .any(|tool| *tool == "read" || *tool == "command"),
        "the real reviewer must investigate with the current read/command tools: {tools:?}"
    );
    for retired in ["git_history", "git_status", "git_diff", "grep", "ls"] {
        assert!(
            !tools.contains(&retired),
            "retired tool `{retired}` must never be used: {tools:?}"
        );
    }
    for mutating in ["write", "edit", "apply_patch", "delete_file", "move_file"] {
        assert!(
            !tools.contains(&mutating),
            "read-only reviewer must not invoke `{mutating}`: {tools:?}"
        );
    }
    // The live repository stays untouched: same HEAD, same tracked bytes, no
    // tracked modification from the review's isolated snapshot.
    assert_eq!(
        git(repo.path(), &["rev-parse", "HEAD"]),
        head_before,
        "a review must not move the live HEAD"
    );
    let tracked_status = git(
        repo.path(),
        &["status", "--porcelain", "--untracked-files=no"],
    );
    assert!(
        tracked_status.is_empty(),
        "the review must not modify tracked worktree files: {tracked_status}"
    );
    assert_eq!(
        std::fs::read_to_string(repo.path().join("src/billing.rs")).unwrap(),
        fixed_source,
        "the live worktree content must stay byte-identical"
    );
    let evidence = std::env::var_os("LEVELER_REVIEW_EVIDENCE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    std::fs::create_dir_all(&evidence).unwrap();
    std::fs::write(
        evidence.join("real-review-summary.json"),
        serde_json::json!({
            "reviewed_commit": reviewed,
            "status": format!("{:?}", summary.status),
            "id": summary.id.to_string(),
            "counts": serde_json::to_value(summary.counts).unwrap_or_default(),
            "report": stored.report,
            "report_source": stored.report_source,
            "activity": activity,
        })
        .to_string(),
    )
    .unwrap();
    eprintln!("real review completed: {}", summary.id);
}
