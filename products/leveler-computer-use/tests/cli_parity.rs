use std::io::Write;
use std::process::{Command, Stdio};

fn run(args: &[&str]) -> std::process::Output {
    let home = tempfile::tempdir().unwrap();
    Command::new(env!("CARGO_BIN_EXE_leveler-computer-use"))
        .args(args)
        .env("HOME", home.path())
        .env("CUA_DRIVER_RS_HOME", home.path())
        .env_remove("CUA_DRIVER_EMBEDDED")
        .env_remove("CUA_DRIVER_MCP_ENVELOPES")
        .env_remove("CUA_DRIVER_HOST_BUNDLE_ID")
        .current_dir(home.path())
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn mcp_accepts_upstream_surface_combinations() {
    for args in [
        &["mcp", "--legacy-mcp", "--text-only"][..],
        &["mcp", "--direct", "--legacy-mcp", "--text-only"],
        &["mcp", "--live"],
        &["mcp", "--foreground"],
    ] {
        let output = run(args);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{args:?}: {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn mcp_usage_errors_exit_64_like_upstream() {
    for args in [
        &["mcp", "--pid", "0"][..],
        &["mcp", "--pid", "-1"],
        &["mcp", "--pid", "2147483648"],
        &["mcp", "--pid"],
        &["mcp", "--direct", "--legacy-mcp", "--foreground"],
        &["mcp", "--bogus"],
        &["mcp", "--direct", "--pid", "5", "--text-only"],
        &["mcp", "--packed", "--text-only"],
        &["mcp", "--packed", "--legacy-mcp"],
        &["mcp", "--no-overlay", "--pid", "5"],
        &["mcp", "--grant", "existing-profile"],
    ] {
        let output = run(args);
        assert_eq!(
            output.status.code(),
            Some(64),
            "{args:?}: {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn call_reads_json_from_stdin_when_positional_is_omitted() {
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_leveler-computer-use"))
        .args(["call", "--raw", "get_guide"])
        .env("HOME", home.path())
        .env("CUA_DRIVER_RS_HOME", home.path())
        .current_dir(home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"topic":"menus"}"#)
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let body: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let text = body["content"][0]["text"].as_str().unwrap_or("");
    assert!(text.contains("guide: menus ("), "{text:.160}");
}

#[test]
fn malformed_positional_json_exits_2() {
    let output = run(&["call", "get_guide", "{bad"]);
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn mcp_and_call_help_exit_zero() {
    for args in [
        &["mcp", "--help"][..],
        &["call", "--help"],
        &["list-tools", "--help"],
    ] {
        let output = run(args);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{args:?}: {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!output.stdout.is_empty(), "{args:?}");
    }
}

#[test]
fn embedded_and_envelope_environment_modes_fail_closed() {
    for (variable, value, args) in [
        ("CUA_DRIVER_EMBEDDED", "1", &["mcp", "--legacy-mcp"][..]),
        ("CUA_DRIVER_MCP_ENVELOPES", "1", &["mcp", "--legacy-mcp"]),
        (
            "CUA_DRIVER_MCP_ENVELOPES",
            "maybe",
            &["mcp", "--legacy-mcp"],
        ),
    ] {
        let home = tempfile::tempdir().unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_leveler-computer-use"))
            .args(args)
            .env(variable, value)
            .env("HOME", home.path())
            .env("CUA_DRIVER_RS_HOME", home.path())
            .current_dir(home.path())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "{variable}={value} must fail closed"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("not supported") || stderr.contains("must be 0 or 1"),
            "{variable}={value}: {stderr}"
        );
    }
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_leveler-computer-use"))
        .args(["mcp", "--legacy-mcp"])
        .env("CUA_DRIVER_MCP_ENVELOPES", "0")
        .env("HOME", home.path())
        .env("CUA_DRIVER_RS_HOME", home.path())
        .current_dir(home.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn any_tool_name_works_as_a_direct_shorthand() {
    let output = run(&["get_guide", r#"{"topic":"menus"}"#]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("guide: menus ("));
}

#[cfg(unix)]
#[test]
fn a_finite_cli_reader_closing_early_does_not_panic() {
    use std::io::Read;
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_leveler-computer-use"))
        .args(["call", "--raw", "get_guide", r#"{"topic":"menus"}"#])
        .env("HOME", home.path())
        .env("CUA_DRIVER_RS_HOME", home.path())
        .current_dir(home.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut head = [0u8; 64];
    stdout.read_exact(&mut head).unwrap();
    drop(stdout);
    let output = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("panicked"),
        "broken pipe panicked: {stderr}"
    );
    assert_eq!(output.status.code(), Some(141), "{stderr}");
}
