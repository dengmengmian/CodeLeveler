//! Exercise the Dream boundary against the normal Markdown and state stores.

use super::*;
use leveler_mindspace::{MindSpaceConfig, SpaceKind, init_space};
use serde_json::{Value, json};

const NOW: &str = "2026-12-31T08:00:00Z";

struct Fixture {
    _root: tempfile::TempDir,
    binding: ResolvedBinding,
    service: MindSpaceService,
    actor: MemoryActor,
    lease: ScopeLease,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let config =
            MindSpaceConfig::for_paths(root.path().join("vault"), root.path().join("state"));
        let space = init_space(&config, "Dream", SpaceKind::Personal).unwrap();
        let service = MindSpaceService::open_existing(&config, Some(&space.space_id)).unwrap();
        let capture_root = config.state_path.join("capture").join(&space.space_id);
        let capture_layout = leveler_mindspace::memory_engine::CaptureScopeLayout::mindspace(
            &capture_root,
            capture_root.join("memory_state.sqlite"),
            &space.space_id,
        );
        let lease = service
            .state()
            .acquire_scope_lease(
                &dream_lease_scope(&space.space_id),
                "fixture",
                leveler_core::now().timestamp(),
                MEMORY_DREAM_LEASE,
            )
            .unwrap();
        Self {
            lease,
            _root: root,
            binding: ResolvedBinding {
                config,
                space_id: space.space_id,
                capture_root,
                capture_layout,
            },
            service,
            actor: MemoryActor {
                actor: "dream".to_owned(),
                ..MemoryActor::user()
            },
        }
    }

    fn seed(&self, scope: MemoryScope, title: &str, status: NodeStatus) -> String {
        let mut draft = MemoryNoteDraft::new(
            scope,
            MemoryCategory::Preferences,
            title,
            &format!("Fact about {title}"),
        );
        draft.status = status;
        draft.trust = if status == NodeStatus::Draft {
            NodeTrust::Claimed
        } else {
            NodeTrust::EvidenceBacked
        };
        create_memory_note(&self.service, draft, &self.actor, NOW, false)
            .unwrap()
            .path
    }

    fn note(&self, title: &str) -> String {
        self.seed(MemoryScope::Global, title, NodeStatus::Active)
    }

    fn collect(&self, scopes: &[MemoryScope]) -> Option<DreamInput> {
        collect_input(
            &self.binding,
            scopes,
            self.lease.clone(),
            &self.actor,
            true,
            1,
        )
        .unwrap()
    }

    fn apply(&self, input: &DreamInput, operations: Value) -> Result<MemoryDreamReport, String> {
        let plan = serde_json::from_value::<RawPlan>(json!({"operations":operations}))
            .map_err(|error| error.to_string())?;
        apply_plan(
            &self.binding.config,
            &self.binding.space_id,
            input,
            &plan,
            &[MemoryScope::Global, project()],
            &self.actor,
            NOW,
        )
    }

    fn status(&self, path: &str) -> NodeStatus {
        resolve_memory_node(&self.service, path).unwrap().status
    }
}

fn project() -> MemoryScope {
    MemoryScope::Project {
        project_key: "alpha".to_owned(),
    }
}

#[test]
fn invalid_plan_is_rejected_before_any_mutation_or_cursor_advance() {
    let f = Fixture::new();
    let a = f.note("First");
    let b = f.note("Second");
    let input = f.collect(&[MemoryScope::Global]).unwrap();
    for operations in [
        json!([{"op":"archive","paths":[a]},{"op":"archive","paths":["missing.md"]}]),
        json!([{"op":"unknown"}]),
        json!([{"op":"merge","paths":[a,a],"title":"Joined","body":"text"}]),
        json!([{"op":"supersede","paths":[a],"replace_path":a}]),
        json!([{"op":"noop","paths":[b]}]),
        json!([{"op":"noop"},{"op":"archive","paths":[b]}]),
        json!([{"op":"archive","paths":[a]},{"op":"archive","paths":[a]}]),
        json!([{"op":"merge","paths":[a,b],"title":" ","body":"test"}]),
        json!([{"op":"promote","paths":[a],"title":"test","body":""}]),
        json!([{"op":"archive","paths":[a],"replace_path":b}]),
        Value::Array(vec![json!({"op":"noop"}); MEMORY_DREAM_MAX_OPS + 1]),
    ] {
        assert!(
            f.apply(&input, operations.clone()).is_err(),
            "accepted {operations}"
        );
        assert_eq!(f.status(&a), NodeStatus::Active);
        assert_eq!(f.status(&b), NodeStatus::Active);
        assert_eq!(f.collect(&[MemoryScope::Global]).unwrap().notes.len(), 2);
    }
}

#[test]
fn no_change_does_not_consume_unseen_notes_with_matching_timestamp_or_other_scopes() {
    let f = Fixture::new();
    let other = f.seed(project(), "Other", NodeStatus::Active);
    let first = f.note("First");
    let input = f.collect(&[MemoryScope::Global]).unwrap();
    assert_eq!(input.notes[0].path, first);
    let second = f.note("Second");
    f.apply(&input, json!([])).unwrap();
    let remaining = f
        .collect(&[MemoryScope::Global])
        .expect("same timestamp pending");
    assert_eq!(remaining.notes.len(), 1);
    assert_eq!(remaining.notes[0].path, second);
    f.apply(&remaining, json!([{"op":"noop"}])).unwrap();
    assert!(f.collect(&[MemoryScope::Global]).is_none());
    let input = f
        .collect(&[project()])
        .expect("unseen project still pending");
    assert_eq!(input.notes[0].path, other);
}

#[test]
fn in_flight_markdown_edit_prevents_stale_plan_and_preserves_the_file() {
    let f = Fixture::new();
    let a = f.note("Changed");
    let b = f.note("Stable");
    let input = f.collect(&[MemoryScope::Global]).unwrap();
    let path = f.binding.config.vault_path.join(&a);
    let edited = format!(
        "{}\nExternal fact.\n",
        std::fs::read_to_string(&path).unwrap()
    );
    std::fs::write(&path, &edited).unwrap();
    assert!(
        f.apply(&input, json!([{"op":"archive","paths":[b,a]}]))
            .is_err()
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), edited);
    assert_eq!(f.status(&b), NodeStatus::Active);
    f.service.reconcile().unwrap();
    assert!(f.apply(&input, json!([])).is_err());
    assert!(f.collect(&[MemoryScope::Global]).is_some());
}

#[test]
fn one_dream_operation_cannot_transfer_facts_between_scopes() {
    let f = Fixture::new();
    let a = f.note("Global");
    let b = f.seed(project(), "Project", NodeStatus::Active);
    let input = f.collect(&[MemoryScope::Global, project()]).unwrap();
    for operation in [
        json!({"op":"supersede","paths":[a],"replace_path":b}),
        json!({"op":"merge","paths":[a,b],"title":"Mixed","body":"both"}),
        json!({"op":"promote","paths":[a,b],"title":"Mixed","body":"both"}),
    ] {
        assert!(f.apply(&input, json!([operation])).is_err());
        assert_eq!(f.status(&a), NodeStatus::Active);
        assert_eq!(f.status(&b), NodeStatus::Active);
    }
}

#[test]
fn draft_evidence_cannot_silently_replace_or_upgrade_an_active_fact() {
    let f = Fixture::new();
    let a = f.note("Confirmed");
    let b = f.seed(MemoryScope::Global, "Inferred", NodeStatus::Draft);
    let input = f.collect(&[MemoryScope::Global]).unwrap();
    for operation in [
        json!({"op":"merge","paths":[a,b],"title":"Mixed","body":"both"}),
        json!({"op":"supersede","paths":[a],"replace_path":b}),
    ] {
        assert!(f.apply(&input, json!([operation])).is_err());
        assert_eq!(f.status(&a), NodeStatus::Active);
        assert_eq!(f.status(&b), NodeStatus::Draft);
    }
}

#[test]
fn stale_or_cancelled_owner_cannot_apply_a_late_response_or_consume_the_next_run() {
    let mut f = Fixture::new();
    let path = f.note("Cancellation");
    let scope = &[MemoryScope::Global];
    let old = f.collect(scope).unwrap();
    let state = f.service.state();
    state
        .set_meta(&cancel_key(&f.binding.space_id), &f.lease.owner)
        .unwrap();
    let archive = json!([{"op":"archive","paths":[path]}]);
    assert!(f.apply(&old, archive.clone()).is_err());
    assert_eq!(f.status(&path), NodeStatus::Active);
    assert!(
        state
            .release_scope_lease(&f.lease.scope_key, &f.lease.owner, f.lease.generation)
            .unwrap()
    );
    f.lease = state
        .acquire_scope_lease(
            &f.lease.scope_key,
            "next-owner",
            leveler_core::now().timestamp(),
            MEMORY_DREAM_LEASE,
        )
        .unwrap();
    assert!(f.apply(&old, archive.clone()).is_err());
    let new = f.collect(scope).unwrap();
    assert_eq!(f.apply(&new, archive).unwrap().archived, 1);
    assert_eq!(f.status(&path), NodeStatus::Archived);
}

#[test]
fn forgotten_input_cannot_be_materialized_by_a_late_merge() {
    let f = Fixture::new();
    let a = f.note("Keep");
    let b = f.note("Erase");
    let input = f.collect(&[MemoryScope::Global]).unwrap();
    leveler_mindspace::memory::forget_memory_note(
        &f.service,
        &b,
        None,
        &MemoryActor::user(),
        leveler_mindspace::forget::ForgetReason::UserRequest,
    )
    .unwrap();
    assert!(
        f.apply(
            &input,
            json!([{"op":"merge","paths":[a,b],"title":"Joined","body":"Fact about Erase"}])
        )
        .is_err()
    );
    let remaining = f.collect(&[MemoryScope::Global]).unwrap();
    assert_eq!(remaining.notes.len(), 1);
    assert_eq!(remaining.notes[0].path, a);
    assert!(!f.binding.config.vault_path.join(b).exists());
}

#[test]
fn oversized_invalid_output_cannot_consume_its_source_revisions() {
    let f = Fixture::new();
    let a = f.note("One");
    let b = f.note("Two");
    let input = f.collect(&[MemoryScope::Global]).unwrap();
    assert!(
        f.apply(
            &input,
            json!([{"op":"merge","paths":[a,b],"title":"X".repeat(500),"body":"invalid title"}])
        )
        .is_err()
    );
    assert_eq!(f.status(&a), NodeStatus::Active);
    assert_eq!(f.collect(&[MemoryScope::Global]).unwrap().notes.len(), 2);
}

#[test]
fn failed_cursor_write_preserves_unprocessed_revisions_for_retry() {
    let f = Fixture::new();
    let path = f.note("Retain after failed checkpoint");
    let input = f.collect(&[MemoryScope::Global]).unwrap();
    // Inject a real storage error only in this disposable database. Neither
    // fixture setup nor recovery fabricates a node or a successful checkpoint.
    let db = rusqlite::Connection::open(f.binding.config.state_db_path()).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_checkpoint BEFORE INSERT ON meta
         WHEN NEW.key GLOB 'memory_dream_cursor*'
         BEGIN SELECT RAISE(ABORT, 'checkpoint write failed'); END;",
    )
    .unwrap();
    let failure = f.apply(&input, json!([])).unwrap_err();
    assert!(failure.contains("checkpoint write failed"), "{failure}");
    assert_eq!(f.status(&path), NodeStatus::Active);
    db.execute_batch("DROP TRIGGER reject_checkpoint").unwrap();
    let retry = f.collect(&[MemoryScope::Global]).unwrap();
    assert_eq!(retry.notes.len(), 1);
    assert_eq!(retry.notes[0].path, path);
    assert!(f.apply(&retry, json!([])).unwrap().ran);
    assert!(f.collect(&[MemoryScope::Global]).is_none());
}

#[test]
fn valid_correction_updates_only_the_older_eligible_source() {
    let f = Fixture::new();
    let old = f.note("Earlier");
    let current = f.note("Corrected");
    let input = f.collect(&[MemoryScope::Global]).unwrap();
    let correction = json!([{"op":"supersede","paths":[old],"replace_path":current}]);
    assert_eq!(f.apply(&input, correction.clone()).unwrap().superseded, 1);
    assert_eq!(f.status(&old), NodeStatus::Superseded);
    assert_eq!(f.status(&current), NodeStatus::Active);
    assert!(f.apply(&input, correction).is_err());
    assert!(f.collect(&[MemoryScope::Global]).is_none());
}

#[test]
fn merged_output_does_not_schedule_its_own_reconsolidation() {
    let f = Fixture::new();
    let a = f.note("Merge one");
    let b = f.note("Merge two");
    let input = f.collect(&[MemoryScope::Global]).unwrap();
    let merge = json!([{"op":"merge","paths":[a,b],"title":"Pair","body":"Fact about Merge one and Merge two."}]);
    assert_eq!(f.apply(&input, merge.clone()).unwrap().merged, 1);
    assert!(f.apply(&input, merge).is_err());
    assert!(f.collect(&[MemoryScope::Global]).is_none());
    let notes = list_memory_nodes(
        &f.service,
        &[MemoryScope::Global],
        Some(&[NodeStatus::Active]),
        None,
    )
    .unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].node.title, "Pair");
}

#[test]
fn only_a_single_complete_structured_call_can_mean_no_change() {
    let mut response = leveler_model::ModelResponse {
        request_id: leveler_core::RequestId::new("dream-test"),
        message: Message::text(Role::Assistant, ""),
        finish_reason: FinishReason::Stop,
        usage: Default::default(),
    };
    assert!(parse_plan(&response).is_err());
    response.message = Message::text(Role::Assistant, "No changes");
    assert!(parse_plan(&response).is_err());

    let tool = |name: &str, arguments: Value| ContentPart::ToolCall {
        call: leveler_model::ToolCall {
            id: leveler_core::ToolCallId::new("fixture"),
            name: name.into(),
            arguments,
        },
    };
    let schema = jsonschema::validator_for(&tool_schema()).unwrap();
    for invalid in [
        Value::Null,
        json!({}),
        json!({"operations":null}),
        json!({"operations":[],"changes":[]}),
        json!({"operations":[{"op":"noop","unknown":true}]}),
        json!({"operations":[{"op":"promote","paths":["x"]}]}),
        json!({"operations":[{"op":"supersede","paths":["x","y"],"replace_path":"z"}]}),
    ] {
        assert!(!schema.is_valid(&invalid));
        response.message.content = vec![tool(MEMORY_DREAM_TOOL_NAME, invalid)];
        assert!(parse_plan(&response).is_err());
    }
    let noop = json!({"operations":[]});
    assert!(schema.is_valid(&noop));
    response.message.content = vec![tool("other", noop.clone())];
    assert!(parse_plan(&response).is_err());
    let valid = tool(MEMORY_DREAM_TOOL_NAME, noop);
    response.message.content = vec![valid.clone(), valid.clone()];
    assert!(parse_plan(&response).is_err());
    response.message.content = vec![valid];
    response.finish_reason = FinishReason::Length;
    assert!(parse_plan(&response).is_err());
    response.finish_reason = FinishReason::ToolCalls;
    assert!(parse_plan(&response).unwrap().operations.is_empty());
}

#[test]
fn explicit_markdown_is_effective_without_a_duplicate_or_knowledge_proposal() {
    let f = Fixture::new();
    let mut draft = MemoryNoteDraft::new(
        MemoryScope::Global,
        MemoryCategory::Preferences,
        "Explicit fact",
        "Local fixture identifier is sample-48.",
    );
    draft.status = NodeStatus::Active;
    draft.trust = NodeTrust::UserAuthored;
    let written = create_memory_note(&f.service, draft, &MemoryActor::user(), NOW, true).unwrap();
    assert_eq!(written.status, "applied");
    let path = f.binding.config.vault_path.join(&written.path);
    let original = std::fs::read_to_string(&path).unwrap();
    assert!(original.contains("sample-48"));
    assert_eq!(f.status(&written.path), NodeStatus::Active);
    assert!(f.collect(&[MemoryScope::Global]).is_none());
    let a = f.note("Other");
    let input = f.collect(&[MemoryScope::Global]).unwrap();
    assert_eq!(input.notes.len(), 1);
    assert_eq!(input.notes[0].path, a);
    assert!(
        f.apply(&input, json!([{"op":"archive","paths":[written.path]}]))
            .is_err()
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), original);
}

#[test]
fn a_preexisting_node_id_cannot_acknowledge_a_merge_without_new_content() {
    let f = Fixture::new();
    let a = f.note("First");
    let b = f.note("Second");
    let input = f.collect(&[MemoryScope::Global]).unwrap();
    let versions = input
        .sources
        .values()
        .map(|node| (node.node.node_id.clone(), revision_key(&node.node)))
        .collect::<BTreeMap<_, _>>();
    let seed = serde_json::to_vec(&versions).unwrap();
    let mut draft = MemoryNoteDraft::new(
        MemoryScope::Global,
        MemoryCategory::Preferences,
        "Unrelated",
        "Independent manual note.",
    );
    draft.status = NodeStatus::Active;
    draft.trust = NodeTrust::UserAuthored;
    draft.node_id =
        Some(leveler_mindspace::ids::deterministic_id("nd", "msm-dream-merge-v1", &seed).unwrap());
    create_memory_note(&f.service, draft, &MemoryActor::user(), NOW, true).unwrap();
    let operation =
        json!([{"op":"merge","paths":[a,b],"title":"Merged","body":"First and second"}]);
    if f.apply(&input, operation).is_ok() {
        let active = list_memory_nodes(
            &f.service,
            &[MemoryScope::Global],
            Some(&[NodeStatus::Active]),
            None,
        )
        .unwrap();
        assert!(active.iter().any(|m| m.node.title == "Merged"));
        assert!(active.iter().any(|m| m.node.title == "Unrelated"));
    } else {
        assert_eq!(f.status(&a), NodeStatus::Active);
        assert_eq!(f.status(&b), NodeStatus::Active);
    }
}
