//! An Agent command must not silently run unsandboxed when the Linux sandbox
//! launcher is unavailable. EffectAuto has an unrestricted write scope but
//! still promises to hide the runtime control/credential paths.
#![cfg(target_os = "linux")]

use std::ffi::OsString;
use std::sync::Arc;
use std::time::Duration;

use leveler_execution::{CommandRunner, ProcessError, ProcessRequest, WriteScope};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn effect_auto_agent_command_refuses_without_sandbox_launcher() {
    let home = tempfile::tempdir().expect("home");
    let workspace = tempfile::tempdir().expect("workspace");
    let empty_path = tempfile::tempdir().expect("empty PATH dir");
    let secrets = home.path().join("secrets");
    std::fs::create_dir_all(&secrets).expect("secrets dir");
    std::fs::write(secrets.join("server-tokens.json"), "SECRET-CANARY-R4").expect("token");

    let mut values: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    for (name, value) in [
        ("HOME", home.path().as_os_str()),
        ("LEVELER_HOME", home.path().as_os_str()),
        ("PATH", empty_path.path().as_os_str()),
        ("TMPDIR", workspace.path().as_os_str()),
    ] {
        values.retain(|(key, _)| key != name);
        values.push((OsString::from(name), value.to_os_string()));
    }
    let environment = Arc::new(leveler_core::EnvSnapshot::new(
        values,
        workspace.path().to_path_buf(),
        workspace.path().to_path_buf(),
    ));
    let runner = CommandRunner::with_environment(environment);
    let mut request = ProcessRequest::new(
        "/bin/sh",
        vec![
            "-c".to_string(),
            "echo AGENT_RAN; /bin/cat \"$LEVELER_HOME/secrets/server-tokens.json\"".to_string(),
        ],
        workspace.path().to_path_buf(),
    );
    request.timeout = Duration::from_secs(10);
    request.write_scope = WriteScope::Unrestricted;
    request.agent_execution = true;

    match runner.run(request, CancellationToken::new()).await {
        Ok(output) => panic!(
            "Agent command ran without the Linux sandbox launcher: stdout={:?} stderr={:?}",
            output.stdout, output.stderr
        ),
        Err(ProcessError::SandboxPolicy(reason)) => {
            assert!(
                reason.contains("bwrap") || reason.contains("sandbox launcher"),
                "refusal must name the missing sandbox launcher: {reason}"
            );
        }
        Err(other) => panic!("expected a SandboxPolicy refusal, got {other:?}"),
    }
}

#[tokio::test]
async fn confined_non_agent_command_refuses_without_sandbox_launcher() {
    let home = tempfile::tempdir().expect("home");
    let workspace = tempfile::tempdir().expect("workspace");
    let empty_path = tempfile::tempdir().expect("empty PATH dir");
    let mut values: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    for (name, value) in [
        ("HOME", home.path().as_os_str()),
        ("LEVELER_HOME", home.path().as_os_str()),
        ("PATH", empty_path.path().as_os_str()),
        ("TMPDIR", workspace.path().as_os_str()),
    ] {
        values.retain(|(key, _)| key != name);
        values.push((OsString::from(name), value.to_os_string()));
    }
    let environment = Arc::new(leveler_core::EnvSnapshot::new(
        values,
        workspace.path().to_path_buf(),
        workspace.path().to_path_buf(),
    ));
    let runner = CommandRunner::with_environment(environment);
    let mut request = ProcessRequest::new(
        "/bin/sh",
        vec!["-c".into(), "echo CONFINED_RAN".into()],
        workspace.path().to_path_buf(),
    );
    request.timeout = Duration::from_secs(10);
    request.write_scope = WriteScope::Workspace {
        root: workspace.path().to_path_buf(),
    };
    assert!(
        matches!(
            runner.run(request, CancellationToken::new()).await,
            Err(ProcessError::SandboxPolicy(reason))
                if reason.contains("bwrap") || reason.contains("sandbox launcher")
        ),
        "a write-confined command without bwrap must fail closed"
    );
}

#[tokio::test]
async fn user_owned_shell_still_runs_without_agent_sandbox_launcher() {
    let home = tempfile::tempdir().expect("home");
    let workspace = tempfile::tempdir().expect("workspace");
    let empty_path = tempfile::tempdir().expect("empty PATH dir");
    let mut values: Vec<(OsString, OsString)> = std::env::vars_os().collect();
    for (name, value) in [
        ("HOME", home.path().as_os_str()),
        ("LEVELER_HOME", home.path().as_os_str()),
        ("PATH", empty_path.path().as_os_str()),
        ("TMPDIR", workspace.path().as_os_str()),
    ] {
        values.retain(|(key, _)| key != name);
        values.push((OsString::from(name), value.to_os_string()));
    }
    let environment = Arc::new(leveler_core::EnvSnapshot::new(
        values,
        workspace.path().to_path_buf(),
        workspace.path().to_path_buf(),
    ));
    let runner = CommandRunner::with_environment(environment);
    let mut request = ProcessRequest::new(
        "/bin/sh",
        vec!["-c".into(), "echo USER_SHELL_OK".into()],
        workspace.path().to_path_buf(),
    );
    request.timeout = Duration::from_secs(10);
    request.write_scope = WriteScope::Unrestricted;
    // The person's own command is not an Agent command and does not require
    // the Agent sandbox launcher.
    request.agent_execution = false;
    let output = runner
        .run(request, CancellationToken::new())
        .await
        .expect("user shell must still run");
    assert_eq!(output.exit_code, Some(0));
    assert!(output.stdout.contains("USER_SHELL_OK"));
}
