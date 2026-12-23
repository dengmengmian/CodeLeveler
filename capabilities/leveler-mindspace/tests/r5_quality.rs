mod common;

use leveler_mindspace::ids::new_id;
use leveler_mindspace::model::{
    BaseTarget, Change, DecisionAction, EvidenceLevel, ProposalKind, ProposalOrigin, ProposalRisk,
    Source, SourceKind, SourceStatus, now_utc_rfc3339,
};
use leveler_mindspace::proposal::{CommitOutcome, ProposalDraft, create_proposal, decide_proposal};
use leveler_mindspace::{
    ForgetReason, ForgetTarget, MindSpaceConfig, MindSpaceService, SearchOptions, SpaceKind,
    StateStore, init_space,
};

fn evidence_source(state: &StateStore, space_id: &str, content: &str) -> String {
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

#[test]
fn forget_is_space_scoped_and_never_resurrects_in_shared_state() {
    let dir = tempfile::tempdir().unwrap();
    let shared_state = dir.path().join("state");
    let config_a = MindSpaceConfig::for_paths(dir.path().join("vault-a"), shared_state.clone());
    let config_b = MindSpaceConfig::for_paths(dir.path().join("vault-b"), shared_state);
    let space_a = init_space(&config_a, "Space A", SpaceKind::Project).unwrap();
    let space_b = init_space(&config_b, "Space B", SpaceKind::Project).unwrap();
    // Remove the generated layout homepage so node counts reflect only our notes.
    for config in [&config_a, &config_b] {
        let home = config.vault_path.join("Home.md");
        if home.exists() {
            std::fs::remove_file(home).unwrap();
        }
    }
    let body = "# 共享标题\n\nforget-scope-token 同一份内容。\n";
    for config in [&config_a, &config_b] {
        let path = config.vault_path.join("03-知识/same.md");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, body).unwrap();
    }
    let service_a = MindSpaceService::open_existing(&config_a, Some(&space_a.space_id)).unwrap();
    let service_b = MindSpaceService::open_existing(&config_b, Some(&space_b.space_id)).unwrap();
    service_a.reconcile().unwrap();
    service_b.reconcile().unwrap();
    let node_a = service_a.get_node("03-知识/same.md").unwrap();
    let node_b = service_b.get_node("03-知识/same.md").unwrap();
    assert_ne!(node_a.node_id, node_b.node_id);
    // Adopted frontmatter binds each Space's identity, so the same source
    // body does not share a node identity or content hash across Spaces.
    assert_ne!(node_a.content_hash, node_b.content_hash);

    service_a
        .forget(
            ForgetTarget::Node {
                node_id: node_a.node_id.clone(),
            },
            &node_a.content_hash,
            ForgetReason::Privacy,
            true,
        )
        .unwrap();
    assert!(!config_a.vault_path.join("03-知识/same.md").exists());
    // Space B keeps its own file, node, search hit and revisions.
    assert!(config_b.vault_path.join("03-知识/same.md").exists());
    assert_eq!(
        service_b.get_node(&node_b.node_id).unwrap().content_hash,
        node_b.content_hash
    );
    assert_eq!(
        service_b
            .search("forget-scope-token", &SearchOptions::default())
            .unwrap()
            .results
            .len(),
        1
    );
    // Reconcile + rebuild cannot resurrect in A.
    service_a.reconcile().unwrap();
    service_a.rebuild_index().unwrap();
    assert!(service_a.get_node("03-知识/same.md").is_err());
    assert!(
        service_a
            .search("forget-scope-token", &SearchOptions::default())
            .unwrap()
            .results
            .is_empty()
    );
    // Recreating identical bytes in A is suppressed; B's namespace is unaffected.
    let path_a = config_a.vault_path.join("03-知识/same.md");
    std::fs::write(&path_a, body).unwrap();
    let report_a = service_a.reconcile().unwrap();
    assert_eq!(report_a.adopted, 0, "{report_a:?}");
    let nodes_after = service_a.list_nodes(false).unwrap();
    assert!(nodes_after.is_empty(), "{nodes_after:?}");
    let path_b = config_b.vault_path.join("03-知识/new-same.md");
    std::fs::write(&path_b, body).unwrap();
    let report_b = service_b.reconcile().unwrap();
    assert_eq!(report_b.adopted, 1, "{report_b:?}");
}

#[test]
fn stale_model_proposal_conflicts_instead_of_overwriting_human_edit() {
    let fx = common::fixture();
    let rel = "03-知识/human.md";
    let path = common::write_vault(&fx, rel, "# Human\n\noriginal body\n");
    let service = common::service(&fx);
    service.reconcile().unwrap();
    let node = service.get_node(rel).unwrap();
    let source_id = evidence_source(service.state(), &fx.space.space_id, "model evidence");
    let draft = ProposalDraft {
        kind: ProposalKind::UpdateNode,
        origin: ProposalOrigin {
            actor: "dream".to_owned(),
            operation_id: Some(new_id("op").unwrap()),
            session_id: Some("s1".to_owned()),
            model: Some("synthetic/model".to_owned()),
        },
        risk: ProposalRisk::RequiresApproval,
        base_targets: vec![BaseTarget {
            node_id: Some(node.node_id.clone()),
            path: Some(node.path.clone()),
            base_revision_id: Some(node.current_revision_id.clone()),
            base_content_hash: Some(node.content_hash.clone()),
        }],
        changes: vec![Change::PatchNode {
            node_id: node.node_id.clone(),
            base_revision: Some(node.current_revision_id.clone()),
            old_text: "original body".to_owned(),
            new_text: "model overwritten body".to_owned(),
        }],
        evidence_observation_ids: Vec::new(),
        source_ids: vec![source_id],
        supersedes: None,
    };
    let proposal = create_proposal(
        service.state(),
        &fx.space.space_id,
        draft,
        &now_utc_rfc3339(),
        false,
    )
    .unwrap();
    // The human edits the file while the proposal waits for review.
    let edited = std::fs::read_to_string(&path)
        .unwrap()
        .replace("original body", "human edited body");
    std::fs::write(&path, &edited).unwrap();
    service.reconcile().unwrap();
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
    let outcome = service.commit_proposal(&proposal.proposal_id).unwrap();
    assert!(
        matches!(outcome, CommitOutcome::Conflicted { .. }),
        "{outcome:?}"
    );
    let final_text = std::fs::read_to_string(&path).unwrap();
    assert!(final_text.contains("human edited body"), "{final_text}");
    assert!(
        !final_text.contains("model overwritten body"),
        "{final_text}"
    );
}
