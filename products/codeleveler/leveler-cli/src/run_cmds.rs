//! Run-style subcommands: run, parallel run,
//! tui, and resume, plus their shared finish/ship helpers.

use std::net::SocketAddr;

// Both are used only by the Unix-gated test helper below, so they are not
// imported on Windows, where `-D unused-imports` would reject them.
#[cfg(all(test, unix))]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
#[cfg(all(test, unix))]
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use leveler_agent::StopReason;
use leveler_app::{Application, CollaborationExecution, InProcessRuntimeClient};
use leveler_client_protocol::InteractiveRuntimeClient;
use leveler_local_transport::{CreateSessionRequest, LocalSocketRuntimeClient};
use leveler_project::Layout;
#[cfg(test)]
use leveler_runtime_host::{
    generate_daemon_token, probe_default_runtime as connect_default_runtime,
};
// Every user of the rest is a Unix-gated test, so they are not imported on
// Windows, where `-D unused-imports` would reject them.
#[cfg(all(test, unix))]
use leveler_runtime_host::{
    RuntimeConsistency, bind_daemon_transports, classify_runtime, classify_runtime_generation,
    force_handover_allowed, handoff_key, stalled_turn_sessions,
};

use crate::cli::{OutputFormat, RunMode};
use crate::common::{
    build_approver, map_mode, parse_contract_flag, project_default_mode,
    project_permission_default, protocol_mode_to_runtime, resolve_contract, resolve_mode,
    resolve_model, resolve_model_with_notice, resolve_optional_model_with_notice,
    spawn_interrupt_handler, wire_mode,
};
use crate::output::Line;
use crate::render::{TextMessage, emit_jsonl};
use leveler_app::DeliveryEffect;

fn jsonl_failure(output: OutputFormat, session_id: Option<&str>, code: &str, message: &str) {
    if output != OutputFormat::Jsonl {
        return;
    }
    let message: String = leveler_core::sanitize_terminal_output(message.trim())
        .chars()
        .take(2000)
        .collect();
    let mut event = serde_json::json!({
        "type": "session_failed",
        "exit_code": 1,
        "error": {"code": code, "message": message},
    });
    if let Some(id) = session_id {
        event["session_id"] = serde_json::json!(id);
    }
    emit_jsonl(event);
}

fn model_failure(model: &leveler_model::ModelError) -> (String, String) {
    let failure = leveler_app::event_bridge::ui_failure_from_model(model);
    let detail = failure.detail.trim();
    let message = if detail.is_empty() || failure.summary.contains(detail) {
        failure.summary.clone()
    } else {
        format!("{} ({})", failure.summary, detail)
    };
    (failure.category.code().to_string(), message)
}

/// Classify a run/resume failure into the stable JSONL `error.code`
/// vocabulary (the product FailureCategory codes plus structural codes).
fn classify_cli_error(error: &anyhow::Error) -> (String, String) {
    if let Some(app) = error
        .chain()
        .find_map(|source| source.downcast_ref::<leveler_app::AppError>())
    {
        match app {
            leveler_app::AppError::Model(model) => return model_failure(model),
            leveler_app::AppError::Agent(leveler_agent::AgentError::Model(model)) => {
                return model_failure(model);
            }
            leveler_app::AppError::Agent(leveler_agent::AgentError::Cancelled) => {
                return ("cancelled".into(), "cancelled".into());
            }
            leveler_app::AppError::NotFound(id) => {
                return (
                    "session_not_found".into(),
                    format!("session {id} was not found"),
                );
            }
            leveler_app::AppError::RecoveryConfirmationRequired { .. } => {
                return ("recovery_required".into(), error.to_string());
            }
            leveler_app::AppError::Config(_)
            | leveler_app::AppError::GlobalConfig(_)
            | leveler_app::AppError::ConfigFingerprint(_) => {
                return ("local_configuration".into(), error.to_string());
            }
            leveler_app::AppError::UnsupportedCombination(message) => {
                return ("invalid_request".into(), message.clone());
            }
            _ => return ("runtime".into(), error.to_string()),
        }
    }
    if let Some(model) = error
        .chain()
        .find_map(|source| source.downcast_ref::<leveler_model::ModelError>())
    {
        return model_failure(model);
    }
    if let Some(client) = error
        .chain()
        .find_map(|source| source.downcast_ref::<leveler_client_protocol::ClientError>())
        && let leveler_client_protocol::ClientError::CredentialNotAdmitted(message) = client
    {
        return (
            "invalid_request".into(),
            format!("runtime error: {message}"),
        );
    }
    let message = error.to_string();
    ("internal".into(), message)
}

fn emit_cli_failure(output: OutputFormat, session_id: Option<&str>, error: &anyhow::Error) {
    let (code, message) = classify_cli_error(error);
    jsonl_failure(output, session_id, &code, &message);
}

/// Activate the headless JSONL control channel (steer/input/cancel) when the
/// run opted in. Registers the same cancellation token SIGINT uses.
fn control_steering_source(
    control_channel: Option<&str>,
    cancellation: &CancellationToken,
    allow_plaintext_secrets: bool,
) -> Option<Arc<dyn leveler_agent::SteeringSource>> {
    if control_channel != Some("jsonl") {
        return None;
    }
    let hub = crate::headless_control::HeadlessControl::global();
    hub.set_steer_plaintext_ack(allow_plaintext_secrets);
    hub.set_cancellation(cancellation.clone());
    Some(Arc::new(crate::headless_control::ControlSteering::new()))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn cmd_run(
    layout: Layout,
    task: String,
    model: Option<String>,
    mode: Option<RunMode>,
    permission_contract: Option<String>,
    auto_approve: bool,
    output: OutputFormat,
    ship: leveler_app::ShipOptions,
    sandbox: bool,
    collaboration: leveler_coding_workflow::CollaborationMode,
    max_model_steps: Option<u32>,
    allow_plaintext_secrets: bool,
    approval_channel: Option<&str>,
    control_channel: Option<&str>,
) -> anyhow::Result<std::process::ExitCode> {
    // No review surface exists on this path. Refuse a detected credential
    // before a session or a provider request exists; the explicit opt-in is
    // the only way to send one as visible text.
    if let Err(message) =
        leveler_app::secret_input::admit_uninteractive_input(&task, allow_plaintext_secrets)
    {
        let error = anyhow::anyhow!(message);
        emit_cli_failure(output, None, &error);
        return Err(error);
    }
    let app = match Application::assemble(layout) {
        Ok(app) => app,
        Err(error) => {
            let error = anyhow::Error::new(error);
            jsonl_failure(output, None, "local_configuration", &error.to_string());
            return Err(error);
        }
    };
    let mut app = app
        .with_collaboration(collaboration)
        .with_plaintext_seed_ack(allow_plaintext_secrets)
        .with_model_step_ceiling(max_model_steps);
    let execution = CollaborationExecution::of(collaboration);
    if let Some(overrides) = match eval_env_overrides() {
        Ok(overrides) => overrides,
        Err(error) => {
            jsonl_failure(output, None, "local_configuration", &error.to_string());
            return Err(error);
        }
    } {
        app = app.with_execution_overrides(overrides);
    }
    let model_ref = match resolve_model(&app, model) {
        Ok(model_ref) => model_ref,
        Err(error) => {
            jsonl_failure(output, None, "local_configuration", &error.to_string());
            return Err(error);
        }
    };
    // Validate an explicit/configured model before creating a session row, so
    // a bad --model fails honestly as a configuration error instead of leaving
    // an orphan session behind and failing later inside the engine.
    if !app.model_refs().contains(&model_ref) {
        let error = anyhow::anyhow!("unknown model `{model_ref}`");
        jsonl_failure(output, None, "local_configuration", &error.to_string());
        return Err(error);
    }
    app.schedule_capability_discovery_for_model(&model_ref);
    let (default_mode, default_contract) = project_permission_default(&app.layout);
    let execution_mode = resolve_mode(mode, default_mode);
    let parsed_contract = match parse_contract_flag(permission_contract.as_deref()) {
        Ok(value) => value,
        Err(error) => {
            emit_cli_failure(output, None, &error);
            return Err(error);
        }
    };
    let execution_contract = resolve_contract(parsed_contract, default_contract);

    let session_id = match app
        .create_session_with_permission_state(
            &model_ref,
            &task,
            execution_contract,
            execution_mode,
            collaboration,
        )
        .await
    {
        Ok(session_id) => session_id,
        Err(error) => {
            let error = anyhow::Error::new(error);
            emit_cli_failure(output, None, &error);
            return Err(error);
        }
    };

    if sandbox && let Err(error) = app.set_persisted_sandbox(&session_id, true).await {
        let error = anyhow::Error::new(error);
        emit_cli_failure(output, None, &error);
        return Err(error);
    }

    if output == OutputFormat::Text {
        crate::output::outln!(
            "{}",
            Line::heading(&format!("Running task with {model_ref}"))
        );
        crate::output::outln!("  session: {session_id}");
        crate::output::outln!("  mode: {execution_mode:?}");
        crate::output::outln!("  task: {task}\n");
    } else {
        emit_jsonl(serde_json::json!({
            "type": "session_started",
            "session_id": session_id.to_string(),
            "model": model_ref.to_string(),
            "provider": model_ref.provider,
        }));
    }

    if let Some(code) = crate::output::failure() {
        app.browser().shutdown().await;
        return Ok(std::process::ExitCode::from(code));
    }
    let approver = build_approver(auto_approve, approval_channel);
    let cancellation = CancellationToken::new();
    spawn_interrupt_handler(cancellation.clone());
    let control_steering =
        control_steering_source(control_channel, &cancellation, allow_plaintext_secrets);

    let baseline = if ship.any() {
        Some(app.begin_delivery(&ship, &cancellation).await)
    } else {
        None
    };
    let mut applied = Vec::new();
    let mut message = TextMessage::default();
    let result = app
        .run_in_session_with_steering(
            &session_id,
            &model_ref,
            execution_mode,
            &task,
            approver,
            sandbox,
            control_steering,
            &mut |e| {
                if baseline.is_some()
                    && let leveler_agent::AgentEvent::ToolResult {
                        name,
                        is_error: false,
                        applied_diff: Some(diff),
                        ..
                    } = &e
                    && matches!(name.as_str(), "edit" | "write")
                {
                    applied.push(diff.clone());
                }
                message.render(e, output)
            },
            cancellation.clone(),
        )
        .await;

    message.finish();
    let mut delivery = DeliverySummary::default();
    if let Some(base) = baseline {
        delivery.status = DeliveryEffect::Skipped;
        if crate::output::failure().is_none()
            && let Ok(outcome) = &result
            && (outcome.stop_reason == StopReason::Completed
                || (outcome.stop_reason == StopReason::Answered
                    && execution.answer_is_the_terminal()))
            && !outcome.modified_files.is_empty()
        {
            let report = app
                .deliver_changes(
                    &task,
                    &outcome.modified_files,
                    &ship,
                    base,
                    &applied,
                    &mut delivery.facts,
                    cancellation.clone(),
                )
                .await;
            delivery.status = if report.succeeded() {
                DeliveryEffect::Succeeded
            } else if delivery.facts.interrupted {
                DeliveryEffect::Cancelled
            } else {
                DeliveryEffect::Failed
            };
            print_shipping(&report, &delivery.facts, output);
        }
    }
    app.browser().shutdown().await;
    finish(result, &session_id.to_string(), output, execution, delivery)
}
#[allow(clippy::too_many_arguments)]
pub(crate) async fn cmd_run_parallel(
    layout: Layout,
    task: String,
    model: Option<String>,
    mode: Option<RunMode>,
    parallel: usize,
    collaboration: leveler_coding_workflow::CollaborationMode,
    auto_approve: bool,
    sandbox: bool,
    max_model_steps: Option<u32>,
    output: OutputFormat,
    ship: leveler_app::ShipOptions,
    allow_plaintext_secrets: bool,
    approval_channel: Option<&str>,
) -> anyhow::Result<std::process::ExitCode> {
    leveler_app::secret_input::admit_uninteractive_input(&task, allow_plaintext_secrets)
        .map_err(anyhow::Error::msg)?;
    if ship.any() || ship.branch.is_some() || ship.pr_base.is_some() {
        return Err(crate::output::usage(
            "parallel shipping is unsupported; integrate candidates first, then push the reviewed result explicitly",
        ));
    }
    // The explicit CLI axis wins over the product default here exactly as it
    // does on the single-agent path: `parallel_edit` reads this Application's
    // resolved collaboration for both the parent session and every child.
    let app = Application::assemble(layout)?
        .with_collaboration(collaboration)
        .with_plaintext_seed_ack(allow_plaintext_secrets)
        .with_model_step_ceiling(max_model_steps);
    let model_ref = resolve_model(&app, model)?;
    app.schedule_capability_discovery_for_model(&model_ref);
    let execution_mode = resolve_mode(mode, project_default_mode(&app.layout));

    if output == OutputFormat::Text {
        crate::output::outln!(
            "{}",
            Line::heading(&format!(
                "Parallel edit: {parallel} agents with {model_ref}"
            ))
        );
        crate::output::outln!("  mode: {execution_mode:?}");
        crate::output::outln!("  task: {task}\n");
        crate::output::outln!(
            "{}",
            Line::warn("Running agents concurrently in isolated worktrees…")
        );
    }
    let cancellation = CancellationToken::new();
    spawn_interrupt_handler(cancellation.clone());

    let outcome = match app
        .parallel_edit(
            &model_ref,
            execution_mode,
            &task,
            parallel,
            build_approver(auto_approve, approval_channel),
            sandbox,
            cancellation,
        )
        .await
    {
        Ok(outcome) => outcome,
        Err(error) => {
            app.browser().shutdown().await;
            return Err(error.into());
        }
    };
    app.browser().shutdown().await;

    if output == OutputFormat::Jsonl {
        emit_jsonl(
            serde_json::json!({"type":"parallel_completed", "session_id":outcome.session, "candidates":outcome.candidates, "verified":outcome.verified, "integrated":outcome.integrated, "conflicted":outcome.conflicted, "warnings":outcome.warnings}),
        );
        return Ok(if outcome.integrated.is_empty() {
            std::process::ExitCode::FAILURE
        } else {
            std::process::ExitCode::SUCCESS
        });
    }
    crate::output::outln!();
    crate::output::outln!("{}", Line::heading("Parallel result"));
    crate::output::outln!(
        "  {} candidate(s), {} verified",
        outcome.candidates,
        outcome.verified
    );
    crate::output::outln!("  session: {}", outcome.session);
    for warning in &outcome.warnings {
        crate::output::outln!("{}", Line::warn(warning));
    }
    if !outcome.integrated.is_empty() {
        crate::output::outln!(
            "  {} integrated: {}",
            console::style("✓").green(),
            outcome.integrated.join(", ")
        );
    }
    if !outcome.conflicted.is_empty() {
        crate::output::outln!(
            "  {} skipped (conflicted with integrated edits): {}",
            console::style("!").yellow(),
            outcome.conflicted.join(", ")
        );
    }
    if outcome.integrated.is_empty() {
        crate::output::outln!(
            "{}",
            Line::warn("No candidate produced integrable changes.")
        );
        Ok(std::process::ExitCode::FAILURE)
    } else {
        crate::output::outln!("{}", Line::ok("Integrated into the current branch."));
        Ok(std::process::ExitCode::SUCCESS)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SocketIntent {
    Embedded,
    ProbeDefault,
    RequireExplicit,
}

fn socket_intent(
    in_process: bool,
    // R1: `--auto-approve` no longer forces an embedded runtime. It is carried as
    // a per-session approval policy on the (trusted-local) CreateSessionRequest,
    // so an unattended goal runs in the daemon and survives client disconnect.
    _auto_approve: bool,
    explicit_socket: bool,
    config_overridden: bool,
) -> SocketIntent {
    if in_process {
        SocketIntent::Embedded
    } else if explicit_socket {
        SocketIntent::RequireExplicit
    } else if config_overridden {
        // A running daemon cannot inherit this invocation-scoped config.
        SocketIntent::Embedded
    } else {
        SocketIntent::ProbeDefault
    }
}

/// The lifecycle line a retiring runtime reports: exactly the two things the
/// drain waits for, so a user can see WHY it has not exited yet.
///
/// When the drain is blocked by live background work, the real tasks are named
/// (id, command, age) instead of a bare count — a bare count tells the user
/// nothing about what to do next. The list comes from the runtime's own
/// `BackgroundTaskRegistry` via `RuntimeInfo.health.blockers`, so it is the
/// same set `alive_count` counts, never a `ps` guess.
#[cfg(any(unix, windows))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum HandoffLang {
    Zh,
    En,
}

#[cfg(any(unix, windows))]
impl HandoffLang {
    /// The UI language, resolved the same way every other surface resolves it.
    fn current() -> Self {
        match leveler_tui::Locale::resolve(None) {
            leveler_tui::Locale::En => Self::En,
            leveler_tui::Locale::Zh => Self::Zh,
        }
    }

    fn pick(self, zh: &'static str, en: &'static str) -> &'static str {
        match self {
            Self::Zh => zh,
            Self::En => en,
        }
    }
}

/// The lifecycle line a retiring runtime reports, in the user's language.
///
/// The user thinks in *versions*, never in "runtimes": this text says "the
/// previous CodeLeveler version" and never exposes `quiescent`, a fingerprint
/// or a pgid. The counts are the runtime's own.
#[cfg(any(unix, windows))]
fn retiring_status_lang(
    health: &leveler_client_protocol::RuntimeHealth,
    lang: HandoffLang,
) -> String {
    let phase = if health.quiescent() {
        lang.pick("正在退出", "exiting")
    } else {
        lang.pick("正在完成现有工作", "finishing existing work")
    };
    let mut text = format!(
        "{} {} · {} {} · {phase}",
        lang.pick("当前轮次", "turns"),
        health.active_turns,
        lang.pick("后台任务", "background tasks"),
        health.active_background_tasks,
    );
    if health.quiescent() || (health.turn_blockers.is_empty() && health.blockers.is_empty()) {
        return text;
    }
    // Main turns first: they are what a stale handover is usually stuck on.
    if !health.turn_blockers.is_empty() {
        text.push_str(&format!(
            "\n\n  {}",
            lang.pick(
                "旧版本 CodeLeveler 仍有任务正在执行：",
                "The previous CodeLeveler version still has running tasks:",
            )
        ));
        for blocker in &health.turn_blockers {
            text.push_str(&format!(
                "\n    {} {}",
                lang.pick("会话", "session"),
                blocker.session_id.as_str(),
            ));
            text.push_str(&format!(
                "\n      {} {} · {} {}{} · {}",
                lang.pick("已运行", "elapsed"),
                format_task_age(blocker.elapsed_ms),
                lang.pick("最后活动", "last activity"),
                format_task_age(blocker.idle_ms),
                lang.pick("前", " ago"),
                turn_status_label(blocker, lang),
            ));
        }
    }
    if !health.blockers.is_empty() {
        text.push_str(&format!(
            "\n\n  {}",
            lang.pick(
                "旧版本 CodeLeveler 仍有后台任务在运行：",
                "The previous CodeLeveler version still has background tasks:",
            )
        ));
        for blocker in &health.blockers {
            text.push_str(&format!(
                "\n    {}  {}  {}",
                blocker.task_id,
                blocker_command_line(&blocker.program, &blocker.args),
                format_task_age(blocker.elapsed_ms),
            ));
        }
        text.push_str(&format!(
            "\n\n  {} leveler background logs <task_id>",
            lang.pick("查看：", "Inspect:")
        ));
        text.push_str(&format!(
            "\n  {}    leveler background stop <task_id>",
            lang.pick("停止：", "Stop:   ")
        ));
    }
    text
}

/// Describe a turn's progress for the handover line. "no observable progress"
/// is a HINT computed from idle time alone — never "dead", never a verdict, and
/// it never triggers an action by itself.
#[cfg(any(unix, windows))]
fn turn_status_label(
    blocker: &leveler_client_protocol::UiTurnBlocker,
    lang: HandoffLang,
) -> &'static str {
    if blocker.suspected_stalled_after(leveler_client_protocol::STALE_TURN_WARN_AFTER) {
        lang.pick("长时间没有可观测进展", "no observable progress")
    } else {
        lang.pick("正在执行", "running")
    }
}

/// `program args…` as one line, so a blocker reads as the command it is.
#[cfg(any(unix, windows))]
pub(crate) fn blocker_command_line(program: &str, args: &[String]) -> String {
    let mut line = program.to_string();
    for arg in args {
        line.push(' ');
        line.push_str(arg);
    }
    line
}

/// A compact age for the blocker line (`1d 01h`, `18m`, `4s`).
#[cfg(any(unix, windows))]
pub(crate) fn format_task_age(elapsed_ms: u64) -> String {
    let secs = elapsed_ms / 1000;
    let (days, hours, minutes, seconds) = (
        secs / 86_400,
        (secs % 86_400) / 3_600,
        (secs % 3_600) / 60,
        secs % 60,
    );
    if days > 0 {
        format!("{days}d {hours:02}h")
    } else if hours > 0 {
        format!("{hours}h {minutes:02}m")
    } else if minutes > 0 {
        format!("{minutes}m {seconds:02}s")
    } else {
        format!("{seconds}s")
    }
}

/// What the user asked the handover to do, read from the terminal.
#[cfg(any(unix, windows))]
type HandoverInput = leveler_runtime_host::HandoffAction;

/// Decide what a raw terminal line means. Anything unrecognized is ignored,
/// never guessed: a stray keystroke must not interrupt or force anything.
#[cfg(any(unix, windows))]
fn parse_handover_input(line: &str) -> Option<HandoverInput> {
    match line.trim().to_ascii_lowercase().as_str() {
        "i" | "interrupt" => Some(HandoverInput::Interrupt),
        "f" | "force" => Some(HandoverInput::Force),
        _ => None,
    }
}

/// Reads handover commands from the terminal, when there is one. In a
/// non-interactive process (piped stdin, CI, a test) this returns `None`, so
/// the wait never blocks on input and never forces.
///
/// The reader must stop as soon as the wait releases the receiver: the same
/// process starts the TUI after a successful handover, and a reader still
/// blocked on stdin would consume the user's first message before the TUI can
/// see it (observed in the busy-old-runtime dogfood). Crossterm's event source
/// is shared with the TUI's `EventStream`, so stopping here leaves terminal
/// input owned exactly once. `poll`/`read` work in cooked mode without taking
/// the terminal over; `poll` gives the loop a bounded wait in which it can see
/// the receiver closed.
#[cfg(any(unix, windows))]
fn spawn_handover_input() -> Option<tokio::sync::mpsc::UnboundedReceiver<HandoverInput>> {
    use std::io::IsTerminal;

    if !std::io::stdin().is_terminal() {
        return None;
    }
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        use crossterm::event::{self, Event, KeyCode, KeyEventKind};
        use std::time::Duration;

        let mut line = String::new();
        while !tx.is_closed() {
            match event::poll(Duration::from_millis(50)) {
                Ok(true) => {}
                Ok(false) => continue,
                // No usable terminal event source: stop reading instead of
                // guessing at what the user wanted.
                Err(_) => return,
            }
            let Ok(event) = event::read() else { return };
            let Event::Key(key) = event else { continue };
            if key.kind == KeyEventKind::Release {
                continue;
            }
            match key.code {
                KeyCode::Enter => {
                    if let Some(action) = parse_handover_input(&line)
                        && tx.send(action).is_err()
                    {
                        return;
                    }
                    line.clear();
                }
                KeyCode::Char(ch) if !ch.is_control() => line.push(ch),
                _ => {}
            }
        }
    });
    Some(rx)
}

/// Render lifecycle observations in the current terminal language. The host
/// owns the handoff state machine; this shell owns user-visible text and input.
#[cfg(any(unix, windows))]
struct TuiHandoffUi {
    workspace: Option<String>,
}

#[cfg(any(unix, windows))]
impl leveler_runtime_host::HandoffUi for TuiHandoffUi {
    fn emit(&self, event: leveler_runtime_host::HandoffEvent) {
        use leveler_runtime_host::HandoffEvent;
        let lang = HandoffLang::current();
        match event {
            HandoffEvent::Status(health) => {
                let status = retiring_status_lang(&health, lang);
                let stalled = leveler_runtime_host::stalled_turn_sessions(&health).len();
                let mut message = format!(
                    "{}\n  {status}\n  {}",
                    lang.pick("版本更新等待中", "Version update pending"),
                    lang.pick(
                        "现有任务不会被自动中断，完成后将自动切换到当前版本。",
                        "Existing work will not be interrupted; the current version will take over automatically.",
                    ),
                );
                if stalled > 0 {
                    message.push_str(&format!(
                        "\n  {}",
                        lang.pick(
                            "检测到长时间无进展的任务：输入 i 尝试中断，或继续等待。",
                            "A task shows no progress: type i to interrupt it, or keep waiting.",
                        )
                    ));
                }
                eprintln!("{message}");
            }
            HandoffEvent::HandshakeUnavailable => {
                let status = lang.pick(
                    "旧版本 CodeLeveler 未响应握手，暂时无法读取其状态。",
                    "The previous CodeLeveler version does not answer the handshake; its state cannot be read yet.",
                );
                eprintln!(
                    "{}\n  {status}\n  {}",
                    lang.pick("版本更新等待中", "Version update pending"),
                    lang.pick(
                        "现有任务不会被自动中断，完成后将自动切换到当前版本。",
                        "Existing work will not be interrupted; the current version will take over automatically.",
                    )
                );
            }
            HandoffEvent::ForceAvailable => eprintln!(
                "  {}",
                lang.pick(
                    "中断未生效：输入 f 强制结束旧版本并继续切换。",
                    "The interrupt did not settle: type f to force-end the previous version and continue.",
                )
            ),
            HandoffEvent::StateUnavailable => eprintln!(
                "  {}",
                lang.pick(
                    "暂时读不到旧版本状态，无法执行该操作。",
                    "The previous version's state cannot be read yet; that action is unavailable.",
                )
            ),
            HandoffEvent::NoStalledTurns => eprintln!(
                "  {}",
                lang.pick(
                    "当前没有检测到长时间无进展的任务。",
                    "No task is currently showing a lack of progress.",
                )
            ),
            HandoffEvent::InterruptRequested => eprintln!(
                "  {}",
                lang.pick(
                    "已请求中断，等待旧版本正常收尾…",
                    "Interrupt requested; waiting for the previous version to settle…",
                )
            ),
            HandoffEvent::InterruptDeliveryFailed => eprintln!(
                "  {}",
                lang.pick(
                    "中断请求未送达旧版本。",
                    "The interrupt request could not reach the previous version.",
                )
            ),
            HandoffEvent::StillWaiting {
                waited_secs,
                active_turns,
                active_background_tasks,
                can_force,
            } => {
                let hint = if can_force {
                    lang.pick(
                        "输入 i 尝试中断，或输入 f 强制切换。",
                        "Type i to interrupt it, or f to force the switch.",
                    )
                } else {
                    lang.pick(
                        "后台任务不能被强制切换终止；请按上面的提示停止它们，或继续等待。",
                        "Background tasks cannot be force-ended; stop them as shown above, or keep waiting.",
                    )
                };
                eprintln!(
                    "{}\n  {}\n  {hint}",
                    lang.pick("版本更新等待中", "Version update pending"),
                    lang.pick(
                        "旧版本仍在执行任务，本次等待已持续",
                        "The previous version is still working; this wait has lasted",
                    )
                    .to_string()
                        + &format!(
                            " {} ({} {} · {} {})",
                            format_task_age(waited_secs * 1_000),
                            lang.pick("当前轮次", "turns"),
                            active_turns,
                            lang.pick("后台任务", "background tasks"),
                            active_background_tasks,
                        ),
                );
            }
            HandoffEvent::UpgradeDeferred {
                active_turns,
                active_background_tasks,
            } => eprintln!(
                "{}\n  {}\n  {} ({} {} · {} {})",
                lang.pick("版本更新推迟", "Version update deferred"),
                lang.pick(
                    "旧版本仍在执行任务，因此本次升级没有让它停止接受新工作；旧运行时继续正常服务。",
                    "The previous version is still working, so this upgrade did not stop it from accepting new work; it keeps serving normally.",
                ),
                lang.pick("当前欠工作：", "work still owed:"),
                lang.pick("当前轮次", "turns"),
                active_turns,
                lang.pick("后台任务", "background tasks"),
                active_background_tasks,
            ),
            HandoffEvent::ForceBlocked => eprintln!(
                "  {}",
                lang.pick(
                    "仍有后台任务在运行，不能强制切换；请先按上面的提示停止它们。",
                    "Background tasks are still running; force handover is unavailable. Stop them first, as shown above.",
                )
            ),
            HandoffEvent::ForceRequested => eprintln!(
                "  {}",
                lang.pick(
                    "已强制结束旧版本，正在切换…",
                    "Force-ending the previous version; switching…",
                )
            ),
            HandoffEvent::ForceFailed(error) => eprintln!(
                "  {}{error}",
                lang.pick("强制切换失败：", "Force handover failed: ")
            ),
            HandoffEvent::MigrationStarted { pid, version } => eprintln!(
                "{}\n  {} (pid {pid}, {version})",
                lang.pick("正在替换无原子退役能力的旧版本", "Replacing a previous version with no atomic retirement"),
                lang.pick(
                    "已核实该进程就是当前端点的运行时，将先请求其正常退出。",
                    "The process was verified as this endpoint's runtime; it will be asked to exit first.",
                ),
            ),
            HandoffEvent::MigrationTerminating { pid, force } => {
                let detail = if force {
                    lang.pick(
                        "正常退出请求未被响应，已发送强制结束信号。",
                        "The graceful exit request went unanswered; the forced signal was sent.",
                    )
                } else {
                    lang.pick("已发送正常退出请求。", "Sent the graceful exit request.")
                };
                eprintln!("  {detail} (pid {pid})");
            }
            HandoffEvent::MigrationTerminated { pid } => eprintln!(
                "  {} (pid {pid})",
                lang.pick(
                    "旧版本已退出并释放端点，开始启动当前版本。",
                    "The previous version exited and released the endpoint; starting the current version.",
                )
            ),
            HandoffEvent::MigrationFailed { reason } => {
                tracing::warn!(%reason, "runtime handoff could not be confirmed");
            }
            HandoffEvent::LegacyExitRequired {
                block,
                version,
                pid,
                active_turns,
                active_background_tasks,
                local_waiters,
            } => eprintln!(
                "{}",
                legacy_exit_message(
                    lang,
                    block,
                    self.workspace.as_deref(),
                    version.as_deref(),
                    pid,
                    active_turns,
                    active_background_tasks,
                    local_waiters,
                )
            ),
            HandoffEvent::LegacyRetirementRequested { version, pid } => eprintln!(
                "{}",
                legacy_retirement_message(lang, self.workspace.as_deref(), version.as_deref(), pid)
            ),
        }
    }

    fn input(
        &self,
    ) -> Option<tokio::sync::mpsc::UnboundedReceiver<leveler_runtime_host::HandoffAction>> {
        spawn_handover_input()
    }

    /// A human at this terminal can answer `i` / `f`. Reports the same fact
    /// `input` would act on, without acquiring stdin: the reader thread must
    /// only start when the host is actually waiting on a stalled turn.
    fn interactive(&self) -> bool {
        use std::io::IsTerminal;
        std::io::stdin().is_terminal()
    }

    fn waits_for_legacy_exit(&self) -> bool {
        self.interactive()
    }

    fn render_ensure_error(&self, error: &leveler_runtime_host::EnsureError) -> String {
        format_ensure_error(error)
    }
}

#[cfg(any(unix, windows))]
fn legacy_identity_lines(
    lang: HandoffLang,
    message: &mut String,
    workspace: Option<&str>,
    version: Option<&str>,
    pid: Option<u32>,
) {
    use std::fmt::Write as _;

    if let Some(workspace) = workspace {
        let workspace = leveler_core::sanitize_terminal_output(workspace).replace('\n', " ");
        let _ = write!(
            message,
            "\n  {} {workspace}",
            lang.pick("项目：", "Project:")
        );
    }
    if let Some(version) = version {
        let version = leveler_core::sanitize_terminal_output(version).replace('\n', " ");
        let _ = write!(
            message,
            "\n  {} {version}",
            lang.pick("旧版本：", "Previous version:")
        );
    }
    let current = leveler_core::BuildIdentity::current().version;
    if !current.is_empty() {
        let _ = write!(
            message,
            "\n  {} {current}",
            lang.pick("当前版本：", "Current version:")
        );
    }
    if let Some(pid) = pid {
        let _ = write!(message, "\n  {} {pid}", lang.pick("进程：", "PID:"));
    }
}

/// The state the old runtime reported about itself, in one line.
///
/// `None` for either count means the runtime did not report a populated health
/// object; the shell then says the state is unknown rather than inventing
/// "idle" from a defaulted zero.
#[cfg(any(unix, windows))]
fn legacy_reported_state(
    lang: HandoffLang,
    active_turns: Option<u32>,
    active_background_tasks: Option<u32>,
    local_waiters: Option<usize>,
) -> String {
    if let Some(waiters) = local_waiters
        && waiters > 0
    {
        return format!(
            "{} {waiters} {}",
            lang.pick("仍有", "still"),
            lang.pick("个本地界面连接该实例", "local UI(s) attached to it")
        );
    }
    match (active_turns, active_background_tasks) {
        (Some(turns), Some(tasks)) if turns > 0 || tasks > 0 => format!(
            "{} {turns} {} · {tasks} {}",
            lang.pick("仍有", "still"),
            lang.pick("个轮次", "turn(s)"),
            lang.pick("个后台任务", "background task(s)")
        ),
        (Some(0), Some(0)) if local_waiters == Some(0) => lang
            .pick(
                "实例空闲（无任务，无本地界面）",
                "The instance is idle (no work, no local UI)",
            )
            .to_string(),
        (Some(_), Some(_)) => lang
            .pick("未报告未完成的工作", "It reports no outstanding work")
            .to_string(),
        _ => lang
            .pick(
                "无法读取旧实例的任务状态",
                "Its work state could not be read",
            )
            .to_string(),
    }
}

#[cfg(any(unix, windows))]
fn legacy_exit_message(
    lang: HandoffLang,
    block: leveler_runtime_host::LegacyHandoffBlock,
    workspace: Option<&str>,
    version: Option<&str>,
    pid: Option<u32>,
    active_turns: Option<u32>,
    active_background_tasks: Option<u32>,
    local_waiters: Option<usize>,
) -> String {
    use std::fmt::Write as _;

    use leveler_runtime_host::LegacyHandoffBlock;
    let mut message = lang
        .pick(
            "CodeLeveler 检测到旧版 Runtime",
            "CodeLeveler found a previous runtime",
        )
        .to_string();
    legacy_identity_lines(lang, &mut message, workspace, version, pid);
    let _ = write!(
        message,
        "\n  {} {}",
        lang.pick("状态：", "State:"),
        legacy_reported_state(lang, active_turns, active_background_tasks, local_waiters)
    );
    let reason = match block {
        LegacyHandoffBlock::AccessTokenUnavailable => lang.pick(
            "该版本不支持自动交接所需的身份验证。",
            "This version does not support the authentication an automatic handover needs.",
        ),
        LegacyHandoffBlock::AtomicRetirementUnavailable => lang.pick(
            "该版本无法确认安全交接。",
            "This version could not confirm a safe handover.",
        ),
    };
    let _ = write!(message, "\n  {reason}");
    let next = if local_waiters.is_some_and(|waiters| waiters > 0) {
        lang.pick(
            "请先退出使用该实例的旧界面；它正常退出后会自动继续启动。",
            "Exit the old UI attached to this instance first; startup resumes automatically after it exits.",
        )
    } else if active_turns.is_some_and(|turns| turns > 0)
        || active_background_tasks.is_some_and(|tasks| tasks > 0)
    {
        lang.pick(
            "旧实例不会被打断，任务完成后请让它正常退出；随后会自动继续启动。",
            "The previous instance is not interrupted; let it exit normally after its work finishes. Startup then resumes automatically.",
        )
    } else {
        lang.pick(
            "未终止任何进程，也未取消任何任务。请让旧实例正常退出；它退出后会自动继续启动。若已确认无任务且它仍不退出，可显式结束该进程。",
            "No process was terminated and no work was cancelled. Let the previous instance exit normally; startup resumes automatically after it exits. If it is confirmed idle and still does not exit, end that process explicitly.",
        )
    };
    let _ = write!(
        message,
        "\n\n  {next}\n  {}",
        lang.pick(
            "可按 Ctrl+C 取消本次启动。",
            "Press Ctrl+C to cancel this launch.",
        )
    );
    message
}

#[cfg(any(unix, windows))]
fn legacy_retirement_message(
    lang: HandoffLang,
    workspace: Option<&str>,
    version: Option<&str>,
    pid: Option<u32>,
) -> String {
    use std::fmt::Write as _;

    let mut message = lang
        .pick(
            "CodeLeveler 正在接管空闲的旧版 Runtime",
            "CodeLeveler is taking over an idle previous runtime",
        )
        .to_string();
    legacy_identity_lines(lang, &mut message, workspace, version, pid);
    let _ = write!(
        message,
        "\n  {} {}\n\n  {}\n  {}",
        lang.pick("状态：", "State:"),
        lang.pick(
            "已请求旧实例安全退出（不再接收新工作，完成任务后退出）",
            "The previous instance was asked to retire safely (stop admitting work, exit after its work settles)"
        ),
        lang.pick(
            "正在等待旧实例释放端点，随后自动继续启动。",
            "Waiting for the previous instance to release the endpoint; startup then resumes automatically.",
        ),
        lang.pick(
            "可按 Ctrl+C 取消本次启动。",
            "Press Ctrl+C to cancel this launch.",
        )
    );
    message
}

#[cfg(any(unix, windows))]
pub(crate) fn daemon_launch() -> anyhow::Result<leveler_runtime_host::DetachedRuntimeLaunch> {
    Ok(leveler_runtime_host::DetachedRuntimeLaunch {
        executable: std::env::current_exe()?,
        ready_prefix: "leveler-tui-ready".to_string(),
    })
}

#[cfg(any(unix, windows))]
fn format_ensure_error(host: &leveler_runtime_host::EnsureError) -> String {
    use leveler_runtime_host::EnsureError;
    match host {
        EnsureError::UnknownGeneration => {
            let lang = HandoffLang::current();
            format!(
                    "{}\n  {}\n{}",
                    lang.pick("发现旧版本 CodeLeveler", "Previous CodeLeveler version detected"),
                    lang.pick(
                        "当前项目仍连接到不支持自动版本切换的早期版本。",
                        "This project is still connected to an earlier version that cannot complete an automatic version switch.",
                    ),
                    lang.pick(
                        "该版本无法自动完成版本切换；请退出后重新启动 CodeLeveler 以切换到当前版本。",
                        "This version cannot complete an automatic version switch. Exit and start CodeLeveler again to switch to the current version.",
                    ),
                )
        }
        EnsureError::RetireBlocked {
            waited_secs,
            active_turns,
            active_background_tasks,
        } => {
            let lang = HandoffLang::current();
            let waited = format_task_age(waited_secs.saturating_mul(1_000));
            format!(
                "{}\n  {} {waited} ({} {active_turns} · {} {active_background_tasks})\n  {}\n  {}",
                lang.pick(
                    "旧版本 CodeLeveler 仍在执行任务，本次启动无法自动接管运行时。",
                    "The previous CodeLeveler version is still working, so this launch cannot take over the runtime.",
                ),
                lang.pick("已等待", "waited"),
                lang.pick("当前轮次", "turns"),
                lang.pick("后台任务", "background tasks"),
                lang.pick(
                    "旧版本未被打断、未被终止，任务不会丢失；上面的状态里列了每个阻塞任务和停止命令。",
                    "The previous version was neither interrupted nor terminated, so no work is lost; the status above names each blocking task and its stop command.",
                ),
                lang.pick(
                    "处理完后重新启动 CodeLeveler 即可切换到当前版本；如需一直等待，设置 LEVELER_HANDOVER_DRAIN_TIMEOUT_SECS=0。",
                    "Start CodeLeveler again afterwards to switch to this version; set LEVELER_HANDOVER_DRAIN_TIMEOUT_SECS=0 to wait forever instead.",
                ),
            )
        }
        EnsureError::LegacyRetirementPending { .. } => {
            let lang = HandoffLang::current();
            format!(
                "{}\n  {}",
                lang.pick(
                    "旧版 Runtime 已接受安全退出，正在释放端点。",
                    "The previous runtime accepted safe retirement and is releasing its endpoint.",
                ),
                lang.pick(
                    "请稍后重新启动 CodeLeveler；现有任务不会被取消。",
                    "Start CodeLeveler again shortly; no existing work was cancelled.",
                ),
            )
        }
        EnsureError::LegacyMigrationRefused { .. } => {
            let lang = HandoffLang::current();
            format!(
                "{}\n  {}",
                lang.pick(
                    "无法确认旧版 Runtime 支持安全交接。",
                    "A safe handover from the previous runtime could not be confirmed.",
                ),
                lang.pick(
                    "请等待任务完成并让旧实例正常退出，然后重新启动 CodeLeveler。",
                    "Let any running work finish and the previous instance exit normally, then start CodeLeveler again.",
                ),
            )
        }
        EnsureError::ProtocolIncompatible { ours, peer } => {
            let lang = HandoffLang::current();
            format!(
                "{}\n  {} {}\n  {} {}\n  {}",
                lang.pick(
                    "后台运行时与当前 CodeLeveler 的协议版本不兼容，无法接管。",
                    "The background runtime and this CodeLeveler speak incompatible protocol versions; it cannot be adopted.",
                ),
                lang.pick("当前应用协议", "client protocol"),
                ours,
                lang.pick("后台运行时协议", "runtime protocol"),
                peer,
                lang.pick(
                    "未终止任何进程，也未取消任何任务；请更新或重启 Runtime 以使用兼容版本。",
                    "No process was terminated and no work was cancelled; update or restart the runtime with a compatible build.",
                ),
            )
        }
        EnsureError::ReadyTimeout {
            seconds,
            log_path,
            observation,
        } => {
            let lang = HandoffLang::current();
            let state = match observation {
                leveler_runtime_host::StartupObservation::Starting => lang.pick(
                    "旧进程还没完成启动（未公布就绪，进程仍在运行，本客户端不会把它杀掉）。",
                    "The previous process has not finished starting (no readiness published; it is still running and this client will not kill it).",
                ),
                leveler_runtime_host::StartupObservation::Unresponsive => lang.pick(
                    "旧进程已公布就绪但对连接无响应；这不能证明它已经退出。",
                    "The previous process published readiness but does not answer; that is not proof it has exited.",
                ),
                leveler_runtime_host::StartupObservation::ChildExited => lang.pick(
                    "启动的进程已退出且未公布就绪。",
                    "The process that was launched exited without publishing readiness.",
                ),
            };
            format!(
                "the local runtime did not become ready within {seconds}s\n  {state}\n  log: {}\n  retry, read the log, or run `leveler tui --in-process` as a fallback",
                log_path.display()
            )
        }
        EnsureError::StartupFailed { log_path, tail } => format!(
            "the local runtime failed to start (log: {}):\n{}\nrun `leveler tui --in-process` as a fallback",
            log_path.display(),
            tail
        ),
    }
}

#[cfg(any(unix, windows))]
fn map_ensure_error(error: anyhow::Error) -> anyhow::Error {
    if let Some(host) = error.downcast_ref::<leveler_runtime_host::EnsureError>() {
        return anyhow::anyhow!(format_ensure_error(host));
    }
    error
}

#[cfg(any(unix, windows))]
pub(crate) async fn ensure_tui_runtime(
    layout: &Layout,
) -> anyhow::Result<LocalSocketRuntimeClient> {
    // Execution-service recovery belongs to the runtime that will own the
    // state, and it must not delay this client's first frame. The daemon
    // reconciles the host after publishing readiness; the session snapshot
    // carries the structured running/failed state. Probing here (or listing
    // hosted tasks before the screen opens) made a busy host a startup blocker.
    let launch = daemon_launch()?;
    let ui = Arc::new(TuiHandoffUi {
        workspace: layout.primary_workspace().and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        }),
    });
    // A concurrent terminal can be retiring or starting the same runtime.
    // `UnknownGeneration` is the typed "nothing usable owns the endpoint
    // right now" observation; retry it briefly so a second TUI joins the
    // healthy replacement instead of telling the user to restart. The attempt
    // is read-only: no task, process or durable state is changed.
    let mut attempts = 0u32;
    loop {
        match leveler_runtime_host::ensure_default_runtime(layout, &launch, ui.clone()).await {
            Ok(client) => return Ok(client),
            Err(error)
                if attempts < 10
                    && matches!(
                        error.downcast_ref::<leveler_runtime_host::EnsureError>(),
                        Some(leveler_runtime_host::EnsureError::UnknownGeneration)
                    ) =>
            {
                attempts += 1;
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
            Err(error) => return Err(map_ensure_error(error)),
        }
    }
}

#[cfg(test)]
#[cfg(unix)]
async fn observe_retiring_runtime(
    client: &LocalSocketRuntimeClient,
    socket_path: &Path,
    _reason: leveler_client_protocol::RestartReason,
    observed_pid: Option<u32>,
    interval: Duration,
) -> leveler_runtime_host::DrainOutcome {
    leveler_runtime_host::observe_retiring_runtime(
        client,
        socket_path,
        observed_pid,
        interval,
        &TuiHandoffUi { workspace: None },
    )
    .await
}

fn make_url_opener() -> leveler_tui::UrlOpener {
    Arc::new(move |url| {
        Box::pin(async move {
            tokio::task::spawn_blocking(move || leveler_execution::open_url(&url))
                .await
                .map_err(|error| format!("URL 打开任务异常结束：{error}"))?
                .map_err(|error| error.to_string())
        })
    })
}

/// The collaboration axis every NEW interactive TUI session opens on.
///
/// An interactive terminal session is a conversation, and `/goal <task>` is the
/// durable way to ask for the goal lifecycle. The statement lives ONCE, on the
/// axis vocabulary itself
/// ([`leveler_coding_workflow::CollaborationMode::interactive_session`]), because
/// every interactive host states it — the terminal and the Desktop bridge.
/// Reading `CollaborationMode::default()` instead would hand the
/// axis to the product's coding-session default, and interactive clients would
/// silently disagree the moment that default moved. Resuming a session takes its
/// persisted axis and never passes through here.
fn interactive_session_collaboration() -> leveler_local_transport::CollaborationMode {
    leveler_local_transport::CollaborationMode::interactive_session()
}

/// The session-open request a bare `leveler` / `leveler tui` issues.
///
/// The axis is stated by [`interactive_session_collaboration`] and is `Chat`.
/// `leveler run` and a wire request that omits the field resolve to the same
/// product default, and resume takes the session's persisted axis.
fn interactive_session_request(
    model: Option<leveler_client_protocol::ModelRef>,
    mode: leveler_client_protocol::PermissionProfile,
    permission_contract: Option<leveler_client_protocol::PermissionContract>,
    auto_approve: bool,
) -> CreateSessionRequest {
    CreateSessionRequest {
        request_id: Some(leveler_client_protocol::CommandId::generate()),
        collaboration: interactive_session_collaboration(),
        workspace: leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault,
        goal: "interactive session".to_string(),
        model,
        mode,
        permission_contract,
        // `--auto-approve` becomes this session's policy; the daemon runs the
        // turn and it survives this client disconnecting.
        approval_policy: if auto_approve {
            leveler_client_protocol::ApprovalPolicy::AutoApprove
        } else {
            leveler_client_protocol::ApprovalPolicy::Interactive
        },
    }
}

/// Tell the user, on stderr, which hosted tasks lost their controlling host.
///
/// A real interactive boot shows this through the structured startup-recovery
/// snapshot. An invocation that cannot take over a terminal has no first frame
/// to protect and no client to receive that projection, so the diagnostic must
/// stay on stderr where the pre-background path put it.
fn report_host_recovery(recovery: &leveler_execution::execution_host::HostRecovery) {
    use leveler_execution::execution_host::ProcessPresence;
    let zh = matches!(leveler_tui::Locale::resolve(None), leveler_tui::Locale::Zh);
    let pick = |zh_text: &'static str, en_text: &'static str| {
        if zh { zh_text } else { en_text }
    };
    for task in &recovery.tasks {
        let command = blocker_command_line(&task.program, &task.args);
        let state = match task.process {
            ProcessPresence::Gone => pick(
                "进程已确认结束，退出状态未能记录",
                "the process is confirmed gone; its exit status was never recorded",
            ),
            ProcessPresence::Present => pick(
                "进程可能仍在运行：未终止，也未重新执行",
                "its process may still be running: not signalled and not started again",
            ),
            ProcessPresence::Unobservable => pick(
                "无法确认进程状态：未终止，也未重新执行",
                "its process state could not be verified: not signalled and not started again",
            ),
        };
        eprintln!(
            "{} {}\n  {} ({state})",
            pick(
                "上一个执行宿主已退出；后台任务控制权丢失：",
                "The previous execution host is gone; background task control was lost:",
            ),
            task.task_id,
            command,
        );
    }
    if !recovery.unresolved_intents.is_empty() {
        eprintln!(
            "{} {}",
            pick(
                "上一个执行宿主留下未决启动意图（是否启动无法确认，已保留记录）：",
                "The previous execution host left unresolved spawn intents (launch unproven, records kept):",
            ),
            recovery.unresolved_intents.join(", "),
        );
    }
}

fn boot_untrusted_config(layout: &Layout) -> Vec<String> {
    layout
        .primary_workspace()
        .map(crate::trust_cmds::untrusted_config_display)
        .unwrap_or_default()
}

/// Launch the interactive TUI against an already-connected local runtime and
/// an explicit session. Shared by `leveler bot chat/open` after Bot session
/// creation/validation, so the client still talks only through the protocol.
#[cfg(any(unix, windows))]
pub(crate) async fn launch_tui_session(
    layout: &Layout,
    client: Arc<LocalSocketRuntimeClient>,
    session_id: leveler_core::SessionId,
    model_notice: Option<String>,
) -> anyhow::Result<std::process::ExitCode> {
    let snapshot = client
        .snapshot(&session_id)
        .await
        .map_err(|error| anyhow::anyhow!("cannot open session {session_id}: {error}"))?;
    let context_window = snapshot
        .model
        .as_ref()
        .and_then(|model| {
            leveler_app::GlobalConfig::load()
                .ok()
                .and_then(|global| global.context_window_for(&model.to_string()))
        })
        .unwrap_or(0);
    let global = leveler_app::GlobalConfig::load()?;
    let boot = leveler_tui::Boot {
        session_id,
        user: std::env::var("USER").unwrap_or_else(|_| "there".to_string()),
        version: env!("CARGO_PKG_VERSION").to_string(),
        show_welcome: false,
        draft_path: Some(layout.state_dir.join("draft.txt")),
        history_path: Some(layout.state_dir.join("input_history.json")),
        context_window,
        locale: leveler_tui::Locale::resolve(global.lang.as_deref()),
        untrusted_config: boot_untrusted_config(layout),
        thinking: None,
        model_notice,
    };
    let router =
        crate::tui_router::TuiRouterClient::new(layout.clone(), boot.session_id.clone(), client);
    let client: Arc<dyn InteractiveRuntimeClient> = router;
    let exit = leveler_tui::run_with_bot_tools(
        client,
        Some(make_url_opener()),
        Some(crate::clean_cmd::clean_host()),
        boot,
        // The daemon owns its work; closing this client does not stop it.
        leveler_tui::ClientExitScope::DetachesFromRuntime,
    )
    .await?;
    if exit == leveler_tui::TuiExit::Restart {
        crate::upgrade_cmd::restart_after_update();
    }
    Ok(std::process::ExitCode::SUCCESS)
}

/// Open the interactive terminal UI. Reuses a healthy per-repository daemon
/// when possible and otherwise starts the runtime inside the TUI process.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn cmd_tui(
    layout: Layout,
    model: Option<String>,
    mode: Option<RunMode>,
    permission_contract: Option<String>,
    auto_approve: bool,
    in_process: bool,
    socket: Option<PathBuf>,
    session: Option<String>,
    config_overridden: bool,
) -> anyhow::Result<std::process::ExitCode> {
    // Start-up self-update runs before the terminal is taken over: a
    // successful install replaces this process in place, which is only safe
    // outside the alternate screen. It is on by default; package-manager users
    // can opt out with `[update].auto_update = false`.
    crate::upgrade_cmd::run_startup_update().await;
    if in_process && socket.is_some() {
        anyhow::bail!("--socket cannot be combined with --in-process");
    }
    let explicit_socket = socket.is_some();
    let intent = socket_intent(in_process, auto_approve, explicit_socket, config_overridden);
    if auto_approve && intent == SocketIntent::RequireExplicit {
        anyhow::bail!(
            "socket clients cannot elevate daemon permissions; start `leveler serve \
             --auto-approve` instead"
        );
    }
    let socket_path = socket.unwrap_or_else(|| layout.socket_path());
    let socket_client = match intent {
        SocketIntent::Embedded => None,
        // The normal product path: discover the repository's runtime, start
        // one when none is running, and connect. The TUI does not own task
        // lifetime here — closing it leaves the daemon (and its tasks)
        // running. Platforms without local IPC keep the embedded runtime.
        #[cfg(any(unix, windows))]
        SocketIntent::ProbeDefault => {
            let client = ensure_tui_runtime(&layout).await?;
            // Supervisor semantics for a daemon that dies mid-session: the
            // client's reconnect/request paths call back into the same
            // ensure-daemon flow (idempotent; a concurrent revival race
            // elects one winner), the restarted daemon keeps its durable
            // RuntimeId, recovery reacquires a fresh OwnerEpoch inside the
            // daemon, and session subscriptions resync from a fresh snapshot.
            client.set_reviver(Arc::new(leveler_runtime_host::DaemonReviver::new(
                layout.clone(),
                daemon_launch()?,
                // Revival runs while the TUI owns terminal input and output.
                leveler_runtime_host::NonInteractiveHandoffUi::new(),
            )));
            Some(client)
        }
        #[cfg(not(any(unix, windows)))]
        SocketIntent::ProbeDefault => leveler_runtime_host::probe_default_runtime(&socket_path)
            .await
            .map_err(|error| {
                anyhow::anyhow!(
                    "the local runtime at {} answered the probe but rejected the client: {error}",
                    socket_path.display()
                )
            })?,
        SocketIntent::RequireExplicit => Some(
            leveler_runtime_host::connect_existing_runtime(&socket_path)
                .await
                .map_err(|error| {
                    anyhow::anyhow!(
                        "cannot connect to requested local runtime at {}: {error}; start \
                         `leveler serve --socket {}` for this repository",
                        socket_path.display(),
                        socket_path.display()
                    )
                })?,
        ),
    };
    if let Some(client) = socket_client {
        let model = model
            .as_deref()
            .map(crate::common::parse_model_ref)
            .transpose()?;
        let client = Arc::new(client);
        let (session_id, context_window, model_notice) = if let Some(id) = session.as_deref() {
            let session_id = leveler_core::SessionId::new(id);
            let snap = client.snapshot(&session_id).await.map_err(|e| {
                anyhow::anyhow!(
                    "cannot open session {id}: {e}\n\
                     list sessions: leveler resume"
                )
            })?;
            // R006 R6-P2: --auto-approve was a silent no-op on `--session`
            // resume — the policy lives only in the daemon's session map, and
            // reconnecting never re-asserted it, so approvals fell back to a
            // 5-minute human timeout → Deny → guard kill. Re-assert the
            // session's effective policy through the same trust gate as
            // creation. Without the flag nothing changes (no blanket upgrade).
            if auto_approve {
                use leveler_local_transport::LocalRuntimeService as _;
                client
                    .attach_session_policy(
                        &session_id,
                        leveler_client_protocol::ApprovalPolicy::AutoApprove,
                    )
                    .await
                    .map_err(|e| {
                        anyhow::anyhow!("cannot re-assert auto-approve on session {id}: {e}")
                    })?;
            }
            // An explicit `--permission` overrides the persisted mode; absence
            // keeps it. The command persists AND moves the live cell, so the
            // UI, the row and the running turn cannot disagree.
            let adopt = parse_contract_flag(permission_contract.as_deref())?;
            if let Some(explicit) = mode {
                let requested = map_mode(explicit);
                if requested.as_str() != snap.mode.as_str() || adopt.is_some() {
                    // A session setting is snapshot-versioned: the daemon
                    // rejects a raw `send`, so deliver it with the version the
                    // snapshot above actually observed. A contract adoption is
                    // one write with the tier it was chosen under.
                    crate::common::deliver_permission_change(
                        client.as_ref(),
                        &session_id,
                        requested,
                        adopt.map(crate::common::wire_contract),
                        snap.last_sequence.unwrap_or(0),
                    )
                    .await
                    .map_err(|e| {
                        anyhow::anyhow!("cannot apply --permission to session {id}: {e}")
                    })?;
                }
            } else if let Some(contract) = adopt {
                crate::common::deliver_permission_change(
                    client.as_ref(),
                    &session_id,
                    protocol_mode_to_runtime(snap.mode),
                    Some(crate::common::wire_contract(contract)),
                    snap.last_sequence.unwrap_or(0),
                )
                .await
                .map_err(|e| anyhow::anyhow!("cannot adopt V2 on session {id}: {e}"))?;
            }
            // The daemon path has no model registry of its own and the
            // snapshot carries the model's name but not its limits, so the
            // context gauge had nothing to divide by — and, contrary to the
            // note that used to sit here, no later turn ever filled it in.
            // The window the user configured for that model is right here.
            let window = snap
                .model
                .as_ref()
                .and_then(|m| {
                    leveler_app::GlobalConfig::load()
                        .ok()
                        .and_then(|g| g.context_window_for(&m.to_string()))
                })
                .unwrap_or(0);
            // A resumed session keeps its own model; nothing was substituted.
            (session_id, window, None)
        } else {
            // R006 R6-P5: bare `leveler tui` silently starts a NEW session, so
            // an interrupted long-running goal is easy to abandon by accident —
            // every resume in Batch #1 needed a session UUID the user has no
            // way to know. Surface resumable work before creating another one.
            if let Some(hint) = resumable_session_hint(&layout).await {
                eprintln!("{hint}");
            }
            let (default_mode, default_contract) = project_permission_default(&layout);
            let new_contract = resolve_contract(
                parse_contract_flag(permission_contract.as_deref())?,
                default_contract,
            );
            let bootstrap = client
                .create_session(interactive_session_request(
                    model,
                    wire_mode(resolve_mode(mode, default_mode)),
                    Some(crate::common::wire_contract(new_contract)),
                    auto_approve,
                ))
                .await?;
            if let Some(notice) = bootstrap.notice.as_deref() {
                // Also on stderr: the alternate screen wipes the status line on
                // exit, and a startup fact must survive in the scrollback.
                eprintln!("{notice}");
            }
            (
                bootstrap.session.id,
                bootstrap.context_window,
                bootstrap.notice,
            )
        };
        let global = leveler_app::GlobalConfig::load()?;
        let boot = leveler_tui::Boot {
            session_id,
            user: std::env::var("USER").unwrap_or_else(|_| "there".to_string()),
            version: env!("CARGO_PKG_VERSION").to_string(),
            // Workbench Header already shows project context; no welcome card.
            show_welcome: false,
            draft_path: Some(layout.state_dir.join("draft.txt")),
            history_path: Some(layout.state_dir.join("input_history.json")),
            context_window,
            locale: leveler_tui::Locale::resolve(global.lang.as_deref()),
            untrusted_config: boot_untrusted_config(&layout),
            // The runtime reports the session's Thinking Level in the user's
            // own vocabulary, and the TUI adopts it from the first snapshot; a
            // boot value here would be a guess about capability.
            thinking: None,
            // A startup fact the runtime decided while creating the session
            // (today: a persisted default model this environment could not
            // resolve). Shown as a status notice because it is why the model on
            // screen is not the one the user last chose.
            model_notice,
        };
        let router = crate::tui_router::TuiRouterClient::new(
            layout.clone(),
            boot.session_id.clone(),
            client,
        );
        let client: Arc<dyn InteractiveRuntimeClient> = router;
        let exit = leveler_tui::run_with_bot_tools(
            client,
            Some(make_url_opener()),
            Some(crate::clean_cmd::clean_host()),
            boot,
            // The daemon owns its work; closing this client does not stop it.
            leveler_tui::ClientExitScope::DetachesFromRuntime,
        )
        .await;
        let exit = exit?;
        // `/update` installed a new binary: replace this process, preserving
        // the original invocation. The daemon keeps serving either way.
        if exit == leveler_tui::TuiExit::Restart {
            crate::upgrade_cmd::restart_after_update();
        }
        return Ok(std::process::ExitCode::SUCCESS);
    }

    let app = Arc::new(Application::assemble(layout)?);
    let (model_ref, model_notice) = resolve_model_with_notice(app.as_ref(), model)?;
    app.schedule_capability_discovery_for_model(&model_ref);

    // One resolution per launch. A resume falls back to the PERSISTED mode
    // (never a default), a new session falls back to the project default; an
    // explicit `--permission` replaces either.
    let (session_id, mode, persisted_mode) = if let Some(id) = session.as_deref() {
        let session_id = leveler_core::SessionId::new(id);
        // Fail early with a clear message if the id is unknown for this repo.
        let db = app.open_database().await?;
        leveler_storage::SessionRepository::new(&db)
            .get(&session_id)
            .await?
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "session `{id}` not found in this repository.\n\
                     list sessions: leveler resume"
                )
            })?;
        // A starting process reaps the zombie turns its own runtime left
        // behind. Creating a session did that; reopening one did not — so a
        // session resumed after the previous process was killed opened with the
        // killed turn still marked `running`, and the interface painted a live
        // "waiting for the model" clock over work that had been dead since the
        // kill. Scoped to this session: reopening one must not disturb another.
        app.reap_zombie_turns(&db, Some(&session_id)).await?;
        let persisted = app
            .persisted_permission_profile(&session_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("session `{id}` has no execution row"))?;
        let mode = resolve_mode(mode, persisted);
        (session_id, mode, Some(persisted))
    } else {
        let mode = resolve_mode(mode, project_default_mode(&app.layout));
        let id = app
            .create_session_with_collaboration(
                &model_ref,
                "interactive session",
                mode,
                interactive_session_collaboration(),
            )
            .await?;
        (id, mode, None)
    };

    let in_process_client = Arc::new(InProcessRuntimeClient::new_with_options(
        app.clone(),
        model_ref.clone(),
        mode,
        false,
        auto_approve,
    ));
    // Configuration is live state: watch the files and relay applied
    // generations to the attached client without restarting the runtime.
    app.start_config_watcher();
    app.spawn_capability_refresh();
    in_process_client.spawn_config_bridge();
    in_process_client.spawn_mindspace_change_bridge();
    in_process_client.spawn_session_wakeups();
    in_process_client.install_bot_orchestration();
    // Recovery is real background work with out-of-process waits. Bind this
    // boot synchronously, start the stages, and let them finish behind the UI:
    // snapshots and the settlement event carry the structured result, so a slow
    // or broken host is reported instead of leaving the terminal blank.
    //
    // An invocation that cannot take over a terminal has no first frame to
    // protect and no client to receive the projection; the TUI is about to
    // fail on its own tty check. Converge recovery synchronously so the stderr
    // diagnostic still names the tasks that lost their controlling host.
    use std::io::IsTerminal as _;
    if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
        in_process_client.spawn_startup_recovery(false);
    } else {
        match app.reconcile_execution_services().await {
            Ok(Some(recovery)) => report_host_recovery(&recovery),
            Ok(None) => {}
            Err(error) => eprintln!("后台恢复失败 · execution_services: {error}"),
        }
    }
    // A previous process may have quit while an extraction was in flight.
    // The durable job survived that quit; resume it now, before the user has
    // to touch the original session again.
    app.recover_memory_captures(&model_ref).await;
    // The created row already carries `mode`; on a resume an explicit flag has
    // to move the persisted row + live cell like any other profile change.
    // There is no attached client yet, so use the same durable writer a
    // headless resume uses: one write for the row and the running cell.
    if let Some(persisted) = persisted_mode
        && persisted != mode
    {
        app.set_persisted_permission_profile(&session_id, mode)
            .await?;
    }
    let quit_client = in_process_client.clone();

    let client: Arc<dyn InteractiveRuntimeClient> = in_process_client;

    let draft_path = app.layout.state_dir.join("draft.txt");
    let history_path = app.layout.state_dir.join("input_history.json");
    // The active model's context window feeds the TUI context gauge.
    let effective_config = app.effective_config();
    let context_window = effective_config
        .models
        .iter()
        .find(|m| m.profile.id == model_ref.model && m.profile.provider == model_ref.provider)
        .map(|m| m.profile.limits.context_window)
        .unwrap_or(0);
    let boot = leveler_tui::Boot {
        session_id,
        user: std::env::var("USER").unwrap_or_else(|_| "there".to_string()),
        version: env!("CARGO_PKG_VERSION").to_string(),
        // Workbench Header already shows project context; no welcome card.
        show_welcome: false,
        draft_path: Some(draft_path),
        history_path: Some(history_path),
        context_window,
        // LEVELER_LANG → ~/.leveler/config.toml lang → system → zh.
        locale: leveler_tui::Locale::resolve(app.effective_config().lang.as_deref()),
        untrusted_config: boot_untrusted_config(&app.layout),
        thinking: effective_config
            .models
            .iter()
            .find(|m| m.profile.id == model_ref.model && m.profile.provider == model_ref.provider)
            .and_then(|m| leveler_app::ui_thinking_state(Some(&m.profile), None)),
        model_notice,
    };

    let exit = leveler_tui::run_with_bot_tools(
        client,
        Some(make_url_opener()),
        Some(crate::clean_cmd::clean_host()),
        boot,
        // The runtime lives in this process; exiting it ends everything the
        // runtime owns.
        leveler_tui::ClientExitScope::EndsWithClient,
    )
    .await;
    // Terminal loss is not an explicit session stop, but this process owns
    // the runtime. Shut it down on both success and terminal I/O failure.
    let _ = quit_client
        .send(leveler_client_protocol::ClientCommand::Quit)
        .await;
    let exit = exit?;
    if exit == leveler_tui::TuiExit::Restart {
        crate::upgrade_cmd::restart_after_update();
    }
    Ok(std::process::ExitCode::SUCCESS)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn cmd_serve(
    layout: Layout,
    model: Option<String>,
    mode: Option<RunMode>,
    auto_approve: bool,
    sandbox: bool,
    socket: Option<PathBuf>,
    tcp: Option<SocketAddr>,
    ready_json: Option<PathBuf>,
) -> anyhow::Result<std::process::ExitCode> {
    let socket_path = socket.unwrap_or_else(|| layout.socket_path());
    let app = Arc::new(Application::assemble(layout)?);
    // The daemon hosts deterministic executions too. A model is required by an
    // agent turn, not by the runtime itself.
    let (model_ref, model_notice) = resolve_optional_model_with_notice(app.as_ref(), model)?;
    // The daemon's own stderr goes to `daemon.log`, which nobody reads. Keep the
    // fact on the application instead so the next created session can hand it to
    // its client with the bootstrap — the one channel a client is guaranteed to
    // read, since it subscribes to the session stream only after the call.
    if let Some(notice) = model_notice {
        app.set_default_model_notice(notice);
    }
    let default_mode = resolve_mode(mode, project_default_mode(&app.layout));

    // Minted here so the runtime can retire this process itself once work
    // drains (ShutdownWhenIdle); the signal handlers below cancel the same
    // token, so there is one shutdown path rather than two.
    let shutdown = CancellationToken::new();
    // One client-presence counter, shared by both transports and the runtime:
    // the daemon's idle eviction reads exactly what the transport counts.
    let local_waiters = leveler_local_transport::LocalWaiters::new();
    let runtime = Arc::new(
        match &model_ref {
            Some(model) => InProcessRuntimeClient::new_with_options(
                app.clone(),
                model.clone(),
                default_mode,
                sandbox,
                auto_approve,
            ),
            None => InProcessRuntimeClient::new_without_model(
                app.clone(),
                default_mode,
                sandbox,
                auto_approve,
            ),
        }
        .with_process_shutdown(shutdown.clone())
        .with_client_presence(local_waiters.clone()),
    );
    app.start_config_watcher();
    app.spawn_capability_refresh();
    runtime.spawn_config_bridge();
    runtime.spawn_mindspace_change_bridge();
    runtime.spawn_session_wakeups();
    // The host establishes exclusive ownership before recovery and publishes
    // readiness only after the application finishes its existing recovery.
    let prepared = leveler_runtime_host::prepare_daemon(
        &app,
        &runtime,
        &socket_path,
        tcp,
        ready_json.as_deref(),
        local_waiters,
    )
    .await?;
    let mut bound = prepared.bound;
    let runtime_id = prepared.runtime_id;
    let artifact_cleanup_app = Arc::clone(&app);
    tokio::spawn(async move { artifact_cleanup_app.sweep_tool_artifacts().await });
    // Tool caches are shared by workspace daemons. Cleanup keeps the cache
    // lease for each deletion and runs away from the startup/turn lane.
    let storage_home = app.layout.home().clone();
    tokio::task::spawn_blocking(move || {
        use leveler_project::hygiene::{execute_tool_cache_cleanup, plan_tool_cache_cleanup};
        let options = crate::clean_cmd::options_from_config(&storage_home);
        let plan = plan_tool_cache_cleanup(&storage_home, &options);
        if !plan.is_empty() {
            let report = execute_tool_cache_cleanup(&storage_home, &plan, &options);
            if !report.failures.is_empty() {
                tracing::debug!(
                    failed = report.failures.len(),
                    "tool-cache cleanup deferred"
                );
            }
        }
    });
    // The daemon is the workspace's runtime for every attached client. Resume
    // capture work a previous process left claimable; without this the daemon
    // would only retry it when the original session ran another turn.
    if let Some(model) = &model_ref {
        app.recover_memory_captures(model).await;
    }

    crate::output::outln!("{}", Line::heading("Local runtime ready"));
    if let Some(server) = &bound.unix {
        crate::output::outln!("  socket: {}", server.path().display());
    }
    if let Some((server, token)) = &bound.tcp {
        crate::output::outln!("  tcp: {}", server.local_addr()?);
        // Printed once to the operator's own terminal: this is how an
        // external client authenticates. Not logged elsewhere.
        crate::output::outln!("  token: {token}");
    }
    match &model_ref {
        Some(model) => crate::output::outln!("  model: {model}"),
        None => crate::output::outln!(
            "  model: none (deterministic tasks only; run `leveler init` and /model to add one)"
        ),
    }
    crate::output::outln!("  runtime: {runtime_id}");
    crate::output::outln!("  press Ctrl+C to stop the daemon");

    let signal_shutdown = shutdown.clone();
    let signalled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let signal_received = signalled.clone();
    tokio::spawn(async move {
        // Ctrl-C and SIGTERM both reach the graceful path: a plain `kill`
        // must not orphan background tasks / the browser tree (R004 F7).
        #[cfg(unix)]
        {
            let mut term =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    .expect("install SIGTERM handler");
            // SIGHUP: a closing spawn terminal must trigger the same graceful
            // path, never a default hard kill that orphans background tasks
            // and wipes session policy (R006 R6-P2).
            let mut hup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
                .expect("install SIGHUP handler");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
                _ = hup.recv() => {}
            }
        }
        #[cfg(not(unix))]
        if tokio::signal::ctrl_c().await.is_err() {
            return;
        }
        signal_received.store(true, std::sync::atomic::Ordering::Release);
        signal_shutdown.cancel();
    });
    runtime.spawn_idle_eviction(leveler_runtime_host::daemon_idle_timeout());
    let unix_serve = async {
        let result = match bound.unix.as_mut() {
            Some(server) => server.serve_until_shutdown(shutdown.clone()).await,
            None => Ok(()),
        };
        if result.is_err() {
            shutdown.cancel();
        }
        result
    };
    let tcp_serve = async {
        let result = match bound.tcp.take() {
            Some((server, _)) => server.serve(shutdown.clone()).await,
            None => Ok(()),
        };
        if result.is_err() {
            shutdown.cancel();
        }
        result
    };
    let (unix_result, tcp_result) = tokio::join!(unix_serve, tcp_serve);
    // Keep endpoint ownership through cleanup. A retirement committed against
    // an idle snapshot must preserve any independent work observed afterward.
    let cleanup = if signalled.load(std::sync::atomic::Ordering::Acquire)
        || unix_result.is_err()
        || tcp_result.is_err()
    {
        runtime
            .send(leveler_client_protocol::ClientCommand::Quit)
            .await
    } else {
        runtime.finish_daemon_retirement().await
    };
    // A host with nothing left to own has no reason to outlive this runtime.
    // It decides for itself: a live workload or an unresolved spawn intent
    // keeps it serving through the replacement. Run it on EVERY exit path —
    // including a serve/cleanup error — because this runtime is about to stop
    // being the host's client either way. Bounded: an unresponsive host must
    // not delay the runtime's own exit. The host also reclaims itself when no
    // runtime ever asks (a crash or kill), so this stays best-effort.
    match tokio::time::timeout(
        std::time::Duration::from_secs(5),
        app.background_tasks().retire_execution_host_if_idle(),
    )
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            tracing::info!(%error, "the execution host kept running after this runtime exited");
        }
        Err(_) => tracing::info!("timed out asking the execution host to retire"),
    }
    unix_result?;
    tcp_result?;
    cleanup?;
    Ok(std::process::ExitCode::SUCCESS)
}

/// Interactive resume: reopen a session in the TUI (the mainstream `resume`).
/// With no id, list recent sessions so the user can pick one to reopen.
pub(crate) async fn cmd_resume(
    layout: Layout,
    id: Option<String>,
    config_overridden: bool,
) -> anyhow::Result<std::process::ExitCode> {
    let Some(id) = id else {
        return list_sessions_for_resume(layout).await;
    };
    // Reopen reuses the TUI session path; persisted model/mode are restored.
    // No explicit `--permission`: absence keeps the persisted mode.
    cmd_tui(
        layout,
        None,
        None,
        None,
        false,
        false,
        None,
        Some(id),
        config_overridden,
    )
    .await
}

/// Print recent sessions with a copy-paste `leveler resume <id>` hint.
async fn list_sessions_for_resume(layout: Layout) -> anyhow::Result<std::process::ExitCode> {
    let app = Application::assemble(layout)?;
    let db = app.open_database().await?;
    let sessions = leveler_storage::SessionRepository::new(&db).list().await?;
    if sessions.is_empty() {
        crate::output::outln!(
            "{}",
            Line::warn("No sessions yet. Start one with `leveler`.")
        );
        return Ok(std::process::ExitCode::SUCCESS);
    }
    crate::output::outln!(
        "{}",
        Line::heading("Recent sessions — reopen with `leveler resume <id>`")
    );
    for s in sessions.iter().take(20) {
        crate::output::outln!("  {}  [{}]  {}", s.id, s.status.as_str(), s.goal);
    }
    Ok(std::process::ExitCode::SUCCESS)
}

/// A one-line notice when this repository has work that could be resumed.
///
/// R6-P5: the affordance gap is not that resume is missing — it is that
/// starting fresh is the silent default, so an interrupted long-running goal
/// is easy to abandon by accident. Returns `None` when there is nothing to
/// resume, and never fails the launch: a hint that cannot be produced is not
/// a reason to refuse to start.
async fn resumable_session_hint(layout: &Layout) -> Option<String> {
    let app = Application::assemble(layout.clone()).ok()?;
    let db = app.open_database().await.ok()?;
    let sessions = leveler_storage::SessionRepository::new(&db)
        .list()
        .await
        .ok()?;
    let rows: Vec<(String, String, String)> = sessions
        .iter()
        .map(|s| (s.id.clone(), s.status.as_str().to_string(), s.goal.clone()))
        .collect();
    format_resumable_hint(&rows).map(|body| Line::warn(&body).to_string())
}

/// Pure formatting half of [`resumable_session_hint`], split out so the rule
/// (which statuses count, what the user is told) is testable without a daemon.
fn format_resumable_hint(sessions: &[(String, String, String)]) -> Option<String> {
    let resumable: Vec<_> = sessions
        .iter()
        .filter(|(_, status, _)| matches!(status.as_str(), "incomplete" | "blocked"))
        .collect();
    let (id, status, goal) = resumable.first()?;
    let first_line = goal.lines().next().unwrap_or("").trim();
    let goal = if first_line.chars().count() > 60 {
        let cut: String = first_line.chars().take(60).collect();
        format!("{cut}…")
    } else {
        first_line.to_string()
    };
    let more = match resumable.len() {
        1 => String::new(),
        n => format!(" (+{} more — `leveler resume`)", n - 1),
    };
    Some(format!(
        "Starting a NEW session. Unfinished work here: {id} [{status}] {goal}{more}\n  \
         resume it with: leveler resume {id}"
    ))
}

/// Headless recovery of an interrupted non-interactive run (`run --resume`).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn cmd_run_resume(
    layout: Layout,
    id: String,
    instruction: Option<String>,
    mode: Option<RunMode>,
    permission_contract: Option<String>,
    auto_approve: bool,
    confirm_recovery: bool,
    output: OutputFormat,
    sandbox: bool,
    max_model_steps: Option<u32>,
    allow_plaintext_secrets: bool,
    approval_channel: Option<&str>,
    control_channel: Option<&str>,
) -> anyhow::Result<std::process::ExitCode> {
    if let Some(instruction) = &instruction {
        // A resume instruction is appended to an existing transcript and has
        // no per-command plaintext permit channel. Refuse instead of silently
        // downgrading an explicit `--allow-plaintext-secrets` to `[REDACTED]`.
        if allow_plaintext_secrets && !leveler_core::detect_secrets(instruction).is_empty() {
            let error = anyhow::anyhow!(
                "恢复指令不支持明文凭据；请使用 TUI 的安全接管或 /secret，\
                 或在新的 `leveler run --allow-plaintext-secrets` 任务中提供"
            );
            emit_cli_failure(output, Some(&id), &error);
            return Err(error);
        }
        if let Err(message) = leveler_app::secret_input::admit_uninteractive_input(
            instruction,
            allow_plaintext_secrets,
        ) {
            let error = anyhow::anyhow!(message);
            emit_cli_failure(output, Some(&id), &error);
            return Err(error);
        }
    }
    // Resume reloads collaboration and active capabilities from durable state.
    let mut app = match Application::assemble(layout) {
        Ok(app) => app,
        Err(error) => {
            let error = anyhow::Error::new(error);
            emit_cli_failure(output, Some(&id), &error);
            return Err(error);
        }
    }
    .with_model_step_ceiling(max_model_steps);
    // The same eval-only seams a fresh `run` reads must apply to the resumed
    // turn; otherwise the resumed session runs under a different context
    // policy than the run that produced it. Production env is unset.
    if let Some(overrides) = match eval_env_overrides() {
        Ok(overrides) => overrides,
        Err(error) => {
            emit_cli_failure(output, Some(&id), &error);
            return Err(error);
        }
    } {
        app = app.with_execution_overrides(overrides);
    }
    let session_id = leveler_core::SessionId::new(id.clone());

    // The row is the axis and model SoT: a missing session fails here instead
    // of silently starting a replacement, and the resumed turn reports the
    // same model identity the session was created with.
    let (collaboration, session_model) = match app.session_resume_header(&session_id).await {
        Ok(header) => header,
        Err(error) => {
            let error = anyhow::Error::new(error);
            emit_cli_failure(output, Some(&id), &error);
            return Err(error);
        }
    };
    let execution = CollaborationExecution::of(collaboration);
    if output == OutputFormat::Jsonl {
        let mut started = serde_json::json!({
            "type": "session_started",
            "session_id": id,
        });
        if let Some(model) = &session_model {
            started["model"] = serde_json::json!(model);
            if let Some((provider, _)) = model.split_once('/') {
                started["provider"] = serde_json::json!(provider);
            }
        }
        emit_jsonl(started);
    }

    if sandbox && let Err(error) = app.set_persisted_sandbox(&session_id, true).await {
        let error = anyhow::Error::new(error);
        emit_cli_failure(output, Some(&id), &error);
        return Err(error);
    }

    // An explicit `--permission` overrides the persisted mode. This is the one
    // durable write the resume then reads back, so the resumed turn, the row
    // and any later snapshot all agree. Absence keeps the persisted mode.
    if let Some(explicit) = mode
        && let Err(error) = app
            .set_persisted_permission_profile(&session_id, map_mode(explicit))
            .await
    {
        let error = anyhow::Error::new(error);
        emit_cli_failure(output, Some(&id), &error);
        return Err(error);
    }
    let parsed_contract = match parse_contract_flag(permission_contract.as_deref()) {
        Ok(value) => value,
        Err(error) => {
            emit_cli_failure(output, Some(&id), &error);
            return Err(error);
        }
    };
    if let Some(contract) = parsed_contract {
        let current = match app.persisted_permission_profile(&session_id).await {
            Ok(Some(value)) => value,
            Ok(None) => anyhow::bail!("session {id} has no persisted permission mode"),
            Err(error) => {
                let error = anyhow::Error::new(error);
                emit_cli_failure(output, Some(&id), &error);
                return Err(error);
            }
        };
        if let Err(error) = app
            .set_persisted_permission_state(&session_id, contract, current)
            .await
        {
            let error = anyhow::Error::new(error);
            emit_cli_failure(output, Some(&id), &error);
            return Err(error);
        }
    }

    // The explicit answer to a RecoveryConfirmationRequired stop: the user
    // inspected the workspace, so close the interrupted call(s) first.
    if confirm_recovery {
        let closed = match app.acknowledge_crash_window(&session_id).await {
            Ok(closed) => closed,
            Err(error) => {
                let error = anyhow::Error::new(error);
                emit_cli_failure(output, Some(&id), &error);
                return Err(error);
            }
        };
        if output == OutputFormat::Text {
            crate::output::outln!(
                "{}",
                Line::warn(&format!(
                    "Acknowledged {closed} interrupted tool call(s); they were NOT replayed."
                ))
            );
        }
    }

    if output == OutputFormat::Text {
        crate::output::outln!("{}", Line::heading(&format!("Resuming session {id}")));
        crate::output::outln!("  collab: {}", collaboration.as_str());
    }

    if instruction
        .as_deref()
        .is_none_or(|text| text.trim().is_empty())
        && control_channel == Some("jsonl")
    {
        anyhow::bail!(
            "--control-channel jsonl requires a continuation instruction when resuming; the steer would have no turn to enter"
        );
    }
    let approver = build_approver(auto_approve, approval_channel);
    let cancellation = CancellationToken::new();
    spawn_interrupt_handler(cancellation.clone());
    let control_steering =
        control_steering_source(control_channel, &cancellation, allow_plaintext_secrets);

    let mut message = TextMessage::default();
    let result = match instruction.filter(|text| !text.trim().is_empty()) {
        Some(text) => {
            // The same production continuation path the interactive client
            // uses: the text becomes this turn's user input and, for a running
            // goal, a durable amendment before the turn runs.
            app.resume_in_session_with_instruction(
                &session_id,
                leveler_model::Message::user_input(text),
                approver,
                std::sync::Arc::new(leveler_agent::AutoClarify),
                control_steering,
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                &mut |event| {
                    leveler_app::forward_engine_event(event, &mut |e| message.render(e, output))
                },
                cancellation,
                // Headless resume: no human surface for a mid-turn trust
                // decision, so the safe refusal is final.
                None,
                // Headless resume: no interactive host, so no live switch.
                None,
            )
            .await
        }
        None => {
            app.resume_session(
                &session_id,
                approver,
                &mut |e| message.render(e, output),
                cancellation,
            )
            .await
        }
    };

    message.finish();
    app.browser().shutdown().await;
    finish(result, &id, output, execution, DeliverySummary::default())
}

/// Localize a delivery failure for the terminal. JSONL keeps the stable
/// `code: detail` text. The match is on that code, never on Git's own prose.
fn human_delivery_message(message: &str) -> String {
    let zh = matches!(leveler_tui::Locale::resolve(None), leveler_tui::Locale::Zh);
    translate_delivery_message(message, zh)
}

fn translate_delivery_message(message: &str, zh: bool) -> String {
    if !zh {
        return message.to_string();
    }
    let Some(rest) = message.strip_prefix("automatic delivery stopped: ") else {
        return message.to_string();
    };
    let code = rest.split_once(':').map(|(code, _)| code).unwrap_or(rest);
    let translated = match code {
        "local_history_not_published" => {
            "当前分支包含尚未发布的本地提交。为避免将这些提交一起推送，本次自动推送已停止。你的本地修改已保留，请检查提交历史和目标分支后再决定如何发布。"
        }
        "remote_ahead" => {
            "远端分支比本次交付的父提交更新。为避免覆盖远端历史，本次自动推送已停止。你的本地修改已保留。"
        }
        "remote_diverged" => {
            "本地历史与远端历史已经分叉。本次自动推送已停止。你的本地修改已保留，请检查两边的提交后再决定如何发布。"
        }
        "delivery_base_mismatch" => {
            "自动发布只能从远端分支的当前尖端快进。当前父提交不是该尖端，本次自动推送已停止。你的本地修改已保留。"
        }
        "remote_destination_changed" => {
            "推送地址在交付基线之后发生了变化。本次自动推送已停止。你的本地修改已保留。"
        }
        "pre_push_hook" => {
            "仓库安装了 pre-push 钩子。为避免钩子改变发布结果，本次自动推送已停止。本地提交已保留。"
        }
        "push_unconfirmed" => {
            "推送结果未能与远端引用核对。请先检查远端分支，不要立刻再次推送。本地提交已保留。"
        }
        "gh_unavailable" => "没有找到 gh，拉取请求这一步已跳过。已经完成的本地提交和推送仍然保留。",
        _ => return message.to_string(),
    };
    format!("自动交付已停止：{translated}")
}

/// Run the git/GitHub workflow for the produced changes and print the result.
struct DeliverySummary {
    status: DeliveryEffect,
    facts: leveler_app::DeliveryFacts,
}
impl Default for DeliverySummary {
    fn default() -> Self {
        Self {
            status: DeliveryEffect::NotRequested,
            facts: Default::default(),
        }
    }
}

fn print_shipping(
    report: &leveler_app::ShipReport,
    facts: &leveler_app::DeliveryFacts,
    output: OutputFormat,
) {
    use leveler_app::DeliveryEffect as Effect;
    let out = &report.steps;
    if output == OutputFormat::Jsonl {
        let mut event = serde_json::json!({
          "type":if report.succeeded(){"shipping_completed"}else{"shipping_failed"},
          "branch":out.branch,"commit_sha":out.commit_sha,"pr_url":out.pr_url,"notes":out.notes,
          "commit_status":facts.commit.label(),"push_status":facts.push.label(),"pr_status":facts.pr.label(),
          "remote_verified":facts.remote_verified
        });
        if facts.commit != Effect::Unknown {
            event["committed"] = out.committed.into();
        }
        if facts.push != Effect::Unknown {
            event["pushed"] = out.pushed.into();
        }
        if let Some(error) = &report.failure {
            event["error"] = error.message.clone().into();
            if facts.pr != Effect::Unknown {
                event["missing_pull_request"] = error.missing_pull_request.into();
            }
        }
        emit_jsonl(event);
    } else {
        if out.committed {
            crate::output::outln!(
                "Committed to {} {}",
                out.branch,
                out.commit_sha.as_deref().unwrap_or("")
            );
        }
        if out.pushed {
            crate::output::outln!("Pushed {}", out.branch);
        }
        if let Some(url) = &out.pr_url {
            crate::output::outln!("Pull request: {url}");
        }
    }
    if let Some(error) = &report.failure {
        eprintln!(
            "Delivery failed: {}",
            human_delivery_message(&error.message)
        );
        if [facts.commit, facts.push, facts.pr].contains(&Effect::Unknown) {
            eprintln!(
                "Delivery receipt missing. Check the branch, remote ref and PR before retrying."
            );
        }
    }
}

/// The terminal line for a run that ended honestly without a verified
/// completion.
///
/// The runtime's `stop_detail` is the reason the Goal Gate, a recovery bound
/// or a budget stopped the turn. Reporting only "completeness could not be
/// established" hid that cause from the person reading the run while the TUI
/// and the durable record both carried it.
fn incomplete_line(model_steps: u32, stop_detail: Option<&str>) -> String {
    match stop_detail
        .map(str::trim)
        .filter(|detail| !detail.is_empty())
    {
        Some(detail) => format!("Stopped after {model_steps} model step(s): {detail}"),
        None => format!(
            "Stopped after {model_steps} model step(s): completeness could not be established."
        ),
    }
}

/// Exit code for a run that ended honestly without an independently verified
/// completion: `Blocked`, `Stalled`, `Incomplete`, `BudgetExhausted` or
/// `TurnLimitReached`. `Answered` joins them only for a Goal axis; for chat and
/// plan the answer IS the terminal the axis exists to reach.
///
/// It is deliberately distinct from [`std::process::ExitCode::FAILURE`] (1),
/// which is reserved for an execution/runtime/provider error. An honest
/// refusal must not look like a crash to a shell, CI job or evaluator. The
/// exact cause stays available machine-readably in the JSONL
/// `session_completed` event's `stop_reason`.
pub(crate) const NOT_COMPLETED_EXIT_CODE: u8 = 3;

/// The headless `leveler run` / `leveler run --resume` exit-code contract.
///
/// `StopReason` is the runtime's authoritative outcome fact and is also
/// emitted machine-readably. The process exit code is its coarse scriptable
/// projection, read through the collaboration dispatch so an axis's own
/// terminal counts as success:
///
/// ```text
/// 0    completed / answered   goal completion, or the answer a chat/plan run exists for
/// 1    failed                  execution / runtime / provider error (crash, transport)
/// 2    usage error             CLI argument error (clap)
/// 3    not completed           agent ended honestly without reaching the axis's terminal
/// 130  interrupted             cancelled; the session is resumable
/// ```
///
/// A run can therefore never report an honest non-completion with the same
/// code as a crash.
fn outcome_exit_code(
    stop_reason: StopReason,
    execution: CollaborationExecution,
) -> std::process::ExitCode {
    match stop_reason {
        StopReason::Completed => std::process::ExitCode::SUCCESS,
        // `Answered` is the Goal axis's unresolved state; Chat and Plan end on
        // it by design.
        StopReason::Answered if execution.answer_is_the_terminal() => {
            std::process::ExitCode::SUCCESS
        }
        StopReason::Answered
        | StopReason::Incomplete
        | StopReason::Yielded
        | StopReason::BudgetExhausted
        | StopReason::TurnLimitReached
        | StopReason::Blocked
        | StopReason::Stalled
        | StopReason::Cancelled => std::process::ExitCode::from(NOT_COMPLETED_EXIT_CODE),
    }
}

/// Render the final summary and pick an exit code, handling cancellation
/// gracefully (a cancelled run is resumable, not a hard error).
fn finish(
    result: Result<leveler_agent::AgentOutcome, leveler_app::AppError>,
    session_id: &str,
    output: OutputFormat,
    execution: CollaborationExecution,
    delivery: DeliverySummary,
) -> anyhow::Result<std::process::ExitCode> {
    match result {
        Ok(outcome) => {
            let code = match delivery.status {
                DeliveryEffect::Cancelled => 130,
                DeliveryEffect::Failed => 1,
                _ if outcome.stop_reason == StopReason::Cancelled => 130,
                _ if outcome_exit_code(outcome.stop_reason, execution)
                    == std::process::ExitCode::SUCCESS =>
                {
                    0
                }
                _ => NOT_COMPLETED_EXIT_CODE,
            };
            if output == OutputFormat::Text {
                crate::output::outln!();
                if !outcome.modified_files.is_empty() {
                    crate::output::outln!("{}", Line::heading("Modified files"));
                    for f in &outcome.modified_files {
                        crate::output::outln!("  {f}");
                    }
                    crate::output::outln!();
                }
                if matches!(
                    delivery.status,
                    DeliveryEffect::Failed | DeliveryEffect::Cancelled
                ) {
                    crate::output::outln!(
                        "Agent {:?}. Delivery {}.",
                        outcome.stop_reason,
                        delivery.status.label()
                    );
                    return Ok(std::process::ExitCode::from(code));
                }
                match outcome.stop_reason {
                    StopReason::Completed => crate::output::outln!(
                        "{}",
                        Line::ok(&format!(
                            "Completed in {} model step(s).",
                            outcome.model_steps
                        ))
                    ),
                    StopReason::Answered => {
                        if execution.answer_is_the_terminal() {
                            crate::output::outln!(
                                "{}",
                                Line::ok(&format!(
                                    "Answered in {} model step(s).",
                                    outcome.model_steps
                                ))
                            )
                        } else {
                            crate::output::outln!(
                                "{}",
                                Line::warn(&format!(
                                    "Answer ended after {} model step(s); task completion was not independently verified.",
                                    outcome.model_steps
                                ))
                            )
                        }
                    }
                    StopReason::Yielded => crate::output::outln!(
                        "{}",
                        Line::warn(&format!(
                            "The model yielded this work window after {} model step(s); \
                             the goal is still open. Resume with: leveler resume {session_id}",
                            outcome.model_steps
                        ))
                    ),
                    StopReason::Incomplete => crate::output::outln!(
                        "{}",
                        Line::warn(&incomplete_line(
                            outcome.model_steps,
                            outcome.stop_detail.as_deref()
                        ))
                    ),
                    StopReason::BudgetExhausted => crate::output::outln!(
                        "{}",
                        Line::warn(&format!(
                            "Stopped after {} model step(s): {} Resume with: leveler resume {session_id}",
                            outcome.model_steps, outcome.final_text
                        ))
                    ),
                    StopReason::TurnLimitReached => crate::output::outln!(
                        "{}",
                        Line::warn(&format!(
                            "Hit the model-step safety ceiling after {} model step(s). \
                             The turn was force-stopped to guarantee termination; \
                             check if the model was looping.",
                            outcome.model_steps
                        ))
                    ),
                    StopReason::Blocked => crate::output::outln!(
                        "{}",
                        Line::warn(&format!(
                            "Stopped: the model reported the goal blocked after {} model step(s).",
                            outcome.model_steps
                        ))
                    ),
                    StopReason::Stalled => crate::output::outln!(
                        "{}",
                        Line::warn(&format!(
                            "Stopped: the model went quiet without resolving the goal \
                             after {} model step(s) (not verified).",
                            outcome.model_steps
                        ))
                    ),
                    StopReason::Cancelled => crate::output::outln!(
                        "{}",
                        Line::warn(&format!(
                            "Cancelled after {} model step(s); the work is not finished.",
                            outcome.model_steps
                        ))
                    ),
                }
            } else {
                emit_jsonl(serde_json::json!({
                    "type": "session_completed",
                    "exit_code":code,
                    "shipping_status":delivery.status.label(),
                    "session_id": session_id,
                    "stop_reason": format!("{:?}", outcome.stop_reason),
                    // Wire/CLI key kept as `rounds` for existing consumers; the
                    // value is the model-step count (a mechanical iteration
                    // count, never a task-progress measure).
                    "rounds": outcome.model_steps,
                    "stop_detail": outcome.stop_detail,
                    "modified_files": outcome.modified_files,
                }));
            }
            Ok(std::process::ExitCode::from(code))
        }
        Err(leveler_app::AppError::Agent(leveler_agent::AgentError::Cancelled)) => {
            if output == OutputFormat::Text {
                crate::output::outln!(
                    "\n{}",
                    Line::warn(&format!(
                        "Interrupted. Resume with: leveler resume {session_id}"
                    ))
                );
            } else {
                emit_jsonl(serde_json::json!({
                    "type": "session_interrupted",
                    "exit_code": 130,
                    "shipping_status":delivery.status.label(),
                    "session_id": session_id,
                }));
            }
            Ok(std::process::ExitCode::from(130))
        }
        Err(e) => {
            let error: anyhow::Error = e.into();
            emit_cli_failure(output, Some(session_id), &error);
            Err(error)
        }
    }
}

#[cfg(test)]
mod tui_runtime_selection_tests {
    use super::*;
    use leveler_local_transport::LocalRuntimeService;

    #[test]
    fn daemon_token_is_256_bits_of_hex_and_not_constant() {
        let a = generate_daemon_token();
        let b = generate_daemon_token();
        assert_eq!(a.len(), 64, "256-bit token → 64 hex chars: {a}");
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()), "{a}");
        assert_ne!(a, b, "a CSPRNG token must not repeat");
    }

    #[test]
    fn default_launch_probes_an_existing_daemon_without_requiring_it() {
        assert_eq!(
            socket_intent(
                /*in_process*/ false, /*auto_approve*/ false,
                /*explicit_socket*/ false, /*config_overridden*/ false,
            ),
            SocketIntent::ProbeDefault,
        );
    }

    #[tokio::test]
    async fn missing_default_daemon_is_an_embedded_fallback_not_an_error() {
        let socket = std::env::temp_dir().join(format!(
            "leveler-missing-daemon-{}-{}.sock",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        assert!(connect_default_runtime(&socket).await.unwrap().is_none());
    }

    /// A runtime that is still finishing work is NOT a startup failure.
    ///
    /// The defect this pins: the handover used to bail after 10s with
    /// "did not finish its work", so a busy old generation dead-ended the new
    /// TUI. It must instead wait for the runtime's own drain — here a
    /// background task outlives several observation intervals — and return
    /// only once the socket is released.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_busy_retiring_runtime_is_waited_on_not_failed() {
        use leveler_app::{Application, InProcessRuntimeClient};
        use leveler_local_transport::{LocalSocketRuntimeClient, LocalSocketServer};
        use leveler_model::ModelRef;
        use leveler_project::Layout;
        use std::sync::Arc;
        use std::time::Duration;

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let repo = tmp.path().join("repo");
        let config = tmp.path().join("configs");
        std::fs::create_dir_all(home.join("state")).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(config.join("providers")).unwrap();
        std::fs::create_dir_all(config.join("models")).unwrap();
        std::fs::write(
            config.join("providers/mock.yaml"),
            "id: mock\nprotocol: openai_chat\nbase_url: http://127.0.0.1:9\n",
        )
        .unwrap();
        std::fs::write(
            config.join("models/m.yaml"),
            r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
capabilities:
  streaming: true
  tool_calling: true
  parallel_tool_calls: false
  structured_output: true
  reasoning: false
  vision: false
limits:
  context_window: 8192
  reliable_context: 4096
  max_output_tokens: 1024
  max_tool_schema_bytes: 8192
  max_parallel_tool_calls: 1
compatibility:
  synthesize_tool_call_ids: true
  drop_unsupported_fields: true
"#,
        )
        .unwrap();
        let layout = Layout::from_parts(repo.clone(), config, home.join("state"));
        let app = Arc::new(Application::assemble(layout).unwrap());
        let shutdown = tokio_util::sync::CancellationToken::new();
        let runtime: Arc<dyn leveler_local_transport::LocalRuntimeService> = Arc::new(
            InProcessRuntimeClient::new(
                app.clone(),
                ModelRef::new("mock", "m"),
                leveler_execution::PermissionProfile::Assisted,
                false,
            )
            .with_process_shutdown(shutdown.clone()),
        );
        let socket = tmp.path().join("handover.sock");
        let server = LocalSocketServer::bind(&socket, runtime).await.unwrap();
        let serve_shutdown = shutdown.clone();
        let serve = tokio::spawn(async move { server.serve(serve_shutdown).await });
        let client = LocalSocketRuntimeClient::connect(&socket).await.unwrap();

        // A background task that outlives several observation intervals, so the
        // wait genuinely sees a non-quiescent runtime before it drains.
        let task = app
            .background_tasks()
            .spawn(
                leveler_execution::ProcessRequest::new(
                    "sleep",
                    vec!["1".to_string()],
                    repo.clone(),
                ),
                None,
            )
            .await
            .expect("background task starts");

        client
            .send(leveler_client_protocol::ClientCommand::ShutdownWhenIdle {
                reason: leveler_client_protocol::RestartReason::BuildMismatch,
            })
            .await
            .unwrap();
        let health = leveler_local_transport::LocalRuntimeService::runtime_info(&client)
            .await
            .unwrap()
            .health;
        assert_eq!(health.active_turns, 0);
        assert_eq!(health.active_background_tasks, 1);
        assert!(!health.quiescent());
        assert!(health.shutting_down);
        let observed_pid = leveler_local_transport::LocalRuntimeService::runtime_info(&client)
            .await
            .unwrap()
            .pid;

        tokio::time::timeout(
            Duration::from_secs(15),
            observe_retiring_runtime(
                &client,
                &socket,
                leveler_client_protocol::RestartReason::BuildMismatch,
                Some(observed_pid),
                Duration::from_millis(25),
            ),
        )
        .await
        .expect("the handover completes once the work drains, without a startup failure");

        // The drain's own token fired, so the process would exit and the
        // socket is gone; the replacement could now bind.
        assert!(shutdown.is_cancelled());
        serve.await.unwrap().unwrap();
        drop(task);
    }

    #[test]
    fn explicit_socket_is_required_and_never_silently_downgraded() {
        assert_eq!(
            socket_intent(false, false, true, false),
            SocketIntent::RequireExplicit,
        );
    }

    #[test]
    fn non_replayable_launch_options_force_the_embedded_runtime() {
        // `config_overridden` still forces embedded this round (invocation-scoped
        // config a running daemon cannot inherit), as does `--in-process`.
        assert_eq!(
            socket_intent(false, false, false, true),
            SocketIntent::Embedded,
        );
        assert_eq!(
            socket_intent(true, false, false, false),
            SocketIntent::Embedded,
        );
    }

    // R1: `--auto-approve` is no longer an invocation-scoped reason to embed the
    // runtime in the TUI. It becomes a per-session approval policy carried on the
    // CreateSessionRequest, so an unattended goal runs in the daemon and survives
    // client disconnect. (§6.A)
    #[test]
    fn auto_approve_attaches_to_the_daemon_via_session_scoped_policy() {
        assert_eq!(
            socket_intent(
                /*in_process*/ false, /*auto_approve*/ true,
                /*explicit_socket*/ false, /*config_overridden*/ false,
            ),
            SocketIntent::ProbeDefault,
        );
    }

    // §6.C — an explicit `--in-process` must still win over `--auto-approve`.
    #[test]
    fn in_process_wins_over_auto_approve() {
        assert_eq!(
            socket_intent(true, true, false, false),
            SocketIntent::Embedded,
        );
    }

    #[test]
    fn explicit_socket_wins_over_implicit_reuse_restrictions() {
        assert_eq!(
            socket_intent(false, false, true, true),
            SocketIntent::RequireExplicit,
        );
    }

    #[test]
    fn in_process_and_socket_clients_share_the_same_capability() {
        fn check<T: LocalRuntimeService + InteractiveRuntimeClient + Send + Sync + 'static>() {}
        check::<InProcessRuntimeClient>();
        check::<LocalSocketRuntimeClient>();
    }
}

// Unix sockets + the loopback TCP daemon are unix-only; on Windows the
// transport returns Unavailable by design, so these binding tests are gated.
#[cfg(all(test, unix))]
mod daemon_bind_tests {
    use super::*;
    use leveler_client_protocol::{
        ClientCommand, ClientError, RuntimeEvent, SessionId, UiSessionSnapshot,
        mock::MockRuntimeClient,
    };
    use leveler_local_transport::{CreateSessionRequest, LocalRuntimeService, SessionBootstrap};
    use std::collections::HashMap;
    use std::sync::Mutex;
    use tokio::sync::broadcast;

    /// Minimal LocalRuntimeService for bind tests: command surface is never
    /// exercised, only the transports are bound.
    struct TestService {
        mock: MockRuntimeClient,
        session_events: Mutex<HashMap<SessionId, broadcast::Sender<RuntimeEvent>>>,
    }

    impl TestService {
        fn session_sender(&self, session_id: &SessionId) -> broadcast::Sender<RuntimeEvent> {
            self.session_events
                .lock()
                .unwrap()
                .entry(session_id.clone())
                .or_insert_with(|| broadcast::channel(64).0)
                .clone()
        }
    }

    #[async_trait::async_trait]
    impl InteractiveRuntimeClient for TestService {
        async fn send(&self, command: ClientCommand) -> Result<(), ClientError> {
            self.mock.send(command).await
        }
        async fn deliver(
            &self,
            envelope: leveler_client_protocol::CommandEnvelope,
        ) -> Result<(), ClientError> {
            self.mock.deliver(envelope).await
        }
        fn subscribe(&self) -> broadcast::Receiver<RuntimeEvent> {
            self.mock.subscribe()
        }
        fn subscribe_session(&self, session_id: &SessionId) -> broadcast::Receiver<RuntimeEvent> {
            self.session_sender(session_id).subscribe()
        }
        async fn snapshot(&self, session_id: &SessionId) -> Result<UiSessionSnapshot, ClientError> {
            self.mock.snapshot(session_id).await
        }
    }

    #[async_trait::async_trait]
    impl LocalRuntimeService for TestService {
        async fn create_session(
            &self,
            _request: CreateSessionRequest,
        ) -> Result<SessionBootstrap, ClientError> {
            Err(ClientError::Runtime("not exercised".to_string()))
        }
    }

    fn test_service() -> Arc<TestService> {
        Arc::new(TestService {
            mock: MockRuntimeClient::new(SessionId::new("s-test")),
            session_events: Mutex::new(HashMap::new()),
        })
    }

    #[tokio::test]
    async fn tcp_mode_binds_the_unix_ownership_socket_too() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("daemon.sock");
        let bound = bind_daemon_transports(
            &sock,
            Some("127.0.0.1:0".parse().unwrap()),
            Some("test-token".to_string()),
            test_service(),
            leveler_local_transport::LocalWaiters::new(),
        )
        .await
        .expect("binds");
        assert!(bound.unix.is_some(), "TCP 模式也必须占住 Unix 锁 socket");
        assert!(sock.exists(), "锁 socket 文件必须真的落盘");
        let (tcp_server, token) = bound.tcp.as_ref().expect("tcp bound");
        assert_eq!(
            token, "test-token",
            "env 提供的 token 必须被沿用而不是重新生成"
        );
        assert!(tcp_server.local_addr().unwrap().port() > 0);
    }

    /// Healthy attach must be a local operation with no noticeable latency:
    /// probe the socket, connect, and read one `RuntimeInfo`. No scan, no GC,
    /// no network. Twenty warm samples so the numbers mean something.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn healthy_attach_probe_is_local_and_fast() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("daemon.sock");
        let mut bound = bind_daemon_transports(
            &sock,
            None,
            None,
            test_service(),
            leveler_local_transport::LocalWaiters::new(),
        )
        .await
        .expect("server binds");
        let unix = bound.unix.take().expect("unix listener");
        let server_shutdown = tokio_util::sync::CancellationToken::new();
        let server_task = tokio::spawn(unix.serve(server_shutdown.clone()));

        // Warm up: the first connect creates the transport.
        let warm = connect_default_runtime(&sock).await.unwrap();
        assert!(warm.is_some(), "the bound socket must answer");
        drop(warm);

        let mut samples = Vec::new();
        for _ in 0..20 {
            let start = std::time::Instant::now();
            let client = connect_default_runtime(&sock)
                .await
                .expect("probe")
                .expect("connected");
            // The real healthy path then reads one RuntimeInfo. Bounded so a
            // non-answering test service can never hang this measurement.
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                leveler_local_transport::LocalRuntimeService::runtime_info(&client),
            )
            .await;
            samples.push(start.elapsed());
            drop(client);
        }
        samples.sort();
        let median = samples[samples.len() / 2];
        let p95 = samples[(samples.len() * 95 / 100).min(samples.len() - 1)];
        let max = *samples.last().unwrap();
        eprintln!(
            "healthy attach probe: median={median:?} p95={p95:?} max={max:?} (20 warm samples, local socket only)"
        );
        assert!(
            median < Duration::from_millis(100),
            "healthy attach median {median:?} exceeds 100ms"
        );
        assert!(
            p95 < Duration::from_millis(200),
            "healthy attach p95 {p95:?} exceeds 200ms"
        );

        server_shutdown.cancel();
        let _ = server_task.await;
    }

    #[tokio::test]
    async fn second_daemon_on_the_same_socket_fails_fast() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("daemon.sock");
        let _first = bind_daemon_transports(
            &sock,
            None,
            None,
            test_service(),
            leveler_local_transport::LocalWaiters::new(),
        )
        .await
        .expect("first daemon binds");
        let second = bind_daemon_transports(
            &sock,
            Some("127.0.0.1:0".parse().unwrap()),
            None,
            test_service(),
            leveler_local_transport::LocalWaiters::new(),
        )
        .await;
        assert!(
            second.is_err(),
            "同一仓库上的第二个 daemon 必须 bind 失败（否则会把第一个的活跃 turn 当僵尸 reap）"
        );
    }
}

#[cfg(test)]
mod resume_hint_tests {
    use super::format_resumable_hint;

    fn row(id: &str, status: &str, goal: &str) -> (String, String, String) {
        (id.to_string(), status.to_string(), goal.to_string())
    }

    /// R6-P5: an interrupted goal must be visible BEFORE another session is
    /// silently created, and the notice must carry the id the user needs.
    ///
    /// The notice names a command the user is expected to type, so it must be a
    /// command this binary actually accepts. `--session` is a `tui` flag, not a
    /// root one, so the earlier `leveler --session <id>` guidance exited with
    /// "unexpected argument". The shape is asserted here, and a test in
    /// `cli_surface_contract.rs` runs the named command to prove it parses.
    #[test]
    fn unfinished_work_is_announced_with_the_command_to_resume() {
        let hint = format_resumable_hint(&[row("sess-1", "incomplete", "fix inherited auth")])
            .expect("an incomplete session must produce a hint");
        assert!(hint.contains("sess-1"), "{hint}");
        assert!(hint.contains("leveler resume sess-1"), "{hint}");
        assert!(
            !hint.contains("leveler --session"),
            "the notice must not name a flag the root command rejects: {hint}"
        );
        assert!(hint.contains("fix inherited auth"), "{hint}");
    }

    /// Finished work is not unfinished work — no nagging.
    #[test]
    fn completed_sessions_produce_no_hint() {
        assert!(format_resumable_hint(&[row("s", "completed", "done")]).is_none());
        assert!(format_resumable_hint(&[]).is_none());
    }

    /// A blocked session needs attention and is resumable, so it counts.
    #[test]
    fn blocked_sessions_count_as_resumable() {
        assert!(format_resumable_hint(&[row("s", "blocked", "needs input")]).is_some());
    }

    /// Several resumable sessions: name the newest, point at the list for the
    /// rest rather than printing a wall of ids at launch.
    #[test]
    fn extra_sessions_are_summarised_not_listed() {
        let hint = format_resumable_hint(&[
            row("newest", "incomplete", "goal a"),
            row("older", "incomplete", "goal b"),
            row("oldest", "blocked", "goal c"),
        ])
        .unwrap();
        assert!(hint.contains("newest"), "{hint}");
        assert!(hint.contains("+2 more"), "{hint}");
        assert!(!hint.contains("oldest"), "must not list every id: {hint}");
    }

    /// A long multi-line goal must not flood the launch line.
    #[test]
    fn long_goals_are_truncated_to_one_line() {
        let goal = "x".repeat(200) + "\nsecond line";
        let hint = format_resumable_hint(&[row("s", "incomplete", &goal)]).unwrap();
        assert!(hint.contains('…'), "{hint}");
        assert!(!hint.contains("second line"), "{hint}");
        assert!(hint.lines().count() <= 2, "{hint}");
    }
}

#[cfg(all(test, unix))]
mod runtime_consistency_tests {
    use super::{RuntimeConsistency, classify_runtime, classify_runtime_generation};
    use leveler_client_protocol::{RuntimeHealth, RuntimeInfo};
    use leveler_core::{BuildIdentity, RuntimeId};

    fn build(version: &str, revision: &str, dirty: bool) -> BuildIdentity {
        BuildIdentity {
            version: version.into(),
            revision: revision.into(),
            dirty,
            fingerprint: String::new(),
        }
    }

    fn with_fingerprint(revision: &str, dirty: bool, fingerprint: &str) -> BuildIdentity {
        BuildIdentity {
            version: "0.2.0-beta.1".into(),
            revision: revision.into(),
            dirty,
            fingerprint: fingerprint.into(),
        }
    }

    fn clean(revision: &str) -> BuildIdentity {
        build("0.2.0-beta.1", revision, false)
    }

    fn runtime(build: BuildIdentity, fingerprint: Option<&str>) -> RuntimeInfo {
        RuntimeInfo {
            runtime_id: RuntimeId::new("runtime"),
            version: build.version.clone(),
            build,
            protocol: Some(leveler_client_protocol::PROTOCOL_VERSION),
            capabilities: leveler_client_protocol::current_capabilities(),
            config_fingerprint: fingerprint.map(str::to_string),
            pid: 1,
            idle_eviction: None,
            health: RuntimeHealth::default(),
        }
    }

    #[test]
    fn the_same_build_is_reused() {
        let me = clean("abc123");
        assert!(matches!(
            classify_runtime(Some(&me.clone()), &me),
            RuntimeConsistency::Current
        ));
    }

    #[test]
    fn the_same_build_with_a_different_config_is_replaced() {
        let me = clean("abc123");
        let reported = runtime(me.clone(), Some("sha256:old"));
        assert!(matches!(
            classify_runtime_generation(Some(&reported), &me, "sha256:new"),
            RuntimeConsistency::ConfigChanged
        ));
    }

    #[test]
    fn a_runtime_without_a_config_generation_is_unknown() {
        let me = clean("abc123");
        let reported = runtime(me.clone(), None);
        assert!(matches!(
            classify_runtime_generation(Some(&reported), &me, "sha256:new"),
            RuntimeConsistency::Unknown
        ));
    }

    /// THE incident, as a decision: two builds calling themselves
    /// `0.2.0-beta.1` are not thereby the same build, and the one that has
    /// been running since yesterday is the one that must go.
    #[test]
    fn same_version_different_revision_is_outdated() {
        let expected = clean("new111");
        match classify_runtime(Some(&clean("old999")), &expected) {
            RuntimeConsistency::Outdated { runtime, .. } => {
                assert_eq!(runtime.revision, "old999");
            }
            other => panic!("a different build must be Outdated, got {other:?}"),
        }
    }

    /// A daemon old enough to predate the handshake reports nothing. Nothing
    /// is Unknown — and Unknown is never replaced on a guess, because a
    /// runtime we cannot reason about may be holding live work.
    #[test]
    fn a_runtime_that_reports_nothing_is_unknown() {
        assert!(matches!(
            classify_runtime(None, &clean("abc123")),
            RuntimeConsistency::Unknown
        ));
        assert!(matches!(
            classify_runtime(Some(&BuildIdentity::default()), &clean("abc123")),
            RuntimeConsistency::Unknown
        ));
        assert!(matches!(
            classify_runtime(
                Some(&build("0.2.0-beta.1", "unknown", false)),
                &clean("abc")
            ),
            RuntimeConsistency::Unknown
        ));
    }

    /// The dirty matrix for a LEGACY runtime with no fingerprint: a modified
    /// tree is not identified by the commit it was modified from, so it
    /// matches nothing.
    #[test]
    fn dirty_builds_are_outdated_in_every_direction() {
        let dirty = build("0.2.0-beta.1", "abc123", true);
        let clean_same = clean("abc123");
        for (reported, expected) in [
            (&dirty, &clean_same),
            (&clean_same, &dirty),
            (&dirty, &dirty),
        ] {
            assert!(
                matches!(
                    classify_runtime(Some(reported), expected),
                    RuntimeConsistency::Outdated { .. }
                ),
                "a fingerprint-less dirty build must never be reused: {reported:?} vs {expected:?}"
            );
        }
    }

    /// A dirty development build recognizes its OWN artifact: the same
    /// executable launched twice is one generation, whatever uncommitted work
    /// it was built from.
    #[test]
    fn a_dirty_build_with_its_own_fingerprint_is_current() {
        let me = with_fingerprint("abc123", true, "abc123-deadbeef");
        let same_artifact = with_fingerprint("abc123", true, "abc123-deadbeef");
        assert!(matches!(
            classify_runtime(Some(&same_artifact), &me),
            RuntimeConsistency::Current
        ));
    }

    /// A rebuild from different source is a new generation and still triggers
    /// the handover.
    #[test]
    fn a_rebuilt_dirty_build_is_outdated() {
        let me = with_fingerprint("abc123", true, "abc123-deadbeef");
        let rebuilt = with_fingerprint("abc123", true, "abc123-0badcafe");
        assert!(matches!(
            classify_runtime(Some(&rebuilt), &me),
            RuntimeConsistency::Outdated { .. }
        ));
    }
}

/// MA4-C ablation seam, EVAL ONLY: `LEVELER_EVAL_PARENT_REASONING_EFFORT`
/// lowers the reasoning effort of the top-level `leveler run` seat while
/// delegated children keep the model default. Unset leaves the run untouched;
/// an unknown level is refused rather than silently ignored.
const PARENT_REASONING_ENV: &str = "LEVELER_EVAL_PARENT_REASONING_EFFORT";

fn parent_reasoning_override(
    raw: Option<String>,
) -> anyhow::Result<Option<leveler_agent::coding::ExecutionOverrides>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let effort = leveler_model::ReasoningEffort::parse(&raw).ok_or_else(|| {
        anyhow::anyhow!("{PARENT_REASONING_ENV}: unknown reasoning effort {raw:?}")
    })?;
    Ok(Some(leveler_agent::coding::ExecutionOverrides {
        main_reasoning_effort: Some(effort),
        ..Default::default()
    }))
}

/// MA-PE ablation seam, EVAL ONLY: `LEVELER_EVAL_POST_EDIT_ACTION_THROUGHPUT`
/// adds the generic independent-action guidance to the top-level run. Its value
/// selects WHEN the guidance becomes visible: `1`/`true`/`on`/`post_edit`
/// activates it only after the run's first effective mutation (the experiment
/// arm); `always` keeps it in the system prompt from round 1 (debug only).
/// Unset leaves the run untouched; a value other than the accepted switches is
/// refused rather than silently ignored.
const POST_EDIT_THROUGHPUT_ENV: &str = "LEVELER_EVAL_POST_EDIT_ACTION_THROUGHPUT";

fn post_edit_action_throughput_override(
    raw: Option<String>,
) -> anyhow::Result<Option<leveler_agent::coding::ExecutionOverrides>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let mode = match raw.as_str() {
        "1" | "true" | "on" | "post_edit" => {
            leveler_agent::coding::PostEditThroughputMode::PostEdit
        }
        "always" => leveler_agent::coding::PostEditThroughputMode::Always,
        other => anyhow::bail!(
            "{POST_EDIT_THROUGHPUT_ENV}: expected 1/true/on/post_edit/always, got {other:?}"
        ),
    };
    Ok(Some(leveler_agent::coding::ExecutionOverrides {
        post_edit_action_throughput: Some(mode),
        ..Default::default()
    }))
}

/// Reasoning-retention ablation seam, EVAL ONLY:
/// `LEVELER_EVAL_REASONING_RETENTION` projects historical assistant
/// `Reasoning` parts out of the provider request without touching the durable
/// transcript. Accepted values: `all` (explicit baseline), `none`, and
/// `last_<N>` (keep the N most recent reasoning-bearing assistant turns).
/// Unset leaves production behaviour (`All`) untouched; an unknown value is
/// refused rather than silently ignored.
const REASONING_RETENTION_ENV: &str = "LEVELER_EVAL_REASONING_RETENTION";

fn reasoning_retention_override(
    raw: Option<String>,
) -> anyhow::Result<Option<leveler_agent::coding::ExecutionOverrides>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let policy = match raw.as_str() {
        "all" => leveler_agent::coding::ReasoningRetention::All,
        "none" => leveler_agent::coding::ReasoningRetention::None,
        other => match other.strip_prefix("last_") {
            Some(n) => {
                let keep: usize = n.parse().map_err(|_| {
                    anyhow::anyhow!(
                        "{REASONING_RETENTION_ENV}: expected all/none/last_<N>, got {other:?}"
                    )
                })?;
                leveler_agent::coding::ReasoningRetention::LastTurns(keep)
            }
            None => anyhow::bail!(
                "{REASONING_RETENTION_ENV}: expected all/none/last_<N>, got {other:?}"
            ),
        },
    };
    Ok(Some(leveler_agent::coding::ExecutionOverrides {
        reasoning_retention: Some(policy),
        ..Default::default()
    }))
}

/// EVAL ONLY: `LEVELER_EVAL_CONTEXT_SOFT_PERCENT` lowers the soft compaction
/// threshold for an isolated dogfood session. Unset leaves production at the
/// model's declared default; a value outside 1..=99 is refused.
const CONTEXT_SOFT_PERCENT_ENV: &str = "LEVELER_EVAL_CONTEXT_SOFT_PERCENT";

fn context_soft_percent_override(
    raw: Option<String>,
) -> anyhow::Result<Option<leveler_agent::coding::ExecutionOverrides>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let percent: u8 = raw
        .parse()
        .map_err(|_| anyhow::anyhow!("{CONTEXT_SOFT_PERCENT_ENV}: expected 1..=99, got {raw:?}"))?;
    if !(1..=99).contains(&percent) {
        anyhow::bail!("{CONTEXT_SOFT_PERCENT_ENV}: expected 1..=99, got {percent}");
    }
    Ok(Some(leveler_agent::coding::ExecutionOverrides {
        context_soft_percent: Some(percent),
        ..Default::default()
    }))
}

/// EVAL ONLY: `LEVELER_EVAL_CONTEXT_TRACE=1` persists the model context after
/// every round using the existing measurement seam. Unset leaves production
/// byte-identical; it only makes the request context auditable for dogfood.
const CONTEXT_TRACE_ENV: &str = "LEVELER_EVAL_CONTEXT_TRACE";

fn context_trace_override(
    raw: Option<String>,
) -> anyhow::Result<Option<leveler_agent::coding::ExecutionOverrides>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let enabled = match raw.as_str() {
        "1" | "true" | "on" => true,
        "0" | "false" | "off" => false,
        other => {
            anyhow::bail!("{CONTEXT_TRACE_ENV}: expected 1/true/on/0/false/off, got {other:?}")
        }
    };
    Ok(Some(leveler_agent::coding::ExecutionOverrides {
        context_trace: Some(enabled),
        ..Default::default()
    }))
}

/// EVAL ONLY: `LEVELER_EVAL_MAX_PARALLEL_TOOLS` sets the executor's resolved
/// batch width so one binary can measure the serial control (1) against
/// bounded arms (2, 3) on identical source and fixtures. This is the runtime
/// execution width, NOT the model's declared `max_parallel_tool_calls`: it
/// bounds calls the model has already emitted. Unset leaves production at the
/// role-resolved default.
const MAX_PARALLEL_TOOLS_ENV: &str = "LEVELER_EVAL_MAX_PARALLEL_TOOLS";

fn max_parallel_tools_override(
    raw: Option<String>,
) -> anyhow::Result<Option<leveler_agent::coding::ExecutionOverrides>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let width: usize = raw.parse().map_err(|_| {
        anyhow::anyhow!("{MAX_PARALLEL_TOOLS_ENV}: expected a positive integer, got {raw:?}")
    })?;
    if width == 0 {
        anyhow::bail!("{MAX_PARALLEL_TOOLS_ENV}: 0 would mean unbounded; use 1 or more");
    }
    Ok(Some(leveler_agent::coding::ExecutionOverrides {
        max_parallel_tools: Some(width),
        ..Default::default()
    }))
}

#[cfg(test)]
mod max_parallel_tools_override_tests {
    use super::*;

    #[test]
    fn unset_is_none_and_only_positive_widths_are_accepted() {
        assert!(max_parallel_tools_override(None).unwrap().is_none());
        let overrides = max_parallel_tools_override(Some("2".into()))
            .unwrap()
            .expect("a width produces an override");
        assert_eq!(overrides.max_parallel_tools, Some(2));
        assert!(
            max_parallel_tools_override(Some("0".into())).is_err(),
            "0 would mean unbounded; the measurement arm must name a bound"
        );
        assert!(max_parallel_tools_override(Some("nope".into())).is_err());
    }
}

/// Read every eval-only override seam and fold them into ONE override set for
/// `with_execution_overrides` (which replaces, so the seams must be merged
/// here rather than applied one after another). `None` when no seam is set.
fn eval_env_overrides() -> anyhow::Result<Option<leveler_agent::coding::ExecutionOverrides>> {
    let mut merged = leveler_agent::coding::ExecutionOverrides::default();
    let mut any = false;
    if let Some(o) = parent_reasoning_override(std::env::var(PARENT_REASONING_ENV).ok())? {
        merged.main_reasoning_effort = o.main_reasoning_effort;
        any = true;
    }
    if let Some(o) =
        post_edit_action_throughput_override(std::env::var(POST_EDIT_THROUGHPUT_ENV).ok())?
    {
        merged.post_edit_action_throughput = o.post_edit_action_throughput;
        any = true;
    }
    if let Some(o) = reasoning_retention_override(std::env::var(REASONING_RETENTION_ENV).ok())? {
        merged.reasoning_retention = o.reasoning_retention;
        any = true;
    }
    if let Some(o) = context_soft_percent_override(std::env::var(CONTEXT_SOFT_PERCENT_ENV).ok())? {
        merged.context_soft_percent = o.context_soft_percent;
        any = true;
    }
    if let Some(o) = context_trace_override(std::env::var(CONTEXT_TRACE_ENV).ok())? {
        merged.context_trace = o.context_trace;
        any = true;
    }
    if let Some(o) = max_parallel_tools_override(std::env::var(MAX_PARALLEL_TOOLS_ENV).ok())? {
        merged.max_parallel_tools = o.max_parallel_tools;
        any = true;
    }
    Ok(any.then_some(merged))
}

#[cfg(test)]
mod parent_reasoning_tests {
    use super::{
        parent_reasoning_override, post_edit_action_throughput_override,
        reasoning_retention_override,
    };
    use leveler_model::ReasoningEffort;

    #[test]
    fn unset_leaves_the_run_without_overrides() {
        assert!(parent_reasoning_override(None).unwrap().is_none());
    }

    #[test]
    fn a_level_sets_only_the_top_level_seat() {
        let o = parent_reasoning_override(Some("high".into()))
            .unwrap()
            .expect("override");
        assert_eq!(o.main_reasoning_effort, Some(ReasoningEffort::High));
        assert_eq!(
            o,
            leveler_agent::coding::ExecutionOverrides {
                main_reasoning_effort: Some(ReasoningEffort::High),
                ..Default::default()
            }
        );
    }

    #[test]
    fn an_unknown_level_is_refused() {
        assert!(parent_reasoning_override(Some("hihg".into())).is_err());
    }

    #[test]
    fn the_post_edit_knob_is_unset_unless_the_eval_seam_asks_for_it() {
        assert!(
            post_edit_action_throughput_override(None)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn the_post_edit_knob_flips_only_that_input() {
        for raw in ["1", "true", "on", "post_edit"] {
            let o = post_edit_action_throughput_override(Some(raw.into()))
                .unwrap()
                .expect("override");
            assert_eq!(
                o.post_edit_action_throughput,
                Some(leveler_agent::coding::PostEditThroughputMode::PostEdit)
            );
            assert_eq!(
                o,
                leveler_agent::coding::ExecutionOverrides {
                    post_edit_action_throughput: Some(
                        leveler_agent::coding::PostEditThroughputMode::PostEdit
                    ),
                    ..Default::default()
                },
                "only the post-edit knob may change"
            );
        }
        let always = post_edit_action_throughput_override(Some("always".into()))
            .unwrap()
            .expect("override");
        assert_eq!(
            always.post_edit_action_throughput,
            Some(leveler_agent::coding::PostEditThroughputMode::Always)
        );
    }

    #[test]
    fn an_unknown_post_edit_value_is_refused() {
        let err = post_edit_action_throughput_override(Some("maybe".into())).unwrap_err();
        assert!(
            err.to_string()
                .contains("expected 1/true/on/post_edit/always"),
            "{err}"
        );
    }

    #[test]
    fn the_reasoning_retention_seam_is_unset_unless_asked_for() {
        assert!(reasoning_retention_override(None).unwrap().is_none());
    }

    #[test]
    fn each_reasoning_retention_arm_flips_only_that_input() {
        use leveler_agent::coding::{ExecutionOverrides, ReasoningRetention};
        for (raw, expected) in [
            ("all", ReasoningRetention::All),
            ("none", ReasoningRetention::None),
            ("last_3", ReasoningRetention::LastTurns(3)),
            ("last_0", ReasoningRetention::LastTurns(0)),
        ] {
            let o = reasoning_retention_override(Some(raw.into()))
                .unwrap()
                .expect("override");
            assert_eq!(o.reasoning_retention, Some(expected), "{raw}");
            assert_eq!(
                o,
                ExecutionOverrides {
                    reasoning_retention: Some(expected),
                    ..Default::default()
                },
                "only the retention knob may change ({raw})"
            );
        }
    }

    #[test]
    fn an_unknown_reasoning_retention_value_is_refused() {
        for raw in ["last_three", "last_", "keep3", ""] {
            assert!(
                reasoning_retention_override(Some(raw.into())).is_err(),
                "{raw:?} must be refused"
            );
        }
    }
}

#[cfg(all(test, unix))]
mod handoff_status_tests {
    use super::*;
    use leveler_client_protocol::{RuntimeHealth, UiBackgroundTaskBlocker};

    fn blocker(
        task_id: &str,
        program: &str,
        args: &[&str],
        elapsed_ms: u64,
    ) -> UiBackgroundTaskBlocker {
        UiBackgroundTaskBlocker {
            task_id: task_id.to_string(),
            program: program.to_string(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
            elapsed_ms,
            session_id: None,
            log_tail: String::new(),
        }
    }

    #[test]
    fn legacy_wait_copy_only_shows_available_identity_fields() {
        use leveler_runtime_host::LegacyHandoffBlock;

        let zh = legacy_exit_message(
            HandoffLang::Zh,
            LegacyHandoffBlock::AccessTokenUnavailable,
            Some("AgentGate"),
            Some("\x1b[31m1.0.27\x1b[0m"),
            Some(42),
            Some(0),
            Some(0),
            Some(0),
        );
        assert!(zh.contains("AgentGate") && zh.contains("1.0.27") && zh.contains("42"));
        assert!(zh.contains("身份验证") && zh.contains("自动继续启动"));
        assert!(zh.contains("实例空闲"), "{zh}");
        assert!(!zh.contains('\x1b'));

        let attached = legacy_exit_message(
            HandoffLang::Zh,
            LegacyHandoffBlock::AccessTokenUnavailable,
            Some("AgentGate"),
            Some("1.0.27"),
            Some(42),
            Some(0),
            Some(0),
            Some(1),
        );
        assert!(attached.contains("1 个本地界面"), "{attached}");
        assert!(!attached.contains("实例空闲"), "{attached}");

        let busy = legacy_exit_message(
            HandoffLang::Zh,
            LegacyHandoffBlock::AccessTokenUnavailable,
            Some("AgentGate"),
            Some("1.0.27"),
            Some(42),
            Some(1),
            Some(2),
            Some(0),
        );
        assert!(
            busy.contains("1 个轮次") && busy.contains("2 个后台任务"),
            "{busy}"
        );

        let unobserved = legacy_exit_message(
            HandoffLang::Zh,
            LegacyHandoffBlock::AccessTokenUnavailable,
            None,
            Some("1.0.27"),
            Some(42),
            None,
            None,
            None,
        );
        assert!(
            unobserved.contains("无法读取旧实例的任务状态"),
            "{unobserved}"
        );

        let en = legacy_exit_message(
            HandoffLang::En,
            LegacyHandoffBlock::AtomicRetirementUnavailable,
            None,
            None,
            None,
            None,
            None,
            None,
        );
        assert!(en.contains("could not confirm a safe handover"));
        assert!(en.contains("resumes automatically"));
        assert!(!en.contains("Previous version:") && !en.contains("PID:"));
    }

    #[test]
    fn legacy_retirement_copy_reports_the_request_that_was_sent() {
        let zh =
            legacy_retirement_message(HandoffLang::Zh, Some("AgentGate"), Some("1.0.27"), Some(42));
        assert!(zh.contains("已请求旧实例安全退出"), "{zh}");
        assert!(zh.contains("自动继续启动"), "{zh}");
        assert!(zh.contains("Ctrl+C"), "{zh}");

        let en =
            legacy_retirement_message(HandoffLang::En, Some("AgentGate"), Some("1.0.27"), Some(42));
        assert!(en.contains("asked to retire safely"), "{en}");
        assert!(en.contains("resumes automatically"), "{en}");
    }

    /// PV1/PV2 — the version-handover copy is bilingual product text, and the
    /// user never sees the internal word "runtime".
    #[test]
    fn the_handover_copy_is_bilingual_and_never_says_runtime() {
        let health = RuntimeHealth {
            background_tasks_unknown: false,
            active_background_tasks: 1,
            blockers: vec![blocker("bg-1", "make", &["up"], 1_080_000)],
            ..Default::default()
        };
        let zh = retiring_status_lang(&health, HandoffLang::Zh);
        assert!(zh.contains("旧版本 CodeLeveler"), "{zh}");
        assert!(zh.contains("后台任务"), "{zh}");
        assert!(!zh.contains("旧运行时"), "{zh}");

        let en = retiring_status_lang(&health, HandoffLang::En);
        assert!(en.contains("previous CodeLeveler version"), "{en}");
        assert!(!en.contains("previous runtime"), "{en}");
        assert!(!en.contains("quiescent"), "{en}");
    }

    /// PV3/PV4 — a known handover reason must not leak a raw build hash, and an
    /// unknown version must not invent one. The status line carries counts and
    /// user wording only.
    #[test]
    fn the_handover_status_has_no_raw_build_hash() {
        let health = RuntimeHealth {
            background_tasks_unknown: false,
            quiescent: true,
            ..Default::default()
        };
        let en = retiring_status_lang(&health, HandoffLang::En);
        assert!(!en.contains("fingerprint"), "{en}");
        assert!(!en.contains("pgid"), "{en}");
    }

    #[test]
    fn an_idle_runtime_shows_no_blocker_list() {
        let health = RuntimeHealth {
            background_tasks_unknown: false,
            quiescent: true,
            ..Default::default()
        };
        let text = retiring_status_lang(&health, HandoffLang::En);
        assert!(text.contains("exiting"), "{text}");
        assert!(!text.contains("running tasks"), "{text}");
    }

    #[test]
    fn a_blocked_handover_names_the_command_age_and_stop_path() {
        let health = RuntimeHealth {
            background_tasks_unknown: false,
            active_background_tasks: 1,
            blockers: vec![blocker("bg-1", "make", &["up"], 90_061_000)],
            ..Default::default()
        };
        let text = retiring_status_lang(&health, HandoffLang::En);
        assert!(text.contains("finishing existing work"), "{text}");
        assert!(
            text.contains("previous CodeLeveler version still has background tasks"),
            "{text}"
        );
        assert!(text.contains("bg-1"), "{text}");
        assert!(text.contains("make up"), "{text}");
        assert!(text.contains("1d 01h"), "{text}");
        assert!(text.contains("leveler background stop"), "{text}");
    }

    #[test]
    fn every_live_blocker_is_listed_oldest_first() {
        let health = RuntimeHealth {
            background_tasks_unknown: false,
            active_background_tasks: 3,
            blockers: vec![
                blocker("bg-1", "make", &["up"], 90_061_000),
                blocker("bg-4", "pnpm", &["dev"], 1_080_000),
                blocker("bg-7", "cargo", &["watch"], 4_000),
            ],
            ..Default::default()
        };
        let text = retiring_status_lang(&health, HandoffLang::En);
        let first = text.find("bg-1").expect("bg-1 named");
        let second = text.find("bg-4").expect("bg-4 named");
        let third = text.find("bg-7").expect("bg-7 named");
        assert!(first < second && second < third, "{text}");
    }

    #[test]
    fn task_ages_render_compactly() {
        assert_eq!(format_task_age(90_061_000), "1d 01h");
        assert_eq!(format_task_age(1_080_000), "18m 00s");
        assert_eq!(format_task_age(4_000), "4s");
    }
}

#[cfg(all(test, unix))]
mod handoff_key_tests {
    use super::*;
    use leveler_client_protocol::{RuntimeHealth, UiBackgroundTaskBlocker};

    fn blocker(task_id: &str, elapsed_ms: u64) -> UiBackgroundTaskBlocker {
        UiBackgroundTaskBlocker {
            task_id: task_id.to_string(),
            program: "make".to_string(),
            args: vec!["up".to_string()],
            elapsed_ms,
            session_id: None,
            log_tail: String::new(),
        }
    }

    /// A stable blocker's growing age must not restate the handoff block.
    #[test]
    fn a_growing_age_does_not_change_the_key() {
        let a = RuntimeHealth {
            background_tasks_unknown: false,
            active_background_tasks: 1,
            blockers: vec![blocker("bg-1", 1_000)],
            ..Default::default()
        };
        let b = RuntimeHealth {
            background_tasks_unknown: false,
            active_background_tasks: 1,
            blockers: vec![blocker("bg-1", 90_000)],
            ..Default::default()
        };
        assert_eq!(handoff_key(&a), handoff_key(&b));
    }

    #[test]
    fn a_changed_blocker_set_changes_the_key() {
        let a = RuntimeHealth {
            background_tasks_unknown: false,
            active_background_tasks: 1,
            blockers: vec![blocker("bg-1", 1_000)],
            ..Default::default()
        };
        let none = RuntimeHealth::default();
        assert_ne!(handoff_key(&a), handoff_key(&none));
    }
}

#[cfg(all(test, unix))]
mod handover_recovery_tests {
    use super::*;
    use leveler_client_protocol::{RuntimeHealth, UiTurnBlocker};

    fn turn(session: &str, elapsed_ms: u64, idle_ms: u64) -> UiTurnBlocker {
        UiTurnBlocker {
            session_id: leveler_core::SessionId::new(session),
            elapsed_ms,
            idle_ms,
        }
    }

    fn stale_ms() -> u64 {
        leveler_client_protocol::STALE_TURN_WARN_AFTER.as_millis() as u64
    }

    /// A) A turn that keeps making observable progress is never labelled
    /// stalled, however long it has run: only idle time counts.
    #[test]
    fn a_long_but_active_turn_is_not_stalled() {
        let health = RuntimeHealth {
            background_tasks_unknown: false,
            active_turns: 1,
            turn_blockers: vec![turn("s1", 4 * 60 * 60 * 1_000, 1_000)],
            ..Default::default()
        };
        assert!(stalled_turn_sessions(&health).is_empty());
        assert_eq!(
            turn_status_label(&health.turn_blockers[0], HandoffLang::En),
            "running"
        );
    }

    /// B) Crossing the no-progress threshold changes the description only —
    /// and nothing acts on its own. Silence is not an interrupt request.
    #[test]
    fn a_quiet_turn_is_described_but_not_acted_on() {
        let health = RuntimeHealth {
            background_tasks_unknown: false,
            active_turns: 1,
            turn_blockers: vec![turn("s1", 6 * 24 * 3_600_000, stale_ms() + 1)],
            ..Default::default()
        };
        assert_eq!(stalled_turn_sessions(&health).len(), 1);
        assert_eq!(
            turn_status_label(&health.turn_blockers[0], HandoffLang::En),
            "no observable progress"
        );
        // No implicit action: only an explicit key ever interrupts or forces.
        for line in ["", " ", "\n", "y", "yes", "kill", "stop"] {
            assert_eq!(parse_handover_input(line), None, "{line:?}");
        }
    }

    /// The recovery keys are explicit and case-insensitive; nothing else is
    /// accepted, so a stray keystroke cannot discard work.
    #[test]
    fn only_explicit_keys_interrupt_or_force() {
        for line in ["i", "I", "interrupt", " Interrupt "] {
            assert_eq!(parse_handover_input(line), Some(HandoverInput::Interrupt));
        }
        for line in ["f", "F", "force", " Force "] {
            assert_eq!(parse_handover_input(line), Some(HandoverInput::Force));
        }
        assert_eq!(parse_handover_input("w"), None);
        assert_eq!(parse_handover_input("wait"), None);
    }

    /// H) Force is refused while real background work would be destroyed; it
    /// becomes available only once the user has settled it.
    #[test]
    fn force_is_refused_while_background_work_runs() {
        let busy = RuntimeHealth {
            background_tasks_unknown: false,
            active_turns: 1,
            active_background_tasks: 1,
            ..Default::default()
        };
        assert!(!force_handover_allowed(&busy));

        let settled = RuntimeHealth {
            background_tasks_unknown: false,
            active_turns: 1,
            active_background_tasks: 0,
            ..Default::default()
        };
        assert!(force_handover_allowed(&settled));
    }

    /// The key restates once when a turn crosses the threshold, but not on
    /// every poll as its age grows within the same state.
    #[test]
    fn the_key_restates_only_when_the_stall_flag_changes() {
        let below = RuntimeHealth {
            background_tasks_unknown: false,
            active_turns: 1,
            turn_blockers: vec![turn("s1", 10_000, stale_ms() - 1)],
            ..Default::default()
        };
        let at = RuntimeHealth {
            background_tasks_unknown: false,
            active_turns: 1,
            turn_blockers: vec![turn("s1", 20_000, stale_ms() + 1)],
            ..Default::default()
        };
        assert_ne!(handoff_key(&below), handoff_key(&at));

        let later = RuntimeHealth {
            background_tasks_unknown: false,
            active_turns: 1,
            turn_blockers: vec![turn("s1", 90_000, stale_ms() + 60_000)],
            ..Default::default()
        };
        assert_eq!(handoff_key(&at), handoff_key(&later));
    }

    /// The handover line names the session, its age, its last activity, and
    /// whether it shows progress — no pid, generation or fingerprint.
    #[test]
    fn the_turn_blocker_line_is_specific_and_leaks_nothing_internal() {
        let health = RuntimeHealth {
            background_tasks_unknown: false,
            active_turns: 1,
            turn_blockers: vec![turn("sess-42", 90_061_000, stale_ms() + 1)],
            ..Default::default()
        };
        let en = retiring_status_lang(&health, HandoffLang::En);
        assert!(en.contains("sess-42"), "{en}");
        assert!(en.contains("elapsed"), "{en}");
        assert!(en.contains("1d 01h"), "{en}");
        assert!(en.contains("no observable progress"), "{en}");
        assert!(!en.contains("pgid"), "{en}");
        assert!(!en.contains("fingerprint"), "{en}");
        assert!(!en.contains("generation"), "{en}");
    }

    /// A live turn without stalls adds no recovery prompt to the wait.
    #[test]
    fn a_healthy_handover_offers_no_recovery_prompt() {
        let health = RuntimeHealth {
            background_tasks_unknown: false,
            active_turns: 1,
            turn_blockers: vec![turn("s1", 5_000, 1_000)],
            ..Default::default()
        };
        assert!(stalled_turn_sessions(&health).is_empty());
    }
}

#[cfg(test)]
mod outcome_exit_code_tests {
    use super::{
        NOT_COMPLETED_EXIT_CODE, incomplete_line, outcome_exit_code, translate_delivery_message,
    };
    use leveler_agent::StopReason;
    use leveler_app::CollaborationExecution;

    #[test]
    fn delivery_codes_translate_without_reading_git_prose() {
        let raw = "automatic delivery stopped: local_history_not_published: kept";
        assert_eq!(translate_delivery_message(raw, false), raw);
        let zh = translate_delivery_message(raw, true);
        assert!(zh.contains("尚未发布的本地提交"), "{zh}");
        assert!(!zh.contains("local_history_not_published"), "{zh}");
        let other = "automatic delivery stopped: something_else: detail";
        assert_eq!(translate_delivery_message(other, true), other);
    }

    /// A run that stopped Incomplete must show the runtime's own reason. The
    /// generic sentence is the fallback for a stop that carried none, never a
    /// replacement for a reason that exists.
    #[test]
    fn an_incomplete_stop_shows_its_detail() {
        let line = incomplete_line(
            4,
            Some("goal verification refused 3 times in a row without a corrected citation"),
        );
        assert!(line.contains("4 model step(s)"), "{line}");
        assert!(line.contains("goal verification refused"), "{line}");
        assert!(
            !line.contains("could not be established"),
            "the generic fallback must not appear beside a real reason: {line}"
        );
    }

    /// No detail (or a blank one) still reports the terminal honestly.
    #[test]
    fn an_incomplete_stop_without_detail_uses_the_fallback() {
        for detail in [None, Some(""), Some("   ")] {
            let line = incomplete_line(7, detail);
            assert!(
                line.contains("could not be established"),
                "{detail:?} → {line}"
            );
        }
    }

    fn code(reason: StopReason, execution: CollaborationExecution) -> std::process::ExitCode {
        outcome_exit_code(reason, execution)
    }

    /// The one contract an external caller depends on: an honest refusal is
    /// never reported with the generic failure code, so it cannot be confused
    /// with a crash.
    #[test]
    fn honest_non_completion_is_distinct_from_failure() {
        for reason in [
            StopReason::Blocked,
            StopReason::Stalled,
            StopReason::Incomplete,
            StopReason::BudgetExhausted,
            StopReason::TurnLimitReached,
        ] {
            for execution in [
                CollaborationExecution::Goal,
                CollaborationExecution::Chat,
                CollaborationExecution::Plan,
            ] {
                assert_eq!(
                    code(reason, execution),
                    std::process::ExitCode::from(NOT_COMPLETED_EXIT_CODE),
                    "{reason:?} / {execution:?}"
                );
                assert_ne!(
                    code(reason, execution),
                    std::process::ExitCode::FAILURE,
                    "{reason:?} / {execution:?} must not look like a crash"
                );
            }
        }
    }

    /// Goal succeeds only on a declared completion; an answer is unresolved.
    #[test]
    fn only_completed_is_success_for_goal() {
        assert_eq!(
            code(StopReason::Completed, CollaborationExecution::Goal),
            std::process::ExitCode::SUCCESS
        );
        assert_eq!(
            code(StopReason::Answered, CollaborationExecution::Goal),
            std::process::ExitCode::from(NOT_COMPLETED_EXIT_CODE),
            "a goal that only answered has not been resolved"
        );
    }

    /// Chat and Plan exist to answer: `Answered` is their own terminal, and a
    /// declared goal completion stays success as well.
    #[test]
    fn answer_is_success_for_chat_and_plan() {
        for execution in [CollaborationExecution::Chat, CollaborationExecution::Plan] {
            assert_eq!(
                code(StopReason::Answered, execution),
                std::process::ExitCode::SUCCESS,
                "{execution:?}"
            );
            assert_eq!(
                code(StopReason::Completed, execution),
                std::process::ExitCode::SUCCESS,
                "{execution:?}"
            );
        }
    }
}

#[cfg(test)]
mod interactive_bootstrap_tests {
    use super::*;

    /// A bare `leveler` / `leveler tui` opens a conversation.
    ///
    /// The axis must not come from `CollaborationMode::default()`: that value
    /// is the product's coding-session default and the wire's omitted-field
    /// contract, and a terminal session may not silently inherit it every time
    /// that default moves.
    #[test]
    fn a_new_interactive_session_is_chat() {
        let request = interactive_session_request(
            None,
            leveler_client_protocol::PermissionProfile::Assisted,
            None,
            false,
        );
        assert_eq!(
            request.collaboration,
            leveler_local_transport::CollaborationMode::Chat,
            "a new terminal session is a conversation; `/goal <task>` is how a user asks for the goal lifecycle"
        );
        assert_eq!(request.goal, "interactive session");
        assert_eq!(
            request.workspace,
            leveler_local_transport::CreateWorkspaceSelection::RuntimeDefault
        );
        assert_eq!(
            request.approval_policy,
            leveler_client_protocol::ApprovalPolicy::Interactive
        );
        assert_eq!(
            request.mode,
            leveler_client_protocol::PermissionProfile::Assisted
        );
        assert!(request.model.is_none());
    }

    /// The single statement of the interactive axis. Both transports consume
    /// it: the daemon writes it into the wire request, and the embedded runtime
    /// passes it to the create. This test is what keeps a second, hand-written
    /// axis from reappearing on one of the two paths.
    #[test]
    fn both_transports_consume_the_one_interactive_axis() {
        let from_the_daemon_request = interactive_session_request(
            None,
            leveler_client_protocol::PermissionProfile::Assisted,
            None,
            false,
        )
        .collaboration;
        assert_eq!(
            from_the_daemon_request,
            interactive_session_collaboration(),
            "the daemon request must state the shared interactive axis, not its own copy"
        );
        assert_eq!(
            interactive_session_collaboration(),
            leveler_local_transport::CollaborationMode::Chat,
            "a new terminal session is a conversation; `/goal <task>` is how a user asks for the goal lifecycle"
        );
    }

    /// The create-time policy and permission overrides move the axis not at
    /// all: they are orthogonal facts about the same session.
    #[test]
    fn terminal_overrides_do_not_change_the_axis() {
        let request = interactive_session_request(
            Some(leveler_client_protocol::ModelRef::parse("deepseek/v3").unwrap()),
            leveler_client_protocol::PermissionProfile::FullAccess,
            None,
            true,
        );
        assert_eq!(
            request.collaboration,
            leveler_local_transport::CollaborationMode::Chat
        );
        assert_eq!(
            request.approval_policy,
            leveler_client_protocol::ApprovalPolicy::AutoApprove
        );
        assert_eq!(
            request.mode,
            leveler_client_protocol::PermissionProfile::FullAccess
        );
        assert!(request.model.is_some());
    }

    /// The entry-level fix leaves the product default alone: `leveler run`
    /// (and a wire request that omits the field) resolve to the same Chat.
    #[test]
    fn the_product_default_is_chat() {
        assert_eq!(
            leveler_local_transport::CollaborationMode::default(),
            leveler_local_transport::CollaborationMode::Chat,
            "an unstated axis is a conversation; goal entry is always explicit"
        );
    }
}
