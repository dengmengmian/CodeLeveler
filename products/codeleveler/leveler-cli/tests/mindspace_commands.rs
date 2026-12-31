//! `leveler mindspace` process-level contracts: explicit initialization,
//! real reconcile/search/graph/health/forget paths, and no creation in disabled
//! or uninitialized status.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

fn scratch(name: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let path =
        std::env::temp_dir().join(format!("lvl-mindspace-{}-{n}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(path.join("home/leveler")).unwrap();
    std::fs::create_dir_all(path.join("repo")).unwrap();
    std::fs::write(
        path.join("home/leveler/config.toml"),
        "[memory]\nrollout = \"record_only\"\n",
    )
    .unwrap();
    path
}

fn leveler(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_leveler"))
        .args(args)
        .current_dir(root.join("repo"))
        .env("HOME", root.join("home"))
        .env("LEVELER_HOME", root.join("home/leveler"))
        .env("LEVELER_LANG", "en")
        .env("NO_COLOR", "1")
        .env_remove("LEVELER_CONFIG_DIR")
        .env_remove("DEEPSEEK_API_KEY")
        .env_remove("LEVELER_API_KEY")
        .output()
        .unwrap_or_else(|error| panic!("could not run leveler {args:?}: {error}"))
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "command failed\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn json(output: &Output) -> serde_json::Value {
    assert_success(output);
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "not JSON ({error}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn write_file(path: &Path, content: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

#[test]
fn help_lists_mindspace_subcommands_without_starting_runtime() {
    let root = scratch("help");
    let output = leveler(&root, &["mindspace", "--help"]);
    assert_success(&output);
    let help = String::from_utf8_lossy(&output.stdout);
    for command in [
        "init",
        "status",
        "reconcile",
        "rebuild-index",
        "nodes",
        "graph",
        "search",
        "health",
        "forget",
        "observations",
        "proposals",
        "migrate-layout",
        "notes",
        "issues",
        "auto-commit",
    ] {
        assert!(help.contains(command), "help omits `{command}`:\n{help}");
    }
    assert!(!root.join("home/Documents/leveler-mindspace").exists());
    assert!(!root.join("home/.leveler/mindspace").exists());
}

#[test]
fn status_defaults_to_enabled_unconfigured_and_creates_nothing() {
    let root = scratch("status");
    let status = json(&leveler(&root, &["mindspace", "status", "--json"]));
    assert_eq!(status["initialized"], false, "{status}");
    // MSM: MindSpace is the unified memory authority, enabled by default.
    assert_eq!(status["enabled"], true, "{status}");
    assert_eq!(status["index_status"], "not_initialized", "{status}");
    assert!(!root.join("home/Documents/leveler-mindspace").exists());
    assert!(!root.join("home/.leveler/mindspace").exists());

    // Reading status creates neither the default Vault nor state.
    let memory = json(&leveler(&root, &["memory", "status", "--json"]));
    assert_eq!(memory["rollout"], "record_only", "{memory}");
    assert_eq!(memory["enabled"], false, "{memory}");
    assert!(memory["global"]["files"].as_array().unwrap().is_empty());
}

#[test]
fn init_reconcile_search_graph_health_rebuild_and_forget_end_to_end() {
    let root = scratch("e2e");
    let vault = root.join("vault");
    let state = root.join("state");
    let vault_s = vault.to_string_lossy().into_owned();
    let state_s = state.to_string_lossy().into_owned();

    let init = json(&leveler(
        &root,
        &[
            "mindspace",
            "init",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--name",
            "CLI Test",
            "--kind",
            "project",
            "--json",
        ],
    ));
    assert_eq!(init["name"], "CLI Test");
    assert_eq!(init["kind"], "project");
    let space_id = init["space_id"].as_str().unwrap().to_owned();
    assert!(space_id.starts_with("sp_"));
    for dir in [
        "00-Inbox",
        "01-Projects",
        "02-Areas",
        "03-Knowledge",
        "04-Resources",
        "05-Navigation",
        "90-Templates",
    ] {
        assert!(vault.join(dir).is_dir(), "missing default directory {dir}");
    }
    assert!(vault.join("Home.md").is_file());
    // Remove the generated homepage so result counts reflect test files.
    std::fs::remove_file(vault.join("Home.md")).unwrap();

    write_file(
        &vault.join("03-Knowledge/订单结算规则.md"),
        "# 订单结算规则\n\n每个自然月按订单结算规则生成账单，例外需要人工复核。\n",
    );
    write_file(
        &vault.join("03-Knowledge/rust-async.md"),
        "# Rust 异步运行时\n\nCodeLeveler 使用 tokio 运行时，参见 [[订单结算规则]]。\n",
    );
    let reconcile = json(&leveler(
        &root,
        &[
            "mindspace",
            "reconcile",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert_eq!(reconcile["adopted"], 2, "{reconcile}");
    assert_eq!(reconcile["index_synced"], true, "{reconcile}");

    let cjk = json(&leveler(
        &root,
        &[
            "mindspace",
            "search",
            "订单结算规则",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert!(
        cjk["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["path"] == "03-Knowledge/订单结算规则.md"),
        "{cjk}"
    );

    let mixed = json(&leveler(
        &root,
        &[
            "mindspace",
            "search",
            "Rust 异步",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert_eq!(
        mixed["results"][0]["path"], "03-Knowledge/rust-async.md",
        "{mixed}"
    );

    let nodes = json(&leveler(
        &root,
        &[
            "mindspace",
            "nodes",
            "list",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert_eq!(nodes.as_array().unwrap().len(), 2, "{nodes}");
    let shown = json(&leveler(
        &root,
        &[
            "mindspace",
            "nodes",
            "show",
            "03-Knowledge/订单结算规则.md",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    let node_id = shown["node_id"].as_str().unwrap().to_owned();
    let hash = shown["content_hash"].as_str().unwrap().to_owned();
    assert!(node_id.starts_with("nd_"));
    assert!(hash.len() == 64);

    let graph = json(&leveler(
        &root,
        &[
            "mindspace",
            "graph",
            &node_id,
            "--depth",
            "2",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert_eq!(graph["nodes"].as_array().unwrap().len(), 2, "{graph}");
    assert!(
        graph["edges"]
            .as_array()
            .unwrap()
            .iter()
            .any(|edge| edge["kind"] == "wikilink")
    );

    let health = json(&leveler(
        &root,
        &[
            "mindspace",
            "health",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert_eq!(health["status"], "ok", "{health}");
    assert_eq!(health["index"]["status"], "ready", "{health}");

    // Corrupt/remove index: search must fail explicitly; rebuild restores it.
    std::fs::remove_file(state.join("index.sqlite")).unwrap();
    let failed = leveler(
        &root,
        &[
            "mindspace",
            "search",
            "订单",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    );
    assert!(!failed.status.success(), "search without index must fail");
    assert!(
        String::from_utf8_lossy(&failed.stderr).contains("index"),
        "{}",
        String::from_utf8_lossy(&failed.stderr)
    );
    let rebuilt = json(&leveler(
        &root,
        &[
            "mindspace",
            "rebuild-index",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert_eq!(rebuilt["indexed_nodes"], 2, "{rebuilt}");
    let after_rebuild = json(&leveler(
        &root,
        &[
            "mindspace",
            "search",
            "账单",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert_eq!(
        after_rebuild["results"].as_array().unwrap().len(),
        1,
        "{after_rebuild}"
    );

    // Forget by path + hash cleans the file and index.
    let forgotten = json(&leveler(
        &root,
        &[
            "mindspace",
            "forget",
            "03-Knowledge/订单结算规则.md",
            "--hash",
            &hash,
            "--reason",
            "privacy",
            "--purge-revisions",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert_eq!(forgotten["status"], "completed", "{forgotten}");
    assert!(!vault.join("03-Knowledge/订单结算规则.md").exists());
    let gone = json(&leveler(
        &root,
        &[
            "mindspace",
            "search",
            "账单",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert_eq!(gone["results"].as_array().unwrap().len(), 0, "{gone}");
    let again = json(&leveler(
        &root,
        &[
            "mindspace",
            "forget",
            &node_id,
            "--hash",
            &hash,
            "--reason",
            "privacy",
            "--purge-revisions",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert_eq!(again["already_forgotten"], true, "{again}");
}

#[test]
fn proposals_and_observations_cli_are_hash_bound_and_commit_through_authority() {
    use leveler_mindspace::exchange::hash_bytes;
    use leveler_mindspace::ids::new_id;
    use leveler_mindspace::model::{
        BaseTarget, Change, EvidenceLevel, Observation, ObservationKind, ObservationStatus,
        ProposalKind, ProposalRisk, Source, SourceKind, SourceStatus, now_utc_rfc3339,
    };
    use leveler_mindspace::proposal::{ProposalDraft, create_proposal};
    use leveler_mindspace::{MindSpaceConfig, MindSpaceService, SpaceKind, init_space};

    let root = scratch("proposal-cli");
    let vault = root.join("vault");
    let state = root.join("state");
    let vault_s = vault.to_string_lossy().into_owned();
    let state_s = state.to_string_lossy().into_owned();
    let config = MindSpaceConfig::for_paths(vault.clone(), state.clone());
    let space = init_space(&config, "Proposal CLI", SpaceKind::Project).unwrap();
    let service = MindSpaceService::open_existing(&config, Some(&space.space_id)).unwrap();
    let now = now_utc_rfc3339();
    let source_id = new_id("src").unwrap();
    service
        .state()
        .insert_source(&Source {
            schema_version: 1,
            source_id: source_id.clone(),
            space_id: space.space_id.clone(),
            kind: SourceKind::AgentSessionTurn,
            locator: serde_json::json!({"session_id": "s-cli", "job_id": "job-cli"}),
            content_hash: Some(hash_bytes(b"source bytes")),
            artifact_ref: None,
            captured_at: now.clone(),
            evidence_level: EvidenceLevel::Claimed,
            verification_note: Some("cli test".into()),
            status: SourceStatus::Active,
        })
        .unwrap();
    let observation_id = new_id("obs").unwrap();
    let statement = "The CLI creates proposals and commits through authority.";
    service
        .state()
        .insert_observation(&Observation {
            schema_version: 1,
            observation_id: observation_id.clone(),
            space_id: space.space_id.clone(),
            source_id: Some(source_id.clone()),
            kind: ObservationKind::Project,
            statement: statement.into(),
            body: None,
            topic_hint: Some("CLI".into()),
            keywords: vec!["cli".into()],
            aliases: vec![],
            status: ObservationStatus::Pending,
            content_hash: hash_bytes(statement.as_bytes()),
            created_at: now.clone(),
            consumed_by_operation: None,
            origin: serde_json::json!({"job_id": "job-cli", "ordinal": 0}),
        })
        .unwrap();
    let node_id = new_id("nd").unwrap();
    let proposal = create_proposal(
        service.state(),
        &space.space_id,
        ProposalDraft {
            kind: ProposalKind::CreateNode,
            origin: leveler_mindspace::model::ProposalOrigin {
                actor: "dream".into(),
                operation_id: Some(new_id("op").unwrap()),
                session_id: Some("s-cli".into()),
                model: Some("mock/m".into()),
            },
            risk: ProposalRisk::RequiresApproval,
            base_targets: vec![BaseTarget {
                node_id: Some(node_id.clone()),
                path: Some("topics/cli-proposal.md".into()),
                base_revision_id: None,
                base_content_hash: None,
            }],
            changes: vec![Change::WriteNode {
                node_id: Some(node_id),
                path: "topics/cli-proposal.md".into(),
                content: format!("# CLI proposal\n\n{statement}\n"),
                base_hash: None,
            }],
            evidence_observation_ids: vec![observation_id.clone()],
            source_ids: vec![source_id.clone()],
            supersedes: None,
        },
        &now,
        false,
    )
    .unwrap();

    let common = ["--vault", &vault_s, "--state", &state_s];
    let observations = json(&leveler(
        &root,
        &[
            "mindspace",
            "observations",
            "--status",
            "pending",
            "--json",
            common[0],
            common[1],
            common[2],
            common[3],
        ],
    ));
    assert_eq!(observations.as_array().unwrap().len(), 1);
    assert_eq!(observations[0]["observation_id"], observation_id);

    let listed = json(&leveler(
        &root,
        &[
            "mindspace",
            "proposals",
            "list",
            "--status",
            "pending",
            "--json",
            common[0],
            common[1],
            common[2],
            common[3],
        ],
    ));
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["proposal_id"], proposal.proposal_id);
    let listed_hash = listed[0]["content_hash"].as_str().unwrap().to_owned();

    let wrong = leveler(
        &root,
        &[
            "mindspace",
            "proposals",
            "approve",
            &proposal.proposal_id,
            "--hash",
            &"0".repeat(64),
            common[0],
            common[1],
            common[2],
            common[3],
        ],
    );
    assert!(!wrong.status.success(), "stale hash must be refused");

    let approved = json(&leveler(
        &root,
        &[
            "mindspace",
            "proposals",
            "approve",
            &proposal.proposal_id,
            "--hash",
            &listed_hash,
            "--reason",
            "reviewed",
            "--json",
            common[0],
            common[1],
            common[2],
            common[3],
        ],
    ));
    assert_eq!(approved["state"], "approved");

    let committed = json(&leveler(
        &root,
        &[
            "mindspace",
            "proposals",
            "commit",
            &proposal.proposal_id,
            "--json",
            common[0],
            common[1],
            common[2],
            common[3],
        ],
    ));
    assert_eq!(committed["outcome"], "applied", "{committed}");
    assert!(vault.join("topics/cli-proposal.md").is_file());

    let history = json(&leveler(
        &root,
        &[
            "mindspace",
            "proposals",
            "history",
            &proposal.proposal_id,
            "--json",
            common[0],
            common[1],
            common[2],
            common[3],
        ],
    ));
    let actions: Vec<_> = history
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|event| event["action"].as_str())
        .collect();
    assert!(actions.contains(&"created"), "{history}");
    assert!(actions.contains(&"approve"), "{history}");
    assert!(actions.contains(&"applied"), "{history}");
}

#[test]
fn migrate_layout_dry_run_apply_preserves_identity_and_blocks_unsafe_conflicts() {
    let root = scratch("migrate");
    let vault = root.join("vault");
    let state = root.join("state");
    // Build an existing legacy Chinese layout before explicit init.
    write_file(
        &vault.join("03-知识/legacy-note.md"),
        "# Legacy Note\n\nKept body.\n",
    );
    write_file(&vault.join("首页.md"), "# 首页\n\nuser home\n");
    let vault_s = vault.to_string_lossy().into_owned();
    let state_s = state.to_string_lossy().into_owned();
    let init = json(&leveler(
        &root,
        &[
            "mindspace",
            "init",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--name",
            "Legacy CLI",
            "--kind",
            "personal",
            "--json",
        ],
    ));
    let space_id = init["space_id"].as_str().unwrap().to_owned();
    assert!(vault.join("03-知识").is_dir());
    assert!(!vault.join("03-Knowledge").exists());
    let reconcile = json(&leveler(
        &root,
        &[
            "mindspace",
            "reconcile",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert!(reconcile["adopted"].as_u64().unwrap() >= 2, "{reconcile}");
    let before = json(&leveler(
        &root,
        &[
            "mindspace",
            "nodes",
            "show",
            "03-知识/legacy-note.md",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    let node_id = before["node_id"].as_str().unwrap().to_owned();
    let revision_id = before["current_revision_id"].as_str().unwrap().to_owned();

    // Dry-run default mutates nothing.
    let dry = json(&leveler(
        &root,
        &[
            "mindspace",
            "migrate-layout",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert_eq!(dry["applied"], false, "{dry}");
    assert_eq!(dry["plan"]["can_apply"], true, "{dry}");
    assert!(
        dry["plan"]["renames"]
            .as_array()
            .unwrap()
            .iter()
            .any(|rename| rename["from"] == "03-知识" && rename["to"] == "03-Knowledge"),
        "{dry}"
    );
    assert!(vault.join("03-知识/legacy-note.md").is_file());
    assert!(!vault.join("03-Knowledge").exists());

    // Explicit apply migrates files/state/index while preserving identity.
    let applied = json(&leveler(
        &root,
        &[
            "mindspace",
            "migrate-layout",
            "--apply",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert_eq!(applied["applied"], true, "{applied}");
    assert_eq!(applied["index_rebuilt"], true, "{applied}");
    assert!(vault.join("03-Knowledge/legacy-note.md").is_file());
    assert!(!vault.join("03-知识").exists());
    assert!(vault.join("Home.md").is_file());
    assert!(!vault.join("首页.md").exists());
    let after = json(&leveler(
        &root,
        &[
            "mindspace",
            "nodes",
            "show",
            "03-Knowledge/legacy-note.md",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert_eq!(after["node_id"], node_id, "{after}");
    assert_eq!(after["current_revision_id"], revision_id, "{after}");
    let search = json(&leveler(
        &root,
        &[
            "mindspace",
            "search",
            "Legacy",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert!(
        search["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["path"] == "03-Knowledge/legacy-note.md"),
        "{search}"
    );
    let _ = space_id;

    // Unsafe conflict path-qualified link blocks apply without modifying files.
    let root2 = scratch("migrate-conflict");
    let vault2 = root2.join("vault");
    let state2 = root2.join("state");
    write_file(
        &vault2.join("03-知识/linked.md"),
        "# Linked\n\nSee [ref](03-知识/other.md).\n",
    );
    write_file(&vault2.join("03-知识/other.md"), "# Other\n\nBody.\n");
    let vault2_s = vault2.to_string_lossy().into_owned();
    let state2_s = state2.to_string_lossy().into_owned();
    let _ = json(&leveler(
        &root2,
        &[
            "mindspace",
            "init",
            "--vault",
            &vault2_s,
            "--state",
            &state2_s,
            "--json",
        ],
    ));
    let _ = json(&leveler(
        &root2,
        &[
            "mindspace",
            "reconcile",
            "--vault",
            &vault2_s,
            "--state",
            &state2_s,
            "--json",
        ],
    ));
    let blocked = json(&leveler(
        &root2,
        &[
            "mindspace",
            "migrate-layout",
            "--vault",
            &vault2_s,
            "--state",
            &state2_s,
            "--json",
        ],
    ));
    assert_eq!(blocked["plan"]["can_apply"], false, "{blocked}");
    let apply = leveler(
        &root2,
        &[
            "mindspace",
            "migrate-layout",
            "--apply",
            "--vault",
            &vault2_s,
            "--state",
            &state2_s,
            "--json",
        ],
    );
    assert!(!apply.status.success(), "conflicting apply must fail");
    assert!(vault2.join("03-知识/linked.md").is_file());
    assert!(!vault2.join("03-Knowledge").exists());
}

#[test]
fn notes_create_edit_conflict_revisions_restore_and_auto_commit_cli_contract() {
    let root = scratch("notes-r3");
    let vault = root.join("vault");
    let state = root.join("state");
    let vault_s = vault.to_string_lossy().into_owned();
    let state_s = state.to_string_lossy().into_owned();
    let init = json(&leveler(
        &root,
        &[
            "mindspace",
            "init",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--name",
            "CLI R3",
            "--json",
        ],
    ));
    assert_eq!(init["name"], "CLI R3");

    let created = json(&leveler(
        &root,
        &[
            "mindspace",
            "notes",
            "create",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--directory",
            "03-Knowledge",
            "--filename",
            "cli-note",
            "CLI Note",
            "--content",
            "first body line",
            "--json",
        ],
    ));
    assert_eq!(created["outcome"]["status"], "applied", "{created}");
    let node_id = created["outcome"]["node_id"].as_str().unwrap().to_owned();
    let first_revision = created["outcome"]["revision_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let first_hash = created["outcome"]["content_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    let note_path = vault.join("03-Knowledge/cli-note.md");
    let first_content = std::fs::read_to_string(&note_path).unwrap();
    assert!(first_content.contains("first body line"));

    let list = json(&leveler(
        &root,
        &[
            "mindspace",
            "notes",
            "list",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert!(
        list.as_array()
            .unwrap()
            .iter()
            .any(|node| node["node_id"] == node_id)
    );

    let shown = json(&leveler(
        &root,
        &[
            "mindspace",
            "notes",
            "show",
            &node_id,
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert!(
        shown["content"]
            .as_str()
            .unwrap()
            .contains("first body line")
    );

    // Stale expected hash is a conflict: non-zero exit, no overwrite.
    let stale = leveler(
        &root,
        &[
            "mindspace",
            "notes",
            "edit",
            &node_id,
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--content",
            "stale overwrite",
            "--expected-hash",
            &"0".repeat(64),
            "--expected-revision",
            &first_revision,
            "--json",
        ],
    );
    assert_eq!(stale.status.code(), Some(2));
    assert_eq!(std::fs::read_to_string(&note_path).unwrap(), first_content);

    let edited = json(&leveler(
        &root,
        &[
            "mindspace",
            "notes",
            "edit",
            &node_id,
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--content",
            "second body line",
            "--expected-hash",
            &first_hash,
            "--expected-revision",
            &first_revision,
            "--json",
        ],
    ));
    assert_eq!(edited["outcome"]["status"], "applied", "{edited}");
    let second_revision = edited["outcome"]["revision_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let second_hash = edited["outcome"]["content_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        std::fs::read_to_string(&note_path)
            .unwrap()
            .contains("second body line")
    );

    let revisions = json(&leveler(
        &root,
        &[
            "mindspace",
            "notes",
            "revisions",
            &node_id,
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert_eq!(revisions.as_array().unwrap().len(), 2);

    let restored = json(&leveler(
        &root,
        &[
            "mindspace",
            "notes",
            "restore",
            &node_id,
            &first_revision,
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--expected-hash",
            &second_hash,
            "--expected-revision",
            &second_revision,
            "--json",
        ],
    ));
    assert_eq!(restored["outcome"]["status"], "applied", "{restored}");
    assert!(
        std::fs::read_to_string(&note_path)
            .unwrap()
            .contains("first body line")
    );

    let issues = json(&leveler(
        &root,
        &[
            "mindspace",
            "issues",
            "list",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert_eq!(issues.as_array().unwrap().len(), 0);

    let enabled = json(&leveler(
        &root,
        &[
            "mindspace",
            "auto-commit",
            "on",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert_eq!(enabled["enabled"], true, "{enabled}");
    assert_eq!(enabled["previous"], false, "{enabled}");
    let disabled = json(&leveler(
        &root,
        &[
            "mindspace",
            "auto-commit",
            "off",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert_eq!(disabled["enabled"], false, "{disabled}");
    assert_eq!(disabled["previous"], true, "{disabled}");
}

#[test]
fn default_path_init_uses_leveler_mindspace_and_survives_restart() {
    let root = scratch("default-path");
    let old_default = root.join("home/Documents/MindSpace");
    write_file(&old_default.join("old.md"), "old user content\n");
    let new_default = root.join("home/Documents/leveler-mindspace");

    let init = json(&leveler(&root, &["mindspace", "init", "--json"]));
    assert_eq!(
        std::fs::canonicalize(init["vault_path"].as_str().unwrap()).unwrap(),
        std::fs::canonicalize(&new_default).unwrap(),
        "{init}"
    );
    assert!(new_default.join("Home.md").is_file());
    for dir in [
        "00-Inbox",
        "01-Projects",
        "02-Areas",
        "03-Knowledge",
        "04-Resources",
        "05-Navigation",
        "90-Templates",
        ".mindspace",
    ] {
        assert!(new_default.join(dir).is_dir(), "missing {dir}");
    }
    assert_eq!(
        std::fs::read_to_string(old_default.join("old.md")).unwrap(),
        "old user content\n",
        "default init must not migrate, rename, or rewrite the old default directory"
    );

    // A fresh process resolves the same default Vault and registered Space.
    let status = json(&leveler(&root, &["mindspace", "status", "--json"]));
    assert_eq!(status["initialized"], true, "{status}");
    assert_eq!(
        std::fs::canonicalize(status["vault_path"].as_str().unwrap()).unwrap(),
        std::fs::canonicalize(&new_default).unwrap(),
        "{status}"
    );
    let health = json(&leveler(&root, &["mindspace", "health", "--json"]));
    assert_eq!(
        std::fs::canonicalize(health["vault_path"].as_str().unwrap()).unwrap(),
        std::fs::canonicalize(&new_default).unwrap(),
        "{health}"
    );

    let created = json(&leveler(
        &root,
        &[
            "mindspace",
            "notes",
            "create",
            "默认路径笔记",
            "--content",
            "# 默认路径笔记\n\n默认目录测试。\n",
            "--json",
        ],
    ));
    assert_eq!(created["outcome"]["status"], "applied", "{created}");
    assert!(
        new_default
            .join(created["outcome"]["path"].as_str().unwrap())
            .is_file()
    );
    let notes = json(&leveler(&root, &["mindspace", "notes", "list", "--json"]));
    assert!(
        notes
            .as_array()
            .unwrap()
            .iter()
            .any(|note| note["title"] == "默认路径笔记"),
        "{notes}"
    );
    assert_eq!(
        std::fs::read_to_string(old_default.join("old.md")).unwrap(),
        "old user content\n"
    );
}

#[test]
fn explicit_paths_override_defaults_and_old_default_is_never_auto_selected() {
    let root = scratch("explicit-paths");
    let old_default = root.join("home/Documents/MindSpace");
    write_file(&old_default.join("keep.md"), "keep me\n");
    let new_default = root.join("home/Documents/leveler-mindspace");
    let custom_vault = root.join("custom/vault");
    let custom_state = root.join("custom/state");

    let init = json(&leveler(
        &root,
        &[
            "mindspace",
            "init",
            "--vault",
            custom_vault.to_str().unwrap(),
            "--state",
            custom_state.to_str().unwrap(),
            "--json",
        ],
    ));
    assert_eq!(
        std::fs::canonicalize(init["vault_path"].as_str().unwrap()).unwrap(),
        std::fs::canonicalize(&custom_vault).unwrap(),
        "{init}"
    );
    assert!(
        !new_default.exists(),
        "explicit paths must not create the default"
    );
    assert!(custom_vault.join("Home.md").is_file());
    assert!(!old_default.join("Home.md").exists());
    assert_eq!(
        std::fs::read_to_string(old_default.join("keep.md")).unwrap(),
        "keep me\n"
    );

    let status = json(&leveler(
        &root,
        &[
            "mindspace",
            "status",
            "--vault",
            custom_vault.to_str().unwrap(),
            "--state",
            custom_state.to_str().unwrap(),
            "--json",
        ],
    ));
    assert_eq!(status["initialized"], true, "{status}");
    assert_eq!(
        std::fs::canonicalize(status["vault_path"].as_str().unwrap()).unwrap(),
        std::fs::canonicalize(&custom_vault).unwrap(),
        "{status}"
    );

    // Explicitly naming the old default path remains honored.
    let root = scratch("explicit-old");
    let old_default = root.join("home/Documents/MindSpace");
    let state = root.join("old-explicit-state");
    let init = json(&leveler(
        &root,
        &[
            "mindspace",
            "init",
            "--vault",
            old_default.to_str().unwrap(),
            "--state",
            state.to_str().unwrap(),
            "--json",
        ],
    ));
    assert_eq!(
        std::fs::canonicalize(init["vault_path"].as_str().unwrap()).unwrap(),
        std::fs::canonicalize(&old_default).unwrap(),
        "{init}"
    );
    assert!(old_default.join("Home.md").is_file());
    assert!(
        !root.join("home/Documents/leveler-mindspace").exists(),
        "explicit old path must not also create the new default"
    );
}

#[test]
fn cli_status_uses_global_mindspace_config_and_explicit_paths_still_override() {
    let root = scratch("global-config-status");
    let vault = root.join("custom-vault-space");
    let state = root.join("custom-state-space");
    let vault_s = vault.to_string_lossy().into_owned();
    let state_s = state.to_string_lossy().into_owned();
    let init = json(&leveler(
        &root,
        &[
            "mindspace",
            "init",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--name",
            "Desktop Created",
            "--json",
        ],
    ));
    let space_id = init["space_id"].as_str().unwrap();
    let config_path = root.join("home/leveler/config.toml");
    let mut config = std::fs::read_to_string(&config_path).unwrap();
    config.push_str(&format!(
        "\n[mindspace]\nenabled = false\nvault_path = \"{vault_s}\"\nstate_path = \"{state_s}\"\nspace_id = \"{space_id}\"\n"
    ));
    std::fs::write(&config_path, &config).unwrap();

    // No path flags: the CLI reads the same global [mindspace] the Desktop
    // runtime uses and reports the existing initialized-but-disabled Space.
    let status = json(&leveler(&root, &["mindspace", "status", "--json"]));
    assert_eq!(status["initialized"], true, "{status}");
    assert_eq!(status["enabled"], false, "{status}");
    assert_eq!(status["vault_path"], vault_s, "{status}");
    assert_eq!(status["state_path"], state_s, "{status}");
    assert_eq!(status["spaces"][0]["space_id"], space_id, "{status}");
    assert_eq!(status["spaces"][0]["name"], "Desktop Created", "{status}");

    // Explicit flags still take priority over the stored configuration.
    let other_vault = root.join("explicit-vault");
    let other_state = root.join("explicit-state");
    let explicit = json(&leveler(
        &root,
        &[
            "mindspace",
            "status",
            "--vault",
            other_vault.to_str().unwrap(),
            "--state",
            other_state.to_str().unwrap(),
            "--json",
        ],
    ));
    assert_eq!(explicit["initialized"], false, "{explicit}");
    assert_eq!(
        explicit["vault_path"].as_str().unwrap(),
        other_vault.to_string_lossy(),
        "{explicit}"
    );
    assert_eq!(
        explicit["state_path"].as_str().unwrap(),
        other_state.to_string_lossy(),
        "{explicit}"
    );
}

#[test]
fn recover_rebuilds_missing_state_from_markdown_only() {
    let root = scratch("recover");
    let vault = root.join("vault");
    let state = root.join("state");
    let vault_s = vault.to_str().unwrap();
    let state_s = state.to_str().unwrap();
    let init = json(&leveler(
        &root,
        &[
            "mindspace",
            "init",
            "--vault",
            vault_s,
            "--state",
            state_s,
            "--json",
        ],
    ));
    let space_id = init["space_id"].as_str().unwrap().to_owned();
    // A memory note written by another product (or an earlier environment)
    // whose state database is gone; only Markdown remains.
    write_file(
        &vault.join("06-Memory/Preferences/语言偏好.md"),
        &format!(
            "---\nmkp_version: 1\nmkp_space: {space_id}\nmkp_node: nd_00000000000000000000000001\n\
mkp_type: memory\nmkp_title: 语言偏好\nmkp_status: active\nmkp_trust: user_authored\n\
mkp_created: 2026-12-30T00:00:00Z\nmkp_updated: 2026-12-30T00:00:00Z\n---\n\
# 语言偏好\n\n用户偏好默认使用 firebird 语言。\n"
        ),
    );
    std::fs::remove_dir_all(&state).unwrap();

    let report = json(&leveler(
        &root,
        &[
            "mindspace",
            "recover",
            "--vault",
            vault_s,
            "--state",
            state_s,
            "--json",
        ],
    ));
    assert_eq!(report["space_id"], space_id, "{report}");
    assert_eq!(report["reused_space_id"], true, "{report}");
    assert_eq!(report["governance_state_restored"], false, "{report}");
    assert_eq!(
        report["reconcile"]["adopted_existing_identity"], 1,
        "{report}"
    );

    let search = json(&leveler(
        &root,
        &[
            "mindspace",
            "search",
            "firebird",
            "--vault",
            vault_s,
            "--state",
            state_s,
            "--json",
        ],
    ));
    assert!(
        search["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["path"] == "06-Memory/Preferences/语言偏好.md"),
        "{search}"
    );
    // Existing state is never overwritten by another recovery attempt.
    let again = leveler(
        &root,
        &[
            "mindspace",
            "recover",
            "--vault",
            vault_s,
            "--state",
            state_s,
        ],
    );
    assert!(
        !again.status.success(),
        "recover must refuse an existing state"
    );
}
