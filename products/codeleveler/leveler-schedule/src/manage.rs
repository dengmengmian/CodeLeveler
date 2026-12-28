//! Structured schedule management shared by every product surface.
//!
//! The store remains the only authority for definitions, occurrences, runs and
//! grants. This module resolves a wire [`ScheduleRequest`] against that
//! authority and projects the result into the protocol's view types; it never
//! keeps a second list, parses human CLI output, or runs the scheduler itself.
//! A `RunNow` request only creates the explicit slot the existing dispatcher
//! claims; [`ScheduleManager::run_now_occurrence`] additionally returns that
//! slot's identity so an in-process surface can ask a dispatcher to claim
//! exactly it, never an unrelated due slot.
//!
//! Timezone rules are real IANA zones: a calendar trigger that omits one uses
//! the host's current wall-clock zone, never a UTC assumption.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use leveler_client_protocol::schedule::{
    ConvertibleNotification, ScheduleActionWire, ScheduleCheck, ScheduleDraft, ScheduleEmailView,
    ScheduleFilter, ScheduleGrantView, ScheduleNotificationView, SchedulePatch, ScheduleRequest,
    ScheduleResponse, ScheduleRunView, ScheduleStatusView, ScheduleTriggerWire, ScheduleUsageView,
    ScheduleView, ScheduleWakeView, ScheduleWakeupView,
};
use leveler_client_protocol::{ModelRef, PermissionProfile};

use crate::notify::{NotificationGateway, NotificationPermission, sync_notification};
use crate::{
    DefinitionUpdate, EmailAction, LocalTime, MisfirePolicy, NewScheduleDefinition,
    NotificationPlan, Occurrence, OccurrenceId, OverlapPolicy, RunState, ScheduleAction,
    ScheduleDefinition, ScheduleError, ScheduleId, ScheduleRun, ScheduleStore, ScheduleTrigger,
    SessionPolicy, UnattendedRequest, WeekdaySet, host_timezone, parse_cron, parse_timezone,
    simple_display_notification, wakeup,
};

/// Longest identifier accepted from a client. Generated ids are UUIDs; the
/// bound keeps a malformed request from reaching storage as an unbounded key.
const MAX_ID_BYTES: usize = 128;
const DEFAULT_RUN_LIMIT: u32 = 50;
const MAX_RUN_LIMIT: u32 = 500;
const DEFAULT_TIMEOUT_SECS: u64 = 600;
const DEFAULT_MISFIRE_GRACE_SECS: u64 = 300;

/// The management surface over one schedule database.
#[derive(Clone)]
pub struct ScheduleManager {
    store: Arc<ScheduleStore>,
    home: PathBuf,
    /// The config directory the invoking process actually uses. The OS job
    /// does not inherit a shell, so it must travel with the registration when
    /// one was named. `None` keeps the dispatcher's per-workspace default.
    config_dir: Option<PathBuf>,
    /// System-notification adapter. `None` in tests that do not exercise
    /// delivery; a reminder is then stored and reported as not accepted.
    notifications: Option<Arc<dyn NotificationGateway>>,
    /// Whether creating or resuming an enabled schedule also registers the
    /// per-user OS wakeup. Production turns this on: a schedule that cannot
    /// wake the machine is a promise the product cannot keep. Tests leave it
    /// off so they never write a launchd job or a Task Scheduler record.
    auto_wakeup: bool,
}

impl ScheduleManager {
    /// Open the user-global schedule database for `home`.
    pub async fn open(
        home: &leveler_core::LevelerHome,
        config_dir: Option<PathBuf>,
    ) -> Result<Self, ScheduleError> {
        let store = ScheduleStore::open(&home.schedules_database()).await?;
        Ok(
            Self::new(Arc::new(store), home.root().to_path_buf(), config_dir)
                .with_notifications(crate::notify_host::platform_gateway()),
        )
    }

    pub fn new(store: Arc<ScheduleStore>, home: PathBuf, config_dir: Option<PathBuf>) -> Self {
        Self {
            store,
            home,
            config_dir,
            notifications: None,
            auto_wakeup: false,
        }
    }

    /// Install the adapter Desktop, TUI and the CLI all share.
    pub fn with_notifications(mut self, gateway: Arc<dyn NotificationGateway>) -> Self {
        self.notifications = Some(gateway);
        self
    }

    /// Register the OS wakeup when an enabled schedule is created or resumed.
    pub fn with_auto_wakeup(mut self, enabled: bool) -> Self {
        self.auto_wakeup = enabled;
        self
    }

    pub fn store(&self) -> &Arc<ScheduleStore> {
        &self.store
    }

    /// Resolve one request. Domain failures become a structured `Error`
    /// response so every client renders the same fact instead of inventing a
    /// local fallback.
    pub async fn handle(&self, request: ScheduleRequest) -> ScheduleResponse {
        match self.dispatch(request).await {
            Ok(response) => response,
            Err(error) => ScheduleResponse::Error {
                message: error.to_string(),
            },
        }
    }

    async fn dispatch(&self, request: ScheduleRequest) -> Result<ScheduleResponse, ScheduleError> {
        match request {
            ScheduleRequest::List { filter } => self.list(filter).await,
            ScheduleRequest::Show { id } => self.show(&id).await,
            ScheduleRequest::Create { draft } => self.create(draft).await,
            ScheduleRequest::Update {
                id,
                expected_revision,
                patch,
            } => self.update(&id, expected_revision.as_deref(), patch).await,
            ScheduleRequest::Pause { id } => self.set_enabled(&id, false).await,
            ScheduleRequest::Resume { id } => self.set_enabled(&id, true).await,
            ScheduleRequest::RunNow { id } => self.run_now(&id).await,
            ScheduleRequest::Cancel { id } => self.cancel(&id).await,
            ScheduleRequest::Remove { id } => self.remove(&id).await,
            ScheduleRequest::Runs { definition, limit } => {
                self.runs(definition.as_deref(), limit).await
            }
            ScheduleRequest::Grant {
                id,
                allow_external_side_effects,
            } => self.grant(&id, allow_external_side_effects).await,
            ScheduleRequest::RevokeGrant { id } => self.revoke_grant(&id).await,
            ScheduleRequest::Status => self.status().await,
            ScheduleRequest::WakeupEnable => self.wakeup_enable().await,
            ScheduleRequest::WakeupDisable => self.wakeup_disable().await,
            ScheduleRequest::WakeupDoctor => self.wakeup_doctor().await,
            ScheduleRequest::TestNotification { id } => self.test_notification(id).await,
            ScheduleRequest::RequestNotificationPermission => {
                self.request_notification_permission().await
            }
            ScheduleRequest::NotificationPermission => self.notification_permission().await,
            ScheduleRequest::ConvertToNotification {
                id,
                expected_revision,
            } => {
                self.convert_to_notification(&id, expected_revision.as_deref())
                    .await
            }
            // Preflight needs the host's live mail capability, which the
            // schedule store does not own. The runtime intercepts this request
            // before it reaches the manager; a direct caller gets a clear
            // refusal instead of a fabricated answer.
            ScheduleRequest::EmailAuthorize { id, from, provider } => {
                self.authorize_email(&id, &from, &provider).await
            }
            ScheduleRequest::EmailPreflight { .. } => Err(ScheduleError::Invalid(
                "email preflight is answered by the runtime, not the schedule store".into(),
            )),
        }
    }

    async fn list(
        &self,
        filter: Option<ScheduleFilter>,
    ) -> Result<ScheduleResponse, ScheduleError> {
        let definitions = self.store.definitions().await?;
        let latest = self.store.latest_run_per_definition().await?;
        let next = self.store.next_pending_occurrences().await?;
        let active = self.store.active_run_counts().await?;
        let live = self.live_notification_permission(&definitions).await;
        let mut schedules = Vec::with_capacity(definitions.len());
        for definition in &definitions {
            let run = latest.iter().find(|run| run.definition_id == definition.id);
            let occurrence = next
                .iter()
                .find(|occurrence| occurrence.definition_id == definition.id);
            let running = active.get(&definition.id).copied().unwrap_or(0) > 0;
            let plan = self.store.notification_plan(&definition.id).await?;
            schedules.push(project(
                definition,
                run,
                running,
                occurrence,
                plan.as_ref(),
                live.as_deref(),
            )?);
        }
        if let Some(filter) = filter {
            schedules.retain(|schedule| matches_filter(filter, schedule));
        }
        Ok(ScheduleResponse::List { schedules })
    }

    async fn show(&self, id: &str) -> Result<ScheduleResponse, ScheduleError> {
        let id = parse_id(id)?;
        let definition = self.load(&id).await?;
        Ok(ScheduleResponse::Show {
            schedule: self.view(&definition).await?,
        })
    }

    async fn create(&self, draft: ScheduleDraft) -> Result<ScheduleResponse, ScheduleError> {
        if draft.name.trim().is_empty() {
            return Err(ScheduleError::Invalid("the schedule name is empty".into()));
        }
        if !draft.projectless && draft.workspace.trim().is_empty() {
            return Err(ScheduleError::Invalid(
                "the schedule workspace is empty; choose a project directory or target the no-project runtime explicitly"
                    .into(),
            ));
        }
        if draft.workspace.len() > 4096 {
            return Err(ScheduleError::Invalid(
                "the schedule workspace path is too long".into(),
            ));
        }
        if draft.allow_external_side_effects && !draft.grant_unattended {
            return Err(ScheduleError::Invalid(
                "external side effects may only be authorized together with an unattended grant"
                    .into(),
            ));
        }
        let action = action_from_wire(draft.action)?;
        if matches!(action, ScheduleAction::Notify { .. }) && draft.grant_unattended {
            return Err(ScheduleError::Invalid(
                "a system reminder does not use an unattended grant".into(),
            ));
        }
        let model = match draft.model.as_deref() {
            Some(raw) => parse_model(raw)?,
            None => None,
        };
        let definition = self
            .store
            .create_definition(NewScheduleDefinition {
                name: draft.name,
                permission_contract: leveler_client_protocol::PermissionContract::V2,
                workspace: if draft.projectless {
                    None
                } else {
                    Some(PathBuf::from(draft.workspace))
                },
                action,
                trigger: trigger_from_wire(draft.trigger)?,
                session_policy: draft
                    .session_policy
                    .as_deref()
                    .map(parse_session_policy)
                    .transpose()?
                    .unwrap_or(SessionPolicy::Continue),
                overlap: draft
                    .overlap
                    .as_deref()
                    .map(parse_overlap)
                    .transpose()?
                    .unwrap_or(OverlapPolicy::SkipIfRunning),
                mode: draft
                    .mode
                    .as_deref()
                    .map(parse_mode)
                    .transpose()?
                    .unwrap_or(PermissionProfile::Assisted),
                model,
                timeout: Duration::from_secs(draft.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS)),
                misfire: draft
                    .misfire
                    .as_deref()
                    .map(parse_misfire)
                    .transpose()?
                    .unwrap_or(MisfirePolicy::Skip),
                misfire_grace: Duration::from_secs(
                    draft
                        .misfire_grace_secs
                        .unwrap_or(DEFAULT_MISFIRE_GRACE_SECS),
                ),
                unattended: draft.grant_unattended.then_some(UnattendedRequest {
                    allow_external_side_effects: draft.allow_external_side_effects,
                }),
            })
            .await?;
        self.publish(&definition).await?;
        Ok(ScheduleResponse::Changed {
            schedule: Some(self.view(&definition).await?),
            message: "schedule created".into(),
        })
    }

    async fn update(
        &self,
        id: &str,
        expected_revision: Option<&str>,
        patch: SchedulePatch,
    ) -> Result<ScheduleResponse, ScheduleError> {
        let id = parse_id(id)?;
        let existing = self.load(&id).await?;
        let expected = match expected_revision {
            Some(raw) => Some(parse_revision(raw)?),
            None => None,
        };
        let action = match patch.action {
            Some(action) => action_from_wire(action)?,
            None => existing.action.clone(),
        };
        let trigger = match patch.trigger {
            Some(trigger) => trigger_from_wire(trigger)?,
            None => existing.trigger.clone(),
        };
        let model = match patch.model.as_deref() {
            Some("") => None,
            Some(raw) => parse_model(raw)?,
            None => existing.model.clone(),
        };
        let update = DefinitionUpdate {
            name: patch.name.unwrap_or_else(|| existing.name.clone()),
            permission_contract: existing.permission_contract,
            workspace: match (patch.projectless, patch.workspace) {
                (Some(true), _) => None,
                (Some(false) | None, Some(workspace)) => {
                    if workspace.trim().is_empty() {
                        existing.workspace.clone()
                    } else {
                        Some(PathBuf::from(workspace))
                    }
                }
                (Some(false), None) => Some(existing.workspace.clone().ok_or_else(|| {
                    ScheduleError::Invalid(
                        "switching a projectless schedule to project mode needs a workspace".into(),
                    )
                })?),
                (None, None) => existing.workspace.clone(),
            },
            action,
            trigger,
            session_policy: patch
                .session_policy
                .as_deref()
                .map(parse_session_policy)
                .transpose()?
                .unwrap_or(existing.session_policy),
            overlap: patch
                .overlap
                .as_deref()
                .map(parse_overlap)
                .transpose()?
                .unwrap_or(existing.overlap),
            mode: patch
                .mode
                .as_deref()
                .map(parse_mode)
                .transpose()?
                .unwrap_or(existing.mode),
            model,
            timeout: Duration::from_secs(patch.timeout_secs.unwrap_or(existing.timeout.as_secs())),
            misfire: patch
                .misfire
                .as_deref()
                .map(parse_misfire)
                .transpose()?
                .unwrap_or(existing.misfire),
            misfire_grace: Duration::from_secs(
                patch
                    .misfire_grace_secs
                    .unwrap_or(existing.misfire_grace.as_secs()),
            ),
            // A grant is kept only while it still covers the new declaration;
            // the store drops it otherwise rather than widening it.
            grant: None,
        };
        let definition = self.store.update_definition(&id, update, expected).await?;
        self.publish(&definition).await?;
        Ok(ScheduleResponse::Changed {
            schedule: Some(self.view(&definition).await?),
            message: "schedule updated".into(),
        })
    }

    async fn set_enabled(
        &self,
        id: &str,
        enabled: bool,
    ) -> Result<ScheduleResponse, ScheduleError> {
        let id = parse_id(id)?;
        let definition = self.load(&id).await?;
        if definition.enabled != enabled {
            self.store.set_enabled(&id, enabled).await?;
        }
        let definition = self.load(&id).await?;
        self.publish(&definition).await?;
        Ok(ScheduleResponse::Changed {
            schedule: Some(self.view(&definition).await?),
            message: if enabled {
                "schedule resumed; future slots are claimable again".into()
            } else {
                "schedule paused; an active run is not stopped by pausing".into()
            },
        })
    }

    async fn run_now(&self, id: &str) -> Result<ScheduleResponse, ScheduleError> {
        Ok(self.run_now_occurrence(id).await?.0)
    }

    /// Queue one explicit run-now slot and return its identity.
    ///
    /// The response is the same one every client receives. The identity is for
    /// an in-process caller that immediately starts a dispatcher: passing it
    /// back makes the manual path claim exactly this slot instead of letting a
    /// generic pass consume an unrelated overdue occurrence first.
    pub async fn run_now_occurrence(
        &self,
        id: &str,
    ) -> Result<(ScheduleResponse, OccurrenceId), ScheduleError> {
        let id = parse_id(id)?;
        let definition = self.load(&id).await?;
        let occurrence = self.store.create_run_now(&definition).await?;
        Ok((
            ScheduleResponse::Changed {
                schedule: Some(self.view(&definition).await?),
                message: format!(
                    "run-now slot {} queued at {}; the existing dispatcher executes it",
                    occurrence.id,
                    render_time(occurrence.scheduled_for)
                ),
            },
            occurrence.id,
        ))
    }

    async fn cancel(&self, id: &str) -> Result<ScheduleResponse, ScheduleError> {
        let id = parse_id(id)?;
        let definition = self.load(&id).await?;
        let runs = self.store.request_cancel_definition(&id).await?;
        Ok(ScheduleResponse::Changed {
            schedule: Some(self.view(&definition).await?),
            message: if runs.is_empty() {
                "the schedule has no active run".into()
            } else {
                format!(
                    "cancellation requested for {} active run(s); the terminal fact is recorded \
                     only after the runtime reports it",
                    runs.len()
                )
            },
        })
    }

    async fn remove(&self, id: &str) -> Result<ScheduleResponse, ScheduleError> {
        let id = parse_id(id)?;
        let definition = self.load(&id).await?;
        if let Some(plan) = self.store.notification_plan(&id).await?
            && !plan.identifier.is_empty()
            && let Some(gateway) = &self.notifications
        {
            gateway.cancel(&plan.identifier).await.map_err(|error| {
                ScheduleError::Invalid(format!(
                    "could not cancel the system notification before deleting the schedule: {error}"
                ))
            })?;
        }
        if !self.store.remove_definition(&definition.id).await? {
            return Err(ScheduleError::NotFound(id));
        }
        Ok(ScheduleResponse::Removed { id: id.to_string() })
    }

    async fn runs(
        &self,
        definition: Option<&str>,
        limit: Option<u32>,
    ) -> Result<ScheduleResponse, ScheduleError> {
        let definition = definition.map(parse_id).transpose()?;
        if let Some(id) = &definition {
            self.load(id).await?;
        }
        let limit = limit.unwrap_or(DEFAULT_RUN_LIMIT).clamp(1, MAX_RUN_LIMIT) as usize;
        let runs = self.store.runs(definition.as_ref(), limit).await?;
        Ok(ScheduleResponse::Runs {
            runs: runs.iter().map(run_view).collect(),
        })
    }

    async fn grant(
        &self,
        id: &str,
        allow_external_side_effects: bool,
    ) -> Result<ScheduleResponse, ScheduleError> {
        let id = parse_id(id)?;
        let definition = self.load(&id).await?;
        if !definition.action.kind().requires_unattended_grant() {
            return Err(ScheduleError::Invalid(
                "a system reminder does not use an unattended grant".into(),
            ));
        }
        if let ScheduleAction::Email(email) = &definition.action {
            if email.from.is_empty() {
                return Err(ScheduleError::Invalid(
                    "this email has no sender account; choose one before authorizing it".into(),
                ));
            }
            if email.provider.is_empty() {
                return Err(ScheduleError::Invalid(
                    "this email has no provider identity; re-check the mail configuration                      before authorizing it"
                        .into(),
                ));
            }
        }
        let update = DefinitionUpdate {
            name: definition.name.clone(),
            permission_contract: definition.permission_contract,
            workspace: definition.workspace.clone(),
            action: definition.action.clone(),
            trigger: definition.trigger.clone(),
            session_policy: definition.session_policy,
            overlap: definition.overlap,
            mode: definition.mode,
            model: definition.model.clone(),
            timeout: definition.timeout,
            misfire: definition.misfire,
            misfire_grace: definition.misfire_grace,
            grant: Some(UnattendedRequest {
                allow_external_side_effects,
            }),
        };
        let definition = self
            .store
            .update_definition(&id, update, Some(definition.updated_at))
            .await?;
        Ok(ScheduleResponse::Changed {
            schedule: Some(self.view(&definition).await?),
            message: if allow_external_side_effects {
                "unattended grant issued, including actions with external side effects".into()
            } else {
                "unattended grant issued for actions without external side effects".into()
            },
        })
    }

    /// Pick the sender and issue the grant in one store update. The grant is
    /// bound to the updated action fingerprint, so it covers exactly the
    /// message the user approved and nothing later.
    async fn authorize_email(
        &self,
        id: &str,
        from: &str,
        provider: &str,
    ) -> Result<ScheduleResponse, ScheduleError> {
        let id = parse_id(id)?;
        let definition = self.load(&id).await?;
        let ScheduleAction::Email(email) = &definition.action else {
            return Err(ScheduleError::Invalid(
                "only a timed email can authorize a sender this way".into(),
            ));
        };
        if from.trim().is_empty() {
            return Err(ScheduleError::Invalid("the sender account is empty".into()));
        }
        let mut email = email.clone();
        email.from = from.trim().to_string();
        if !provider.trim().is_empty() {
            email.provider = provider.trim().to_string();
        }
        if email.provider.is_empty() {
            return Err(ScheduleError::Invalid(
                "this email has no provider identity; re-check the mail configuration".into(),
            ));
        }
        email.validate()?;
        let update = DefinitionUpdate {
            name: definition.name.clone(),
            permission_contract: definition.permission_contract,
            workspace: definition.workspace.clone(),
            action: ScheduleAction::Email(email),
            trigger: definition.trigger.clone(),
            session_policy: definition.session_policy,
            overlap: definition.overlap,
            mode: definition.mode,
            model: definition.model.clone(),
            timeout: definition.timeout,
            misfire: definition.misfire,
            misfire_grace: definition.misfire_grace,
            grant: Some(UnattendedRequest {
                allow_external_side_effects: true,
            }),
        };
        let definition = self
            .store
            .update_definition(&id, update, Some(definition.updated_at))
            .await?;
        Ok(ScheduleResponse::Changed {
            schedule: Some(self.view(&definition).await?),
            message: "sender chosen and this exact email authorized".into(),
        })
    }

    async fn revoke_grant(&self, id: &str) -> Result<ScheduleResponse, ScheduleError> {
        let id = parse_id(id)?;
        let revoked = self.store.revoke_unattended(&id).await?;
        let definition = self.load(&id).await?;
        Ok(ScheduleResponse::Changed {
            schedule: Some(self.view(&definition).await?),
            message: if revoked {
                "unattended grant revoked; the next unattended run needs a new authorization".into()
            } else {
                "the schedule had no persisted unattended grant".into()
            },
        })
    }

    async fn status(&self) -> Result<ScheduleResponse, ScheduleError> {
        let definitions = self.store.definitions().await?;
        let active = self.store.active_run_counts().await?;
        let next = self.store.next_due().await?;
        let overdue = self.store.overdue_pending(leveler_core::now()).await?;
        let last_os_wake = self.store.last_os_wake().await?;
        let enabled = definitions.iter().filter(|item| item.enabled).count();
        Ok(ScheduleResponse::Status {
            status: ScheduleStatusView {
                wakeup: self.wakeup_view().await,
                definitions: definitions.len(),
                enabled,
                paused: definitions.len() - enabled,
                running: active.values().sum(),
                next_occurrence: next.map(render_time),
                overdue_pending: overdue,
                last_os_wake: last_os_wake.as_ref().map(wake_view),
            },
        })
    }

    async fn wakeup_enable(&self) -> Result<ScheduleResponse, ScheduleError> {
        let spec = self.wakeup_spec()?;
        wakeup::enable(&spec)
            .await
            .map_err(|error| ScheduleError::Invalid(error.to_string()))?;
        self.status().await
    }

    async fn wakeup_disable(&self) -> Result<ScheduleResponse, ScheduleError> {
        wakeup::disable(&self.home)
            .await
            .map_err(|error| ScheduleError::Invalid(error.to_string()))?;
        self.status().await
    }

    async fn wakeup_doctor(&self) -> Result<ScheduleResponse, ScheduleError> {
        let status = wakeup::status(&self.home)
            .await
            .map_err(|error| ScheduleError::Invalid(error.to_string()))?;
        let spec = self.wakeup_spec().ok();
        let definitions = self.store.definitions().await?;
        let overdue = self.store.overdue_pending(leveler_core::now()).await?;
        let last_os_wake = self.store.last_os_wake().await?;
        let (healthy, checks) = doctor_checks(
            &status,
            spec.as_ref(),
            definitions.len(),
            overdue,
            last_os_wake.as_ref(),
        );
        Ok(ScheduleResponse::Doctor { healthy, checks })
    }

    async fn load(&self, id: &ScheduleId) -> Result<ScheduleDefinition, ScheduleError> {
        self.store
            .definition(id)
            .await?
            .ok_or_else(|| ScheduleError::NotFound(id.clone()))
    }

    async fn view(&self, definition: &ScheduleDefinition) -> Result<ScheduleView, ScheduleError> {
        let run = self
            .store
            .runs(Some(&definition.id), 1)
            .await?
            .into_iter()
            .next();
        let active = self.store.active_run_count(&definition.id).await?;
        let occurrence = self.store.next_pending_occurrence(&definition.id).await?;
        let plan = self.store.notification_plan(&definition.id).await?;
        let live = self
            .live_notification_permission(std::slice::from_ref(definition))
            .await;
        project(
            definition,
            run.as_ref(),
            active > 0,
            occurrence.as_ref(),
            plan.as_ref(),
            live.as_deref(),
        )
    }

    async fn live_notification_permission(
        &self,
        definitions: &[ScheduleDefinition],
    ) -> Option<String> {
        if !definitions
            .iter()
            .any(|definition| matches!(definition.action, ScheduleAction::Notify { .. }))
        {
            return None;
        }
        let gateway = self.notifications.as_ref()?;
        Some(gateway.permission().await.permission.as_str().to_string())
    }

    async fn publish(&self, definition: &ScheduleDefinition) -> Result<(), ScheduleError> {
        sync_notification(
            &self.store,
            self.notifications
                .as_deref()
                .map(|gateway| gateway as &dyn NotificationGateway),
            definition,
        )
        .await?;
        self.ensure_wakeup(definition).await;
        Ok(())
    }

    /// A schedule the user enabled must be reachable after every client
    /// exits. Registration failure is logged, not turned into a create
    /// failure: the definition exists, the status page shows the missing
    /// registration, and the user can retry it explicitly.
    async fn ensure_wakeup(&self, definition: &ScheduleDefinition) {
        if !self.auto_wakeup || !definition.enabled {
            return;
        }
        let spec = match self.wakeup_spec() {
            Ok(spec) => spec,
            Err(error) => {
                tracing::warn!(%error, "could not build the OS wakeup registration");
                return;
            }
        };
        match wakeup::status(&self.home).await {
            Ok(status) if status.loaded => return,
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, "could not read the OS wakeup registration");
            }
        }
        if let Err(error) = wakeup::enable(&spec).await {
            tracing::warn!(%error, "could not register the OS wakeup for an enabled schedule");
        }
    }

    async fn notification_result(&self, receipt: crate::NotificationReceipt) -> ScheduleResponse {
        ScheduleResponse::Notification {
            permission: receipt.permission.as_str().to_string(),
            accepted: receipt.accepted,
            delivery: receipt.delivery.as_str().to_string(),
            identifier: receipt.identifier,
            detail: receipt.detail,
        }
    }

    async fn test_notification(
        &self,
        id: Option<String>,
    ) -> Result<ScheduleResponse, ScheduleError> {
        let (title, body) = match id {
            Some(id) => {
                let definition = self.load(&parse_id(&id)?).await?;
                match definition.action {
                    ScheduleAction::Notify { title, body } => (title, body),
                    _ => {
                        return Err(ScheduleError::Invalid(
                            "only a system reminder can send a test notification".into(),
                        ));
                    }
                }
            }
            None => ("CodeLeveler".to_string(), "测试通知".to_string()),
        };
        let Some(gateway) = &self.notifications else {
            return Ok(self
                .notification_result(crate::NotificationReceipt::unavailable(
                    "this process has no system notification adapter",
                ))
                .await);
        };
        let receipt = gateway
            .submit(crate::NotificationRequest {
                identifier: format!("leveler-notify-test-{}", leveler_core::new_uuid_string()),
                title,
                body,
                deliver_at: None,
            })
            .await;
        Ok(self.notification_result(receipt).await)
    }

    async fn request_notification_permission(&self) -> Result<ScheduleResponse, ScheduleError> {
        let Some(gateway) = &self.notifications else {
            return Ok(self
                .notification_result(crate::NotificationReceipt::unavailable(
                    "this process has no system notification adapter",
                ))
                .await);
        };
        Ok(self
            .notification_result(gateway.request_permission().await)
            .await)
    }

    async fn notification_permission(&self) -> Result<ScheduleResponse, ScheduleError> {
        let Some(gateway) = &self.notifications else {
            return Ok(self
                .notification_result(crate::NotificationReceipt::unavailable(
                    "this process has no system notification adapter",
                ))
                .await);
        };
        Ok(self.notification_result(gateway.permission().await).await)
    }

    async fn convert_to_notification(
        &self,
        id: &str,
        expected_revision: Option<&str>,
    ) -> Result<ScheduleResponse, ScheduleError> {
        let id = parse_id(id)?;
        let existing = self.load(&id).await?;
        let ScheduleAction::Shell { command } = &existing.action else {
            return Err(ScheduleError::Invalid(
                "only a shell schedule can be converted to a system reminder".into(),
            ));
        };
        let Some((title, body)) = simple_display_notification(command) else {
            return Err(ScheduleError::Invalid(
                "this command is not a single display notification, so it was left unchanged"
                    .into(),
            ));
        };
        let expected = match expected_revision {
            Some(raw) => Some(parse_revision(raw)?),
            None => None,
        };
        let definition = self
            .store
            .update_definition(
                &id,
                DefinitionUpdate {
                    name: existing.name.clone(),
                    permission_contract: existing.permission_contract,
                    workspace: existing.workspace.clone(),
                    action: ScheduleAction::Notify { title, body },
                    trigger: existing.trigger.clone(),
                    session_policy: existing.session_policy,
                    overlap: existing.overlap,
                    mode: existing.mode,
                    model: existing.model.clone(),
                    timeout: existing.timeout,
                    misfire: existing.misfire,
                    misfire_grace: existing.misfire_grace,
                    grant: None,
                },
                expected,
            )
            .await?;
        self.publish(&definition).await?;
        Ok(ScheduleResponse::Changed {
            schedule: Some(self.view(&definition).await?),
            message: "converted to a system reminder".into(),
        })
    }

    fn wakeup_spec(&self) -> Result<wakeup::WakeupSpec, ScheduleError> {
        let executable = wakeup::preferred_executable()
            .map_err(|error| ScheduleError::Invalid(error.to_string()))?;
        Ok(wakeup::WakeupSpec::standard(
            self.home.clone(),
            executable,
            self.config_dir.as_deref(),
            leveler_core::environment(),
        ))
    }

    async fn wakeup_view(&self) -> ScheduleWakeupView {
        match wakeup::status(&self.home).await {
            Ok(status) => wakeup_view(&status),
            Err(error) => ScheduleWakeupView {
                backend: wakeup::backend_name().to_string(),
                supported: wakeup::is_supported(),
                label: wakeup::label_for(&self.home),
                registered: false,
                loaded: false,
                registration_path: None,
                last_exit_code: None,
                run_count: None,
                detail: Some(format!("could not read the OS registration: {error}")),
                interval_secs: None,
            },
        }
    }
}

fn project(
    definition: &ScheduleDefinition,
    run: Option<&ScheduleRun>,
    running: bool,
    next: Option<&Occurrence>,
    plan: Option<&NotificationPlan>,
    live_permission: Option<&str>,
) -> Result<ScheduleView, ScheduleError> {
    let grant = grant_view(definition);
    let notification = notification_view(definition, plan, live_permission);
    let attention_reason = if matches!(definition.action, ScheduleAction::Notify { .. }) {
        notify_attention(run, notification.as_ref())
    } else if let ScheduleAction::Email(email) = &definition.action
        && email.from.is_empty()
    {
        Some("选择发件账号后才能授权这封定时邮件".to_string())
    } else {
        match run.map(|run| run.state) {
            Some(RunState::WaitingApproval) => {
                Some("the last run stopped because an unattended approval is missing".to_string())
            }
            Some(RunState::Blocked) => Some(
                run.and_then(|run| run.error.clone())
                    .unwrap_or_else(|| "the last run was blocked".into()),
            ),
            Some(RunState::Unknown) => {
                Some("the last run's result could not be confirmed".to_string())
            }
            Some(RunState::Failed) => Some(
                run.and_then(|run| run.error.clone())
                    .unwrap_or_else(|| "the last run failed".into()),
            ),
            _ if grant.requires_regrant && !grant.granted => Some(
                "unattended execution is not authorized; the next run needs a grant".to_string(),
            ),
            _ if grant.requires_regrant => {
                Some("the stored unattended grant no longer matches this schedule".to_string())
            }
            _ => None,
        }
    };
    Ok(ScheduleView {
        id: definition.id.to_string(),
        name: definition.name.clone(),
        description: describe(&definition.action),
        action_kind: definition.action.kind().as_str().to_string(),
        action: action_wire(&definition.action)?,
        workspace: definition
            .workspace
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_default(),
        projectless: definition.workspace.is_none(),
        trigger: trigger_wire(&definition.trigger),
        trigger_text: definition.trigger.describe(),
        timezone: definition
            .trigger
            .timezone()
            .map(|timezone| timezone.to_string()),
        enabled: definition.enabled,
        running,
        run_state: run.map(|run| run.state.as_str().to_string()),
        next_run_at: next.map(|occurrence| render_time(occurrence.scheduled_for)),
        last_run: run.map(run_view),
        needs_attention: attention_reason.is_some(),
        attention_reason,
        session_policy: definition.session_policy.as_str().to_string(),
        overlap: definition.overlap.as_str().to_string(),
        mode: definition.mode.as_str().to_string(),
        model: definition.model.as_ref().map(ModelRef::to_string),
        timeout_secs: definition.timeout.as_secs(),
        misfire: definition.misfire.as_str().to_string(),
        misfire_grace_secs: definition.misfire_grace.as_secs(),
        session_id: definition.session_id.as_ref().map(ToString::to_string),
        grant,
        created_at: render_time(definition.created_at),
        revision: render_time(definition.updated_at),
        notification,
        convertible_notification: convertible_notification(&definition.action),
        email: email_view(definition, run),
    })
}

fn email_view(
    definition: &ScheduleDefinition,
    run: Option<&ScheduleRun>,
) -> Option<ScheduleEmailView> {
    let ScheduleAction::Email(email) = &definition.action else {
        return None;
    };
    Some(ScheduleEmailView {
        from: email.from.clone(),
        provider: email.provider.clone(),
        to: email.to.clone(),
        subject: email.subject.clone(),
        body: email.body.clone(),
        needs_account: email.from.is_empty(),
        sent_state: run.and_then(|run| run.native_sent_state.clone()),
        delivery_state: run.and_then(|run| run.native_delivery_state.clone()),
    })
}

fn notify_attention(
    run: Option<&ScheduleRun>,
    notification: Option<&ScheduleNotificationView>,
) -> Option<String> {
    match run.map(|run| run.state) {
        Some(RunState::Blocked) => Some(
            run.and_then(|run| run.error.clone())
                .unwrap_or_else(|| "the last reminder was blocked".into()),
        ),
        Some(RunState::Unknown) => {
            Some("the last reminder's result could not be confirmed".to_string())
        }
        Some(RunState::Failed) => Some(
            run.and_then(|run| run.error.clone())
                .unwrap_or_else(|| "the last reminder failed".into()),
        ),
        _ => None,
    }
    .or_else(|| {
        let notification = notification?;
        if notification.permission == NotificationPermission::Denied.as_str() {
            return Some("system notifications are turned off".into());
        }
        if notification.permission == NotificationPermission::NotDetermined.as_str() {
            return Some("system notifications have not been allowed yet".into());
        }
        if !notification.accepted {
            return Some(
                notification
                    .detail
                    .clone()
                    .unwrap_or_else(|| "the system has not accepted this reminder".into()),
            );
        }
        None
    })
}

fn notification_view(
    definition: &ScheduleDefinition,
    plan: Option<&NotificationPlan>,
    live_permission: Option<&str>,
) -> Option<ScheduleNotificationView> {
    if !matches!(definition.action, ScheduleAction::Notify { .. }) {
        return None;
    }
    let permission = live_permission
        .map(str::to_string)
        .or_else(|| plan.map(|plan| plan.permission.clone()))
        .unwrap_or_else(|| NotificationPermission::Unknown.as_str().to_string());
    let (delivery, accepted, scheduled_for, identifier, detail) = match plan {
        Some(plan) => (
            plan.delivery.clone(),
            plan.accepted,
            Some(plan.scheduled_for.clone()),
            Some(plan.identifier.clone()),
            Some(plan.detail.clone()),
        ),
        None => (
            "unavailable".to_string(),
            false,
            None,
            None,
            Some("the reminder has not been registered with the system".into()),
        ),
    };
    Some(ScheduleNotificationView {
        channel: "system".into(),
        permission,
        delivery,
        accepted,
        scheduled_for,
        identifier,
        detail,
    })
}

fn convertible_notification(action: &ScheduleAction) -> Option<ConvertibleNotification> {
    let ScheduleAction::Shell { command } = action else {
        return None;
    };
    simple_display_notification(command)
        .map(|(title, body)| ConvertibleNotification { title, body })
}

fn matches_filter(filter: ScheduleFilter, schedule: &ScheduleView) -> bool {
    match filter {
        ScheduleFilter::All => true,
        ScheduleFilter::Enabled => schedule.enabled,
        ScheduleFilter::Paused => !schedule.enabled,
        ScheduleFilter::Running => schedule.running,
        ScheduleFilter::NeedsAttention => schedule.needs_attention,
        ScheduleFilter::RecentFailure => matches!(
            schedule.run_state.as_deref(),
            Some("failed" | "unknown" | "blocked")
        ),
    }
}

fn describe(action: &ScheduleAction) -> String {
    match action {
        ScheduleAction::Shell { command } => command.clone(),
        ScheduleAction::Native { action, .. } => format!("native action `{action}`"),
        ScheduleAction::Agent { goal } => goal.clone(),
        ScheduleAction::Notify { title, .. } => title.clone(),
        ScheduleAction::Email(email) => email.description(),
        ScheduleAction::Bot {
            bot_id,
            automation_id,
            ..
        } => format!("Bot {bot_id} automation {automation_id}"),
    }
}

fn grant_view(definition: &ScheduleDefinition) -> ScheduleGrantView {
    if !definition.action.kind().requires_unattended_grant() {
        return ScheduleGrantView {
            granted: false,
            external_side_effects: false,
            granted_at: None,
            requires_regrant: false,
            required: false,
        };
    }
    let Some(grant) = definition.unattended.as_ref() else {
        return ScheduleGrantView {
            granted: false,
            external_side_effects: false,
            granted_at: None,
            // A missing grant is a real missing authorization, not a neutral
            // "no grant": every permission profile needs one for unattended
            // execution, and the surface must ask the user to issue it.
            requires_regrant: true,
            required: true,
        };
    };
    // The static identity check ignores the observed side-effect
    // classification: whether a particular run may touch the network is only
    // known when it runs, and the grant names the scope the user accepted.
    let valid = definition.unattended_grant_valid();
    ScheduleGrantView {
        granted: true,
        external_side_effects: grant.external_side_effects,
        granted_at: Some(render_time(grant.granted_at)),
        requires_regrant: !valid,
        required: true,
    }
}

fn run_view(run: &ScheduleRun) -> ScheduleRunView {
    ScheduleRunView {
        id: run.id.to_string(),
        state: run.state.as_str().to_string(),
        scheduled_for: render_time(run.scheduled_for),
        started_at: render_time(run.started_at),
        finished_at: run.finished_at.map(render_time),
        session_id: run.session_id.as_ref().map(ToString::to_string),
        execution_id: run.execution_id.clone(),
        bot_run_id: run.bot_run_id.clone(),
        exit_code: run.exit_code,
        error: run.error.clone(),
        provider: run.provider.clone(),
        native_outcome: run.native_outcome.clone(),
        native_sent_state: run.native_sent_state.clone(),
        native_delivery_state: run.native_delivery_state.clone(),
        task_outcome: run.task_outcome.clone(),
        capability_state: run.capability_state.clone(),
        permission_state: run.permission_state.clone(),
        usage: usage_view(run),
        cancel_requested_at: run.cancel_requested_at.map(render_time),
    }
}

fn usage_view(run: &ScheduleRun) -> Option<ScheduleUsageView> {
    // The usage columns are written together from one observed delta. A run
    // with no observed baseline has none of them, and no figure is invented.
    let requests = run.usage_requests?;
    Some(ScheduleUsageView {
        requests,
        input_tokens: run.input_tokens?,
        cached_input_tokens: run.cached_input_tokens?,
        output_tokens: run.output_tokens?,
        reasoning_tokens: run.reasoning_tokens?,
        cost_usd_micros: run.cost_usd_micros?,
        rows_without_cost: run.usage_rows_without_cost?,
    })
}

fn wake_view(wake: &crate::WakeRecord) -> ScheduleWakeView {
    ScheduleWakeView {
        id: wake.id,
        source: wake.source.as_str().to_string(),
        started_at: render_time(wake.started_at),
        finished_at: wake.finished_at.map(render_time),
        claimed: wake.claimed,
        succeeded: wake.succeeded,
        failed: wake.failed,
        unknown: wake.unknown,
        skipped: wake.skipped,
        missed: wake.missed,
        error: wake.error.clone(),
    }
}

fn wakeup_view(status: &wakeup::WakeupStatus) -> ScheduleWakeupView {
    ScheduleWakeupView {
        backend: status.backend.to_string(),
        supported: status.supported,
        label: status.label.clone(),
        registered: status.registered,
        loaded: status.loaded,
        registration_path: status
            .registration_path
            .as_ref()
            .map(|path| path.display().to_string()),
        last_exit_code: status.last_exit_code,
        run_count: status.run_count,
        detail: status.detail.clone(),
        interval_secs: status
            .registration
            .as_ref()
            .and_then(|registration| registration.interval)
            .map(|interval| interval.as_secs()),
    }
}

/// Read-only consistency checks shared by every entry point. A missing
/// opt-in registration is a warning when schedules exist; a record that
/// disagrees with this build's deterministic command is a failure, because the
/// next wake would run a different executable or configuration than the user
/// enabled.
pub fn doctor_checks(
    status: &wakeup::WakeupStatus,
    spec: Option<&wakeup::WakeupSpec>,
    definitions: usize,
    overdue: usize,
    last_os_wake: Option<&crate::WakeRecord>,
) -> (bool, Vec<ScheduleCheck>) {
    let mut checks = Vec::new();
    let mut push = |name: &str, severity: &str, detail: String| {
        checks.push(ScheduleCheck {
            name: name.to_string(),
            severity: severity.to_string(),
            detail,
        })
    };

    if status.supported {
        push("platform", "ok", format!("{} is available", status.backend));
    } else {
        push(
            "platform",
            "fail",
            format!("OS wakeup is not supported by backend `{}`", status.backend),
        );
    }

    if status.supported {
        if definitions == 0 {
            if status.registered {
                push(
                    "registration",
                    "warn",
                    "an OS wakeup is registered but no schedule is defined".into(),
                );
            } else {
                push(
                    "registration",
                    "ok",
                    "no schedule is defined, so no OS wakeup is required".into(),
                );
            }
        } else if !status.registered {
            push(
                "registration",
                "warn",
                format!(
                    "{definitions} schedule definition(s) exist but no OS wakeup is \
                     registered; they run only while a dispatcher is started. Run \
                     `leveler schedule enable` for unattended wakeups"
                ),
            );
        } else if !status.loaded {
            push(
                "registration",
                "fail",
                "the OS record exists but is not loaded; run `leveler schedule enable`".into(),
            );
        } else {
            push(
                "registration",
                "ok",
                format!("{} is registered and loaded", status.label),
            );
        }

        match (spec, status.registration.as_ref()) {
            (Some(spec), Some(registration)) => {
                if registration.executable == spec.executable {
                    push("executable", "ok", spec.executable.display().to_string());
                } else {
                    push(
                        "executable",
                        "fail",
                        format!(
                            "registered `{}` but this build is `{}`; run `leveler schedule \
                             enable` to re-register",
                            registration.executable.display(),
                            spec.executable.display()
                        ),
                    );
                }
                if !registration.executable.is_file() {
                    push(
                        "executable_exists",
                        "fail",
                        format!(
                            "the registered executable `{}` no longer exists",
                            registration.executable.display()
                        ),
                    );
                }
                if registration.arguments == spec.arguments {
                    push("arguments", "ok", spec.arguments.join(" "));
                } else {
                    push(
                        "arguments",
                        "fail",
                        format!(
                            "registered `{}` but this build would use `{}`",
                            registration.arguments.join(" "),
                            spec.arguments.join(" ")
                        ),
                    );
                }
                if registration.interval == Some(spec.interval) {
                    push("interval", "ok", format!("{}s", spec.interval.as_secs()));
                } else {
                    push(
                        "interval",
                        "fail",
                        format!(
                            "registered {:?} but this build expects {}s",
                            registration.interval.map(|interval| interval.as_secs()),
                            spec.interval.as_secs()
                        ),
                    );
                }
                if status.reports_environment {
                    let mismatched: Vec<_> = spec
                        .environment
                        .iter()
                        .filter(|(key, value)| registration.environment.get(*key) != Some(*value))
                        .map(|(key, _)| key.clone())
                        .collect();
                    if mismatched.is_empty() {
                        push(
                            "environment",
                            "ok",
                            format!("{} variable(s) match", spec.environment.len()),
                        );
                    } else {
                        push(
                            "environment",
                            "fail",
                            format!(
                                "registered environment differs for {}; run `leveler \
                                 schedule enable` to re-register",
                                mismatched.join(", ")
                            ),
                        );
                    }
                } else {
                    // Task Scheduler has no environment element. Comparing an
                    // always-empty record with the desired map would report a
                    // failure no re-registration can fix.
                    push(
                        "environment",
                        "ok",
                        "the OS record has no environment map; the job inherits the user \
                         environment"
                            .into(),
                    );
                }
            }
            (Some(_), None) if status.registered => push(
                "registration",
                "fail",
                "the OS record exists but its contents could not be read".into(),
            ),
            (None, _) => push(
                "executable",
                "fail",
                "the leveler executable could not be resolved for this registration".into(),
            ),
            (Some(_), None) => {}
        }
    }

    if overdue == 0 {
        push(
            "overdue",
            "ok",
            "no due slot is waiting for a dispatcher".into(),
        );
    } else {
        push(
            "overdue",
            "warn",
            format!(
                "{overdue} due slot(s) are pending; the next wake will dispatch them or \
                 apply the misfire policy"
            ),
        );
    }

    match last_os_wake {
        Some(wake) if wake.finished_at.is_none() => push(
            "last_os_wake",
            "warn",
            format!(
                "wake #{} started {} and never finished; the driver may have been stopped \
                 mid-pass",
                wake.id,
                render_time(wake.started_at)
            ),
        ),
        Some(wake) => push(
            "last_os_wake",
            "ok",
            format!(
                "wake #{} started {} with {} claimed, {} succeeded, {} failed, {} unknown",
                wake.id,
                render_time(wake.started_at),
                wake.claimed,
                wake.succeeded,
                wake.failed,
                wake.unknown
            ),
        ),
        None => push(
            "last_os_wake",
            "warn",
            "no OS wake has been recorded yet".into(),
        ),
    }

    let healthy = checks.iter().all(|check| check.severity != "fail");
    (healthy, checks)
}

fn action_from_wire(action: ScheduleActionWire) -> Result<ScheduleAction, ScheduleError> {
    match action {
        ScheduleActionWire::Shell { command } => Ok(ScheduleAction::Shell { command }),
        ScheduleActionWire::Native { action, input } => {
            let input = if input.trim().is_empty() {
                serde_json::json!({})
            } else {
                serde_json::from_str(&input).map_err(|error| {
                    ScheduleError::Invalid(format!(
                        "the native action input is not valid JSON: {error}"
                    ))
                })?
            };
            Ok(ScheduleAction::Native { action, input })
        }
        ScheduleActionWire::Agent { goal } => Ok(ScheduleAction::Agent { goal }),
        ScheduleActionWire::Notify { title, body } => Ok(ScheduleAction::Notify { title, body }),
        ScheduleActionWire::Email {
            from,
            provider,
            to,
            subject,
            body,
        } => Ok(ScheduleAction::Email(EmailAction {
            from,
            provider,
            to,
            subject,
            body,
        })),
        ScheduleActionWire::Bot {
            bot_id,
            automation_id,
            automation_revision,
        } => Ok(ScheduleAction::Bot {
            bot_id,
            automation_id,
            automation_revision,
        }),
    }
}

fn action_wire(action: &ScheduleAction) -> Result<ScheduleActionWire, ScheduleError> {
    match action {
        ScheduleAction::Shell { command } => Ok(ScheduleActionWire::Shell {
            command: command.clone(),
        }),
        ScheduleAction::Native { action, input } => Ok(ScheduleActionWire::Native {
            action: action.clone(),
            input: serde_json::to_string(input).map_err(|error| {
                ScheduleError::Invalid(format!(
                    "the stored native action input is not serializable: {error}"
                ))
            })?,
        }),
        ScheduleAction::Agent { goal } => Ok(ScheduleActionWire::Agent { goal: goal.clone() }),
        ScheduleAction::Notify { title, body } => Ok(ScheduleActionWire::Notify {
            title: title.clone(),
            body: body.clone(),
        }),
        ScheduleAction::Email(email) => Ok(ScheduleActionWire::Email {
            from: email.from.clone(),
            provider: email.provider.clone(),
            to: email.to.clone(),
            subject: email.subject.clone(),
            body: email.body.clone(),
        }),
        ScheduleAction::Bot {
            bot_id,
            automation_id,
            automation_revision,
        } => Ok(ScheduleActionWire::Bot {
            bot_id: bot_id.clone(),
            automation_id: automation_id.clone(),
            automation_revision: automation_revision.clone(),
        }),
    }
}

pub fn trigger_from_wire(trigger: ScheduleTriggerWire) -> Result<ScheduleTrigger, ScheduleError> {
    match trigger {
        ScheduleTriggerWire::Once { at } => Ok(ScheduleTrigger::Once {
            at: parse_time(&at)?,
        }),
        ScheduleTriggerWire::Every { every_secs, anchor } => Ok(ScheduleTrigger::Every {
            anchor: match anchor {
                Some(anchor) => parse_time(&anchor)?,
                None => leveler_core::now(),
            },
            every: Duration::from_secs(every_secs),
        }),
        ScheduleTriggerWire::Daily { time, timezone } => Ok(ScheduleTrigger::Daily {
            time: LocalTime::parse(&time)?,
            timezone: rule_timezone(timezone.as_deref())?,
        }),
        ScheduleTriggerWire::Weekly {
            weekdays,
            time,
            timezone,
        } => Ok(ScheduleTrigger::Weekly {
            weekdays: WeekdaySet::parse(&weekdays)?,
            time: LocalTime::parse(&time)?,
            timezone: rule_timezone(timezone.as_deref())?,
        }),
        ScheduleTriggerWire::Cron {
            expression,
            timezone,
        } => {
            parse_cron(&expression)?;
            Ok(ScheduleTrigger::Cron {
                expression,
                timezone: rule_timezone(timezone.as_deref())?,
            })
        }
    }
}

pub fn trigger_wire(trigger: &ScheduleTrigger) -> ScheduleTriggerWire {
    match trigger {
        ScheduleTrigger::Once { at } => ScheduleTriggerWire::Once {
            at: render_time(*at),
        },
        ScheduleTrigger::Every { anchor, every } => ScheduleTriggerWire::Every {
            every_secs: every.as_secs(),
            anchor: Some(render_time(*anchor)),
        },
        ScheduleTrigger::Daily { time, timezone } => ScheduleTriggerWire::Daily {
            time: time.to_string(),
            timezone: Some(timezone.to_string()),
        },
        ScheduleTrigger::Weekly {
            weekdays,
            time,
            timezone,
        } => ScheduleTriggerWire::Weekly {
            weekdays: weekdays.to_string(),
            time: time.to_string(),
            timezone: Some(timezone.to_string()),
        },
        ScheduleTrigger::Cron {
            expression,
            timezone,
        } => ScheduleTriggerWire::Cron {
            expression: expression.clone(),
            timezone: Some(timezone.to_string()),
        },
    }
}

fn rule_timezone(explicit: Option<&str>) -> Result<chrono_tz::Tz, ScheduleError> {
    match explicit {
        Some(raw) => parse_timezone(raw),
        None => host_timezone(),
    }
}

fn parse_time(raw: &str) -> Result<DateTime<Utc>, ScheduleError> {
    DateTime::parse_from_rfc3339(raw.trim())
        .map(|value| value.with_timezone(&Utc))
        .map_err(|error| ScheduleError::Invalid(format!("invalid timestamp `{raw}`: {error}")))
}

fn parse_revision(raw: &str) -> Result<DateTime<Utc>, ScheduleError> {
    parse_time(raw)
}

fn parse_id(raw: &str) -> Result<ScheduleId, ScheduleError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ScheduleError::Invalid("the schedule id is empty".into()));
    }
    if trimmed.len() > MAX_ID_BYTES {
        return Err(ScheduleError::Invalid("the schedule id is too long".into()));
    }
    if !trimmed
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        return Err(ScheduleError::Invalid(
            "the schedule id contains an unexpected character".into(),
        ));
    }
    Ok(ScheduleId::new(trimmed))
}

fn parse_model(raw: &str) -> Result<Option<ModelRef>, ScheduleError> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    ModelRef::parse(raw.trim()).map(Some).ok_or_else(|| {
        ScheduleError::Invalid(format!(
            "`{raw}` is not a provider/model reference; the runtime never guesses a model"
        ))
    })
}

fn parse_session_policy(raw: &str) -> Result<SessionPolicy, ScheduleError> {
    SessionPolicy::parse(raw).ok_or_else(|| {
        ScheduleError::Invalid(format!(
            "`{raw}` is not a session policy; use `continue` or `fresh`"
        ))
    })
}

fn parse_overlap(raw: &str) -> Result<OverlapPolicy, ScheduleError> {
    OverlapPolicy::parse(raw).ok_or_else(|| {
        ScheduleError::Invalid(format!(
            "`{raw}` is not an overlap policy; use `skip-if-running`, `queue-one` or \
             `allow-concurrent`"
        ))
    })
}

fn parse_misfire(raw: &str) -> Result<MisfirePolicy, ScheduleError> {
    MisfirePolicy::parse(raw).ok_or_else(|| {
        ScheduleError::Invalid(format!(
            "`{raw}` is not a misfire policy; use `skip` or `run-once`"
        ))
    })
}

fn parse_mode(raw: &str) -> Result<PermissionProfile, ScheduleError> {
    match raw {
        "request_approval" => Ok(PermissionProfile::RequestApproval),
        "assisted" => Ok(PermissionProfile::Assisted),
        "full_access" => Ok(PermissionProfile::FullAccess),
        other => Err(ScheduleError::Invalid(format!(
            "`{other}` is not a permission mode; use `request_approval`, `assisted` or \
             `full_access`"
        ))),
    }
}

fn render_time(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn a_registration_without_an_environment_map_is_healthy() {
        let home = PathBuf::from(r"C:\Users\A B\.leveler");
        let executable = std::env::current_exe().expect("the test executable");
        let spec = wakeup::WakeupSpec {
            home: home.clone(),
            executable: executable.clone(),
            arguments: vec![
                "schedule".into(),
                "dispatch".into(),
                "--source".into(),
                "os".into(),
            ],
            environment: BTreeMap::from([("PATH".to_owned(), r"C:\Windows\System32".to_owned())]),
            interval: wakeup::WAKE_INTERVAL,
            log_dir: home.join("logs"),
        };
        let status = wakeup::WakeupStatus {
            backend: "task-scheduler",
            supported: true,
            label: "com.leveler.schedule.0123456789abcdef".into(),
            registration_path: None,
            registered: true,
            loaded: true,
            reports_environment: false,
            registration: Some(wakeup::WakeupRegistration {
                executable,
                arguments: spec.arguments.clone(),
                interval: Some(wakeup::WAKE_INTERVAL),
                environment: BTreeMap::new(),
                working_directory: Some(home),
            }),
            last_exit_code: None,
            run_count: None,
            detail: None,
        };

        let (healthy, checks) = doctor_checks(&status, Some(&spec), 1, 0, None);
        let environment = checks
            .iter()
            .find(|check| check.name == "environment")
            .expect("the doctor reports an environment check");
        assert_eq!(
            environment.severity, "ok",
            "Task Scheduler cannot store an environment map, so an empty one must not fail doctor: {}",
            environment.detail
        );
        assert!(healthy);
    }
}
