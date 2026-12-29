//! Per-session ownership of active interactive turns.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use leveler_core::{SessionId, TurnId};
use tokio_util::sync::CancellationToken;
use tokio_util::task::task_tracker::{TaskTracker, TaskTrackerToken};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum TurnAdmissionError {
    #[error("session {0} already has an active turn")]
    Busy(SessionId),
    #[error("interactive runtime is at its {0}-turn capacity")]
    Capacity(usize),
    /// The runtime is retiring — it agreed to hand over to a newer build and
    /// is waiting for its current work to finish. Taking new work here would
    /// postpone the handover indefinitely, which is exactly how a stale
    /// runtime survives forever.
    #[error("interactive runtime is retiring and is not taking new work")]
    Retiring,
}

#[derive(Clone)]
pub(crate) struct TurnLease {
    // A blocking driver may still use Tokio after publishing the terminal
    // and releasing its slot. Keep that lifetime separate from admission.
    _driver: TaskTrackerToken,
    session_id: SessionId,
    generation: u64,
    cancellation: CancellationToken,
    /// Set when the user asks to cancel the logical task rather than merely
    /// interrupt the running turn. The engine reads it at terminal time to
    /// distinguish `cancelled` from `interrupted`.
    task_cancel: Arc<AtomicBool>,
    /// Set when the user asks to interrupt this turn only. The engine reads it
    /// at terminal time so the durable terminal can say a person stopped it,
    /// while an unclean process exit still reads as an interruption.
    turn_cancel: Arc<AtomicBool>,
    steering: Arc<ActiveSteering>,
    /// The turn-scoped live model switch channel. `SelectModel` commits the
    /// session row and offers the new selection here; the running turn adopts
    /// it at its next request boundary. Removed with the turn.
    model_switch: Arc<leveler_agent::LiveModelSwitch>,
}

impl TurnLease {
    pub(crate) fn cancellation(&self) -> CancellationToken {
        self.cancellation.clone()
    }

    /// The explicit-task-cancellation flag this turn runs under.
    pub(crate) fn task_cancel(&self) -> Arc<AtomicBool> {
        self.task_cancel.clone()
    }

    /// The explicit-turn-interruption flag this turn runs under.
    pub(crate) fn turn_cancel(&self) -> Arc<AtomicBool> {
        self.turn_cancel.clone()
    }

    pub(crate) fn steering(&self) -> Arc<ActiveSteering> {
        self.steering.clone()
    }

    /// The turn-scoped live model switch channel this lease runs under.
    pub(crate) fn model_switch(&self) -> Arc<leveler_agent::LiveModelSwitch> {
        self.model_switch.clone()
    }

    /// The admission generation this lease represents. Late callbacks compare
    /// it so they can never mutate a newer turn admitted for the same session.
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }
}

struct ActiveTurn {
    generation: u64,
    cancellation: CancellationToken,
    task_cancel: Arc<AtomicBool>,
    turn_cancel: Arc<AtomicBool>,
    /// When the turn was admitted. Turns the count into an age a handover
    /// wait can show instead of a bare `1`.
    started_at: Instant,
    /// Last observable activity signal for this turn. Advanced by
    /// [`ActiveTurns::touch`], never inferred from model identity, task
    /// complexity, or log growth — a turn that is genuinely working keeps
    /// touching this, and one that never reaches its terminal does not.
    last_activity_at: Instant,
    /// The model this turn actually sends requests to. A configuration reload
    /// can change the session's NEXT model while this turn keeps running; the
    /// UI must be able to name what the live turn is using.
    run_model: Option<leveler_model::ModelRef>,
    /// The turn-scoped live model switch channel. Created with the admission,
    /// dropped with it: a selection offered after the turn ended belongs to
    /// the persisted row and the next turn.
    model_switch: Arc<leveler_agent::LiveModelSwitch>,
    /// The accepted input this turn was promoted from, if any. A retry of the
    /// same submission must not also queue it as a mid-turn steer.
    seed_input_id: Option<String>,
    /// Shared by the admission command and the drive's completion decision.
    steering: Arc<ActiveSteering>,
}

#[derive(Default)]
pub(crate) struct ActiveSteering {
    pub(crate) admission_closed: tokio::sync::Mutex<bool>,
    pub(crate) window: Mutex<Option<TurnId>>,
    // A wake-up hint for observation tools. The journal still owns pending state.
    pub(crate) input_signal: AtomicBool,
    pub(crate) changed: tokio::sync::Notify,
    /// Signalled after this turn releases its admission slot. A promotion
    /// driver waits on it so the next turn starts only once the stopped
    /// turn's executor is gone — never as a concurrent sibling.
    pub(crate) finished: tokio::sync::Notify,
    pub(crate) model_interrupt: Mutex<CancellationToken>,
}

/// The outcome of an atomic retirement decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RetireAdmission {
    /// Admission is now closed and nothing was owed.
    Accepted,
    /// Work is still owed or the idle observation expired. Admission stays open.
    Busy { active_turns: u32 },
    /// A previous request already closed admission.
    AlreadyRetiring,
}

/// A read-only view of one active turn, copied out without holding the map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActiveTurnSnapshot {
    pub(crate) session_id: SessionId,
    pub(crate) elapsed_ms: u64,
    pub(crate) idle_ms: u64,
}

pub(crate) struct ActiveTurns {
    active: Mutex<HashMap<SessionId, ActiveTurn>>,
    drivers: TaskTracker,
    next_generation: AtomicU64,
    capacity: usize,
    /// Shared with the runtime's shutdown flag: admission is where retiring
    /// has to bite, because reporting `accepting_work: false` while still
    /// accepting work is just a label.
    retiring: Arc<AtomicBool>,
}

impl Default for ActiveTurns {
    fn default() -> Self {
        Self {
            active: Mutex::new(HashMap::new()),
            drivers: TaskTracker::new(),
            next_generation: AtomicU64::new(0),
            capacity: 4,
            retiring: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl ActiveTurns {
    /// Share the runtime's retirement flag, so a retiring runtime actually
    /// refuses work rather than merely saying it would.
    pub(crate) fn with_retiring(retiring: Arc<AtomicBool>) -> Self {
        Self {
            retiring,
            ..Self::default()
        }
    }

    /// `(active main turns, admission capacity)` — the real limit `admit`
    /// enforces, surfaced for runtime health.
    pub(crate) fn load(&self) -> (usize, usize) {
        let active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        (active, self.capacity)
    }

    /// A completed turn still changes the epoch of the idle interval.
    pub(crate) fn idle_epoch(&self) -> Option<u64> {
        let active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        active
            .is_empty()
            .then(|| self.next_generation.load(Ordering::Relaxed))
    }

    pub(crate) fn admit(&self, session_id: &SessionId) -> Result<TurnLease, TurnAdmissionError> {
        // Take the admission lock BEFORE reading the retirement flag: retirement
        // is decided and committed inside this same lock (see
        // [`Self::retire_if_idle`]), so a turn can never be admitted after an
        // `Accepted` verdict, and a retirement can never be accepted while a
        // turn is mid-admission.
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.retiring.load(Ordering::SeqCst) {
            return Err(TurnAdmissionError::Retiring);
        }
        if active.contains_key(session_id) {
            return Err(TurnAdmissionError::Busy(session_id.clone()));
        }
        if active.len() >= self.capacity {
            return Err(TurnAdmissionError::Capacity(self.capacity));
        }
        let token = CancellationToken::new();
        let task_cancel = Arc::new(AtomicBool::new(false));
        let turn_cancel = Arc::new(AtomicBool::new(false));
        let steering = Arc::new(ActiveSteering::default());
        let model_switch = Arc::new(leveler_agent::LiveModelSwitch::new());
        let generation = self.next_generation.fetch_add(1, Ordering::Relaxed) + 1;
        let now = Instant::now();
        active.insert(
            session_id.clone(),
            ActiveTurn {
                generation,
                cancellation: token.clone(),
                task_cancel: task_cancel.clone(),
                turn_cancel: turn_cancel.clone(),
                started_at: now,
                last_activity_at: now,
                run_model: None,
                model_switch: model_switch.clone(),
                seed_input_id: None,
                steering: steering.clone(),
            },
        );
        Ok(TurnLease {
            _driver: self.drivers.token(),
            session_id: session_id.clone(),
            generation,
            cancellation: token,
            task_cancel,
            turn_cancel,
            steering,
            model_switch,
        })
    }

    /// Decide whether this runtime may retire now, and commit the decision.
    ///
    /// ONE critical section decides and closes admission, which is the whole
    /// point: reading `active_turns == 0` outside the admission lock and
    /// setting the flag afterwards would let a turn slip in between the two,
    /// so the caller would be told "idle" about a runtime that is no longer
    /// idle. Sharing `admit`'s lock makes that interleaving impossible.
    ///
    /// A busy verdict reports the turns still running. A zero count means the
    /// idle observation changed and the caller must sample background work again.
    pub(crate) fn retire_if_idle(&self, idle_epoch: Option<u64>) -> RetireAdmission {
        let active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.retiring.load(Ordering::SeqCst) {
            return RetireAdmission::AlreadyRetiring;
        }
        if !active.is_empty() || idle_epoch != Some(self.next_generation.load(Ordering::Relaxed)) {
            return RetireAdmission::Busy {
                active_turns: active.len() as u32,
            };
        }
        // Commit while still holding the lock: from this instant no new turn can
        // be admitted, and the emptiness this decision was based on cannot
        // change underneath it.
        match self
            .retiring
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        {
            Ok(_) => RetireAdmission::Accepted,
            Err(_) => RetireAdmission::AlreadyRetiring,
        }
    }

    /// Whether admission is closed for retirement.
    pub(crate) fn is_retiring(&self) -> bool {
        self.retiring.load(Ordering::SeqCst)
    }

    /// Whether a main turn is currently running for this session.
    ///
    /// Used to decide whether mid-turn input can be steered into the running
    /// loop or should be rejected so the caller submits it normally.
    pub(crate) fn is_running(&self, session_id: &SessionId) -> bool {
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(session_id)
    }

    /// Whether the admitted attempt has durably started a turn.
    ///
    /// An admission exists from the moment a submission is accepted, but the
    /// turn is only real once `TurnStarted` was observed. A refused attempt
    /// (the crash-recovery gate, an ownership conflict) never reaches that
    /// point, so its dangling calls are crash residue a client must be able
    /// to see — unlike the open calls of a genuinely running turn.
    pub(crate) fn has_started_turn(&self, session_id: &SessionId) -> bool {
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .is_some_and(|turn| {
                turn.steering
                    .window
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_some()
            })
    }

    pub(crate) fn steering(&self, session_id: &SessionId) -> Option<Arc<ActiveSteering>> {
        self.observe_steering(session_id, || ())
            .map(|(steering, ())| steering)
    }

    /// Subscribe while this turn still owns the publication boundary.
    /// `observe` must not read ActiveTurns again.
    pub(crate) fn observe_steering<T>(
        &self,
        session_id: &SessionId,
        observe: impl FnOnce() -> T,
    ) -> Option<(Arc<ActiveSteering>, T)> {
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .map(|turn| (turn.steering.clone(), observe()))
    }

    /// Record observable progress for a running turn. A no-op when the session
    /// has no active turn, so an event that arrives after terminal publication
    /// can never resurrect a stale entry or advance a newer turn's clock.
    pub(crate) fn touch(&self, session_id: &SessionId) {
        if let Some(turn) = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(session_id)
        {
            turn.last_activity_at = Instant::now();
        }
    }

    /// Name the accepted input this turn starts from. Only the live turn can
    /// own it: a late call after terminal publication is a no-op.
    pub(crate) fn set_seed_input(&self, session_id: &SessionId, id: Option<String>) {
        if let Some(turn) = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(session_id)
        {
            turn.seed_input_id = id;
        }
    }

    /// The accepted input this session's live turn will consume as its opening
    /// message.
    pub(crate) fn seed_input_id(&self, session_id: &SessionId) -> Option<String> {
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .and_then(|turn| turn.seed_input_id.clone())
    }

    /// Record which model this turn is actually using. A no-op after terminal
    /// publication, so a late call cannot describe a newer turn.
    pub(crate) fn note_model(&self, session_id: &SessionId, model: &leveler_model::ModelRef) {
        if let Some(turn) = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(session_id)
        {
            turn.run_model = Some(model.clone());
        }
    }

    /// Record the executing model only for the admission generation that
    /// reported it. A late adoption report from an older turn cannot overwrite
    /// the model of a newer turn admitted for the same session.
    pub(crate) fn note_model_for(
        &self,
        session_id: &SessionId,
        generation: u64,
        model: &leveler_model::ModelRef,
    ) {
        if let Some(turn) = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(session_id)
            && turn.generation == generation
        {
            turn.run_model = Some(model.clone());
        }
    }

    /// The structured live model-switch state for `configured`, read from the
    /// session's active turn. `None` when no turn is running.
    pub(crate) fn model_switch_status(
        &self,
        session_id: &SessionId,
        configured: &leveler_model::ModelRef,
    ) -> Option<leveler_agent::ModelSwitchStatus> {
        let switch = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .map(|turn| turn.model_switch.clone())?;
        switch.status_for(configured)
    }

    /// Record that a committed selection could not be offered to the session's
    /// live turn. Returns false when nothing is running.
    pub(crate) fn reject_model_offer(
        &self,
        session_id: &SessionId,
        model: &leveler_model::ModelRef,
        reason: leveler_agent::SwitchRejection,
    ) -> bool {
        let switch = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .map(|turn| turn.model_switch.clone());
        match switch {
            Some(switch) => {
                switch.reject_without_offer(model, reason);
                true
            }
            None => false,
        }
    }

    /// The model the RUNNING turn uses, when one is active. `None` means no
    /// turn is running (the caller reads the session's next model instead).
    pub(crate) fn run_model(&self, session_id: &SessionId) -> Option<leveler_model::ModelRef> {
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .and_then(|turn| turn.run_model.clone())
    }

    /// Offer a committed model selection to the session's live turn.
    ///
    /// The session row is already the authority for the choice; this only
    /// hands the newest not-yet-adopted selection to the running loop. A
    /// `false` result means nothing was running, and the next turn's own
    /// config read applies the choice.
    pub(crate) fn offer_model(
        &self,
        session_id: &SessionId,
        request: leveler_agent::ModelSwitchRequest,
    ) -> bool {
        let active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match active.get(session_id) {
            Some(turn) => {
                turn.model_switch.offer(request);
                true
            }
            None => false,
        }
    }

    /// Read-only snapshots of every active turn, oldest first — the facts a
    /// handover wait shows in place of a bare count. Copies out under one lock
    /// acquisition; callers never see the map itself.
    pub(crate) fn snapshots(&self) -> Vec<ActiveTurnSnapshot> {
        let now = Instant::now();
        let active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut out: Vec<ActiveTurnSnapshot> = active
            .iter()
            .map(|(session_id, turn)| ActiveTurnSnapshot {
                session_id: session_id.clone(),
                elapsed_ms: now.duration_since(turn.started_at).as_millis() as u64,
                idle_ms: now.duration_since(turn.last_activity_at).as_millis() as u64,
            })
            .collect();
        out.sort_by(|a, b| b.elapsed_ms.cmp(&a.elapsed_ms));
        out
    }

    pub(crate) fn cancel(&self, session_id: &SessionId) -> bool {
        self.cancel_for(session_id, None)
    }

    pub(crate) fn cancel_for(
        &self,
        session_id: &SessionId,
        expected: Option<&Arc<ActiveSteering>>,
    ) -> bool {
        if let Some(turn) = self.active.lock().unwrap().get(session_id)
            && expected.is_none_or(|slot| Arc::ptr_eq(slot, &turn.steering))
        {
            turn.turn_cancel.store(true, Ordering::SeqCst);
            turn.cancellation.cancel();
            true
        } else {
            false
        }
    }

    /// Cancel the LOGICAL task: mark the running turn as an explicit task
    /// cancellation (so its terminal is `cancelled`, not resumable
    /// `interrupted`) and stop it.
    ///
    /// Returns `false` when nothing is running — the caller then commits the
    /// cancellation against the persisted task instead.
    pub(crate) fn cancel_task(&self, session_id: &SessionId) -> bool {
        self.cancel_task_for(session_id, None)
    }

    /// The steering slot is unique to an admission, even across work windows.
    pub(crate) fn cancel_task_for(
        &self,
        session_id: &SessionId,
        expected: Option<&Arc<ActiveSteering>>,
    ) -> bool {
        if let Some(turn) = self.active.lock().unwrap().get(session_id)
            && expected.is_none_or(|slot| Arc::ptr_eq(slot, &turn.steering))
        {
            turn.task_cancel.store(true, Ordering::SeqCst);
            turn.cancellation.cancel();
            true
        } else {
            false
        }
    }

    /// Release only the epoch represented by `lease`. Repeating release is
    /// harmless, and a stale turn can never remove a newer turn admitted for
    /// the same session after terminal publication.
    pub(crate) fn finish(&self, lease: &TurnLease) -> bool {
        self.finish_with(lease, || {})
    }

    /// Publish the terminal and release its admission as one synchronized
    /// boundary. A consumer awakened by publication cannot observe the old
    /// turn as busy, and a new turn cannot overtake its terminal event.
    /// `publish` must be synchronous and must not call back into ActiveTurns.
    pub(crate) fn finish_with(&self, lease: &TurnLease, publish: impl FnOnce()) -> bool {
        let mut active = self.active.lock().unwrap();
        let owns_slot = active
            .get(&lease.session_id)
            .is_some_and(|turn| turn.generation == lease.generation);
        if owns_slot {
            let finished = active
                .get(&lease.session_id)
                .map(|turn| turn.steering.clone());
            publish();
            active.remove(&lease.session_id);
            drop(active);
            if let Some(steering) = finished {
                steering.finished.notify_waiters();
            }
            return true;
        }
        false
    }

    pub(crate) fn cancel_all(&self) {
        for (_, turn) in self.active.lock().unwrap().drain() {
            turn.cancellation.cancel();
        }
    }

    /// Called after admission closes. Even cancelled slots have to drop
    /// their last driver lease before the host can tear down Tokio.
    pub(crate) async fn drain_drivers(&self) {
        self.drivers.close();
        self.drivers.wait().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn retirement_waits_for_driver_cleanup_after_a_slot_is_released() {
        let turns = ActiveTurns::default();
        let lease = turns.admit(&SessionId::new("s")).unwrap();
        let cleanup = lease.clone();
        turns.retiring.store(true, Ordering::SeqCst);
        turns.cancel_all();
        assert!(lease.cancellation().is_cancelled());
        assert_eq!(turns.load().0, 0);
        drop(lease);
        let drain = turns.drain_drivers();
        tokio::pin!(drain);
        tokio::select! {
            biased;
            _ = &mut drain => panic!("driver still owns a cleanup lease"),
            _ = std::future::ready(()) => {}
        }
        drop(cleanup);
        drain.await;
    }

    /// The defect this test exists for: `accepting_work: false` was reported
    /// while admission still said yes. A runtime that keeps taking work never
    /// reaches the idle it promised to retire at, so the handover never
    /// happens — the stale runtime simply outlives everyone.
    #[test]
    fn a_retiring_runtime_refuses_new_turns() {
        let retiring = Arc::new(AtomicBool::new(false));
        let turns = ActiveTurns::with_retiring(retiring.clone());
        let session = SessionId::new("s1");

        let admitted = turns.admit(&session).expect("a live runtime takes work");
        turns.finish(&admitted);
        drop(admitted);

        retiring.store(true, Ordering::SeqCst);
        assert!(
            matches!(turns.admit(&session), Err(TurnAdmissionError::Retiring)),
            "a retiring runtime must refuse work, not merely report that it would"
        );
    }

    /// The retirement decision itself: `Busy` is a refusal that changes
    /// NOTHING. This is the difference between asking and telling — the old
    /// fire-and-forget shutdown stopped admitting work even when it was asked
    /// by a client that was wrong about the runtime being idle.
    #[test]
    fn a_busy_retirement_decision_leaves_admission_open() {
        let turns = ActiveTurns::default();
        let running = SessionId::new("running");
        let lease = turns.admit(&running).unwrap();

        assert_eq!(
            turns.retire_if_idle(turns.idle_epoch()),
            RetireAdmission::Busy { active_turns: 1 }
        );
        assert!(!turns.is_retiring(), "a refusal must not close admission");
        assert!(
            !lease.cancellation().is_cancelled(),
            "a refusal must not touch the running work"
        );
        assert!(
            turns.admit(&SessionId::new("other")).is_ok(),
            "other sessions must keep working after a deferred upgrade"
        );
    }

    /// An idle runtime commits: admission closes in the same critical section
    /// the emptiness was read in, so nothing can slip in behind the verdict.
    #[test]
    fn an_idle_retirement_decision_closes_admission_atomically() {
        let turns = ActiveTurns::default();
        assert_eq!(
            turns.retire_if_idle(turns.idle_epoch()),
            RetireAdmission::Accepted
        );
        assert!(turns.is_retiring());
        assert!(matches!(
            turns.admit(&SessionId::new("late")),
            Err(TurnAdmissionError::Retiring)
        ));
        assert_eq!(
            turns.retire_if_idle(turns.idle_epoch()),
            RetireAdmission::AlreadyRetiring
        );
    }

    #[test]
    fn a_completed_turn_invalidates_an_earlier_idle_observation() {
        let turns = ActiveTurns::default();
        let epoch = turns.idle_epoch();
        let lease = turns.admit(&SessionId::new("brief")).unwrap();
        assert!(turns.finish(&lease));
        assert_eq!(
            turns.retire_if_idle(epoch),
            RetireAdmission::Busy { active_turns: 0 }
        );
        assert!(!turns.is_retiring());
    }

    /// The race the atomic decision exists for: a turn must never be admitted
    /// after an `Accepted` verdict, however the two interleave. Both sides take
    /// the same lock, so exactly one of the two orders is possible.
    #[test]
    fn a_turn_is_never_admitted_after_an_accepted_retirement() {
        for attempt in 0..200 {
            let turns = Arc::new(ActiveTurns::default());
            let admitted = Arc::new(AtomicBool::new(false));

            let retirer = {
                let turns = turns.clone();
                std::thread::spawn(move || turns.retire_if_idle(turns.idle_epoch()))
            };
            let admitter = {
                let turns = turns.clone();
                let admitted = admitted.clone();
                std::thread::spawn(move || {
                    if turns.admit(&SessionId::new("racer")).is_ok() {
                        admitted.store(true, Ordering::SeqCst);
                    }
                })
            };
            let verdict = retirer.join().unwrap();
            admitter.join().unwrap();

            if verdict == RetireAdmission::Accepted {
                assert!(
                    !admitted.load(Ordering::SeqCst),
                    "attempt {attempt}: a turn was admitted after the runtime committed to retire"
                );
            } else {
                assert_eq!(
                    verdict,
                    RetireAdmission::Busy { active_turns: 1 },
                    "attempt {attempt}: only Busy or Accepted is possible"
                );
                assert!(
                    admitted.load(Ordering::SeqCst),
                    "attempt {attempt}: Busy must mean the turn is genuinely admitted"
                );
                assert!(
                    !turns.is_retiring(),
                    "attempt {attempt}: Busy changed state"
                );
            }
        }
    }

    /// A late adoption callback from an older admission generation must never
    /// overwrite the executing model recorded for a newer turn of the same
    /// session.
    #[test]
    fn a_late_model_report_cannot_pollute_a_newer_turn() {
        let turns = ActiveTurns::default();
        let session = SessionId::new("same");
        let first = turns.admit(&session).unwrap();
        let first_generation = first.generation();
        assert!(turns.finish(&first));
        let second = turns.admit(&session).unwrap();
        turns.note_model(&session, &leveler_model::ModelRef::new("p", "new-turn"));
        turns.note_model_for(
            &session,
            first_generation,
            &leveler_model::ModelRef::new("p", "old-turn"),
        );
        assert_eq!(
            turns.run_model(&session),
            Some(leveler_model::ModelRef::new("p", "new-turn")),
            "the stale generation's report must be ignored"
        );
        turns.note_model_for(
            &session,
            second.generation(),
            &leveler_model::ModelRef::new("p", "adopted"),
        );
        assert_eq!(
            turns.run_model(&session),
            Some(leveler_model::ModelRef::new("p", "adopted"))
        );
    }

    /// Offering a committed model whose overrides failed clears any older
    /// pending selection and exposes the structured rejection for the
    /// committed one.
    #[test]
    fn rejecting_an_unofferable_selection_drops_an_older_offer_in_the_runtime() {
        let turns = ActiveTurns::default();
        let session = SessionId::new("s");
        let lease = turns.admit(&session).unwrap();
        let older = leveler_model::ModelRef::new("p", "older");
        let newer = leveler_model::ModelRef::new("p", "newer");
        let notified = Arc::new(Mutex::new(Vec::new()));
        {
            let notified = notified.clone();
            lease
                .model_switch()
                .attach_host(leveler_agent::LiveModelSwitchHost {
                    applied: Box::new(|_| {}),
                    rejected: Box::new(move |model, reason| {
                        notified.lock().unwrap().push((model.clone(), reason));
                    }),
                });
        }
        assert!(turns.offer_model(
            &session,
            leveler_agent::ModelSwitchRequest {
                model: older.clone(),
                overrides: None,
            }
        ));
        assert!(turns.reject_model_offer(
            &session,
            &newer,
            leveler_agent::SwitchRejection::ExecutionOverridesUnavailable("bad".into()),
        ));
        assert_eq!(
            notified.lock().unwrap().as_slice(),
            &[(
                newer.clone(),
                leveler_agent::SwitchRejection::ExecutionOverridesUnavailable("bad".into())
            )],
            "the host is told about the rejected committed selection"
        );
        assert!(lease.model_switch().take().is_none());
        assert_eq!(
            turns.model_switch_status(&session, &newer),
            Some(leveler_agent::ModelSwitchStatus::Rejected(
                newer,
                leveler_agent::SwitchRejection::ExecutionOverridesUnavailable("bad".into()),
            ))
        );
        assert_eq!(turns.model_switch_status(&session, &older), None);
    }

    #[test]
    fn same_session_has_exactly_one_active_turn() {
        let turns = ActiveTurns::default();
        let session = SessionId::new("a");
        let first = turns.admit(&session).unwrap();
        assert!(matches!(
            turns.admit(&session),
            Err(TurnAdmissionError::Busy(id)) if id == session
        ));
        assert!(
            !first.cancellation().is_cancelled(),
            "rejected admission must not replace it"
        );
    }

    #[test]
    fn text_goal_cancel_cannot_signal_a_new_admission() {
        let turns = ActiveTurns::default();
        let session = SessionId::new("swap");
        let old = turns.admit(&session).unwrap();
        assert!(turns.finish(&old));
        let new = turns.admit(&session).unwrap();
        assert!(!turns.cancel_task_for(&session, Some(&old.steering())));
        assert!(!turns.cancel_for(&session, Some(&old.steering())));
        assert!(!new.turn_cancel().load(Ordering::SeqCst));
        assert!(!new.task_cancel().load(Ordering::SeqCst));
        assert!(!new.cancellation().is_cancelled());
        assert!(turns.cancel_for(&session, Some(&new.steering())));
        assert!(new.turn_cancel().load(Ordering::SeqCst));
        assert!(!new.task_cancel().load(Ordering::SeqCst));
    }

    #[test]
    fn cancel_is_scoped_to_the_target_session() {
        let turns = ActiveTurns::default();
        let a = SessionId::new("a");
        let b = SessionId::new("b");
        let token_a = turns.admit(&a).unwrap();
        let token_b = turns.admit(&b).unwrap();

        assert!(turns.cancel(&a));
        assert!(token_a.cancellation().is_cancelled());
        assert!(!token_b.cancellation().is_cancelled());
        assert!(!turns.cancel(&SessionId::new("missing")));
    }

    /// The explicit-task-cancel flag is shared with the lease: the engine reads
    /// the same flag the runtime sets, so a cooperative stop becomes terminal.
    #[test]
    fn cancel_task_marks_the_lease_and_interrupt_does_not() {
        let turns = ActiveTurns::default();
        let session = SessionId::new("cancel-task-share");
        let lease = turns.admit(&session).unwrap();
        assert!(!lease.task_cancel().load(Ordering::SeqCst));

        assert!(turns.cancel_task(&session));
        assert!(lease.task_cancel().load(Ordering::SeqCst));
        assert!(lease.cancellation().is_cancelled());

        // A plain interrupt must not mark the task as cancelled.
        let other = SessionId::new("plain-interrupt");
        let plain = turns.admit(&other).unwrap();
        assert!(turns.cancel(&other));
        assert!(!plain.task_cancel().load(Ordering::SeqCst));
    }

    #[test]
    fn capacity_is_explicit_and_finishing_releases_it() {
        let turns = ActiveTurns {
            capacity: 2,
            ..Default::default()
        };
        let a = SessionId::new("a");
        let b = SessionId::new("b");
        let lease_a = turns.admit(&a).unwrap();
        turns.admit(&b).unwrap();
        assert!(matches!(
            turns.admit(&SessionId::new("c")),
            Err(TurnAdmissionError::Capacity(2))
        ));
        turns.finish(&lease_a);
        assert!(turns.admit(&SessionId::new("c")).is_ok());
    }

    #[test]
    fn a_stale_release_cannot_remove_a_newer_turn_for_the_same_session() {
        let turns = ActiveTurns::default();
        let session = SessionId::new("same-session");
        let old = turns.admit(&session).unwrap();
        assert!(turns.finish(&old));

        let current = turns.admit(&session).unwrap();
        let mut published = false;
        assert!(!turns.finish_with(&old, || published = true));
        assert!(
            !published,
            "a stale turn must not publish a terminal for a newer epoch"
        );
        assert!(
            !turns.finish(&old),
            "the old wrapper's late release must be an idempotent no-op"
        );
        assert!(turns.is_running(&session));
        assert!(matches!(
            turns.admit(&session),
            Err(TurnAdmissionError::Busy(id)) if id == session
        ));
        assert!(turns.cancel(&session));
        assert!(current.cancellation().is_cancelled());
    }

    /// The snapshot is the fact a handover shows: an age, and how long since
    /// the turn last did anything observable. The age is real elapsed time —
    /// it grows with the wait — and both fields disappear with the turn.
    #[test]
    fn a_snapshot_reports_age_and_idle_and_lives_only_while_the_turn_does() {
        let turns = ActiveTurns::default();
        let session = SessionId::new("s1");
        let began = Instant::now();
        let lease = turns.admit(&session).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));

        let snapshot = turns.snapshots();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].session_id, session);
        // Bounded by the wait this test itself measured rather than by a fixed
        // millisecond budget: a busy runner can spend far longer than that
        // between `admit` and the read, and an age that tracks real time is
        // the property, not a small number.
        assert!(snapshot[0].elapsed_ms >= 15, "{:?}", snapshot[0]);
        assert!(
            snapshot[0].elapsed_ms <= began.elapsed().as_millis() as u64,
            "{:?}",
            snapshot[0]
        );
        // Idle begins at the same instant as the age and never leads it.
        assert!(snapshot[0].idle_ms >= 15, "{:?}", snapshot[0]);
        assert!(
            snapshot[0].idle_ms <= snapshot[0].elapsed_ms,
            "{:?}",
            snapshot[0]
        );

        turns.finish(&lease);
        assert!(turns.snapshots().is_empty());
    }

    /// `touch` is the only thing that advances the activity clock, and it can
    /// never resurrect a turn that has already finished.
    #[test]
    fn touch_advances_the_activity_clock_within_a_live_turn_only() {
        let turns = ActiveTurns::default();
        let session = SessionId::new("s1");
        let lease = turns.admit(&session).unwrap();

        std::thread::sleep(std::time::Duration::from_millis(20));
        let idle_before = turns.snapshots()[0].idle_ms;
        assert!(idle_before >= 15, "{idle_before}");

        turns.touch(&session);
        let after = turns.snapshots();
        assert!(after[0].idle_ms <= 5, "{:?}", after[0]);
        assert!(
            after[0].elapsed_ms > after[0].idle_ms,
            "elapsed keeps running while idle resets: {:?}",
            after[0]
        );

        turns.finish(&lease);
        turns.touch(&session);
        assert!(
            turns.snapshots().is_empty(),
            "a late event must not resurrect a finished turn"
        );
    }
}
