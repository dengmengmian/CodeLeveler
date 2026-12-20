//! Presentation priority for the single runtime status line.
//!
//! The runtime owns retries, link reconnect policy and turn lifecycle; this
//! module only decides which already-structured fact owns the status area and
//! how its stable facts are phrased. It never classifies free text and never
//! re-implements a retry decision.

use leveler_client_protocol::{
    FailureCategory, FailureDelivery, RuntimeLinkFailureKind, RuntimeStatus, UiActivityKind,
    UiFailure,
};
use leveler_model::TransportFault;

use crate::i18n::UiText;
use crate::state::{AppState, RuntimeLinkView};

/// One most-important fact for the status area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StatusFocus {
    /// Approval, clarification, definition trust, or a blocking picker.
    AwaitingUser,
    /// The runtime link cannot proceed without external change.
    LinkBlocked,
    /// The runtime link is being re-established.
    LinkReconnect,
    /// A model request is waiting to be retried.
    ModelRetry,
    /// The last turn ended in a terminal failure.
    TurnFailed,
    /// Context compaction, recovery, or initialization is in progress.
    Progress(UiActivityKind),
    /// Ordinary thinking, generation, tools, or idle.
    Normal,
}

impl StatusFocus {
    /// Whether this focus hides plan progress, normal runtime stats and the
    /// secondary footer gauges while it owns the status area.
    pub(crate) fn exclusive(self) -> bool {
        !matches!(self, Self::Normal)
    }
}

/// Project the single status owner from structured state, highest priority
/// first. No event order can show two of these rows at once.
pub(crate) fn status_focus(state: &AppState) -> StatusFocus {
    if crate::status_line::status_phase(state) == crate::status_line::StatusPhase::AwaitingUser {
        return StatusFocus::AwaitingUser;
    }
    match &state.link_status {
        RuntimeLinkView::Incompatible { .. } | RuntimeLinkView::Unavailable { .. } => {
            return StatusFocus::LinkBlocked;
        }
        RuntimeLinkView::Reconnecting { .. } => return StatusFocus::LinkReconnect,
        RuntimeLinkView::Connected => {}
    }
    if state.reconnecting.is_some() && state.status == RuntimeStatus::Busy {
        return StatusFocus::ModelRetry;
    }
    if state.status == RuntimeStatus::Error {
        return StatusFocus::TurnFailed;
    }
    if let Some(kind) = state.activity_kind {
        return StatusFocus::Progress(kind);
    }
    if state.startup_recovery_running {
        return StatusFocus::Progress(UiActivityKind::Initialization);
    }
    StatusFocus::Normal
}

/// Whether a blocking focus currently owns the status area.
pub(crate) fn exclusive(state: &AppState) -> bool {
    status_focus(state).exclusive()
}

/// Whether an exclusive animated status needs tick repaints even when the
/// session itself is idle (for example a transport reconnect countdown).
pub(crate) fn animated_exclusive(state: &AppState) -> bool {
    matches!(
        status_focus(state),
        StatusFocus::LinkReconnect | StatusFocus::ModelRetry | StatusFocus::Progress(_)
    )
}

/// Localized concise description for a structured failure. The category and
/// structured transport facts select the wording; raw provider text is never
/// read or classified here.
pub(crate) fn failure_description(failure: &UiFailure, t: &UiText) -> &'static str {
    match failure.category {
        FailureCategory::RateLimit => t.retry_rate_limited,
        FailureCategory::Provider => t.retry_provider_unavailable,
        FailureCategory::Timeout => t.retry_timeout,
        FailureCategory::Network => match failure.transport_fault {
            Some(TransportFault::ConnectionRefused) => t.retry_connection_refused,
            Some(TransportFault::ConnectionReset) => t.retry_connection_reset,
            None => match failure.delivery {
                FailureDelivery::NotSent => t.retry_connection_failed,
                FailureDelivery::StreamInterrupted { .. } => t.retry_connection_interrupted,
                FailureDelivery::SentNoResponse
                | FailureDelivery::Responded
                | FailureDelivery::Unknown => t.retry_connection_interrupted,
            },
        },
        FailureCategory::Authentication => t.retry_auth_rejected,
        FailureCategory::InvalidRequest => t.retry_invalid_request,
        FailureCategory::LocalConfiguration => t.retry_local_config,
        FailureCategory::Cancelled => t.retry_cancelled,
        FailureCategory::Internal
        | FailureCategory::Runtime
        | FailureCategory::Tool
        | FailureCategory::Permission => t.retry_failed,
    }
}

/// The real structured error code when one exists: HTTP status, provider
/// code, or a structured transport fault. No code is invented when absent.
pub(crate) fn failure_code(failure: &UiFailure) -> Option<String> {
    if let Some(status) = failure.status {
        return Some(format!("HTTP {status}"));
    }
    if let Some(code) = failure.provider_code.as_deref() {
        let clean = leveler_model::error::sanitize_provider_text(code);
        let clean = clean.trim();
        if !clean.is_empty() {
            return Some(crate::render::truncate_display(clean, 64));
        }
    }
    failure.transport_fault.map(|fault| match fault {
        TransportFault::ConnectionRefused => "CONNECTION_REFUSED".to_string(),
        TransportFault::ConnectionReset => "CONNECTION_RESET".to_string(),
    })
}

/// Localized description of a runtime link failure kind.
pub(crate) fn link_failure_summary(kind: RuntimeLinkFailureKind, t: &UiText) -> &'static str {
    match kind {
        RuntimeLinkFailureKind::BuildMismatch => t.link_failure_build_mismatch,
        RuntimeLinkFailureKind::ProtocolIncompatible => t.link_failure_protocol_incompatible,
        RuntimeLinkFailureKind::StartupFailed => t.link_failure_startup_failed,
        RuntimeLinkFailureKind::Unresponsive => t.link_failure_unresponsive,
        RuntimeLinkFailureKind::RuntimeGone => t.link_failure_runtime_gone,
        RuntimeLinkFailureKind::AttemptsExhausted => t.link_failure_attempts_exhausted,
        RuntimeLinkFailureKind::Unknown => t.link_failure_unknown,
    }
}

/// Stable locale-independent code for a structured runtime link failure kind.
pub(crate) fn link_failure_code(kind: RuntimeLinkFailureKind) -> &'static str {
    match kind {
        RuntimeLinkFailureKind::BuildMismatch => "build_mismatch",
        RuntimeLinkFailureKind::ProtocolIncompatible => "protocol_incompatible",
        RuntimeLinkFailureKind::StartupFailed => "startup_failed",
        RuntimeLinkFailureKind::Unresponsive => "unresponsive",
        RuntimeLinkFailureKind::RuntimeGone => "runtime_gone",
        RuntimeLinkFailureKind::AttemptsExhausted => "attempts_exhausted",
        RuntimeLinkFailureKind::Unknown => "unknown",
    }
}

/// The single-line retry body (without the animated marker): description,
/// available code, attempt count and live countdown from the runtime's own
/// announced delay.
pub(crate) fn retry_body(
    rc: &crate::state::Reconnecting,
    t: &UiText,
    now: std::time::Instant,
) -> String {
    let description = rc
        .failure
        .as_ref()
        .map(|failure| failure_description(failure, t))
        .unwrap_or(t.retry_generic);
    let mut body = description.to_string();
    if let Some(code) = rc.failure.as_ref().and_then(failure_code) {
        body.push_str(&format!(" ({code})"));
    }
    let attempt = t
        .retry_attempt
        .replace("{attempt}", &rc.attempt.to_string())
        .replace("{max}", &rc.max_attempts.to_string());
    let countdown = t
        .retry_countdown
        .replace("{secs}", &rc.remaining_secs_at(now).to_string());
    format!("{body} · {attempt} · {countdown}")
}

/// The link reconnect body (without the animated marker).
pub(crate) fn link_reconnect_body(
    attempt: u32,
    max_attempts: Option<u32>,
    remaining_secs: u64,
    t: &UiText,
) -> String {
    let reconnect = match max_attempts {
        Some(max) => t
            .link_reconnect_attempt
            .replace("{attempt}", &attempt.to_string())
            .replace("{max}", &max.to_string()),
        None => t
            .link_reconnect_attempt_unknown
            .replace("{attempt}", &attempt.to_string()),
    };
    let countdown = t
        .link_reconnect_countdown
        .replace("{secs}", &remaining_secs.to_string());
    format!("{} · {reconnect} · {countdown}", t.link_connection_lost)
}

/// The link blocked body with its structured failure kind code.
pub(crate) fn link_blocked_body(
    failure: &leveler_client_protocol::RuntimeLinkFailure,
    t: &UiText,
) -> String {
    if failure.kind == RuntimeLinkFailureKind::BuildMismatch {
        return t.link_failure_build_mismatch.to_string();
    }
    format!(
        "{} ({})",
        link_failure_summary(failure.kind, t),
        link_failure_code(failure.kind)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_client_protocol::{FailureRetryability, FailureSource, UiFailure};

    fn failure(category: FailureCategory) -> UiFailure {
        UiFailure {
            category,
            source: FailureSource::Provider,
            provider: Some("p".into()),
            model: None,
            provider_code: None,
            request_id: None,
            transport_fault: None,
            status: None,
            retries: None,
            retryability: FailureRetryability::Safe,
            delivery: FailureDelivery::NotSent,
            summary: "x".into(),
            detail: String::new(),
        }
    }

    #[test]
    fn structured_codes_never_invent_missing_codes() {
        assert_eq!(failure_code(&failure(FailureCategory::Timeout)), None);
        assert_eq!(failure_code(&failure(FailureCategory::Network)), None);

        let mut http = failure(FailureCategory::RateLimit);
        http.status = Some(429);
        assert_eq!(failure_code(&http).as_deref(), Some("HTTP 429"));

        let mut provider = failure(FailureCategory::Provider);
        provider.provider_code = Some("overloaded_error".into());
        assert_eq!(failure_code(&provider).as_deref(), Some("overloaded_error"));

        let mut reset = failure(FailureCategory::Network);
        reset.transport_fault = Some(TransportFault::ConnectionReset);
        assert_eq!(failure_code(&reset).as_deref(), Some("CONNECTION_RESET"));

        let mut secret = failure(FailureCategory::InvalidRequest);
        secret.provider_code = Some("Bearer sk-supersecret-value".into());
        let code = failure_code(&secret).expect("provider code");
        assert!(!code.contains("sk-supersecret-value"));
        assert!(code.contains("[redacted]"), "{code}");
    }

    #[test]
    fn retry_body_uses_localized_description_code_count_and_countdown() {
        let t = crate::i18n::Locale::Zh.text();
        let now = std::time::Instant::now();
        let mut f = failure(FailureCategory::RateLimit);
        f.status = Some(429);
        let rc = crate::state::Reconnecting {
            attempt: 2,
            max_attempts: 5,
            delay: std::time::Duration::from_secs(4),
            retry_at: now + std::time::Duration::from_secs(4),
            failure: Some(f),
        };
        let body = retry_body(&rc, t, now);
        assert!(body.contains("请求频率受限 (HTTP 429)"), "{body}");
        assert!(body.contains("重试 2/5"), "{body}");
        assert!(body.contains("4s 后重试"), "{body}");

        let en = crate::i18n::Locale::En.text();
        let body = retry_body(&rc, en, now);
        assert!(body.contains("Rate limited (HTTP 429)"), "{body}");
        assert!(body.contains("retry 2/5"), "{body}");
        assert!(body.contains("retry in 4s"), "{body}");
    }
}
