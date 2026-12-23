//! Session-scoped scheduled wakeups executed by the owning runtime.
//!
//! The schedule store owns declarations and pending/merge state. This module is
//! the only runtime-side driver: it watches due wakeups and starts a new turn
//! in the owning session through the ordinary session admission path, so the
//! session's model, permission profile, live permission cell, approval surface
//! and recovery fence all apply unchanged.
//!
//! Liveness belongs to the session's event stream. While nobody is attached to
//! the session (closed session / archived session), due triggers do not fire
//! and are not advanced; attaching again resumes unexpired schedules, with one
//! catch-up trigger for an overdue slot. Expired wakeups never fire.

use std::time::Duration;

use chrono::{DateTime, Utc};
use leveler_client_protocol::{NotificationLevel, RuntimeEvent, SessionId};
use leveler_schedule::SessionWakeup;
use leveler_storage::SessionInputRepository;

use super::InProcessRuntimeClient;

/// How soon the driver checks again while a due wake is waiting for an active
/// turn (or a user input) to clear. This is a poll for the runtime's own
/// in-memory turn state only while work is actually pending.
const PENDING_RETRY: Duration = Duration::from_millis(250);
/// Smallest delay passed to the timer to avoid a zero-duration spin.
const MIN_DELAY: Duration = Duration::from_millis(10);
/// A failed store read is retried on the timer, not left waiting for another
/// user action forever.
const STORE_RETRY: Duration = Duration::from_secs(1);

impl InProcessRuntimeClient {
    /// One scheduler pass at `now`. Tests call this with controlled instants;
    /// production calls it from [`Self::spawn_session_wakeups`] when the
    /// computed delay elapses.
    pub(crate) async fn drive_session_wakeups_at(&self, now: DateTime<Utc>) {
        let store = match self.app.schedule_manager().await {
            Ok(manager) => manager.store().clone(),
            Err(error) => {
                tracing::debug!(%error, "session wakeups skipped: schedule store unavailable");
                return;
            }
        };
        let wakes = match store.active_session_wakeups(now).await {
            Ok(wakes) => wakes,
            Err(error) => {
                tracing::warn!(%error, "could not read session wakeups");
                return;
            }
        };
        for wake in wakes {
            let due = wake.next_run_at <= now || wake.pending_since.is_some();
            if !due {
                continue;
            }
            if !self.session_wakeup_session_open(&wake.session_id).await {
                continue;
            }
            let Some(wake) = (match store.advance_session_wakeup(&wake.id, now).await {
                Ok(wake) => wake,
                Err(error) => {
                    tracing::warn!(%error, wakeup = %wake.id, "could not advance session wakeup");
                    continue;
                }
            }) else {
                continue;
            };
            if wake.is_expired(now) || !wake.enabled || wake.pending_since.is_none() {
                continue;
            }
            if self.active.is_running(&wake.session_id)
                || self.session_wakeup_has_user_input(&wake.session_id).await
            {
                // Low priority: user work and an active turn own the session;
                // the due trigger stays pending and later slots merge into it.
                continue;
            }
            // Consume the pending slot before submitting the turn: at most one
            // consumer may own a trigger, and a failed claim must never submit
            // a turn. The durable claim is the linearization point.
            let wake = match store.claim_session_wakeup(&wake.id, now).await {
                Ok(Some(wake)) => wake,
                Ok(None) => continue,
                Err(error) => {
                    tracing::warn!(
                        %error,
                        wakeup = %wake.id,
                        "could not claim session wakeup slot; no turn submitted"
                    );
                    continue;
                }
            };
            let content = wakeup_content(&wake);
            if let Err(error) = self
                .handle_submit_message(
                    wake.session_id.clone(),
                    content,
                    Vec::new(),
                    None,
                    None,
                    Vec::new(),
                    false,
                )
                .await
            {
                let message = format!(
                    "session wakeup `{}` could not start a turn: {error}",
                    wake.name
                );
                tracing::warn!(%error, wakeup = %wake.id, "session wakeup turn failed to start");
                if let Err(error) = store
                    .record_session_wakeup_error(&wake.id, now, &message)
                    .await
                {
                    tracing::warn!(%error, wakeup = %wake.id, "could not record session wakeup failure");
                }
                let _ = self
                    .events_for(&wake.session_id)
                    .send(RuntimeEvent::Notification {
                        level: NotificationLevel::Warning,
                        message,
                    });
            }
        }
    }

    /// Start the runtime's single session-wakeup driver loop.
    ///
    /// The loop holds only a weak reference to the runtime, so dropping the
    /// runtime ends it; a newly created schedule (or a client attaching to a
    /// session) pokes the shared notify to recompute the next delay.
    pub fn spawn_session_wakeups(self: &std::sync::Arc<Self>) {
        if self
            .session_wakeups_started
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return;
        }
        let weak = std::sync::Arc::downgrade(self);
        let notify = self.app.session_wakeup_notify();
        let shutdown = self.session_events.shutdown.clone();
        tokio::spawn(async move {
            loop {
                if shutdown.is_cancelled() {
                    break;
                }
                let delay = {
                    let Some(runtime) = weak.upgrade() else {
                        break;
                    };
                    let now = leveler_core::now();
                    runtime.drive_session_wakeups_at(now).await;
                    runtime.session_wakeup_delay(now).await
                };
                match delay {
                    Some(delay) => {
                        tokio::select! {
                            _ = shutdown.cancelled() => break,
                            _ = notify.notified() => {}
                            _ = tokio::time::sleep(delay) => {}
                        }
                    }
                    None => {
                        tokio::select! {
                            _ = shutdown.cancelled() => break,
                            _ = notify.notified() => {}
                        }
                    }
                }
            }
        });
    }

    async fn session_wakeup_delay(&self, now: DateTime<Utc>) -> Option<Duration> {
        let store = match self.app.schedule_manager().await {
            Ok(manager) => manager.store().clone(),
            Err(_) => return Some(STORE_RETRY),
        };
        let wakes = match store.active_session_wakeups(now).await {
            Ok(wakes) => wakes,
            Err(_) => return Some(STORE_RETRY),
        };
        let mut delay: Option<Duration> = None;
        for wake in wakes {
            if !self.session_wakeup_session_open(&wake.session_id).await {
                continue;
            }
            let wait = if wake.pending_since.is_some() || wake.next_run_at <= now {
                PENDING_RETRY
            } else {
                let millis = (wake.next_run_at - now).num_milliseconds();
                Duration::from_millis(millis.max(0) as u64).max(MIN_DELAY)
            };
            delay = Some(delay.map_or(wait, |current| current.min(wait)));
        }
        delay
    }

    async fn session_wakeup_session_open(&self, session_id: &SessionId) -> bool {
        let watched = {
            let streams = self
                .session_events
                .streams
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            streams
                .get(session_id)
                .is_some_and(|stream| stream.events.session_receiver_count() > 0)
        };
        if !watched {
            return false;
        }
        let Ok(db) = self.app.open_database().await else {
            return false;
        };
        matches!(
            db.session_facts_for(session_id).await,
            Ok(Some(facts)) if facts.archived_at.is_none()
        )
    }

    async fn session_wakeup_has_user_input(&self, session_id: &SessionId) -> bool {
        let Ok(db) = self.app.open_database().await else {
            return true;
        };
        let journal = SessionInputRepository::new(&db);
        match journal.pending(session_id).await {
            Ok(rows) if !rows.is_empty() => return true,
            Ok(_) => {}
            Err(_) => return true,
        }
        match journal.promoted(session_id).await {
            Ok(rows) => !rows.is_empty(),
            Err(_) => true,
        }
    }
}

fn wakeup_content(wake: &SessionWakeup) -> String {
    format!(
        "[Scheduled wakeup: {}]\n\n{}\n\nThis is a scheduled wakeup for this \
         conversation, not a new user message. Carry out the instruction and report \
         back in this conversation.",
        wake.name, wake.prompt
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use leveler_client_protocol::{
        ClientCommand, InteractiveRuntimeClient, RuntimeEvent, SessionId,
    };
    use leveler_execution::PermissionProfile;
    use leveler_model::ModelRef;
    use leveler_project::Layout;
    use leveler_schedule::{NewSessionWakeup, ScheduleStore, SessionWakeupStatus};
    use leveler_storage::{SessionRepository, TurnRepository};
    use leveler_test_support::{MockResponse, MockServer};
    use tokio::sync::broadcast;

    use crate::{Application, InProcessRuntimeClient};

    struct Harness {
        _tmp: tempfile::TempDir,
        server: MockServer,
        app: Arc<Application>,
        runtime: Arc<InProcessRuntimeClient>,
        session: SessionId,
        store: Arc<ScheduleStore>,
    }

    fn write_config(root: &Path, base_url: &str) {
        std::fs::create_dir_all(root.join("configs/providers")).unwrap();
        std::fs::create_dir_all(root.join("configs/models")).unwrap();
        std::fs::write(
            root.join("configs/providers/mock.yaml"),
            format!(
                "id: mock\nprotocol: openai_chat\nbase_url: {base_url}\n\
                 timeouts:\n  connect_seconds: 5\n  request_seconds: 30\n  \
                 idle_stream_seconds: 30\nretry:\n  max_attempts: 1\n  \
                 initial_backoff_ms: 10\n  max_backoff_ms: 10\n"
            ),
        )
        .unwrap();
        std::fs::write(
            root.join("configs/models/m.yaml"),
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
  context_window: 131072
  reliable_context: 65536
  max_output_tokens: 1024
  max_tool_schema_bytes: 8192
  max_parallel_tool_calls: 1
compatibility:
  synthesize_tool_call_ids: true
  drop_unsupported_fields: true
"#,
        )
        .unwrap();
    }

    fn answer(content: &str) -> MockResponse {
        let chunk = serde_json::json!({
            "choices": [{"index": 0, "delta": {"content": content}, "finish_reason": "stop"}]
        })
        .to_string();
        MockResponse::sse(&[&chunk])
    }

    fn tool_call(id: &str, name: &str, arguments: &serde_json::Value) -> MockResponse {
        let call = serde_json::json!({
            "choices": [{"index": 0, "delta": {"tool_calls": [{
                "index": 0, "id": id, "type": "function",
                "function": {"name": name, "arguments": arguments.to_string()},
            }]}}]
        })
        .to_string();
        let finish = serde_json::json!({
            "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
        })
        .to_string();
        MockResponse::sse(&[&call, &finish])
    }

    async fn harness(responses: Vec<MockResponse>) -> Harness {
        let server = MockServer::start(responses).await;
        let tmp = tempfile::tempdir().unwrap();
        write_config(tmp.path(), &server.base_url());
        let layout = Layout::from_parts(
            tmp.path().to_path_buf(),
            tmp.path().join("configs"),
            tmp.path().join("state"),
        );
        let app = Arc::new(
            Application::assemble(layout)
                .unwrap()
                .with_collaboration(leveler_agent::CollaborationMode::Chat),
        );
        let model = ModelRef::new("mock", "m");
        let session = app.create_session(&model, "watch a peer").await.unwrap();
        let runtime = Arc::new(InProcessRuntimeClient::new(
            app.clone(),
            model,
            PermissionProfile::Assisted,
            false,
        ));
        let store = runtime
            .app
            .schedule_manager()
            .await
            .unwrap()
            .store()
            .clone();
        Harness {
            _tmp: tmp,
            server,
            app,
            runtime,
            session,
            store,
        }
    }

    fn wakeup(
        session: &SessionId,
        name: &str,
        prompt: &str,
        interval_secs: u64,
    ) -> NewSessionWakeup {
        NewSessionWakeup {
            session_id: session.clone(),
            name: name.into(),
            prompt: prompt.into(),
            interval_secs,
            expires_at: None,
        }
    }

    async fn wait_event(
        events: &mut broadcast::Receiver<RuntimeEvent>,
        label: &str,
        mut accept: impl FnMut(&RuntimeEvent) -> bool,
    ) -> RuntimeEvent {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let event = events.recv().await.unwrap();
                if accept(&event) {
                    return event;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {label}"))
    }

    async fn wait_terminal(events: &mut broadcast::Receiver<RuntimeEvent>) {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match events.recv().await.unwrap() {
                    RuntimeEvent::TurnCompleted | RuntimeEvent::TurnAnswered => break,
                    RuntimeEvent::TurnFailed { error, .. } => panic!("turn failed: {error}"),
                    RuntimeEvent::TurnCancelled | RuntimeEvent::TurnInterrupted => break,
                    _ => {}
                }
            }
        })
        .await
        .expect("turn terminal");
    }

    fn prompt_text(event: &RuntimeEvent) -> Option<&str> {
        match event {
            RuntimeEvent::UserMessageAdded { message } => Some(message.text.as_str()),
            _ => None,
        }
    }

    #[tokio::test]
    async fn session_schedule_must_consume_the_slot_before_submitting_a_turn() {
        let h = harness(vec![answer("unexpected")]).await;
        let _events = h.runtime.subscribe_session(&h.session);
        let wake = h
            .store
            .create_session_wakeup(wakeup(&h.session, "watch", "check", 60))
            .await
            .unwrap();
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(h.app.layout.home().schedules_database());
        let db = sqlx::SqlitePool::connect_with(options).await.unwrap();
        sqlx::query(
            "CREATE TRIGGER reject_claim BEFORE UPDATE ON session_wakeups
            WHEN OLD.pending_since IS NOT NULL AND NEW.pending_since IS NULL
            BEGIN SELECT RAISE(ABORT, 'failed to consume slot'); END",
        )
        .execute(&db)
        .await
        .unwrap();
        h.runtime.drive_session_wakeups_at(wake.next_run_at).await;
        let session_db = h.app.open_database().await.unwrap();
        let turns = TurnRepository::new(&session_db)
            .list(&h.session)
            .await
            .unwrap();
        assert!(turns.is_empty(), "an unclaimed slot must not submit a turn");
    }

    #[tokio::test]
    async fn session_schedule_retries_a_failed_store_read() {
        let h = harness(vec![]).await;
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(h.app.layout.home().schedules_database());
        let db = sqlx::SqlitePool::connect_with(options).await.unwrap();
        sqlx::query("ALTER TABLE session_wakeups RENAME TO unavailable")
            .execute(&db)
            .await
            .unwrap();
        let delay = h.runtime.session_wakeup_delay(leveler_core::now()).await;
        assert!(
            delay.is_some_and(|delay| !delay.is_zero()),
            "must retry without another user action"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_due_wakeup_starts_a_new_turn_in_the_original_session_when_idle() {
        let h = harness(vec![answer("watching")]).await;
        let prompt = "Check the other project for changes and report them here.";
        let created = h
            .store
            .create_session_wakeup(wakeup(&h.session, "watch peer", prompt, 60))
            .await
            .unwrap();
        let mut events = h.runtime.subscribe_session(&h.session);

        // Before the interval elapses, the driver does nothing: no turn, no
        // model request, no shell.
        h.runtime
            .drive_session_wakeups_at(created.next_run_at - chrono::Duration::seconds(1))
            .await;
        assert_eq!(
            h.server.request_count(),
            0,
            "an idle schedule must not call the model before it is due"
        );
        let db = h.app.open_database().await.unwrap();
        assert!(
            TurnRepository::new(&db)
                .list(&h.session)
                .await
                .unwrap()
                .is_empty()
        );
        let still = h
            .store
            .session_wakeup(&h.session, &created.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(still.trigger_count, 0);
        assert!(still.pending_since.is_none());

        let due = created.next_run_at + chrono::Duration::seconds(1);
        h.runtime.drive_session_wakeups_at(due).await;

        let added = wait_event(&mut events, "user message", |event| {
            prompt_text(event).is_some()
        })
        .await;
        let text = prompt_text(&added).unwrap();
        assert!(text.contains("watch peer"), "{text}");
        assert!(text.contains(prompt), "{text}");
        wait_terminal(&mut events).await;

        let turns = TurnRepository::new(&db).list(&h.session).await.unwrap();
        assert_eq!(turns.len(), 1, "one new turn in the original session");
        let bodies = h.server.request_bodies().await;
        assert_eq!(bodies.len(), 1);
        assert!(
            bodies[0].contains(prompt),
            "the wakeup prompt must reach the model: {}",
            bodies[0]
        );
        let settled = h
            .store
            .session_wakeup(&h.session, &created.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(settled.trigger_count, 1);
        assert_eq!(settled.last_triggered_at, Some(due));
        assert!(settled.pending_since.is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn due_triggers_while_busy_wait_and_coalesce_into_one_follow_up_turn() {
        let h = harness(vec![answer("reported")]).await;
        let prompt = "Report changes here.";
        let created = h
            .store
            .create_session_wakeup(wakeup(&h.session, "watch", prompt, 60))
            .await
            .unwrap();
        let mut events = h.runtime.subscribe_session(&h.session);
        let busy = h.runtime.active.admit(&h.session).expect("busy lease");

        let first_due = created.next_run_at + chrono::Duration::seconds(1);
        h.runtime.drive_session_wakeups_at(first_due).await;
        let after_first = h
            .store
            .session_wakeup(&h.session, &created.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(after_first.pending_merged, 1);
        assert!(after_first.pending_since.is_some());
        assert_eq!(after_first.trigger_count, 0);
        assert_eq!(h.server.request_count(), 0);

        let second_due = after_first.next_run_at + chrono::Duration::seconds(1);
        h.runtime.drive_session_wakeups_at(second_due).await;
        let after_second = h
            .store
            .session_wakeup(&h.session, &created.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(after_second.pending_merged, 2);
        assert_eq!(after_second.trigger_count, 0);
        assert_eq!(h.server.request_count(), 0);

        h.runtime.active.finish(&busy);
        h.runtime.drive_session_wakeups_at(second_due).await;

        wait_event(&mut events, "follow-up message", |event| {
            prompt_text(event).is_some()
        })
        .await;
        wait_terminal(&mut events).await;

        let db = h.app.open_database().await.unwrap();
        assert_eq!(
            TurnRepository::new(&db)
                .list(&h.session)
                .await
                .unwrap()
                .len(),
            1,
            "merged due triggers must produce one follow-up turn, not one per slot"
        );
        let settled = h
            .store
            .session_wakeup(&h.session, &created.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(settled.trigger_count, 1);
        assert!(settled.pending_since.is_none());
        assert_eq!(settled.pending_merged, 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_closed_session_does_not_fire_and_reopening_restores_unexpired_wakeups() {
        let h = harness(vec![answer("back")]).await;
        let created = h
            .store
            .create_session_wakeup(wakeup(&h.session, "watch", "Report changes.", 60))
            .await
            .unwrap();
        let expired = h
            .store
            .create_session_wakeup(NewSessionWakeup {
                session_id: h.session.clone(),
                name: "expired".into(),
                prompt: "Never run.".into(),
                interval_secs: 60,
                expires_at: Some(leveler_core::now() + chrono::Duration::seconds(30)),
            })
            .await
            .unwrap();
        let late = created.next_run_at + chrono::Duration::seconds(200);

        // No subscriber: the session is closed. Nothing fires and the due
        // slot stays due instead of advancing behind the user's back.
        h.runtime.drive_session_wakeups_at(late).await;
        let db = h.app.open_database().await.unwrap();
        assert!(
            TurnRepository::new(&db)
                .list(&h.session)
                .await
                .unwrap()
                .is_empty()
        );
        let still = h
            .store
            .session_wakeup(&h.session, &created.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(still.next_run_at, created.next_run_at);
        assert!(still.pending_since.is_none());
        assert_eq!(still.status(late), SessionWakeupStatus::Active);
        let expired_before_open = h
            .store
            .session_wakeup(&h.session, &expired.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            expired_before_open.status(late),
            SessionWakeupStatus::Expired
        );

        // Reopen the session well after the first slot but before the live
        // schedule is cancelled: the unexpired schedule resumes with one
        // catch-up turn, and the expired one never runs.
        let mut events = h.runtime.subscribe_session(&h.session);
        let live_now = created.next_run_at + chrono::Duration::seconds(1);
        assert!(live_now > expired_before_open.expires_at.unwrap());
        h.runtime.drive_session_wakeups_at(live_now).await;
        wait_event(&mut events, "reopened wakeup", |event| {
            prompt_text(event).is_some()
        })
        .await;
        wait_terminal(&mut events).await;
        let turns = TurnRepository::new(&db).list(&h.session).await.unwrap();
        assert_eq!(turns.len(), 1);
        let bodies = h.server.request_bodies().await;
        assert!(bodies.iter().all(|body| !body.contains("Never run.")));

        // Remove the live wakeup so only the expired one could run at `late`;
        // the later pass must not run it either.
        h.store
            .remove_session_wakeup(&h.session, &created.id)
            .await
            .unwrap();
        h.runtime.drive_session_wakeups_at(late).await;
        let expired_after = h
            .store
            .session_wakeup(&h.session, &expired.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(expired_after.status(late), SessionWakeupStatus::Expired);
        assert_eq!(expired_after.trigger_count, 0);
        assert_eq!(
            TurnRepository::new(&db)
                .list(&h.session)
                .await
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn archiving_stops_triggers_and_unarchiving_restores_them() {
        let h = harness(vec![answer("restored")]).await;
        let created = h
            .store
            .create_session_wakeup(wakeup(&h.session, "watch", "Report changes.", 60))
            .await
            .unwrap();
        let mut events = h.runtime.subscribe_session(&h.session);
        h.runtime
            .send(ClientCommand::ArchiveSession {
                session_id: h.session.clone(),
            })
            .await
            .unwrap();
        let db = h.app.open_database().await.unwrap();
        assert!(
            SessionRepository::new(&db)
                .get(&h.session)
                .await
                .unwrap()
                .is_some()
        );
        let due = created.next_run_at + chrono::Duration::seconds(1);
        h.runtime.drive_session_wakeups_at(due).await;
        assert!(
            TurnRepository::new(&db)
                .list(&h.session)
                .await
                .unwrap()
                .is_empty()
        );

        h.runtime
            .send(ClientCommand::UnarchiveSession {
                session_id: h.session.clone(),
            })
            .await
            .unwrap();
        h.runtime.drive_session_wakeups_at(due).await;
        wait_event(&mut events, "unarchived wakeup", |event| {
            prompt_text(event).is_some()
        })
        .await;
        wait_terminal(&mut events).await;
        assert_eq!(
            TurnRepository::new(&db)
                .list(&h.session)
                .await
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_wakeup_only_runs_in_its_own_session_even_when_another_is_open() {
        let h = harness(vec![answer("own session")]).await;
        let other = h
            .app
            .create_session(&ModelRef::new("mock", "m"), "other")
            .await
            .unwrap();
        let _other_events = h.runtime.subscribe_session(&other);
        let created = h
            .store
            .create_session_wakeup(wakeup(&h.session, "owner", "Report here.", 60))
            .await
            .unwrap();
        let due = created.next_run_at + chrono::Duration::seconds(1);

        // The owning session is closed while another session is open.
        h.runtime.drive_session_wakeups_at(due).await;
        let db = h.app.open_database().await.unwrap();
        let turns = TurnRepository::new(&db);
        assert!(turns.list(&h.session).await.unwrap().is_empty());
        assert!(turns.list(&other).await.unwrap().is_empty());
        assert_eq!(h.server.request_count(), 0);

        let mut events = h.runtime.subscribe_session(&h.session);
        h.runtime.drive_session_wakeups_at(due).await;
        wait_event(&mut events, "owner session wakeup", |event| {
            prompt_text(event).is_some()
        })
        .await;
        wait_terminal(&mut events).await;
        assert_eq!(turns.list(&h.session).await.unwrap().len(), 1);
        assert!(
            turns.list(&other).await.unwrap().is_empty(),
            "a wakeup must never start a turn in another session"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pending_user_input_takes_priority_over_a_waiting_wakeup() {
        let h = harness(vec![answer("after user")]).await;
        let created = h
            .store
            .create_session_wakeup(wakeup(&h.session, "watch", "Report changes.", 60))
            .await
            .unwrap();
        let mut events = h.runtime.subscribe_session(&h.session);
        let db = h.app.open_database().await.unwrap();
        leveler_storage::SessionInputRepository::new(&db)
            .admit(
                "pending-user",
                &h.session,
                None,
                "the user is typing",
                leveler_core::now(),
            )
            .await
            .unwrap();
        let due = created.next_run_at + chrono::Duration::seconds(1);
        h.runtime.drive_session_wakeups_at(due).await;
        assert!(
            TurnRepository::new(&db)
                .list(&h.session)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(h.server.request_count(), 0);
        let waiting = h
            .store
            .session_wakeup(&h.session, &created.id)
            .await
            .unwrap()
            .unwrap();
        assert!(waiting.pending_since.is_some());
        assert_eq!(waiting.trigger_count, 0);

        leveler_storage::SessionInputRepository::new(&db)
            .cancel_scoped(
                &h.session,
                &["pending-user"],
                "test cleared",
                leveler_core::now(),
            )
            .await
            .unwrap();
        h.runtime.drive_session_wakeups_at(due).await;
        wait_event(&mut events, "scheduled follow-up", |event| {
            prompt_text(event).is_some()
        })
        .await;
        wait_terminal(&mut events).await;
        assert_eq!(
            TurnRepository::new(&db)
                .list(&h.session)
                .await
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_spawned_driver_fires_a_due_wakeup_on_its_own() {
        let h = harness(vec![answer("timer fired")]).await;
        let created = h
            .store
            .create_session_wakeup(wakeup(&h.session, "timer", "Report changes.", 1))
            .await
            .unwrap();
        let mut events = h.runtime.subscribe_session(&h.session);
        h.runtime.spawn_session_wakeups();
        wait_event(&mut events, "timer wakeup", |event| {
            prompt_text(event).is_some_and(|text| text.contains("Report changes."))
        })
        .await;
        wait_terminal(&mut events).await;
        let settled = h
            .store
            .session_wakeup(&h.session, &created.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(settled.trigger_count, 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn deleting_a_session_removes_its_wakeups() {
        let h = harness(vec![answer("unused")]).await;
        let created = h
            .store
            .create_session_wakeup(wakeup(&h.session, "watch", "Report changes.", 60))
            .await
            .unwrap();
        h.runtime
            .send(ClientCommand::DeleteSession {
                session_id: h.session.clone(),
            })
            .await
            .unwrap();
        assert!(
            h.store
                .session_wakeup(&h.session, &created.id)
                .await
                .unwrap()
                .is_none(),
            "a deleted session must not leave wakeups behind"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_scheduled_turn_inherits_the_sessions_permission_mode() {
        let server = MockServer::start(vec![tool_call(
            "call-cmd",
            "command",
            &serde_json::json!({"command": "rm -rf /tmp/leveler-scheduled-denied", "background": false}),
        )])
        .await;
        let tmp = tempfile::tempdir().unwrap();
        write_config(tmp.path(), &server.base_url());
        let layout = Layout::from_parts(
            tmp.path().to_path_buf(),
            tmp.path().join("configs"),
            tmp.path().join("state"),
        );
        let app = Arc::new(
            Application::assemble(layout)
                .unwrap()
                .with_collaboration(leveler_agent::CollaborationMode::Chat),
        );
        let model = ModelRef::new("mock", "m");
        let session = app
            .create_session_with_mode(&model, "watch", PermissionProfile::RequestApproval)
            .await
            .unwrap();
        let runtime = Arc::new(InProcessRuntimeClient::new(
            app.clone(),
            model,
            PermissionProfile::RequestApproval,
            false,
        ));
        let store = app.schedule_manager().await.unwrap().store().clone();
        let created = store
            .create_session_wakeup(wakeup(&session, "watch", "Run the check.", 60))
            .await
            .unwrap();
        let mut events = runtime.subscribe_session(&session);
        runtime
            .drive_session_wakeups_at(created.next_run_at + chrono::Duration::seconds(1))
            .await;
        let _added = wait_event(&mut events, "scheduled message", |event| {
            prompt_text(event).is_some()
        })
        .await;
        let approval = wait_event(&mut events, "approval request", |event| {
            matches!(event, RuntimeEvent::ApprovalRequested { .. })
        })
        .await;
        match approval {
            RuntimeEvent::ApprovalRequested { request } => {
                assert_eq!(request.tool, "command");
            }
            other => panic!("unexpected event: {other:?}"),
        }
        runtime
            .send(ClientCommand::CancelCurrentTurn {
                session_id: session.clone(),
            })
            .await
            .unwrap();
        wait_terminal(&mut events).await;
    }
}
