//! CoreGraphics input events.
//!
//! Adapted in part from Cua Driver d7c182f4 (MIT, Copyright (c) 2026 Cua AI,
//! Inc.): platform-macos/src/tools/{click,drag}.rs. Keyboard dispatch binds to
//! the admitted PID through vendor platform-macos/src/input/keyboard.rs.
//!
//! These are the fallback path, not the first one: semantic accessibility
//! actions run without stealing keyboard focus. Pointer and keyboard events
//! are used when a control does not expose an action, or when the model asks
//! for raw input.

use std::thread::sleep;
use std::time::Duration;

use super::{CgWindow, ensure_focus, guard_point};
use crate::backend::Admission;
use crate::error::{CuaError, CuaResult};
use crate::types::{Modifier, MouseButton, Point};

use super::cf::{
    CGEventCreateMouseEvent, CGEventCreateScrollWheelEvent2, CGEventPost,
    CGEventSetIntegerValueField, CGEventSetLocation, CGPointRaw, CfOwned,
};

const HID_EVENT_TAP: u32 = 0;

const EVENT_LEFT_DOWN: u32 = 1;
const EVENT_LEFT_UP: u32 = 2;
const EVENT_RIGHT_DOWN: u32 = 3;
const EVENT_RIGHT_UP: u32 = 4;
const EVENT_MOUSE_MOVED: u32 = 5;

const FIELD_CLICK_STATE: u32 = 1;

const FLAG_SHIFT: u64 = 1 << 17;
const FLAG_CONTROL: u64 = 1 << 18;
const FLAG_ALTERNATE: u64 = 1 << 19;
const FLAG_COMMAND: u64 = 1 << 20;

const SCROLL_UNIT_LINE: u32 = 1;

/// Refuse a global pointer event whose screen point lies on a security or
/// consent prompt window, matching the upstream HID primitive guard.
pub(super) fn refuse_prompt_point(point: Point) -> CuaResult<()> {
    platform_macos::security_prompt::refuse_point(
        cua_driver_core::security_prompt::PromptInput::Refuse,
        point.x,
        point.y,
    )
    .map_err(|protected| super::prompt_refusal_error(&protected.owner))
}

pub(crate) fn flags(modifiers: &[Modifier]) -> u64 {
    modifiers.iter().fold(0, |flags, modifier| {
        flags
            | match modifier {
                Modifier::Command => FLAG_COMMAND,
                Modifier::Control => FLAG_CONTROL,
                Modifier::Alt => FLAG_ALTERNATE,
                Modifier::Shift => FLAG_SHIFT,
            }
    })
}

fn modifier_names(modifiers: &[Modifier]) -> Vec<&'static str> {
    modifiers
        .iter()
        .map(|modifier| match modifier {
            Modifier::Command => "command",
            Modifier::Control => "control",
            Modifier::Alt => "option",
            Modifier::Shift => "shift",
        })
        .collect()
}

/// Resolve a key name on the current keyboard layout, as the upstream
/// `press_key` path does. `+`/`plus` is Shift and `=` on a US layout.
fn resolve_key(key: &str, modifiers: &[Modifier]) -> CuaResult<(u16, u64)> {
    let names = modifier_names(modifiers);
    let plus = key == "+" || key.eq_ignore_ascii_case("plus");
    let lookup = if plus { "=" } else { key };
    let code = platform_macos::input::keyboard::layout_key_code(lookup, &names)
        .map_err(|error| CuaError::InvalidAction(error.to_string()))?;
    let mut key_flags = flags(modifiers);
    if plus {
        key_flags |= FLAG_SHIFT;
    }
    Ok((code, key_flags))
}

pub(super) fn post_key(
    target: &CgWindow,
    key: &str,
    modifiers: &[Modifier],
    admission: &Admission,
) -> CuaResult<()> {
    let (code, key_flags) = resolve_key(key, modifiers)?;
    let pid = recipient(target)?;
    admission.send(|| {
        let sent =
            platform_macos::input::keyboard::press_key_code_while(pid, code, key_flags, || {
                still_focused(target, admission)
            })
            .map_err(|_| backend("could not prepare a targeted key event"))?;
        check_submission(sent, admission)
    })
}

fn recipient(target: &CgWindow) -> CuaResult<i32> {
    i32::try_from(target.pid)
        .ok()
        .filter(|pid| *pid > 0)
        .ok_or(CuaError::WindowNotFound(target.id))
}

fn still_focused(target: &CgWindow, admission: &Admission) -> bool {
    ensure_focus(target, false, admission).is_ok() && admission.check().is_ok()
}

fn check_submission(sent: bool, admission: &Admission) -> CuaResult<()> {
    if !sent {
        admission.check()?;
        return Err(CuaError::ElementChanged(
            "keyboard target lost focus before dispatch".into(),
        ));
    }
    Ok(())
}

// Allocate both events before posting either. A failed allocation or
// cancellation may not leave a button pressed.
fn post_pair(make: impl Fn(bool) -> CuaResult<CfOwned>) -> CuaResult<()> {
    let down = make(true)?;
    let up = make(false)?;
    unsafe {
        CGEventPost(HID_EVENT_TAP, down.as_ptr());
        CGEventPost(HID_EVENT_TAP, up.as_ptr());
    }
    Ok(())
}

pub(super) fn post_text(target: &CgWindow, text: &str, admission: &Admission) -> CuaResult<()> {
    let pid = recipient(target)?;
    for character in text.chars() {
        admission.check()?;
        ensure_focus(target, false, admission)?;
        let mut bytes = [0; 4];
        admission.send(|| {
            let count = platform_macos::input::keyboard::type_text_while(
                pid,
                character.encode_utf8(&mut bytes),
                2,
                || still_focused(target, admission),
            )
            .map_err(|_| backend("could not prepare a targeted character event"))?;
            check_submission(count == 1, admission)
        })?;
    }
    Ok(())
}

pub(super) fn post_click(
    target: &CgWindow,
    point: Point,
    button: MouseButton,
    count: u8,
    admission: &Admission,
) -> CuaResult<()> {
    let (down_type, up_type, button_number) = match button {
        MouseButton::Left => (EVENT_LEFT_DOWN, EVENT_LEFT_UP, 0),
        MouseButton::Right => (EVENT_RIGHT_DOWN, EVENT_RIGHT_UP, 1),
    };
    guard_point(target, point, admission)?;
    refuse_prompt_point(point)?;
    admission.send(|| move_pointer(point))?;
    for click in 1..=count.clamp(1, 3) {
        guard_point(target, point, admission)?;
        admission.send(|| {
            post_pair(|down| {
                mouse_event(
                    if down { down_type } else { up_type },
                    point,
                    button_number,
                    i64::from(click),
                )
            })
        })?;
    }
    Ok(())
}

fn mouse_event(event_type: u32, point: Point, button: u32, click_state: i64) -> CuaResult<CfOwned> {
    let event = unsafe {
        CGEventCreateMouseEvent(
            std::ptr::null(),
            event_type,
            CGPointRaw {
                x: point.x,
                y: point.y,
            },
            button,
        )
    };
    let event = unsafe { CfOwned::from_create(event) }
        .ok_or_else(|| backend("CGEventCreateMouseEvent returned null"))?;
    if click_state > 0 {
        unsafe { CGEventSetIntegerValueField(event.as_ptr(), FIELD_CLICK_STATE, click_state) };
    }
    Ok(event)
}

fn move_pointer(point: Point) -> CuaResult<()> {
    let event = mouse_event(EVENT_MOUSE_MOVED, point, 0, 0)?;
    unsafe { CGEventPost(HID_EVENT_TAP, event.as_ptr()) };
    Ok(())
}

fn scroll_deltas(dx: f64, dy: f64) -> (i32, i32) {
    // CGEvent wheel deltas are positive when revealing content above/left.
    // The tool contract is the opposite: positive dy scrolls down (reveals
    // below) and positive dx scrolls right (reveals right).
    let vertical = (-dy).round().clamp(i32::MIN as f64, i32::MAX as f64) as i32;
    let horizontal = (-dx).round().clamp(i32::MIN as f64, i32::MAX as f64) as i32;
    (vertical, horizontal)
}

pub(crate) fn post_scroll(point: Point, dx: f64, dy: f64) -> CuaResult<()> {
    refuse_prompt_point(point)?;
    move_pointer(point)?;
    let (vertical, horizontal) = scroll_deltas(dx, dy);
    let event = unsafe {
        CGEventCreateScrollWheelEvent2(
            std::ptr::null(),
            SCROLL_UNIT_LINE,
            2,
            vertical,
            horizontal,
            0,
        )
    };
    let event = unsafe { CfOwned::from_create(event) }
        .ok_or_else(|| backend("CGEventCreateScrollWheelEvent2 returned null"))?;
    unsafe {
        CGEventSetLocation(
            event.as_ptr(),
            CGPointRaw {
                x: point.x,
                y: point.y,
            },
        )
    };
    unsafe { CGEventPost(HID_EVENT_TAP, event.as_ptr()) };
    Ok(())
}

fn backend(detail: &str) -> CuaError {
    CuaError::Backend {
        backend: "macos",
        detail: detail.to_string(),
    }
}

fn live_pointer() -> CuaResult<CGPointRaw> {
    // SAFETY: CGEventCreate accepts the default source. The event is kept
    // alive until CGEventGetLocation has copied its value.
    let event = unsafe { CfOwned::from_create(super::cf::CGEventCreate(std::ptr::null())) }
        .ok_or_else(|| backend("could not read pointer position"))?;
    Ok(unsafe { super::cf::CGEventGetLocation(event.as_ptr()) })
}

pub(super) fn drag(
    target: &CgWindow,
    start: Point,
    end: Point,
    admission: &Admission,
) -> CuaResult<()> {
    guard_point(target, start, admission)?;
    guard_point(target, end, admission)?;
    refuse_prompt_point(start)?;
    refuse_prompt_point(end)?;
    // Combined-session button state prevents claiming a user's existing drag.
    if unsafe { super::cf::CGEventSourceButtonState(0, 0) } {
        return Err(CuaError::InvalidAction(
            "left button is already held".into(),
        ));
    }
    let down = mouse_event(EVENT_LEFT_DOWN, start, 0, 1)?;
    let up = mouse_event(EVENT_LEFT_UP, start, 0, 1)?;
    let before = live_pointer()?;
    let previous = std::cell::Cell::new(Point {
        x: before.x,
        y: before.y,
    });
    admission.send(|| move_pointer(start))?;
    crate::backend::drag(
        admission,
        start,
        end,
        || {
            unsafe { CGEventPost(HID_EVENT_TAP, down.as_ptr()) };
            Ok(())
        },
        |current, next| {
            // CGEventPost queues asynchronously. A read can still report
            // our previous location. Never wait through a third position,
            // which indicates the user took over the pointer.
            let deadline = std::time::Instant::now() + Duration::from_millis(30);
            loop {
                admission.check()?;
                let live = live_pointer()?;
                let at = |p: Point| (live.x - p.x).abs() <= 1. && (live.y - p.y).abs() <= 1.;
                if at(current) {
                    break;
                }
                if !at(previous.get()) || std::time::Instant::now() >= deadline {
                    return Err(CuaError::ElementChanged(
                        "pointer moved or position unconfirmed; drag stopped".into(),
                    ));
                }
                sleep(Duration::from_millis(1));
            }
            guard_point(target, next, admission)?;
            previous.set(current);
            Ok(())
        },
        |next| {
            const EVENT_LEFT_DRAGGED: u32 = 6;
            let event = mouse_event(EVENT_LEFT_DRAGGED, next, 0, 1)?;
            unsafe { CGEventPost(HID_EVENT_TAP, event.as_ptr()) };
            Ok(())
        },
        |last| {
            // On takeover release at the current pointer instead of warping back.
            let delivered = CGPointRaw {
                x: last.x,
                y: last.y,
            };
            // The final posted move can still be queued in the window server.
            let position = if last == end {
                delivered
            } else {
                live_pointer().unwrap_or(delivered)
            };
            unsafe {
                CGEventSetLocation(up.as_ptr(), position);
                CGEventPost(HID_EVENT_TAP, up.as_ptr());
            }
            Ok(())
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positive_scroll_deltas_reveal_right_and_below() {
        // Positive dx scrolls right (reveals content to the right) and positive
        // dy scrolls down (reveals content below), matching the tool schema.
        assert_eq!(scroll_deltas(3.0, 2.0), (-2, -3));
        assert_eq!(scroll_deltas(-1.6, 0.4), (0, 2));
    }

    #[test]
    fn key_names_follow_the_upstream_vocabulary_and_current_layout() {
        assert!(resolve_key("pgdn", &[]).is_ok());
        assert!(resolve_key("command", &[]).is_ok());
        assert!(resolve_key("leftarrow", &[]).is_ok());
        let (code, flags) = resolve_key("+", &[]).unwrap();
        assert_eq!(code, 24);
        assert_ne!(flags & FLAG_SHIFT, 0);
        let (code, flags) = resolve_key("a", &[Modifier::Command]).unwrap();
        assert_eq!((code, flags), (0, FLAG_COMMAND));
    }
}
