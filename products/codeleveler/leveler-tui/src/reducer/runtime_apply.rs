use leveler_client_protocol::{
    NotificationLevel, PermissionProfile, RecoveryStop, RuntimeEvent, RuntimeStatus, UiInputState,
    UiInterruptedCallState, UiInterruptedToolCall, UiPlanState, UiRole, UiSessionSnapshot,
};

use crate::overlay::Overlay;
use crate::overlay::approval::ApprovalOverlay;
use crate::overlay::clarification::ClarificationOverlay;
use crate::overlay::definition_trust::DefinitionTrustOverlay;
use crate::state::{AppState, Notification, PendingInteraction};
use crate::transcript::{InputDelivery, TurnEndStatus};

/// Record which build is serving this client. Only two KNOWN identities can
/// disagree: an unknown one proves nothing and must neither raise nor clear a
/// version anomaly, so the last confirmed answer stands.
fn observe_runtime_build(state: &mut AppState, build: &leveler_client_protocol::BuildIdentity) {
    let expected = leveler_client_protocol::BuildIdentity::current();
    if build.is_known() && expected.is_known() {
        state.runtime_build = Some(build.clone());
        state.runtime_version_mismatch = !expected.matches(build);
    }
}

/// A previously shown version warning is no longer true once a matching build
/// answers. Only that exact notice is dismissed; another risk on the row stays.
fn clear_resolved_version_notice(state: &mut AppState) {
    if !state.runtime_version_mismatch
        && state.notification.as_ref().is_some_and(|notice| {
            notice.level == NotificationLevel::Warning
                && notice.message == state.t().runtime_version_mismatch
        })
    {
        state.notification = None;
    }
}

/// The compact note for what the turn's message selected. A refusal or a host
/// block is a warning that names its reason; loaded skills are information.
/// The full audit lives in the event store and the runtime log.
fn apply_skill_delivery(state: &mut AppState, delivery: leveler_client_protocol::UiSkillDelivery) {
    use leveler_client_protocol::UiSkillDeliveryFailure as Failure;
    fn reason(skills: &crate::i18n::SkillsText, failure: Failure) -> &'static str {
        match failure {
            Failure::NotFound => skills.failure_not_found,
            Failure::Invalid => skills.failure_invalid,
            Failure::Disabled => skills.failure_disabled,
            Failure::Untrusted => skills.failure_untrusted,
            Failure::UserInvocationDisabled => skills.failure_user_invocation_disabled,
            Failure::ModelInvocationDisabled => skills.failure_model_invocation_disabled,
            Failure::Read => skills.failure_read,
            Failure::Shadowed => skills.failure_shadowed,
            Failure::CapabilityUnavailable => skills.failure_capability_unavailable,
        }
    }
    let skills = &state.t().skills;
    if let Some(blocked) = delivery.blocked {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: skills
                .delivery_blocked
                .replace("{reason}", reason(skills, blocked)),
        });
        return;
    }
    let mut parts = Vec::with_capacity(delivery.entries.len());
    let mut warning = false;
    for entry in &delivery.entries {
        parts.push(match entry.failure {
            None => skills
                .delivery_loaded
                .replace("{token}", &entry.requested_as),
            Some(failure) => {
                warning = true;
                skills
                    .delivery_failed
                    .replace("{token}", &entry.requested_as)
                    .replace("{reason}", reason(skills, failure))
            }
        });
    }
    if parts.is_empty() {
        return;
    }
    state.notification = Some(Notification {
        level: if warning {
            NotificationLevel::Warning
        } else {
            NotificationLevel::Info
        },
        message: parts.join(" · "),
    });
}

pub(super) fn apply_runtime(state: &mut AppState, event: RuntimeEvent) {
    match event {
        RuntimeEvent::GlobalTasksLoaded {
            requester_session_id,
            query_id,
            index,
        } => crate::tasks::apply_global_tasks(state, &requester_session_id, &query_id, index),
        RuntimeEvent::DiagnosticsLoaded {
            requester_session_id,
            query_id,
            report,
        } => crate::doctor::apply_loaded(state, &requester_session_id, &query_id, *report),
        RuntimeEvent::McpManaged {
            requester_session_id,
            query_id,
            response,
        } => crate::mcp::apply_managed(state, &requester_session_id, &query_id, *response),
        RuntimeEvent::SettingsLoaded {
            requester_session_id,
            query_id,
            settings,
        } => crate::settings::apply_loaded(state, &requester_session_id, &query_id, *settings),
        RuntimeEvent::RuntimeReady => {}
        RuntimeEvent::RuntimeLinkChanged { link } => {
            // Transport link state outranks any in-flight model retry: the
            // stream that carried that retry's lifecycle is gone, so keeping
            // the old session countdown would show stale facts. Statistics and
            // the plan are preserved for restoration after the link recovers.
            use crate::state::RuntimeLinkView;
            use leveler_client_protocol::RuntimeLinkState;
            state.reconnecting = None;
            state.reconnected_until = None;
            state.link_status = match link {
                RuntimeLinkState::Reconnecting {
                    attempt,
                    retry_in_ms,
                    max_attempts,
                } => RuntimeLinkView::Reconnecting {
                    attempt,
                    max_attempts,
                    retry_at: std::time::Instant::now()
                        + std::time::Duration::from_millis(retry_in_ms),
                },
                RuntimeLinkState::Incompatible { failure } => {
                    RuntimeLinkView::Incompatible { failure }
                }
                RuntimeLinkState::Unavailable { failure } => {
                    RuntimeLinkView::Unavailable { failure }
                }
            };
        }
        RuntimeEvent::RuntimeBuildObserved { runtime_build } => {
            let was_mismatched = state.runtime_version_mismatch;
            observe_runtime_build(state, &runtime_build);
            clear_resolved_version_notice(state);
            // A session subscription re-observes the same build. Only the
            // transition earns a new warning; the issue row is the durable
            // reminder, and repeats must not reset its clock.
            if state.runtime_version_mismatch && !was_mismatched {
                let message = state.t().runtime_version_mismatch.to_string();
                state.notification = Some(Notification {
                    level: NotificationLevel::Warning,
                    message,
                });
            }
        }
        RuntimeEvent::RuntimeReconnected {
            runtime_build,
            runtime_restarted,
        } => {
            // The transport reports facts; the wording is decided here, where
            // the turn state lives. Only work that was actually at risk earns
            // a warning: a turn must have been running, and the process must
            // have been replaced or been unverifiable. `Some(false)` proves
            // the process never changed, so its running work is untouched.
            let t = state.t();
            state.link_status = crate::state::RuntimeLinkView::Connected;
            state.reconnecting = None;
            observe_runtime_build(state, &runtime_build);
            clear_resolved_version_notice(state);
            let work_at_risk = if state.is_busy() {
                match runtime_restarted {
                    Some(false) => None,
                    Some(true) => Some((
                        NotificationLevel::Warning,
                        t.reconnect_work_may_have_stopped,
                    )),
                    None => Some((NotificationLevel::Warning, t.reconnect_work_state_unknown)),
                }
            } else {
                None
            };
            // A different KNOWN build means this client is still served by a
            // generation other than the one installed — only a restart
            // switches. Unknown proves nothing, so it is not a version change.
            // The mismatch itself lives on the issue row; this notice is the
            // one-time alert and may be outranked by work that was at risk.
            let version_changed = state
                .runtime_version_mismatch
                .then_some((NotificationLevel::Warning, t.runtime_version_mismatch));
            if let Some((level, message)) = work_at_risk.or(version_changed) {
                state.notification = Some(Notification {
                    level,
                    message: message.to_string(),
                });
            }
        }
        RuntimeEvent::SessionOpened { session } => {
            apply_session(state, session);
            resolve_recovery_resync(state);
        }
        // The runtime states what it closed; the snapshot that follows is the
        // authority for the session's new state. The count is the runtime's
        // own fact, so the copy can name it without guessing.
        RuntimeEvent::CrashWindowAcknowledged { closed, .. } => {
            // The runtime closed these calls; keep their ids so a late or
            // stale snapshot cannot resurrect the evidence.
            for call in state.interrupted_tool_calls.drain(..) {
                if !state.recovery_acknowledged_calls.contains(&call.call_id) {
                    state.recovery_acknowledged_calls.push(call.call_id);
                }
            }
            if state.recovery_acknowledged_calls.len() > 64 {
                let excess = state.recovery_acknowledged_calls.len() - 64;
                state.recovery_acknowledged_calls.drain(..excess);
            }
            state.recovery_evidence_version = None;
            state.recovery_resync_pending = false;
            let message = state
                .t()
                .recovery_acknowledged
                .replacen("{}", &closed.to_string(), 1);
            state.notification = Some(Notification {
                level: NotificationLevel::Info,
                message,
            });
        }
        // The stream is back but the session could not be re-read. The view may
        // still show pre-break state, so say so; input stays locked because no
        // snapshot has re-established authority. The transport logs the raw
        // failure; it is diagnostic, not user copy.
        RuntimeEvent::SessionResyncFailed { error, .. } => {
            tracing::warn!(%error, "session resync failed after reconnect");
            let message = state.t().reconnect_resync_failed.to_string();
            state.notification = Some(Notification {
                level: NotificationLevel::Error,
                message,
            });
        }
        // The full-output query is a Desktop read surface. The terminal has no
        // such view; the answer is a normal event it can safely ignore.
        RuntimeEvent::ToolOutputLoaded { .. } => {}
        RuntimeEvent::SessionHistoryLoaded {
            query_id,
            session_id,
            entries,
            omitted_turns,
        } => {
            let ours = query_id.is_some() && query_id == state.history_query;
            if ours {
                state.history_query = None;
            }
            // Only the answer to this client's own query, for the session on
            // screen, and never a whole-transcript rebuild over a turn that is
            // running now. A user shell still running is live state the log has
            // not closed.
            //
            // The review facts in the answer do not have that constraint: a
            // review is a message-log lifecycle, not a turn, and its reducer is
            // idempotent by durable review id. Applying them when the rebuild
            // has to wait is what keeps a reconnect's result from depending on
            // when the answer happened to arrive.
            if ours && session_id == state.session_id && !entries.is_empty() {
                if !state.is_busy() && !state.transcript.has_running_user_shell() {
                    replay_history(state, entries, omitted_turns);
                } else {
                    apply_review_facts(state, entries);
                }
            }
        }
        RuntimeEvent::SessionUpdated { session } => {
            let previous = state.mode;
            apply_meta(state, &session);
            // A turn terminal that does not settle the goal republishes this
            // row: the goal is still owed, and the pause the user set is still
            // theirs. Reading it here is what keeps the badge honest across an
            // ordinary question in a Chat session.
            adopt_execution_task(state, session.execution_task.clone());
            // The runtime's axis is the route the NEXT turn takes. A session the
            // runtime returned to Chat is not running a Goal turn, so the mode
            // chip must not keep claiming one after a goal lifecycle ended.
            if !state.collaboration.eq_ignore_ascii_case("goal") {
                state.goal_mode_active = false;
            }
            if state.pending_permission == Some(state.mode) {
                state.pending_permission = None;
            }
            if previous != state.mode {
                let t = state.t();
                let human = match state.mode {
                    PermissionProfile::RequestApproval => t.perm_readonly,
                    PermissionProfile::Assisted => t.perm_workspace,
                    PermissionProfile::FullAccess => t.perm_full,
                };
                state.notification = Some(crate::state::Notification {
                    level: if state.mode == PermissionProfile::FullAccess {
                        NotificationLevel::Warning
                    } else {
                        NotificationLevel::Info
                    },
                    message: format!("{}: {human}", t.overlay_mode),
                });
            }
        }
        RuntimeEvent::ApprovalRequested { request } => {
            // If any overlay is already open (an earlier unanswered approval or a
            // picker the user opened), park this request instead of clobbering the
            // active overlay — otherwise the earlier request would never be answered.
            if state.overlay.is_some() {
                state
                    .pending_interactions
                    .push_back(PendingInteraction::Approval(request));
            } else {
                state.overlay = Some(Overlay::Approval(Box::new(ApprovalOverlay::new(request))));
            }
        }
        RuntimeEvent::ClarificationRequested { request } => {
            // Same parking rule as approvals: a clobbered approval overlay would
            // leave its runtime-side oneshot unanswered and hang that tool call.
            if state.overlay.is_some() {
                state
                    .pending_interactions
                    .push_back(PendingInteraction::Clarification {
                        request,
                        attachments: Vec::new(),
                        draft: None,
                    });
            } else {
                state.overlay = Some(Overlay::Clarification(Box::new(ClarificationOverlay::new(
                    request,
                ))));
            }
        }
        RuntimeEvent::DefinitionTrustRequested { request } => {
            // The compat stream carries every session's events. A prompt for a
            // session this client is not viewing must not appear here; the
            // session-specific stream still delivers it to its own client.
            if request.session_id != state.session_id {
                return;
            }
            // A parked prompt keeps its runtime waiter alive; the same rule as
            // approvals. Nothing is approved by opening or parking it.
            if state.overlay.is_some() {
                state
                    .pending_interactions
                    .push_back(PendingInteraction::DefinitionTrust(Box::new(request)));
            } else {
                state.overlay = Some(Overlay::DefinitionTrust(Box::new(
                    DefinitionTrustOverlay::new(request),
                )));
            }
        }
        // Another client (or a timeout/cancel) answered this request. Dismiss the
        // matching prompt here so a second answer can't hit an already-resolved
        // approval. Harmless when this client is the one that just answered.
        RuntimeEvent::ApprovalResolved { id } => {
            dismiss_resolved_interaction(
                state,
                |p| matches!(p, PendingInteraction::Approval(r) if r.id == id),
            );
            if matches!(&state.overlay, Some(Overlay::Approval(ov)) if ov.request.id == id) {
                state.overlay = None;
                crate::reducer::overlay_keys::advance_overlay(state);
            }
        }
        RuntimeEvent::ClarificationResolved { id } => {
            dismiss_resolved_interaction(state, |p| {
                matches!(
                    p,
                    PendingInteraction::Clarification { request, .. } if request.id == id
                )
            });
            if matches!(&state.overlay, Some(Overlay::Clarification(ov)) if ov.request.id == id) {
                state.overlay = None;
                crate::reducer::overlay_keys::advance_overlay(state);
            }
        }
        RuntimeEvent::DefinitionTrustResolved { id } => {
            dismiss_resolved_interaction(
                state,
                |p| matches!(p, PendingInteraction::DefinitionTrust(r) if r.id == id),
            );
            if matches!(&state.overlay, Some(Overlay::DefinitionTrust(ov)) if ov.request.id == id) {
                state.overlay = None;
                crate::reducer::overlay_keys::advance_overlay(state);
            }
        }
        RuntimeEvent::AttachmentAdded {
            attachment,
            command_id,
        } => {
            // A command-correlated import belongs to the client that issued
            // that envelope (the Desktop's draft), not to every client
            // subscribed to the session. Staging it here would silently put
            // another client's picture into this composer and then send it
            // with this person's next message.
            if command_id.is_some() {
                return;
            }
            // An open question owns typing while it is up; a picture pasted
            // then belongs to the ANSWER, not to the composer hidden behind
            // the overlay. Sending it later with an unrelated message would
            // detach it from the decision it was meant for.
            if let Some(crate::overlay::Overlay::Clarification(ov)) = state.overlay.as_mut() {
                ov.add_attachment(attachment);
                crate::suggestion::dismiss(state);
                return;
            }
            // Staging an attachment is the start of a new message, however the
            // user got here (clipboard image, `/image`, `/attach`). The last
            // turn's next step no longer describes what they are composing.
            crate::suggestion::dismiss(state);
            // The image goes where the user is writing, as `[图片 #N]`, and
            // takes the place among the staged images that its token has in
            // the sentence — paste one ahead of another and it IS the first.
            let index = state.composer.insert_image_token();
            let index = index.min(state.pending_attachments.len());
            state.pending_attachments.insert(index, attachment);
            // The chip just landed past the cursor's right edge (token, then a
            // space). The preview stays until the cursor or the pointer moves.
            state.image_hover = None;
            state.image_post_insert = Some((index, state.composer.cursor()));
        }
        RuntimeEvent::AttachmentProcessingFailed { error, command_id } => {
            // Another client's failed import is that client's to report; a
            // TUI banner would tell this person their upload failed when they
            // never started one.
            if command_id.is_some() {
                return;
            }
            state.notification = Some(Notification {
                level: NotificationLevel::Error,
                message: format!("附件处理失败: {error}"),
            });
        }
        RuntimeEvent::UserMessageAdded { message } => {
            let kind = message.kind;
            let shown = state.message_with_images(message.images, &message.text);
            match kind {
                // The runtime authored this into the model's context on the user
                // transport role; the person did not write it. It gets the
                // runtime-notice presentation, never the user author bar — and
                // it is never reasoning, so it is never a Thought.
                Some(leveler_client_protocol::UiMessageKind::RuntimeNotice) => {
                    if !shown.trim().is_empty() {
                        state.transcript.push_note(shown);
                    }
                }
                // An accepted input carries a durable identity the whole
                // lifecycle shares. Painting by that identity — never by text —
                // is what keeps a retried or replayed announcement one row.
                Some(leveler_client_protocol::UiMessageKind::PendingInput) => {
                    // UserMessageAdded announces the turn seed, unlike
                    // InputAdmitted. It can precede the steer list on resync.
                    state
                        .transcript
                        .push_input(message.id.clone(), shown, InputDelivery::Pending);
                    state.transcript.mark_input_promoted(&message.id);
                }
                Some(leveler_client_protocol::UiMessageKind::DeliveredInput) => {
                    state
                        .transcript
                        .push_input(message.id, shown, InputDelivery::Delivered);
                }
                Some(leveler_client_protocol::UiMessageKind::CancelledInput) => {
                    state.transcript.push_input(
                        message.id,
                        shown,
                        InputDelivery::Cancelled(String::new()),
                    );
                }
                None => state.transcript.push_user_if_new(shown),
            }
        }
        RuntimeEvent::SecretCaptured {
            session_id,
            request_id,
            secret_ref,
            masked,
            ..
        } => {
            // Only the capture this client asked for may write into its
            // composer. The reference itself is safe to show; the value is
            // already in the runtime vault.
            if session_id == state.session_id
                && state.pending_secret_paste.as_ref() == Some(&request_id)
            {
                state.pending_secret_paste = None;
                let token = leveler_core::secret_reference_token(&secret_ref);
                if state.composer.is_empty() {
                    state.composer.insert_str(&token);
                } else {
                    state.composer.insert_str(&format!(" {token} "));
                }
                state.notification = Some(crate::state::Notification {
                    level: leveler_client_protocol::NotificationLevel::Info,
                    message: state.t().secret.captured.replace("{}", &masked),
                });
            }
        }
        RuntimeEvent::SecretCaptureFailed {
            session_id,
            request_id,
            error,
        } => {
            if session_id == state.session_id
                && state.pending_secret_paste.as_ref() == Some(&request_id)
            {
                state.pending_secret_paste = None;
                state.notification = Some(crate::state::Notification {
                    level: leveler_client_protocol::NotificationLevel::Warning,
                    message: state.t().secret.capture_failed.replace("{}", &error),
                });
            }
        }
        RuntimeEvent::InputAdmitted { message } => {
            // Admission and consumption can be emitted by different runtime
            // threads. A late admission cannot undo a terminal journal fact;
            // an unknown submission can still become confirmed as pending.
            if !matches!(
                state.transcript.input_state(&message.id),
                Some(InputDelivery::Delivered | InputDelivery::Cancelled(_))
            ) {
                let shown = state.message_with_images(message.images, &message.text);
                state
                    .transcript
                    .push_input(message.id, shown, InputDelivery::Pending);
            }
        }
        RuntimeEvent::SteerUpdated { steer } => state.transcript.apply_pending_steer(steer),
        RuntimeEvent::InputSettled {
            message_id,
            state: settled,
            reason,
            ..
        } => {
            // A live client already drew this input at admission. A client that
            // subscribed later learns the text from the snapshot; this event is
            // then only a state refinement for a row it does not have, and the
            // snapshot remains the authority.
            match settled {
                UiInputState::Delivered => {
                    // A promoted input is the new turn's opening message. Its
                    // delivery may precede the first busy snapshot or delta.
                    if state.transcript.journal_inputs().iter().any(|row| {
                        row.id == message_id && row.promoted && row.state == InputDelivery::Pending
                    }) {
                        mark_turn_busy(state);
                    }
                    state
                        .transcript
                        .set_input_state(&message_id, InputDelivery::Delivered);
                }
                UiInputState::Cancelled => {
                    state
                        .transcript
                        .set_input_state(&message_id, InputDelivery::Cancelled(reason));
                }
            }
        }
        RuntimeEvent::AssistantMessageStarted { message_id } => {
            mark_turn_busy(state);
            clear_medium_activity(state);
            seal_analysis_segment(state);
            state.transcript.begin_assistant(message_id);
        }
        RuntimeEvent::AssistantAttemptReset { message_id } => {
            // The bridge also uses a reset with an id to retract a duplicate
            // closeout. With no retry in progress that only retracts text.
            if message_id.is_none() || state.reconnecting.is_some() {
                mark_turn_busy(state);
                state.model_processing_since = Some(state.motion_clock);
            }
            if let Some(message_id) = message_id {
                state.transcript.reset_assistant_attempt(&message_id);
            }
            // A fresh attempt began. If it follows a retry, the transport is
            // reachable again: confirm that briefly, then the normal streaming
            // status takes over. The retry decision stays the runtime's.
            if state.reconnecting.take().is_some() {
                state.reconnected_until =
                    Some(std::time::Instant::now() + crate::state::RECONNECTED_NOTICE);
            }
            // The previous attempt's partial reasoning is spent with the deltas
            // it arrived in: a retry is not a Thought.
            state.transcript.reset_thought();
        }
        RuntimeEvent::AssistantTextDelta { message_id, delta } => {
            mark_turn_busy(state);
            if !delta.trim().is_empty() {
                clear_medium_activity(state);
                state.model_processing_since = None;
            }
            state.transcript.append_assistant(&message_id, &delta);
        }
        RuntimeEvent::ReasoningStarted => {
            mark_turn_busy(state);
            // Reasoning alone can consume another entire response. Keep the
            // recovery status until an answer, a tool, or a terminal arrives.
            if state.activity_kind != Some(leveler_client_protocol::UiActivityKind::Recovery) {
                clear_medium_activity(state);
            }
        }
        RuntimeEvent::ReasoningDelta { delta } => {
            mark_turn_busy(state);
            if !delta.trim().is_empty() {
                state.model_processing_since = None;
            } else if !state.transcript.is_thinking() {
                return;
            }
            // The ONE mutable reasoning block: every delta grows the same
            // transcript item in place, so a stream never appends Thought after
            // Thought.
            state.transcript.append_thought(&delta);
        }
        RuntimeEvent::ReasoningCompleted { elapsed_ms } => {
            mark_turn_busy(state);
            // Freeze the live block with the runtime's own measurement. The
            // text stays on screen as immutable history from here on.
            state.transcript.finish_thought(Some(elapsed_ms));
        }
        RuntimeEvent::AssistantMessageCompleted { message_id } => {
            state.transcript.finish_assistant(&message_id);
        }
        RuntimeEvent::DeliveryCommitted { text } => {
            // Settlement can follow the real answer with a short progress
            // note. Name the runtime's delivery before the turn-end classifier
            // treats that note as the answer. No new transcript row: the text
            // is already an assistant message.
            state.transcript.commit_named_answer(&text);
        }
        RuntimeEvent::TurnFinalizing { stage } => {
            mark_turn_busy(state);
            state.finalization_stage = Some(stage);
            state.model_processing_since = None;
            // A command heartbeat belongs to the command that just ended. The
            // typed finalization stage now owns the status line and its clock.
            clear_activity(state);
            state.activity_kind = None;
        }
        RuntimeEvent::AgentActivity { label, kind } => {
            mark_turn_busy(state);
            state.activity = Some(label);
            state.activity_kind = kind;
            state.activity_elapsed_secs = None;
        }
        RuntimeEvent::CommandProgress { elapsed_ms, .. } => {
            mark_turn_busy(state);
            clear_medium_activity(state);
            state.activity = Some(state.t().command_activity_running.to_string());
            state.activity_elapsed_secs = Some(elapsed_ms / 1000);
        }
        RuntimeEvent::ModelRetrying {
            attempt,
            max_attempts,
            delay_ms,
            failure,
        } => {
            // Connectivity belongs in ephemeral status, NOT the transcript: a
            // brief network blip must not spam the conversation. The retry
            // controller owns the decision; this only reflects it, including
            // the exact delay it announced, so the countdown cannot disagree
            // with what the scheduler actually waits. Whatever streamed before
            // the blip is discarded by the retry's `AssistantAttemptReset`, so
            // no stale text lingers.
            //
            // A retry is only meaningful for an active turn on a connected
            // link. A terminal event or a link break that already settled this
            // attempt must not let a late event resurrect it or restart the
            // turn's counters through `mark_turn_busy`.
            if state.status != RuntimeStatus::Busy && state.pending_submissions.is_empty() {
                return;
            }
            if !matches!(state.link_status, crate::state::RuntimeLinkView::Connected) {
                return;
            }
            mark_turn_busy(state);
            state.activity_kind = None;
            // The retried request is the current activity now; a previous
            // tool/command label would be stale when the retry ends.
            state.activity = None;
            state.model_processing_since = None;
            let delay = std::time::Duration::from_millis(delay_ms);
            state.reconnecting = Some(crate::state::Reconnecting {
                attempt,
                max_attempts,
                delay,
                retry_at: std::time::Instant::now() + delay,
                failure,
            });
            state.reconnected_until = None;
            state.activity_elapsed_secs = None;
        }
        RuntimeEvent::GoalRecovery {
            attempt,
            max_attempts,
        } => {
            // The runtime is continuing an owed goal after a transient
            // provider failure. This is live status, not a transcript row:
            // no failure card is shown while recovery is in progress, and
            // the resumed window's events replace this label.
            mark_turn_busy(state);
            state.reconnecting = None;
            state.reconnected_until = None;
            let t = state.t();
            state.activity = Some(
                t.goal_recovery_activity
                    .replacen("{}", &attempt.to_string(), 1)
                    .replacen("{}", &max_attempts.to_string(), 1),
            );
            state.activity_kind = Some(leveler_client_protocol::UiActivityKind::Recovery);
            state.activity_elapsed_secs = None;
        }
        RuntimeEvent::GoalContinuationStopped {
            consecutive_windows_without_work,
        } => {
            // The last window's own yielded terminal already closed that
            // window; this event only says the runtime will not open another
            // empty one. The goal still owes its work, so this is a warning,
            // never a completion or a failure card.
            clear_medium_activity(state);
            state.activity = None;
            state.activity_elapsed_secs = None;
            let t = state.t();
            state.notification = Some(Notification {
                level: NotificationLevel::Warning,
                message: t.goal_continuation_stopped.replacen(
                    "{}",
                    &consecutive_windows_without_work.to_string(),
                    1,
                ),
            });
        }
        RuntimeEvent::ProjectRulesLoaded { sources } => {
            mark_turn_busy(state);
            state.project_rule_sources = sources;
        }
        RuntimeEvent::ToolCallStarted {
            id,
            name,
            arguments,
            parallel,
            model_step,
            answer_effect,
        } => {
            mark_turn_busy(state);
            clear_medium_activity(state);
            state.model_processing_since = None;
            state.turn_tool_calls = state.turn_tool_calls.saturating_add(1);
            // Acting on the thought ends the reasoning segment: freeze what
            // arrived. A clean completion already froze it; an interrupted one
            // is marked, not claimed as finished.
            state.transcript.finish_thought(None);
            // Commands have their full identity in the conversation row;
            // the footer reports their running state and clock once.
            let verb = crate::tool_taxonomy::presentation_label(&name, state.locale);
            let paths = crate::presentation::path::PathDisplay::from_state(state);
            let target =
                crate::render::tool_summary_for_width(&name, &arguments, state.t(), &paths, None);
            // A command owns its own clock from the moment it starts. Leaving
            // this `None` made the status line append the TURN's elapsed to the
            // command's name, so a `node --version` that ran 0.12s at turn
            // elapsed 294s read as "执行命令 node --version · 4m 54s" — while
            // its own row, in the same frame, read "运行中 · 0s". The
            // heartbeat then keeps this number authoritative.
            state.activity_elapsed_secs = (crate::tool_taxonomy::activity_class(&name)
                == crate::tool_taxonomy::ActivityClass::Shell)
                .then_some(0);
            state.activity = Some(
                if crate::tool_taxonomy::activity_class(&name)
                    == crate::tool_taxonomy::ActivityClass::Shell
                {
                    state.t().command_activity_running.to_string()
                } else if target.is_empty() || target == "{}" {
                    verb
                } else {
                    format!("{verb} {target}")
                },
            );
            let started = state.elapsed_secs;
            state.transcript.push_tool_started(
                id,
                name,
                arguments,
                parallel,
                started as i64,
                model_step,
                answer_effect,
            );
        }
        RuntimeEvent::ToolTimingUpdated { id, timing } => {
            state
                .transcript
                .set_tool_timing(&id, Some(timing), Some(state.elapsed_secs));
        }
        RuntimeEvent::ToolTaskOutcome { id, outcome } => {
            state.transcript.set_tool_task_outcome(&id, outcome);
        }
        RuntimeEvent::ToolCallCompleted {
            id,
            ok,
            preview,
            duration_ms,
            applied_diff,
            exit_code,
            stop,
        } => {
            // Strip ANSI and controls so vitest/npm color codes do not show as
            // `[32m` garbage when ESC was already dropped (cell TUI).
            let preview = leveler_core::sanitize_terminal_output(&preview);
            // A successful `commit_task` turns this Chat turn into an
            // executing task. The runtime's tool result is the authority:
            // a rejected commit must not change what the user sees.
            let task_committed = ok
                && state
                    .transcript
                    .tool_call_facts(&id)
                    .is_some_and(|(name, _)| name == "commit_task");
            state.transcript.complete_command(
                &id,
                ok,
                preview,
                duration_ms,
                applied_diff,
                exit_code,
                stop,
            );
            if task_committed {
                state.goal_mode_active = true;
                state.execution_task_active = true;
            }
            // The tool is done; leaving its label up while the model thinks
            // reads as a hung tool ("读取 x… (4m)"). Fall back to the
            // thinking indicator until the next activity arrives.
            clear_activity(state);
            seal_analysis_segment(state);
        }
        RuntimeEvent::ToolCallImages { id, images, error } => {
            state
                .transcript
                .set_tool_images(&id, images, error.is_some());
        }
        RuntimeEvent::ToolCallOutput { id, chunk, .. } => {
            // Already sanitized by the runtime; strip again like every other
            // terminal text this client paints.
            let chunk = leveler_core::sanitize_terminal_output(&chunk);
            state.transcript.append_tool_output(&id, &chunk);
        }
        RuntimeEvent::PlanUpdated {
            plan,
            created,
            call_id,
        } => {
            // This is the runtime's latest declaration for the active turn.
            // Rendering may hide the indicator (a settled plan outside a
            // running turn), but the reducer keeps the exact value until the
            // terminal transition archives it.
            if let Some(call_id) = call_id {
                state.transcript.set_plan_fact(
                    &leveler_client_protocol::ToolCallId::new(call_id),
                    created,
                    plan.steps.len(),
                );
            }
            if !crate::workbench::plan_indicator_should_show(&plan, state.is_busy())
                && state.workbench_focus == crate::state::WorkbenchFocus::Plan
            {
                state.workbench_focus = crate::state::WorkbenchFocus::Input;
            }
            state.plan = Some(plan);
        }
        RuntimeEvent::DiffUpdated { query_id, diff } => {
            if let Some(query_id) = query_id {
                if state.diff_query.as_ref() != Some(&query_id) {
                    return;
                }
                state.diff_query = None;
            }
            state.turn_diff_files = Some(diff.files.len());
            state.diff_pending = false;
            state.diff_error = None;
            let selected_path = state
                .diff
                .as_ref()
                .and_then(|old| old.files.get(state.diff_selected))
                .map(|file| file.path.clone());
            state.diff_selected = selected_path
                .and_then(|path| diff.files.iter().position(|file| file.path == path))
                .unwrap_or_else(|| state.diff_selected.min(diff.files.len().saturating_sub(1)));
            state.diff = Some(diff);
        }
        RuntimeEvent::DiffFailed { query_id, message } => {
            if let Some(query_id) = query_id {
                if state.diff_query.as_ref() != Some(&query_id) {
                    return;
                }
                state.diff_query = None;
            }
            // A failed read is not an empty workspace: keep the failure fact and
            // drop any stale listing so the screen cannot show old files as the
            // answer to a request that did not succeed.
            state.diff_pending = false;
            state.diff = None;
            state.diff_selected = 0;
            state.diff_error = Some(message);
        }
        RuntimeEvent::SessionCompleted { report } => {
            state.transcript.push_completion(report);
        }
        RuntimeEvent::PromptSuggestion { text } => {
            crate::suggestion::offer_generated(state, &text);
        }
        RuntimeEvent::AwaySummary { text } => {
            // A draft in the composer is the next message, not a reason to
            // hide the summary of the turn that just finished. A new turn is.
            if state.away_summary_pending && !state.is_busy() {
                state.transcript.push_away_summary(text);
            }
            state.away_summary_pending = false;
        }
        RuntimeEvent::CheckpointCreated { checkpoint } => {
            // Dedup by id — a replayed/lagged event must not add a duplicate.
            if !state.checkpoints.iter().any(|c| c.id == checkpoint.id) {
                state.checkpoints.push(checkpoint);
            }
        }
        RuntimeEvent::SessionList { sessions } => {
            state.sessions_loading = false;
            state.sessions_known = true;
            state.sessions_error = None;
            // The list is the runtime's authoritative inventory, including
            // archived rows (marked, not hidden — archive never deletes).
            state.all_sessions = sessions;
            refilter_sessions(state);
            // If the session this client is showing is not in the inventory,
            // it was deleted — by this client after switching, or by another
            // client. Keeping the old id would send the next message to a row
            // the runtime no longer has, so mark the view and refuse input
            // until `SessionOpened` names a live session.
            let current_missing = !state.session_id.as_str().is_empty()
                && !state
                    .all_sessions
                    .iter()
                    .any(|session| session.id == state.session_id);
            if current_missing && !state.session_deleted {
                state.session_deleted = true;
                state.notification = Some(Notification {
                    level: NotificationLevel::Warning,
                    message: state.t().session_deleted_input_held.to_string(),
                });
            }
        }
        // `RuntimeEvent::ContextUpdated` carried the old ContextCompiler's
        // candidate files and token guess. Nothing produces it any more, and the
        // gauge takes its number from the runtime's snapshot, so the variant is
        // kept for wire compatibility while it is ignored here.
        RuntimeEvent::ConfigReloaded {
            query_id,
            outcome,
            version,
            error,
            provider: _,
            model,
            thinking,
            changed,
            deferred_to_next_turn,
            restart_required,
        } => {
            let explicit = query_id.is_some();
            let touches_model = changed.iter().any(|dimension| {
                matches!(dimension.as_str(), "default_model" | "models" | "thinking")
            });
            // An automatic reload that changed only providers, tools or UI
            // policy has nothing the user must read; a model change or an
            // explicit `/reload` does.
            if !explicit && outcome == "applied" && !touches_model {
                return;
            }
            let t = state.t();
            let version = version.to_string();
            let notice = match outcome.as_str() {
                "applied" => {
                    let mut message = t.config_reloaded.replacen("{}", &version, 1);
                    if let Some(model) = model.as_deref() {
                        message.push_str(&format!(" · {model}"));
                    }
                    if let Some(thinking) = thinking.as_deref() {
                        message.push_str(&format!(" · {thinking}"));
                    }
                    if deferred_to_next_turn {
                        message.push_str(" · ");
                        message.push_str(t.config_next_turn);
                    }
                    if !restart_required.is_empty() {
                        message.push(' ');
                        message.push_str(t.config_restart_required);
                        let named: Vec<&str> = restart_required
                            .iter()
                            .map(|component| match component.as_str() {
                                "ui_language" => t.config_restart_ui,
                                "browser" => t.config_restart_browser,
                                other => other,
                            })
                            .collect();
                        message.push_str(&named.join(", "));
                    }
                    Notification {
                        level: NotificationLevel::Info,
                        message,
                    }
                }
                "unchanged" => Notification {
                    level: NotificationLevel::Info,
                    message: t.config_unchanged.to_string(),
                },
                _ => Notification {
                    level: NotificationLevel::Warning,
                    message: t
                        .config_reload_failed
                        .replacen("{}", error.as_deref().unwrap_or("unknown"), 1)
                        .replacen("{}", &version, 1),
                },
            };
            state.notification = Some(notice);
        }
        RuntimeEvent::ContextUpdated { .. } => {}
        RuntimeEvent::TokenUsage {
            input_tokens,
            output_tokens,
            cached_input_tokens,
            // Reasoning is a breakdown already inside `output_tokens`; a gauge
            // of the window in use has nothing to add for it.
            ..
        } => {
            // Ignore all-zero reports so a missing provider usage chunk cannot
            // wipe a previous good reading (or a transcript estimate).
            if input_tokens == 0 && output_tokens == 0 {
                return;
            }
            state.token_input = input_tokens;
            state.token_output = output_tokens;
            state.token_cached = cached_input_tokens;
            // These describe the request that JUST finished (`↑` prompt, `↓`
            // output). They are deliberately not copied into the window gauge:
            // a finished request is not the next request's projection, and the
            // gauge's own number comes from the runtime's snapshot. The turn
            // receipt is not built from them either — the runtime settles that
            // once from its durable model-call ledger (`RuntimeEvent::TurnUsage`).
        }
        RuntimeEvent::TurnUsage { usage } => {
            // The settled projection of this turn's durable `model_requests`
            // rows. The bridge sends it just before the display terminal, so
            // the receipt normally picks it up from `settled_turn_usage` when
            // that terminal is frozen. The transcript patch below covers a
            // replay or an out-of-order delivery where the terminal came first.
            state.settled_turn_usage = Some(usage.clone());
            state.transcript.settle_last_turn_receipt(&usage);
        }
        RuntimeEvent::TurnProgress {
            phase,
            closing,
            no_progress_streak,
        } => {
            mark_turn_busy(state);
            clear_medium_activity(state);
            // Coarse chrome only — no tool dumps. Closing / thrash streaks
            // surface in the activity line so remote/local share one signal.
            if closing {
                state.activity = Some(format!("收口中 · {phase}"));
            } else if no_progress_streak > 0 {
                state.activity = Some(format!("无进展 ×{no_progress_streak} · {phase}"));
            }
        }
        RuntimeEvent::TurnCompleted => {
            finish_turn(state, TurnEndStatus::Completed, None);
        }
        RuntimeEvent::TurnCompletedPartiallyUnverified { requirements } => {
            let detail = requirements.first().map(|requirement| {
                let mut detail = requirement.split_whitespace().collect::<Vec<_>>().join(" ");
                if let Some((end, _)) = detail.char_indices().nth(72) {
                    detail.truncate(end);
                    detail.push('…');
                }
                if requirements.len() > 1 {
                    let remaining = requirements.len() - 1;
                    detail.push(' ');
                    detail.push_str(&state.t().final_unverified_more.replacen(
                        "{}",
                        &remaining.to_string(),
                        1,
                    ));
                }
                detail
            });
            finish_turn(state, TurnEndStatus::CompletedPartiallyUnverified, detail);
        }
        RuntimeEvent::TurnCompletedWithWarnings {
            reason,
            unregistered_task,
        } => {
            let status = if unregistered_task {
                TurnEndStatus::AnsweredUnregistered
            } else {
                TurnEndStatus::CompletedWithWarnings
            };
            finish_turn(state, status, Some(reason));
        }
        RuntimeEvent::TurnAnswered => {
            finish_turn(state, TurnEndStatus::Answered, None);
        }
        RuntimeEvent::TurnPaused { reason } => {
            // The model answered inside the range the user authorized. What
            // differs is the GOAL lifecycle: it still owes the withheld stage,
            // so the header must say paused, not completed, and the work stays
            // resumable. The plan strip already names the boundary from the
            // user's own instruction.
            finish_turn(state, TurnEndStatus::Answered, None);
            if let Some(goal) = state.active_goal.as_mut() {
                goal.pause(std::time::Instant::now());
            }
            state.execution_task_active = true;
            state.resumable_task = true;
            state.notification = Some(Notification {
                level: NotificationLevel::Info,
                message: reason,
            });
        }
        RuntimeEvent::TurnTruncated { error } => {
            finish_turn(state, TurnEndStatus::Truncated, Some(error));
            state.notification = None;
        }
        RuntimeEvent::TurnIncomplete { reason } => {
            // The durable turn-end marker is the single source of truth. A
            // second transient notification repeats the same reason onscreen.
            finish_turn(state, TurnEndStatus::Incomplete, Some(reason));
            state.notification = None;
        }
        RuntimeEvent::TurnYielded { reason } => {
            // The model closed this window with the goal still owed; the
            // runtime continues it. Nothing failed, nothing waits for the
            // user, and the goal's running phase is left untouched.
            finish_turn(state, TurnEndStatus::Yielded, Some(reason));
            state.notification = None;
        }
        RuntimeEvent::TurnBlocked { reason } => {
            // A blocked goal is not an ordinary incomplete turn: the runtime
            // left the goal unsettled, so the work already done stands and the
            // same goal can be re-entered. `reason` is the model's declared
            // blocking summary, carried for display only.
            finish_turn(state, TurnEndStatus::Blocked, Some(reason));
            state.notification = None;
        }
        RuntimeEvent::TurnFailed {
            error,
            failure,
            recovery,
        } => {
            note_turn_settled(state);
            // A recovery stop names the call the runtime refuses to replay.
            // Keep that typed evidence even when the rejection snapshot could
            // not reach this client; the next snapshot stays authoritative.
            if let Some(stop) = &recovery {
                remember_recovery_stop(state, stop);
            }
            state.status = RuntimeStatus::Error;
            state.finalization_stage = None;
            clear_activity(state);
            state.goal_mode_active = false;
            state.transcript.finalize_in_flight();
            let live_reviews = state.transcript.live_review_ids();
            state
                .team
                .mark_unreported_at_turn_end(state.elapsed_secs, &live_reviews);
            state.cancel_armed = false;
            state.cancel_repeat_armed = false;
            state.turn_cancel_requested = false;
            seal_analysis_segment(state);
            // A recoverable provider failure is a continuation point, not a
            // dead task. The runtime re-checks before it resumes; this only
            // decides what the user is told.
            state.resumable_task = failure.as_ref().is_some_and(failure_is_resumable);
            // A resumable failure is a continuation point: show it as paused,
            // which is what `继续` can re-enter. A hard failure stays red.
            let resumable = state.resumable_task;
            // The turn that failed may not have been the goal's at all (a
            // question asked while the goal waits). The user's pause is still
            // the truth about the goal, so a turn failure never settles it.
            let paused_owed = owed_goal_is_paused(state);
            if let Some(goal) = state.active_goal.as_mut() {
                let now = std::time::Instant::now();
                if resumable || paused_owed {
                    goal.pause(now);
                } else {
                    goal.fail(now);
                }
            }
            // A hard failure settles the task; only a resumable failure — or a
            // pause the user set — keeps the owed-task badge.
            if !resumable && !paused_owed {
                state.execution_task_active = false;
            }
            // ONE terminal failure → ONE primary block. The turn-end marker
            // states the outcome but must not carry a second copy of the
            // failure text.
            let block = {
                let t = state.t();
                match (&failure, &recovery) {
                    // A recovery stop is not a tool failure: the interrupted
                    // call's outcome is unknown and the runtime will not guess.
                    // The next step is the user's, so state it instead of
                    // forwarding the engine's diagnostic.
                    (_, Some(stop)) => crate::transcript::FailureBlock {
                        display: crate::fold::DisplayMode::Collapsed,
                        title: t.recovery_title.to_string(),
                        summary: t.recovery_paused.to_string(),
                        subtitle: Some(t.recovery_next_step.to_string()),
                        // The raw engine message and the call evidence stay
                        // available for diagnosis; they are not the prompt.
                        detail: format!("{} · {}\n{}", stop.tool, stop.call_id, error),
                    },
                    (Some(f), None) => crate::transcript::FailureBlock {
                        display: crate::fold::DisplayMode::Collapsed,
                        title: t.failure_title.to_string(),
                        summary: failure_summary(f, t),
                        subtitle: failure_subtitle(
                            f,
                            state.resumable_task.then_some(t.resumable_hint),
                            t,
                        ),
                        detail: failure_detail_text(f, t),
                    },
                    // A failure the runtime could not type (legacy event, or a
                    // non-provider failure): show the string as the summary;
                    // an absent reason falls back to the product failure label.
                    (None, None) => crate::transcript::FailureBlock {
                        display: crate::fold::DisplayMode::Collapsed,
                        title: t.failure_title.to_string(),
                        summary: if error.trim().is_empty() {
                            t.failure_title.to_string()
                        } else {
                            error.clone()
                        },
                        subtitle: None,
                        detail: String::new(),
                    },
                }
            };
            state.transcript.abandon_unsettled_reply();
            state.transcript.push_failure(block);
            let summary = turn_end_summary(state, TurnEndStatus::Failed);
            archive_active_plan(state);
            push_turn_receipt(state, TurnEndStatus::Failed, summary, None);
            state.turn_diff_files = None;
        }
        RuntimeEvent::TurnCancelled => {
            let message = state.t().cancelled_continue;
            apply_resumable_turn_stop(state, TurnEndStatus::Cancelled, message);
        }
        RuntimeEvent::TurnInterrupted => {
            let message = state.t().interrupted_continue;
            apply_resumable_turn_stop(state, TurnEndStatus::Interrupted, message);
        }
        RuntimeEvent::TaskCancelled => {
            // The user cancelled the LOGICAL task. It is terminal: the resume
            // affordance is withdrawn so a `继续` cannot reopen it.
            note_turn_settled(state);
            state.status = RuntimeStatus::Idle;
            state.finalization_stage = None;
            clear_activity(state);
            state.goal_mode_active = false;
            state.execution_task_active = false;
            state.resumable_task = false;
            // The cancelled goal can never be continued; its durable
            // projection is gone with it.
            state.execution_goal = None;
            state.cancel_armed = false;
            state.cancel_repeat_armed = false;
            state.turn_cancel_requested = false;
            state.active_goal = None;
            state.notification = Some(Notification {
                level: NotificationLevel::Info,
                message: state.t().task_cancelled.to_string(),
            });
        }
        RuntimeEvent::SubAgentUpdated {
            id,
            nickname,
            role,
            title,
            done,
            ok,
            detail,
            profile_id,
            profile_role: _,
            read_only,
            contribution,
            stop,
            limit,
            ..
        } => {
            let started = state.elapsed_secs;
            let display_title = title.clone();
            // A review's reviewer is a real child under the review's own id.
            // Once its row exists, the running review card stops drawing
            // itself: one execution, one projection.
            state.transcript.mark_review_native_child(&id);
            state.team.apply_update(crate::multi_agent::ChildUpdate {
                id: id.clone(),
                nickname: nickname.clone(),
                role: role.clone(),
                done,
                ok,
                detail: detail.clone(),
                title,
                profile_id,
                read_only,
                contribution: contribution.clone(),
                started_elapsed_secs: started,
                stop,
                limit,
            });
            if done {
                // The projection is the source of truth now, not a count
                // scraped out of the parent-facing summary.
                let projected = state
                    .team
                    .children
                    .iter()
                    .find(|c| c.id == id)
                    .map(|c| c.contribution.clone())
                    .unwrap_or(crate::multi_agent::Contribution::NotMeasured);
                state.transcript.complete_sub_agent_with_contribution(
                    &id,
                    &nickname,
                    ok,
                    detail,
                    projected,
                    stop,
                    limit,
                    state.elapsed_secs,
                );
            } else {
                state.transcript.push_sub_agent_started(
                    id.clone(),
                    nickname,
                    role,
                    detail,
                    started,
                );
            }
            // `detail` on a start event is the child's prompt. The conversation
            // shows the short title, and a terminal (title = None) must not
            // wipe the name recorded at spawn.
            state.transcript.set_sub_agent_title(&id, display_title);
        }
        // No TUI action issues this query. A response on the shared stream is
        // therefore necessarily owned by another client.
        RuntimeEvent::UnfinishedGoalsLoaded { .. } => {}
        // The schedule page's answer. The query id is the ownership check: a
        // response for a request this client did not send matches none of the
        // page's slots and is ignored, exactly like the agents queries above.
        RuntimeEvent::ScheduleManaged {
            requester_session_id,
            query_id,
            response,
        } => {
            crate::tasks::apply_schedule_response(
                state,
                &requester_session_id,
                &query_id,
                (*response).clone(),
            );
            crate::schedules::apply_response(state, &query_id, *response);
        }
        RuntimeEvent::BotProjectionChanged { .. } => {
            state.bots.last_refresh = None;
            state.bot_tasks.last_refresh = None;
            state.bot_workers.last_refresh = None;
            state.bot_automations.last_refresh = None;
            state.bot_automations.last_runs_refresh = None;
        }
        RuntimeEvent::BotManaged {
            requester_session_id,
            query_id,
            response,
        } => {
            let handled = crate::bot_automation::apply_response(
                state,
                &requester_session_id,
                &query_id,
                &response,
            );
            let handled = handled
                || crate::bot_work::apply_response(
                    state,
                    &requester_session_id,
                    &query_id,
                    &response,
                );
            if !handled {
                crate::bots::apply_response(state, &requester_session_id, &query_id, *response);
            }
        }
        // The terminal's `/skills` page reads the registry directly; it sends
        // neither query, so an answer here belongs to another client.
        RuntimeEvent::SkillsLoaded { .. } | RuntimeEvent::SkillLoaded { .. } => {}
        RuntimeEvent::GoalRecapCreated { recap } => {
            // History, never the lower runtime stack. Idempotent on
            // checkpoint_id inside push_goal_recap.
            state.transcript.push_goal_recap(recap);
        }
        // Child drill-down history and follow-up lifecycle are rendered by the
        // surfaces that own child sessions; the main transcript never merges
        // them. Keep the exhaustive match here.
        RuntimeEvent::ChildHistoryLoaded { .. }
        | RuntimeEvent::ChildInputAccepted { .. }
        | RuntimeEvent::ChildHistoryAppended { .. }
        | RuntimeEvent::ChildFollowupStarted { .. }
        | RuntimeEvent::ChildFollowupFinished { .. } => {}
        RuntimeEvent::ChildContributionLoaded { query_id, detail } => {
            let ours = query_id.is_some() && query_id == state.child_contribution_query;
            if !ours {
                return;
            }
            state.child_contribution_query = None;
            state.team.apply_detail(detail);
        }
        RuntimeEvent::SubAgentStateChanged {
            id,
            state: child_state,
        } => {
            state.team.apply_state(&id, child_state, state.elapsed_secs);
            state.transcript.set_sub_agent_state(&id, child_state);
        }
        RuntimeEvent::SubAgentProgress {
            id,
            active,
            input_tokens,
            output_tokens,
            cached_input_tokens,
        } => {
            // Feed BOTH projections: the transcript block and the runtime
            // roster (elapsed · usage column).
            state
                .team
                .apply_progress(&id, active, input_tokens, output_tokens);
            state.transcript.update_sub_agent_progress(
                &id,
                active,
                input_tokens,
                output_tokens,
                cached_input_tokens,
            )
        }
        RuntimeEvent::SubAgentActivity {
            id,
            phase,
            tool,
            preview,
            is_error,
        } => {
            // The activity projection and the transcript's one-word head are
            // fed the same event. `recent_step` keeps its compact wording; the
            // detail page reads the typed calls (tool, previews, status).
            let step = if phase == "tool_finished" {
                if is_error {
                    format!("{tool} ✗")
                } else {
                    format!("{tool} ✓")
                }
            } else {
                tool.clone()
            };
            state
                .team
                .apply_activity(&id, &phase, &tool, &preview, is_error);
            state.transcript.update_sub_agent_activity(&id, step);
        }
        RuntimeEvent::UserShellStarted {
            execution_id,
            command,
            cwd,
            ..
        } => {
            state.transcript.push_user_shell_started(
                execution_id.clone(),
                command,
                cwd,
                state.motion_clock.as_millis() as i64,
            );
            // The block is in the conversation now; its output and terminal
            // event update the same row in place.
        }
        RuntimeEvent::UserShellTerminalOutput { .. } => {
            // Raw terminal bytes are rendered by the client attached to the
            // PTY (see run.rs); they are control data, not text, and must
            // never enter the transcript. A client that was not attached
            // (a second client, or this one after a reconnect) has no screen
            // to apply them to and correctly shows only the execution facts.
        }
        RuntimeEvent::UserShellBackgrounded {
            execution_id,
            task_id,
        } => {
            state
                .transcript
                .background_user_shell(&execution_id, &task_id);
            // A background execution is no longer stoppable through the
            // foreground Command focus or Ctrl+C; its task list owns it now.
            if state.command_selected.as_ref()
                == Some(&crate::state::CommandTarget::UserShell(
                    execution_id.clone(),
                ))
            {
                state.command_selected = None;
                if state.workbench_focus == crate::state::WorkbenchFocus::Command {
                    state.workbench_focus = crate::state::WorkbenchFocus::Input;
                }
            }
        }
        RuntimeEvent::UserShellOutput {
            execution_id,
            stream,
            chunk,
        } => {
            // Sanitize BEFORE it enters any buffer: shell output is
            // untrusted terminal text (ANSI/OSC/control sequences). Carriage
            // returns are preserved (through a sentinel) so the renderer can
            // apply progress overwrites instead of showing one long line.
            let clean = crate::shell_render::sanitize_shell_output(&chunk);
            state
                .transcript
                .append_user_shell_output(&execution_id, &clean, stream == "stderr");
        }
        RuntimeEvent::UserShellOutputReplaced {
            execution_id,
            output_tail,
            output_truncated,
        } => {
            // The bounded live channel may have dropped chunks. The runtime's
            // retained view replaces the accumulated buffer; appending it
            // would keep every hole and duplicate the overlapping bytes.
            let clean = crate::shell_render::sanitize_shell_output(&output_tail);
            state
                .transcript
                .replace_user_shell_output(&execution_id, &clean, output_truncated);
        }
        RuntimeEvent::UserShellCaptureReady {
            execution_id,
            directory,
        } => {
            state
                .transcript
                .set_user_shell_full_output(&execution_id, Some(directory));
        }
        RuntimeEvent::UserShellExited {
            execution_id,
            exit_code,
            duration_ms,
            status,
        } => {
            state.transcript.complete_user_shell(
                &execution_id,
                exit_code,
                duration_ms,
                crate::transcript::UserShellStatus::from_wire(&status),
            );
            // The Command focus exists to stop and open a RUNNING execution.
            // Once this one ends it is no longer a candidate, so the keys go
            // back to the composer instead of Enter toggling a settled row.
            if state.command_selected.as_ref()
                == Some(&crate::state::CommandTarget::UserShell(
                    execution_id.clone(),
                ))
            {
                state.command_selected = None;
                if state.workbench_focus == crate::state::WorkbenchFocus::Command {
                    state.workbench_focus = crate::state::WorkbenchFocus::Input;
                }
            }
        }
        RuntimeEvent::ContextCompacted { from, to } => {
            clear_medium_activity(state);
            // The measured transcript was replaced. The runtime drops its own
            // accounting; the client must drop the snapshot AND the token
            // fallback so no pre-compaction figure survives the fold.
            state.context.loaded = None;
            state.context_tokens = 0;
            state.token_input = 0;
            state.token_output = 0;
            state.token_cached = 0;
            // Compaction is not a passing event: everything above this point is
            // a summary to the model now. A toast that fades leaves the reader
            // scrolling through detail the model no longer holds, so the
            // conversation keeps a line saying where that happened.
            state.transcript.push_note(
                state
                    .t()
                    .context_compacted
                    .replace("{from}", &from.to_string())
                    .replace("{to}", &to.to_string()),
            );
            // Client-owned wording for the structured runtime fact.
            state.notification = Some(Notification {
                level: NotificationLevel::Info,
                message: state
                    .t()
                    .context_compacted
                    .replace("{from}", &from.to_string())
                    .replace("{to}", &to.to_string()),
            });
        }
        RuntimeEvent::ContextExpanded {
            from_tokens,
            to_tokens,
            ..
        } => {
            state.notification = Some(Notification {
                level: NotificationLevel::Info,
                message: state
                    .t()
                    .context_expanded
                    .replace("{from}", &from_tokens.to_string())
                    .replace("{to}", &to_tokens.to_string()),
            });
        }
        RuntimeEvent::ReviewStarted { review } => {
            // The review the person asked for is now running: an earlier
            // "cannot determine the scope" rejection no longer describes
            // anything true about this input row.
            super::clear_command_notice(state);
            if !review.status.settled() {
                state.live_review = true;
            }
            state.transcript.upsert_review(review);
        }
        RuntimeEvent::ReviewProgress {
            review_id,
            tool,
            investigations,
            elapsed_ms,
            ..
        } => {
            // The card's status stays `running`; the live tool and elapsed
            // time are runtime facts, not a fabricated percentage.
            state.transcript.note_review_progress(
                &review_id,
                tool,
                None,
                investigations,
                elapsed_ms,
            );
        }
        RuntimeEvent::ReviewFinished { review, report } => {
            // The review's execution record updates where it was requested;
            // the durable formal report is delivered as its own conversation
            // entry at the moment it finished. Finishing never navigates away
            // from the conversation.
            state.live_review = false;
            settle_review_team(state, &review);
            let elapsed_ms = crate::transcript::review_elapsed_ms(&review);
            let summary = review.clone();
            state.transcript.apply_review_terminal(review);
            let Some(report) = report else {
                // No durable report exists (no formal submission, or the
                // terminal could not be persisted). The card states the
                // terminal truth; there is no report body to deliver, and a
                // later terminal without one must never erase a report this
                // review already delivered.
                return;
            };
            let body = crate::review_result::compose(&summary, Some(report.as_ref()), state.t());
            if state.transcript.has_open_assistant() {
                // A result must not land inside an answer that is still
                // streaming. It is complete and durable now; only its place
                // waits for the answer to close.
                state
                    .transcript
                    .defer_review_result(summary, Some(*report), elapsed_ms, body);
            } else {
                state
                    .transcript
                    .push_review_result(summary, Some(*report), elapsed_ms, body);
            }
        }
        RuntimeEvent::ReviewReportLoaded { query_id, report } => {
            let ours = query_id.is_some() && query_id == state.review_query;
            if !ours {
                return;
            }
            state.review_query = None;
            state.review_report = Some(*report);
            state.active_screen = crate::screen::Screen::Review;
            state.screen_scroll = 0;
        }
        RuntimeEvent::ReviewHistoryLoaded {
            query_id,
            reviews,
            reports,
            delivered,
        } => {
            let ours = query_id.is_some() && query_id == state.review_history_query;
            if !ours {
                return;
            }
            state.review_history_query = None;
            // A review that settled while this client was away still has its
            // live roster row; the answer is the durable terminal that settles
            // it, exactly as the missed event would have.
            for review in &reviews {
                settle_review_team(state, review);
            }
            let results = state
                .transcript
                .push_review_history(reviews, reports, &delivered);
            // A settlement recorded by this runtime is the same conversation
            // result the live terminal delivers. This answer is how a client
            // that missed that event — a transport break, a resync, a replay
            // window that starts after the settlement — still gets the one
            // formal entry, with the same identity, body and boundary rule.
            for (summary, report) in results {
                let elapsed_ms = crate::transcript::review_elapsed_ms(&summary);
                let body = crate::review_result::compose(&summary, Some(&report), state.t());
                if state.transcript.has_open_assistant() {
                    state
                        .transcript
                        .defer_review_result(summary, Some(report), elapsed_ms, body);
                } else {
                    state
                        .transcript
                        .push_review_result(summary, Some(report), elapsed_ms, body);
                }
            }
            // The live-clock flag is a projection of the transcript's open
            // reviews. When this answer settles the last one, the clock must
            // stop even though the terminal event it missed never arrives.
            if state.transcript.live_review_ids().is_empty() {
                state.live_review = false;
            }
        }
        // Nothing was started: the runtime states that this workspace has no
        // unambiguous object, and the person chooses one. This is a question,
        // not a failed command, so it never becomes a sticky error. The same
        // facts query a bare `/review` uses fills in the recommendation.
        RuntimeEvent::ReviewScopeRequired { session_id, focus } => {
            if session_id != state.session_id {
                return;
            }
            state.review_scope_focus = (!focus.trim().is_empty()).then_some(focus);
            super::overlay_keys::open_review_scope_picker(state);
        }
        RuntimeEvent::ReviewScopesLoaded {
            query_id,
            session_id,
            facts,
        } => {
            if session_id != state.session_id {
                return;
            }
            let ours = query_id.is_some() && query_id == state.review_scope_query;
            if !ours {
                return;
            }
            state.review_scope_query = None;
            super::overlay_keys::apply_review_scope_facts(state, &facts);
        }
        RuntimeEvent::SkillDelivery { delivery } => apply_skill_delivery(state, delivery),
        RuntimeEvent::Notification { level, message } => {
            // Errors stick until Esc / next turn; also land in the transcript so
            // a glance away cannot lose them to the status TTL.
            if level == NotificationLevel::Error {
                state.transcript.push_error(message.clone());
            }
            state.notification = Some(Notification { level, message });
        }
        RuntimeEvent::StartupRecovery { recovery } => {
            state.startup_recovery_running = recovery.running;
            apply_startup_recovery_event(state, &recovery);
        }
        RuntimeEvent::BtwStarted { question } => {
            state.btw.begin(question);
        }
        RuntimeEvent::BtwTextDelta { delta } => {
            state.btw.append(&delta);
        }
        RuntimeEvent::BtwToolStarted { call_id, tool } => {
            state.btw.tool_started(call_id.to_string(), tool);
        }
        RuntimeEvent::BtwToolFinished {
            call_id,
            is_error,
            elapsed_ms,
            ..
        } => {
            state
                .btw
                .tool_finished(call_id.as_str(), is_error, elapsed_ms);
        }
        RuntimeEvent::BtwCompleted => {
            state.btw.finish(crate::btw::BtwTurnState::Done, None);
        }
        RuntimeEvent::BtwCancelled => {
            state.btw.finish(crate::btw::BtwTurnState::Cancelled, None);
        }
        RuntimeEvent::BtwFailed { error } => {
            state
                .btw
                .finish(crate::btw::BtwTurnState::Failed, Some(&error));
            state.notification = Some(Notification {
                level: NotificationLevel::Error,
                message: error,
            });
        }
        RuntimeEvent::BackgroundTaskStarted {
            task_id,
            program,
            args,
            pid,
        } => {
            // One lifecycle, one human label. The id stays as the projection
            // key (stable identity, never text matching); what the user reads
            // is the command it is running.
            let label = crate::tool_cell::command_detail(
                "run_command",
                &serde_json::json!({ "program": program, "args": args }).to_string(),
            )
            .unwrap_or_else(|| program.clone());
            // A repeated Started for the same id is a reconnect/replay fact,
            // not a new task: it refreshes the live entry silently. It never
            // turns a settled task back into a running one — a reused id is
            // an identity conflict, not a resurrection.
            //
            // The start is already recorded by the conversation row (the
            // tool result names this task id) and by the strip's running
            // count. A second notice here would repeat the same fact.
            match state.background_task_labels.get_mut(&task_id) {
                Some(chrome) => {
                    if chrome.is_running() {
                        chrome.pid = pid;
                        chrome.label = label;
                    }
                }
                None => {
                    state.background_task_labels.insert(
                        task_id.clone(),
                        crate::state::BackgroundTaskChrome {
                            pid,
                            ..crate::state::BackgroundTaskChrome::running(label, state.elapsed_secs)
                        },
                    );
                }
            }
        }
        RuntimeEvent::ContextUsage { accounting } => {
            // A live push from the runtime; always the freshest truth. Never a
            // TUI recomputation.
            state.context.loaded = Some(accounting);
            crate::context::clamp(&mut state.context);
        }
        RuntimeEvent::ContextLoaded {
            query_id,
            accounting,
        } => {
            // Only the answer to the query this view is waiting for. A
            // superseded query (the page re-asked while this one was in flight)
            // is dropped instead of overwriting the newer answer.
            if !state.context.track.accept(query_id.as_ref()) {
                return;
            }
            state.context.loaded = accounting;
            crate::context::clamp(&mut state.context);
        }
        // The Desktop's epoch-budget query. The terminal has no budget
        // surface, so the answer is ignored rather than projected into one.
        RuntimeEvent::BudgetLoaded { .. } => {}
        RuntimeEvent::UsageLoaded { query_id, report } => {
            // Same correlation as the Context answer: a replay, another
            // client's answer, or an answer to a scope the user already left.
            if !state.usage.track.accept(query_id.as_ref()) {
                return;
            }
            if report.scope != state.usage.scope {
                // A `Tab` landed while this query was in flight. The answer is
                // for a scope that is no longer on screen, so it is dropped and
                // the page asks again for the scope now selected.
                state.usage.track.mark_dirty();
                return;
            }
            state.usage.loaded = Some(*report);
        }
        // Memory answers are matched against the page's own slots: a replay,
        // another client's answer, or an answer to a selection the user has
        // already left must not replace what is on screen.
        RuntimeEvent::MemoryLoaded { query_id, status } => {
            crate::memory::apply_status(state, query_id.as_ref(), status);
        }
        RuntimeEvent::MemoryFileLoaded { query_id, file } => {
            crate::memory::apply_file(state, query_id.as_ref(), file);
        }
        RuntimeEvent::MemoryActionFinished { query_id, result } => {
            crate::memory::apply_action(state, query_id.as_ref(), result);
        }
        RuntimeEvent::ObservabilityLoaded {
            observation,
            query_id,
        } => {
            // Only a correlated current response for the query this view owns.
            // `query_id: None` is a legacy 1.5 payload — decode-safe, not owned.
            if !state.trace.track.accept(query_id.as_ref()) {
                return;
            }
            state.trace.loaded = Some(observation);
            state.trace.error = None;
            state.trace.clamp();
        }
        RuntimeEvent::BackgroundTaskUnknown {
            task_id,
            duration_ms,
            output,
        } => {
            // The starter row is the only place the process's progress is
            // visible without opening the jobs page: an unprovable outcome has
            // to land there too, not just on the chrome.
            state.transcript.note_background_unknown(&task_id);
            let label = match state.background_task_labels.get_mut(&task_id) {
                Some(chrome) => {
                    chrome.ok = Some(false);
                    chrome.stopped = false;
                    chrome.unknown = true;
                    chrome.exit_code = None;
                    chrome.duration_ms = Some(duration_ms);
                    if !output.is_empty() {
                        chrome.output = output;
                    }
                    chrome.label.clone()
                }
                None => state.t().background_task_generic.to_string(),
            };
            crate::activity::bound_terminal_background(state);
            let linked_shell = state.transcript.items().iter().any(|item| {
                matches!(
                    item,
                    crate::transcript::TranscriptItem::UserShell(shell)
                        if shell.task_id.as_deref() == Some(task_id.as_str())
                )
            });
            // Lifecycle state is not a banner. A task this session never saw
            // start still leaves a conversation record instead of an input-area
            // notice that repeats the background strip.
            if !linked_shell {
                state
                    .transcript
                    .push_note(state.t().background_task_unknown.replace("{}", &label));
            }
        }
        RuntimeEvent::BackgroundTaskExited {
            task_id,
            exit_code,
            duration_ms,
            ok,
            stopped,
            output,
        } => {
            // The command row reads the starter preview. Activity chrome is
            // session-local and replay keeps only the transcript, so the exit
            // has to land on the call the row already shows.
            let has_starter = state.transcript.note_background_exit(
                &task_id,
                ok,
                stopped,
                exit_code,
                duration_ms,
            );
            // A user shell adopted into the background already has its own
            // record. That record is the user-facing completion; the generic
            // background notice would be a second surface for one fact.
            let linked_shell = state.transcript.items().iter().any(|item| {
                matches!(
                    item,
                    crate::transcript::TranscriptItem::UserShell(shell)
                        if shell.task_id.as_deref() == Some(task_id.as_str())
                )
            });
            let t = state.t();
            // Terminal is history, but the TUI keeps the entry so the Activity
            // row and its detail stay reopenable. The registry record is the
            // runtime's; this is only the view.
            let label = match state.background_task_labels.get_mut(&task_id) {
                Some(chrome) => {
                    chrome.ok = Some(ok);
                    chrome.stopped = stopped;
                    chrome.exit_code = exit_code;
                    chrome.duration_ms = Some(duration_ms);
                    // The final log is authoritative over the streamed chunks:
                    // a lifecycle broadcast lag could have dropped one.
                    if !output.is_empty() {
                        chrome.output = output;
                    }
                    chrome.label.clone()
                }
                // An exit for a task this session never saw start: report it in
                // the transcript, but do not invent a chrome entry with no label
                // or start clock for the Activity list.
                None => t.background_task_generic.to_string(),
            };
            crate::activity::bound_terminal_background(state);
            // Stopped is its own terminal outcome: a cancel is not a failure.
            // The message is a conversation record for a task with no row of
            // its own; it is never an input-area lifecycle notice. The command
            // row, the jobs list and the background strip already state the
            // same fact.
            let message = if ok {
                t.background_task_done.replace("{}", &label)
            } else if stopped {
                t.background_task_stopped.replace("{}", &label)
            } else {
                let failed = t.background_task_failed.replace("{}", &label);
                match exit_code {
                    Some(code) => format!("{failed} · exit {code}"),
                    None => failed,
                }
            };
            if !has_starter && !linked_shell {
                state.transcript.push_note(message);
            }
        }
        RuntimeEvent::BackgroundTaskOutput { task_id, chunk } => {
            // Live tail from the runtime. Sanitize again (the client never
            // trusts raw terminal bytes) and bound the stored tail so a chatty
            // server cannot grow the projection without bound.
            if let Some(chrome) = state.background_task_labels.get_mut(&task_id) {
                let clean = leveler_core::sanitize_terminal_output(&chunk);
                if !clean.is_empty() {
                    // Unread is event evidence, independent of retained log
                    // length (which stops growing at the byte cap) or wrapping.
                    if let Some(view) = state.background_task_views.get_mut(&task_id)
                        && !view.follow
                    {
                        view.unread = view.unread.saturating_add(clean.lines().count());
                    }
                    chrome.output.push_str(&clean);
                    cap_background_output(&mut chrome.output);
                    chrome.last_output_at = Some(std::time::Instant::now());
                    // The command row that started the task shows the same live
                    // tail, so the user does not have to open the jobs page to
                    // see that the process is doing something. One runtime
                    // event, two projections of the same bytes.
                    state
                        .transcript
                        .append_background_output(&task_id, &clean, state.elapsed_secs);
                }
            }
        }
        RuntimeEvent::BackgroundTaskReady {
            task_id, evidence, ..
        } => {
            // Readiness is a RUNNING fact: the process kept going. It is stored
            // where every projection reads it and stamped onto the command row,
            // and never touches `ok` / `stopped`.
            // Readiness is a RUNNING fact: the process kept going. It is stored
            // where every projection reads it and stamped onto the command row,
            // and never touches `ok` / `stopped`.
            if let Some(chrome) = state.background_task_labels.get_mut(&task_id)
                && chrome.is_running()
                && chrome.ready.is_none()
            {
                chrome.ready = Some(evidence.clone());
            }
            state.transcript.note_background_ready(&task_id, &evidence);
            // No input-area notice: the command row, the background strip
            // (`后台 N · 就绪 N ↗`) and the detail page all read the same
            // structured fact. A second banner repeated it and pushed the
            // command across the screen.
        }
        RuntimeEvent::BackgroundTasksReconciled { tasks } => {
            // This live correction names only what is still running. It
            // carries no durable record, so a vanished entry keeps an open
            // state; the next snapshot resolves it from the log.
            replace_active_background_tasks(state, &tasks, &[]);
        }
        RuntimeEvent::ForeignSessionList {
            tool,
            sessions,
            error,
        } => {
            // A late answer for a source the page is no longer showing belongs
            // to no one on screen; applying it would replace the list under
            // the reader.
            if state.foreign_sessions.tool != Some(tool) {
                return;
            }
            state.foreign_sessions.loading = false;
            let selected_native = state
                .foreign_sessions
                .sessions
                .get(state.foreign_sessions.selected)
                .map(|session| session.native_id.clone());
            state.foreign_sessions.sessions = sessions;
            state.foreign_sessions.error = error;
            state.foreign_sessions.selected = selected_native
                .and_then(|id| {
                    state
                        .foreign_sessions
                        .sessions
                        .iter()
                        .position(|session| session.native_id == id)
                })
                .unwrap_or_else(|| {
                    state
                        .foreign_sessions
                        .selected
                        .min(state.foreign_sessions.sessions.len().saturating_sub(1))
                });
        }
        RuntimeEvent::ForeignSessionImported {
            tool,
            native_id,
            warning,
            ..
        } => {
            state.foreign_sessions.importing = false;
            state.foreign_sessions.tool = None;
            state.foreign_sessions.sessions.clear();
            state.foreign_sessions.error = None;
            // The new native session owns the view; `SessionOpened` follows
            // with its snapshot.
            if state.active_screen == crate::screen::Screen::ForeignSessions {
                state.active_screen = crate::screen::Screen::Conversation;
                state.screen_scroll = 0;
            }
            // The runtime's warning prose is not this client's copy; the only
            // import warning is a source/workspace mismatch, and the exact
            // source directory is carried by the durable briefing.
            let t = state.t();
            let (level, template) = if warning.is_some() {
                (NotificationLevel::Warning, t.foreign_imported_mismatch)
            } else {
                (NotificationLevel::Info, t.foreign_imported)
            };
            let message = template
                .replacen("{}", tool.display_name(), 1)
                .replacen("{}", &native_id, 1);
            state.notification = Some(Notification { level, message });
        }
        RuntimeEvent::ForeignSessionImportFailed {
            tool,
            native_id,
            message,
        } => {
            // The picker stays: the source itself may still be importable, and
            // another row can be tried. Only the in-flight guard is released.
            state.foreign_sessions.importing = false;
            let text = state
                .t()
                .foreign_import_failed
                .replacen("{}", tool.display_name(), 1)
                .replacen("{}", &native_id, 1)
                .replacen("{}", &message, 1);
            state.notification = Some(Notification {
                level: NotificationLevel::Error,
                message: text,
            });
        }
        event @ (RuntimeEvent::MindSpaceChanged { .. }
        | RuntimeEvent::MindSpaceLoaded { .. }
        | RuntimeEvent::MindSpaceNodesLoaded { .. }
        | RuntimeEvent::MindSpaceNodeLoaded { .. }
        | RuntimeEvent::MindSpaceRevisionLoaded { .. }
        | RuntimeEvent::MindSpaceSearchLoaded { .. }
        | RuntimeEvent::MindSpaceGraphLoaded { .. }
        | RuntimeEvent::MindSpaceProposalsLoaded { .. }
        | RuntimeEvent::MindSpaceProposalLoaded { .. }
        | RuntimeEvent::MindSpaceIssuesLoaded { .. }
        | RuntimeEvent::MindSpaceIssueLoaded { .. }
        | RuntimeEvent::MindSpaceHealthLoaded { .. }
        | RuntimeEvent::MindSpaceLayoutPlanLoaded { .. }
        | RuntimeEvent::MindSpaceActionFinished { .. }
        | RuntimeEvent::MindSpaceIssueReassessmentFinished { .. }
        | RuntimeEvent::MindSpaceProposalReassessmentFinished { .. }
        | RuntimeEvent::MindSpaceAssetsLoaded { .. }
        | RuntimeEvent::MindSpaceAssetLoaded { .. }
        | RuntimeEvent::MindSpaceAssetSearchLoaded { .. }
        | RuntimeEvent::MindSpaceAssetProposalFinished { .. }
        | RuntimeEvent::MindSpaceVisualAnalysisUpdated { .. }
        | RuntimeEvent::MindSpaceBackupsLoaded { .. }
        | RuntimeEvent::MindSpaceBackupFinished { .. }
        | RuntimeEvent::MindSpaceBackupVerifyFinished { .. }
        | RuntimeEvent::MindSpaceRestorePreflightLoaded { .. }
        | RuntimeEvent::MindSpaceRestoreFinished { .. }
        | RuntimeEvent::MindSpaceCutoverLoaded { .. }
        | RuntimeEvent::MindSpaceCutoverFinished { .. }
        | RuntimeEvent::MindSpaceUsageLoaded { .. }) => {
            crate::mindspace::apply_runtime_event(state, event);
        }
    }
}

/// showing on screen.
fn dismiss_resolved_interaction(
    state: &mut AppState,
    matches_resolved: impl Fn(&PendingInteraction) -> bool,
) {
    state
        .pending_interactions
        .retain(|pending| !matches_resolved(pending));
}

/// Snapshot of the turn that is about to close. Every number is this turn's
/// own: the clock on screen, the steps and tools it ran, and the usage the
/// runtime booked for its requests. The footer window gauge is a different
/// measurement and is not copied here.
///
/// Token figures come only from the runtime's settled projection. A turn with
/// no settled projection reports none rather than a client-side sum of
/// transient per-request snapshots.
fn turn_receipt(state: &AppState) -> crate::transcript::TurnReceipt {
    let ended_hm = {
        let label = state.clock_label.trim();
        (!label.is_empty()).then(|| label.to_string())
    };
    let (input_tokens, output_tokens, cached_tokens) = state
        .settled_turn_usage
        .as_ref()
        .map(|usage| {
            (
                usage.input_tokens,
                usage.output_tokens,
                usage.cached_input_tokens.unwrap_or(0),
            )
        })
        .unwrap_or_default();
    crate::transcript::TurnReceipt {
        ended_hm,
        rounds: state.transcript.current_turn_rounds(),
        input_tokens,
        output_tokens,
        cached_tokens,
    }
}

/// A turn terminal has been applied. A command confirmation dispatched before
/// it carries a snapshot that cannot know the turn settled.
fn note_turn_settled(state: &mut AppState) {
    state.model_processing_since = None;
    state.settled_turns = state.settled_turns.saturating_add(1);
}

fn finish_turn(state: &mut AppState, status: TurnEndStatus, detail: Option<String>) {
    note_turn_settled(state);
    // The runtime's own terminal says the goal lifecycle reached a successful
    // end. A missing final PROSE does not undo that: the acceptance gate ran
    // and passed. Keep the two facts separate instead of turning the goal
    // header red because the model closed with `update_goal` and no sentence.
    let goal_completed = matches!(
        status,
        TurnEndStatus::Completed
            | TurnEndStatus::CompletedPartiallyUnverified
            | TurnEndStatus::CompletedWithWarnings
    );
    // A goal the user paused is still owed, and this turn answering an
    // ordinary question is not that goal's terminal: the runtime never ran it,
    // so the pause survives, and so does the badge that shows it.
    let paused_owed = owed_goal_is_paused(state);
    state.status = RuntimeStatus::Idle;
    state.finalization_stage = None;
    state.resumable_task = false;
    // An unregistered answer is not a Goal terminal. Keep the pause
    // resumable so the user can still continue the work the goal owes.
    if matches!(status, TurnEndStatus::AnsweredUnregistered) && paused_owed {
        state.resumable_task = true;
    }
    // A blocked goal is unsettled by the runtime's own rule: the work already
    // delivered stands and the same objective stays re-enterable. Withdrawing
    // continuation here would also turn `/goal cancel` into a local-only
    // clear, leaving the durable goal running.
    if matches!(status, TurnEndStatus::Blocked) {
        state.resumable_task = true;
    }
    clear_activity(state);
    state.goal_mode_active = false;
    state.transcript.finalize_in_flight();
    let live_reviews = state.transcript.live_review_ids();
    state
        .team
        .mark_unreported_at_turn_end(state.elapsed_secs, &live_reviews);
    crate::suggestion::allow_generated(state);
    // §12: a clean outcome still needs an answer behind it. Only the two
    // outcomes that render as done are rewritten — an Incomplete or Failed turn
    // already says something went wrong.
    if matches!(status, TurnEndStatus::Truncated | TurnEndStatus::Incomplete) {
        // A finished display fragment is not a committed answer.
        state.transcript.abandon_unsettled_reply();
    }
    let answered = state.transcript.settle_final_answer();
    let unregistered = matches!(status, TurnEndStatus::AnsweredUnregistered);
    let status = match status {
        TurnEndStatus::Completed
        | TurnEndStatus::CompletedPartiallyUnverified
        | TurnEndStatus::Answered
        | TurnEndStatus::AnsweredUnregistered
            if !answered =>
        {
            TurnEndStatus::NoFinalAnswer
        }
        other => other,
    };
    // A clean turn end settles the delegated task. Any other terminal keeps
    // it visible: the goal still owes work and `继续` can re-enter it. An
    // accepted goal is finished even when its closing prose is missing. A
    // paused goal is settled only by its own completion, never by a turn that
    // merely answered a question.
    let settles_the_goal = !paused_owed || goal_completed;
    if (work_is_finished(status) || goal_completed) && settles_the_goal {
        state.execution_task_active = false;
    }
    // Active Goal terminal. Done (green) fades on its own; a turn that stopped
    // short of done (amber) stays because it owes work; a failure the user may
    // have to act on (red) never hides on a timer.
    if let Some(goal) = state.active_goal.as_mut() {
        let now = std::time::Instant::now();
        if unregistered {
            // The refusal belongs to this answer, not to the Goal. Leave the
            // goal's phase untouched: a paused goal stays paused, a running
            // goal stays running, and an already-completed goal stays green.
        } else if goal_completed {
            goal.complete(now);
        } else if paused_owed {
            // The user's pause is still the last word about this goal, whatever
            // the unrelated turn that just ended concluded.
            goal.pause(now);
        } else {
            match status {
                TurnEndStatus::Answered => goal.complete(now),
                TurnEndStatus::Truncated
                | TurnEndStatus::Incomplete
                | TurnEndStatus::Cancelled
                | TurnEndStatus::Interrupted => goal.pause(now),
                // The goal is still owed; the blocked window stops the clock
                // but does not fail the goal.
                TurnEndStatus::Blocked => goal.pause(now),
                // A yielded window changes nothing about the goal: it is still
                // running and the runtime owns the next window.
                TurnEndStatus::Yielded => {}
                TurnEndStatus::NoFinalAnswer | TurnEndStatus::Failed => goal.fail(now),
                TurnEndStatus::AnsweredUnregistered => {}
                TurnEndStatus::Completed
                | TurnEndStatus::CompletedPartiallyUnverified
                | TurnEndStatus::CompletedWithWarnings => goal.complete(now),
            }
        }
    }
    state.cancel_armed = false;
    state.cancel_repeat_armed = false;
    state.turn_cancel_requested = false;
    // No usage, no reading. The gauge is hidden until the provider reports one
    // (`footer_context_usage` returns None for zero), because a number derived
    // from the visible transcript is not the window's occupancy: it ignores the
    // control context, the tool schema and reasoning, so it would understate the
    // real compaction pressure while looking authoritative.
    // Read BEFORE `push_turn_end`: a TurnEnd marker is the scan boundary, so
    // the handoff has to be taken while this turn is still the latest one.
    // The handoff is captured before the terminal so it owns only this turn.
    // The runtime's terminal is the authority: an accepted `update_goal` can
    // still be withdrawn before this point, so a declaration that does not
    // match the final status is not this turn's account.
    let handoff = state
        .transcript
        .latest_turn_handoff()
        .filter(|handoff| handoff.accepts_terminal(status));
    // A blocked goal's next action is the runtime's continuation. The model's
    // own `next_step` is advice recorded in the recap; it is not the confirmed
    // resume action, so it must not become the offered input.
    let suggestion = match status {
        TurnEndStatus::Blocked => Some(state.t().suggestion_continue.to_string()),
        _ => handoff
            .as_ref()
            .and_then(|handoff| handoff.recap.next_step.clone())
            .or_else(|| {
                (status == TurnEndStatus::Incomplete)
                    .then(|| state.t().suggestion_continue.to_string())
            }),
    };
    let summary = turn_end_summary(state, status);
    archive_active_plan(state);
    state.turn_diff_files = None;
    push_turn_receipt(state, status, summary, detail);
    if let Some(handoff) = handoff {
        // The blocked terminal already shows the model's own reason. Repeating
        // that summary in the recap would say the same thing twice; the recap
        // adds only the next action, which the terminal does not carry.
        let recap = match handoff.kind {
            crate::transcript::TurnHandoffKind::Blocked => crate::transcript::RecapBlock {
                summary: None,
                next_step: handoff.recap.next_step,
            },
            crate::transcript::TurnHandoffKind::Complete => handoff.recap,
        };
        if recap.summary.is_some() || recap.next_step.is_some() {
            state.transcript.push_recap(recap);
        }
    }
    // Ghost text, not input: the composer buffer stays exactly as the user
    // left it, and Tab is what moves the suggestion into it.
    match suggestion.filter(|_| status != TurnEndStatus::Cancelled) {
        Some(text) => crate::suggestion::offer(state, &text),
        None => crate::suggestion::clear(state),
    }
    seal_analysis_segment(state);
    // The reducer asks for a fresh recap after a successful turn. Clear any
    // acceptance window left by the previous one first.
    crate::away_summary::cancel(state);
}

/// Compact product summary for the turn-end marker.
/// Terminal states where the WORK itself is finished. Task outcome, plan
/// progress are separate facts: a finished task with a plan last reported at
/// 6/9 is entirely legal, and the outcome is the runtime's to report, not the
/// plan's to dispute.
fn work_is_finished(status: TurnEndStatus) -> bool {
    matches!(
        status,
        TurnEndStatus::Completed
            | TurnEndStatus::CompletedPartiallyUnverified
            | TurnEndStatus::CompletedWithWarnings
            | TurnEndStatus::Answered
    )
}

/// Whether the session owes a goal the user paused.
fn owed_goal_is_paused(state: &AppState) -> bool {
    crate::active_goal::paused_owed(state)
}

/// The always-visible failure line. When the runtime spent automatic retries
/// before giving up, the count rides here: a terminal network failure must
/// show how long it tried, not read like an instant error.
fn failure_summary(
    failure: &leveler_client_protocol::UiFailure,
    t: &crate::i18n::UiText,
) -> String {
    let mut summary = crate::runtime_status::failure_description(failure, t).to_string();
    if let Some(code) = crate::runtime_status::failure_code(failure) {
        summary.push_str(&format!(" ({code})"));
    }
    if let Some(n) = failure.retries.filter(|n| *n > 0) {
        summary.push_str(" · ");
        summary.push_str(&t.failure_retried.replace("{n}", &n.to_string()));
    }
    summary
}

/// Muted machine subtitle for a failure: `provider · category_code` and the
/// HTTP status when there was one (`kimi · invalid_request · HTTP 400`). The
/// status is the first thing a provider report needs, so it rides on the
/// always-visible line rather than only the disclosure.
///
/// When no automatic retry was attempted, the subtitle says why from the
/// typed retryability/delivery facts. The raw error text is never parsed for
/// this decision.
fn failure_subtitle(
    failure: &leveler_client_protocol::UiFailure,
    resumable_hint: Option<&str>,
    t: &crate::i18n::UiText,
) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(provider) = failure.provider.as_deref().filter(|p| !p.is_empty()) {
        parts.push(provider.to_string());
    }
    parts.push(failure.category.code().to_string());
    if let Some(status) = failure.status {
        parts.push(format!("HTTP {status}"));
    }
    if let Some(reason) = failure_no_retry_reason(failure, t) {
        parts.push(reason.to_string());
    }
    if let Some(hint) = resumable_hint {
        parts.push(hint.to_string());
    }
    Some(parts.join(" · "))
}

/// Why the bounded retry lifecycle did not spend an attempt, from the typed
/// facts. `None` means a retry was attempted (the count rides on the summary)
/// or the failure is permanent for a reason the category already states.
fn failure_no_retry_reason(
    failure: &leveler_client_protocol::UiFailure,
    t: &crate::i18n::UiText,
) -> Option<&'static str> {
    use leveler_client_protocol::{FailureDelivery, FailureRetryability};
    if failure.retries.is_some_and(|retries| retries > 0) {
        return None;
    }
    match failure.retryability {
        FailureRetryability::Caution => match failure.delivery {
            // Answer text may already be on screen; a replay would duplicate
            // it. A cut that only produced reasoning or tool-argument
            // fragments is retried by the runtime instead.
            FailureDelivery::StreamInterrupted { text: true, .. } => {
                Some(t.failure_no_retry_partial_answer)
            }
            _ => Some(t.failure_no_retry_upstream_started),
        },
        FailureRetryability::Unknown => Some(t.failure_no_retry_unknown_delivery),
        FailureRetryability::Safe | FailureRetryability::Never => None,
    }
}

/// Whether a typed failure is one a continuation may re-enter.
///
/// Mirrors the runtime's classification (`ModelErrorKind` → recoverable
/// provider/network faults) in product terms. It is a presentation mirror only.
fn failure_is_resumable(failure: &leveler_client_protocol::UiFailure) -> bool {
    matches!(
        failure.category,
        leveler_client_protocol::FailureCategory::Network
            | leveler_client_protocol::FailureCategory::Timeout
            | leveler_client_protocol::FailureCategory::Provider
            | leveler_client_protocol::FailureCategory::RateLimit
            // A local provider/model resolution failure is a configuration
            // problem, not a dead task: once the config is fixed `继续` can
            // re-enter. This is continuation, not automatic retry.
            | leveler_client_protocol::FailureCategory::LocalConfiguration
    )
}

/// The failure's inline detail: every machine fact the runtime proved, one
/// per line, then the provider's own reason. Values use the existing bounded
/// provider-text sanitizer before they become visible.
///
/// Built here from the typed failure so the renderer never parses a provider
/// payload and raw request/response bodies are never dumped. Absent facts are
/// omitted rather than shown blank.
fn failure_detail_text(
    failure: &leveler_client_protocol::UiFailure,
    t: &crate::i18n::UiText,
) -> String {
    const LABEL_WIDTH: usize = 10;
    let mut lines: Vec<String> = Vec::new();
    let mut field = |label: &str, value: &str| {
        let value = value.trim();
        if !value.is_empty() {
            let value = leveler_model::error::sanitize_provider_text(value);
            lines.push(format!(
                "{}  {value}",
                crate::render::pad_display(label, LABEL_WIDTH)
            ));
        }
    };
    field(
        t.failure_provider_label,
        failure.provider.as_deref().unwrap_or(""),
    );
    field(
        t.failure_model_label,
        failure.model.as_deref().unwrap_or(""),
    );
    field(t.failure_category_label, failure.category.code());
    if let Some(status) = failure.status {
        field(t.failure_http_label, &status.to_string());
    }
    field(
        t.failure_code_label,
        failure.provider_code.as_deref().unwrap_or(""),
    );
    field(
        t.failure_request_id_label,
        failure.request_id.as_deref().unwrap_or(""),
    );
    if let Some(n) = failure.retries.filter(|n| *n > 0) {
        field(t.failure_retries_label, &n.to_string());
    }
    field(t.failure_reason_label, &failure.detail);
    lines.join("\n")
}

fn turn_end_summary(state: &AppState, status: TurnEndStatus) -> Option<String> {
    let t = state.t();
    let mut parts = Vec::new();
    if let Some(n) = state.turn_diff_files
        && n > 0
    {
        parts.push(if n == 1 {
            t.summary_files_one.to_string()
        } else {
            t.summary_files_many.replace("{}", &n.to_string())
        });
    }
    // Open plan steps travel with the summary only while the turn can still be
    // continued — there "计划 5/9" is real progress information. On a finished
    // turn it would be a stale plan arguing against the outcome the runtime
    // just reported, which is two authorities on one line.
    let plan_open = state
        .plan
        .as_ref()
        .filter(|_| !work_is_finished(status))
        .and_then(|p| {
            let (k, n) = crate::workbench::plan_done_total(p);
            (n > 0 && k < n).then_some((k, n))
        });
    if let Some((k, n)) = plan_open {
        parts.push(t.summary_plan.replacen("{}", &k.to_string(), 1).replacen(
            "{}",
            &n.to_string(),
            1,
        ));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" · "))
    }
}

/// The activity label and the clock that belongs to it are one fact; clearing
/// half of it would leave a stale command elapsed on the status line.
fn clear_activity(state: &mut AppState) {
    state.activity = None;
    state.activity_kind = None;
    state.activity_elapsed_secs = None;
    state.reconnecting = None;
    state.reconnected_until = None;
}

/// End a medium-priority progress focus (compaction/recovery/initialization
/// label) when normal execution events take over. Only the focus state is
/// cleared: the turn clock, tool count, tokens and plan are preserved.
fn clear_medium_activity(state: &mut AppState) {
    if state.activity_kind.take().is_some() {
        state.activity = None;
        state.activity_elapsed_secs = None;
    }
}

/// Retained background-output cap. The runtime caps its own log too; the
/// client keeps a same-sized tail so a reconnect or a long-running server does
/// not grow the view model without bound.
const BACKGROUND_OUTPUT_CAP: usize = 64 * 1024;

fn cap_background_output(output: &mut String) {
    if output.len() <= BACKGROUND_OUTPUT_CAP {
        return;
    }
    let dropped = leveler_core::ceil_char_boundary(output, output.len() - BACKGROUND_OUTPUT_CAP);
    let marker = format!("\u{2026}[truncated {dropped} bytes]\u{2026}");
    *output = leveler_core::truncate_tail_bytes(output, BACKGROUND_OUTPUT_CAP, &marker);
}

/// Apply a durable record's state to a chrome entry. Only the record's own
/// evidence is used: an absent terminal never becomes success or failure.
fn apply_background_record(
    chrome: &mut crate::state::BackgroundTaskChrome,
    record: &leveler_client_protocol::UiBackgroundTaskRecord,
) {
    use leveler_client_protocol::UiBackgroundTaskState as State;
    chrome.stopped = false;
    chrome.unknown = false;
    chrome.lost = false;
    chrome.conflict = false;
    match record.state {
        State::Running => chrome.ok = None,
        State::Completed => chrome.ok = Some(true),
        State::Failed => chrome.ok = Some(false),
        State::Cancelled => {
            chrome.ok = Some(false);
            chrome.stopped = true;
        }
        State::Lost => {
            chrome.ok = Some(false);
            chrome.lost = true;
        }
        State::Conflict => {
            chrome.ok = Some(false);
            chrome.conflict = true;
        }
        State::Unknown => {
            chrome.ok = Some(false);
            chrome.unknown = true;
        }
    }
    chrome.exit_code = record.exit_code;
    // A durable end freezes the clock. Without this, a task whose owner died
    // keeps accumulating time for as long as the view stays open.
    if record.state != State::Running
        && let Some(duration_ms) = record.duration_ms
    {
        chrome.duration_ms = Some(duration_ms);
    }
    if !record.output.is_empty() {
        chrome.output = record.output.clone();
        cap_background_output(&mut chrome.output);
    }
}

fn replace_active_background_tasks(
    state: &mut AppState,
    tasks: &[leveler_client_protocol::UiActiveBackgroundTask],
    records: &[leveler_client_protocol::UiBackgroundTaskRecord],
) {
    use leveler_client_protocol::UiBackgroundTaskState;
    let records_by_id: std::collections::HashMap<
        &str,
        &leveler_client_protocol::UiBackgroundTaskRecord,
    > = records
        .iter()
        .map(|record| (record.task_id.as_str(), record))
        .collect();
    let still_active = |id: &str| tasks.iter().any(|task| task.task_id == id);

    // A running entry the runtime no longer lists has ended somewhere. The
    // durable projection says how when it can prove it; otherwise the entry
    // stays with an open state instead of disappearing from view. Terminal
    // entries are the TUI's own retained history and stay.
    for (id, chrome) in state.background_task_labels.iter_mut() {
        if !chrome.is_running() || still_active(id) {
            continue;
        }
        match records_by_id.get(id.as_str()) {
            Some(record) => apply_background_record(chrome, record),
            None => {
                chrome.ok = Some(false);
                chrome.unknown = true;
            }
        }
    }
    for task in tasks {
        let label = crate::tool_cell::background_label(&task.program, &task.args);
        // Carry the already-retained output across a reconcile: the runtime's
        // snapshot names the task, not its log, and re-inserting a blank entry
        // would silently drop everything the detail page had shown.
        let previous_output = state
            .background_task_labels
            .get(&task.task_id)
            .map(|chrome| chrome.output.clone())
            .unwrap_or_default();
        let mut chrome = crate::state::BackgroundTaskChrome::running(
            label,
            state.elapsed_secs.saturating_sub(task.elapsed_ms / 1000),
        );
        chrome.output = previous_output;
        chrome.pid = task.pid;
        // Readiness survives a reconnect because the runtime re-reports the
        // evidence it observed. It is never reconstructed from the command.
        if let Some(evidence) = task.ready_evidence.as_deref() {
            chrome.ready = Some(evidence.to_string());
            state
                .transcript
                .note_background_ready(&task.task_id, evidence);
        }
        // A live entry whose id also carries ambiguous durable history keeps
        // that history: a reused id is a conflict, never a fresh running task.
        if let Some(record) = records_by_id.get(task.task_id.as_str())
            && record.state != UiBackgroundTaskState::Running
        {
            apply_background_record(&mut chrome, record);
        }
        state
            .background_task_labels
            .insert(task.task_id.clone(), chrome);
    }
    // Restore the unresolved records this view never saw (a TUI started after
    // the runtime that hosted them ended). Terminal records are history the
    // live view already kept; they are not replayed as new activity.
    for record in records {
        if state.background_task_labels.contains_key(&record.task_id) {
            continue;
        }
        if matches!(
            record.state,
            UiBackgroundTaskState::Lost
                | UiBackgroundTaskState::Unknown
                | UiBackgroundTaskState::Conflict
        ) {
            let mut chrome = crate::state::BackgroundTaskChrome::running(
                crate::tool_cell::background_label(&record.program, &record.args),
                state.elapsed_secs,
            );
            // No start was observed here, so the run time is unknown rather
            // than the zero a fabricated clock would imply.
            chrome.started_known = false;
            apply_background_record(&mut chrome, record);
            state
                .background_task_labels
                .insert(record.task_id.clone(), chrome);
        }
    }
    let known = |id: &str| state.background_task_labels.contains_key(id);
    if matches!(&state.activity_selected, Some(crate::activity::ActivityId::Background(id)) if !known(id))
    {
        state.activity_selected = None;
    }
    if matches!(&state.activity_open, Some(crate::activity::ActivityId::Background(id)) if !known(id))
    {
        state.activity_open = None;
    }
}

/// Settle command rows from the chrome's already-reconciled outcome.
///
/// A replayed `BackgroundTaskExited` event settles its own starter row. A task
/// that lost its owner, or whose terminal never reached the engine log, has no
/// such event; the snapshot's reconciled record is then the only truth. Without
/// this pass the row keeps its last live wording ("running in background")
/// indefinitely, even though the strip and the jobs list say otherwise.
fn settle_background_rows_from_chrome(state: &mut AppState) {
    use crate::state::BackgroundOutcome;
    let settled: Vec<_> = state
        .background_task_labels
        .iter()
        .filter_map(|(task_id, chrome)| match chrome.outcome() {
            BackgroundOutcome::Running => None,
            outcome => Some((
                task_id.clone(),
                outcome,
                chrome.exit_code,
                chrome.duration_ms,
            )),
        })
        .collect();
    for (task_id, outcome, exit_code, duration_ms) in settled {
        match outcome {
            BackgroundOutcome::Running => {}
            BackgroundOutcome::Completed => {
                state.transcript.note_background_settled(
                    &task_id,
                    "exited",
                    exit_code,
                    duration_ms,
                );
            }
            BackgroundOutcome::Failed => {
                state.transcript.note_background_settled(
                    &task_id,
                    "failed",
                    exit_code,
                    duration_ms,
                );
            }
            BackgroundOutcome::Stopped => {
                state.transcript.note_background_settled(
                    &task_id,
                    "stopped",
                    exit_code,
                    duration_ms,
                );
            }
            // No terminal fact exists: the row may say only that its state
            // cannot be proven, never that it finished or failed.
            BackgroundOutcome::Lost | BackgroundOutcome::Conflict | BackgroundOutcome::Unknown => {
                state.transcript.note_background_unknown(&task_id);
            }
        }
    }
}

fn archive_active_plan(state: &mut AppState) {
    if let Some(plan) = state.plan.take() {
        // A fully settled checklist has finished its job as execution chrome.
        // Keep only plans with open or failed work in history; otherwise a
        // completed turn leaves a redundant N/N block above its result.
        if crate::workbench::plan_panel_should_show(&plan) {
            state.transcript.push_plan(plan);
        }
    }
    if state.workbench_focus == crate::state::WorkbenchFocus::Plan {
        state.workbench_focus = crate::state::WorkbenchFocus::Input;
    }
}

fn push_turn_receipt(
    state: &mut AppState,
    status: TurnEndStatus,
    summary: Option<String>,
    detail: Option<String>,
) {
    state.transcript.push_turn_end_with_receipt(
        status,
        state.turn_tool_calls,
        state.elapsed_secs,
        summary,
        detail,
        turn_receipt(state),
    );
}

pub(super) fn start_turn(state: &mut AppState) {
    state.model_processing_since = None;
    crate::away_summary::cancel(state);
    state.team.retire_settled(state.elapsed_secs);
    // Finished background tasks stay in the projection as the list page's
    // "recently finished" window; the footer never shows them. A still-running
    // one (a dev server) stays reachable too.
    state.turn_tool_calls = 0;
    // The previous turn's booked usage belongs to its own receipt. A new turn
    // starts with no settlement until the runtime reports one.
    state.settled_turn_usage = None;
    state.status = RuntimeStatus::Busy;
    state.turn_cancel_requested = false;
    state.resumable_task = false;
    state.finalization_stage = None;
    state.project_rule_sources.clear();
    // The previous turn's next step is spent — a new turn is under way.
    crate::suggestion::dismiss(state);
    seal_analysis_segment(state);
    // The Active Goal indicator begins with the turn: a new task replaces the
    // last goal with a fresh clock, a continuation keeps its identity and its
    // banked active time.
    let staged = state.staged_goal.take();
    crate::active_goal::begin(state, staged, std::time::Instant::now());
}

/// A segment boundary (assistant start, turn end): freeze any reasoning block
/// still streaming. A clean completion already froze it; one that never got the
/// runtime's completion is marked interrupted rather than presented as done.
fn seal_analysis_segment(state: &mut AppState) {
    state.transcript.finish_thought(None);
}

/// Rebuild the visible Sessions view from the full inventory and the current
/// filter. Selection stays on a row when possible; when the selected row
/// leaves the view the cursor returns to the top rather than pointing past
/// the end.
pub(super) fn refilter_sessions(state: &mut AppState) {
    let selected = state
        .sessions
        .get(state.sessions_selected)
        .map(|session| session.id.clone());
    state.sessions = state
        .all_sessions
        .iter()
        .filter(|session| state.sessions_filter.includes(session.archived))
        .cloned()
        .collect();
    state.sessions_selected = selected
        .and_then(|id| state.sessions.iter().position(|session| session.id == id))
        .unwrap_or(0);
    if state.sessions_selected >= state.sessions.len() {
        state.sessions_selected = 0;
    }
}

fn mark_turn_busy(state: &mut AppState) {
    // Real runtime progress: a goal that was waiting to resume is now running.
    if let Some(goal) = state.active_goal.as_mut() {
        goal.note_progress();
    }
    if !state.is_busy() {
        start_turn(state);
    }
}

/// Rebuild the transcript from a session's durable history. Each entry goes
/// through the same projection a live event does, in a scratch state, so the
/// replay cannot move this session's status, plan, roster or notifications;
/// only the rebuilt transcript is kept.
fn replay_history(
    state: &mut AppState,
    entries: Vec<leveler_client_protocol::UiHistoryEntry>,
    omitted_turns: u32,
) {
    restore_history(state, entries, omitted_turns, false);
}

/// Settle the live roster rows of a review whose durable terminal this client
/// holds.
///
/// The roster is built from child events. A reconnect can lose the reviewer's
/// and an investigator's terminal while the review keeps running server-side,
/// so the transport snapshot cannot settle those rows: the snapshot carries
/// the transcript and the review row, and `project_children` does not record
/// review children as `sub_agent_*` events. The review's durable terminal is
/// the same execution under the durable id, so it settles them here.
fn settle_review_team(state: &mut AppState, summary: &leveler_client_protocol::UiReviewSummary) {
    use leveler_client_protocol::{UiReviewInvestigationState, UiReviewStatus};
    if !summary.status.settled() {
        return;
    }
    state.team.settle_review(
        &summary.id,
        summary.status == UiReviewStatus::Completed,
        state.elapsed_secs,
    );
    for child in &summary.investigations {
        if child.state == UiReviewInvestigationState::Running {
            continue;
        }
        state.team.settle_review(
            &child.id,
            child.state == UiReviewInvestigationState::Completed,
            state.elapsed_secs,
        );
    }
}

/// Apply only the review lifecycle facts of a history answer.
///
/// The full replay rebuilds the whole transcript from the durable log, so it
/// must not run over a live turn. Review facts are not turn state: their
/// identity is the durable review id, their reducer converges on it, and the
/// live event stream applies the very same events. Used when a reconnect's
/// answer arrives while a turn or a user shell is live, so a missed settlement
/// still reaches the conversation.
fn apply_review_facts(state: &mut AppState, entries: Vec<leveler_client_protocol::UiHistoryEntry>) {
    for entry in entries {
        if matches!(
            entry.event,
            RuntimeEvent::ReviewStarted { .. } | RuntimeEvent::ReviewFinished { .. }
        ) {
            apply_runtime(state, entry.event);
        }
    }
}

fn restore_history(
    state: &mut AppState,
    entries: Vec<leveler_client_protocol::UiHistoryEntry>,
    omitted_turns: u32,
    keep_in_flight: bool,
) {
    let mut scratch = AppState::new(
        crate::theme::Theme::no_color(),
        crate::state::Boot {
            session_id: state.session_id.clone(),
            user: String::new(),
            version: String::new(),
            show_welcome: false,
            draft_path: None,
            history_path: None,
            context_window: 0,
            locale: state.locale,
            untrusted_config: Vec::new(),
            model_notice: None,
            thinking: None,
        },
    );
    scratch.size = state.size;
    if omitted_turns > 0 {
        scratch.transcript.push_note(
            state
                .t()
                .history_omitted_turns
                .replace("{}", &omitted_turns.to_string()),
        );
    }
    for entry in entries {
        if entry.turn_start {
            scratch.transcript.finalize_in_flight();
            scratch.transcript.abandon_unsettled_reply();
            start_turn(&mut scratch);
        }
        scratch.elapsed_secs = entry.turn_elapsed_ms / 1000;
        match entry.event {
            // Replay offsets are wall-clock history, not this client's live clock.
            RuntimeEvent::ToolTimingUpdated { id, timing } => {
                scratch.transcript.set_tool_timing(&id, Some(timing), None);
            }
            // A durable review is projected directly: the live handler's
            // `away_summary_pending` gate exists to match an asynchronous
            // answer to the request that asked for it, and a replay has no
            // request in flight. It carries the same turn identity the live
            // row did, so it lands after that turn's terminal exactly once.
            RuntimeEvent::AwaySummary { text } => {
                scratch.transcript.push_away_summary(text);
            }
            event => apply_runtime(&mut scratch, event),
        }
    }
    // A turn the log never closed (its runtime died) has no outcome to show.
    if !keep_in_flight {
        scratch.transcript.finalize_in_flight();
    }
    // A history answer is a snapshot taken earlier than the replay. Input the
    // live transcript admitted or settled after that snapshot is newer than
    // it, and only the runtime can settle it; erasing the row because the
    // replay cannot carry it would make an accepted message vanish. Rows the
    // replay produced itself win, so a consumed input never regresses to
    // pending.
    let journal_held: Vec<_> = state
        .transcript
        .inputs()
        .filter(|input| {
            matches!(
                input.state,
                InputDelivery::Pending | InputDelivery::Cancelled(_)
            )
        })
        .cloned()
        .collect();
    state.transcript.replace_with(scratch.transcript);
    state.plan_detail_item = None;
    crate::image_preview::forget_sent_images(state);
    state.conv.reply_copy.reset_hits();
    state.conv.reply_copy.clear_feedback();
    // `/find` reports this bound instead of implying that the loaded
    // transcript is the whole session.
    state.history_omitted_turns = omitted_turns;
    for row in journal_held {
        if row.state == InputDelivery::Pending {
            state
                .transcript
                .apply_pending_steer(leveler_client_protocol::UiPendingSteer {
                    message_id: row.id,
                    text: row.text,
                    // The row's text names its pictures; the snapshot did not
                    // keep their refs separately.
                    attachments: Vec::new(),
                    revision: row.revision,
                    edit_expires_ms: row.edit_expires_ms,
                    priority: row.priority,
                    promoted: row.promoted,
                });
        } else if !state.transcript.has_input(&row.id) {
            state.transcript.push_input(row.id, row.text, row.state);
        }
    }
    settle_background_rows_from_chrome(state);
    // The rebuilt transcript has its own positions; an index from the previous
    // transcript would name another entry.
}

/// Localized text for a structured live-switch rejection.
fn switch_rejected_message(
    t: &crate::i18n::UiText,
    switch: Option<&leveler_client_protocol::UiModelSwitch>,
    model: &leveler_client_protocol::ModelRef,
) -> String {
    let reason = match switch.and_then(|switch| switch.rejection) {
        Some(leveler_client_protocol::UiModelSwitchRejection::ToolCallingUnsupported) => {
            t.switch_reject_tool_calling
        }
        Some(leveler_client_protocol::UiModelSwitchRejection::ImagesUnsupported) => {
            t.switch_reject_images
        }
        Some(leveler_client_protocol::UiModelSwitchRejection::ProfileUnavailable) => {
            t.switch_reject_profile
        }
        Some(leveler_client_protocol::UiModelSwitchRejection::ExecutionOverridesUnavailable) => {
            t.switch_reject_overrides
        }
        Some(leveler_client_protocol::UiModelSwitchRejection::ContextWindowInsufficient) | None => {
            t.switch_reject_context_window
        }
    };
    t.model_switch_rejected
        .replace("{reason}", reason)
        .replace("{model}", &model.to_string())
}

/// Update header metadata from a snapshot without touching the transcript.
fn apply_meta(state: &mut AppState, session: &UiSessionSnapshot) {
    if state.session_id != session.id {
        crate::pending_steer::restore_draft(state);
    }
    if state.repository != session.repository {
        state.file_candidates.clear();
        state.file_index_requested = false;
        // Skill slash catalog is rooted on the repo; drop cache so the next
        // `/` rescans project + user skills for the new workspace.
        state.skill_commands.clear();
        state.skill_catalog_root = None;
    }
    state.snapshot_version = Some(session.last_sequence.unwrap_or(0));
    state.session_id = session.id.clone();
    state.session_identity = session.identity.clone();
    if !state.launch_repository_resolved {
        state.launch_repository = session.repository.clone();
        state.launch_repository_resolved = true;
    }
    state.repository = session.repository.clone();
    state.branch = session.branch.clone();
    state.goal = session.goal.clone();
    // The header and the model picker show the session's NEXT model — the
    // user's committed choice. `model` names the model a live turn is still
    // sending to; a switch made mid-turn must be visible here, or the picker
    // would present the old model as the current selection.
    let configured = session
        .configured_model
        .clone()
        .or_else(|| session.model.clone());
    let model_label = configured
        .as_ref()
        .map(|m| m.to_string())
        .unwrap_or_else(|| "Auto".to_string());
    if state.model_label != model_label {
        // The context accounting was measured against the previous model's
        // resolved policy. A different model makes every one of its figures a
        // denominator the next request never uses, so drop it with the token
        // fallback; the refreshed query answers with the new policy's numbers
        // (or nothing, until an assembled request exists).
        state.context.loaded = None;
        state.context_tokens = 0;
        state.token_input = 0;
        state.token_output = 0;
        state.token_cached = 0;
    }
    state.model_label = model_label;
    // A committed switch is WAITING while the runtime reports a live pending
    // switch state. Capture the previous facts before adopting the snapshot's
    // own; the transition out of waiting is the runtime's adoption fact.
    let was_waiting = state.model_switch_waiting();
    let previously_rejected = matches!(
        state.model_switch.as_ref(),
        Some(leveler_client_protocol::UiModelSwitch {
            state: leveler_client_protocol::UiModelSwitchState::Rejected,
            ..
        })
    );
    state.configured_model = configured.clone();
    state.executing_model = session.model.clone();
    state.model_switch = session.model_switch.clone();
    // The snapshot's own status says whether a turn is live; `state.status`
    // is updated by the caller after apply_meta on an open/resync snapshot.
    let now_waiting = session.status == "running"
        && matches!(
            state.model_switch.as_ref(),
            Some(leveler_client_protocol::UiModelSwitch {
                state: leveler_client_protocol::UiModelSwitchState::Pending,
                ..
            })
        );
    let now_rejected = matches!(
        state.model_switch.as_ref(),
        Some(leveler_client_protocol::UiModelSwitch {
            state: leveler_client_protocol::UiModelSwitchState::Rejected,
            ..
        })
    );
    // A switch this client sent is settled only by the runtime's own row
    // naming the choice — and only in the session the command targeted. The
    // executing model is NOT a confirmation: re-selecting the model a running
    // turn already uses (A→B→A) would then "confirm" a choice the runtime had
    // not committed.
    if let Some(pending) = state.pending_model.clone()
        && pending.session_id == session.id
        && configured.as_ref() == Some(&pending.model)
    {
        state.pending_model = None;
        let switched = state.t().model_switched;
        // While a turn runs, the row names the COMMITTED choice; the request
        // boundary has not come yet, so do not claim it is already executing.
        let message = if now_waiting {
            state
                .t()
                .model_switch_pending_live
                .replace("{model}", &pending.model.to_string())
        } else if now_rejected {
            switch_rejected_message(state.t(), state.model_switch.as_ref(), &pending.model)
        } else {
            switched.replace("{model}", &pending.model.to_string())
        };
        state.notification = Some(Notification {
            level: NotificationLevel::Info,
            message,
        });
    }
    // The running turn adopted the committed model: the runtime's structured
    // state cleared because the executing model moved onto the configured
    // choice. A rejection is NOT an adoption and never announces one.
    if was_waiting
        && !now_waiting
        && !now_rejected
        && session.status == "running"
        && session.model.is_some()
        && session.model == configured
    {
        let switched = state.t().model_switched;
        let model = configured
            .as_ref()
            .map(|m| m.to_string())
            .unwrap_or_default();
        state.notification = Some(Notification {
            level: NotificationLevel::Info,
            message: switched.replace("{model}", &model),
        });
    }
    // A rejection is an explicit result for THIS turn: show its structured
    // reason once when the state first turns rejected.
    if now_rejected && !previously_rejected {
        let model = state
            .model_switch
            .as_ref()
            .map(|state| state.model.clone())
            .or_else(|| configured.clone());
        if let Some(model) = model {
            state.notification = Some(Notification {
                level: NotificationLevel::Warning,
                message: switch_rejected_message(state.t(), state.model_switch.as_ref(), &model),
            });
        }
    }
    state.mode = session.mode;
    state.permission_contract = session.permission_contract;
    state.mode_label = mode_label(session.mode).to_string();
    state.available_models = session.available_models.clone();
    state.vision = session.vision;
    // The runtime owns the level; adopt it so a reconnect cannot show a stale
    // local guess. Absent on an old runtime means keep what we have.
    if session.thinking.is_some() {
        state.thinking = session.thinking.clone();
    }
    // Product axes: the session record is the source of truth; adopt when the
    // runtime sends them so a reconnect cannot show a stale local guess. Old
    // runtimes omit the fields — keep the local value then.
    if let Some(collaboration) = &session.collaboration {
        state.collaboration = collaboration.clone();
    }
    // Provenance belongs to the opened session, not to the client: an ordinary
    // native session clears whatever the previous session showed.
    state.foreign_origin = session.foreign_origin.clone();
}

/// What a snapshot is allowed to do to the view's transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TranscriptAdoption {
    /// The snapshot is the view: opening a session, or resyncing after events
    /// were missed. Its messages replace what is on screen.
    Replace,
    /// The snapshot only confirms a command this client sent. Its messages are
    /// conversation text and carry no tool calls, so rebuilding from them would
    /// erase every tool row the session has shown — one wipe per message sent.
    KeepLive,
}

/// Apply a snapshot that only confirms a command (a delivered submission, a
/// rejected one): runtime truth for status and pending work, but never a
/// reason to throw away the live transcript.
///
/// `settled_after_dispatch` says this client has applied a turn terminal since
/// the command was dispatched. The snapshot was captured as the command was
/// admitted, so every field in it is older than that terminal: adopting its
/// `running` status would reopen a finished turn, and its cleanup would cancel
/// the recap the finished turn just asked for. The crash-window evidence is
/// the exception: it is the only thing that can explain and release a recovery
/// rejection, so merge exactly that fact.
pub(super) fn apply_session_confirmation(
    state: &mut AppState,
    session: UiSessionSnapshot,
    settled_after_dispatch: bool,
) {
    if settled_after_dispatch {
        apply_snapshot_evidence(state, &session);
        return;
    }
    apply_session_with(state, session, TranscriptAdoption::KeepLive);
}

fn apply_session(state: &mut AppState, session: UiSessionSnapshot) {
    apply_session_with(state, session, TranscriptAdoption::Replace);
}

/// Merge one snapshot's crash-window evidence, honouring what the client
/// already knows.
///
/// A snapshot with evidence is authoritative. An empty snapshot clears the
/// client's evidence only when it can have observed the rejection that
/// produced it: provisional evidence is recorded with the version the client
/// last saw, and an older (or same-version) snapshot cannot invalidate it.
/// Call ids this client already acknowledged stay closed even if an older
/// snapshot still lists them.
fn apply_snapshot_evidence(state: &mut AppState, session: &UiSessionSnapshot) {
    let acknowledged = &state.recovery_acknowledged_calls;
    let incoming: Vec<_> = session
        .interrupted_tool_calls
        .iter()
        .filter(|call| !acknowledged.contains(&call.call_id))
        .cloned()
        .collect();
    if !incoming.is_empty() {
        state.interrupted_tool_calls = incoming;
        state.recovery_evidence_version = None;
        return;
    }
    if let Some(provisional_version) = state.recovery_evidence_version
        && session.last_sequence.unwrap_or(0) <= provisional_version
    {
        // A snapshot at or below the version the rejection was observed at
        // predates it; it cannot clear evidence it never saw.
        return;
    }
    state.interrupted_tool_calls.clear();
    state.recovery_evidence_version = None;
}

/// Record the typed recovery evidence a terminal carried when the snapshot
/// path left the client without it.
///
/// The runtime's `TurnFailed` names the exact interrupted call. It is
/// provisional — a later snapshot remains the authority — but without it a
/// rejection could leave the client telling the user to run `/recover` while
/// holding nothing to acknowledge.
fn remember_recovery_stop(state: &mut AppState, stop: &RecoveryStop) {
    if state
        .recovery_acknowledged_calls
        .iter()
        .any(|id| id == &stop.call_id)
        || state
            .interrupted_tool_calls
            .iter()
            .any(|call| call.call_id == stop.call_id)
    {
        return;
    }
    state.interrupted_tool_calls.push(UiInterruptedToolCall {
        call_id: stop.call_id.clone(),
        tool: stop.tool.clone(),
        pending_approval: false,
        state: UiInterruptedCallState::Unknown,
    });
    state.recovery_evidence_version = Some(state.snapshot_version.unwrap_or(0));
}

/// Answer a `/recover` that had to ask the runtime for a fresh snapshot.
///
/// The snapshot is now applied. Evidence opens the confirmation; an empty
/// answer means the runtime no longer holds the gate this client heard about,
/// and saying so is the truthful result rather than a no-op.
fn resolve_recovery_resync(state: &mut AppState) {
    if !state.recovery_resync_pending {
        return;
    }
    state.recovery_resync_pending = false;
    if state.interrupted_tool_calls.is_empty() {
        state.notification = Some(Notification {
            level: NotificationLevel::Info,
            message: state.t().recovery_nothing_to_ack.to_string(),
        });
        return;
    }
    let _ = super::overlay_keys::open_recovery_confirm(state);
}

/// Surface the runtime's structured start-up recovery state.
///
/// The runtime serves canonical session state before no-host recovery finishes,
/// so a failure here is not a blank or absent field: it is the reason live
/// host-only facts may be missing. One row per distinct fact; a resync that
/// carries the same failure must not duplicate it. A command-confirmation
/// snapshot is older than the live turn it confirms, so it never introduces a
/// recovery row.
fn apply_startup_recovery(
    state: &mut AppState,
    recovery: Option<&leveler_client_protocol::UiStartupRecovery>,
    adoption: TranscriptAdoption,
) {
    if adoption != TranscriptAdoption::Replace {
        return;
    }
    let Some(recovery) = recovery else {
        state.startup_recovery_notice = None;
        return;
    };
    match startup_recovery_message(state, recovery) {
        Some((level, message)) => show_startup_recovery(state, level, message),
        None => {
            // Everything still in flight may become a failure; a settled clean
            // read clears the latch so a future distinct failure can surface.
            if !recovery.running {
                state.startup_recovery_notice = None;
            }
        }
    }
}

/// A settlement event for a failure that landed after the first snapshot.
fn apply_startup_recovery_event(
    state: &mut AppState,
    recovery: &leveler_client_protocol::UiStartupRecovery,
) {
    if let Some((level, message)) = startup_recovery_message(state, recovery) {
        show_startup_recovery(state, level, message);
    }
}

fn startup_recovery_message(
    state: &AppState,
    recovery: &leveler_client_protocol::UiStartupRecovery,
) -> Option<(NotificationLevel, String)> {
    let t = state.t();
    let stage = |name: &str| -> String {
        match name {
            "execution_services" => t.startup_recovery_execution_services.to_string(),
            "owed_continuations" => t.startup_recovery_owed_continuations.to_string(),
            other => other.to_string(),
        }
    };
    if !recovery.failures.is_empty() {
        let failures = recovery
            .failures
            .iter()
            .map(|failure| format!("{}: {}", stage(&failure.stage), failure.message))
            .collect::<Vec<_>>()
            .join(" · ");
        Some((
            NotificationLevel::Error,
            format!("{} · {failures}", t.startup_recovery_failed),
        ))
    } else if recovery.recovered_tasks > 0 || recovery.unresolved_intents > 0 {
        let message = t
            .startup_recovery_host_lost
            .replace("{tasks}", &recovery.recovered_tasks.to_string())
            .replace("{intents}", &recovery.unresolved_intents.to_string());
        Some((NotificationLevel::Warning, message))
    } else {
        None
    }
}

fn show_startup_recovery(state: &mut AppState, level: NotificationLevel, message: String) {
    if state.startup_recovery_notice.as_deref() == Some(message.as_str()) {
        return;
    }
    state.startup_recovery_notice = Some(message.clone());
    if level == NotificationLevel::Error {
        state.transcript.push_error(message.clone());
    }
    state.notification = Some(Notification { level, message });
}

/// Adopt the runtime's durable projection of the goal this session owes.
///
/// The snapshot is the only authority for WHICH goal is owed, whether a window
/// is executing it, and whether the user's own pause is in force. The live
/// phase stays on [`crate::active_goal::ActiveGoal`], which owns this client's
/// clock; this decides what is owed, not what is running right now.
fn adopt_execution_task(
    state: &mut AppState,
    task: Option<leveler_client_protocol::UiExecutionTask>,
) {
    let Some(task) = task else {
        state.execution_goal = None;
        // Mid-turn the commit's badge is this turn's own fact; the terminal
        // event settles it, never a metadata refresh.
        if !state.is_busy() {
            state.execution_task_active = false;
        }
        return;
    };
    state.execution_task_active = true;
    // An owed goal with no live window is a continuation point: the runtime
    // still accepts a new turn against it. A live window already owns the
    // turn, so there is no finished terminal to resume while it runs.
    state.resumable_task = !task.running;
    // Only a live window executes the goal contract; owed work with no window,
    // or work the user paused, is not running.
    state.goal_mode_active = task.running && state.status == RuntimeStatus::Busy;
    let now = std::time::Instant::now();
    let paused = task.user_paused || !task.running;
    let title =
        crate::active_goal::short_title(&task.objective).unwrap_or_else(|| task.objective.clone());
    match state.active_goal.as_mut() {
        Some(goal) => {
            // A different goal id is not this goal continuing: identity, Phase
            // and the display clock belong to the goal that owns them, so a
            // second goal starts its own window instead of inheriting the
            // first one's pause or elapsed time.
            let switched = state
                .execution_goal
                .as_ref()
                .is_some_and(|previous| previous.goal_id != task.goal_id);
            if switched {
                goal.replace_with_objective(title, task.objective.clone(), now);
            } else {
                goal.adopt_objective(title, task.objective.clone());
            }
            if paused {
                goal.pause(now);
            } else if goal.phase() == crate::active_goal::GoalPhase::Paused {
                // The user released the pause, so the durable row is the newer
                // fact: the display follows it back into the window.
                goal.resume(now);
            }
        }
        None => {
            let mut goal = crate::active_goal::ActiveGoal::running_with_objective(
                title,
                task.objective.clone(),
                now,
            );
            if paused {
                goal.pause(now);
            }
            state.active_goal = Some(goal);
        }
    }
    state.execution_goal = Some(task);
}

fn apply_session_with(
    state: &mut AppState,
    session: UiSessionSnapshot,
    adoption: TranscriptAdoption,
) {
    // Only a switch to a DIFFERENT session resets per-session view state; a
    // same-session resync (e.g. after a broadcast lag) must keep live plan/diff/
    // token state intact.
    // The initial snapshot establishes the launch repository. After that,
    // another store can reuse the same SessionId with unrelated view state.
    let switching = state.session_id != session.id
        || (state.launch_repository_resolved && state.repository != session.repository);
    if adoption == TranscriptAdoption::Replace {
        // Snapshots carry live tools, but no in-flight model attempt.
        state.model_processing_since = None;
        // A snapshot does not carry transient retry or medium-progress facts;
        // keeping a pre-break one would show a stale countdown/label forever
        // after a resync. The runtime announces a live retry again.
        state.reconnecting = None;
        state.reconnected_until = None;
        clear_medium_activity(state);
        state.startup_recovery_running = session
            .startup_recovery
            .as_ref()
            .is_some_and(|recovery| recovery.running);
    }
    if matches!(
        state.link_status,
        crate::state::RuntimeLinkView::Reconnecting { .. }
    ) {
        // A canonical snapshot proves the link is serving again.
        state.link_status = crate::state::RuntimeLinkView::Connected;
    }
    apply_meta(state, &session);
    apply_startup_recovery(state, session.startup_recovery.as_ref(), adoption);
    // A snapshot names a session the runtime actually has; the deleted-view
    // latch is over.
    state.session_deleted = false;
    // The runtime's own crash-window evidence, not a client-side guess. An
    // empty list means this session holds no recovery gate right now — but a
    // snapshot taken before a rejected submission cannot have observed that
    // rejection, so it must not erase the typed evidence that rejection
    // delivered.
    apply_snapshot_evidence(state, &session);
    // A snapshot is the runtime's own answer. Whatever broke the event stream
    // or left a command's outcome unknown, the client can see canonical state
    // again — the reconnect authority the disconnected state was waiting for.
    state.runtime_connected = true;
    // A snapshot is the recovery authority for the view-integrity errors the
    // transport reported: they were true only while no canonical state could
    // be read. A lost connection has no snapshot and keeps its sticky error.
    let t = state.t();
    if state.notification.as_ref().is_some_and(|notice| {
        notice.level == NotificationLevel::Error
            && (notice.message == t.reconnect_resync_failed
                || notice.message == t.stream_resync_failed)
    }) {
        state.notification = None;
    }
    if switching {
        // Input mode and candidate requests are session-scoped: a recall or
        // scan from the previous session must not land in the new draft.
        state.input_mode = crate::shell_mode::InputMode::Normal;
        state.history_mode = crate::shell_mode::InputMode::Normal;
        state.completion.reset_on_edit();
        // A committed task belongs to the session that committed it.
        state.execution_task_active = false;
        // A review report and its query belong to the session that requested
        // it. Opening another session must never show the old report.
        state.review_report = None;
        state.review_query = None;
        state.review_history_query = None;
        state.review_hits.clear();
        if state.active_screen == crate::screen::Screen::Review {
            state.active_screen = crate::screen::Screen::Conversation;
            state.screen_scroll = 0;
        }
        // A search corpus belongs to the session it was built from. Results,
        // an in-flight scan and an unloaded older-turn count must never cross
        // into the newly opened session.
        state.find.reset();
        state.find_highlight = None;
        state.history_omitted_turns = 0;
        if state.active_screen == crate::screen::Screen::Find {
            state.active_screen = crate::screen::Screen::Conversation;
            state.screen_scroll = 0;
            state.workbench_focus = crate::state::WorkbenchFocus::Input;
        }
    }
    // Snapshot is runtime truth. A pending Shift+Tab from the previous
    // connection must not keep driving the cycle, and a next-step ghost from
    // the transcript this snapshot is about to replace no longer applies.
    state.pending_permission = None;
    crate::suggestion::clear(state);
    crate::suggestion::allow_generated(state);
    crate::away_summary::cancel(state);
    state.status = match session.status.as_str() {
        "running" => RuntimeStatus::Busy,
        "failed" => RuntimeStatus::Error,
        _ => RuntimeStatus::Idle,
    };
    state.finalization_stage = if state.status == RuntimeStatus::Busy {
        session.finalization_stage
    } else {
        None
    };
    if state.status != RuntimeStatus::Busy {
        // The runtime says this turn is over (or was never live here), so a
        // cancel this client sent can no longer be pending.
        state.turn_cancel_requested = false;
    }
    // A turn input this client sent and the runtime has not answered is work
    // still owed. A snapshot taken before it landed must not reopen the
    // composer for a second one — that is how a retry becomes a second turn.
    if state.status == RuntimeStatus::Idle
        && state
            .pending_submissions
            .iter()
            .any(|pending| pending.command.session_id() == Some(&session.id))
    {
        state.status = RuntimeStatus::Busy;
    }
    // A resync snapshot settles whatever transient status the missing
    // terminal left behind (a daemon restart reports the interrupted turn as
    // no longer running). Without this the footer kept drawing that turn's
    // command heartbeat — `命令运行中` — forever, with no turn owning it. Only
    // Replace rebuilds the view; a confirmation (KeepLive) was captured as a
    // command was admitted and must not erase activity of the live turn.
    if adoption == TranscriptAdoption::Replace && state.status != RuntimeStatus::Busy {
        clear_activity(state);
    }

    // A snapshot that IS the view (opening a session, resyncing after events
    // were missed) replaces the live control queue. Only in-process waiters are
    // included, so stale requests from interrupted turns are never resurrected
    // after a runtime restart.
    //
    // A confirmation snapshot is a point-in-time answer to a command this
    // client sent, captured as the command was admitted. A request the turn
    // raised afterwards is absent from it, so rebuilding the queue here would
    // close a prompt the user never answered — and leave the gated call
    // waiting with no way to decide it. The live event stream stays the truth
    // for the queue; only what the view is built from is the snapshot's job.
    if adoption == TranscriptAdoption::Replace {
        // Replies to the previous transcript's replay request cannot replace
        // this snapshot. An empty checkpoint restore issues no new request,
        // so it has to retire the old identity here as well.
        state.history_query = None;
        if matches!(
            state.overlay,
            Some(Overlay::Approval(_))
                | Some(Overlay::Clarification(_))
                | Some(Overlay::DefinitionTrust(_))
        ) {
            state.overlay = None;
        }
        state.pending_interactions.clear();
        for interaction in session.pending_interactions.iter().cloned() {
            let pending = match interaction {
                leveler_client_protocol::UiPendingInteraction::Approval(request) => {
                    PendingInteraction::Approval(request)
                }
                leveler_client_protocol::UiPendingInteraction::Clarification(request) => {
                    PendingInteraction::Clarification {
                        request,
                        attachments: Vec::new(),
                        draft: None,
                    }
                }
                leveler_client_protocol::UiPendingInteraction::DefinitionTrust(request) => {
                    PendingInteraction::DefinitionTrust(Box::new(request))
                }
            };
            if state.overlay.is_none() {
                state.overlay = Some(match pending {
                    PendingInteraction::Approval(request) => {
                        Overlay::Approval(Box::new(ApprovalOverlay::new(request)))
                    }
                    PendingInteraction::Clarification {
                        request,
                        attachments,
                        draft,
                    } => {
                        let mut overlay = ClarificationOverlay::with_draft(request, draft);
                        for attachment in attachments {
                            overlay.add_attachment(attachment);
                        }
                        Overlay::Clarification(Box::new(overlay))
                    }
                    PendingInteraction::DefinitionTrust(request) => {
                        Overlay::DefinitionTrust(Box::new(DefinitionTrustOverlay::new(*request)))
                    }
                });
            } else {
                state.pending_interactions.push_back(pending);
            }
        }
    }

    // Snapshot `plan` is live-view state. Adopt it only while the runtime says
    // this session is actually running and the plan belongs to the open epoch;
    // idle/terminal history is rebuilt from durable events below, through the
    // same reducer as the live stream.
    state.plan = (state.status == RuntimeStatus::Busy
        && session
            .plan
            .as_ref()
            .is_some_and(|plan| plan.state == UiPlanState::Active))
    .then_some(session.plan)
    .flatten();
    let selected_path = state
        .diff
        .as_ref()
        .and_then(|old| old.files.get(state.diff_selected))
        .map(|file| file.path.clone());
    state.diff = session.diff.clone();
    state.diff_selected = selected_path
        .and_then(|path| {
            state
                .diff
                .as_ref()
                .and_then(|diff| diff.files.iter().position(|file| file.path == path))
        })
        .unwrap_or_else(|| {
            let len = state.diff.as_ref().map_or(0, |diff| diff.files.len());
            state.diff_selected.min(len.saturating_sub(1))
        });
    state.checkpoints = session.checkpoints.clone();

    if switching {
        state.child_contribution_query = None;
        state.diff_query = None;
        state.diff_pending = false;
        state.context.track.reset();
        state.context.loaded = None;
        state.usage.track.reset();
        state.usage.loaded = None;
        state.trace.track.reset();
        state.context_tokens = 0;
        state.token_input = 0;
        state.token_output = 0;
        state.token_cached = 0;
        state.settled_turn_usage = None;
        state.project_rule_sources.clear();
        state.background_task_labels.clear();
        seal_analysis_segment(state);
        clear_activity(state);
        state.finalization_stage = None;
        state.turn_tool_calls = 0;
        state.screen_scroll = 0;
        state.pending_attachments.clear();
        state.history_search = None;
        state.command_selected = None;
        // Another session's children are not this session's.
        state.team = crate::multi_agent::TaskTeamView::default();
        // Nor is its open Activity: a detail page must not survive into a
        // session that never had that task — and neither does the page a
        // detail would return to.
        state.activity_open = None;
        state.activity_selected = None;
        state.activity_view = crate::activity::ActivityView::default();
        state.detail_return = None;
        // A side thread is scoped to the run it observed: leaving it behind
        // would let a follow-up reference a conversation this session never
        // had. Return to Main and drop it (the main draft is swapped back in).
        let template = state.image_token_template();
        if state.surface == crate::btw::SurfaceFocus::Btw {
            super::leave_btw(state);
        }
        // Clear the main draft only after it has been swapped back. Neither
        // surface may restore another session's attachment identities.
        state.composer.clear_edit_history();
        state.composer.set_edit_attachments(&[]);
        state.btw = crate::btw::BtwThread::default();
        state.btw.draft.set_image_token_template(&template);
        // The Active Goal belongs to one session's task; another session never
        // continues it.
        state.active_goal = None;
    }
    // A live turn this client did not submit (a reconnect, another client)
    // still owns an Active Goal: adopt the session's authoritative objective so
    // the header reflects the running task.
    if state.status == RuntimeStatus::Busy && state.active_goal.is_none() {
        crate::active_goal::begin(state, None, std::time::Instant::now());
    }
    // A committed task outlives the turn window. The snapshot carries its
    // durable goal so a reconnecting client restores the badge and the real
    // objective — including the paused state of work that is still owed.
    adopt_execution_task(state, session.execution_task.clone());
    // A reconnect snapshot replaces (rather than merges) the active process
    // projection. Its entries come from the process registry, so terminal
    // records retained by the registry or replayed transcript events cannot
    // resurrect here.
    replace_active_background_tasks(
        state,
        &session.active_background_tasks,
        &session.background_tasks,
    );
    state.team.restore(&session.children, state.elapsed_secs);

    // A confirmation keeps the view it confirmed; only an empty one has
    // nothing to lose and takes the snapshot's text.
    if adoption == TranscriptAdoption::KeepLive && !switching && !state.transcript.is_empty() {
        return;
    }

    // Rebuild the transcript from the session's persisted messages. Opening a
    // different session (or a lagged resync) replaces the current view.
    // PendingInput snapshots omit promotion. Keep known reservations only
    // for identical pending rows in this session until ManageSteer refreshes.
    let promoted: std::collections::HashSet<_> = state
        .transcript
        .journal_inputs()
        .iter()
        .filter(|row| !switching && row.promoted && row.state == InputDelivery::Pending)
        .map(|row| row.id.clone())
        .collect();
    state.transcript.clear();
    state.plan_detail_item = None;
    crate::image_preview::forget_sent_images(state);
    state.conv.reply_copy.reset_hits();
    state.conv.reply_copy.clear_feedback();
    // Any command row focus referred to a call in the transcript just dropped.
    state.command_selected = None;
    // Durable goal recaps (long-goal P3) interleave at the transcript
    // position their checkpoint represents: messages `[0..ordinal)` precede
    // the recap. A recap without a usable position lands after the messages
    // — still history, never dropped.
    let mut recaps = session.recaps.iter().cloned().peekable();
    let mut snapshot_assistant = None;
    for message in &session.messages {
        while let Some(next) = recaps.peek() {
            let due = matches!(
                (next.transcript_ordinal, message.ordinal),
                (Some(recap_at), Some(message_at)) if recap_at <= message_at
            );
            if !due {
                break;
            }
            let recap = recaps.next().expect("peeked");
            state.transcript.push_goal_recap(recap);
        }
        match message.role {
            // A compacted-history summary is stored as a User message so the model
            // keeps it as context, but it isn't something the user typed — render
            // it as a distinct assistant/summary block, not a user turn.
            UiRole::User if leveler_client_protocol::is_compaction_summary_text(&message.text) => {
                state.transcript.begin_assistant(message.id.clone());
                state
                    .transcript
                    .append_assistant(&message.id, &message.text);
                state.transcript.finish_assistant(&message.id);
                state.transcript.mark_snapshot_progress(&message.id, true);
            }
            // Written by the runtime into the model's context (a child's
            // settlement, a lost or resumed delegation), not typed by the user.
            UiRole::User
                if message.kind == Some(leveler_client_protocol::UiMessageKind::RuntimeNotice) =>
            {
                state.transcript.push_note(message.text.clone());
            }
            // Accepted input keeps its journal identity across Resume: the
            // row a client drew live is the row it reopens here.
            UiRole::User
                if message.kind == Some(leveler_client_protocol::UiMessageKind::PendingInput) =>
            {
                state.transcript.push_input(
                    message.id.clone(),
                    message.text.clone(),
                    InputDelivery::Pending,
                );
                if promoted.contains(&message.id) {
                    state.transcript.mark_input_promoted(&message.id);
                }
            }
            UiRole::User
                if message.kind == Some(leveler_client_protocol::UiMessageKind::DeliveredInput) =>
            {
                state.transcript.push_input(
                    message.id.clone(),
                    state.message_with_images(message.images, &message.text),
                    InputDelivery::Delivered,
                );
            }
            UiRole::User
                if message.kind == Some(leveler_client_protocol::UiMessageKind::CancelledInput) =>
            {
                state.transcript.push_input(
                    message.id.clone(),
                    message.text.clone(),
                    InputDelivery::Cancelled(String::new()),
                );
            }
            UiRole::User => {
                snapshot_assistant = None;
                let shown = state.message_with_images(message.images, &message.text);
                state.transcript.push_user(shown);
            }
            UiRole::Assistant => {
                state.transcript.begin_assistant(message.id.clone());
                state
                    .transcript
                    .append_assistant(&message.id, &message.text);
                state.transcript.finish_assistant(&message.id);
                snapshot_assistant = Some(&message.id);
            }
            UiRole::Tool => {
                if let Some(id) = snapshot_assistant.take() {
                    state.transcript.mark_snapshot_progress(id, false);
                }
            }
            UiRole::System => {}
        }
    }
    for recap in recaps {
        state.transcript.push_goal_recap(recap);
    }
    // Replayed history carries no tool-call ordering, so the live classifier
    // never fires for it. Decide it from the turn shape instead, or every
    // restored answer would render as undecided (and therefore bounded) prose.
    let tail_settled = !state.is_busy()
        && matches!(session.status.as_str(), "idle" | "completed" | "answered")
        && matches!(
            session.task_status,
            None | Some(
                leveler_client_protocol::UiTaskStatus::Idle
                    | leveler_client_protocol::UiTaskStatus::Completed
                    | leveler_client_protocol::UiTaskStatus::Answered
            )
        )
        && session.interrupted_tool_calls.is_empty()
        && session.active_tools.is_empty();
    state.transcript.classify_replayed_history(tail_settled);
    let restored_history = session
        .history
        .as_ref()
        .is_some_and(|history| !history.entries.is_empty());
    if let Some(history) = session
        .history
        .filter(|history| !history.entries.is_empty())
    {
        restore_history(
            state,
            history.entries,
            history.omitted_turns,
            state.is_busy(),
        );
    }
    // User shell executions (history + a still-running one) survive
    // reconnect via the snapshot; blocks are rebuilt in order.
    for shell in &session.user_shells {
        let running = shell.status == "running";
        let background = shell.status == "background";
        // Back-date the start (possibly below zero) so the live runtime
        // keeps counting from the runtime's elapsed, not from zero at
        // reconnect.
        let started = state.motion_clock.as_millis() as i64 - shell.elapsed_secs as i64 * 1000;
        let existed = state.transcript.user_shell_index(&shell.id).is_some();
        state.transcript.push_user_shell_started(
            shell.id.clone(),
            shell.command.clone(),
            shell.cwd.clone(),
            started,
        );
        if existed {
            let clean = crate::shell_render::sanitize_shell_output(&shell.output_tail);
            state
                .transcript
                .replace_user_shell_output(&shell.id, &clean, shell.output_truncated);
        } else {
            if !shell.output_tail.is_empty() {
                let clean = crate::shell_render::sanitize_shell_output(&shell.output_tail);
                state
                    .transcript
                    .append_user_shell_output(&shell.id, &clean, false);
            }
            if shell.output_truncated {
                state.transcript.mark_user_shell_output_truncated(&shell.id);
            }
        }
        state
            .transcript
            .set_user_shell_full_output(&shell.id, shell.full_output.clone());
        if background {
            state
                .transcript
                .background_user_shell(&shell.id, shell.task_id.as_deref().unwrap_or(""));
        } else if !running {
            state.transcript.complete_user_shell(
                &shell.id,
                shell.exit_code,
                shell.elapsed_secs * 1000,
                crate::transcript::UserShellStatus::from_wire(&shell.status),
            );
        }
    }
    if let Some(report) = session.completion_report
        && !restored_history
    {
        state.transcript.push_completion(report);
    }
    state.turn_tool_calls = session.active_tools.len();
    for tool in session.active_tools {
        // Restored mid-flight calls are shown as normal (not grouped as parallel);
        // the snapshot does not carry the batch flag.
        // Back-dated by the runtime's own clock, so a reconnect does not
        // restart a long command at zero.
        let started = state.elapsed_secs as i64 - (tool.elapsed_ms / 1000) as i64;
        let id = tool.id.clone();
        // The snapshot states the round; restore it verbatim so the reconnected
        // transcript groups the calls exactly as the live stream did. A legacy
        // snapshot carries `None`, and the reducer keeps its old fallback.
        let model_step = tool.model_step;
        // Same for the answer classification: a reconnected client decides the
        // FinalAnswer boundary exactly as the live one did.
        let answer_effect = tool.answer_effect;
        let existing = state
            .transcript
            .tool_calls()
            .into_iter()
            .find(|call| call.id == id)
            .map(|call| call.status);
        if existing.is_some_and(|status| status != crate::transcript::ToolStatus::Running) {
            continue;
        }
        if existing.is_none() {
            state.transcript.push_tool_started(
                tool.id,
                tool.name,
                tool.arguments,
                false,
                started,
                model_step,
                answer_effect,
            );
        }
        state.transcript.resume_tool_clock(&id, started);
        state
            .transcript
            .set_tool_timing(&id, tool.timing, Some(state.elapsed_secs));
        state.transcript.append_tool_output(&id, &tool.output_tail);
    }

    // Welcome card removed: Header owns project context; Input owns model/mode.
}

/// A turn that stopped without a user cancellation but can be resumed.
///
/// Both a user cancel and a runtime interruption keep the goal and offer
/// `继续`; only the wording and the receipt status differ.
fn apply_resumable_turn_stop(state: &mut AppState, status: TurnEndStatus, message: &'static str) {
    note_turn_settled(state);
    state.status = RuntimeStatus::Idle;
    state.finalization_stage = None;
    clear_activity(state);
    state.goal_mode_active = false;
    state.transcript.finalize_in_flight();
    let live_reviews = state.transcript.live_review_ids();
    state
        .team
        .mark_unreported_at_turn_end(state.elapsed_secs, &live_reviews);
    state.cancel_armed = false;
    state.cancel_repeat_armed = false;
    state.turn_cancel_requested = false;
    state.resumable_task = true;
    // A stopped turn keeps its goal: the clock freezes and the indicator waits
    // for `继续` instead of disappearing.
    if let Some(goal) = state.active_goal.as_mut() {
        goal.pause(std::time::Instant::now());
    }
    let summary = turn_end_summary(state, status);
    archive_active_plan(state);
    state.turn_diff_files = None;
    push_turn_receipt(state, status, summary, None);
    seal_analysis_segment(state);
    state.notification = Some(Notification {
        level: NotificationLevel::Warning,
        message: message.to_string(),
    });
}

pub(super) fn mode_label(mode: PermissionProfile) -> &'static str {
    match mode {
        PermissionProfile::RequestApproval => "RequestApproval",
        PermissionProfile::Assisted => "Assisted",
        PermissionProfile::FullAccess => "FullAccess",
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;
    use leveler_client_protocol::{SessionId, UiStartupRecovery, UiStartupRecoveryFailure};

    fn state() -> AppState {
        let mut state = AppState::new(
            crate::theme::Theme::no_color(),
            crate::state::Boot {
                session_id: SessionId::new("s1"),
                user: "u".into(),
                version: "0.1.0".into(),
                show_welcome: false,
                draft_path: None,
                history_path: None,
                context_window: 200_000,
                locale: crate::i18n::Locale::Zh,
                untrusted_config: Vec::new(),
                model_notice: None,
                thinking: None,
            },
        );
        state.size = (100, 40);
        state
    }

    fn failed(stage: &str, message: &str) -> UiStartupRecovery {
        UiStartupRecovery {
            running: false,
            failures: vec![UiStartupRecoveryFailure {
                stage: stage.into(),
                message: message.into(),
            }],
            recovered_tasks: 0,
            unresolved_intents: 0,
        }
    }

    #[test]
    fn a_structured_recovery_failure_reaches_the_user_once() {
        let mut state = state();
        let recovery = failed("execution_services", "host timed out");
        apply_startup_recovery(&mut state, Some(&recovery), TranscriptAdoption::Replace);
        let notice = state.notification.clone().expect("a failure is shown");
        assert_eq!(notice.level, NotificationLevel::Error);
        assert!(notice.message.contains("后台恢复失败"));
        assert!(notice.message.contains("host timed out"));
        let errors_after_first = state
            .transcript
            .items()
            .iter()
            .filter(|item| matches!(item, crate::transcript::TranscriptItem::Error(_)))
            .count();
        assert_eq!(errors_after_first, 1);

        // The same failure in a resync is the same fact; it must not duplicate.
        apply_startup_recovery(&mut state, Some(&recovery), TranscriptAdoption::Replace);
        let errors = state
            .transcript
            .items()
            .iter()
            .filter(|item| matches!(item, crate::transcript::TranscriptItem::Error(_)))
            .count();
        assert_eq!(errors, 1);

        // A different failure is new information and does get its own row.
        let other = failed("owed_continuations", "model missing");
        apply_startup_recovery(&mut state, Some(&other), TranscriptAdoption::Replace);
        let errors = state
            .transcript
            .items()
            .iter()
            .filter(|item| matches!(item, crate::transcript::TranscriptItem::Error(_)))
            .count();
        assert_eq!(errors, 2);
    }

    #[test]
    fn a_lost_host_is_a_warning_and_never_a_completed_claim() {
        let mut state = state();
        let recovery = UiStartupRecovery {
            running: false,
            failures: Vec::new(),
            recovered_tasks: 2,
            unresolved_intents: 1,
        };
        apply_startup_recovery(&mut state, Some(&recovery), TranscriptAdoption::Replace);
        let notice = state.notification.clone().expect("a loss is shown");
        assert_eq!(notice.level, NotificationLevel::Warning);
        assert!(notice.message.contains('2') && notice.message.contains('1'));
        assert!(
            !state
                .transcript
                .items()
                .iter()
                .any(|item| matches!(item, crate::transcript::TranscriptItem::Error(_))),
            "a converged task is not an error row"
        );
    }

    #[test]
    fn a_confirmation_snapshot_never_introduces_a_recovery_row() {
        let mut state = state();
        let recovery = failed("execution_services", "host timed out");
        apply_startup_recovery(&mut state, Some(&recovery), TranscriptAdoption::KeepLive);
        assert!(state.notification.is_none());
        assert!(state.startup_recovery_notice.is_none());
    }
}
