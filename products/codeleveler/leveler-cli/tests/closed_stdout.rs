//! Give the CLI an already closed reader without racing a fast writer.
#![cfg(unix)]

use std::process::Command;

#[test]
fn closed_reader_returns_a_pipeline_status_for_help_and_lists() {
    let root = tempfile::tempdir().unwrap();
    let mut mismatches = Vec::new();
    for args in [
        &["--help"][..],
        &["run", "--help"],
        &["skills", "list", "--json"],
        &["completions", "bash"],
    ] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let result = Command::new(env!("CARGO_BIN_EXE_leveler"))
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", root.path())
            .env("LEVELER_HOME", root.path().join(".leveler"))
            .current_dir(root.path())
            .args(args)
            .stdout(writer)
            .output()
            .unwrap();
        if result.status.code() != Some(141)
            || String::from_utf8_lossy(&result.stderr).contains("panicked")
        {
            mismatches.push((args, result.status, result.stderr));
        }
    }
    assert!(mismatches.is_empty(), "{mismatches:?}");
}
