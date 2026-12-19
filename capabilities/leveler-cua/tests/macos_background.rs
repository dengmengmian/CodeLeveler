#![cfg(target_os = "macos")]

use leveler_cua::{ActRequest, ActStatus, ComputerUse, CuaError, ElementInfo, MouseButton};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

struct Fixture(Child, PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::write(self.1.join("quit"), "");
        let deadline = Instant::now() + Duration::from_secs(2);
        while self.0.try_wait().ok().flatten().is_none() {
            if Instant::now() >= deadline {
                let _ = self.0.kill();
                let _ = self.0.wait();
                break;
            }
            std::thread::park_timeout(Duration::from_millis(10));
        }
    }
}

fn find(node: &ElementInfo, name: &str) -> Option<String> {
    if node.identifier.as_deref() == Some(name) || node.title.as_deref() == Some(name) {
        return Some(node.reference.clone());
    }
    node.children.iter().find_map(|child| find(child, name))
}

#[test]
#[ignore = "requires Accessibility, Swift and a stable desktop; sends semantic AX actions to the fixture only"]
fn background_semantics_stay_in_one_window_and_preserve_focus() {
    let dir = tempfile::tempdir().unwrap();
    let contents = dir.path().join("Background.app/Contents");
    std::fs::create_dir_all(contents.join("MacOS")).unwrap();
    std::fs::write(
        contents.join("Info.plist"),
        r#"<plist version="1.0"><dict>
        <key>CFBundleExecutable</key><string>background-window</string>
        <key>CFBundleIdentifier</key><string>test.leveler.background</string>
        <key>CFBundlePackageType</key><string>APPL</string>
        <key>LSUIElement</key><true/>
    </dict></plist>"#,
    )
    .unwrap();
    let binary = contents.join("MacOS/background-window");
    assert!(
        Command::new("swiftc")
            .args(["tests/background_window.swift", "-o"])
            .arg(&binary)
            .status()
            .unwrap()
            .success()
    );
    // Ask LaunchServices to launch in the background. Require an observed
    // inactive fixture before allowing any actions.
    let _fixture = Fixture(
        Command::new("/usr/bin/open")
            .args(["-g", "-n", "-W"])
            .arg(contents.parent().unwrap())
            .arg("--args")
            .arg(dir.path())
            .spawn()
            .unwrap(),
        dir.path().to_path_buf(),
    );
    let inspect = |step: &str| {
        std::fs::write(dir.path().join("inspect"), step).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(summary) = std::fs::read_to_string(dir.path().join("result")) {
                let fields: Vec<_> = summary.split_whitespace().map(str::to_owned).collect();
                if fields.first().is_some_and(|s| s == step) {
                    assert_eq!(
                        fields[7], "background",
                        "front process or pointer changed during {step}"
                    );
                    assert_eq!(&fields[5..7], &["untouched", "0"]);
                    return fields;
                }
            }
            assert!(Instant::now() < deadline, "no fixture response to {step}");
            std::thread::park_timeout(Duration::from_millis(15));
        }
    };
    let before = inspect("startup");
    let window = before[1].parse().unwrap();
    let pid: u32 = before[2].parse().unwrap();
    let computer = ComputerUse::new().with_input_lock(dir.path().join("input.lock"));
    let scope = "background";
    let windows = computer.windows(scope, Some(&pid.to_string())).unwrap();
    assert_eq!(
        windows
            .iter()
            .filter(|w| w.pid == pid && w.title == "CodeLeveler AX fixture")
            .count(),
        2
    );
    let observation = computer
        .observe_window(scope, window, 7, 100, None)
        .unwrap();
    let reference = |name| {
        find(&observation.root, name)
            .unwrap_or_else(|| panic!("missing {name}: {:?}", observation.root))
    };
    let request = |name| ActRequest::Click {
        window: Some(window),
        reference: Some(reference(name)),
        point: None,
        button: MouseButton::Left,
        count: 1,
    };
    inspect("idle");
    let field = ActRequest::SetValue {
        window: Some(window),
        reference: reference("fixture-field"),
        value: "updated".into(),
    };
    let write = computer.act(scope, field, false).unwrap();
    assert_eq!(write.status, ActStatus::Applied);
    assert_eq!(inspect("set")[3], "updated");
    let text = ActRequest::Type {
        window: Some(window),
        reference: Some(reference("fixture-field")),
        text: "typed".into(),
        submit: false,
    };
    assert_eq!(
        computer.act(scope, text, false).unwrap().status,
        ActStatus::Applied
    );
    assert_eq!(inspect("type")[3], "typed");
    let press = computer.act(scope, request("Increment"), false).unwrap();
    assert_eq!(press.status, ActStatus::CalledOnly);
    inspect("press");
    let moved = ActRequest::SetValue {
        window: Some(window),
        reference: reference("fixture-field"),
        value: "moved".into(),
    };
    let unbound = computer.act(scope, moved, false).unwrap();
    assert_eq!(
        unbound.status,
        ActStatus::Unknown,
        "sibling readback must not confirm the write"
    );
    let foreign = computer.act(scope, request("Mismatch"), false);
    assert!(
        matches!(foreign, Err(CuaError::ElementChanged(_))),
        "foreign AXWindow should be refused"
    );
    let after = inspect("finish");
    assert_eq!(&after[3..5], &["moved", "1"]);
    eprintln!(
        "Two sibling windows with identical titles: set and type read back, pressed once, sibling readback Unknown, foreign control refused, sibling unchanged, front PID and pointer unchanged"
    );
}
