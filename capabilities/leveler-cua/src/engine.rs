//! Computer Use engine adapter backed by the vendored Cua Driver SDK.
//!
//! The capability keeps its own contract layer (typed observation references,
//! single-use `capture_id`, admission, approval-facing outcomes), but every
//! platform operation runs through the same Cua Driver SDK. There is
//! no second native input, capture, tree or window implementation here.
//!
//! Adapted in part from Cua Driver d7c182f4 (MIT, Copyright (c) 2026 Cua AI,
//! Inc.) result shapes for `get_window_state`, `list_windows` and action
//! results; this adapter is a Leveler addition.

use crate::backend::{Admission, Backend};
use crate::error::{CuaError, CuaResult, PermissionKind};
use crate::types::{
    ActOutcome, ActStatus, ActionKind, AppInfo, Availability, Bounds, Modifier, MouseButton, Node,
    PermissionState, Point, Screenshot, WindowInfo,
};
use base64::Engine as _;
use cua_driver_sdk::{CuaDriver, ImageContent};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

pub(crate) const NAME: &str = "cua-driver";

pub(crate) fn init_thread() {}

pub(crate) fn shutdown_thread() {}

pub(crate) fn new_backend(host: Option<PathBuf>) -> Box<dyn Backend> {
    Box::new(EngineBackend::new(host))
}

fn create_driver(host: Option<PathBuf>) -> CuaResult<Arc<CuaDriver>> {
    #[cfg(target_os = "macos")]
    if let Some(host) = host {
        use cua_driver_sdk::{
            ConfiguredDriverOptions, PrivateWorkerOptions, RuntimeAuthorizationOptions,
            SessionPermissionMode,
        };
        let binary_path = host
            .into_os_string()
            .into_string()
            .map_err(|_| CuaError::Backend {
                backend: NAME,
                detail: "Computer Use host path is not valid UTF-8".into(),
            })?;
        return CuaDriver::create_private_worker(PrivateWorkerOptions {
            binary_path,
            host_bundle_id: "com.codeleveler.companion".into(),
            startup_timeout_ms: None,
            shutdown_timeout_ms: None,
            configured_driver: ConfiguredDriverOptions {
                claude_code_compatibility: false,
                authorization: RuntimeAuthorizationOptions {
                    allowed_modes: vec![SessionPermissionMode::Standard],
                    compatibility_mode: SessionPermissionMode::Standard,
                    compatibility_capability_manifest_path: None,
                    compatibility_bounded_manifest_path: None,
                    unrestricted_acknowledged: false,
                    max_session_ttl_seconds: 3600,
                    max_idle_ttl_seconds: 1800,
                },
            },
            environment: Vec::new(),
            inherit_stderr: true,
        })
        .map_err(|error| CuaError::Backend {
            backend: NAME,
            detail: format!("Leveler Companion is unavailable: {error}"),
        });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = host;
    shared_driver()
}

fn shared_driver() -> CuaResult<Arc<CuaDriver>> {
    static DRIVER: OnceLock<Result<Arc<CuaDriver>, String>> = OnceLock::new();
    match DRIVER.get_or_init(|| {
        #[cfg(target_os = "macos")]
        platform_macos::capture::treat_as_host_owned();
        CuaDriver::create(None).map_err(|error| error.to_string())
    }) {
        Ok(driver) => Ok(driver.clone()),
        Err(error) => Err(CuaError::Backend {
            backend: NAME,
            detail: format!("embedded Cua Driver runtime unavailable: {error}"),
        }),
    }
}

struct Reply {
    text: String,
    structured: Value,
    images: Vec<ImageContent>,
    is_error: bool,
}

struct EngineBackend {
    driver: Option<Arc<CuaDriver>>,
    driver_error: Option<String>,
    #[cfg(target_os = "macos")]
    host: Option<PathBuf>,
    runtime: Option<tokio::runtime::Runtime>,
    /// Delivered screenshot pixels per logical point for a session's window
    /// snapshot. Mirrors the engine's own per-session screenshot context.
    pixel_frames: HashMap<(String, u64), PixelFrame>,
}

#[derive(Clone)]
struct PixelFrame {
    bounds: Bounds,
    per_point_x: f64,
    per_point_y: f64,
}

#[derive(Clone)]
struct RawWindow {
    info: WindowInfo,
    layer: i64,
    kind: Option<String>,
}

impl EngineBackend {
    fn new(host: Option<PathBuf>) -> Self {
        #[cfg(target_os = "macos")]
        let configured_host = host.clone();
        let (driver, driver_error) = match create_driver(host) {
            Ok(driver) => (Some(driver), None),
            Err(error) => (None, Some(error.to_string())),
        };
        let (runtime, runtime_error) = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => (Some(runtime), None),
            Err(error) => (None, Some(error.to_string())),
        };
        Self {
            driver,
            #[cfg(target_os = "macos")]
            host: configured_host,
            driver_error: driver_error.or_else(|| {
                runtime_error.map(|error| format!("cannot start the engine dispatch loop: {error}"))
            }),
            runtime,
            pixel_frames: HashMap::new(),
        }
    }

    fn refresh_observation_host(&mut self) -> CuaResult<()> {
        #[cfg(target_os = "macos")]
        if self.host.is_some()
            && self
                .driver
                .as_ref()
                .is_none_or(|driver| !driver.is_available())
        {
            self.pixel_frames.clear();
            self.driver = Some(create_driver(self.host.clone())?);
            self.driver_error = None;
        }
        Ok(())
    }

    fn ensure_ready(&self) -> CuaResult<(&Arc<CuaDriver>, &tokio::runtime::Runtime)> {
        match (&self.driver, &self.runtime) {
            (Some(driver), Some(runtime)) => Ok((driver, runtime)),
            _ => Err(CuaError::Backend {
                backend: NAME,
                detail: self
                    .driver_error
                    .clone()
                    .unwrap_or_else(|| "embedded Cua Driver runtime unavailable".into()),
            }),
        }
    }

    fn util_session(&self) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        format!(
            "lv-util-{:x}-{:x}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )
    }

    fn call_raw(
        &self,
        session: &str,
        tool: &str,
        mut arguments: Value,
        cancel: Option<(&AtomicBool, Option<Instant>)>,
    ) -> CuaResult<Reply> {
        let (driver, runtime) = self.ensure_ready()?;
        let object = arguments.as_object_mut().ok_or_else(|| CuaError::Backend {
            backend: NAME,
            detail: format!("{tool}: arguments must be an object"),
        })?;
        object
            .entry("session".to_owned())
            .or_insert_with(|| Value::String(session.to_owned()));
        // Leveler's model tools promise background semantic actions do not
        // activate the target application. The trusted adapter forwards this
        // reserved flag; public MCP/CLI calls never set it.
        object.insert("_background_preserve_focus".into(), Value::Bool(true));
        let driver = driver.clone();
        let tool_name = tool.to_owned();
        let result = runtime.block_on(async move {
            let mut call = Box::pin(driver.call_tool_from_trusted_adapter(&tool_name, arguments));
            loop {
                if let Some((flag, deadline)) = cancel {
                    if flag.load(Ordering::Acquire) {
                        return Err(CuaError::Cancelled);
                    }
                    if let Some(deadline) = deadline
                        && Instant::now() >= deadline
                    {
                        return Err(CuaError::Timeout("desktop call deadline expired".into()));
                    }
                }
                tokio::select! {
                    result = &mut call => {
                        return result.map_err(|error| driver_error(tool, error));
                    }
                    _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                }
            }
        })?;
        let structured = match result.structured_json {
            Some(json) => serde_json::from_str(&json).map_err(|error| CuaError::Backend {
                backend: NAME,
                detail: format!("{tool}: invalid structured result: {error}"),
            })?,
            None => Value::Null,
        };
        Ok(Reply {
            text: result.text,
            structured,
            images: result.images,
            is_error: result.is_error,
        })
    }

    fn invoke_checked(
        &self,
        session: &str,
        tool: &str,
        arguments: Value,
        cancel: Option<(&AtomicBool, Option<Instant>)>,
        window: Option<u64>,
        pid: Option<u32>,
    ) -> CuaResult<Reply> {
        let reply = self.call_raw(session, tool, arguments, cancel)?;
        if reply.is_error {
            return Err(tool_error(tool, &reply, window, pid));
        }
        Ok(reply)
    }

    /// One side-effecting engine call. The admission phase distinguishes a
    /// refusal before delivery from a mutation whose receipt was lost.
    fn mutate(
        &mut self,
        session: &str,
        tool: &str,
        arguments: Value,
        admission: &Admission,
        window: Option<u64>,
        pid: Option<u32>,
    ) -> CuaResult<Reply> {
        admission.send(|| {
            let cancel = Some((admission.cancel.as_ref(), Some(admission.deadline)));
            let reply = self.call_raw(session, tool, arguments, cancel)?;
            if reply.is_error {
                return Err(tool_error(tool, &reply, window, pid));
            }
            if effect_of(&reply) == Some("refused") {
                return Err(tool_error(tool, &reply, window, pid));
            }
            Ok(reply)
        })
    }
}

fn driver_error(tool: &str, error: cua_driver_sdk::DriverError) -> CuaError {
    match error {
        cua_driver_sdk::DriverError::InvalidArguments { reason, .. } => {
            CuaError::InvalidAction(format!("{tool}: {reason}"))
        }
        cua_driver_sdk::DriverError::ActionInterrupted { reason, .. } => {
            CuaError::EffectUnknown(format!("{tool} was interrupted: {reason}"))
        }
        cua_driver_sdk::DriverError::Shutdown => CuaError::Backend {
            backend: NAME,
            detail: format!("{tool}: the embedded Cua Driver runtime has been shut down"),
        },
        other => CuaError::Backend {
            backend: NAME,
            detail: format!("{tool}: {other}"),
        },
    }
}

fn code_of(reply: &Reply) -> &str {
    reply
        .structured
        .get("code")
        .and_then(Value::as_str)
        .or_else(|| {
            reply
                .structured
                .pointer("/refusal/code")
                .and_then(Value::as_str)
        })
        .or_else(|| {
            reply
                .structured
                .pointer("/error/code")
                .and_then(Value::as_str)
        })
        .unwrap_or("")
}

fn effect_of(reply: &Reply) -> Option<&str> {
    reply.structured.get("effect").and_then(Value::as_str)
}

fn detail_of(reply: &Reply) -> String {
    if let Some(summary) = reply
        .structured
        .get("summary")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
    {
        return summary.trim().to_owned();
    }
    let text = reply.text.trim();
    if text.is_empty() {
        "accepted".to_owned()
    } else {
        text.to_owned()
    }
}

#[cfg(any(target_os = "macos", test))]
fn accessibility_permission_state(accessibility: bool, all_apps: Option<bool>) -> PermissionState {
    if all_apps == Some(true) {
        PermissionState::Granted
    } else if !accessibility {
        PermissionState::Denied
    } else if all_apps == Some(false) {
        PermissionState::Partial
    } else {
        PermissionState::Unknown
    }
}

fn accessibility_settings_path() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        platform_macos::permissions::status::accessibility_settings_path()
    }
    #[cfg(not(target_os = "macos"))]
    {
        "System Settings"
    }
}

fn ax_api_disabled_in(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("kaxerrorapidisabled")
        || lower.contains("axerror -25211")
        || lower.contains("-25211")
        || lower.contains("not allowed to make accessibility requests")
}

fn verification_result(reply: Reply, pid: u32) -> CuaResult<Value> {
    let mut result = reply.structured;
    if !matches!(
        result["status"].as_str(),
        Some("satisfied" | "unsatisfied" | "unknown")
    ) || (result["status"] == "satisfied" && result["stable"] != true)
    {
        return Err(CuaError::Backend {
            backend: NAME,
            detail: "invalid or unstable verification response".into(),
        });
    }
    let unknown = result["status"] == "unknown";
    // Only an unavailable observation carries a driver error. Other
    // predicates and the reply summary may contain arbitrary UI text.
    if let Some(predicates) = result["predicates"].as_array_mut() {
        for predicate in predicates {
            if unknown
                && predicate["status"] == "unknown"
                && predicate["unknown_reason"] == "observation_unavailable"
                && let Some(raw) = predicate["observed_json"].as_str()
                && let Ok(observed) = serde_json::from_str::<Value>(raw)
                && let Some(error) = observed["error"].as_str()
                && ax_api_disabled_in(error)
            {
                return Err(ax_denied_error(Some(pid), error));
            }
            if let Some(object) = predicate.as_object_mut() {
                object.remove("observed_json");
            }
        }
    }
    Ok(result)
}

fn ax_denied_error(pid: Option<u32>, raw: &str) -> CuaError {
    #[cfg(target_os = "macos")]
    let target = pid
        .and_then(platform_macos::permissions::status::bundle_identifier_for_pid)
        .map(|bundle_id| format!("target app {bundle_id}"))
        .or_else(|| pid.map(|pid| format!("target app pid {pid}")));
    #[cfg(not(target_os = "macos"))]
    let target = pid.map(|pid| format!("target app pid {pid}"));
    let target = target.unwrap_or_else(|| "the target application".to_owned());
    let path = accessibility_settings_path();
    let raw = raw.trim();
    let suffix = if raw.is_empty() {
        String::new()
    } else {
        format!(" macOS reported: {raw}")
    };
    CuaError::PermissionDenied {
        kind: PermissionKind::Accessibility,
        detail: format!(
            "Accessibility is not authorized for {target} (macOS returned kAXErrorAPIDisabled). \
             This usually means the app is not in the allowed list, the grant was revoked, or \
             the app asked first and was declined. Add or allow this app in {path} (or allow \
             Leveler Companion to control all apps).{suffix}"
        ),
    }
}

fn tree_failure_error(app: Option<&str>, pid: u32, detail: String) -> CuaError {
    if ax_api_disabled_in(&detail) {
        let labelled = match app.filter(|name| !name.is_empty()) {
            Some(app) => format!("{app}: {detail}"),
            None => detail,
        };
        return ax_denied_error(Some(pid), &labelled);
    }
    CuaError::ElementChanged(detail)
}

fn tool_error(tool: &str, reply: &Reply, window: Option<u64>, pid: Option<u32>) -> CuaError {
    let code = code_of(reply);
    let code_lower = code.to_ascii_lowercase();
    let message = {
        let text = reply.text.trim();
        if text.is_empty() {
            format!("{tool} failed ({code})")
        } else {
            text.to_owned()
        }
    };
    let lower = message.to_ascii_lowercase();
    match code {
        "window_id_not_found" | "px_window_not_found" | "window_not_found" => {
            let id = reply
                .structured
                .get("window_id")
                .and_then(Value::as_u64)
                .or(window)
                .unwrap_or(0);
            return CuaError::WindowNotFound(id);
        }
        "window_owner_pid_mismatch" => return CuaError::ElementChanged(message),
        "security_prompt_protected" | "os_security_prompt" => {
            return CuaError::InvalidAction(message);
        }
        "screen_locked" => return CuaError::NoInteractiveSession(message),
        "stale_element_token"
        | "element_outside_target_window"
        | "stale_revision"
        | "stale_ui_tree_revision"
        | "element_not_found"
        | "window_not_key"
        | "target_occluded"
        | "background_unavailable"
        | "user_busy"
        | "target_focus_unconfirmed"
        | "target_window_mismatch" => return CuaError::ElementChanged(message),
        "invalid_arguments" | "invalid_argument" => return CuaError::InvalidAction(message),
        "unsupported_platform" | "not_supported" | "not_implemented" | "facility_unavailable" => {
            return CuaError::Unsupported(message);
        }
        "bring_to_front_pid_not_found" => return CuaError::AppNotFound(message),
        _ => {}
    }
    if ax_api_disabled_in(&message) {
        return ax_denied_error(pid, &message);
    }
    if code_lower.contains("permission")
        || lower.contains("permission")
        || lower.contains("not granted")
        || lower.contains("accessibility is not granted")
    {
        let kind = if lower.contains("screen recording")
            || lower.contains("screen capture")
            || code_lower.contains("screen")
        {
            PermissionKind::ScreenRecording
        } else {
            PermissionKind::Accessibility
        };
        return CuaError::PermissionDenied {
            kind,
            detail: message,
        };
    }
    if lower.contains("screen is locked")
        || lower.contains("no interactive desktop")
        || lower.contains("no graphical login")
    {
        return CuaError::NoInteractiveSession(message);
    }
    if code_lower.contains("stale") || lower.contains("stale element") {
        return CuaError::ElementChanged(message);
    }
    if code_lower.contains("window")
        && lower.contains("not found")
        && let Some(id) = window
    {
        return CuaError::WindowNotFound(id);
    }
    CuaError::Backend {
        backend: NAME,
        detail: message,
    }
}

fn parse_bounds(value: &Value) -> Option<Bounds> {
    Some(Bounds {
        x: value.get("x")?.as_f64()?,
        y: value.get("y")?.as_f64()?,
        width: value.get("width")?.as_f64()?,
        height: value.get("height")?.as_f64()?,
    })
}

fn parse_frame(value: &Value) -> Option<Bounds> {
    Some(Bounds {
        x: value.get("x")?.as_f64()?,
        y: value.get("y")?.as_f64()?,
        width: value.get("w")?.as_f64()?,
        height: value.get("h")?.as_f64()?,
    })
}

fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 24 || &bytes[..8] != SIGNATURE || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    (width > 0 && height > 0).then_some((width, height))
}

fn decode_png(reply: &Reply) -> CuaResult<Vec<u8>> {
    let image = reply
        .images
        .iter()
        .find(|image| image.mime_type == "image/png")
        .ok_or_else(|| CuaError::Backend {
            backend: NAME,
            detail: "capture response carried no PNG image".into(),
        })?;
    base64::engine::general_purpose::STANDARD
        .decode(image.data_base64.as_bytes())
        .map_err(|error| CuaError::Backend {
            backend: NAME,
            detail: format!("capture returned invalid PNG base64: {error}"),
        })
}

fn parse_raw_windows(reply: &Reply) -> CuaResult<Vec<RawWindow>> {
    let records = reply
        .structured
        .get("windows")
        .and_then(Value::as_array)
        .ok_or_else(|| CuaError::Backend {
            backend: NAME,
            detail: "list_windows response omitted windows".into(),
        })?;
    let mut windows = Vec::new();
    for record in records {
        let Some(id) = record.get("window_id").and_then(Value::as_u64) else {
            continue;
        };
        let Some(pid) = record.get("pid").and_then(Value::as_u64) else {
            continue;
        };
        let Ok(pid) = u32::try_from(pid) else {
            continue;
        };
        let Some(bounds) = record.get("bounds").and_then(parse_bounds) else {
            continue;
        };
        windows.push(RawWindow {
            info: WindowInfo {
                id,
                pid,
                app: record
                    .get("app_name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                title: record
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                bounds,
                on_screen: record
                    .get("is_on_screen")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                focused: false,
            },
            layer: record.get("layer").and_then(Value::as_i64).unwrap_or(0),
            kind: record
                .get("kind")
                .and_then(Value::as_str)
                .map(str::to_owned),
        });
    }
    Ok(windows)
}

impl EngineBackend {
    fn raw_windows(
        &mut self,
        session: &str,
        pid: Option<u32>,
        app: Option<&str>,
        cancel: Option<(&AtomicBool, Option<Instant>)>,
    ) -> CuaResult<Vec<RawWindow>> {
        let mut args = serde_json::Map::new();
        if let Some(pid) = pid {
            args.insert("pid".into(), json!(pid));
        } else if let Some(app) = app {
            args.insert("app".into(), json!(app));
        }
        let reply = self.invoke_checked(
            session,
            "list_windows",
            Value::Object(args),
            cancel,
            None,
            None,
        )?;
        parse_raw_windows(&reply)
    }

    /// Mark the one window the desktop currently considers focused. Matching
    /// the platform's previous definition keeps `focused` a per-desktop fact
    /// instead of a per-app guess.
    fn attach_focus(&self, windows: &mut [WindowInfo]) {
        #[cfg(target_os = "macos")]
        {
            let Some(front) = platform_macos::apps::frontmost_pid() else {
                return;
            };
            let Ok(front_pid) = u32::try_from(front) else {
                return;
            };
            let focused =
                platform_macos::ax::bindings::focused_window_id_of_pid(front).map(|focused| {
                    if focused.own != 0 {
                        focused.own as u64
                    } else {
                        focused.root as u64
                    }
                });
            for window in windows {
                window.focused = window.pid == front_pid && Some(window.id) == focused;
            }
        }
        #[cfg(windows)]
        {
            let foreground = platform_windows::input::mouse::foreground_window().ok();
            for window in windows {
                window.focused = foreground == Some(window.id);
            }
        }
    }

    fn frontmost_pid(&self, windows: &[WindowInfo]) -> Option<u32> {
        #[cfg(target_os = "macos")]
        {
            let _ = windows;
            platform_macos::apps::frontmost_pid().and_then(|pid| u32::try_from(pid).ok())
        }
        #[cfg(windows)]
        {
            let window = platform_windows::input::mouse::foreground_window().ok()?;
            windows.iter().find(|w| w.id == window).map(|w| w.pid)
        }
    }

    fn raw_to_info(&self, raw: &RawWindow) -> WindowInfo {
        raw.info.clone()
    }

    fn current_window(&mut self, session: &str, window: u64) -> CuaResult<WindowInfo> {
        let windows = self.raw_windows(session, None, None, None)?;
        let raw = windows
            .into_iter()
            .find(|raw| raw.info.id == window)
            .ok_or(CuaError::WindowNotFound(window))?;
        let mut info = self.raw_to_info(&raw);
        self.attach_focus(std::slice::from_mut(&mut info));
        Ok(info)
    }

    fn require_interactive(&self) -> CuaResult<()> {
        #[cfg(target_os = "macos")]
        {
            if !platform_macos::session::has_graphic_access() {
                return Err(CuaError::NoInteractiveSession(
                    "no graphical login session is attached".into(),
                ));
            }
            if platform_macos::session::screen_locked() {
                return Err(CuaError::NoInteractiveSession(
                    "the screen is locked; desktop input cannot reach the user's session".into(),
                ));
            }
        }
        Ok(())
    }

    fn require_accessibility(&self) -> CuaResult<()> {
        #[cfg(target_os = "macos")]
        if !self.host_permission("accessibility")? {
            return Err(CuaError::PermissionDenied {
                kind: PermissionKind::Accessibility,
                detail: format!(
                    "Accessibility is not granted to the responsible application; {}",
                    accessibility_settings_path()
                ),
            });
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn using_host(&self) -> bool {
        self.driver.as_ref().is_some_and(|driver| {
            driver.execution_mode() == cua_driver_sdk::DriverExecutionMode::PrivateWorker
        })
    }

    #[cfg(target_os = "macos")]
    fn host_permission(&self, permission: &str) -> CuaResult<bool> {
        if self.using_host() {
            return Ok(self
                .invoke_checked(
                    &self.util_session(),
                    "check_permissions",
                    json!({"prompt":false}),
                    None,
                    None,
                    None,
                )?
                .structured[permission]
                .as_bool()
                .unwrap_or(false));
        }
        let status = platform_macos::permissions::status::fresh_current_status()
            .unwrap_or_else(platform_macos::permissions::status::current_status);
        Ok(match permission {
            "accessibility" => status.accessibility,
            "screen_recording" => status.screen_recording,
            _ => false,
        })
    }

    fn refuse_prompt_pid(&self, pid: u32) -> CuaResult<()> {
        refuse_prompt_pid(pid)
    }

    fn focus_conflict(&mut self, session: &str, target: &WindowInfo) -> CuaError {
        let frontmost = self
            .raw_windows(session, None, None, None)
            .ok()
            .and_then(|windows| {
                let front = self.frontmost_pid(
                    &windows
                        .iter()
                        .map(|raw| raw.info.clone())
                        .collect::<Vec<_>>(),
                )?;
                windows
                    .iter()
                    .find(|raw| raw.info.pid == front)
                    .map(|raw| format!("{} {:?}", raw.info.app, raw.info.title))
            })
            .unwrap_or_else(|| "another application".into());
        CuaError::FocusConflict {
            target: format!("{} {:?}", target.app, target.title),
            frontmost,
        }
    }

    fn ensure_focus(
        &mut self,
        session: &str,
        target: &WindowInfo,
        activate: bool,
        admission: &Admission,
    ) -> CuaResult<()> {
        let mut probe = vec![target.clone()];
        self.attach_focus(&mut probe);
        if probe[0].focused {
            return Ok(());
        }
        if !activate {
            return Err(self.focus_conflict(session, target));
        }
        let reply = self.mutate(
            session,
            "bring_to_front",
            json!({"pid": target.pid, "window_id": target.id}),
            admission,
            Some(target.id),
            Some(target.pid),
        )?;
        if !bring_to_front_verified(&reply.structured) {
            return Err(CuaError::FocusUnavailable(format!(
                "{} {:?} (pid {})",
                target.app, target.title, target.pid
            )));
        }
        Ok(())
    }

    fn finish_after(
        &mut self,
        session: &str,
        action: &str,
        target: String,
        status: ActStatus,
        detail: String,
        window: Option<u64>,
    ) -> ActOutcome {
        let windows = self
            .raw_windows(session, None, None, None)
            .unwrap_or_default();
        let mut infos: Vec<WindowInfo> = windows.iter().map(|raw| self.raw_to_info(raw)).collect();
        self.attach_focus(&mut infos);
        let current = window.and_then(|id| infos.iter().find(|info| info.id == id).cloned());
        let frontmost_app = self.frontmost_pid(&infos).and_then(|pid| {
            let owned: Vec<&WindowInfo> = infos.iter().filter(|info| info.pid == pid).collect();
            let first = owned.first()?;
            Some(AppInfo {
                pid,
                name: first.app.clone(),
                window_count: owned.len(),
                frontmost: true,
            })
        });
        ActOutcome {
            action: action.to_owned(),
            target,
            status,
            detail,
            window: current,
            frontmost_app,
        }
    }

    fn ensure_pixel_frame(
        &mut self,
        session: &str,
        window: &WindowInfo,
        admission: &Admission,
    ) -> CuaResult<PixelFrame> {
        admission.check()?;
        let key = (session.to_owned(), window.id);
        if let Some(frame) = self.pixel_frames.get(&key)
            && frame.bounds.approximately_equals(&window.bounds)
            && frame.bounds.width > 0.0
            && frame.bounds.height > 0.0
        {
            return Ok(frame.clone());
        }
        let cancel = Some((admission.cancel.as_ref(), Some(admission.deadline)));
        let reply = self.invoke_checked(
            session,
            "get_window_state",
            json!({
                "pid": window.pid,
                "window_id": window.id,
                "include_accessibility_tree": false,
                "include_screenshot": true,
                "max_image_dimension": 0,
            }),
            cancel,
            Some(window.id),
            Some(window.pid),
        )?;
        if reply
            .structured
            .get("screenshot_frame_valid")
            .and_then(Value::as_bool)
            == Some(false)
        {
            return Err(CuaError::ElementChanged(
                "capture target changed since observation".into(),
            ));
        }
        let bounds = reply
            .structured
            .get("window_bounds")
            .and_then(parse_bounds)
            .unwrap_or(window.bounds);
        let width = reply
            .structured
            .get("screenshot_width")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let height = reply
            .structured
            .get("screenshot_height")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if bounds.width <= 0.0
            || bounds.height <= 0.0
            || width == 0
            || height == 0
            || !bounds.width.is_finite()
            || !bounds.height.is_finite()
        {
            return Err(CuaError::Backend {
                backend: NAME,
                detail: "the engine returned no usable pixel frame for this window".into(),
            });
        }
        if !bounds.approximately_equals(&window.bounds) {
            return Err(CuaError::WindowMoved {
                window: window.id,
                observed: window.bounds,
                current: bounds,
            });
        }
        let frame = PixelFrame {
            bounds,
            per_point_x: width as f64 / bounds.width,
            per_point_y: height as f64 / bounds.height,
        };
        self.pixel_frames.insert(key, frame.clone());
        Ok(frame)
    }

    fn to_pixel_point(frame: &PixelFrame, point: Point) -> CuaResult<(f64, f64)> {
        if !frame.bounds.contains(point) {
            return Err(CuaError::InvalidAction(
                "point outside the target window; observe it again".into(),
            ));
        }
        Ok((
            (point.x - frame.bounds.x) * frame.per_point_x,
            (point.y - frame.bounds.y) * frame.per_point_y,
        ))
    }

    fn guard_window_bounds(current: &WindowInfo, observed: Option<Bounds>) -> CuaResult<()> {
        if let Some(observed) = observed
            && !current.bounds.approximately_equals(&observed)
        {
            return Err(CuaError::WindowMoved {
                window: current.id,
                observed,
                current: current.bounds,
            });
        }
        Ok(())
    }

    fn window_before(
        &mut self,
        session: &str,
        window: u64,
        action_pid: u32,
    ) -> CuaResult<WindowInfo> {
        let before = self.current_window(session, window)?;
        if before.pid != action_pid {
            return Err(CuaError::ElementChanged(
                "window owner changed; observe again".into(),
            ));
        }
        Ok(before)
    }
}

fn bring_to_front_verified(structured: &Value) -> bool {
    if let Some(activated) = structured.get("activated").and_then(Value::as_bool) {
        return activated;
    }
    if let Some(landed) = structured.get("landed_on_target").and_then(Value::as_bool) {
        return landed;
    }
    true
}

fn action_status_for(reply: &Reply, unknown_for_value: bool) -> CuaResult<ActStatus> {
    match effect_of(reply) {
        Some("confirmed") => Ok(ActStatus::Applied),
        Some("unverifiable") => Ok(if unknown_for_value {
            ActStatus::Unknown
        } else {
            ActStatus::CalledOnly
        }),
        Some("suspected_noop") => Ok(if unknown_for_value {
            ActStatus::CalledOnly
        } else {
            ActStatus::Unchanged
        }),
        Some("partial") => Err(CuaError::Partial(detail_of(reply))),
        Some("refused") => Err(CuaError::ElementChanged(detail_of(reply))),
        _ => Ok(ActStatus::CalledOnly),
    }
}

impl Backend for EngineBackend {
    fn availability(&mut self) -> CuaResult<Availability> {
        self.refresh_observation_host()?;
        let session = self.util_session();
        let reply = self.invoke_checked(
            &session,
            "check_permissions",
            json!({"prompt": false}),
            None,
            None,
            None,
        )?;
        let mut notes = Vec::new();
        #[cfg(target_os = "macos")]
        {
            let accessibility = reply
                .structured
                .get("accessibility")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let screen_recording = reply
                .structured
                .get("screen_recording")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let accessibility_all_apps = reply
                .structured
                .get("accessibility_all_apps")
                .and_then(Value::as_bool);
            let interactive = match self.require_interactive() {
                Ok(()) => true,
                Err(CuaError::NoInteractiveSession(reason)) => {
                    notes.push(reason);
                    false
                }
                Err(error) => return Err(error),
            };
            let owner = if reply
                .structured
                .pointer("/source/responsible_bundle_id")
                .and_then(Value::as_str)
                == Some("com.codeleveler.companion")
            {
                "Leveler Companion"
            } else {
                "the responsible application"
            };
            let accessibility_state =
                accessibility_permission_state(accessibility, accessibility_all_apps);
            let path = accessibility_settings_path();
            if accessibility_state == PermissionState::Denied {
                notes.push(format!(
                    "Accessibility is not granted; grant it to {owner} in {path}"
                ));
            } else if accessibility_state == PermissionState::Partial {
                notes.push(format!(
                    "Accessibility is granted only for specific apps; {owner} cannot control other apps until you add them in {path} or allow it to control all apps"
                ));
            } else if accessibility_state == PermissionState::Unknown {
                notes.push(format!(
                    "Accessibility is granted, but macOS did not report whether it covers all apps; each operation is decided by the target app ({path})"
                ));
            }
            if !screen_recording {
                notes.push(
                    format!("Screen Recording is not granted; grant it to {owner} in System Settings → Privacy & Security → Screen & System Audio Recording"),
                );
            }
            Ok(Availability {
                platform: "macos".into(),
                supported: true,
                interactive_session: interactive,
                accessibility: accessibility_state,
                screen_recording: if screen_recording {
                    PermissionState::Granted
                } else {
                    PermissionState::Denied
                },
                notes,
            })
        }
        #[cfg(windows)]
        {
            let _ = &mut notes;
            let uia = reply
                .structured
                .get("uia")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let elevated = reply
                .structured
                .get("elevated")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !uia {
                notes.push("UI Automation is unavailable".into());
            }
            notes.push(
                "Windows has no screen-capture grant; protected content can still render blank"
                    .into(),
            );
            notes.push(
                "Command is treated as Control; an elevated application rejects input from a \
                 non-elevated process (UIPI)"
                    .into(),
            );
            if elevated {
                notes.push("This process runs elevated".into());
            }
            Ok(Availability {
                platform: "windows".into(),
                supported: true,
                interactive_session: true,
                accessibility: if uia {
                    PermissionState::Granted
                } else {
                    PermissionState::Unsupported
                },
                screen_recording: PermissionState::Granted,
                notes,
            })
        }
    }

    fn apps(&mut self) -> CuaResult<Vec<AppInfo>> {
        self.refresh_observation_host()?;
        let session = self.util_session();
        let raw = self.raw_windows(&session, None, None, None)?;
        let windows: Vec<WindowInfo> = raw
            .iter()
            .filter(|raw| raw.layer == 0)
            .filter(|raw| raw.kind.as_deref() != Some("window_sharing_indicator"))
            .map(|raw| raw.info.clone())
            .collect();
        let frontmost = self.frontmost_pid(&windows);
        let mut apps: Vec<AppInfo> = Vec::new();
        for window in &windows {
            if let Some(existing) = apps.iter_mut().find(|app| app.pid == window.pid) {
                existing.window_count += 1;
                continue;
            }
            apps.push(AppInfo {
                pid: window.pid,
                name: window.app.clone(),
                window_count: 1,
                frontmost: Some(window.pid) == frontmost,
            });
        }
        Ok(apps)
    }

    fn windows(&mut self, session: &str, app: Option<&str>) -> CuaResult<Vec<WindowInfo>> {
        self.refresh_observation_host()?;
        let filter = app.map(str::trim).filter(|value| !value.is_empty());
        let pid_filter = filter.and_then(|value| value.parse::<u32>().ok());
        let name_filter = filter.filter(|_| pid_filter.is_none());
        let raw = self.raw_windows(session, pid_filter, name_filter, None)?;
        let mut infos: Vec<WindowInfo> = raw
            .iter()
            .filter(|raw| raw.layer == 0)
            .filter(|raw| raw.kind.as_deref() != Some("window_sharing_indicator"))
            .map(|raw| self.raw_to_info(raw))
            .collect();
        self.attach_focus(&mut infos);
        Ok(infos)
    }

    fn verify(
        &mut self,
        session: &str,
        window: u64,
        pid: u32,
        check: &Value,
        admission: &Admission,
    ) -> CuaResult<Value> {
        self.refresh_observation_host()?;
        let mut args = json!({"pid":pid,"window_id":window,"expect":check["expect"],"include_screenshot":false});
        for key in ["timeout_ms", "stable_samples"] {
            if let Some(value) = check.get(key) {
                args[key] = value.clone();
            }
        }
        let reply = self.invoke_checked(
            session,
            "verify_state",
            args,
            Some((&admission.cancel, Some(admission.deadline))),
            Some(window),
            Some(pid),
        )?;
        verification_result(reply, pid)
    }

    fn tree(
        &mut self,
        session: &str,
        window: u64,
        depth: u32,
        max_nodes: u32,
        cancel: &AtomicBool,
    ) -> CuaResult<(WindowInfo, Node, bool)> {
        self.refresh_observation_host()?;
        let current = self.current_window(session, window)?;
        let cancel = Some((cancel, None));
        let reply = self.invoke_checked(
            session,
            "get_window_state",
            json!({
                "pid": current.pid,
                "window_id": window,
                "tree_format": "elements",
                "include_accessibility_tree": true,
                "include_screenshot": false,
                "max_elements": max_nodes,
                "max_depth": depth,
            }),
            cancel,
            Some(window),
            Some(current.pid),
        )?;
        let root = build_tree(&reply.structured, &current).ok_or_else(|| {
            let detail = reply
                .structured
                .get("degraded_reason")
                .and_then(Value::as_str)
                .filter(|reason| !reason.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    let text = reply.text.trim();
                    if text.is_empty() {
                        "the window exposed no accessibility elements".to_owned()
                    } else {
                        text.to_owned()
                    }
                });
            tree_failure_error(Some(&current.app), current.pid, detail)
        })?;
        let truncated = reply
            .structured
            .get("truncated")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut window_info = current;
        self.attach_focus(std::slice::from_mut(&mut window_info));
        Ok((window_info, root, truncated))
    }

    fn screenshot(
        &mut self,
        session: &str,
        window: Option<u64>,
        expected: Option<&crate::state::ObservedWindow>,
        admission: &Admission,
    ) -> CuaResult<Screenshot> {
        admission.check()?;
        self.require_interactive()?;
        let before = window
            .map(|id| self.current_window(session, id))
            .transpose()?;
        if let Some(observed) = expected
            && !before.as_ref().is_some_and(|before| {
                before.pid == observed.pid
                    && before.app == observed.app
                    && before.bounds == observed.bounds
            })
        {
            return Err(CuaError::ElementChanged(
                "capture target changed since observation".into(),
            ));
        }
        let result = self.capture(session, before.as_ref(), admission)?;
        if let Some(before) = before {
            let after = self.current_window(session, before.id)?;
            if !crate::backend::capture_result_matches(&before, &after, &result) {
                return Err(CuaError::ElementChanged(
                    "capture target changed during capture".into(),
                ));
            }
        } else if result.window.is_some() {
            return Err(CuaError::ElementChanged("unexpected capture target".into()));
        }
        Ok(result)
    }

    fn act(
        &mut self,
        session: &str,
        action: &crate::types::ResolvedAction,
        admission: &Admission,
    ) -> CuaResult<ActOutcome> {
        admission.check()?;
        self.require_interactive()?;
        self.require_accessibility()?;
        match &action.action {
            ActionKind::OpenApp { app_id } => self.open_app(session, app_id, admission),
            ActionKind::ActivateApp => self.activate_app(session, action.pid, admission),
            ActionKind::FocusWindow { window } => {
                self.focus_window(session, *window, action.pid, admission)
            }
            ActionKind::SetWindowFrame { window, bounds } => {
                self.set_window_frame(session, *window, action.pid, *bounds, admission)
            }
            ActionKind::InvokeMenu { window, path } => self.invoke_menu(
                session,
                *window,
                action.pid,
                path,
                action.activate,
                admission,
            ),
            ActionKind::Click {
                window,
                token,
                point,
                guard_bounds,
                button,
                count,
            } => self.click(
                session,
                *window,
                action.pid,
                token.as_deref(),
                *point,
                *guard_bounds,
                (*button, *count),
                action.activate,
                admission,
            ),
            ActionKind::Type {
                window,
                token,
                text,
                submit,
            } => self.type_text(
                session,
                *window,
                action.pid,
                token.as_deref(),
                text,
                *submit,
                action.activate,
                admission,
            ),
            ActionKind::Key {
                window,
                key,
                modifiers,
            } => self.key(
                session,
                *window,
                action.pid,
                key,
                modifiers,
                action.activate,
                admission,
            ),
            ActionKind::Drag {
                window,
                start,
                end,
                bounds,
            } => self.drag(
                session,
                *window,
                action.pid,
                *start,
                *end,
                *bounds,
                action.activate,
                admission,
            ),
            ActionKind::Scroll {
                window,
                point,
                guard_bounds,
                dx,
                dy,
            } => self.scroll(
                session,
                *window,
                action.pid,
                *point,
                *guard_bounds,
                *dx,
                *dy,
                action.activate,
                admission,
            ),
            ActionKind::SetValue {
                window,
                token,
                value,
            } => self.set_value(session, *window, action.pid, token, value, admission),
            ActionKind::PerformAction {
                window,
                token,
                action: name,
            } => self.perform_action(session, *window, action.pid, token, name, admission),
        }
    }
}

impl EngineBackend {
    fn capture(
        &mut self,
        session: &str,
        window: Option<&WindowInfo>,
        admission: &Admission,
    ) -> CuaResult<Screenshot> {
        admission.check()?;
        #[cfg(target_os = "macos")]
        self.ensure_host_capture()?;
        let cancel = Some((admission.cancel.as_ref(), Some(admission.deadline)));
        match window {
            Some(info) => {
                let reply = self.invoke_checked(
                    session,
                    "get_window_state",
                    json!({
                        "pid": info.pid,
                        "window_id": info.id,
                        "include_accessibility_tree": false,
                        "include_screenshot": true,
                        "max_image_dimension": 0,
                    }),
                    cancel,
                    Some(info.id),
                    Some(info.pid),
                )?;
                if reply
                    .structured
                    .get("screenshot_frame_valid")
                    .and_then(Value::as_bool)
                    == Some(false)
                {
                    return Err(CuaError::ElementChanged(
                        "capture target changed during capture".into(),
                    ));
                }
                let png = decode_png(&reply)?;
                let (width, height) = png_dimensions(&png).ok_or_else(|| CuaError::Backend {
                    backend: NAME,
                    detail: "native capture returned an invalid PNG".into(),
                })?;
                if let Some(bounds) = reply.structured.get("window_bounds").and_then(parse_bounds)
                    && !bounds.approximately_equals(&info.bounds)
                {
                    return Err(CuaError::ElementChanged(
                        "capture target changed during capture".into(),
                    ));
                }
                if info.bounds.width <= 0.0 || info.bounds.height <= 0.0 {
                    return Err(CuaError::Backend {
                        backend: NAME,
                        detail: "invalid capture geometry".into(),
                    });
                }
                admission.check()?;
                let frame = PixelFrame {
                    bounds: info.bounds,
                    per_point_x: f64::from(width) / info.bounds.width,
                    per_point_y: f64::from(height) / info.bounds.height,
                };
                self.pixel_frames
                    .insert((session.to_owned(), info.id), frame);
                Ok(Screenshot {
                    capture_id: None,
                    bounds: info.bounds,
                    png,
                    width,
                    height,
                    scale: f64::from(width) / info.bounds.width,
                    target: format!("window {} {:?}", info.id, info.title),
                    window: Some(info.clone()),
                })
            }
            None => {
                let reply = self.invoke_checked(
                    session,
                    "get_desktop_state",
                    json!({"max_image_dimension": 0}),
                    cancel,
                    None,
                    None,
                )?;
                let png = decode_png(&reply)?;
                let (width, height) = png_dimensions(&png).ok_or_else(|| CuaError::Backend {
                    backend: NAME,
                    detail: "native capture returned an invalid PNG".into(),
                })?;
                let screen_width = reply
                    .structured
                    .get("screen_width")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| CuaError::Backend {
                        backend: NAME,
                        detail: "desktop capture omitted the screen size".into(),
                    })? as f64;
                let screen_height = reply
                    .structured
                    .get("screen_height")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| CuaError::Backend {
                        backend: NAME,
                        detail: "desktop capture omitted the screen size".into(),
                    })? as f64;
                if screen_width <= 0.0 || screen_height <= 0.0 {
                    return Err(CuaError::Backend {
                        backend: NAME,
                        detail: "invalid capture geometry".into(),
                    });
                }
                admission.check()?;
                let bounds = Bounds {
                    x: 0.0,
                    y: 0.0,
                    width: screen_width,
                    height: screen_height,
                };
                Ok(Screenshot {
                    capture_id: None,
                    bounds,
                    png,
                    width,
                    height,
                    scale: f64::from(width) / bounds.width,
                    target: "main display".into(),
                    window: None,
                })
            }
        }
    }

    #[cfg(target_os = "macos")]
    fn ensure_host_capture(&self) -> CuaResult<()> {
        let shell_override = std::env::var(platform_macos::capture::DISABLE_SCREENCAPTURE_ENV)
            .ok()
            .as_deref()
            == Some("0");
        let consent_override = std::env::var(platform_macos::capture_consent::ALLOW_ALERT_ENV)
            .ok()
            .as_deref()
            == Some("1");
        if shell_override || consent_override {
            return Err(CuaError::PermissionDenied {
                kind: PermissionKind::ScreenRecording,
                detail: "screen capture overrides are incompatible with host-owned capture".into(),
            });
        }
        if !self.host_permission("screen_recording")?
            || (!self.using_host()
                && platform_macos::capture_consent::capture_blocked_reason().is_some())
        {
            return Err(CuaError::PermissionDenied {
                kind: PermissionKind::ScreenRecording,
                detail: "Screen Recording is not granted to the responsible application; \
                         System Settings → Privacy & Security → Screen & System Audio Recording"
                    .into(),
            });
        }
        Ok(())
    }

    fn open_app(
        &mut self,
        session: &str,
        app_id: &str,
        admission: &Admission,
    ) -> CuaResult<ActOutcome> {
        let reply = self.mutate(
            session,
            "launch_app",
            json!({"bundle_id": app_id}),
            admission,
            None,
            None,
        )?;
        let detail = {
            let text = reply.text.trim();
            if text.is_empty() {
                "Launch Services accepted the request; observe the application before further \
                 input"
                    .to_owned()
            } else {
                text.to_owned()
            }
        };
        Ok(self.finish_after(
            session,
            "open_app",
            app_id.to_owned(),
            ActStatus::CalledOnly,
            detail,
            None,
        ))
    }

    fn activate_app(
        &mut self,
        session: &str,
        pid: u32,
        admission: &Admission,
    ) -> CuaResult<ActOutcome> {
        let cancel = Some((admission.cancel.as_ref(), Some(admission.deadline)));
        let reply = admission
            .send(|| self.call_raw(session, "bring_to_front", json!({"pid": pid}), cancel))?;
        if reply.is_error {
            let code = code_of(&reply);
            if code == "bring_to_front_pid_not_found" {
                return Err(CuaError::AppNotFound(format!("pid {pid}")));
            }
            if code == "bring_to_front_process_unverified"
                && reply
                    .structured
                    .get("request_accepted")
                    .and_then(Value::as_bool)
                    == Some(true)
            {
                return Ok(self.finish_after(
                    session,
                    "activate_app",
                    format!("pid {pid}"),
                    ActStatus::Unknown,
                    "the accessibility call succeeded but a focused window could not be verified \
                     within 1.5s"
                        .into(),
                    None,
                ));
            }
            return Err(tool_error("bring_to_front", &reply, None, Some(pid)));
        }
        let verified = bring_to_front_verified(&reply.structured);
        #[cfg(target_os = "macos")]
        let verified = verified
            && i32::try_from(pid).is_ok_and(|pid| {
                platform_macos::ax::bindings::focused_window_id_of_pid(pid).is_some()
            });
        let (status, detail) = if verified {
            (ActStatus::Applied, detail_of(&reply))
        } else {
            (
                ActStatus::Unknown,
                "the accessibility call succeeded but a focused window could not be verified \
                 within 1.5s"
                    .into(),
            )
        };
        Ok(self.finish_after(
            session,
            "activate_app",
            format!("pid {pid}"),
            status,
            detail,
            None,
        ))
    }

    fn focus_window(
        &mut self,
        session: &str,
        window: u64,
        pid: u32,
        admission: &Admission,
    ) -> CuaResult<ActOutcome> {
        let before = self.window_before(session, window, pid)?;
        let reply = self.mutate(
            session,
            "bring_to_front",
            json!({"pid": before.pid, "window_id": window}),
            admission,
            Some(window),
            Some(before.pid),
        )?;
        let status = if bring_to_front_verified(&reply.structured) {
            ActStatus::Applied
        } else {
            ActStatus::CalledOnly
        };
        let detail = if status == ActStatus::Applied {
            detail_of(&reply)
        } else {
            "the application accepted the focus request but did not report the window focused"
                .into()
        };
        let target = format!("{} {:?}", before.app, before.title);
        Ok(self.finish_after(
            session,
            "focus_window",
            target,
            status,
            detail,
            Some(window),
        ))
    }

    fn set_window_frame(
        &mut self,
        session: &str,
        window: u64,
        pid: u32,
        bounds: Bounds,
        admission: &Admission,
    ) -> CuaResult<ActOutcome> {
        let before = self.window_before(session, window, pid)?;
        self.mutate(
            session,
            "set_window_frame",
            json!({
                "pid": before.pid,
                "window_id": window,
                "x": bounds.x,
                "y": bounds.y,
                "width": bounds.width,
                "height": bounds.height,
            }),
            admission,
            Some(window),
            Some(before.pid),
        )?;
        let windows = self.raw_windows(session, None, None, None)?;
        let after = windows
            .iter()
            .find(|raw| raw.info.id == window && raw.info.pid == before.pid)
            .map(|raw| raw.info.clone());
        let status = match after.as_ref() {
            Some(current) if current.bounds == before.bounds => ActStatus::Unchanged,
            Some(current) if current.bounds.approximately_equals(&bounds) => ActStatus::Applied,
            Some(_) => ActStatus::CalledOnly,
            None => ActStatus::Unknown,
        };
        Ok(self.finish_after(
            session,
            "set_window_frame",
            format!("{} {:?}", before.app, before.title),
            status,
            format!("requested frame {bounds:?}; compare observed bounds"),
            Some(window),
        ))
    }

    fn invoke_menu(
        &mut self,
        session: &str,
        window: u64,
        pid: u32,
        path: &[String],
        activate: bool,
        admission: &Admission,
    ) -> CuaResult<ActOutcome> {
        let before = self.window_before(session, window, pid)?;
        self.ensure_focus(session, &before, activate, admission)?;
        self.refuse_prompt_pid(before.pid)?;
        let reply = self.mutate(
            session,
            "invoke_menu",
            json!({"pid": before.pid, "window_id": window, "path": path}),
            admission,
            Some(window),
            Some(before.pid),
        )?;
        if effect_of(&reply) == Some("partial") {
            return Err(CuaError::Partial(detail_of(&reply)));
        }
        let target = format!("{} {:?}", before.app, before.title);
        Ok(self.finish_after(
            session,
            "invoke_menu",
            target,
            ActStatus::CalledOnly,
            detail_of(&reply),
            Some(window),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn click(
        &mut self,
        session: &str,
        window: u64,
        pid: u32,
        token: Option<&str>,
        point: Option<Point>,
        guard_bounds: Option<Bounds>,
        gesture: (MouseButton, u8),
        activate: bool,
        admission: &Admission,
    ) -> CuaResult<ActOutcome> {
        let (button, count) = gesture;
        let before = self.window_before(session, window, pid)?;
        self.refuse_prompt_pid(before.pid)?;
        let target = format!("{} {:?}", before.app, before.title);
        if let Some(token) = token {
            let reply = self.mutate(
                session,
                "click",
                json!({"element_token": token}),
                admission,
                Some(window),
                Some(before.pid),
            )?;
            if effect_of(&reply) == Some("partial") {
                return Err(CuaError::Partial(detail_of(&reply)));
            }
            return Ok(self.finish_after(
                session,
                "click",
                target,
                ActStatus::CalledOnly,
                detail_of(&reply),
                Some(window),
            ));
        }
        let point = point.ok_or_else(|| {
            CuaError::InvalidAction("click needs an element reference or an x/y point".into())
        })?;
        Self::guard_window_bounds(&before, guard_bounds)?;
        self.ensure_focus(session, &before, activate, admission)?;
        let frame = self.ensure_pixel_frame(session, &before, admission)?;
        let (x, y) = Self::to_pixel_point(&frame, point)?;
        let button = match button {
            MouseButton::Left => "left",
            MouseButton::Right => "right",
        };
        let reply = self.mutate(
            session,
            "click",
            json!({
                "pid": before.pid,
                "window_id": window,
                "x": x,
                "y": y,
                "button": button,
                "count": count,
            }),
            admission,
            Some(window),
            Some(before.pid),
        )?;
        if effect_of(&reply) == Some("partial") {
            return Err(CuaError::Partial(detail_of(&reply)));
        }
        Ok(self.finish_after(
            session,
            "click",
            target,
            ActStatus::CalledOnly,
            detail_of(&reply),
            Some(window),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn type_text(
        &mut self,
        session: &str,
        window: u64,
        pid: u32,
        token: Option<&str>,
        text: &str,
        submit: bool,
        activate: bool,
        admission: &Admission,
    ) -> CuaResult<ActOutcome> {
        let before = self.window_before(session, window, pid)?;
        self.refuse_prompt_pid(before.pid)?;
        let target = format!("{} {:?}", before.app, before.title);
        if let Some(token) = token {
            let reply = self.mutate(
                session,
                "set_value",
                json!({"element_token": token, "value": text}),
                admission,
                Some(window),
                Some(before.pid),
            )?;
            let mut status = action_status_for(&reply, true)?;
            let mut detail = detail_of(&reply);
            if submit {
                if status != ActStatus::Applied {
                    return Err(CuaError::Partial(
                        "unable to verify the field value and focus; Return withheld".into(),
                    ));
                }
                let reply = self.mutate(
                    session,
                    "press_key",
                    json!({"element_token": token, "key": "return"}),
                    admission,
                    Some(window),
                    Some(before.pid),
                )?;
                if effect_of(&reply) == Some("partial") {
                    return Err(CuaError::Partial(format!(
                        "value was set, but Return could not be sent: {}",
                        detail_of(&reply)
                    )));
                }
                status = ActStatus::CalledOnly;
                detail.push_str("; Return was posted");
            }
            return Ok(self.finish_after(session, "type", target, status, detail, Some(window)));
        }
        self.ensure_focus(session, &before, activate, admission)?;
        let reply = self.mutate(
            session,
            "type_text",
            json!({
                "pid": before.pid,
                "window_id": window,
                "text": text,
                "literal": true,
            }),
            admission,
            Some(window),
            Some(before.pid),
        )?;
        if effect_of(&reply) == Some("partial") {
            return Err(CuaError::Partial(detail_of(&reply)));
        }
        Ok(self.finish_after(
            session,
            "type",
            target,
            ActStatus::CalledOnly,
            detail_of(&reply),
            Some(window),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn key(
        &mut self,
        session: &str,
        window: u64,
        pid: u32,
        key: &str,
        modifiers: &[Modifier],
        activate: bool,
        admission: &Admission,
    ) -> CuaResult<ActOutcome> {
        let before = self.window_before(session, window, pid)?;
        self.refuse_prompt_pid(before.pid)?;
        self.ensure_focus(session, &before, activate, admission)?;
        let modifier_names: Vec<&str> = modifiers
            .iter()
            .map(|modifier| modifier_name(*modifier))
            .collect();
        let reply = self.mutate(
            session,
            "press_key",
            json!({
                "pid": before.pid,
                "window_id": window,
                "key": key,
                "modifiers": modifier_names,
            }),
            admission,
            Some(window),
            Some(before.pid),
        )?;
        if effect_of(&reply) == Some("partial") {
            return Err(CuaError::Partial(detail_of(&reply)));
        }
        let target = format!("{} {:?}", before.app, before.title);
        Ok(self.finish_after(
            session,
            "key",
            target,
            ActStatus::CalledOnly,
            detail_of(&reply),
            Some(window),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn drag(
        &mut self,
        session: &str,
        window: u64,
        pid: u32,
        start: Point,
        end: Point,
        bounds: Bounds,
        activate: bool,
        admission: &Admission,
    ) -> CuaResult<ActOutcome> {
        let before = self.window_before(session, window, pid)?;
        Self::guard_window_bounds(&before, Some(bounds))?;
        self.ensure_focus(session, &before, activate, admission)?;
        self.refuse_prompt_pid(before.pid)?;
        let frame = self.ensure_pixel_frame(session, &before, admission)?;
        bounds.require_point(start)?;
        bounds.require_point(end)?;
        let (from_x, from_y) = Self::to_pixel_point(&frame, start)?;
        let (to_x, to_y) = Self::to_pixel_point(&frame, end)?;
        let reply = self.mutate(
            session,
            "drag",
            json!({
                "pid": before.pid,
                "window_id": window,
                "from_x": from_x,
                "from_y": from_y,
                "to_x": to_x,
                "to_y": to_y,
                "duration_ms": 96,
                "steps": 12,
            }),
            admission,
            Some(window),
            Some(before.pid),
        )?;
        if effect_of(&reply) == Some("partial") {
            return Err(CuaError::Partial(detail_of(&reply)));
        }
        let target = format!("{} {:?}", before.app, before.title);
        Ok(self.finish_after(
            session,
            "drag",
            target,
            ActStatus::CalledOnly,
            detail_of(&reply),
            Some(window),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn scroll(
        &mut self,
        session: &str,
        window: u64,
        pid: u32,
        point: Option<Point>,
        guard_bounds: Option<Bounds>,
        dx: f64,
        dy: f64,
        activate: bool,
        admission: &Admission,
    ) -> CuaResult<ActOutcome> {
        let before = self.window_before(session, window, pid)?;
        if let Some(guard) = guard_bounds {
            Self::guard_window_bounds(&before, Some(guard))?;
        }
        self.ensure_focus(session, &before, activate, admission)?;
        self.refuse_prompt_pid(before.pid)?;
        let point = point.unwrap_or_else(|| before.bounds.center());
        before.bounds.require_point(point)?;
        let frame = self.ensure_pixel_frame(session, &before, admission)?;
        let (x, y) = Self::to_pixel_point(&frame, point)?;
        let vertical = dy.round().clamp(i32::MIN as f64, i32::MAX as f64) as i64;
        let horizontal = dx.round().clamp(i32::MIN as f64, i32::MAX as f64) as i64;
        let mut detail = String::new();
        for (direction, amount) in [
            (
                if vertical >= 0 { "down" } else { "up" },
                vertical.unsigned_abs(),
            ),
            (
                if horizontal >= 0 { "right" } else { "left" },
                horizontal.unsigned_abs(),
            ),
        ] {
            let mut remaining = amount;
            while remaining > 0 {
                admission.check()?;
                let chunk = remaining.min(50);
                let reply = self.mutate(
                    session,
                    "scroll",
                    json!({
                        "pid": before.pid,
                        "window_id": window,
                        "x": x,
                        "y": y,
                        "direction": direction,
                        "amount": chunk,
                    }),
                    admission,
                    Some(window),
                    Some(before.pid),
                )?;
                if effect_of(&reply) == Some("partial") {
                    return Err(CuaError::Partial(detail_of(&reply)));
                }
                remaining -= chunk;
            }
        }
        detail.push_str(&format!(
            "posted scroll dx={dx} dy={dy} at ({:.1}, {:.1})",
            point.x, point.y
        ));
        let target = format!("{} {:?}", before.app, before.title);
        Ok(self.finish_after(
            session,
            "scroll",
            target,
            ActStatus::CalledOnly,
            detail,
            Some(window),
        ))
    }

    fn set_value(
        &mut self,
        session: &str,
        window: u64,
        pid: u32,
        token: &str,
        value: &str,
        admission: &Admission,
    ) -> CuaResult<ActOutcome> {
        let before = self.window_before(session, window, pid)?;
        self.refuse_prompt_pid(before.pid)?;
        let reply = self.mutate(
            session,
            "set_value",
            json!({"element_token": token, "value": value}),
            admission,
            Some(window),
            Some(before.pid),
        )?;
        let status = action_status_for(&reply, true)?;
        let target = format!("{} {:?}", before.app, before.title);
        Ok(self.finish_after(
            session,
            "set_value",
            target,
            status,
            detail_of(&reply),
            Some(window),
        ))
    }

    fn perform_action(
        &mut self,
        session: &str,
        window: u64,
        pid: u32,
        token: &str,
        action: &str,
        admission: &Admission,
    ) -> CuaResult<ActOutcome> {
        let before = self.window_before(session, window, pid)?;
        self.refuse_prompt_pid(before.pid)?;
        let mut args = json!({"element_token": token});
        #[cfg(target_os = "macos")]
        {
            args["action"] = json!(action);
        }
        #[cfg(windows)]
        {
            match action.to_ascii_lowercase().as_str() {
                "invoke" | "axpress" | "press" => {}
                "expand" => {
                    args["action"] = json!("expand");
                }
                _ => {
                    return Err(CuaError::Unsupported(format!(
                        "accessibility action {action:?} is not mapped by the unified Windows \
                         engine"
                    )));
                }
            }
        }
        let reply = self.mutate(
            session,
            "click",
            args,
            admission,
            Some(window),
            Some(before.pid),
        )?;
        if effect_of(&reply) == Some("partial") {
            return Err(CuaError::Partial(detail_of(&reply)));
        }
        let target = format!("{} {:?}", before.app, before.title);
        Ok(self.finish_after(
            session,
            "perform_action",
            target,
            ActStatus::CalledOnly,
            detail_of(&reply),
            Some(window),
        ))
    }
}

fn modifier_name(modifier: Modifier) -> &'static str {
    match modifier {
        Modifier::Command => {
            if cfg!(windows) {
                "ctrl"
            } else {
                "cmd"
            }
        }
        Modifier::Control => "ctrl",
        Modifier::Alt => {
            if cfg!(windows) {
                "alt"
            } else {
                "option"
            }
        }
        Modifier::Shift => "shift",
    }
}

/// Rebuild the Leveler observation tree from the engine's structured rows.
/// `elements` carries actionable nodes with snapshot tokens; `observations`
/// carries display-only rows. Both point at their nearest actionable ancestor
/// through `parent_index`.
fn build_tree(structured: &Value, window: &WindowInfo) -> Option<Node> {
    let elements = structured.get("elements").and_then(Value::as_array)?;
    let observations = structured
        .get("observations")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if elements.is_empty() && observations.is_empty() {
        return None;
    }
    struct Slot {
        parent: Option<usize>,
        node: Node,
    }
    let mut slots: Vec<Slot> = Vec::new();
    let mut by_index: HashMap<usize, usize> = HashMap::new();
    for entry in elements {
        let Some(index) = entry.get("element_index").and_then(Value::as_u64) else {
            continue;
        };
        let index = usize::try_from(index).ok()?;
        let token = entry
            .get("element_token")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let title = string_field(entry, "title").or_else(|| string_field(entry, "label"));
        let parent = entry
            .get("parent_index")
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok());
        let node = Node {
            role: string_field(entry, "role").unwrap_or_default(),
            subrole: string_field(entry, "subrole"),
            title,
            description: string_field(entry, "description"),
            value: string_field(entry, "value"),
            identifier: string_field(entry, "automation_id"),
            enabled: entry.get("enabled").and_then(Value::as_bool),
            focused: entry
                .get("focused")
                .and_then(Value::as_bool)
                .or_else(|| entry.get("is_focused").and_then(Value::as_bool)),
            actions: entry
                .get("actions")
                .and_then(Value::as_array)
                .map(|actions| {
                    actions
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            bounds: entry.get("frame").and_then(parse_frame),
            token,
            children: Vec::new(),
        };
        let slot = slots.len();
        by_index.insert(index, slot);
        slots.push(Slot { parent, node });
    }
    for entry in observations {
        let parent = entry
            .get("parent_index")
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok());
        let title = string_field(entry, "label").or_else(|| string_field(entry, "value"));
        slots.push(Slot {
            parent,
            node: Node {
                role: string_field(entry, "role").unwrap_or_default(),
                subrole: string_field(entry, "subrole"),
                title,
                description: string_field(entry, "description"),
                value: string_field(entry, "value"),
                identifier: string_field(entry, "automation_id"),
                enabled: entry.get("enabled").and_then(Value::as_bool),
                focused: None,
                actions: Vec::new(),
                bounds: entry.get("frame").and_then(parse_frame),
                token: None,
                children: Vec::new(),
            },
        });
    }
    let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut roots: Vec<usize> = Vec::new();
    for (slot, entry) in slots.iter().enumerate() {
        match entry
            .parent
            .and_then(|parent| by_index.get(&parent).copied())
        {
            Some(parent) if parent != slot => {
                children.entry(parent).or_default().push(slot);
            }
            _ => roots.push(slot),
        }
    }
    let mut taken: Vec<Option<Slot>> = slots.into_iter().map(Some).collect();
    fn materialize(
        slot: usize,
        taken: &mut [Option<Slot>],
        children: &HashMap<usize, Vec<usize>>,
    ) -> Node {
        let mut entry = taken[slot].take().expect("tree slot used once");
        let child_slots = children.get(&slot).cloned().unwrap_or_default();
        for child in child_slots {
            let built = materialize(child, taken, children);
            entry.node.children.push(built);
        }
        entry.node
    }
    if roots.len() == 1 {
        Some(materialize(roots[0], &mut taken, &children))
    } else {
        let root = Node {
            role: if cfg!(target_os = "macos") {
                "AXWindow".into()
            } else {
                "Window".into()
            },
            subrole: None,
            title: Some(window.title.clone()).filter(|title| !title.is_empty()),
            description: None,
            value: None,
            identifier: None,
            enabled: None,
            focused: None,
            actions: Vec::new(),
            bounds: Some(window.bounds),
            token: None,
            children: Vec::new(),
        };
        // Attach each top-level row in its original order; orphan rows whose
        // parent disappeared become top-level children of the synthetic root.
        let mut root_children = Vec::new();
        let mut ordered: Vec<usize> = roots.clone();
        ordered.sort_unstable();
        for slot in ordered {
            root_children.push(materialize(slot, &mut taken, &children));
        }
        // Any slot not reachable from a root (a cycle or dangling reference)
        // is kept as a flat child so no observed element is silently lost.
        for slot in 0..taken.len() {
            if taken[slot].is_some() {
                root_children.push(materialize(slot, &mut taken, &children));
            }
        }
        let mut result = root;
        result.children = root_children;
        Some(result)
    }
}

fn string_field(object: &Value, key: &str) -> Option<String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

#[cfg(target_os = "macos")]
fn refuse_prompt_pid(pid: u32) -> CuaResult<()> {
    if pid == 0 {
        return Ok(());
    }
    let pid = i32::try_from(pid).map_err(|_| CuaError::WindowNotFound(0))?;
    if let Err(result) = platform_macos::security_prompt::refuse_pid(
        cua_driver_core::security_prompt::PromptInput::Refuse,
        pid,
    ) {
        let owner = result
            .structured_content
            .as_ref()
            .and_then(|value| value.pointer("/refusal/owner"))
            .and_then(Value::as_str)
            .unwrap_or("system prompt");
        return Err(CuaError::InvalidAction(format!(
            "That window is a system security or consent prompt ({owner}), so nothing was sent. \
             Answering it grants or refuses access on the user's behalf: leave it to the user."
        )));
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn refuse_prompt_pid(_pid: u32) -> CuaResult<()> {
    Ok(())
}

#[cfg(test)]
mod result_mapping_tests {
    use super::*;

    fn reply(structured: Value, text: &str, is_error: bool) -> Reply {
        Reply {
            text: text.into(),
            structured,
            images: Vec::new(),
            is_error,
        }
    }

    #[test]
    fn vendor_effects_map_to_the_leveler_status_contract() {
        let confirmed = reply(json!({"effect": "confirmed"}), "ok", false);
        let unverifiable = reply(json!({"effect": "unverifiable"}), "sent", false);
        let noop = reply(json!({"effect": "suspected_noop"}), "no effect", false);
        let partial = reply(json!({"effect": "partial"}), "half", false);
        assert_eq!(
            action_status_for(&confirmed, false).unwrap(),
            ActStatus::Applied
        );
        assert_eq!(
            action_status_for(&unverifiable, false).unwrap(),
            ActStatus::CalledOnly
        );
        assert_eq!(
            action_status_for(&unverifiable, true).unwrap(),
            ActStatus::Unknown
        );
        assert_eq!(
            action_status_for(&noop, false).unwrap(),
            ActStatus::Unchanged
        );
        assert_eq!(
            action_status_for(&noop, true).unwrap(),
            ActStatus::CalledOnly
        );
        assert!(matches!(
            action_status_for(&partial, false),
            Err(CuaError::Partial(_))
        ));
    }

    #[test]
    fn refusals_keep_their_typed_categories() {
        let permission = reply(
            json!({"code": "accessibility_not_granted"}),
            "Accessibility is not granted",
            true,
        );
        assert!(matches!(
            tool_error("click", &permission, Some(7), Some(9)),
            CuaError::PermissionDenied {
                kind: PermissionKind::Accessibility,
                ..
            }
        ));
        let prompt = reply(
            json!({"code": "security_prompt_protected", "refusal": {"owner": "SecurityAgent"}}),
            "That window is a system security or consent prompt (SecurityAgent)",
            true,
        );
        assert!(matches!(
            tool_error("click", &prompt, Some(7), Some(9)),
            CuaError::InvalidAction(_)
        ));
        let stale = reply(
            json!({"refusal": {"code": "stale_element_token"}}),
            "element_token is stale",
            true,
        );
        assert!(matches!(
            tool_error("click", &stale, Some(7), Some(9)),
            CuaError::ElementChanged(_)
        ));
        let missing = reply(
            json!({"code": "window_id_not_found", "window_id": 44}),
            "no such window",
            true,
        );
        assert!(matches!(
            tool_error("get_window_state", &missing, Some(44), Some(9)),
            CuaError::WindowNotFound(44)
        ));
        let locked = reply(json!({"code": "screen_locked"}), "locked", true);
        assert!(matches!(
            tool_error("click", &locked, Some(7), Some(9)),
            CuaError::NoInteractiveSession(_)
        ));
    }

    #[test]
    fn ax_api_disabled_reply_is_a_target_permission_denial() {
        for (structured, text) in [
            (
                json!({"code": "ax_action_failed"}),
                "AX action failed: kAXErrorAPIDisabled",
            ),
            (
                json!({"code": "ax_action_failed"}),
                "AXPress refused with AXError -25211 (kAXErrorAPIDisabled)",
            ),
        ] {
            let refused = reply(structured, text, true);
            let error = tool_error("click", &refused, Some(7), Some(9));
            assert!(
                matches!(
                    &error,
                    CuaError::PermissionDenied {
                        kind: PermissionKind::Accessibility,
                        ..
                    }
                ),
                "AXErrorAPIDisabled must be a permission denial, got: {error}"
            );
        }
    }

    #[test]
    fn verification_ax_denial_requires_a_structured_observation_error() {
        let outcome = |reason: &str, observed: Value| {
            let data = json!({
                "status": "unknown",
                "stable": false,
                "predicates": [{
                    "index": 0, "status": "unknown", "unknown_reason": reason,
                    "observed_json": observed.to_string()
                }]
            });
            verification_result(reply(data, "UI text -25211", false), 9)
        };
        let denied = json!({"error":"AXWindows failed with AXError -25211"});
        assert!(matches!(
            outcome("observation_unavailable", denied.clone()),
            Err(CuaError::PermissionDenied {
                kind: PermissionKind::Accessibility,
                ..
            })
        ));
        for (reason, observed) in [
            ("untrusted_source", denied),
            ("multi_match", json!({"title":"AXError -25211"})),
            ("observation_unavailable", json!({"title":"-25211"})),
            ("observation_unavailable", json!({"error":"window missing"})),
        ] {
            let result = outcome(reason, observed).unwrap();
            assert_eq!(result["status"], "unknown");
            assert!(result["predicates"][0].get("observed_json").is_none());
        }
    }

    #[test]
    fn partial_accessibility_is_never_reported_as_full() {
        assert_eq!(
            accessibility_permission_state(true, Some(true)),
            PermissionState::Granted
        );
        assert_eq!(
            accessibility_permission_state(true, Some(false)),
            PermissionState::Partial
        );
        assert_eq!(
            accessibility_permission_state(false, Some(false)),
            PermissionState::Denied
        );
        assert_eq!(
            accessibility_permission_state(true, None),
            PermissionState::Unknown
        );
        // The all-apps answer is the authority when the general boolean was
        // cached from an earlier negative probe.
        assert_eq!(
            accessibility_permission_state(false, Some(true)),
            PermissionState::Granted
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn missing_companion_host_is_named_in_the_error() {
        let error = create_driver(Some(PathBuf::from(
            "/definitely/missing/Leveler Companion.app",
        )))
        .err()
        .expect("an absent host cannot start");
        assert!(
            error
                .to_string()
                .contains("Leveler Companion is unavailable"),
            "{error}"
        );
    }

    #[test]
    fn degraded_ax_tree_with_api_disabled_is_a_permission_denial() {
        let error = tree_failure_error(
            Some("Calculator"),
            12345,
            "ax_window_unresolved: window_id 7 exists, reading AXWindows failed with AXError \
             -25211 (kAXErrorAPIDisabled)"
                .into(),
        );
        match error {
            CuaError::PermissionDenied {
                kind: PermissionKind::Accessibility,
                detail,
            } => assert!(
                detail.contains("kAXErrorAPIDisabled")
                    && (detail.contains("System & App Protection Override")
                        || detail.contains("Accessibility")),
                "{detail}"
            ),
            other => panic!("expected permission denial, got: {other}"),
        }
    }
}

#[cfg(target_os = "macos")]
#[cfg(test)]
mod security_prompt_tests {
    #[test]
    fn a_process_that_draws_security_prompts_is_refused_before_input() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("SecurityAgent");
        std::fs::copy("/bin/sleep", &exe).unwrap();
        let mut child = std::process::Command::new(&exe).arg("5").spawn().unwrap();
        let refused = super::refuse_prompt_pid(child.id());
        let _ = child.kill();
        let _ = child.wait();
        let error = refused.expect_err("a prompt owner must be refused");
        assert!(error.to_string().contains("SecurityAgent"), "{error}");
    }
}
