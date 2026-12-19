// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! Adapted from Cua Driver d7c182f4, platform-macos/src/ax/exact_target.rs.
//! Only the AX semantic route is enabled. Prove a unique public AX/CG
//! association instead of calling the private WindowServer bridge.

use super::*;
use background_input::{
    BackgroundAction, BackgroundInputDecision, BackgroundTargetFacts, ElementAncestry,
    ExactWindowTarget, TargetBoundVerification, WindowServerOwnership, decide_background_input,
    refusal_codes,
};
use core_foundation_sys::base::CFEqual;

/// Bounded `AXParent` ascent used when an element does not expose `AXWindow`.
const MAX_ANCESTRY_DEPTH: usize = 40;

fn same_element(a: &CfOwned, b: &CfOwned) -> bool {
    // SAFETY: Both retained Core Foundation objects live through the comparison.
    unsafe { CFEqual(a.as_ptr(), b.as_ptr()) != 0 }
}

fn nearest_window_ancestor(element: &CfOwned) -> Option<CfOwned> {
    let mut current = CfOwned::retain(element.as_ptr())?;
    for _ in 0..MAX_ANCESTRY_DEPTH {
        match ax_string(current.as_ptr(), "AXRole").as_deref() {
            Some("AXWindow") => return Some(current),
            Some("AXSheet" | "AXApplication") | None => break,
            _ => {}
        }
        current = ax_attr(current.as_ptr(), "AXParent")?;
    }
    None
}

fn element_ancestry(element: &CfOwned, requested: &AxWindow, pid: u32) -> ElementAncestry {
    let mut owner = 0;
    // SAFETY: The element was retained from the application's AX tree and
    // owner is writable for the duration of the call.
    if unsafe { cf::AXUIElementGetPid(element.as_ptr(), &mut owner) } != 0
        || u32::try_from(owner) != Ok(pid)
    {
        return ElementAncestry::Unproven;
    }
    let window = ax_attr(element.as_ptr(), "AXWindow").or_else(|| nearest_window_ancestor(element));
    match window {
        Some(window) if same_element(&window, &requested.element) => {
            ElementAncestry::ProvenDescendant
        }
        Some(_) => ElementAncestry::OutsideTargetWindow,
        None => ElementAncestry::Unproven,
    }
}

/// Recheck both directions. Even one AX match is ambiguous if two CG
/// windows of the same process could own it.
pub(super) fn authorize(
    target: &CgWindow,
    selected: &AxWindow,
    element: &CfOwned,
) -> CuaResult<TargetBoundVerification> {
    let requested = ExactWindowTarget {
        pid: i32::try_from(target.pid).map_err(|_| CuaError::WindowNotFound(target.id))?,
        window_id: u32::try_from(target.id).map_err(|_| CuaError::WindowNotFound(target.id))?,
    };
    let windows = ax_windows(&app_element(target.pid)?)?;
    let element = element_ancestry(element, selected, target.pid);
    let server = cg_windows(true)?;
    let live = server.iter().find(|w| w.id == target.id);
    let window_server = match live {
        None => WindowServerOwnership::NotFound,
        Some(w) if w.pid != target.pid => WindowServerOwnership::ForeignPid {
            owner_pid: i32::try_from(w.pid).map_err(|_| CuaError::WindowNotFound(target.id))?,
        },
        Some(_) => WindowServerOwnership::SamePid,
    };
    let ax_window_present = live
        .and_then(|w| choose_ax_window(&windows, w))
        .is_some_and(|ax| {
            same_element(&ax.element, &selected.element)
                && !server.iter().any(|other| {
                    other.pid == target.pid && other.id != target.id && window_matches(ax, other)
                })
        });
    require_interactive()?;
    let facts = BackgroundTargetFacts {
        window_server,
        ax_window_present,
        element,
        // Semantic AX never grants keyboard or pointer delivery.
        target_minimized: None,
        app_hidden: None,
        competing_keyboard_destinations: server
            .iter()
            .filter(|w| w.pid == target.pid && w.id != target.id)
            .count(),
        screen_locked: false,
        locked_on_screen_siblings: None,
        app_unresponsive: false,
    };
    match decide_background_input(requested, &facts, BackgroundAction::AxSemantic) {
        BackgroundInputDecision::Execute { verification } => Ok(verification),
        BackgroundInputDecision::Refuse(reason)
            if reason.code == refusal_codes::WINDOW_NOT_FOUND =>
        {
            Err(CuaError::WindowNotFound(target.id))
        }
        BackgroundInputDecision::Refuse(reason) => Err(CuaError::ElementChanged(format!(
            "{}: cannot confirm control ownership in window {}. Observe the window again",
            reason.code, target.id
        ))),
    }
}

pub(super) fn readback(
    binding: &TargetBoundVerification,
    target: &CgWindow,
    window: &AxWindow,
    element: &CfOwned,
) -> Option<String> {
    let value = ax_value_string(element.as_ptr())?;
    let observed = authorize(target, window, element).ok().map(|v| v.window_id);
    binding.accepts_evidence_from(observed).then_some(value)
}
