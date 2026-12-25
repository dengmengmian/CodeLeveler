//! Mid-task clarification: the counterpart of [`crate::approval`] for
//! questions rather than permissions.
//!
//! The executor asks a [`Clarifier`] when the model needs the user to resolve
//! something it cannot decide alone. Like [`crate::Approver`], the port lives
//! here so the runtime that records the request and the harness that raises it
//! share one vocabulary without either depending on the other.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use leveler_core::{ClarificationId, TurnId};

/// How one question of a clarification is answered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClarificationQuestionKind {
    /// Exactly one option, or a free-text answer when `allow_other` is set.
    #[default]
    Single,
    /// Zero or more options.
    Multi,
    /// A free-text answer.
    Text,
}

/// One question of a clarification interaction (spec §35).
///
/// A clarification can carry several questions the user answers in one
/// sitting. The kind is explicit so the UI never has to guess a text prompt
/// out of an empty option list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClarificationQuestion {
    /// Short label for the question's tab (empty = derive from `question`).
    pub header: String,
    pub question: String,
    pub kind: ClarificationQuestionKind,
    pub options: Vec<String>,
    /// Offer a trailing free-text entry ("其他…") next to the options.
    pub allow_other: bool,
    pub min_choices: u32,
    pub max_choices: Option<u32>,
}

/// A request for the user to clarify something mid-task (spec §35): the model
/// calls `request_user_input` (or legacy `ask_user`), which blocks until the UI answers.
#[derive(Debug, Clone)]
pub struct ClarificationRequest {
    pub id: ClarificationId,
    /// Filled by the engine recorder once the persisted turn exists.
    pub turn_id: Option<TurnId>,
    pub tool: String,
    pub call_id: String,
    pub action_fingerprint: String,
    /// The headline: what the interaction is about. For a legacy
    /// single-question request this is also the whole prompt.
    pub question: String,
    pub options: Vec<String>,
    /// The questions to answer together. Empty means the legacy
    /// single-question shape (`question`/`options`).
    pub questions: Vec<ClarificationQuestion>,
}

/// One image a person attached to their answer.
///
/// The bytes travel with the decision so the live turn can put them in the
/// model's context in the same round the answer is settled. `sha256` and
/// `name` are the durable identity the event log records; the media store
/// keeps the original bytes for recovery and later replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClarificationImage {
    /// The stored object's real media type, derived from its bytes.
    pub media_type: String,
    /// Base64 of the processed bytes.
    pub data: String,
    /// Content-address of the processed bytes in the media store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// The user-visible filename, when the picture came from a file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// A person's answer: their words and any pictures they attached.
///
/// Empty `text` with non-empty `images` is a real answer, not a skip. Both
/// empty is the explicit skip (`ClarifyOutcome::Answered` with an empty reply
/// is never produced by the interactive path; it is normalized to `Skipped`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClarificationReply {
    pub text: String,
    pub images: Vec<ClarificationImage>,
}

impl ClarificationReply {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            images: Vec::new(),
        }
    }

    /// Whether the reply carries anything a person actually said or showed.
    pub fn has_content(&self) -> bool {
        !self.text.trim().is_empty() || !self.images.is_empty()
    }

    /// The image references a durable settlement records. Bytes stay out of
    /// the event log; the media store already has them.
    pub fn image_refs(&self) -> Vec<ClarificationImageRef> {
        self.images
            .iter()
            .map(|image| ClarificationImageRef {
                sha256: image.sha256.clone().unwrap_or_default(),
                media_type: image.media_type.clone(),
                name: image.name.clone(),
            })
            .collect()
    }
}

/// The durable identity of one answer image.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClarificationImageRef {
    /// Content-address in the media store. Empty on a row written before the
    /// store was the only source; such a row cannot be replayed visually.
    #[serde(default)]
    pub sha256: String,
    pub media_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// The model-facing result of an explicit user decision.
///
/// Only `Answered` and `Skipped` are decisions a person made. `Unattended`,
/// `TimedOut` and `Cancelled` are the absence of one and return `None`: they
/// must never be turned into a tool result through this path, or a missing
/// client would read as the user speaking.
pub fn decision_result_text(outcome: &ClarifyOutcome) -> Option<String> {
    match outcome {
        ClarifyOutcome::Answered(reply) if reply.has_content() => {
            Some(answered_result_text(&reply.text, reply.images.len()))
        }
        ClarifyOutcome::Answered(_) | ClarifyOutcome::Skipped => Some(SKIPPED_NOTE.to_string()),
        ClarifyOutcome::Unattended | ClarifyOutcome::TimedOut | ClarifyOutcome::Cancelled => None,
    }
}

/// The text a model sees for an answered question. An answer that is only
/// pictures still needs one sentence saying what follows; the pictures
/// themselves are user content, not text this function invents.
pub fn answered_result_text(text: &str, images: usize) -> String {
    if !text.trim().is_empty() {
        return text.to_string();
    }
    match images {
        0 => SKIPPED_NOTE.to_string(),
        1 => "The user answered with 1 image attachment; the attached picture is their answer."
            .to_string(),
        count => format!(
            "The user answered with {count} image attachments; the attached pictures are their answer."
        ),
    }
}

/// What a skipped question says to the model, in one place: the live tool
/// handler and the durable recovery path must spell it the same way.
pub const SKIPPED_NOTE: &str =
    "The user saw this question and chose to skip it; proceed using your best judgment.";

/// What an unattended question says to the model. It is the absence of a
/// user reply, never an answer; the live handler and replay projection share
/// this one spelling.
pub const UNATTENDED_NOTE: &str = "No user is available to answer in this unattended run — this is NOT a user reply. Continue \
     only if the task can be completed without this information; otherwise finish what is safely \
     possible and state explicitly what is missing instead of guessing.";

/// What a timed-out question says to the model. Like [`UNATTENDED_NOTE`], it
/// records the absence of a user reply, not an empty answer.
pub const TIMED_OUT_NOTE: &str = "The user did not respond in time — this is NOT a user reply. Continue only if the task can \
     proceed without the answer; otherwise state explicitly what is missing.";

/// Rebuild the clean tool-result text for a durable clarification terminal from
/// its structured `clarification_answered` fields. Replay uses this as the
/// authoritative source instead of a historical preview that may have carried
/// runtime diagnostic text appended to the user's answer. Outcomes with no
/// replayable text (`cancelled`, unknown) return `None`.
pub fn settled_result_text(outcome: &str, answer: &str, images: usize) -> Option<String> {
    match outcome {
        "answered" => Some(answered_result_text(answer, images)),
        "skipped" => Some(SKIPPED_NOTE.to_string()),
        "unattended" => Some(UNATTENDED_NOTE.to_string()),
        "timed_out" => Some(TIMED_OUT_NOTE.to_string()),
        _ => None,
    }
}

/// How a clarification request ended. `Answered` is the ONLY variant that may
/// be presented to the model as the user speaking; every other variant must
/// surface as "no user reply", never as an (empty) answer. This is the
/// clarification-side counterpart of `Approver::has_human` (R004 F2: an empty
/// string silently impersonated the user).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClarifyOutcome {
    /// A human answered with these words and/or pictures.
    Answered(ClarificationReply),
    /// A human saw the question and explicitly skipped it.
    Skipped,
    /// No human is attached to this run (headless run, sub-agent, or the
    /// question could not be delivered to any client).
    Unattended,
    /// The question was delivered but nobody responded before the deadline.
    TimedOut,
    /// The turn is being cancelled; the answer no longer matters.
    Cancelled,
}

impl ClarifyOutcome {
    /// Short machine label for recording/observability.
    pub fn label(&self) -> &'static str {
        match self {
            ClarifyOutcome::Answered(_) => "answered",
            ClarifyOutcome::Skipped => "skipped",
            ClarifyOutcome::Unattended => "unattended",
            ClarifyOutcome::TimedOut => "timed_out",
            ClarifyOutcome::Cancelled => "cancelled",
        }
    }
}

/// Something that can answer clarification requests.
#[async_trait]
pub trait Clarifier: Send + Sync {
    async fn clarify(&self, request: &ClarificationRequest) -> ClarifyOutcome;

    /// Whether a person can answer this run's questions.
    ///
    /// This is a host fact, not a task-text inference: the interactive runtime
    /// attaches a UI clarifier, while headless runs use [`AutoClarify`]. The
    /// tool surface reads it so an unattended run never advertises a channel
    /// that can only answer "unattended". The default is the truthful one for
    /// the non-interactive case; a UI-backed clarifier overrides it.
    fn has_human(&self) -> bool {
        false
    }
}

/// Non-interactive default: no human is attached, and the model must be told
/// so instead of receiving a fabricated empty "answer".
pub struct AutoClarify;

#[async_trait]
impl Clarifier for AutoClarify {
    async fn clarify(&self, _request: &ClarificationRequest) -> ClarifyOutcome {
        ClarifyOutcome::Unattended
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image() -> ClarificationImage {
        ClarificationImage {
            media_type: "image/png".to_string(),
            data: "aGVsbG8=".to_string(),
            sha256: Some("abc".to_string()),
            name: Some("shot.png".to_string()),
        }
    }

    /// An answer made only of pictures is a person speaking, not a skip and
    /// not an empty string.
    #[test]
    fn an_image_only_answer_is_a_real_answer() {
        let outcome = ClarifyOutcome::Answered(ClarificationReply {
            text: String::new(),
            images: vec![image()],
        });
        let text = decision_result_text(&outcome).unwrap();
        assert!(text.contains("1 image"), "{text}");
        assert_ne!(text, SKIPPED_NOTE);
        assert_eq!(outcome.label(), "answered");
    }

    /// Words and pictures arrive together; the words are the model-facing text
    /// and the pictures remain part of the same reply.
    #[test]
    fn a_text_and_image_answer_keeps_its_words() {
        let outcome = ClarifyOutcome::Answered(ClarificationReply {
            text: "use this layout".to_string(),
            images: vec![image()],
        });
        assert_eq!(decision_result_text(&outcome).unwrap(), "use this layout");
    }

    /// An empty reply with no image is still the explicit skip.
    #[test]
    fn an_empty_reply_is_the_skip_note() {
        assert_eq!(
            decision_result_text(&ClarifyOutcome::Answered(ClarificationReply::default())).unwrap(),
            SKIPPED_NOTE
        );
        assert_eq!(
            decision_result_text(&ClarifyOutcome::Skipped).unwrap(),
            SKIPPED_NOTE
        );
    }

    /// Replay rebuilds the clean result from the structured terminal row, so a
    /// legacy preview with appended diagnostics is never re-projected.
    #[test]
    fn a_settled_outcome_rebuilds_the_clean_model_result() {
        assert_eq!(
            settled_result_text("answered", "merge吧", 0).as_deref(),
            Some("merge吧")
        );
        assert_eq!(
            settled_result_text("skipped", "", 0).as_deref(),
            Some(SKIPPED_NOTE)
        );
        assert_eq!(
            settled_result_text("unattended", "", 0).as_deref(),
            Some(UNATTENDED_NOTE)
        );
        assert_eq!(
            settled_result_text("timed_out", "", 0).as_deref(),
            Some(TIMED_OUT_NOTE)
        );
        assert_eq!(settled_result_text("cancelled", "", 0), None);
    }
}
