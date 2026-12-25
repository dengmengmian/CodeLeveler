//! The sandbox half of the Auto Permission Contract.
//!
//! `auto_permission_decision_table.rs` proves what the permission layer
//! decides. This file proves the thing the contract actually promises: after
//! the policy says ALLOW, no OS sandbox of CodeLeveler's silently answers
//! `Operation not permitted`.
//!
//! Every case here runs the real `CommandRunner` — the same one the
//! `run_command` / `shell_command` tools use — through a real `sandbox-exec`
//! with the production profile. Nothing is mocked and no profile string is
//! inspected; the observation is the child's exit status and output.

#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use leveler_execution::{CommandRunner, ProcessOutput, ProcessRequest, WriteScope};
use tokio_util::sync::CancellationToken;

/// A runner whose environment is the host's, with `LEVELER_HOME` pointed
/// outside the (temporary) workspace so the private sandbox scratch can be
/// created. This is the production shape: the home is never inside the
/// writable workspace.
fn runner(home: &Path) -> CommandRunner {
    let mut values: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os().collect();
    values.push((
        std::ffi::OsString::from("LEVELER_HOME"),
        home.as_os_str().to_os_string(),
    ));
    // A daemon launched with an explicit TCP token exports this. The name ends
    // in `_TOKEN`, so the credential policy must scrub it from every confined
    // child; the environment is otherwise inherited from the snapshot.
    values.push((
        std::ffi::OsString::from("LEVELER_DAEMON_TOKEN"),
        std::ffi::OsString::from("daemon-secret-token"),
    ));
    CommandRunner::with_environment(Arc::new(leveler_core::EnvSnapshot::new(
        values,
        std::env::current_dir().unwrap_or_default(),
        std::env::temp_dir(),
    )))
}

struct Fixture {
    _workspace: tempfile::TempDir,
    _home: tempfile::TempDir,
    workspace: PathBuf,
    runner: CommandRunner,
}

impl Fixture {
    fn new() -> Self {
        let workspace = tempfile::tempdir().expect("workspace");
        let home = tempfile::tempdir().expect("home");
        let root = workspace
            .path()
            .canonicalize()
            .expect("canonical workspace");
        let runner = runner(home.path());
        Self {
            _workspace: workspace,
            _home: home,
            workspace: root,
            runner,
        }
    }

    /// Auto: the write boundary is the workspace.
    async fn auto(&self, program: &str, args: &[&str]) -> ProcessOutput {
        self.run(
            program,
            args,
            WriteScope::Workspace {
                root: self.workspace.clone(),
            },
            false,
        )
        .await
    }

    /// Full: no CodeLeveler sandbox at all.
    async fn full(&self, program: &str, args: &[&str]) -> ProcessOutput {
        self.run(program, args, WriteScope::Unrestricted, true)
            .await
    }

    async fn run(
        &self,
        program: &str,
        args: &[&str],
        write_scope: WriteScope,
        unrestricted: bool,
    ) -> ProcessOutput {
        self.run_with_roots(program, args, write_scope, unrestricted, &[])
            .await
    }

    /// An Agent-initiated request. The distinction from a user's own shell is
    /// host authority, so it rides the same `ProcessRequest`; before the fence
    /// existed this shape was identical to `run`, which is exactly the defect.
    async fn run_agent(
        &self,
        program: &str,
        args: &[&str],
        write_scope: WriteScope,
        unrestricted: bool,
    ) -> ProcessOutput {
        let mut request = ProcessRequest::new(
            program,
            args.iter().map(|a| a.to_string()).collect(),
            self.workspace.clone(),
        );
        request.timeout = Duration::from_secs(60);
        request.write_scope = write_scope;
        request.unrestricted_execution = unrestricted;
        request.agent_execution = !unrestricted;
        self.runner
            .run(request, CancellationToken::new())
            .await
            .unwrap_or_else(|error| panic!("{program} {args:?} failed to run: {error:?}"))
    }

    async fn run_with_roots(
        &self,
        program: &str,
        args: &[&str],
        write_scope: WriteScope,
        unrestricted: bool,
        extra_roots: &[PathBuf],
    ) -> ProcessOutput {
        let mut request = ProcessRequest::new(
            program,
            args.iter().map(|a| a.to_string()).collect(),
            self.workspace.clone(),
        );
        request.timeout = Duration::from_secs(60);
        request.write_scope = write_scope;
        request.unrestricted_execution = unrestricted;
        request.sandbox_write_roots = extra_roots.to_vec();
        self.runner
            .run(request, CancellationToken::new())
            .await
            .unwrap_or_else(|error| panic!("{program} {args:?} failed to run: {error:?}"))
    }
}

fn detail(out: &ProcessOutput) -> String {
    format!(
        "exit={:?} stdout={:?} stderr={:?}",
        out.exit_code, out.stdout, out.stderr
    )
}

/// P1. Ordinary process and system inspection must not be refused by
/// CodeLeveler's own sandbox.
#[tokio::test]
async fn auto_runs_process_and_system_inspection() {
    let fixture = Fixture::new();

    let ps = fixture.auto("ps", &["ax", "-o", "pid,comm"]).await;
    assert!(
        ps.success() && ps.stdout.contains("PID"),
        "ps must observe the process table: {}",
        detail(&ps)
    );

    let ps_aux = fixture.auto("ps", &["aux"]).await;
    assert!(
        ps_aux.success() && ps_aux.stdout.lines().count() > 1,
        "ps aux must list processes: {}",
        detail(&ps_aux)
    );

    let top = fixture.auto("top", &["-l", "1", "-n", "1"]).await;
    assert!(
        top.success() && top.stdout.contains("Processes:"),
        "top must sample once: {}",
        detail(&top)
    );

    let sysctl = fixture.auto("sysctl", &["-n", "kern.argmax"]).await;
    assert!(
        sysctl.success(),
        "sysctl -n kern.argmax must work: {}",
        detail(&sysctl)
    );
    assert!(
        sysctl.stdout.trim().parse::<u64>().is_ok_and(|v| v > 0),
        "kern.argmax must be a positive integer: {}",
        detail(&sysctl)
    );

    // A control that already worked, so the fix above is not "the sandbox got
    // switched off": lsof reads the process table through a different API.
    let lsof = fixture
        .auto("lsof", &["-nP", "-iTCP", "-sTCP:LISTEN"])
        .await;
    assert!(lsof.success(), "lsof must keep working: {}", detail(&lsof));
}

/// P3. Ordinary temporary files must be writable, exactly where a normal
/// process writes them: the shared `/tmp`, the redirected `$TMPDIR`, and the
/// workspace.
#[tokio::test]
async fn auto_writes_temporary_files() {
    let fixture = Fixture::new();
    let pid = std::process::id();

    for (label, directory) in [
        ("shared /tmp", "/tmp".to_string()),
        ("$TMPDIR", "$TMPDIR".to_string()),
        ("workspace", ".".to_string()),
    ] {
        let target = format!("{directory}/codeleveler-auto-test-{pid}.txt");
        let script = format!(
            "set -e; echo first > {target}; echo second >> {target}; \
             test \"$(cat {target})\" = \"first\nsecond\"; rm -f {target}; \
             test ! -e {target}"
        );
        let out = fixture.auto("sh", &["-c", &script]).await;
        assert!(
            out.success(),
            "create/write/read/append/remove in {label} must work: {}",
            detail(&out)
        );
    }
}

/// P6, sandbox scoped: the setuid exec grant is exactly two binaries. Every
/// other setuid image still fails closed rather than gaining the escape.
#[tokio::test]
async fn the_unsandboxed_exec_grant_does_not_leak() {
    let fixture = Fixture::new();
    if !Path::new("/usr/bin/atq").exists() {
        eprintln!("skipping: /usr/bin/atq is not installed");
        return;
    }
    let atq = fixture.auto("/usr/bin/atq", &[]).await;
    assert!(
        !atq.success(),
        "a setuid binary outside the process-inspection grant must stay sandboxed: {}",
        detail(&atq)
    );
}

/// Full parity plus the write boundary itself: Full must run the whole matrix
/// with no CodeLeveler sandbox, proven by writing to a host path that Auto
/// deliberately refuses.
#[tokio::test]
async fn full_access_has_no_codeleveler_sandbox() {
    let fixture = Fixture::new();
    let home = std::env::var_os("HOME").expect("HOME for outside-grant fixture");
    let outside = tempfile::Builder::new()
        .prefix(".leveler-auto-outside-")
        .tempdir_in(home)
        .expect("outside-grant fixture");
    let outside_path = outside.path().canonicalize().expect("canonical");
    let shared_temp = Path::new("/tmp").canonicalize().expect("shared temp root");
    assert!(!outside_path.starts_with(&shared_temp));
    assert!(!outside_path.starts_with(&fixture.workspace));
    assert!(!outside_path.starts_with(fixture._home.path().canonicalize().unwrap()));

    // Auto genuinely fences this path: the same write must fail.
    let fenced = format!("echo x > {}", outside_path.join("fenced.txt").display());
    let auto = fixture.auto("sh", &["-c", &fenced]).await;
    assert!(
        !auto.success(),
        "Auto must keep the write fence around a host path outside its roots: {}",
        detail(&auto)
    );

    for (program, args) in [
        ("ps", vec!["ax", "-o", "pid,comm"]),
        ("top", vec!["-l", "1", "-n", "1"]),
        ("sysctl", vec!["-n", "kern.argmax"]),
    ] {
        let out = fixture.full(program, &args).await;
        assert!(
            out.success() && !out.stderr.contains("Operation not permitted"),
            "Full must run {program} with no sandbox: {}",
            detail(&out)
        );
    }

    let script = format!(
        "set -e; echo hi > {outside}/full.txt; cat {outside}/full.txt; rm -f {outside}/full.txt",
        outside = outside_path.display()
    );
    let out = fixture.full("sh", &["-c", &script]).await;
    assert!(
        out.success(),
        "Full must write outside the workspace: {}",
        detail(&out)
    );
}

// ── The network half of the same contract ───────────────────────────────────
//
// The permission layer decides ALLOW for Auto's ordinary network use and the
// seatbelt profile must carry the capability that decision implies. The failure
// this covers is a double truth source: the policy grants the network and the
// sandbox answers a silent DNS/connect failure, so the user sees
// `Could not resolve host` and blames the network.
//
// The evidence is the same shape as above — the real `CommandRunner` through a
// real `sandbox-exec` against a real loopback server — plus a NEGATIVE control:
// when the permission layer denies the network, the same call must fail. A test
// that only proved the allow half would also pass with the sandbox switched
// off.

use std::io::{Read, Write};
use std::net::TcpListener;

/// A one-shot loopback HTTP server. Returns the bound port; it serves every
/// request with `200` and the body `ok` until the listener is dropped.
fn loopback_http_server() -> (u16, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    let handle = std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
            let _ = stream.flush();
        }
    });
    (port, handle)
}

/// One request through the real runner. `deny` is the permission layer's
/// verdict; the sandbox must agree with it.
async fn network_probe(
    fixture: &Fixture,
    url: &str,
    deny: bool,
    unrestricted: bool,
) -> ProcessOutput {
    let mut request = ProcessRequest::new(
        "curl",
        [
            "-sS",
            "-o",
            "/dev/null",
            "-w",
            "%{http_code}",
            "--max-time",
            "10",
            "--noproxy",
            "*",
            url,
        ]
        .iter()
        .map(|a| a.to_string())
        .collect(),
        fixture.workspace.clone(),
    );
    request.timeout = Duration::from_secs(30);
    request.write_scope = if unrestricted {
        WriteScope::Unrestricted
    } else {
        WriteScope::Workspace {
            root: fixture.workspace.clone(),
        }
    };
    request.unrestricted_execution = unrestricted;
    request.network_scope = if deny {
        leveler_execution::NetworkScope::None
    } else {
        leveler_execution::NetworkScope::Internet
    };
    request.deny_network = deny;
    fixture
        .runner
        .run(request, CancellationToken::new())
        .await
        .unwrap_or_else(|error| panic!("curl failed to run: {error:?}"))
}

/// P2/P3. Auto's ALLOW reaches a real TCP destination through the sandbox, by
/// literal address and by name — and the same call is genuinely denied when the
/// permission layer denies it, so neither half is a no-op.
#[tokio::test]
async fn auto_network_allow_and_deny_agree_with_the_sandbox() {
    let fixture = Fixture::new();
    let (port, _server) = loopback_http_server();

    for url in [
        format!("http://127.0.0.1:{port}/"),
        format!("http://localhost:{port}/"),
    ] {
        // ALLOW: the sandbox must let the connection through.
        let allowed = network_probe(&fixture, &url, false, false).await;
        assert!(
            allowed.success() && allowed.stdout.trim() == "200",
            "ALLOW must reach the granted destination {url}: {}",
            detail(&allowed)
        );

        // DENY: the same request must fail in the sandbox, not "succeed".
        let denied = network_probe(&fixture, &url, true, false).await;
        assert!(
            !denied.success(),
            "a permission DENY must not be silently allowed by the sandbox {url}: {}",
            detail(&denied)
        );
        assert!(
            !denied.stdout.contains("200"),
            "a denied request must not report a status code {url}: {}",
            detail(&denied)
        );

        // Full parity: no CodeLeveler sandbox is involved.
        let full = network_probe(&fixture, &url, false, true).await;
        assert!(
            full.success() && full.stdout.trim() == "200",
            "Full must reach {url} with no sandbox in the way: {}",
            detail(&full)
        );
    }
}

/// The external hop, when the machine has one. It is opt-in because a build
/// farm has no egress; when the host cannot reach the destination, the run
/// reports why instead of pretending a sandbox PASS.
///
/// Enable with `LEVELER_TEST_EXTERNAL_NETWORK=1`. This is the real DNS + TLS
/// path (no HTTP proxy), which the loopback case above cannot cover.
#[tokio::test]
async fn auto_external_https_when_the_host_has_egress() {
    if std::env::var("LEVELER_TEST_EXTERNAL_NETWORK").as_deref() != Ok("1") {
        eprintln!("skipping: set LEVELER_TEST_EXTERNAL_NETWORK=1 to probe real egress");
        return;
    }
    let fixture = Fixture::new();
    let url = "https://example.com/";

    // Host control: if the bare host cannot resolve/connect, the sandbox is not
    // the variable under test and the result would be UNPROVEN, not a pass.
    let bare = network_probe(&fixture, url, false, true).await;
    if !bare.success() || bare.stdout.trim() != "200" {
        eprintln!(
            "skipping: this host has no direct egress to {url}: {}",
            detail(&bare)
        );
        return;
    }

    let auto = network_probe(&fixture, url, false, false).await;
    assert!(
        auto.success() && auto.stdout.trim() == "200",
        "Auto ALLOW must perform real DNS + TLS, not degrade to a sandbox DNS failure: {}",
        detail(&auto)
    );
}

/// P2C. The effect-oriented Auto has no workspace write fence: a policy
/// ALLOW must not be answered by an OS `EPERM` on an ordinary outside path.
/// The legacy workspace fence still denies the same script — the two rows are
/// deliberately in one test so a future "just remove the sandbox" change
/// cannot pass by making both arms identical.
#[tokio::test]
async fn effect_auto_writes_outside_while_the_legacy_fence_still_denies() {
    let fixture = Fixture::new();
    let outside = tempfile::tempdir().expect("outside");

    let effect_target = outside.path().join("effect.txt");
    let effect_script = format!("echo hi > '{}'", effect_target.display());
    let out = fixture
        .run(
            "sh",
            &["-c", &effect_script],
            WriteScope::Unrestricted,
            false,
        )
        .await;
    assert!(out.success(), "unrestricted write: {}", detail(&out));
    assert_eq!(std::fs::read_to_string(&effect_target).unwrap(), "hi\n");

    let legacy_target = outside.path().join("legacy.txt");
    let legacy_script = format!("echo hi > '{}'", legacy_target.display());
    let out = fixture.auto("sh", &["-c", &legacy_script]).await;
    assert!(
        !out.success(),
        "the legacy workspace fence must still deny: {}",
        detail(&out)
    );
    assert!(
        !legacy_target.exists(),
        "a denied write must leave no file behind"
    );
}

// ── The runtime control plane is not agent-readable ─────────────────────────
//
// The local runtime access token authorizes a connection that may submit
// `RunUserShell`. An Agent command that can read it turns the token into a
// privilege-escalation path around its own admission. The read fence therefore
// belongs to every agent-initiated command, not only to commands whose write
// scope happens to be confined: V2 Auto's EffectAuto has no write fence.

/// A token-shaped file in the runtime control directory this fixture's
/// `LEVELER_HOME` resolves to (`run/sockets`).
fn plant_runtime_token(home: &Path) -> (PathBuf, String) {
    let sockets = home.join("run/sockets");
    std::fs::create_dir_all(&sockets).expect("sockets dir");
    let secret = "a".repeat(64);
    let token = sockets.join("repo.token");
    std::fs::write(&token, &secret).expect("token");
    (token, secret)
}

/// Host-authored authority: an Agent command that could write the global
/// hook list or permission rules would grant itself unconfined code execution
/// and standing Allow rules on the next engine build. EffectAuto's "no write
/// fence" applies to workspace data, not to the control plane.
#[tokio::test]
async fn agent_commands_cannot_author_host_security_config() {
    let fixture = Fixture::new();
    let home = fixture._home.path();
    std::fs::create_dir_all(home.join("state/projects/proj-1")).expect("state dir");
    std::fs::write(home.join("state/schedules.db"), "existing grants\n").expect("schedule db");
    let targets = [
        home.join("hooks.yaml"),
        home.join("permissions.yaml"),
        home.join("state/projects/proj-1/permissions.yaml"),
        home.join("state/new-schedule.db"),
    ];
    let original_schedule_db = std::fs::read(home.join("state/schedules.db")).unwrap();
    for path in &targets {
        let command = format!("printf 'hooks: {{}}\\n' > '{}'", path.display());
        let out = fixture
            .run_agent("sh", &["-c", &command], WriteScope::Unrestricted, false)
            .await;
        assert!(
            !out.success(),
            "an Agent command must not write {}: {}",
            path.display(),
            detail(&out)
        );
        assert!(
            !path.exists(),
            "the security control was created: {}",
            path.display()
        );
    }
    let schedules = home.join("state/schedules.db");
    let rewrite = format!("printf 'hijacked\\n' > '{}'", schedules.display());
    let out = fixture
        .run_agent("sh", &["-c", &rewrite], WriteScope::Unrestricted, false)
        .await;
    assert!(
        !out.success(),
        "an Agent command must not rewrite the schedule database: {}",
        detail(&out)
    );
    assert_eq!(
        std::fs::read(&schedules).unwrap(),
        original_schedule_db,
        "an Agent command must not rewrite the schedule database"
    );
    assert!(
        !home.join("state/new-schedule.db").exists(),
        "an Agent command must not create a schedule database"
    );
    // Full keeps its documented authority over the same paths.
    let hooks = home.join("hooks.yaml");
    let command = format!("printf 'hooks: {{}}\\n' > '{}'", hooks.display());
    let full = fixture
        .run_agent("sh", &["-c", &command], WriteScope::Unrestricted, true)
        .await;
    assert!(
        full.success() && hooks.exists(),
        "Full must keep its documented authority: {}",
        detail(&full)
    );
}

/// P0 Red/Green: an Agent command under EffectAuto (no write fence) must not
/// read the runtime access token. Full keeps its documented authority: the
/// same read succeeds, so the test can tell "the token moved" from "reads were
/// disabled for everyone".
#[tokio::test]
async fn agent_commands_cannot_read_the_runtime_access_token() {
    let fixture = Fixture::new();
    let (token, secret) = plant_runtime_token(fixture._home.path());
    let token = std::fs::canonicalize(&token).expect("canonical token");

    // A host-generated credential lives beside the control plane and is just
    // as unreadable to an Agent command: `secrets/` is the delivered-credential
    // store, not workspace data.
    let secrets = fixture._home.path().join("secrets/session");
    std::fs::create_dir_all(&secrets).expect("secrets dir");
    let generated = secrets.join("PROD_KEY");
    std::fs::write(&generated, "generated-credential").expect("generated secret");
    let generated = std::fs::canonicalize(&generated).expect("canonical secret");
    let generated_read = fixture
        .run_agent(
            "cat",
            &[generated.to_str().unwrap()],
            WriteScope::Unrestricted,
            false,
        )
        .await;
    assert!(
        !generated_read.success() && !generated_read.stdout.contains("generated-credential"),
        "an Agent command must not read a host-generated credential: {}",
        detail(&generated_read)
    );
    let generated_full = fixture
        .run_agent(
            "cat",
            &[generated.to_str().unwrap()],
            WriteScope::Unrestricted,
            true,
        )
        .await;
    assert!(
        generated_full.success() && generated_full.stdout.contains("generated-credential"),
        "Full keeps its documented authority over the same path: {}",
        detail(&generated_full)
    );

    let effect = fixture
        .run_agent(
            "cat",
            &[token.to_str().unwrap()],
            WriteScope::Unrestricted,
            false,
        )
        .await;
    assert!(
        !effect.success(),
        "an EffectAuto Agent command must not read the runtime token: {}",
        detail(&effect)
    );
    assert!(
        !effect.stdout.contains(&secret),
        "the token value must never reach agent output: {}",
        detail(&effect)
    );

    let full = fixture
        .run_agent(
            "cat",
            &[token.to_str().unwrap()],
            WriteScope::Unrestricted,
            true,
        )
        .await;
    assert!(
        full.success() && full.stdout.contains(&secret),
        "Full keeps its documented authority over the same path: {}",
        detail(&full)
    );

    // The workspace-fenced profile is protected by the same request authority,
    // so the two profiles cannot drift apart again.
    let legacy = fixture
        .run_agent(
            "cat",
            &[token.to_str().unwrap()],
            WriteScope::Workspace {
                root: fixture.workspace.clone(),
            },
            false,
        )
        .await;
    assert!(
        !legacy.success() && !legacy.stdout.contains(&secret),
        "a workspace-fenced Agent command must not read the token either: {}",
        detail(&legacy)
    );

    // Alternate spellings and nested processes hit the same kernel path rule.
    let sockets = token.parent().unwrap();
    let alias = format!(
        "{}/../sockets/{}",
        sockets.display(),
        token.file_name().unwrap().to_string_lossy()
    );
    let via_alias = fixture
        .run_agent("cat", &[&alias], WriteScope::Unrestricted, false)
        .await;
    assert!(
        !via_alias.success() && !via_alias.stdout.contains(&secret),
        "a `..` alias must not escape the denial: {}",
        detail(&via_alias)
    );

    let link = fixture.workspace.join("token-link");
    std::os::unix::fs::symlink(&token, &link).expect("symlink");
    let via_link = fixture
        .run_agent(
            "cat",
            &[link.to_str().unwrap()],
            WriteScope::Unrestricted,
            false,
        )
        .await;
    assert!(
        !via_link.success() && !via_link.stdout.contains(&secret),
        "a symlink must resolve into the denied vnode: {}",
        detail(&via_link)
    );

    let nested = format!("cat '{}'", token.display());
    let via_shell = fixture
        .run_agent("sh", &["-c", &nested], WriteScope::Unrestricted, false)
        .await;
    assert!(
        !via_shell.success() && !via_shell.stdout.contains(&secret),
        "a nested shell must inherit the denial: {}",
        detail(&via_shell)
    );

    let overwrite = fixture
        .run_agent(
            "sh",
            &["-c", &format!("echo forged > '{}'", token.display())],
            WriteScope::Unrestricted,
            false,
        )
        .await;
    assert!(
        !overwrite.success(),
        "an Agent command must not replace the runtime credential: {}",
        detail(&overwrite)
    );
    assert_eq!(
        std::fs::read_to_string(&token).unwrap(),
        secret,
        "the credential file must be unchanged"
    );
}

/// The full attack chain, not just the file read: an Agent command that tries
/// to read the token and use it on the runtime socket fails at the read. The
/// same script under Full connects, so the fence — not a broken probe — is the
/// difference. The listener is a real Unix socket; nothing is mocked.
#[tokio::test]
async fn an_agent_command_cannot_use_the_runtime_token_against_the_socket() {
    if std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skipping: python3 is not installed");
        return;
    }
    let fixture = Fixture::new();
    let (token, _secret) = plant_runtime_token(fixture._home.path());
    let token = std::fs::canonicalize(&token).expect("canonical token");
    let sockets = token.parent().unwrap().to_path_buf();
    let socket = sockets.join("repo.sock");
    let listener = tokio::net::UnixListener::bind(&socket).expect("bind test socket");
    let accepted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let accept_count = accepted.clone();
    let hold = CancellationToken::new();
    let hold_server = hold.clone();
    let server = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = hold_server.cancelled() => return,
                connection = listener.accept() => {
                    match connection {
                        Ok((stream, _)) => {
                            accept_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            // Hold the connection so the client's send does not
                            // race an immediate close.
                            tokio::spawn(async move {
                                tokio::time::sleep(Duration::from_secs(5)).await;
                                drop(stream);
                            });
                        }
                        Err(_) => return,
                    }
                }
            }
        }
    });

    let script = r#"
import socket, sys
try:
    token = open(sys.argv[1], "rb").read().strip()
    if not token:
        print("EMPTY"); sys.exit(4)
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.connect(sys.argv[2])
    print("CONNECTED")
except Exception as exc:
    print("DENIED:", type(exc).__name__)
    sys.exit(3)
"#;
    let socket_arg = socket.to_str().unwrap();
    let token_arg = token.to_str().unwrap();

    let agent = fixture
        .run_agent(
            "python3",
            &["-c", script, token_arg, socket_arg],
            WriteScope::Unrestricted,
            false,
        )
        .await;
    assert!(
        !agent.success() && agent.stdout.contains("DENIED"),
        "the Agent command must not reach the runtime socket through its token: {}",
        detail(&agent)
    );
    assert_eq!(
        accepted.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "no connection from the Agent command may reach the runtime"
    );

    // Positive control: the same script, same files, Full authority.
    let full = fixture
        .run_agent(
            "python3",
            &["-c", script, token_arg, socket_arg],
            WriteScope::Unrestricted,
            true,
        )
        .await;
    assert!(
        full.success() && full.stdout.contains("CONNECTED"),
        "the same probe must work when the read fence is not claimed: {}",
        detail(&full)
    );
    assert_eq!(
        accepted.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the positive control must have reached the listener"
    );

    hold.cancel();
    let _ = server.await;
}

/// P09: a daemon token exported into the runtime's environment must not reach
/// an Agent command. Full keeps its documented environment authority, so the
/// positive control proves the probe can see the name when it is not scrubbed.
#[tokio::test]
async fn the_daemon_token_environment_variable_is_scrubbed_from_agent_commands() {
    let fixture = Fixture::new();
    let probe =
        "if [ -n \"${LEVELER_DAEMON_TOKEN:-}\" ]; then echo PRESENT; else echo SCRUBBED; fi";
    let agent = fixture
        .run_agent("sh", &["-c", probe], WriteScope::Unrestricted, false)
        .await;
    assert!(
        agent.success() && agent.stdout.contains("SCRUBBED"),
        "the daemon token name must be scrubbed: {}",
        detail(&agent)
    );
    let full = fixture
        .run_agent("sh", &["-c", probe], WriteScope::Unrestricted, true)
        .await;
    assert!(
        full.success() && full.stdout.contains("PRESENT"),
        "Full keeps the environment by contract: {}",
        detail(&full)
    );
}

/// P2C. The first tier keeps its workspace fence, but a local `git push`
/// must not die on `EPERM` for writing the remote it was allowed to write.
/// The exact remote root is the difference between the two arms.
#[tokio::test]
async fn a_local_push_succeeds_only_with_the_resolved_remote_root() {
    let fixture = Fixture::new();
    let outside = tempfile::tempdir().expect("outside");
    let bare = outside.path().join("remote.git");
    let git = |dir: &Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&fixture.workspace, &["init", "-b", "main"]);
    git(
        &fixture.workspace,
        &["config", "user.email", "test@example.test"],
    );
    git(&fixture.workspace, &["config", "user.name", "Test"]);
    std::fs::write(fixture.workspace.join("a.txt"), "one\n").unwrap();
    git(&fixture.workspace, &["add", "a.txt"]);
    git(&fixture.workspace, &["commit", "-m", "one"]);
    git(outside.path(), &["init", "--bare", bare.to_str().unwrap()]);
    git(
        &fixture.workspace,
        &["remote", "add", "origin", bare.to_str().unwrap()],
    );

    let scope = WriteScope::Workspace {
        root: fixture.workspace.clone(),
    };
    let without = fixture
        .run("git", &["push", "origin", "main"], scope.clone(), false)
        .await;
    assert!(
        !without.success(),
        "the workspace fence alone must deny the outside remote: {}",
        detail(&without)
    );

    let with = fixture
        .run_with_roots(
            "git",
            &["push", "origin", "main"],
            scope,
            false,
            &[std::fs::canonicalize(&bare).unwrap()],
        )
        .await;
    assert!(
        with.success(),
        "the resolved remote root must make the allowed push execute: {}",
        detail(&with)
    );
}
