//! F6: promote confirmed memory notes into a formal knowledge document, with
//! provenance in Markdown and no duplicate active authority.

use std::fs;

use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note, recall_memory,
};
use leveler_mindspace::model::{NodeStatus, RelationType};
use leveler_mindspace::promotion::promote_memory_notes;
use leveler_mindspace::{MindSpaceConfig, MindSpaceError, MindSpaceService, SpaceKind, init_space};

fn now() -> &'static str {
    "2026-12-31T00:00:00Z"
}

fn setup() -> (tempfile::TempDir, MindSpaceConfig, MindSpaceService) {
    let root = tempfile::tempdir().unwrap();
    let config = MindSpaceConfig::for_paths(root.path().join("vault"), root.path().join("state"));
    let space = init_space(&config, "Promotion", SpaceKind::Personal).unwrap();
    let service = MindSpaceService::open_existing(&config, Some(&space.space_id)).unwrap();
    (root, config, service)
}

fn memory(service: &MindSpaceService, title: &str, body: &str) -> String {
    create_memory_note(
        service,
        MemoryNoteDraft::new(MemoryScope::Global, MemoryCategory::Decisions, title, body),
        &MemoryActor::user(),
        now(),
        false,
    )
    .unwrap()
    .node_id
    .unwrap()
}

#[test]
fn promoting_memories_creates_knowledge_links_provenance_and_archives_sources() {
    let (_root, config, service) = setup();
    let first = memory(
        &service,
        "统一 Runtime",
        "- 记忆：CodeLeveler 使用统一 Runtime。",
    );
    let second = memory(
        &service,
        "唯一账本",
        "- 记忆：不得新增第二套 Usage Ledger。",
    );

    let outcome = promote_memory_notes(
        &service,
        &[first.clone(), second.clone()],
        "03-Knowledge",
        "架构设计原则",
        "- CodeLeveler 使用统一 Runtime。\n- 不允许新增第二套 Usage Ledger。",
        &MemoryActor::user(),
        None,
        now(),
    )
    .unwrap();
    assert_eq!(outcome.status, "applied", "{outcome:?}");
    assert_eq!(outcome.knowledge_path, "03-Knowledge/架构设计原则.md");
    let knowledge = service.get_node(&outcome.knowledge_node_id).unwrap();
    assert_eq!(knowledge.path, outcome.knowledge_path);
    let text = fs::read_to_string(config.vault_path.join(&knowledge.path)).unwrap();
    assert!(text.contains("CodeLeveler 使用统一 Runtime"), "{text}");
    assert!(text.contains("不允许新增第二套 Usage Ledger"), "{text}");

    // Provenance is persisted in Markdown and in state.
    let relations = service
        .state()
        .list_relations(&service.space().space_id)
        .unwrap();
    for source in [&first, &second] {
        assert!(
            relations.iter().any(|relation| {
                relation.from_node_id == knowledge.node_id
                    && relation.relation_type == RelationType::DerivedFrom
                    && &relation.to_node_id == source
            }),
            "missing derived_from relation to {source}: {relations:?}"
        );
        assert!(text.contains(source), "provenance not in Markdown: {text}");
    }

    // Source memories are archived: no active duplicate authority, no recall.
    for source in [&first, &second] {
        let node = service.get_node(source).unwrap();
        assert_eq!(node.status, NodeStatus::Archived, "{node:?}");
        let file = fs::read_to_string(config.vault_path.join(&node.path)).unwrap();
        assert!(file.contains("mkp_status: archived"), "{file}");
    }
    let recalled = recall_memory(
        &service,
        "Usage Ledger",
        &[MemoryScope::Global],
        10,
        512,
        4096,
    )
    .unwrap();
    assert!(
        recalled.items.is_empty(),
        "archived memory still recalled: {recalled:?}"
    );

    // The knowledge document is searchable and recallable as knowledge.
    let hits = service.search("Usage Ledger", &Default::default()).unwrap();
    assert!(
        hits.results
            .iter()
            .any(|hit| hit.node_id == knowledge.node_id),
        "{hits:?}"
    );

    // Retrying the same promotion is idempotent and creates no second note.
    let again = promote_memory_notes(
        &service,
        &[first.clone(), second.clone()],
        "03-Knowledge",
        "架构设计原则",
        "- CodeLeveler 使用统一 Runtime。\n- 不允许新增第二套 Usage Ledger。",
        &MemoryActor::user(),
        None,
        now(),
    )
    .unwrap();
    assert_eq!(again.status, "unchanged", "{again:?}");
    assert_eq!(again.knowledge_node_id, outcome.knowledge_node_id);
    assert_eq!(
        service
            .list_nodes(false)
            .unwrap()
            .iter()
            .filter(|node| node.path == "03-Knowledge/架构设计原则.md")
            .count(),
        1
    );

    // A conflicting promotion against the same path without provenance fails.
    let third = memory(&service, "另一个事实", "- 记忆：另一条被提升的事实。");
    let conflict = promote_memory_notes(
        &service,
        &[third],
        "03-Knowledge",
        "架构设计原则",
        "- 不同内容",
        &MemoryActor::user(),
        None,
        now(),
    );
    assert!(
        matches!(conflict, Err(MindSpaceError::Conflict(_))),
        "{conflict:?}"
    );
}

#[test]
fn knowledge_edit_move_or_delete_does_not_reactivate_archived_memory() {
    let (_root, config, service) = setup();
    let source = memory(&service, "长期决定", "- 记忆：项目永久采用统一提交路径。");
    let outcome = promote_memory_notes(
        &service,
        std::slice::from_ref(&source),
        "03-Knowledge",
        "提交路径原则",
        "- 项目永久采用统一提交路径。",
        &MemoryActor::user(),
        None,
        now(),
    )
    .unwrap();

    // External edit + reconcile: knowledge changes, memory stays archived.
    let knowledge_file = config.vault_path.join(&outcome.knowledge_path);
    let edited = fs::read_to_string(&knowledge_file).unwrap().replacen(
        "统一提交路径",
        "统一提交路径（人工修订）",
        1,
    );
    fs::write(&knowledge_file, edited).unwrap();
    service.reconcile().unwrap();
    assert_eq!(
        service.get_node(&source).unwrap().status,
        NodeStatus::Archived
    );

    // External move + rename: identity follows, memory stays archived.
    let moved_dir = config.vault_path.join("03-Knowledge/架构");
    fs::create_dir_all(&moved_dir).unwrap();
    let moved_file = moved_dir.join("提交路径原则-修订.md");
    fs::rename(&knowledge_file, &moved_file).unwrap();
    service.reconcile().unwrap();
    let moved_node = service.get_node(&outcome.knowledge_node_id).unwrap();
    assert_eq!(moved_node.path, "03-Knowledge/架构/提交路径原则-修订.md");
    assert_eq!(
        service.get_node(&source).unwrap().status,
        NodeStatus::Archived
    );

    // Forget the knowledge note: the archived memory is not resurrected.
    let current = service.get_node(&outcome.knowledge_node_id).unwrap();
    service
        .forget(
            leveler_mindspace::forget::ForgetTarget::Node {
                node_id: outcome.knowledge_node_id.clone(),
            },
            &current.content_hash,
            leveler_mindspace::forget::ForgetReason::UserRequest,
            false,
        )
        .unwrap();
    assert!(matches!(
        service.get_node(&outcome.knowledge_node_id),
        Err(MindSpaceError::NotFound(_))
    ));
    assert_eq!(
        service.get_node(&source).unwrap().status,
        NodeStatus::Archived
    );
    let recalled = recall_memory(
        &service,
        "统一提交路径",
        &[MemoryScope::Global],
        10,
        512,
        4096,
    )
    .unwrap();
    assert!(recalled.items.is_empty(), "{recalled:?}");
}

fn source_id_with_hash(service: &MindSpaceService) -> (String, String) {
    use leveler_mindspace::ids::new_id;
    use leveler_mindspace::model::{EvidenceLevel, Source, SourceKind, SourceStatus};
    let source_id = new_id("src").unwrap();
    let hash = leveler_mindspace::exchange::hash_bytes(b"promotion suggestion evidence");
    service
        .state()
        .insert_source(&Source {
            schema_version: 1,
            source_id: source_id.clone(),
            space_id: service.space().space_id.clone(),
            kind: SourceKind::AgentSessionTurn,
            locator: serde_json::json!({"kind": "test"}),
            content_hash: Some(hash.clone()),
            artifact_ref: None,
            captured_at: now().to_owned(),
            evidence_level: EvidenceLevel::Observed,
            verification_note: None,
            status: SourceStatus::Active,
        })
        .unwrap();
    (source_id, hash)
}

#[test]
fn dream_promotion_suggestion_is_pending_and_acceptance_archives_memory_sources() {
    use leveler_mindspace::model::DecisionAction;
    use leveler_mindspace::promotion::{promote_memory_notes, propose_memory_promotion};
    use leveler_mindspace::proposal::decide_proposal;

    let (_root, config, service) = setup();
    let (source_id, _) = source_id_with_hash(&service);
    let mut draft = MemoryNoteDraft::new(
        MemoryScope::Global,
        MemoryCategory::Decisions,
        "统一 Runtime",
        "- 记忆：CodeLeveler 使用统一 Runtime。",
    );
    draft.source_ids = vec![source_id];
    let memory_id = create_memory_note(
        &service,
        draft,
        &MemoryActor::new("agent", "usr_local"),
        now(),
        false,
    )
    .unwrap()
    .node_id
    .unwrap();
    let actor = MemoryActor::new("dream", "usr_local");
    let body = "- CodeLeveler 使用统一 Runtime。";

    // Suggestion creates a pending proposal, never knowledge directly.
    let proposal = propose_memory_promotion(
        &service,
        std::slice::from_ref(&memory_id),
        "03-Knowledge",
        "架构设计原则",
        body,
        &actor,
        now(),
    )
    .unwrap()
    .expect("proposal created");
    assert_eq!(
        proposal.state,
        leveler_mindspace::model::ProposalState::Pending
    );
    assert!(service.get_node("03-Knowledge/架构设计原则.md").is_err());
    assert_eq!(
        service.get_node(&memory_id).unwrap().status,
        NodeStatus::Active
    );

    // Repeating the suggestion while the proposal is open is suppressed.
    assert!(
        propose_memory_promotion(
            &service,
            std::slice::from_ref(&memory_id),
            "03-Knowledge",
            "架构设计原则",
            body,
            &actor,
            now(),
        )
        .unwrap()
        .is_none()
    );

    // User accepts: knowledge node is committed, provenance links sources and
    // sources are archived so only one active authority remains.
    decide_proposal(
        service.state(),
        &service.space().space_id,
        &proposal.proposal_id,
        &proposal.content_hash,
        DecisionAction::Approve,
        "usr_local",
        None,
        now(),
    )
    .unwrap();
    let outcome = service.commit_proposal(&proposal.proposal_id).unwrap();
    assert!(matches!(
        outcome,
        leveler_mindspace::proposal::CommitOutcome::Applied { .. }
    ));
    let knowledge = service.get_node("03-Knowledge/架构设计原则.md").unwrap();
    let text = fs::read_to_string(config.vault_path.join(&knowledge.path)).unwrap();
    assert!(text.contains("CodeLeveler 使用统一 Runtime"), "{text}");
    let relations = service
        .state()
        .list_relations(&service.space().space_id)
        .unwrap();
    assert!(relations.iter().any(|relation| {
        relation.from_node_id == knowledge.node_id
            && relation.to_node_id == memory_id
            && relation.relation_type == RelationType::DerivedFrom
    }));
    assert_eq!(
        service.get_node(&memory_id).unwrap().status,
        NodeStatus::Archived
    );
    // One active authority: archived memory is no longer recalled.
    let recalled = recall_memory(
        &service,
        "统一 Runtime",
        &[MemoryScope::Global],
        10,
        512,
        4096,
    )
    .unwrap();
    assert!(recalled.items.is_empty(), "{recalled:?}");

    // Explicit promotion after a suggestion does not resurrect the archived note.
    let again = promote_memory_notes(
        &service,
        std::slice::from_ref(&memory_id),
        "03-Knowledge",
        "架构设计原则",
        body,
        &MemoryActor::user(),
        None,
        now(),
    )
    .unwrap();
    assert_eq!(again.status, "unchanged");
    assert_eq!(
        service.get_node(&memory_id).unwrap().status,
        NodeStatus::Archived
    );
}

#[test]
fn rejected_promotion_suggestion_is_suppressed_until_content_changes() {
    use leveler_mindspace::model::DecisionAction;
    use leveler_mindspace::promotion::propose_memory_promotion;
    use leveler_mindspace::proposal::decide_proposal;

    let (_root, _config, service) = setup();
    let (source_id, _) = source_id_with_hash(&service);
    let mut draft = MemoryNoteDraft::new(
        MemoryScope::Global,
        MemoryCategory::Decisions,
        "唯一账本",
        "- 记忆：不得新增第二套 Usage Ledger。",
    );
    draft.source_ids = vec![source_id];
    let memory_id = create_memory_note(
        &service,
        draft,
        &MemoryActor::new("agent", "usr_local"),
        now(),
        false,
    )
    .unwrap()
    .node_id
    .unwrap();
    let actor = MemoryActor::new("dream", "usr_local");
    let proposal = propose_memory_promotion(
        &service,
        std::slice::from_ref(&memory_id),
        "03-Knowledge",
        "唯一账本原则",
        "- 不得新增第二套 Usage Ledger。",
        &actor,
        now(),
    )
    .unwrap()
    .unwrap();
    decide_proposal(
        service.state(),
        &service.space().space_id,
        &proposal.proposal_id,
        &proposal.content_hash,
        DecisionAction::Reject,
        "usr_local",
        Some("not yet"),
        now(),
    )
    .unwrap();

    // Same evidence and content: suppressed.
    let rejected = propose_memory_promotion(
        &service,
        std::slice::from_ref(&memory_id),
        "03-Knowledge",
        "唯一账本原则",
        "- 不得新增第二套 Usage Ledger。",
        &actor,
        now(),
    );
    assert!(
        matches!(
            rejected,
            Err(leveler_mindspace::MindSpaceError::Suppressed(_))
        ),
        "{rejected:?}"
    );

    // Changed content creates a new suppression key and is evaluated again.
    let refreshed = propose_memory_promotion(
        &service,
        &[memory_id],
        "03-Knowledge",
        "唯一账本原则",
        "- 不得新增第二套 Usage Ledger。\n- 所有模型调用都进入统一账本。",
        &actor,
        now(),
    )
    .unwrap();
    assert!(
        refreshed.is_some(),
        "changed content should be re-evaluated"
    );
}
