//! `--json` promises a machine-readable stream, including when the thing asked
//! for is not there.
//!
//! `sessions show <unknown> --json` used to print `! No session `x`.` to stdout:
//! colour-decorated prose in the middle of what a consumer parses as JSON. The
//! exit status already said "failed"; the output had to say it in the same
//! language the rest of the stream uses.

use std::path::Path;
use std::process::{Command, Output};

fn leveler(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_leveler"))
        .args(args)
        .current_dir(home)
        .env("HOME", home)
        .env("LEVELER_HOME", home.join(".leveler"))
        .env("NO_COLOR", "1")
        .output()
        .expect("spawn leveler")
}

fn scratch() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::create_dir_all(dir.path().join(".leveler")).unwrap();
    dir
}

/// A `--json` command that fails must keep stdout free of prose, and say what
/// went wrong in structured form.
#[test]
fn a_missing_session_under_json_reports_structured_error() {
    let home = scratch();
    let out = leveler(
        home.path(),
        &["sessions", "show", "no-such-session", "--json"],
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");

    let stdout = String::from_utf8_lossy(&out.stdout);
    for line in stdout.lines().filter(|l| !l.trim().is_empty()) {
        serde_json::from_str::<serde_json::Value>(line)
            .unwrap_or_else(|error| panic!("every stdout line must be JSON ({error}): {line:?}"));
    }

    // The failure is reported on the structured channel, in the shape the other
    // JSON commands already use.
    let stderr = String::from_utf8_lossy(&out.stderr);
    let document: serde_json::Value = serde_json::from_str(stderr.trim())
        .unwrap_or_else(|error| panic!("stderr must be one JSON document ({error}): {stderr:?}"));
    assert_eq!(document["type"], "error", "{document}");
    assert!(
        document["message"]
            .as_str()
            .unwrap_or_default()
            .contains("no-such-session"),
        "the message must name what was missing: {document}"
    );
}

/// The human path is unchanged: no `--json` still gets the readable line.
#[test]
fn a_missing_session_without_json_still_reads_as_prose() {
    let home = scratch();
    let out = leveler(home.path(), &["sessions", "show", "no-such-session"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("no-such-session"),
        "the human message must name the session: {stdout}"
    );
    assert!(
        !stdout.trim_start().starts_with('{'),
        "without --json the output stays prose: {stdout}"
    );
}

/// `memory show` had the same defect as `sessions show`: a missing note under
/// `--json` produced an `error:` prose line instead of a document.
#[test]
fn a_missing_memory_note_under_json_reports_structured_error() {
    let home = scratch();
    let out = leveler(home.path(), &["memory", "show", "no-such-note", "--json"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.trim().is_empty(),
        "a failed --json call must not write prose to stdout: {stdout:?}"
    );

    let stderr = String::from_utf8_lossy(&out.stderr);
    let document: serde_json::Value = serde_json::from_str(stderr.trim())
        .unwrap_or_else(|error| panic!("stderr must be JSON ({error}): {stderr:?}"));
    assert_eq!(document["type"], "error", "{document}");
}

#[test]
fn invalid_memory_path_and_unavailable_vault_are_distinct() {
    let home = scratch();
    for (path, code) in [
        ("README.md", "invalid_path"),
        ("06-Memory/Preferences/missing.md", "unavailable"),
    ] {
        let out = leveler(home.path(), &["memory", "show", path, "--json"]);
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        let doc: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(doc["code"], code, "{doc}");
    }
}
