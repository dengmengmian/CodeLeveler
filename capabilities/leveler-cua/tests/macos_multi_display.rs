#![cfg(target_os = "macos")]

//! Manual acceptance on a real multi-display desktop: a synthetic window is
//! placed on the secondary display (negative x with the current arrangement),
//! then observed, captured and clicked through the Leveler CUA contract.

use leveler_cua::{ActRequest, ComputerUse, MouseButton, Point};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Fixture(Child, tempfile::TempDir);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::write(self.1.path().join("quit"), "");
        let deadline = Instant::now() + Duration::from_secs(2);
        while self.0.try_wait().ok().flatten().is_none() {
            if Instant::now() >= deadline {
                let _ = self.0.kill();
                let _ = self.0.wait();
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
#[ignore = "requires Accessibility, Screen Recording, Swift compiler, an idle shared desktop and a second display"]
fn multi_display_negative_coordinates_and_scaling() {
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("multi-display-window");
    assert!(
        Command::new("swiftc")
            .args(["tests/multi_display_window.swift", "-o"])
            .arg(&binary)
            .status()
            .unwrap()
            .success()
    );
    let mut child = Command::new(&binary)
        .arg(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let first = BufReader::new(stdout).lines().next().unwrap().unwrap();
    if first == "NO_SECOND_SCREEN" {
        let _ = child.kill();
        let _ = child.wait();
        eprintln!("SKIP multi-display: only one screen is available");
        return;
    }
    let window = first.parse::<u64>().unwrap();
    let lock = dir.path().join("run/desktop.lock");
    let fixture = Fixture(child, dir);
    let root = fixture.1.path().to_path_buf();
    let pid = fixture.0.id();
    let computer = ComputerUse::new().with_input_lock(lock);
    let observe = || -> leveler_cua::WindowInfo {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(observed) = computer
                .windows("multi", Some(&pid.to_string()))
                .unwrap()
                .into_iter()
                .find(|w| w.id == window && w.pid == pid && w.on_screen)
            {
                return observed;
            }
            assert!(
                Instant::now() < deadline,
                "multi-display window unavailable"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let mut target = observe();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        std::thread::sleep(Duration::from_millis(120));
        let observed = observe();
        if observed.bounds == target.bounds {
            target = observed;
            break;
        }
        assert!(Instant::now() < deadline, "unstable multi-display window");
        target = observed;
    }
    eprintln!(
        "multi-display window {window} pid {pid} bounds {:?}",
        target.bounds
    );
    assert!(
        target.bounds.x < 0.0 || target.bounds.y > 1400.0,
        "fixture must be on the secondary display: {:?}",
        target.bounds
    );

    let shot = computer.screenshot_cancellable("multi", Some(window), std::sync::Arc::default());
    let shot = match shot {
        Ok(shot) => shot,
        Err(leveler_cua::CuaError::PermissionDenied { .. })
            if std::env::var("CUA_DRIVER_DISABLE_SCREENCAPTURE").as_deref() == Ok("0")
                || std::env::var("CUA_DRIVER_ALLOW_CAPTURE_CONSENT_ALERT").as_deref()
                    == Ok("1") =>
        {
            return;
        }
        Err(error) => panic!("screenshot failed: {error}"),
    };
    eprintln!(
        "multi-display screenshot {}x{} scale {} bounds {:?}",
        shot.width, shot.height, shot.scale, shot.bounds
    );
    assert_eq!(shot.bounds, target.bounds);
    assert!(shot.png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(shot.width >= target.bounds.width as u32, "scaled width");
    assert!(
        shot.height as f64 >= target.bounds.height * 0.9,
        "scaled height"
    );

    // Click the centre of the observed window (inside the green content area)
    // using the desktop coordinate space, including its negative x origin.
    let point = Point {
        x: target.bounds.x + target.bounds.width / 2.0,
        y: target.bounds.y + target.bounds.height / 2.0,
    };
    let click = computer
        .act(
            "multi",
            ActRequest::Click {
                window: Some(window),
                reference: None,
                point: Some(point),
                button: MouseButton::Left,
                count: 1,
            },
            false,
        )
        .unwrap();
    assert_eq!(click.status, leveler_cua::ActStatus::CalledOnly);
    let log = root.join("clicks.log");
    let deadline = Instant::now() + Duration::from_secs(3);
    while !log.exists() {
        assert!(Instant::now() < deadline, "click did not reach the fixture");
        std::thread::sleep(Duration::from_millis(20));
    }
    let text = std::fs::read_to_string(&log).unwrap();
    eprintln!("multi-display click log: {text:?}");
    assert!(
        text.starts_with("click "),
        "fixture recorded click: {text:?}"
    );
}
