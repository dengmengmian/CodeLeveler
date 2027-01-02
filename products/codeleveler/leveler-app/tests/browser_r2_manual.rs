//! R2 manual browser configuration: add from a path, view through the same
//! candidate model, save stable default, remove without touching the app.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use leveler_app::browser_config::{
    add_custom_from_path, remove_custom, save_default, view_with_input,
};
use leveler_app::global_config::GlobalConfig;
use leveler_browser::{
    CandidateOrigin, CandidateTrust, DiscoveryInput, OsApplication, SignatureInfo,
    discover_from_input,
};

struct TempDir(PathBuf);
impl TempDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "leveler-r2-manual-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn env(root: &Path) -> leveler_core::EnvSnapshot {
    let bin = root.join("empty-bin");
    std::fs::create_dir_all(&bin).unwrap();
    leveler_core::EnvSnapshot::new(
        [
            (OsString::from("HOME"), root.as_os_str().to_os_string()),
            (OsString::from("PATH"), bin.as_os_str().to_os_string()),
        ],
        root.to_path_buf(),
        root.to_path_buf(),
    )
}

fn write_exe(path: &Path) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, "#!/bin/sh\nexit 7\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn manual_entry_is_visible_effective_and_removal_clears_default_only() {
    let tmp = TempDir::new("view-remove");
    let e = env(tmp.path());
    let config_path = tmp.path().join("config.toml");
    let exe = tmp.path().join("My Browser.app/Contents/MacOS/My Browser");
    write_exe(&exe);
    std::fs::write(
        &config_path,
        format!(
            "default_model = \"p/m\"\n\n[browser]\ndefault = \"my-browser\"\n\n[[browser.custom]]\nid = \"my-browser\"\nname = \"My Browser\"\nexecutable = \"{}\"\n",
            exe.display().to_string().replace('\\', "\\\\")
        ),
    )
    .unwrap();
    let view = view_with_input(&config_path, &e, &DiscoveryInput::default()).unwrap();
    assert_eq!(view.configured.as_deref(), Some("my-browser"));
    assert_eq!(view.configured_label.as_deref(), Some("My Browser"));
    assert_eq!(view.effective_candidate.as_deref(), Some("my-browser"));
    assert_eq!(view.effective_label.as_deref(), Some("My Browser"));
    assert_eq!(view.discovered.len(), 1);
    let row = &view.discovered[0];
    assert_eq!(row.id, "my-browser");
    assert_eq!(row.source, "manual");
    assert_eq!(row.state, "candidate");
    assert!(!row.auto_eligible);
    assert_eq!(row.verification.state, "unverified");
    assert!(view.restart_required.is_empty());

    // Saving another default preserves the custom table and unrelated keys.
    save_default(&config_path, Some("auto-not-allowed")).unwrap_err();
    save_default(&config_path, Some("chrome")).unwrap();
    let text = std::fs::read_to_string(&config_path).unwrap();
    assert!(text.contains("default_model = \"p/m\""));
    assert!(text.contains("[[browser.custom]]"));
    assert!(text.contains("id = \"my-browser\""));
    assert!(text.contains("default = \"chrome\""));
    drop(view);

    // Removing a manual entry that is NOT the current default leaves the
    // default and unrelated keys intact.
    let outcome = remove_custom(&config_path, "my-browser").unwrap();
    assert!(!outcome.default_cleared);
    let text = std::fs::read_to_string(&config_path).unwrap();
    assert!(!text.contains("my-browser"));
    assert!(text.contains("default = \"chrome\""));
    assert!(text.contains("default_model = \"p/m\""));
    assert!(GlobalConfig::from_toml_str(&text).is_ok());
    // The browser application/exe itself is untouched (config-only removal).
    assert!(exe.exists());
    assert!(remove_custom(&config_path, "my-browser").is_err());

    // Removing the configured default reports clearing it explicitly.
    std::fs::write(
        &config_path,
        format!(
            "default_model = \"p/m\"\n\n[browser]\ndefault = \"my-browser\"\n\n[[browser.custom]]\nid = \"my-browser\"\nname = \"My Browser\"\nexecutable = \"{}\"\n",
            exe.display().to_string().replace('\\', "\\\\")
        ),
    )
    .unwrap();
    let outcome = remove_custom(&config_path, "my-browser").unwrap();
    assert!(outcome.default_cleared);
    let text = std::fs::read_to_string(&config_path).unwrap();
    assert!(!text.contains("default = \"my-browser\""));
    assert!(text.contains("default_model = \"p/m\""));
    assert!(GlobalConfig::from_toml_str(&text).is_ok());
}

#[test]
fn add_custom_from_path_resolves_app_bundle_and_rejects_duplicates() {
    let tmp = TempDir::new("add");
    let e = env(tmp.path());
    let config_path = tmp.path().join("config.toml");
    std::fs::write(&config_path, "default_model = \"p/m\"\n").unwrap();
    let app = tmp.path().join("Apps/My Browser.app");
    let exe = app.join("Contents/MacOS/My Browser");
    write_exe(&exe);
    #[cfg(target_os = "macos")]
    std::fs::write(
        app.join("Contents/Info.plist"),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>My Browser</string>
<key>CFBundleDisplayName</key><string>My Browser</string>
<key>CFBundleIdentifier</key><string>com.example.mybrowser</string>
<key>CFBundleShortVersionString</key><string>1.2.3</string>
</dict></plist>
"#,
    )
    .unwrap();

    let added = add_custom_from_path(&config_path, &app, None).unwrap();
    assert_eq!(added.name, "My Browser");
    assert_eq!(added.id, "custom-my-browser");
    assert_eq!(added.executable, exe);
    assert_eq!(added.application_path.as_deref(), Some(app.as_path()));
    let text = std::fs::read_to_string(&config_path).unwrap();
    assert!(text.contains("default_model = \"p/m\""));
    assert!(text.contains("[[browser.custom]]"));
    let parsed = GlobalConfig::from_toml_str(&text).unwrap();
    let cfg = parsed.browser_configuration();
    assert_eq!(cfg.custom.len(), 1);
    assert_eq!(cfg.custom[0].id, "custom-my-browser");

    // Same executable selected again is rejected with an explicit duplicate error.
    let err = add_custom_from_path(&config_path, &app, None).unwrap_err();
    assert!(err.to_string().contains("已手动添加"), "{err}");

    // A path that is auto-discovered must not be duplicated as a manual entry.
    let input = DiscoveryInput {
        applications: vec![OsApplication {
            bundle_id: Some("com.example.mybrowser".into()),
            desktop_id: None,
            display_name: "My Browser".into(),
            executable: Some(exe.clone()),
            application_path: Some(app.clone()),
            version: Some("1.2.3".into()),
            url_schemes: vec!["http".into(), "https".into()],
            framework_hint: Some("Chromium".into()),
            origin: CandidateOrigin::LaunchServices,
            trust: CandidateTrust::Registered,
            launch_block: None,
            signature: SignatureInfo::default(),
        }],
        default_browser_bundle: None,
        default_desktop_id: None,
    };
    let report = discover_from_input(&e, &input);
    let err = add_custom_from_path(&config_path, &app, Some(&report)).unwrap_err();
    assert!(
        err.to_string().contains("已被自动发现") || err.to_string().contains("已手动添加"),
        "{err}"
    );

    // Setting the manual entry as configured default resolves through discovery.
    save_default(&config_path, Some(&added.id)).unwrap();
    let view = view_with_input(&config_path, &e, &DiscoveryInput::default()).unwrap();
    assert_eq!(view.effective_candidate.as_deref(), Some(added.id.as_str()));
    assert_eq!(view.discovered.len(), 1);
    assert_eq!(view.discovered[0].state, "candidate");
}
