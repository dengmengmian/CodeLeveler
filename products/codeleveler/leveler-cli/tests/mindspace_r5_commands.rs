//! R5 process-level CLI contracts: consistent backup/restore, Cutover
//! preflight/apply/rollback, and usage ledger inspection on an isolated home.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

fn scratch(name: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("lvl-r5-{}-{n}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(path.join("home/leveler")).unwrap();
    std::fs::create_dir_all(path.join("repo")).unwrap();
    path
}

fn leveler(root: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_leveler"))
        .args(args)
        .current_dir(root.join("repo"))
        .env("HOME", home)
        .env("LEVELER_HOME", home)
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

#[test]
fn backup_verify_restore_preflight_and_new_home_restore() {
    let root = scratch("backup");
    let home = root.join("home");
    let vault = root.join("vault");
    let state = root.join("state");
    let vault_s = vault.to_string_lossy().into_owned();
    let state_s = state.to_string_lossy().into_owned();
    let init = json(&leveler(
        &root,
        &home,
        &[
            "mindspace",
            "init",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--name",
            "R5",
            "--json",
        ],
    ));
    let space_id = init["space_id"].as_str().unwrap().to_owned();
    std::fs::remove_file(vault.join("Home.md")).unwrap();
    std::fs::create_dir_all(vault.join("03-Knowledge")).unwrap();
    std::fs::write(
        vault.join("03-Knowledge/r5-note.md"),
        "# R5 Note\n\nR5_BACKUP_TOKEN_7731 durable knowledge\n",
    )
    .unwrap();
    std::fs::write(root.join("doc.txt"), "R5_ASSET_TOKEN_9911 extracted text\n").unwrap();
    let doc_s = root.join("doc.txt").to_string_lossy().into_owned();
    json(&leveler(
        &root,
        &home,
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
    let imported = json(&leveler(
        &root,
        &home,
        &[
            "mindspace",
            "assets",
            "import",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            &doc_s,
            "--json",
        ],
    ));
    assert_eq!(imported["outcome"]["asset"]["parse_status"], "parsed");

    let created = json(&leveler(
        &root,
        &home,
        &[
            "mindspace",
            "backup",
            "create",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    let backup_id = created["backup_id"].as_str().unwrap().to_owned();
    assert!(backup_id.starts_with("bk_"));
    assert_eq!(created["manifest"]["space_id"], space_id);
    let listed = json(&leveler(
        &root,
        &home,
        &[
            "mindspace",
            "backup",
            "list",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert_eq!(listed.as_array().unwrap().len(), 1);
    let verified = json(&leveler(
        &root,
        &home,
        &[
            "mindspace",
            "backup",
            "verify",
            &backup_id,
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert_eq!(verified["valid"], true, "{verified}");
    assert_eq!(verified["state_space_present"], true);

    // Preflight-only restore into an empty new environment does not mutate it.
    let new_vault = root.join("restored-vault");
    let new_state = root.join("restored-state");
    let new_vault_s = new_vault.to_string_lossy().into_owned();
    let new_state_s = new_state.to_string_lossy().into_owned();
    let backup_root = state.join("backups").to_string_lossy().into_owned();
    let preflight = json(&leveler(
        &root,
        &home,
        &[
            "mindspace",
            "backup",
            "restore",
            &backup_id,
            "--vault",
            &new_vault_s,
            "--state",
            &new_state_s,
            "--backup-root",
            &backup_root,
            "--json",
        ],
    ));
    assert_eq!(preflight["ok"], true, "{preflight}");
    assert_eq!(preflight["post_backup_forget_unknown"], true);
    assert!(!new_vault.exists(), "preflight must not create the target");
    assert!(!new_state.exists());

    let restored = json(&leveler(
        &root,
        &home,
        &[
            "mindspace",
            "backup",
            "restore",
            &backup_id,
            "--vault",
            &new_vault_s,
            "--state",
            &new_state_s,
            "--backup-root",
            &backup_root,
            "--apply",
            "--json",
        ],
    ));
    assert_eq!(restored["space_id"], space_id);
    assert_eq!(restored["state_db_ok"], true);
    assert!(!new_vault.join("Home.md").exists());
    let reconciled = json(&leveler(
        &root,
        &home,
        &[
            "mindspace",
            "reconcile",
            "--vault",
            &new_vault_s,
            "--state",
            &new_state_s,
            "--json",
        ],
    ));
    assert_eq!(reconciled["unchanged"], 1, "{reconciled}");
    let search = json(&leveler(
        &root,
        &home,
        &[
            "mindspace",
            "search",
            "--vault",
            &new_vault_s,
            "--state",
            &new_state_s,
            "R5_BACKUP_TOKEN_7731",
            "--json",
        ],
    ));
    assert_eq!(search["results"].as_array().unwrap().len(), 1, "{search}");
    let asset_search = json(&leveler(
        &root,
        &home,
        &[
            "mindspace",
            "assets",
            "search",
            "--vault",
            &new_vault_s,
            "--state",
            &new_state_s,
            "R5_ASSET_TOKEN_9911",
            "--json",
        ],
    ));
    assert_eq!(
        asset_search["results"].as_array().unwrap().len(),
        1,
        "{asset_search}"
    );
}

#[test]
fn restore_cli_blocks_forget_revival_until_explicitly_allowed() {
    let root = scratch("forget");
    let home = root.join("home");
    let vault = root.join("vault");
    let state = root.join("state");
    let vault_s = vault.to_string_lossy().into_owned();
    let state_s = state.to_string_lossy().into_owned();
    json(&leveler(
        &root,
        &home,
        &[
            "mindspace",
            "init",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    std::fs::remove_file(vault.join("Home.md")).unwrap();
    std::fs::create_dir_all(vault.join("03-Knowledge")).unwrap();
    std::fs::write(
        vault.join("03-Knowledge/secret.md"),
        "# Secret\n\nFORGET_REVIVAL_TOKEN\n",
    )
    .unwrap();
    json(&leveler(
        &root,
        &home,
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
    let node = json(&leveler(
        &root,
        &home,
        &[
            "mindspace",
            "nodes",
            "show",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "03-Knowledge/secret.md",
            "--json",
        ],
    ));
    let created = json(&leveler(
        &root,
        &home,
        &[
            "mindspace",
            "backup",
            "create",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    let backup_id = created["backup_id"].as_str().unwrap().to_owned();
    json(&leveler(
        &root,
        &home,
        &[
            "mindspace",
            "forget",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "03-Knowledge/secret.md",
            "--hash",
            node["content_hash"].as_str().unwrap(),
            "--json",
        ],
    ));
    assert!(!vault.join("03-Knowledge/secret.md").exists());
    let blocked = leveler(
        &root,
        &home,
        &[
            "mindspace",
            "backup",
            "restore",
            &backup_id,
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--replace",
            "--json",
        ],
    );
    assert!(
        !blocked.status.success(),
        "forget revival must be blocked by default"
    );
    let out = String::from_utf8_lossy(&blocked.stdout);
    let err = String::from_utf8_lossy(&blocked.stderr);
    assert!(
        format!("{out}{err}").contains("revive"),
        "stdout={out} stderr={err}"
    );
    assert!(!vault.join("03-Knowledge/secret.md").exists());
    let allowed = json(&leveler(
        &root,
        &home,
        &[
            "mindspace",
            "backup",
            "restore",
            &backup_id,
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--replace",
            "--allow-forget-revival",
            "--apply",
            "--json",
        ],
    ));
    assert_eq!(allowed["forget_revival_overridden"], true);
    assert!(vault.join("03-Knowledge/secret.md").exists());
}

#[test]
fn cutover_preflight_apply_status_and_rollback_preserve_both_backends() {
    let root = scratch("cutover");
    let home = root.join("home");
    let vault = root.join("vault");
    let state = root.join("state");
    let vault_s = vault.to_string_lossy().into_owned();
    let state_s = state.to_string_lossy().into_owned();
    let init = json(&leveler(
        &root,
        &home,
        &[
            "mindspace",
            "init",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--name",
            "Cut",
            "--json",
        ],
    ));
    let space_id = init["space_id"].as_str().unwrap().to_owned();
    // A legacy memory sentinel must survive both transitions.
    std::fs::create_dir_all(home.join("memory")).unwrap();
    std::fs::write(home.join("memory/legacy.md"), "LEGACY_KEEP_TOKEN\n").unwrap();
    std::fs::write(
        home.join("config.toml"),
        format!(
            "# keep this comment\n[memory]\nrollout = \"active\"\n\n[mindspace]\nenabled = false\nvault_path = \"{}\"\nstate_path = \"{}\"\nspace_id = \"{}\"\n",
            vault_s, state_s, space_id
        ),
    )
    .unwrap();

    // Index missing: preflight must not be ok.
    let blocked = leveler(
        &root,
        &home,
        &["mindspace", "cutover", "preflight", "--json"],
    );
    assert!(!blocked.status.success());
    json(&leveler(
        &root,
        &home,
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
    let preflight = json(&leveler(
        &root,
        &home,
        &["mindspace", "cutover", "preflight", "--json"],
    ));
    assert_eq!(preflight["ok"], true, "{preflight}");
    assert_eq!(preflight["current_backend"], "disabled");

    let applied = json(&leveler(
        &root,
        &home,
        &["mindspace", "cutover", "apply", "--json"],
    ));
    assert_eq!(applied["status"], "applied");
    assert_eq!(applied["backend_from"], "disabled");
    assert_eq!(applied["backend_to"], "mindspace");
    assert_eq!(applied["legacy_data_preserved"], true);
    assert_eq!(applied["mindspace_data_preserved"], true);
    let config_text = std::fs::read_to_string(home.join("config.toml")).unwrap();
    assert!(config_text.contains("# keep this comment"));
    assert!(config_text.contains("enabled = true"));
    let status = json(&leveler(
        &root,
        &home,
        &["mindspace", "cutover", "status", "--json"],
    ));
    assert_eq!(status["backend"], "mindspace", "{status}");
    let again = json(&leveler(
        &root,
        &home,
        &["mindspace", "cutover", "apply", "--json"],
    ));
    assert_eq!(again["status"], "already_applied");

    let rolled = json(&leveler(
        &root,
        &home,
        &["mindspace", "cutover", "rollback", "--json"],
    ));
    assert_eq!(rolled["status"], "rolled_back");
    let status = json(&leveler(
        &root,
        &home,
        &["mindspace", "cutover", "status", "--json"],
    ));
    assert_eq!(status["backend"], "disabled", "{status}");
    assert_eq!(
        std::fs::read_to_string(home.join("memory/legacy.md")).unwrap(),
        "LEGACY_KEEP_TOKEN\n"
    );
    assert!(state.join("state.sqlite").is_file());
    assert!(state.join("cutover").read_dir().unwrap().count() >= 2);
}

#[test]
fn usage_command_reports_empty_ledger_without_creating_workspace_database() {
    let root = scratch("usage");
    let home = root.join("home");
    let out = json(&leveler(&root, &home, &["mindspace", "usage", "--json"]));
    assert_eq!(out["ledger_present"], false, "{out}");
    assert!(out["lanes"].as_array().unwrap().is_empty());
}

#[test]
fn memory_remember_fails_closed_until_space_is_initialized_then_writes_vault() {
    let root = scratch("memory-gate");
    let home = root.join("home");
    let vault = root.join("vault");
    let state = root.join("state");
    let vault_s = vault.to_string_lossy().into_owned();
    let state_s = state.to_string_lossy().into_owned();
    std::fs::write(
        home.join("config.toml"),
        format!(
            "[memory]\nrollout = \"active\"\n\n[mindspace]\nenabled = true\nvault_path = {:?}\nstate_path = {:?}\n",
            vault_s, state_s
        ),
    )
    .unwrap();
    // Enabled but uninitialized: explicit remember fails closed and writes no
    // hidden legacy store.
    let refused = leveler(&root, &home, &["memory", "remember", "LEGACY_GATE_NOTE"]);
    assert!(!refused.status.success(), "remember must fail closed");
    assert!(!home.join("memory").exists(), "no hidden legacy store");
    assert!(!vault.exists() && !state.exists());

    // Initialize the Space explicitly, then the same command writes a
    // `06-Memory/` Vault note.
    let init = json(&leveler(
        &root,
        &home,
        &[
            "mindspace",
            "init",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--name",
            "Gate",
            "--json",
        ],
    ));
    let space_id = init["space_id"].as_str().unwrap();
    assert!(space_id.starts_with("sp_"));
    // Bind the initialized Space in the effective configuration.
    std::fs::write(
        home.join("config.toml"),
        format!(
            "[memory]\nrollout = \"active\"\n\n[mindspace]\nenabled = true\nvault_path = {:?}\nstate_path = {:?}\nspace_id = {:?}\n",
            vault_s, state_s, space_id
        ),
    )
    .unwrap();
    let output = leveler(&root, &home, &["memory", "remember", "LEGACY_GATE_NOTE"]);
    assert!(
        output.status.success(),
        "remember failed after init\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("Saved to memory: 06-Memory/Preferences/"),
        "{stdout}"
    );
    let relative = stdout.split("Saved to memory: ").nth(1).unwrap().trim();
    let note = vault.join(relative);
    let text = std::fs::read_to_string(&note).unwrap();
    assert!(text.contains("LEGACY_GATE_NOTE"), "{text}");
    assert!(text.contains("mkp_type: memory"), "{text}");
    assert!(
        !home.join("memory").exists(),
        "no legacy hidden memory store is created"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn restore_recovers_after_process_termination_and_keeps_displaced_data() {
    use std::process::Stdio;

    let root = scratch("restore-kill");
    let home = root.join("home");
    let vault = root.join("vault");
    let state = root.join("state");
    let vault_s = vault.to_string_lossy().into_owned();
    let state_s = state.to_string_lossy().into_owned();
    json(&leveler(
        &root,
        &home,
        &[
            "mindspace",
            "init",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    std::fs::remove_file(vault.join("Home.md")).unwrap();
    std::fs::create_dir_all(vault.join("03-Knowledge")).unwrap();
    std::fs::write(
        vault.join("03-Knowledge/backup-note.md"),
        "# Backup Note\n\nR5_KILL_RESTORE_TOKEN_8842\n",
    )
    .unwrap();
    // A large binary payload widens the staging copy window so the test can
    // terminate the real restore process after it has started staging.
    let big = vault.join("04-Resources/big.bin");
    std::fs::create_dir_all(big.parent().unwrap()).unwrap();
    std::fs::write(&big, vec![0u8; 256 * 1024 * 1024]).unwrap();
    json(&leveler(
        &root,
        &home,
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
    let created = json(&leveler(
        &root,
        &home,
        &[
            "mindspace",
            "backup",
            "create",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    let backup_id = created["backup_id"].as_str().unwrap().to_owned();
    // Write newer data after the backup; restore must displace, never delete,
    // it even when the restore process is interrupted.
    std::fs::write(
        vault.join("03-Knowledge/after-backup.md"),
        "# After Backup\n\nnewer-user-data-must-survive\n",
    )
    .unwrap();
    json(&leveler(
        &root,
        &home,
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

    let mut child = Command::new(env!("CARGO_BIN_EXE_leveler"))
        .args([
            "mindspace",
            "backup",
            "restore",
            &backup_id,
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--replace",
            "--apply",
            "--json",
        ])
        .current_dir(root.join("repo"))
        .env("HOME", &home)
        .env("LEVELER_HOME", &home)
        .env("LEVELER_LANG", "en")
        .env("NO_COLOR", "1")
        .env_remove("LEVELER_CONFIG_DIR")
        .env_remove("DEEPSEEK_API_KEY")
        .env_remove("LEVELER_API_KEY")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn restore");
    let journal_prefix = ".r5-restore-journal-";
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let mut saw_journal = false;
    while std::time::Instant::now() < deadline {
        if let Ok(entries) = std::fs::read_dir(state.parent().unwrap())
            && entries.flatten().any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(journal_prefix)
            })
        {
            saw_journal = true;
            break;
        }
        if let Ok(Some(status)) = child.try_wait() {
            panic!("restore finished before it could be interrupted: {status}");
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(saw_journal, "restore never published its crash journal");
    child.kill().expect("kill restore process");
    let status = child.wait().expect("wait killed restore");
    assert!(!status.success(), "killed restore must not look successful");

    // The interrupted attempt must leave the target intact; recovery is
    // persisted and only the retry completes the swap.
    assert!(
        vault.join("03-Knowledge/after-backup.md").is_file(),
        "interrupted restore must not lose the pre-restore target"
    );
    assert!(vault.join("03-Knowledge/backup-note.md").is_file());

    let restored = json(&leveler(
        &root,
        &home,
        &[
            "mindspace",
            "backup",
            "restore",
            &backup_id,
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--replace",
            "--apply",
            "--json",
        ],
    ));
    assert_eq!(restored["state_db_ok"], true, "{restored}");
    assert!(
        !vault.join("03-Knowledge/after-backup.md").exists(),
        "restored Vault must match the backup"
    );
    let displaced_vault = restored["displaced_vault"]
        .as_str()
        .expect("displaced vault reported");
    assert!(
        Path::new(displaced_vault)
            .join("03-Knowledge/after-backup.md")
            .is_file(),
        "post-backup user data must survive in the displaced Vault"
    );
    assert!(vault.join("03-Knowledge/backup-note.md").is_file());
    assert!(vault.join("04-Resources/big.bin").is_file());
    json(&leveler(
        &root,
        &home,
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
    let search = json(&leveler(
        &root,
        &home,
        &[
            "mindspace",
            "search",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "R5_KILL_RESTORE_TOKEN_8842",
            "--json",
        ],
    ));
    assert_eq!(search["results"].as_array().unwrap().len(), 1, "{search}");
    let _ = std::fs::remove_dir_all(&root);
}
