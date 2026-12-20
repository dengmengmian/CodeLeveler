//! Native capability discovery and deterministic local actions.
//!
//! This crate owns *what the machine can actually do* with its existing apps
//! and tools, and the prepared execution of one action. It does not own a
//! model loop, a tool registry, an approval decision or a schedule: the runtime
//! decides, the host execution authority performs, and this crate reports what
//! was observed.
//!
//! Discovery is a live probe on every call. It never launches an application
//! and never asks for an OS permission prompt; a fact that would require either
//! is reported as `unknown` with the exact reason.
//!
//! User content (recipient, subject, body) is written to private payload files
//! and read by a static script. It never enters a script's source or its
//! command line.

mod classify;
mod discover;
mod model;
mod protocol;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

pub use discover::{
    ActionReport, CapabilityReport, CapabilityState, DiscoveryReport, Evidence, MailAccountsReport,
    MailReadiness, PermissionMode, PermissionState, SystemToolReport, UnattendedSupport,
};
pub use model::{
    ActionId, ActionPlan, ActionStatus, DeliveryState, ExecutionEvidence, NativeActionRequest,
    NativeError, NativeOutcome, ProviderId, SentState,
};
pub use protocol::{MailMessage, parse_mail_message};

/// One live admission-and-execution attempt.
///
/// `outcome.status == RequiresPermission` and the other non-executed statuses
/// carry an empty `execution_id`: no process was started. Callers must not
/// record an execution fact for those outcomes.
#[derive(Debug, Clone)]
pub struct NativeRun {
    pub provider: ProviderId,
    pub capability: Option<CapabilityReport>,
    pub outcome: NativeOutcome,
}

/// The capability handle injected into the tool surface and used directly by
/// the zero-model CLI path.
///
/// The handle owns the bounded TCC probe registry: one stuck Apple Event
/// call cannot permanently block later discovery on a fresh handle.
#[derive(Debug, Default, Clone)]
pub struct NativeActions;

impl NativeActions {
    pub fn new() -> Self {
        Self
    }

    /// The provider this platform can execute mail actions with.
    pub const fn platform_provider() -> Option<ProviderId> {
        #[cfg(target_os = "macos")]
        {
            Some(ProviderId::MacosMail)
        }
        #[cfg(windows)]
        {
            Some(ProviderId::WindowsOutlookClassic)
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            None
        }
    }

    /// Ask for the helper's Apple Events consent to Mail. Only a user surface
    /// may pass `ask = true`; the scheduled dispatcher never prompts.
    pub async fn mail_permission(&self, ask: bool) -> (String, String) {
        #[cfg(target_os = "macos")]
        {
            macos::helper_automation_permission(ask)
                .await
                .map(|(permission, detail)| (permission.as_str().to_string(), detail))
                .unwrap_or_else(|error| ("unknown".to_string(), error))
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = ask;
            (
                "unknown".to_string(),
                "mail automation consent applies to macOS only".to_string(),
            )
        }
    }

    /// Sender accounts for the mail provider available on this platform.
    ///
    /// Client-facing preflight only: the addresses are never added to the
    /// model-facing discovery report. A stopped mail application is reported,
    /// not launched.
    pub async fn mail_accounts(
        &self,
        runner: &leveler_execution::CommandRunner,
    ) -> crate::discover::MailAccountsReport {
        #[cfg(target_os = "macos")]
        {
            macos::mail_accounts(runner).await
        }
        #[cfg(windows)]
        {
            windows::mail_accounts(runner).await
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = runner;
            crate::discover::MailAccountsReport {
                provider: "unsupported",
                provider_name: "Unsupported platform",
                state: "unsupported".to_string(),
                accounts: Vec::new(),
                detail: format!("no mail provider for {}", std::env::consts::OS),
            }
        }
    }

    /// Whether this binary has a native-action backend at all. Runtime facts
    /// (permissions, accounts) are reported by [`Self::discover`] on every call.
    pub const fn platform_supported() -> bool {
        cfg!(any(target_os = "macos", windows))
    }

    /// Live probe. Never launches an application and never prompts; every
    /// process it starts goes through the same host execution authority the
    /// actions use.
    pub async fn discover(&self, runner: &leveler_execution::CommandRunner) -> DiscoveryReport {
        #[cfg(target_os = "macos")]
        {
            macos::discover(runner).await
        }
        #[cfg(windows)]
        {
            let _ = runner;
            windows::discover()
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = runner;
            unsupported::discover()
        }
    }

    /// Validate the structured input and prepare every file and argument the
    /// execution needs. This performs no side effect.
    pub fn plan(&self, request: &NativeActionRequest) -> Result<ActionPlan, NativeError> {
        let payload = protocol::parse_input(request.action, &request.input)?;
        #[cfg(target_os = "macos")]
        {
            macos::plan(request.action, payload)
        }
        #[cfg(windows)]
        {
            windows::plan(request.action, payload)
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = payload;
            Err(NativeError::Unsupported(
                request.action.as_str(),
                format!("no native-action backend for {}", std::env::consts::OS),
            ))
        }
    }

    /// Interpret the process facts of a prepared action. The exit code alone is
    /// never treated as success.
    pub fn interpret(
        &self,
        action: ActionId,
        provider: ProviderId,
        evidence: &ExecutionEvidence,
    ) -> NativeOutcome {
        protocol::interpret(action, provider, evidence)
    }

    /// Plan, re-probe, admit and execute one action through the host execution
    /// authority. This is the single execution path for the native tool, the
    /// zero-model CLI and scheduled native actions.
    ///
    /// `timeout` may shorten the provider plan's own bound; it never extends
    /// it. Cancellation and process-tree termination stay in `CommandRunner`.
    #[allow(clippy::too_many_arguments)]
    pub async fn run(
        &self,
        runner: &leveler_execution::CommandRunner,
        request: &NativeActionRequest,
        mode: PermissionMode,
        timeout: Option<std::time::Duration>,
        max_output_bytes: usize,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> Result<NativeRun, NativeError> {
        use crate::{ActionStatus, ExecutionEvidence};

        // Preparation and discovery can outlive the scheduling lease. Never
        // start a fresh host action on an already cancelled request.
        let check_start = || {
            if cancellation.is_cancelled() {
                return Err(NativeError::Prepare {
                    action: request.action.as_str(),
                    detail: "cancelled before execution".into(),
                });
            }
            Ok(())
        };
        check_start()?;
        let message_mail = matches!(
            request.action,
            ActionId::MailDraftCreate | ActionId::MailSendOpenUi | ActionId::MailSendSubmit
        );
        let message = if message_mail {
            crate::protocol::parse_mail_message(&request.input).ok()
        } else {
            None
        };
        // An approved mail action needs its target application. This is a
        // precondition of the admitted action, not discovery: nothing is
        // launched for a read-only probe.
        #[cfg(target_os = "macos")]
        if (message_mail || request.action == ActionId::MailSentCheck)
            && let Err(detail) = macos::ensure_mail_running(runner, cancellation.clone()).await
        {
            return Ok(NativeRun {
                provider: ProviderId::MacosMail,
                capability: None,
                outcome: blocked_outcome(
                    request.action,
                    ProviderId::MacosMail,
                    ActionStatus::RequiresConfiguration,
                    detail,
                ),
            });
        }

        let plan = self.plan(request)?;
        let provider = plan.provider();
        if let Some(message) = &message
            && !message.provider.is_empty()
            && message.provider != provider.as_str()
        {
            return Ok(NativeRun {
                provider,
                capability: None,
                outcome: blocked_outcome(
                    request.action,
                    provider,
                    ActionStatus::Unsupported,
                    format!(
                        "the action was prepared for provider `{}`, but this host executes \
                         `{}`",
                        message.provider,
                        provider.as_str()
                    ),
                ),
            });
        }
        // Re-probe on every attempt: permissions, installed clients and
        // signed-in accounts can change between creation and execution.
        let report = self.discover(runner).await;
        let capability = report
            .capabilities
            .iter()
            .find(|capability| capability.provider == provider.as_str())
            .cloned();

        let Some(capability) = capability else {
            let detail = format!(
                "the discovery probe did not report provider {}",
                provider.as_str()
            );
            return Ok(NativeRun {
                provider,
                capability: None,
                outcome: blocked_outcome(
                    request.action,
                    provider,
                    ActionStatus::Unsupported,
                    detail,
                ),
            });
        };

        if let Some((status, detail)) = capability.admission_block(request.action, mode) {
            return Ok(NativeRun {
                provider,
                capability: Some(capability),
                outcome: blocked_outcome(request.action, provider, status, detail),
            });
        }

        // Execution does not enumerate accounts: a background helper cannot
        // depend on the interactive account probe. The sender was verified
        // when the user authorized the message; the static script asserts that
        // Mail accepted the assignment before it sends, and a stale sender
        // fails the run instead of silently using another account.
        let mut process = leveler_execution::ProcessRequest::new(
            plan.program(),
            plan.args().to_vec(),
            plan.cwd().to_path_buf(),
        );
        process.timeout = timeout
            .map(|requested| requested.min(plan.timeout()))
            .unwrap_or_else(|| plan.timeout());
        process.max_output_bytes = max_output_bytes;
        check_start()?;
        let started = std::time::Instant::now();
        // Mail actions run through the installed helper: it owns the Apple
        // Events consent that a launchd dispatcher cannot prompt for. Every
        // other action stays on the ordinary host execution path.
        #[cfg(target_os = "macos")]
        let output = if message_mail || request.action == ActionId::MailSentCheck {
            macos::run_mail_plan(&plan, process.timeout).await
        } else {
            runner
                .run(process, cancellation)
                .await
                .map_err(|error| error.to_string())
        };
        #[cfg(not(target_os = "macos"))]
        let output = runner
            .run(process, cancellation)
            .await
            .map_err(|error| error.to_string());
        let duration_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        let evidence = match output {
            Ok(output) => ExecutionEvidence {
                exit_code: output.exit_code,
                timed_out: output.timed_out,
                stdout: output.stdout,
                stderr: output.stderr,
                duration_ms,
            },
            Err(error) => ExecutionEvidence {
                exit_code: None,
                timed_out: false,
                stdout: String::new(),
                stderr: error.to_string(),
                duration_ms,
            },
        };
        let mut outcome = self.interpret(request.action, provider, &evidence);

        // A submitted message can be looked up in Sent. That is evidence of a
        // Sent record, not proof of delivery; a miss is recorded as a miss and
        // never changes the Submitted status into a failure.
        if outcome.status == ActionStatus::Submitted
            && request.action == ActionId::MailSendSubmit
            && let Some(message) = &message
            && !message.subject.is_empty()
        {
            let check = NativeActionRequest {
                action: ActionId::MailSentCheck,
                input: serde_json::json!({
                    "to": message.to,
                    "subject": message.subject,
                }),
            };
            let checked = Box::pin(self.run(
                runner,
                &check,
                crate::PermissionMode::Unattended,
                Some(std::time::Duration::from_secs(60)),
                max_output_bytes,
                tokio_util::sync::CancellationToken::new(),
            ))
            .await;
            match checked {
                Ok(run) => {
                    outcome.evidence.push(format!(
                        "sent_check={}",
                        crate::SentState::as_str(run.outcome.sent_state)
                    ));
                    match run.outcome.sent_state {
                        crate::SentState::ConfirmedInSentMailbox
                        | crate::SentState::NotFoundInScan => {
                            outcome.sent_state = run.outcome.sent_state;
                        }
                        _ => {}
                    }
                }
                Err(error) => outcome.evidence.push(format!("sent_check_error={error}")),
            }
        }

        Ok(NativeRun {
            provider,
            capability: Some(capability),
            outcome,
        })
    }
}

/// Evaluate one message against the observed mail accounts. The same answer
/// is used by the runtime preflight and the CLI; an empty sender is a draft and
/// never reported ready.
pub fn mail_readiness(
    message: Result<MailMessage, String>,
    accounts: &MailAccountsReport,
) -> MailReadiness {
    let mut problems = Vec::new();
    let sender = match &message {
        Ok(message) => message.from.clone(),
        Err(error) => {
            problems.push(error.clone());
            String::new()
        }
    };
    if accounts.state != "available" {
        problems.push(accounts.detail.clone());
    }
    if message.is_ok() {
        if sender.is_empty() {
            if accounts.accounts.len() == 1 {
                problems.push(format!(
                    "选择一个发件账号：{}",
                    accounts.accounts.join(", ")
                ));
            } else if !accounts.accounts.is_empty() {
                problems.push("选择一个发件账号；这台机器有多个可用发件账号".to_string());
            }
        } else if accounts.state == "available"
            && !accounts
                .accounts
                .iter()
                .any(|account| account.eq_ignore_ascii_case(&sender))
        {
            problems.push(format!(
                "the sender `{sender}` is not available in {}; available accounts: {}",
                accounts.provider_name,
                if accounts.accounts.is_empty() {
                    "none".to_string()
                } else {
                    accounts.accounts.join(", ")
                }
            ));
        }
    }
    MailReadiness {
        ready: problems.is_empty(),
        provider: accounts.provider.to_string(),
        provider_name: accounts.provider_name.to_string(),
        state: accounts.state.clone(),
        accounts: accounts.accounts.clone(),
        problems,
        detail: accounts.detail.clone(),
    }
}

fn blocked_outcome(
    action: ActionId,
    provider: ProviderId,
    status: ActionStatus,
    detail: String,
) -> NativeOutcome {
    NativeOutcome {
        action,
        provider,
        status,
        detail,
        execution_id: String::new(),
        exit_code: None,
        timed_out: false,
        sent_state: SentState::NotApplicable,
        delivery: DeliveryState::NotApplicable,
        evidence: vec!["executed=false".into()],
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod unsupported {
    use crate::discover::DiscoveryReport;

    pub(super) fn discover() -> DiscoveryReport {
        DiscoveryReport {
            platform: std::env::consts::OS,
            supported: false,
            default_mail_handler: None,
            system_tools: Vec::new(),
            capabilities: Vec::new(),
            notes: vec![format!(
                "native actions are not implemented on {}; the build is unaffected",
                std::env::consts::OS
            )],
        }
    }
}
