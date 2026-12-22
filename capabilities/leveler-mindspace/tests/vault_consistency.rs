mod common;

use leveler_mindspace::markdown::parse_document;
use leveler_mindspace::model::NodeStatus;
use leveler_mindspace::{ForgetReason, ForgetTarget, MindSpaceService, SearchOptions};

#[test]
fn adopts_plain_markdown_and_preserves_body_bytes() {
    let fx = common::fixture();
    let original = "# 中文 标题\n\n正文 **byte** 保持。\n第二行。\n";
    let path = common::write_vault(&fx, "03-知识/中文 笔记.md", original);
    let service = common::service(&fx);
    let report = service.reconcile().unwrap();
    assert_eq!(report.adopted, 1, "{report:?}");
    assert!(report.index_synced, "{report:?}");

    let bytes = std::fs::read(&path).unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    let document = parse_document(text).unwrap();
    assert_eq!(document.body, original, "body bytes must remain identical");
    let parsed = document.parse_mkp().unwrap();
    assert_eq!(parsed.version, 1);
    assert_eq!(parsed.space_id.as_deref(), Some(fx.space.space_id.as_str()));
    let node_id = parsed.node_id.expect("adopted frontmatter has node_id");
    assert!(node_id.starts_with("nd_"));
    assert_eq!(parsed.status, NodeStatus::Active);

    let nodes = service.list_nodes(false).unwrap();
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].node_id, node_id);
    assert_eq!(nodes[0].path, "03-知识/中文 笔记.md");
    assert_eq!(nodes[0].title, "中文 标题");
    assert_eq!(
        nodes[0].content_hash,
        blake3::hash(&bytes).to_hex().to_string()
    );

    let state = common::state(&fx);
    let revisions = state
        .list_revisions_for_node(&fx.space.space_id, &node_id)
        .unwrap();
    assert_eq!(revisions.len(), 1);
    assert_eq!(revisions[0].parent_revision_id, None);
    assert!(service.blobs().get(&revisions[0].content_hash).is_ok());
}

#[test]
fn preserves_unknown_frontmatter_fields_and_crlf_body() {
    let fx = common::fixture();
    let original = "---\r\nuser_field: 42\r\ncustom:\r\n  nested: keep\r\ntags: [mine]\r\n---\r\n# Title\r\n\r\nBody line.\r\n";
    let path = common::write_vault(&fx, "03-知识/keep.md", original);
    let service = common::service(&fx);
    let report = service.reconcile().unwrap();
    assert_eq!(report.adopted, 1, "{report:?}");
    let text = std::fs::read_to_string(&path).unwrap();
    let document = parse_document(&text).unwrap();
    let parsed = document.parse_mkp().unwrap();
    assert_eq!(
        parsed.node_id.as_deref().map(|s| s.starts_with("nd_")),
        Some(true)
    );
    assert!(
        document
            .mapping
            .contains_key(serde_yaml::Value::String("user_field".into()))
    );
    assert!(
        document
            .mapping
            .contains_key(serde_yaml::Value::String("custom".into()))
    );
    assert!(
        text.contains("user_field: 42\r\ncustom:\r\n  nested: keep\r\ntags: [mine]\r\n"),
        "existing frontmatter bytes must stay intact:\n{text}"
    );
    assert!(text.ends_with("# Title\r\n\r\nBody line.\r\n"));

    // External edit keeps unknown YAML fields and records a new revision.
    let node_id = parsed.node_id.unwrap();
    let first_adopted_text = text.clone();
    let edited = text.replace("Body line.", "Body line edited.");
    std::fs::write(&path, &edited).unwrap();
    let report = service.reconcile().unwrap();
    assert_eq!(report.external_edits, 1, "{report:?}");
    let text = std::fs::read_to_string(&path).unwrap();
    let document = parse_document(&text).unwrap();
    assert!(
        document
            .mapping
            .contains_key(serde_yaml::Value::String("user_field".into()))
    );
    let revisions = common::state(&fx)
        .list_revisions_for_node(&fx.space.space_id, &node_id)
        .unwrap();
    assert_eq!(revisions.len(), 2);
    assert_eq!(
        revisions[1].parent_revision_id.as_deref(),
        Some(revisions[0].revision_id.as_str())
    );
    assert_eq!(
        revisions[0].content_hash,
        blake3::hash(first_adopted_text.as_bytes())
            .to_hex()
            .to_string()
    );
    assert_eq!(
        revisions[1].content_hash,
        blake3::hash(text.as_bytes()).to_hex().to_string()
    );
}

#[test]
fn parse_errors_and_unsupported_versions_stay_untouched() {
    let fx = common::fixture();
    let bad_yaml = "---\nbroken: [unclosed\n---\nbody\n";
    let unsupported = "---\nmkp_version: 2\nmkp_node: nd_0123456789abcdefghjkmnpqrs\n---\nbody\n";
    let non_utf8: &[u8] = b"---\nmkp_version: 1\n---\n\xff\xfe\x00";
    let p1 = common::write_vault(&fx, "03-知识/bad.md", bad_yaml);
    let p2 = common::write_vault(&fx, "03-知识/version.md", unsupported);
    let p3 = common::write_vault_bytes(&fx, "03-知识/raw.md", non_utf8);
    let service = common::service(&fx);
    let report = service.reconcile().unwrap();
    assert_eq!(report.adopted, 0, "{report:?}");
    assert_eq!(report.parse_errors, 3, "{report:?}");
    assert_eq!(std::fs::read_to_string(&p1).unwrap(), bad_yaml);
    assert_eq!(std::fs::read_to_string(&p2).unwrap(), unsupported);
    assert_eq!(std::fs::read(&p3).unwrap(), non_utf8);
    assert!(service.list_nodes(false).unwrap().is_empty());
    let health = service.health().unwrap();
    assert!(health.parse_errors.len() >= 2, "{health:?}");
    assert!(
        health
            .issues
            .iter()
            .any(|issue| issue.kind == "unsupported_version")
    );
}

#[test]
fn external_rename_and_move_preserve_stable_identity() {
    let fx = common::fixture();
    common::write_vault(&fx, "03-知识/move-me.md", "# Move Me\n\ncontent\n");
    let service = common::service(&fx);
    service.reconcile().unwrap();
    let node = service.list_nodes(false).unwrap().pop().unwrap();
    let node_id = node.node_id.clone();
    let rev_id = node.current_revision_id.clone();

    let old_path = fx.config.vault_path.join("03-知识/move-me.md");
    let new_path = fx.config.vault_path.join("01-项目/sub/renamed.md");
    std::fs::create_dir_all(new_path.parent().unwrap()).unwrap();
    std::fs::rename(&old_path, &new_path).unwrap();
    let report = service.reconcile().unwrap();
    assert_eq!(report.moves + report.renames, 1, "{report:?}");
    let updated = service.get_node(&node_id).unwrap();
    assert_eq!(updated.node_id, node_id);
    assert_eq!(updated.path, "01-项目/sub/renamed.md");
    assert_eq!(updated.current_revision_id, rev_id);
    let history = common::state(&fx)
        .list_path_history(&fx.space.space_id, &node_id)
        .unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].0, "03-知识/move-me.md");
    assert_eq!(history[0].1, "01-项目/sub/renamed.md");
    let search = service
        .search("Move Me", &SearchOptions::default())
        .unwrap();
    assert_eq!(search.results.len(), 1);
    assert_eq!(search.results[0].path, "01-项目/sub/renamed.md");
}

#[test]
fn duplicate_node_id_is_reported_without_rewriting_or_merging() {
    let fx = common::fixture();
    let file = common::write_vault(&fx, "03-知识/original.md", "# Original\n\nbody\n");
    let service = common::service(&fx);
    service.reconcile().unwrap();
    let original_bytes = std::fs::read(&file).unwrap();
    let copy_path = fx.config.vault_path.join("03-知识/copy.md");
    std::fs::write(&copy_path, &original_bytes).unwrap();

    let report = service.reconcile().unwrap();
    assert!(report.identity_conflicts >= 1, "{report:?}");
    assert_eq!(std::fs::read(&file).unwrap(), original_bytes);
    assert_eq!(std::fs::read(&copy_path).unwrap(), original_bytes);
    assert_eq!(service.list_nodes(false).unwrap().len(), 1);
    let health = service.health().unwrap();
    assert!(!health.identity_conflicts.is_empty(), "{health:?}");

    // Resolve manually by assigning a fresh id to the copy; reconciliation
    // adopts the prefilled identity without rewriting it.
    let text = std::fs::read_to_string(&copy_path).unwrap();
    let new_id = leveler_mindspace::ids::new_id("nd").unwrap();
    let resolved = text.replace(
        text.lines()
            .find(|line| line.starts_with("mkp_node:"))
            .unwrap()
            .trim_start_matches("mkp_node:")
            .trim(),
        &new_id,
    );
    std::fs::write(&copy_path, resolved).unwrap();
    let report = service.reconcile().unwrap();
    assert_eq!(report.identity_conflicts, 0, "{report:?}");
    assert_eq!(service.list_nodes(false).unwrap().len(), 2);
}

#[test]
fn broken_wikilinks_and_dangling_relations_are_reported_untouched() {
    let fx = common::fixture();
    common::write_vault(&fx, "03-知识/target.md", "# Target Node\n\nbody\n");
    let service = common::service(&fx);
    service.reconcile().unwrap();
    let target = service.list_nodes(false).unwrap().pop().unwrap();

    let source_content = format!(
        "---\nmkp_version: 1\nmkp_space: {}\nmkp_node: nd_0123456789abcdefghjkmnpqrs\nmkp_title: \"Source\"\nmkp_type: knowledge\nmkp_status: active\nmkp_relations:\n  - id: rel_0123456789abcdefghjkmnpqrs\n    type: depends_on\n    target: {}\n    status: active\n---\n# Source\n\nSee [[Target Node]] and [[Missing Page]] and ![[missing.pdf]].\n",
        fx.space.space_id, target.node_id
    );
    let source_path = common::write_vault(&fx, "03-知识/source.md", &source_content);
    let report = service.reconcile().unwrap();
    assert_eq!(report.adopted_existing_identity, 1, "{report:?}");
    let health = service.health().unwrap();
    assert!(health.dangling_relations.is_empty(), "{health:?}");
    let unresolved: Vec<&str> = health
        .broken_links
        .iter()
        .map(|link| link.target_text.as_str())
        .collect();
    assert!(unresolved.contains(&"Missing Page"), "{unresolved:?}");
    assert!(unresolved.contains(&"missing.pdf"), "{unresolved:?}");
    assert!(!unresolved.contains(&"Target Node"), "{unresolved:?}");

    let source = service.get_node("03-知识/source.md").unwrap();
    let graph = service.graph(&source.node_id, 2).unwrap();
    assert!(
        graph
            .nodes
            .iter()
            .any(|node| node.node_id == target.node_id)
    );
    assert!(graph.edges.iter().any(|edge| edge.kind == "relation"));
    assert!(graph.edges.iter().any(|edge| edge.kind == "wikilink"));

    // Delete target externally: relation becomes dangling, wikilink broken,
    // source body is not rewritten.
    std::fs::remove_file(fx.config.vault_path.join("03-知识/target.md")).unwrap();
    service.reconcile().unwrap();
    let health = service.health().unwrap();
    assert_eq!(health.dangling_relations.len(), 1, "{health:?}");
    assert!(
        health
            .broken_links
            .iter()
            .any(|link| link.target_text == "Target Node")
    );
    assert_eq!(
        std::fs::read_to_string(&source_path).unwrap(),
        source_content
    );
    let search = service.search("Source", &SearchOptions::default()).unwrap();
    assert!(
        search
            .results
            .iter()
            .any(|hit| hit.path == "03-知识/source.md")
    );
}

#[test]
fn path_escape_and_symlink_files_are_rejected_or_ignored() {
    let fx = common::fixture();
    let outside = tempfile::tempdir().unwrap();
    let outside_file = outside.path().join("secret.md");
    std::fs::write(&outside_file, "# Outside\n").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside_file, fx.config.vault_path.join("link.md")).unwrap();
    }
    let service = common::service(&fx);
    let report = service.reconcile().unwrap();
    assert_eq!(report.adopted, 0, "{report:?}");
    assert!(!service.health().unwrap().issues.is_empty());
    assert_eq!(
        std::fs::read_to_string(&outside_file).unwrap(),
        "# Outside\n"
    );

    assert!(
        service
            .forget(
                ForgetTarget::Path {
                    path: "../escape.md".to_owned()
                },
                &"0".repeat(64),
                ForgetReason::UserRequest,
                false,
            )
            .is_err()
    );
    assert!(!outside.path().join("escape.md").exists());
}

#[test]
fn vault_relocation_preserves_identity_and_revisions() {
    let fx = common::fixture();
    common::write_vault(&fx, "03-知识/relocate.md", "# Relocate\n\nkeep me\n");
    let service = common::service(&fx);
    service.reconcile().unwrap();
    let node = service.list_nodes(false).unwrap().pop().unwrap();
    let before = (
        fx.space.space_id.clone(),
        node.node_id.clone(),
        node.current_revision_id.clone(),
        node.path.clone(),
    );
    drop(service);

    let old_vault = fx.config.vault_path.clone();
    let new_vault = fx.dir.path().join("moved-vault");
    std::fs::rename(&old_vault, &new_vault).unwrap();
    let mut moved = fx.config.clone();
    moved.vault_path = new_vault.clone();
    let service = MindSpaceService::open_existing(&moved, Some(&fx.space.space_id)).unwrap();
    let report = service.reconcile().unwrap();
    assert_eq!(report.adopted, 0, "{report:?}");
    assert_eq!(report.external_edits, 0, "{report:?}");
    let after = service.get_node(&before.1).unwrap();
    assert_eq!(service.space().space_id, before.0);
    assert_eq!(after.node_id, before.1);
    assert_eq!(after.current_revision_id, before.2);
    assert_eq!(after.path, before.3);
    assert_eq!(
        service.space().vault_path,
        new_vault.canonicalize().unwrap().to_string_lossy()
    );
    let search = service
        .search("Relocate", &SearchOptions::default())
        .unwrap();
    assert_eq!(search.results.len(), 1);
}

#[test]
fn bulk_100_files_add_modify_move_delete() {
    let fx = common::fixture();
    let service = common::service(&fx);
    for index in 0..100 {
        let dir = format!("{:02}-目录", index % 5);
        common::write_vault(
            &fx,
            &format!("{dir}/note-{index:03}.md"),
            &format!("# Note {index}\n\nbody token-{index} 中文内容\n"),
        );
    }
    let report = service.reconcile().unwrap();
    assert_eq!(report.adopted, 100, "{report:?}");
    assert_eq!(service.list_nodes(false).unwrap().len(), 100);
    let original_ids: std::collections::HashMap<String, String> = service
        .list_nodes(false)
        .unwrap()
        .into_iter()
        .map(|node| (node.path, node.node_id))
        .collect();

    // Modify 10, move 10, delete 10, add 10.
    for index in 0..10 {
        let dir = format!("{:02}-目录", index % 5);
        let rel = format!("{dir}/note-{index:03}.md");
        let path = fx.config.vault_path.join(&rel);
        let old = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, old.replace("中文内容", "已修改内容")).unwrap();
    }
    for index in 10..20 {
        let dir = format!("{:02}-目录", index % 5);
        let rel = format!("{dir}/note-{index:03}.md");
        let new_rel = format!("09-移动/note-{index:03}.md");
        let new_path = fx.config.vault_path.join(&new_rel);
        std::fs::create_dir_all(new_path.parent().unwrap()).unwrap();
        std::fs::rename(fx.config.vault_path.join(&rel), new_path).unwrap();
    }
    for index in 20..30 {
        let dir = format!("{:02}-目录", index % 5);
        std::fs::remove_file(
            fx.config
                .vault_path
                .join(format!("{dir}/note-{index:03}.md")),
        )
        .unwrap();
    }
    for index in 100..110 {
        common::write_vault(
            &fx,
            &format!("10-新增/note-{index:03}.md"),
            &format!("# New {index}\n\nnew body\n"),
        );
    }
    let report = service.reconcile().unwrap();
    assert_eq!(report.adopted, 10, "{report:?}");
    assert_eq!(report.external_edits, 10, "{report:?}");
    assert_eq!(report.deleted, 10, "{report:?}");
    assert!(report.moves + report.renames >= 10, "{report:?}");
    let nodes = service.list_nodes(false).unwrap();
    assert_eq!(nodes.len(), 100, "{report:?}");
    for index in 10..20 {
        let new_rel = format!("09-移动/note-{index:03}.md");
        let node = service.get_node(&new_rel).unwrap();
        assert_eq!(
            node.node_id,
            original_ids[&format!("{:02}-目录/note-{index:03}.md", index % 5)]
        );
    }
    assert!(
        service
            .search("已修改内容", &SearchOptions::default())
            .unwrap()
            .results
            .len()
            == 10
    );
    assert!(service.health().unwrap().missing_files.is_empty());
}

#[test]
fn cjk_search_works_after_cross_directory_move() {
    let fx = common::fixture();
    common::write_vault(
        &fx,
        "03-知识/订单.md",
        "# 订单结算规则\n\n每个自然月按订单结算规则生成账单。\n",
    );
    let service = common::service(&fx);
    service.reconcile().unwrap();
    let node = service.list_nodes(false).unwrap().pop().unwrap();
    let old = fx.config.vault_path.join("03-知识/订单.md");
    let new = fx.config.vault_path.join("01-项目/订单.md");
    std::fs::create_dir_all(new.parent().unwrap()).unwrap();
    std::fs::rename(old, new).unwrap();
    service.reconcile().unwrap();
    let response = service
        .search("订单结算规则", &SearchOptions::default())
        .unwrap();
    assert_eq!(response.results.len(), 1);
    assert_eq!(response.results[0].node_id, node.node_id);
    assert_eq!(response.results[0].path, "01-项目/订单.md");
}

#[test]
fn unique_content_match_moves_node_without_mkp_node() {
    use leveler_mindspace::ids::new_id;
    use leveler_mindspace::model::{Node, NodeStatus, NodeTrust, now_utc_rfc3339};

    let fx = common::fixture();
    let raw = b"# Raw Move\n\nunique body without frontmatter\n";
    let raw_hash = blake3::hash(raw).to_hex().to_string();
    let node_id = new_id("nd").unwrap();
    let revision_id = new_id("rev").unwrap();
    let state = common::state(&fx);
    state
        .insert_node(&Node {
            schema_version: 1,
            tenant_id: "local".to_owned(),
            principal_id: "usr_local".to_owned(),
            space_id: fx.space.space_id.clone(),
            owner_id: Some("usr_local".to_owned()),
            project_id: None,
            node_id: node_id.clone(),
            node_type: "note".to_owned(),
            title: "Raw Move".to_owned(),
            status: NodeStatus::Active,
            path: "03-知识/raw.md".to_owned(),
            content_hash: raw_hash.clone(),
            current_revision_id: revision_id,
            created_at: now_utc_rfc3339(),
            updated_at: now_utc_rfc3339(),
            valid_from: None,
            valid_until: None,
            trust: NodeTrust::UserAuthored,
            source_ids: Vec::new(),
            tags: Vec::new(),
            aliases: Vec::new(),
            memberships: Vec::new(),
        })
        .unwrap();
    // The old path is absent; the same bytes appear at a new path.
    let new_path = common::write_vault_bytes(&fx, "01-项目/raw-moved.md", raw);
    let service = common::service(&fx);
    let report = service.reconcile().unwrap();
    assert_eq!(
        report.moves + report.renames + report.adopted,
        1,
        "{report:?}"
    );
    let node = service.get_node(&node_id).unwrap();
    assert_eq!(node.path, "01-项目/raw-moved.md");
    assert_eq!(std::fs::read(&new_path).unwrap(), raw);
    // The file still lacks frontmatter; identity_missing is reported.
    let health = service.health().unwrap();
    assert!(
        health
            .issues
            .iter()
            .any(|issue| issue.kind == "identity_missing")
    );
}

#[test]
fn unicode_and_special_character_filenames_round_trip() {
    let fx = common::fixture();
    let rel = "03-知识/特殊 (文件) #1 & 笔记.md";
    let body = "# 特殊文件名\n\n内容 Unicode 🚀\n";
    common::write_vault(&fx, rel, body);
    let service = common::service(&fx);
    let report = service.reconcile().unwrap();
    assert_eq!(report.adopted, 1, "{report:?}");
    let node = service.get_node(rel).unwrap();
    assert_eq!(node.path, rel);
    let search = service
        .search("特殊文件名", &SearchOptions::default())
        .unwrap();
    assert_eq!(search.results.len(), 1);
    // Forget removes the file at the exact Unicode path.
    let outcome = service
        .forget(
            ForgetTarget::Path {
                path: rel.to_owned(),
            },
            &node.content_hash,
            ForgetReason::Privacy,
            true,
        )
        .unwrap();
    assert_eq!(outcome.status, "completed");
    assert!(!fx.config.vault_path.join(rel).exists());
}
