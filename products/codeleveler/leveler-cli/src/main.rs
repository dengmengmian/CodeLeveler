//! The `leveler` CLI entry point.
//!
//! This crate only parses arguments, dispatches to `leveler-app`, and renders
//! output. No agent loop, provider request, tool, or verification logic lives
//! here .
#![forbid(unsafe_code)]

// Route human-readable output through the same fallible sink as JSONL.
// Keep this before all command modules so a closed reader cannot unwind them.
macro_rules! println {
    ($($arg:tt)*) => { $crate::output::outln!($($arg)*) };
}
macro_rules! print {
    ($($arg:tt)*) => { $crate::output::write_args(format_args!($($arg)*)) };
}

mod approver;
mod background_cmd;
mod bot_cmd;
mod browser_cmd;
mod catalog_cmd;
mod clean_cmd;
mod cli;
mod common;
mod completions_cmd;
mod crash;
mod desktop_bridge;
mod desktop_browser;
mod desktop_budget;
mod desktop_options;
mod desktop_provider;
mod desktop_search;
mod desktop_storage;
mod desktop_storage_export;
mod desktop_thinking;
mod diagnostic_log;
mod eval_cmd;
mod eval_commitment;
mod eval_signals;
mod headless_control;
mod info_cmds;
mod init_cmd;
mod login_cmd;
mod mcp_lsp_cmds;
mod memory_cmd;
mod mindspace_cmd;
mod native_cmd;
mod output;
mod permissions_cmds;
mod render;
mod run_cmds;
mod runtime_cmd;
mod schedule_cmd;
mod sessions_cmd;
mod skills_cmds;
mod trace_cmd;
mod trust_cmds;
#[cfg(any(unix, windows))]
mod tui_router;
mod upgrade_cmd;

use std::path::PathBuf;

use clap::Parser;

use leveler_project::Layout;

use cli::{
    CatalogCommand, Cli, Command, ConfigCommand, ModelSubcommand, ModelsCommand, SkillsCommand,
    ThemeCommand,
};
use eval_cmd::cmd_eval;
use info_cmds::{
    cmd_config_migrate, cmd_config_show, cmd_doctor, cmd_model_probe, cmd_models_list,
    cmd_models_refresh, cmd_models_show, cmd_theme_preview,
};
use mcp_lsp_cmds::{cmd_lsp, cmd_mcp};
use permissions_cmds::cmd_permissions;
use run_cmds::{cmd_resume, cmd_run, cmd_run_parallel, cmd_run_resume, cmd_serve, cmd_tui};
use sessions_cmd::cmd_sessions;

/// Deep asynchronous turns (engine -> turn -> agent -> tools) need more stack
/// than the 2 MiB default worker thread, especially in debug builds. The same
/// 8 MiB the Windows main thread reserves is used here for every runtime
/// worker; a stack overflow is a process abort, not a recoverable error.
const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;

fn main() -> std::process::ExitCode {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(WORKER_STACK_BYTES)
        .build()
        .expect("the tokio runtime must start");
    let status = runtime.block_on(async_main());
    output::failure().map_or(status, std::process::ExitCode::from)
}

async fn async_main() -> std::process::ExitCode {
    let args = match Cli::try_parse() {
        Ok(args) => args,
        Err(error) if !error.use_stderr() => {
            return match error.print() {
                Ok(()) => std::process::ExitCode::SUCCESS,
                Err(e) if output::is_broken_pipe(&e) => output::BROKEN_PIPE_EXIT.into(),
                Err(_) => std::process::ExitCode::FAILURE,
            };
        }
        Err(error) => error.exit(),
    };
    let mut values: Vec<(std::ffi::OsString, std::ffi::OsString)> = std::env::vars_os().collect();
    if let Some(home) = args.home.as_ref() {
        values.retain(|(key, _)| key != "LEVELER_HOME");
        values.push((
            std::ffi::OsString::from("LEVELER_HOME"),
            home.as_os_str().to_owned(),
        ));
    }
    let _ = leveler_core::install_environment(leveler_core::EnvSnapshot::new(
        values,
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        std::env::temp_dir(),
    ));
    // Record panics before anything else can install a hook — the TUI's
    // terminal-restore hook chains to this one.
    crash::install(env!("CARGO_PKG_VERSION"));
    if args.version {
        output::line(format_args!("{}", build_provenance()));
        return std::process::ExitCode::SUCCESS;
    }
    // Every interactive session takes over the terminal. Route logs to a
    // file so they cannot overwrite the alternate screen.
    let is_tui = matches!(
        args.command,
        None | Some(Command::Tui { .. } | Command::Resume { id: Some(_) })
    );
    let detached = detached_serve(&args.command);
    if !detached {
        let file = is_tui
            .then(|| leveler_core::LevelerHome::resolve(leveler_core::environment()).main_log());
        init_tracing(args.verbose, file);
    }

    match run(args).await {
        Ok(code) => code,
        Err(e) => {
            crash::report_fatal(&output::error_prefix(), &render_error_chain(&e));
            // A command line the user must fix is not a failed run. clap already
            // answers 2 for its own rejections; the post-parse checks agree so a
            // script sees one meaning per class of mistake. Decided by type, not
            // by reading the message.
            if output::is_usage(&e) {
                return std::process::ExitCode::from(output::USAGE_EXIT);
            }
            std::process::ExitCode::FAILURE
        }
    }
}

/// Render an error and the parts of its chain that add something.
///
/// Most of the error types here embed their source in their own `Display`, so
/// `{e:#}` — which appends every source again — printed one provider payload
/// three times over. A level whose text is already inside what came before adds
/// nothing; a level that says something new is worth a line.
fn render_error_chain(error: &anyhow::Error) -> String {
    // A typed provider failure becomes product copy plus a labeled detail:
    // the raw payload must not be the headline, and the same structured truth
    // the TUI renders is what the CLI renders.
    if let Some(model) = error
        .chain()
        .find_map(|source| source.downcast_ref::<leveler_model::ModelError>())
    {
        let failure = leveler_app::event_bridge::ui_failure_from_model(model);
        if failure.detail.trim().is_empty() {
            return failure.summary;
        }
        return format!("{}\n  技术详情: {}", failure.summary, failure.detail);
    }
    let mut out = error.to_string();
    for source in error.chain().skip(1) {
        let text = source.to_string();
        if text.is_empty() || out.contains(&text) {
            continue;
        }
        out.push_str(": ");
        out.push_str(&text);
    }
    out
}

fn detached_serve(command: &Option<Command>) -> bool {
    matches!(
        command,
        Some(Command::Serve {
            ready_json: Some(_),
            ..
        })
    )
}

fn init_tracing(verbose: u8, file: Option<PathBuf>) {
    let level = match verbose {
        0 => "warn",
        1 => "info",
        _ => "debug",
    };
    let filter = std::env::var("RUST_LOG")
        .unwrap_or_else(|_| format!("leveler={level},leveler_runtime_lifecycle=info"));
    if let Some(path) = file {
        // Keep terminal output and detached startup diagnostics independent of
        // this rotating tracing stream.
        if let Ok(file) = diagnostic_log::DiagnosticLog::open(path) {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_ansi(false)
                .with_writer(std::sync::Mutex::new(file))
                .try_init();
        }
        return;
    }
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}

fn resolve_layout(repo: Option<PathBuf>, config_dir: Option<PathBuf>) -> anyhow::Result<Layout> {
    let repo_root = match repo {
        Some(p) => p,
        None => std::env::current_dir()?,
    };
    Ok(Layout::resolve(repo_root, config_dir))
}

/// Tell the user when this repository ships `.leveler/hooks.yaml` or
/// `.leveler/permissions.yaml` that is being ignored for lack of trust.
///
/// Goes to stderr so it never contaminates machine-readable stdout, and runs
/// before dispatch so it precedes any alternate-screen UI.
fn warn_untrusted_project_config(layout: &leveler_project::Layout) {
    let home = leveler_core::LevelerHome::resolve(leveler_core::environment())
        .root()
        .to_path_buf();
    let Some(repo) = layout.primary_workspace() else {
        return;
    };
    let ignored = crate::trust_cmds::untrusted_notices(&home, repo);
    if ignored.is_empty() {
        return;
    }
    for entry in &ignored {
        eprintln!(
            "{} 忽略了仓库内 {}（未信任）",
            crate::output::Line::warn("!"),
            entry.path.display()
        );
    }
    eprintln!("  它可以执行命令、授予免批准权限或提高默认权限模式。确认内容后运行：leveler trust");
}

/// A trust store the gate cannot use is a configuration failure, not a
/// one-time hint. `AGENTS.md` still loads by default; definitions that need
/// approval cannot.
fn warn_definition_trust_store(layout: &leveler_project::Layout) {
    let Some(repo) = layout.primary_workspace() else {
        return;
    };
    if let Some(warning) = crate::trust_cmds::definition_trust_store_warning(repo) {
        eprintln!("{warning}");
    }
}

async fn run(args: Cli) -> anyhow::Result<std::process::ExitCode> {
    // Never resolve desktop tools from the workspace or PATH.
    if let Some(Command::ComputerUse { args }) = &args.command {
        let binary = std::env::current_exe()?.with_file_name(format!(
            "leveler-computer-use{}",
            std::env::consts::EXE_SUFFIX
        ));
        #[cfg(target_os = "macos")]
        let binary = leveler_app::companion_executable()
            .map_err(anyhow::Error::msg)?
            .unwrap_or(binary);
        anyhow::ensure!(
            binary.symlink_metadata().is_ok_and(|m| m.is_file()),
            "Leveler Computer Use is missing from this installation. Reinstall the full package{}",
            if cfg!(target_os = "macos") {
                " or install Leveler Companion.app in Applications"
            } else {
                ""
            }
        );
        let mut component = std::process::Command::new(binary);
        component.args(args);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            return Err(component.exec().into());
        }
        #[cfg(not(unix))]
        {
            let status = component.status()?;
            return Ok(std::process::ExitCode::from(
                status
                    .code()
                    .and_then(|code| u8::try_from(code).ok())
                    .unwrap_or(1),
            ));
        }
    }
    if matches!(&args.command, Some(Command::DesktopBridge)) {
        return desktop_bridge::run(args.config_dir).await;
    }
    let config_overridden = args.config_dir.is_some();
    let schedule_config_dir = args.config_dir.clone();
    let bot_config_dir = args.config_dir.clone();
    let no_workspace = matches!(
        &args.command,
        Some(Command::Serve {
            no_workspace: true,
            ..
        }) | Some(Command::Tui {
            no_workspace: true,
            ..
        })
    );
    let knowledge_tui = matches!(
        &args.command,
        Some(Command::Mindspace(cli::MindspaceCommand::Tui))
    );
    let layout = if no_workspace || knowledge_tui {
        if no_workspace && args.repo.is_some() {
            anyhow::bail!("--repo cannot be combined with --no-workspace");
        }
        Layout::no_workspace(
            leveler_core::LevelerHome::resolve(leveler_core::environment()),
            args.config_dir,
        )
    } else {
        resolve_layout(args.repo, args.config_dir)?
    };
    if detached_serve(&args.command) {
        init_tracing(
            args.verbose,
            Some(layout.state_dir.join("daemon-trace.log")),
        );
    }

    // The ordinary first launch should become a working product, not a TUI
    // that can only report "no model configured". Reuse `leveler login` as the
    // single owner of provider discovery, model selection, secret input and
    // config generation. Other commands remain scriptable and never prompt.
    if matches!(&args.command, None | Some(Command::Tui { .. }))
        && let Some(code) = login_cmd::ensure_first_run_config_for_tui().await?
    {
        return Ok(code);
    }
    warn_untrusted_project_config(&layout);
    // Definition discovery walks the tree; only a command that can start an
    // agent turn needs the notice. `doctor` and `skills` report the same state
    // through their own surfaces.
    if matches!(
        &args.command,
        None | Some(Command::Tui { .. })
            | Some(Command::Run { .. })
            | Some(Command::Serve { .. })
            | Some(Command::Server { .. })
    ) {
        warn_definition_trust_store(&layout);
    }

    // No subcommand (or explicit `tui`) opens the interactive terminal UI.
    let command = match args.command {
        Some(cmd) => cmd,
        None => {
            return cmd_tui(
                layout,
                None,
                None,
                None,
                false,
                false,
                None,
                None,
                config_overridden,
            )
            .await;
        }
    };

    match command {
        Command::ComputerUse { .. } => unreachable!("component dispatched before project layout"),
        Command::DesktopBridge => unreachable!("desktop bridge dispatched before project layout"),
        Command::ExecutionHost { state_dir } => {
            let mut config = leveler_app::execution_host_config(&layout)?;
            config.state_dir = state_dir;
            leveler_execution::execution_host::serve(config)
                .await
                .map_err(anyhow::Error::msg)?;
            Ok(std::process::ExitCode::SUCCESS)
        }
        Command::Tui {
            model,
            mode,
            permission_contract,
            auto_approve,
            in_process,
            socket,
            session,
            no_workspace: _,
        } => {
            cmd_tui(
                layout,
                model,
                mode,
                permission_contract,
                auto_approve,
                in_process,
                socket,
                session,
                config_overridden,
            )
            .await
        }
        Command::Serve {
            no_workspace: _,
            model,
            mode,
            auto_approve,
            deny_network,
            socket,
            tcp,
            ready_json,
        } => {
            cmd_serve(
                layout,
                model,
                mode,
                auto_approve,
                deny_network,
                socket,
                tcp,
                ready_json,
            )
            .await
        }
        Command::Server {
            listen,
            token_file,
            model,
            mode,
            allow_full_access,
            auto_approve,
            deny_network,
            shutdown_grace_secs,
            ready_file,
        } => {
            let options = leveler_server::ServerOptions {
                listen,
                token_file,
                model,
                mode: mode.map(|mode| match mode {
                    cli::RunMode::RequestApproval => {
                        leveler_client_protocol::PermissionProfile::RequestApproval
                    }
                    cli::RunMode::Assisted => leveler_client_protocol::PermissionProfile::Assisted,
                    cli::RunMode::FullAccess => {
                        leveler_client_protocol::PermissionProfile::FullAccess
                    }
                }),
                allow_full_access,
                auto_approve,
                deny_network,
                shutdown_grace_secs,
                ready_file,
            };
            leveler_server::run(layout, options).await
        }
        Command::Browser(command) => browser_cmd::run(layout, command).await,
        Command::Doctor { json } => cmd_doctor(layout, json),
        Command::Runtime { command } => runtime_cmd::run(&layout, command).await,
        Command::Native(command) => Ok(native_cmd::cmd_native(command).await),
        Command::Schedule(command) => {
            schedule_cmd::cmd_schedule(layout, schedule_config_dir, command)
                .await
                .map(|()| std::process::ExitCode::SUCCESS)
        }
        Command::Bot(command) => bot_cmd::cmd_bot(layout, bot_config_dir, command).await,
        Command::Permissions(pc) => cmd_permissions(layout, pc).await,
        Command::Trust { command } => crate::trust_cmds::cmd_trust(layout, command),
        Command::Config(ConfigCommand::Show) => cmd_config_show(layout),
        Command::Config(ConfigCommand::Migrate { apply, restore }) => {
            cmd_config_migrate(layout, apply, restore)
        }
        Command::Theme(ThemeCommand::Preview { id }) => cmd_theme_preview(id),
        Command::Skills(command) => match command {
            SkillsCommand::List { json } => skills_cmds::list(layout, json).await,
            SkillsCommand::Show { name, json } => skills_cmds::show(layout, &name, json).await,
        },
        Command::Models(ModelsCommand::List) => cmd_models_list(layout),
        Command::Models(ModelsCommand::Show { model }) => cmd_models_show(layout, &model).await,
        Command::Models(ModelsCommand::Refresh { model }) => {
            cmd_models_refresh(layout, model.as_deref()).await
        }
        Command::Catalog { command } => match command {
            CatalogCommand::Validate { json } => catalog_cmd::cmd_catalog_validate(layout, json),
            CatalogCommand::Check {
                offline,
                json,
                surveillance,
            } => catalog_cmd::cmd_catalog_check(layout, offline, json, surveillance).await,
            CatalogCommand::Refresh { offline, json } => {
                catalog_cmd::cmd_catalog_refresh(layout, offline, json).await
            }
            CatalogCommand::Qualify {
                offline,
                json,
                provider,
            } => catalog_cmd::cmd_catalog_qualify(layout, offline, json, provider).await,
        },
        Command::Model(m) => match m.command {
            ModelSubcommand::Probe { model } => cmd_model_probe(layout, &model).await,
        },
        Command::Sessions(sc) => cmd_sessions(layout, sc).await,
        Command::Memory(command) => memory_cmd::cmd_memory(layout, command).await,
        Command::Mindspace(command) => mindspace_cmd::cmd_mindspace(layout, command).await,
        Command::Background(bc) => background_cmd::cmd_background(layout, bc).await,
        Command::Clean {
            safe,
            cache,
            ephemeral,
            stale_state,
            needs_confirmation,
            json,
            manifest,
        } => clean_cmd::cmd_clean(
            layout,
            clean_cmd::CleanArgs {
                safe,
                cache,
                ephemeral,
                stale_state,
                needs_confirmation,
                json,
                manifest,
            },
        ),
        Command::Trace {
            session,
            seq,
            before,
            after,
            json,
        } => crate::trace_cmd::cmd_trace(layout, session, seq, before, after, json).await,
        Command::Run {
            task,
            task_file,
            approval_channel,
            control_channel,
            resume,
            model,
            mode,
            permission_contract,
            auto_approve,
            confirm_recovery,
            output,
            commit,
            branch,
            push,
            pr,
            pr_base,
            deny_network,
            max_model_steps,
            collaboration,
            parallel,
            allow_plaintext_secrets,
        } => {
            if let Some(channel) = approval_channel.as_deref()
                && !matches!(channel, "prompt" | "jsonl")
            {
                return Err(crate::output::usage(format!(
                    "--approval-channel `{channel}` is not supported (expected `prompt` or `jsonl`)"
                )));
            }
            if let Some(channel) = control_channel.as_deref()
                && channel != "jsonl"
            {
                return Err(crate::output::usage(format!(
                    "--control-channel `{channel}` is not supported (expected `jsonl`)"
                )));
            }
            let approval_channel = approval_channel.as_deref();
            let control_channel = control_channel.as_deref();
            if control_channel == Some("jsonl")
                && !auto_approve
                && approval_channel != Some("jsonl")
            {
                return Err(crate::output::usage(
                    "--control-channel jsonl shares stdin with approvals; also pass --approval-channel jsonl or --auto-approve",
                ));
            }
            let task = match (task, task_file) {
                (Some(_), Some(_)) => {
                    return Err(crate::output::usage(
                        "provide either a positional task or --task-file, not both",
                    ));
                }
                (None, Some(path)) => {
                    let text = std::fs::read_to_string(&path).map_err(|e| {
                        anyhow::anyhow!("cannot read --task-file {}: {e}", path.display())
                    })?;
                    if text.trim().is_empty() {
                        return Err(output::usage(format!(
                            "--task-file {} is empty",
                            path.display()
                        )));
                    }
                    Some(text)
                }
                (task, None) => task,
            };
            // `--resume <id>` continues an interrupted non-interactive run
            // (headless event stream); it does not take a fresh task.
            if let Some(id) = resume {
                if model.is_some() {
                    return Err(output::usage(
                        "--model cannot be combined with --resume; the resumed session keeps its persisted model",
                    ));
                }
                // A task alongside `--resume` is the user's continuation /
                // goal-revision instruction; it must reach the durable turn and
                // the goal amendments, never be silently dropped.
                return cmd_run_resume(
                    layout,
                    id,
                    task,
                    mode,
                    permission_contract,
                    auto_approve,
                    confirm_recovery,
                    output,
                    deny_network,
                    max_model_steps,
                    allow_plaintext_secrets,
                    approval_channel,
                    control_channel,
                )
                .await;
            }
            let task = task.ok_or_else(|| {
                output::usage("a task is required (or pass --resume <id> to continue a run)")
            })?;
            let collab: leveler_coding_workflow::CollaborationMode = collaboration
                .parse()
                .map_err(|e| output::usage(format!("{e}")))?;
            // pr implies push implies commit.
            let ship = leveler_app::ShipOptions {
                branch,
                commit: commit || push || pr,
                push: push || pr,
                open_pr: pr,
                pr_base,
            };
            if parallel > 1 {
                if control_channel.is_some() {
                    return Err(crate::output::usage(
                        "--control-channel is not supported with --parallel",
                    ));
                }
                cmd_run_parallel(
                    layout,
                    task,
                    model,
                    mode,
                    parallel,
                    collab,
                    auto_approve,
                    deny_network,
                    max_model_steps,
                    output,
                    ship,
                    allow_plaintext_secrets,
                    approval_channel,
                )
                .await
            } else {
                cmd_run(
                    layout,
                    task,
                    model,
                    mode,
                    permission_contract,
                    auto_approve,
                    output,
                    ship,
                    deny_network,
                    collab,
                    max_model_steps,
                    allow_plaintext_secrets,
                    approval_channel,
                    control_channel,
                )
                .await
            }
        }
        Command::Eval(ec) => cmd_eval(layout, ec).await,
        Command::Lsp { file, diagnostics } => cmd_lsp(layout, file, diagnostics).await,
        Command::Mcp(mc) => cmd_mcp(mc),
        Command::Resume { id } => cmd_resume(layout, id, config_overridden).await,
        Command::Init => init_cmd::cmd_init(),
        Command::Completions { shell } => completions_cmd::cmd_completions(shell),
        Command::Login { provider } => login_cmd::cmd_login(provider).await,
        Command::Logout { provider } => login_cmd::cmd_logout(provider),
        Command::Update {
            check,
            force,
            version,
        } => upgrade_cmd::cmd_update(check, force, version).await,
    }
}

/// One line identifying exactly which source this binary was built from.
///
/// `UNTRUSTED` is not decoration: a binary built from a dirty tree is not the
/// commit it names, and Batch #1 lost an investigation cycle to exactly that
/// confusion.
fn build_provenance() -> String {
    // One identity, stamped in leveler-core so the daemon can report the same
    // thing it compares against.
    let id = leveler_core::BuildIdentity::current();
    format_provenance(&id.version, &id.revision, id.dirty)
}

/// The version comes first so an older updater can validate this binary before
/// installing it; the provenance suffix keeps official builds traceable.
fn format_provenance(version: &str, commit: &str, dirty: bool) -> String {
    let short = commit.get(..12).unwrap_or(commit);
    if dirty {
        format!("{version} ({short}-dirty) UNTRUSTED: built from a modified working tree")
    } else {
        format!("{version} ({short})")
    }
}

#[cfg(test)]
mod provenance_tests {
    use clap::Parser;

    use super::format_provenance;
    use crate::cli::{Cli, Command};

    /// Top-level version flags are data from clap; `main` owns rendering so the
    /// SemVer can be the first token for older updater binaries.
    #[test]
    fn top_level_version_flags_are_parsed_without_clap_rendering() {
        for argv in [
            vec!["leveler", "--version"],
            vec!["leveler", "-V"],
            vec!["leveler", "--repo", "/tmp/x", "--version"],
        ] {
            let cli = Cli::try_parse_from(&argv).expect("top-level version flag must parse");
            assert!(cli.version, "{argv:?} must be a version query");
        }
    }

    /// The regression this replaced: `--version` after a subcommand belongs to
    /// that subcommand. `update --version <TAG>` is the documented way to
    /// install a specific release.
    #[test]
    fn update_owns_its_own_version_flag() {
        let cli =
            Cli::try_parse_from(["leveler", "update", "--check", "--version", "v1.1.0-beta.1"])
                .expect("update --version names a release tag, it is not a version query");
        match cli.command {
            Some(Command::Update {
                check,
                force,
                version,
            }) => {
                assert!(check);
                assert!(!force);
                assert_eq!(version.as_deref(), Some("v1.1.0-beta.1"));
            }
            other => panic!("expected update, got {other:?}"),
        }
    }

    /// `upgrade` stays accepted for users whose muscle memory predates the
    /// rename; it routes to the same command.
    #[test]
    fn upgrade_is_an_alias_for_update() {
        let cli = Cli::try_parse_from(["leveler", "upgrade"]).expect("upgrade must still parse");
        assert!(matches!(cli.command, Some(Command::Update { .. })));
    }

    /// A clean build names its commit and claims nothing more.
    #[test]
    fn a_clean_build_reports_its_commit() {
        let line = format_provenance("0.1.4", "c3bf11ba01c3d5e5ef66244dcc3a6ae787036268", false);
        assert!(line.contains("0.1.4"), "{line}");
        assert!(line.contains("c3bf11ba01c3"), "{line}");
        assert!(!line.contains("UNTRUSTED"), "{line}");
        // The version must remain the first token for updater compatibility.
        assert!(!line.contains("leveler"), "{line}");
    }

    /// The accident this exists for: HEAD said one commit, the binary carried
    /// another session's uncommitted work, and nothing in the binary said so.
    #[test]
    fn a_dirty_build_marks_itself_untrusted() {
        let line = format_provenance("0.1.4", "c3bf11ba01c3d5e5ef66244dcc3a6ae787036268", true);
        assert!(line.contains("UNTRUSTED"), "{line}");
        assert!(line.contains("dirty"), "{line}");
        assert!(
            line.contains("c3bf11ba01c3"),
            "the commit is still named so the drift is diagnosable: {line}"
        );
    }

    /// A short or absent commit must not panic the version path.
    #[test]
    fn an_unknown_commit_is_reported_not_fatal() {
        let line = format_provenance("0.1.4", "unknown", true);
        assert!(line.contains("unknown"), "{line}");
        assert!(line.contains("UNTRUSTED"), "{line}");
    }
}

#[cfg(test)]
mod error_chain_tests {
    use super::render_error_chain;

    /// Two levels whose parent quotes its source verbatim — the shape that
    /// printed one provider payload three times.
    #[derive(Debug)]
    struct Quoting(String);

    impl std::fmt::Display for Quoting {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "agent error: model error: {}", self.0)
        }
    }

    impl std::error::Error for Quoting {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            None
        }
    }

    #[derive(Debug)]
    struct Terse;

    impl std::fmt::Display for Terse {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("disk is full")
        }
    }

    impl std::error::Error for Terse {}

    #[test]
    fn output_limit_is_not_a_rejected_request() {
        let model = leveler_model::ModelError::new(
            leveler_model::ModelErrorKind::Truncated,
            "continuation attempts: 2",
        );
        let err = leveler_app::AppError::Agent(leveler_agent::AgentError::Model(model));
        let rendered = render_error_chain(&err.into());
        assert!(rendered.starts_with("模型输出未完成"), "{rendered}");
        assert!(rendered.contains("已达到模型输出上限"), "{rendered}");
        assert!(rendered.contains("continuation attempts: 2"), "{rendered}");
    }

    #[test]
    fn a_source_already_quoted_by_its_parent_is_not_repeated() {
        let payload = "Incorrect API key provided.";
        let err = anyhow::Error::new(Quoting(payload.into()))
            .context(format!("agent error: model error: {payload}"));
        let rendered = render_error_chain(&err);
        assert_eq!(rendered.matches(payload).count(), 1, "{rendered}");
    }

    #[test]
    fn a_source_that_says_something_new_is_kept() {
        let err = anyhow::Error::new(Terse).context("could not open the session store");
        let rendered = render_error_chain(&err);
        assert!(
            rendered.contains("could not open the session store"),
            "{rendered}"
        );
        assert!(rendered.contains("disk is full"), "{rendered}");
    }
}
