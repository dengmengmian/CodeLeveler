//! `leveler mindspace assets` process-level contracts over the real binary.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

fn scratch(name: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "lvl-mindspace-assets-{}-{n}-{name}",
        std::process::id()
    ));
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

#[test]
fn assets_import_show_search_verify_retry_and_forget_cli_contract() {
    let root = scratch("assets");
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
            "Asset CLI",
            "--json",
        ],
    ));
    assert!(init["space_id"].as_str().unwrap().starts_with("sp_"));

    let source = root.join("source/部署说明.txt");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    let bytes = "第一段 部署窗口 2026-12-22 ALPHA_CLI_TOKEN\n第二段 回滚 BETA_CLI_TOKEN\n";
    std::fs::write(&source, bytes).unwrap();
    let source_s = source.to_string_lossy().into_owned();

    let imported = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "import",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            &source_s,
            "--json",
        ],
    ));
    let asset = &imported["outcome"]["asset"];
    let asset_id = asset["asset_id"].as_str().unwrap().to_owned();
    let hash = asset["content_hash"].as_str().unwrap().to_owned();
    assert!(asset_id.starts_with("ast_"));
    assert_eq!(asset["parse_status"], "parsed", "{imported}");
    assert_eq!(hash.len(), 64);
    assert!(
        hash.bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    );
    let stored = vault.join(asset["storage_path"].as_str().unwrap());
    assert_eq!(std::fs::read(&stored).unwrap(), bytes.as_bytes());

    let listed = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "list",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert_eq!(listed["total"], 1, "{listed}");
    assert_eq!(listed["items"][0]["asset_id"], asset_id);

    let shown = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "show",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            &asset_id,
            "--json",
        ],
    ));
    assert_eq!(shown["available"], true);
    assert_eq!(shown["chunks"][0]["page_number"], serde_json::Value::Null);
    assert!(shown["chunks"][0]["locator"].is_object());

    let searched = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "search",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "ALPHA_CLI_TOKEN",
            "--json",
        ],
    ));
    assert_eq!(
        searched["results"].as_array().unwrap().len(),
        1,
        "{searched}"
    );
    assert_eq!(searched["results"][0]["asset_id"], asset_id);
    assert_eq!(searched["results"][0]["locator"]["line_start"], 1);

    let status = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "status",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "--json",
        ],
    ));
    assert_eq!(status["assets"], 1, "{status}");
    assert_eq!(status["index_asset_rows"], 1, "{status}");

    let verified = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "verify",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            &asset_id,
            "--json",
        ],
    ));
    assert_eq!(verified["ok"], true, "{verified}");

    let retried = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "retry",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            &asset_id,
            "--json",
        ],
    ));
    assert_eq!(retried["parse_status"], "parsed", "{retried}");

    let forgot = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "forget",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            &asset_id,
            "--hash",
            &hash,
            "--json",
        ],
    ));
    assert_eq!(forgot["status"], "completed", "{forgot}");
    assert_eq!(forgot["original_removed"], true);
    assert!(!stored.exists());
    let after = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "search",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "ALPHA_CLI_TOKEN",
            "--json",
        ],
    ));
    assert!(after["results"].as_array().unwrap().is_empty());

    // Forgotten content cannot be imported again.
    let again = leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "import",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            &source_s,
            "--json",
        ],
    );
    assert!(!again.status.success(), "re-import should fail");
    let stderr = String::from_utf8_lossy(&again.stderr);
    assert!(stderr.contains("forgotten"), "{stderr}");
}

#[test]
fn assets_help_lists_subcommands_and_external_reference_flow() {
    let root = scratch("help");
    let output = leveler(&root, &["mindspace", "assets", "--help"]);
    assert_success(&output);
    let help = String::from_utf8_lossy(&output.stdout);
    for command in [
        "list", "show", "import", "search", "status", "retry", "extract", "forget", "verify",
    ] {
        assert!(help.contains(command), "help omits `{command}`:\n{help}");
    }
    let vault = root.join("vault");
    let state = root.join("state");
    let vault_s = vault.to_string_lossy().into_owned();
    let state_s = state.to_string_lossy().into_owned();
    json(&leveler(
        &root,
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
    let external = root.join("external/ref.txt");
    std::fs::create_dir_all(external.parent().unwrap()).unwrap();
    std::fs::write(&external, "external CLI content GAMMA_CLI_TOKEN\n").unwrap();
    let imported = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "import",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            &external.to_string_lossy(),
            "--reference-only",
            "--json",
        ],
    ));
    let asset_id = imported["outcome"]["asset"]["asset_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(imported["outcome"]["asset"]["storage_kind"], "external");
    assert!(!vault.join("04-Resources/Assets").exists());
    let extracted = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "extract",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            &asset_id,
            "--json",
        ],
    ));
    assert_eq!(extracted["parse_status"], "parsed", "{extracted}");
    let searched = json(&leveler(
        &root,
        &[
            "mindspace",
            "assets",
            "search",
            "--vault",
            &vault_s,
            "--state",
            &state_s,
            "GAMMA_CLI_TOKEN",
            "--json",
        ],
    ));
    assert_eq!(
        searched["results"].as_array().unwrap().len(),
        1,
        "{searched}"
    );
}
