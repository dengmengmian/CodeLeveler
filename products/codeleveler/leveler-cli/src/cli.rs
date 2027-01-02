//! Command-line argument definitions (clap derive).

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};

/// CodeLeveler — a model-agnostic coding agent CLI.
#[derive(Debug, Parser)]
#[command(name = "leveler", disable_version_flag = true, about, long_about = None)]
pub struct Cli {
    /// Print version and build provenance.
    #[arg(short = 'V', long, action = clap::ArgAction::SetTrue)]
    pub version: bool,

    /// Repository root (defaults to the current directory).
    #[arg(long, global = true)]
    pub repo: Option<PathBuf>,

    /// Config bundle directory (defaults to $LEVELER_CONFIG_DIR or <repo>/configs).
    #[arg(long, global = true)]
    pub config_dir: Option<PathBuf>,

    /// Override the CodeLeveler home (`$LEVELER_HOME`) for this invocation.
    ///
    /// Internal: OS wakeup registrations use it so the job names the exact home
    /// it was enabled for instead of inheriting an ambient environment.
    #[arg(long, global = true, value_name = "PATH", hide = true)]
    pub home: Option<PathBuf>,

    /// Increase log verbosity (-v, -vv).
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    pub verbose: u8,

    /// Subcommand to run. With no subcommand, `leveler` opens the interactive
    /// terminal UI (equivalent to `leveler tui`).
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
/// A CLI command line is parsed once per process and dispatched immediately;
/// boxing the schedule subcommand would only add deref noise at every match
/// site (clap still accepts a boxed subcommand, but nothing here stores the
/// enum or moves it in bulk).
#[allow(clippy::large_enum_variant)]
pub enum Command {
    /// Run the bundled Leveler Computer Use component (availability, list-tools, call or mcp).
    #[command(disable_help_flag = true)]
    ComputerUse {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<std::ffi::OsString>,
    },
    /// Internal JSONL adapter for the desktop shell.
    #[command(hide = true)]
    DesktopBridge,
    /// Internal stable owner for project background services.
    #[command(hide = true)]
    ExecutionHost {
        #[arg(long, value_name = "PATH")]
        state_dir: PathBuf,
    },
    /// Open the interactive terminal UI (the default with no subcommand).
    Tui {
        /// Model reference (defaults to the configured default).
        #[arg(long)]
        model: Option<String>,
        /// Permission profile: request-approval | assisted | full-access.
        ///
        /// Omitted: a new session uses the project/default profile and a
        /// resumed `--session` keeps its persisted profile. Supplied: it is an
        /// explicit override of that persisted profile.
        #[arg(long = "permission", value_enum)]
        mode: Option<RunMode>,
        /// Adopt the V2 permission contract for this session. New sessions
        /// are V2 by default; this flag is how an existing V1 session is
        /// explicitly upgraded. Only `v2` is accepted.
        #[arg(long = "permission-contract", value_name = "VERSION", value_parser = ["v2"])]
        permission_contract: Option<String>,
        /// Approve risky actions automatically (no approval overlay). Required
        /// for unattended PTY/expect driving of the interactive UI.
        #[arg(long)]
        auto_approve: bool,
        /// Force the runtime to stay in the TUI process instead of reusing an
        /// existing `leveler serve` daemon.
        #[arg(long)]
        in_process: bool,
        /// Override the per-repository Unix socket path.
        #[arg(long, value_name = "PATH")]
        socket: Option<PathBuf>,
        /// Reopen an existing session (continue chat history) instead of creating
        /// a new one. Prefer this over `leveler resume` for interactive TUI chats.
        #[arg(long, value_name = "ID")]
        session: Option<String>,
        /// Attach the TUI to the no-project Runtime instead of a repository host.
        #[arg(long)]
        no_workspace: bool,
    },

    /// Run the long-lived local runtime daemon for this repository.
    Serve {
        /// Serve the app-owned source without a primary workspace.
        #[arg(long)]
        no_workspace: bool,
        /// Default model for newly created sessions.
        #[arg(long)]
        model: Option<String>,
        /// Default permission profile: request-approval | assisted | full-access.
        #[arg(long = "permission", value_enum)]
        mode: Option<RunMode>,
        /// Auto-approve risky actions for sessions owned by this daemon.
        #[arg(long)]
        auto_approve: bool,
        /// Deny network access to command processes and network tools.
        /// Desktop automation launched by computer_act runs outside the
        /// sandbox and is not bounded by this flag.
        #[arg(long = "deny-network", alias = "sandbox")]
        deny_network: bool,
        /// Override the per-repository Unix socket path.
        #[arg(long, value_name = "PATH")]
        socket: Option<PathBuf>,
        /// Also expose the daemon over loopback TCP at this address (e.g.
        /// `127.0.0.1:7878`) for external clients. The per-repo Unix
        /// socket is still bound (ownership lock + its own access token).
        /// The bearer token comes from LEVELER_DAEMON_TOKEN when set, else a
        /// fresh one is generated with the OS CSPRNG and printed once.
        #[arg(long, value_name = "ADDR")]
        tcp: Option<SocketAddr>,
        /// Write a machine-readable readiness JSON ({pid, socket, addr, token})
        /// to this path once bound. Used by the runtime host to discover the
        /// bound address and token.
        #[arg(long, value_name = "PATH")]
        ready_json: Option<PathBuf>,
    },

    /// Run the standalone single-instance HTTP/SSE server (Server Mode).
    ///
    /// Requires an explicit absolute `LEVELER_HOME` and a token file inside
    /// `<LEVELER_HOME>/secrets/`. Existing local `serve` behavior is unchanged.
    Server {
        /// HTTP listen address (default 127.0.0.1:8787; env LEVELER_SERVER_LISTEN).
        #[arg(long, value_name = "ADDR")]
        listen: Option<String>,
        /// API token JSON file (env LEVELER_SERVER_TOKEN_FILE).
        #[arg(long, value_name = "PATH")]
        token_file: Option<PathBuf>,
        /// Default model reference for newly created sessions.
        #[arg(long)]
        model: Option<String>,
        /// Default permission profile: request-approval | assisted | full-access.
        #[arg(long = "permission", value_enum)]
        mode: Option<RunMode>,
        /// Allow requests/sessions to use full_access (default off).
        #[arg(long)]
        allow_full_access: bool,
        /// Deployment-level auto-approval bypass (default off; highly privileged).
        #[arg(long)]
        auto_approve: bool,
        /// Deny network access to command processes and network tools.
        #[arg(long = "deny-network", alias = "sandbox")]
        deny_network: bool,
        /// Shutdown drain grace in seconds (default 25; env
        /// LEVELER_SERVER_SHUTDOWN_GRACE_SECS). 0 forces immediate quit.
        #[arg(long, value_name = "SECS")]
        shutdown_grace_secs: Option<u64>,
        /// Optional readiness JSON output (no token).
        #[arg(long, value_name = "PATH")]
        ready_file: Option<PathBuf>,
    },

    /// Inspect or safely stop the local runtime for this workspace.
    Runtime {
        #[command(subcommand)]
        command: RuntimeCommand,
    },

    /// Inspect discovered browsers and verify one candidate on demand.
    #[command(subcommand)]
    Browser(BrowserCommand),

    /// Diagnose the environment, tooling, and configuration.
    Doctor {
        /// Print the structured findings as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Probe and run deterministic actions over installed system applications.
    ///
    /// This path is direct: no model, daemon, session or agent loop is
    /// involved. The action still runs through the host execution authority.
    #[command(subcommand)]
    Native(NativeCommand),

    /// Manage user-global scheduled automation.
    ///
    /// A schedule is one typed action (shell, native or agent) on one trigger.
    /// A dispatcher connects to the workspace's ordinary runtime as a local
    /// client, so the run reuses the same Boot, ownership, permission and
    /// storage paths as an interactive session — and never starts a second
    /// agent runtime.
    #[command(subcommand)]
    Schedule(ScheduleCommand),

    /// Manage persistent Bots and their Runtime sessions.
    #[command(subcommand, alias = "bots")]
    Bot(BotCommand),

    /// Manage durable permission rules (`.leveler/permissions.yaml`).
    #[command(subcommand)]
    Permissions(PermissionsCommand),
    /// Trust this repository's in-repo `.leveler/hooks.yaml`,
    /// `.leveler/permissions.yaml`, and `.leveler/config.yaml`. They are
    /// ignored, or may only tighten the default mode, until trusted; trust is
    /// keyed to the file contents — editing one drops it back to untrusted.
    #[command(subcommand_negates_reqs = true)]
    Trust {
        #[command(subcommand)]
        command: Option<TrustCommand>,
    },

    /// Inspect configuration.
    #[command(subcommand)]
    Config(ConfigCommand),

    /// Inspect TUI semantic themes (preview palettes; no live session).
    #[command(subcommand)]
    Theme(ThemeCommand),

    /// Manage configured models.
    #[command(subcommand)]
    Models(ModelsCommand),

    /// Inspect, validate and refresh the built-in model catalog (developer tool).
    Catalog {
        #[command(subcommand)]
        command: CatalogCommand,
    },

    /// List and inspect skills (project, user, external, built-in).
    #[command(subcommand)]
    Skills(SkillsCommand),

    /// Probe a model's text and streaming behavior.
    Model(ModelCommand),

    /// Manage sessions.
    #[command(subcommand)]
    Sessions(SessionsCommand),

    /// Inspect and manage cross-session memory in the MindSpace Markdown vault.
    ///
    /// These commands read the same store the agent and the TUI use; they do
    /// not start a model or a session.
    #[command(subcommand)]
    Memory(MemoryCommand),

    /// Open the MindSpace TUI or manage local knowledge storage.
    ///
    /// These commands never start a model turn or create a chat. Use `tui`
    /// to create or open a space and configure its storage paths.
    #[command(subcommand)]
    Mindspace(MindspaceCommand),

    /// Inspect and stop background tasks on this repository's local runtime.
    ///
    /// A background task (a dev server, a watcher) outlives the turn that
    /// started it, and a retiring runtime waits for it instead of interrupting
    /// it. `list` names the tasks a handover is waiting on, `logs` reads one,
    /// and `stop` asks the runtime to end one — the runtime, not this CLI,
    /// signals the process.
    #[command(subcommand)]
    Background(BackgroundCommand),

    /// Analyze and reclaim CodeLeveler's own local storage.
    ///
    /// With no action flag this is a dry run: it reports what could be
    /// reclaimed and deletes nothing. `--safe` reclaims only provably-safe
    /// items — rebuildable caches, expired run residue, dead socket/lock
    /// metadata, historical automation state. Durable sessions and artifacts
    /// are never removed by `--safe`.
    Clean {
        /// Reclaim only provably-safe items.
        #[arg(long)]
        safe: bool,
        /// Reclaim rebuildable tool caches over the size budget.
        #[arg(long)]
        cache: bool,
        /// Reclaim expired ephemeral run residue.
        #[arg(long)]
        ephemeral: bool,
        /// Reclaim dead sockets and orphan lock metadata.
        #[arg(long)]
        stale_state: bool,
        /// Include items that require explicit confirmation.
        #[arg(long)]
        needs_confirmation: bool,
        /// Print the plan as JSON.
        #[arg(long)]
        json: bool,
        /// Write the frozen cleanup plan here before deleting anything.
        #[arg(long, value_name = "PATH")]
        manifest: Option<PathBuf>,
    },

    /// Inspect durable runtime observation (EventLog + model requests).
    Trace {
        /// Session id (defaults to the most recently updated session).
        session: Option<String>,
        /// Center the event window on this sequence.
        #[arg(long)]
        seq: Option<i64>,
        #[arg(long, default_value_t = 20)]
        before: u32,
        #[arg(long, default_value_t = 80)]
        after: u32,
        /// Machine-readable JSON.
        #[arg(long)]
        json: bool,
    },

    /// Run an agent task: the model uses tools to investigate and edit the repo.
    ///
    /// Exit codes: 0 completed | 1 execution failure | 2 usage error |
    /// 3 agent did not complete (honest, see stop_reason) | 130 interrupted.
    Run {
        /// The natural-language task. Omit only with `--resume`.
        task: Option<String>,
        /// Read the task (or `--resume` continuation instruction) from a
        /// protected file instead of command arguments, so the prompt text never
        /// appears in process arguments. Mutually exclusive with the positional task.
        #[arg(long = "task-file", value_name = "PATH", conflicts_with = "task")]
        task_file: Option<std::path::PathBuf>,
        /// Approval channel used by headless runs: `prompt` (default terminal
        /// y/N prompt) or `jsonl` (emit `approval_request` JSONL events on
        /// stdout and read `approval_response` JSON lines from stdin).
        #[arg(long = "approval-channel", value_name = "CHANNEL")]
        approval_channel: Option<String>,
        /// Headless control channel: `jsonl` reads structured JSON lines from
        /// stdin (`steer`/`input` for mid-turn user input, `cancel` to stop).
        /// Shares the stdin reader with `--approval-channel jsonl`.
        #[arg(long = "control-channel", value_name = "CHANNEL")]
        control_channel: Option<String>,
        /// Resume an interrupted non-interactive run by session id (headless,
        /// streams events). For interactive chat use `leveler resume <id>`.
        #[arg(long, value_name = "ID")]
        resume: Option<String>,
        /// Model reference (defaults to the only configured model).
        #[arg(long)]
        model: Option<String>,
        /// Permission profile: request-approval | assisted | full-access.
        ///
        /// Omitted: a new task uses the project/default profile and
        /// `--resume` keeps the session's persisted profile. Supplied: it is
        /// an explicit override of that persisted profile.
        #[arg(long = "permission", value_enum)]
        mode: Option<RunMode>,
        /// Adopt the V2 permission contract for this session. New sessions
        /// are V2 by default; this flag is how an existing V1 session is
        /// explicitly upgraded. Only `v2` is accepted.
        #[arg(long = "permission-contract", value_name = "VERSION", value_parser = ["v2"])]
        permission_contract: Option<String>,
        /// Approve risky actions automatically (no prompts).
        #[arg(long)]
        auto_approve: bool,
        /// With `--resume`, acknowledge a crash-recovery stop: you have
        /// inspected the workspace; close the interrupted tool call(s) and
        /// proceed. Ignored without `--resume`.
        #[arg(long)]
        confirm_recovery: bool,
        /// Output format.
        #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
        output: OutputFormat,
        /// After a successful run, commit the changes.
        #[arg(long)]
        commit: bool,
        /// Branch to create for the change (implies a dedicated branch).
        #[arg(long)]
        branch: Option<String>,
        /// After a successful run, push the branch (implies --commit).
        #[arg(long)]
        push: bool,
        /// After a successful run, open a pull request via `gh` (implies --push).
        #[arg(long)]
        pr: bool,
        /// Base branch for the pull request.
        #[arg(long)]
        pr_base: Option<String>,
        /// Deny network access to command processes and network tools
        /// (OS sandbox). Desktop automation launched by computer_act runs
        /// outside the sandbox and is not bounded.
        #[arg(long = "deny-network", alias = "sandbox")]
        deny_network: bool,
        /// Model-step safety ceiling for this run: a mechanical circuit
        /// breaker against a runaway model/tool loop, NOT a task budget. The
        /// task ends on its goal lifecycle or a resource budget. Default 200,
        /// far above normal runs (a task typically closes in 9-25 model
        /// steps); `0` pins no ceiling. One model step = one logical model
        /// request (provider retries included) plus the tool batch it produced.
        #[arg(
            long = "max-model-steps",
            visible_alias = "max-rounds",
            value_name = "N"
        )]
        max_model_steps: Option<u32>,
        /// Collaboration axis: chat | plan | goal.
        /// Default **chat** (a conversation that ends when the model answers).
        /// Use `goal` to drive the task through the durable goal lifecycle
        /// until an explicit `update_goal` resolution.
        #[arg(long, default_value = "chat")]
        collaboration: String,
        /// Run N agents concurrently in isolated worktrees and integrate the
        /// results (>=2 enables parallel multi-agent editing). Requires
        /// `--collaboration goal`: only a goal-typed candidate is driven to a
        /// committed edit the integration step can merge. Shipping flags
        /// (--commit/--push/--pr/--branch/--pr-base) are not supported here;
        /// review the integrated result before shipping it explicitly.
        #[arg(long, default_value_t = 1)]
        parallel: usize,
        /// Send a task that contains a detected credential as visible
        /// plaintext.
        ///
        /// Without this flag `leveler run` refuses the task before any model
        /// call: the headless path has no credential review, so there is no
        /// way to record a decision to capture it. Use the TUI's secure
        /// capture or `/secret` when the broker should hold the value.
        #[arg(long)]
        allow_plaintext_secrets: bool,
    },

    /// Run the evaluation harness.
    #[command(subcommand)]
    Eval(EvalCommand),

    /// Query a language server (LSP) for a file's symbols and diagnostics.
    Lsp {
        /// Source file to inspect (relative to the repo).
        file: PathBuf,
        /// Also wait for and print diagnostics.
        #[arg(long)]
        diagnostics: bool,
    },

    /// Manage MCP (Model Context Protocol) servers in the global config.
    #[command(subcommand)]
    Mcp(McpCommand),

    /// Reopen a session in the interactive TUI. With no id, lists recent
    /// sessions to pick from. (Headless task recovery moved to `run --resume`.)
    Resume {
        /// Session id to reopen. Omit to list recent sessions.
        id: Option<String>,
    },

    /// Create the global config (~/.leveler/config.toml) interactively.
    /// Refuses to overwrite an existing config; prints a template when not a TTY.
    Init,

    /// Store an API key for a provider in `~/.leveler/config.toml`.
    ///
    /// Prompts for the key without echoing it and tightens the config to
    /// owner-only. An exported `*_API_KEY` still takes precedence, so this
    /// never silently shadows an environment variable.
    Login {
        /// Provider id. Omit to pick from the configured providers.
        provider: Option<String>,
    },

    /// Remove a provider's stored API key (the `api_key_env` fallback stays).
    Logout {
        /// Provider id.
        provider: String,
    },

    /// Print a shell completion script on stdout.
    ///
    /// Source it from your shell rc, e.g.
    /// `leveler completions zsh > ~/.zfunc/_leveler` (with `~/.zfunc` on
    /// `$fpath`), or `eval "$(leveler completions bash)"`.
    Completions {
        /// Target shell.
        #[arg(value_name = "SHELL")]
        shell: clap_complete::Shell,
    },

    /// Update CodeLeveler to the latest stable release.
    ///
    /// Prefers a matching prebuilt asset for this host. Override the
    /// repository with `LEVELER_GITHUB_REPO=owner/name`.
    #[command(visible_alias = "upgrade")]
    Update {
        /// Only report whether an update is available (exit 2 if yes).
        #[arg(long)]
        check: bool,
        /// Reinstall even when already on the requested version.
        #[arg(long)]
        force: bool,
        /// Install a specific release tag (`1.0.0` or `v1.0.0`).
        #[arg(long, value_name = "TAG")]
        version: Option<String>,
    },
}

/// Durable permission rules (`~/.leveler/permissions.yaml` + project
/// `.leveler/permissions.yaml`). Written by interactive **Always** approvals
/// and by hand-editing the YAML files; evaluated before the permission profile.
#[derive(Debug, Subcommand)]
pub enum RuntimeCommand {
    /// Read the running instance's identity, work, and idle eviction status.
    Status {
        /// Print structured status as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Ask the runtime to exit if no work would be interrupted.
    Stop,
}

#[derive(Debug, Subcommand)]
pub enum PermissionsCommand {
    /// List global and project permission rules.
    List,
    /// Remove all project rules (delete `<repo>/.leveler/permissions.yaml`).
    /// Global `~/.leveler/permissions.yaml` is left untouched.
    Clear,
    /// List durable resource grants (exact capability/resource approvals).
    Grants {
        /// Only grants effective for this session (plus project-wide grants).
        #[arg(long)]
        session: Option<String>,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Revoke exactly one stored resource grant by its listed handle.
    ///
    /// Already-admitted calls keep their frozen policy; the next admission no
    /// longer matches the revoked grant.
    RevokeGrant { id: String },
}

/// In-repo config trust (`<repo>/.leveler/hooks.yaml`,
/// `.leveler/permissions.yaml`, `.leveler/config.yaml`).
///
/// With no subcommand, `leveler trust` lists what is untrusted and asks to
/// confirm — the same as `leveler trust allow`.
#[derive(Debug, Subcommand)]
pub enum TrustCommand {
    /// Trust the current contents of this repository's gated files.
    ///
    /// `--definition <PATH>` approves only the named definition(s) (the path
    /// exactly as `leveler trust show` displays it) instead of every pending
    /// file and definition in the repository.
    Allow {
        /// Skip the confirmation prompt (required when stdin is not a terminal).
        #[arg(long)]
        yes: bool,
        /// Approve only this definition path (repeatable).
        #[arg(long = "definition", value_name = "PATH")]
        definition: Vec<String>,
    },
    /// Show what is trusted, untrusted, or absent for this repository.
    Show,
    /// Show the approved version against the current bytes for one definition.
    Diff {
        /// The path exactly as `leveler trust show` displays it.
        path: String,
    },
    /// Drop every trust record for this repository.
    Revoke,
    /// Drop one definition approval (project or user scope).
    RevokeDefinition {
        /// The path exactly as `leveler trust show` displays it.
        path: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum McpCommand {
    /// List configured MCP servers.
    List,

    /// Add an MCP server.
    ///
    /// Stdio: `leveler mcp add <name> [--env K=V]... -- <command> [args...]`.
    /// Streamable HTTP: `leveler mcp add <name> --url <url> [--header Name=ENV]... [--bearer-env ENV]`.
    ///
    /// Env and header values are environment **name references** only (never secret values).
    Add {
        /// Name for the server (its tools appear as `mcp__<name>__*`).
        name: String,
        /// Streamable HTTP endpoint (`http://` or `https://`). Omit for a stdio server.
        #[arg(long)]
        url: Option<String>,
        /// Request header whose value is an env-name reference (repeatable).
        /// Example: `--header X-API-Key=DEVORDER_MCP_API_KEY`.
        #[arg(long, value_parser = parse_env_pair, value_name = "NAME=ENV")]
        header: Vec<(String, String)>,
        /// Environment variable holding a bearer token. The `Bearer ` prefix is added at request time.
        #[arg(long, value_name = "ENV")]
        bearer_env: Option<String>,
        /// Env var name references to forward into a stdio server process (repeatable).
        /// Value must be an env **name** (`KEY=KEY`, `KEY=`, or `KEY=$OTHER`), not a secret.
        #[arg(long, value_parser = parse_env_pair, value_name = "KEY=VALUE")]
        env: Vec<(String, String)>,
        /// The launch command and its arguments, after `--`. Omit when `--url` is set.
        #[arg(last = true, value_name = "COMMAND")]
        command: Vec<String>,
    },

    /// Remove an MCP server by name.
    Remove {
        /// The server name to remove.
        name: String,
    },
}

/// Parse a `KEY=VALUE` pair for `--env`.
///
/// On failure, do not echo the raw input (may contain a pasted secret).
fn parse_env_pair(s: &str) -> Result<(String, String), String> {
    match s.split_once('=') {
        Some((k, v)) if !k.is_empty() => Ok((k.to_string(), v.to_string())),
        _ => Err(
            "expected KEY=VALUE (value is an env name reference such as KEY= or KEY=$OTHER, not a secret)"
                .into(),
        ),
    }
}

#[derive(Debug, Subcommand)]
pub enum EvalCommand {
    /// Run all cases with one model and report metrics.
    Run {
        /// Model reference.
        #[arg(long)]
        model: Option<String>,
        /// Directory of eval case YAML files.
        #[arg(long)]
        cases: PathBuf,
        /// Accepted for backward compatibility; eval always uses the direct
        /// tool loop (the multi-phase orchestrate path was removed).
        #[arg(long)]
        direct: bool,
        /// Ablation: run WITHOUT the post-edit verification gate, so the
        /// model's own "done" is final. The case still passes or fails on the
        /// independent `expect` command.
        #[arg(long)]
        no_verify_gate: bool,
        /// Repeat every case to expose run-to-run variance (`--runs` is the same flag).
        #[arg(long, visible_alias = "runs", default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
        repetitions: u32,
        /// Write a durable JSON baseline (report + meta) to this path.
        #[arg(long, value_name = "PATH")]
        json_out: Option<PathBuf>,
    },
    /// Run cases with two models and report the capability gap.
    Compare {
        /// First model.
        model_a: String,
        /// Second model.
        model_b: String,
        /// Directory of eval case YAML files.
        #[arg(long)]
        cases: PathBuf,
        /// Repeat every case for each model under the same conditions.
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
        repetitions: u32,
        /// Write a durable JSON baseline (both reports + gap + meta) to this path.
        #[arg(long, value_name = "PATH")]
        json_out: Option<PathBuf>,
    },
    /// Version-over-version trend: read a directory of run baselines and render
    /// a Markdown quality-trend table + regression flags.
    Trend {
        /// Directory of baseline JSON files written by `--json-out`.
        #[arg(long)]
        history: PathBuf,
        /// Write the report here.
        /// Without it, the report prints to stdout.
        #[arg(long, value_name = "PATH")]
        out: Option<PathBuf>,
    },
    /// Single-knob ablation: run the SAME model twice — knob as configured
    /// (control) vs flipped (ablated) — and report what the knob is worth.
    /// Run once per model to measure whether the mechanism helps or hurts it.
    Ablate {
        /// The resolver input to flip: `investigation_batching` or
        /// `post_edit_action_throughput` (current).
        /// Legacy `explicit_plan` / `repeated_read_guard` names are refused
        /// because those mechanisms no longer exist.
        knob: String,
        /// Model reference.
        #[arg(long)]
        model: Option<String>,
        /// Directory of eval case YAML files.
        #[arg(long)]
        cases: PathBuf,
        /// Accepted for backward compatibility; eval always uses the direct
        /// tool loop.
        #[arg(long)]
        direct: bool,
        /// Repeat every case under both arms to expose run-to-run variance.
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
        repetitions: u32,
        /// Write a durable JSON baseline (both reports + meta) to this path.
        #[arg(long, value_name = "PATH")]
        json_out: Option<PathBuf>,
    },
}

/// Progress output format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum OutputFormat {
    /// Human-readable text.
    Text,
    /// One JSON object per line (for tools/CI).
    Jsonl,
}

/// CLI-facing three-tier permission profile.
#[derive(Debug, Clone, Copy, clap::ValueEnum, Default)]
pub enum RunMode {
    /// 请求批准 — always ask for external edits and network.
    RequestApproval,
    /// 替我审批 — default; only risky ops need approval.
    #[default]
    Assisted,
    /// 完全访问 — unrestricted FS + network (use with care).
    FullAccess,
}

#[derive(Debug, Subcommand)]
pub enum BrowserCommand {
    /// List discovered browser candidates, the effective default and cached
    /// verification facts (read-only; never starts a browser).
    List {
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Refresh OS discovery now and print the current candidate list.
    Rescan {
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Run a real isolated protocol/capability test against one product or
    /// candidate id (starts a browser only for this test, then cleans up).
    Test {
        /// Built-in product id or host candidate id.
        candidate: String,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Manage named browser environments (profiles), their modes and data.
    Profiles {
        #[command(subcommand)]
        command: BrowserProfileCommand,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum BrowserModeArg {
    Headless,
    Headed,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum BrowserProfileKindArg {
    Persistent,
    Temporary,
}

#[derive(Debug, Subcommand)]
pub enum BrowserProfileCommand {
    /// List configured browser environments, runtime occupancy and legacy data.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Create a named browser environment bound to a browser family/channel.
    Create {
        #[arg(long)]
        name: String,
        /// Built-in product id or host candidate id (never a path).
        #[arg(long)]
        browser: String,
        #[arg(long, value_enum, default_value_t = BrowserModeArg::Headless)]
        mode: BrowserModeArg,
        #[arg(long, value_enum, default_value_t = BrowserProfileKindArg::Persistent)]
        kind: BrowserProfileKindArg,
        /// Do not allow top-level Agent sessions to select this environment.
        #[arg(long)]
        hide_from_agents: bool,
        #[arg(long)]
        json: bool,
    },
    /// Show one environment's configuration and real runtime occupancy.
    Show {
        /// Stable id or display name.
        selector: String,
        #[arg(long)]
        json: bool,
    },
    /// Update a configured environment's display name, launch mode, browser
    /// binding, or Agent accessibility. The stable id and browser data stay.
    Update {
        /// Stable id or display name.
        selector: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, value_enum)]
        mode: Option<BrowserModeArg>,
        /// Built-in product id or host candidate id (never a path).
        #[arg(long)]
        browser: Option<String>,
        /// Whether top-level Agent sessions may select this environment.
        #[arg(long, value_parser = clap::value_parser!(bool))]
        agent_accessible: Option<bool>,
        #[arg(long)]
        json: bool,
    },
    /// Set the default environment for new top-level sessions (`ephemeral`
    /// or a configured environment id/name).
    SetDefault { selector: String },
    /// Set the launch mode used for the default temporary environment.
    SetEphemeralMode { mode: BrowserModeArg },
    /// Open a configured environment. Headed mode waits until the window is
    /// closed; headless mode verifies the launch then closes cleanly.
    Open {
        selector: String,
        #[arg(long, conflicts_with = "headless")]
        headed: bool,
        #[arg(long, conflicts_with = "headed")]
        headless: bool,
    },
    /// Close a manually opened environment held by this process.
    Close { selector: String },
    /// Remove the environment configuration and keep browser data on disk.
    Remove { selector: String },
    /// Permanently delete a managed environment's browser data (requires --confirm).
    DeleteData {
        selector: String,
        #[arg(long)]
        confirm: bool,
    },
    /// Enable a detected legacy project profile as a named environment without
    /// moving, copying or renaming its data.
    EnableLegacy {
        /// Legacy project key from `profiles list`; omitted when only one is detected.
        #[arg(long, allow_hyphen_values = true)]
        project: Option<String>,
        /// Optional display name; defaults to `Legacy <repository>`.
        #[arg(long)]
        name: Option<String>,
        /// Browser product id or candidate id that matches the legacy data.
        #[arg(long)]
        browser: String,
        #[arg(long, value_enum, default_value_t = BrowserModeArg::Headed)]
        mode: BrowserModeArg,
        #[arg(long)]
        hide_from_agents: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Show the resolved configuration (secrets are never printed).
    Show,
    /// Preview or apply removal of model facts copied into the config by
    /// older `leveler login` versions. Preview is the default; the file is
    /// never modified without `--apply`, and applying writes a backup first.
    Migrate {
        /// Apply the provable part of the migration.
        #[arg(long)]
        apply: bool,
        /// Restore the config from a backup written by `--apply`.
        #[arg(long, value_name = "PATH")]
        restore: Option<PathBuf>,
    },
}

/// TUI theme inspection.
#[derive(Debug, Subcommand)]
pub enum ThemeCommand {
    /// Print a semantic-token preview. Omit the id to show dark, light, and
    /// high-contrast.
    Preview {
        /// Palette: auto | dark | light | high-contrast
        #[arg(value_name = "ID")]
        id: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum SkillsCommand {
    /// List the skills this project resolves, with status and shadowing.
    List {
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Show one skill's description, body and bundled files.
    Show {
        /// Skill name, e.g. `windows-ci-debug`.
        name: String,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum CatalogCommand {
    /// Run the deterministic catalog integrity gate (PASS/FAIL, offline).
    Validate {
        /// Emit a single structured JSON document instead of human text.
        #[arg(long)]
        json: bool,
    },
    /// Run integrity + per-provider qualification + surveillance discovery.
    Check {
        /// Skip network requests; deterministic integrity + local evidence only.
        #[arg(long)]
        offline: bool,
        /// Emit a single structured JSON document instead of human text.
        #[arg(long)]
        json: bool,
        /// Weekly surveillance disposition: exit nonzero only on deterministic
        /// integrity/severe failure, never merely because a provider lacked
        /// credentials.
        #[arg(long)]
        surveillance: bool,
    },
    /// Generate candidate YAML updates under .dev/catalog/candidates (never modifies configs/).
    Refresh {
        /// Skip network requests; validate offline only.
        #[arg(long)]
        offline: bool,
        /// Emit a single structured JSON document instead of human text.
        #[arg(long)]
        json: bool,
    },
    /// Run official runtime qualification probes and record structured evidence
    /// (contract fingerprint + binary identity) in the qualification ledger.
    Qualify {
        /// Skip network requests; only report the ledger-derived state.
        #[arg(long)]
        offline: bool,
        /// Emit a single structured JSON document instead of human text.
        #[arg(long)]
        json: bool,
        /// Restrict live probes to one provider id.
        #[arg(long)]
        provider: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum ModelsCommand {
    /// List configured models.
    List,
    /// Show a model's resolved profile, per-field source, and capabilities.
    Show {
        /// Model reference, e.g. `deepseek/deepseek-flash`.
        model: String,
    },
    /// Refresh cached model capabilities from the provider's `/models` listing.
    Refresh {
        /// Limit the refresh to one model's provider (e.g. `deepseek/deepseek-flash`).
        model: Option<String>,
    },
}

#[derive(Debug, clap::Args)]
pub struct ModelCommand {
    #[command(subcommand)]
    pub command: ModelSubcommand,
}

#[derive(Debug, Subcommand)]
pub enum ModelSubcommand {
    /// Send a basic text + streaming probe to the model.
    Probe {
        /// Model reference, e.g. `deepseek/deepseek-flash`.
        model: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum SessionsCommand {
    /// List stored sessions.
    List,
    /// Show a session by id: its config, turns, token usage and event log.
    Show {
        id: String,
        /// Print the raw session record as JSON instead of the readable view.
        #[arg(long)]
        json: bool,
    },
    /// Change a session's display title (the original request is kept).
    Rename {
        id: String,
        /// New display title.
        title: String,
    },
    /// Delete a session by id.
    Delete { id: String },
}

/// Shared path/space selectors for MindSpace commands.
#[derive(Debug, Clone, clap::Args)]
pub struct MindspacePaths {
    /// Vault root (defaults to ~/Documents/leveler-mindspace).
    #[arg(long, value_name = "PATH")]
    pub vault: Option<PathBuf>,
    /// State directory (defaults to ~/.leveler/mindspace).
    #[arg(long, value_name = "PATH")]
    pub state: Option<PathBuf>,
    /// Space id when multiple Spaces share the state directory.
    #[arg(long, value_name = "ID")]
    pub space: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum MindspaceCommand {
    /// Open the knowledge TUI without starting a chat or requiring a project.
    Tui,
    /// Explicitly initialize a Space, its Vault layout and state database.
    Init {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Space display name.
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
        /// Space kind: personal | project | organization.
        #[arg(long, default_value = "personal")]
        kind: String,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Rebuild a Space's state and index from Vault Markdown alone when the
    /// state database is missing (never overwrites an existing state).
    Recover {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Space display name.
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
        /// Space kind: personal | project | organization.
        #[arg(long, default_value = "personal")]
        kind: String,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show initialization and index status without creating anything.
    Status {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Reconcile Vault edits, renames, moves and deletions with state/index.
    Reconcile {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Rebuild the derived search/graph index from Vault and state.
    RebuildIndex {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// List or show indexed knowledge nodes.
    Nodes {
        #[command(subcommand)]
        command: MindspaceNodesCommand,
    },
    /// Traverse typed relations and derived Wikilinks from a node.
    Graph {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Root node id.
        node_id: String,
        /// Traversal depth (bounded by configuration).
        #[arg(long, default_value_t = 2)]
        depth: u32,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Query the MindSpace lexical index (CJK and mixed terms).
    Search {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Query text.
        query: String,
        /// Maximum results.
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Result offset.
        #[arg(long, default_value_t = 0)]
        offset: usize,
        /// Include archived nodes.
        #[arg(long)]
        include_archived: bool,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Report missing files, dangling relations, parse errors and index state.
    Health {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// List imported MindSpace observations and their lifecycle status.
    Observations {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Filter by status: pending | claimed | proposed | archived | rejected | forgotten.
        #[arg(long)]
        status: Option<String>,
        /// Maximum rows.
        #[arg(long, default_value_t = 200)]
        limit: usize,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// List, inspect, decide and commit Dream-generated knowledge proposals.
    Proposals {
        #[command(subcommand)]
        command: MindspaceProposalsCommand,
    },
    /// Inspect or migrate a legacy Chinese Vault layout to the English layout.
    MigrateLayout {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Apply the migration (default is a non-mutating dry run).
        #[arg(long)]
        apply: bool,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Explicitly forget (tombstone) a Node, Source or Revision bound to a hash.
    Forget {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Node id, Source id, Revision id, or Vault-relative Markdown path.
        target: String,
        /// Exact BLAKE3 hash the caller inspected (64 hex characters).
        #[arg(long = "hash", value_name = "BLAKE3")]
        content_hash: String,
        /// Reason: user_request | privacy | incorrect | obsolete.
        #[arg(long, default_value = "privacy")]
        reason: String,
        /// Also purge revision history (forget always clears node revisions).
        #[arg(long)]
        purge_revisions: bool,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Create, edit, inspect and restore user-authored Markdown notes through
    /// the managed write authority.
    Notes {
        #[command(subcommand)]
        command: MindspaceNotesCommand,
    },
    /// List, inspect and settle persisted defer/conflict attention items.
    Issues {
        #[command(subcommand)]
        command: MindspaceIssuesCommand,
    },
    /// Import, inspect, search, retry and forget document/image resources.
    Assets {
        #[command(subcommand)]
        command: MindspaceAssetsCommand,
    },
    /// Explicitly enable or disable the low-risk Inbox auto-commit policy.
    AutoCommit {
        #[command(flatten)]
        paths: MindspacePaths,
        /// `on` or `off`.
        mode: String,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Create, list, verify and restore consistent MindSpace backups.
    Backup {
        #[command(subcommand)]
        command: MindspaceBackupCommand,
    },
    /// Inspect or change the active knowledge backend (Legacy Memory / MindSpace).
    Cutover {
        #[command(subcommand)]
        command: MindspaceCutoverCommand,
    },
    /// Report provider token usage by call lane from this workspace's ledger.
    Usage {
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum MindspaceBackupCommand {
    /// Create a consistent manifest-verified backup of the Space.
    Create {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// List backup generations under the backup store.
    List {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Backup store root (defaults to `<state>/backups`).
        #[arg(long, value_name = "PATH")]
        backup_root: Option<PathBuf>,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Verify a backup's manifest, hashes, SQLite integrity and Space identity.
    Verify {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Backup id (bk_...).
        backup_id: String,
        /// Backup store root (defaults to `<state>/backups`).
        #[arg(long, value_name = "PATH")]
        backup_root: Option<PathBuf>,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Preflight (default) or apply a verified restore into the configured
    /// target Vault/state. Existing target data is displaced aside, never deleted.
    Restore {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Backup id (bk_...).
        backup_id: String,
        /// Backup store root (defaults to `<state>/backups`).
        #[arg(long, value_name = "PATH")]
        backup_root: Option<PathBuf>,
        /// Apply the restore (without this flag only preflight is printed).
        #[arg(long)]
        apply: bool,
        /// Displace existing target Vault/state aside before restoring.
        #[arg(long)]
        replace: bool,
        /// Explicitly allow restoring content the current target has forgotten.
        #[arg(long)]
        allow_forget_revival: bool,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum MindspaceCutoverCommand {
    /// Non-mutating cutover/rollback preflight for the configured backend.
    Preflight {
        /// Check rollback to Legacy Memory instead of cutover to MindSpace.
        #[arg(long)]
        rollback: bool,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Atomically switch the persisted backend to MindSpace after preflight.
    Apply {
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Atomically switch back to Legacy Memory, preserving both backends' data.
    Rollback {
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Report the effective backend from persisted configuration (read-only).
    Status {
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum MindspaceAssetsCommand {
    /// List active assets in the Space.
    List {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Filter by parse status: pending | parsed | metadata_only | text_unavailable | partial | failed.
        #[arg(long)]
        parse_status: Option<String>,
        /// Maximum rows.
        #[arg(long, default_value_t = 100)]
        limit: usize,
        /// Result offset.
        #[arg(long, default_value_t = 0)]
        offset: usize,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show one asset, its integrity state, sources and extracted chunks.
    Show {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Asset id (ast_...).
        asset_id: String,
        /// Maximum chunks to print.
        #[arg(long, default_value_t = 10)]
        chunks: usize,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Import a user-selected local file into the Space.
    Import {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Local source file path.
        path: PathBuf,
        /// Register an external reference instead of copying bytes into the Vault.
        #[arg(long)]
        reference_only: bool,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Search filenames and extracted document content.
    Search {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Query text.
        query: String,
        /// Maximum hits.
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Result offset.
        #[arg(long, default_value_t = 0)]
        offset: usize,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Report asset counts and index state.
    Status {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Re-parse and re-index an asset from its verified original bytes.
    Retry {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Asset id (ast_...).
        asset_id: String,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Explicitly authorize and extract content from an external reference.
    Extract {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Asset id (ast_...).
        asset_id: String,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Forget an asset's derived data and managed original (hash-bound).
    Forget {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Asset id (ast_...).
        asset_id: String,
        /// Exact content hash inspected before forgetting.
        #[arg(long = "hash", value_name = "BLAKE3")]
        content_hash: String,
        /// Keep the managed original file while removing derived content.
        #[arg(long)]
        keep_original: bool,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Verify an asset original's bytes/hash without modifying it.
    Verify {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Asset id (ast_...); omit to verify all active assets.
        asset_id: Option<String>,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Model-native OCR or image understanding for one asset/PDF page range.
    VisualAnalyze {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Asset id (ast_...).
        asset_id: String,
        /// `ocr` (extract text) or `understand` (describe/interpret).
        #[arg(long, default_value = "ocr")]
        kind: String,
        /// Explicit vision-capable model ref (provider/model).
        #[arg(long)]
        model: Option<String>,
        /// One-based PDF pages, comma-separated (e.g. 1,3,5).
        #[arg(long, value_delimiter = ',')]
        pages: Option<Vec<u32>>,
        /// One-based PDF page range (e.g. 2-5).
        #[arg(long)]
        range: Option<String>,
        /// Explicit whole-document scope (still bounded by the hard page limit).
        #[arg(long)]
        all_pages: bool,
        /// Question for image understanding only.
        #[arg(long)]
        question: Option<String>,
        /// Confirm sending the selected image/page bytes to the provider.
        /// Without this flag the command only prints the consent summary and
        /// leaves the task waiting_for_consent.
        #[arg(long)]
        consent: bool,
        /// Create a new run even when an identical completed result exists.
        #[arg(long)]
        reanalyze: bool,
        /// Explicitly allow retrying unknown_remote_result rows (possible
        /// duplicate provider charge).
        #[arg(long)]
        allow_unknown_remote_retry: bool,
        /// Optional idempotent operation identity.
        #[arg(long)]
        operation_id: Option<String>,
        /// Optional expected original hash guard.
        #[arg(long = "hash", value_name = "BLAKE3")]
        expected_hash: Option<String>,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Confirm previously previewed consent for a visual task and run it.
    VisualConsent {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Asset id (ast_...).
        asset_id: String,
        /// Visual task id (vst_...) returned by visual-analyze.
        #[arg(long)]
        task: String,
        /// Optional expected original hash guard.
        #[arg(long = "hash", value_name = "BLAKE3")]
        expected_hash: Option<String>,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Cancel waiting visual pages and flag any (local) in-flight requests.
    VisualCancel {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Asset id (ast_...).
        asset_id: String,
        /// Limit cancellation to one visual task id.
        #[arg(long)]
        task: Option<String>,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show durable visual analysis rows, results, provenance and usage.
    VisualShow {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Asset id (ast_...).
        asset_id: String,
        /// Limit output to one visual task id.
        #[arg(long)]
        task: Option<String>,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum MindspaceNotesCommand {
    /// List current notes, optionally under one relative directory.
    List {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Relative Vault directory filter.
        #[arg(long)]
        directory: Option<String>,
        /// Maximum rows.
        #[arg(long, default_value_t = 200)]
        limit: usize,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Read one note (by node id or Vault path) and its content.
    Show {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Node id or Vault-relative path.
        node: String,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Create a user-authored Markdown note.
    Create {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Relative Vault directory (defaults to the canonical Inbox).
        #[arg(long)]
        directory: Option<String>,
        /// Filename stem without `.md` (defaults to the title).
        #[arg(long)]
        filename: Option<String>,
        /// Note title.
        title: String,
        /// Note body text (use --file for larger content).
        #[arg(long)]
        content: Option<String>,
        /// Read note body from a UTF-8 file.
        #[arg(long, value_name = "PATH")]
        file: Option<PathBuf>,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Replace an existing note's content with an exact base hash and revision.
    Edit {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Node id (nd_...) or Vault-relative path.
        node: String,
        /// New full Markdown content.
        #[arg(long)]
        content: Option<String>,
        /// Read new content from a UTF-8 file.
        #[arg(long, value_name = "PATH")]
        file: Option<PathBuf>,
        /// Base content hash from the inspected note.
        #[arg(long = "expected-hash", value_name = "BLAKE3")]
        expected_hash: String,
        /// Base revision id from the inspected note.
        #[arg(long = "expected-revision", value_name = "REVISION")]
        expected_revision: String,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// List a note's revisions.
    Revisions {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Node id (nd_...) or Vault-relative path.
        node: String,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Restore an earlier revision as a new revert revision at an exact base.
    Restore {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Node id (nd_...) or Vault-relative path.
        node: String,
        /// Revision id to restore (rev_...).
        revision: String,
        /// Base content hash from the inspected note.
        #[arg(long = "expected-hash", value_name = "BLAKE3")]
        expected_hash: String,
        /// Base revision id from the inspected note.
        #[arg(long = "expected-revision", value_name = "REVISION")]
        expected_revision: String,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum MindspaceIssuesCommand {
    /// List persisted defer/conflict attention items.
    List {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Filter by status: open | deferred | resolved | ignored | reassessing.
        #[arg(long)]
        status: Option<String>,
        /// Filter by kind: defer | conflict.
        #[arg(long)]
        kind: Option<String>,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show one attention item with evidence, sources and history.
    Show {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Issue id (iss_...).
        issue: String,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Resolve an attention item.
    Resolve {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Issue id (iss_...).
        issue: String,
        #[arg(long)]
        revision: Option<u64>,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Defer an attention item.
    Defer {
        #[command(flatten)]
        paths: MindspacePaths,
        issue: String,
        #[arg(long)]
        revision: Option<u64>,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Ignore an attention item.
    Ignore {
        #[command(flatten)]
        paths: MindspacePaths,
        issue: String,
        #[arg(long)]
        revision: Option<u64>,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Reopen a resolved/deferred/ignored attention item.
    Reopen {
        #[command(flatten)]
        paths: MindspacePaths,
        issue: String,
        #[arg(long)]
        revision: Option<u64>,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum MindspaceNodesCommand {
    /// List current nodes.
    List {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Maximum rows.
        #[arg(long, default_value_t = 200)]
        limit: usize,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show one node by id or Vault-relative path.
    Show {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Node id or Vault-relative path.
        node: String,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum MindspaceProposalsCommand {
    /// List proposals, optionally filtered by state.
    List {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Filter by proposal state: pending | approved | applied | rejected | deferred | superseded | conflicted.
        #[arg(long = "status")]
        proposal_state: Option<String>,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show one proposal with its bound content hash.
    Show {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Proposal id (prop_...).
        proposal: String,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Approve a pending proposal bound to its inspected content hash.
    Approve {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Proposal id (prop_...).
        proposal: String,
        /// Expected proposal content hash (checked when provided).
        #[arg(long = "hash", value_name = "BLAKE3")]
        content_hash: Option<String>,
        #[arg(long)]
        reason: Option<String>,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Reject a proposal and record suppression for the same evidence.
    Reject {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Proposal id (prop_...).
        proposal: String,
        #[arg(long = "hash", value_name = "BLAKE3")]
        content_hash: Option<String>,
        #[arg(long)]
        reason: Option<String>,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Defer a pending proposal until a later explicit resume.
    Defer {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Proposal id (prop_...).
        proposal: String,
        #[arg(long = "hash", value_name = "BLAKE3")]
        content_hash: Option<String>,
        #[arg(long)]
        reason: Option<String>,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Return a deferred proposal to pending.
    Resume {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Proposal id (prop_...).
        proposal: String,
        #[arg(long = "hash", value_name = "BLAKE3")]
        content_hash: Option<String>,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Apply an approved proposal through KnowledgeCommitAuthority.
    Commit {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Proposal id (prop_...).
        proposal: String,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show the append-only proposal event history.
    History {
        #[command(flatten)]
        paths: MindspacePaths,
        /// Proposal id (prop_...).
        proposal: String,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum MemoryCommand {
    /// Show rollout, scopes, capture state and stored memory notes.
    Status {
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// List unified memory notes (optionally filtered).
    List {
        /// Filter: scope (`global`, `project`, `bot`, `bot_project`).
        #[arg(long)]
        scope: Option<String>,
        /// Filter: lifecycle state (`active`, `candidate`, `superseded`,
        /// `expired`, `archived`, `rejected`).
        #[arg(long)]
        state: Option<String>,
        /// Filter: category (`profile`, `preferences`, `relationships`,
        /// `experiences`, `decisions`, `daily`, `general`).
        #[arg(long)]
        category: Option<String>,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print one memory note (`06-Memory/...`). The preview hash goes to stderr.
    Show {
        /// Vault path of the memory note, as listed by `list`/`status`.
        path: String,
        /// Print machine-readable JSON instead of the raw file.
        #[arg(long)]
        json: bool,
    },
    /// Unified bounded search over memory notes and knowledge (read-only).
    Search {
        /// Query text.
        query: String,
        /// Maximum hits (default 5).
        #[arg(long, default_value_t = 5)]
        limit: usize,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Store one explicit memory note immediately under `06-Memory/`.
    Remember {
        text: String,
        /// Scope: `global`, `project`, `bot`, `bot_project` (default: global).
        #[arg(long)]
        scope: Option<String>,
        /// Category: profile, preferences, relationships, experiences,
        /// decisions, daily, general.
        #[arg(long)]
        category: Option<String>,
        /// Vault path of a memory note this fact supersedes.
        #[arg(long)]
        supersedes: Option<String>,
    },
    /// Replace a memory note's body (frontmatter, identity and history kept).
    Update {
        /// Vault path of the memory note.
        path: String,
        /// New Markdown body text.
        #[arg(long)]
        content: Option<String>,
        /// Read the new body from this file instead.
        #[arg(long)]
        file: Option<std::path::PathBuf>,
    },
    /// Replace one fact line inside a memory topic note in place (note
    /// identity, other facts and history preserved).
    Correct {
        /// Vault path or node id of the memory note.
        path: String,
        /// Existing fact text to replace; must match exactly one line.
        #[arg(long)]
        fact: String,
        /// Replacement fact text.
        #[arg(long = "new")]
        new_fact: String,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Move one memory note to a lifecycle state.
    Archive {
        /// Vault path of the memory note.
        path: String,
    },
    /// Restore an archived/superseded memory note back to active.
    Restore {
        /// Vault path of the memory note.
        path: String,
    },
    /// Forget one memory note bound to the hash from `show`, or clear every
    /// automatically learned note with `--auto-learned`.
    Forget {
        /// Vault path of the memory note (required unless `--auto-learned`).
        path: Option<String>,
        /// The expected BLAKE3 from `show`.
        #[arg(long = "hash", value_name = "BLAKE3")]
        content_hash: Option<String>,
        /// Forget only this fact line inside a topic note.
        #[arg(long)]
        fact: Option<String>,
        /// Forget every automatically learned note in this identity's scopes;
        /// user-authored notes are kept.
        #[arg(long)]
        auto_learned: bool,
    },
    /// Inspect one memory note's metadata (stable id, scope, state, sources).
    Inspect {
        /// Vault path or node id of the memory note.
        path: String,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Rebuild the derived MindSpace search index from Vault + state.
    Reindex {
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Run one incremental memory Dream consolidation pass, or pause, resume,
    /// cancel or inspect the current pass.
    Dream {
        /// Pause automatic and manual memory Dream passes.
        #[arg(long)]
        pause: bool,
        /// Resume paused memory Dream passes.
        #[arg(long)]
        resume: bool,
        /// Cancel the currently running memory Dream pass.
        #[arg(long)]
        cancel: bool,
        /// Show paused/running/cancel-requested status without running Dream.
        #[arg(long)]
        status: bool,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Promote one or more memory notes into a formal knowledge note; the
    /// source memory notes become archived.
    Promote {
        /// Vault paths or node ids of the memory notes to promote.
        #[arg(required = true)]
        paths: Vec<String>,
        /// Knowledge note title.
        #[arg(long)]
        title: String,
        /// Relative Vault directory for the knowledge note.
        #[arg(long, default_value = "03-Knowledge")]
        directory: String,
        /// Knowledge note body text.
        #[arg(long)]
        content: Option<String>,
        /// Read the knowledge note body from this file instead.
        #[arg(long)]
        file: Option<std::path::PathBuf>,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Preview, apply or roll back migration of legacy `<home>/memory/` data
    /// into Vault Markdown (`06-Memory/`). Legacy files are never modified.
    Migrate {
        /// Read-only discovery and duplicate/conflict report.
        #[arg(long)]
        preview: bool,
        /// Write deterministic Vault memory notes (idempotent).
        #[arg(long)]
        apply: bool,
        /// Forget unchanged notes created by the last migration.
        #[arg(long)]
        rollback: bool,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum BackgroundCommand {
    /// List live tasks owned by the runtime and independent execution host.
    List {
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print a live background task's recent output.
    Logs { task_id: String },
    /// Ask the runtime to stop one background task and its process group.
    Stop { task_id: String },
    /// Inspect and release semantic write reservations the execution host left.
    ///
    /// A reservation exists from admission until the host reports the task's
    /// exit and the runtime settles it. One the host never admitted owns no
    /// process, and no host will ever report its exit — it would block every
    /// future runtime start until it is released.
    Journal {
        #[command(subcommand)]
        command: BackgroundJournalCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum BackgroundJournalCommand {
    /// List reservations that are still pending, with the facts that decide them.
    List {
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Release one reservation the host provably never admitted.
    Abandon { task_id: String },
    /// Move one unreadable reservation record out of the journal.
    ///
    /// The file is preserved under `settlement-quarantine/`, not deleted. Use
    /// this only after confirming the process that the record described is
    /// gone; until then every write remains fail-closed.
    Quarantine { path: PathBuf },
}

#[derive(Debug, Subcommand)]
pub enum NativeCommand {
    /// Probe what this machine can actually do right now.
    ///
    /// Live probe: it does not launch applications, request permission or
    /// send anything.
    Capabilities {
        /// Print the structured report as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Run one deterministic action without a model, daemon or session.
    Action {
        /// Action id: mail.draft.create, mail.send.open_ui, mail.send.submit
        /// or mail.sent.check.
        #[arg(long)]
        action: String,
        /// Optional sender account address. Required for a send that must
        /// come from a specific account; omit to use the mail application's
        /// default account.
        #[arg(long, value_name = "ADDRESS")]
        from: Option<String>,
        /// One plain recipient address.
        #[arg(long)]
        to: String,
        /// Exact subject; line breaks are rejected.
        #[arg(long)]
        subject: String,
        /// Message body, empty when omitted. Not used by mail.sent.check.
        #[arg(long)]
        body: Option<String>,
        /// Read the body from a UTF-8 file instead of --body.
        #[arg(long, value_name = "PATH", conflicts_with = "body")]
        body_file: Option<PathBuf>,
        /// Print the structured outcome as JSON.
        #[arg(long)]
        json: bool,
    },
}

/// What a scheduled slot does when no dispatcher reached it in time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ScheduleMisfire {
    /// Record the slot as missed and do not execute it.
    Skip,
    /// Keep one overdue slot and execute it once on the next wake.
    #[value(name = "run-once")]
    RunOnce,
}

/// Who started one dispatch pass. Recorded with the wake, never treated as
/// execution authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ScheduleSource {
    /// A human ran `leveler schedule dispatch`.
    Manual,
    /// An operating-system registration (launchd, Task Scheduler).
    Os,
    /// The resident `leveler schedule serve` driver.
    Serve,
}

/// How a recurring schedule treats the session across runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ScheduleSessionPolicy {
    /// Reuse one durable session; context accumulates deliberately.
    Continue,
    /// Create a new session for every run; no context is carried over.
    Fresh,
}

/// What to do when a slot becomes due while the previous run is still active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ScheduleOverlap {
    /// Record the slot as skipped. Safe for actions with side effects.
    #[value(name = "skip-if-running")]
    SkipIfRunning,
    /// Keep at most one pending slot; a later wake runs it once.
    #[value(name = "queue-one")]
    QueueOne,
    /// Let runs overlap. Requires a fresh session per run, so each run gets
    /// its own execution context, and a side-effect-free or concurrency-safe
    /// action.
    #[value(name = "allow-concurrent")]
    AllowConcurrent,
}

#[derive(Debug, Subcommand)]
pub enum ScheduleCommand {
    /// Add a user-global scheduled action.
    #[command(group(
        clap::ArgGroup::new("action_kind").required(true).multiple(false)
    ))]
    Add {
        /// Display name.
        #[arg(long)]
        name: String,
        /// Workspace whose runtime executes the action (defaults to the
        /// current repository).
        #[arg(long, value_name = "PATH", conflicts_with = "no_project")]
        workspace: Option<PathBuf>,
        /// Explicitly target the no-project runtime (supported for Bot,
        /// agent and reminder actions).
        #[arg(long = "no-project")]
        no_project: bool,
        /// The exact shell command (a shell action).
        #[arg(long, group = "action_kind")]
        command: Option<String>,
        /// A typed native action id, for example `mail.draft.create`.
        #[arg(long, value_name = "ACTION_ID", group = "action_kind")]
        native_action: Option<String>,
        /// Structured JSON input for --native-action (defaults to `{}`).
        #[arg(long, value_name = "JSON", requires = "native_action")]
        native_input: Option<String>,
        /// The goal submitted to the ordinary agent runtime.
        #[arg(long, value_name = "TEXT", group = "action_kind")]
        agent_goal: Option<String>,
        /// Title of a system reminder. This does not run a shell command.
        #[arg(long, value_name = "TEXT", group = "action_kind")]
        notify_title: Option<String>,
        /// Body of a system reminder. Requires --notify-title.
        #[arg(long, value_name = "TEXT", requires = "notify_title")]
        notify_body: Option<String>,
        /// Recipient of a scheduled email. This freezes a message, not a
        /// shell command.
        #[arg(long, value_name = "ADDRESS", group = "action_kind")]
        email_to: Option<String>,
        /// Sender account address. Required before the schedule can be
        /// authorized; the platform's mail accounts supply it.
        #[arg(long, value_name = "ADDRESS", requires = "email_to")]
        email_from: Option<String>,
        /// Email subject. Omit for no subject.
        #[arg(long, value_name = "TEXT", requires = "email_to")]
        email_subject: Option<String>,
        /// Email body.
        #[arg(long, value_name = "TEXT", requires = "email_to")]
        email_body: Option<String>,
        /// Mail provider id (defaults to this platform's provider).
        #[arg(long, value_name = "PROVIDER", requires = "email_to")]
        email_provider: Option<String>,
        /// Run once at this RFC3339 instant.
        #[arg(
            long,
            value_name = "RFC3339",
            conflicts_with_all = ["every", "daily", "weekly", "cron"]
        )]
        at: Option<String>,
        /// Run every N seconds.
        #[arg(
            long,
            value_name = "SECONDS",
            conflicts_with_all = ["at", "daily", "weekly", "cron"]
        )]
        every: Option<u64>,
        /// Run once per local calendar day at this HH:MM.
        #[arg(
            long,
            value_name = "HH:MM",
            conflicts_with_all = ["at", "every", "weekly", "cron"]
        )]
        daily: Option<String>,
        /// Run on these local weekdays at --local-time: `mon,wed` or `mon-fri`.
        #[arg(
            long,
            value_name = "DAYS",
            requires = "local_time",
            conflicts_with_all = ["at", "every", "daily", "cron"]
        )]
        weekly: Option<String>,
        /// Wall-clock time for --weekly.
        #[arg(long, value_name = "HH:MM", requires = "weekly")]
        local_time: Option<String>,
        /// Five-field cron expression, evaluated in --timezone.
        #[arg(
            long,
            value_name = "CRON",
            conflicts_with_all = ["at", "every", "daily", "weekly"]
        )]
        cron: Option<String>,
        /// IANA timezone for --daily, --weekly or --cron (defaults to the
        /// system zone).
        #[arg(long, value_name = "IANA")]
        timezone: Option<String>,
        /// First instant for --every (defaults to now).
        #[arg(long, value_name = "RFC3339", requires = "every")]
        anchor: Option<String>,
        /// Permission profile the action's session runs under.
        #[arg(long = "permission", value_enum, default_value = "assisted")]
        mode: RunMode,
        /// Model reference for an agent action.
        #[arg(long)]
        model: Option<String>,
        /// Session reuse for an agent or shell action. `allow-concurrent`
        /// requires `fresh`.
        #[arg(long, value_enum, default_value = "continue")]
        session_policy: ScheduleSessionPolicy,
        /// How an overlapping run is handled.
        #[arg(long, value_enum, default_value = "skip-if-running")]
        overlap: ScheduleOverlap,
        /// Persist an explicit unattended grant for this schedule identity.
        /// Without it a native or agent action is refused before it starts.
        #[arg(long)]
        grant_unattended: bool,
        /// Let the unattended grant cover actions with external side effects.
        #[arg(long, requires = "grant_unattended")]
        allow_external_side_effects: bool,
        /// Give up waiting for the action's terminal record after this many
        /// seconds; the run becomes unknown rather than retried.
        #[arg(long, default_value_t = 600)]
        timeout: u64,
        /// What to do with a slot no dispatcher reached in time.
        #[arg(long, value_enum, default_value = "skip")]
        misfire: ScheduleMisfire,
        /// Seconds a due slot may wait for a dispatcher before the misfire
        /// policy applies.
        #[arg(long, default_value_t = 300)]
        misfire_grace: u64,
        /// Print the created definition as JSON.
        #[arg(long)]
        json: bool,
    },
    /// List schedule definitions.
    List {
        /// Print the definitions as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show one definition: action, policy, grant, next occurrence and last run.
    Show {
        /// Definition id.
        id: String,
        /// Print the definition as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Replace fields of an existing definition in place, keeping its id and
    /// run history. Omitted fields keep their stored value.
    #[command(group(
        clap::ArgGroup::new("update_action_kind").multiple(false)
    ))]
    Update {
        /// Definition id.
        id: String,
        /// New display name.
        #[arg(long)]
        name: Option<String>,
        /// New workspace whose runtime executes the action.
        #[arg(long, value_name = "PATH")]
        workspace: Option<PathBuf>,
        /// Replace the action with this exact shell command.
        #[arg(long, group = "update_action_kind")]
        command: Option<String>,
        /// Replace the action with this typed native action id.
        #[arg(long, value_name = "ACTION_ID", group = "update_action_kind")]
        native_action: Option<String>,
        /// Structured JSON input for --native-action (defaults to `{}`).
        #[arg(long, value_name = "JSON", requires = "native_action")]
        native_input: Option<String>,
        /// Replace the action with this goal for the ordinary agent runtime.
        #[arg(long, value_name = "TEXT", group = "update_action_kind")]
        agent_goal: Option<String>,
        /// Replace the action with a system reminder of this title.
        #[arg(long, value_name = "TEXT", group = "update_action_kind")]
        notify_title: Option<String>,
        /// Body for --notify-title.
        #[arg(long, value_name = "TEXT", requires = "notify_title")]
        notify_body: Option<String>,
        /// Replace the action with a scheduled email to this recipient.
        #[arg(long, value_name = "ADDRESS", group = "update_action_kind")]
        email_to: Option<String>,
        /// Sender account address for --email-to.
        #[arg(long, value_name = "ADDRESS", requires = "email_to")]
        email_from: Option<String>,
        /// Email subject for --email-to.
        #[arg(long, value_name = "TEXT", requires = "email_to")]
        email_subject: Option<String>,
        /// Email body for --email-to.
        #[arg(long, value_name = "TEXT", requires = "email_to")]
        email_body: Option<String>,
        /// Mail provider id for --email-to.
        #[arg(long, value_name = "PROVIDER", requires = "email_to")]
        email_provider: Option<String>,
        /// Replace the rule with a one-off at this RFC3339 instant.
        #[arg(
            long,
            value_name = "RFC3339",
            conflicts_with_all = ["every", "daily", "weekly", "cron"]
        )]
        at: Option<String>,
        /// Replace the rule with a run every N seconds.
        #[arg(
            long,
            value_name = "SECONDS",
            conflicts_with_all = ["at", "daily", "weekly", "cron"]
        )]
        every: Option<u64>,
        /// Replace the rule with one run per local calendar day at this HH:MM.
        #[arg(
            long,
            value_name = "HH:MM",
            conflicts_with_all = ["at", "every", "weekly", "cron"]
        )]
        daily: Option<String>,
        /// Replace the rule with runs on these local weekdays at --local-time.
        #[arg(
            long,
            value_name = "DAYS",
            requires = "local_time",
            conflicts_with_all = ["at", "every", "daily", "cron"]
        )]
        weekly: Option<String>,
        /// Wall-clock time for --weekly.
        #[arg(long, value_name = "HH:MM", requires = "weekly")]
        local_time: Option<String>,
        /// Replace the rule with a five-field cron expression.
        #[arg(
            long,
            value_name = "CRON",
            conflicts_with_all = ["at", "every", "daily", "weekly"]
        )]
        cron: Option<String>,
        /// IANA timezone for a new calendar rule.
        #[arg(long, value_name = "IANA")]
        timezone: Option<String>,
        /// First instant for --every (defaults to now).
        #[arg(long, value_name = "RFC3339", requires = "every")]
        anchor: Option<String>,
        /// New permission profile for the action's session.
        #[arg(long = "permission", value_enum)]
        mode: Option<RunMode>,
        /// New model reference for an agent action; an empty value clears it.
        #[arg(long)]
        model: Option<String>,
        /// New session reuse policy.
        #[arg(long, value_enum)]
        session_policy: Option<ScheduleSessionPolicy>,
        /// New overlapping-run policy.
        #[arg(long, value_enum)]
        overlap: Option<ScheduleOverlap>,
        /// New cap on waiting for the action's terminal record, in seconds.
        #[arg(long)]
        timeout: Option<u64>,
        /// New misfire policy.
        #[arg(long, value_enum)]
        misfire: Option<ScheduleMisfire>,
        /// New misfire grace, in seconds.
        #[arg(long)]
        misfire_grace: Option<u64>,
        /// The revision the editor last observed. A mismatch is refused
        /// instead of overwriting a newer definition.
        #[arg(long, value_name = "RFC3339")]
        expected_revision: Option<String>,
        /// Print the updated definition as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Issue an unattended grant for this definition. The grant is bound to
    /// its current action, workspace, permission mode and model; a later edit
    /// to any of those drops it again.
    Grant {
        /// Definition id.
        id: String,
        /// Let the grant cover actions with external side effects.
        #[arg(long)]
        allow_external_side_effects: bool,
        /// Print the updated definition as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show run history, newest first.
    Runs {
        /// Only runs of this definition id.
        #[arg(long)]
        definition: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Print the runs as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Remove a definition and its occurrence/run history. Refused while a
    /// run is active, so a runtime task is never orphaned.
    Remove {
        /// Definition id.
        id: String,
    },
    /// Stop creating future occurrences. An active run is not killed.
    Pause {
        /// Definition id.
        id: String,
    },
    /// Resume future occurrences.
    Resume {
        /// Definition id.
        id: String,
    },
    /// Create one explicit slot and dispatch it now, even while paused.
    RunNow {
        /// Definition id.
        id: String,
        /// Print the resulting run as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Ask the owning dispatcher to cancel this definition's active runs.
    Cancel {
        /// Definition id.
        id: String,
        /// Print the observed result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Revoke the persisted unattended grant. Later runs are refused until a
    /// new grant is created.
    RevokeGrant {
        /// Definition id.
        id: String,
    },
    /// Run one dispatch pass: apply the misfire policy, recover expired
    /// leases, then execute due occurrences. This is the short-lived path an
    /// OS timer invokes. With --occurrence, claim exactly that run-now slot
    /// instead of any due occurrence.
    Dispatch {
        /// Maximum occurrences to execute in this pass.
        #[arg(long, default_value_t = 4)]
        max: usize,
        /// Who started this pass. Recorded with the wake.
        #[arg(long, value_enum, default_value = "manual")]
        source: ScheduleSource,
        /// Execute only this explicit run-now occurrence.
        #[arg(long, value_name = "OCCURRENCE_ID")]
        occurrence: Option<String>,
        /// Observe the explicit occurrence until it has a terminal fact.
        /// Requires --occurrence: a generic pass must not be held by a long
        /// action.
        #[arg(long, requires = "occurrence")]
        follow: bool,
        /// Print the summary as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Stay resident and dispatch due occurrences as they become due. This is
    /// the persistent lightweight scheduler: one process, no second runtime.
    Serve {
        /// Maximum occurrences to execute per pass.
        #[arg(long, default_value_t = 4)]
        max: usize,
        /// Longest sleep between passes, in seconds.
        #[arg(long, default_value_t = 30)]
        poll_secs: u64,
    },
    /// Register this user's OS wakeup for scheduled actions. Opt-in: it is
    /// never enabled by adding a schedule.
    Enable {
        /// Print the observed OS registration as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Check whether this machine can send the given email now: mail
    /// provider, automation permission and sender accounts. Never sends.
    EmailPreflight {
        /// Sender account; omit while choosing one.
        #[arg(long, value_name = "ADDRESS")]
        from: Option<String>,
        /// Recipient address.
        #[arg(long, value_name = "ADDRESS")]
        to: String,
        /// Subject; omit for no subject.
        #[arg(long, value_name = "TEXT")]
        subject: Option<String>,
        /// Body.
        #[arg(long, value_name = "TEXT")]
        body: Option<String>,
        /// Ask the system for Apple Events consent to Mail if it is not
        /// decided yet. This may show a consent prompt.
        #[arg(long)]
        ask: bool,
        /// Print the observed readiness as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Stop the OS wakeup without touching schedule definitions or history.
    Disable {
        /// Print the observed OS registration as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Remove the OS wakeup registration. Schedule data is kept.
    Uninstall {
        /// Print the observed OS registration as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show the OS registration and schedule counts side by side.
    Status {
        /// Print the state as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show dispatch-pass (wake) history, newest first. This is the record of
    /// what each OS wake, manual pass or resident driver observed.
    Wakeups {
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Print the wake history as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Check that schedule data, the OS registration and the executable
    /// agree. Read-only; exits non-zero on a failed check.
    Doctor {
        /// Print the checks as JSON.
        #[arg(long)]
        json: bool,
    },
}

#[cfg(test)]
mod tests {
    #[test]
    fn computer_use_preserves_component_arguments() {
        let cmd = parse(&[
            "leveler",
            "computer-use",
            "call",
            "list_windows",
            r#"{"app":"a b"}"#,
        ]);
        let Command::ComputerUse { args } = cmd.command.unwrap() else {
            panic!()
        };
        assert_eq!(args, ["call", "list_windows", r#"{"app":"a b"}"#]);
    }

    #[test]
    fn background_journal_subcommands_parse() {
        let list =
            super::Cli::try_parse_from(["leveler", "background", "journal", "list", "--json"]);
        assert!(list.is_ok(), "journal list must parse: {list:?}");
        let abandon = super::Cli::try_parse_from([
            "leveler",
            "background",
            "journal",
            "abandon",
            "host-orphan",
        ]);
        assert!(abandon.is_ok(), "journal abandon must parse: {abandon:?}");
    }

    #[test]
    fn execution_host_daemon_accepts_explicit_private_state_directory() {
        let parsed = super::Cli::try_parse_from([
            "leveler",
            "--repo",
            "/tmp/project",
            "execution-host",
            "--state-dir",
            "/tmp/private-home/project/execution-host",
        ]);
        assert!(
            parsed.is_ok(),
            "host launch arguments must parse: {parsed:?}"
        );
    }

    use clap::{CommandFactory, Parser};

    use super::*;

    #[test]
    fn schedule_subcommands_parse() {
        let cli = parse(&[
            "leveler",
            "schedule",
            "add",
            "--name",
            "nightly",
            "--command",
            "printf ok",
            "--every",
            "60",
            "--permission",
            "full-access",
            "--timeout",
            "30",
            "--json",
        ]);
        match cli.command {
            Some(Command::Schedule(ScheduleCommand::Add {
                name,
                command,
                every,
                mode,
                timeout,
                json,
                ..
            })) => {
                assert_eq!(name, "nightly");
                assert_eq!(command.as_deref(), Some("printf ok"));
                assert_eq!(every, Some(60));
                assert!(matches!(mode, RunMode::FullAccess));
                assert_eq!(timeout, 30);
                assert!(json);
            }
            other => panic!("expected Schedule::Add, got {other:?}"),
        }

        assert!(
            Cli::try_parse_from([
                "leveler",
                "schedule",
                "add",
                "--name",
                "x",
                "--command",
                "true",
                "--at",
                "2026-01-01T00:00:00Z",
                "--every",
                "60",
            ])
            .is_err(),
            "--at and --every are mutually exclusive"
        );

        // Exactly one action kind is required, and the kinds are exclusive.
        assert!(
            Cli::try_parse_from([
                "leveler",
                "schedule",
                "add",
                "--name",
                "x",
                "--at",
                "2026-01-01T00:00:00Z",
            ])
            .is_err(),
            "an action kind is required"
        );
        assert!(
            Cli::try_parse_from([
                "leveler",
                "schedule",
                "add",
                "--name",
                "x",
                "--command",
                "true",
                "--agent-goal",
                "do work",
                "--at",
                "2026-01-01T00:00:00Z",
            ])
            .is_err(),
            "two action kinds are refused"
        );
        let native = parse(&[
            "leveler",
            "schedule",
            "add",
            "--name",
            "draft",
            "--native-action",
            "mail.draft.create",
            "--native-input",
            "{\"to\":\"a@example.test\",\"subject\":\"s\",\"body\":\"b\"}",
            "--session-policy",
            "fresh",
            "--overlap",
            "queue-one",
            "--grant-unattended",
            "--allow-external-side-effects",
            "--at",
            "2026-01-01T00:00:00Z",
        ]);
        assert!(
            Cli::try_parse_from([
                "leveler",
                "schedule",
                "add",
                "--name",
                "draft",
                "--native-action",
                "mail.draft.create",
                "--daily",
                "09:00",
                "--session-policy",
                "fresh",
                "--overlap",
                "queue-one",
                "--grant-unattended",
                "--allow-external-side-effects",
                "--at",
                "2026-01-01T00:00:00Z",
            ])
            .is_err(),
            "--daily and --at are mutually exclusive"
        );
        match native.command {
            Some(Command::Schedule(ScheduleCommand::Add {
                native_action,
                session_policy,
                overlap,
                grant_unattended,
                allow_external_side_effects,
                ..
            })) => {
                assert_eq!(native_action.as_deref(), Some("mail.draft.create"));
                assert!(matches!(session_policy, ScheduleSessionPolicy::Fresh));
                assert!(matches!(overlap, ScheduleOverlap::QueueOne));
                assert!(grant_unattended);
                assert!(allow_external_side_effects);
            }
            other => panic!("expected a native Schedule::Add, got {other:?}"),
        }

        let dispatch = parse(&["leveler", "schedule", "dispatch", "--max", "2", "--json"]);
        assert!(matches!(
            dispatch.command,
            Some(Command::Schedule(ScheduleCommand::Dispatch {
                max: 2,
                source: ScheduleSource::Manual,
                occurrence: None,
                follow: false,
                json: true
            }))
        ));

        let scoped = parse(&[
            "leveler",
            "schedule",
            "dispatch",
            "--occurrence",
            "occ-1",
            "--follow",
        ]);
        assert!(matches!(
            scoped.command,
            Some(Command::Schedule(ScheduleCommand::Dispatch {
                occurrence: Some(ref occurrence),
                follow: true,
                ..
            })) if occurrence == "occ-1"
        ));
        assert!(
            Cli::try_parse_from(["leveler", "schedule", "dispatch", "--follow"]).is_err(),
            "--follow without an explicit occurrence must be refused"
        );

        let os_dispatch = parse(&["leveler", "schedule", "dispatch", "--source", "os"]);
        assert!(matches!(
            os_dispatch.command,
            Some(Command::Schedule(ScheduleCommand::Dispatch {
                source: ScheduleSource::Os,
                ..
            }))
        ));

        for argv in [
            vec![
                "leveler",
                "--home",
                "/tmp/leveler home",
                "schedule",
                "dispatch",
                "--source",
                "os",
            ],
            vec![
                "leveler",
                "schedule",
                "dispatch",
                "--source",
                "os",
                "--home",
                "/tmp/leveler home",
            ],
        ] {
            let parsed = parse(&argv);
            assert_eq!(parsed.home, Some(PathBuf::from("/tmp/leveler home")));
            assert!(matches!(
                parsed.command,
                Some(Command::Schedule(ScheduleCommand::Dispatch {
                    source: ScheduleSource::Os,
                    ..
                }))
            ));
        }

        for (name, expected) in [
            ("enable", "enable"),
            ("disable", "disable"),
            ("uninstall", "uninstall"),
            ("status", "status"),
            ("doctor", "doctor"),
        ] {
            let parsed = parse(&["leveler", "schedule", name, "--json"]);
            let matched = matches!(
                parsed.command,
                Some(Command::Schedule(command))
                    if matches!(
                        (name, &command),
                        ("enable", ScheduleCommand::Enable { json: true })
                            | ("disable", ScheduleCommand::Disable { json: true })
                            | ("uninstall", ScheduleCommand::Uninstall { json: true })
                            | ("status", ScheduleCommand::Status { json: true })
                            | ("doctor", ScheduleCommand::Doctor { json: true })
                    )
            );
            assert!(matched, "{expected} must parse");
        }

        let add_misfire = parse(&[
            "leveler",
            "schedule",
            "add",
            "--name",
            "x",
            "--command",
            "true",
            "--at",
            "2026-01-01T00:00:00Z",
            "--misfire",
            "run-once",
            "--misfire-grace",
            "60",
        ]);
        match add_misfire.command {
            Some(Command::Schedule(ScheduleCommand::Add {
                misfire,
                misfire_grace,
                ..
            })) => {
                assert_eq!(misfire, ScheduleMisfire::RunOnce);
                assert_eq!(misfire_grace, 60);
            }
            other => panic!("expected Schedule::Add, got {other:?}"),
        }

        let serve = parse(&["leveler", "schedule", "serve", "--poll-secs", "5"]);
        assert!(matches!(
            serve.command,
            Some(Command::Schedule(ScheduleCommand::Serve {
                max: 4,
                poll_secs: 5,
            }))
        ));

        let runs = parse(&[
            "leveler",
            "schedule",
            "runs",
            "--definition",
            "abc",
            "--limit",
            "3",
            "--json",
        ]);
        assert!(matches!(
            runs.command,
            Some(Command::Schedule(ScheduleCommand::Runs {
                limit: 3,
                json: true,
                ..
            }))
        ));
    }

    #[test]
    fn memory_subcommands_parse_unified_management_surface() {
        let list = parse(&[
            "leveler",
            "memory",
            "list",
            "--scope",
            "project",
            "--state",
            "active",
            "--category",
            "preferences",
            "--json",
        ]);
        assert!(matches!(
            list.command,
            Some(Command::Memory(MemoryCommand::List {
                scope: Some(_),
                state: Some(_),
                category: Some(_),
                json: true
            }))
        ));
        let remember = parse(&[
            "leveler",
            "memory",
            "remember",
            "use Rust",
            "--scope",
            "global",
            "--category",
            "preferences",
        ]);
        assert!(matches!(
            remember.command,
            Some(Command::Memory(MemoryCommand::Remember { .. }))
        ));
        let forget = parse(&[
            "leveler",
            "memory",
            "forget",
            "06-Memory/Preferences/x.md",
            "--hash",
            "abc",
        ]);
        assert!(matches!(
            forget.command,
            Some(Command::Memory(MemoryCommand::Forget { fact: None, .. }))
        ));
        assert!(Cli::try_parse_from(["leveler", "memory", "bogus"]).is_err());
    }

    #[test]
    fn retired_web_subcommand_is_rejected() {
        assert!(Cli::try_parse_from(["leveler", "web"]).is_err());
    }

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(args).expect("args must parse")
    }

    #[test]
    fn no_subcommand_defaults_to_tui() {
        let cli = parse(&["leveler"]);
        assert!(cli.command.is_none());
        assert_eq!(cli.verbose, 0);
    }

    #[test]
    fn run_parses_task_and_workflow_flags() {
        let cli = parse(&[
            "leveler",
            "run",
            "fix the bug",
            "--model",
            "deepseek/v4",
            "--commit",
            "--push",
            "--pr",
            "--branch",
            "fix/bug",
            "--parallel",
            "3",
        ]);
        match cli.command {
            Some(Command::Run {
                task,
                model,
                commit,
                push,
                pr,
                branch,
                parallel,
                ..
            }) => {
                assert_eq!(task.as_deref(), Some("fix the bug"));
                assert_eq!(model.as_deref(), Some("deepseek/v4"));
                assert!(commit && push && pr);
                assert_eq!(branch.as_deref(), Some("fix/bug"));
                assert_eq!(parallel, 3);
            }
            other => panic!("expected Run, got {other:?}"),
        }
    }

    #[test]
    fn global_flags_apply_after_subcommand() {
        let cli = parse(&["leveler", "doctor", "--repo", "/tmp/x", "-vv"]);
        assert!(matches!(cli.command, Some(Command::Doctor { json: false })));
        let json = parse(&["leveler", "doctor", "--json"]);
        assert!(matches!(json.command, Some(Command::Doctor { json: true })));
        assert_eq!(cli.repo.as_deref(), Some(std::path::Path::new("/tmp/x")));
        assert_eq!(cli.verbose, 2);
    }

    #[test]
    fn help_and_shell_completions_do_not_advertise_retired_work_mode() {
        let mut command = Cli::command();
        let run = command.find_subcommand_mut("run").unwrap();
        assert!(!run.render_long_help().to_string().contains("--work-mode"));
        for shell in [
            clap_complete::Shell::Bash,
            clap_complete::Shell::Zsh,
            clap_complete::Shell::Fish,
            clap_complete::Shell::PowerShell,
        ] {
            let mut script = Vec::new();
            clap_complete::generate(shell, &mut Cli::command(), "leveler", &mut script);
            assert!(!String::from_utf8(script).unwrap().contains("--work-mode"));
        }
    }

    #[test]
    fn retired_work_mode_is_not_a_cli_option() {
        let error = Cli::try_parse_from(["leveler", "run", "fix it", "--work-mode", "balanced"])
            .expect_err("there is a single product tool-surface policy");
        assert_eq!(error.kind(), clap::error::ErrorKind::UnknownArgument);
    }

    #[test]
    fn run_parses_collaboration_axis() {
        let cli = parse(&[
            "leveler",
            "run",
            "plan the feature",
            "--collaboration",
            "plan",
        ]);
        match cli.command {
            Some(Command::Run { collaboration, .. }) => {
                assert_eq!(collaboration, "plan");
            }
            other => panic!("expected Run, got {other:?}"),
        }
    }

    #[test]
    fn run_parses_task_file_and_approval_channel() {
        let cli = parse(&[
            "leveler",
            "run",
            "--task-file",
            "/tmp/task.md",
            "--approval-channel",
            "jsonl",
        ]);
        match cli.command {
            Some(Command::Run {
                task,
                task_file,
                approval_channel,
                ..
            }) => {
                assert!(task.is_none());
                assert_eq!(task_file, Some(std::path::PathBuf::from("/tmp/task.md")));
                assert_eq!(approval_channel.as_deref(), Some("jsonl"));
            }
            other => panic!("expected Run, got {other:?}"),
        }
    }

    #[test]
    fn task_file_conflicts_with_positional_task() {
        let error =
            Cli::try_parse_from(["leveler", "run", "inline", "--task-file", "/tmp/task.md"])
                .expect_err("a task must come from either argv or --task-file");
        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
    }

    /// An unstated axis is a conversation. Driving a task to a durable goal is
    /// a user decision, so `leveler run --collaboration goal` is how it is
    /// stated; the default must not state it for the user.
    #[test]
    fn run_defaults_to_chat_collaboration() {
        let cli = parse(&["leveler", "run", "fix it"]);
        match cli.command {
            Some(Command::Run { collaboration, .. }) => {
                assert_eq!(collaboration, "chat");
            }
            other => panic!("expected Run, got {other:?}"),
        }
    }

    #[test]
    fn run_parses_the_model_step_ceiling_under_both_spellings() {
        let cli = Cli::parse_from(["leveler", "run", "fix it", "--max-model-steps", "40"]);
        match cli.command {
            Some(Command::Run {
                max_model_steps, ..
            }) => assert_eq!(max_model_steps, Some(40)),
            other => panic!("unexpected: {other:?}"),
        }
        // The pre-rename spelling stays a working alias with the same meaning.
        let cli = Cli::parse_from(["leveler", "run", "fix it", "--max-rounds", "40"]);
        match cli.command {
            Some(Command::Run {
                max_model_steps, ..
            }) => assert_eq!(max_model_steps, Some(40)),
            other => panic!("unexpected: {other:?}"),
        }
        let cli = Cli::parse_from(["leveler", "run", "fix it"]);
        match cli.command {
            Some(Command::Run {
                max_model_steps, ..
            }) => assert_eq!(max_model_steps, None),
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn mcp_add_takes_command_after_double_dash_and_env_pairs() {
        let cli = parse(&[
            "leveler",
            "mcp",
            "add",
            "fs",
            "--env",
            "TOKEN=abc",
            "--",
            "npx",
            "-y",
            "server",
        ]);
        match cli.command {
            Some(Command::Mcp(McpCommand::Add {
                name,
                env,
                command,
                url,
                header,
                bearer_env,
            })) => {
                assert_eq!(name, "fs");
                assert_eq!(env, vec![("TOKEN".to_string(), "abc".to_string())]);
                assert_eq!(command, vec!["npx", "-y", "server"]);
                assert!(url.is_none());
                assert!(header.is_empty());
                assert!(bearer_env.is_none());
            }
            other => panic!("expected Mcp Add, got {other:?}"),
        }
    }

    #[test]
    fn mcp_add_rejects_malformed_env() {
        let err = Cli::try_parse_from([
            "leveler",
            "mcp",
            "add",
            "fs",
            "--env",
            "no-equals",
            "--",
            "x",
        ]);
        assert!(err.is_err(), "KEY=VALUE validation must reject `no-equals`");
    }

    #[test]
    fn run_rejects_unknown_mode() {
        let err = Cli::try_parse_from(["leveler", "run", "t", "--permission", "nope"]);
        assert!(err.is_err());
    }

    #[test]
    fn plan_and_discuss_are_not_product_subcommands() {
        // Multi-phase orchestrate stack removed: these must not parse as top-level
        // commands (they used to be frozen product surface in STABILITY drafts).
        assert!(
            Cli::try_parse_from(["leveler", "plan", "do something"]).is_err(),
            "plan must not be a subcommand"
        );
        assert!(
            Cli::try_parse_from(["leveler", "discuss", "topic"]).is_err(),
            "discuss must not be a subcommand"
        );
    }

    #[test]
    fn eval_run_parses_json_out_and_direct() {
        let cli = parse(&[
            "leveler",
            "eval",
            "run",
            "--model",
            "deepseek/v4",
            "--cases",
            "/tmp/dogfood/cases",
            "--direct",
            "--repetitions",
            "3",
            "--json-out",
            "/tmp/dogfood/run.json",
        ]);
        match cli.command {
            Some(Command::Eval(EvalCommand::Run {
                model,
                cases,
                direct,
                no_verify_gate,
                repetitions,
                json_out,
            })) => {
                assert!(!no_verify_gate, "the ablation is opt-in");
                assert_eq!(model.as_deref(), Some("deepseek/v4"));
                assert_eq!(cases, PathBuf::from("/tmp/dogfood/cases"));
                assert!(direct);
                assert_eq!(repetitions, 3);
                assert_eq!(
                    json_out.as_deref(),
                    Some(std::path::Path::new("/tmp/dogfood/run.json"))
                );
            }
            other => panic!("expected Eval Run, got {other:?}"),
        }
    }

    #[test]
    fn eval_compare_parses_json_out() {
        let cli = parse(&[
            "leveler",
            "eval",
            "compare",
            "model-a",
            "model-b",
            "--cases",
            "/tmp/dogfood/cases",
            "--repetitions",
            "2",
            "--json-out",
            "out.json",
        ]);
        match cli.command {
            Some(Command::Eval(EvalCommand::Compare {
                model_a,
                model_b,
                cases,
                repetitions,
                json_out,
            })) => {
                assert_eq!(model_a, "model-a");
                assert_eq!(model_b, "model-b");
                assert_eq!(cases, PathBuf::from("/tmp/dogfood/cases"));
                assert_eq!(repetitions, 2);
                assert_eq!(json_out.as_deref(), Some(std::path::Path::new("out.json")));
            }
            other => panic!("expected Eval Compare, got {other:?}"),
        }
    }

    #[test]
    fn eval_case_commands_require_explicit_cases() {
        assert!(Cli::try_parse_from(["leveler", "eval", "run"]).is_err());
        assert!(Cli::try_parse_from(["leveler", "eval", "compare", "model-a", "model-b"]).is_err());
        assert!(
            Cli::try_parse_from(["leveler", "eval", "ablate", "investigation_batching"]).is_err()
        );
        assert!(Cli::try_parse_from(["leveler", "eval", "trend"]).is_err());
    }

    #[test]
    fn repository_owned_eval_entrypoints_are_removed() {
        for command in ["quick", "daily", "release", "adoption-micro"] {
            assert!(
                Cli::try_parse_from(["leveler", "eval", command]).is_err(),
                "{command} must not remain as a built-in eval entrypoint"
            );
        }
        assert!(
            Cli::try_parse_from([
                "leveler",
                "eval",
                "run",
                "--suite",
                "adoption",
                "--experiment",
                "baseline",
            ])
            .is_err(),
            "framework runs belong to the external dogfood project"
        );
    }

    #[test]
    fn tui_parses_auto_approve_for_unattended_interactive() {
        let cli = parse(&[
            "leveler",
            "tui",
            "--model",
            "deepseek/v4",
            "--permission",
            "assisted",
            "--auto-approve",
            "--in-process",
        ]);
        match cli.command {
            Some(Command::Tui {
                model,
                mode,
                permission_contract: _,
                auto_approve,
                in_process,
                socket,
                session,
                no_workspace,
            }) => {
                assert!(!no_workspace);
                assert_eq!(model.as_deref(), Some("deepseek/v4"));
                assert!(matches!(mode, Some(RunMode::Assisted)));
                assert!(auto_approve);
                assert!(in_process);
                assert!(socket.is_none());
                assert!(session.is_none());
            }
            other => panic!("expected Tui, got {other:?}"),
        }
    }

    #[test]
    fn serve_parses_local_runtime_options() {
        let cli = parse(&[
            "leveler",
            "serve",
            "--model",
            "deepseek/v4",
            "--permission",
            "full-access",
            "--deny-network",
            "--socket",
            "/tmp/leveler.sock",
        ]);
        match cli.command {
            Some(Command::Serve {
                no_workspace,
                model,
                mode,
                auto_approve,
                deny_network,
                socket,
                tcp,
                ready_json,
            }) => {
                assert!(!no_workspace);
                assert_eq!(model.as_deref(), Some("deepseek/v4"));
                assert!(matches!(mode, Some(RunMode::FullAccess)));
                assert!(!auto_approve);
                assert!(deny_network);
                assert_eq!(socket, Some(PathBuf::from("/tmp/leveler.sock")));
                assert!(tcp.is_none(), "no --tcp given → Unix-only daemon");
                assert!(ready_json.is_none());
            }
            other => panic!("expected Serve, got {other:?}"),
        }
    }

    /// PR 6: the flag says what it does. The old spelling keeps working for
    /// scripts that still pass it.
    #[test]
    fn deny_network_flag_and_its_legacy_sandbox_alias_both_parse() {
        for flag in ["--deny-network", "--sandbox"] {
            let cli = parse(&["leveler", "run", "do it", flag]);
            match cli.command {
                Some(Command::Run { deny_network, .. }) => assert!(deny_network, "{flag}"),
                other => panic!("expected Run, got {other:?}"),
            }
        }
    }

    #[test]
    fn serve_parses_tcp_and_ready_json() {
        let cli = parse(&[
            "leveler",
            "serve",
            "--tcp",
            "127.0.0.1:0",
            "--ready-json",
            "/tmp/leveler-ready.json",
        ]);
        match cli.command {
            Some(Command::Serve {
                tcp, ready_json, ..
            }) => {
                assert_eq!(tcp, Some("127.0.0.1:0".parse().unwrap()));
                assert_eq!(ready_json, Some(PathBuf::from("/tmp/leveler-ready.json")));
            }
            other => panic!("expected Serve, got {other:?}"),
        }
    }

    #[test]
    fn resume_parses_optional_id() {
        let with_id = parse(&["leveler", "resume", "sess-42"]);
        match with_id.command {
            Some(Command::Resume { id }) => assert_eq!(id.as_deref(), Some("sess-42")),
            other => panic!("expected Resume, got {other:?}"),
        }
        let no_id = parse(&["leveler", "resume"]);
        match no_id.command {
            Some(Command::Resume { id }) => assert_eq!(id, None),
            other => panic!("expected Resume, got {other:?}"),
        }
    }

    #[test]
    fn run_parses_resume_id() {
        let cli = parse(&["leveler", "run", "--resume", "sess-9"]);
        match cli.command {
            Some(Command::Run { task, resume, .. }) => {
                assert_eq!(task, None);
                assert_eq!(resume.as_deref(), Some("sess-9"));
            }
            other => panic!("expected Run, got {other:?}"),
        }
    }

    #[test]
    fn background_parses_list_logs_and_stop() {
        assert!(matches!(
            parse(&["leveler", "background", "list"]).command,
            Some(Command::Background(BackgroundCommand::List { .. }))
        ));
        assert!(matches!(
            parse(&["leveler", "background", "logs", "bg-1"]).command,
            Some(Command::Background(BackgroundCommand::Logs { task_id })) if task_id == "bg-1"
        ));
        assert!(matches!(
            parse(&["leveler", "background", "stop", "bg-1"]).command,
            Some(Command::Background(BackgroundCommand::Stop { task_id })) if task_id == "bg-1"
        ));
    }

    #[test]
    fn tui_parses_session_id() {
        let cli = parse(&[
            "leveler",
            "tui",
            "--session",
            "79c12757-d3ad-4899-ab90-52a4997b8832",
        ]);
        match cli.command {
            Some(Command::Tui { session, .. }) => {
                assert_eq!(
                    session.as_deref(),
                    Some("79c12757-d3ad-4899-ab90-52a4997b8832")
                );
            }
            other => panic!("expected Tui, got {other:?}"),
        }
    }

    /// `--permission` absence and an explicit value must be distinguishable.
    /// A defaulted flag was silently overwriting a resumed session's persisted
    /// mode; `None` is "absent", `Some(..)` is an explicit override.
    #[test]
    fn permission_flag_absence_is_distinguishable_from_an_explicit_value() {
        match parse(&["leveler", "tui", "--session", "s1"]).command {
            Some(Command::Tui { mode, .. }) => {
                assert!(mode.is_none(), "absence must be None, never a default")
            }
            other => panic!("expected Tui, got {other:?}"),
        }
        match parse(&[
            "leveler",
            "tui",
            "--session",
            "s1",
            "--permission",
            "full-access",
        ])
        .command
        {
            Some(Command::Tui { mode, .. }) => {
                assert!(matches!(mode, Some(RunMode::FullAccess)))
            }
            other => panic!("expected Tui, got {other:?}"),
        }
        match parse(&["leveler", "run", "--resume", "s1"]).command {
            Some(Command::Run { mode, .. }) => assert!(mode.is_none()),
            other => panic!("expected Run, got {other:?}"),
        }
        match parse(&[
            "leveler",
            "run",
            "--resume",
            "s1",
            "--permission",
            "assisted",
        ])
        .command
        {
            Some(Command::Run { mode, .. }) => {
                assert!(matches!(mode, Some(RunMode::Assisted)))
            }
            other => panic!("expected Run, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod native_command_tests {
    use clap::Parser;

    #[test]
    fn native_capabilities_and_action_parse() {
        let capabilities =
            super::Cli::try_parse_from(["leveler", "native", "capabilities", "--json"]);
        assert!(capabilities.is_ok(), "{capabilities:?}");
        let action = super::Cli::try_parse_from([
            "leveler",
            "native",
            "action",
            "--action",
            "mail.send.submit",
            "--to",
            "controlled@example.test",
            "--subject",
            "hello",
            "--body",
            "world",
            "--json",
        ]);
        assert!(action.is_ok(), "{action:?}");
        let conflict = super::Cli::try_parse_from([
            "leveler",
            "native",
            "action",
            "--action",
            "mail.send.submit",
            "--to",
            "controlled@example.test",
            "--subject",
            "hello",
            "--body",
            "world",
            "--body-file",
            "body.txt",
        ]);
        assert!(conflict.is_err(), "body and body-file must conflict");
    }
}

#[cfg(test)]
mod browser_profile_command_tests {
    use clap::Parser;

    #[test]
    fn update_and_legacy_naming_parse() {
        let update = super::Cli::try_parse_from([
            "leveler",
            "browser",
            "profiles",
            "update",
            "Personal",
            "--name",
            "Personal QA",
            "--mode",
            "headed",
            "--browser",
            "chrome",
            "--agent-accessible",
            "false",
            "--json",
        ]);
        assert!(update.is_ok(), "{update:?}");
        let legacy = super::Cli::try_parse_from([
            "leveler",
            "browser",
            "profiles",
            "enable-legacy",
            "--project",
            "-demo",
            "--name",
            "Legacy Demo",
            "--browser",
            "chrome",
        ]);
        assert!(legacy.is_ok(), "{legacy:?}");
    }
}

#[cfg(test)]
mod bot_thinking_command_tests {
    use clap::Parser;

    use super::{BotCommand, Cli, Command};

    fn bot(args: &[&str]) -> BotCommand {
        let mut argv = vec!["leveler", "bot"];
        argv.extend_from_slice(args);
        let cli = Cli::try_parse_from(argv).expect("bot invocation must parse");
        match cli.command {
            Some(Command::Bot(command)) => command,
            other => panic!("expected Bot command, got {other:?}"),
        }
    }

    #[test]
    fn create_thinking_is_optional_and_explicit_values_are_preserved() {
        match bot(&["create", "Helper"]) {
            BotCommand::Create {
                model, thinking, ..
            } => {
                assert!(model.is_none(), "omitted model follows the default");
                assert!(thinking.is_none(), "omitted thinking follows the default");
            }
            other => panic!("expected Bot::Create, got {other:?}"),
        }
        match bot(&["create", "Helper", "--thinking", "auto"]) {
            BotCommand::Create { thinking, .. } => {
                assert_eq!(thinking.as_deref(), Some("auto"));
            }
            other => panic!("expected Bot::Create, got {other:?}"),
        }
    }

    #[test]
    fn update_omits_or_sets_and_clears_thinking_explicitly() {
        match bot(&["update", "Helper", "--name", "Renamed"]) {
            BotCommand::Update {
                name,
                model,
                thinking,
                clear_model,
                clear_thinking,
                ..
            } => {
                assert_eq!(name.as_deref(), Some("Renamed"));
                assert!(model.is_none() && !clear_model);
                assert!(
                    thinking.is_none() && !clear_thinking,
                    "changing unrelated fields must leave thinking alone"
                );
            }
            other => panic!("expected Bot::Update, got {other:?}"),
        }
        match bot(&["update", "Helper", "--thinking", "off", "--clear-model"]) {
            BotCommand::Update {
                thinking,
                clear_model,
                clear_thinking,
                ..
            } => {
                assert_eq!(thinking.as_deref(), Some("off"));
                assert!(clear_model && !clear_thinking);
            }
            other => panic!("expected Bot::Update, got {other:?}"),
        }
        match bot(&["update", "Helper", "--clear-thinking"]) {
            BotCommand::Update {
                thinking,
                clear_thinking,
                ..
            } => {
                assert!(thinking.is_none() && clear_thinking);
            }
            other => panic!("expected Bot::Update, got {other:?}"),
        }
    }
}

// The nested clap subcommand payloads make this enum large; it exists only as
// a parsed CLI tree value and is never stored or moved in hot paths.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Subcommand)]
pub enum BotCommand {
    /// Manage global groups. Members are persistent Bot IDs; open a conversation per project or projectless context.
    Group {
        #[command(subcommand)]
        command: BotGroupCommand,
    },
    /// List persistent Bots and their current Runtime state.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Create a persistent Bot. Omitted options receive safe defaults.
    Create {
        /// Display name (not the persistent identity).
        name: String,
        /// Responsibility summary.
        #[arg(long, default_value = "")]
        description: String,
        /// Read initial SOUL.md content from a file.
        #[arg(long, value_name = "PATH")]
        soul_file: Option<PathBuf>,
        /// Explicit model reference; omitted follows the configured default.
        #[arg(long)]
        model: Option<String>,
        /// Explicit Thinking Level (auto, off, minimal, low, medium, high, max);
        /// omitted follows the configured default.
        #[arg(long, value_name = "LEVEL")]
        thinking: Option<String>,
        /// Default project for new sessions (alias --project; optional).
        #[arg(
            long,
            visible_alias = "project",
            value_name = "PATH",
            conflicts_with = "no_project"
        )]
        workspace: Option<PathBuf>,
        /// Create a projectless Bot with no default project.
        #[arg(long = "no-project")]
        no_project: bool,
        /// Permission ceiling for this Bot (default request-approval).
        #[arg(long, visible_alias = "permission", value_enum)]
        mode: Option<RunMode>,
        #[arg(long)]
        json: bool,
        /// Stable id for retrying this command after a lost response.
        #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
        request_id: Option<String>,
    },
    /// Show one Bot by id or exact name.
    Show {
        bot: String,
        #[arg(long)]
        json: bool,
    },
    /// Replace a Bot's configuration under its observed version.
    Update {
        bot: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        model: Option<String>,
        /// Clear the explicit model (follow the configured default).
        #[arg(long = "clear-model")]
        clear_model: bool,
        /// Set the Bot's Thinking Level (auto, off, minimal, low, medium, high,
        /// max). Omitted keeps the current value.
        #[arg(long, value_name = "LEVEL")]
        thinking: Option<String>,
        /// Clear the Bot's Thinking override (follow the configured default).
        #[arg(long = "clear-thinking")]
        clear_thinking: bool,
        /// Set the default project for new sessions (alias --project; does not
        /// change existing sessions, tasks or automations).
        #[arg(long, visible_alias = "project", value_name = "PATH", conflicts_with_all = ["clear_default_workspace"])]
        workspace: Option<PathBuf>,
        /// Clear the default project (new sessions become projectless).
        #[arg(long = "clear-default-workspace")]
        clear_default_workspace: bool,
        #[arg(long, visible_alias = "permission", value_enum)]
        mode: Option<RunMode>,
        /// Required observed config version for optimistic concurrency.
        #[arg(long = "expected-version")]
        expected_version: Option<u64>,
        #[arg(long)]
        json: bool,
    },
    /// Inspect or replace a Bot's SOUL.md identity authority.
    Soul {
        #[command(subcommand)]
        command: BotSoulCommand,
    },
    /// Open the Bot conversation in the interactive TUI (Home by default).
    Chat {
        bot: String,
        /// Create a fresh independent Bot session.
        #[arg(long)]
        new: bool,
        /// Open a specific existing Bot session.
        #[arg(long, value_name = "ID")]
        session: Option<String>,
        /// Explicit project execution context for a new Bot session.
        #[arg(long = "project", value_name = "PATH", conflicts_with_all = ["no_project", "managed_base", "session"])]
        project: Option<PathBuf>,
        /// Explicit projectless execution context for a new Bot session.
        #[arg(long = "no-project", conflicts_with_all = ["project", "managed_base"])]
        no_project: bool,
        /// Explicit human-selected managed session directory base (no-project runtime).
        #[arg(long = "managed-base", value_name = "PATH")]
        managed_base: Option<PathBuf>,
    },
    /// Open a specific Bot session in the interactive TUI.
    Open {
        bot: String,
        #[arg(long, value_name = "ID")]
        session: String,
    },
    /// List a Bot's linked Runtime sessions (newest first).
    Sessions {
        bot: String,
        #[arg(long)]
        json: bool,
    },
    /// Block new execution requests for a Bot. A running turn continues unless --cancel.
    Pause {
        bot: String,
        /// Explicitly cancel active Bot turns as part of pausing.
        #[arg(long)]
        cancel: bool,
        #[arg(long)]
        json: bool,
    },
    /// Resume a paused or archived Bot.
    Resume {
        bot: String,
        #[arg(long)]
        json: bool,
    },
    /// Archive a Bot as preserved history (no running or pending work allowed).
    Archive {
        bot: String,
        #[arg(long)]
        json: bool,
    },
    /// Delete a Bot record and its SOUL, preserving all session history and shared knowledge.
    Delete {
        bot: String,
        /// Confirm the destructive Bot record deletion.
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
    /// Show pending and recently settled approvals/questions for a Bot.
    Pending {
        bot: String,
        #[arg(long)]
        json: bool,
    },
    /// Contribute a note to the shared MindSpace under the Bot's principal and write scope.
    Remember {
        bot: String,
        content: String,
        #[arg(long)]
        json: bool,
    },
    /// Manage this Bot's persistent business tasks.
    Task {
        #[command(subcommand)]
        command: BotTaskCommand,
    },
    /// Manage this Bot's persistent Workers (independent root sessions).
    Worker {
        #[command(subcommand)]
        command: BotWorkerCommand,
    },
    /// Manage this Bot's automation rules, runs and event inbox.
    Automation {
        #[command(subcommand)]
        command: BotAutomationCommand,
    },
}

/// R3 Bot automation management (`leveler bot automation ...`).
#[derive(Debug, Subcommand)]
pub enum BotAutomationCommand {
    /// List a Bot's automation rules.
    List {
        bot: String,
        #[arg(long)]
        json: bool,
    },
    /// Show one automation rule by id or exact name.
    Show {
        bot: String,
        automation: String,
        #[arg(long)]
        json: bool,
    },
    /// Create an automation rule with a schedule trigger or an event trigger.
    Create {
        bot: String,
        /// Require the config_version reviewed with 'bot show --json'.
        /// Grants default to the version observed when this command starts.
        #[arg(long)]
        expected_bot_version: Option<u64>,
        /// Fixed project target for this rule (default: Bot's default project, else projectless).
        #[arg(
            long = "project",
            visible_alias = "target-project",
            value_name = "PATH",
            conflicts_with = "no_project"
        )]
        project: Option<PathBuf>,
        /// Fixed projectless target for this rule (Event or schedule when supported).
        #[arg(long = "no-project")]
        no_project: bool,
        #[arg(long)]
        name: String,
        #[arg(long, default_value = "")]
        description: String,
        #[arg(long)]
        prompt: Option<String>,
        #[arg(long = "prompt-file", value_name = "PATH")]
        prompt_file: Option<PathBuf>,
        #[arg(long = "task-title")]
        task_title: Option<String>,
        /// The run does not create a BotTask.
        #[arg(long = "no-task")]
        no_task: bool,
        /// Schedule: run once at this RFC3339 instant.
        #[arg(long)]
        once: Option<String>,
        /// Schedule: run every N seconds.
        #[arg(long = "every-secs")]
        every_secs: Option<u64>,
        /// Schedule: run daily at HH:MM.
        #[arg(long)]
        daily: Option<String>,
        /// Schedule: weekdays expression for a weekly rule (e.g. `mon-fri`).
        #[arg(long)]
        weekly: Option<String>,
        /// Schedule: local wall-clock time HH:MM (for --weekly).
        #[arg(long, value_name = "HH:MM")]
        time: Option<String>,
        /// Schedule: IANA timezone for a calendar/all trigger.
        #[arg(long)]
        timezone: Option<String>,
        /// Schedule: five-field cron expression.
        #[arg(long)]
        cron: Option<String>,
        /// Event: event kind to subscribe to (repeatable). One of
        /// worker_terminal, worker_waiting_user, task_state_changed,
        /// interaction_resolved, automation_run_terminal.
        #[arg(long = "on", value_name = "EVENT_KIND")]
        on: Vec<String>,
        /// Event filter: BotTask state (with task_state_changed; repeatable).
        #[arg(long = "task-state", value_name = "STATE")]
        task_states: Vec<String>,
        /// Event filter: Worker state (with worker_terminal; repeatable).
        #[arg(long = "worker-state", value_name = "STATE")]
        worker_states: Vec<String>,
        /// Event filter: interaction kind (repeatable).
        #[arg(long = "interaction-kind", value_name = "KIND")]
        interaction_kinds: Vec<String>,
        /// Event filter: interaction state (repeatable).
        #[arg(long = "interaction-state", value_name = "STATE")]
        interaction_states: Vec<String>,
        #[arg(long = "max-duration-secs")]
        max_duration_secs: Option<u64>,
        #[arg(long = "max-model-requests")]
        max_model_requests: Option<u32>,
        #[arg(long = "max-model-tokens")]
        max_model_tokens: Option<u64>,
        /// Create the rule disabled.
        #[arg(long)]
        disabled: bool,
        /// Explicitly authorize unattended execution (required for a schedule trigger).
        #[arg(long = "grant-unattended")]
        grant_unattended: bool,
        /// Also authorize actions with effects outside the workspace (required
        /// together with --grant-unattended for a Bot automation).
        #[arg(long = "allow-external-side-effects")]
        allow_external_side_effects: bool,
        #[arg(long)]
        json: bool,
        /// Stable id for retrying this command after a lost response.
        #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
        request_id: Option<String>,
    },
    /// Update an automation rule under its observed version.
    Update {
        bot: String,
        /// Require the config_version reviewed with 'bot show --json'.
        /// Grants default to the version observed when this command starts.
        #[arg(long)]
        expected_bot_version: Option<u64>,
        automation: String,
        #[arg(long = "expected-version")]
        expected_version: Option<u64>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        prompt: Option<String>,
        #[arg(long = "prompt-file", value_name = "PATH")]
        prompt_file: Option<PathBuf>,
        #[arg(long = "task-title")]
        task_title: Option<String>,
        #[arg(long = "no-task")]
        no_task: bool,
        #[arg(long)]
        once: Option<String>,
        #[arg(long = "every-secs")]
        every_secs: Option<u64>,
        #[arg(long)]
        daily: Option<String>,
        #[arg(long)]
        weekly: Option<String>,
        #[arg(long, value_name = "HH:MM")]
        time: Option<String>,
        #[arg(long)]
        timezone: Option<String>,
        #[arg(long)]
        cron: Option<String>,
        #[arg(long = "on", value_name = "EVENT_KIND")]
        on: Vec<String>,
        #[arg(long = "task-state", value_name = "STATE")]
        task_states: Vec<String>,
        #[arg(long = "worker-state", value_name = "STATE")]
        worker_states: Vec<String>,
        #[arg(long = "interaction-kind", value_name = "KIND")]
        interaction_kinds: Vec<String>,
        #[arg(long = "interaction-state", value_name = "STATE")]
        interaction_states: Vec<String>,
        #[arg(long = "max-duration-secs")]
        max_duration_secs: Option<u64>,
        #[arg(long = "max-model-requests")]
        max_model_requests: Option<u32>,
        #[arg(long = "max-model-tokens")]
        max_model_tokens: Option<u64>,
        #[arg(long)]
        enable: bool,
        #[arg(long)]
        disable: bool,
        /// Re-issue the unattended grant for the updated rule.
        #[arg(long = "grant-unattended")]
        grant_unattended: bool,
        /// Required together with --grant-unattended.
        #[arg(long = "allow-external-side-effects")]
        allow_external_side_effects: bool,
        /// Remove the unattended grant from the linked schedule.
        #[arg(long = "revoke-grant")]
        revoke_grant: bool,
        #[arg(long)]
        json: bool,
    },
    /// Enable a rule's triggers (requires a valid grant for schedule rules).
    Enable {
        bot: String,
        automation: String,
        #[arg(long = "expected-version")]
        expected_version: Option<u64>,
        #[arg(long)]
        json: bool,
    },
    /// Pause a rule's triggers.
    Disable {
        bot: String,
        automation: String,
        #[arg(long = "expected-version")]
        expected_version: Option<u64>,
        #[arg(long)]
        json: bool,
    },
    /// Authorize unattended schedule execution for a rule.
    Grant {
        bot: String,
        /// Require the config_version reviewed with 'bot show --json'.
        /// Grants default to the version observed when this command starts.
        #[arg(long)]
        expected_bot_version: Option<u64>,
        automation: String,
        /// Explicit acknowledgment that the Bot turn can act outside the workspace.
        #[arg(long = "allow-external-side-effects")]
        allow_external_side_effects: bool,
        #[arg(long)]
        json: bool,
    },
    /// Delete a rule. Run history and linked BotTasks stay as history.
    Delete {
        bot: String,
        automation: String,
        #[arg(long = "expected-version")]
        expected_version: Option<u64>,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
    /// Trigger a rule now as a trusted local user (manual, idempotent per request id).
    Trigger {
        bot: String,
        automation: String,
        /// Stable idempotency key for this manual trigger.
        #[arg(long = "request-id")]
        request_id: Option<String>,
        /// Wait until the run reaches a terminal state.
        #[arg(long)]
        wait: bool,
        #[arg(long = "timeout-secs", default_value_t = 600)]
        timeout_secs: u64,
        #[arg(long)]
        json: bool,
    },
    /// List recent automation runs.
    Runs {
        bot: String,
        #[arg(long)]
        automation: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: u32,
        #[arg(long)]
        json: bool,
    },
    /// Show one automation run.
    Run {
        bot: String,
        run: String,
        #[arg(long)]
        json: bool,
    },
    /// Cancel a queued or active run.
    Cancel {
        bot: String,
        run: String,
        #[arg(long, default_value = "")]
        reason: String,
        #[arg(long)]
        json: bool,
        /// Stable id for retrying this command after a lost response.
        #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
        request_id: Option<String>,
    },
    /// List recent entries of the Bot's durable event inbox.
    Events {
        bot: String,
        #[arg(long, default_value_t = 20)]
        limit: u32,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum BotGroupCommand {
    /// List local groups and versions.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Create a group with 2–12 distinct active Bots. Repeat --member.
    Create {
        name: String,
        #[arg(long = "member", required = true, value_name = "BOT_ID")]
        members: Vec<String>,
        /// Reuse the same ID to retry the exact same creation.
        #[arg(long,value_parser=clap::builder::NonEmptyStringValueParser::new())]
        request_id: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Show a group, including mode, roles, member session IDs and recent handoffs.
    Show {
        group: String,
        #[arg(long)]
        json: bool,
    },
    /// List the member IDs.
    Members {
        group: String,
        #[arg(long)]
        json: bool,
    },
    /// Display recent visible group messages.
    History {
        group: String,
        #[arg(long)]
        json: bool,
    },
    /// List recent handoffs. Use `bot worker result SENDER WORKER` for the result
    /// or `bot worker cancel SENDER WORKER` to request cancellation.
    Handoffs {
        group: String,
        #[arg(long)]
        json: bool,
    },
    /// Open one member's group conversation. --json resolves the session without starting the TUI.
    Chat {
        group: String,
        #[arg(long, value_name = "BOT_ID")]
        member: String,
        /// Existing conversation to resume.
        #[arg(long = "conversation", value_name = "ID")]
        conversation: Option<String>,
        /// Create a new conversation for the selected placement.
        #[arg(long = "new-conversation")]
        new_conversation: bool,
        /// Explicit project context for this group conversation.
        #[arg(long = "project", value_name = "PATH", conflicts_with_all = ["no_project", "conversation"])]
        project: Option<PathBuf>,
        /// Explicit projectless context for this group conversation.
        #[arg(long = "no-project", conflicts_with_all = ["project", "conversation"])]
        no_project: bool,
        #[arg(long)]
        json: bool,
    },
    /// Change group settings. Omitted fields are preserved.
    Update {
        group: String,
        #[arg(long)]
        expected_version: u64,
        #[arg(long)]
        name: Option<String>,
        /// Replace membership. Repeat for every desired member.
        #[arg(long = "member", value_name = "BOT_ID")]
        members: Vec<String>,
        /// Set a role, or use BOT_ID= to clear it.
        #[arg(long = "role", value_name = "BOT_ID=TEXT")]
        roles: Vec<String>,
        /// Manual stops new handoffs and requests cancellation of active handoffs except user takeovers.
        #[arg(long, value_enum)]
        mode: Option<BotGroupModeArg>,
        #[arg(long, value_name = "BOT_ID")]
        leader: Option<String>,
        /// Active execution duration threshold for a group task (waits excluded).
        #[arg(long)]
        max_duration_secs: Option<u64>,
        /// Observed requests per group task. In-flight calls can exceed this threshold.
        #[arg(long)]
        max_model_requests: Option<u32>,
        /// Observed model token threshold per group task.
        #[arg(long)]
        max_model_tokens: Option<u64>,
        /// Remove the explicit group business budget (omitted limits are preserved).
        #[arg(long, conflicts_with_all = ["max_duration_secs", "max_model_requests", "max_model_tokens"])]
        clear_budget: bool,
        #[arg(long)]
        json: bool,
    },
    /// Dissolve the specified version of a group. Does not delete its Bots.
    Dissolve {
        group: String,
        #[arg(long)]
        expected_version: u64,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum BotGroupModeArg {
    Manual,
    Collaborative,
    Leader,
}

/// Workspace selection for `leveler bot worker create`.
#[derive(Debug, Clone, Copy, ValueEnum, Default)]
pub enum BotWorkerWorkspaceArg {
    /// Isolated git worktree (git repo) or host-provisioned directory (non-git).
    #[default]
    Default,
    /// Explicit git worktree on a Worker branch.
    Worktree,
    /// Existing isolated directory (trusted local user only).
    Directory,
    /// Share the Bot workspace (one active shared Worker at a time).
    Shared,
}

/// Business-task state for `leveler bot task set-state`.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum BotTaskStateArg {
    Working,
    Waiting,
    NeedsUser,
    Blocked,
    Failed,
}

#[derive(Debug, Subcommand)]
pub enum BotTaskCommand {
    /// List a Bot's business tasks.
    List {
        bot: String,
        /// Include Done/Failed/Cancelled tasks.
        #[arg(long)]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    /// Create a persistent business task.
    Create {
        bot: String,
        #[arg(long)]
        title: String,
        #[arg(long, default_value = "")]
        description: String,
        /// Manual acceptance requirement (repeatable). Stored as a manual check.
        #[arg(long = "accept", value_name = "DESCRIPTION")]
        accept: Vec<String>,
        /// JSON array of structured acceptance requirements.
        #[arg(long = "acceptance-json", value_name = "JSON")]
        acceptance_json: Option<String>,
        /// Fixed task project (trusted local user only, must exist). Omitted
        /// resolves to the Bot's configured default project, else projectless.
        #[arg(
            long,
            visible_alias = "project",
            value_name = "PATH",
            conflicts_with = "no_project"
        )]
        workspace: Option<PathBuf>,
        /// Create an explicitly projectless task.
        #[arg(long = "no-project")]
        no_project: bool,
        #[arg(long)]
        json: bool,
        /// Stable id for retrying this command after a lost response.
        #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
        request_id: Option<String>,
        /// Require a relative file in the bound task workspace (repeatable).
        #[arg(long = "accept-workspace-file", value_name = "PATH")]
        workspace_files: Vec<String>,
        /// Minimum size for each required workspace file, in bytes (default 1).
        #[arg(long, requires = "workspace_files")]
        min_bytes: Option<u64>,
    },
    /// Show one task with its Workers, pending items and completion record.
    Show {
        bot: String,
        task: String,
        #[arg(long)]
        json: bool,
    },
    /// Replace title/description/acceptance under the observed version.
    Update {
        bot: String,
        task: String,
        #[arg(long = "expected-version")]
        expected_version: Option<u64>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        description: Option<String>,
        /// JSON array of structured acceptance requirements (replaces the list).
        #[arg(long = "acceptance-json", value_name = "JSON")]
        acceptance_json: Option<String>,
        #[arg(long = "accept-json-file", value_name = "PATH")]
        accept_json_file: Option<PathBuf>,
        #[arg(long)]
        json: bool,
        /// Require a relative file in the bound task workspace (repeatable).
        #[arg(long = "accept-workspace-file", value_name = "PATH")]
        workspace_files: Vec<String>,
        /// Minimum size for each required workspace file, in bytes (default 1).
        #[arg(long, requires = "workspace_files")]
        min_bytes: Option<u64>,
    },
    /// Start a Planned task.
    Start {
        bot: String,
        task: String,
        #[arg(long = "expected-version")]
        expected_version: Option<u64>,
        #[arg(long)]
        json: bool,
        /// Bind to the Bot's own home chat, opening it through the Runtime.
        #[arg(long)]
        bind_home: bool,
    },
    /// Apply a typed non-terminal state transition.
    SetState {
        bot: String,
        task: String,
        #[arg(long, value_enum)]
        state: BotTaskStateArg,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long = "expected-version")]
        expected_version: Option<u64>,
        #[arg(long)]
        json: bool,
    },
    /// Verify structured evidence and close the task as Done.
    Complete {
        bot: String,
        task: String,
        /// worker:ID, file:ID:PATH or workspace_file:PATH (repeatable).
        #[arg(long = "evidence", value_name = "REF")]
        evidence: Vec<String>,
        /// Explicit trusted-user acceptance of manual requirements.
        #[arg(long = "user-accept")]
        user_acceptance: bool,
        #[arg(long = "expected-version")]
        expected_version: Option<u64>,
        #[arg(long)]
        json: bool,
    },
    /// Set or clear this group task's explicit business budget (trusted user only).
    Budget {
        bot: String,
        task: String,
        #[arg(long = "expected-version")]
        expected_version: Option<u64>,
        /// Active execution duration threshold (waits excluded).
        #[arg(long)]
        max_duration_secs: Option<u64>,
        /// Observed requests threshold. In-flight calls may exceed this.
        #[arg(long)]
        max_model_requests: Option<u32>,
        /// Observed model token threshold.
        #[arg(long)]
        max_model_tokens: Option<u64>,
        /// Remove the task's explicit group budget and resume when no longer exhausted.
        #[arg(long, conflicts_with_all = ["max_duration_secs", "max_model_requests", "max_model_tokens"])]
        clear: bool,
        #[arg(long)]
        json: bool,
    },
    /// Cancel the task and every active Worker it owns.
    Cancel {
        bot: String,
        task: String,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long = "expected-version")]
        expected_version: Option<u64>,
        #[arg(long)]
        json: bool,
    },
    /// Reopen a Done or Failed task as Planned.
    Reopen {
        bot: String,
        task: String,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long = "expected-version")]
        expected_version: Option<u64>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum BotWorkerCommand {
    /// List a Bot's Workers.
    List {
        bot: String,
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    /// Create an independent Worker for a task.
    Create {
        bot: String,
        #[arg(long)]
        task: String,
        #[arg(long)]
        title: String,
        #[arg(long, default_value = "")]
        brief: String,
        #[arg(long = "brief-file", value_name = "PATH")]
        brief_file: Option<PathBuf>,
        #[arg(long, value_enum, default_value_t = BotWorkerWorkspaceArg::Default)]
        workspace: BotWorkerWorkspaceArg,
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        #[arg(long = "base-ref")]
        base_ref: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long = "read-only")]
        read_only: bool,
        #[arg(long = "timeout-secs")]
        timeout_secs: Option<u64>,
        /// Tool the Worker must be able to use; checked before launch (repeatable).
        #[arg(long = "required-tool", value_name = "NAME")]
        required_tools: Vec<String>,
        #[arg(long)]
        json: bool,
        /// Stable id for retrying this command after a lost response.
        #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
        request_id: Option<String>,
    },
    /// Show one Worker (state, workspace, result).
    Show {
        bot: String,
        worker: String,
        #[arg(long)]
        json: bool,
    },
    /// Return the latest Worker result record.
    Result {
        bot: String,
        worker: String,
        #[arg(long)]
        json: bool,
    },
    /// Continue the same Worker in its existing session as a new attempt.
    Continue {
        bot: String,
        worker: String,
        content: String,
        #[arg(long)]
        json: bool,
        /// Stable id for retrying this command after a lost response.
        #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
        request_id: Option<String>,
    },
    /// Request Runtime cancellation of an active Worker.
    Cancel {
        bot: String,
        worker: String,
        #[arg(long)]
        json: bool,
        /// Stable id for retrying this command after a lost response.
        #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
        request_id: Option<String>,
    },
    /// Bounded wait until any listed Worker settles or the timeout elapses.
    Wait {
        bot: String,
        #[arg(required = true)]
        workers: Vec<String>,
        #[arg(long = "timeout-secs", default_value_t = 30)]
        timeout_secs: u64,
        #[arg(long)]
        json: bool,
    },
    /// Take over or release control of a Worker (trusted local user only).
    Takeover {
        bot: String,
        worker: String,
        #[arg(long)]
        release: bool,
        #[arg(long)]
        json: bool,
        /// Refuse changes if the observed Worker version no longer matches.
        #[arg(long)]
        expected_version: Option<u64>,
    },
    /// Exclude a settled Worker from task completion requirements.
    Dismiss {
        bot: String,
        worker: String,
        #[arg(long)]
        reason: String,
        #[arg(long)]
        json: bool,
        /// Refuse changes if the observed Worker version no longer matches.
        #[arg(long)]
        expected_version: Option<u64>,
    },
    /// Release a Worker's host-owned workspace (refuses uncommitted/unmerged work).
    Cleanup {
        bot: String,
        worker: String,
        #[arg(long = "discard-changes")]
        discard_changes: bool,
        #[arg(long)]
        json: bool,
        /// Refuse changes if the observed Worker version no longer matches.
        #[arg(long)]
        expected_version: Option<u64>,
    },
    /// Open the Worker's Runtime session in the interactive TUI.
    Open { bot: String, worker: String },
}

#[derive(Debug, Subcommand)]
pub enum BotSoulCommand {
    /// Print the authoritative SOUL.md.
    Show {
        bot: String,
        #[arg(long)]
        json: bool,
    },
    /// Replace SOUL.md from a file under the observed config version.
    Set {
        bot: String,
        #[arg(long, value_name = "PATH")]
        file: PathBuf,
        #[arg(long = "expected-version")]
        expected_version: Option<u64>,
        #[arg(long = "expected-sha256")]
        expected_sha256: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

#[cfg(test)]
mod bot_group_command_tests {
    use clap::Parser;
    #[test]
    fn bot_group_commands_require_target_and_version() {
        for args in [
            vec![
                "create",
                "Review",
                "--member",
                "alpha",
                "--member",
                "beta",
                "--request-id",
                "abc",
            ],
            vec!["chat", "g", "--member", "alpha"],
            vec![
                "update",
                "g",
                "--expected-version",
                "2",
                "--max-model-requests",
                "8",
                "--max-model-tokens",
                "120000",
                "--max-duration-secs",
                "160",
            ],
            vec![
                "update",
                "g",
                "--expected-version",
                "1",
                "--mode",
                "leader",
                "--leader",
                "alpha",
                "--role",
                "beta=QA",
            ],
            vec!["dissolve", "g", "--expected-version", "4"],
            vec!["list"],
            vec!["members", "g"],
            vec!["history", "g"],
            vec!["handoffs", "g"],
            vec!["show", "g"],
        ] {
            let parsed = super::Cli::try_parse_from(
                ["leveler", "bot", "group"]
                    .into_iter()
                    .chain(args)
                    .chain(["--json"]),
            );
            assert!(parsed.is_ok(), "{parsed:?}");
        }
        for args in [
            vec!["chat", "g"],
            vec!["update", "g", "--max-model-requests", "8"],
            vec!["update", "g", "--name", "new"],
            vec!["dissolve", "g"],
            vec!["create", "Review"],
        ] {
            assert!(
                super::Cli::try_parse_from(["leveler", "bot", "group"].into_iter().chain(args))
                    .is_err()
            );
        }
    }
}
