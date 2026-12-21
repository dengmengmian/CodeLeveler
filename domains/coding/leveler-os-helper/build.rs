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
    let icon_script = "../../../packaging/scripts/build_macos_icon.sh";
    println!("cargo:rerun-if-changed={icon_script}");
    println!("cargo:rerun-if-changed=../../../assets/brand");
    let resources = out.join("Resources");
    std::fs::create_dir_all(&resources).expect("create helper resources");
    let status = Command::new("/bin/sh")
        .arg(icon_script)
        .arg(resources.join("CodeLeveler.icns"))
        .status()
        .expect("run the desktop icon builder");
    assert!(status.success(), "could not build the helper icon");
    let binary = out.join("leveler-helper");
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
    let binary = out.join("leveler-helper");
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        _ => return None,
    };
    let compiled = Command::new(&swiftc)
        .arg("-O")
        .arg("-target")
        .arg(format!("{arch}-apple-macosx12.0"))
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
    Some(binary)
}
