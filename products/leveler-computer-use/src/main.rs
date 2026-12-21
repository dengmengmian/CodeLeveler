// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.
// Local stdio entry and option parsing adapted from cua-driver/src/{main,cli}.rs
// at d7c182f4d8b3c8adba82927a1d61797c23802313, with Leveler product changes:
// direct runtime only, local MCP discovery, managed update tool, no daemon.

//! Direct local use. Each stdin connection owns its references and recording.
//! No listener, provider, agent policy or product home is involved.
mod cli;
#[cfg(target_os = "macos")]
mod guidance;
mod menu;
#[cfg(target_os = "macos")]
mod ownership;
#[path = "mcp.rs"]
mod proxy;
#[cfg(target_os = "macos")]
mod worker;
#[allow(dead_code, unexpected_cfgs, clippy::all)]
#[rustfmt::skip]
#[path = "../../../vendor/cua-driver/rust/live/mod.rs"]
mod live;
#[allow(dead_code, clippy::all)]
#[rustfmt::skip]
#[path = "../../../vendor/cua-driver/rust/sdk_adapter.rs"]
mod sdk_adapter;

#[cfg(test)]
fn test_runtime_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

use anyhow::Result;
use serde_json::json;

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Matches the upstream CLI's EX_USAGE exit status for argument errors.
const USAGE_EXIT: i32 = 64;
/// Upstream `call` uses exit 2 for an unparseable positional JSON argument.
const JSON_USAGE_EXIT: i32 = 2;

fn usage_exit(message: impl AsRef<str>) -> ! {
    eprintln!("Error: {}", message.as_ref());
    std::process::exit(USAGE_EXIT);
}

const MCP_USAGE: &str =
    "mcp [--packed | --legacy-mcp | --text-only | --pid PID] [--foreground] [--no-overlay]";

fn print_mcp_help() {
    println!(
        "Run the stdio MCP server.\n\nUsage: leveler-computer-use {MCP_USAGE}\n\nOptions:\n  --packed             Server the packed apps/computer/browser/recording surface (default).\n  --legacy-mcp         Serve the full legacy tool surface.\n  --text-only          Never send image content to this client (legacy surface).\n  --pid PID            Serve only computer, locked to this process.\n  --foreground         Allow computer to change focus and move the real pointer.\n  --live               Explicitly select the packed live surface.\n  --direct             Own the runtime in this process (always true here).\n  --no-overlay         Hide the macOS agent cursor."
    );
}

fn print_call_help() {
    println!(
        "Invoke a local tool through the embedded Driver SDK.\n\nUsage: leveler-computer-use call [--text | --raw] TOOL [JSON] [--screenshot-out-file PATH]\n\nJSON arguments may be passed positionally or through stdin when omitted.\n  --text                    Prefer the result's text content.\n  --raw                     Print the full MCP result.\n  --screenshot-out-file P   Write a capture PNG to P (window/desktop captures)."
    );
}

fn parse_mcp_options(
    args: &[&str],
) -> std::result::Result<(bool, bool, Option<u32>, bool, bool), String> {
    let mut foreground = false;
    let mut live = false;
    let mut packed = false;
    let mut legacy = false;
    let mut text_only = false;
    let mut no_overlay = false;
    let mut pid: Option<u32> = None;
    let mut words = args.iter().copied();
    while let Some(arg) = words.next() {
        match arg {
            "--direct" => (),
            "--no-overlay" => no_overlay = true,
            "--foreground" => foreground = true,
            "--live" => live = true,
            "--packed" => packed = true,
            "--legacy-mcp" => legacy = true,
            "--text-only" => text_only = true,
            "--grant" => {
                let value = words.next().unwrap_or("");
                return Err(format!(
                    "--grant {value:?} is not supported by this build; use an isolated browser profile"
                ));
            }
            "--pid" => {
                if pid.is_some() {
                    return Err("--pid given twice".into());
                }
                let value = words
                    .next()
                    .ok_or_else(|| "--pid needs a process id from 1 to 2147483647".to_owned())?;
                let parsed: i32 = value
                    .parse()
                    .map_err(|_| "--pid needs a process id from 1 to 2147483647".to_owned())?;
                if parsed < 1 {
                    return Err("--pid needs a process id from 1 to 2147483647".into());
                }
                pid = Some(parsed as u32);
            }
            other => {
                return Err(format!(
                    "invalid MCP option: {other}. Run `leveler-computer-use mcp --help` for the options it takes."
                ));
            }
        }
    }
    if pid.is_some() {
        if legacy {
            return Err("--legacy-mcp is not a live option".into());
        }
        if text_only {
            return Err("--text-only is unavailable: live mode returns window images".into());
        }
        if packed {
            return Err("--packed is not a live option".into());
        }
        if no_overlay {
            return Err("--no-overlay is not a live option".into());
        }
        return Ok((false, false, pid, foreground, false));
    }
    if live || foreground {
        if legacy {
            return Err("--legacy-mcp is not a live option".into());
        }
        if text_only {
            return Err("--text-only is unavailable: live mode returns window images".into());
        }
    }
    if packed && (legacy || text_only) {
        return Err("--packed cannot be combined with --legacy-mcp or --text-only".into());
    }
    // `--text-only` selects the legacy tool surface, as upstream does.
    let legacy_surface = legacy || text_only;
    Ok((legacy_surface, text_only, None, foreground, no_overlay))
}

/// Upstream `call` reads JSON from stdin when the positional JSON argument is
/// omitted and stdin is piped. Only attach it when it parses as JSON, so an
/// empty pipe keeps the previous empty-object behavior.
fn call_argv(args: &[&str]) -> Vec<String> {
    use std::io::IsTerminal;
    let mut positional = 0usize;
    let mut skip_value = false;
    for arg in args {
        if skip_value {
            skip_value = false;
            continue;
        }
        if *arg == "--screenshot-out-file" {
            skip_value = true;
        } else if !arg.starts_with('-') {
            positional += 1;
        }
    }
    let mut owned: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    if positional == 1 && !std::io::stdin().is_terminal() {
        use std::io::Read;
        let mut input = String::new();
        if std::io::stdin().read_to_string(&mut input).is_ok() {
            let trimmed = input.trim();
            if !trimmed.is_empty() && serde_json::from_str::<serde_json::Value>(trimmed).is_ok() {
                owned.push(trimmed.to_owned());
            }
        }
    }
    owned
}

fn run_call(args: &[&str]) -> Result<()> {
    let owned = call_argv(args);
    let refs = owned.iter().map(String::as_str).collect::<Vec<_>>();
    match cli::Call::parse(&refs) {
        Ok(call) => proxy::run(Some(call), Default::default(), true, false, true),
        Err(error) => {
            if let Some(json_error) = error.downcast_ref::<serde_json::Error>() {
                eprintln!(
                    "error: positional JSON arg to 'leveler-computer-use call' did not parse: {json_error}"
                );
                std::process::exit(JSON_USAGE_EXIT);
            }
            usage_exit(error.to_string());
        }
    }
}

fn install_broken_pipe_hook(argv: &[&str]) {
    if matches!(argv.first().copied(), Some("mcp")) {
        return;
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = info
            .payload()
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| info.payload().downcast_ref::<&str>().copied());
        if message.is_some_and(|message| {
            (message.starts_with("failed printing to stdout: ")
                || message.starts_with("failed printing to stderr: "))
                && (message.contains("Broken pipe") || message.contains("os error 109"))
        }) {
            // A conventional pipeline stage dies from SIGPIPE (128 + 13).
            std::process::exit(141);
        }
        previous(info);
    }));
}

fn mcp_config() -> Result<serde_json::Value> {
    #[cfg(not(target_os = "macos"))]
    let path = std::env::current_exe()?;
    #[cfg(target_os = "macos")]
    let path = ownership::desktop_path()?;
    let command = path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("non-UTF-8 executable path"))?;
    let server = json!({"command":command,"args":["mcp"]});
    #[cfg(target_os = "macos")]
    let server = {
        let mut server = server;
        let env = crate::menu::terminal_environment();
        if !env.is_empty() {
            server["env"] = json!(env);
        }
        server
    };
    Ok(json!({"mcpServers":{"leveler-computer-use":server}}))
}

#[cfg(target_os = "macos")]
fn launch_agent(client: &str, args: &[&str]) -> Result<()> {
    use std::os::unix::process::CommandExt;

    let config = mcp_config()?;
    let mut child = std::process::Command::new(client);
    match client {
        "codex" => {
            let executable = &config["mcpServers"]["leveler-computer-use"]["command"];
            let env = config["mcpServers"]["leveler-computer-use"]["env"]
                .as_object()
                .map(|entries| {
                    entries
                        .iter()
                        .map(|(key, value)| format!("{key}={value}"))
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .unwrap_or_default();
            child
                .arg("-c")
                .arg(format!(
                    "mcp_servers.leveler-computer-use={{command={executable},args=[\"mcp\"],env={{{env}}}}}"
                ))
                .args(args);
        }
        "claude" => {
            child.args(args).arg("--mcp-config").arg(config.to_string());
        }
        _ => usage_exit("usage: leveler-computer-use launch (codex | claude) [-- ARGS]"),
    }
    Err(child.exec()).map_err(|error| anyhow::anyhow!("could not start {client}: {error}"))
}

#[cfg(target_os = "macos")]
fn setup_permissions() -> Result<()> {
    use platform_macos::permissions::gate::{GateOpts, run_if_needed};
    run_if_needed(GateOpts::default())?;
    println!("Leveler Companion desktop permissions granted.");
    Ok(())
}

fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let argv = args.iter().map(String::as_str).collect::<Vec<_>>();
    #[cfg(target_os = "macos")]
    if argv.len() == 1
        && let Some(code) = platform_macos::permissions::gate::run_permission_probe_if_requested()
    {
        std::process::exit(code);
    }
    #[cfg(target_os = "macos")]
    let argv = {
        if !matches!(
            argv.first(),
            Some(
                &("launch"
                    | "--version"
                    | "-V"
                    | "mcp-config"
                    | "list-tools"
                    | "describe"
                    | "--help"
                    | "-h")
            )
        ) {
            ownership::enter()?;
        }
        argv.strip_prefix(&["--companion-reexec"])
            .unwrap_or(&argv)
            .to_vec()
    };
    #[cfg(target_os = "macos")]
    if let [request, response] = argv.as_slice()
        && std::path::Path::new(request).is_absolute()
        && std::path::Path::new(request).ends_with("request.json")
        && std::path::Path::new(request).with_file_name("response.json")
            == std::path::Path::new(response)
        && std::env::current_exe()?
            .ends_with("Leveler Companion.app/Contents/MacOS/leveler-desktop-host")
    {
        // Keep the signed application alive as the responsibility owner for
        // the existing LaunchServices notification and Mail request protocol.
        let status =
            std::process::Command::new(std::env::current_exe()?.with_file_name("leveler-helper"))
                .args([request, response])
                .status()?;
        std::process::exit(status.code().unwrap_or(1));
    }
    #[cfg(target_os = "macos")]
    if argv.is_empty()
        && std::env::current_exe()?
            .ends_with("Leveler Companion.app/Contents/MacOS/leveler-desktop-host")
    {
        return setup_permissions();
    }
    install_broken_pipe_hook(&argv);
    match argv.as_slice() {
        #[cfg(target_os = "macos")]
        #[cfg(target_os = "macos")]
        ["__record"] => leveler_cua::recording::serve_recording(guidance::recording_rejected)?,
        ["__private-worker", "--generation", generation] => worker::run(generation)?,
        ["--version" | "-V"] => println!("leveler-computer-use {VERSION}"),
        [
            "mcp" | "call" | "list-tools" | "describe" | "mcp-config",
            "--help" | "-h",
        ] => match argv[0] {
            "mcp" => print_mcp_help(),
            "call" => print_call_help(),
            "list-tools" => println!(
                "List every registered MCP tool with a one-line description.\n\nUsage: leveler-computer-use list-tools [--json]"
            ),
            "describe" => println!(
                "Print a tool's full description and JSON input schema.\n\nUsage: leveler-computer-use describe <tool-name>"
            ),
            _ => println!("leveler-computer-use {VERSION}\n  {MCP_USAGE}"),
        },
        ["--help" | "-h"] | [] => {
            println!(
                "Leveler Computer Use {VERSION}\n  availability\n  list-tools [--json]\n  describe TOOL\n  call [--text | --raw] TOOL [JSON] [--screenshot-out-file PATH]\n  mcp-config\n  {MCP_USAGE}"
            );
            #[cfg(target_os = "macos")]
            println!("  setup\n  launch (codex | claude) [-- ARGS]");
            println!(
                "Use a trusted local stdio client. Keep it connected for snapshots and recording."
            );
        }
        ["availability"] => println!(
            "{}",
            json!(leveler_cua::ComputerUse::for_current_user().availability()?)
        ),
        ["list-tools"] => cli::run_list_tools(&proxy::inventory()),
        ["list-tools", "--json"] => println!("{}", proxy::inventory()),
        ["describe", name] => cli::run_describe(&proxy::inventory(), name),
        ["mcp-config"] => {
            println!("{}", serde_json::to_string_pretty(&mcp_config()?)?);
        }
        #[cfg(target_os = "macos")]
        ["setup"] => setup_permissions()?,
        #[cfg(target_os = "macos")]
        ["__first-use-setup"] => guidance::first_use_setup()?,
        #[cfg(target_os = "macos")]
        ["launch", client, args @ ..] => {
            launch_agent(client, args.strip_prefix(&["--"]).unwrap_or(args))?;
        }
        ["call", args @ ..] => run_call(args)?,
        ["mcp", args @ ..] => {
            if args == ["--help"] || args == ["-h"] {
                print_mcp_help();
                return Ok(());
            }
            let (legacy, text_only, pid, foreground, no_overlay) = match parse_mcp_options(args) {
                Ok(options) => options,
                Err(message) => usage_exit(message),
            };
            proxy::run(
                None,
                live::Grant { pid, foreground },
                legacy,
                text_only,
                no_overlay,
            )?;
        }
        [name, ..] if !name.starts_with('-') => run_call(&argv)?,
        _ => usage_exit("invalid arguments, see --help"),
    }
    Ok(())
}
