use std::process::Command;

#[cfg(target_os = "macos")]
fn bundled_host() -> std::sync::Arc<cua_driver_sdk::CuaDriver> {
    use cua_driver_sdk::{
        ConfiguredDriverOptions, CuaDriver, PrivateWorkerOptions, RuntimeAuthorizationOptions,
        SessionPermissionMode,
    };

    CuaDriver::create_private_worker(PrivateWorkerOptions {
        binary_path: env!("CARGO_BIN_EXE_leveler-computer-use").into(),
        host_bundle_id: "com.codeleveler.companion".into(),
        startup_timeout_ms: None,
        shutdown_timeout_ms: None,
        configured_driver: ConfiguredDriverOptions {
            claude_code_compatibility: false,
            authorization: RuntimeAuthorizationOptions {
                allowed_modes: vec![SessionPermissionMode::Standard],
                compatibility_mode: SessionPermissionMode::Standard,
                compatibility_capability_manifest_path: None,
                compatibility_bounded_manifest_path: None,
                unrestricted_acknowledged: false,
                max_session_ttl_seconds: 3600,
                max_idle_ttl_seconds: 1800,
            },
        },
        environment: vec![],
        inherit_stderr: true,
    })
    .unwrap()
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn bundled_host_accepts_the_sdk_private_worker_protocol() {
    let driver = bundled_host();
    assert_ne!(driver.metadata().await.unwrap().pid, std::process::id());
    assert!(
        driver
            .list_tools_json()
            .await
            .unwrap()
            .contains("list_windows")
    );
    assert!(
        !driver
            .call_tool("check_permissions".into(), r#"{"prompt":false}"#.into())
            .await
            .unwrap()
            .is_error
    );
    driver.shutdown().await.unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn cancelling_a_queued_worker_action_preserves_the_host_without_dispatching_it() {
    use std::future::{Future, poll_fn};
    use std::task::Poll;

    let driver = bundled_host();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let (release, hold) = std::sync::mpsc::sync_channel(1);
        let occupying = tokio::task::spawn_blocking(move || hold.recv().unwrap());
        let mut action = Box::pin(driver.call_tool(
            "start_session".into(),
            r#"{"session":"cancelled-before-dispatch"}"#.into(),
        ));
        poll_fn(|cx| {
            assert!(action.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        drop(action);
        release.send(()).unwrap();
        occupying.await.unwrap();
        let sessions = driver.list_host_sessions_json().await.unwrap();
        assert!(
            !sessions.contains("cancelled-before-dispatch"),
            "{sessions}"
        );
        driver.shutdown().await.unwrap();
    });
}

#[cfg(target_os = "macos")]
#[test]
fn launch_injects_the_installed_stdio_server_for_only_the_new_agent() {
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().unwrap();
    let exe = env!("CARGO_BIN_EXE_leveler-computer-use");
    for client in ["codex", "claude"] {
        let launcher = root.path().join(client);
        std::fs::write(&launcher, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
        let result = Command::new(exe)
            .args(["launch", client, "--", "--help"])
            .current_dir(root.path())
            .env("PATH", root.path())
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let output = String::from_utf8(result.stdout).unwrap();
        let args: Vec<_> = output.lines().collect();
        if client == "codex" {
            assert_eq!(args.len(), 3);
            assert_eq!(args[0], "-c");
            assert_eq!(args[2], "--help");
            assert!(args[1].starts_with("mcp_servers.leveler-computer-use="));
            assert!(args[1].contains(exe));
            assert!(args[1].contains("\"mcp\""));
        } else {
            assert_eq!(args.len(), 3);
            assert_eq!(args[0], "--help");
            assert_eq!(args[1], "--mcp-config");
            let config: serde_json::Value = serde_json::from_str(args[2]).unwrap();
            assert_eq!(config["mcpServers"]["leveler-computer-use"]["command"], exe);
            assert_eq!(
                config["mcpServers"]["leveler-computer-use"]["args"],
                serde_json::json!(["mcp"])
            );
        }
    }
}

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

#[cfg(target_os = "macos")]
#[test]
fn bundled_desktop_host_owns_its_permission_checks() {
    let root = tempfile::tempdir().unwrap();
    let contents = root.path().join("Leveler Companion.app/Contents");
    let host = contents.join("MacOS/leveler-desktop-host");
    std::fs::create_dir_all(host.parent().unwrap()).unwrap();
    std::fs::write(
        contents.join("Info.plist"),
        include_str!("../../../domains/coding/leveler-os-helper/helper/macos/Info.plist"),
    )
    .unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_leveler-computer-use"), &host).unwrap();
    let result = Command::new(&host)
        .args(["call", "check_permissions", "{}"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    let source = &report["source"];
    assert_eq!(source["responsible_pid"], source["pid"]);
    assert_eq!(source["responsible_bundle_id"], "com.codeleveler.companion");
    let status = Command::new(host).arg("availability").output().unwrap();
    assert!(status.status.success());
    assert!(!String::from_utf8_lossy(&status.stdout).contains("process that launched"));
}

#[cfg(target_os = "macos")]
#[test]
fn permission_report_exposes_scope_fields_and_target_queries() {
    let exe = env!("CARGO_BIN_EXE_leveler-computer-use");
    let report = |args: &[&str]| -> std::process::Output {
        Command::new(exe)
            .args(["call", "check_permissions"])
            .arg(args.first().copied().unwrap_or("{}"))
            .arg("--raw")
            .output()
            .unwrap()
    };
    let out = report(&[r#"{"prompt":false}"#]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let sc = &value["structuredContent"];
    assert!(sc.get("accessibility_all_apps").is_some(), "{sc}");
    assert!(
        matches!(
            sc["accessibility_scope"].as_str(),
            Some("none" | "some_apps" | "all_apps" | "unknown")
        ),
        "{sc}"
    );
    assert!(sc["accessibility_fine_grained"].is_boolean(), "{sc}");

    let out = report(&[r#"{"prompt":false,"target_bundle_id":"com.apple.finder"}"#]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let sc = &value["structuredContent"];
    assert_eq!(sc["target_bundle_id"], "com.apple.finder");
    assert!(sc["target_accessibility"].is_boolean(), "{sc}");

    let inventory = Command::new(exe)
        .args(["list-tools", "--json"])
        .output()
        .unwrap();
    assert!(inventory.status.success());
    let inventory: serde_json::Value = serde_json::from_slice(&inventory.stdout).unwrap();
    let spec = inventory["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "check_permissions")
        .unwrap();
    let validator = jsonschema::validator_for(&spec["inputSchema"]).unwrap();
    assert!(validator.is_valid(&serde_json::json!({"target_bundle_id":"com.apple.finder"})));
    for bad in [".", ".bad", "no-dot", "com..app", "com.apple.", "com.-bad"] {
        let args = serde_json::json!({"prompt": false, "target_bundle_id": bad});
        assert!(!validator.is_valid(&args), "{args}");
        assert!(!report(&[&args.to_string()]).status.success(), "{args}");
    }

    // Malformed target identifiers are refused at the tool boundary.
    let out = report(&[r#"{"prompt":false,"target_bundle_id":"../bad"}"#]);
    assert!(!out.status.success(), "malformed target must fail closed");
}

#[cfg(target_os = "macos")]
#[test]
fn permission_guide_localizes_both_steps_and_completion() {
    use platform_macos::permissions::guide::{GuideStep, for_app};
    for (step, title) in [
        (GuideStep::Accessibility, "使用鼠标和键盘"),
        (GuideStep::ScreenRecording, "查看屏幕"),
        (GuideStep::Done, "设置完成"),
    ] {
        assert_eq!(step.localized(false), step.copy());
        let text = for_app(step.localized(true).title, "Leveler Companion");
        assert!(text.contains(title) && text.contains("Leveler Companion"));
    }
}

#[cfg(target_os = "macos")]
#[test]
fn standalone_install_uses_companion_for_mcp_and_desktop_calls() {
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let cli = bin.join("leveler-computer-use");
    std::fs::copy(env!("CARGO_BIN_EXE_leveler-computer-use"), &cli).unwrap();
    let host = root
        .path()
        .join("Applications/Leveler Companion.app/Contents/MacOS/leveler-desktop-host");
    std::fs::create_dir_all(host.parent().unwrap()).unwrap();
    std::fs::hard_link(&cli, &host).unwrap();
    let run = |args: &[&str]| {
        let result = Command::new(&cli)
            .env("HOME", root.path())
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()
    };
    let expected = host.canonicalize().unwrap();
    assert_eq!(
        run(&["mcp-config"])["mcpServers"]["leveler-computer-use"]["command"],
        expected.to_str().unwrap()
    );
    assert_eq!(
        run(&["call", "check_permissions", "{}"])["source"]["executable"],
        expected.to_str().unwrap()
    );
}

#[cfg(target_os = "macos")]
#[test]
fn recording_host_rejects_invalid_targets_before_capture() {
    use std::io::Write;
    use std::process::Stdio;
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("never.mp4");
    let mut child = Command::new(env!("CARGO_BIN_EXE_leveler-computer-use"))
        .arg("__record")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        child.stdin.as_mut().unwrap(),
        "{}",
        serde_json::json!({"target":{"window":{"id":0,"pid":1}},"output":output,"max_seconds":2})
    )
    .unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(
        String::from_utf8_lossy(&result.stdout).contains("invalid recording target"),
        "{result:?}"
    );
    assert!(!output.exists());
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "requires an interactive macOS session and Screen Recording access"]
async fn visible_agent_cursor_has_a_separately_filterable_accent() {
    let dir = tempfile::tempdir().unwrap();
    let probe = dir.path().join("probe");
    assert!(
        Command::new("swiftc")
            .args(["tests/cursor_layers.swift", "-o"])
            .arg(&probe)
            .status()
            .unwrap()
            .success()
    );
    let driver = bundled_host();
    let pid = driver.metadata().await.unwrap().pid;
    let reply = driver
        .call_tool(
            "move_cursor".into(),
            r#"{"x":240,"y":240,"session":"color-check"}"#.into(),
        )
        .await
        .unwrap();
    assert!(!reply.is_error, "{:?}", reply.text);
    tokio::time::sleep(std::time::Duration::from_millis(950)).await;
    let check = Command::new(probe).arg(pid.to_string()).output().unwrap();
    driver.shutdown().await.unwrap();
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stdout).to_string()
            + &String::from_utf8_lossy(&check.stderr)
    );
}
