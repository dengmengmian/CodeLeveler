//! Real filesystem-event watcher tests over the production App runtime.
//!
//! Uses a temporary HOME/Vault/state only; never touches the user's Vault.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use leveler_app::{Application, InProcessRuntimeClient};
use leveler_client_protocol::{InteractiveRuntimeClient as _, RuntimeEvent};
use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note,
};
use leveler_mindspace::model::now_utc_rfc3339;
use leveler_mindspace::proposal::CommitOutcome;
use leveler_mindspace::{MindSpaceConfig, MindSpaceService, SpaceKind, init_space};
use leveler_project::Layout;

// LEVELER_HOME is process-global; the two real-watcher tests must not overlap
// their temporary homes or they resolve each other's Space binding.
static WATCHER_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn fixture_root() -> tempfile::TempDir {
    let target_tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&target_tmp).unwrap();
    tempfile::Builder::new()
        .prefix("mindspace-watcher-")
        .tempdir_in(&target_tmp)
        .unwrap()
}

async fn wait_until<F: Fn() -> bool>(label: &str, condition: F) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        if condition() {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {label}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    ms_config: MindSpaceConfig,
    space_id: String,
    app: Arc<Application>,
}

async fn fixture() -> Fixture {
    let root = fixture_root();
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(root.path().join("configs/providers")).unwrap();
    std::fs::create_dir_all(root.path().join("configs/models")).unwrap();
    let home = root.path().join("leveler-home");
    std::fs::create_dir_all(&home).unwrap();
    unsafe {
        std::env::set_var("LEVELER_HOME", &home);
    }
    std::fs::write(
        root.path().join("configs/providers/mock.yaml"),
        "id: mock\nprotocol: openai_chat\nbase_url: http://127.0.0.1:9/v1\n",
    )
    .unwrap();
    std::fs::write(
        root.path().join("configs/models/m.yaml"),
        r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: false }
limits: { context_window: 131072, reliable_context: 65536, max_output_tokens: 4096, max_tool_schema_bytes: 65536, max_parallel_tool_calls: 1 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
"#,
    )
    .unwrap();
    let ms_config = MindSpaceConfig::for_paths(
        root.path().join("mindspace/vault"),
        root.path().join("mindspace/state"),
    );
    let space = init_space(&ms_config, "Watcher", SpaceKind::Personal).unwrap();
    std::fs::write(
        home.join("config.toml"),
        format!(
            "lang = \"en\"\n\n[mindspace]\nenabled = true\nvault_path = \"mindspace/vault\"\nstate_path = \"mindspace/state\"\nspace_id = \"{}\"\nauto_capture = true\nauto_dream = true\ndream_min_pending = 20\n",
            space.space_id
        ),
    )
    .unwrap();
    // Remove the generated system homepage so reconcile counts reflect test files.
    let home = ms_config.vault_path.join("Home.md");
    if home.exists() {
        std::fs::remove_file(home).unwrap();
    }
    let workspace_key = format!(
        "codeleveler:{}",
        leveler_app::memory::workspace::workspace_dir_name(&workspace)
    );
    leveler_mindspace::StateStore::open_existing(&ms_config.state_db_path())
        .unwrap()
        .bind_workspace(&workspace_key, &space.space_id)
        .unwrap();
    let layout = Layout::from_parts(
        workspace.clone(),
        root.path().join("configs"),
        root.path().join("state"),
    );
    let app = Arc::new(
        Application::assemble(layout)
            .unwrap()
            .with_collaboration(leveler_agent::CollaborationMode::Chat),
    );
    Fixture {
        _root: root,
        ms_config,
        space_id: space.space_id,
        app,
    }
}

impl Fixture {
    fn service(&self) -> MindSpaceService {
        MindSpaceService::open_existing(&self.ms_config, Some(&self.space_id)).unwrap()
    }
    fn vault_file(&self, relative: &str) -> PathBuf {
        self.ms_config.vault_path.join(relative)
    }
    fn status(&self) -> serde_json::Value {
        self.app.mindspace_watcher_json()
    }
    fn counter(&self, key: &str) -> u64 {
        self.status()
            .get(key)
            .and_then(|value| value.as_u64())
            .unwrap_or(0)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn watcher_reconciles_external_edits_debounces_and_ignores_self_writes() {
    let _guard = WATCHER_TEST_LOCK.lock().await;
    let fixture = fixture().await;
    assert!(fixture.app.start_mindspace_watcher().await.unwrap());
    wait_until("watcher running and initial full reconcile", || {
        let status = fixture.status();
        status["running"] == true && status["full_scans"].as_u64().unwrap_or(0) >= 1
    })
    .await;
    let initial_reconciles = fixture.counter("reconciles");

    // 1. New external Markdown file is observed and adopted through reconcile.
    let external = fixture.vault_file("03-Knowledge/external-watch.md");
    std::fs::create_dir_all(external.parent().unwrap()).unwrap();
    std::fs::write(
        &external,
        "# External Watch\n\nCreated by an external editor.\n",
    )
    .unwrap();
    // Reconcile records the status only after its post-write recovery passes;
    // wait for both the adopted node and the completed reconcile counter so
    // the assertion does not race the watcher task.
    wait_until("external file adopted and reconcile recorded", || {
        fixture.counter("reconciles") > initial_reconciles
            && fixture
                .service()
                .state()
                .get_node_by_path(&fixture.space_id, "03-Knowledge/external-watch.md")
                .unwrap()
                .is_some()
    })
    .await;

    // 2. Burst of external edits is debounced into one reconcile/one revision.
    let node = fixture
        .service()
        .state()
        .get_node_by_path(&fixture.space_id, "03-Knowledge/external-watch.md")
        .unwrap()
        .unwrap();
    let before_reconciles = fixture.counter("reconciles");
    let before_revisions = fixture
        .service()
        .state()
        .list_revisions_for_node(&fixture.space_id, &node.node_id)
        .unwrap()
        .len();
    for suffix in 1..=5 {
        let current = std::fs::read_to_string(&external).unwrap();
        std::fs::write(&external, format!("{current}\nBurst line {suffix}.\n")).unwrap();
    }
    wait_until("debounced burst converged and reconcile recorded", || {
        fixture.counter("reconciles") > before_reconciles
            && fixture
                .service()
                .state()
                .get_node_by_path(&fixture.space_id, "03-Knowledge/external-watch.md")
                .unwrap()
                .is_some_and(|node| {
                    std::fs::read_to_string(&external).is_ok_and(|text| {
                        leveler_mindspace::exchange::hash_bytes(text.as_bytes())
                            == node.content_hash
                    })
                })
    })
    .await;
    let after_reconciles = fixture.counter("reconciles");
    assert_eq!(
        after_reconciles,
        before_reconciles + 1,
        "burst of 5 edits coalesced into one debounced reconcile: {}",
        fixture.status()
    );
    let after_node = fixture
        .service()
        .state()
        .get_node_by_path(&fixture.space_id, "03-Knowledge/external-watch.md")
        .unwrap()
        .unwrap();
    let after_revisions = fixture
        .service()
        .state()
        .list_revisions_for_node(&fixture.space_id, &after_node.node_id)
        .unwrap()
        .len();
    assert!(
        after_revisions > before_revisions,
        "external edit created a revision"
    );

    // 3. Self-write via Commit Authority is state-consistent and ignored by
    // the watcher without an extra reconcile/revision loop.
    let service = fixture.service();
    let draft = leveler_mindspace::proposal::ProposalDraft {
        kind: leveler_mindspace::model::ProposalKind::CreateNode,
        origin: leveler_mindspace::model::ProposalOrigin {
            actor: "test".into(),
            operation_id: None,
            session_id: None,
            model: None,
        },
        risk: leveler_mindspace::model::ProposalRisk::LowAuto,
        base_targets: vec![],
        changes: vec![leveler_mindspace::model::Change::WriteNode {
            node_id: None,
            path: "00-Inbox/self-write.md".into(),
            content: "---\nmkp_version: 1\nmkp_space: SPACE\nmkp_node: NODE\nmkp_type: note\nmkp_title: Self write\nmkp_status: draft\nmkp_trust: claimed\nmkp_created: 2026-01-01T00:00:00Z\nmkp_updated: 2026-01-01T00:00:00Z\n---\n# Self write\n\nSelf-written body.\n".into(),
            base_hash: None,
        }],
        evidence_observation_ids: vec![],
        source_ids: vec![],
        supersedes: None,
    };
    // Fill deterministic identity fields through the normal Proposal path.
    let node_id =
        leveler_mindspace::ids::deterministic_id("nd", "test-self", b"self-write").unwrap();
    let content = format!(
        "---\nmkp_version: 1\nmkp_space: {}\nmkp_node: {node_id}\nmkp_type: note\nmkp_title: Self write\nmkp_status: draft\nmkp_trust: claimed\nmkp_created: 2026-01-01T00:00:00Z\nmkp_updated: 2026-01-01T00:00:00Z\n---\n# Self write\n\nSelf-written body.\n",
        fixture.space_id
    );
    let mut draft = draft;
    draft.changes = vec![leveler_mindspace::model::Change::WriteNode {
        node_id: Some(node_id.clone()),
        path: "00-Inbox/self-write.md".into(),
        content,
        base_hash: None,
    }];
    // LowAuto without evidence is rejected; attach a real source via direct
    // state source insertion is unnecessary for this watcher check, so create
    // a RequiresApproval proposal and approve it explicitly.
    let source = leveler_mindspace::model::Source {
        schema_version: 1,
        source_id: leveler_mindspace::ids::new_id("src").unwrap(),
        space_id: fixture.space_id.clone(),
        kind: leveler_mindspace::model::SourceKind::AgentSessionTurn,
        locator: serde_json::json!({"test": true}),
        content_hash: Some(leveler_mindspace::exchange::hash_bytes(b"watcher-source")),
        artifact_ref: None,
        captured_at: now_utc_rfc3339(),
        evidence_level: leveler_mindspace::model::EvidenceLevel::Claimed,
        verification_note: Some("watcher fixture".into()),
        status: leveler_mindspace::model::SourceStatus::Active,
    };
    service.state().insert_source(&source).unwrap();
    draft.risk = leveler_mindspace::model::ProposalRisk::RequiresApproval;
    draft.source_ids = vec![source.source_id.clone()];
    let proposal = leveler_mindspace::proposal::create_proposal(
        service.state(),
        &fixture.space_id,
        draft,
        &now_utc_rfc3339(),
        false,
    )
    .unwrap();
    leveler_mindspace::proposal::decide_proposal(
        service.state(),
        &fixture.space_id,
        &proposal.proposal_id,
        &proposal.content_hash,
        leveler_mindspace::model::DecisionAction::Approve,
        "usr_local",
        Some("watcher self-write check"),
        &now_utc_rfc3339(),
    )
    .unwrap();
    let outcome = service.commit_proposal(&proposal.proposal_id).unwrap();
    assert!(
        matches!(outcome, CommitOutcome::Applied { .. }),
        "self-write proposal applies: {outcome:?}"
    );
    let self_node = service
        .state()
        .get_node_by_path(&fixture.space_id, "00-Inbox/self-write.md")
        .unwrap()
        .unwrap();
    let after_commit = fixture.counter("reconciles");
    wait_until("self-write event filtered", || {
        fixture.counter("self_writes_ignored") >= 1
    })
    .await;
    // Brief observation window: no reconcile/revision churn for own write.
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert_eq!(
        fixture.counter("reconciles"),
        after_commit,
        "self-write must not re-trigger reconcile: {}",
        fixture.status()
    );
    let unchanged = service
        .state()
        .get_node(&fixture.space_id, &self_node.node_id)
        .unwrap()
        .unwrap();
    assert_eq!(unchanged.current_revision_id, self_node.current_revision_id);

    // 4. Restart performs a full reconcile and catches edits made while stopped.
    fixture.app.stop_mindspace_watcher().await;
    let full_before_stop = fixture.counter("full_scans");
    let inactive = fixture.status();
    assert_eq!(inactive["running"], false, "{inactive}");
    let text = std::fs::read_to_string(&external).unwrap();
    std::fs::write(
        &external,
        format!("{text}\nOffline edit during watcher stop.\n"),
    )
    .unwrap();
    assert!(fixture.app.start_mindspace_watcher().await.unwrap());
    wait_until("restart full reconcile catches offline edit", || {
        fixture.counter("full_scans") > full_before_stop
            && fixture
                .service()
                .state()
                .get_node_by_path(&fixture.space_id, "03-Knowledge/external-watch.md")
                .unwrap()
                .is_some_and(|node| {
                    std::fs::read_to_string(&external).is_ok_and(|text| {
                        leveler_mindspace::exchange::hash_bytes(text.as_bytes())
                            == node.content_hash
                    })
                })
    })
    .await;
    assert!(
        fixture
            .service()
            .state()
            .list_identity_conflicts(&fixture.space_id)
            .unwrap()
            .is_empty(),
        "no duplicate identity was created by watcher/reconcile cycles"
    );
    fixture.app.stop_mindspace_watcher().await;
}

async fn next_mindspace_change(
    events: &mut tokio::sync::broadcast::Receiver<RuntimeEvent>,
    expected_space: &str,
) -> u64 {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "no MindSpaceChanged event arrived");
        match tokio::time::timeout(remaining, events.recv()).await {
            Ok(Ok(RuntimeEvent::MindSpaceChanged { space_id, version })) => {
                assert_eq!(space_id, expected_space);
                return version;
            }
            Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                panic!("event stream closed")
            }
            Err(_) => panic!("no MindSpaceChanged event arrived"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn watcher_publishes_structured_change_events_for_external_and_other_client_writes() {
    let _guard = WATCHER_TEST_LOCK.lock().await;
    let fixture = fixture().await;
    let model = leveler_model::ModelRef::parse("mock/m").unwrap();
    let client = Arc::new(InProcessRuntimeClient::new(
        fixture.app.clone(),
        model,
        leveler_execution::PermissionProfile::Assisted,
        false,
    ));
    client.spawn_mindspace_change_bridge();
    let mut events = client.subscribe();
    assert!(fixture.app.start_mindspace_watcher().await.unwrap());
    wait_until("watcher running and initial full reconcile", || {
        let status = fixture.status();
        status["running"] == true && status["full_scans"].as_u64().unwrap_or(0) >= 1
    })
    .await;

    // 1. External editor creates a file under 06-Memory: reconcile adopts it
    // and publishes one structured change boundary.
    let external = fixture.vault_file("06-Memory/Preferences/watch-event.md");
    std::fs::create_dir_all(external.parent().unwrap()).unwrap();
    std::fs::write(&external, "# Watch Event\n\nExternal memory body.\n").unwrap();
    let first = next_mindspace_change(&mut events, &fixture.space_id).await;
    assert!(first >= 1, "version must be monotonic and non-zero");

    // 2. Another client/process (CLI-style) writes state + Vault directly. The
    // watcher sees a state-consistent write and still publishes a change
    // boundary so attached UIs refresh without waiting for a poll.
    let service = fixture.service();
    let created = create_memory_note(
        &service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "other client memory",
            "otherclientmarker is a fact saved by another process.",
        ),
        &MemoryActor::user(),
        "2026-12-31T00:00:00Z",
        false,
    )
    .unwrap();
    let second = next_mindspace_change(&mut events, &fixture.space_id).await;
    assert!(
        second > first,
        "change versions must increase: first={first} second={second}"
    );
    let node = fixture
        .service()
        .state()
        .get_node_by_path(&fixture.space_id, &created.path)
        .unwrap();
    assert!(
        node.is_some(),
        "other-client memory note was not visible in state"
    );
}
