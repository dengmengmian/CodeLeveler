#![cfg(target_os = "macos")]

use leveler_cua::{ActRequest, ActStatus, ComputerUse, Point};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Fixture(Child);
impl Drop for Fixture {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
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
#[ignore = "requires Accessibility, Swift compiler and an idle interactive desktop; moves the pointer only inside a private fixture"]
fn native_drag_delivers_to_its_own_window_and_releases() {
    run_fixture(true);
}

#[test]
#[ignore = "requires Accessibility, Screen Recording, Swift compiler and an idle desktop; uses a private fixture only"]
fn native_frame_and_menu_target_the_fixture_window() {
    run_fixture(false);
}

fn run_fixture(drag: bool) {
    static DESKTOP: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = DESKTOP.lock().unwrap_or_else(|error| error.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("drag-window");
    assert!(
        Command::new("swiftc")
            .args(["tests/drag_window.swift", "-o"])
            .arg(&binary)
            .status()
            .unwrap()
            .success()
    );
    let computer = ComputerUse::new().with_input_lock(dir.path().join("run/desktop.lock"));
    let mut fixture = Fixture(
        Command::new(binary)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let pid = fixture.0.id();
    let stdout = fixture.0.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if tx.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    let window = rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .parse::<u64>()
        .unwrap();
    let observe = || {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(observed) = computer
                .windows("drag", Some(&pid.to_string()))
                .unwrap()
                .into_iter()
                .find(|w| w.id == window && w.pid == pid && w.on_screen)
            {
                return observed;
            }
            assert!(Instant::now() < deadline, "test window unavailable");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    observe();
    let focus = computer
        .act("drag", ActRequest::FocusWindow { window }, true)
        .unwrap();
    assert_eq!(focus.status, ActStatus::Applied);
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut target = observe();
    loop {
        // Wait for the test window's initial AppKit presentation animation.
        std::thread::sleep(Duration::from_millis(120));
        let observed = observe();
        if observed.bounds == target.bounds && observed.focused {
            break;
        }
        assert!(Instant::now() < deadline, "unstable test window");
        target = observed;
    }

    assert!(target.focused);
    if drag {
        let point = |x, y| Point {
            x: target.bounds.x + x,
            y: target.bounds.y + target.bounds.height - y,
        };
        let result = computer
            .act(
                "drag",
                ActRequest::Drag {
                    window,
                    start: point(60., 60.),
                    end: point(240., 120.),
                },
                false,
            )
            .unwrap();
        assert_eq!(result.status, ActStatus::CalledOnly);
        let mut events = Vec::new();
        for _ in 0..=14 {
            let line = rx.recv_timeout(Duration::from_secs(2)).unwrap();
            events.push(line);
            if events.last().unwrap().starts_with("up ") {
                break;
            }
        }
        eprintln!("fixture {pid} window {window} events: {events:?}");
        assert_eq!(events.first().unwrap(), "down 60 60");
        assert!(events.iter().any(|line| line.starts_with("drag ")));
        assert_eq!(events.last().unwrap(), "up 240 120");
    } else {
        let shot = computer.screenshot_cancellable("drag", Some(window), std::sync::Arc::default());
        if std::env::var("CUA_DRIVER_DISABLE_SCREENCAPTURE").as_deref() == Ok("0")
            || std::env::var("CUA_DRIVER_ALLOW_CAPTURE_CONSENT_ALERT").as_deref() == Ok("1")
        {
            assert!(
                matches!(shot, Err(leveler_cua::CuaError::PermissionDenied { .. })),
                "capture honored an unsafe host override"
            );
            return;
        }
        let shot = shot.unwrap();
        assert_eq!(shot.bounds, target.bounds);
        assert!(shot.png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(shot.window.unwrap().id, window);
        eprintln!("fixture screenshot {}x{}", shot.width, shot.height);
        let mut bounds = target.bounds;
        bounds.x += 12.;
        bounds.y += 12.;
        bounds.width += 36.;
        bounds.height += 24.;
        let frame = computer
            .act("drag", ActRequest::SetWindowFrame { window, bounds }, false)
            .unwrap();
        eprintln!(
            "fixture frame status {:?} observed {:?}",
            frame.status,
            frame.window.as_ref().map(|w| w.bounds)
        );
        assert_eq!(frame.status, ActStatus::Applied);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !observe().bounds.approximately_equals(&bounds) {
            assert!(Instant::now() < deadline, "fixture geometry did not change");
            std::thread::sleep(Duration::from_millis(10));
        }
        let menu = computer
            .act(
                "drag",
                ActRequest::InvokeMenu {
                    window,
                    path: vec!["Fixture".into(), "Verify".into()],
                },
                false,
            )
            .unwrap();
        assert_eq!(menu.status, ActStatus::CalledOnly);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            "menu action received"
        );
        eprintln!("fixture confirmed menu action");
    }
    drop(fixture);
    reader.join().unwrap();
}
