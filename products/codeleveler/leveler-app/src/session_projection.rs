//! One status projection for live snapshots, restored sessions and the task directory.
use base64::Engine as _;
use leveler_client_protocol::{ClientError, UiTaskStatus, UiTaskTerminal};
use leveler_core::{BootId, BootLiveness, BootLivenessProbe};
use leveler_model::{ContentPart, Message, StoredImageRef};
use leveler_storage::SessionFacts;
use sha2::{Digest, Sha256};

/// The client-facing spelling of a session workspace.
///
/// The durable record keeps the canonical path, which on Windows carries the
/// `\\?\` verbatim prefix. That prefix is correct for I/O and wrong in a
/// header, a picker or a task row: clients get the same location in the form a
/// user can read and pass back as an ordinary path.
pub(crate) fn project_workspace_path(repository: Option<&str>) -> Option<String> {
    repository.map(|path| leveler_core::path::display_path(std::path::Path::new(path)).into_owned())
}

/// The stored-image refs a persisted message carries, in content order.
///
/// An image part's media type is the runtime's own normalized type; the key is
/// the SHA-256 of the exact bytes, which is the media store's key. A part that
/// cannot be decoded contributes no ref while the count still reports it, so a
/// corrupt row degrades to "image unavailable" instead of failing the whole
/// transcript.
pub fn stored_image_refs(message: &Message) -> Vec<StoredImageRef> {
    message
        .content
        .iter()
        .filter_map(|part| match part {
            ContentPart::Image {
                source: leveler_model::ImageSource::Base64 { media_type, data },
            } => {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .ok()?;
                let (width, height) = png_dimensions(&bytes);
                Some(StoredImageRef {
                    sha256: format!("{:x}", Sha256::digest(&bytes)),
                    mime_type: media_type.clone(),
                    width,
                    height,
                    name: None,
                })
            }
            _ => None,
        })
        .collect()
}

/// Width and height from a PNG's IHDR, without decoding the pixels. Anything
/// that is not a PNG has unknown dimensions; the store still serves its bytes.
fn png_dimensions(bytes: &[u8]) -> (Option<u32>, Option<u32>) {
    if bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") && &bytes[12..16] == b"IHDR" {
        let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        (Some(width), Some(height))
    } else {
        (None, None)
    }
}

/// Project a title using the same first-message policy as interactive sessions.
pub fn project_title(title: Option<&str>, goal: &str, first_user_text: Option<&str>) -> String {
    // A stored title is a user decision (rename or first-message naming).
    if let Some(title) = title.map(str::trim).filter(|title| !title.is_empty()) {
        return title.to_owned();
    }
    if goal != "interactive session" && !goal.trim().is_empty() {
        return goal.to_owned();
    }
    first_user_text
        .and_then(title_from_first_message)
        .unwrap_or_else(|| goal.to_owned())
}

/// Derive the bounded title from the first sentence of the first nonempty line.
pub fn title_from_first_message(content: &str) -> Option<String> {
    let line = content
        .trim()
        .lines()
        .find(|line| !line.trim().is_empty())?
        .trim();
    let sentence = line
        .split(['。', '？', '！', '?', '!', '；', ';'])
        .next()
        .unwrap_or(line)
        .trim();
    let title: String = sentence.chars().take(40).collect();
    (!title.is_empty()).then_some(title)
}

/// The goal the session's RUNNING turn was opened for, from its durable
/// write-ahead payload.
///
/// Two goals can be owed at the same time: an earlier one the user paused, and
/// a new one this session is executing. Which one a client must show is the
/// goal the live turn serves — never "the first running row", which would
/// present the paused goal's wait while the other one runs. `None` when no turn
/// is running, or when the running turn carries no binding (an ordinary Chat
/// turn).
pub fn running_turn_goal(turns: &[leveler_storage::TurnRecord]) -> Option<leveler_core::GoalId> {
    turns.iter().rev().find_map(|turn| {
        let payload = turn.payload.as_deref()?;
        leveler_engine::decode_turn_continuation(payload)
            .ok()
            .and_then(|lineage| lineage.goal_id)
    })
}

/// Choose the goal a snapshot projects as the session's execution task.
///
/// The live turn's own binding outranks the row order: an executing goal is a
/// fact about THIS window, while an older running row is only work that is
/// still owed. With no bound goal the first owed goal stands (that is the
/// single-goal case, and the one a reconnecting client restores).
pub fn project_execution_goal<'a>(
    goals: &'a [leveler_storage::GoalRecord],
    executing: Option<&leveler_core::GoalId>,
) -> Option<&'a leveler_storage::GoalRecord> {
    let mut owed = goals
        .iter()
        .filter(|goal| goal.state == leveler_storage::GoalState::Running);
    let first = owed.next()?;
    let Some(executing) = executing else {
        return Some(first);
    };
    if &first.id == executing {
        return Some(first);
    }
    goals
        .iter()
        .find(|goal| goal.state == leveler_storage::GoalState::Running && &goal.id == executing)
        .or(Some(first))
}

/// Whether the session's live window is executing this goal.
///
/// A live turn in the session is not by itself execution of an owed goal: a
/// chat round that follows a blocked window runs while the goal is still
/// owed, and calling that goal "running" is false. The live turn's own goal
/// lineage is the authority. A goal-routed submit without recorded lineage (a
/// legacy or resumed turn) is the one case where the session axis is the
/// structured fact that the window is goal work.
pub fn goal_window_running(
    goal: &leveler_storage::GoalRecord,
    executing: Option<&leveler_core::GoalId>,
    runtime_active: bool,
    goal_routes_submits: bool,
) -> bool {
    if !runtime_active || goal.user_paused_at.is_some() {
        return false;
    }
    match executing {
        Some(id) => id == &goal.id,
        None => goal_routes_submits,
    }
}

/// Project only durable task evidence or the current runtime's actual waiter.
/// A boot's existence cannot prove a pending approval; only `waiting` may do so.
pub fn project_task(
    facts: &SessionFacts,
    liveness: &dyn BootLivenessProbe,
    live: bool,
    waiting: bool,
) -> Result<(UiTaskStatus, Option<UiTaskTerminal>), ClientError> {
    if let Some(row) = &facts.terminal {
        let newer_start = facts
            .latest_start_sequence
            .is_some_and(|sequence| sequence > row.sequence);
        // A newly admitted turn can exist before its first event is appended.
        let newer_turn = facts.turns.last().is_some_and(|turn| {
            facts
                .terminal_turn_ordinal
                .is_none_or(|ordinal| turn.ordinal > ordinal)
        });
        if !newer_start && !newer_turn {
            if row.schema_version > leveler_storage::EVENT_SCHEMA_VERSION {
                return Err(ClientError::Runtime(
                    "task terminal schema is newer than this reader".into(),
                ));
            }
            let event = leveler_engine::EngineEvent::from_payload(&row.payload)
                .map_err(|error| ClientError::Runtime(format!("task terminal: {error}")))?;
            let leveler_engine::EngineEvent::TaskFinished {
                outcome,
                stop,
                reason,
                warnings,
                ..
            } = event
            else {
                return Err(ClientError::Runtime(
                    "task_finished row carried a different event".into(),
                ));
            };
            use leveler_lifecycle::{StopReason, TaskOutcome};
            let status = match outcome {
                TaskOutcome::Cancelled => UiTaskStatus::Cancelled,
                TaskOutcome::Interrupted => UiTaskStatus::Interrupted,
                TaskOutcome::Failed => UiTaskStatus::Failed,
                TaskOutcome::Blocked => UiTaskStatus::Blocked,
                // A yielded window is not a verdict on the objective: the goal
                // is still owed and the runtime continues it. Until that next
                // window starts, the durable reading is "not finished"; the
                // terminal row carries `stop: "yielded"` for machine readers.
                TaskOutcome::Yielded => UiTaskStatus::Incomplete,
                TaskOutcome::BudgetLimited => UiTaskStatus::Incomplete,
                TaskOutcome::Completed => match stop {
                    Some(StopReason::Completed) => UiTaskStatus::Completed,
                    Some(StopReason::Answered) => UiTaskStatus::Answered,
                    Some(StopReason::Blocked) => UiTaskStatus::Blocked,
                    Some(StopReason::Yielded) => UiTaskStatus::Incomplete,
                    Some(
                        StopReason::Incomplete
                        | StopReason::BudgetExhausted
                        | StopReason::TurnLimitReached
                        | StopReason::Stalled,
                    ) => UiTaskStatus::Incomplete,
                    // A user interrupt contradicts a completed outcome. The
                    // projection does not invent a verdict for it.
                    Some(StopReason::Cancelled) => UiTaskStatus::Unknown,
                    // Legacy TaskFinished remains canonical terminal evidence;
                    // absent stop remains absent rather than inventing a declaration.
                    None => UiTaskStatus::Completed,
                },
            };
            let terminal = UiTaskTerminal {
                sequence: row.sequence,
                outcome: outcome.as_str().into(),
                stop: stop.map(|reason| {
                    match reason {
                        StopReason::Completed => "completed",
                        StopReason::Answered => "answered",
                        StopReason::Incomplete => "incomplete",
                        StopReason::BudgetExhausted => "budget_exhausted",
                        StopReason::TurnLimitReached => "turn_limit_reached",
                        StopReason::Blocked => "blocked",
                        StopReason::Yielded => "yielded",
                        StopReason::Stalled => "stalled",
                        StopReason::Cancelled => "cancelled",
                    }
                    .into()
                }),
                reason,
                warnings,
            };
            return Ok((status, Some(terminal)));
        }
    }
    // An answerable question is the task's current state, not an artifact of
    // which boot happens to be alive: a durable clarification survives a
    // restart and its answer re-enters the goal. The caller only reports
    // interactions a client can actually answer — an approval whose turn died
    // is not rebuilt — so this outranks the interrupted-turn recovery reading.
    if waiting {
        return Ok((UiTaskStatus::WaitingUser, None));
    }
    if live {
        return Ok((UiTaskStatus::Running, None));
    }
    let running: Vec<_> = facts
        .turns
        .iter()
        .filter(|turn| turn.status == "running")
        .collect();
    if !running.is_empty() {
        let mut unknown = false;
        for turn in running {
            match turn
                .owner_boot_id
                .as_deref()
                .map(BootId::new)
                .map(|id| liveness.liveness(&id))
            {
                Some(BootLiveness::Alive) => return Ok((UiTaskStatus::Running, None)),
                Some(BootLiveness::Dead) => {}
                _ => unknown = true,
            }
        }
        return Ok((
            if unknown {
                UiTaskStatus::Unknown
            } else {
                UiTaskStatus::Interrupted
            },
            None,
        ));
    }
    // The latest durable interrupted turn is recovery evidence even after
    // its session row has been reconciled. It is not a TaskFinished terminal.
    if facts
        .turns
        .last()
        .is_some_and(|turn| turn.status == "interrupted")
    {
        return Ok((UiTaskStatus::Interrupted, None));
    }
    if facts.session.status == leveler_lifecycle::SessionStatus::Running {
        return Ok((UiTaskStatus::Interrupted, None));
    }
    if facts.terminal.is_some() {
        return Ok((UiTaskStatus::Unknown, None));
    }
    if facts.turns.is_empty() && facts.session.status == leveler_lifecycle::SessionStatus::Created {
        return Ok((UiTaskStatus::Idle, None));
    }
    Ok((UiTaskStatus::Unknown, None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use leveler_lifecycle::{StopReason, TaskOutcome};

    fn goal(
        id: &str,
        state: leveler_storage::GoalState,
        paused: bool,
    ) -> leveler_storage::GoalRecord {
        leveler_storage::GoalRecord {
            id: leveler_core::GoalId::new(id),
            task_id: leveler_core::TaskId::new("task"),
            objective: format!("objective {id}"),
            state,
            opened_at: leveler_core::now(),
            settled_at: None,
            windows_run: 1,
            acceptance: Vec::new(),
            amendments: Vec::new(),
            user_paused_at: paused.then(leveler_core::now),
            pause_boundary: None,
        }
    }

    /// A stored image part is projected to its content key, in order, with
    /// the geometry read from the stored PNG header rather than guessed.
    #[test]
    fn stored_images_project_to_ordered_refs_with_real_geometry() {
        let png = base64::engine::general_purpose::STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==")
            .unwrap();
        let encoded = base64::engine::general_purpose::STANDARD.encode(&png);
        let message = Message::from_parts(
            leveler_model::Role::User,
            vec![
                ContentPart::Text {
                    text: "两张图".into(),
                },
                ContentPart::Image {
                    source: leveler_model::ImageSource::Base64 {
                        media_type: "image/png".into(),
                        data: encoded.clone(),
                    },
                },
                ContentPart::Image {
                    source: leveler_model::ImageSource::Base64 {
                        media_type: "image/png".into(),
                        data: encoded,
                    },
                },
            ],
            Some(leveler_model::TranscriptOrigin::UserInput),
        );
        let refs = stored_image_refs(&message);
        assert_eq!(refs.len(), 2);
        assert_eq!(
            refs[0].sha256,
            format!("{:x}", Sha256::digest(&png)),
            "the key is the bytes' own hash"
        );
        assert_eq!((refs[0].width, refs[0].height), (Some(1), Some(1)));
        assert_eq!(refs[0].mime_type, "image/png");
    }

    /// The goal a client shows is the one the LIVE turn serves.
    ///
    /// Row order is not a fact about execution: a newer running goal may be
    /// the one waiting for the user while an older one executes.
    #[test]
    fn the_executing_goal_outranks_row_order() {
        let goals = vec![
            goal("newer-paused", leveler_storage::GoalState::Running, true),
            goal("older-running", leveler_storage::GoalState::Running, false),
        ];
        let picked =
            project_execution_goal(&goals, Some(&leveler_core::GoalId::new("older-running")))
                .expect("a goal is owed");
        assert_eq!(picked.id.as_str(), "older-running");

        // Nothing bound (no live turn): the newest owed goal is what a client
        // restores, exactly as before.
        let picked = project_execution_goal(&goals, None).expect("a goal is owed");
        assert_eq!(picked.id.as_str(), "newer-paused");

        // A binding that names a settled goal is not a running goal.
        let goals = vec![
            goal("settled", leveler_storage::GoalState::Settled, false),
            goal("owed", leveler_storage::GoalState::Running, true),
        ];
        let picked = project_execution_goal(&goals, Some(&leveler_core::GoalId::new("settled")))
            .expect("a goal is owed");
        assert_eq!(picked.id.as_str(), "owed");

        // Nothing owed at all.
        let settled = vec![goal("settled", leveler_storage::GoalState::Settled, false)];
        assert!(project_execution_goal(&settled, None).is_none());
    }

    /// An owed goal is "running" only while the live window is its own.
    #[test]
    fn an_owed_goal_is_running_only_while_its_own_window_runs() {
        let owed = goal("owed", leveler_storage::GoalState::Running, false);
        let other = leveler_core::GoalId::new("other");
        let own = leveler_core::GoalId::new("owed");

        assert!(goal_window_running(&owed, Some(&own), true, false));
        assert!(!goal_window_running(&owed, Some(&other), true, true));
        // A live chat round in the same session is not this goal executing.
        assert!(!goal_window_running(&owed, None, true, false));
        // A goal-routed window whose lineage was not recorded is goal work.
        assert!(goal_window_running(&owed, None, true, true));
        // No live window: owed, not running.
        assert!(!goal_window_running(&owed, Some(&own), false, true));

        let paused = goal("owed", leveler_storage::GoalState::Running, true);
        assert!(!goal_window_running(&paused, Some(&own), true, true));
    }
    struct Probe(BootLiveness);
    impl BootLivenessProbe for Probe {
        fn liveness(&self, _: &BootId) -> BootLiveness {
            self.0
        }
    }
    fn facts() -> SessionFacts {
        SessionFacts {
            identity_kind: None,
            session: leveler_storage::SessionRecord::without_workspace(
                "task",
                "m",
                leveler_core::now(),
            ),
            archived_at: None,
            last_activity_at: "t".into(),
            first_user_text: None,
            turns: Vec::new(),
            terminal: None,
            terminal_turn_ordinal: None,
            latest_start_sequence: None,
        }
    }
    #[test]
    fn a_recovered_interrupted_turn_remains_interrupted_without_a_task_terminal() {
        let mut row = facts();
        row.session.status = leveler_lifecycle::SessionStatus::Interrupted;
        row.turns.push(leveler_storage::TurnRecord {
            id: "recovered".into(),
            session_id: row.session.id.clone(),
            ordinal: 1,
            kind: "chat".into(),
            payload: None,
            status: "interrupted".into(),
            created_at: "t".into(),
            finished_at: Some("t".into()),
            owner_boot_id: Some("dead".into()),
        });
        let (status, terminal) =
            project_task(&row, &Probe(BootLiveness::Dead), false, false).unwrap();
        assert_eq!(status, UiTaskStatus::Interrupted);
        assert_eq!(
            terminal, None,
            "turn recovery must not fabricate TaskFinished"
        );
    }

    fn finish(facts: &mut SessionFacts, stop: StopReason) {
        let (tag, payload) = leveler_engine::EngineEvent::TaskFinished {
            outcome: TaskOutcome::Completed,
            reason: None,
            stop: Some(stop),
            failure: None,
            warnings: vec![],
            verification: None,
        }
        .to_row()
        .unwrap();
        facts.terminal = Some(leveler_storage::EventRecord {
            id: "event".into(),
            session_id: facts.session.id.clone(),
            turn_id: None,
            sequence: 2,
            event_type: tag,
            payload,
            created_at: "t".into(),
            schema_version: 1,
        });
        facts.latest_start_sequence = Some(1);
    }
    #[test]
    fn legacy_committed_terminal_retains_outcome_without_inventing_declaration() {
        let mut facts = facts();
        finish(&mut facts, StopReason::Completed);
        let event = leveler_engine::EngineEvent::TaskFinished {
            outcome: TaskOutcome::Completed,
            stop: None,
            reason: None,
            failure: None,
            warnings: Vec::new(),
            verification: None,
        };
        facts.terminal.as_mut().unwrap().payload = event.to_row().unwrap().1;
        let (status, terminal) =
            project_task(&facts, &Probe(BootLiveness::Unknown), false, false).unwrap();
        assert_eq!(status, UiTaskStatus::Completed);
        assert_eq!(terminal.unwrap().stop, None);
    }
    /// Rows written before the verification gate was removed stored the old
    /// verdict as the terminal outcome (`verified` / `completed_unverified`).
    /// They must project instead of failing the whole source as unreadable.
    #[test]
    fn legacy_terminal_outcome_payloads_still_project() {
        for legacy in ["verified", "completed_unverified"] {
            let mut facts = facts();
            finish(&mut facts, StopReason::Completed);
            facts.terminal.as_mut().unwrap().payload =
                format!(r#"{{"type":"task_finished","payload":{{"outcome":"{legacy}"}}}}"#);
            let (status, terminal) =
                project_task(&facts, &Probe(BootLiveness::Unknown), false, false)
                    .unwrap_or_else(|error| panic!("{legacy} must project: {error}"));
            assert_eq!(status, UiTaskStatus::Completed, "legacy outcome {legacy}");
            assert!(terminal.is_some(), "legacy outcome {legacy}");
        }
    }
    #[test]
    fn canonical_terminal_outlives_postcommit_turn_lease() {
        let mut facts = facts();
        facts.turns.push(leveler_storage::TurnRecord {
            id: "settled".into(),
            session_id: facts.session.id.clone(),
            ordinal: 1,
            kind: "chat".into(),
            payload: None,
            status: "completed".into(),
            created_at: "t".into(),
            finished_at: Some("t".into()),
            owner_boot_id: Some("boot".into()),
        });
        facts.terminal_turn_ordinal = Some(1);
        finish(&mut facts, StopReason::Answered);
        assert_eq!(
            project_task(&facts, &Probe(BootLiveness::Alive), true, true)
                .unwrap()
                .0,
            UiTaskStatus::Answered
        );
        finish(&mut facts, StopReason::Completed);
        assert_eq!(
            project_task(&facts, &Probe(BootLiveness::Alive), true, false)
                .unwrap()
                .0,
            UiTaskStatus::Completed
        );
    }
    #[test]
    fn answered_is_not_completed_and_historical_terminal_cannot_finish_new_turn() {
        let mut facts = facts();
        finish(&mut facts, StopReason::Answered);
        assert_eq!(
            project_task(&facts, &Probe(BootLiveness::Unknown), false, false)
                .unwrap()
                .0,
            UiTaskStatus::Answered
        );
        finish(&mut facts, StopReason::Completed);
        assert_eq!(
            project_task(&facts, &Probe(BootLiveness::Unknown), false, false)
                .unwrap()
                .0,
            UiTaskStatus::Completed
        );
        facts.latest_start_sequence = Some(3);
        assert_eq!(
            project_task(&facts, &Probe(BootLiveness::Unknown), false, false).unwrap(),
            (UiTaskStatus::Unknown, None)
        );
    }
    #[test]
    fn running_requires_live_runtime_or_live_boot_and_waiter_is_not_rebuilt() {
        let mut facts = facts();
        finish(&mut facts, StopReason::Completed);
        // Admission precedes the first TurnStarted event. A durable row alone
        // must prevent the preceding terminal from completing the new work.
        facts.turns.push(leveler_storage::TurnRecord {
            id: "turn".into(),
            session_id: facts.session.id.clone(),
            ordinal: 1,
            kind: "chat".into(),
            payload: None,
            status: "running".into(),
            created_at: "t".into(),
            finished_at: None,
            owner_boot_id: Some("boot".into()),
        });
        for (boot, status) in [
            (BootLiveness::Alive, UiTaskStatus::Running),
            (BootLiveness::Dead, UiTaskStatus::Interrupted),
            (BootLiveness::Unknown, UiTaskStatus::Unknown),
        ] {
            assert_eq!(
                project_task(&facts, &Probe(boot), false, false).unwrap().0,
                status
            );
        }
        assert_eq!(
            project_task(&facts, &Probe(BootLiveness::Unknown), true, true)
                .unwrap()
                .0,
            UiTaskStatus::WaitingUser
        );
    }

    /// A question a client can answer is not cancelled by the boot that asked
    /// it dying. The runtime is not executing, but it is also not waiting for
    /// recovery: it is waiting for the user, and the answer continues the goal.
    #[test]
    fn a_durable_question_outlives_the_boot_that_asked_it() {
        let mut facts = facts();
        facts.turns.push(leveler_storage::TurnRecord {
            id: "asked".into(),
            session_id: facts.session.id.clone(),
            ordinal: 1,
            kind: "chat".into(),
            payload: None,
            status: "interrupted".into(),
            created_at: "t".into(),
            finished_at: Some("t".into()),
            owner_boot_id: Some("dead".into()),
        });
        assert_eq!(
            project_task(&facts, &Probe(BootLiveness::Dead), false, false)
                .unwrap()
                .0,
            UiTaskStatus::Interrupted
        );
        assert_eq!(
            project_task(&facts, &Probe(BootLiveness::Dead), false, true)
                .unwrap()
                .0,
            UiTaskStatus::WaitingUser
        );
    }
    #[test]
    fn text_or_legacy_completed_status_is_not_terminal_evidence() {
        let mut facts = facts();
        facts.session.status = leveler_lifecycle::SessionStatus::Completed;
        facts.first_user_text = Some("completed".into());
        assert_eq!(
            project_task(&facts, &Probe(BootLiveness::Unknown), false, false).unwrap(),
            (UiTaskStatus::Unknown, None)
        );
        finish(&mut facts, StopReason::Completed);
        facts.terminal.as_mut().unwrap().payload = "invalid".into();
        assert!(project_task(&facts, &Probe(BootLiveness::Unknown), false, false).is_err());
    }
}
