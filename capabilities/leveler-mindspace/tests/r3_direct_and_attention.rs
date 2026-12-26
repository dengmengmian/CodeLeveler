mod common;

use leveler_mindspace::ids::new_id;
use leveler_mindspace::model::{
    BaseTarget, Change, EvidenceLevel, NodeStatus, Observation, ObservationKind, ObservationStatus,
    ProposalKind, ProposalOrigin, ProposalRisk, ProposalState, RevisionReason, Source, SourceKind,
    SourceStatus, now_utc_rfc3339,
};
use leveler_mindspace::proposal::{ProposalDraft, create_proposal};
use leveler_mindspace::state::IssueUserAction;
use leveler_mindspace::user::{
    UserNoteDraft, create_user_note, restore_user_revision, update_user_note,
};
use leveler_mindspace::{IssueKind, IssueStatus, StateStore};

fn now() -> String {
    now_utc_rfc3339()
}

fn insert_evidence(state: &StateStore, space_id: &str, statement: &str) -> (String, String) {
    let source_id = new_id("src").unwrap();
    state
        .insert_source(&Source {
            schema_version: 1,
            source_id: source_id.clone(),
            space_id: space_id.to_owned(),
            kind: SourceKind::AgentSessionTurn,
            locator: serde_json::json!({"note": "test"}),
            content_hash: Some(blake3::hash(statement.as_bytes()).to_hex().to_string()),
            artifact_ref: None,
            captured_at: now(),
            evidence_level: EvidenceLevel::Claimed,
            verification_note: None,
            status: SourceStatus::Active,
        })
        .unwrap();
    let observation_id = new_id("obs").unwrap();
    state
        .insert_observation(&Observation {
            schema_version: 1,
            observation_id: observation_id.clone(),
            space_id: space_id.to_owned(),
            source_id: Some(source_id.clone()),
            kind: ObservationKind::Project,
            statement: statement.to_owned(),
            body: None,
            topic_hint: None,
            keywords: vec!["test".to_owned()],
            aliases: Vec::new(),
            status: ObservationStatus::Pending,
            content_hash: blake3::hash(statement.as_bytes()).to_hex().to_string(),
            created_at: now(),
            consumed_by_operation: None,
            origin: serde_json::json!({"job_id": "job-test"}),
        })
        .unwrap();
    (source_id, observation_id)
}

#[test]
fn defer_and_conflict_issues_persist_dedup_and_survive_reopen() {
    let fx = common::fixture();
    let space_id = &fx.space.space_id;
    let state = common::state(&fx);
    let (source_id, obs_id) = insert_evidence(&state, space_id, "The deploy uses blue-green.");

    let (defer, created) = state
        .record_knowledge_issue(
            space_id,
            IssueKind::Defer,
            None,
            Some("evidence is weak"),
            std::slice::from_ref(&obs_id),
            std::slice::from_ref(&source_id),
            "op_dream_1",
            Some(&serde_json::json!({"snapshot": "x"})),
            "dream",
            &now(),
        )
        .unwrap();
    assert!(created);
    assert_eq!(defer.status, IssueStatus::Open);
    assert_eq!(defer.revision, 1);

    // Re-assessing the same evidence with changed wording updates one issue.
    let (same, created) = state
        .record_knowledge_issue(
            space_id,
            IssueKind::Defer,
            None,
            Some("still insufficient evidence"),
            std::slice::from_ref(&obs_id),
            std::slice::from_ref(&source_id),
            "op_dream_2",
            None,
            "dream",
            &now(),
        )
        .unwrap();
    assert!(!created);
    assert_eq!(same.issue_id, defer.issue_id);
    assert_eq!(same.reason.as_deref(), Some("still insufficient evidence"));
    assert_eq!(
        state
            .list_knowledge_issues(space_id, None, None)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(state.list_issue_events(&defer.issue_id).unwrap().len(), 2);

    // A conflict targets the existing node and keeps its own kind/row.
    let (conflict, created) = state
        .record_knowledge_issue(
            space_id,
            IssueKind::Conflict,
            Some("nd_1"),
            Some("contradicts existing note"),
            std::slice::from_ref(&obs_id),
            std::slice::from_ref(&source_id),
            "op_dream_3",
            None,
            "dream",
            &now(),
        )
        .unwrap();
    assert!(created);
    assert_eq!(conflict.node_id.as_deref(), Some("nd_1"));

    // Reopen state from disk (process restart stand-in): both issues remain.
    drop(state);
    let reopened = StateStore::open_existing(&fx.config.state_db_path()).unwrap();
    assert_eq!(
        reopened
            .list_knowledge_issues(space_id, None, None)
            .unwrap()
            .len(),
        2
    );
    let fetched = reopened
        .get_knowledge_issue(space_id, &defer.issue_id)
        .unwrap()
        .unwrap();
    assert_eq!(fetched.observation_ids, vec![obs_id.clone()]);
    assert_eq!(fetched.source_ids, vec![source_id.clone()]);

    // Stale revision is refused; correct resolve succeeds and is idempotent.
    let stale = reopened
        .decide_knowledge_issue(
            space_id,
            &defer.issue_id,
            fetched.revision,
            IssueUserAction::Resolve,
            "usr_local",
            Some("handled"),
            &now(),
        )
        .unwrap();
    assert_eq!(stale.status, IssueStatus::Resolved);
    let repeated = reopened
        .decide_knowledge_issue(
            space_id,
            &defer.issue_id,
            stale.revision,
            IssueUserAction::Resolve,
            "usr_local",
            Some("handled"),
            &now(),
        )
        .unwrap();
    assert_eq!(repeated.revision, stale.revision);
    let events = reopened.list_issue_events(&defer.issue_id).unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| event.action == "resolved")
            .count(),
        1
    );

    let conflict_resolved = reopened
        .decide_knowledge_issue(
            space_id,
            &conflict.issue_id,
            conflict.revision,
            IssueUserAction::Ignore,
            "usr_local",
            Some("duplicate"),
            &now(),
        )
        .unwrap();
    assert_eq!(conflict_resolved.status, IssueStatus::Ignored);
}

#[test]
fn reassessment_attempt_is_persisted_idempotent_and_recovered_after_restart() {
    let fx = common::fixture();
    let space_id = &fx.space.space_id;
    let state = common::state(&fx);
    let (source_id, obs_id) = insert_evidence(&state, space_id, "Needs re-evaluation.");
    let (issue, _) = state
        .record_knowledge_issue(
            space_id,
            IssueKind::Conflict,
            Some("nd_1"),
            Some("unclear"),
            &[obs_id],
            &[source_id],
            "op_dream",
            None,
            "dream",
            &now(),
        )
        .unwrap();

    let started = state
        .begin_issue_reassessment(
            space_id,
            &issue.issue_id,
            Some(issue.revision),
            Some("op_reassess_a"),
            "usr_local",
            &now(),
        )
        .unwrap();
    assert_eq!(started.status, IssueStatus::Reassessing);
    assert_eq!(
        started.reassessment_operation_id.as_deref(),
        Some("op_reassess_a")
    );
    // Repeated request while in flight returns the same attempt.
    let repeated = state
        .begin_issue_reassessment(
            space_id,
            &issue.issue_id,
            Some(started.revision),
            Some("op_other"),
            "usr_local",
            &now(),
        )
        .unwrap();
    assert_eq!(
        repeated.reassessment_operation_id.as_deref(),
        Some("op_reassess_a")
    );
    // User status decisions are refused while reassessment runs.
    assert!(
        state
            .decide_knowledge_issue(
                space_id,
                &issue.issue_id,
                repeated.revision,
                IssueUserAction::Resolve,
                "usr_local",
                None,
                &now(),
            )
            .is_err()
    );

    // Simulate a process restart mid-reassessment.
    let recovered = state
        .recover_interrupted_reassessments(space_id, &now())
        .unwrap();
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].status, IssueStatus::Open);
    assert_eq!(
        recovered[0].reassessment_operation_id.as_deref(),
        Some("op_reassess_a")
    );

    // Retry reuses the persisted operation id for deterministic proposal ids.
    let retry = state
        .begin_issue_reassessment(
            space_id,
            &issue.issue_id,
            Some(recovered[0].revision),
            None,
            "usr_local",
            &now(),
        )
        .unwrap();
    assert_eq!(
        retry.reassessment_operation_id.as_deref(),
        Some("op_reassess_a")
    );
    let finished = state
        .finish_issue_reassessment(
            space_id,
            &issue.issue_id,
            IssueStatus::Open,
            Some("new evidence found"),
            serde_json::json!({"proposal_ids": ["prop_1"]}),
            "dream",
            &now(),
        )
        .unwrap();
    assert_eq!(finished.status, IssueStatus::Open);
    assert_eq!(finished.reassessment_operation_id, None);
    assert_eq!(
        finished.detail.as_ref().unwrap()["last_reassessment"]["proposal_ids"][0],
        "prop_1"
    );
    let events = state.list_issue_events(&issue.issue_id).unwrap();
    assert!(events.iter().any(|event| event.action == "reassessed"));
    assert!(
        events
            .iter()
            .any(|event| event.action == "reassessment_interrupted")
    );
}

#[test]
fn user_can_create_edit_and_restore_markdown_through_the_commit_authority() {
    let fx = common::fixture();
    let service = common::service(&fx);
    let principal = service.space().principal_id.clone();

    let created = create_user_note(
        &service,
        UserNoteDraft {
            directory: Some("03-Knowledge".to_owned()),
            filename: Some("My Direct Note".to_owned()),
            title: "My Direct Note".to_owned(),
            content: "First paragraph.\nSecond line.".to_owned(),
        },
        &principal,
        Some("session-r3"),
        &now(),
    )
    .unwrap();
    assert_eq!(created.status, "applied", "{created:?}");
    let node_id = created.node_id.clone().unwrap();
    let path = created.path.clone();
    assert_eq!(path, "03-Knowledge/My Direct Note.md");
    let first_content = std::fs::read_to_string(fx.config.vault_path.join(&path)).unwrap();
    assert!(first_content.contains("First paragraph.\nSecond line."));
    assert!(first_content.contains("mkp_node:"));
    let node = service.get_node(&node_id).unwrap();
    assert_eq!(node.status, NodeStatus::Active);
    assert_eq!(
        node.current_revision_id,
        created.revision_id.clone().unwrap()
    );
    let revisions = service
        .state()
        .list_revisions_for_node(&fx.space.space_id, &node_id)
        .unwrap();
    assert_eq!(revisions.len(), 1);
    assert_eq!(revisions[0].reason, RevisionReason::Create);
    assert_eq!(
        revisions[0].author.actor,
        leveler_mindspace::model::AuthorActor::User
    );
    // Index converged: the created note is searchable immediately.
    let hits = service
        .search("First paragraph", &Default::default())
        .unwrap();
    assert!(hits.results.iter().any(|hit| hit.node_id == node_id));

    // Stale hash is a truth-preserving conflict, not an overwrite.
    let stale = update_user_note(
        &service,
        &node_id,
        &"0".repeat(64),
        &node.current_revision_id,
        "# Changed\n\nnever written\n",
        &principal,
        None,
        &now(),
    )
    .unwrap();
    assert!(stale.is_conflicted(), "{stale:?}");
    assert_eq!(
        std::fs::read_to_string(fx.config.vault_path.join(&path)).unwrap(),
        first_content
    );

    let edited_content = first_content.replace("Second line.", "Edited line.");
    let edited = update_user_note(
        &service,
        &node_id,
        &node.content_hash,
        &node.current_revision_id,
        &edited_content,
        &principal,
        Some("session-r3"),
        &now(),
    )
    .unwrap();
    assert_eq!(edited.status, "applied", "{edited:?}");
    let edited_revision = edited.revision_id.clone().unwrap();
    assert_ne!(edited_revision, node.current_revision_id);
    let node_after_edit = service.get_node(&node_id).unwrap();
    let revisions = service
        .state()
        .list_revisions_for_node(&fx.space.space_id, &node_id)
        .unwrap();
    assert_eq!(revisions.len(), 2);
    assert_eq!(
        revisions[1].parent_revision_id.as_deref(),
        Some(node.current_revision_id.as_str())
    );
    assert_eq!(revisions[1].reason, RevisionReason::Edit);
    assert_eq!(
        std::fs::read_to_string(fx.config.vault_path.join(&path)).unwrap(),
        edited_content
    );

    // Restore the first revision as a new revert revision.
    let restored = restore_user_revision(
        &service,
        &node_id,
        &node.current_revision_id,
        &node_after_edit.content_hash,
        &node_after_edit.current_revision_id,
        &principal,
        Some("session-r3"),
        &now(),
    )
    .unwrap();
    assert_eq!(restored.status, "applied", "{restored:?}");
    let restored_node = service.get_node(&node_id).unwrap();
    assert_eq!(
        std::fs::read_to_string(fx.config.vault_path.join(&path)).unwrap(),
        first_content
    );
    let revisions = service
        .state()
        .list_revisions_for_node(&fx.space.space_id, &node_id)
        .unwrap();
    assert_eq!(revisions.len(), 3);
    assert_eq!(revisions[2].reason, RevisionReason::Revert);
    assert_eq!(revisions[2].content_hash, node.content_hash);
    assert_eq!(
        restored_node.current_revision_id,
        restored.revision_id.unwrap()
    );

    // Edit history is audited for the user principal.
    let audits = service
        .state()
        .list_audit_entries(
            &fx.space.space_id,
            &[
                "user_note_created",
                "user_note_updated",
                "revision_restored",
            ],
            20,
        )
        .unwrap();
    assert_eq!(audits.len(), 3);
}

#[test]
fn user_note_gates_reject_traversal_secrets_and_duplicate_paths() {
    let fx = common::fixture();
    let service = common::service(&fx);
    let principal = service.space().principal_id.clone();

    for directory in [
        "../outside",
        "/abs",
        "03-Knowledge/../evil",
        ".obsidian",
        "a\\b",
    ] {
        let outcome = create_user_note(
            &service,
            UserNoteDraft {
                directory: Some(directory.to_owned()),
                filename: Some("note".to_owned()),
                title: "Note".to_owned(),
                content: "body".to_owned(),
            },
            &principal,
            None,
            &now(),
        );
        assert!(outcome.is_err(), "directory {directory} was accepted");
    }
    for filename in ["../evil", "a/b", ".hidden", "CON", "home"] {
        let outcome = create_user_note(
            &service,
            UserNoteDraft {
                directory: Some("03-Knowledge".to_owned()),
                filename: Some(filename.to_owned()),
                title: "Note".to_owned(),
                content: "body".to_owned(),
            },
            &principal,
            None,
            &now(),
        );
        assert!(outcome.is_err(), "filename {filename} was accepted");
    }
    let secret = create_user_note(
        &service,
        UserNoteDraft {
            directory: Some("03-Knowledge".to_owned()),
            filename: Some("secret".to_owned()),
            title: "Secret".to_owned(),
            content: "key = sk-abcdefghijklmnopqrstuvwxyz123456".to_owned(),
        },
        &principal,
        None,
        &now(),
    )
    .unwrap_err();
    assert!(
        matches!(secret, leveler_mindspace::MindSpaceError::SecretDetected(_)),
        "{secret}"
    );
    assert!(!fx.config.vault_path.join("03-Knowledge/secret.md").exists());

    // Default directory is the canonical English Inbox.
    let inbox = create_user_note(
        &service,
        UserNoteDraft {
            directory: None,
            filename: Some("remembered".to_owned()),
            title: "Remembered".to_owned(),
            content: "A durable note.".to_owned(),
        },
        &principal,
        None,
        &now(),
    )
    .unwrap();
    assert_eq!(inbox.status, "applied", "{inbox:?}");
    assert_eq!(inbox.path, "00-Inbox/remembered.md");

    // Duplicate target is reported as conflict without overwriting bytes.
    let duplicate = create_user_note(
        &service,
        UserNoteDraft {
            directory: Some("00-Inbox".to_owned()),
            filename: Some("remembered".to_owned()),
            title: "Remembered again".to_owned(),
            content: "Different bytes.".to_owned(),
        },
        &principal,
        None,
        &now(),
    )
    .unwrap();
    assert!(duplicate.is_conflicted(), "{duplicate:?}");
    assert!(
        std::fs::read_to_string(fx.config.vault_path.join("00-Inbox/remembered.md"))
            .unwrap()
            .contains("A durable note.")
    );
}

fn low_auto_proposal(
    service: &leveler_mindspace::MindSpaceService,
    path: &str,
    evidence: (&str, &str),
) -> String {
    let state = service.state();
    let space_id = &service.space().space_id;
    let draft = ProposalDraft {
        kind: ProposalKind::CreateNode,
        origin: ProposalOrigin {
            actor: "organizer".to_owned(),
            operation_id: Some(new_id("op").unwrap()),
            session_id: Some("session-r3".to_owned()),
            model: Some("mock/m".to_owned()),
        },
        risk: ProposalRisk::LowAuto,
        base_targets: vec![BaseTarget {
            node_id: None,
            path: Some(path.to_owned()),
            base_revision_id: None,
            base_content_hash: None,
        }],
        changes: vec![Change::WriteNode {
            node_id: None,
            path: path.to_owned(),
            content: format!(
                "---\nmkp_version: 1\nmkp_space: {}\nmkp_type: note\nmkp_title: Inbox note\nmkp_status: active\n---\n# Inbox note\n\nInbox body\n",
                space_id
            ),
            base_hash: None,
        }],
        evidence_observation_ids: vec![evidence.1.to_owned()],
        source_ids: vec![evidence.0.to_owned()],
        supersedes: None,
    };
    create_proposal(state, space_id, draft, &now(), false)
        .unwrap()
        .proposal_id
}

#[test]
fn low_auto_auto_commit_is_opt_in_bounded_and_only_for_inbox_inbox_creates() {
    let fx = common::fixture();
    let service = common::service(&fx);
    let (source_id, obs_id) = insert_evidence(
        service.state(),
        &fx.space.space_id,
        "The inbox convention is confirmed.",
    );
    let inbox_id = low_auto_proposal(&service, "00-Inbox/auto-note.md", (&source_id, &obs_id));
    let high_risk_id = {
        // Create an explicitly manually approved requires_approval proposal.
        let draft = ProposalDraft {
            kind: ProposalKind::CreateNode,
            origin: ProposalOrigin {
                actor: "organizer".to_owned(),
                operation_id: Some(new_id("op").unwrap()),
                session_id: None,
                model: None,
            },
            risk: ProposalRisk::RequiresApproval,
            base_targets: vec![BaseTarget {
                node_id: None,
                path: Some("00-Inbox/manual-only.md".to_owned()),
                base_revision_id: None,
                base_content_hash: None,
            }],
            changes: vec![Change::WriteNode {
                node_id: None,
                path: "00-Inbox/manual-only.md".to_owned(),
                content: "---\nmkp_version: 1\nmkp_title: Manual\n---\n# Manual\n\nBody\n"
                    .to_owned(),
                base_hash: None,
            }],
            evidence_observation_ids: vec![obs_id.clone()],
            source_ids: vec![source_id.clone()],
            supersedes: None,
        };
        let created =
            create_proposal(service.state(), &fx.space.space_id, draft, &now(), false).unwrap();
        leveler_mindspace::proposal::decide_proposal(
            service.state(),
            &fx.space.space_id,
            &created.proposal_id,
            &created.content_hash,
            leveler_mindspace::model::DecisionAction::Approve,
            "usr_local",
            Some("user approved"),
            &now(),
        )
        .unwrap();
        created.proposal_id
    };

    // Default policy is off: nothing is applied even though low_auto is Approved.
    let off = service.auto_commit_low_auto(16, &now()).unwrap();
    assert!(!off.policy_enabled);
    assert_eq!(off.attempted, 0);
    assert!(!fx.config.vault_path.join("00-Inbox/auto-note.md").exists());
    assert_eq!(
        service
            .state()
            .get_proposal(&fx.space.space_id, &inbox_id)
            .unwrap()
            .unwrap()
            .state,
        ProposalState::Approved
    );

    // Explicit user enable is audited and persists in state.
    service
        .set_auto_commit_low_auto(true, "usr_local", &now())
        .unwrap();
    assert!(service.auto_commit_low_auto_enabled().unwrap());
    let report = service.auto_commit_low_auto(16, &now()).unwrap();
    assert!(report.policy_enabled);
    assert_eq!(report.applied.len(), 1, "{report:?}");
    assert_eq!(report.applied[0].proposal_id, inbox_id);
    assert!(fx.config.vault_path.join("00-Inbox/auto-note.md").exists());
    assert_eq!(
        service
            .state()
            .get_proposal(&fx.space.space_id, &inbox_id)
            .unwrap()
            .unwrap()
            .state,
        ProposalState::Applied
    );
    // High-risk / manual-only proposal was not touched.
    assert!(
        !fx.config
            .vault_path
            .join("00-Inbox/manual-only.md")
            .exists()
    );
    assert_eq!(
        service
            .state()
            .get_proposal(&fx.space.space_id, &high_risk_id)
            .unwrap()
            .unwrap()
            .state,
        ProposalState::Approved
    );
    let audits = service
        .state()
        .list_audit_entries(
            &fx.space.space_id,
            &["low_auto_commit_enabled", "auto_commit_applied"],
            10,
        )
        .unwrap();
    assert_eq!(audits.len(), 2);
    // Second run has nothing left to apply (idempotent).
    let again = service.auto_commit_low_auto(16, &now()).unwrap();
    assert!(again.applied.is_empty());
}

#[test]
fn low_auto_auto_commit_never_overwrites_a_conflicting_file() {
    let fx = common::fixture();
    let service = common::service(&fx);
    let (source_id, obs_id) = insert_evidence(
        service.state(),
        &fx.space.space_id,
        "An inbox note is proposed.",
    );
    let proposal_id = low_auto_proposal(&service, "00-Inbox/race.md", (&source_id, &obs_id));
    service
        .set_auto_commit_low_auto(true, "usr_local", &now())
        .unwrap();
    // External file appears at the target while the Vault watcher has not run.
    common::write_vault(&fx, "00-Inbox/race.md", "# Human file\n\nkeep me\n");
    let report = service.auto_commit_low_auto(16, &now()).unwrap();
    assert!(report.applied.is_empty());
    assert_eq!(report.conflicted, vec![proposal_id]);
    assert_eq!(
        std::fs::read_to_string(fx.config.vault_path.join("00-Inbox/race.md")).unwrap(),
        "# Human file\n\nkeep me\n"
    );
    assert_eq!(
        service
            .state()
            .get_proposal(&fx.space.space_id, &report.conflicted[0])
            .unwrap()
            .unwrap()
            .state,
        ProposalState::Conflicted
    );
}
