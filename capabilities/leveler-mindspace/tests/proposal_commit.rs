mod common;

use leveler_mindspace::model::{
    BaseTarget, Change, DecisionAction, EvidenceLevel, Node, ProposalKind, ProposalOrigin,
    ProposalRisk, ProposalState, RelationStatus, Source, SourceKind, SourceStatus, now_utc_rfc3339,
};
use leveler_mindspace::proposal::{CommitOutcome, ProposalDraft, create_proposal, decide_proposal};
use leveler_mindspace::{SearchOptions, ids::new_id};

fn evidence_source(state: &leveler_mindspace::StateStore, space_id: &str, content: &str) -> String {
    let source_id = new_id("src").unwrap();
    state
        .insert_source(&Source {
            schema_version: 1,
            source_id: source_id.clone(),
            space_id: space_id.to_owned(),
            kind: SourceKind::UserNote,
            locator: serde_json::json!({"note": "test evidence"}),
            content_hash: Some(blake3::hash(content.as_bytes()).to_hex().to_string()),
            artifact_ref: None,
            captured_at: now_utc_rfc3339(),
            evidence_level: EvidenceLevel::Observed,
            verification_note: None,
            status: SourceStatus::Active,
        })
        .unwrap();
    source_id
}

fn adopt_one(
    fx: &common::Fixture,
    rel: &str,
    body: &str,
) -> (leveler_mindspace::MindSpaceService, Node, String) {
    common::write_vault(fx, rel, body);
    let service = common::service(fx);
    service.reconcile().unwrap();
    let node = service.get_node(rel).unwrap();
    let source_id = evidence_source(service.state(), &fx.space.space_id, "evidence");
    (service, node, source_id)
}

fn update_draft(
    node: &Node,
    source_id: &str,
    old_text: &str,
    new_text: &str,
    risk: ProposalRisk,
) -> ProposalDraft {
    ProposalDraft {
        kind: ProposalKind::UpdateNode,
        origin: ProposalOrigin {
            actor: "dream".to_owned(),
            operation_id: Some(new_id("op").unwrap()),
            session_id: Some("session-1".to_owned()),
            model: Some("deepseek/deepseek-v4-pro".to_owned()),
        },
        risk,
        base_targets: vec![BaseTarget {
            node_id: Some(node.node_id.clone()),
            path: Some(node.path.clone()),
            base_revision_id: Some(node.current_revision_id.clone()),
            base_content_hash: Some(node.content_hash.clone()),
        }],
        changes: vec![Change::PatchNode {
            node_id: node.node_id.clone(),
            base_revision: Some(node.current_revision_id.clone()),
            old_text: old_text.to_owned(),
            new_text: new_text.to_owned(),
        }],
        evidence_observation_ids: Vec::new(),
        source_ids: vec![source_id.to_owned()],
        supersedes: None,
    }
}

#[test]
fn approval_and_application_are_separate_and_commit_is_idempotent() {
    let fx = common::fixture();
    let (service, node, source_id) = adopt_one(&fx, "03-知识/note.md", "# Note\n\noriginal body\n");
    let state = service.state();
    let draft = update_draft(
        &node,
        &source_id,
        "original body",
        "proposed body",
        ProposalRisk::RequiresApproval,
    );
    let proposal =
        create_proposal(state, &fx.space.space_id, draft, &now_utc_rfc3339(), false).unwrap();
    assert_eq!(proposal.state, ProposalState::Pending, "{proposal:?}");
    let file_path = fx.config.vault_path.join("03-知识/note.md");
    assert!(
        std::fs::read_to_string(&file_path)
            .unwrap()
            .contains("original body")
    );

    // Wrong content hash cannot approve.
    let error = decide_proposal(
        state,
        &fx.space.space_id,
        &proposal.proposal_id,
        &"0".repeat(64),
        DecisionAction::Approve,
        "usr_local",
        Some("ok"),
        &now_utc_rfc3339(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("content hash"), "{error}");

    let approved = decide_proposal(
        state,
        &fx.space.space_id,
        &proposal.proposal_id,
        &proposal.content_hash,
        DecisionAction::Approve,
        "usr_local",
        Some("looks right"),
        &now_utc_rfc3339(),
    )
    .unwrap();
    assert_eq!(approved.state, ProposalState::Approved);
    // Approval is not application: file and revisions unchanged.
    assert!(
        std::fs::read_to_string(&file_path)
            .unwrap()
            .contains("original body")
    );
    assert_eq!(
        state
            .list_revisions_for_node(&fx.space.space_id, &node.node_id)
            .unwrap()
            .len(),
        1
    );
    // Repeated approve is idempotent.
    let repeated = decide_proposal(
        state,
        &fx.space.space_id,
        &proposal.proposal_id,
        &proposal.content_hash,
        DecisionAction::Approve,
        "usr_local",
        Some("looks right"),
        &now_utc_rfc3339(),
    )
    .unwrap();
    assert_eq!(repeated.decision, approved.decision);

    let outcome = service.commit_proposal(&proposal.proposal_id).unwrap();
    let CommitOutcome::Applied {
        proposal: applied,
        revision_id,
    } = outcome
    else {
        panic!("expected applied, got {outcome:?}");
    };
    assert_eq!(applied.state, ProposalState::Applied);
    let text = std::fs::read_to_string(&file_path).unwrap();
    assert!(text.contains("proposed body"), "{text}");
    assert!(!text.contains("original body"), "{text}");
    let revisions = state
        .list_revisions_for_node(&fx.space.space_id, &node.node_id)
        .unwrap();
    assert_eq!(revisions.len(), 2);
    assert_eq!(revisions[1].revision_id, revision_id);
    assert_eq!(
        revisions[1].parent_revision_id.as_deref(),
        Some(node.current_revision_id.as_str())
    );
    assert_eq!(
        revisions[1].reason,
        leveler_mindspace::model::RevisionReason::ProposalApplied
    );
    let updated = service.get_node(&node.node_id).unwrap();
    assert_eq!(
        updated.content_hash,
        blake3::hash(text.as_bytes()).to_hex().to_string()
    );
    let search = service
        .search("proposed", &SearchOptions::default())
        .unwrap();
    assert!(search.results.iter().any(|hit| hit.node_id == node.node_id));

    // Repeated commit returns existing result without another write/revision.
    let again = service.commit_proposal(&proposal.proposal_id).unwrap();
    assert!(
        matches!(again, CommitOutcome::AlreadyApplied { .. }),
        "{again:?}"
    );
    assert_eq!(
        state
            .list_revisions_for_node(&fx.space.space_id, &node.node_id)
            .unwrap()
            .len(),
        2
    );
    let events = state.list_proposal_events(&proposal.proposal_id).unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| event.action == "applied")
            .count(),
        1
    );
}

#[test]
fn low_auto_policy_approves_at_creation_and_commits() {
    let fx = common::fixture();
    let (service, node, source_id) = adopt_one(&fx, "03-知识/auto.md", "# Auto\n\nold value\n");
    let draft = update_draft(
        &node,
        &source_id,
        "old value",
        "new value",
        ProposalRisk::LowAuto,
    );
    let proposal = create_proposal(
        service.state(),
        &fx.space.space_id,
        draft,
        &now_utc_rfc3339(),
        false,
    )
    .unwrap();
    assert_eq!(proposal.state, ProposalState::Approved);
    assert_eq!(
        proposal.decision.as_ref().unwrap().action,
        DecisionAction::AutoApprove
    );
    assert_eq!(
        proposal.decision.as_ref().unwrap().actor_principal,
        "policy"
    );
    let outcome = service.commit_proposal(&proposal.proposal_id).unwrap();
    assert!(
        matches!(outcome, CommitOutcome::Applied { .. }),
        "{outcome:?}"
    );
    assert!(
        std::fs::read_to_string(fx.config.vault_path.join("03-知识/auto.md"))
            .unwrap()
            .contains("new value")
    );
}

#[test]
fn stale_base_and_external_change_conflict_without_touching_user_bytes() {
    let fx = common::fixture();
    let (service, node, source_id) =
        adopt_one(&fx, "03-知识/conflict.md", "# Conflict\n\nbase line\n");
    let draft = update_draft(
        &node,
        &source_id,
        "base line",
        "model line",
        ProposalRisk::RequiresApproval,
    );
    let proposal = create_proposal(
        service.state(),
        &fx.space.space_id,
        draft,
        &now_utc_rfc3339(),
        false,
    )
    .unwrap();
    decide_proposal(
        service.state(),
        &fx.space.space_id,
        &proposal.proposal_id,
        &proposal.content_hash,
        DecisionAction::Approve,
        "usr_local",
        None,
        &now_utc_rfc3339(),
    )
    .unwrap();
    // External edit after approval, before commit.
    let file_path = fx.config.vault_path.join("03-知识/conflict.md");
    let user_text = std::fs::read_to_string(&file_path)
        .unwrap()
        .replace("base line", "user edited line");
    std::fs::write(&file_path, &user_text).unwrap();
    let outcome = service.commit_proposal(&proposal.proposal_id).unwrap();
    let CommitOutcome::Conflicted {
        proposal: conflicted,
        actual_hash,
    } = outcome
    else {
        panic!("expected conflict, got {outcome:?}");
    };
    assert_eq!(conflicted.state, ProposalState::Conflicted);
    assert!(actual_hash.is_some());
    assert_eq!(std::fs::read_to_string(&file_path).unwrap(), user_text);
    assert_eq!(
        service
            .state()
            .list_revisions_for_node(&fx.space.space_id, &node.node_id)
            .unwrap()
            .len(),
        1,
        "no successful revision may be recorded on conflict"
    );

    // A new proposal built on a stale base is rejected at commit as conflicted.
    let stale = update_draft(
        &node,
        &source_id,
        "base line",
        "another line",
        ProposalRisk::LowAuto,
    );
    let stale_proposal = create_proposal(
        service.state(),
        &fx.space.space_id,
        stale,
        &now_utc_rfc3339(),
        false,
    )
    .unwrap();
    let outcome = service
        .commit_proposal(&stale_proposal.proposal_id)
        .unwrap();
    assert!(
        matches!(outcome, CommitOutcome::Conflicted { .. }),
        "{outcome:?}"
    );
    assert_eq!(std::fs::read_to_string(&file_path).unwrap(), user_text);
}

#[test]
fn invalid_transitions_are_rejected() {
    let fx = common::fixture();
    let (service, node, source_id) = adopt_one(&fx, "03-知识/flow.md", "# Flow\n\nline\n");
    let state = service.state();
    let draft = update_draft(
        &node,
        &source_id,
        "line",
        "line2",
        ProposalRisk::RequiresApproval,
    );
    let proposal =
        create_proposal(state, &fx.space.space_id, draft, &now_utc_rfc3339(), false).unwrap();
    // Pending cannot commit.
    assert!(service.commit_proposal(&proposal.proposal_id).is_err());
    // Defer then resume.
    let deferred = decide_proposal(
        state,
        &fx.space.space_id,
        &proposal.proposal_id,
        &proposal.content_hash,
        DecisionAction::Defer,
        "usr_local",
        Some("later"),
        &now_utc_rfc3339(),
    )
    .unwrap();
    assert_eq!(deferred.state, ProposalState::Deferred);
    let deferred_again = decide_proposal(
        state,
        &fx.space.space_id,
        &proposal.proposal_id,
        &proposal.content_hash,
        DecisionAction::Defer,
        "usr_local",
        Some("later"),
        &now_utc_rfc3339(),
    )
    .unwrap();
    assert_eq!(deferred_again.decision, deferred.decision);
    let resumed = decide_proposal(
        state,
        &fx.space.space_id,
        &proposal.proposal_id,
        &proposal.content_hash,
        DecisionAction::Resume,
        "usr_local",
        None,
        &now_utc_rfc3339(),
    )
    .unwrap();
    assert_eq!(resumed.state, ProposalState::Pending);
    assert!(resumed.decision.is_none());
    let rejected = decide_proposal(
        state,
        &fx.space.space_id,
        &proposal.proposal_id,
        &proposal.content_hash,
        DecisionAction::Reject,
        "usr_local",
        Some("no"),
        &now_utc_rfc3339(),
    )
    .unwrap();
    assert_eq!(rejected.state, ProposalState::Rejected);
    let repeated = decide_proposal(
        state,
        &fx.space.space_id,
        &proposal.proposal_id,
        &proposal.content_hash,
        DecisionAction::Reject,
        "usr_local",
        Some("no"),
        &now_utc_rfc3339(),
    )
    .unwrap();
    assert_eq!(repeated.decision, rejected.decision);
    // Rejected proposals are terminal.
    assert!(
        decide_proposal(
            state,
            &fx.space.space_id,
            &proposal.proposal_id,
            &proposal.content_hash,
            DecisionAction::Approve,
            "usr_local",
            None,
            &now_utc_rfc3339(),
        )
        .is_err()
    );
    assert!(service.commit_proposal(&proposal.proposal_id).is_err());
}

#[test]
fn rejected_proposal_suppresses_same_evidence_until_new_evidence_or_override() {
    let fx = common::fixture();
    let (service, node, source_id) = adopt_one(&fx, "03-知识/suppress.md", "# Suppress\n\nline\n");
    let state = service.state();
    let make = |source: &str| {
        let mut draft = update_draft(
            &node,
            source,
            "line",
            "changed",
            ProposalRisk::RequiresApproval,
        );
        draft.origin.operation_id = None;
        draft
    };
    let first = create_proposal(
        state,
        &fx.space.space_id,
        make(&source_id),
        &now_utc_rfc3339(),
        false,
    )
    .unwrap();
    decide_proposal(
        state,
        &fx.space.space_id,
        &first.proposal_id,
        &first.content_hash,
        DecisionAction::Reject,
        "usr_local",
        Some("not useful"),
        &now_utc_rfc3339(),
    )
    .unwrap();
    // Same change + same evidence is suppressed.
    let suppressed = create_proposal(
        state,
        &fx.space.space_id,
        make(&source_id),
        &now_utc_rfc3339(),
        false,
    );
    assert!(suppressed.is_err(), "same evidence must be suppressed");
    // Independent new evidence allows a new proposal.
    let source_two = evidence_source(state, &fx.space.space_id, "new independent evidence");
    let allowed = create_proposal(
        state,
        &fx.space.space_id,
        make(&source_two),
        &now_utc_rfc3339(),
        false,
    )
    .unwrap();
    assert_eq!(allowed.state, ProposalState::Pending);
    // Explicit user override allows the suppressed evidence again.
    let overridden = create_proposal(
        state,
        &fx.space.space_id,
        make(&source_id),
        &now_utc_rfc3339(),
        true,
    )
    .unwrap();
    assert_eq!(overridden.state, ProposalState::Pending);
}

#[test]
fn create_node_and_relation_proposals_commit_through_authority() {
    let fx = common::fixture();
    let (service, target_node, source_id) =
        adopt_one(&fx, "03-知识/target.md", "# Target\n\nbody\n");
    let state = service.state();
    // Create node proposal.
    let create_draft = ProposalDraft {
        kind: ProposalKind::CreateNode,
        origin: ProposalOrigin {
            actor: "dream".to_owned(),
            operation_id: Some(new_id("op").unwrap()),
            session_id: None,
            model: None,
        },
        risk: ProposalRisk::LowAuto,
        base_targets: vec![],
        changes: vec![Change::WriteNode {
            node_id: None,
            path: "00-收件箱/new-note.md".to_owned(),
            content: "# 新笔记\n\n由 Proposal 创建的内容。\n".to_owned(),
            base_hash: None,
        }],
        evidence_observation_ids: vec![],
        source_ids: vec![source_id.clone()],
        supersedes: None,
    };
    let created = create_proposal(
        state,
        &fx.space.space_id,
        create_draft,
        &now_utc_rfc3339(),
        false,
    )
    .unwrap();
    let CommitOutcome::Applied {
        proposal: applied, ..
    } = service.commit_proposal(&created.proposal_id).unwrap()
    else {
        panic!("create proposal should apply");
    };
    assert_eq!(applied.state, ProposalState::Applied);
    let new_node = service.get_node("00-收件箱/new-note.md").unwrap();
    assert!(new_node.node_id.starts_with("nd_"));
    let created_text =
        std::fs::read_to_string(fx.config.vault_path.join("00-收件箱/new-note.md")).unwrap();
    assert!(created_text.contains("由 Proposal 创建的内容。"));
    assert!(created_text.contains(&fx.space.space_id));
    assert!(
        !service
            .search("新笔记", &SearchOptions::default())
            .unwrap()
            .results
            .is_empty()
    );

    // Add relation proposal from new_node to target_node.
    let relation_draft = ProposalDraft {
        kind: ProposalKind::CreateRelation,
        origin: ProposalOrigin {
            actor: "dream".to_owned(),
            operation_id: Some(new_id("op").unwrap()),
            session_id: None,
            model: None,
        },
        risk: ProposalRisk::RequiresApproval,
        base_targets: vec![BaseTarget {
            node_id: Some(new_node.node_id.clone()),
            path: Some(new_node.path.clone()),
            base_revision_id: Some(new_node.current_revision_id.clone()),
            base_content_hash: Some(new_node.content_hash.clone()),
        }],
        changes: vec![Change::AddRelation {
            relation_id: None,
            from: new_node.node_id.clone(),
            to: target_node.node_id.clone(),
            relation_type: leveler_mindspace::model::RelationType::Supports,
            target_space_id: None,
            sources: vec![source_id.clone()],
        }],
        evidence_observation_ids: vec![],
        source_ids: vec![source_id.clone()],
        supersedes: None,
    };
    let relation_proposal = create_proposal(
        state,
        &fx.space.space_id,
        relation_draft,
        &now_utc_rfc3339(),
        false,
    )
    .unwrap();
    let relation_id = match &relation_proposal.changes[0] {
        Change::AddRelation { relation_id, .. } => relation_id.clone().unwrap(),
        _ => unreachable!(),
    };
    decide_proposal(
        state,
        &fx.space.space_id,
        &relation_proposal.proposal_id,
        &relation_proposal.content_hash,
        DecisionAction::Approve,
        "usr_local",
        None,
        &now_utc_rfc3339(),
    )
    .unwrap();
    let CommitOutcome::Applied { .. } = service
        .commit_proposal(&relation_proposal.proposal_id)
        .unwrap()
    else {
        panic!("relation proposal should apply");
    };
    let relation = state
        .get_relation(&fx.space.space_id, &relation_id)
        .unwrap()
        .expect("relation");
    assert_eq!(relation.from_node_id, new_node.node_id);
    assert_eq!(relation.to_node_id, target_node.node_id);
    assert_eq!(relation.status, RelationStatus::Active);
    let updated_node = service.get_node(&new_node.node_id).unwrap();
    assert!(
        std::fs::read_to_string(fx.config.vault_path.join("00-收件箱/new-note.md"))
            .unwrap()
            .contains(&relation_id)
    );
    let graph = service.graph(&updated_node.node_id, 2).unwrap();
    assert!(
        graph.edges.iter().any(|edge| edge.kind == "relation"
            && edge.relation_id.as_deref() == Some(relation_id.as_str()))
    );

    // Delete relation proposal removes it from frontmatter and state.
    let delete_draft = ProposalDraft {
        kind: ProposalKind::DeleteRelation,
        origin: ProposalOrigin {
            actor: "user".to_owned(),
            operation_id: None,
            session_id: None,
            model: None,
        },
        risk: ProposalRisk::RequiresApproval,
        base_targets: vec![BaseTarget {
            node_id: Some(new_node.node_id.clone()),
            path: Some(new_node.path.clone()),
            base_revision_id: Some(updated_node.current_revision_id.clone()),
            base_content_hash: Some(updated_node.content_hash.clone()),
        }],
        changes: vec![Change::DeleteRelation {
            relation_id: relation_id.clone(),
            node_id: Some(new_node.node_id.clone()),
            base_revision: Some(updated_node.current_revision_id.clone()),
        }],
        evidence_observation_ids: vec![],
        source_ids: vec![source_id.clone()],
        supersedes: None,
    };
    let delete_proposal = create_proposal(
        state,
        &fx.space.space_id,
        delete_draft,
        &now_utc_rfc3339(),
        false,
    )
    .unwrap();
    decide_proposal(
        state,
        &fx.space.space_id,
        &delete_proposal.proposal_id,
        &delete_proposal.content_hash,
        DecisionAction::Approve,
        "usr_local",
        None,
        &now_utc_rfc3339(),
    )
    .unwrap();
    service
        .commit_proposal(&delete_proposal.proposal_id)
        .unwrap();
    assert!(
        state
            .get_relation(&fx.space.space_id, &relation_id)
            .unwrap()
            .is_none()
    );
    assert!(
        !std::fs::read_to_string(fx.config.vault_path.join("00-收件箱/new-note.md"))
            .unwrap()
            .contains(&relation_id)
    );
}

#[test]
fn secret_content_is_rejected_before_any_write() {
    let fx = common::fixture();
    let (service, node, source_id) = adopt_one(&fx, "03-知识/secret.md", "# Secret\n\nsafe\n");
    let draft = update_draft(
        &node,
        &source_id,
        "safe",
        "password: hunter2hunter2",
        ProposalRisk::LowAuto,
    );
    let error = create_proposal(
        service.state(),
        &fx.space.space_id,
        draft,
        &now_utc_rfc3339(),
        false,
    )
    .unwrap_err();
    assert!(error.to_string().contains("secret"), "{error}");
    assert!(
        !std::fs::read_to_string(fx.config.vault_path.join("03-知识/secret.md"))
            .unwrap()
            .contains("hunter2")
    );
}

#[test]
fn concurrent_approvals_fence_a_single_decision() {
    let fx = common::fixture();
    let (service, node, source_id) = adopt_one(&fx, "03-知识/race.md", "# Race\n\nline\n");
    let proposal = create_proposal(
        service.state(),
        &fx.space.space_id,
        update_draft(
            &node,
            &source_id,
            "line",
            "line2",
            ProposalRisk::RequiresApproval,
        ),
        &now_utc_rfc3339(),
        false,
    )
    .unwrap();
    let state_path = fx.config.state_db_path();
    let space_id = fx.space.space_id.clone();
    let proposal_id = proposal.proposal_id.clone();
    let content_hash = proposal.content_hash.clone();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let handles: Vec<_> = (0..2)
        .map(|_| {
            let state_path = state_path.clone();
            let space_id = space_id.clone();
            let proposal_id = proposal_id.clone();
            let content_hash = content_hash.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let store = leveler_mindspace::StateStore::open_existing(&state_path).unwrap();
                barrier.wait();
                let result = decide_proposal(
                    &store,
                    &space_id,
                    &proposal_id,
                    &content_hash,
                    DecisionAction::Approve,
                    "usr_local",
                    Some("race"),
                    &now_utc_rfc3339(),
                );
                (result, store)
            })
        })
        .collect();
    for (result, store) in handles.into_iter().map(|handle| handle.join().unwrap()) {
        let decided = result.unwrap_or_else(|error| panic!("approval failed: {error}"));
        assert_eq!(decided.state, ProposalState::Approved);
        let events = store.list_proposal_events(&proposal_id).unwrap();
        let approvals = events
            .iter()
            .filter(|event| event.action == "approve")
            .count();
        assert_eq!(approvals, 1);
    }
}

#[test]
fn transient_write_failure_keeps_proposal_approved_and_retry_succeeds() {
    let fx = common::fixture();
    let (service, node, source_id) =
        adopt_one(&fx, "03-知识/transient.md", "# Transient\n\nbase text\n");
    let draft = update_draft(
        &node,
        &source_id,
        "base text",
        "committed text",
        ProposalRisk::LowAuto,
    );
    let proposal = create_proposal(
        service.state(),
        &fx.space.space_id,
        draft,
        &now_utc_rfc3339(),
        false,
    )
    .unwrap();
    let file_dir = fx.config.vault_path.join("03-知识");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let original = std::fs::metadata(&file_dir).unwrap().permissions();
        std::fs::set_permissions(&file_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let outcome = service.commit_proposal(&proposal.proposal_id);
        std::fs::set_permissions(&file_dir, original).unwrap();
        match outcome {
            Ok(CommitOutcome::Applied { .. }) => {
                eprintln!(
                    "skip transient failure assertion: read-only directory still writable (root?)"
                );
                return;
            }
            Ok(other) => panic!("expected retryable error, got {other:?}"),
            Err(_) => {}
        }
        let current = service
            .state()
            .get_proposal(&fx.space.space_id, &proposal.proposal_id)
            .unwrap()
            .unwrap();
        assert_eq!(current.state, ProposalState::Approved);
        assert!(current.last_error.is_some());
        assert!(
            std::fs::read_to_string(file_dir.join("transient.md"))
                .unwrap()
                .contains("base text")
        );
    }
    let outcome = service.commit_proposal(&proposal.proposal_id).unwrap();
    assert!(
        matches!(outcome, CommitOutcome::Applied { .. }),
        "{outcome:?}"
    );
    assert!(
        std::fs::read_to_string(file_dir.join("transient.md"))
            .unwrap()
            .contains("committed text")
    );
}
