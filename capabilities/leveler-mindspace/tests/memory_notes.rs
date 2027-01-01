//! MSM-R1/R2/R4: unified memory notes under `06-Memory/`.
//!
//! These tests pin the Markdown-first contract at the capability boundary:
//! memory facts live as Vault Markdown with MKP frontmatter, scope and
//! category are derived from the path, lifecycle states filter recall,
//! external edits reconcile, and forgetting survives rebuild/resupply gates.

use std::fs;
use std::path::PathBuf;

use leveler_mindspace::forget::{ForgetReason, ForgetTarget};
use leveler_mindspace::markdown::parse_document;
use leveler_mindspace::memory::{
    MemoryActor, MemoryCategory, MemoryNoteDraft, MemoryScope, actor_may_write_scope,
    classify_memory_path, create_memory_note, is_memory_tree, list_memory_nodes, memory_note_path,
    memory_scope_prefix, recall_memory, transition_memory_note,
};
use leveler_mindspace::model::NodeStatus;
use leveler_mindspace::{
    MindSpaceConfig, MindSpaceError, MindSpaceService, SpaceKind, init_space,
    secret::ensure_no_secret,
};

struct Fixture {
    _root: tempfile::TempDir,
    config: MindSpaceConfig,
    space_id: String,
    service: MindSpaceService,
    now: String,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let config =
            MindSpaceConfig::for_paths(root.path().join("vault"), root.path().join("state"));
        let space = init_space(&config, "MSM fixture", SpaceKind::Personal).unwrap();
        let service = MindSpaceService::open_existing(&config, Some(&space.space_id)).unwrap();
        Self {
            _root: root,
            config,
            space_id: space.space_id,
            service,
            now: "2026-12-30T00:00:00Z".to_owned(),
        }
    }

    fn vault_path(&self, relative: &str) -> PathBuf {
        self.config.vault_path.join(relative)
    }

    fn read(&self, relative: &str) -> String {
        fs::read_to_string(self.vault_path(relative)).unwrap()
    }
}

fn project(key: &str) -> MemoryScope {
    MemoryScope::Project {
        project_key: key.to_owned(),
    }
}

fn bot(id: &str) -> MemoryScope {
    MemoryScope::Bot {
        bot_id: id.to_owned(),
    }
}

fn bot_project(id: &str, key: &str) -> MemoryScope {
    MemoryScope::BotProject {
        bot_id: id.to_owned(),
        project_key: key.to_owned(),
    }
}

fn create(
    fixture: &Fixture,
    draft: MemoryNoteDraft,
    actor: &MemoryActor,
    allow_resupply: bool,
) -> leveler_mindspace::memory::MemoryNoteOutcome {
    create_memory_note(&fixture.service, draft, actor, &fixture.now, allow_resupply).unwrap()
}

#[test]
fn create_memory_note_writes_vault_markdown_with_mkp_frontmatter() {
    let fixture = Fixture::new();
    let outcome = create(
        &fixture,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "默认使用 Rust",
            "用户偏好以后默认使用 Rust 编写服务。",
        ),
        &MemoryActor::user(),
        false,
    );
    assert_eq!(outcome.status, "applied", "{outcome:?}");
    assert!(
        outcome.path.starts_with("06-Memory/Preferences/"),
        "{}",
        outcome.path
    );
    assert!(outcome.path.ends_with(".md"));
    let text = fixture.read(&outcome.path);
    let document = parse_document(&text).unwrap();
    let mkp = document.parse_mkp().unwrap();
    assert_eq!(mkp.node_type, "memory");
    assert_eq!(mkp.status, NodeStatus::Active);
    assert_eq!(mkp.trust, leveler_mindspace::model::NodeTrust::UserAuthored);
    assert_eq!(mkp.node_id.as_deref(), outcome.node_id.as_deref());
    assert_eq!(mkp.space_id.as_deref(), Some(fixture.space_id.as_str()));
    assert!(document.body.contains("默认使用 Rust 编写服务"));
    assert!(text.contains("# 默认使用 Rust"));

    fixture.service.rebuild_index().unwrap();
    let hits = recall_memory(
        &fixture.service,
        "Rust",
        &[MemoryScope::Global],
        5,
        512,
        4096,
    )
    .unwrap();
    assert_eq!(hits.items.len(), 1, "{hits:?}");
    assert_eq!(hits.items[0].node_id, outcome.node_id.clone().unwrap());
    assert_eq!(hits.items[0].path, outcome.path);
}

#[test]
fn scopes_are_encoded_by_path_and_isolated_in_recall_and_listing() {
    let fixture = Fixture::new();
    let global = create(
        &fixture,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "Global quasar preference",
            "The global preference mentions quasar.",
        ),
        &MemoryActor::user(),
        false,
    );
    let project_a = create(
        &fixture,
        MemoryNoteDraft::new(
            project("repo-a-12345678"),
            MemoryCategory::Decisions,
            "Project alpha decision",
            "Project alpha decision mentions nebula.",
        ),
        &MemoryActor::user(),
        false,
    );
    let project_b = create(
        &fixture,
        MemoryNoteDraft::new(
            project("repo-b-87654321"),
            MemoryCategory::Decisions,
            "Project beta decision",
            "Project beta decision mentions zenit.",
        ),
        &MemoryActor::user(),
        false,
    );
    let bot_note = create(
        &fixture,
        MemoryNoteDraft::new(
            bot("bot_x"),
            MemoryCategory::Preferences,
            "Bot secret preference",
            "Bot private preference mentions aurora.",
        ),
        &MemoryActor::new("bot:bot_x", "usr_local"),
        false,
    );
    let bot_project_note = create(
        &fixture,
        MemoryNoteDraft::new(
            bot_project("bot_x", "repo-a-12345678"),
            MemoryCategory::Experiences,
            "Bot project experience",
            "Bot project experience mentions meridian.",
        ),
        &MemoryActor::new("bot:bot_x", "usr_local"),
        false,
    );

    for (outcome, scope, category) in [
        (&global, MemoryScope::Global, MemoryCategory::Preferences),
        (
            &project_a,
            project("repo-a-12345678"),
            MemoryCategory::Decisions,
        ),
        (
            &project_b,
            project("repo-b-87654321"),
            MemoryCategory::Decisions,
        ),
        (&bot_note, bot("bot_x"), MemoryCategory::Preferences),
        (
            &bot_project_note,
            bot_project("bot_x", "repo-a-12345678"),
            MemoryCategory::Experiences,
        ),
    ] {
        let info =
            classify_memory_path(&outcome.path).unwrap_or_else(|| panic!("{}", outcome.path));
        assert_eq!(info.scope, scope, "{}", outcome.path);
        assert_eq!(info.category, category, "{}", outcome.path);
    }
    assert!(is_memory_tree(&global.path));
    assert!(!is_memory_tree("03-Knowledge/other.md"));

    fixture.service.rebuild_index().unwrap();

    let hits = recall_memory(
        &fixture.service,
        "nebula",
        &[project("repo-a-12345678"), MemoryScope::Global],
        5,
        512,
        4096,
    )
    .unwrap();
    assert_eq!(hits.items.len(), 1);
    assert_eq!(hits.items[0].node_id, project_a.node_id.clone().unwrap());

    let hits = recall_memory(
        &fixture.service,
        "nebula",
        &[project("repo-b-87654321")],
        5,
        512,
        4096,
    )
    .unwrap();
    assert!(hits.items.is_empty(), "{hits:?}");

    let hits = recall_memory(
        &fixture.service,
        "aurora",
        &[MemoryScope::Global, project("repo-a-12345678")],
        5,
        512,
        4096,
    )
    .unwrap();
    assert!(hits.items.is_empty(), "bot notes stay private: {hits:?}");
    let hits = recall_memory(&fixture.service, "aurora", &[bot("bot_x")], 5, 512, 4096).unwrap();
    assert_eq!(hits.items.len(), 1);

    let listed =
        list_memory_nodes(&fixture.service, &[project("repo-a-12345678")], None, None).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].node.node_id, project_a.node_id.clone().unwrap());
    let all = list_memory_nodes(&fixture.service, &[], None, None).unwrap();
    assert_eq!(all.len(), 5);
    let profiles = list_memory_nodes(
        &fixture.service,
        &[],
        None,
        Some(MemoryCategory::Preferences),
    )
    .unwrap();
    assert_eq!(profiles.len(), 2);
}

#[test]
fn lifecycle_states_control_recall_and_frontmatter() {
    let fixture = Fixture::new();
    let mut candidate = MemoryNoteDraft::new(
        MemoryScope::Global,
        MemoryCategory::Profile,
        "Candidate city",
        "The candidate profile mentions lusaka.",
    );
    candidate.status = NodeStatus::Draft;
    candidate.trust = leveler_mindspace::model::NodeTrust::Claimed;
    let outcome = create(&fixture, candidate, &MemoryActor::user(), false);
    fixture.service.rebuild_index().unwrap();

    let hits = recall_memory(
        &fixture.service,
        "lusaka",
        &[MemoryScope::Global],
        5,
        512,
        4096,
    )
    .unwrap();
    assert!(hits.items.is_empty(), "candidates are not active memory");

    let node_id = outcome.node_id.clone().unwrap();
    let revision = outcome.revision_id.clone().unwrap();
    let confirmed = transition_memory_note(
        &fixture.service,
        &node_id,
        Some(&revision),
        NodeStatus::Active,
        &MemoryActor::user(),
        &fixture.now,
    )
    .unwrap();
    assert_eq!(confirmed.status, "applied");
    let text = fixture.read(&outcome.path);
    assert!(text.contains("mkp_status: active"), "{text}");
    let hits = recall_memory(
        &fixture.service,
        "lusaka",
        &[MemoryScope::Global],
        5,
        512,
        4096,
    )
    .unwrap();
    assert_eq!(hits.items.len(), 1);

    let latest = confirmed.revision_id.clone().unwrap();
    let superseded = transition_memory_note(
        &fixture.service,
        &node_id,
        Some(&latest),
        NodeStatus::Superseded,
        &MemoryActor::user(),
        "2026-12-31T00:00:00Z",
    )
    .unwrap();
    assert_eq!(superseded.status, "applied");
    assert!(
        fixture
            .read(&outcome.path)
            .contains("mkp_status: superseded")
    );
    let hits = recall_memory(
        &fixture.service,
        "lusaka",
        &[MemoryScope::Global],
        5,
        512,
        4096,
    )
    .unwrap();
    assert!(hits.items.is_empty());

    for state in [
        NodeStatus::Expired,
        NodeStatus::Archived,
        NodeStatus::Rejected,
    ] {
        let revision = transition_memory_note(
            &fixture.service,
            &node_id,
            None,
            state,
            &MemoryActor::user(),
            &fixture.now,
        );
        // Only transitions from a live state are meaningful; capture the
        // resulting persisted state, never a silent error.
        assert!(revision.is_ok(), "{state:?}: {revision:?}");
        assert!(
            fixture
                .read(&outcome.path)
                .contains(&format!("mkp_status: {}", state.as_str()))
        );
    }

    let forbidden = transition_memory_note(
        &fixture.service,
        &node_id,
        None,
        NodeStatus::Deleted,
        &MemoryActor::user(),
        &fixture.now,
    );
    assert!(forbidden.is_err(), "deletion must use forget authority");
}

#[test]
fn supersede_keeps_old_note_as_history_without_recall() {
    let fixture = Fixture::new();
    let old = create(
        &fixture,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "Primary language Python",
            "The user mainly uses Python.",
        ),
        &MemoryActor::user(),
        false,
    );
    let mut replacement = MemoryNoteDraft::new(
        MemoryScope::Global,
        MemoryCategory::Preferences,
        "Primary language Rust",
        "The user now mainly uses Rust instead of Python.",
    );
    replacement.supersedes = old.node_id.clone();
    let new = create(&fixture, replacement, &MemoryActor::user(), false);
    assert_eq!(new.status, "applied");
    assert_eq!(
        fixture
            .read(&old.path)
            .matches("mkp_status: superseded")
            .count(),
        1,
        "{}",
        fixture.read(&old.path)
    );
    assert!(fixture.read(&new.path).contains("mkp_status: active"));

    fixture.service.rebuild_index().unwrap();
    let hits = recall_memory(
        &fixture.service,
        "Python",
        &[MemoryScope::Global],
        5,
        512,
        4096,
    )
    .unwrap();
    assert!(
        hits.items
            .iter()
            .all(|item| item.node_id != old.node_id.clone().unwrap()),
        "superseded fact must not be recalled as current: {hits:?}"
    );
    let hits = recall_memory(
        &fixture.service,
        "Rust",
        &[MemoryScope::Global],
        5,
        512,
        4096,
    )
    .unwrap();
    assert_eq!(hits.items.len(), 1);
    assert_eq!(hits.items[0].node_id, new.node_id.clone().unwrap());
}

#[test]
fn valid_until_and_valid_from_filter_recall() {
    let fixture = Fixture::new();
    let mut expired = MemoryNoteDraft::new(
        MemoryScope::Global,
        MemoryCategory::Preferences,
        "Old office",
        "The user works from the old office, keyword orchidea.",
    );
    expired.valid_until = Some("2020-01-01T00:00:00Z".to_owned());
    let mut future = MemoryNoteDraft::new(
        MemoryScope::Global,
        MemoryCategory::Preferences,
        "Future office",
        "The user will work from the future office, keyword orchidea.",
    );
    future.valid_from = Some("2099-01-01T00:00:00Z".to_owned());
    create(&fixture, expired, &MemoryActor::user(), false);
    create(&fixture, future, &MemoryActor::user(), false);
    let mut current = MemoryNoteDraft::new(
        MemoryScope::Global,
        MemoryCategory::Preferences,
        "Current office",
        "The user works from the current office, keyword orchidea.",
    );
    current.valid_from = Some("2020-06-01T00:00:00Z".to_owned());
    current.valid_until = Some("2099-01-01T00:00:00Z".to_owned());
    create(&fixture, current, &MemoryActor::user(), false);

    fixture.service.rebuild_index().unwrap();
    let hits = recall_memory(
        &fixture.service,
        "orchidea",
        &[MemoryScope::Global],
        5,
        512,
        4096,
    )
    .unwrap();
    assert_eq!(hits.items.len(), 1, "{hits:?}");
    assert!(hits.items[0].title.contains("Current office"));
}

#[test]
fn external_edit_delete_and_status_change_reconcile_into_recall() {
    let fixture = Fixture::new();
    let outcome = create(
        &fixture,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "Editor preference",
            "The editor preference mentions vimword.",
        ),
        &MemoryActor::user(),
        false,
    );
    fixture.service.rebuild_index().unwrap();
    let hits = recall_memory(
        &fixture.service,
        "vimword",
        &[MemoryScope::Global],
        5,
        512,
        4096,
    )
    .unwrap();
    assert_eq!(hits.items.len(), 1);

    // External editor rewrites the body (as Obsidian saves it).
    let original = fixture.read(&outcome.path);
    let edited = original.replace("vimword", "emacsphrase");
    let temp = fixture.vault_path(".obsidian-edit.tmp");
    fs::write(&temp, &edited).unwrap();
    fs::rename(&temp, fixture.vault_path(&outcome.path)).unwrap();
    fixture.service.reconcile().unwrap();
    let hits = recall_memory(
        &fixture.service,
        "vimword",
        &[MemoryScope::Global],
        5,
        512,
        4096,
    )
    .unwrap();
    assert!(hits.items.is_empty(), "{hits:?}");
    let hits = recall_memory(
        &fixture.service,
        "emacsphrase",
        &[MemoryScope::Global],
        5,
        512,
        4096,
    )
    .unwrap();
    assert_eq!(hits.items.len(), 1);

    // External status edit turns the note superseded without touching state.
    let superseded = fixture
        .read(&outcome.path)
        .replace("mkp_status: active", "mkp_status: superseded");
    fs::write(fixture.vault_path(&outcome.path), superseded).unwrap();
    fixture.service.reconcile().unwrap();
    let hits = recall_memory(
        &fixture.service,
        "emacsphrase",
        &[MemoryScope::Global],
        5,
        512,
        4096,
    )
    .unwrap();
    assert!(hits.items.is_empty(), "{hits:?}");

    // External delete stops recall.
    fs::remove_file(fixture.vault_path(&outcome.path)).unwrap();
    fixture.service.reconcile().unwrap();
    let hits = recall_memory(
        &fixture.service,
        "emacsphrase",
        &[MemoryScope::Global],
        5,
        512,
        4096,
    )
    .unwrap();
    assert!(hits.items.is_empty(), "{hits:?}");
}

#[test]
fn forgetting_survives_index_rebuild_and_blocks_automatic_resupply() {
    let fixture = Fixture::new();
    let outcome = create(
        &fixture,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "Coffee preference",
            "The user prefers arabica coffee, keyword cafeina.",
        ),
        &MemoryActor::user(),
        false,
    );
    fixture.service.rebuild_index().unwrap();
    let node_id = outcome.node_id.clone().unwrap();
    let hash = outcome.content_hash.clone().unwrap();
    let forgotten = fixture
        .service
        .forget(
            ForgetTarget::Node {
                node_id: node_id.clone(),
            },
            &hash,
            ForgetReason::UserRequest,
            true,
        )
        .unwrap();
    assert!(!forgotten.already_forgotten);
    assert!(!fixture.vault_path(&outcome.path).exists());
    let hits = recall_memory(
        &fixture.service,
        "cafeina",
        &[MemoryScope::Global],
        5,
        512,
        4096,
    )
    .unwrap();
    assert!(hits.items.is_empty());

    // Rebuild the derived index from state + Vault; the forgotten fact stays out.
    fs::remove_file(fixture.config.index_db_path()).unwrap();
    fixture.service.rebuild_index().unwrap();
    let hits = recall_memory(
        &fixture.service,
        "cafeina",
        &[MemoryScope::Global],
        5,
        512,
        4096,
    )
    .unwrap();
    assert!(hits.items.is_empty());
    assert!(
        leveler_mindspace::forget::is_text_suppressed(
            fixture.service.state(),
            &fixture.space_id,
            "The user prefers arabica coffee, keyword cafeina."
        )
        .unwrap()
    );

    // Automatic capture/Dream writes are still suppressed.
    let blocked = create_memory_note(
        &fixture.service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "Coffee preference",
            "The user prefers arabica coffee, keyword cafeina.",
        ),
        &MemoryActor::new("capture", "usr_local"),
        &fixture.now,
        false,
    );
    assert!(blocked.is_err(), "{blocked:?}");

    // The user explicitly re-provides the fact: allowed, audited, active again.
    let resupplied = create_memory_note(
        &fixture.service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "Coffee preference",
            "The user prefers arabica coffee, keyword cafeina.",
        ),
        &MemoryActor::user(),
        &fixture.now,
        true,
    )
    .unwrap();
    assert_eq!(resupplied.status, "applied");
    assert_ne!(resupplied.path, outcome.path);
    assert!(resupplied.node_id != outcome.node_id);
    let hits = recall_memory(
        &fixture.service,
        "cafeina",
        &[MemoryScope::Global],
        5,
        512,
        4096,
    )
    .unwrap();
    assert_eq!(hits.items.len(), 1);
}

#[test]
fn markdown_only_recovery_rebuilds_index_without_rewriting_files() {
    let fixture = Fixture::new();
    create(
        &fixture,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Profile,
            "Profile note",
            "Profile note keyword firebird.",
        ),
        &MemoryActor::user(),
        false,
    );
    create(
        &fixture,
        MemoryNoteDraft::new(
            project("repo-a-12345678"),
            MemoryCategory::Decisions,
            "Decision note",
            "Decision note keyword firebird.",
        ),
        &MemoryActor::user(),
        false,
    );

    let mut before = Vec::new();
    fn walk(dir: &std::path::Path, out: &mut Vec<(String, Vec<u8>)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "md") {
                out.push((
                    path.file_name().unwrap().to_string_lossy().into_owned(),
                    std::fs::read(&path).unwrap(),
                ));
            }
        }
    }
    walk(&fixture.config.vault_path, &mut before);
    before.sort();

    fs::remove_file(fixture.config.index_db_path()).ok();
    fixture.service.rebuild_index().unwrap();

    let mut after = Vec::new();
    walk(&fixture.config.vault_path, &mut after);
    after.sort();
    assert_eq!(before, after, "index rebuild must not rewrite Markdown");

    let hits = recall_memory(
        &fixture.service,
        "firebird",
        &[MemoryScope::Global, project("repo-a-12345678")],
        5,
        512,
        4096,
    )
    .unwrap();
    assert_eq!(hits.items.len(), 2, "{hits:?}");
}

#[test]
fn invalid_scope_segments_and_secret_content_are_rejected() {
    let fixture = Fixture::new();
    for (scope, category, stem) in [
        (project("../escape"), MemoryCategory::Decisions, "note"),
        (bot("bot/a"), MemoryCategory::Preferences, "note"),
        (
            bot_project("bot_x", "a/b"),
            MemoryCategory::Preferences,
            "note",
        ),
        (MemoryScope::Global, MemoryCategory::Preferences, "../note"),
    ] {
        assert!(
            memory_note_path(&scope, category, stem).is_err(),
            "{scope:?} {stem}"
        );
    }
    assert!(classify_memory_path("../06-Memory/Profile/a.md").is_none());
    assert!(classify_memory_path("06-Memory/../other.md").is_none());
    assert_eq!(memory_scope_prefix(&MemoryScope::Global), "06-Memory");
    assert_eq!(
        memory_scope_prefix(&project("repo-a-12345678")),
        "06-Memory/Projects/repo-a-12345678"
    );
    assert_eq!(
        memory_scope_prefix(&bot_project("bot_x", "repo-a-12345678")),
        "06-Memory/Bots/bot_x/Projects/repo-a-12345678"
    );

    let secret = "key = sk-abcdefghijklmnopqrstuvwxyz123456";
    assert!(ensure_no_secret(secret).is_err());
    let result = create_memory_note(
        &fixture.service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "Secret note",
            secret,
        ),
        &MemoryActor::user(),
        &fixture.now,
        false,
    );
    assert!(
        matches!(result, Err(MindSpaceError::SecretDetected(_))),
        "{result:?}"
    );
    let vault_files = fs::read_dir(fixture.vault_path("06-Memory/Preferences"));
    assert!(
        vault_files
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(true)
    );
}

#[test]
fn bot_actors_cannot_write_global_or_project_memory_but_owner_can_manage_all() {
    assert!(actor_may_write_scope("bot:bot_x", &bot("bot_x")));
    assert!(actor_may_write_scope(
        "bot:bot_x",
        &bot_project("bot_x", "repo-a-12345678")
    ));
    assert!(!actor_may_write_scope("bot:bot_x", &MemoryScope::Global));
    assert!(!actor_may_write_scope(
        "bot:bot_x",
        &project("repo-a-12345678")
    ));
    assert!(!actor_may_write_scope("bot:bot_y", &bot("bot_x")));
    assert!(actor_may_write_scope("user", &MemoryScope::Global));
    assert!(actor_may_write_scope("user", &bot("bot_x")));
    assert!(actor_may_write_scope(
        "capture",
        &project("repo-a-12345678")
    ));
    assert!(!actor_may_write_scope("capture", &bot("bot_x")));

    let fixture = Fixture::new();
    let forbidden = create_memory_note(
        &fixture.service,
        MemoryNoteDraft::new(
            MemoryScope::Global,
            MemoryCategory::Preferences,
            "Bot global write",
            "A bot must not write global user memory.",
        ),
        &MemoryActor::new("bot:bot_x", "usr_local"),
        &fixture.now,
        false,
    );
    assert!(forbidden.is_err(), "{forbidden:?}");

    // The owner can inspect and manage a bot-scoped note (Desktop/TUI).
    let created = create(
        &fixture,
        MemoryNoteDraft::new(
            bot("bot_x"),
            MemoryCategory::Preferences,
            "Bot note",
            "Bot private note about python.",
        ),
        &MemoryActor::new("bot:bot_x", "usr_local"),
        false,
    );
    let outcome = transition_memory_note(
        &fixture.service,
        &created.node_id.clone().unwrap(),
        None,
        NodeStatus::Archived,
        &MemoryActor::user(),
        &fixture.now,
    );
    assert_eq!(outcome.unwrap().status, "applied");
}
