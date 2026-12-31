//! `leveler memory` — unified long-term memory management over MindSpace
//! Vault Markdown (`06-Memory/`).
//!
//! These are process-level contracts: the real binary runs against a scratch
//! home and workspace, and every assertion is a fact a user can observe
//! (stdout, exit status, and the Vault files themselves). No command starts a
//! model turn.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

fn scratch(name: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&base).unwrap();
    let path = base.join(format!("lvl-memory-{}-{n}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(path.join("home/leveler")).unwrap();
    std::fs::create_dir_all(path.join("repo")).unwrap();
    // `enabled` is omitted so the first explicit write initializes the
    // default MindSpace Space under this isolated home.
    std::fs::write(
        path.join("home/leveler/config.toml"),
        r#"
[assist]
prompt_suggestions = false
away_summary = false

[memory]
rollout = "active"

[mindspace]
vault_path = "mindspace/vault"
state_path = "mindspace/state"
auto_capture = false
auto_dream = false
dream_min_pending = 99
idle_secs = 3600
"#,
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

fn json(output: &Output) -> serde_json::Value {
    assert!(
        output.status.success(),
        "command failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "not JSON ({error}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn vault_root(root: &Path) -> PathBuf {
    root.join("home/leveler/mindspace/vault")
}

#[test]
fn help_lists_the_unified_memory_subcommands() {
    let root = scratch("help");
    let output = leveler(&root, &["memory", "--help"]);
    assert!(
        output.status.success(),
        "memory --help failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let help = String::from_utf8_lossy(&output.stdout);
    for command in [
        "status", "list", "show", "search", "remember", "update", "correct", "archive", "restore",
        "forget", "inspect", "reindex", "dream", "promote",
    ] {
        assert!(help.contains(command), "help omits `{command}`:\n{help}");
    }
}

#[test]
fn remember_list_show_inspect_search_update_archive_restore_and_status() {
    let root = scratch("lifecycle");
    // Before any write the Space is not initialized: status reports the typed
    // reason instead of inventing a hidden store.
    let before = json(&leveler(&root, &["memory", "status", "--json"]));
    assert_eq!(before["rollout"], "active", "{before}");
    assert_eq!(before["enabled"], false, "{before}");
    assert!(
        before["global"]["error"]
            .as_str()
            .is_some_and(|error| error.contains("not initialized")),
        "{before}"
    );

    let note = "Prefer terse answers and exact file paths";
    let remembered = leveler(&root, &["memory", "remember", note]);
    assert!(
        remembered.status.success(),
        "remember failed: {}",
        String::from_utf8_lossy(&remembered.stderr)
    );
    let saved_line = String::from_utf8_lossy(&remembered.stdout);
    assert!(
        saved_line.contains("Saved to memory: 06-Memory/Preferences/"),
        "{saved_line}"
    );
    let relative = saved_line
        .split("Saved to memory: ")
        .nth(1)
        .unwrap()
        .trim()
        .to_owned();
    let absolute = vault_root(&root).join(&relative);
    let note_text = std::fs::read_to_string(&absolute).unwrap();
    assert!(note_text.contains("mkp_type: memory"), "{note_text}");
    assert!(note_text.contains("mkp_status: active"), "{note_text}");
    assert!(
        note_text.contains("mkp_trust: user_authored"),
        "{note_text}"
    );
    assert!(note_text.contains(note), "{note_text}");
    assert!(
        !root.join("home/leveler/memory").exists(),
        "no legacy hidden memory store exists"
    );

    // status lists the Vault note in the global bucket.
    let status = json(&leveler(&root, &["memory", "status", "--json"]));
    assert_eq!(status["enabled"], true, "{status}");
    assert_eq!(
        status["global"]["root"].as_str().map(Path::new),
        Some(vault_root(&root).as_path()),
        "{status}"
    );
    let files = status["global"]["files"].as_array().unwrap();
    assert!(
        files
            .iter()
            .any(|file| file["path"] == relative.as_str() && file["kind"] == "topic"),
        "{status}"
    );

    // list / inspect project the stable identity and scope.
    let listed = json(&leveler(
        &root,
        &["memory", "list", "--scope", "global", "--json"],
    ));
    let entries = listed.as_array().unwrap();
    assert_eq!(entries.len(), 1, "{listed}");
    assert_eq!(entries[0]["path"], relative.as_str());
    assert_eq!(entries[0]["scope"], "global");
    assert_eq!(entries[0]["category"], "preferences");
    assert_eq!(entries[0]["state"], "active");
    let inspected = json(&leveler(&root, &["memory", "inspect", &relative, "--json"]));
    assert_eq!(inspected["path"], relative.as_str());
    assert_eq!(inspected["scope"], "global");
    assert_eq!(inspected["trust"], "user_authored");
    assert!(inspected["node_id"].as_str().unwrap().starts_with("nd_"));

    // show returns the raw note plus the BLAKE3 forget binds to.
    let shown = json(&leveler(&root, &["memory", "show", &relative, "--json"]));
    assert_eq!(shown["error"], serde_json::Value::Null, "{shown}");
    assert_eq!(shown["truncated"], false, "{shown}");
    assert!(shown["content"].as_str().unwrap().contains(note), "{shown}");
    let hash = shown["content_hash"].as_str().unwrap().to_owned();
    assert_eq!(hash.len(), 64, "{shown}");
    assert!(hash.bytes().all(|byte| byte.is_ascii_hexdigit()), "{shown}");

    // Unified search covers memory notes.
    let hits = json(&leveler(
        &root,
        &["memory", "search", "terse answers", "--json"],
    ));
    assert!(
        hits.as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["path"] == relative.as_str() && hit["scope"] == "global"),
        "{hits}"
    );

    // update keeps identity and history, replaces the body.
    let updated = leveler(
        &root,
        &[
            "memory",
            "update",
            &relative,
            "--content",
            "Prefer concise answers with exact paths and commands.",
        ],
    );
    assert!(
        updated.status.success(),
        "update failed: {}",
        String::from_utf8_lossy(&updated.stderr)
    );
    let after_update = json(&leveler(&root, &["memory", "inspect", &relative, "--json"]));
    assert_eq!(
        after_update["node_id"], inspected["node_id"],
        "identity stays"
    );
    let shown = json(&leveler(&root, &["memory", "show", &relative, "--json"]));
    assert!(
        shown["content"]
            .as_str()
            .unwrap()
            .contains("concise answers with exact paths and commands"),
        "{shown}"
    );

    // archive -> list --state archived -> restore.
    let archived = leveler(&root, &["memory", "archive", &relative]);
    assert!(
        archived.status.success(),
        "{}",
        String::from_utf8_lossy(&archived.stderr)
    );
    let archived_list = json(&leveler(
        &root,
        &["memory", "list", "--state", "archived", "--json"],
    ));
    assert!(
        archived_list
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["path"] == relative.as_str()),
        "{archived_list}"
    );
    let restored = leveler(&root, &["memory", "restore", &relative]);
    assert!(
        restored.status.success(),
        "{}",
        String::from_utf8_lossy(&restored.stderr)
    );
    let active_list = json(&leveler(
        &root,
        &["memory", "list", "--state", "active", "--json"],
    ));
    assert!(
        active_list
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["path"] == relative.as_str())
    );

    // reindex projects the Vault/state without rewriting the authoritative note.
    let bytes_before = std::fs::read(&absolute).unwrap();
    let reindex = json(&leveler(&root, &["memory", "reindex", "--json"]));
    assert_eq!(reindex["ok"], true, "{reindex}");
    assert_eq!(std::fs::read(&absolute).unwrap(), bytes_before);

    // A project-scope explicit note lands under Projects/<workspace>.
    let project_note = leveler(
        &root,
        &[
            "memory",
            "remember",
            "This repository pins the Rust toolchain",
            "--scope",
            "project",
        ],
    );
    assert!(
        project_note.status.success(),
        "project remember failed: {}",
        String::from_utf8_lossy(&project_note.stderr)
    );
    let project_path = String::from_utf8_lossy(&project_note.stdout)
        .split("Saved to memory: ")
        .nth(1)
        .unwrap()
        .trim()
        .to_owned();
    assert!(
        project_path.starts_with("06-Memory/Projects/"),
        "{project_path}"
    );
    assert!(vault_root(&root).join(&project_path).is_file());
}

#[test]
fn forget_is_bound_to_the_previewed_hash_and_removes_the_vault_note() {
    let root = scratch("forget");
    let note = "A note to forget";
    assert!(
        leveler(&root, &["memory", "remember", note])
            .status
            .success()
    );
    let list = json(&leveler(&root, &["memory", "list", "--json"]));
    let relative = list[0]["path"].as_str().unwrap().to_owned();
    let shown = json(&leveler(&root, &["memory", "show", &relative, "--json"]));
    let hash = shown["content_hash"].as_str().unwrap().to_owned();

    let wrong = "0".repeat(64);
    let refused = leveler(&root, &["memory", "forget", &relative, "--hash", &wrong]);
    assert!(
        !refused.status.success(),
        "a hash that does not match the file must refuse: {}",
        String::from_utf8_lossy(&refused.stdout)
    );
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("refused"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(vault_root(&root).join(&relative).is_file());

    let forgotten = leveler(&root, &["memory", "forget", &relative, "--hash", &hash]);
    assert!(
        forgotten.status.success(),
        "forget failed: {}",
        String::from_utf8_lossy(&forgotten.stderr)
    );
    assert!(
        String::from_utf8_lossy(&forgotten.stdout).contains("Forgot"),
        "{}",
        String::from_utf8_lossy(&forgotten.stdout)
    );
    assert!(
        !vault_root(&root).join(&relative).exists(),
        "the forgotten Vault note is deleted"
    );
    let after = leveler(&root, &["memory", "show", &relative, "--json"]);
    assert!(
        !after.status.success(),
        "a forgotten note must not be readable again: {}",
        String::from_utf8_lossy(&after.stdout)
    );
    let listed = json(&leveler(&root, &["memory", "list", "--json"]));
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["path"] != relative.as_str()),
        "{listed}"
    );
}

#[test]
fn legacy_memory_preview_apply_idempotency_and_rollback() {
    let root = scratch("migrate");
    let home = root.join("home/leveler");
    let legacy = home.join("memory");
    let observation = legacy.join("global/observations/_inbox/obs-legacy.md");
    std::fs::create_dir_all(observation.parent().unwrap()).unwrap();
    let observation_text = r#"---
schema_version: 2
type: user
topic_hint: Preferences
keywords: [rust]
aliases: []
session_id: session-x
from_turn: 1
through_turn: 1
extraction_model: mock/m
prompt_version: memory-v2-capture-1
created_at: 1700000000
job_id: job-x
observation_ordinal: 0
observation_count: 1
---

# Legacy prefers Rust

Legacy observation body detail.
"#;
    std::fs::write(&observation, observation_text).unwrap();
    let topic = legacy.join("workspaces/repo-abc/topics/tooling.md");
    std::fs::create_dir_all(topic.parent().unwrap()).unwrap();
    let topic_text = "# Tooling conventions\n\nAlways run cargo fmt before commit.\n";
    std::fs::write(&topic, topic_text).unwrap();

    // Preview is read-only and works before the Space is initialized.
    let preview = json(&leveler(
        &root,
        &["memory", "migrate", "--preview", "--json"],
    ));
    assert_eq!(preview["present"], true, "{preview}");
    assert_eq!(preview["observations"], 1, "{preview}");
    assert_eq!(preview["topics"], 1, "{preview}");
    assert_eq!(preview["ready"], 2, "{preview}");
    assert!(!vault_root(&root).exists(), "preview creates nothing");

    // Bootstrap the Vault, then apply the additive migration.
    assert!(
        leveler(&root, &["memory", "remember", "Bootstrap user note"])
            .status
            .success()
    );
    let applied = json(&leveler(&root, &["memory", "migrate", "--apply", "--json"]));
    assert_eq!(applied["applied"], 2, "{applied}");
    assert_eq!(applied["skipped"], 0, "{applied}");
    let journal = std::path::Path::new(applied["journal_path"].as_str().unwrap());
    assert!(journal.is_file());

    let list = json(&leveler(&root, &["memory", "list", "--json"]));
    let entries = list.as_array().unwrap();
    assert_eq!(entries.len(), 2, "{list}");
    let legacy_note = entries
        .iter()
        .find(|entry| entry["title"] == "Legacy prefers Rust")
        .expect("legacy observation note");
    assert_eq!(legacy_note["scope"], "global");
    assert_eq!(legacy_note["category"], "preferences");
    let legacy_path = legacy_note["path"].as_str().unwrap().to_owned();
    let shown = json(&leveler(&root, &["memory", "show", &legacy_path, "--json"]));
    assert!(
        shown["content"]
            .as_str()
            .unwrap()
            .contains("Legacy observation body detail.")
    );
    let inspected = json(&leveler(
        &root,
        &["memory", "inspect", &legacy_path, "--json"],
    ));
    assert!(
        !inspected["sources"].as_array().unwrap().is_empty(),
        "legacy provenance is preserved: {inspected}"
    );
    // The workspace-scoped topic lands under its original project key and is
    // outside this process workspace's own listing scope.
    let project_path = walk_memory_files(&vault_root(&root))
        .into_iter()
        .find(|(_, content)| content.contains("Always run cargo fmt before commit."))
        .map(|(path, _)| path)
        .expect("legacy topic note file");
    assert!(
        project_path.starts_with("06-Memory/Projects/repo-abc/"),
        "{project_path}"
    );

    // Legacy files are untouched.
    assert_eq!(
        std::fs::read_to_string(&observation).unwrap(),
        observation_text
    );
    assert_eq!(std::fs::read_to_string(&topic).unwrap(), topic_text);

    // Idempotent: preview shows already migrated, apply writes nothing new.
    let after = json(&leveler(
        &root,
        &["memory", "migrate", "--preview", "--json"],
    ));
    assert_eq!(after["already_migrated"], 2, "{after}");
    assert_eq!(after["ready"], 0, "{after}");
    let again = json(&leveler(&root, &["memory", "migrate", "--apply", "--json"]));
    assert_eq!(again["applied"], 0, "{again}");
    assert_eq!(again["skipped"], 2, "{again}");
    let list_again = json(&leveler(&root, &["memory", "list", "--json"]));
    assert_eq!(list_again.as_array().unwrap().len(), 2, "{list_again}");

    // Rollback removes only unchanged notes created by migration.
    let rolled = json(&leveler(
        &root,
        &["memory", "migrate", "--rollback", "--json"],
    ));
    assert_eq!(rolled["removed"], 2, "{rolled}");
    assert_eq!(rolled["skipped_edited"], 0, "{rolled}");
    assert!(!vault_root(&root).join(legacy_path).exists());
    assert!(!vault_root(&root).join(project_path).exists());
    let remaining = json(&leveler(&root, &["memory", "list", "--json"]));
    assert_eq!(remaining.as_array().unwrap().len(), 1, "{remaining}");
    assert_eq!(remaining[0]["title"], "Bootstrap user note");
    assert_eq!(
        std::fs::read_to_string(&observation).unwrap(),
        observation_text
    );
    assert_eq!(std::fs::read_to_string(&topic).unwrap(), topic_text);
}

fn walk_memory_files(vault: &Path) -> Vec<(String, String)> {
    let mut files = Vec::new();
    let mut stack = vec![vault.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .strip_prefix(vault)
                .ok()
                .is_some_and(|rel| rel.to_string_lossy().starts_with("06-Memory/"))
                && path.extension().is_some_and(|ext| ext == "md")
            {
                files.push((
                    path.strip_prefix(vault)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                    std::fs::read_to_string(&path).unwrap_or_default(),
                ));
            }
        }
    }
    files.sort();
    files
}

#[test]
fn correct_replaces_one_fact_line_in_place_and_keeps_other_facts() {
    let root = scratch("correct");
    let body = "- 用户主要使用 Rust。\n- 用户偏好中文回答。\n- 用户主要使用 macOS。";
    let remembered = leveler(&root, &["memory", "remember", "--", body]);
    assert!(
        remembered.status.success(),
        "remember failed: {}",
        String::from_utf8_lossy(&remembered.stderr)
    );
    let saved = String::from_utf8_lossy(&remembered.stdout);
    let relative = saved
        .split("Saved to memory: ")
        .nth(1)
        .unwrap()
        .trim()
        .to_owned();
    let absolute = vault_root(&root).join(&relative);
    let before_inspect = json(&leveler(&root, &["memory", "inspect", &relative, "--json"]));
    let node_id = before_inspect["node_id"].as_str().unwrap().to_owned();

    let corrected = json(&leveler(
        &root,
        &[
            "memory",
            "correct",
            &relative,
            "--fact",
            "中文回答",
            "--new",
            "英文回答",
            "--json",
        ],
    ));
    assert_eq!(corrected["status"], "applied", "{corrected}");
    assert_eq!(corrected["path"], relative.as_str(), "{corrected}");

    let text = std::fs::read_to_string(&absolute).unwrap();
    assert!(text.contains("- 用户偏好英文回答。"), "{text}");
    assert!(!text.contains("中文回答"), "{text}");
    assert!(text.contains("- 用户主要使用 Rust。"), "{text}");
    assert!(text.contains("- 用户主要使用 macOS。"), "{text}");

    let after_inspect = json(&leveler(&root, &["memory", "inspect", &relative, "--json"]));
    assert_eq!(
        after_inspect["node_id"], node_id,
        "identity must stay stable"
    );
    let entries = json(&leveler(&root, &["memory", "list", "--json"]));
    assert_eq!(entries.as_array().unwrap().len(), 1, "{entries}");

    let new_hits = json(&leveler(&root, &["memory", "search", "英文回答", "--json"]));
    assert!(
        new_hits
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["path"] == relative.as_str()),
        "{new_hits}"
    );
    let old_hits = json(&leveler(&root, &["memory", "search", "中文回答", "--json"]));
    assert!(
        old_hits
            .as_array()
            .unwrap()
            .iter()
            .all(|hit| hit["path"] != relative.as_str()),
        "{old_hits}"
    );
}

#[test]
fn promote_moves_memory_fact_into_knowledge_and_archives_the_memory() {
    let root = scratch("promote");
    let remembered = leveler(
        &root,
        &["memory", "remember", "CodeLeveler uses a unified Runtime."],
    );
    assert!(
        remembered.status.success(),
        "remember failed: {}",
        String::from_utf8_lossy(&remembered.stderr)
    );
    let saved = String::from_utf8_lossy(&remembered.stdout);
    let relative = saved
        .split("Saved to memory: ")
        .nth(1)
        .unwrap()
        .trim()
        .to_owned();
    let promoted = json(&leveler(
        &root,
        &[
            "memory",
            "promote",
            &relative,
            "--title",
            "Architecture",
            "--directory",
            "03-Knowledge",
            "--content",
            "CodeLeveler uses a unified Runtime.",
            "--json",
        ],
    ));
    assert_eq!(promoted["status"], "applied", "{promoted}");
    assert_eq!(
        promoted["knowledge_path"], "03-Knowledge/Architecture.md",
        "{promoted}"
    );
    let knowledge = vault_root(&root).join("03-Knowledge/Architecture.md");
    let text = std::fs::read_to_string(&knowledge).unwrap();
    assert!(text.contains("unified Runtime"), "{text}");
    assert!(
        text.contains("derived_from"),
        "provenance relation missing from knowledge Markdown: {text}"
    );
    let memory_text = std::fs::read_to_string(vault_root(&root).join(&relative)).unwrap();
    assert!(
        memory_text.contains("mkp_status: archived"),
        "{memory_text}"
    );
    let entries = json(&leveler(
        &root,
        &["memory", "list", "--state", "active", "--json"],
    ));
    assert!(
        entries
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["path"] != relative.as_str()),
        "promoted memory must not stay active: {entries}"
    );
}

#[test]
fn dream_without_a_chat_can_open_the_ledger_after_a_first_explicit_write() {
    let root = scratch("dream-fresh");
    std::fs::write(
        root.join("home/leveler/config.toml"),
        r#"default_model = "mock/m"
[providers.mock]
base_url = "http://127.0.0.1:1"
api_key = "fixture"
[models.m]
provider = "mock"
model_id = "mock-model"
context_window = 131072
reliable_context = 65536
max_output_tokens = 2048
streaming = true
tool_calling = true
"#,
    )
    .unwrap();
    let saved = leveler(
        &root,
        &["memory", "remember", "My fixture depot is Larkspur."],
    );
    assert!(
        saved.status.success(),
        "{}",
        String::from_utf8_lossy(&saved.stderr)
    );
    let result = leveler(&root, &["memory", "dream", "--json"]);
    let status: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap_or_else(|_| {
        panic!(
            "Dream did not settle: {}",
            String::from_utf8_lossy(&result.stderr)
        )
    });
    assert!(
        status["message"]
            .as_str()
            .is_some_and(|text| text.contains("no new memory content")),
        "{status}"
    );
}

#[test]
fn dream_pause_status_resume_cancel_controls_through_cli() {
    let root = scratch("dreamctl");
    let remembered = leveler(
        &root,
        &[
            "memory",
            "remember",
            "Initialize the Space for dream control.",
        ],
    );
    assert!(remembered.status.success());

    let paused = json(&leveler(&root, &["memory", "dream", "--pause", "--json"]));
    assert_eq!(paused["action"], "pause", "{paused}");
    assert_eq!(paused["changed"], true, "{paused}");
    let status = json(&leveler(&root, &["memory", "dream", "--status", "--json"]));
    assert_eq!(status["paused"], true, "{status}");
    assert_eq!(status["running"], false, "{status}");

    // A paused manual Dream is refused without a model request.
    let refused = leveler(&root, &["memory", "dream", "--json"]);
    assert!(!refused.status.success(), "paused Dream must not run");
    let output = format!(
        "{}{}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(output.contains("paused"), "{output}");

    let resumed = json(&leveler(&root, &["memory", "dream", "--resume", "--json"]));
    assert_eq!(resumed["changed"], true, "{resumed}");
    let status = json(&leveler(&root, &["memory", "dream", "--status", "--json"]));
    assert_eq!(status["paused"], false, "{status}");

    let cancel = json(&leveler(&root, &["memory", "dream", "--cancel", "--json"]));
    assert_eq!(cancel["changed"], false, "{cancel}");
    let status = json(&leveler(&root, &["memory", "dream", "--status", "--json"]));
    assert_eq!(status["cancel_requested"], false, "{status}");
    assert_eq!(status["paused"], false, "{status}");
}

#[test]
fn legacy_migrate_handles_empty_duplicate_conflict_and_secret_sources() {
    // Empty legacy root: nothing to preview or apply.
    let empty = scratch("migrate-empty");
    let preview = json(&leveler(
        &empty,
        &["memory", "migrate", "--preview", "--json"],
    ));
    assert_eq!(preview["ready"], 0, "{preview}");
    assert_eq!(preview["observations"], 0, "{preview}");
    assert_eq!(preview["topics"], 0, "{preview}");
    assert!(
        leveler(&empty, &["memory", "remember", "Bootstrap empty note"])
            .status
            .success()
    );
    let applied = json(&leveler(
        &empty,
        &["memory", "migrate", "--apply", "--json"],
    ));
    assert_eq!(applied["applied"], 0, "{applied}");
    assert_eq!(applied["skipped"], 0, "{applied}");
    let rolled = json(&leveler(
        &empty,
        &["memory", "migrate", "--rollback", "--json"],
    ));
    assert_eq!(rolled["removed"], 0, "{rolled}");

    let root = scratch("migrate-variants");
    let legacy = root.join("home/leveler/memory");
    let topics = legacy.join("global/topics");
    std::fs::create_dir_all(&topics).unwrap();
    for name in ["dup-a.md", "dup-b.md"] {
        std::fs::write(
            topics.join(name),
            "# Duplicate topic\n\nSame durable fact body.\n",
        )
        .unwrap();
    }
    std::fs::write(
        topics.join("ready.md"),
        "# Ready topic\n\nUnique durable fact body.\n",
    )
    .unwrap();
    let secret = legacy.join("global/observations/_inbox/secret.md");
    std::fs::create_dir_all(secret.parent().unwrap()).unwrap();
    std::fs::write(
        &secret,
        r#"---
schema_version: 2
type: user
topic_hint: Secrets
keywords: []
aliases: []
created_at: 1700000000
---

# key = sk-abcdefghijklmnopqrstuvwxyz123456

Never migrate this credential.
"#,
    )
    .unwrap();

    let preview = json(&leveler(
        &root,
        &["memory", "migrate", "--preview", "--json"],
    ));
    assert_eq!(preview["ready"], 2, "{preview}");
    assert_eq!(preview["duplicates"], 1, "{preview}");
    assert_eq!(preview["secret_refused"], 1, "{preview}");
    assert_eq!(preview["observations"], 1, "{preview}");
    assert_eq!(preview["topics"], 3, "{preview}");

    assert!(
        leveler(&root, &["memory", "remember", "Bootstrap variant note"])
            .status
            .success()
    );
    let applied = json(&leveler(&root, &["memory", "migrate", "--apply", "--json"]));
    assert_eq!(applied["applied"], 2, "{applied}");
    assert_eq!(applied["skipped"], 2, "{applied}");
    let notes = walk_memory_files(&vault_root(&root));
    assert_eq!(
        notes.len(),
        3,
        "{:?}",
        notes.iter().map(|n| &n.0).collect::<Vec<_>>()
    );
    assert!(
        notes
            .iter()
            .all(|(_, content)| !content.contains("abcdefghijklmnopqrstuvwxyz123456")),
        "secret content entered the Vault: {:?}",
        notes.iter().map(|n| &n.0).collect::<Vec<_>>()
    );

    // After apply: deterministic node ids make the first copy "already
    // migrated", the second remains a duplicate, and the secret stays refused.
    let after = json(&leveler(
        &root,
        &["memory", "migrate", "--preview", "--json"],
    ));
    assert_eq!(after["ready"], 0, "{after}");
    assert_eq!(after["already_migrated"], 2, "{after}");
    assert_eq!(after["duplicates"], 1, "{after}");
    assert_eq!(after["secret_refused"], 1, "{after}");

    // Editing the migrated Vault note makes the same deterministic source a
    // conflict instead of overwriting the user's bytes.
    let migrated = notes
        .iter()
        .find(|(_, content)| content.contains("Unique durable fact body."))
        .map(|(path, _)| path.clone())
        .expect("migrated ready note");
    let edited = leveler(
        &root,
        &[
            "memory",
            "update",
            &migrated,
            "--content",
            "User corrected the unique fact.",
        ],
    );
    assert!(
        edited.status.success(),
        "update failed: {}",
        String::from_utf8_lossy(&edited.stderr)
    );
    let conflicted = json(&leveler(
        &root,
        &["memory", "migrate", "--preview", "--json"],
    ));
    assert_eq!(conflicted["conflicts"], 1, "{conflicted}");
    assert!(
        std::fs::read_to_string(vault_root(&root).join(&migrated))
            .unwrap()
            .contains("User corrected the unique fact."),
        "conflict preview must not rewrite the user's note"
    );
}

#[test]
fn legacy_migration_rollback_skips_user_edited_notes_and_repeats_truthfully() {
    let root = scratch("migrate-rollback");
    let legacy = root.join("home/leveler/memory");
    let topics = legacy.join("global/topics");
    std::fs::create_dir_all(&topics).unwrap();
    std::fs::write(
        topics.join("first.md"),
        "# First migrated topic\n\nFirst durable fact body.\n",
    )
    .unwrap();
    std::fs::write(
        topics.join("second.md"),
        "# Second migrated topic\n\nSecond durable fact body.\n",
    )
    .unwrap();
    assert!(
        leveler(&root, &["memory", "remember", "Bootstrap rollback note"])
            .status
            .success()
    );
    let applied = json(&leveler(&root, &["memory", "migrate", "--apply", "--json"]));
    assert_eq!(applied["applied"], 2, "{applied}");
    let notes = walk_memory_files(&vault_root(&root));
    let edited_path = notes
        .iter()
        .find(|(_, content)| content.contains("First durable fact body."))
        .map(|(path, _)| path.clone())
        .expect("first note");
    let edited = leveler(
        &root,
        &[
            "memory",
            "update",
            &edited_path,
            "--content",
            "User edited the first migrated fact.",
        ],
    );
    assert!(
        edited.status.success(),
        "update failed: {}",
        String::from_utf8_lossy(&edited.stderr)
    );

    let rolled = json(&leveler(
        &root,
        &["memory", "migrate", "--rollback", "--json"],
    ));
    assert_eq!(rolled["removed"], 1, "{rolled}");
    assert_eq!(rolled["skipped_edited"], 1, "{rolled}");
    assert!(
        vault_root(&root).join(&edited_path).is_file(),
        "user-edited note must stay"
    );
    let remaining = walk_memory_files(&vault_root(&root));
    assert_eq!(
        remaining.len(),
        2,
        "bootstrap + edited note remain: {:?}",
        remaining.iter().map(|n| &n.0).collect::<Vec<_>>()
    );
    assert!(
        remaining
            .iter()
            .any(|(_, content)| content.contains("User edited the first migrated fact."))
    );

    // Repeating rollback stays truthful: the removed entry counts as already
    // removed, the user-edited entry remains reported as skipped rather than
    // silently counted as already removed.
    let repeated = json(&leveler(
        &root,
        &["memory", "migrate", "--rollback", "--json"],
    ));
    assert_eq!(repeated["removed"], 0, "{repeated}");
    assert_eq!(repeated["already_removed"], 1, "{repeated}");
    assert_eq!(repeated["skipped_edited"], 1, "{repeated}");
    assert!(vault_root(&root).join(&edited_path).is_file());
}

#[test]
fn legacy_migration_reapply_repairs_a_journal_missing_after_interrupt() {
    let root = scratch("migrate-interrupt");
    let legacy = root.join("home/leveler/memory");
    let topics = legacy.join("global/topics");
    std::fs::create_dir_all(&topics).unwrap();
    for (name, title, body) in [
        ("one.md", "Interrupted one", "First interrupted fact body."),
        ("two.md", "Interrupted two", "Second interrupted fact body."),
    ] {
        std::fs::write(topics.join(name), format!("# {title}\n\n{body}\n")).unwrap();
    }
    assert!(
        leveler(&root, &["memory", "remember", "Bootstrap interrupt note"])
            .status
            .success()
    );
    let applied = json(&leveler(&root, &["memory", "migrate", "--apply", "--json"]));
    assert_eq!(applied["applied"], 2, "{applied}");
    let journal_path = std::path::PathBuf::from(applied["journal_path"].as_str().unwrap());
    // Simulate a SIGKILL after one note was created but before its journal
    // entry reached disk: drop one entry from the journal.
    let mut journal: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&journal_path).unwrap()).unwrap();
    let entries = journal["entries"].as_array_mut().unwrap();
    assert_eq!(entries.len(), 2, "{journal}");
    let removed_entry = entries.remove(0);
    std::fs::write(&journal_path, serde_json::to_vec_pretty(&journal).unwrap()).unwrap();

    // One migrated note now has no rollback entry; re-running apply repairs
    // the journal from the deterministic note identity without duplicating.
    let repaired = json(&leveler(&root, &["memory", "migrate", "--apply", "--json"]));
    assert_eq!(repaired["applied"], 0, "{repaired}");
    assert_eq!(repaired["skipped"], 2, "{repaired}");
    let repaired_journal: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&journal_path).unwrap()).unwrap();
    let repaired_entries = repaired_journal["entries"].as_array().unwrap();
    assert_eq!(repaired_entries.len(), 2, "{repaired_journal}");
    assert!(
        repaired_entries
            .iter()
            .any(|entry| entry["node_id"] == removed_entry["node_id"]),
        "{repaired_journal}"
    );

    // The repaired journal rolls back both migrated notes.
    let rolled = json(&leveler(
        &root,
        &["memory", "migrate", "--rollback", "--json"],
    ));
    assert_eq!(rolled["removed"], 2, "{rolled}");
    assert_eq!(
        walk_memory_files(&vault_root(&root)).len(),
        1,
        "only the bootstrap note remains"
    );
}

#[test]
fn legacy_migration_sigkill_reapply_recovers_and_rollback_removes_all() {
    let root = scratch("migrate-sigkill");
    let legacy = root.join("home/leveler/memory");
    let topics = legacy.join("global/topics");
    std::fs::create_dir_all(&topics).unwrap();
    const COUNT: usize = 800;
    for index in 0..COUNT {
        std::fs::write(
            topics.join(format!("topic-{index:04}.md")),
            format!("# Migrated topic {index:04}\n\nDurable fact body {index:04}.\n"),
        )
        .unwrap();
    }
    assert!(
        leveler(&root, &["memory", "remember", "Bootstrap sigkill note"])
            .status
            .success()
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_leveler"))
        .args(["memory", "migrate", "--apply", "--json"])
        .current_dir(root.join("repo"))
        .env("HOME", root.join("home"))
        .env("LEVELER_HOME", root.join("home/leveler"))
        .env("LEVELER_LANG", "en")
        .env("NO_COLOR", "1")
        .env_remove("LEVELER_CONFIG_DIR")
        .env_remove("DEEPSEEK_API_KEY")
        .env_remove("LEVELER_API_KEY")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("apply finished before SIGKILL could land: {status}");
        }
        if walk_memory_files(&vault_root(&root)).len() >= 2 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "apply never created a migrated note"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    child.kill().expect("SIGKILL migrate apply");
    let status = child.wait().unwrap();
    assert!(!status.success(), "{status}");
    let after_kill = walk_memory_files(&vault_root(&root)).len();
    assert!(
        (2..=COUNT).contains(&after_kill),
        "expected a partial migration, got {after_kill} notes"
    );

    // Re-running apply repairs the journal from already-migrated identities and
    // finishes the remaining notes without duplicating the interrupted ones.
    let repaired = json(&leveler(&root, &["memory", "migrate", "--apply", "--json"]));
    assert_eq!(
        repaired["errors"].as_array().map(Vec::len),
        Some(0),
        "{repaired}"
    );
    assert_eq!(
        walk_memory_files(&vault_root(&root)).len(),
        COUNT + 1,
        "bootstrap + one note per legacy topic"
    );
    let rolled = json(&leveler(
        &root,
        &["memory", "migrate", "--rollback", "--json"],
    ));
    assert_eq!(rolled["skipped_edited"], 0, "{rolled}");
    assert_eq!(rolled["removed"], COUNT, "{rolled}");
    assert_eq!(
        walk_memory_files(&vault_root(&root)).len(),
        1,
        "only the bootstrap note remains after rollback"
    );
}

#[cfg(unix)]
#[test]
fn legacy_migrate_tolerates_an_unreadable_legacy_file() {
    use std::os::unix::fs::PermissionsExt;
    let root = scratch("migrate-permission");
    let legacy = root.join("home/leveler/memory");
    let topics = legacy.join("global/topics");
    std::fs::create_dir_all(&topics).unwrap();
    std::fs::write(
        topics.join("readable.md"),
        "# Readable topic\n\nReadable durable fact.\n",
    )
    .unwrap();
    let unreadable = topics.join("unreadable.md");
    std::fs::write(
        &unreadable,
        "# Unreadable topic\n\nShould not be read without permission.\n",
    )
    .unwrap();
    std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000)).unwrap();

    let preview = json(&leveler(
        &root,
        &["memory", "migrate", "--preview", "--json"],
    ));
    assert_eq!(preview["ready"], 1, "{preview}");
    assert_eq!(preview["topics"], 1, "{preview}");
    assert!(
        leveler(&root, &["memory", "remember", "Bootstrap permission note"])
            .status
            .success()
    );
    let applied = json(&leveler(&root, &["memory", "migrate", "--apply", "--json"]));
    assert_eq!(applied["applied"], 1, "{applied}");
    let notes = walk_memory_files(&vault_root(&root));
    assert_eq!(
        notes.len(),
        2,
        "{:?}",
        notes.iter().map(|n| &n.0).collect::<Vec<_>>()
    );
    assert!(
        notes
            .iter()
            .all(|(_, content)| !content.contains("Should not be read without permission."))
    );
    let _ = std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o644));
}

#[test]
fn legacy_reapply_respects_both_user_forget_and_rollback() {
    let root = scratch("migrate-forgotten");
    let topics = root.join("home/leveler/memory/global/topics");
    std::fs::create_dir_all(&topics).unwrap();
    let write = |stem: &str| {
        std::fs::write(
            topics.join(format!("{stem}.md")),
            format!("# {stem}\n\n{stem}fixture.\n"),
        )
        .unwrap();
    };
    let migrate = |action: &str| json(&leveler(&root, &["memory", "migrate", action, "--json"]));
    assert!(
        leveler(&root, &["memory", "remember", "Control"])
            .status
            .success()
    );
    write("Copper");
    write("Cobalt");
    assert_eq!(migrate("--apply")["applied"], 2);
    let (path, _) = walk_memory_files(&vault_root(&root))
        .into_iter()
        .find(|(_, text)| text.contains("Copperfixture"))
        .unwrap();
    let shown = json(&leveler(&root, &["memory", "show", &path, "--json"]));
    let hash = shown["content_hash"].as_str().unwrap();
    assert!(
        leveler(&root, &["memory", "forget", &path, "--hash", hash])
            .status
            .success()
    );
    assert_eq!(migrate("--rollback")["removed"], 1);
    write("Brass");
    let preview = migrate("--preview");
    assert_eq!(preview["ready"], 1, "{preview}");
    assert_eq!(preview["conflicts"], 2, "{preview}");
    let applied = migrate("--apply");
    assert_eq!(applied["applied"], 1, "{applied}");
    assert_eq!(applied["skipped"], 2, "{applied}");
    assert_eq!(migrate("--apply")["applied"], 0);
    let notes = walk_memory_files(&vault_root(&root));
    assert_eq!(notes.len(), 2);
    assert!(notes.iter().any(|(_, text)| text.contains("Brassfixture")));
    assert!(notes.iter().any(|(_, text)| text.contains("Control")));
    assert_eq!(migrate("--rollback")["removed"], 1);
    assert_eq!(walk_memory_files(&vault_root(&root)).len(), 1);
    assert_eq!(std::fs::read_dir(topics).unwrap().count(), 3);
}
