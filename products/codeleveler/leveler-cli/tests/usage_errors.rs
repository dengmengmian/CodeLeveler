//! A usage mistake is not an execution failure.
//!
//! Both are the user's problem to fix, but a script has to tell them apart:
//! "you typed a flag wrong, fix your command line" is retryable-differently from
//! "the run failed". clap already answers 2 for its own rejections; the checks
//! this crate performs after parsing must agree, or the same class of mistake
//! reports differently depending on where it was caught.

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

/// clap's own rejection is the reference answer: a usage error is 2.
#[test]
fn a_flag_clap_rejects_exits_2() {
    let home = scratch();
    let out = leveler(home.path(), &["run", "--nope", "task"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
}

/// The checks this crate runs after parsing reject the same kind of mistake,
/// so they must report the same way.
#[test]
fn a_channel_the_crate_rejects_also_exits_2() {
    let home = scratch();
    for args in [
        &["run", "--control-channel", "invalid", "task"][..],
        &["run", "--approval-channel", "invalid", "task"],
        &["run", "--control-channel", "jsonl", "task"],
        &["run", "--task-file", "t", "positional"],
    ] {
        let out = leveler(home.path(), args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?} is a usage error and must exit 2: {out:?}"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !stderr.contains("panicked"),
            "{args:?} must not panic: {stderr}"
        );
    }
}

/// An actual execution failure keeps exiting 1 — the fix must not swallow that
/// distinction either.
#[test]
fn an_execution_failure_still_exits_1() {
    let home = scratch();
    // No provider is configured in a fresh home, so the run fails for a reason
    // that is not the command line.
    let out = leveler(home.path(), &["run", "hello"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
}

#[test]
fn run_rejects_invalid_combinations_before_execution() {
    let home = scratch();
    for args in [
        &["run"][..],
        &["run", "--resume", "missing", "--model", "mock/m"],
        &["run", "--parallel", "2", "--push", "task"],
        &["run", "--collaboration", "invalid", "task"],
    ] {
        assert_eq!(
            leveler(home.path(), args).status.code(),
            Some(2),
            "{args:?}"
        );
    }
}
