//! A system reminder is a schedule action, not a shell command and not an
//! unattended grant. The fake gateway records what would be handed to the OS.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use leveler_client_protocol::schedule::{
    ScheduleActionWire, ScheduleDraft, SchedulePatch, ScheduleRequest, ScheduleResponse,
    ScheduleTriggerWire,
};
use leveler_schedule::{
    NotificationDelivery, NotificationGateway, NotificationPermission, NotificationReceipt,
    NotificationRequest, ScheduleManager, ScheduleStore, simple_display_notification,
};

struct FakeOs {
    submits: Mutex<Vec<NotificationRequest>>,
    cancels: Mutex<Vec<String>>,
}

impl FakeOs {
    fn submits(&self) -> Vec<NotificationRequest> {
        self.submits.lock().expect("submits").clone()
    }
}

#[async_trait]
impl NotificationGateway for FakeOs {
    async fn permission(&self) -> NotificationReceipt {
        NotificationReceipt {
            accepted: true,
            permission: NotificationPermission::Authorized,
            delivery: NotificationDelivery::Unavailable,
            identifier: String::new(),
            detail: "authorized".into(),
        }
    }

    async fn request_permission(&self) -> NotificationReceipt {
        self.permission().await
    }

    async fn submit(&self, request: NotificationRequest) -> NotificationReceipt {
        let immediate = request.deliver_at.is_none();
        self.submits.lock().expect("submits").push(request.clone());
        NotificationReceipt {
            accepted: true,
            permission: NotificationPermission::Authorized,
            delivery: if immediate {
                NotificationDelivery::Submitted
            } else {
                NotificationDelivery::OsScheduled
            },
            identifier: request.identifier,
            detail: "accepted by the test adapter".into(),
        }
    }

    async fn cancel(&self, identifier: &str) -> Result<(), String> {
        self.cancels
            .lock()
            .expect("cancels")
            .push(identifier.to_string());
        Ok(())
    }
}

struct Fixture {
    manager: ScheduleManager,
    gateway: Arc<FakeOs>,
    workspace: PathBuf,
    _tmp: tempfile::TempDir,
}

async fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let store = ScheduleStore::open(&tmp.path().join("schedules.db"))
        .await
        .unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let gateway = Arc::new(FakeOs {
        submits: Mutex::new(Vec::new()),
        cancels: Mutex::new(Vec::new()),
    });
    Fixture {
        manager: ScheduleManager::new(Arc::new(store), tmp.path().to_path_buf(), None)
            .with_notifications(gateway.clone()),
        gateway,
        workspace,
        _tmp: tmp,
    }
}

fn notify_draft(name: &str, body: &str, workspace: &std::path::Path, at: &str) -> ScheduleDraft {
    ScheduleDraft {
        name: name.into(),
        workspace: workspace.display().to_string(),
        action: ScheduleActionWire::Notify {
            title: name.into(),
            body: body.into(),
        },
        trigger: ScheduleTriggerWire::Once { at: at.into() },
        session_policy: None,
        overlap: None,
        mode: Some("assisted".into()),
        model: None,
        timeout_secs: None,
        misfire: None,
        misfire_grace_secs: None,
        grant_unattended: false,
        allow_external_side_effects: false,
        projectless: false,
    }
}

fn rfc3339_in(minutes: i64) -> String {
    (leveler_core::now() + chrono::Duration::minutes(minutes))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

#[tokio::test]
async fn a_near_reminder_is_registered_once_and_does_not_need_a_grant() {
    let fixture = fixture().await;
    let created = match fixture
        .manager
        .handle(ScheduleRequest::Create {
            draft: notify_draft("喝水", "该喝水了", &fixture.workspace, &rfc3339_in(2)),
        })
        .await
    {
        ScheduleResponse::Changed {
            schedule: Some(schedule),
            ..
        } => schedule,
        other => panic!("create must report the reminder, got {other:?}"),
    };

    assert!(!created.grant.required);
    assert!(!created.grant.requires_regrant);
    let notification = created.notification.expect("reminder facts");
    assert_eq!(notification.channel, "system");
    assert_eq!(notification.delivery, "os_scheduled");
    assert!(notification.accepted);
    assert_eq!(notification.permission, "authorized");
    assert_eq!(fixture.gateway.submits().len(), 1);
    assert!(fixture.gateway.submits()[0].deliver_at.is_some());
    assert_eq!(fixture.gateway.submits()[0].title, "喝水");
    assert_eq!(fixture.gateway.submits()[0].body, "该喝水了");

    let renamed = match fixture
        .manager
        .handle(ScheduleRequest::Update {
            id: created.id.clone(),
            expected_revision: Some(created.revision.clone()),
            patch: SchedulePatch {
                name: Some("喝水提醒".into()),
                ..SchedulePatch::default()
            },
        })
        .await
    {
        ScheduleResponse::Changed {
            schedule: Some(schedule),
            ..
        } => schedule,
        other => panic!("rename must keep the reminder, got {other:?}"),
    };
    // Saving the definition clears the stored plan first. The same occurrence
    // is registered again under the same identifier, so the OS replaces the
    // pending request instead of adding a second banner.
    assert_eq!(fixture.gateway.submits().len(), 2);
    assert_eq!(
        fixture.gateway.submits()[0].identifier,
        fixture.gateway.submits()[1].identifier
    );

    match fixture
        .manager
        .handle(ScheduleRequest::Update {
            id: renamed.id.clone(),
            expected_revision: Some(renamed.revision),
            patch: SchedulePatch {
                action: Some(ScheduleActionWire::Notify {
                    title: "喝水".into(),
                    body: "现在喝水".into(),
                }),
                ..SchedulePatch::default()
            },
        })
        .await
    {
        ScheduleResponse::Changed { .. } => {}
        other => panic!("a body change must be saved, got {other:?}"),
    }
    assert_eq!(fixture.gateway.submits().len(), 3);
    assert_eq!(fixture.gateway.submits()[2].body, "现在喝水");
    assert_eq!(
        fixture.gateway.submits()[2].identifier,
        fixture.gateway.submits()[0].identifier
    );

    match fixture
        .manager
        .handle(ScheduleRequest::TestNotification {
            id: Some(created.id.clone()),
        })
        .await
    {
        ScheduleResponse::Notification {
            accepted, delivery, ..
        } => {
            assert!(accepted);
            assert_eq!(delivery, "submitted");
        }
        other => panic!("a test notification must report the OS receipt, got {other:?}"),
    }
    assert!(fixture.gateway.submits()[3].deliver_at.is_none());
    match fixture
        .manager
        .handle(ScheduleRequest::Runs {
            definition: Some(created.id),
            limit: Some(10),
        })
        .await
    {
        ScheduleResponse::Runs { runs } => assert!(runs.is_empty(), "a test post is not a run"),
        other => panic!("expected the run history, got {other:?}"),
    }
}

#[tokio::test]
async fn a_far_reminder_stays_unregistered_and_a_grant_is_refused() {
    let fixture = fixture().await;
    let created = match fixture
        .manager
        .handle(ScheduleRequest::Create {
            draft: notify_draft("周报", "看周报", &fixture.workspace, &rfc3339_in(60 * 48)),
        })
        .await
    {
        ScheduleResponse::Changed {
            schedule: Some(schedule),
            ..
        } => schedule,
        other => panic!("a far reminder must still be stored, got {other:?}"),
    };
    let notification = created.notification.expect("reminder facts");
    assert!(!notification.accepted);
    assert_eq!(notification.delivery, "unavailable");
    assert!(fixture.gateway.submits().is_empty());
    assert!(
        notification
            .detail
            .as_deref()
            .unwrap_or("")
            .contains("15 minutes")
    );

    let mut draft = notify_draft("喝水", "喝水", &fixture.workspace, &rfc3339_in(2));
    draft.grant_unattended = true;
    match fixture
        .manager
        .handle(ScheduleRequest::Create { draft })
        .await
    {
        ScheduleResponse::Error { message } => {
            assert!(
                message.contains("does not use an unattended grant"),
                "{message}"
            );
        }
        other => panic!("a reminder must not accept an unattended grant, got {other:?}"),
    }
}

#[tokio::test]
async fn a_shell_schedule_still_requires_an_unattended_grant() {
    let fixture = fixture().await;
    let created = match fixture
        .manager
        .handle(ScheduleRequest::Create {
            draft: ScheduleDraft {
                name: "tests".into(),
                workspace: fixture.workspace.display().to_string(),
                action: ScheduleActionWire::Shell {
                    command: "echo hi".into(),
                },
                trigger: ScheduleTriggerWire::Daily {
                    time: "09:00".into(),
                    timezone: None,
                },
                session_policy: None,
                overlap: None,
                mode: Some("full_access".into()),
                model: None,
                timeout_secs: None,
                misfire: None,
                misfire_grace_secs: None,
                grant_unattended: false,
                allow_external_side_effects: false,
                projectless: false,
            },
        })
        .await
    {
        ScheduleResponse::Changed {
            schedule: Some(schedule),
            ..
        } => schedule,
        other => panic!("the shell schedule must be stored, got {other:?}"),
    };
    assert!(created.grant.required);
    assert!(created.grant.requires_regrant);
    assert!(created.notification.is_none());
    assert!(fixture.gateway.submits().is_empty());
}

#[test]
fn only_one_display_notification_can_be_converted() {
    let script = r#"display notification "该喝水了" with title "喝水""#;
    assert_eq!(
        simple_display_notification(&format!("/usr/bin/osascript -e '{script}'")),
        Some(("喝水".into(), "该喝水了".into()))
    );
    assert!(simple_display_notification("osascript -e 'do shell script \"rm -rf /\"'").is_none());
    assert!(simple_display_notification("bash -lc 'echo hi'").is_none());
}
