//! Cua Driver captures a single CGWindowID or the primary display. Keep
//! TCC, cancellation, and screenshot identity checks in the native host.
//! Adapted from Cua Driver d7c182f4 (MIT, Copyright (c) 2026 Cua AI, Inc.):
//! platform-macos/src/{capture.rs,capture_consent.rs}.
use crate::error::{CuaError, CuaResult, PermissionKind};
use crate::types::{Bounds, Screenshot, WindowInfo};
use platform_macos::{capture as driver, capture_consent};

use super::cf::{CGDisplayBounds, CGMainDisplayID, CGPreflightScreenCaptureAccess};

fn primary_display() -> (u32, Bounds) {
    // SAFETY: these CoreGraphics functions only return display metadata.
    let id = unsafe { CGMainDisplayID() };
    let rect = unsafe { CGDisplayBounds(id) };
    (
        id,
        Bounds {
            x: rect.origin.x,
            y: rect.origin.y,
            width: rect.size.width,
            height: rect.size.height,
        },
    )
}

fn check_overrides(shell: Option<&str>, allow_alert: Option<&str>) -> CuaResult<()> {
    if shell == Some("0") || allow_alert == Some("1") {
        return Err(CuaError::PermissionDenied {
            kind: PermissionKind::ScreenRecording,
            detail: "screen capture overrides are incompatible with host-owned capture".into(),
        });
    }
    Ok(())
}

pub(crate) fn capture(
    window: Option<&WindowInfo>,
    admission: &crate::backend::Admission,
) -> CuaResult<Screenshot> {
    admission.check()?;
    // The upstream shell route can capture additional displays. Never let
    // inherited process variables enable it or relax the consent gate.
    driver::treat_as_host_owned();
    check_overrides(
        std::env::var(driver::DISABLE_SCREENCAPTURE_ENV)
            .ok()
            .as_deref(),
        std::env::var(capture_consent::ALLOW_ALERT_ENV)
            .ok()
            .as_deref(),
    )?;
    // SAFETY: preflight does not open a prompt or mutate consent.
    if unsafe { CGPreflightScreenCaptureAccess() } == 0
        || capture_consent::capture_blocked_reason().is_some()
    {
        return Err(CuaError::PermissionDenied {
            kind: PermissionKind::ScreenRecording,
            detail: "screen recording approval is required for the responsible application".into(),
        });
    }
    let display = window.is_none().then(primary_display);
    admission.check()?;
    let result = match window {
        Some(w) => driver::screenshot_window_bytes(
            u32::try_from(w.id).map_err(|_| CuaError::WindowNotFound(w.id))?,
        ),
        None => driver::screenshot_display_bytes(),
    };
    admission.check()?;
    let png = result.map_err(|_| backend("native screenshot unavailable for this target"))?;
    let (width, height) =
        png_dimensions(&png).ok_or_else(|| backend("native capture returned an invalid PNG"))?;
    let (bounds, target) = match window {
        Some(w) => (w.bounds, format!("window {} {:?}", w.id, w.title)),
        None => {
            let current = primary_display();
            if display != Some(current) {
                return Err(CuaError::ElementChanged(
                    "primary display changed during capture".into(),
                ));
            }
            (current.1, "main display".into())
        }
    };
    if bounds.width <= 0. || bounds.height <= 0. {
        return Err(backend("invalid capture geometry"));
    }
    Ok(Screenshot {
        capture_id: None,
        bounds,
        png,
        width,
        height,
        scale: f64::from(width) / bounds.width,
        target,
        window: window.cloned(),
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

fn backend(detail: impl Into<String>) -> CuaError {
    CuaError::Backend {
        backend: "macos",
        detail: detail.into(),
    }
}

#[test]
fn host_capture_never_allows_shell_or_consent_overrides() {
    assert!(check_overrides(None, None).is_ok());
    assert!(check_overrides(Some("1"), Some("0")).is_ok());
    assert!(check_overrides(Some("0"), None).is_err());
    assert!(check_overrides(None, Some("1")).is_err());
}
