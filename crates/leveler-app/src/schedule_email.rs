//! Client-facing preflight for a scheduled email.
//!
//! The schedule store owns the frozen definition; this module owns the
//! question "can this machine send it now?". It never creates a schedule, and
//! it never launches the mail application: a stopped app is reported, not
//! started.

use leveler_client_protocol::schedule::ScheduleResponse;

use crate::Application;

/// Validate the message and observe the host's mail capability and sender
/// accounts. `ready` is true only when every check passed for this exact
/// input; every other answer lists the reasons.
pub(crate) async fn preflight(
    app: &Application,
    from: String,
    to: String,
    subject: String,
    body: String,
    ask_permission: bool,
) -> ScheduleResponse {
    let provider = leveler_native::NativeActions::platform_provider()
        .map(|provider| provider.as_str())
        .unwrap_or("unsupported");
    let input = serde_json::json!({
        "from": from,
        "provider": provider,
        "to": to,
        "subject": subject,
        "body": body,
    });
    let message = leveler_native::parse_mail_message(&input);
    if ask_permission {
        // This may show the system consent prompt. The result is read again by
        // the account probe below; the direct answer is intentionally not
        // turned into readiness on its own.
        let _ = app.native.mail_permission(true).await;
    }
    let runner = leveler_execution::CommandRunner::new();
    let accounts = app.native.mail_accounts(&runner).await;
    let readiness = leveler_native::mail_readiness(message, &accounts);
    ScheduleResponse::EmailPreflight {
        ready: readiness.ready,
        provider: readiness.provider,
        provider_name: readiness.provider_name,
        state: readiness.state,
        accounts: readiness.accounts,
        problems: readiness.problems,
        detail: readiness.detail,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_invalid_recipient_is_reported_without_touching_the_host() {
        // The pure validator is the same one the native action uses; this test
        // pins the shape of the refusal without an Application.
        let input = serde_json::json!({
            "from": "me@example.com",
            "to": "not-an-address",
            "subject": "s",
            "body": "b",
        });
        let error = leveler_native::parse_mail_message(&input).expect_err("invalid recipient");
        assert!(error.contains("recipient"), "{error}");
    }
}
