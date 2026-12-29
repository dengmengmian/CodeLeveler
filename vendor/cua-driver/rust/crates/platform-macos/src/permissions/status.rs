// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! Low-level TCC permission status probes.
//!
//! Mirrors Swift `Permissions.currentStatus()` / `Permissions.requestAccessibility()`
//! / `Permissions.requestScreenRecording()` — bare booleans, no UI.  Used by
//! both the `check_permissions` MCP tool and the startup permissions gate
//! (`super::gate`).

use core_foundation::base::TCFType;
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::CFDictionary;
use core_foundation::string::{CFString, CFStringRef};
use std::ffi::{c_char, c_void};

/// Snapshot of which TCC grants are active for the current process.
///
/// Field naming matches the JSON shape used by the `check_permissions`
/// MCP tool: `accessibility` + `screen_recording`.
///
/// `accessibility_all_apps` is the fine-grained Accessibility scope macOS
/// 27.3 introduced with System & App Protection Override. `Some(true)` means
/// the process may make accessibility requests to all applications,
/// `Some(false)` means it is not trusted for all applications (it may still
/// be trusted for specific applications — check `accessibility` and query
/// per-target), and `None` means the scope could not be determined. On older
/// macOS the legacy `AXIsProcessTrusted()` grant is all-or-nothing, so this
/// mirrors `accessibility`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PermissionsStatus {
    pub accessibility: bool,
    #[serde(rename = "screen_recording")]
    pub screen_recording: bool,
    #[serde(default)]
    pub accessibility_all_apps: Option<bool>,
}

/// Accessibility authorization scope on macOS 27.3+.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessibilityScope {
    /// Not allowed to make accessibility requests to any application.
    None,
    /// Allowed for specific applications only (System & App Protection
    /// Override with "Choose Apps" / per-app access, or legacy per-app grants).
    SomeApps,
    /// Trusted for all applications.
    AllApps,
    /// Status could not be determined reliably; do not assume either scope.
    Unknown,
}

impl AccessibilityScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::SomeApps => "some_apps",
            Self::AllApps => "all_apps",
            Self::Unknown => "unknown",
        }
    }
}

impl PermissionsStatus {
    /// True when **both** required TCC grants are active.
    ///
    /// On macOS 27.3+ a partial Accessibility grant (specific apps only) is
    /// enough for `accessibility` to be active; callers that need every app
    /// must consult [`Self::accessibility_scope`].
    pub fn all_granted(self) -> bool {
        self.accessibility && self.screen_recording
    }

    /// Whether the process may control all applications (as opposed to no
    /// apps or only specific ones).
    pub fn accessibility_scope(self) -> AccessibilityScope {
        if self.accessibility_all_apps == Some(true) {
            AccessibilityScope::AllApps
        } else if !self.accessibility {
            AccessibilityScope::None
        } else if self.accessibility_all_apps == Some(false) {
            AccessibilityScope::SomeApps
        } else {
            AccessibilityScope::Unknown
        }
    }
}

/// Read the live TCC status for both required grants.
///
/// On macOS 27.3+ the Accessibility probe also asks Apple's fine-grained
/// `kAXTrustedCheckOptionTargetBundleIdentifier` API whether the process is
/// trusted for all applications (`kAXTrustedCheckTargetAllApplications`).
/// Both keys are resolved at runtime, so older macOS keeps the legacy
/// `AXIsProcessTrusted()` meaning (trusted for all apps or none).
pub fn current_status() -> PermissionsStatus {
    let accessibility = accessibility_granted();
    let accessibility_all_apps = accessibility_granted_all_apps()
        .or_else(|| legacy_scope(accessibility, macos_product_version().as_deref()));
    PermissionsStatus {
        accessibility,
        screen_recording: screen_recording_granted(),
        accessibility_all_apps,
    }
}

// A missing scope query is all-or-nothing only on a known legacy system.
pub(crate) fn legacy_scope(accessibility: bool, version: Option<&str>) -> Option<bool> {
    let version = version?;
    let mut parts = version.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    ((major, minor) < (27, 3)).then_some(accessibility)
}

/// Live AX trust state — `AXIsProcessTrusted()`.
///
/// On macOS 27.3+ this is true when the process is trusted for all
/// applications **or** for at least one application. Use
/// [`accessibility_granted_all_apps`] and
/// [`accessibility_granted_for_bundle_id`] to tell those apart.
pub fn accessibility_granted() -> bool {
    unsafe { crate::ax::bindings::AXIsProcessTrusted() }
}

/// Live Screen Recording grant state — `CGPreflightScreenCaptureAccess()`.
///
/// This is the only probe.  Earlier versions fell back to
/// `!all_windows().is_empty()` when preflight returned false, on the
/// theory that `CGWindowListCopyWindowInfo` returning real windows
/// implied the grant was active.  That theory is wrong:
/// `CGWindowListCopyWindowInfo` returns window IDs and bounds for **any**
/// process without requiring the Screen Recording grant — only window
/// titles are gated.  The fallback therefore returned `true` on any
/// populated desktop regardless of grant state, which (a) made
/// `check_permissions` report a false positive after `tccutil reset
/// ScreenCapture com.trycua.driver`, and (b) short-circuited the
/// startup permissions gate's prompt for users who had never granted SR.
pub fn screen_recording_granted() -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
    }
    unsafe { CGPreflightScreenCaptureAccess() }
}

/// Resolve one of macOS 27.3's exported `CFStringRef const` Accessibility
/// option constants at runtime. Returns `None` on older systems, where the
/// symbol does not exist. The header requires using the constant itself
/// rather than its value.
fn exported_cfstring(symbol: &'static [u8]) -> Option<CFString> {
    unsafe extern "C" {
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }
    let address = unsafe { dlsym((-2isize) as *mut c_void, symbol.as_ptr().cast()) };
    if address.is_null() {
        return None;
    }
    // An exported `CFStringRef const` variable's address holds the pointer.
    let raw: CFStringRef = unsafe { *address.cast::<CFStringRef>() };
    if raw.is_null() {
        return None;
    }
    Some(unsafe { CFString::wrap_under_get_rule(raw) })
}

/// `(kAXTrustedCheckOptionTargetBundleIdentifier, kAXTrustedCheckTargetAllApplications)`
/// resolved from the running system. `None` before macOS 27.3.
fn fine_grained_keys() -> Option<(CFString, CFString)> {
    let target = exported_cfstring(b"kAXTrustedCheckOptionTargetBundleIdentifier\0")?;
    let all_apps = exported_cfstring(b"kAXTrustedCheckTargetAllApplications\0")?;
    Some((target, all_apps))
}

fn trusted_with_target(target: &CFString) -> bool {
    let Some((target_key, _)) = fine_grained_keys() else {
        return unsafe { crate::ax::bindings::AXIsProcessTrusted() };
    };
    let prompt_key = CFString::new("AXTrustedCheckOptionPrompt");
    let no_prompt = CFBoolean::false_value();
    let pairs = [
        (prompt_key.as_CFType(), no_prompt.as_CFType()),
        (target_key.as_CFType(), target.as_CFType()),
    ];
    let options = CFDictionary::from_CFType_pairs(&pairs);
    unsafe { crate::ax::bindings::AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef()) }
}

/// Whether this process may make accessibility requests to **every**
/// application — the `kAXTrustedCheckTargetAllApplications` query added in
/// macOS 27.3. Returns `None` before macOS 27.3, where the legacy grant is
/// all-or-nothing and callers should use [`accessibility_granted`].
///
/// The result is advisory: each target application still decides each
/// request, and a denial surfaces as `kAXErrorAPIDisabled`.
pub fn accessibility_granted_all_apps() -> Option<bool> {
    let (_, all_apps) = fine_grained_keys()?;
    Some(trusted_with_target(&all_apps))
}

/// Whether the running macOS exposes the fine-grained Accessibility scope
/// API (macOS 27.3+).
pub fn fine_grained_accessibility_supported() -> bool {
    fine_grained_keys().is_some()
}

/// Whether this process may make accessibility requests to `bundle_id` — the
/// `kAXTrustedCheckOptionTargetBundleIdentifier` query added in macOS 27.3.
/// Returns `None` before macOS 27.3. Advisory for the same reason as above.
pub fn accessibility_granted_for_bundle_id(bundle_id: &str) -> Option<bool> {
    if bundle_id.is_empty() {
        return None;
    }
    let (_, _) = fine_grained_keys()?;
    let target = CFString::new(bundle_id);
    Some(trusted_with_target(&target))
}

/// Bundle identifier of a live process, used to name the app in a per-target
/// permission diagnosis. Never a trust signal by itself.
pub fn bundle_identifier_for_pid(pid: u32) -> Option<String> {
    crate::tools::health_report::application_bundle_identifier_for_pid(pid)
}

/// macOS product version, e.g. `27.3.1`.
pub fn macos_product_version() -> Option<String> {
    crate::tools::health_report::sw_vers_product_version()
}

/// Whether System Settings shows the macOS 27.3+ split Accessibility
/// settings (System & App Protection Override) rather than the legacy
/// Accessibility pane. Uses the OS version only for UI wording choices,
/// never to assume any grant state.
pub fn uses_protection_override_ui() -> bool {
    super::guide::uses_protection_override(macos_product_version().as_deref())
}

/// The System Settings path where Accessibility control is granted for a
/// given macOS product version. macOS 27.3 splits Device Control into
/// System & App Protection Override; older releases keep Accessibility.
pub fn accessibility_settings_path_for_version(version: Option<&str>) -> &'static str {
    if super::guide::uses_protection_override(version) {
        "System Settings → Privacy & Security → System & App Protection Override"
    } else {
        "System Settings → Privacy & Security → Accessibility"
    }
}

/// [`accessibility_settings_path_for_version`] for the running macOS.
pub fn accessibility_settings_path() -> &'static str {
    accessibility_settings_path_for_version(macos_product_version().as_deref())
}

/// Run `current_status()` in a fresh copy of this executable, avoiding
/// macOS's per-process caching of negative trust answers. Returns `None`
/// when the running executable does not implement the internal probe
/// protocol (tests, embedded hosts), so callers can fall back in-process.
pub fn fresh_current_status() -> Option<PermissionsStatus> {
    super::gate::fresh_status_with_request(false).ok()
}

/// Raise the Accessibility TCC prompt if not yet granted.  No-op when
/// already active.  Mirrors Swift `Permissions.requestAccessibility()`.
pub fn request_accessibility() -> bool {
    let key = CFString::new("AXTrustedCheckOptionPrompt");
    let val = CFBoolean::true_value();
    let options = CFDictionary::from_CFType_pairs(&[(key.as_CFType(), val.as_CFType())]);
    unsafe { crate::ax::bindings::AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef()) }
}

/// Raise the Screen Recording prompt if not yet granted, and make sure Cua
/// Driver shows up in System Settings' Screen & System Audio Recording list.
///
/// `CGRequestScreenCaptureAccess` alone was not enough: on macOS 15 and later
/// the app was sometimes missing from the list (CUA-3660), so a newcomer had
/// to find it with "+". Two things caused it. The request fired back to back
/// with the Accessibility one, and macOS shows one prompt at a time and
/// dropped the second. And the requesting process exited right away, before
/// the system had recorded the request. This now:
///
/// 1. is only called once Accessibility is settled (see
///    [`next_request`] — never both at once);
/// 2. calls `CGRequestScreenCaptureAccess`, then asks ScreenCaptureKit for
///    the shareable content. That query goes through the same Screen
///    Recording check and puts the app in the list even when the prompt is
///    not shown. It never captures a frame, so it does not raise the
///    separate "bypass the private window picker" consent;
/// 3. waits (bounded) for that query to answer before returning, so a
///    short-lived caller doesn't exit first.
pub fn request_screen_recording() -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGRequestScreenCaptureAccess() -> bool;
    }
    let granted = unsafe { CGRequestScreenCaptureAccess() };
    if !granted {
        register_with_screen_capture_kit(std::time::Duration::from_secs(5));
    }
    granted
}

/// Touch ScreenCaptureKit's shareable-content query so macOS lists this app
/// under Screen & System Audio Recording. Bounded: returns after `timeout`
/// even if the query never answers.
fn register_with_screen_capture_kit(timeout: std::time::Duration) {
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("cua-sr-register".into())
        .spawn(move || {
            let _ = screencapturekit::prelude::SCShareableContent::get();
            let _ = tx.send(());
        });
    if spawned.is_ok() {
        let _ = rx.recv_timeout(timeout);
    }
}

/// Which permission to ask macOS for next, one at a time: Accessibility
/// while it is off; Screen Recording only once Accessibility is on.
pub fn next_request(status: PermissionsStatus) -> Option<super::gate::MissingPermission> {
    super::guide::next_request(status, false, false)
}

/// Ask macOS for the next missing permission only (see [`next_request`]).
/// Returns which one was asked for.
pub fn request_next_missing(status: PermissionsStatus) -> Option<super::gate::MissingPermission> {
    let next = next_request(status)?;
    match next {
        super::gate::MissingPermission::Accessibility => {
            let _ = request_accessibility();
        }
        super::gate::MissingPermission::ScreenRecording => {
            let _ = request_screen_recording();
        }
    }
    Some(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_modern_scope_cannot_promote_an_app_grant() {
        assert_eq!(legacy_scope(true, Some("27.3.1")), None);
        assert_eq!(legacy_scope(true, None), None);
        assert_eq!(legacy_scope(true, Some("27.2")), Some(true));
        assert_eq!(legacy_scope(false, Some("26.5")), Some(false));
    }

    #[test]
    fn scope_distinguishes_partial_from_all_apps() {
        let full = PermissionsStatus {
            accessibility: true,
            screen_recording: true,
            accessibility_all_apps: Some(true),
        };
        let partial = PermissionsStatus {
            accessibility: true,
            screen_recording: true,
            accessibility_all_apps: Some(false),
        };
        let denied = PermissionsStatus {
            accessibility: false,
            screen_recording: true,
            accessibility_all_apps: Some(false),
        };
        let unknown = PermissionsStatus {
            accessibility: true,
            screen_recording: true,
            accessibility_all_apps: None,
        };
        assert_eq!(full.accessibility_scope(), AccessibilityScope::AllApps);
        assert_eq!(partial.accessibility_scope(), AccessibilityScope::SomeApps);
        assert_eq!(denied.accessibility_scope(), AccessibilityScope::None);
        assert_eq!(unknown.accessibility_scope(), AccessibilityScope::Unknown);
        assert!(partial.all_granted());
        assert!(!denied.all_granted());
    }

    #[test]
    fn status_serialization_carries_the_all_apps_scope() {
        let status = PermissionsStatus {
            accessibility: true,
            screen_recording: false,
            accessibility_all_apps: Some(false),
        };
        let value = serde_json::to_value(status).unwrap();
        assert_eq!(value["accessibility"], true);
        assert_eq!(value["screen_recording"], false);
        assert_eq!(value["accessibility_all_apps"], false);
        // Older helper output without the field still parses.
        let legacy: PermissionsStatus =
            serde_json::from_str(r#"{"accessibility":true,"screen_recording":true}"#).unwrap();
        assert_eq!(legacy.accessibility_all_apps, None);
    }

    #[test]
    fn missing_exported_symbols_resolve_to_none() {
        assert!(exported_cfstring(b"kLevelerDefinitelyMissingCFStringConstant\0").is_none());
    }

    #[test]
    fn settings_path_follows_the_macos_27_3_split() {
        assert_eq!(
            accessibility_settings_path_for_version(Some("27.2.1")),
            "System Settings → Privacy & Security → Accessibility"
        );
        assert_eq!(
            accessibility_settings_path_for_version(Some("27.3")),
            "System Settings → Privacy & Security → System & App Protection Override"
        );
        assert_eq!(
            accessibility_settings_path_for_version(Some("27.3.1")),
            "System Settings → Privacy & Security → System & App Protection Override"
        );
        assert_eq!(
            accessibility_settings_path_for_version(Some("26.6.2")),
            "System Settings → Privacy & Security → Accessibility"
        );
    }

    #[test]
    fn fine_grained_queries_report_some_scope_on_macos_27_3() {
        if !uses_protection_override_ui() {
            return;
        }
        let status = current_status();
        assert!(
            status.accessibility_all_apps.is_some(),
            "macOS 27.3 fine-grained target status must be queried"
        );
        assert!(
            accessibility_granted_for_bundle_id("com.apple.finder").is_some(),
            "macOS 27.3 per-target trust query must be available"
        );
    }
}
