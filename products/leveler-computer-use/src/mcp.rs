// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.
// Direct SDK transport adapted from cua-driver/src/{main,proxy}.rs at
// d7c182f4d8b3c8adba82927a1d61797c23802313. Local stdio only.
use crate::{VERSION, sdk_adapter::SdkAdapter};

use cua_driver_core::protocol::{Request, Response, ResponseBody};
use cua_driver_core::server::{StdioExecutionPath, tool_observation_timer};
use cua_driver_sdk::{CuaDriver, DriverHostOptions};
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) fn host_options(cursor_enabled: bool) -> DriverHostOptions {
    DriverHostOptions {
        cursor: cursor_overlay::CursorConfig {
            enabled: cursor_enabled,
            // Use the driver's distance-based curve instead of stretching short hops.
            #[cfg(target_os = "macos")]
            motion: cursor_overlay::MotionConfig {
                timing: cursor_overlay::MotionTiming::Native,
                ..Default::default()
            },
            ..Default::default()
        },
        host_owns_permission_ux: true,
        host_bundle_id: std::env::var(cua_driver_core::HOST_BUNDLE_ID_ENV).ok(),
        claude_code_compatibility: false,
        prepare_desktop_environment: true,
        register_host_tools: Some(cua_driver_host::register),
        authorization_host: None,
        #[cfg(target_os = "macos")]
        activity_observer: Some(Arc::new(crate::guidance::DesktopGuidance::default())),
        #[cfg(not(target_os = "macos"))]
        activity_observer: None,
    }
}

pub fn identify(value: &mut Value) {
    for path in [
        "/result/serverInfo",
        "/result/_meta/io.modelcontextprotocol~1serverInfo",
    ] {
        if let Some(info) = value.pointer_mut(path) {
            *info = json!({"name":"leveler-computer-use","version":VERSION});
        }
    }
}

/// Tools that deliver physical pointer/keyboard input or change which window
/// owns it. Only these coordinate through the cross-process desktop input
/// lock; page operations, configuration writes, recording and reads never
/// wait on it.
const DESKTOP_INPUT_TOOLS: &[&str] = &[
    "click",
    "double_click",
    "right_click",
    "drag",
    "scroll",
    "move_cursor",
    "mouse_button_down",
    "mouse_button_up",
    "mouse_drag",
    "parallel_mouse_drag",
    "replay_trajectory",
    "type_text",
    "type_text_chars",
    "press_key",
    "hotkey",
    "set_value",
    "bring_to_front",
    "set_window_frame",
];

/// Whether one tool call needs the shared desktop input lock. Batched and
/// scripted input tools always hold it because their nested steps deliver
/// input; `stop_recording` stays available so a blocked host cannot prevent a
/// recording from finalizing.
pub(crate) fn needs_input_lock(tool: &str, tools_list: &Value) -> bool {
    if tool == "stop_recording" {
        return false;
    }
    if tool == "run_steps" || tool == "run_script" {
        return true;
    }
    if !DESKTOP_INPUT_TOOLS.contains(&tool) {
        return false;
    }
    let read_only = tools_list["tools"].as_array().is_some_and(|tools| {
        tools.iter().any(|candidate| {
            candidate["name"] == tool && candidate["annotations"]["readOnlyHint"] == true
        })
    });
    !read_only
}

pub async fn input_guard() -> anyhow::Result<std::fs::File> {
    use std::sync::atomic::{AtomicBool, Ordering};
    struct Cancel(Arc<AtomicBool>);
    impl Drop for Cancel {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }
    let stop = Cancel(Arc::new(AtomicBool::new(false)));
    let cancel = stop.0.clone();
    Ok(
        tokio::task::spawn_blocking(move || leveler_cua::ComputerUse::acquire_input(cancel))
            .await??,
    )
}

/// The canonical registry behind one stdio connection. Every request gets
/// this connection's session identity and observations. Dropping it ends
/// the sessions the connection created.
pub(crate) struct DirectTransport {
    pub sdk: Arc<crate::sdk_adapter::SdkAdapter>,
    session: String,
}

impl DirectTransport {
    pub async fn open(driver: Arc<cua_driver_sdk::CuaDriver>) -> anyhow::Result<Self> {
        // Direct stdio is an action endpoint just like `serve`; enforce the same
        // admin lock, bounded-manifest approval/expiry, and legacy-approval
        // consistency before the first request can be read.
        cua_driver_core::authorization::validate_startup_authorization()?;
        cua_driver_core::policy::validate_configured_policy()?;
        Ok(Self {
            sdk: crate::sdk_adapter::SdkAdapter::load(driver).await?,
            session: format!("mcp-{}", uuid::Uuid::new_v4()),
        })
    }

    /// The connection's transport session id.
    pub fn transport(&self) -> &str {
        &self.session
    }

    pub async fn call(&self, mut request: Request, text_only: bool) -> Response {
        let sdk = &self.sdk;
        if text_only {
            cua_driver_core::text_only::prepare_tool_call(&mut request, &sdk.tools_list());
        }
        if let Some(arguments) = request
            .params
            .as_mut()
            .and_then(|params| params.get_mut("arguments"))
        {
            stamp_direct_session_identity(arguments, &self.session);
        }
        let needs_lock = request
            .tool_call()
            .is_ok_and(|call| needs_input_lock(&call.name, &sdk.tools_list()));
        let _input = if needs_lock {
            match input_guard().await {
                Ok(lock) => Some(lock),
                Err(error) => {
                    return Response::error(
                        request.id.unwrap_or(Value::Null),
                        -32000,
                        error.to_string(),
                    );
                }
            }
        } else {
            None
        };
        let session_context = request.tool_call().ok().and_then(|call| {
            sdk.begin_tool_call(
                &call.name,
                &call.args,
                cua_driver_core::session::SessionTransport::McpStdio,
                cua_driver_core::session::SessionClientKind::Mcp,
            )
        });
        let timer = tool_observation_timer(
            &request,
            |name| sdk.is_known_tool(name),
            StdioExecutionPath::DirectDaemon,
        );
        let target = request.tool_call().ok().and_then(|call| {
            if call.name != "get_window_state" {
                return None;
            }
            call.args["pid"]
                .as_u64()
                .and_then(|pid| pid.try_into().ok())
        });
        let id = request.id.clone().unwrap_or(Value::Null);
        let mut response = cua_driver_core::server::handle_request_with_transport_session(
            request,
            id,
            sdk.as_ref(),
            &self.session,
        )
        .await;
        if let Some(pid) = target
            && let ResponseBody::Result { result } = &response.body
            && result["isError"] != true
        {
            crate::menu::target(pid);
        }
        if text_only {
            cua_driver_core::text_only::strip_images(&mut response);
        }
        if let Some(timer) = timer {
            let outcome = timer.finish(&response);
            if let Some(context) = session_context {
                context.complete(&outcome);
            }
        }
        response
    }
}

impl Drop for DirectTransport {
    fn drop(&mut self) {
        self.sdk.end_transport_sessions(&self.session);
    }
}

/// Mark tool arguments as a call on one direct stdio connection. The call
/// acts for its own `session` label, else for the connection.
pub(crate) fn stamp_direct_session_identity(
    arguments: &mut serde_json::Value,
    transport_session: &str,
) {
    let Some(arguments) = arguments.as_object_mut() else {
        return;
    };
    let effective = arguments
        .get("session")
        .and_then(serde_json::Value::as_str)
        .filter(|session| !session.is_empty())
        .unwrap_or(transport_session)
        .to_owned();
    arguments.insert("_session_id".into(), serde_json::Value::String(effective));
    arguments.insert(
        "_transport_session_id".into(),
        serde_json::Value::String(transport_session.to_owned()),
    );
}
pub fn run(
    call: Option<crate::cli::Call>,
    grant: crate::live::Grant,
    legacy: bool,
    text_only: bool,
    no_overlay: bool,
) -> anyhow::Result<()> {
    // Modes this direct stdio host does not implement must fail closed
    // instead of silently ignoring the caller's requested protocol.
    match std::env::var("CUA_DRIVER_MCP_ENVELOPES") {
        Ok(value) if value == "0" => {}
        Ok(value) if value == "1" => {
            anyhow::bail!("CUA_DRIVER_MCP_ENVELOPES=1 is not supported by this build")
        }
        Ok(_) => anyhow::bail!("CUA_DRIVER_MCP_ENVELOPES must be 0 or 1"),
        Err(std::env::VarError::NotPresent) => {}
        Err(error) => return Err(error.into()),
    }
    if cua_driver_core::embedded_mode() {
        anyhow::bail!("embedded mode is not supported by this build");
    }
    cua_driver_host::configure();
    cua_driver_core::authorization::validate_startup_authorization()?;
    cua_driver_core::policy::validate_configured_policy()?;
    #[cfg(target_os = "macos")]
    let overlay = call.is_none() && !no_overlay && platform_macos::session::has_graphic_access();
    #[cfg(not(target_os = "macos"))]
    let overlay = {
        let _ = no_overlay;
        false
    };
    let driver = CuaDriver::try_create_service_for_host(host_options(overlay))?;
    let run = move || run_transport(driver, call, grant, legacy, text_only);
    // AppKit and live ScreenCaptureKit both need the OS main thread to pump events.
    #[cfg(target_os = "macos")]
    if overlay {
        return serve_with_appkit(run);
    }
    #[cfg(target_os = "macos")]
    if !legacy {
        spawn_transport(run)?;
        dispatch2::dispatch_main();
    }
    run()
}

#[cfg(target_os = "macos")]
pub(crate) fn serve_with_appkit(
    run: impl FnOnce() -> anyhow::Result<()> + Send + 'static,
) -> anyhow::Result<()> {
    // A first-request recording must see the overlay window IDs before it builds its filter.
    let (ready, wait) = std::sync::mpsc::channel();
    spawn_transport(move || {
        wait.recv()?;
        run()
    })?;
    platform_macos::cursor::overlay::run_on_main_thread_with(move || {
        crate::menu::setup();
        let _ = ready.send(());
    });
    anyhow::bail!("the macOS cursor event loop exited");
}

#[cfg(target_os = "macos")]
fn spawn_transport(
    run: impl FnOnce() -> anyhow::Result<()> + Send + 'static,
) -> anyhow::Result<()> {
    // On panic the process exits without reusing the driver.
    std::thread::Builder::new()
        .name("leveler-computer-use".into())
        // The packed camera and nested driver futures are polled on this thread.
        // Debug builds can exhaust the default Rust worker stack during capture.
        .stack_size(8 * 1024 * 1024)
        .spawn(
            move || match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
                Ok(Ok(())) => std::process::exit(0),
                Ok(Err(error)) => {
                    eprintln!("{error}");
                    std::process::exit(1);
                }
                Err(_) => std::process::exit(101),
            },
        )?;
    Ok(())
}

fn run_transport(
    driver: Arc<CuaDriver>,
    call: Option<crate::cli::Call>,
    grant: crate::live::Grant,
    legacy: bool,
    text_only: bool,
) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let Some(call) = call else {
            #[cfg(target_os = "macos")]
            crate::menu::identify_caller(&driver).await;
            return crate::live::open(driver, grant, legacy, text_only)?.await;
        };
        let host = DirectTransport {
            sdk: SdkAdapter::load(driver.clone()).await?,
            session: format!("mcp-{}", uuid::Uuid::new_v4()),
        };
        let result = {
            let response = host
                .call(
                    Request {
                        jsonrpc: "2.0".into(),
                        id: Some(json!(1)),
                        method: "tools/call".into(),
                        params: Some(json!({"name":call.name,"arguments":call.arguments})),
                    },
                    false,
                )
                .await;
            let value = serde_json::to_value(response)?;
            if let Some(result) = value.get("result") {
                call.print(result);
            } else {
                eprintln!("{value}");
            }
            if value.get("error").is_some() || value["result"]["isError"] == true {
                Err(anyhow::anyhow!("tool call failed"))
            } else {
                Ok(())
            }
        };
        drop(host);
        driver.shutdown().await?;
        result
    })
}

pub fn inventory() -> Value {
    CuaDriver::inspect_host_tools(host_options(false))
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn desktop_hosts_register_first_use_guidance_even_with_the_overlay_hidden() {
    for overlay in [true, false] {
        assert!(host_options(overlay).activity_observer.is_some());
    }
}

#[cfg(target_os = "macos")]
#[test]
fn nearby_controls_do_not_force_a_long_glide() {
    use cursor_overlay::trajectory::{MoveRequest, Pt, plan_move};
    let motion = host_options(true).cursor.motion;
    let arrival = |distance| {
        plan_move(
            &motion,
            &MoveRequest::new(Pt::new(100., 100.), Pt::new(100. + distance, 100.)),
        )
        .arrival_t
    };
    let near = arrival(48.);
    let far = arrival(650.);
    eprintln!("near={near:.3}s far={far:.3}s");
    assert!(near > 0.08 && near < 0.40 && far > near);
}
