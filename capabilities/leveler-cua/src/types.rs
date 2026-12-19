//! Values exchanged with a desktop backend.
//!
//! Adapted in part from Cua Driver d7c182f4 (MIT, Copyright (c) 2026 Cua AI,
//! Inc.): cua-driver-core/src/{element_token,background_input}.rs.
//!
//! Coordinates are logical screen points with the origin at the top-left of
//! the primary display, matching what Accessibility and CoreGraphics report.
//! Window screenshots carry their logical origin. Use the session's
//! capture binding to translate delivered image pixels to screen points.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Bounds {
    // Half-open bounds work across displays, including negative origins.
    pub(crate) fn contains(&self, point: Point) -> bool {
        point.x.is_finite()
            && point.y.is_finite()
            && point.x >= self.x
            && point.x < self.x + self.width
            && point.y >= self.y
            && point.y < self.y + self.height
    }

    pub(crate) fn require_point(&self, point: Point) -> crate::CuaResult<()> {
        if !self.contains(point) {
            return Err(crate::CuaError::InvalidAction(
                "point outside the target window; observe it again".into(),
            ));
        }
        Ok(())
    }

    pub fn center(&self) -> Point {
        Point {
            x: self.x + self.width / 2.0,
            y: self.y + self.height / 2.0,
        }
    }

    pub fn approximately_equals(&self, other: &Self) -> bool {
        (self.x - other.x).abs() <= 2.0
            && (self.y - other.y).abs() <= 2.0
            && (self.width - other.width).abs() <= 2.0
            && (self.height - other.height).abs() <= 2.0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppInfo {
    pub pid: u32,
    pub name: String,
    pub window_count: usize,
    pub frontmost: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowInfo {
    /// Platform window identity: `CGWindowID` on macOS, `HWND` as u64 on
    /// Windows. It is an observation handle, not durable state.
    pub id: u64,
    pub pid: u32,
    pub app: String,
    pub title: String,
    pub bounds: Bounds,
    pub on_screen: bool,
    pub focused: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ElementInfo {
    /// Opaque reference valid until the next tree observation of this session.
    pub reference: String,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subrole: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focused: Option<bool>,
    pub actions: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Bounds>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub children: Vec<ElementInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    pub window: WindowInfo,
    pub root: ElementInfo,
    pub node_count: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct Screenshot {
    /// Short-lived, single-use id for a scoped window capture. Never a grant.
    pub capture_id: Option<String>,
    /// Captured rectangle in logical desktop points.
    pub bounds: Bounds,
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    /// Human-readable target, e.g. `window 10746 "codelevler"` or `main display`.
    pub target: String,
    pub window: Option<WindowInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionState {
    Granted,
    Denied,
    Unsupported,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Availability {
    pub platform: String,
    pub supported: bool,
    pub interactive_session: bool,
    pub accessibility: PermissionState,
    pub screen_recording: PermissionState,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Modifier {
    Command,
    Control,
    Alt,
    Shift,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActStatus {
    /// The platform action succeeded and a re-observation saw the expected
    /// change.
    Applied,
    /// The platform action succeeded but no observable change could be
    /// verified. The call happened; the effect is not proven.
    CalledOnly,
    /// The platform action succeeded and the observed state is unchanged.
    Unchanged,
    /// The platform action was issued but the result could not be observed.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActOutcome {
    pub action: String,
    pub target: String,
    pub status: ActStatus,
    pub detail: String,
    pub window: Option<WindowInfo>,
    pub frontmost_app: Option<AppInfo>,
}

/// A model-requested action before reference resolution.
///
/// A reference is preferred for any element. A window alone is enough for
/// keyboard and pointer input, but only after that window has been observed;
/// the facade refuses to aim at a window the model has not seen.
#[derive(Debug, Clone)]
pub enum ActRequest {
    OpenApp {
        app_id: String,
    },
    SetWindowFrame {
        window: u64,
        bounds: Bounds,
    },
    InvokeMenu {
        window: u64,
        path: Vec<String>,
    },
    ActivateApp {
        pid: u32,
    },
    FocusWindow {
        window: u64,
    },
    Click {
        window: Option<u64>,
        reference: Option<String>,
        point: Option<Point>,
        button: MouseButton,
        count: u8,
    },
    Type {
        window: Option<u64>,
        reference: Option<String>,
        text: String,
        submit: bool,
    },
    Key {
        window: u64,
        key: String,
        modifiers: Vec<Modifier>,
    },
    Drag {
        window: u64,
        start: Point,
        end: Point,
    },
    Scroll {
        window: u64,
        point: Option<Point>,
        guard_bounds: Option<Bounds>,
        dx: f64,
        dy: f64,
    },
    SetValue {
        window: Option<u64>,
        reference: String,
        value: String,
    },
    PerformAction {
        window: Option<u64>,
        reference: String,
        action: String,
    },
}

/// A validated desktop action. The facade resolves references into paths and
/// expectations before this reaches a backend; the backend re-reads the live
/// window and element and refuses a mismatch.
// The platform backends are the only consumers. On other targets the facade
// still validates and rejects the action as unsupported, so the value is
// constructed but intentionally never read.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
#[derive(Debug, Clone)]
pub(crate) struct ResolvedAction {
    pub pid: u32,
    pub action: ActionKind,
    pub expectation: Option<Expectation>,
    pub activate: bool,
}

#[cfg(any(target_os = "macos", windows))]
impl ResolvedAction {
    pub fn window(&self) -> Option<u64> {
        match self.action {
            ActionKind::ActivateApp | ActionKind::OpenApp { .. } => None,
            ActionKind::SetWindowFrame { window, .. }
            | ActionKind::InvokeMenu { window, .. }
            | ActionKind::FocusWindow { window }
            | ActionKind::Click { window, .. }
            | ActionKind::Drag { window, .. }
            | ActionKind::Type { window, .. }
            | ActionKind::Key { window, .. }
            | ActionKind::Scroll { window, .. }
            | ActionKind::SetValue { window, .. }
            | ActionKind::PerformAction { window, .. } => Some(window),
        }
    }
}

#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
#[derive(Debug, Clone)]
pub(crate) enum ActionKind {
    OpenApp {
        app_id: String,
    },
    SetWindowFrame {
        window: u64,
        bounds: Bounds,
    },
    InvokeMenu {
        window: u64,
        path: Vec<String>,
    },
    ActivateApp,
    Drag {
        window: u64,
        start: Point,
        end: Point,
        bounds: Bounds,
    },
    FocusWindow {
        window: u64,
    },
    Click {
        window: u64,
        path: Option<Vec<usize>>,
        point: Option<Point>,
        guard_bounds: Option<Bounds>,
        button: MouseButton,
        count: u8,
    },
    Type {
        window: u64,
        path: Option<Vec<usize>>,
        text: String,
        submit: bool,
    },
    Key {
        window: u64,
        key: String,
        modifiers: Vec<Modifier>,
    },
    Scroll {
        window: u64,
        point: Option<Point>,
        guard_bounds: Option<Bounds>,
        dx: f64,
        dy: f64,
    },
    SetValue {
        window: u64,
        path: Vec<usize>,
        value: String,
    },
    PerformAction {
        window: u64,
        path: Vec<usize>,
        action: String,
    },
}

/// The element identity captured at observation time. A backend re-reads these
/// attributes before acting; a mismatch means the UI changed under the model.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Expectation {
    pub subrole: Option<String>,
    pub bounds: Option<Bounds>,
    pub role: String,
    pub identifier: Option<String>,
    pub title: Option<String>,
    pub path: Vec<usize>,
}

#[derive(Debug, Clone)]
pub(crate) struct Node {
    pub path: Vec<usize>,
    pub role: String,
    pub subrole: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub value: Option<String>,
    pub identifier: Option<String>,
    pub enabled: Option<bool>,
    pub focused: Option<bool>,
    pub actions: Vec<String>,
    pub bounds: Option<Bounds>,
    pub children: Vec<Node>,
}

impl Node {
    pub(crate) fn node_count(&self) -> usize {
        1 + self.children.iter().map(Node::node_count).sum::<usize>()
    }
}

#[cfg(any(target_os = "macos", windows, test))]
impl Expectation {
    pub(crate) fn check_identity(
        &self,
        subrole: Option<String>,
        bounds: Option<Bounds>,
    ) -> crate::CuaResult<()> {
        if self.subrole != subrole
            || (self.identifier.as_deref().is_none_or(str::is_empty)
                && self.title.as_deref().is_none_or(str::is_empty)
                && !self.bounds.zip(bounds).is_some_and(|(before, after)| {
                    before.width > 0. && before.height > 0. && before == after
                }))
        {
            return Err(crate::CuaError::ElementChanged(
                "anonymous element geometry or subrole changed".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn anonymous_element_needs_matching_subrole_and_bounds() {
    let observed = Expectation {
        role: "AXButton".into(),
        identifier: None,
        title: Some(String::new()),
        path: vec![1],
        subrole: Some("AXCloseButton".into()),
        bounds: Some(Bounds {
            x: 1.,
            y: 2.,
            width: 30.,
            height: 42.,
        }),
    };
    assert!(
        observed
            .check_identity(observed.subrole.clone(), observed.bounds)
            .is_ok()
    );
    assert!(observed.check_identity(None, observed.bounds).is_err());
    assert!(
        observed
            .check_identity(observed.subrole.clone(), None)
            .is_err()
    );
    assert!(
        observed
            .check_identity(
                observed.subrole.clone(),
                Some(Bounds {
                    x: 201.,
                    ..observed.bounds.unwrap()
                })
            )
            .is_err()
    );
}

/// Accept only the installed-app identifier for this platform. Paths,
/// launch arguments, URLs and shell syntax never reach a platform API.
pub fn validate_app_id(app_id: &str) -> crate::CuaResult<()> {
    let name = |s: &str| {
        s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    };
    let valid = if cfg!(target_os = "macos") {
        app_id.contains('.') && app_id.split('.').all(name)
    } else if cfg!(windows) {
        app_id.split_once('!').is_some_and(|(family, id)| {
            name(id)
                && family.split_once('_').is_some_and(|(pkg, publisher)| {
                    name(pkg)
                        && !publisher.is_empty()
                        && publisher.bytes().all(|b| b.is_ascii_alphanumeric())
                })
        })
    } else {
        return Err(crate::CuaError::Unsupported(
            "installed application launch".into(),
        ));
    };
    if valid && app_id.len() <= 255 {
        Ok(())
    } else {
        Err(crate::CuaError::InvalidAction(
            "expected a macOS bundle identifier or Windows packaged AUMID".into(),
        ))
    }
}

pub fn validate_frame(bounds: Bounds) -> crate::CuaResult<()> {
    if [bounds.x, bounds.y]
        .iter()
        .all(|v| v.abs() <= 100_000. && v.fract() == 0.)
        && [bounds.width, bounds.height]
            .iter()
            .all(|v| (1.0..=65535.).contains(v) && v.fract() == 0.)
    {
        Ok(())
    } else {
        Err(crate::CuaError::InvalidAction(
            "frame requires integer x/y within ±100000, width/height 1..65535".into(),
        ))
    }
}

pub fn validate_menu_path(path: &[String]) -> crate::CuaResult<()> {
    if (1..=16).contains(&path.len())
        && path.iter().all(|name| {
            !name.is_empty()
                && name.trim() == name
                && name.chars().count() <= 256
                && !name.chars().any(char::is_control)
        })
    {
        Ok(())
    } else {
        Err(crate::CuaError::InvalidAction(
            "menu path needs 1..16 nonempty, trimmed labels of at most 256 characters".into(),
        ))
    }
}
#[test]
fn launch_frame_menu_validate_before_dispatch() {
    for name in [
        "",
        "app/path",
        "file:///app",
        "com.test;rm",
        "com.app --flag",
        "-b",
        "bad!!!",
        "com.test\0.bad",
    ] {
        assert!(validate_app_id(name).is_err(), "{name}");
    }
    for w in [f64::NAN, -3., 0., 1.2, 65536.] {
        assert!(
            validate_frame(Bounds {
                x: 0.,
                y: 0.,
                width: w,
                height: 10.
            })
            .is_err()
        );
    }
    for path in [
        vec![],
        vec![" ".to_owned()],
        vec!["x".into(); 17],
        vec!["X\nY".into()],
    ] {
        assert!(validate_menu_path(&path).is_err());
    }
}
