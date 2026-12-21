#![cfg(target_os = "macos")]

use std::os::unix::fs::PermissionsExt;
use std::process::Command;

#[test]
fn computer_use_prefers_the_packaged_companion_then_the_users_install() {
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let cli = bin.join("leveler");
    std::fs::copy(env!("CARGO_BIN_EXE_leveler"), &cli).unwrap();
    let run = || {
        Command::new(&cli)
            .env("HOME", root.path())
            .args(["computer-use", "describe", "click"])
            .output()
            .unwrap()
    };
    for location in ["Applications", "libexec"] {
        let tools = root
            .path()
            .join(location)
            .join("Leveler Companion.app/Contents/MacOS");
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::write(tools.parent().unwrap().join("Info.plist"), "fixture").unwrap();
        for file in ["leveler-helper", "leveler-desktop-host"] {
            let path = tools.join(file);
            std::fs::write(&path, format!("#!/bin/sh\necho {location} \"$@\"\n")).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let result = run();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            String::from_utf8(result.stdout).unwrap(),
            format!("{location} describe click\n")
        );
    }
}
