//! Live round trip through the product tool registry. Run only on macOS 15+
//! with Accessibility and Screen Recording already granted, Swift and ffmpeg.
//! Both documents and both windows belong to this temporary test application.
#![cfg(target_os = "macos")]

use leveler_execution::Workspace;
use leveler_tools::{
    Capabilities, CapabilityPacks, PermissionProfile, ToolContext, ToolOutput, ToolRegistry,
    model_surface,
};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

struct Fixture {
    root: PathBuf,
    launcher: Child,
}

impl Fixture {
    fn launch(root: &Path) -> Self {
        let launcher = Command::new("/usr/bin/open")
            .args(["-g", "-n", "-W"])
            .arg(root.join("Document.app"))
            .arg("--args")
            .arg(root)
            .spawn()
            .unwrap();
        Self {
            root: root.into(),
            launcher,
        }
    }

    async fn wait_for(&self, expected: &str) -> (u32, u64, u64) {
        let deadline = Instant::now() + Duration::from_secs(7);
        loop {
            if let Ok(summary) = fs::read_to_string(self.root.join("observation")) {
                let fields: Vec<_> = summary.split_whitespace().collect();
                assert_eq!(fields[3], "background", "focus/pointer conflict: {summary}");
                assert_eq!(&fields[5..], ["Ready", "Sibling"], "sibling changed");
                if fields[4] == expected {
                    return (
                        fields[0].parse().unwrap(),
                        fields[1].parse().unwrap(),
                        fields[2].parse().unwrap(),
                    );
                }
            }
            assert!(
                Instant::now() < deadline,
                "fixture never reported {expected}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::write(self.root.join("quit"), "");
        let deadline = Instant::now() + Duration::from_secs(4);
        while self.launcher.try_wait().ok().flatten().is_none() {
            if Instant::now() >= deadline {
                let _ = self.launcher.kill();
                let _ = self.launcher.wait();
                break;
            }
            std::thread::park_timeout(Duration::from_millis(20));
        }
    }
}

fn compile_fixture(root: &Path) -> PathBuf {
    let contents = root.join("Document.app/Contents");
    fs::create_dir_all(contents.join("MacOS")).unwrap();
    fs::write(
        contents.join("Info.plist"),
        r#"<plist version="1.0"><dict>
        <key>CFBundleExecutable</key><string>document-fixture</string>
        <key>CFBundleIdentifier</key><string>test.leveler.document</string>
        <key>CFBundlePackageType</key><string>APPL</string>
        <key>LSUIElement</key><true/>
    </dict></plist>"#,
    )
    .unwrap();
    let binary = contents.join("MacOS/document-fixture");
    assert!(
        Command::new("swiftc")
            .args(["tests/computer_document.swift", "-o"])
            .arg(&binary)
            .status()
            .unwrap()
            .success()
    );
    binary
}

struct Harness {
    tools: ToolRegistry,
    owner: ToolContext,
    token: CancellationToken,
}
impl Harness {
    fn new(root: &Path) -> Self {
        let tools = model_surface(
            CapabilityPacks {
                computer_use: true,
                ..CapabilityPacks::NONE
            },
            &Capabilities::in_process(Arc::new(leveler_core::environment().clone()))
                .with_computer_use(Arc::new(leveler_cua::ComputerUse::new())),
        );
        let owner = ToolContext::new(Workspace::new(root).unwrap(), PermissionProfile::Assisted)
            .with_session_scope("document-fixture")
            .with_writer_scope("document-writer");
        Self {
            tools,
            owner,
            token: CancellationToken::new(),
        }
    }

    async fn run(&self, name: &str, args: Value) -> ToolOutput {
        let action = args["action"].clone();
        let output = self
            .tools
            .execute(name, args, self.owner.clone(), self.token.clone())
            .await
            .unwrap();
        assert!(!output.is_error, "{name} {action}: {}", output.content);
        output
    }

    async fn tree(&self, id: u64) -> String {
        self.run(
            "computer_observe",
            json!({"action":"tree","window":id,"depth":7}),
        )
        .await
        .content
    }

    async fn windows(&self, (pid, window, sibling): (u32, u64, u64)) {
        let list = self
            .run(
                "computer_observe",
                json!({"action":"windows","app":pid.to_string()}),
            )
            .await
            .content;
        assert_ne!(window, sibling);
        for id in [window, sibling] {
            assert!(
                list.lines()
                    .any(|line| line.starts_with(&format!("id={id} pid={pid} "))
                        && line.contains("title=\"Document.txt\"")),
                "{list}"
            );
        }
    }
}

fn reference<'a>(tree: &'a str, id: &str) -> &'a str {
    tree.lines()
        .find(|line| line.contains(&format!("id={id:?}")))
        .and_then(|line| line.split_whitespace().find_map(|s| s.strip_prefix("ref=")))
        .unwrap_or_else(|| panic!("missing {id} in {tree}"))
}

// Decode actual movie frames and inspect visible text in a separate local
// Vision process. The reader receives no input text, app state or AX data.
fn verify_frames(root: &Path, binary: &Path, movie: &Path, text: &str) {
    let frames = root.join("frames");
    fs::create_dir(&frames).unwrap();
    assert!(
        Command::new("ffmpeg")
            .args(["-v", "error", "-xerror", "-i"])
            .arg(movie)
            .args(["-vf", "fps=4"])
            .arg(frames.join("%04d.png"))
            .status()
            .unwrap()
            .success()
    );
    let mut images: Vec<_> = fs::read_dir(&frames)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    images.sort();
    assert!(images.len() >= 3);
    let output = Command::new(binary)
        .arg("--read-frames")
        .args(&images)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let decoded = String::from_utf8(output.stdout).unwrap();
    eprintln!("Decoded {} samples at 4 fps:\n{decoded}", images.len());
    let mut frames = decoded.lines();
    for (state, value) in [("Ready", "Original"), ("Edited", text), ("Saved", text)] {
        assert!(
            frames.any(|line| line.contains(state) && line.contains(value)),
            "missing {state}: {value}"
        );
    }
    assert!(!decoded.contains("Sibling"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a stable interactive macOS session; writes only test documents, records only the owned target window"]
async fn save_and_reopen_one_of_two_same_named_documents() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for (dir, value) in [("target", "Original"), ("sibling", "Sibling")] {
        fs::create_dir(root.join(dir)).unwrap();
        fs::write(root.join(dir).join("Document.txt"), value).unwrap();
    }
    let binary = compile_fixture(root);
    let fixture = Fixture::launch(root);
    let ids = fixture.wait_for("Ready").await;
    let (pid, window, sibling) = ids;
    let harness = Harness::new(root);
    harness.windows(ids).await;
    let started = harness
        .run(
            "computer_record",
            json!({
                "action":"start","window":window,"pid":pid,"path":"document.mp4","max_seconds":20
            }),
        )
        .await;
    let recording = started.metadata["recording"]["recording_id"]
        .as_str()
        .unwrap();
    assert!(harness.tree(sibling).await.contains("value=\"Sibling\""));
    let before = harness.tree(window).await;
    assert!(before.contains("value=\"Original\""), "{before}");
    let text = format!("Report {pid}");
    eprintln!("Target window {window}, sibling {sibling}, document text {text}");
    tokio::time::sleep(Duration::from_millis(850)).await;
    let edited = harness
        .run(
            "computer_act",
            json!({"action":"type","window":window,
        "reference":reference(&before,"document-field"),"text":text}),
        )
        .await;
    assert_eq!(
        edited.metadata["computer_action"]["status"], "applied",
        "{}",
        edited.content
    );
    fixture.wait_for("Edited").await;
    let view = harness.tree(window).await;
    assert!(view.contains(&format!("value={text:?}")), "{view}");
    assert_eq!(
        fs::read_to_string(root.join("target/Document.txt")).unwrap(),
        "Original"
    );
    tokio::time::sleep(Duration::from_millis(850)).await;
    let saved = harness
        .run(
            "computer_act",
            json!({"action":"click","window":window,
        "reference":reference(&view,"save-document")}),
        )
        .await;
    assert_eq!(saved.metadata["computer_action"]["status"], "called_only");
    fixture.wait_for("Saved").await;
    assert_eq!(
        fs::read_to_string(root.join("target/Document.txt")).unwrap(),
        text
    );
    assert_eq!(
        fs::read_to_string(root.join("sibling/Document.txt")).unwrap(),
        "Sibling"
    );
    assert!(harness.tree(sibling).await.contains("value=\"Sibling\""));
    tokio::time::sleep(Duration::from_millis(850)).await;
    let stop = harness
        .run(
            "computer_record",
            json!({"action":"stop","recording_id":recording}),
        )
        .await;
    let data = &stop.metadata["recording"];
    assert_eq!(data["state"], "completed");
    assert_eq!(data["target"], json!({"window":{"id":window,"pid":pid}}));
    assert_eq!(data["path"], "document.mp4");
    assert_eq!(data["finalized"], true);
    eprintln!("Recording: {}", stop.content);
    fixture.wait_for("Saved").await;
    drop(fixture);
    fs::remove_file(root.join("observation")).unwrap();
    fs::remove_file(root.join("quit")).unwrap();
    let reopened = Fixture::launch(root);
    let ids = reopened.wait_for("Ready").await;
    assert_ne!(ids.0, pid);
    let fresh = Harness::new(root);
    fresh.windows(ids).await;
    assert!(fresh.tree(ids.1).await.contains(&format!("value={text:?}")));
    assert!(fresh.tree(ids.2).await.contains("value=\"Sibling\""));
    reopened.wait_for("Ready").await;
    drop(reopened);
    eprintln!(
        "Reopened from disk in new process {}, sibling unchanged. No foreground or pointer changes during the monitored operations.",
        ids.0
    );
    let movie = root.join("document.mp4");
    verify_frames(root, &binary, &movie, &text);
    if std::env::var_os("LEVELER_CUA_KEEP_DOCUMENT_MOVIE").is_some() {
        let evidence =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs/dev/computer-use-engine");
        let file = format!("tools-document-{pid}.mp4");
        let mut output = fs::File::create_new(evidence.join(&file)).unwrap();
        output.write_all(&fs::read(movie).unwrap()).unwrap();
        eprintln!("Retained synthetic window evidence: {file}");
    }
}
