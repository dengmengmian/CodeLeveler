//! Measure the exact capture payload and the independent turn recall brief.
//! Only the external scorer knows which facts are expected.
use super::*;
use crate::mindspace::recall::render_recall_brief_with_assets;
use leveler_mindspace::memory::{memory_note_path, render_memory_note};
use leveler_mindspace::memory_engine::CaptureScopeLayout;
use leveler_mindspace::{MindSpaceConfig, SpaceKind, init_space};
use serde::Deserialize;
use serde_json::json;
use std::fs;
use std::time::Instant;

#[derive(Deserialize)]
struct Note {
    key: String,
    title: String,
    body: String,
    scope: MemoryScope,
    status: String,
    created: String,
    aliases: Vec<String>,
}

#[derive(Deserialize)]
struct Query {
    id: String,
    query: String,
    context: String,
    project: Option<String>,
    bot: Option<String>,
}

#[derive(Deserialize)]
struct Fixture {
    notes: Vec<Note>,
    cases: Vec<Query>,
}

fn fixture_binding(root: &std::path::Path) -> ResolvedBinding {
    let config = MindSpaceConfig::for_paths(root.join("vault"), root.join("state"));
    let space_id = init_space(&config, "Retrieval", SpaceKind::Personal)
        .unwrap()
        .space_id;
    let capture_root = config.state_path.join("capture").join(&space_id);
    let capture_layout = CaptureScopeLayout::mindspace(
        &capture_root,
        capture_root.join("memory_state.sqlite"),
        &space_id,
    );
    ResolvedBinding {
        config,
        space_id,
        capture_root,
        capture_layout,
    }
}

fn materialize(binding: &ResolvedBinding, note: &Note) -> (String, String) {
    let category = MemoryCategory::Preferences;
    let path = memory_note_path(&note.scope, category, &note.key).unwrap();
    let mut draft = MemoryNoteDraft::new(note.scope.clone(), category, &note.title, &note.body);
    draft.aliases.clone_from(&note.aliases);
    match note.status.as_str() {
        "active" | "forget" => {}
        "draft" => draft.status = NodeStatus::Draft,
        "expired" => draft.valid_until = Some("2010-01-01T00:00:00Z".to_owned()),
        "future" => draft.valid_from = Some("2099-01-01T00:00:00Z".to_owned()),
        other => panic!("unrecognized fixture lifecycle {other}"),
    }
    let node_id = deterministic_id("nd", "retrieval", path.as_bytes()).unwrap();
    let md = render_memory_note(&binding.space_id, &node_id, &draft, &note.created).unwrap();
    let absolute = binding.config.vault_path.join(&path);
    fs::create_dir_all(absolute.parent().unwrap()).unwrap();
    fs::write(absolute, md).unwrap();
    (path, node_id)
}

fn snapshot(service: &MindSpaceService) -> Vec<(String, String, String)> {
    let mut rows = Vec::new();
    for node in service.list_nodes(false).unwrap() {
        let (_, hash) = service.vault().read_node_file(&node.path).unwrap();
        assert_eq!(node.content_hash, hash);
        rows.push((node.path, node.status.as_str().to_owned(), hash));
    }
    rows.sort();
    rows
}

#[test]
#[ignore = "run via scripts/msm_batch/retrieval.py with a frozen fixture"]
fn msm_retrieval_benchmark() {
    let data = fs::read(std::env::var_os("MSM_RETRIEVAL_INPUT").unwrap()).unwrap();
    let fixture: Fixture = serde_json::from_slice(&data).unwrap();
    let root = tempfile::tempdir().unwrap();
    let binding = fixture_binding(root.path());
    let service =
        MindSpaceService::open_existing(&binding.config, Some(&binding.space_id)).unwrap();
    let mut forgotten = Vec::new();
    let mut paths = HashMap::new();
    let mut node_ids = HashMap::new();
    for note in &fixture.notes {
        let (path, node_id) = materialize(&binding, note);
        if note.status == "forget" {
            forgotten.push(path.clone());
        }
        assert!(paths.insert(note.key.clone(), path).is_none());
        assert!(node_ids.insert(note.key.clone(), node_id).is_none());
    }
    let start = Instant::now();
    let report = service.reconcile().unwrap();
    let cold_us = start.elapsed().as_micros();
    assert!(
        report.adopted_existing_identity >= fixture.notes.len(),
        "{report:?}"
    );
    for path in &forgotten {
        forget_memory_note(
            &service,
            path,
            None,
            &MemoryActor::user(),
            ForgetReason::UserRequest,
        )
        .unwrap();
        assert!(!binding.config.vault_path.join(path).exists());
    }
    let first = fixture
        .notes
        .iter()
        .find(|note| note.status == "active")
        .unwrap();
    let path = binding.config.vault_path.join(&paths[&first.key]);
    let mut text = fs::read_to_string(&path).unwrap();
    text.push_str("\n\n");
    fs::write(&path, text).unwrap();
    let start = Instant::now();
    let delta = service.reconcile().unwrap();
    let update_us = start.elapsed().as_micros();
    assert_eq!(delta.external_edits, 1, "{delta:?}");
    let initial = snapshot(&service);
    let index_bytes = fs::metadata(binding.config.index_db_path()).unwrap().len();
    let header = json!({
        "cold_us":cold_us,"update_us":update_us,"paths":paths,"node_ids":node_ids,"index_bytes":index_bytes,
        "max_bytes":CAPTURE_CANDIDATE_MAX_BYTES,"max_notes":CAPTURE_CANDIDATE_MAX_NOTES,
    });
    println!("MSM_ROW {header}");
    for case in &fixture.cases {
        let context = MemorySessionContext {
            project_key: case.project.clone(),
            bot_id: case.bot.clone(),
            ..Default::default()
        };
        let scopes = context.recall_scopes();
        let writable: Vec<_> = scopes
            .iter()
            .filter(|scope| actor_may_write_scope(&context.actor(), scope))
            .cloned()
            .collect();
        // These two strings are successive admitted user messages in one
        // extraction range. Turn recall sees only the current question.
        let query = format!("{} {}", case.context, case.query);
        assert!(query.len() <= 1200);
        let start = Instant::now();
        let set =
            build_capture_candidates(&binding, &writable, &query, CAPTURE_CANDIDATE_MAX_BYTES)
                .unwrap_or_default();
        let elapsed_us = start.elapsed().as_micros();
        assert!(set.rendered.len() <= CAPTURE_CANDIDATE_MAX_BYTES);
        let start = Instant::now();
        let brief = render_recall_brief_with_assets(
            &service,
            &case.id,
            &case.query,
            (6, 6144),
            None,
            &scopes,
            &Default::default(),
        )
        .unwrap()
        .unwrap_or_default();
        let recall_us = start.elapsed().as_micros();
        let row = json!({
            "id":case.id,"elapsed_us":elapsed_us,"recall_us":recall_us,
            "tokens":leveler_model::estimate_text(&set.rendered),
            "rendered":set.rendered,"brief":brief.as_ref(),
        });
        println!("MSM_ROW {row}");
    }
    assert_eq!(snapshot(&service), initial, "read changed the vault");
    println!(
        "MSM_ROW {}",
        json!({"unchanged":true,"snapshotted":initial.len()})
    );
}

fn add_note(binding: &ResolvedBinding, key: &str, body: &str, status: &str) -> String {
    materialize(
        binding,
        &Note {
            key: key.into(),
            title: key.into(),
            body: body.into(),
            scope: MemoryScope::Global,
            status: status.into(),
            created: "2003-05-18T00:00:00Z".into(),
            aliases: Vec::new(),
        },
    )
    .0
}

#[test]
fn core_memory_matches_recall_validity_and_rejects_stale_revisions() {
    let root = tempfile::tempdir().unwrap();
    let binding = fixture_binding(root.path());
    let service =
        MindSpaceService::open_existing(&binding.config, Some(&binding.space_id)).unwrap();
    add_note(&binding, "past", "OldAmber", "expired");
    add_note(&binding, "upcoming", "FutureLime", "future");
    add_note(&binding, "present", "ActiveAster", "active");
    let edited = add_note(&binding, "stale", "Quill", "active");
    service.reconcile().unwrap();
    fs::write(binding.config.vault_path.join(edited), "unverified change").unwrap();
    let core = build_core_memory(&binding, &[MemoryScope::Global]).unwrap();
    assert!(core.body.contains("ActiveAster"));
    assert_eq!(core.complete.len(), 1);
    for marker in [
        "OldAmber",
        "FutureLime",
        "stale",
        "Quill",
        "unverified change",
    ] {
        assert!(!core.body.contains(marker), "unexpected core item {marker}");
    }
}

#[test]
fn recall_omits_only_a_complete_core_copy_at_the_same_revision() {
    let root = tempfile::tempdir().unwrap();
    let binding = fixture_binding(root.path());
    let service =
        MindSpaceService::open_existing(&binding.config, Some(&binding.space_id)).unwrap();
    let same_title = |key: &str, body: &str| {
        materialize(
            &binding,
            &Note {
                key: key.into(),
                title: "Quill".into(),
                body: body.into(),
                scope: MemoryScope::Global,
                status: "active".into(),
                created: "2003-05-18T00:00:00Z".into(),
                aliases: Vec::new(),
            },
        )
        .1
    };
    let fully_shown = same_title("one", "Quill opens at nine.");
    let two_facts = same_title("two", "Quill opens at nine.\nQuill closes at eleven.");
    let long = same_title("three", &format!("Quill {} lighthouse", "x".repeat(180)));
    service.reconcile().unwrap();
    let scopes = [MemoryScope::Global];
    let mut core = build_core_memory(&binding, &scopes).unwrap();
    assert!(core.body.contains("Quill opens at nine."));
    assert!(!core.body.contains("closes at eleven"));
    assert!(!core.body.contains("lighthouse"));
    assert!(core.complete.contains_key(&fully_shown));
    assert!(!core.complete.contains_key(&two_facts));
    assert!(!core.complete.contains_key(&long));
    let recall = |complete: &HashMap<String, String>| {
        render_recall_brief_with_assets(
            &service,
            "quill",
            "Quill",
            (6, 6144),
            None,
            &scopes,
            complete,
        )
        .unwrap()
        .unwrap()
    };
    let brief = recall(&core.complete);
    assert!(!brief.contains(&fully_shown));
    assert!(brief.contains("closes at eleven"));
    assert!(brief.contains("lighthouse"));
    core.complete
        .insert(fully_shown.clone(), "old-revision".into());
    assert!(recall(&core.complete).contains(&fully_shown));
}

#[test]
fn capture_requires_current_body_and_lifecycle_including_recency_backfill() {
    let root = tempfile::tempdir().unwrap();
    let binding = fixture_binding(root.path());
    let service =
        MindSpaceService::open_existing(&binding.config, Some(&binding.space_id)).unwrap();
    let stale = add_note(&binding, "edited", "Quill budget is 42.", "active");
    add_note(&binding, "expired", "Quill budget was 71.", "expired");
    add_note(&binding, "draft", "Quill budget might be 90.", "draft");
    let current = add_note(&binding, "current", "Quill budget is 62.", "active");
    service.reconcile().unwrap();
    fs::write(
        binding.config.vault_path.join(stale),
        "Quill unauthorized update.",
    )
    .unwrap();
    for q in ["Quill", "unmatchedxyz"] {
        let set = build_capture_candidates(&binding, &[MemoryScope::Global], q, 2400).unwrap();
        assert!(!set.refs.is_empty());
        assert!(
            set.refs.iter().all(|r| r.path == current),
            "{}",
            set.rendered
        );
    }
}

#[test]
fn capture_renders_a_late_fact_and_binds_it_to_the_actual_revision() {
    let root = tempfile::tempdir().unwrap();
    let binding = fixture_binding(root.path());
    let service =
        MindSpaceService::open_existing(&binding.config, Some(&binding.space_id)).unwrap();
    let wanted = "The Osaka workshop closes on weekends.";
    let body = format!("{}{wanted}", "Unrelated seasonal schedule.\n".repeat(80));
    let path = add_note(&binding, "workshop", &body, "active");
    service.reconcile().unwrap();
    let set =
        build_capture_candidates(&binding, &[MemoryScope::Global], "Osaka workshop", 300).unwrap();
    assert!(set.rendered.contains(wanted), "{}", set.rendered);
    let fact = set
        .refs
        .iter()
        .find(|r| r.fact_text.as_deref() == Some(wanted))
        .unwrap();
    assert_eq!(fact.fact_hash, Some(fact_line_hash(wanted)));
    assert_eq!(
        fact.node_hash,
        service.get_node(&path).unwrap().content_hash
    );
    assert!(set.rendered.len() <= 300);
}

#[test]
fn capture_finds_a_late_fact_when_bytes_run_out_before_the_row_limit() {
    let root = tempfile::tempdir().unwrap();
    let binding = fixture_binding(root.path());
    let service =
        MindSpaceService::open_existing(&binding.config, Some(&binding.space_id)).unwrap();
    let wanted = "Osaka workshop closes at 5pm.";
    let mut body = String::new();
    for i in 0..9 {
        body.push_str(&format!("Plan {i} {}\n", "行".repeat(100)));
    }
    body.push_str(wanted);
    add_note(&binding, "timetable", &body, "active");
    service.reconcile().unwrap();
    let set =
        build_capture_candidates(&binding, &[MemoryScope::Global], "Osaka workshop", 2400).unwrap();
    assert!(set.rendered.contains(wanted));
    assert!(set.rendered.len() <= 2400);
    let brief = render_recall_brief_with_assets(
        &service,
        "single-line",
        "Osaka workshop",
        (6, 6144),
        None,
        &[MemoryScope::Global],
        &Default::default(),
    )
    .unwrap()
    .expect("an authorized single-line excerpt must survive framing");
    assert!(brief.contains(wanted));
}
