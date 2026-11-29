//! System reminders.
//!
//! A reminder is a schedule whose action is a title and a body. The operating
//! system owns delivery when it accepts a future local notification. The
//! dispatcher records that acceptance and does not post a second time. A
//! platform that cannot schedule ahead says so; the dispatcher may then post
//! once, at the due slot, and never catches up a slot that has already aged
//! out of the misfire grace.

use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{
    ScheduleAction, ScheduleDefinition, ScheduleError, ScheduleId, ScheduleStore, ScheduleTrigger,
    parse_timestamp, timestamp,
};

/// The last OS registration for a reminder's next occurrence.
///
/// This is operational state. It is not part of the unattended-authorization
/// identity, and replacing it does not by itself change the definition revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationPlan {
    pub identifier: String,
    pub scheduled_for: String,
    pub permission: String,
    pub delivery: String,
    pub accepted: bool,
    pub detail: String,
    pub title: String,
    pub body: String,
}

/// Longest reminder title, in bytes.
pub const MAX_NOTIFY_TITLE_BYTES: usize = 120;
/// Longest reminder body, in bytes.
pub const MAX_NOTIFY_BODY_BYTES: usize = 2_000;
/// The finest repeat a reminder may declare. One registration is the next
/// occurrence only, so a shorter interval would turn a healthy dispatcher
/// into a notification stream.
pub const MIN_NOTIFY_INTERVAL: Duration = Duration::from_secs(60);
/// How far ahead an occurrence may be handed to the OS. A farther reminder
/// stays in the store until a dispatcher pass inside this window registers
/// it. That keeps a machine that was off for days from presenting every
/// reminder it slept through: the OS never held those requests.
pub const NOTIFY_REGISTER_HORIZON: Duration = Duration::from_secs(15 * 60);

/// How the OS answered the last permission question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationPermission {
    Authorized,
    Denied,
    NotDetermined,
    Unsupported,
    Unknown,
}

impl NotificationPermission {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Authorized => "authorized",
            Self::Denied => "denied",
            Self::NotDetermined => "not_determined",
            Self::Unsupported => "unsupported",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "authorized" => Self::Authorized,
            "denied" => Self::Denied,
            "not_determined" => Self::NotDetermined,
            "unsupported" => Self::Unsupported,
            _ => Self::Unknown,
        }
    }
}

/// Who posts the banner. The two scheduling modes are mutually exclusive for
/// one occurrence: an accepted OS schedule is not also posted by the
/// dispatcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationDelivery {
    /// The OS accepted a future local notification. It can fire after this
    /// process exits. The dispatcher must not post that same occurrence.
    OsScheduled,
    /// The OS cannot schedule ahead. A dispatcher that is alive at the due
    /// time posts once through the same notification API.
    RuntimeDue,
    /// The OS accepted an immediate post. This is not a future plan and must
    /// not be stored as the occurrence's registration.
    Submitted,
    /// Nothing was accepted.
    Unavailable,
}

impl NotificationDelivery {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OsScheduled => "os_scheduled",
            Self::RuntimeDue => "runtime_due",
            Self::Submitted => "submitted",
            Self::Unavailable => "unavailable",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "os_scheduled" => Self::OsScheduled,
            "runtime_due" => Self::RuntimeDue,
            "submitted" => Self::Submitted,
            _ => Self::Unavailable,
        }
    }
}

/// One submission to the platform notification adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationRequest {
    pub identifier: String,
    pub title: String,
    pub body: String,
    /// `None` posts immediately. `Some` asks the OS to deliver at that instant.
    pub deliver_at: Option<DateTime<Utc>>,
}

/// What the adapter actually observed. `accepted` does not mean the person
/// saw or read the banner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationReceipt {
    pub accepted: bool,
    pub permission: NotificationPermission,
    pub delivery: NotificationDelivery,
    pub identifier: String,
    pub detail: String,
}

impl NotificationReceipt {
    pub fn unavailable(detail: impl Into<String>) -> Self {
        Self {
            accepted: false,
            permission: NotificationPermission::Unsupported,
            delivery: NotificationDelivery::Unavailable,
            identifier: String::new(),
            detail: detail.into(),
        }
    }
}

/// The only notification side effect the schedule domain is allowed to use.
/// Desktop, TUI and the OS wakeup all call this; none of them posts on its own.
#[async_trait]
pub trait NotificationGateway: Send + Sync {
    async fn permission(&self) -> NotificationReceipt;
    async fn request_permission(&self) -> NotificationReceipt;
    async fn submit(&self, request: NotificationRequest) -> NotificationReceipt;
    async fn cancel(&self, identifier: &str) -> Result<(), String>;
}

/// Stable id for one occurrence. Re-registering the same id replaces the
/// pending OS notification instead of adding another.
pub fn notification_identifier(id: &ScheduleId, at: DateTime<Utc>) -> String {
    format!("leveler-notify-{}-{}", id.as_str(), at.timestamp_millis())
}

/// A separate id for an explicit "notify now" so it cannot replace the
/// occurrence the OS is already holding.
pub fn immediate_notification_identifier(run_token: &str) -> String {
    format!("leveler-notify-now-{run_token}")
}

/// The plan still names this exact occurrence, and the OS accepted it.
pub fn plan_owns_occurrence(plan: &NotificationPlan, scheduled_for: &str) -> bool {
    plan.accepted
        && plan.delivery == NotificationDelivery::OsScheduled.as_str()
        && plan.scheduled_for == scheduled_for
}

/// Register, replace or clear the OS notification for `definition`'s next
/// pending slot. A past slot is not submitted: catching it up would be a
/// second reminder the user did not ask for.
pub async fn sync_notification(
    store: &ScheduleStore,
    gateway: Option<&dyn NotificationGateway>,
    definition: &ScheduleDefinition,
) -> Result<Option<NotificationPlan>, ScheduleError> {
    let ScheduleAction::Notify { title, body } = &definition.action else {
        clear_plan(store, gateway, &definition.id).await?;
        return Ok(None);
    };
    if !definition.enabled {
        clear_plan(store, gateway, &definition.id).await?;
        return Ok(None);
    }
    let Some(next) = store.next_pending_occurrence(&definition.id).await? else {
        clear_plan(store, gateway, &definition.id).await?;
        return Ok(None);
    };
    if next.run_now {
        return Ok(store.notification_plan(&definition.id).await?);
    }
    let scheduled_for = timestamp(next.scheduled_for);
    let identifier = notification_identifier(&definition.id, next.scheduled_for);
    let existing = store.notification_plan(&definition.id).await?;
    let now = leveler_core::now();
    if next.scheduled_for <= now {
        // The slot is already due. Leave an accepted registration in place so
        // the dispatcher can record an OS delivery, or post exactly once for
        // a runtime-due fallback. Do not ask the OS to schedule a past time,
        // and do not invent a new post for a slot that was never accepted.
        if existing.as_ref().is_some_and(|plan| {
            plan_owns_occurrence(plan, &scheduled_for)
                || (plan.accepted
                    && plan.delivery == NotificationDelivery::RuntimeDue.as_str()
                    && plan.scheduled_for == scheduled_for
                    && plan.title == *title
                    && plan.body == *body)
        }) {
            return Ok(existing);
        }
        return Ok(Some(
            store_plan(
                store,
                &definition.id,
                NotificationPlan {
                    identifier,
                    scheduled_for,
                    permission: existing
                        .as_ref()
                        .map(|plan| plan.permission.clone())
                        .unwrap_or_else(|| NotificationPermission::Unknown.as_str().to_string()),
                    delivery: NotificationDelivery::Unavailable.as_str().to_string(),
                    accepted: false,
                    detail: "the trigger time is already past; it will not be sent automatically"
                        .into(),
                    title: title.clone(),
                    body: body.clone(),
                },
            )
            .await?,
        ));
    }
    let horizon = now
        + chrono::Duration::from_std(NOTIFY_REGISTER_HORIZON).unwrap_or(chrono::Duration::zero());
    if next.scheduled_for > horizon {
        // Far slots stay in the store. A dispatcher inside the horizon is
        // what hands the next one to the OS, so a long outage cannot present
        // every reminder the machine slept through.
        cancel_replaced(gateway, existing.as_ref(), &identifier).await;
        if existing.as_ref().is_some_and(|plan| {
            plan.identifier == identifier
                && plan.scheduled_for == scheduled_for
                && plan.title == *title
                && plan.body == *body
                && !plan.accepted
        }) {
            return Ok(existing);
        }
        return Ok(Some(
            store_plan(
                store,
                &definition.id,
                NotificationPlan {
                    identifier,
                    scheduled_for,
                    permission: existing
                        .as_ref()
                        .map(|plan| plan.permission.clone())
                        .unwrap_or_else(|| NotificationPermission::Unknown.as_str().to_string()),
                    delivery: NotificationDelivery::Unavailable.as_str().to_string(),
                    accepted: false,
                    detail: "the system registers this reminder within 15 minutes of its time"
                        .into(),
                    title: title.clone(),
                    body: body.clone(),
                },
            )
            .await?,
        ));
    }
    if let Some(plan) = &existing
        && plan.accepted
        && plan.identifier == identifier
        && plan.title == *title
        && plan.body == *body
        && plan.delivery == NotificationDelivery::OsScheduled.as_str()
    {
        return Ok(existing);
    }
    cancel_replaced(gateway, existing.as_ref(), &identifier).await;
    let Some(gateway) = gateway else {
        return Ok(Some(
            store_plan(
                store,
                &definition.id,
                NotificationPlan {
                    identifier,
                    scheduled_for,
                    permission: NotificationPermission::Unsupported.as_str().to_string(),
                    delivery: NotificationDelivery::Unavailable.as_str().to_string(),
                    accepted: false,
                    detail: "this process has no system notification adapter".into(),
                    title: title.clone(),
                    body: body.clone(),
                },
            )
            .await?,
        ));
    };
    let receipt = gateway
        .submit(NotificationRequest {
            identifier: identifier.clone(),
            title: title.clone(),
            body: body.clone(),
            deliver_at: Some(next.scheduled_for),
        })
        .await;
    // `os_scheduled` means the OS will present this slot. `runtime_due` means
    // the adapter cannot schedule ahead and the dispatcher may post once at
    // the slot. `submitted` is an immediate post and is not a future plan.
    let delivery = match receipt.delivery {
        NotificationDelivery::OsScheduled | NotificationDelivery::RuntimeDue
            if receipt.accepted =>
        {
            receipt.delivery
        }
        _ => NotificationDelivery::Unavailable,
    };
    Ok(Some(
        store_plan(
            store,
            &definition.id,
            NotificationPlan {
                identifier: if receipt.identifier.is_empty() {
                    identifier
                } else {
                    receipt.identifier
                },
                scheduled_for,
                permission: receipt.permission.as_str().to_string(),
                delivery: delivery.as_str().to_string(),
                accepted: receipt.accepted && delivery != NotificationDelivery::Unavailable,
                detail: receipt.detail,
                title: title.clone(),
                body: body.clone(),
            },
        )
        .await?,
    ))
}

fn plan_is_still_in_the_future(plan: &NotificationPlan) -> bool {
    parse_timestamp(&plan.scheduled_for)
        .ok()
        .is_some_and(|when| when > leveler_core::now())
}

async fn cancel_replaced(
    gateway: Option<&dyn NotificationGateway>,
    existing: Option<&NotificationPlan>,
    identifier: &str,
) {
    if let Some(plan) = existing
        && !plan.identifier.is_empty()
        && plan.identifier != identifier
        && plan_is_still_in_the_future(plan)
        && let Some(gateway) = gateway
    {
        // A registration whose time has arrived must be left for the OS.
        // Cancelling it here races the banner and can swallow the reminder.
        let _ = gateway.cancel(&plan.identifier).await;
    }
}

async fn store_plan(
    store: &ScheduleStore,
    id: &ScheduleId,
    plan: NotificationPlan,
) -> Result<NotificationPlan, ScheduleError> {
    store.set_notification_plan(id, Some(&plan)).await?;
    Ok(plan)
}

async fn clear_plan(
    store: &ScheduleStore,
    gateway: Option<&dyn NotificationGateway>,
    id: &ScheduleId,
) -> Result<(), ScheduleError> {
    if let Some(plan) = store.notification_plan(id).await?
        && !plan.identifier.is_empty()
        && plan_is_still_in_the_future(&plan)
        && let Some(gateway) = gateway
    {
        // A due or delivered registration is left alone. Cancelling it after
        // the occurrence completed would remove the banner the user should see.
        let _ = gateway.cancel(&plan.identifier).await;
    }
    store.set_notification_plan(id, None).await
}

/// A shell command that is nothing but one `display notification`. Anything
/// with another statement, a shell escape, or a different executable is not
/// convertible. The caller still has to ask the user before replacing it.
pub fn simple_display_notification(command: &str) -> Option<(String, String)> {
    let words = shell_words(command)?;
    let executable = words.first().map(String::as_str)?;
    if executable != "osascript" && executable != "/usr/bin/osascript" {
        return None;
    }
    if words.len() != 3 || words[1] != "-e" {
        return None;
    }
    parse_display_script(&words[2])
}

fn shell_words(input: &str) -> Option<Vec<String>> {
    if input.contains(['\n', '\r']) {
        return None;
    }
    let mut words = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();
    let mut quote: Option<char> = None;
    while let Some(ch) = chars.next() {
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            } else {
                current.push(ch);
            }
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            ' ' | '\t' => {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
            }
            '\\' | '$' | '`' | ';' | '|' | '&' | '<' | '>' | '(' | ')' | '*' | '?' | '!' => {
                return None;
            }
            _ => current.push(ch),
        }
    }
    if quote.is_some() {
        return None;
    }
    if !current.is_empty() {
        words.push(current);
    }
    Some(words)
}

fn parse_display_script(script: &str) -> Option<(String, String)> {
    let script = script.trim().trim_end_matches(';').trim();
    if script.contains([';', '\n', '\r']) {
        return None;
    }
    let folded = script.to_ascii_lowercase();
    for banned in [
        "do shell script",
        "tell ",
        "system attribute",
        "do javascript",
        "do script",
    ] {
        if folded.contains(banned) {
            return None;
        }
    }
    let prefix = "display notification ";
    if !folded.starts_with(prefix) {
        return None;
    }
    let rest = &script[prefix.len()..];
    let (body, rest) = applescript_string(rest)?;
    let rest = rest.trim();
    let (title, rest) = if rest.is_empty() {
        ("CodeLeveler".to_string(), "")
    } else {
        let folded_rest = rest.to_ascii_lowercase();
        let title_prefix = "with title ";
        if !folded_rest.starts_with(title_prefix) {
            return None;
        }
        let (title, rest) = applescript_string(&rest[title_prefix.len()..])?;
        (title, rest.trim())
    };
    if !rest.is_empty() || title.is_empty() {
        return None;
    }
    if title.len() > MAX_NOTIFY_TITLE_BYTES || body.len() > MAX_NOTIFY_BODY_BYTES {
        return None;
    }
    if title.chars().any(|ch| ch.is_control()) || body.chars().any(|ch| ch.is_control()) {
        return None;
    }
    Some((title, body))
}

fn applescript_string(input: &str) -> Option<(String, &str)> {
    let input = input.trim_start();
    let bytes = input.as_bytes();
    if bytes.first().copied() != Some(b'"') {
        return None;
    }
    let mut out = String::new();
    let mut index = 1;
    while index < bytes.len() {
        let ch = bytes[index];
        if ch == b'\\' {
            let next = *bytes.get(index + 1)?;
            match next {
                b'\\' => out.push('\\'),
                b'"' => out.push('"'),
                _ => return None,
            }
            index += 2;
            continue;
        }
        if ch == b'"' {
            let consumed = index + 1;
            if !input.is_char_boundary(consumed) {
                return None;
            }
            return Some((out, &input[consumed..]));
        }
        let ch = input[index..].chars().next()?;
        if ch.is_control() {
            return None;
        }
        out.push(ch);
        index += ch.len_utf8();
    }
    None
}

/// True when a notify trigger repeats faster than the product allows.
pub fn notify_repeats_too_often(trigger: &ScheduleTrigger) -> bool {
    match trigger {
        ScheduleTrigger::Every { every, .. } => *every < MIN_NOTIFY_INTERVAL,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::simple_display_notification;

    #[test]
    fn a_plain_display_notification_converts() {
        let command =
            "/usr/bin/osascript -e 'display notification \"喝水\" with title \"提醒\"'";
        assert_eq!(
            simple_display_notification(command),
            Some(("提醒".into(), "喝水".into()))
        );
    }

    #[test]
    fn another_statement_or_shell_escape_does_not_convert() {
        assert!(simple_display_notification(
            "/usr/bin/osascript -e 'display notification \"喝水\" with title \"提醒\"' ; rm -rf /"
        )
        .is_none());
        assert!(simple_display_notification(
            "/usr/bin/osascript -e 'do shell script \"echo hi\"'"
        )
        .is_none());
        assert!(simple_display_notification(
            "osascript -e 'display notification \"a\" with title \"b\"' -e 'do shell script \"id\"'"
        )
        .is_none());
        assert!(simple_display_notification("bash -lc 'osascript -e display'").is_none());
    }
}
