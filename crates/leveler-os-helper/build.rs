//! Compiles the per-user helper application.
//!
//! On macOS the helper is a real `.app` bundle: LaunchServices must start it so
//! UserNotifications and Apple Events have a stable application identity. The
//! compiled binary and manifest are embedded in the Rust build, so the same
//! binary works from Homebrew, a desktop bundle or a development build.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=helper/macos/main.swift");
    println!("cargo:rerun-if-changed=helper/macos/Info.plist");
    println!("cargo:rerun-if-changed=helper/windows/leveler-notify.ps1");
    println!("cargo:rerun-if-env-changed=SWIFTC");
    if std::env::var("CARGO_CFG_TARGET_OS").ok().as_deref() != Some("macos") {
        return;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let binary = out.join("CodeLeveler Helper.app/Contents/MacOS/leveler-helper");
    if compile_macos_helper(&out).is_none() {
        if let Some(parent) = binary.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&binary, []);
    }
}

fn compile_macos_helper(out: &Path) -> Option<PathBuf> {
    let swiftc = std::env::var("SWIFTC").unwrap_or_else(|_| "/usr/bin/swiftc".to_string());
    if !Path::new(&swiftc).exists() {
        println!("cargo:warning=swiftc not found; the OS helper was not built");
        return None;
    }
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = manifest.join("helper/macos/main.swift");
    let plist = manifest.join("helper/macos/Info.plist");
    let app = out.join("CodeLeveler Helper.app");
    let contents = app.join("Contents");
    let macos = contents.join("MacOS");
    std::fs::create_dir_all(&macos).ok()?;
    let binary = macos.join("leveler-helper");
    let compiled = Command::new(&swiftc)
        .arg("-O")
        .arg("-o")
        .arg(&binary)
        .arg(&source)
        .arg("-framework")
        .arg("AppKit")
        .arg("-framework")
        .arg("UserNotifications")
        .arg("-framework")
        .arg("Foundation")
        .arg("-framework")
        .arg("Carbon")
        .status()
        .ok()?
        .success();
    if !compiled {
        println!("cargo:warning=swiftc failed; the OS helper was not built");
        let _ = std::fs::remove_file(&binary);
        return None;
    }
    std::fs::copy(&plist, contents.join("Info.plist")).ok()?;
    let _ = Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-"])
        .arg(&app)
        .status();
    Some(binary)
}
