use std::process::Command;
#[test]
fn independent_process_requires_no_product_configuration() {
    let exe = env!("CARGO_BIN_EXE_leveler-computer-use");
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        Command::new(exe)
            .env("HOME", dir.path())
            .env_remove("LEVELER_HOME")
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap()
    };
    assert_eq!(
        String::from_utf8(run(&["--version"]).stdout)
            .unwrap()
            .trim(),
        concat!("leveler-computer-use ", env!("CARGO_PKG_VERSION"))
    );
    for args in [
        &["mcp", "--pid", "0"],
        &["mcp", "--pid", "-1"],
        &["call", "click", "[]"],
    ] {
        assert!(!run(args).status.success());
    }
    assert!(run(&["list-tools"]).status.success());
    assert!(!dir.path().join(".leveler").exists());
}

#[cfg(unix)]
#[test]
fn stopping_recording_does_not_require_desktop_input() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join(".leveler-computer-use"), b"unavailable").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_leveler-computer-use"))
        .args(["call", "--raw", "stop_recording"])
        .env("HOME", home.path())
        .env("CUA_DRIVER_RS_HOME", home.path())
        .output()
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(body["structuredContent"]["recording"], false, "{body}");
    assert!(result.status.success());
}

#[cfg(unix)]
#[test]
fn non_desktop_writes_and_reads_do_not_take_the_desktop_input_lock() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join(".leveler-computer-use"), b"unavailable").unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_leveler-computer-use"))
            .args(args)
            .env("HOME", home.path())
            .env("CUA_DRIVER_RS_HOME", home.path())
            .output()
            .unwrap()
    };
    // A configuration write and a read are not physical desktop input and
    // must not wait on (or fail because of) the input lock.
    let config = run(&["call", "--raw", "set_config", r#"{"cursor.float":"off"}"#]);
    assert!(
        config.status.success(),
        "{}",
        String::from_utf8_lossy(&config.stdout)
    );
    let config: serde_json::Value = serde_json::from_slice(&config.stdout).unwrap();
    assert!(config["structuredContent"].is_object(), "{config}");
    let read = run(&["call", "--raw", "get_config"]);
    assert!(read.status.success());
    // Desktop input tools still take the lock; a broken lock path fails
    // closed before any input can be delivered.
    for args in [
        vec![
            "call",
            "--raw",
            "click",
            r#"{"scope":"desktop","x":5,"y":5}"#,
        ],
        vec![
            "call",
            "--raw",
            "run_steps",
            r#"{"steps":[{"tool":"press_key","key":"escape"}]}"#,
        ],
    ] {
        let refused = run(&args);
        assert!(!refused.status.success(), "{args:?}");
        let stream = if refused.stdout.is_empty() {
            &refused.stderr
        } else {
            &refused.stdout
        };
        let stderr = String::from_utf8_lossy(stream);
        let line = stderr
            .lines()
            .find(|line| line.trim_start().starts_with('{'))
            .unwrap_or_else(|| panic!("no JSON error for {args:?}: {stderr}"));
        let body: serde_json::Value = serde_json::from_str(line).unwrap();
        assert!(
            body["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("desktop lock")),
            "{body}"
        );
    }
}

#[test]
fn inspect_and_call_local_tools_from_a_clean_home() {
    let exe = env!("CARGO_BIN_EXE_leveler-computer-use");
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        Command::new(exe)
            .env("HOME", dir.path())
            .env("CUA_DRIVER_RS_HOME", dir.path())
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap()
    };
    let list = String::from_utf8(run(&["list-tools"]).stdout).unwrap();
    assert!(
        list.lines().any(|l| l.starts_with("get_config: ")),
        "{:.120}",
        list
    );
    let detail = run(&["describe", "get_config"]);
    assert!(detail.status.success());
    let description = String::from_utf8(detail.stdout).unwrap();
    let schema: serde_json::Value =
        serde_json::from_str(description.split_once("input_schema:\n").unwrap().1).unwrap();
    let inventory: serde_json::Value =
        serde_json::from_slice(&run(&["list-tools", "--json"]).stdout).unwrap();
    let entry = inventory["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "get_config")
        .unwrap();
    assert_eq!(schema, entry["inputSchema"]);
    assert_eq!(run(&["describe", "missing_tool"]).status.code(), Some(64));
    let config: serde_json::Value = serde_json::from_slice(&run(&["mcp-config"]).stdout).unwrap();
    let server = &config["mcpServers"]["leveler-computer-use"];
    assert_eq!(server["args"], serde_json::json!(["mcp"]));
    assert_eq!(
        std::fs::canonicalize(server["command"].as_str().unwrap()).unwrap(),
        std::fs::canonicalize(exe).unwrap()
    );
    let raw: serde_json::Value =
        serde_json::from_slice(&run(&["call", "--raw", "get_config"]).stdout).unwrap();
    let direct: serde_json::Value = serde_json::from_slice(&run(&["get_config"]).stdout).unwrap();
    assert!(direct.is_object());
    assert_eq!(raw["structuredContent"], direct);
    let text = run(&["call", "--text", "get_guide", r#"{"topic":"menus"}"#]);
    assert!(text.status.success() && !text.stdout.is_empty());
    for invalid in [
        &["call", "--text", "--raw", "get_config"],
        &["call", "get_config", "{}", "{}"],
    ] {
        assert!(!run(invalid).status.success());
    }
    assert!(!dir.path().join(".leveler").exists());
}
