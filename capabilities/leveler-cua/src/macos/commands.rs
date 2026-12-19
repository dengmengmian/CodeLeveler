// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! Cua Driver d7c182f4, platform-macos/src/tools/{invoke_menu,set_window_frame,launch_app}.rs.
//! Keep native menu disambiguation and AX frame ordering. CodeLeveler owns
//! admission, element lifetimes, observable results and input cancellation.
use super::*;
use std::process::{Command, Stdio};

/// A menu title as paths compare it: trimmed, with three periods read as
/// the ellipsis character macOS menu titles use ("Save As..." finds
/// "Save As…").
fn menu_title_key(title: &str) -> String {
    title.trim().replace("...", "\u{2026}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TitleMatch {
    One(usize),
    Ambiguous,
    None,
}

/// Find a path segment among the titles of one menu level: an exact title
/// first, then a title that differs only in letter case. Anything looser
/// (word overlap, prefixes) is left to the caller, who sees the titles in
/// the error, because a wrong guess would run a different command.
fn pick_title(titles: &[String], segment: &str) -> TitleMatch {
    let wanted = menu_title_key(segment);
    let pick = |same: &dyn Fn(&str) -> bool| {
        let mut hits = titles
            .iter()
            .enumerate()
            .filter(|(_, title)| same(&menu_title_key(title)))
            .map(|(index, _)| index);
        match (hits.next(), hits.next()) {
            (Some(index), None) => TitleMatch::One(index),
            (Some(_), Some(_)) => TitleMatch::Ambiguous,
            _ => TitleMatch::None,
        }
    };
    match pick(&|title| title == wanted) {
        TitleMatch::None => {
            let wanted = wanted.to_lowercase();
            pick(&|title| title.to_lowercase() == wanted)
        }
        found => found,
    }
}

fn choose_action(actions: &[String], final_segment: bool) -> Option<&'static str> {
    let supports = |name: &str| actions.iter().any(|action| action == name);
    let order: &[&str] = if final_segment {
        &["AXPress", "AXPick", "AXConfirm"]
    } else {
        &["AXPress", "AXPick", "AXShowMenu", "AXOpen"]
    };
    order.iter().copied().find(|action| supports(action))
}

pub(super) fn open_app(app_id: &str, admission: &Admission) -> CuaResult<ActOutcome> {
    // The caller may only select an installed bundle identifier. Drop the
    // host environment and never pass paths, URLs or arguments to the app.
    let mut command = Command::new("/usr/bin/open");
    command
        .args(["-b", app_id])
        .current_dir("/")
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    admission.send(|| {
        let mut child = command
            .spawn()
            .map_err(|_| backend("could not start the application launcher"))?;
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(_)) => return Err(backend("Launch Services did not confirm launch")),
                Ok(None) if admission.check().is_ok() => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(CuaError::EffectUnknown(
                        "launcher stopped before confirmation".into(),
                    ));
                }
            }
        }
    })?;
    Ok(ActOutcome {
        action: "open_app".into(),
        target: app_id.into(),
        status: ActStatus::CalledOnly,
        detail:
            "Launch Services accepted the request; observe the application before further input"
                .into(),
        window: None,
        frontmost_app: frontmost_pid().and_then(app_info),
    })
}

fn children(parent: &CfOwned) -> CuaResult<Vec<CfOwned>> {
    let children = ax_attr(parent.as_ptr(), "AXChildren")
        .ok_or_else(|| CuaError::ElementChanged("menu children unavailable".into()))?;
    let count = array_count(&children);
    if count > 2048 {
        return Err(CuaError::Unsupported("menu has too many items".into()));
    }
    (0..count)
        .map(|i| {
            CfOwned::retain(array_value(&children, i))
                .ok_or_else(|| CuaError::ElementChanged("menu item disappeared".into()))
        })
        .collect()
}

fn semantic_children(parent: &CfOwned) -> CuaResult<Vec<CfOwned>> {
    let mut out = Vec::new();
    for child in children(parent)? {
        if ax_string(child.as_ptr(), "AXRole").as_deref() == Some("AXMenu") {
            out.extend(children(&child)?);
        } else {
            out.push(child);
        }
    }
    Ok(out)
}

pub(super) fn invoke_menu(
    target: &CgWindow,
    path: &[String],
    activate: bool,
    admission: &Admission,
) -> CuaResult<ActOutcome> {
    ensure_focus(target, activate, admission)?;
    let app = app_element(target.pid)?;
    let mut current = ax_attr(app.as_ptr(), "AXMenuBar")
        .ok_or_else(|| CuaError::Unsupported("application exposes no AXMenuBar".into()))?;
    // Resolve the path on the live menu tree, without opening intermediate
    // menus. If a lazy submenu isn't visible we refuse instead of guessing.
    for (depth, segment) in path.iter().enumerate() {
        admission.check()?;
        let mut items = semantic_children(&current)?;
        let titles = items
            .iter()
            .map(|item| ax_string(item.as_ptr(), "AXTitle").unwrap_or_default())
            .collect::<Vec<_>>();
        let TitleMatch::One(index) = pick_title(&titles, segment) else {
            return Err(CuaError::InvalidAction(format!(
                "menu segment {depth} is missing or ambiguous"
            )));
        };
        current = items.swap_remove(index);
        if !matches!(
            ax_string(current.as_ptr(), "AXRole").as_deref(),
            Some("AXMenuBarItem" | "AXMenuItem")
        ) || ax_bool(current.as_ptr(), "AXEnabled") != Some(true)
        {
            return Err(CuaError::InvalidAction(format!(
                "menu segment {depth} is disabled or unavailable"
            )));
        }
    }
    let op = choose_action(&ax_actions(current.as_ptr()), true)
        .ok_or_else(|| CuaError::Unsupported("no native menu action".into()))?;
    let name = CfString::new(op).ok_or_else(|| backend("invalid AX action"))?;
    ensure_focus(target, false, admission)?;
    admission.send(|| {
        // SAFETY: the retained AX element and CFString outlive this call.
        ax_check(
            unsafe { AXUIElementPerformAction(current.as_ptr(), name.as_ptr()) },
            "invoke menu item",
        )
    })?;
    Ok(outcome(
        "invoke_menu",
        target,
        ActStatus::CalledOnly,
        "menu action accepted; verify the effect".into(),
        cg_window(target.id).ok(),
    ))
}

type Frame = Bounds;

impl Frame {
    fn position_approximately_eq(self, other: Self, tolerance: f64) -> bool {
        (self.x - other.x).abs() <= tolerance && (self.y - other.y).abs() <= tolerance
    }

    fn size_approximately_eq(self, other: Self, tolerance: f64) -> bool {
        (self.width - other.width).abs() <= tolerance
            && (self.height - other.height).abs() <= tolerance
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrameMutation {
    Position,
    Size,
}

// Position must precede size. On macOS Tahoe, writing AXPosition immediately
// after AXSize can silently restore the window's previous size even though both
// accessibility writes return success.
const FRAME_MUTATION_ORDER: [FrameMutation; 2] = [FrameMutation::Position, FrameMutation::Size];

const POSITION_ONLY: [FrameMutation; 1] = [FrameMutation::Position];
const SIZE_ONLY: [FrameMutation; 1] = [FrameMutation::Size];

fn corrective_mutations(requested: Frame, observed: Frame) -> &'static [FrameMutation] {
    const TOLERANCE: f64 = 2.0;
    match (
        requested.position_approximately_eq(observed, TOLERANCE),
        requested.size_approximately_eq(observed, TOLERANCE),
    ) {
        (true, true) => &[],
        (false, true) => &POSITION_ONLY,
        (true, false) => &SIZE_ONLY,
        (false, false) => &FRAME_MUTATION_ORDER,
    }
}

pub(super) fn set_window_frame(
    target: &CgWindow,
    bounds: Bounds,
    admission: &Admission,
) -> CuaResult<ActOutcome> {
    let pos = CGPointRaw {
        x: bounds.x,
        y: bounds.y,
    };
    let size = CGSizeRaw {
        width: bounds.width,
        height: bounds.height,
    };
    let mut display = 0;
    let mut count = 0;
    // SAFETY: one display slot is supplied, and both out-pointers are live.
    if unsafe {
        cf::CGGetDisplaysWithRect(
            cf::CGRectRaw { origin: pos, size },
            1,
            &mut display,
            &mut count,
        )
    } != 0
        || count == 0
    {
        return Err(CuaError::InvalidAction(
            "target frame is outside all displays".into(),
        ));
    }
    let app = app_element(target.pid)?;
    let windows = ax_windows(&app)?;
    let window = choose_ax_window(&windows, target).ok_or(CuaError::WindowNotFound(target.id))?;
    for mutation in corrective_mutations(bounds, target.bounds) {
        let (key, kind, ptr) = match mutation {
            FrameMutation::Position => (
                "AXPosition",
                AX_VALUE_CG_POINT,
                std::ptr::from_ref(&pos).cast(),
            ),
            FrameMutation::Size => ("AXSize", AX_VALUE_CG_SIZE, std::ptr::from_ref(&size).cast()),
        };
        let attr = CfString::new(key).ok_or_else(|| backend("invalid window attribute"))?;
        // SAFETY: each type tag above is paired with the matching repr(C)
        // payload. CF owns a copy of the value until CfOwned is dropped.
        let value = unsafe { CfOwned::from_create(cf::AXValueCreate(kind, ptr)) }
            .ok_or_else(|| backend("could not allocate the window attribute"))?;
        admission.send(|| {
            ax_check(
                unsafe {
                    AXUIElementSetAttributeValue(
                        window.element.as_ptr(),
                        attr.as_ptr(),
                        value.as_ptr(),
                    )
                },
                key,
            )
        })?;
    }
    // As in the driver, allow WindowServer to apply both mutations. AX
    // success can initially expose the old frame or only the new position.
    // Re-read only: never repeat an accepted mutation.
    let observe = || cg_window(target.id).ok().filter(|w| w.pid == target.pid);
    let mut after = observe();
    for _ in 0..4 {
        if after
            .as_ref()
            .is_none_or(|w| w.bounds.approximately_equals(&bounds))
        {
            break;
        }
        admission.check()?;
        std::thread::sleep(Duration::from_millis(50));
        after = observe();
    }
    let status = match after.as_ref() {
        Some(current) if current.bounds == target.bounds => ActStatus::Unchanged,
        Some(current) if current.bounds.approximately_equals(&bounds) => ActStatus::Applied,
        Some(_) => ActStatus::CalledOnly,
        None => ActStatus::Unknown,
    };
    Ok(outcome(
        "set_window_frame",
        target,
        status,
        format!("requested frame {bounds:?}; compare observed bounds"),
        after,
    ))
}

#[test]
fn menu_lookup_refuses_prefix_and_duplicate_titles() {
    assert_eq!(pick_title(&["Open…".into()], "Open..."), TitleMatch::One(0));
    assert_eq!(pick_title(&["Open…".into()], "Open"), TitleMatch::None);
    assert_eq!(
        pick_title(&["Save".into(), "Save".into()], "Save"),
        TitleMatch::Ambiguous
    );
}
