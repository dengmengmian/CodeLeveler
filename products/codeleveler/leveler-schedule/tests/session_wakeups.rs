//! Session-scoped wakeup declarations: persistence, ownership, lifecycle and
//! due-slot coalescing. The runtime owns execution; this store owns only the
//! durable declaration and the pending state that merges due triggers.

use std::time::Duration;

use leveler_client_protocol::SessionId;
use leveler_schedule::{
    NewSessionWakeup, ScheduleError, ScheduleId, ScheduleStore, SessionWakeupStatus,
};

fn session(id: &str) -> SessionId {
    SessionId::new(id)
}

async fn store() -> (ScheduleStore, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let store = ScheduleStore::open(&tmp.path().join("schedules.db"))
        .await
        .unwrap();
    (store, tmp)
}

fn new(name: &str, prompt: &str, interval_secs: u64) -> NewSessionWakeup {
    NewSessionWakeup {
        session_id: session("owner"),
        name: name.into(),
        prompt: prompt.into(),
        interval_secs,
        expires_at: None,
    }
}

#[tokio::test]
async fn a_wakeup_is_durable_per_session_and_reads_back_exactly() {
    let (store, _tmp) = store().await;
    let created = store
        .create_session_wakeup(new(
            "watch peer",
            "Check the other agent's repository for new changes and report them here.",
            60,
        ))
        .await
        .unwrap();

    assert_eq!(created.session_id, session("owner"));
    assert_eq!(created.name, "watch peer");
    assert_eq!(created.interval_secs, 60);
    assert!(created.enabled);
    assert!(created.pending_since.is_none());
    assert_eq!(created.trigger_count, 0);
    assert_eq!(
        created.next_run_at,
        created.anchor_at + Duration::from_secs(60)
    );
    assert_eq!(
        created.status(leveler_core::now()),
        SessionWakeupStatus::Active
    );

    let reread = store
        .session_wakeup(&session("owner"), &created.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reread, created);
    assert!(
        store
            .session_wakeups(&session("other"))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .session_wakeup(&session("other"), &created.id)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn create_rejects_invalid_interval_prompt_expiry_and_name() {
    let (store, _tmp) = store().await;
    let now = leveler_core::now();

    let mut zero = new("zero", "prompt", 0);
    zero.interval_secs = 0;
    assert!(store.create_session_wakeup(zero).await.is_err());

    let mut empty_prompt = new("empty", "   ", 60);
    empty_prompt.prompt = "   ".into();
    assert!(store.create_session_wakeup(empty_prompt).await.is_err());

    let mut empty_name = new(" ", "prompt", 60);
    empty_name.name = " ".into();
    assert!(store.create_session_wakeup(empty_name).await.is_err());

    let mut past_expiry = new("past", "prompt", 60);
    past_expiry.expires_at = Some(now - chrono::Duration::seconds(1));
    assert!(store.create_session_wakeup(past_expiry).await.is_err());

    let mut too_long = new("long", "prompt", 60);
    too_long.prompt = "x".repeat(leveler_schedule::MAX_SESSION_WAKEUP_PROMPT_BYTES + 1);
    assert!(store.create_session_wakeup(too_long).await.is_err());

    assert!(
        store
            .session_wakeups(&session("owner"))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn pause_stops_due_generation_and_resume_reanchors_from_now() {
    let (store, _tmp) = store().await;
    let created = store
        .create_session_wakeup(new("watch", "report changes", 60))
        .await
        .unwrap();
    let due = created.next_run_at + chrono::Duration::seconds(1);

    let paused = store
        .pause_session_wakeup(&session("owner"), &created.id)
        .await
        .unwrap()
        .unwrap();
    assert!(!paused.enabled);
    assert_eq!(paused.status(due), SessionWakeupStatus::Paused);
    assert!(
        store.due_session_wakeups(due).await.unwrap().is_empty(),
        "a paused wakeup must not be dispatched"
    );

    let resumed_at = due + chrono::Duration::seconds(30);
    let resumed = store
        .resume_session_wakeup(&session("owner"), &created.id, resumed_at)
        .await
        .unwrap();
    assert!(resumed.enabled);
    assert_eq!(resumed.anchor_at, resumed_at);
    assert_eq!(
        resumed.next_run_at,
        resumed_at + chrono::Duration::seconds(60),
        "resuming starts a fresh interval instead of firing an overdue slot"
    );
    assert!(resumed.pending_since.is_none());
    assert!(
        store
            .due_session_wakeups(resumed_at)
            .await
            .unwrap()
            .is_empty()
    );
    let due_again = resumed.next_run_at + chrono::Duration::seconds(1);
    assert_eq!(store.due_session_wakeups(due_again).await.unwrap().len(), 1);
}

#[tokio::test]
async fn an_expired_wakeup_is_never_due_and_cannot_resume() {
    let (store, _tmp) = store().await;
    let now = leveler_core::now();
    let mut draft = new("short-lived", "report", 60);
    draft.expires_at = Some(now + chrono::Duration::seconds(120));
    let created = store.create_session_wakeup(draft).await.unwrap();
    let expired_at = created.expires_at.unwrap() + chrono::Duration::seconds(1);

    assert_eq!(created.status(expired_at), SessionWakeupStatus::Expired);
    assert!(
        store
            .due_session_wakeups(expired_at)
            .await
            .unwrap()
            .is_empty(),
        "an expired wakeup must not fire"
    );
    let error = store
        .resume_session_wakeup(&session("owner"), &created.id, expired_at)
        .await
        .unwrap_err();
    assert!(
        matches!(error, ScheduleError::Invalid(_)) && error.to_string().contains("expired"),
        "{error}"
    );
    let listed = store.session_wakeups(&session("owner")).await.unwrap();
    assert_eq!(listed[0].status(expired_at), SessionWakeupStatus::Expired);
}

#[tokio::test]
async fn repeated_due_slots_coalesce_into_one_pending_wake_until_settled() {
    let (store, _tmp) = store().await;
    let created = store
        .create_session_wakeup(new("watch", "report changes", 60))
        .await
        .unwrap();

    let first_due = created.next_run_at + chrono::Duration::seconds(1);
    let first = store
        .advance_session_wakeup(&created.id, first_due)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.pending_since, Some(first_due));
    assert_eq!(first.pending_merged, 1);
    assert!(first.next_run_at > first_due);
    let first_next = first.next_run_at;

    // The session was busy, so the next due slot also only merges.
    let second_due = first_next + chrono::Duration::seconds(1);
    let second = store
        .advance_session_wakeup(&created.id, second_due)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        second.pending_since,
        Some(first_due),
        "the pending wake keeps the first due instant"
    );
    assert_eq!(second.pending_merged, 2);
    assert!(second.next_run_at > second_due);
    assert_eq!(
        store.due_session_wakeups(second_due).await.unwrap().len(),
        1,
        "one pending wake exists, not one row per missed slot"
    );

    let settled = store
        .claim_session_wakeup(&created.id, second_due)
        .await
        .unwrap()
        .unwrap();
    assert!(settled.pending_since.is_none());
    assert_eq!(settled.pending_merged, 0);
    assert_eq!(settled.trigger_count, 1);
    assert_eq!(settled.last_triggered_at, Some(second_due));
    assert!(settled.last_error.is_none());
}

#[tokio::test]
async fn management_is_bound_to_the_owning_session() {
    let (store, _tmp) = store().await;
    let created = store
        .create_session_wakeup(new("watch", "report changes", 60))
        .await
        .unwrap();

    assert!(
        store
            .pause_session_wakeup(&session("intruder"), &created.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !store
            .remove_session_wakeup(&session("intruder"), &created.id)
            .await
            .unwrap()
    );
    assert!(
        store
            .session_wakeup(&session("owner"), &created.id)
            .await
            .unwrap()
            .is_some()
    );

    let unknown = ScheduleId::new("missing");
    let error = store
        .resume_session_wakeup(&session("owner"), &unknown, leveler_core::now())
        .await
        .unwrap_err();
    assert!(matches!(error, ScheduleError::NotFound(_)), "{error}");

    assert!(
        store
            .remove_session_wakeup(&session("owner"), &created.id)
            .await
            .unwrap()
    );
    assert!(
        store
            .session_wakeups(&session("owner"))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn clearing_a_session_removes_only_its_wakeups() {
    let (store, _tmp) = store().await;
    let mut other = new("other", "report", 30);
    other.session_id = session("other");
    let kept = store.create_session_wakeup(other).await.unwrap();
    let removed = store
        .create_session_wakeup(new("owner", "report", 30))
        .await
        .unwrap();

    assert_eq!(
        store
            .clear_session_wakeups(&session("owner"))
            .await
            .unwrap(),
        1
    );
    assert!(
        store
            .session_wakeup(&session("owner"), &removed.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .session_wakeup(&session("other"), &kept.id)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn only_one_consumer_can_take_a_pending_slot() {
    let (store, _tmp) = store().await;
    let wake = store
        .create_session_wakeup(new("watch", "report", 60))
        .await
        .unwrap();
    let due = wake.next_run_at;
    store.advance_session_wakeup(&wake.id, due).await.unwrap();
    let (a, b) = tokio::join!(
        store.claim_session_wakeup(&wake.id, due),
        store.claim_session_wakeup(&wake.id, due),
    );
    assert_ne!(a.unwrap().is_some(), b.unwrap().is_some());
}

#[tokio::test]
async fn a_delayed_consumer_cannot_claim_a_newer_or_expired_slot() {
    let (store, _tmp) = store().await;
    let mut draft = new("watch", "report", 60);
    let expiry = leveler_core::now() + chrono::Duration::minutes(5);
    draft.expires_at = Some(expiry);
    let wake = store.create_session_wakeup(draft).await.unwrap();
    let due = wake.next_run_at;
    store.advance_session_wakeup(&wake.id, due).await.unwrap();
    for stale in [due - chrono::Duration::seconds(1), expiry] {
        assert!(
            store
                .claim_session_wakeup(&wake.id, stale)
                .await
                .unwrap()
                .is_none()
        );
    }
}
