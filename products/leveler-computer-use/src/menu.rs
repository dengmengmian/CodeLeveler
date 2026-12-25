//! Optional controls for the locally presented Computer Use connection.

#[cfg(target_os = "macos")]
mod native {
    use cua_driver_sdk::CuaDriver;
    use platform_macos::cursor::status_menu::{
        Actions, AppIdentity, application_identity, focus_application, install,
    };
    use serde_json::Value;
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::sync::Notify;

    static STOP: Notify = Notify::const_new();
    static TARGET: Mutex<Option<AppIdentity>> = Mutex::new(None);
    static CALLER: Mutex<Option<AppIdentity>> = Mutex::new(None);
    static FOLLOWING: AtomicBool = AtomicBool::new(false);

    pub(crate) fn terminal_environment() -> BTreeMap<&'static str, String> {
        let mut env: BTreeMap<_, _> = ["CMUX_WORKSPACE_ID", "CMUX_SURFACE_ID"]
            .into_iter()
            .filter_map(|key| {
                let value = std::env::var(key).ok()?;
                uuid::Uuid::parse_str(&value).ok()?;
                Some((key, value))
            })
            .collect();
        if env.len() != 2 {
            return BTreeMap::new();
        }
        if let Ok(socket) = std::env::var("CMUX_SOCKET_PATH")
            && std::path::Path::new(&socket).is_absolute()
        {
            env.insert("CMUX_SOCKET_PATH", socket);
        }
        env
    }

    pub(crate) async fn identify_caller(driver: &CuaDriver) {
        if let Ok(result) = driver
            .call_tool("check_permissions".into(), r#"{"prompt":false}"#.into())
            .await
            && let Some(raw) = result.structured_json
            && let Ok(value) = serde_json::from_str::<Value>(&raw)
            && let Some(pid) = value
                .pointer("/source/responsible_pid")
                .and_then(Value::as_u64)
            && let Ok(pid) = u32::try_from(pid)
        {
            *CALLER
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = if pid == std::process::id() {
                crate::ownership::caller_pid().and_then(application_identity)
            } else {
                application_identity(pid)
            };
        }
    }

    pub(crate) fn target(pid: u32) {
        let next = if pid == std::process::id() {
            crate::ownership::caller_pid().and_then(application_identity)
        } else {
            application_identity(pid)
        };
        let previous = std::mem::replace(
            &mut *TARGET
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            next,
        );
        if previous != next && FOLLOWING.load(Ordering::Acquire) {
            dispatch2::DispatchQueue::main().exec_async(|| {
                if FOLLOWING.load(Ordering::Acquire) {
                    focus(&TARGET);
                }
            });
        }
    }

    fn focus(selection: &Mutex<Option<AppIdentity>>) {
        let identity = *selection
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(identity) = identity {
            focus_application(identity);
        }
    }

    fn return_to_caller() {
        FOLLOWING.store(false, Ordering::Release);
        let env = terminal_environment();
        if let (Some(workspace), Some(surface)) = (
            env.get("CMUX_WORKSPACE_ID").cloned(),
            env.get("CMUX_SURFACE_ID").cloned(),
        ) && std::thread::Builder::new()
            .name("computer-use-return-to-terminal".into())
            .spawn(move || {
                const CMUX_APP: &str = "/Applications/cmux.app";
                let result = std::process::Command::new(
                    "/Applications/cmux.app/Contents/Resources/bin/cmux",
                )
                .args([
                    "focus-panel",
                    "--workspace",
                    &workspace,
                    "--panel",
                    &surface,
                ])
                .envs(env)
                .output();
                // Selecting a panel only changes cmux's internal focus.
                if result.is_ok_and(|output| output.status.success())
                    && std::process::Command::new("/usr/bin/open")
                        .args(["-a", CMUX_APP])
                        .output()
                        .is_ok_and(|output| output.status.success())
                {
                    return;
                }
                eprintln!("Could not return to the originating cmux terminal");
                dispatch2::DispatchQueue::main().exec_async(|| focus(&CALLER));
            })
            .is_ok()
        {
            return;
        }
        focus(&CALLER);
    }

    pub(crate) async fn stopped() {
        STOP.notified().await;
    }

    pub(crate) fn setup() {
        install(
            "Leveler Companion",
            Some(include_bytes!(
                "../../../assets/brand/codeleveler-tui-mark.png"
            )),
            Actions {
                follow: || {
                    FOLLOWING.store(true, Ordering::Release);
                    focus(&TARGET);
                },
                back: return_to_caller,
                stop: || {
                    FOLLOWING.store(false, Ordering::Release);
                    STOP.notify_one();
                },
            },
        );
    }
}

#[cfg(target_os = "macos")]
pub(crate) use native::*;

#[cfg(not(target_os = "macos"))]
pub(crate) fn target(_: u32) {}

#[cfg(not(target_os = "macos"))]
pub(crate) async fn stopped() {
    std::future::pending().await
}
