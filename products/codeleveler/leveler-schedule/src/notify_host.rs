//! The operating-system notification adapter.
//!
//! Desktop, TUI and the OS wakeup all use this adapter. None of them posts a
//! banner itself. The installed helper app owns the OS identity; this module
//! maps the notification domain onto its JSON protocol.

use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;

use crate::{
    NotificationDelivery, NotificationGateway, NotificationPermission, NotificationReceipt,
    NotificationRequest,
};

const CALL_TIMEOUT: Duration = Duration::from_secs(30);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);

/// The adapter production installs. Tests build their own gateway.
pub fn platform_gateway() -> std::sync::Arc<dyn NotificationGateway> {
    std::sync::Arc::new(ProcessGateway)
}

struct ProcessGateway;

#[async_trait]
impl NotificationGateway for ProcessGateway {
    async fn permission(&self) -> NotificationReceipt {
        self.call("permission", None, None, None, None, CALL_TIMEOUT)
            .await
    }

    async fn request_permission(&self) -> NotificationReceipt {
        self.call("request", None, None, None, None, REQUEST_TIMEOUT)
            .await
    }

    async fn submit(&self, request: NotificationRequest) -> NotificationReceipt {
        let op = if request.deliver_at.is_some() {
            "schedule"
        } else {
            "deliver"
        };
        let at = request
            .deliver_at
            .map(|when| when.timestamp_millis() as f64 / 1000.0);
        self.call(
            op,
            Some(request.identifier),
            Some(request.title),
            Some(request.body),
            at,
            CALL_TIMEOUT,
        )
        .await
    }

    async fn cancel(&self, identifier: &str) -> Result<(), String> {
        let receipt = self
            .raw(
                "cancel",
                Some(identifier.to_string()),
                None,
                None,
                None,
                CALL_TIMEOUT,
            )
            .await?;
        if receipt.ok {
            Ok(())
        } else if receipt.detail.is_empty() {
            Err("the system did not cancel the notification".to_string())
        } else {
            Err(receipt.detail)
        }
    }
}

impl ProcessGateway {
    async fn call(
        &self,
        op: &str,
        id: Option<String>,
        title: Option<String>,
        body: Option<String>,
        at: Option<f64>,
        timeout: Duration,
    ) -> NotificationReceipt {
        match self.raw(op, id, title, body, at, timeout).await {
            Ok(receipt) => receipt.into_domain(),
            Err(detail) => NotificationReceipt::unavailable(detail),
        }
    }

    async fn raw(
        &self,
        op: &str,
        id: Option<String>,
        title: Option<String>,
        body: Option<String>,
        at: Option<f64>,
        timeout: Duration,
    ) -> Result<HelperReceipt, String> {
        let payload = leveler_os_helper::notification_payload(
            op,
            id.as_deref(),
            title.as_deref(),
            body.as_deref(),
            at,
        );
        let response = leveler_os_helper::exchange(payload, timeout).await?;
        serde_json::from_value(response).map_err(|error| {
            format!("the OS helper returned a result this process could not read: {error}")
        })
    }
}

#[derive(Debug, Deserialize)]
struct HelperReceipt {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    permission: String,
    #[serde(default)]
    delivery: String,
    #[serde(default)]
    accepted: bool,
    #[serde(default)]
    identifier: String,
    #[serde(default)]
    detail: String,
}

impl HelperReceipt {
    fn into_domain(self) -> NotificationReceipt {
        let permission = if self.permission.is_empty() {
            NotificationPermission::Unknown
        } else {
            NotificationPermission::parse(&self.permission)
        };
        let delivery = NotificationDelivery::parse(&self.delivery);
        NotificationReceipt {
            accepted: self.ok && self.accepted && delivery != NotificationDelivery::Unavailable,
            permission,
            delivery: if self.ok && self.accepted {
                delivery
            } else {
                NotificationDelivery::Unavailable
            },
            identifier: self.identifier,
            detail: self.detail,
        }
    }
}
