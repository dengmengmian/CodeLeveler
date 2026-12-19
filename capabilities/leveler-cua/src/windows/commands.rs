// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! Cua Driver d7c182f4, platform-windows/src/{tools/set_window_frame,launch_uwp,uia/mod}.rs.
//! Preserve visible-frame compensation. Adapt activation and menu resolution
//! to the existing COM worker, UIA wrappers and admission checks.
use super::*;
use windows::Win32::System::Com::{CLSCTX_LOCAL_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::{
    AO_NONE, ApplicationActivationManager, IApplicationActivationManager,
};
use windows::Win32::UI::WindowsAndMessaging::{
    IsZoomed, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos,
};
use windows::core::{HSTRING, PCWSTR};

fn outer_frame_for_visible_request(
    requested: (i32, i32, i32, i32),
    outer_before: (i32, i32, i32, i32),
    visible_before: (i32, i32, i32, i32),
) -> Result<(i32, i32, i32, i32), String> {
    let (requested_x, requested_y, requested_width, requested_height) = requested;
    let (outer_x, outer_y, outer_width, outer_height) = outer_before;
    let (visible_x, visible_y, visible_width, visible_height) = visible_before;
    let left = i64::from(visible_x) - i64::from(outer_x);
    let top = i64::from(visible_y) - i64::from(outer_y);
    let right = i64::from(outer_x) + i64::from(outer_width)
        - (i64::from(visible_x) + i64::from(visible_width));
    let bottom = i64::from(outer_y) + i64::from(outer_height)
        - (i64::from(visible_y) + i64::from(visible_height));
    let adjusted = (
        i64::from(requested_x) - left,
        i64::from(requested_y) - top,
        i64::from(requested_width) + left + right,
        i64::from(requested_height) + top + bottom,
    );
    if adjusted.2 <= 0 || adjusted.3 <= 0 {
        return Err("visible-frame adjustment produced a non-positive outer size".to_owned());
    }
    let to_i32 = |value: i64| {
        i32::try_from(value)
            .map_err(|_| "visible-frame adjustment exceeded Windows coordinate range".to_owned())
    };
    Ok((
        to_i32(adjusted.0)?,
        to_i32(adjusted.1)?,
        to_i32(adjusted.2)?,
        to_i32(adjusted.3)?,
    ))
}

pub(super) fn open_app(app_id: &str, admission: &Admission) -> CuaResult<ActOutcome> {
    // SAFETY: COM is initialized by the worker. The HSTRING remains alive
    // through the call and no user-controlled launch arguments are accepted.
    let manager: IApplicationActivationManager =
        unsafe { CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER) }
            .map_err(|e| uia::error("create application activation manager", e))?;
    let aumid_h = HSTRING::from(app_id);
    let mut pid = 0;
    admission.send(|| {
        pid = unsafe {
            manager.ActivateApplication(PCWSTR(aumid_h.as_ptr()), PCWSTR::null(), AO_NONE)
        }
        .map_err(|e| uia::error("activate installed application", e))?;
        Ok(())
    })?;
    Ok(ActOutcome {
        action: "open_app".into(),
        target: app_id.into(),
        status: ActStatus::CalledOnly,
        detail: format!("Windows accepted activation for pid {pid}; observe before further input"),
        window: None,
        frontmost_app: foreground_pid().and_then(app_info),
    })
}

pub(super) fn set_window_frame(
    target: &WinWindow,
    bounds: Bounds,
    admission: &Admission,
) -> CuaResult<ActOutcome> {
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromRect};
    // SAFETY: read-only queries for a validated, live HWND and initialized RECTs.
    if unsafe { IsIconic(target.hwnd).as_bool() || IsZoomed(target.hwnd).as_bool() } {
        return Err(CuaError::InvalidAction(
            "restore the window before resizing".into(),
        ));
    }
    let frame = |b: Bounds| (b.x as i32, b.y as i32, b.width as i32, b.height as i32);
    let requested = frame(bounds);
    let rect = RECT {
        left: requested.0,
        top: requested.1,
        right: requested.0 + requested.2,
        bottom: requested.1 + requested.3,
    };
    if unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONULL) }
        .0
        .is_null()
    {
        return Err(CuaError::InvalidAction(
            "target frame is outside all displays".into(),
        ));
    }
    let mut outer = RECT::default();
    unsafe { GetWindowRect(target.hwnd, &mut outer) }
        .map_err(|e| uia::error("read outer window bounds", e))?;
    let (x, y, width, height) = outer_frame_for_visible_request(
        requested,
        (
            outer.left,
            outer.top,
            outer.right.saturating_sub(outer.left),
            outer.bottom.saturating_sub(outer.top),
        ),
        frame(target.bounds),
    )
    .map_err(CuaError::InvalidAction)?;
    if pid_of(target.hwnd) != Some(target.pid) || window_bounds(target.hwnd) != Some(target.bounds)
    {
        return Err(CuaError::ElementChanged(
            "window geometry or owner changed".into(),
        ));
    }
    admission.send(|| {
        // SAFETY: checked dimensions, same owner and no activation or Z-order changes.
        unsafe {
            SetWindowPos(
                target.hwnd,
                None,
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOZORDER,
            )
        }
        .map_err(|e| uia::error("set window frame", e))
    })?;
    let after = target_window(target.id())
        .ok()
        .filter(|w| w.pid == target.pid);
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

fn is_menu_control(control_type: &str) -> bool {
    matches!(control_type, "Menu" | "MenuBar" | "MenuItem")
}

fn exact_menu_path_matches<'a>(
    node: &'a Node,
    path: &[String],
    lineage: &mut Vec<&'a str>,
    hits: &mut Vec<&'a Node>,
) {
    let depth = lineage.len();
    if is_menu_control(node.role.trim_start_matches("UIA_")) {
        if node.enabled == Some(false) {
            return;
        }
        if let Some(name) = node
            .title
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            if lineage.last() != Some(&name) {
                lineage.push(name);
            }
            if node.role == "UIA_MenuItem"
                && node.enabled == Some(true)
                && lineage.as_slice() == path
            {
                hits.push(node);
            }
        }
    }
    for child in &node.children {
        exact_menu_path_matches(child, path, lineage, hits);
    }
    lineage.truncate(depth);
}

pub(super) fn invoke_menu(
    target: &WinWindow,
    path: &[String],
    activate: bool,
    admission: &Admission,
) -> CuaResult<ActOutcome> {
    ensure_focus(target, activate, admission)?;
    let ui = Ui::new()?;
    let root = uia::root(&ui.automation, target.hwnd)?;
    let mut walk = uia::Walk::new(&ui.walker, 2048, 32, &admission.cancel);
    let tree = walk.node(&root, vec![], 0)?;
    if walk.truncated {
        return Err(CuaError::Unsupported("incomplete menu tree".into()));
    }
    let mut hits = Vec::new();
    exact_menu_path_matches(&tree, path, &mut vec![], &mut hits);
    let [item] = hits.as_slice() else {
        return Err(CuaError::InvalidAction(
            "menu path is missing or ambiguous".into(),
        ));
    };
    let expected = Expectation {
        role: item.role.clone(),
        subrole: item.subrole.clone(),
        identifier: item.identifier.clone(),
        title: item.title.clone(),
        bounds: item.bounds,
        path: item.path.clone(),
    };
    let element = ui.element(target.id(), &item.path, Some(&expected))?;
    let patterns = uia::Patterns::read(&element);
    let names = patterns.action_names();
    let op = ["invoke", "select"]
        .into_iter()
        .find(|op| names.iter().any(|name| name == op))
        .ok_or_else(|| CuaError::Unsupported("no native menu action".into()))?;
    ensure_focus(target, false, admission)?;
    admission.send(|| patterns.perform(op))?;
    Ok(outcome(
        "invoke_menu",
        target,
        ActStatus::CalledOnly,
        "menu action accepted; verify the effect".into(),
        target_window(target.id())
            .ok()
            .filter(|w| w.pid == target.pid),
    ))
}
