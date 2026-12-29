//! Present the OS guide only after an actual desktop request. SDK discovery,
//! authorization refusals and permission diagnostics must stay non-interactive.
use cua_driver_sdk::{DriverActivityEvent, DriverActivityKind, DriverActivityObserver};
use platform_macos::{permissions::status, session};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

#[derive(Default)]
pub(crate) struct DesktopGuidance {
    shown: OnceLock<()>,
}

impl DesktopGuidance {
    fn observe(
        &self,
        event: &DriverActivityEvent,
        granted: impl FnOnce() -> bool,
        show: impl FnOnce(),
    ) {
        if self.shown.get().is_some()
            || !matches!(
                event.kind,
                DriverActivityKind::AuthorizedAction | DriverActivityKind::ActionFailed
            )
        {
            return;
        }
        let desktop = event.adapter_ids.iter().any(|id| id == "desktop_input")
            || matches!(
                event.tool_name.as_str(),
                "get_desktop_state"
                    | "get_accessibility_tree"
                    | "get_window_state"
                    | "verify_state"
                    | "list_apps"
                    | "list_windows"
                    | "debug_window_info"
                    | "zoom"
                    | "start_recording"
            );
        if desktop && !granted() {
            self.shown.get_or_init(show);
        }
    }
}

impl DriverActivityObserver for DesktopGuidance {
    fn on_activity(&self, event: DriverActivityEvent) {
        self.observe(
            &event,
            || {
                !session::has_graphic_access()
                    || session::screen_locked()
                    || status::fresh_current_status()
                        .unwrap_or_else(status::current_status)
                        .all_granted()
            },
            || {
                if let Err(error) = launch_guide() {
                    eprintln!("Could not start Leveler Companion permission setup: {error}");
                }
            },
        );
    }
}

pub(crate) fn recording_rejected() {
    let recording = status::fresh_current_status()
        .map(|status| status.screen_recording)
        .unwrap_or_else(status::screen_recording_granted);
    if session::has_graphic_access()
        && !session::screen_locked()
        && !recording
        && let Err(error) = launch_guide()
    {
        eprintln!("Could not start Leveler Companion permission setup: {error}");
    }
}

fn launch_guide() -> std::io::Result<()> {
    // A separate main thread is needed for the modal AppKit guide. Keep the
    // caller's TCC attribution, and never inherit a protocol pipe.
    let mut child = Command::new(std::env::current_exe()?)
        .arg("__first-use-setup")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()?;
    std::thread::Builder::new()
        .name("companion-setup".into())
        .spawn(move || {
            if let Err(error) = child.wait() {
                eprintln!("Could not wait for Leveler Companion permission setup: {error}");
            }
        })?;
    Ok(())
}

pub(crate) fn first_use_setup() -> anyhow::Result<()> {
    // All connections to this installation share the same executable inode.
    // Hold the advisory lock only for the lifetime of the guide process.
    let executable = std::fs::File::open(std::env::current_exe()?)?;
    match executable.try_lock() {
        Ok(()) => crate::setup_permissions(),
        Err(std::fs::TryLockError::WouldBlock) => Ok(()),
        Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_missing_desktop_grants_trigger_a_guide_once() {
        let guide = DesktopGuidance::default();
        let mut event = DriverActivityEvent {
            kind: DriverActivityKind::AuthorizedAction,
            unix_ms: 0,
            tool_name: "check_permissions".into(),
            adapter_ids: vec![],
            risk_class: "r2".into(),
            public_session: None,
            refusal_code: None,
        };
        let mut count = 0;
        guide.observe(&event, || false, || count += 1);
        event.tool_name = "list_windows".into();
        guide.observe(&event, || true, || count += 1);
        event.kind = DriverActivityKind::AuthorizationRefused;
        guide.observe(&event, || false, || count += 1);
        assert_eq!(count, 0);
        event.kind = DriverActivityKind::ActionFailed;
        guide.observe(&event, || false, || count += 1);
        guide.observe(&event, || false, || count += 1);
        assert_eq!(count, 1);
    }
}
