//! AppKit action menu for the process that owns the desktop cursor.

use objc2::declare::ClassBuilder;
use objc2::runtime::{AnyObject, Sel};
use objc2::{class, msg_send, sel};
use objc2_foundation::{MainThreadMarker, NSSize, NSString};
use std::sync::OnceLock;

pub struct Actions {
    pub follow: fn(),
    pub back: fn(),
    pub stop: fn(),
}

static ACTIONS: OnceLock<Actions> = OnceLock::new();

extern "C" fn follow(_: &AnyObject, _: Sel, _: *mut AnyObject) {
    if let Some(actions) = ACTIONS.get() {
        (actions.follow)();
    }
}

extern "C" fn back(_: &AnyObject, _: Sel, _: *mut AnyObject) {
    if let Some(actions) = ACTIONS.get() {
        (actions.back)();
    }
}

extern "C" fn stop(_: &AnyObject, _: Sel, _: *mut AnyObject) {
    if let Some(actions) = ACTIONS.get() {
        (actions.stop)();
    }
}

/// Install the status item. `icon` is an encoded raster image; when present it
/// is drawn as a template menu-bar icon and `title` becomes its accessibility
/// label. A missing or undecodable icon falls back to showing `title` as text.
pub fn install(title: &str, icon: Option<&[u8]>, actions: Actions) {
    if MainThreadMarker::new().is_none() || ACTIONS.set(actions).is_err() {
        return;
    }
    // AppKit owns the menu for the lifetime of the status item. Keep the
    // item and its non-retained target alive until the owning process exits.
    unsafe {
        let Some(mut target_class) =
            ClassBuilder::new("CuaDriverStatusMenuTarget", class!(NSObject))
        else {
            return;
        };
        target_class.add_method(sel!(followTarget:), follow as extern "C" fn(_, _, _));
        target_class.add_method(sel!(returnToCaller:), back as extern "C" fn(_, _, _));
        target_class.add_method(sel!(stopDesktopSession:), stop as extern "C" fn(_, _, _));
        let target_class = target_class.register();
        let target: *mut AnyObject = msg_send![target_class, new];
        let bar: *mut AnyObject = msg_send![class!(NSStatusBar), systemStatusBar];
        let item: *mut AnyObject = msg_send![bar, statusItemWithLength: -1.0f64];
        let _: *mut AnyObject = msg_send![item, retain];
        let button: *mut AnyObject = msg_send![item, button];
        let title = NSString::from_str(title);
        let image: *mut AnyObject = if let Some(icon) = icon {
            let data: *mut AnyObject = msg_send![
                class!(NSData),
                dataWithBytes: icon.as_ptr().cast::<std::ffi::c_void>(),
                length: icon.len()
            ];
            let image: *mut AnyObject = msg_send![class!(NSImage), alloc];
            msg_send![image, initWithData: data]
        } else {
            std::ptr::null_mut()
        };
        if image.is_null() {
            let _: () = msg_send![button, setTitle: &*title];
        } else {
            // Template images follow the menu bar appearance automatically.
            let _: () = msg_send![image, setTemplate: true];
            let native: NSSize = msg_send![image, size];
            let size = if native.width > 0.0 && native.height > 0.0 {
                let scale = 18.0 / native.width.max(native.height);
                NSSize::new(native.width * scale, native.height * scale)
            } else {
                NSSize::new(18.0, 18.0)
            };
            let _: () = msg_send![image, setSize: size];
            let _: () = msg_send![button, setImage: image];
            let _: () = msg_send![button, setImagePosition: 1u64];
            let _: () = msg_send![button, setAccessibilityLabel: &*title];
        }
        let menu: *mut AnyObject = msg_send![class!(NSMenu), new];
        let empty = NSString::from_str("");
        for (label, action) in [
            ("Follow Target App", sel!(followTarget:)),
            ("Return to Calling App", sel!(returnToCaller:)),
            ("Stop Computer Use", sel!(stopDesktopSession:)),
        ] {
            let text = NSString::from_str(label);
            let entry: *mut AnyObject =
                msg_send![menu, addItemWithTitle: &*text, action: action, keyEquivalent: &*empty];
            let _: () = msg_send![entry, setTarget: target];
        }
        let _: () = msg_send![item, setMenu: menu];
        let _: () = msg_send![menu, release];
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct AppIdentity {
    pid: i32,
    launched_at: f64,
}

pub fn application_identity(pid: u32) -> Option<AppIdentity> {
    if pid == 0 || pid == std::process::id() {
        return None;
    }
    let pid = i32::try_from(pid).ok()?;
    // NSRunningApplication supports reading its properties off the main thread.
    objc2::rc::autoreleasepool(|_| unsafe {
        let app: *mut AnyObject =
            msg_send![class!(NSRunningApplication), runningApplicationWithProcessIdentifier: pid];
        if app.is_null() {
            return None;
        }
        let date: *mut AnyObject = msg_send![app, launchDate];
        if date.is_null() {
            return None;
        }
        let launched_at: f64 = msg_send![date, timeIntervalSinceReferenceDate];
        Some(AppIdentity { pid, launched_at })
    })
}

pub fn focus_application(identity: AppIdentity) {
    if MainThreadMarker::new().is_none() {
        return;
    }
    // Resolve and validate the process before activating it. A recycled PID
    // must not cause a different app to be brought to the front.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSRunningApplication), runningApplicationWithProcessIdentifier: identity.pid];
        if app.is_null() {
            return;
        }
        let date: *mut AnyObject = msg_send![app, launchDate];
        if !date.is_null() {
            let launched_at: f64 = msg_send![date, timeIntervalSinceReferenceDate];
            if launched_at == identity.launched_at {
                let _: bool = msg_send![app, activateWithOptions: 0u64];
            }
        }
    }
}
