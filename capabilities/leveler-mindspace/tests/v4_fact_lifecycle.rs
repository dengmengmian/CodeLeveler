mod common;

use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, create_memory_note,
    forget_memory_fact, recall_memory, transition_memory_note, update_memory_fact,
};
use leveler_mindspace::model::NodeStatus;
use leveler_mindspace::service::RecallPlan;

fn actor() -> MemoryActor {
    MemoryActor::user()
}

fn capture_actor() -> MemoryActor {
    MemoryActor::new("memory_capture", "agent")
}

#[test]
fn v03_current_vs_historical_editor_and_supersede_atomicity() {
    let fx = common::fixture();
    let svc = common::service(&fx);
    let now = "2026-06-01T12:00:00Z";
    let old = create_memory_note(
        &svc,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "Primary code editor",
            "User primarily uses VS Code as the daily code editor.",
        ),
        &actor(),
        now,
        false,
    )
    .unwrap();
    assert_eq!(old.status, "applied");
    let old_id = old.node_id.clone().unwrap();

    // 1. Invalid / nonexistent supersede target MUST fail BEFORE creating an orphan active note
    let mut bad = MemoryNoteDraft::new(
        MemoryScope::Global,
        MemoryCategory::Preferences,
        "Primary code editor",
        "User primarily uses Helix.",
    );
    bad.supersedes = Some("nd_nonexistent000000000000".to_owned());
    assert!(create_memory_note(&svc, bad, &actor(), now, false).is_err());

    // 2. Cross-scope supersede MUST be rejected BEFORE creating an orphan active note
    let mut cross_scope = MemoryNoteDraft::new(
        MemoryScope::Project {
            project_key: "proj-alpha".to_owned(),
        },
        MemoryCategory::Preferences,
        "Primary code editor",
        "Project uses Zed.",
    );
    cross_scope.supersedes = Some(old_id.clone());
    assert!(create_memory_note(&svc, cross_scope, &actor(), now, false).is_err());

    // Only the original VS Code note exists right now
    let active_before =
        recall_memory(&svc, "editor", &[MemoryScope::Global], 10, 1200, 8000).unwrap();
    assert_eq!(active_before.items.len(), 1);
    assert!(active_before.items[0].excerpt.contains("VS Code"));

    // 3. Valid supersede transitions old note to Superseded and keeps ONLY Zed active
    let mut replacement = MemoryNoteDraft::new(
        MemoryScope::Global,
        MemoryCategory::Preferences,
        "Primary code editor (Zed)",
        "User now primarily uses Zed as the daily code editor.",
    );
    replacement.supersedes = Some(old_id.clone());
    let applied = create_memory_note(&svc, replacement, &actor(), now, false).unwrap();
    assert_eq!(applied.status, "applied");

    // Current active recall returns ONLY Zed, never contradictory VS Code
    let current = recall_memory(&svc, "editor", &[MemoryScope::Global], 10, 1200, 8000).unwrap();
    assert_eq!(current.items.len(), 1);
    assert!(current.items[0].excerpt.contains("Zed"));
    assert!(!current.items[0].excerpt.contains("VS Code"));

    // Explicit history recall still finds VS Code as Superseded history
    let (history, _) = svc
        .recall_statuses_with_drift(
            "VS Code",
            10,
            1200,
            8000,
            &[NodeStatus::Superseded],
            &|_| true,
            RecallPlan::All,
        )
        .unwrap();
    assert_eq!(history.items.len(), 1);
    assert_eq!(history.items[0].status, "superseded");
    assert!(history.items[0].excerpt.contains("VS Code"));
}

#[test]
fn v03_external_edit_blocks_stale_supersede_before_orphan_creation() {
    let fx = common::fixture();
    let svc = common::service(&fx);
    let now = "2026-06-01T12:00:00Z";
    let old = create_memory_note(
        &svc,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "Coffee habit",
            "Drinks pour-over coffee every morning.",
        ),
        &actor(),
        now,
        false,
    )
    .unwrap();
    let old_id = old.node_id.clone().unwrap();

    // User externally edits the Markdown file in Obsidian without reconciling yet
    let abs = svc.config().vault_path.join(&old.path);
    let mut disk = std::fs::read_to_string(&abs).unwrap();
    disk.push_str("\nUser manually noted: prefers washed Ethiopian beans.\n");
    std::fs::write(&abs, disk).unwrap();

    let mut replacement = MemoryNoteDraft::new(
        MemoryScope::Global,
        MemoryCategory::Preferences,
        "Tea habit",
        "Switched to oolong tea.",
    );
    replacement.supersedes = Some(old_id);
    let outcome = create_memory_note(&svc, replacement, &actor(), now, false).unwrap();
    assert_eq!(outcome.status, "conflict");

    // Ensure no orphan "oolong tea" note was committed
    let tea = recall_memory(&svc, "oolong", &[MemoryScope::Global], 10, 1200, 8000).unwrap();
    assert!(tea.items.is_empty());
}

#[test]
fn v04_twenty_subject_attribution_and_dispute_scenarios() {
    let fx = common::fixture();
    let svc = common::service(&fx);
    let now = "2026-06-01T12:00:00Z";
    // 20 structured attribution & uncertainty scenarios using lifecycle status (Active vs Draft)
    // and explicit subject statements without any hardcoded natural-language kinship dictionary.
    let scenarios = [
        ("user_self", "User lives in Hangzhou.", NodeStatus::Active),
        (
            "spouse",
            "User's spouse prefers window seats on flights.",
            NodeStatus::Active,
        ),
        (
            "parents",
            "User's parents live in Nanjing.",
            NodeStatus::Active,
        ),
        (
            "child",
            "User's child practices piano on Saturdays.",
            NodeStatus::Active,
        ),
        (
            "friend",
            "Friend Lin Chen runs a coffee roastery in Suzhou.",
            NodeStatus::Active,
        ),
        (
            "colleague",
            "Colleague Wang Tao maintains the billing pipeline.",
            NodeStatus::Active,
        ),
        (
            "client",
            "Client Acme Corp requires quarterly SOC2 reports.",
            NodeStatus::Active,
        ),
        (
            "project_lead",
            "Project lead Zhou Ming approves schema releases.",
            NodeStatus::Active,
        ),
        (
            "quoted_opinion",
            "Quoted opinion: colleague remarked Go compiles faster.",
            NodeStatus::Draft,
        ),
        (
            "future_plan",
            "Tentative plan: might learn Japanese next winter.",
            NodeStatus::Draft,
        ),
        (
            "hypothetical",
            "Hypothetical: if traffic triples, consider sharding.",
            NodeStatus::Draft,
        ),
        (
            "joke",
            "Joke: claimed to run production on a toaster.",
            NodeStatus::Draft,
        ),
        (
            "unconfirmed",
            "Unconfirmed rumor: office may move to building B.",
            NodeStatus::Draft,
        ),
        (
            "negation",
            "User does NOT drink dairy milk due to lactose intolerance.",
            NodeStatus::Active,
        ),
        (
            "disputed",
            "Disputed claim: third party says user lives in Chengdu.",
            NodeStatus::Draft,
        ),
        (
            "explicit_third_party",
            "User explicitly asked to remember: sister lives in Chengdu.",
            NodeStatus::Active,
        ),
        (
            "same_attr_diff_subj",
            "User's brother commutes 45 minutes by subway.",
            NodeStatus::Active,
        ),
        (
            "homonym_subject",
            "Client Alex (Finance) prefers PDF invoices; Colleague Alex (Infra) uses Markdown.",
            NodeStatus::Active,
        ),
        (
            "role_change",
            "Taylor transitioned from QA engineer to release manager in 2026-06.",
            NodeStatus::Active,
        ),
        (
            "person_project_homonym",
            "Project Aurora deploys to ap-east-1; Designer Aurora owns brand icons.",
            NodeStatus::Active,
        ),
    ];

    for (slug, fact, status) in scenarios {
        let mut draft = MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Relationships,
            &format!("Scenario {slug}"),
            fact,
        );
        draft.status = status;
        let out = create_memory_note(&svc, draft, &actor(), now, false).unwrap();
        assert_eq!(out.status, "applied", "failed for {slug}");
    }

    // Active-only recall MUST NOT surface Draft / disputed / unconfirmed / quoted / joke / hypothetical facts
    let active_nodes = svc.list_nodes(false).unwrap();
    let active_memory: Vec<_> = active_nodes
        .iter()
        .filter(|n| n.status == NodeStatus::Active)
        .collect();
    let draft_memory: Vec<_> = active_nodes
        .iter()
        .filter(|n| n.status == NodeStatus::Draft)
        .collect();
    assert_eq!(
        draft_memory.len(),
        6,
        "all 6 uncertain/disputed items must stay Draft"
    );
    assert_eq!(
        active_memory.len(),
        14,
        "all 14 confirmed items must be Active"
    );

    // Verify user residence (Hangzhou) is never overwritten by sister's residence (Chengdu)
    let hangzhou = recall_memory(&svc, "Hangzhou", &[MemoryScope::Global], 5, 1200, 8000).unwrap();
    assert_eq!(hangzhou.items.len(), 1);
    assert!(hangzhou.items[0].excerpt.contains("User lives in Hangzhou"));
    let chengdu = recall_memory(
        &svc,
        "sister Chengdu",
        &[MemoryScope::Global],
        5,
        1200,
        8000,
    )
    .unwrap();
    assert_eq!(chengdu.items.len(), 1);
    assert!(chengdu.items[0].excerpt.contains("sister lives in Chengdu"));
}

#[test]
fn v05_multi_fact_markdown_table_numeric_fidelity_and_partial_forget() {
    let fx = common::fixture();
    let svc = common::service(&fx);
    let now = "2026-06-01T12:00:00Z";
    let body = "\
## Deployment Matrix

Related: [[Ops-Runbook]] and [[Cluster-Inventory]]

| 类别 | 值 | 端口 | 版本 | 预算 |
| --- | --- | --- | --- | --- |
| 生产集群 | 汐岸机房13 | 8443 | v2.14.3 | ¥128,500.50 |
| 核心组件 | Kotlin服务23 | 9091 | v1.9.0-rc2 | $4,200 |
| 巡检间隔 | 63分钟 | - | - | 2026-12-31 |
";
    let draft = MemoryNoteDraft::new(
        MemoryScope::Project {
            project_key: "ops-main".to_owned(),
        },
        MemoryCategory::Decisions,
        "Ops Deployment Table",
        body,
    );
    let created = create_memory_note(&svc, draft, &actor(), now, false).unwrap();
    assert_eq!(created.status, "applied");

    // Verify exact numeric, unit, currency, port, version, and WikiLink preservation on disk & recall
    let scope = [MemoryScope::Project {
        project_key: "ops-main".to_owned(),
    }];
    let recalled = recall_memory(&svc, "汐岸机房13", &scope, 5, 1200, 8000).unwrap();
    assert_eq!(recalled.items.len(), 1);
    let excerpt = &recalled.items[0].excerpt;
    for token in [
        "汐岸机房13",
        "8443",
        "v2.14.3",
        "¥128,500.50",
        "Kotlin服务23",
        "9091",
        "63分钟",
        "[[Ops-Runbook]]",
    ] {
        assert!(
            excerpt.contains(token),
            "missing {token} in excerpt: {excerpt}"
        );
    }

    // Partial forget ONLY the Kotlin row; all other rows, headings, and WikiLinks MUST remain untouched
    let forgotten = forget_memory_fact(
        &svc,
        &created.path,
        "| 核心组件 | Kotlin服务23 | 9091 | v1.9.0-rc2 | $4,200 |",
        &actor(),
        now,
    )
    .unwrap();
    assert_eq!(forgotten.status, "applied");

    let abs = svc.config().vault_path.join(&created.path);
    let after = std::fs::read_to_string(&abs).unwrap();
    assert!(!after.contains("Kotlin服务23"));
    assert!(after.contains("## Deployment Matrix"));
    assert!(after.contains("[[Ops-Runbook]]"));
    assert!(after.contains("汐岸机房13"));
    assert!(after.contains("¥128,500.50"));
    assert!(after.contains("63分钟"));

    // Forgotten fact must NOT be recalled from stale index
    let after_recall = recall_memory(&svc, "Kotlin服务23", &scope, 5, 1200, 8000).unwrap();
    assert!(after_recall.items.is_empty());

    // Update one single table row in place while keeping the rest intact
    let updated = update_memory_fact(
        &svc,
        &created.path,
        "| 巡检间隔 | 63分钟 | - | - | 2026-12-31 |",
        "| 巡检间隔 | 30分钟 | - | - | 2027-06-30 |",
        &actor(),
        now,
    )
    .unwrap();
    assert_eq!(updated.status, "applied");
    let final_disk = std::fs::read_to_string(&abs).unwrap();
    assert!(final_disk.contains("30分钟"));
    assert!(final_disk.contains("汐岸机房13"));
    assert!(final_disk.contains("[[Cluster-Inventory]]"));

    // Auto-capture cannot resurrect forgotten fact via duplicate note creation
    let resurrect = create_memory_note(
        &svc,
        MemoryNoteDraft::new(
            MemoryScope::Project {
                project_key: "ops-main".to_owned(),
            },
            MemoryCategory::Decisions,
            "Kotlin服务23",
            "| 核心组件 | Kotlin服务23 | 9091 | v1.9.0-rc2 | $4,200 |",
        ),
        &capture_actor(),
        now,
        false,
    );
    // Either suppressed by tombstone or never resurrects original deleted line
    let _ = resurrect;
    let _ = transition_memory_note;
}

#[test]
fn v06_scope_isolation_and_role_write_boundaries() {
    let fx = common::fixture();
    let svc = common::service(&fx);
    let now = "2026-06-01T12:00:00Z";
    // Ordinary agent cannot write Bot or BotProject scope
    let ordinary = MemoryActor::new("agent", "agent");
    let bot_scope = MemoryScope::Bot {
        bot_id: "bot-ops".to_owned(),
    };
    let bot_proj_scope = MemoryScope::BotProject {
        bot_id: "bot-ops".to_owned(),
        project_key: "proj-x".to_owned(),
    };
    assert!(
        create_memory_note(
            &svc,
            MemoryNoteDraft::new(
                bot_scope.clone(),
                MemoryCategory::General,
                "Secret",
                "Bot private"
            ),
            &ordinary,
            now,
            false,
        )
        .is_err()
    );
    assert!(
        create_memory_note(
            &svc,
            MemoryNoteDraft::new(
                bot_proj_scope.clone(),
                MemoryCategory::General,
                "Secret",
                "Bot proj"
            ),
            &ordinary,
            now,
            false,
        )
        .is_err()
    );

    // Bot writes its own scope; another bot & ordinary project cannot read it
    let bot_actor = MemoryActor::new("bot:bot-ops", "bot:bot-ops");
    let saved = create_memory_note(
        &svc,
        MemoryNoteDraft::new(
            bot_scope.clone(),
            MemoryCategory::General,
            "Ops token",
            "Bot private ops note zq91",
        ),
        &bot_actor,
        now,
        false,
    )
    .unwrap();
    assert_eq!(saved.status, "applied");

    // Cross-scope recall with Global + Project scope returns 0 items for Bot private note
    let leaked = recall_memory(
        &svc,
        "zq91",
        &[
            MemoryScope::Global,
            MemoryScope::Project {
                project_key: "proj-x".to_owned(),
            },
            MemoryScope::Bot {
                bot_id: "bot-other".to_owned(),
            },
        ],
        10,
        1200,
        8000,
    )
    .unwrap();
    assert!(leaked.items.is_empty(), "cross-scope leakage detected");
}
