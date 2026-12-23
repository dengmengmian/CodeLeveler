//! Opt-in recording through the same registry the product uses. Only a
//! nonactivating, process-owned test window may serve as a capture target.
#![cfg(target_os = "macos")]

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use leveler_execution::Workspace;
use leveler_tools::{
    Capabilities, CapabilityPacks, PermissionProfile, ToolContext, ToolOutput, ToolRegistry,
    model_surface,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

async fn record(
    registry: &ToolRegistry,
    owner: &ToolContext,
    args: Value,
    token: &CancellationToken,
) -> ToolOutput {
    registry
        .execute("computer_record", args, owner.clone(), token.clone())
        .await
        .unwrap()
}

fn check_frames(path: &Path) {
    let sample = Command::new("ffmpeg")
        .args(["-v", "error", "-xerror", "-i"])
        .arg(path)
        .args([
            "-vf",
            "scale=1:1",
            "-pix_fmt",
            "rgb24",
            "-f",
            "rawvideo",
            "-",
        ])
        .output()
        .unwrap();
    assert!(
        sample.status.success(),
        "{}",
        String::from_utf8_lossy(&sample.stderr)
    );
    let frames: Vec<_> = sample.stdout.chunks_exact(3).collect();
    eprintln!(
        "decoded {} frames, first {:?}, last {:?}",
        frames.len(),
        frames.first(),
        frames.last()
    );
    assert!(
        frames
            .first()
            .is_some_and(|rgb| rgb[0] > 200 && rgb[2] < 50)
    );
    assert!(frames.last().is_some_and(|rgb| rgb[0] < 50 && rgb[2] > 200));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires macOS 15+, screen recording permission, Swift and ffmpeg; captures only the fixture window"]
async fn window_recording_through_the_model_surface() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    std::fs::create_dir(&root).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../capabilities/leveler-cua/tests/recording_window.swift");
    let fixture = dir.path().join("recording-window");
    assert!(
        Command::new("swiftc")
            .arg(source)
            .arg("-o")
            .arg(&fixture)
            .status()
            .unwrap()
            .success()
    );
    let mut app = Command::new(fixture)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut id = String::new();
    BufReader::new(app.stdout.take().unwrap())
        .read_line(&mut id)
        .unwrap();
    let window = id.trim().parse::<u64>().unwrap();
    let pid = app.id();
    let mut computer = leveler_cua::ComputerUse::new();
    if let Some(host) = std::env::var_os("LEVELER_CUA_TEST_HOST") {
        computer = computer.with_host_executable(host.into());
    }
    let registry = model_surface(
        CapabilityPacks {
            computer_use: true,
            ..CapabilityPacks::NONE
        },
        &Capabilities::in_process(Arc::new(leveler_core::environment().clone()))
            .with_computer_use(Arc::new(computer)),
    );
    let owner = ToolContext::new(Workspace::new(&root).unwrap(), PermissionProfile::Assisted)
        .with_session_scope("test-session")
        .with_writer_scope("test-writer");
    let token = CancellationToken::new();
    let start = |path: &str| json!({"action":"start","window":window,"pid":pid,"path":path,"max_seconds":20});
    let control = |action: &str, id: &str| json!({"action":action,"recording_id":id});
    let observe = || {
        registry.execute(
            "computer_observe",
            json!({"action":"windows","app":pid.to_string()}),
            owner.clone(),
            token.clone(),
        )
    };
    let windows = observe().await.unwrap();
    assert!(
        !windows.is_error && windows.content.contains(&format!("id={window} pid={pid} ")),
        "{}",
        windows.content
    );
    let restricted = owner.clone().with_role_read_only(true);
    let denied = record(&registry, &restricted, start("readonly.mp4"), &token).await;
    assert!(denied.is_error, "read-only role: {}", denied.content);
    assert!(!root.join("readonly.mp4").exists());
    let mut wrong = start("wrong-owner.mp4");
    wrong["pid"] = json!(std::process::id());
    let denied = record(&registry, &owner, wrong, &token).await;
    assert!(denied.is_error, "wrong PID: {}", denied.content);
    assert_eq!(denied.metadata["recording_effect"], "rejected");
    assert!(!root.join("wrong-owner.mp4").exists());
    let existing = root.join("existing.mp4");
    std::fs::write(&existing, b"original").unwrap();
    for path in ["existing.mp4", "../outside.mp4"] {
        let denied = record(&registry, &owner, start(path), &token).await;
        assert!(denied.is_error, "{path}: {}", denied.content);
    }
    assert_eq!(std::fs::read(&existing).unwrap(), b"original");
    assert!(!dir.path().join("outside.mp4").exists());
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let refused = record(&registry, &owner, start("pre-cancel.mp4"), &cancelled).await;
    assert!(refused.is_error && refused.content.contains("cancel"));
    assert!(!root.join("pre-cancel.mp4").exists());

    let file = "test movie.mp4";
    let mut holder = owner.clone();
    let lease = Arc::new(());
    let weak = Arc::downgrade(&lease);
    holder.execution.output_lease = Some((std::fs::canonicalize(&root).unwrap().join(file), lease));
    let changed = record(&registry, &holder, start("changed.mp4"), &token).await;
    assert!(changed.is_error && !root.join("changed.mp4").exists());
    let started = record(&registry, &holder, start(file), &token).await;
    drop(holder);
    assert!(weak.upgrade().is_some(), "worker lost the output lease");
    assert!(!started.is_error, "{}", started.content);
    assert_eq!(started.metadata["recording_effect"], "executed");
    let data = &started.metadata["recording"];
    assert_eq!(data["state"], "recording");
    assert!(data["path"].is_null());
    let id = data["recording_id"].as_str().unwrap();
    assert!(!root.join(file).exists());
    let recorder = (registry.get("computer_record").unwrap().as_ref() as &dyn std::any::Any)
        .downcast_ref::<leveler_tools::tools::ComputerRecordTool>()
        .unwrap();
    assert!(!recorder.owns_control(&start("new.mp4"), &owner));
    for action in ["status", "stop", "cancel"] {
        assert!(recorder.owns_control(&control(action, id), &owner));
        for (context, key) in [
            (owner.clone().with_session_scope("other"), id),
            (owner.clone().with_writer_scope("other"), id),
            (owner.clone(), "wrong-id"),
        ] {
            assert!(!recorder.owns_control(&control(action, key), &context));
            let denied = record(&registry, &context, control(action, key), &token).await;
            assert!(
                denied.is_error && denied.metadata == json!({"recording_effect":"rejected"}),
                "{}",
                denied.content
            );
            assert!(!denied.content.contains(file));
        }
    }
    let busy = record(&registry, &owner, start("duplicate.mp4"), &token).await;
    assert!(busy.is_error);
    // Exercise a real parallel observation while preserving both colors
    // long enough to appear on the captured timeline.
    let (windows, running) = tokio::join!(
        observe(),
        record(&registry, &owner, control("status", id), &token)
    );
    assert!(
        windows
            .unwrap()
            .content
            .contains(&format!("id={window} pid={pid} "))
    );
    assert_eq!(running.metadata["recording"]["state"], "recording");
    tokio::time::sleep(Duration::from_secs(1)).await;
    writeln!(app.stdin.as_mut().unwrap(), "blue").unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let stopped = record(&registry, &owner, control("stop", id), &token).await;
    eprintln!("stop {}", stopped.content);
    assert!(!stopped.is_error);
    assert!(
        weak.upgrade().is_none(),
        "completed worker retained the output lease"
    );
    let data = &stopped.metadata["recording"];
    assert_eq!(data["state"], "completed");
    assert_eq!(data["target"], json!({"window":{"id":window,"pid":pid}}));
    assert_eq!(data["format"], "mp4");
    assert!(data["duration_ms"].as_u64().unwrap() >= 1000);
    assert_eq!(data["path"], file);
    assert_eq!(data["finalized"], true);
    assert_eq!(data["bytes"], root.join(file).metadata().unwrap().len());
    assert_eq!(stopped.metadata["modified_files"], json!([file]));
    assert_eq!(stopped.metadata["recording_effect"], "published");
    for action in ["status", "stop", "cancel"] {
        let later = record(&registry, &owner, control(action, id), &token).await;
        assert_eq!(later.metadata["recording"], *data);
        assert_eq!(later.metadata["recording_effect"], "executed");
        assert!(
            later.metadata.get("modified_files").is_none(),
            "{action} counted an old publication again"
        );
    }
    check_frames(&root.join(file));

    for explicit in [true, false] {
        let turn = CancellationToken::new();
        let started = record(&registry, &owner, start("cancel.mp4"), &turn).await;
        assert!(!started.is_error, "{}", started.content);
        let next = started.metadata["recording"]["recording_id"]
            .as_str()
            .unwrap();
        assert_ne!(id, next);
        assert!(!recorder.owns_control(&control("stop", id), &owner));
        assert!(
            record(&registry, &owner, control("stop", id), &token)
                .await
                .is_error
        );
        if explicit {
            let stopped = record(&registry, &owner, control("cancel", next), &token).await;
            assert_eq!(stopped.metadata["recording"]["state"], "cancelled");
        } else {
            turn.cancel();
            let late = record(&registry, &owner, control("stop", next), &token).await;
            assert_eq!(late.metadata["recording"]["state"], "cancelled");
        }
        tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                let status = record(&registry, &owner, control("status", next), &token).await;
                assert!(!status.is_error, "{}", status.content);
                if status.metadata["recording"]["state"] == "cancelled" {
                    assert!(status.metadata["recording"]["path"].is_null());
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("cancellation did not settle");
        assert!(!root.join("cancel.mp4").exists());
    }
    let mut limited = start("limit.mp4");
    limited["max_seconds"] = json!(1);
    let short = record(&registry, &owner, limited, &token).await;
    let limited_id = short.metadata["recording"]["recording_id"]
        .as_str()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        while !root.join("limit.mp4").exists() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("auto-stop did not publish");
    let missed = record(&registry, &owner, start("replacement.mp4"), &token).await;
    assert!(
        missed.is_error,
        "an unreported automatic publication was discarded"
    );
    for other in [
        owner.clone().with_session_scope("other"),
        owner.clone().with_writer_scope("other"),
    ] {
        assert!(recorder.settle_turn(&other).await.unwrap().is_none());
    }
    let published = recorder
        .settle_turn(&owner)
        .await
        .unwrap()
        .expect("turn missed an unpolled publication");
    assert!(recorder.settle_turn(&owner).await.unwrap().is_none());
    let later = record(&registry, &owner, control("status", limited_id), &token).await;
    assert!(later.metadata.get("modified_files").is_none());
    assert_eq!(published.metadata["recording_effect"], "published");
    assert_eq!(published.metadata["modified_files"], json!(["limit.mp4"]));
    for user in [true, false] {
        let started = record(&registry, &owner, start("active.mp4"), &token).await;
        let id = started.metadata["recording"]["recording_id"]
            .as_str()
            .unwrap();
        assert!(
            recorder
                .activity(&owner.clone().with_session_scope("other"), id)
                .await
                .is_none()
        );
        assert!(recorder.activity(&owner, "wrong").await.is_none());
        let activity = recorder.activity(&owner, id).await.unwrap();
        if user {
            activity.cancel.cancel();
        } else {
            let terminal = recorder.settle_turn(&owner).await.unwrap().unwrap();
            assert_eq!(terminal.metadata["recording"]["state"], "cancelled");
        }
        // The native finalization callback has a 12s bound, and the owner
        // waits up to 20s. Keep the observer deadline outside both bounds.
        let status = tokio::time::timeout(Duration::from_secs(25), activity.finished())
            .await
            .unwrap()
            .unwrap();
        eprintln!(
            "active recording cancelled user={user}, reason={}",
            status.reason
        );
        assert_eq!(
            status.state,
            leveler_tools::tools::RecordingState::Cancelled
        );
        assert!(!token.is_cancelled());
        assert!(!root.join("active.mp4").exists());
    }
    // Poll start just far enough to dispatch the blocking worker. A paused
    // executor may wake after the capture reached its own deadline and a
    // late cancellation arrived. Its receipt must still prove the write.
    let mut delayed = start("delayed.mp4");
    delayed["max_seconds"] = json!(1);
    let late_cancel = CancellationToken::new();
    let future = record(&registry, &owner, delayed, &late_cancel);
    tokio::pin!(future);
    std::future::poll_fn(|cx| {
        assert!(future.as_mut().poll(cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    tokio::time::timeout(Duration::from_secs(15), async {
        while !root.join("delayed.mp4").exists() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("delayed start did not publish");
    late_cancel.cancel();
    let late = future.await;
    assert_eq!(late.metadata["recording_effect"], "published");
    assert_eq!(late.metadata["modified_files"], json!(["delayed.mp4"]));
    assert!(recorder.settle_turn(&owner).await.unwrap().is_none());
    eprintln!("delayed cancellation retained publication {}", late.content);
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 4);
    drop(app.stdin.take());
    assert!(app.wait().unwrap().success());
}

#[tokio::test]
async fn display_recording_first_prepares_the_cursor_before_freezing_window_exclusions() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let host = dir.path().join("host");
    // Reject the first request, without accessing the real desktop.
    std::fs::write(&host, "#!/bin/sh\necho \"$1\" >> \"$0.calls\"\nexit 1\n").unwrap();
    std::fs::set_permissions(&host, std::fs::Permissions::from_mode(0o700)).unwrap();
    let computer = leveler_cua::ComputerUse::new().with_host_executable(host.clone());
    let registry = model_surface(
        CapabilityPacks {
            computer_use: true,
            ..CapabilityPacks::NONE
        },
        &Capabilities::in_process(Arc::new(leveler_core::environment().clone()))
            .with_computer_use(Arc::new(computer)),
    );
    let ctx = ToolContext::new(
        Workspace::new(dir.path()).unwrap(),
        PermissionProfile::FullAccess,
    );
    let result = record(
        &registry,
        &ctx,
        json!({"action":"start","display":1,"path":"screen.mp4","max_seconds":3}),
        &CancellationToken::new(),
    )
    .await;
    assert!(result.is_error);
    let calls = std::fs::read_to_string(host.with_extension("calls")).unwrap();
    assert_eq!(calls.lines().next(), Some("__private-worker"));
    assert!(!calls.contains("__record"));
}
