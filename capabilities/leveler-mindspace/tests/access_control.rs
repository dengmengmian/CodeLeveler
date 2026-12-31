//! F3: restricted principals must not enumerate or traverse nodes their
//! AccessPolicy denies (list, get, graph, search, asset search).

use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note,
};
use leveler_mindspace::model::{
    AccessRule, AccessSubject, BaseTarget, Change, ProposalKind, ProposalOrigin, ProposalRisk,
    RelationType,
};
use leveler_mindspace::proposal::ProposalDraft;
use leveler_mindspace::{
    MindSpaceConfig, MindSpaceError, MindSpaceService, SearchOptions, SpaceKind, init_space,
};

fn note(service: &MindSpaceService, scope: MemoryScope, title: &str, body: &str) -> String {
    create_memory_note(
        service,
        MemoryNoteDraft::new(scope, MemoryCategory::Preferences, title, body),
        &MemoryActor::user(),
        "2026-12-31T00:00:00Z",
        false,
    )
    .unwrap()
    .node_id
    .unwrap()
}

#[test]
fn restricted_principal_only_lists_reads_and_traverses_allowed_nodes() {
    let root = tempfile::tempdir().unwrap();
    let config = MindSpaceConfig::for_paths(root.path().join("vault"), root.path().join("state"));
    let space = init_space(&config, "ACL", SpaceKind::Personal).unwrap();
    let owner = MindSpaceService::open_existing(&config, Some(&space.space_id)).unwrap();

    let allowed_id = note(
        &owner,
        MemoryScope::Bot {
            bot_id: "bot-alpha".to_owned(),
        },
        "Alpha private",
        "only alpha may read this",
    );
    let denied_id = note(
        &owner,
        MemoryScope::Global,
        "Global secret",
        "global content",
    );
    let other_bot_id = note(
        &owner,
        MemoryScope::Bot {
            bot_id: "bot-beta".to_owned(),
        },
        "Beta private",
        "only beta may read this",
    );

    // Give bot:alpha read access only under its own Bot path.
    let policy_id = owner.space().default_policy_id.clone().unwrap();
    let mut policy = owner
        .state()
        .get_access_policy(&policy_id)
        .unwrap()
        .unwrap();
    policy.rules.push(AccessRule {
        subject: AccessSubject {
            kind: "principal".to_owned(),
            id: "bot:alpha".to_owned(),
        },
        actions: vec!["read".to_owned()],
        resource_prefix: Some("06-Memory/Bots/bot-alpha/".to_owned()),
    });
    owner
        .state()
        .insert_access_policy("2026-12-31T00:00:00Z", &policy)
        .unwrap();

    // Add a relation from the allowed note to the denied node: graph traversal
    // must not reveal the denied node or the edge.
    let allowed_node = owner.get_node(&allowed_id).unwrap();
    let relation_draft = ProposalDraft {
        kind: ProposalKind::CreateRelation,
        origin: ProposalOrigin {
            actor: "user".to_owned(),
            operation_id: None,
            session_id: None,
            model: None,
        },
        risk: ProposalRisk::LowAuto,
        base_targets: vec![BaseTarget {
            node_id: Some(allowed_node.node_id.clone()),
            path: Some(allowed_node.path.clone()),
            base_revision_id: Some(allowed_node.current_revision_id.clone()),
            base_content_hash: Some(allowed_node.content_hash.clone()),
        }],
        changes: vec![Change::AddRelation {
            relation_id: None,
            from: allowed_node.node_id.clone(),
            to: denied_id.clone(),
            relation_type: RelationType::RelatedTo,
            target_space_id: None,
            sources: vec![],
        }],
        evidence_observation_ids: vec![],
        source_ids: allowed_node.source_ids.clone(),
        supersedes: None,
    };
    let proposal = leveler_mindspace::proposal::create_proposal(
        owner.state(),
        &space.space_id,
        relation_draft,
        "2026-12-31T00:00:00Z",
        false,
    )
    .unwrap();
    owner.commit_proposal(&proposal.proposal_id).unwrap();
    owner.rebuild_index().unwrap();

    let restricted =
        MindSpaceService::open_existing_as(&config, Some(&space.space_id), Some("bot:alpha"))
            .unwrap();
    assert!(!restricted.access_allowed("read", Some("06-Memory/Bots/bot-beta/x.md")));

    let listed: Vec<String> = restricted
        .list_nodes(false)
        .unwrap()
        .into_iter()
        .map(|node| node.node_id)
        .collect();
    assert_eq!(listed, vec![allowed_id.clone()], "{listed:?}");
    assert!(!listed.contains(&denied_id));
    assert!(!listed.contains(&other_bot_id));

    assert!(restricted.get_node(&allowed_id).is_ok());
    assert!(matches!(
        restricted.get_node(&denied_id),
        Err(MindSpaceError::Forbidden(_))
    ));
    assert!(matches!(
        restricted.get_node(&other_bot_id),
        Err(MindSpaceError::Forbidden(_))
    ));

    // Search and recall only return the allowed node.
    let hits = restricted
        .search("alpha", &SearchOptions::default())
        .unwrap();
    assert!(
        hits.results.iter().all(|hit| hit.node_id == allowed_id),
        "{hits:?}"
    );
    let recall = restricted
        .recall_filtered("alpha", 10, 512, 4096, &|_| true)
        .unwrap();
    assert!(
        recall.items.iter().all(|hit| hit.node_id == allowed_id),
        "{recall:?}"
    );

    // Graph root denial is an explicit Forbidden; an allowed root yields only
    // the allowed node and drops the edge pointing at the denied node.
    assert!(matches!(
        restricted.graph(&denied_id, 1),
        Err(MindSpaceError::Forbidden(_))
    ));
    let graph = restricted.graph(&allowed_id, 2).unwrap();
    let graph_nodes: Vec<&str> = graph
        .nodes
        .iter()
        .map(|node| node.node_id.as_str())
        .collect();
    assert_eq!(graph_nodes, vec![allowed_id.as_str()], "{graph:?}");
    assert!(
        graph.edges.is_empty(),
        "edge to denied node leaked: {:?}",
        graph.edges
    );

    // Asset search fails closed for a principal without a space-wide read grant.
    assert!(matches!(
        restricted.search_assets("anything", 5, 0),
        Err(MindSpaceError::Forbidden(_))
    ));
    assert!(owner.search_assets("anything", 5, 0).is_ok());
}
