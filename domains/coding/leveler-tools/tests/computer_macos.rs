//! Real macOS acceptance for `computer_observe` and `computer_act`.
//!
//! These are ignored by default: they drive a live desktop and need an
//! interactive session with Accessibility and Screen Recording grants. Run:
//!
//! ```text
//! cargo test -p leveler-tools --test computer_macos -- --ignored --nocapture
//! ```
//!
//! The test uses Calculator because it is stateless, has no document to save,
//! and exposes real AX buttons. It proves, in order: availability reporting,
//! window discovery, an AX tree with usable references, an AXPress action
//! verified by a fresh observation, raw keyboard input after focus, and a
//! screenshot whose projected pixels drive a single-use click on this window.

#![cfg(target_os = "macos")]

use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use leveler_cua::ComputerUse;
use leveler_execution::Workspace;
use leveler_tools::tools::{ComputerActTool, ComputerObserveTool, ComputerVerifyTool};
use leveler_tools::{PermissionProfile, Tool, ToolContext};
use tokio_util::sync::CancellationToken;

const APP: &str = "Calculator";

struct Harness {
    observe: ComputerObserveTool,
    act: ComputerActTool,
    verify: ComputerVerifyTool,
    context: ToolContext,
    _dir: tempfile::TempDir,
}

impl Harness {
    fn new() -> Self {
        Self::with_computer(ComputerUse::new())
    }

    fn with_computer(computer: ComputerUse) -> Self {
        let dir = tempfile::tempdir().expect("a temporary workspace");
        let context = ToolContext::new(
            Workspace::new(dir.path()).expect("a workspace"),
            PermissionProfile::FullAccess,
        );
        let computer = Arc::new(computer);
        Self {
            observe: ComputerObserveTool::new(computer.clone()),
            verify: ComputerVerifyTool(computer.clone()),
            act: ComputerActTool::new(computer),
            context,
            _dir: dir,
        }
    }

    async fn observe_output(&self, input: serde_json::Value) -> leveler_tools::ToolOutput {
        self.observe
            .execute(input, self.context.clone(), CancellationToken::new())
            .await
            .expect("the observe tool runs")
    }

    async fn observe(&self, input: serde_json::Value) -> String {
        let output = self.observe_output(input).await;
        assert!(
            !output.is_error,
            "computer_observe reported: {}",
            output.content
        );
        output.content
    }

    async fn act(&self, input: serde_json::Value) -> String {
        let output = self
            .act
            .execute(input, self.context.clone(), CancellationToken::new())
            .await
            .expect("the act tool runs");
        assert!(
            !output.is_error,
            "computer_act reported: {}",
            output.content
        );
        let facts = &output.metadata["computer_action"];
        let status = facts["status"].as_str().expect("a typed action outcome");
        assert!(output.content.contains(&format!("status: {status}")));
        assert_eq!(facts["verified"], status == "applied");
        output.content
    }

    async fn windows(&self, filter: Option<&str>) -> Vec<String> {
        let mut input = serde_json::json!({"action": "windows"});
        if let Some(filter) = filter {
            input["app"] = serde_json::Value::String(filter.to_string());
        }
        self.observe(input)
            .await
            .lines()
            .filter(|line| line.starts_with("id="))
            .map(str::to_string)
            .collect()
    }

    async fn tree(&self, window: u64) -> String {
        self.observe(serde_json::json!({
            "action": "tree",
            "window": window,
            "depth": 6,
            "max_nodes": 500,
        }))
        .await
    }
}

#[tokio::test]
#[ignore = "requires an open Calculator window and a macOS host app with Accessibility permission"]
async fn the_builtin_tools_drive_calculator_through_the_mac_host() {
    let executable = std::env::var_os("LEVELER_CUA_TEST_HOST")
        .expect("set LEVELER_CUA_TEST_HOST to the app executable");
    let harness =
        Harness::with_computer(ComputerUse::new().with_host_executable(executable.into()));
    let window = window_id(&harness.windows(Some(APP)).await[0]);
    for ids in [
        &["AllClear", "Clear"][..],
        &["AllClear", "Clear"],
        &["One"],
        &["Zero"],
        &["Zero"],
        &["Add"],
        &["One"],
        &["Zero"],
        &["Five"],
        &["Equals"],
    ] {
        let tree = harness.tree(window).await;
        let reference = ids
            .iter()
            .find_map(|id| find_button_by_id(&tree, id))
            .unwrap_or_else(|| panic!("no matching Calculator button for {ids:?}: {tree}"));
        let mut input = serde_json::json!({"action":"click","reference":reference});
        if ids == ["Equals"] {
            input["verify"] =
                serde_json::json!({"expect":[{"window":{"exists":false}}],"timeout_ms":0});
        }
        let result = harness.act(input).await;
        if ids == ["Equals"] {
            assert!(result.contains("unsatisfied"), "{result}");
        }
        assert!(
            result.contains("status: applied") || result.contains("status: called_only"),
            "{result}"
        );
    }
    let tree = harness.tree(window).await;
    assert_eq!(input_display(&tree).as_deref(), Some("205"), "{tree}");
    let checked = harness
        .verify
        .execute(
            serde_json::json!({"window":window,"expect":[{"window":{"exists":true}}]}),
            harness.context.clone(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        checked.metadata["computer_verification"]["status"], "satisfied",
        "{}",
        checked.content
    );
    println!("ComputerActTool drove Calculator through the bundled host: 205");
}

fn window_id(line: &str) -> u64 {
    line.split_whitespace()
        .find_map(|token| token.strip_prefix("id="))
        .and_then(|value| value.parse().ok())
        .unwrap_or_else(|| panic!("no window id in {line:?}"))
}

fn bounds(line: &str) -> (f64, f64, f64, f64) {
    let mut fields = line.rsplit_once("bounds=").unwrap().1.split_whitespace();
    let (x, y) = fields.next().unwrap().split_once(',').unwrap();
    let (w, h) = fields.next().unwrap().split_once('x').unwrap();
    (
        x.parse().unwrap(),
        y.parse().unwrap(),
        w.parse().unwrap(),
        h.parse().unwrap(),
    )
}

fn refs<'a>(tree: &'a str, needle: &str) -> Vec<&'a str> {
    tree.lines()
        .filter(|line| line.contains(needle))
        .filter_map(|line| {
            line.split_whitespace()
                .find(|token| token.starts_with("ref="))
        })
        .collect()
}

fn find_button(tree: &str, title: &str) -> String {
    let needle = format!("AXButton {title:?}");
    let found = refs(tree, &needle);
    assert!(
        !found.is_empty(),
        "no button {title:?} in the tree:\n{tree}"
    );
    found[0].trim_start_matches("ref=").to_string()
}

fn find_button_by_id(tree: &str, id: &str) -> Option<String> {
    let token = format!("id=\"{id}\"");
    let line = tree
        .lines()
        .find(|line| line.contains("AXButton") && line.contains(&token))?;
    let reference = line
        .split_whitespace()
        .find(|token| token.starts_with("ref="))?
        .trim_start_matches("ref=");
    Some(reference.to_string())
}

/// The Calculator input display is the static text under `StandardInputView`.
/// Reading it back is how an action is verified: the tool's own success wording
/// is not evidence.
fn input_display(tree: &str) -> Option<String> {
    let lines: Vec<&str> = tree.lines().collect();
    let start = lines.iter().position(|line| {
        line.contains("AXScrollArea")
            && (line.contains("id=\"StandardInputView\"")
                || line.contains("id=\"StandardInputView;value:"))
    })?;
    // The accessibility action names in the parent line contain newlines, so
    // the child is the next real element line, not the next physical line.
    let value = lines[start + 1..]
        .iter()
        .find(|line| line.trim_start().starts_with("AXStaticText") && line.contains("value=\""))?;
    let raw = value.split("value=\"").nth(1)?.split('"').next()?;
    // The display prefixes digits with U+200E; Rust renders it escaped.
    Some(raw.replace("\\u{200e}", ""))
}

// LaunchServices owns the app. Check our unique launch argument before
// using or stopping a PID, including while unwinding a failed test.
struct Calculator {
    pid: u32,
    marker: String,
}

impl Calculator {
    fn launch() -> Self {
        let status = Command::new("pgrep")
            .args(["-x", APP])
            .status()
            .expect("check Calculator");
        assert_eq!(status.code(), Some(1), "test requires no open Calculator");
        let marker = format!("-CodeLevelerTest{}", std::process::id());
        let status = Command::new("open")
            .args(["-n", "-a", APP, "--args", &marker, "YES"])
            .status()
            .expect("open Calculator");
        assert!(status.success(), "open -n -a {APP} failed");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let output = Command::new("pgrep")
                .args(["-x", APP])
                .output()
                .expect("find Calculator");
            for pid in String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter_map(|line| line.parse().ok())
            {
                if Self::owns(pid, &marker) {
                    return Self { pid, marker };
                }
            }
            assert!(Instant::now() < deadline, "test Calculator did not start");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn owns(pid: u32, marker: &str) -> bool {
        Command::new("ps")
            .args(["-ww", "-p", &pid.to_string(), "-o", "command="])
            .output()
            .is_ok_and(|output| {
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout)
                        .split_whitespace()
                        .any(|arg| arg == marker)
            })
    }
}

impl Drop for Calculator {
    fn drop(&mut self) {
        if Self::owns(self.pid, &self.marker) {
            let _ = Command::new("kill").arg(self.pid.to_string()).status();
        }
    }
}

fn frontmost_pid(apps: &str) -> Option<u32> {
    apps.lines()
        .find(|line| line.ends_with(" frontmost"))
        .and_then(|line| {
            line.split_whitespace()
                .find_map(|token| token.strip_prefix("pid="))
                .and_then(|value| value.parse().ok())
        })
}

async fn wait_for_display(harness: &Harness, window: u64, expected: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let tree = harness.tree(window).await;
        let display = input_display(&tree).unwrap_or_default();
        if display == expected || Instant::now() >= deadline {
            return display;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_for_window(harness: &Harness, pid: u32) -> String {
    let filter = pid.to_string();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let windows = harness.windows(Some(&filter)).await;
        if let Some(window) = windows.iter().find(|line| line.contains("on_screen=true")) {
            return window.clone();
        }
        assert!(
            Instant::now() < deadline,
            "{APP} (pid {pid}) did not put an on-screen window up; saw {windows:?}"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires an interactive macOS session with Accessibility and Screen Recording"]
async fn the_tools_drive_a_real_window_and_verify_every_effect() {
    let harness = Harness::new();

    let availability = harness
        .observe(serde_json::json!({"action": "availability"}))
        .await;
    println!("availability:\n{availability}");
    for expected in [
        "platform: macos",
        "supported: true",
        "interactive_session: true",
        "accessibility: granted",
        "screen_recording: granted",
    ] {
        assert!(
            availability.contains(expected),
            "availability lost {expected:?}: {availability}"
        );
    }

    let calculator = Calculator::launch();
    let app_pid = calculator.pid;
    let window = wait_for_window(&harness, app_pid).await;
    let id = window_id(&window);
    println!("target window: {window}");
    // Exercise negative screen coordinates on a multi-display test host.
    // Placement only affects this freshly launched instance.
    let placement = std::env::var("LEVELER_CUA_TEST_ORIGIN").ok();
    let (old_x, old_y, width, height) = bounds(&window);
    let frame = |x: i32, y: i32| {
        serde_json::json!({
            "action":"set_window_frame", "window":id, "x":x, "y":y,
            "width":width as u32, "height":height as u32,
        })
    };
    if let Some(origin) = &placement {
        let (x, y) = origin.split_once(',').expect("test origin must be x,y");
        let moved = harness
            .act(frame(x.parse().unwrap(), y.parse().unwrap()))
            .await;
        assert!(moved.contains("status: applied"), "{moved}");
    }

    let tree = harness.tree(id).await;
    println!("initial tree:\n{tree}");
    assert!(
        tree.contains("references expire at the next tree observation in this session"),
        "the tree must state the reference lifetime"
    );

    // 0. Start from a known display: the keypad's own clear button, found by
    // its stable identifier rather than its localized title.
    let clear = find_button_by_id(&tree, "AllClear")
        .or_else(|| find_button_by_id(&tree, "Clear"))
        .unwrap_or_else(|| panic!("no clear button in the tree:\n{tree}"));
    let outcome = harness
        .act(serde_json::json!({"action": "click", "reference": clear}))
        .await;
    println!("clear:\n{outcome}");
    let display = wait_for_display(&harness, id, "0").await;
    assert_eq!(display, "0", "the clear button did not reset the display");

    // 1. A semantic AX action through a reference, verified by re-observing.
    let tree = harness.tree(id).await;
    let seven = find_button(&tree, "7");
    let outcome = harness
        .act(serde_json::json!({"action": "click", "reference": seven}))
        .await;
    println!("click 7:\n{outcome}");
    assert!(outcome.contains("status: called_only"), "{outcome}");

    let display = wait_for_display(&harness, id, "7").await;
    println!("display after 7: {display:?}");
    assert_eq!(display, "7", "the display did not show 7 after AXPress");

    // 2. Raw keyboard input: raise the window, type an 8, then clear with Esc.
    let focused = harness
        .act(serde_json::json!({
            "action": "focus_window",
            "window": id,
            "activate": true,
        }))
        .await;
    println!("focus:\n{focused}");
    assert!(focused.contains("status: applied"), "{focused}");

    let typed = harness
        .act(serde_json::json!({
            "action": "key",
            "window": id,
            "key": "8",
            "activate": true,
        }))
        .await;
    println!("key 8:\n{typed}");
    assert!(typed.contains("status: called_only"), "{typed}");

    let display = wait_for_display(&harness, id, "78").await;
    println!("display after 8: {display:?}");
    assert_eq!(display, "78", "raw key input did not reach the display");

    let cleared = harness
        .act(serde_json::json!({
            "action": "key",
            "window": id,
            "key": "escape",
            "activate": true,
        }))
        .await;
    println!("escape:\n{cleared}");
    let display = wait_for_display(&harness, id, "0").await;
    println!("display after escape: {display:?}");
    assert_eq!(display, "0", "Escape did not clear the display");

    // 3. A screenshot of this window: the reported scale must match the image.
    let output = harness
        .observe_output(serde_json::json!({"action": "screenshot", "window": id}))
        .await;
    assert!(!output.is_error, "screenshot failed: {}", output.content);
    let text = output.content;
    println!("screenshot:\n{text}");
    let media = output.metadata["image"]["media_type"]
        .as_str()
        .expect("the screenshot carries an image part");
    assert_eq!(media, "image/png");
    let data = output.metadata["image"]["data"]
        .as_str()
        .expect("the image part carries data");
    use base64::Engine as _;
    let png = base64::engine::general_purpose::STANDARD
        .decode(data)
        .expect("valid base64 image data");
    let decoded = image::load_from_memory(&png).expect("a decodable PNG");
    let reported = text
        .lines()
        .find_map(|line| line.strip_prefix("image: "))
        .and_then(|line| line.split_whitespace().next())
        .and_then(|size| size.split_once('x'))
        .expect("the text reports the image dimensions");
    assert_eq!(
        (decoded.width(), decoded.height()),
        (
            reported.0.parse().expect("width"),
            reported.1.parse().expect("height")
        )
    );
    let scale: f64 = text
        .lines()
        .find_map(|line| line.strip_prefix("scale: "))
        .and_then(|line| line.split_whitespace().next())
        .and_then(|value| value.parse().ok())
        .expect("the text reports the screenshot scale");
    // The screenshot reports the bounds it captured. The window line from the
    // first discovery can predate a restore animation (226x402 before the
    // 230x408 frame), so projecting a stale width would compare two frames.
    let captured_window = text
        .lines()
        .find_map(|line| line.strip_prefix("window: "))
        .expect("the screenshot reports the captured window");
    let (left, top, logical_width, logical_height) = bounds(captured_window);
    let projected = logical_width * scale;
    assert!(
        (projected - f64::from(decoded.width())).abs() <= 2.0,
        "scale {scale} projects {logical_width} points to {projected} px, \
         but the image is {} px wide",
        decoded.width()
    );

    let map = &output.metadata["screenshot"];
    assert_eq!(map["window"], id);
    assert_eq!(map["width"], decoded.width());
    assert_eq!(map["height"], decoded.height());
    let sx = map["scale_x"].as_f64().unwrap();
    let sy = map["scale_y"].as_f64().unwrap();
    assert!((logical_width * sx - f64::from(decoded.width())).abs() <= 2.0);
    assert!((logical_height * sy - f64::from(decoded.height())).abs() <= 2.0);
    let ox = map["origin"]["x"].as_f64().unwrap();
    let oy = map["origin"]["y"].as_f64().unwrap();
    assert!((left - ox).abs() <= 0.5 && (top - oy).abs() <= 0.5);

    // Point only inside the owned fixture. Use the live AX center as
    // ground truth, convert it to pixels and verify the delivered click.
    let tree = harness.tree(id).await;
    let (x, y, w, h) = bounds(
        tree.lines()
            .find(|line| line.contains("AXButton \"7\""))
            .unwrap(),
    );
    let click = serde_json::json!({
        "action": "click", "window": id, "capture_id": map["capture_id"].as_str().unwrap(),
        "x": (x + w / 2.0 - ox) * sx, "y": (y + h / 2.0 - oy) * sy,
    });
    let clicked = harness.act(click.clone()).await;
    assert_eq!(wait_for_display(&harness, id, "7").await, "7", "{clicked}");
    let replay = harness
        .act
        .execute(click, harness.context.clone(), CancellationToken::new())
        .await
        .unwrap();
    assert!(
        replay.is_error && replay.content.contains("capture_id"),
        "{replay:?}"
    );
    assert_eq!(replay.metadata["computer_action"]["status"], "rejected");
    println!("capture pixel click verified, replay rejected");

    // Exercise activation only against this fixture. Never activate whatever
    // unrelated process happened to own the user's previous frontmost window.
    let activation = harness
        .act(serde_json::json!({"action": "activate_app", "pid": app_pid}))
        .await;
    let after = harness.observe(serde_json::json!({"action": "apps"})).await;
    assert_eq!(frontmost_pid(&after), Some(app_pid), "{activation}");
    if placement.is_some() {
        let restored = harness.act(frame(old_x as i32, old_y as i32)).await;
        assert!(restored.contains("status: applied"), "{restored}");
    }
    let marker = calculator.marker.clone();
    drop(calculator);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Calculator::owns(app_pid, &marker) {
        assert!(Instant::now() < deadline, "test Calculator remained alive");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[test]
fn display_matches_both_calculator_identifier_formats() {
    for id in ["StandardInputView", "StandardInputView;value:7"] {
        let tree = format!(
            "AXScrollArea id=\"{id}\"\nSelector:(null)\n  AXStaticText \"编辑字段\" value=\"7\""
        );
        assert_eq!(input_display(&tree).as_deref(), Some("7"), "{id}");
    }
}
