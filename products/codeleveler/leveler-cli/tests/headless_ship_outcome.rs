//! What `leveler run --output jsonl` reports when delivery fails partway.
//!
//! A run that edits files and then ships them can fail AFTER the local commit
//! already happened: the work is on disk and in history, but the push was
//! refused. For a machine consumer that is the difference between "nothing was
//! done" and "the commit exists, only the remote copy is missing", and the
//! event stream has to be able to say which.
//!
//! These tests drive the real binary against a scripted loopback provider and a
//! real local git repository with a real bare remote. Nothing leaves the machine
//! and no remote host is contacted: `origin` is a filesystem path.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A loopback OpenAI-wire server that makes one `edit` call, then answers.
///
/// The point is a DETERMINISTIC stop under the normal completion contract: the
/// tool is real, the file change is real, and none of it depends on a live model.
struct ScriptedProvider {
    port: u16,
}

impl ScriptedProvider {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                // One request per connection: enough for this script, and it
                // cannot block on keep-alive framing.
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut content_length = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let trimmed = line.trim_end();
                    if trimmed.is_empty() {
                        break;
                    }
                    if let Some(value) =
                        trimmed.to_ascii_lowercase().strip_prefix("content-length:")
                    {
                        content_length = value.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; content_length];
                if content_length > 0 {
                    use std::io::Read;
                    let _ = reader.read_exact(&mut body);
                }
                let parsed: serde_json::Value =
                    serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
                let has_tool_result = parsed
                    .get("messages")
                    .and_then(|m| m.as_array())
                    .is_some_and(|msgs| {
                        msgs.iter()
                            .any(|m| m.get("role").and_then(|r| r.as_str()) == Some("tool"))
                    });

                let chunks = if has_tool_result {
                    vec![
                        serde_json::json!({"choices":[{"delta":{"content":"Changed v1 to v2."}}]}),
                        serde_json::json!({"choices":[{"delta":{},"finish_reason":"stop"}]}),
                    ]
                } else {
                    let args = serde_json::json!({
                        "path": "app.rs",
                        "old_text": "println!(\"v1\");",
                        "new_text": "println!(\"v2\");",
                    })
                    .to_string();
                    vec![
                        serde_json::json!({"choices":[{"delta":{"tool_calls":[{
                            "index":0,"id":"call_1","type":"function",
                            "function":{"name":"edit","arguments":args}
                        }]}}]}),
                        serde_json::json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
                    ]
                };

                let mut out = String::new();
                out.push_str("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n");
                for chunk in chunks {
                    out.push_str(&format!("data: {chunk}\n\n"));
                }
                out.push_str("data: [DONE]\n\n");
                let _ = stream.write_all(out.as_bytes());
                let _ = stream.flush();
            }
        });
        Self { port }
    }
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_AUTHOR_NAME", "CLI-001 Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "CLI-001 Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .output()
        .expect("run git");
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
    .trim()
    .to_string()
}

struct Fixture {
    _root: tempfile::TempDir,
    home: PathBuf,
    repo: PathBuf,
    remote: PathBuf,
    seed_head: String,
}

/// A tracked file with one commit, a local bare remote, and a home that points
/// at the scripted provider. `remote_is_real` selects the control or failure leg.
fn fixture(provider: &ScriptedProvider, remote_is_real: bool) -> Fixture {
    let root = tempfile::TempDir::new().expect("temp root");
    let home = root.path().join("home");
    let repo = root.path().join("repo");
    let remote = if remote_is_real {
        root.path().join("bare.git")
    } else {
        // A path that cannot be a git remote: it does not exist.
        root.path().join("no-such-remote")
    };
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&repo).unwrap();

    git(&repo, &["init", "-q"]);
    std::fs::write(
        repo.join("app.rs"),
        "fn main() {\n    println!(\"v1\");\n}\n",
    )
    .unwrap();
    git(&repo, &["add", "app.rs"]);
    git(&repo, &["commit", "-qm", "seed"]);
    let seed_head = git(&repo, &["rev-parse", "HEAD"]);

    if remote_is_real {
        std::fs::create_dir_all(&remote).unwrap();
        git(&remote, &["init", "-q", "--bare"]);
        assert!(
            git(
                &repo,
                &["push", remote.to_str().unwrap(), "HEAD:refs/heads/base"]
            )
            .contains("base")
        );
    }
    git(
        &repo,
        &["remote", "add", "origin", &remote.display().to_string()],
    );

    std::fs::write(
        home.join("config.toml"),
        format!(
            "default_model = \"mock/m\"\n\n\
             [providers.mock]\nprotocol = \"openai_chat\"\nbase_url = \"http://127.0.0.1:{}\"\n\n\
             [models.\"mock/m\"]\nprovider = \"mock\"\nmodel_id = \"m\"\n\
             context_window = 20000\nmax_output_tokens = 2000\n",
            provider.port
        ),
    )
    .unwrap();

    Fixture {
        _root: root,
        home,
        repo,
        remote,
        seed_head,
    }
}

fn run_ship(fixture: &Fixture, flag: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_leveler"))
        .arg("--repo")
        .arg(&fixture.repo)
        .args([
            "run",
            "--output",
            "jsonl",
            "--permission",
            "full-access",
            "--auto-approve",
            flag,
            "--",
            "change app.rs println v1 to v2",
        ])
        .env("HOME", &fixture.home)
        .env("LEVELER_HOME", &fixture.home)
        .env("LEVELER_LOG", "warn")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_AUTHOR_NAME", "CLI-001 Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "CLI-001 Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .output()
        .expect("spawn leveler")
}

/// Parse every line strictly: a line that is not JSON is a contract violation,
/// so it must fail the test rather than be skipped.
fn strict_events(stdout: &[u8]) -> Vec<serde_json::Value> {
    let mut events = Vec::new();
    for line in String::from_utf8_lossy(stdout).lines() {
        if line.trim().is_empty() {
            continue;
        }
        let value: serde_json::Value = serde_json::from_str(line)
            .unwrap_or_else(|error| panic!("stdout line is not JSON ({error}): {line}"));
        events.push(value);
    }
    events
}

fn shipping_event(events: &[serde_json::Value]) -> &serde_json::Value {
    events
        .iter()
        .find(|e| {
            matches!(
                e.get("type").and_then(|t| t.as_str()),
                Some("shipping_completed" | "shipping_failed")
            )
        })
        .expect("the run must report a delivery event")
}

/// Control leg: the commit and the push both happen, and the run says so.
#[test]
fn a_successful_ship_reports_what_it_did_and_ends_with_session_completed() {
    let provider = ScriptedProvider::start();
    let fixture = fixture(&provider, true);
    let out = run_ship(&fixture, "--push");
    let events = strict_events(&out.stdout);

    assert_eq!(
        out.status.code(),
        Some(0),
        "a successful run exits 0; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let shipping = shipping_event(&events);
    assert_eq!(shipping["type"], "shipping_completed", "{shipping}");
    assert_eq!(shipping["committed"], true, "{shipping}");
    assert_eq!(shipping["pushed"], true, "{shipping}");

    // The event must describe the commit that actually exists, not a claim.
    let head = git(&fixture.repo, &["rev-parse", "HEAD"]);
    assert_ne!(head, fixture.seed_head, "the run must really commit");
    assert_eq!(
        shipping["commit_sha"].as_str(),
        Some(head.as_str()),
        "the reported sha must be the real one"
    );
    let pushed = git(&fixture.remote, &["show-ref"]);
    assert!(
        pushed.contains(&head),
        "the bare remote must really hold that commit: {pushed}"
    );

    // Compatibility: the stream still ends with exactly one session_completed.
    let completed = events
        .iter()
        .filter(|e| e.get("type").and_then(|t| t.as_str()) == Some("session_completed"))
        .count();
    assert_eq!(completed, 1, "exactly one terminal event");
    assert_eq!(
        events.last().unwrap()["type"],
        "session_completed",
        "existing consumers treat the last event as the terminal one"
    );
}

/// Failure leg: the commit happened, the push did not.
///
/// The consumer must be able to tell those apart from the event alone. Today
/// `shipping_failed` carries only an `error` string, so a machine reader cannot
/// know that the work IS committed — it has to assume nothing happened.
#[test]
fn a_failed_push_still_reports_the_commit_that_already_landed() {
    let provider = ScriptedProvider::start();
    let fixture = fixture(&provider, false);
    let out = run_ship(&fixture, "--push");
    let events = strict_events(&out.stdout);

    // The failure is real: exit 1, and the local commit did land.
    assert_eq!(
        out.status.code(),
        Some(1),
        "a failed ship exits 1; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let head = git(&fixture.repo, &["rev-parse", "HEAD"]);
    assert_ne!(head, fixture.seed_head, "the run really committed locally");

    let shipping = shipping_event(&events);
    assert_eq!(shipping["type"], "shipping_failed", "{shipping}");
    assert!(shipping["error"].is_string(), "{shipping}");

    // The defect: the partial success is nowhere in the event.
    assert_eq!(
        shipping["committed"],
        serde_json::json!(true),
        "the commit already exists and the event must say so: {shipping}"
    );
    assert_eq!(
        shipping["commit_sha"].as_str(),
        Some(head.as_str()),
        "the committed sha must survive the push failure: {shipping}"
    );
    assert_eq!(
        shipping["pushed"],
        serde_json::json!(false),
        "the push did not happen: {shipping}"
    );

    // Whichever way the terminal event ends up, the stream stays parseable and
    // keeps its existing terminator.
    assert_eq!(
        events.last().unwrap()["type"],
        "session_completed",
        "the terminal event must stay session_completed"
    );
}

#[test]
fn unrelated_staged_content_never_leaves_the_machine() {
    let provider = ScriptedProvider::start();
    let f = fixture(&provider, true);
    std::fs::write(f.repo.join("other.txt"), "unrelated").unwrap();
    git(&f.repo, &["add", "other.txt"]);
    let before = git(&f.repo, &["ls-files", "--stage", "other.txt"]);
    let out = run_ship(&f, "--push");
    assert_eq!(git(&f.repo, &["ls-files", "--stage", "other.txt"]), before);
    assert_eq!(
        git(&f.repo, &["diff", "--cached", "--name-only"]),
        "other.txt"
    );
    assert!(
        !git(&f.remote, &["rev-list", "--objects", "--all"]).contains("other.txt"),
        "{out:?}"
    );
}

#[test]
fn unpublished_history_never_reaches_a_new_branch() {
    let provider = ScriptedProvider::start();
    let f = fixture(&provider, true);
    std::fs::write(f.repo.join("private.txt"), "local only").unwrap();
    git(&f.repo, &["add", "private.txt"]);
    git(&f.repo, &["commit", "-qm", "local"]);
    let local = git(&f.repo, &["rev-parse", "HEAD"]);
    let out = run_ship(&f, "--push");
    assert!(
        !out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let remote_objects = git(&f.remote, &["rev-list", "--all"]);
    assert!(
        !remote_objects.contains(&local),
        "private commit was published:\n{remote_objects}"
    );
    let events = strict_events(&out.stdout);
    let ship = shipping_event(&events);
    let error = ship["error"].as_str().unwrap_or("");
    assert!(
        error.contains("local_history_not_published"),
        "the refusal must name unpublished history, not a generic failure: {ship}"
    );
    assert_eq!(ship["push_status"], "skipped", "{ship}");
    assert_eq!(ship["committed"], true, "{ship}");
    let head = git(&f.repo, &["rev-parse", "HEAD"]);
    assert!(
        !remote_objects.contains(&head),
        "the agent commit was published with the private parent:\n{remote_objects}"
    );
}

#[cfg(unix)]
#[test]
fn explicit_remote_rejection_is_a_confirmed_failure() {
    use std::os::unix::fs::PermissionsExt;
    let provider = ScriptedProvider::start();
    let f = fixture(&provider, true);
    let hook = f.remote.join("hooks/pre-receive");
    std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = run_ship(&f, "--push");
    let events = strict_events(&out.stdout);
    let ship = shipping_event(&events);
    assert_eq!(ship["push_status"], "failed", "{ship}");
    assert_eq!(ship["pushed"], false);
    assert_eq!(ship["committed"], true);
    assert_eq!(events.last().unwrap()["exit_code"], 1);
    assert_eq!(out.status.code(), Some(1));
}
