//! The installed per-user OS helper.
//!
//! Notifications and Apple Events automation need a stable application
//! identity. A plain command-line process is not that identity: macOS refuses
//! UserNotifications for it and attributes Apple Events to the terminal (or to
//! the launchd job), not to CodeLeveler. This crate installs one real `.app`
//! bundle under the user's Application Support directory and exchanges one
//! JSON request for one JSON response.
//!
//! The helper is also the Apple Events authority for scheduled mail. The
//! dispatcher runs from launchd, where no consent prompt can appear; the
//! helper was granted once from a user surface and sends on the schedule's
//! behalf.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

/// The helper app as embedded in this build.
#[cfg(target_os = "macos")]
const MACOS_HELPER_BINARY: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/leveler-helper"));
#[cfg(target_os = "macos")]
const MACOS_HELPER_PLIST: &[u8] = include_bytes!("../helper/macos/Info.plist");
#[cfg(target_os = "macos")]
const MACOS_HELPER_ICON: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/Resources/CodeLeveler.icns"));

/// One exchange with the installed helper.
///
/// `timeout` bounds the whole call. A helper operation that runs a child
/// script carries its own shorter deadline inside the request.
pub async fn exchange(payload: Value, timeout: Duration) -> Result<Value, String> {
    let launch = resolve_launch()?;
    let activate = payload
        .get("activate")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let body = serde_json::to_string(&payload)
        .map_err(|error| format!("could not encode the helper request: {error}"))?;
    match launch {
        Launch::MacApp(app) => exchange_with_app(&app, &body, activate, timeout).await,
        Launch::Direct { program, args } => exchange_direct(&program, &args, &body, timeout).await,
    }
}

/// Install (or refresh) the helper without sending a request. Preflight uses
/// this to make the app path and its permissions observable.
pub fn install() -> Result<PathBuf, String> {
    #[cfg(target_os = "macos")]
    {
        install_macos_helper()
    }
    #[cfg(windows)]
    {
        install_windows_script()
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        Err(format!(
            "the OS helper is not implemented on {}",
            std::env::consts::OS
        ))
    }
}

/// Whether this build is running on a platform with a helper.
pub const fn supported() -> bool {
    cfg!(any(target_os = "macos", windows))
}

enum Launch {
    MacApp(PathBuf),
    Direct { program: PathBuf, args: Vec<String> },
}

fn resolve_launch() -> Result<Launch, String> {
    if let Some(path) = std::env::var_os("LEVELER_OS_HELPER") {
        return launch_from_path(PathBuf::from(path));
    }
    #[cfg(target_os = "macos")]
    {
        return install_macos_helper().map(Launch::MacApp);
    }
    #[cfg(windows)]
    {
        return install_windows_script().map(windows_launch);
    }
    #[allow(unreachable_code)]
    Err(format!(
        "the OS helper is not implemented on {}",
        std::env::consts::OS
    ))
}

fn launch_from_path(path: PathBuf) -> Result<Launch, String> {
    if !path.exists() {
        return Err("the configured OS helper does not exist".into());
    }
    if path.extension().and_then(|ext| ext.to_str()) == Some("app") {
        return Ok(Launch::MacApp(path));
    }
    if path.extension().and_then(|ext| ext.to_str()) == Some("ps1") {
        return Ok(windows_launch(path));
    }
    Ok(Launch::Direct {
        program: path,
        args: Vec::new(),
    })
}

fn windows_launch(script: PathBuf) -> Launch {
    Launch::Direct {
        program: PathBuf::from("powershell.exe"),
        args: vec![
            "-NoProfile".to_string(),
            "-NonInteractive".to_string(),
            "-ExecutionPolicy".to_string(),
            "Bypass".to_string(),
            "-File".to_string(),
            script.display().to_string(),
        ],
    }
}

#[cfg(windows)]
fn install_windows_script() -> Result<PathBuf, String> {
    let base = std::env::var_os("LOCALAPPDATA")
        .ok_or_else(|| "LOCALAPPDATA is not set; cannot install the OS helper".to_string())?;
    let directory = PathBuf::from(base).join("CodeLeveler").join("helper");
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("could not create {}: {error}", directory.display()))?;
    let path = directory.join("leveler-notify.ps1");
    let body = include_str!("../helper/windows/leveler-notify.ps1");
    if std::fs::read_to_string(&path).ok().as_deref() != Some(body) {
        std::fs::write(&path, body)
            .map_err(|error| format!("could not write the OS helper: {error}"))?;
    }
    Ok(path)
}

/// Locate the same installed app for desktop actions and OS requests.
#[cfg(target_os = "macos")]
pub fn installed_companion() -> Result<Option<PathBuf>, String> {
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let directory = executable.parent().ok_or("missing executable directory")?;
    let home = std::env::home_dir().ok_or("missing home directory")?;
    find_companion(directory, &home)
}

#[cfg(target_os = "macos")]
fn find_companion(directory: &Path, home: &Path) -> Result<Option<PathBuf>, String> {
    let mut locations = vec![directory.to_path_buf()];
    if directory.ends_with("bin")
        && let Some(prefix) = directory.parent()
    {
        locations.push(prefix.join("libexec"));
    }
    if directory.ends_with("Contents/Resources/runtime") {
        locations.push(directory.ancestors().nth(2).unwrap().join("Helpers"));
    }
    locations.push(home.join("Applications"));
    locations.push(PathBuf::from("/Applications"));
    for location in locations {
        let app = location.join("Leveler Companion.app");
        if !app.try_exists().map_err(|error| error.to_string())? {
            continue;
        }
        for file in [
            "Info.plist",
            "MacOS/leveler-helper",
            "MacOS/leveler-desktop-host",
        ] {
            if !app.join("Contents").join(file).is_file() {
                return Err(format!(
                    "incomplete Leveler Companion installation: missing {file}"
                ));
            }
        }
        return Ok(Some(app));
    }
    Ok(None)
}

#[cfg(target_os = "macos")]
// The embedded helper is empty only when build.rs could not compile the Swift
// helper (no swiftc or a failed build). Clippy sees this build's non-empty
// value and calls the guard dead; it is a real cross-build check.
#[allow(clippy::const_is_empty)]
fn install_macos_helper() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| !home.as_os_str().is_empty())
        .ok_or_else(|| "HOME is not set; cannot install the OS helper".to_string())?;
    if let Some(companion) = installed_companion()? {
        return Ok(companion);
    }
    if MACOS_HELPER_BINARY.is_empty() {
        return Err("this build has no macOS OS helper".into());
    }
    let base = home
        .join("Library")
        .join("Application Support")
        .join("CodeLeveler")
        .join("Companion");
    let app = base.join("Leveler Companion.app");
    let binary = app.join("Contents").join("MacOS").join("leveler-helper");
    let plist = app.join("Contents").join("Info.plist");
    let icon = app.join("Contents/Resources/CodeLeveler.icns");
    let current_binary = std::fs::read(&binary).ok();
    let current_plist = std::fs::read(&plist).ok();
    if current_binary.as_deref() == Some(MACOS_HELPER_BINARY)
        && current_plist.as_deref() == Some(MACOS_HELPER_PLIST)
        && std::fs::read(&icon).ok().as_deref() == Some(MACOS_HELPER_ICON)
    {
        return Ok(app);
    }

    std::fs::create_dir_all(&base)
        .map_err(|error| format!("could not create {}: {error}", base.display()))?;
    let staging = base.join(format!(
        "Leveler Companion.staging-{}.app",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&staging);
    let staging_binary = staging
        .join("Contents")
        .join("MacOS")
        .join("leveler-helper");
    std::fs::create_dir_all(
        staging_binary
            .parent()
            .expect("the staging binary always has a parent"),
    )
    .map_err(|error| format!("could not create the helper staging directory: {error}"))?;
    std::fs::write(&staging_binary, MACOS_HELPER_BINARY)
        .map_err(|error| format!("could not write the OS helper: {error}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staging_binary, std::fs::Permissions::from_mode(0o755))
            .map_err(|error| format!("could not make the OS helper executable: {error}"))?;
    }
    std::fs::write(
        staging.join("Contents").join("Info.plist"),
        MACOS_HELPER_PLIST,
    )
    .map_err(|error| format!("could not write the OS helper manifest: {error}"))?;
    let resources = staging.join("Contents/Resources");
    std::fs::create_dir_all(&resources)
        .map_err(|error| format!("could not create helper resources: {error}"))?;
    std::fs::write(resources.join("CodeLeveler.icns"), MACOS_HELPER_ICON)
        .map_err(|error| format!("could not write the OS helper icon: {error}"))?;
    sign_macos_helper(&staging)?;

    let _ = std::fs::remove_dir_all(&app);
    let _ = std::fs::remove_dir_all(
        home.join("Library")
            .join("Application Support")
            .join("CodeLeveler")
            .join("Reminders"),
    );
    if let Err(error) = std::fs::rename(&staging, &app) {
        let _ = std::fs::remove_dir_all(&staging);
        let installed = std::fs::read(&binary).ok().as_deref() == Some(MACOS_HELPER_BINARY);
        if !installed {
            return Err(format!(
                "could not install the OS helper at {}: {error}",
                app.display()
            ));
        }
    }
    register_macos_helper(&app)?;
    Ok(app)
}

#[cfg(target_os = "macos")]
fn sign_macos_helper(app: &Path) -> Result<(), String> {
    let output = std::process::Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-"])
        .arg(app)
        .output()
        .map_err(|error| format!("could not sign the OS helper: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("could not sign the OS helper: {}", stderr.trim()));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn register_macos_helper(app: &Path) -> Result<(), String> {
    let register = Path::new(
        "/System/Library/Frameworks/CoreServices.framework/Frameworks/\
         LaunchServices.framework/Support/lsregister",
    );
    if register.exists() {
        let output = std::process::Command::new(register)
            .arg("-f")
            .arg(app)
            .output()
            .map_err(|error| format!("could not register the OS helper: {error}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "could not register the OS helper: {}",
                stderr.trim()
            ));
        }
    }
    Ok(())
}

async fn exchange_with_app(
    app: &Path,
    payload: &str,
    activate: bool,
    timeout: Duration,
) -> Result<Value, String> {
    let directory = tempfile::Builder::new()
        .prefix("leveler-helper-")
        .tempdir()
        .map_err(|error| format!("could not create a helper request directory: {error}"))?;
    let request_path = directory.path().join("request.json");
    let response_path = directory.path().join("response.json");
    std::fs::write(&request_path, payload)
        .map_err(|error| format!("could not write the helper request: {error}"))?;

    let mut command = tokio::process::Command::new("/usr/bin/open");
    if !activate {
        command.arg("-g");
    }
    let child = command
        .args(["-n", "-W", "-a"])
        .arg(app)
        .arg("--args")
        .arg(&request_path)
        .arg(&response_path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("could not start the OS helper: {error}"))?;
    let output = match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(result) => result.map_err(|error| format!("the OS helper failed: {error}"))?,
        Err(_) => return Err("the OS helper timed out".into()),
    };
    let response = std::fs::read_to_string(&response_path).ok();
    if let Some(response) = response.filter(|text| !text.trim().is_empty()) {
        return serde_json::from_str(response.trim()).map_err(|error| {
            format!("the OS helper returned a result this process could not read: {error}")
        });
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    if stderr.is_empty() {
        return Err(format!(
            "the OS helper exited {} without a result",
            output.status
        ));
    }
    Err(format!(
        "the OS helper exited {} without a result: {stderr}",
        output.status
    ))
}

async fn exchange_direct(
    program: &Path,
    args: &[String],
    payload: &str,
    timeout: Duration,
) -> Result<Value, String> {
    let mut child = tokio::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("could not start the OS helper: {error}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "the OS helper did not accept input".to_string())?;
    stdin
        .write_all(payload.as_bytes())
        .await
        .map_err(|error| format!("could not write the OS helper request: {error}"))?;
    drop(stdin);
    let output = match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(result) => result.map_err(|error| format!("the OS helper failed: {error}"))?,
        Err(_) => return Err("the OS helper timed out".into()),
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    if line.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr = stderr.trim();
        if stderr.is_empty() {
            return Err(format!(
                "the OS helper exited {} without a result",
                output.status
            ));
        }
        return Err(format!(
            "the OS helper exited {} without a result: {stderr}",
            output.status
        ));
    }
    serde_json::from_str(line).map_err(|error| {
        format!("the OS helper returned a result this process could not read: {error}")
    })
}

/// Build one notification request payload. Kept here so both callers name the
/// same wire keys.
pub fn notification_payload(
    op: &str,
    id: Option<&str>,
    title: Option<&str>,
    body: Option<&str>,
    at: Option<f64>,
) -> Value {
    json!({
        "op": op,
        "id": id,
        "title": title,
        "body": body,
        "at": at,
    })
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #[test]
    fn both_capabilities_share_the_installed_companion() {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("bin");
        let app = bin.join("Leveler Companion.app");
        let contents = app.join("Contents");
        std::fs::create_dir_all(contents.join("MacOS")).unwrap();
        for file in ["Info.plist", "MacOS/leveler-helper"] {
            std::fs::write(contents.join(file), b"fixture").unwrap();
        }
        assert!(super::find_companion(&bin, home.path()).is_err());
        std::fs::write(contents.join("MacOS/leveler-desktop-host"), b"fixture").unwrap();
        assert_eq!(
            super::find_companion(&bin, home.path()).unwrap(),
            Some(app.clone())
        );
        let installed = home.path().join("Applications/Leveler Companion.app");
        std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
        std::fs::rename(app, &installed).unwrap();
        assert_eq!(
            super::find_companion(&bin, home.path()).unwrap(),
            Some(installed)
        );
    }
}
