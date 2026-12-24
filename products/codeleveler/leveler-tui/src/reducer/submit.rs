use leveler_client_protocol::{
    ClientCommand, CommandId, MessageId, ModelRef, NotificationLevel, UiReviewScope,
};

use crate::action::Effect;
use crate::screen::{BusyPolicy, Screen};
use crate::state::{AppState, Notification, PendingSubmission, WorkbenchFocus};
use crate::transcript::InputDelivery;

use super::overlay_keys::{
    apply_theme_id, open_checkpoint_picker, open_collab_picker, open_mode_picker,
    open_model_picker, open_recovery_confirm, open_theme_picker, open_unsupported_media,
};
use super::runtime_apply::start_turn;
use super::screen_nav::{
    open_clean, open_diff_screen, open_review_report, open_sessions_screen, open_stats, open_trace,
    toggle_screen,
};

/// "The composer text just changed" hook: re-arm the slash popup and drop any
/// contextual next-step ghost, because the user has now said something with
/// their own hands. Every editing path (typing, paste, delete, kill, `$EDITOR`
/// result, completion) funnels through here, which is why the ghost is
/// destroyed in one place instead of at two dozen call sites.
pub(super) fn touch_slash_filter(state: &mut AppState) {
    // The side thread is a plain conversation: no slash popup, no completions,
    // no next-step ghost. Leaving the main popup state untouched also means
    // returning to Main restores it exactly as it was.
    if state.surface == crate::btw::SurfaceFocus::Btw {
        return;
    }
    state.slash_selected = 0;
    state.slash_popup_dismissed = false;
    // Any edit invalidates the fetched candidate set and its replacement
    // ranges. A response that lands later is dropped by request identity.
    state.completion.reset_on_edit();
    crate::suggestion::dismiss(state);
    if crate::screen::composer_types_slash(state) {
        refresh_skill_catalog(state);
    }
}

pub(super) fn submit(state: &mut AppState) -> Vec<Effect> {
    // Submitting real input spends the ghost. An Enter on an EMPTY composer
    // submits nothing and must leave the offer standing: the ghost is not
    // input, so that keystroke is a no-op, not a rejection of the suggestion.
    if !state.composer.is_empty() {
        crate::suggestion::dismiss(state);
    }
    // Shell Mode is explicit input state; the `!` marker never enters the
    // buffer, so the canonical text is the command itself. An empty shell
    // submission gets its own hint instead of the chat no-op.
    if state.input_mode == crate::shell_mode::InputMode::Shell {
        let cmd = state.composer.canonical_text();
        return submit_user_shell(state, cmd);
    }
    let raw = state.composer.text().trim().to_string();
    // A picture is a message. Only an empty composer with nothing staged is
    // not one.
    if raw.is_empty() && state.pending_attachments.is_empty() {
        return Vec::new();
    }
    // A length mask is how a transcript displays a captured value; it is not
    // the value. Sending it would hand the model a fake credential. Older
    // persisted history can still contain such entries, and a user can paste
    // one from the transcript, so the submission path refuses it.
    if leveler_core::contains_display_mask(&state.composer.canonical_text()) {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state.t().secret.display_mask_refused.to_string(),
        });
        return Vec::new();
    }
    // Only pictures reach the model. Refuse any other staged file here, with
    // the same rule the runtime enforces, instead of sending a message that
    // would come back rejected.
    if let Some(attachment) = state
        .pending_attachments
        .iter()
        .find(|attachment| attachment.kind != leveler_client_protocol::AttachmentKind::Image)
    {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state
                .t()
                .attachment_unsupported
                .replace("{}", &attachment.name),
        });
        return Vec::new();
    }
    // The person is acting again: the previous command's rejection notice is
    // no longer the last word about this input. Its durable transcript record
    // stays.
    super::clear_command_notice(state);
    // Credential review. It runs before slash dispatch so `/goal <key>` is
    // covered too: a captured `/goal` text still starts with the command and
    // the runtime parses it after the value has become a reference.
    //
    // A local command that merely stores its argument (for example
    // `/remember`) has no custody lane; refusing it is the only honest
    // outcome, because running it would persist the plaintext outside the
    // vault.
    let detection_text = state.composer.canonical_text();
    let findings = leveler_core::detect_secrets(&detection_text);
    // `/model [default] <ref>` names a reference the picker's catalog
    // qualifies. When the argument resolves against that same catalog it is a
    // structured model selection, not free text: a provider/model name that
    // merely contains a cue word (or a mixed-letter model id) must switch
    // exactly as the picker does. Anything outside the configured catalog
    // still goes through the credential review below.
    let configured_model_selection = !findings.is_empty()
        && configured_model_reference(&detection_text, &state.available_models).is_some();
    if !findings.is_empty() && !configured_model_selection {
        let slash_name = detection_text
            .trim()
            .strip_prefix('/')
            .and_then(|rest| rest.lines().next())
            .and_then(|line| line.split_whitespace().next())
            .unwrap_or("");
        if slash_name == "secret" {
            // The secure-paste field is the custody lane for this command.
        } else if !slash_name.is_empty()
            && crate::screen::is_known_slash_token(slash_name)
            && slash_name != "goal"
        {
            state.notification = Some(Notification {
                level: NotificationLevel::Warning,
                message: state.t().secret.local_command_refused.to_string(),
            });
            return Vec::new();
        } else {
            state.overlay = Some(crate::overlay::Overlay::SecretReview(Box::new(
                crate::overlay::SecretReviewOverlay::new(detection_text, findings),
            )));
            return Vec::new();
        }
    }
    // A FIRST LINE starting with a KNOWN `/command` is a local slash command,
    // parsed locally and never sent to the model — its argument may span
    // multiple lines (a small pasted goal below the chip threshold must not
    // silently degrade `/goal` into a chat message; R004 F1-adjacent). The
    // unknown-`/xxx` guard keeps its single-line scope so a typo or path-like
    // multiline message is never swallowed.
    //
    // A LARGE paste is represented in the buffer by `[Pasted: N lines]`, so
    // the command prefix lives only in the canonical text. Detecting on the
    // raw buffer alone let a pasted `/goal ...` blob become a Chat message
    // whose first line was the literal command — the same degradation this
    // branch exists to prevent, one threshold higher.
    let canonical;
    let command_text = if raw.starts_with('/') {
        raw.as_str()
    } else {
        canonical = state.composer.canonical_text();
        canonical.trim()
    };
    // An attach command typed after an earlier image token is still that
    // command. Keep the tokens, consume only the command, and use the same
    // attach effect the normal slash path uses.
    if !raw.starts_with('/')
        && let Some(path) = state.composer.take_trailing_attach_command()
    {
        return handle_slash(state, &format!("attach {path}"));
    }
    if let Some(rest) = command_text.strip_prefix('/') {
        let name = rest
            .lines()
            .next()
            .unwrap_or("")
            .split_whitespace()
            .next()
            .unwrap_or("");
        if crate::screen::is_known_slash_token(name) {
            // What a command does lands at the end of the conversation. A user
            // who ran /compact while reading history saw only a notification
            // fade, and the line it wrote stayed a page below them.
            //
            // `/find` and `/jump` are the exception: they open a page or move
            // to a turn the reader chose, and yanking the conversation to the
            // live edge first would be a viewport change neither asked for.
            if !matches!(name, "find" | "search" | "jump") {
                crate::conversation::interaction::jump_to_live_edge(state);
            }
            // `take()` returns the canonical content (paste chips expanded);
            // slash ARGUMENTS must come from it, not from the raw buffer, or
            // a pasted goal/question degrades to its placeholder (R004 F1).
            let expanded = state.composer.take();
            let expanded = expanded.trim();
            let rest_expanded = expanded.strip_prefix('/').unwrap_or(expanded);
            return handle_slash(state, rest_expanded.trim());
        }
        // A known Skill is a real request: a usable one is sent as typed and
        // the runtime injects its procedure; a refused one never becomes a
        // model turn. Only an unknown name falls through to the typo warning.
        match crate::skills::classify_slash_skill_request(state, command_text) {
            crate::skills::SlashSkillRequest::Usable => {}
            crate::skills::SlashSkillRequest::Refused(error) => {
                state.notification = Some(Notification {
                    level: NotificationLevel::Warning,
                    message: skill_refusal_copy(state.t(), &error),
                });
                return Vec::new();
            }
            // Reserve unknown-command feedback for SINGLE-LINE command-shaped
            // typos such as `/hlep`. Absolute paths (`/Users/...`), file
            // names, and multiline slash-prefixed prose are ordinary messages.
            crate::skills::SlashSkillRequest::NotASkill => {
                if !command_text.contains('\n') && looks_like_unknown_slash_command(name) {
                    state.notification = Some(Notification {
                        level: NotificationLevel::Warning,
                        message: state.t().unknown_command_kept.replace("{name}", name),
                    });
                    return Vec::new();
                }
            }
        }
    }
    if state.is_busy() {
        // A Skill request is a procedure load, and a steer is appended as
        // plain text at the next model round — the procedure would be
        // silently lost. Refuse explicitly and leave the draft intact.
        if let Some(request) = crate::skills::mid_turn_skill_request(state, command_text) {
            state.notification = Some(Notification {
                level: NotificationLevel::Warning,
                message: state
                    .t()
                    .skills
                    .invoke_mid_turn
                    .replace("{request}", &request),
            });
            return Vec::new();
        }
        // The RUNNING turn's model is the one that must read this steer, and
        // the client does not know it when the session's next model has been
        // switched mid-turn. The runtime refuses with the same gate; that
        // refusal restores this draft.
        if turn_input_held(state) {
            return Vec::new();
        }
        // The product default: a message typed while a turn runs joins that
        // turn at its next model round. Its pictures travel in the same input;
        // the composer shows the submission state until the runtime settles
        // the input into history.
        let text = state.composer.take().trim().to_string();
        let attachments = std::mem::take(&mut state.pending_attachments);
        if text.is_empty() && attachments.is_empty() {
            return Vec::new();
        }
        let shown = state.message_with_images(attachments.len(), &text);
        let message_id = MessageId::new(leveler_core::new_uuid_string());
        state
            .transcript
            .push_input(message_id.clone(), shown, InputDelivery::Sending);
        let command = ClientCommand::SteerCurrentTurn {
            session_id: state.session_id.clone(),
            content: text,
            attachments,
            message_id: Some(message_id),
        };
        return submit_turn_input(state, command);
    }
    // Vision gate: block sending images to a non-vision model until the user
    // chooses how to proceed (spec §42). Handled before the request is built.
    if !state.pending_attachments.is_empty() && !state.vision {
        open_unsupported_media(state);
        return Vec::new();
    }
    send_message(state)
}

/// `/thinking [auto|off|minimal|low|medium|high|max|reset]`.
///
/// No argument opens the picker. A level applies to this session only; `reset`
/// clears the override so the session goes back to the configured level, which
/// is a different request from `auto` — a session that explicitly asked for no
/// override at all.
fn thinking_slash(state: &mut AppState, command: &str) -> Vec<Effect> {
    let arg = command.split_whitespace().nth(1).unwrap_or("").trim();
    let t = state.t();
    if arg.is_empty() {
        crate::reducer::overlay_keys::open_thinking_picker(state);
        return Vec::new();
    }
    let level = if arg.eq_ignore_ascii_case("reset") {
        None
    } else {
        match leveler_model::ThinkingLevel::parse(arg) {
            Some(level) => Some(level),
            None => {
                state.notification = Some(Notification {
                    level: NotificationLevel::Warning,
                    message: t.thinking_invalid.replacen("{}", arg, 1).replacen(
                        "{}",
                        &leveler_model::ThinkingLevel::values(),
                        1,
                    ),
                });
                return Vec::new();
            }
        }
    };
    state.notification = Some(Notification {
        level: NotificationLevel::Info,
        message: t.thinking_requested.replacen(
            "{}",
            &level.map_or("reset".to_string(), |l| l.to_string()),
            1,
        ),
    });
    vec![Effect::Send(ClientCommand::SetThinkingLevel {
        session_id: state.session_id.clone(),
        level,
    })]
}

/// The configured model reference named by `/model [default] <ref>`, when the
/// whole single-line argument parses and is present in the picker's catalog.
/// `None` for every other shape, so unconfigured references and credential-
/// shaped free text keep the ordinary credential gate.
fn configured_model_reference(text: &str, available: &[ModelRef]) -> Option<ModelRef> {
    let rest = text.trim().strip_prefix("/model")?;
    if !rest.starts_with(char::is_whitespace) || rest.contains('\n') {
        return None;
    }
    let rest = rest.trim();
    let raw = match rest.split_once(char::is_whitespace) {
        Some(("default", tail)) => tail.trim(),
        Some(_) | None => rest,
    };
    if raw.is_empty() || raw.chars().any(char::is_whitespace) {
        return None;
    }
    let model = ModelRef::parse(raw)?;
    available.contains(&model).then_some(model)
}

fn looks_like_unknown_slash_command(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '-' | '_'))
}

/// One-line, localized reason for a refused `/skill`. The registry's own
/// `Display` is precise but English and repeats the token; the notice keeps
/// the product language and the specific state.
fn skill_refusal_copy(
    t: &crate::i18n::UiText,
    error: &leveler_skills::SkillCommandError,
) -> String {
    use leveler_skills::SkillCommandError;
    let (token, reason) = match error {
        SkillCommandError::Unavailable { token, state, .. } => {
            let reason = if let Some(reason) = state.strip_prefix("disabled:") {
                format!("{} — {}", t.skills.status_disabled, reason.trim())
            } else if let Some(reason) = state.strip_prefix("invalid:") {
                format!("{} — {}", t.skills.status_invalid, reason.trim())
            } else {
                state.clone()
            };
            (token, reason)
        }
        SkillCommandError::UserInvocationDisabled { token, .. } => {
            (token, t.skills.model_only.to_string())
        }
        SkillCommandError::Untrusted { token, state, .. } => {
            (token, format!("{} — {state}", t.skills.status_untrusted))
        }
        SkillCommandError::Shadowed { token, .. } => (token, t.skills.shadowed.to_string()),
        // Unknown and reserved names never reach this helper.
        SkillCommandError::NotFound { token } | SkillCommandError::Reserved { token } => {
            (token, String::new())
        }
    };
    t.skills
        .invoke_refused
        .replace("{token}", &format!("/{}", token.trim_start_matches('/')))
        .replace("{reason}", &reason)
}

/// `/secret` — open the masked secure-paste field.
fn open_secure_paste(state: &mut AppState, argument: &str) -> Vec<Effect> {
    if !argument.trim().is_empty() {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state.t().secret.paste_secret_usage.to_string(),
        });
        return Vec::new();
    }
    state.overlay = Some(crate::overlay::Overlay::SecurePaste(Box::new(
        crate::overlay::SecurePasteOverlay::new(),
    )));
    Vec::new()
}

/// Apply the person's decision from the credential review.
pub(super) fn submit_secret_review(
    state: &mut AppState,
    review: crate::overlay::SecretReviewOverlay,
    choice: crate::overlay::SecretReviewChoice,
) -> Vec<Effect> {
    use crate::overlay::SecretReviewChoice;
    // The same blockers the ordinary submit path applies before it consumes
    // the draft. Returning now leaves the composer untouched.
    if turn_input_held(state) {
        return Vec::new();
    }
    if !state.is_busy() && !state.pending_attachments.is_empty() && !state.vision {
        open_unsupported_media(state);
        return Vec::new();
    }
    if let Some(request) = crate::skills::mid_turn_skill_request(state, &review.draft)
        && state.is_busy()
    {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state
                .t()
                .skills
                .invoke_mid_turn
                .replace("{request}", &request),
        });
        return Vec::new();
    }
    match choice {
        SecretReviewChoice::Back => Vec::new(),
        SecretReviewChoice::Plaintext => {
            let masked = masked_text(&review.draft, &review.findings);
            // The user's raw words go to the runtime; the display form is
            // already in the conversation. Neither belongs in ↑ history: the
            // mask is not a value, and the raw text is a credential.
            let text = state.composer.take_unrecorded();
            deliver_secret_input(state, text, Vec::new(), true, masked)
        }
        SecretReviewChoice::Capture => {
            let mut captures = Vec::new();
            let mut content = review.draft.clone();
            for finding in review.findings.iter().rev() {
                let value = review.draft[finding.start..finding.end].to_string();
                let placeholder =
                    format!("{{{{secret-capture:{}}}}}", leveler_core::new_uuid_string());
                content.replace_range(finding.start..finding.end, &placeholder);
                captures.push(
                    leveler_client_protocol::secret::SecretCapture::new(placeholder, value)
                        .with_key_hint(finding.key.clone()),
                );
            }
            let masked = masked_text(&review.draft, &review.findings);
            // A capture submission has no recallable history form: the raw
            // words are a credential and the mask is not text the user wrote.
            let _ = state.composer.take_unrecorded();
            deliver_secret_input(state, content, captures, false, masked)
        }
    }
}

/// A display/history form with each value replaced by its length mask.
fn masked_text(text: &str, findings: &[leveler_core::SecretFinding]) -> String {
    let mut out = text.to_string();
    for finding in findings.iter().rev() {
        out.replace_range(
            finding.start..finding.end,
            &leveler_core::masked_secret(finding.value(text)),
        );
    }
    out
}

/// Send one reviewed input through the ordinary turn-input delivery, choosing
/// idle vs steer exactly like the normal submit path.
fn deliver_secret_input(
    state: &mut AppState,
    content: String,
    captures: Vec<leveler_client_protocol::secret::SecretCapture>,
    plaintext_ack: bool,
    display: String,
) -> Vec<Effect> {
    if turn_input_held(state) {
        return Vec::new();
    }
    if state.is_busy() {
        let attachments = std::mem::take(&mut state.pending_attachments);
        let message_id = MessageId::new(leveler_core::new_uuid_string());
        state
            .transcript
            .push_input(message_id.clone(), display, InputDelivery::Sending);
        let command = ClientCommand::SteerUserInput {
            session_id: state.session_id.clone(),
            content,
            attachments,
            secret_captures: captures,
            plaintext_secret_ack: plaintext_ack,
            message_id: Some(message_id),
        };
        return submit_turn_input(state, command);
    }
    if !state.pending_attachments.is_empty() && !state.vision {
        open_unsupported_media(state);
        return Vec::new();
    }
    let attachments = std::mem::take(&mut state.pending_attachments);
    state.staged_goal = Some(crate::active_goal::StagedGoal {
        title: crate::active_goal::short_title(&display),
        objective: Some(display.clone()),
        continuation: resumes_goal(state),
    });
    start_turn(state);
    super::clear_command_notice(state);
    state.goal_mode_active = state.collaboration.eq_ignore_ascii_case("goal");
    let command = ClientCommand::SubmitUserInput {
        session_id: state.session_id.clone(),
        content,
        attachments,
        secret_captures: captures,
        plaintext_secret_ack: plaintext_ack,
    };
    submit_turn_input(state, command)
}

/// Build and send the current composer message with its attachments, clearing
/// both. Assumes vision gating has already passed.
pub(super) fn send_message(state: &mut AppState) -> Vec<Effect> {
    if turn_input_held(state) {
        return Vec::new();
    }
    let content = state.composer.take();
    let attachments = std::mem::take(&mut state.pending_attachments);
    let shown = state.message_with_images(attachments.len(), &content);
    state.transcript.push_user_if_new(shown.clone());
    // The row keeps the chip only. These records are what a later hover
    // previews, and they never go back into the sentence.
    if !attachments.is_empty()
        && let Some(item) = state.transcript.len().checked_sub(1)
        && matches!(
            state.transcript.items().get(item),
            Some(crate::transcript::TranscriptItem::User(text)) if text == &shown
        )
    {
        crate::image_preview::remember_sent_images(state, item, shown, attachments.clone());
    }
    // Stage the turn's goal identity before it flips to Busy. In Goal mode
    // every turn belongs to the goal on screen; in Chat the runtime's own
    // structured intent decides whether this message re-enters a goal, and the
    // client projects that fact instead of guessing it from the text.
    let continuation = resumes_goal(state);
    state.staged_goal = Some(crate::active_goal::StagedGoal {
        title: crate::active_goal::short_title(&content),
        objective: Some(content.clone()),
        continuation,
    });
    // Go Busy immediately (not on the first runtime event): closes the
    // submit→first-event window where a second submit would send instead of
    // queue, double-driving the runtime.
    start_turn(state);
    super::clear_command_notice(state);
    // Mirror session collaboration on the busy chrome (footer/plan shell).
    // Runtime maps collaboration=goal SubmitMessage → goal turn profile; a
    // picture is part of that message, not a downgrade to Chat.
    state.goal_mode_active = state.collaboration.eq_ignore_ascii_case("goal");
    let command = turn_input_command(state, content, attachments);
    submit_turn_input(state, command)
}

/// Whether this submitted text belongs to the goal already on screen.
///
/// Only the session's collaboration axis answers that on the client: in Goal
/// mode every turn is the goal's. In Chat, whether an ordinary message
/// continues a goal is the model's reading, declared through the runtime's
/// structured intent tool; the client never classifies the user's words.
fn resumes_goal(state: &AppState) -> bool {
    state.collaboration.eq_ignore_ascii_case("goal")
}

/// The command a user's turn input becomes.
///
/// An ordinary message stays [`ClientCommand::SubmitMessage`]. The runtime —
/// not the client — decides whether the model's structured declaration makes it
/// a continuation, so any language and phrasing takes the same path.
fn turn_input_command(
    state: &AppState,
    content: String,
    attachments: Vec<leveler_client_protocol::AttachmentRef>,
) -> ClientCommand {
    ClientCommand::SubmitMessage {
        session_id: state.session_id.clone(),
        content,
        attachments,
    }
}

/// Send one 待发送 item through the ordinary turn-input delivery. While a turn
/// runs it steers that turn; otherwise it starts one. The item stays in the
/// list — marked sending — until the runtime answers for its id.
pub(super) fn send_pending_input(state: &mut AppState, index: usize) -> Vec<Effect> {
    let Some(item) = state.pending_inputs.get(index) else {
        return Vec::new();
    };
    if !item.is_unsent() {
        return Vec::new();
    }
    // The list is shared bottom-control state; an item written for another
    // session is not this session's to send.
    if item.session_id != state.session_id {
        return Vec::new();
    }
    let content = item.text.clone();
    let attachments = item.attachments.clone();
    let message_id = item.message_id.clone();
    if turn_input_held(state) {
        return Vec::new();
    }
    if !state.is_busy() && !attachments.is_empty() && !state.vision {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state.t().pending_input_image_unsupported.to_string(),
        });
        return Vec::new();
    }
    let command = if state.is_busy() {
        ClientCommand::SteerCurrentTurn {
            session_id: state.session_id.clone(),
            content,
            attachments,
            message_id: Some(message_id),
        }
    } else {
        // The runtime announces an admitted turn's message itself
        // (`UserMessageAdded`); only the optimistic Busy is ours to set.
        let continuation = resumes_goal(state);
        state.staged_goal = Some(crate::active_goal::StagedGoal {
            title: crate::active_goal::short_title(&content),
            objective: Some(content.clone()),
            continuation,
        });
        start_turn(state);
        turn_input_command(state, content, attachments)
    };
    let effects = submit_turn_input(state, command);
    if let Some(Effect::Submit { command_id, .. }) = effects.first() {
        state.pending_inputs[index].state =
            crate::pending_inputs::PendingInputState::Submitting(command_id.clone());
    }
    effects
}

/// Move the composer's text into 待发送: the explicit "process after the
/// running task" lane.
///
/// Ordinary Enter during a turn steers. This is the other choice, and it is
/// only reachable by an explicit gesture (Tab with a typed message), so the
/// two lanes never compete for the same keystroke. The item is client-local:
/// it is not in the runtime's journal until the client actually sends it.
pub(super) fn queue_for_after_turn(state: &mut AppState) -> Vec<Effect> {
    // The queue is a message, not a text field: the staged pictures travel
    // with it and are what its row, edit and eventual send carry. If the
    // current turn cannot read them the runtime refuses the steer; if the
    // queue drains into a new turn, `send_pending_input` applies the session
    // model's gate before that turn starts.
    let text = state.composer.take().trim().to_string();
    let attachments = std::mem::take(&mut state.pending_attachments);
    if text.is_empty() && attachments.is_empty() {
        return Vec::new();
    }
    state.pending_inputs.push(
        crate::pending_inputs::PendingInput::queued_with_attachments(
            text,
            attachments,
            state.session_id.clone(),
        ),
    );
    state.pending_selected = state.pending_inputs.len() - 1;
    Vec::new()
}

/// Take the head of the 待发送 queue when the runtime is genuinely ready for
/// the next turn, and submit it as that turn.
///
/// This is the only automatic drain, and it lives here because `reduce` is the
/// single authority over `AppState`: every action — a terminal runtime event, an
/// idle snapshot, a reconnect, an effect completion, a keystroke — runs through
/// `reduce`, which calls this once at its tail. A second event in the same ready
/// window therefore cannot send the same item twice: the first call moved the
/// item to `Submitting`, emptied `pending_submissions`, and made the status
/// `Busy`, and any of those three alone is enough to stop the next call.
///
/// Ready means the runtime's own state, not a presentation event: connected,
/// not `Busy`, no turn input still in flight, and nothing blocking on the user
/// (an overlay / pending interaction). The runtime status is the authority — a
/// `TurnCompleted` presentation event is never the trigger by itself.
///
/// Only the FIFO head is considered, and only while it is still `Queued`. An
/// in-flight head (`Submitting` / `DeliveryUnknown`) is already a pending
/// submission, so the in-flight check stops the drain; a `Failed` head pauses
/// the queue until the user decides, because retrying it automatically would
/// loop and skipping past it would reorder the user's own messages.
pub(super) fn drain_pending_input(state: &mut AppState) -> Option<Effect> {
    if state.quit_pending
        || !state.runtime_connected
        || state.link_status.build_mismatch()
        || state.is_busy()
    {
        return None;
    }
    // A question the runtime is blocked on means it is not ready for a new
    // turn, whatever the coarse status says.
    if state.overlay.is_some() || !state.pending_interactions.is_empty() {
        return None;
    }
    // An earlier turn input has not been answered yet and may already be
    // running; starting a turn behind it would double-drive the runtime.
    if !state.pending_submissions.is_empty() {
        return None;
    }
    let head = state.pending_inputs.first()?;
    if !head.is_queued() || head.session_id != state.session_id {
        return None;
    }
    // Accepted input goes first. A reconnect snapshot may still be waiting
    // for ManageSteer to report that Esc reserved it for the next turn.
    // Only automatic Tab delivery waits; manual send and withdrawal stay live.
    if state
        .transcript
        .journal_inputs()
        .iter()
        .any(|row| row.state == InputDelivery::Pending)
    {
        return None;
    }
    // A queued message with pictures cannot start on a model that cannot read
    // them. Pause silently: the item stays queued, and the user is told when
    // they try to send it by hand (or after switching models).
    if !head.attachments.is_empty() && !state.vision {
        return None;
    }
    // Not busy by the checks above, so this submits a new turn (never a steer).
    send_pending_input(state, 0).into_iter().next()
}

/// Return one unsent item to the composer without creating a delivery.
pub(super) fn edit_pending_input(state: &mut AppState, index: usize) {
    let Some(item) = state.pending_inputs.get(index) else {
        return;
    };
    if !item.is_unsent()
        || item.session_id != state.session_id
        || state.surface != crate::btw::SurfaceFocus::Main
    {
        return;
    }
    if !state.composer.is_empty() || !state.pending_attachments.is_empty() {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state.t().pending_input_edit_draft.to_string(),
        });
        return;
    }
    let text = item.text.clone();
    let attachments = item.attachments.clone();
    delete_pending_input(state, index);
    state.pending_hits.clear();
    state.composer.replace(text);
    state.pending_attachments = attachments;
    super::shell::reset_after_submit(state);
    state.workbench_focus = WorkbenchFocus::Input;
    touch_slash_filter(state);
}

/// Delete one unsent 待发送 item. Local only: it never reached the runtime.
pub(super) fn delete_pending_input(state: &mut AppState, index: usize) {
    if state
        .pending_inputs
        .get(index)
        .is_some_and(crate::pending_inputs::PendingInput::is_unsent)
    {
        state.pending_inputs.remove(index);
        state.pending_hover = None;
        state.pending_selected = state
            .pending_selected
            .min(state.pending_inputs.len().saturating_sub(1));
        if state.pending_inputs.is_empty() && state.workbench_focus == WorkbenchFocus::Pending {
            state.workbench_focus = WorkbenchFocus::Input;
        }
    }
}

/// Refuse a new turn input while an earlier one to this session has no answer
/// from the runtime (it may already be running), or while nothing can reach
/// the runtime at all. The caller leaves the typed text in place.
fn turn_input_held(state: &mut AppState) -> bool {
    let message = if !state.runtime_connected || state.link_status.build_mismatch() {
        state.t().input_held_offline
    } else if state.session_deleted {
        state.t().session_deleted_input_held
    } else if state
        .pending_submissions
        .iter()
        .any(|p| p.unconfirmed && p.command.session_id() == Some(&state.session_id))
    {
        state.t().submission_held
    } else {
        return false;
    };
    state.notification = Some(Notification {
        level: NotificationLevel::Warning,
        message: message.to_string(),
    });
    true
}

/// A turn input gets its id here, where the logical command is created — not
/// per transport attempt — and the client keeps it until the runtime answers.
fn submit_turn_input(state: &mut AppState, command: ClientCommand) -> Vec<Effect> {
    // What the user just sent, and the turn it drives, are the live edge.
    crate::conversation::interaction::jump_to_live_edge(state);
    let command_id = CommandId::generate();
    state.pending_submissions.push(PendingSubmission {
        command_id: command_id.clone(),
        command: command.clone(),
        unconfirmed: false,
        settled_turns: state.settled_turns,
    });
    vec![Effect::Submit {
        command,
        command_id,
    }]
}

/// The text a turn input showed in the conversation when it was sent.
pub(super) fn turn_input_text(command: &ClientCommand) -> Option<&str> {
    match command {
        ClientCommand::SubmitMessage { content, .. }
        | ClientCommand::SteerCurrentTurn { content, .. }
        | ClientCommand::RunGoal { content, .. }
        | ClientCommand::ResumeTask { content, .. } => Some(content),
        _ => None,
    }
}

/// Rebuild the draft a reviewed secret submission came from.
///
/// A capture submission's text carries client placeholders, not the user's
/// words. The values are still in this command's captures (client memory
/// only), so putting them back restores exactly what the user typed and lets
/// them continue the same safe-capture flow. Nothing here is persisted: the
/// composer is live state, and the draft writer refuses a text the detector
/// still calls a candidate.
fn restore_captured_text(
    content: String,
    captures: &[leveler_client_protocol::secret::SecretCapture],
) -> String {
    let mut text = content;
    for capture in captures {
        text = text.replace(capture.placeholder.as_str(), capture.value.expose());
    }
    text
}

/// Put a turn input the runtime did not run back where the user typed it,
/// ahead of anything typed since.
pub(super) fn restore_turn_input(state: &mut AppState, command: ClientCommand) {
    let (text, attachments) = match command {
        ClientCommand::SubmitMessage {
            content,
            attachments,
            ..
        } => (content, attachments),
        ClientCommand::SteerCurrentTurn {
            content,
            attachments,
            ..
        } => (content, attachments),
        ClientCommand::RunGoal {
            content,
            attachments,
            ..
        } => (format!("/goal {content}"), attachments),
        ClientCommand::SubmitUserInput {
            content,
            attachments,
            secret_captures,
            ..
        } => (
            restore_captured_text(content, &secret_captures),
            attachments,
        ),
        ClientCommand::SteerUserInput {
            content,
            attachments,
            secret_captures,
            ..
        } => (
            restore_captured_text(content, &secret_captures),
            attachments,
        ),
        ClientCommand::ResumeTask { content, .. } => (content, Vec::new()),
        _ => return,
    };
    // The text a message shows names its pictures. A message that was only a
    // picture (or a secret input whose text is not restored) still needs its
    // tokens, or the composer's reconciliation would drop the attachments.
    let template = state.image_token_template();
    let tokens = crate::composer::scan_image_tokens(&text, &template).len();
    let text = if tokens < attachments.len() {
        let mut parts: Vec<String> = (tokens + 1..=attachments.len())
            .map(|number| template.replace("{}", &number.to_string()))
            .collect();
        if !text.is_empty() {
            parts.push(text);
        }
        parts.join(" ")
    } else {
        text
    };
    if state.composer.canonical_text().trim().is_empty() {
        state.composer.replace(text);
    } else {
        // The restored message's images go back at the head of the list, so
        // the names in the draft written since move down to make room.
        state.composer.shift_image_token_numbers(attachments.len());
        let draft = state.composer.canonical_text();
        state.composer.replace(format!("{text}\n{draft}"));
    }
    state.pending_attachments.splice(0..0, attachments);
}

/// Complete a partial slash command to the highlighted match (Tab/Enter, §29).
pub(super) fn complete_slash(state: &mut AppState) {
    let matches = crate::screen::visible_slash_popup(state);
    if matches.is_empty() {
        return;
    }
    let idx = state.slash_selected.min(matches.len() - 1);
    let name = matches[idx].0.clone();
    state.composer.replace(format!("{name} "));
    touch_slash_filter(state);
}

pub(super) fn complete_file_mention(state: &mut AppState) {
    let matches = crate::screen::visible_file_popup(state);
    let Some(path) = matches
        .get(state.slash_selected.min(matches.len().saturating_sub(1)))
        .map(|path| (*path).to_string())
    else {
        return;
    };
    state
        .composer
        .replace_token_before_cursor(&format!("@{path} "));
    touch_slash_filter(state);
}

pub(super) fn request_file_candidates(state: &mut AppState) -> Vec<Effect> {
    if state.input_mode == crate::shell_mode::InputMode::Normal
        && crate::screen::file_mention_query(state).is_some()
        && !state.file_index_requested
        && let Some(repository) = state.repository.clone()
    {
        state.file_index_requested = true;
        vec![Effect::LoadFileCandidates { repository }]
    } else {
        Vec::new()
    }
}

/// Handle a `/command` typed in the composer.
pub(super) fn handle_slash(state: &mut AppState, command: &str) -> Vec<Effect> {
    let name = command.split_whitespace().next().unwrap_or("");
    // Busy gate from the registry (IdleOnly refuses while a turn is running).
    if state.is_busy()
        && let Some(def) = crate::screen::slash_def(name)
        && def.busy == BusyPolicy::IdleOnly
    {
        let primary = def.name.trim_start_matches('/');
        // The submit path already consumed the composer. A refusal that leaves
        // a busy turn running must give the typed command back, or the user
        // loses the focus text they cannot reconstruct.
        state.composer.replace(format!("/{command}"));
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state.t().idle_only_cmd.replacen("{}", primary, 1),
        });
        return Vec::new();
    }

    // Canonical primary without leading `/` (aliases collapse here).
    let primary = crate::screen::slash_primary(name)
        .map(|p| p.trim_start_matches('/'))
        .unwrap_or(name);

    match primary {
        "model" => model_slash(state, command),
        "permission" => permission_slash(state, command),
        "permission-contract" => permission_contract_slash(state, command),
        "thinking" => thinking_slash(state, command),
        "goal" => run_goal(state, command),
        "btw" => run_btw(state, command),
        "trace" => {
            let id = command.split_whitespace().nth(1).map(str::to_string);
            // A slash command is typed in the conversation, so that is where
            // the observatory's `←` goes back to.
            open_trace(state, id, crate::screen::Screen::Conversation)
        }
        "context" => open_stats(state, crate::screen::StatsSection::Context),
        // Same page, other section: one implementation, two entry points.
        "usage" => open_stats(state, crate::screen::StatsSection::Usage),
        "clean" => open_clean(state),
        "secret" => {
            let argument = command.strip_prefix("secret").unwrap_or("").trim();
            if let Some(reference) = argument.strip_prefix("revoke") {
                let reference = reference
                    .trim()
                    .trim_start_matches("[secret:")
                    .trim_end_matches(']');
                if reference.is_empty() {
                    state.notification = Some(Notification {
                        level: NotificationLevel::Warning,
                        message: state.t().secret.paste_secret_usage.to_string(),
                    });
                    return Vec::new();
                }
                return vec![Effect::Send(ClientCommand::RevokeSecret {
                    session_id: state.session_id.clone(),
                    secret_ref: reference.to_string(),
                })];
            }
            open_secure_paste(state, argument)
        }
        "trust" => crate::trust::open(state),
        "schedules" => crate::schedules::open(state),
        "memory" => crate::memory::open(state),
        "mindspace" => crate::mindspace::open(state),
        "remember" => remember_memory(state, command),
        "dream" => run_memory_dream(state, command),
        "flush" => run_memory_flush(state),
        "collab" => set_collab_cmd(state, command),
        "agents" => agents_slash(state, command),
        "skills" => skills_slash(state, command),
        "review" => review_slash(state, command),
        "copy" => copy_slash(state, command),
        "output" => output_slash(state, command),
        // Reading the session this client already holds. `/find` opens the
        // page (optionally with a query); `/jump` opens its Turns list or
        // validates one turn number. Neither sends anything to the runtime.
        "find" => {
            if state.surface == crate::btw::SurfaceFocus::Btw {
                super::leave_btw(state);
            }
            crate::find::open(state, find_argument(command), crate::find::FindTab::Search)
        }
        "jump" => {
            if state.surface == crate::btw::SurfaceFocus::Btw {
                super::leave_btw(state);
            }
            crate::find::jump_slash(state, command)
        }
        "diff" => open_diff_screen(state),
        "sessions" => open_sessions_screen(state),
        // Display title only. The session's original request and its current
        // goal objective are separate facts; the runtime write is a
        // snapshot-versioned metadata edit, like /model.
        "rename" => rename_slash(state, command),
        // Exact id imports straight away; an omitted id opens that source's
        // picker. Independent of native `/resume`: the import always creates a
        // NEW CodeLeveler session.
        "resume-claude" => crate::foreign_session::resume(
            state,
            command,
            leveler_client_protocol::UiForeignTool::ClaudeCode,
        ),
        "resume-codex" => crate::foreign_session::resume(
            state,
            command,
            leveler_client_protocol::UiForeignTool::Codex,
        ),
        "restore" => {
            open_checkpoint_picker(state);
            Vec::new()
        }
        // Review the crash window and explicitly acknowledge that the
        // interrupted calls' outcomes are unknown. It never replays them and
        // never claims they succeeded.
        //
        // The runtime is the authority for the gate. A client that holds no
        // evidence may simply be stale (the rejection snapshot was lost, or
        // this process never saw the typed stop), so `/recover` re-reads the
        // session before deciding there is nothing to acknowledge.
        "recover" => {
            if state.recovery_resync_pending {
                Vec::new()
            } else if state.interrupted_tool_calls.is_empty() {
                state.recovery_resync_pending = true;
                vec![Effect::Send(ClientCommand::OpenSession {
                    session_id: state.session_id.clone(),
                })]
            } else {
                open_recovery_confirm(state)
            }
        }
        // The runtime copies record + transcript into a fresh session and
        // leaves this one open, so there is nothing to confirm here.
        "fork" => vec![Effect::Send(ClientCommand::ForkSession {
            session_id: state.session_id.clone(),
        })],
        "compact" => vec![Effect::Send(ClientCommand::CompactContext {
            session_id: state.session_id.clone(),
        })],
        // Re-read the configured sources into the RUNNING runtime. Not a model
        // message: the answer is the runtime's ConfigReloaded event.
        "reload" => vec![Effect::Send(ClientCommand::ReloadConfig { query_id: None })],
        // Long-goal P3: the runtime cuts a durable goal checkpoint and
        // answers with GoalRecapCreated — the Recap is persisted truth, not
        // a client-side transcript summary.
        "recap" => vec![Effect::Send(ClientCommand::Recap {
            session_id: state.session_id.clone(),
        })],
        "export" => export_conversation(state, command),
        "theme" => {
            let arg = command.split_whitespace().nth(1).unwrap_or("").trim();
            if arg.is_empty() {
                open_theme_picker(state);
            } else {
                apply_theme_id(state, arg);
            }
            Vec::new()
        }
        "attach" => {
            let path = command.split_whitespace().nth(1).unwrap_or("").trim();
            if path.is_empty() {
                state.notification = Some(Notification {
                    level: NotificationLevel::Warning,
                    message: state.t().attach_usage.to_string(),
                });
                Vec::new()
            } else {
                vec![Effect::Send(ClientCommand::AddAttachment {
                    session_id: state.session_id.clone(),
                    path: path.to_string(),
                    name: None,
                })]
            }
        }
        "new" => new_conversation(state),
        "exit" => super::request_exit(state),
        "help" => help_slash(state, command),
        // The unified task workbench: a view over existing runtime facts.
        "tasks" => crate::tasks::open(state),
        // Structured diagnostics: local facts immediately, the shared check
        // core from the runtime asynchronously.
        "doctor" => crate::doctor::open(state),
        // The runtime's one MCP authority, projected for viewing and
        // management. It never connects anything on open.
        "mcp" => crate::mcp::open(state),
        // One projection of the effective settings; edits reuse the existing
        // typed commands and pickers.
        "settings" => crate::settings::open(state),
        "update" => start_update(state),
        other => {
            state.notification = Some(Notification {
                level: NotificationLevel::Warning,
                message: state.t().unknown_command.replace("{name}", other),
            });
            Vec::new()
        }
    }
}

/// `/help` with no argument toggles the browser; `/help <command>` opens that
/// command's detail page. A name that resolves through an alias opens the
/// canonical command. An unknown name is not silently ignored: the page opens
/// filtered by it and the notice says why.
fn help_slash(state: &mut AppState, command: &str) -> Vec<Effect> {
    let arg = command
        .split_once(char::is_whitespace)
        .map(|(_, rest)| rest.trim())
        .unwrap_or("");
    if arg.is_empty() {
        // Reopening starts at the full registry: a previous visit's filter is
        // not a fact about what the reader wants now.
        if state.active_screen != Screen::Help {
            state.help.query.clear();
            state.help.category = None;
            state.help.selected = 0;
            state.help.detail = None;
            state.help.detail_scroll = 0;
        }
        return toggle_screen(state, Screen::Help);
    }
    let token = arg
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_start_matches('/');
    if let Some(canonical) = crate::screen::slash_primary(token) {
        crate::help::open_detail_for(state, canonical);
        return Vec::new();
    }
    crate::help::open_filtered(state, arg);
    state.notification = Some(Notification {
        level: NotificationLevel::Warning,
        message: state.t().unknown_command.replace("{name}", arg),
    });
    Vec::new()
}

/// Everything after the command name, for `/find <query>`.
fn find_argument(command: &str) -> &str {
    command
        .split_once(char::is_whitespace)
        .map(|(_, rest)| rest.trim())
        .unwrap_or("")
}

/// The applied patch of the most recent edit node, verbatim, for `/copy diff`.
///
/// The node is the unit the conversation paints as one edit, so the answer is
/// the patch set of that node and nothing else: every member shares the tool,
/// the touched files and the status (`tool_cell::patch_files_key` + name), so
/// concatenating their own patches cannot claim a continuity the runtime never
/// reported. A call with no applied diff contributes nothing, and when no call
/// has one there is no patch to copy.
fn latest_applied_patch(state: &AppState) -> Option<String> {
    use crate::transcript::TranscriptItem;
    let calls = state
        .transcript
        .items()
        .iter()
        .rev()
        .find_map(|item| match item {
            TranscriptItem::ToolGroup(group)
                if group.calls.iter().any(|c| {
                    crate::activity_stream::is_edit_call(c) && applied_diff(c).is_some()
                }) =>
            {
                Some(group.calls.as_slice())
            }
            _ => None,
        })?;
    let anchor = calls
        .iter()
        .rev()
        .find(|c| crate::activity_stream::is_edit_call(c) && applied_diff(c).is_some())?;
    let key = (
        anchor.name.clone(),
        crate::tool_cell::patch_files_key(&anchor.arguments),
        anchor.status,
    );
    let patches: Vec<&str> = calls
        .iter()
        .filter(|c| {
            (
                c.name.clone(),
                crate::tool_cell::patch_files_key(&c.arguments),
                c.status,
            ) == key
        })
        .filter_map(applied_diff)
        .collect();
    (!patches.is_empty()).then(|| patches.join("\n"))
}

/// The patch the runtime reported as APPLIED for one call. Never the request.
fn applied_diff(call: &crate::transcript::ToolCallBlock) -> Option<&str> {
    call.applied_diff
        .as_deref()
        .map(str::trim_end)
        .filter(|d| !d.trim().is_empty())
}

/// `/copy diff|output|command|selection`.
///
/// Both output paths copy the authored content, never painted rows: the
/// command is the exact string the user ran, and the output comes from the
/// raw capture (or the complete retained text when it was never capped). A
/// truncated tail is refused rather than silently passed off as the whole
/// result.
///
/// `/copy diff` copies the runtime's own applied patch, verbatim. It is a
/// different thing from dragging over the diff body: a selection yields the
/// source lines (no gutter, no `+`/`-` marker), while this entry yields a
/// unified diff a reader can apply. A request the runtime never reported as
/// applied is not a candidate — the model's intent is not a change.
fn copy_slash(state: &mut AppState, command: &str) -> Vec<Effect> {
    use crate::transcript::{TranscriptItem, UserShellStatus};
    let arg = command.split_whitespace().nth(1).unwrap_or("");
    // Complete assistant answers only: a streaming message is not what the
    // user asked to copy, and the painted terminal text is not Markdown.
    let copy_answer = |state: &mut AppState, index: usize| -> Vec<Effect> {
        let Some(text) = nth_complete_answer(state.transcript.items(), index) else {
            state.notification = Some(Notification {
                level: NotificationLevel::Warning,
                message: state.t().copy_no_answer.to_string(),
            });
            return Vec::new();
        };
        let text = text.to_string();
        copy_now(state, &text)
    };
    let latest = state
        .transcript
        .items()
        .iter()
        .rev()
        .find_map(|item| match item {
            TranscriptItem::UserShell(shell) => Some((
                shell.status,
                shell.command.clone(),
                shell.output.clone(),
                shell.output_truncated,
                shell.full_output.clone(),
            )),
            _ => None,
        });
    match arg {
        "diff" => {
            let Some(patch) = latest_applied_patch(state) else {
                state.notification = Some(Notification {
                    level: NotificationLevel::Warning,
                    message: state.t().copy_no_diff.to_string(),
                });
                return Vec::new();
            };
            copy_now(state, &patch)
        }
        "command" => {
            let Some((_, command, _, _, _)) = latest else {
                state.notification = Some(Notification {
                    level: NotificationLevel::Warning,
                    message: state.t().copy_no_shell.to_string(),
                });
                return Vec::new();
            };
            copy_now(state, &command)
        }
        "output" => {
            let Some((status, _, retained, truncated, full_output)) = latest else {
                state.notification = Some(Notification {
                    level: NotificationLevel::Warning,
                    message: state.t().copy_no_shell.to_string(),
                });
                return Vec::new();
            };
            if matches!(
                status,
                UserShellStatus::Running | UserShellStatus::Background
            ) {
                state.notification = Some(Notification {
                    level: NotificationLevel::Warning,
                    message: state.t().copy_still_running.to_string(),
                });
                return Vec::new();
            }
            if let Some(directory) = full_output {
                match crate::artifact_ref::validated_shell_capture(state, &directory) {
                    Ok(capture) => {
                        return vec![Effect::CopyUserShellOutput {
                            directory: Some(capture.directory),
                            retained,
                        }];
                    }
                    Err(error) if truncated => {
                        state.notification = Some(Notification {
                            level: NotificationLevel::Warning,
                            message: error,
                        });
                        return Vec::new();
                    }
                    // The capture is gone but the retained text is complete;
                    // copy what is actually known rather than refusing.
                    Err(_) => {}
                }
            }
            if truncated {
                state.notification = Some(Notification {
                    level: NotificationLevel::Warning,
                    message: state.t().copy_output_unavailable.to_string(),
                });
                return Vec::new();
            }
            vec![Effect::CopyUserShellOutput {
                directory: None,
                retained,
            }]
        }
        "selection" => {
            crate::conversation::interaction::ensure_plain(state);
            let text = crate::selection::extract_selected_text_with_layout(
                &state.conv.plain,
                &state.conv.plain_layout,
                &state.conv.selection,
            );
            if text.is_empty() {
                state.notification = Some(Notification {
                    level: NotificationLevel::Warning,
                    message: state.t().copy_selection_empty.to_string(),
                });
                return Vec::new();
            }
            copy_now(state, &text)
        }
        "answer" => {
            let index = command
                .split_whitespace()
                .nth(2)
                .and_then(|index| index.parse::<usize>().ok())
                .filter(|index| *index > 0)
                .unwrap_or(1);
            copy_answer(state, index)
        }
        "" => copy_answer(state, 1),
        other => match other.parse::<usize>() {
            Ok(index) if index > 0 => copy_answer(state, index),
            _ => {
                state.notification = Some(Notification {
                    level: NotificationLevel::Warning,
                    message: state.t().copy_usage.to_string(),
                });
                Vec::new()
            }
        },
    }
}

/// `/output`: page the latest command's complete output.
///
/// The `index`-th newest COMPLETE assistant answer (1 = newest).
///
/// Only a finished message is an answer; a streaming one is still changing,
/// and copied terminal rows are not the authored Markdown.
fn nth_complete_answer(items: &[crate::transcript::TranscriptItem], index: usize) -> Option<&str> {
    if index == 0 {
        return None;
    }
    items
        .iter()
        .rev()
        .filter_map(|item| match item {
            crate::transcript::TranscriptItem::Assistant(block)
                if block.done && !block.text.trim().is_empty() =>
            {
                Some(block.text.as_str())
            }
            _ => None,
        })
        .nth(index - 1)
}

/// A capture is handed to the pager as a file path, so even a 10 MiB result is
/// read on demand. Only a complete result that never had a capture is written
/// to a temporary file. A truncated tail with no capture is refused.
fn output_slash(state: &mut AppState, command: &str) -> Vec<Effect> {
    use crate::action::PagerSource;
    use crate::transcript::TranscriptItem;
    // `/output tool [id]`: the full artifact the runtime saved for a model
    // tool result. The conversation keeps a bounded preview; the artifact is
    // the same complete bytes the model can page from.
    let mut args = command.split_whitespace();
    let _ = args.next(); // "output"
    if args.next() == Some("tool") {
        let wanted = args.next();
        let artifact = state
            .transcript
            .items()
            .iter()
            .rev()
            .filter_map(|item| match item {
                TranscriptItem::ToolGroup(group) => Some(&group.calls),
                _ => None,
            })
            .flat_map(|calls| calls.iter().rev())
            .find_map(|call| {
                if wanted.is_some_and(|id| call.id.as_str() != id) {
                    return None;
                }
                call.preview
                    .as_deref()
                    .and_then(|preview| preview.lines().next())
                    .and_then(crate::artifact_ref::saved_tool_output_path)
            });
        let Some(path) = artifact else {
            state.notification = Some(Notification {
                level: NotificationLevel::Warning,
                message: state.t().output_no_tool.to_string(),
            });
            return Vec::new();
        };
        if let Some(path) = crate::artifact_ref::validated_tool_output(state, &path) {
            return vec![Effect::OpenOutputPager {
                source: PagerSource::File(path),
            }];
        }
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state.t().output_tool_unavailable.to_string(),
        });
        return Vec::new();
    }
    let latest = state
        .transcript
        .items()
        .iter()
        .rev()
        .find_map(|item| match item {
            TranscriptItem::UserShell(shell) => Some((
                shell.output.clone(),
                shell.output_truncated,
                shell.full_output.clone(),
                shell.status,
            )),
            _ => None,
        });
    let Some((retained, truncated, full_output, status)) = latest else {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state.t().copy_no_shell.to_string(),
        });
        return Vec::new();
    };
    // A shell that has not finished has no complete result, even if it
    // retained a tail: say so instead of presenting the tail as the whole
    // output.
    if !status.is_terminal() {
        let running = match status {
            crate::transcript::UserShellStatus::Running => Some(state.t().output_partial_running),
            crate::transcript::UserShellStatus::Background => {
                Some(state.t().output_partial_background)
            }
            _ => None,
        };
        let marker = running
            .map(|label| state.t().output_partial_marker.replacen("{}", label, 1))
            .unwrap_or_default();
        let body = crate::shell_render::copy_text(&retained);
        return vec![Effect::OpenOutputPager {
            source: PagerSource::Text(format!("{marker}\n\n{body}")),
        }];
    }
    if let Some(directory) = full_output
        && let Ok(capture) = crate::artifact_ref::validated_shell_capture(state, &directory)
    {
        return vec![Effect::OpenOutputPager {
            source: PagerSource::File(capture.combined),
        }];
    }
    // The capture was pruned, removed or outside the local state root. Fall
    // through only when the retained text still holds the whole result.
    if truncated {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state.t().output_capture_unavailable.to_string(),
        });
        return Vec::new();
    }
    vec![Effect::OpenOutputPager {
        source: PagerSource::Text(crate::shell_render::copy_text(&retained)),
    }]
}

/// Copy a small, already-clean string (a command, or a selection). Output
/// captures go through [`Effect::CopyUserShellOutput`] so a large file never
/// blocks this loop.
fn copy_now(state: &mut AppState, text: &str) -> Vec<Effect> {
    match crate::selection::copy_to_clipboard(text) {
        Ok(receipt) if !text.is_empty() => {
            let count = text.chars().count();
            state.notification = Some(Notification {
                level: NotificationLevel::Info,
                message: super::clipboard_notice(&receipt, count, state.locale),
            });
        }
        Ok(_) => {}
        Err(message) => {
            state.notification = Some(Notification {
                level: NotificationLevel::Warning,
                message,
            });
        }
    }
    Vec::new()
}

/// `/new`: start a fresh conversation.
///
/// This starts a NEW session and switches to it; the current one keeps its
/// transcript and checkpoints and stays in `/sessions`. Starting fresh loses
/// nothing, so there is nothing to confirm.
fn new_conversation(state: &mut AppState) -> Vec<Effect> {
    // Ask, do not act. Clearing the view here would show success before the
    // host has created anything — and if creation or config persistence
    // fails, the user is left staring at an empty screen with their old
    // conversation apparently gone. The switch happens when `SessionOpened`
    // arrives (see `runtime_apply`), which is the host confirming it.
    vec![Effect::Send(ClientCommand::NewSessionFor {
        requester_session_id: state.session_id.clone(),
    })]
}

/// `/export [path]`: write the visible conversation to a markdown file. Default
/// path is `<cwd>/leveler-chat-<timestamp>.md`; an argument overrides it. The
/// dialogue (user + assistant prose) is written first, followed by a `## Tools`
/// evidence section (call identity, status, exit code, duration and the
/// complete-output artifact reference). Raw stdout is never inlined.
/// Expand a leading `~` / `~/` to the user's home. `~user` is not supported
/// (rare, and needs passwd lookup); anything else is returned verbatim.
fn expand_tilde(arg: &str) -> std::path::PathBuf {
    let home = || {
        leveler_core::environment()
            .var_os("HOME")
            .or_else(|| leveler_core::environment().var_os("USERPROFILE"))
    };
    if arg == "~"
        && let Some(h) = home()
    {
        return std::path::PathBuf::from(h);
    }
    if let Some(rest) = arg.strip_prefix("~/")
        && let Some(h) = home()
    {
        return std::path::PathBuf::from(h).join(rest);
    }
    std::path::PathBuf::from(arg)
}

fn export_conversation(state: &mut AppState, command: &str) -> Vec<Effect> {
    use crate::transcript::TranscriptItem;
    // Nothing to write if there is no actual dialogue yet — say so instead of
    // dropping an empty file.
    let has_dialogue = state.transcript.items().iter().any(|i| {
        matches!(
            i,
            TranscriptItem::User(_) | TranscriptItem::UserInput(_) | TranscriptItem::Assistant(_)
        )
    });
    if !has_dialogue {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state.t().export_empty.to_string(),
        });
        return Vec::new();
    }
    // Everything after the command word is the path, so paths with spaces
    // survive and the `/export` / `/save` aliases are both handled.
    let arg = command
        .split_once(char::is_whitespace)
        .map(|(_, rest)| rest)
        .unwrap_or("")
        .trim();
    let path: std::path::PathBuf = if arg.is_empty() {
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
        leveler_core::environment()
            .current_dir()
            .join(format!("leveler-chat-{stamp}.md"))
    } else {
        // `~` is a literal char here (no shell), so expand it ourselves.
        expand_tilde(arg)
    };
    // Create missing parent dirs so `~/Desktop/notes/x.md` does not just fail.
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let _ = std::fs::create_dir_all(parent);
    }
    let md = build_export_markdown(state);
    // `create_new` is the whole safeguard: an existing file is never
    // truncated, whether the user named it or the timestamped default happens
    // to collide. A failed export must not destroy a previous one.
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .and_then(|mut file| std::io::Write::write_all(&mut file, md.as_bytes()));
    match written {
        Ok(()) => {
            // A persistent transcript note keeps the path on screen (and
            // selectable) rather than a toast that vanishes in a few seconds.
            let msg = state
                .t()
                .export_done
                .replace("{path}", &leveler_core::path::display_path(&path));
            state.transcript.push_note(msg.clone());
            state.notification = Some(Notification {
                level: NotificationLevel::Info,
                message: msg,
            });
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            state.notification = Some(Notification {
                level: NotificationLevel::Warning,
                message: state
                    .t()
                    .export_exists
                    .replace("{path}", &leveler_core::path::display_path(&path)),
            });
        }
        Err(error) => {
            state.notification = Some(Notification {
                level: NotificationLevel::Warning,
                message: state
                    .t()
                    .export_failed
                    .replace("{error}", &error.to_string()),
            });
        }
    }
    Vec::new()
}

/// Render the visible transcript to markdown: user turns and assistant answers
/// only, with `---` between turns. Tool activity, side questions (`/btw`), and
/// transient chrome are intentionally excluded.
fn build_export_markdown(state: &AppState) -> String {
    use crate::transcript::TranscriptItem;
    let mut out = format!("{}\n\n", state.t().export_title);
    out.push_str(&format!(
        "{}\n",
        state
            .t()
            .export_session
            .replace("{id}", state.session_id.as_str())
    ));
    if let Some(repository) = state.repository.as_deref() {
        out.push_str(&format!(
            "{}\n",
            state.t().export_project.replace("{repository}", repository)
        ));
    }
    out.push('\n');
    for item in state.transcript.items() {
        match item {
            TranscriptItem::User(text) => {
                out.push_str(&format!("{}\n\n", state.t().export_you));
                out.push_str(text.trim());
                out.push_str("\n\n");
            }
            TranscriptItem::UserInput(block) => {
                out.push_str(state.t().export_you);
                out.push_str("\n\n");
                out.push_str(block.text.trim());
                out.push_str("\n\n");
            }
            TranscriptItem::Assistant(block) => {
                out.push_str(&format!("{}\n\n", state.t().export_assistant));
                out.push_str(block.text.trim());
                out.push_str("\n\n");
            }
            // A delivered review report is part of the conversation, so an
            // export keeps its body where the answer would be. The durable
            // review row remains the authority, not this copy.
            TranscriptItem::ReviewResult(block) => {
                out.push_str(&format!("{}\n\n", state.t().export_assistant));
                out.push_str(block.body.text.trim());
                out.push_str("\n\n");
            }
            TranscriptItem::TurnEnd(_) => out.push_str("---\n\n"),
            _ => {}
        }
    }
    out.push_str(&exported_tool_evidence(state));
    out
}

/// Tool evidence for the export: identities and result facts, never the raw
/// stdout. A large result is named by its artifact path (the same complete
/// copy `/output tool` opens); its bytes stay out of the Markdown.
fn exported_tool_evidence(state: &AppState) -> String {
    use crate::transcript::TranscriptItem;
    let mut rows = String::new();
    for item in state.transcript.items() {
        let TranscriptItem::ToolGroup(group) = item else {
            continue;
        };
        for call in &group.calls {
            let mut line = state
                .t()
                .export_tool_row
                .replace("{name}", &call.name)
                .replace("{call}", &call.id.to_string())
                .replace("{status}", &format!("{:?}", call.status));
            if let Some(code) = call.exit_code {
                line.push_str(
                    &state
                        .t()
                        .export_tool_exit
                        .replace("{code}", &code.to_string()),
                );
            }
            if let Some(duration) = call.duration_ms {
                line.push_str(&format!(" · {duration} ms"));
            }
            rows.push_str(&line);
            rows.push('\n');
            let arguments = call.arguments.lines().next().unwrap_or("");
            if !arguments.trim().is_empty() {
                // Arguments can carry a credential VALUE. The export is a
                // delivery artifact, not a secret copy.
                let (safe, _) = leveler_core::sanitize_model_visible(arguments);
                let summary: String = safe.chars().take(200).collect();
                rows.push_str(&state.t().export_tool_args.replace("{args}", &summary));
                if safe.chars().count() > 200 {
                    rows.push('…');
                }
                rows.push('\n');
            }
            let artifact = call
                .preview
                .as_deref()
                .and_then(|preview| preview.lines().next())
                .and_then(crate::artifact_ref::saved_tool_output_path);
            match artifact {
                Some(path) if std::path::Path::new(&path).is_file() => rows.push_str(&format!(
                    "{}\n",
                    state.t().export_tool_artifact.replace("{path}", &path)
                )),
                Some(_) => rows.push_str(&format!("{}\n", state.t().export_tool_artifact_missing)),
                None if call.output_truncated => {
                    rows.push_str(&format!("{}\n", state.t().export_tool_artifact_partial))
                }
                None => {}
            }
        }
    }
    if rows.is_empty() {
        String::new()
    } else {
        format!("{}\n\n{rows}\n", state.t().export_tools)
    }
}

/// Start `/update`: open the panel and hand the work to the event loop, which
/// spawns the shared update service. The busy gate in `handle_slash` is what
/// keeps this from running under an active task.
fn start_update(state: &mut AppState) -> Vec<Effect> {
    state.update = Some(crate::update::UpdateView::new());
    vec![Effect::StartUpdate]
}

fn run_btw(state: &mut AppState, command: &str) -> Vec<Effect> {
    let question = command
        .strip_prefix("btw")
        .unwrap_or(command)
        .trim()
        .to_string();
    // `/btw` always lands on the side thread. With a question it starts one;
    // without, it re-opens the existing thread (never a second one) so a
    // follow-up does not require retyping the command or re-entering context.
    super::enter_btw(state);
    if question.is_empty() {
        return Vec::new();
    }
    if state.btw.generating {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state.t().btw_busy.to_string(),
        });
        return Vec::new();
    }
    // No main user transcript and no main turn — a side question only.
    state.btw.scroll = 0;
    vec![Effect::Send(ClientCommand::Btw {
        session_id: state.session_id.clone(),
        question,
    })]
}

/// `/remember <text>`: a typed write to global memory. No model turn, no
/// prompt; the runtime stores the note and answers with the settled outcome.
fn remember_memory(state: &mut AppState, command: &str) -> Vec<Effect> {
    let content = command
        .strip_prefix("remember")
        .unwrap_or(command)
        .trim()
        .to_owned();
    if content.is_empty() {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state.t().memory.remember_usage.to_string(),
        });
        return Vec::new();
    }
    let query_id = CommandId::generate();
    state.memory.action_query = Some(query_id.clone());
    vec![Effect::Send(ClientCommand::RememberMemory {
        session_id: state.session_id.clone(),
        query_id: Some(query_id),
        content,
    })]
}

/// `/dream [batch]`: consolidate pending observations now. The runtime decides
/// eligibility and owns the lease; the client only names the mode.
fn run_memory_dream(state: &mut AppState, command: &str) -> Vec<Effect> {
    let argument = command
        .strip_prefix("dream")
        .unwrap_or(command)
        .trim()
        .to_owned();
    let batch = if argument.is_empty() {
        false
    } else if argument.eq_ignore_ascii_case("batch") {
        true
    } else {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state.t().memory.dream_usage.to_string(),
        });
        return Vec::new();
    };
    if state.memory.action_query.is_some() {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state.t().memory.action_busy.to_string(),
        });
        return Vec::new();
    }
    let query_id = CommandId::generate();
    state.memory.action_query = Some(query_id.clone());
    state.notification = Some(Notification {
        level: NotificationLevel::Info,
        message: state.t().memory.action_pending.to_string(),
    });
    vec![Effect::Send(ClientCommand::RunMemoryDream {
        session_id: state.session_id.clone(),
        query_id: Some(query_id),
        batch,
    })]
}

/// `/flush`: run the pending capture and promote what it produced into the
/// visible index. The runtime's worker owns the model call.
fn run_memory_flush(state: &mut AppState) -> Vec<Effect> {
    if state.memory.action_query.is_some() {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state.t().memory.action_busy.to_string(),
        });
        return Vec::new();
    }
    let query_id = CommandId::generate();
    state.memory.action_query = Some(query_id.clone());
    state.notification = Some(Notification {
        level: NotificationLevel::Info,
        message: state.t().memory.action_pending.to_string(),
    });
    vec![Effect::Send(ClientCommand::FlushMemory {
        session_id: state.session_id.clone(),
        query_id: Some(query_id),
    })]
}

fn set_collab_cmd(state: &mut AppState, command: &str) -> Vec<Effect> {
    let arg = command
        .split_whitespace()
        .nth(1)
        .unwrap_or("")
        .to_ascii_lowercase();
    if arg.is_empty() {
        open_collab_picker(state);
        return Vec::new();
    }
    apply_collab(state, &arg)
}

/// `/review` — explicit structured review intent.
///
/// The client parses only the COMMAND it was given (`/review @commit <rev>`);
/// the remaining words are the user's review focus and go to the reviewer
/// model verbatim. The runtime never classifies an ordinary message.
///
/// A directive-free `/review` always opens the native scope picker before
/// anything runs. The runtime's real Git state supplies the recommendation,
/// so a clean branch with commits over its upstream is preselected there —
/// never assumed, never fetched, and never started without confirmation.
fn review_slash(state: &mut AppState, command: &str) -> Vec<Effect> {
    let rest = command
        .strip_prefix("review")
        .unwrap_or(command)
        .trim_start()
        .to_string();
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    let mut scope = UiReviewScope::Auto;
    let mut explicit = false;
    // Keyboard entry to a durable report. The mouse path (clicking the review
    // card) is unchanged; this names the same report by id, or the newest
    // settled review when no id is given.
    if tokens.first() == Some(&"report") {
        let review_id = tokens.get(1).map(|id| (*id).to_string()).or_else(|| {
            state
                .transcript
                .items()
                .iter()
                .rev()
                .find_map(|item| match item {
                    crate::transcript::TranscriptItem::Review(block)
                        if block.summary.status.settled() =>
                    {
                        Some(block.summary.id.clone())
                    }
                    _ => None,
                })
        });
        return match review_id {
            Some(id) => open_review_report(state, &id),
            None => {
                state.notification = Some(Notification {
                    level: NotificationLevel::Info,
                    message: state.t().review_no_report.to_string(),
                });
                Vec::new()
            }
        };
    }
    if tokens.first() == Some(&"cancel") {
        let running = state
            .transcript
            .items()
            .iter()
            .rev()
            .find_map(|item| match item {
                crate::transcript::TranscriptItem::Review(block)
                    if matches!(
                        block.summary.status,
                        leveler_client_protocol::UiReviewStatus::Queued
                            | leveler_client_protocol::UiReviewStatus::Running
                    ) =>
                {
                    Some(block.summary.id.clone())
                }
                _ => None,
            });
        let review_id = tokens.get(1).map(|id| (*id).to_string()).or(running);
        let Some(review_id) = review_id else {
            state.notification = Some(Notification {
                level: NotificationLevel::Info,
                message: state.t().review_no_running.to_string(),
            });
            return Vec::new();
        };
        return vec![Effect::Send(ClientCommand::CancelReview {
            session_id: state.session_id.clone(),
            review_id,
        })];
    }
    let mut index = 0;
    let mut model: Option<ModelRef> = None;
    while index < tokens.len() {
        let token = tokens[index];
        if !token.starts_with('@') {
            break;
        }
        match token {
            "@model" => {
                let Some(raw) = tokens.get(index + 1) else {
                    return review_usage(state);
                };
                match ModelRef::parse(raw) {
                    Some(parsed) => model = Some(parsed),
                    None => {
                        state.notification = Some(Notification {
                            level: NotificationLevel::Warning,
                            message: state.t().model_invalid.replace("{model}", raw),
                        });
                        return Vec::new();
                    }
                }
                index += 2;
            }
            "@commit" => {
                let Some(rev) = tokens.get(index + 1) else {
                    return review_usage(state);
                };
                scope = UiReviewScope::Commit {
                    rev: (*rev).to_string(),
                };
                explicit = true;
                index += 2;
                break;
            }
            "@branch" => {
                let Some(base) = tokens.get(index + 1) else {
                    return review_usage(state);
                };
                scope = UiReviewScope::Branch {
                    base: (*base).to_string(),
                };
                explicit = true;
                index += 2;
                break;
            }
            "@path" => {
                let Some(raw) = tokens.get(index + 1) else {
                    return review_usage(state);
                };
                let paths: Vec<String> = raw
                    .split(',')
                    .map(str::trim)
                    .filter(|path| !path.is_empty())
                    .map(str::to_string)
                    .collect();
                if paths.is_empty() {
                    return review_usage(state);
                }
                scope = UiReviewScope::Paths { paths };
                explicit = true;
                index += 2;
                break;
            }
            "@session" => {
                // An id is consumed only when it has the product's session-id
                // shape (UUID/hex). Otherwise the next words are the review
                // focus: `/review @session 分析为什么提前停止` must not treat
                // "分析为什么提前停止" as an id.
                let target = tokens
                    .get(index + 1)
                    .filter(|next| looks_like_session_id(next));
                scope = UiReviewScope::Session {
                    session_id: target.map(|id| leveler_core::SessionId::new(*id)),
                };
                explicit = true;
                index += if target.is_some() { 2 } else { 1 };
                break;
            }
            "@project" => {
                scope = UiReviewScope::Project;
                explicit = true;
                index += 1;
                break;
            }
            "@workspace" => {
                scope = UiReviewScope::Workspace;
                explicit = true;
                index += 1;
                break;
            }
            _ => {
                state.notification = Some(Notification {
                    level: NotificationLevel::Warning,
                    message: state.t().review_unknown_scope.replace("{token}", token),
                });
                return Vec::new();
            }
        }
    }
    let mut focus = tokens[index..].join(" ");
    // A focus typed before a scope picker opened survives the round trip: the
    // person chose an OBJECT, not a different request.
    if focus.trim().is_empty()
        && let Some(pending) = state.review_scope_focus.take()
    {
        focus = pending;
    }
    if !explicit {
        // The object is not named, so this command only asks which object.
        // Nothing is started and no reviewer is spent until the person
        // confirms a row; the runtime answers with the real Git state the
        // picker recommends from.
        state.review_scope_focus = (!focus.trim().is_empty()).then_some(focus);
        state.review_scope_model = model;
        let query_id = CommandId::generate();
        state.review_scope_query = Some(query_id.clone());
        super::overlay_keys::open_review_scope_picker(state);
        return vec![Effect::Send(ClientCommand::QueryReviewScopes {
            session_id: state.session_id.clone(),
            query_id: Some(query_id),
        })];
    }
    // A `@model` chosen before the picker belongs to the same request. When
    // the picker confirmed a row that needs a target, the pre-filled command
    // carries no model text, so the stored override is the one to use.
    let stored_model = state.review_scope_model.take();
    let model = model.or(stored_model);
    vec![Effect::Send(ClientCommand::RunReview {
        session_id: state.session_id.clone(),
        focus,
        scope,
        model,
    })]
}

/// The product generates UUID session ids; a 32/36-character hex string is
/// the only token the `@session` directive consumes as an id.
fn looks_like_session_id(token: &str) -> bool {
    matches!(token.len(), 32 | 36) && token.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

fn review_usage(state: &mut AppState) -> Vec<Effect> {
    state.notification = Some(Notification {
        level: NotificationLevel::Warning,
        message: state.t().review_usage_text.to_string(),
    });
    Vec::new()
}

pub(super) fn apply_collab(state: &mut AppState, collab: &str) -> Vec<Effect> {
    if !matches!(collab, "chat" | "plan" | "goal") {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state.t().collab_usage.to_string(),
        });
        return Vec::new();
    }
    vec![Effect::Send(change_collaboration(state, collab))]
}

pub(super) fn change_collaboration(state: &mut AppState, collab: &str) -> ClientCommand {
    state.collaboration = collab.to_string();
    // `plan` is a runtime-derived read-only TOOL overlay: `collaboration=plan`
    // makes the runtime compute `read_only`. It does NOT change the permission
    // profile, and the TUI must not fabricate one it never sent.
    let message = if collab == "plan" {
        state.t().collab_plan_hint.to_string()
    } else {
        state.t().collab_switched.replace("{collab}", collab)
    };
    state.notification = Some(Notification {
        level: NotificationLevel::Info,
        message,
    });
    ClientCommand::SetProductAxes {
        session_id: state.session_id.clone(),
        work_profile: "single".into(), // Legacy wire field; no product axis.
        collaboration: state.collaboration.clone(),
    }
}

/// Refresh slash skills when the composer starts a command in a new root.
pub(super) fn refresh_skill_catalog(state: &mut AppState) {
    let Some(root) = crate::skills::repository_root(state) else {
        state.skill_commands.clear();
        state.skill_catalog_root = None;
        return;
    };
    let key = root.display().to_string();
    if state.skill_catalog_root.as_deref() == Some(key.as_str()) {
        return;
    }
    let Some(registry) = crate::skills::registry_for(state) else {
        state.skill_commands.clear();
        state.skill_catalog_root = None;
        return;
    };
    state.skill_commands = registry
        .command_catalog(leveler_skills::RESERVED_SLASH_NAMES)
        .commands;
    state.skill_catalog_root = Some(key);
}

/// `/skills` opens the Skills management page; `/skills <query>` opens it with
/// the search applied. The page reads the same registry slash commands and
/// `load_skill` use, so the listing cannot drift from what loads.
fn skills_slash(state: &mut AppState, command: &str) -> Vec<Effect> {
    let name = command.strip_prefix("skills").unwrap_or(command).trim();
    crate::skills::open(state, name)
}

/// `/agents` opens the extensions workspace on Agents; `/agents <name>` opens
/// that definition. Read-only: the TUI does not write agent files.
fn agents_slash(state: &mut AppState, command: &str) -> Vec<Effect> {
    let name = command.strip_prefix("agents").unwrap_or(command).trim();
    if name.is_empty() || name == "list" {
        return crate::agents_view::open_list(state);
    }
    crate::agents_view::open_named(state, name)
}

/// `/goal <task>` starts a goal turn; `/goal status` and `/goal clear` manage it.
/// `/model [ref]`: switch this session's model. `default <ref>` is the
/// separate, explicit way to change the global default.
fn model_slash(state: &mut AppState, command: &str) -> Vec<Effect> {
    let rest = command
        .split_once(char::is_whitespace)
        .map(|(_, rest)| rest.trim())
        .unwrap_or("")
        .to_string();
    if rest.is_empty() {
        open_model_picker(state);
        return Vec::new();
    }
    // Require the separator: a model ref that happens to start with
    // "default" is not the default-model form.
    let (set_default, raw) = match rest.split_once(char::is_whitespace) {
        Some(("default", tail)) => (true, tail.trim()),
        _ => (false, rest.as_str()),
    };
    if raw.is_empty() {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state.t().model_usage.to_string(),
        });
        return Vec::new();
    }
    let Some(model) = ModelRef::parse(raw) else {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state.t().model_usage.to_string(),
        });
        return Vec::new();
    };
    // Reuse the same catalog the picker shows. A model this runtime cannot
    // resolve would fail at the next request instead of here.
    if !state.available_models.is_empty() && !state.available_models.contains(&model) {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state
                .t()
                .model_unavailable
                .replace("{model}", &model.to_string()),
        });
        return Vec::new();
    }
    // The switch is not real until the runtime's row says so: keep the
    // committed label and mark the choice pending until `SessionUpdated`
    // settles it (or THIS command's rejection rolls it back). The envelope
    // id is minted here so another command's failure cannot settle it.
    let command_id = leveler_client_protocol::CommandId::generate();
    state.pending_model = Some(crate::state::PendingModelSwitch {
        session_id: state.session_id.clone(),
        command_id: command_id.clone(),
        model: model.clone(),
        observed_version: state.snapshot_version,
    });
    state.notification = Some(Notification {
        level: NotificationLevel::Info,
        message: state
            .t()
            .model_switching
            .replace("{model}", &model.to_string()),
    });
    let command = if set_default {
        ClientCommand::SetDefaultModel {
            session_id: state.session_id.clone(),
            model,
        }
    } else {
        ClientCommand::SelectModel {
            session_id: state.session_id.clone(),
            model,
        }
    };
    vec![Effect::SendTracked {
        command,
        command_id,
    }]
}

/// `/permission [ask|auto|full]`: the same runtime setting the picker sends.
fn permission_slash(state: &mut AppState, command: &str) -> Vec<Effect> {
    let rest = command
        .split_once(char::is_whitespace)
        .map(|(_, rest)| rest.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if rest.is_empty() {
        open_mode_picker(state);
        return Vec::new();
    }
    let mode = match rest.as_str() {
        "ask" | "request_approval" => leveler_client_protocol::PermissionProfile::RequestApproval,
        "auto" | "assisted" => leveler_client_protocol::PermissionProfile::Assisted,
        "full" | "full_access" => leveler_client_protocol::PermissionProfile::FullAccess,
        _ => {
            state.notification = Some(Notification {
                level: NotificationLevel::Warning,
                message: state.t().permission_usage.to_string(),
            });
            return Vec::new();
        }
    };
    state.pending_permission = Some(mode);
    vec![Effect::Send(ClientCommand::SetPermissionProfile {
        session_id: state.session_id.clone(),
        mode,
        contract: None,
    })]
}

/// `/permission-contract v2`: explicit V2 adoption.
///
/// The tier is unchanged; only the contract moves. Re-selecting the same tier
/// through `/permission` does NOT adopt V2 — this command is the one explicit
/// action, so a v1 session cannot be upgraded by muscle memory.
fn permission_contract_slash(state: &mut AppState, command: &str) -> Vec<Effect> {
    let rest = command
        .split_once(char::is_whitespace)
        .map(|(_, rest)| rest.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if rest != "v2" {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state.t().permission_contract_usage.to_string(),
        });
        return Vec::new();
    }
    vec![Effect::Send(ClientCommand::SetPermissionProfile {
        session_id: state.session_id.clone(),
        mode: state.mode,
        contract: Some(leveler_client_protocol::PermissionContract::V2),
    })]
}

/// `/rename <title>`: change only the display title.
fn rename_slash(state: &mut AppState, command: &str) -> Vec<Effect> {
    let title = command
        .split_once(char::is_whitespace)
        .map(|(_, title)| title.trim())
        .unwrap_or("")
        .to_string();
    if title.is_empty() {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state.t().rename_usage.to_string(),
        });
        return Vec::new();
    }
    if state.session_deleted {
        state.notification = Some(Notification {
            level: NotificationLevel::Warning,
            message: state.t().session_deleted_input_held.to_string(),
        });
        return Vec::new();
    }
    vec![Effect::Send(ClientCommand::RenameSession {
        session_id: state.session_id.clone(),
        name: title,
    })]
}

fn run_goal(state: &mut AppState, command: &str) -> Vec<Effect> {
    let rest = command
        .strip_prefix("goal")
        .unwrap_or(command)
        .trim()
        .to_string();
    let head = rest
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match head.as_str() {
        "" => {
            state.notification = Some(Notification {
                level: NotificationLevel::Warning,
                message: state.t().goal_usage.to_string(),
            });
            Vec::new()
        }
        "status" => {
            goal_status(state);
            Vec::new()
        }
        "clear" | "cancel" | "stop" => clear_goal(state),
        _ => {
            if turn_input_held(state) {
                // The slash parser already took the composer; hand it back.
                state.composer.replace(format!("/goal {rest}"));
                return Vec::new();
            }
            if state.is_busy() {
                // A running goal can be upgraded by a text declaration only:
                // the declaration rides its own channel, while pictures need
                // the input journal a steer owns. Refuse explicitly and hand
                // the whole draft back.
                if !state.pending_attachments.is_empty() {
                    state.composer.replace(format!("/goal {rest}"));
                    state.notification = Some(Notification {
                        level: NotificationLevel::Warning,
                        message: state.t().goal_image_mid_turn.to_string(),
                    });
                    return Vec::new();
                }
                // Steer the running turn, same as an ordinary message: the
                // runtime falls back to a fresh submission if it already ended.
                let content = format!("/goal {rest}");
                state.transcript.push_user_if_new(content.clone());
                state.notification = Some(Notification {
                    level: NotificationLevel::Info,
                    message: state.t().steering_sent.to_string(),
                });
                let command = ClientCommand::SteerCurrentTurn {
                    session_id: state.session_id.clone(),
                    content,
                    attachments: Vec::new(),
                    // A goal declaration has its own durable identity; it is
                    // not one of the accepted-input journal rows.
                    message_id: None,
                };
                return submit_turn_input(state, command);
            }
            // A goal may open with pictures. The runtime keeps the goal axis
            // and runs the same session-owned goal profile over the content
            // entry; the client must not strip the images to fit the old
            // text-only command.
            if !state.pending_attachments.is_empty() && !state.vision {
                state.composer.replace(format!("/goal {rest}"));
                open_unsupported_media(state);
                return Vec::new();
            }
            let attachments = std::mem::take(&mut state.pending_attachments);
            state.transcript.push_user_if_new(rest.clone());
            state.staged_goal = Some(crate::active_goal::StagedGoal {
                title: crate::active_goal::short_title(&rest),
                objective: Some(rest.clone()),
                continuation: false,
            });
            start_turn(state);
            state.goal_mode_active = true;
            // Mirror the durable axis the runtime writes for `/goal <task>`:
            // the session is now a goal session, not a one-turn override, so
            // the status chip and `/goal clear` read the same value the row
            // holds. The runtime is the authority; this is the client's view.
            state.collaboration = "goal".into();
            let command = ClientCommand::RunGoal {
                session_id: state.session_id.clone(),
                content: rest,
                attachments,
                require_new_turn: false,
            };
            submit_turn_input(state, command)
        }
    }
}

fn goal_status(state: &mut AppState) {
    let t = state.t();
    let message = if state.goal_mode_active || state.collaboration == "goal" {
        let phase = if state.is_busy() {
            t.goal_status_busy
        } else {
            t.goal_status_waiting
        };
        t.goal_status_active
            .replacen("{}", &state.collaboration, 1)
            .replacen("{}", &state.mode_label, 1)
            .replacen("{}", phase, 1)
    } else {
        t.goal_status_idle
            .replacen("{}", &state.collaboration, 1)
            .replacen("{}", &state.mode_label, 1)
    };
    state.notification = Some(Notification {
        level: NotificationLevel::Info,
        message,
    });
}

fn clear_goal(state: &mut AppState) -> Vec<Effect> {
    let was_busy_goal = state.is_busy() && state.goal_mode_active;
    let flipped_collab = state.collaboration == "goal";
    state.goal_mode_active = false;
    // An explicit clear is one of the two ways the Active Goal leaves the
    // header besides completion (the other is a new goal replacing it).
    state.active_goal = None;
    state.staged_goal = None;
    if flipped_collab {
        state.collaboration = "chat".into();
    }
    let t = state.t();
    let mut effects = Vec::new();
    if flipped_collab {
        effects.push(Effect::Send(ClientCommand::SetProductAxes {
            session_id: state.session_id.clone(),
            work_profile: "single".into(), // Legacy wire field; no product axis.
            collaboration: state.collaboration.clone(),
        }));
    }
    // `/goal cancel` is the explicit-task-cancellation entry: it cancels the
    // logical task, not just the current window, so a later `继续` cannot
    // reopen it. With nothing to cancel it is only a goal-mode clear.
    //
    // The runtime's projection of owed work outranks this client's two busy
    // flags: between submitting a continuation and receiving `TurnStarted`,
    // `goal_mode_active` and `resumable_task` can both be false while the
    // durable task still owes the goal. The runtime arbitrates a cancel that
    // finds nothing left to end.
    if was_busy_goal || state.resumable_task || state.execution_task_active {
        state.notification = Some(Notification {
            level: NotificationLevel::Info,
            message: t.goal_cleared_and_cancel.to_string(),
        });
        effects.push(Effect::Send(ClientCommand::CancelTask {
            session_id: state.session_id.clone(),
        }));
    } else {
        state.notification = Some(Notification {
            level: NotificationLevel::Info,
            message: t.goal_cleared.to_string(),
        });
    }
    effects
}

/// Route `!command`: enters input history (like slash commands), never the
/// conversation or the model. Its execution block joins the conversation
/// timeline when the runtime reports it started.
fn submit_user_shell(state: &mut AppState, cmd: String) -> Vec<Effect> {
    if cmd.trim().is_empty() {
        // Empty command: keep the mode and the draft so the user can continue
        // typing; just say what is missing.
        state.notification = Some(crate::state::Notification {
            level: leveler_client_protocol::NotificationLevel::Info,
            message: state.t().user_shell_empty_hint.to_string(),
        });
        return Vec::new();
    }
    if state.is_busy() {
        // Fast local hint; the runtime enforces the same mutex.
        state.notification = Some(crate::state::Notification {
            level: leveler_client_protocol::NotificationLevel::Warning,
            message: state.t().user_shell_busy_hint.to_string(),
        });
        return Vec::new();
    }
    if state.running_user_shell().is_some() {
        // The runtime admits one foreground user shell per session. Refuse
        // locally rather than lose the typed command to a rejected RPC.
        state.notification = Some(crate::state::Notification {
            level: leveler_client_protocol::NotificationLevel::Warning,
            message: state.t().user_shell_running_hint.to_string(),
        });
        return Vec::new();
    }
    // History keeps the mode marker (`! command`), so recalling it restores
    // Shell Mode; the executed command is exactly what the user typed.
    state.composer.take_shell();
    super::shell::reset_after_submit(state);
    // The command and its result are transcript rows now. A reader who had
    // scrolled into history must see the row it just created and its output.
    crate::conversation::interaction::jump_to_live_edge(state);
    // The TUI owns a real terminal, so every `!command` is admitted with a
    // PTY and the person keeps their input: the run.rs edge suspends the
    // workbench, attaches to the execution id, and restores the UI on exit.
    let (cols, rows) = state.size;
    vec![Effect::Send(
        leveler_client_protocol::ClientCommand::RunInteractiveShell {
            session_id: state.session_id.clone(),
            command: cmd.trim().to_string(),
            cols: cols.clamp(1, 1000),
            rows: rows.clamp(1, 1000),
        },
    )]
}

#[cfg(test)]
mod export_tests {
    use super::*;
    use crate::state::Boot;
    use crate::theme::Theme;
    use leveler_client_protocol::{MessageId, SessionId};

    fn state_with_dialogue() -> AppState {
        let mut s = AppState::new(
            Theme::no_color(),
            Boot {
                session_id: SessionId::new("s-export"),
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
        s.transcript.push_user("帮我加个导出功能".into());
        let id = MessageId::new("m1");
        s.transcript.begin_assistant(id.clone());
        s.transcript
            .append_assistant(&id, "好的，已经加上 /export 了。");
        s.transcript.finish_assistant(&id);
        s
    }

    #[test]
    fn markdown_has_dialogue_and_omits_non_dialogue() {
        let s = state_with_dialogue();
        let md = build_export_markdown(&s);
        assert!(md.contains("# CodeLeveler 对话导出"), "{md}");
        assert!(md.contains("## 你\n\n帮我加个导出功能"), "{md}");
        assert!(
            md.contains("## 助手\n\n好的，已经加上 /export 了。"),
            "{md}"
        );
    }

    /// The export is user-facing copy, not a fixed Chinese artifact: the
    /// headings follow the UI locale like every other command message.
    #[test]
    fn export_headings_follow_the_ui_locale() {
        let mut s = state_with_dialogue();
        s.transcript.push_input(
            MessageId::new("ui-1"),
            "补充一句：标题也要跟着语言".into(),
            InputDelivery::Delivered,
        );
        let call = leveler_client_protocol::ToolCallId::new("call-export");
        s.transcript.push_tool_started(
            call.clone(),
            "read".into(),
            r#"{"path":"src/lib.rs"}"#.into(),
            false,
            0,
            None,
            None,
        );
        s.transcript
            .complete_command(&call, true, "ok".into(), 3, None, Some(0), None);
        s.locale = crate::i18n::Locale::En;
        let md = build_export_markdown(&s);
        assert!(
            md.contains(crate::i18n::Locale::En.text().export_title),
            "{md}"
        );
        assert!(md.contains("## You\n\n"), "{md}");
        assert!(md.contains("## Assistant\n\n"), "{md}");
        assert!(
            md.contains(crate::i18n::Locale::En.text().export_tools),
            "{md}"
        );
        assert!(
            !md.contains(crate::i18n::Locale::Zh.text().export_title),
            "the English export must not mix in the Chinese title: {md}"
        );
        assert!(
            !md.contains("## 你") && !md.contains(crate::i18n::Locale::Zh.text().export_tools),
            "the English export must not mix in Chinese section headings: {md}"
        );
        // The structured evidence is preserved, not translated away.
        assert!(md.contains("read") && md.contains("call-export"), "{md}");

        s.locale = crate::i18n::Locale::Zh;
        let zh = build_export_markdown(&s);
        assert!(
            zh.contains(crate::i18n::Locale::Zh.text().export_tools),
            "{zh}"
        );
        assert!(
            !zh.contains(crate::i18n::Locale::En.text().export_tools),
            "the Chinese export must not use the English Tools heading: {zh}"
        );
    }

    /// A review's formal report is a conversation message. An export that
    /// skipped it would silently drop the longest answer the person got.
    #[test]
    fn export_keeps_a_delivered_review_report() {
        let mut s = state_with_dialogue();
        let summary = leveler_client_protocol::UiReviewSummary {
            id: "review-1".into(),
            session_id: SessionId::new("s-export"),
            focus: "检查".into(),
            scope: leveler_client_protocol::UiReviewScope::Workspace,
            model: "m/x".into(),
            status: leveler_client_protocol::UiReviewStatus::Completed,
            created_at: "2026-11-18T00:00:00Z".into(),
            finished_at: Some("2026-11-18T00:01:00Z".into()),
            counts: Default::default(),
            conclusion: None,
            object_changed: false,
            modified_source: false,
            failure: None,
            stop_detail: None,
            usage: Default::default(),
            investigations: Vec::new(),
            report_source: leveler_client_protocol::UiReviewReportSource::Submitted,
            report_evidence_revision: 1,
            evidence_revision: 1,
            report_revision: 1,
            report_stale: false,
        };
        s.transcript
            .push_review_result(summary, None, 60_000, "# 审查报告\n\n正文-AUDIT".into());
        let md = build_export_markdown(&s);
        assert!(md.contains("# 审查报告"), "{md}");
        assert!(md.contains("正文-AUDIT"), "{md}");
    }

    /// E5: tool evidence names the call and its result facts, and points at
    /// the complete artifact instead of copying its stdout into the Markdown.
    #[test]
    fn tool_evidence_is_named_without_dumping_stdout() {
        let tmp = tempfile::tempdir().unwrap();
        let artifact = tmp.path().join("artifact.txt");
        std::fs::write(&artifact, "RAW-STDOUT-THAT-MUST-NOT-APPEAR").unwrap();
        let mut s = state_with_dialogue();
        let id = leveler_client_protocol::ToolCallId::new("call-1");
        s.transcript.push_tool_started(
            id.clone(),
            "read".into(),
            r#"{"path":"src/lib.rs"}"#.into(),
            false,
            0,
            Some(1),
            None,
        );
        let preview = format!(
            "[tool output saved: {} | sha256:abc | 32 bytes. The preview below is partial.]\nPREVIEW-TAIL",
            artifact.display()
        );
        s.transcript
            .complete_command(&id, true, preview, 12, None, Some(0), None);
        let md = build_export_markdown(&s);
        assert!(
            md.contains(crate::i18n::Locale::Zh.text().export_tools),
            "{md}"
        );
        assert!(
            !md.contains(crate::i18n::Locale::En.text().export_tools),
            "the Chinese export must not use the English Tools heading: {md}"
        );
        assert!(md.contains("read"), "{md}");
        assert!(md.contains("call-1"), "{md}");
        assert!(md.contains("退出码 0"), "{md}");
        assert!(md.contains(&artifact.display().to_string()), "{md}");
        assert!(
            !md.contains("RAW-STDOUT-THAT-MUST-NOT-APPEAR") && !md.contains("PREVIEW-TAIL"),
            "the export names the artifact; it does not inline its bytes: {md}"
        );
    }

    #[test]
    fn export_with_explicit_path_writes_the_file() {
        let mut s = state_with_dialogue();
        let path =
            std::env::temp_dir().join(format!("leveler-export-test-{}.md", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let effects = export_conversation(&mut s, &format!("export {}", path.display()));
        assert!(
            effects.is_empty(),
            "export is a local action, no runtime effect"
        );
        let written = std::fs::read_to_string(&path).expect("file should exist");
        assert!(written.contains("帮我加个导出功能"), "{written}");
        assert!(
            matches!(&s.notification, Some(n) if n.message.contains("已导出")),
            "should notify success"
        );
        // The path is also appended as a persistent transcript note.
        assert!(
            s.transcript.items().iter().any(|i| matches!(
                i,
                crate::transcript::TranscriptItem::Note(t) if t.contains("已导出")
            )),
            "export path should persist as a transcript note"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn export_never_overwrites_an_existing_file() {
        let mut s = state_with_dialogue();
        let path =
            std::env::temp_dir().join(format!("leveler-export-existing-{}.md", std::process::id()));
        std::fs::write(&path, "KEEP-ME").unwrap();
        export_conversation(&mut s, &format!("export {}", path.display()));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "KEEP-ME",
            "an existing target must never be truncated"
        );
        assert!(
            matches!(&s.notification, Some(n) if n.message.contains("未覆盖")),
            "the refusal must say the file was not overwritten: {:?}",
            s.notification
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn save_alias_writes_to_the_given_path() {
        let mut s = state_with_dialogue();
        let path =
            std::env::temp_dir().join(format!("leveler-save-alias-{}.md", std::process::id()));
        let _ = std::fs::remove_file(&path);
        // The `/save` alias must strip its own command word, not leave "save" in
        // the path.
        export_conversation(&mut s, &format!("save {}", path.display()));
        assert!(
            std::fs::read_to_string(&path).is_ok(),
            "the /save alias should write to the given path"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn expand_tilde_passes_through_non_tilde_paths() {
        assert_eq!(
            expand_tilde("/abs/x.md"),
            std::path::PathBuf::from("/abs/x.md")
        );
        assert_eq!(
            expand_tilde("rel/x.md"),
            std::path::PathBuf::from("rel/x.md")
        );
    }

    #[test]
    fn export_accepts_a_path_with_spaces() {
        let mut s = state_with_dialogue();
        let dir = std::env::temp_dir().join(format!("leveler export dir {}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("my notes.md");
        let _ = std::fs::remove_file(&path);
        export_conversation(&mut s, &format!("export {}", path.display()));
        assert!(
            std::fs::read_to_string(&path).is_ok(),
            "a path with spaces must be written verbatim, not truncated"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_with_no_dialogue_reports_nothing() {
        let mut s = AppState::new(
            Theme::no_color(),
            Boot {
                session_id: SessionId::new("s-empty"),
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
        let effects = export_conversation(&mut s, "export");
        assert!(effects.is_empty());
        assert!(
            matches!(&s.notification, Some(n) if n.message.contains("没有可导出的内容")),
            "empty transcript should report nothing to export"
        );
    }

    #[test]
    fn retired_web_command_uses_the_unknown_command_path() {
        let mut s = state_with_dialogue();
        let effects = handle_slash(&mut s, "web");
        assert!(
            effects.is_empty(),
            "a retired command must not run an effect"
        );
        assert!(
            matches!(&s.notification, Some(n) if n.message.contains("未知命令") && n.message.contains("web")),
            "{:?}",
            s.notification
        );
    }

    #[test]
    fn url_open_completion_reports_the_host_result() {
        let mut s = state_with_dialogue();
        let url = "https://example.com/".to_string();

        crate::reducer::reduce(
            &mut s,
            crate::action::Action::UrlOpened {
                url: url.clone(),
                result: Ok(()),
            },
        );
        assert!(
            matches!(&s.notification, Some(n) if n.message == format!("系统已接受 URL，并交给默认浏览器：{url}"))
        );

        crate::reducer::reduce(
            &mut s,
            crate::action::Action::UrlOpened {
                url: url.clone(),
                result: Err("open failed".to_string()),
            },
        );
        assert!(
            matches!(&s.notification, Some(n) if n.message.contains("无法在浏览器打开") && n.message.contains("open failed"))
        );
    }
}

/// `/copy diff` — the complete applied patch, and never a request.
#[cfg(test)]
mod copy_diff_tests {
    use super::*;
    use crate::state::Boot;
    use crate::theme::Theme;
    use leveler_client_protocol::{SessionId, ToolCallId};

    fn state() -> AppState {
        let mut s = AppState::new(
            Theme::no_color(),
            Boot {
                session_id: SessionId::new("s-copy-diff"),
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
        s.transcript.push_user("change the file".into());
        s
    }

    fn whole_file_diff(path: &str, before: &str, after: &str) -> String {
        leveler_tools::tools::applied_diff::file_diff(path, before, after)
            .expect("a real applied diff")
    }

    fn write(s: &mut AppState, id: &str, path: &str, after: &str, applied: Option<String>) {
        s.transcript.push_tool_started(
            ToolCallId::new(id),
            "write".into(),
            serde_json::json!({ "path": path, "content": after }).to_string(),
            false,
            0,
            Some(0),
            None,
        );
        s.transcript.complete_tool(
            &ToolCallId::new(id),
            true,
            format!("Wrote {path}"),
            3,
            applied,
        );
    }

    const SRC: &str = "fn main() {\n    let a = 1;\n}\n";

    #[test]
    fn copy_diff_returns_the_applied_unified_diff_verbatim() {
        let mut s = state();
        let diff = whole_file_diff("src/main.rs", "", SRC);
        write(&mut s, "e1", "src/main.rs", SRC, Some(diff.clone()));
        let copied = latest_applied_patch(&s).expect("the applied patch");
        assert_eq!(copied.trim_end(), diff.trim_end());
        assert!(copied.starts_with("--- "), "{copied:?}");
        assert!(copied.contains("+++ b/src/main.rs"), "{copied:?}");
        assert!(copied.contains("@@ "), "{copied:?}");
    }

    #[test]
    fn copy_diff_refuses_an_edit_that_reported_no_patch() {
        let mut s = state();
        // A successful write whose runtime reported no diff — the no-change
        // write. The request exists; it is not an applied change.
        write(&mut s, "e1", "src/main.rs", "fn untouched() {}\n", None);
        assert!(latest_applied_patch(&s).is_none());
    }

    #[test]
    fn copy_diff_ignores_a_failed_edit_that_never_landed() {
        let mut s = state();
        s.transcript.push_tool_started(
            ToolCallId::new("e1"),
            "write".into(),
            serde_json::json!({ "path": "src/main.rs", "content": SRC }).to_string(),
            false,
            0,
            Some(0),
            None,
        );
        s.transcript
            .complete_tool(&ToolCallId::new("e1"), false, "denied".into(), 3, None);
        assert!(latest_applied_patch(&s).is_none());
    }

    #[test]
    fn copy_diff_takes_the_most_recent_edit() {
        let mut s = state();
        write(
            &mut s,
            "e1",
            "src/one.rs",
            "first\n",
            Some(whole_file_diff("src/one.rs", "", "first\n")),
        );
        s.transcript.push_note("sealed".into());
        write(
            &mut s,
            "e2",
            "src/two.rs",
            "second\n",
            Some(whole_file_diff("src/two.rs", "", "second\n")),
        );
        let copied = latest_applied_patch(&s).expect("the newest patch");
        assert!(copied.contains("src/two.rs"), "{copied:?}");
        assert!(!copied.contains("src/one.rs"), "{copied:?}");
    }

    /// One node that merged several snapshots of the same file copies every
    /// member's own patch, in paint order — never a stitched hunk.
    #[test]
    fn copy_diff_of_a_merged_node_keeps_each_patch_separate() {
        let mut s = state();
        let first = whole_file_diff("src/main.rs", "", "one\n");
        let second = whole_file_diff("src/main.rs", "one\n", "two\n");
        write(&mut s, "e1", "src/main.rs", "one\n", Some(first.clone()));
        write(&mut s, "e2", "src/main.rs", "two\n", Some(second.clone()));
        let copied = latest_applied_patch(&s).expect("a patch set");
        assert_eq!(
            copied,
            format!("{}\n{}", first.trim_end(), second.trim_end())
        );
    }

    #[test]
    fn the_usage_text_names_every_argument_it_accepts() {
        for locale in [crate::i18n::Locale::Zh, crate::i18n::Locale::En] {
            let usage = locale.text().copy_usage;
            for arg in ["diff", "output", "command", "selection"] {
                assert!(
                    usage.contains(arg),
                    "{locale:?} usage misses {arg}: {usage}"
                );
            }
        }
    }
}

/// `/goal cancel` must reach the runtime whenever the session still owes a
/// goal. The client's own busy flags are a view, not the authority; between
/// submitting a continuation and receiving `TurnStarted`, a keystroke can find
/// `goal_mode_active` and `resumable_task` both false while the durable task
/// still owes the goal.
#[cfg(test)]
mod goal_clear_tests {
    use super::*;
    use crate::state::Boot;
    use crate::theme::Theme;
    use leveler_client_protocol::{RuntimeStatus, SessionId};

    fn state() -> AppState {
        AppState::new(
            Theme::no_color(),
            Boot {
                session_id: SessionId::new("s-goal-clear"),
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
        )
    }

    #[test]
    fn cancelling_a_goal_that_is_still_owed_reaches_the_runtime() {
        let mut s = state();
        // The runtime projected an owed goal; a continuation turn has been
        // submitted, so the client is busy, but its two cancel flags have not
        // converged yet.
        s.execution_task_active = true;
        s.resumable_task = false;
        s.goal_mode_active = false;
        s.status = RuntimeStatus::Busy;

        let effects = clear_goal(&mut s);

        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::Send(ClientCommand::CancelTask { .. }))),
            "`/goal cancel` must cancel the logical task, not clear a local mode: {effects:?}"
        );
    }
}

#[cfg(test)]
mod nth_answer_tests {
    use super::nth_complete_answer;
    use crate::transcript::TranscriptState;
    use leveler_client_protocol::MessageId;

    /// Bare `/copy` takes the newest FINISHED answer; `/copy N` walks back.
    /// A streaming message is not an answer yet.
    #[test]
    fn copy_indexes_only_complete_answers_newest_first() {
        let mut transcript = TranscriptState::new();
        let first = MessageId::new("a1");
        transcript.begin_assistant(first.clone());
        transcript.append_assistant(&first, "first answer");
        transcript.finish_assistant(&first);

        let streaming = MessageId::new("a2");
        transcript.begin_assistant(streaming);
        transcript.append_assistant(&MessageId::new("a2"), "still streaming");

        let second = MessageId::new("a3");
        transcript.begin_assistant(second.clone());
        transcript.append_assistant(&second, "second answer");
        transcript.finish_assistant(&second);

        assert_eq!(
            nth_complete_answer(transcript.items(), 1),
            Some("second answer")
        );
        assert_eq!(
            nth_complete_answer(transcript.items(), 2),
            Some("first answer")
        );
        assert_eq!(nth_complete_answer(transcript.items(), 3), None);
        assert_eq!(
            nth_complete_answer(transcript.items(), 1),
            Some("second answer"),
            "a streaming message never becomes /copy's target"
        );
    }
}

#[cfg(test)]
mod attach_after_image_token_tests {
    use super::*;
    use crate::state::Boot;
    use crate::theme::Theme;
    use leveler_client_protocol::SessionId;

    fn state() -> AppState {
        AppState::new(
            Theme::no_color(),
            Boot {
                session_id: SessionId::new("s-attach"),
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
        )
    }

    /// A person adds one picture, then types `/image <path>` again. The first
    /// attach inserted `[image #1]` at the cursor, so the second command no
    /// longer starts the buffer. It is still the attach command the user
    /// typed: sending it as model text both loses the picture and spends a
    /// turn on a path string.
    #[test]
    fn a_second_image_command_after_an_inserted_token_stays_a_command() {
        let mut s = state();
        s.composer.insert_image_token();
        s.composer.insert_str("/image /tmp/green.png");

        let effects = submit(&mut s);

        assert!(
            effects.iter().any(|effect| matches!(
                effect,
                Effect::Send(ClientCommand::AddAttachment { path, .. }) if path == "/tmp/green.png"
            )),
            "the trailing command must attach, not become a message: {effects:?}"
        );
        let text = s.composer.canonical_text();
        assert!(
            text.contains("[图片 #1]"),
            "the first token survives: {text:?}"
        );
        assert!(
            !text.contains("/image"),
            "the command text is consumed: {text:?}"
        );
    }

    /// User prose that merely mentions an attach path is not a command.
    #[test]
    fn prose_before_an_attach_path_is_not_hijacked() {
        let mut s = state();
        s.composer.insert_str("看一下 /image /tmp/green.png");

        let effects = submit(&mut s);

        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::Send(ClientCommand::AddAttachment { .. }))),
            "prose must not become an attach command: {effects:?}"
        );
    }
}
