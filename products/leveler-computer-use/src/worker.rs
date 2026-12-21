//! Private, inherited-stdio entrance for the native host. The SDK owns the
//! parent process handle and validates every response against its generation.

use anyhow::{Context, Result, ensure};
use cua_driver_sdk::worker::{
    ActionCompletion, ChannelRequest, ChannelResponse, PRIVATE_WORKER_PROTOCOL_VERSION,
    WorkerInitialization,
};
use cua_driver_sdk::{CuaDriver, CuaDriverSession, TrustedSessionOptions};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{self, BufRead, Read, Write};
use std::sync::Arc;

const MAX_REQUEST_BYTES: u64 = 1024 * 1024;
const BUNDLE_ID: &str = "com.codeleveler.companion";

pub(crate) fn run(generation: &str) -> Result<()> {
    let mut input = io::BufReader::new(io::stdin());
    let init = read_request(&mut input, generation)?.context("worker initialization was lost")?;
    ensure!(
        init.request_id == 0 && init.operation == "initialize",
        "expected worker initialization"
    );
    let options: WorkerInitialization =
        serde_json::from_value(init.arguments.context("missing worker configuration")?)?;
    ensure!(
        options.host_bundle_id == BUNDLE_ID,
        "unexpected worker host identity"
    );
    let overlay = platform_macos::session::has_graphic_access();
    let mut host = crate::proxy::host_options(overlay);
    host.host_bundle_id = Some(options.host_bundle_id);
    cua_driver_host::configure();
    platform_macos::capture::treat_as_host_owned();
    let driver = CuaDriver::try_create_configured_for_host(options.configured_driver, host)?;
    let generation = generation.to_owned();
    let run = move || serve(driver, input, &generation);
    if !overlay {
        return run();
    }
    crate::proxy::serve_with_appkit(run)
}

fn read_request(input: &mut impl BufRead, generation: &str) -> Result<Option<ChannelRequest>> {
    let mut line = String::new();
    let size = input.take(MAX_REQUEST_BYTES + 1).read_line(&mut line)?;
    if size == 0 {
        return Ok(None);
    }
    ensure!(
        size as u64 <= MAX_REQUEST_BYTES,
        "worker request exceeds its size limit"
    );
    ensure!(line.ends_with('\n'), "incomplete worker request");
    let request: ChannelRequest = serde_json::from_str(&line)?;
    ensure!(
        request.protocol_version == PRIVATE_WORKER_PROTOCOL_VERSION
            && request.generation == generation,
        "worker request identity mismatch"
    );
    Ok(Some(request))
}

fn reply(output: &mut impl Write, response: ChannelResponse) -> Result<()> {
    serde_json::to_writer(&mut *output, &response)?;
    output.write_all(b"\n")?;
    output.flush()?;
    Ok(())
}

fn serve(
    driver: Arc<CuaDriver>,
    mut input: impl BufRead + Send + 'static,
    generation: &str,
) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let (send, mut incoming) = tokio::sync::mpsc::channel(1);
    let reader_generation = generation.to_owned();
    std::thread::Builder::new()
        .name("computer-use-worker-input".into())
        .spawn(move || {
            loop {
                match read_request(&mut input, &reader_generation) {
                    Ok(Some(request)) => {
                        if send.blocking_send(Ok(request)).is_err() {
                            return;
                        }
                    }
                    Ok(None) => return,
                    Err(error) => {
                        let _ = send.blocking_send(Err(error));
                        return;
                    }
                }
            }
        })?;
    runtime.block_on(async {
        let mut output = io::stdout().lock();
        let mut sessions = HashMap::new();
        reply(
            &mut output,
            ChannelResponse::ok(
                0,
                generation,
                json!({"ready":true,"pid":std::process::id(),"host_bundle_id":BUNDLE_ID}),
            ),
        )?;
        crate::menu::identify_caller(&driver).await;
        loop {
            let Some(request) = (tokio::select! {
                biased;
                _ = crate::menu::stopped() => None,
                request = incoming.recv() => request,
            }) else {
                break;
            };
            let request = request?;
            let request_id = request.request_id;
            let shutting_down = request.operation == "shutdown";
            let mut completion = ActionCompletion::NotStarted;
            let mut stopped = false;
            let result = if shutting_down {
                sessions.clear();
                driver
                    .shutdown()
                    .await
                    .map(|()| Value::Null)
                    .map_err(Into::into)
            } else {
                tokio::select! {
                    biased;
                    _ = crate::menu::stopped() => {
                        stopped = true;
                        Err(anyhow::anyhow!("desktop session stopped by the user"))
                    }
                    result = dispatch(&driver, &mut sessions, request, &mut completion) => result,
                }
            };
            let response = match result {
                Ok(value) => ChannelResponse::ok(request_id, generation, value),
                Err(error) => ChannelResponse::error(
                    request_id,
                    generation,
                    "worker_operation_failed",
                    error.to_string(),
                    completion,
                ),
            };
            reply(&mut output, response)?;
            if shutting_down {
                return Ok(());
            }
            if stopped {
                break;
            }
        }
        sessions.clear();
        driver.shutdown().await?;
        Ok(())
    })
}

async fn dispatch(
    driver: &Arc<CuaDriver>,
    sessions: &mut HashMap<String, Arc<CuaDriverSession>>,
    request: ChannelRequest,
    completion: &mut ActionCompletion,
) -> Result<Value> {
    match request.operation.as_str() {
        "metadata" => Ok(serde_json::to_value(driver.metadata().await?)?),
        "list" => Ok(serde_json::from_str(&driver.list_tools_json().await?)?),
        "sessions_list" => Ok(serde_json::from_str(
            &driver.list_host_sessions_json().await?,
        )?),
        "bind_session" => {
            ensure!(sessions.len() < 256, "worker session limit reached");
            let options: TrustedSessionOptions =
                serde_json::from_value(request.arguments.context("missing session options")?)?;
            let id = uuid::Uuid::new_v4().to_string();
            sessions.insert(id.clone(), driver.create_trusted_session(options)?);
            Ok(json!({"session_handle": id}))
        }
        "close_session" => {
            if let Some(id) = request.session_handle
                && let Some(session) = sessions.remove(&id)
            {
                session.close();
            }
            Ok(Value::Null)
        }
        "call" => {
            let name = request.name.context("missing worker tool name")?;
            let args = request.arguments.context("missing worker tool arguments")?;
            ensure!(args.is_object(), "worker tool arguments must be an object");
            let target_pid = args
                .get("pid")
                .and_then(Value::as_u64)
                .and_then(|pid| u32::try_from(pid).ok());
            let session = request
                .session_handle
                .as_ref()
                .map(|id| sessions.get(id).context("unknown worker session"))
                .transpose()?;
            *completion = ActionCompletion::Unknown;
            let result = match session {
                Some(session) => session.call_tool(name, args.to_string()).await?,
                None => driver.call_tool_from_trusted_adapter(&name, args).await?,
            };
            if !result.is_error
                && let Some(pid) = target_pid
            {
                crate::menu::target(pid);
            }
            Ok(serde_json::from_str(&result.raw_json)?)
        }
        other => anyhow::bail!("unsupported private worker operation {other:?}"),
    }
}
