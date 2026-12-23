use leveler_cua::recording::{RecordingSession, RecordingTarget};
use std::path::Path;

const TARGET: RecordingTarget = RecordingTarget::Window { id: 1, pid: 1 };

fn rejected(target: RecordingTarget, path: &Path, seconds: u32) -> String {
    match RecordingSession::start(target, path, seconds) {
        Ok(_) => panic!("invalid request was accepted"),
        Err(error) => error,
    }
}

#[test]
fn session_is_shareable() {
    fn check<T: Send + Sync>() {}
    check::<RecordingSession>();
}

#[cfg(target_os = "macos")]
#[test]
fn invalid_requests_rejected_before_capture() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("sample.mp4");
    for seconds in [0, 3601] {
        assert!(rejected(TARGET, &path, seconds).contains("duration"));
    }
    for target in [
        RecordingTarget::Window { id: 0, pid: 1 },
        RecordingTarget::Window {
            id: u64::MAX,
            pid: 1,
        },
        RecordingTarget::Window { id: 1, pid: 0 },
        RecordingTarget::Display { id: 0 },
    ] {
        assert!(rejected(target, &path, 1).contains("target"));
    }
    assert!(rejected(TARGET, Path::new("relative.mp4"), 1).contains("absolute"));
    assert!(rejected(TARGET, &path.with_extension("gif"), 1).contains("mp4"));
    assert!(!path.exists());
    std::fs::write(&path, "existing").unwrap();
    assert!(rejected(TARGET, &path, 1).contains("exists"));
    assert_eq!(std::fs::read(&path).unwrap(), b"existing");
    let symlink = directory.path().join("link.mp4");
    std::os::unix::fs::symlink("dangling.mp4", &symlink).unwrap();
    assert!(rejected(TARGET, &symlink, 1).contains("exists"));
    assert!(!directory.path().join("dangling.mp4").exists());
}

#[cfg(not(target_os = "macos"))]
#[test]
fn unsupported_is_explicit() {
    assert!(rejected(TARGET, Path::new("sample.mp4"), 1).contains("unsupported"));
    assert!(leveler_cua::recording::displays().is_err());
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires screen recording permission, Swift compiler, ffmpeg and ffprobe; records only this test window"]
fn own_window_video_lifecycle() {
    use leveler_cua::recording::{self, RecordingState};
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let host = std::env::var_os("LEVELER_CUA_TEST_HOST").map(std::path::PathBuf::from);
    let displays = match &host {
        Some(path) => recording::host_displays(path),
        None => recording::displays(),
    };
    assert!(!displays.unwrap().is_empty());
    let start = |target, path: &Path, seconds| {
        RecordingSession::start_on_host(
            host.clone(),
            target,
            path,
            seconds,
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            None,
        )
    };
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("window");
    assert!(
        Command::new("swiftc")
            .args(["tests/recording_window.swift", "-o"])
            .arg(&binary)
            .status()
            .unwrap()
            .success()
    );
    let mut app = Command::new(binary)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut id = String::new();
    BufReader::new(app.stdout.take().unwrap())
        .read_line(&mut id)
        .unwrap();
    let id = id.trim().parse::<u64>().unwrap();
    let target = RecordingTarget::Window { id, pid: app.id() };
    let path = dir.path().join("video with spaces.mp4");
    let wrong = RecordingTarget::Window {
        id,
        pid: std::process::id(),
    };
    assert!(rejected(wrong, &path, 1).contains("target"));
    let record = start(target, &path, 15).unwrap();
    assert_eq!(record.status().state, RecordingState::Recording);
    assert!(!path.exists());
    // Hold each frame for playback and timing checks.
    std::thread::sleep(Duration::from_secs(1));
    writeln!(app.stdin.as_mut().unwrap(), "blue").unwrap();
    std::thread::sleep(Duration::from_secs(1));
    let live = record.status();
    assert!(
        live.duration_ms > 0,
        "expected live media timeline, got {live:?}"
    );
    let result = std::thread::scope(|scope| {
        let user = scope.spawn(|| record.stop());
        let caller = record.stop();
        let observed = user.join().unwrap();
        assert_eq!(observed.state, caller.state);
        assert_eq!(observed.bytes, caller.bytes);
        caller
    });
    eprintln!("stop: {result:?}");
    assert_eq!(result.state, RecordingState::Completed);
    assert!(result.duration_ms >= 1000 && result.finalized && result.fps > 0.0);
    assert_eq!(result.bytes, path.metadata().unwrap().len());
    let tracks = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_name,width,height",
            "-of",
            "csv=p=0",
        ])
        .arg(&path)
        .output()
        .unwrap();
    assert!(tracks.status.success());
    assert_eq!(
        String::from_utf8_lossy(&tracks.stdout).trim(),
        format!("h264,{},{}", result.width, result.height)
    );
    assert_eq!(record.cancel().state, RecordingState::Completed);
    // Decode every frame and verify the chosen window changed red -> blue.
    let frames = Command::new("ffmpeg")
        .args(["-v", "error", "-xerror", "-i"])
        .arg(&path)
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
        frames.status.success(),
        "{}",
        String::from_utf8_lossy(&frames.stderr)
    );
    let pixels: Vec<_> = frames.stdout.chunks_exact(3).collect();
    eprintln!(
        "sample count: {}, first: {:?}, last: {:?}",
        pixels.len(),
        pixels.first(),
        pixels.last()
    );
    assert!(pixels.first().is_some_and(|p| p[0] > 200 && p[2] < 50));
    assert!(pixels.last().is_some_and(|p| p[2] > 200 && p[0] < 50));

    let await_finish = |record: &RecordingSession| {
        let deadline = Instant::now() + Duration::from_secs(18);
        while !record.status().is_terminal() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(50));
        }
        record.status()
    };
    let path = dir.path().join("limit.mp4");
    let limit = start(target, &path, 1).unwrap();
    let result = await_finish(&limit);
    eprintln!("deadline: {result:?}");
    assert_eq!(result.state, RecordingState::Completed);
    assert_eq!(result.reason, "duration_limit");
    assert!(result.duration_ms <= 2000);

    let path = dir.path().join("cancel.mp4");
    let cancel = start(target, &path, 15).unwrap();
    let result = cancel.cancel();
    eprintln!("cancel: {result:?}");
    assert_eq!(result.state, RecordingState::Cancelled);
    assert!(!path.exists());
    drop(start(target, &path, 15).unwrap());
    assert!(!path.exists());

    let conflict = start(target, &path, 15).unwrap();
    std::fs::write(&path, "other writer").unwrap();
    // Let the encoder produce a real file so we exercise the publication race.
    std::thread::sleep(Duration::from_secs(1));
    let result = conflict.stop();
    eprintln!("conflict: {result:?}");
    assert_eq!(result.state, RecordingState::Failed);
    assert!(result.finalized && result.reason.contains("cannot publish"));
    assert_eq!(std::fs::read(path).unwrap(), b"other writer");

    let path = dir.path().join("interrupted.mp4");
    let interrupted = start(target, &path, 15).unwrap();
    std::thread::sleep(Duration::from_secs(1));
    drop(app.stdin.take());
    assert!(app.wait().unwrap().success());
    let result = await_finish(&interrupted);
    eprintln!("target loss: {result:?}");
    if result.finalized {
        assert_eq!(result.state, RecordingState::Partial);
        assert!(result.path.is_some() && result.bytes > 0);
    } else {
        assert_eq!(result.state, RecordingState::Failed);
        assert!(result.path.is_none() && !path.exists());
    }
    assert!(!dir.path().read_dir().unwrap().any(|item| {
        item.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".leveler-record-")
    }));
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires a 60 Hz desktop, Screen Recording, swiftc and ffprobe"]
fn moving_window_preserves_motion_cadence() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("motion");
    assert!(
        Command::new("swiftc")
            .args(["tests/recording_window.swift", "-o"])
            .arg(&exe)
            .status()
            .unwrap()
            .success()
    );
    let mut app = Command::new(exe)
        .arg("--motion")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(app.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let path = dir.path().join("motion.mp4");
    let session = RecordingSession::start(
        RecordingTarget::Window {
            id: line.trim().parse().unwrap(),
            pid: app.id(),
        },
        &path,
        8,
    )
    .unwrap();
    std::thread::sleep(std::time::Duration::from_secs(3));
    let result = session.stop();
    drop(app.stdin.take());
    assert!(app.wait().unwrap().success());
    assert!(result.finalized, "{result:?}");
    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "frame=best_effort_timestamp_time",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(probe.status.success());
    let times: Vec<f64> = std::str::from_utf8(&probe.stdout)
        .unwrap()
        .lines()
        .filter_map(|s| s.split(',').next()?.parse().ok())
        .collect();
    let mut gaps: Vec<f64> = times.windows(2).map(|t| (t[1] - t[0]) * 1000.).collect();
    gaps.sort_by(f64::total_cmp);
    let fps = gaps.len() as f64 / (times.last().unwrap() - times[0]);
    eprintln!(
        "motion fps={fps:.1}, median={:.1} ms, p95={:.1} ms",
        gaps[gaps.len() / 2],
        gaps[gaps.len() * 95 / 100]
    );
    assert!(fps > 40.0, "sustained motion capped at {fps:.1} fps");
}
