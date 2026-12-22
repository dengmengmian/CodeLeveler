//! Deterministic Obsidian-compatible Vault behavior: English system
//! directories with Chinese/English filenames, unknown frontmatter, rename,
//! move, Wikilinks, `.obsidian` ignore and external-edit/Proposal conflict.
//! Real Obsidian GUI remains NOT_TESTED (no isolated GUI run in this round).

mod common;

use leveler_mindspace::exchange::hash_bytes;
use leveler_mindspace::model::{
    EvidenceLevel, ProposalState, Source, SourceKind, SourceStatus, now_utc_rfc3339,
};
use leveler_mindspace::proposal::{CommitOutcome, ProposalDraft, create_proposal, decide_proposal};

fn insert_source(service: &leveler_mindspace::MindSpaceService) -> String {
    let source_id = leveler_mindspace::ids::new_id("src").unwrap();
    service
        .state()
        .insert_source(&Source {
            schema_version: 1,
            source_id: source_id.clone(),
            space_id: service.space().space_id.clone(),
            kind: SourceKind::AgentSessionTurn,
            locator: serde_json::json!({"test": "obsidian-compat"}),
            content_hash: Some(hash_bytes(b"source")),
            artifact_ref: None,
            captured_at: now_utc_rfc3339(),
            evidence_level: EvidenceLevel::Claimed,
            verification_note: Some("test source".into()),
            status: SourceStatus::Active,
        })
        .unwrap();
    source_id
}

#[test]
fn obsidian_compatible_english_dirs_chinese_and_english_filenames_and_evolution() {
    let fx = common::fixture();
    let vault = fx.config.vault_path.clone();
    // `.obsidian/` is optional external editor state and ignored by scanning.
    std::fs::create_dir_all(vault.join(".obsidian")).unwrap();
    std::fs::write(
        vault.join(".obsidian/app.json"),
        "{\"strictLineBreaks\":false}",
    )
    .unwrap();

    let zh_rel = "00-Inbox/中文笔记.md";
    let en_rel = "03-Knowledge/english-note.md";
    common::write_vault(
        &fx,
        zh_rel,
        "---\naliases:\n- 中文别名\ncustom_field: keep-me\n---\n# 中文笔记\n\n中文正文，保留 Obsidian YAML。\n",
    );
    common::write_vault(&fx, en_rel, "# English note\n\nEnglish body.\n");
    common::write_vault(
        &fx,
        "03-Knowledge/source.md",
        "# Source\n\nSee [[中文笔记]] and [[english-note]].\n",
    );
    let service = common::service(&fx);
    let report = service.reconcile().unwrap();
    assert_eq!(report.adopted, 3, "{report:?}");
    assert!(vault.join(".obsidian/app.json").is_file());
    assert!(
        service
            .state()
            .get_node_by_path(&service.space().space_id, ".obsidian/app.json")
            .unwrap()
            .is_none()
    );
    let zh = service.get_node(zh_rel).unwrap();
    let en = service.get_node(en_rel).unwrap();
    let source = service.get_node("03-Knowledge/source.md").unwrap();
    let zh_id = zh.node_id.clone();
    let en_id = en.node_id.clone();
    let zh_revisions = service
        .state()
        .list_revisions_for_node(&service.space().space_id, &zh_id)
        .unwrap()
        .len();
    let graph = service.graph(&source.node_id, 2).unwrap();
    assert!(
        graph
            .edges
            .iter()
            .any(|edge| edge.kind == "wikilink" && edge.to_node_id == zh_id),
        "wikilink resolves Chinese filename: {graph:?}"
    );

    // External frontmatter edit preserves unknown fields and stable ID.
    let zh_path = vault.join(zh_rel);
    let text = std::fs::read_to_string(&zh_path).unwrap();
    let edited = text.replace(
        "中文正文，保留 Obsidian YAML。",
        "中文正文，保留 Obsidian YAML。\n\nObsidian 外部保存。",
    );
    std::fs::write(&zh_path, &edited).unwrap();
    let report = service.reconcile().unwrap();
    assert_eq!(report.external_edits, 1, "{report:?}");
    let updated = service.get_node(zh_rel).unwrap();
    assert_eq!(updated.node_id, zh_id);
    assert_ne!(updated.current_revision_id, zh.current_revision_id);
    let bytes = std::fs::read_to_string(&zh_path).unwrap();
    assert!(bytes.contains("custom_field: keep-me"), "{bytes}");
    assert!(bytes.contains("Obsidian 外部保存"));

    // Rename within Inbox then move across project/knowledge dirs: identity,
    // revisions and Wikilink target stay stable.
    std::fs::rename(
        vault.join(zh_rel),
        vault.join("00-Inbox/中文笔记-重命名.md"),
    )
    .unwrap();
    let report = service.reconcile().unwrap();
    assert_eq!(report.renames, 1, "{report:?}");
    let renamed = service.get_node("00-Inbox/中文笔记-重命名.md").unwrap();
    assert_eq!(renamed.node_id, zh_id);
    assert!(
        service
            .state()
            .get_node_by_path(&service.space().space_id, zh_rel)
            .unwrap()
            .is_none()
    );
    std::fs::rename(
        vault.join("00-Inbox/中文笔记-重命名.md"),
        vault.join("01-Projects/中文笔记.md"),
    )
    .unwrap();
    let report = service.reconcile().unwrap();
    assert!(report.moves + report.renames >= 1, "{report:?}");
    let moved = service.get_node("01-Projects/中文笔记.md").unwrap();
    assert_eq!(moved.node_id, zh_id);
    assert_eq!(moved.current_revision_id, renamed.current_revision_id);
    assert_eq!(
        service
            .state()
            .list_revisions_for_node(&service.space().space_id, &zh_id)
            .unwrap()
            .len(),
        zh_revisions + 1,
        "frontmatter edit added one revision; rename/move added none"
    );
    let en_after = service.get_node(en_rel).unwrap();
    assert_eq!(en_after.node_id, en_id);
    let graph_after = service.graph(&source.node_id, 2).unwrap();
    assert!(
        graph_after
            .edges
            .iter()
            .any(|edge| edge.kind == "wikilink" && edge.to_node_id == zh_id),
        "bare Wikilink survives rename/move: {graph_after:?}"
    );

    // External edit between Proposal approval and commit is a conflict and
    // preserves human bytes (Obsidian editing while proposal is pending).
    let source_id = insert_source(&service);
    let source_now = service.get_node("03-Knowledge/source.md").unwrap();
    let draft = ProposalDraft {
        kind: leveler_mindspace::model::ProposalKind::UpdateNode,
        origin: leveler_mindspace::model::ProposalOrigin {
            actor: "dream".into(),
            operation_id: None,
            session_id: Some("s-obsidian".into()),
            model: Some("mock/m".into()),
        },
        risk: leveler_mindspace::model::ProposalRisk::RequiresApproval,
        base_targets: vec![leveler_mindspace::model::BaseTarget {
            node_id: Some(source_now.node_id.clone()),
            path: Some(source_now.path.clone()),
            base_revision_id: Some(source_now.current_revision_id.clone()),
            base_content_hash: Some(source_now.content_hash.clone()),
        }],
        changes: vec![leveler_mindspace::model::Change::PatchNode {
            node_id: source_now.node_id.clone(),
            base_revision: Some(source_now.current_revision_id.clone()),
            old_text: "English body.".into(),
            new_text: "English body updated by proposal.".into(),
        }],
        evidence_observation_ids: vec![],
        source_ids: vec![source_id],
        supersedes: None,
    };
    let proposal = create_proposal(
        service.state(),
        &service.space().space_id,
        draft,
        &now_utc_rfc3339(),
        false,
    )
    .unwrap();
    decide_proposal(
        service.state(),
        &service.space().space_id,
        &proposal.proposal_id,
        &proposal.content_hash,
        leveler_mindspace::model::DecisionAction::Approve,
        "usr_local",
        Some("obsidian test"),
        &now_utc_rfc3339(),
    )
    .unwrap();
    let source_path = vault.join("03-Knowledge/source.md");
    let before = std::fs::read_to_string(&source_path).unwrap();
    let human = format!("{before}\nHuman Obsidian edit before commit.\n");
    std::fs::write(&source_path, &human).unwrap();
    let outcome = service.commit_proposal(&proposal.proposal_id).unwrap();
    assert!(
        matches!(outcome, CommitOutcome::Conflicted { .. }),
        "{outcome:?}"
    );
    assert_eq!(std::fs::read_to_string(&source_path).unwrap(), human);
    let persisted = service
        .state()
        .get_proposal(&service.space().space_id, &proposal.proposal_id)
        .unwrap()
        .unwrap();
    assert_eq!(persisted.state, ProposalState::Conflicted);
}
