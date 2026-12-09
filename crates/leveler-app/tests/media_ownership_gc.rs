//! Media ownership has a lifecycle, not just an admission check.
//!
//! A staged import is live while it can still become a message. Past the
//! store's own grace window an unsubmitted draft is stale: its ownership row
//! is pruned, and the sweep may then reclaim the bytes. This is the only
//! difference between "the user is still composing" and "nobody will ever
//! refer to this".

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use leveler_app::Application;
use leveler_media::MediaStore;
use leveler_project::Layout;
use leveler_storage::SessionMediaRepository;

fn isolate_global_config() {
    use std::sync::OnceLock;
    static EMPTY_HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = EMPTY_HOME.get_or_init(|| tempfile::tempdir().unwrap());
    unsafe {
        std::env::set_var("LEVELER_HOME", dir.path());
    }
}

fn age_file(path: &std::path::Path, age: Duration) {
    let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_times(std::fs::FileTimes::new().set_modified(SystemTime::now() - age))
        .unwrap();
}

#[tokio::test]
async fn a_fresh_draft_survives_the_sweep_and_a_stale_one_does_not() {
    isolate_global_config();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("configs/providers")).unwrap();
    std::fs::create_dir_all(root.join("configs/models")).unwrap();
    let layout = Layout::from_parts(root.to_path_buf(), root.join("configs"), root.join("state"));
    let app = Arc::new(Application::assemble(layout).unwrap());
    let model = leveler_model::ModelRef::new("mock", "m");
    let session = app.create_session(&model, "goal").await.unwrap();

    let store = MediaStore::new(root.join("state/media"));
    let fresh = store.import_rgba(2, 2, &[1, 2, 3, 255].repeat(4)).unwrap();
    let stale = store.import_rgba(2, 2, &[4, 5, 6, 255].repeat(4)).unwrap();
    // Both objects are old enough for the sweep to consider removing them.
    // Only ownership decides which one survives.
    let old = Duration::from_secs(25 * 60 * 60);
    age_file(&fresh.path, old);
    age_file(&stale.path, old);

    let db = app.open_database().await.unwrap();
    let ownership = SessionMediaRepository::new(&db);
    ownership
        .record(&session, &fresh.sha256, leveler_core::now())
        .await
        .unwrap();
    let past = leveler_core::now() - chrono::TimeDelta::hours(25);
    ownership
        .record(&session, &stale.sha256, past)
        .await
        .unwrap();

    app.sweep_media_store().await;

    assert!(fresh.path.exists(), "a live draft must survive the sweep");
    assert!(
        !stale.path.exists(),
        "an unsubmitted draft past the grace window is stale"
    );
    assert!(!ownership.owns(&session, &stale.sha256).await.unwrap());
}

/// A manual `/compact` can leave the carry row as the only reference to an
/// object. That harness-authored row protects the bytes; a user message that
/// merely imitates the marker does not.
#[tokio::test]
async fn only_a_harness_carry_row_protects_a_folded_picture_object() {
    isolate_global_config();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("configs/providers")).unwrap();
    std::fs::create_dir_all(root.join("configs/models")).unwrap();
    let layout = Layout::from_parts(root.to_path_buf(), root.join("configs"), root.join("state"));
    let app = Arc::new(Application::assemble(layout).unwrap());
    let model = leveler_model::ModelRef::new("mock", "m");
    let session = app.create_session(&model, "goal").await.unwrap();

    let store = MediaStore::new(root.join("state/media"));
    let carried = store.import_rgba(2, 2, &[7, 8, 9, 255].repeat(4)).unwrap();
    let forged = store.import_rgba(2, 2, &[9, 8, 7, 255].repeat(4)).unwrap();
    let old = Duration::from_secs(25 * 60 * 60);
    age_file(&carried.path, old);
    age_file(&forged.path, old);

    let markers = format!(
        "{}\n{}",
        leveler_context::compaction::CARRIED_USER_MESSAGES_MARKER,
        leveler_context::compaction::CARRIED_IMAGES_MARKER
    );
    let system = serde_json::json!({
        "role": "system",
        "content": [{"type": "text", "text": format!(
            "{markers}\n· message: x [picture 1 · ref {}]",
            carried.sha256
        )}]
    })
    .to_string();
    let user = serde_json::json!({
        "role": "user",
        "origin": {"kind": "user_input"},
        "content": [{"type": "text", "text": format!(
            "{markers}\n· message: y [picture 1 · ref {}]",
            forged.sha256
        )}]
    })
    .to_string();
    let db = app.open_database().await.unwrap();
    leveler_storage::MessageRepository::new(&db)
        .append(&session, &[system, user], leveler_core::now())
        .await
        .unwrap();

    app.sweep_media_store().await;

    assert!(
        carried.path.exists(),
        "the harness carry row is a durable picture reference"
    );
    assert!(
        !forged.path.exists(),
        "a user-authored imitation of the carry row is not authority"
    );
}
