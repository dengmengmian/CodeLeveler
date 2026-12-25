use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use leveler_agent_core::{BudgetDimension, BudgetExhaustion};
use leveler_core::{ApprovalId, ClarificationId};
use leveler_execution::{
    ApprovalRequest, ClarificationQuestion, ClarificationQuestionKind, RiskLevel,
};
use leveler_model::ToolCall;

use leveler_coding_workflow::ProgressLedger;

use super::{
    AgentError, AgentEvent, ClarificationRequest, Executor, StepLimits, StopReason,
    SubAgentProgressSink,
};
use crate::authorization::action_fingerprint;
use crate::injected_tools::{
    USER_INPUT_MAX_OPTION_CHARS, USER_INPUT_MAX_QUESTIONS, USER_INPUT_SCHEMA_VERSION,
};
use crate::sub_agent::{AgentRole, ChildResult};

/// Cap on error snippets in the model-facing refusal so a malformed call with
/// hundreds of bad option entries still returns one bounded tool result. The
/// structured diagnostic records the full rejected-field count.
const MAX_REPORTED_ARGUMENT_ERRORS: usize = 8;

const QUESTION_FIELDS: &[&str] = &[
    "header",
    "question",
    "kind",
    "options",
    "allow_other",
    "min_choices",
    "max_choices",
];

/// The complete structured input of one `request_user_input` call, after the
/// schema contract has been validated. Producing this type means every field
/// is usable as sent; the caller never patches a partially valid request.
#[derive(Debug, Default, PartialEq, Eq)]
struct ParsedUserInput {
    question: String,
    options: Vec<String>,
    questions: Vec<ClarificationQuestion>,
}

/// A structured refusal raised before any interaction was opened. The message
/// is the model-facing tool error; the remaining fields are the developer
/// diagnostic written to the controlled trace, never to user-visible content.
#[derive(Debug, PartialEq, Eq)]
struct ArgumentRejection {
    message: String,
    error_kind: &'static str,
    question_index: Option<usize>,
    rejected_fields: usize,
}

#[derive(Debug, Default)]
struct ValidationErrors {
    messages: Vec<String>,
    kinds: Vec<&'static str>,
    rejected_fields: usize,
    question_index: Option<usize>,
}

impl ValidationErrors {
    fn push(&mut self, question_index: Option<usize>, kind: &'static str, message: String) {
        self.push_fields(question_index, kind, 1, message);
    }

    fn push_fields(
        &mut self,
        question_index: Option<usize>,
        kind: &'static str,
        fields: usize,
        message: String,
    ) {
        if self.kinds.is_empty() {
            self.question_index = question_index;
        }
        self.messages.push(message);
        self.kinds.push(kind);
        self.rejected_fields += fields;
    }

    fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    fn into_rejection(self) -> ArgumentRejection {
        let mut shown = self
            .messages
            .iter()
            .take(MAX_REPORTED_ARGUMENT_ERRORS)
            .cloned()
            .collect::<Vec<_>>();
        if self.messages.len() > MAX_REPORTED_ARGUMENT_ERRORS {
            shown.push(format!(
                "… and {} more error(s)",
                self.messages.len() - MAX_REPORTED_ARGUMENT_ERRORS
            ));
        }
        ArgumentRejection {
            message: format!(
                "request_user_input: {}. Fix the arguments and retry — nothing was asked.",
                shown.join("; ")
            ),
            error_kind: self.kinds.first().copied().unwrap_or("invalid_arguments"),
            question_index: self.question_index,
            rejected_fields: self.rejected_fields,
        }
    }
}

fn json_type_name(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

/// Parse one option list. Every entry is a non-blank, unique string no longer
/// than [`MAX_OPTION_CHARS`]; any violation refuses the entire call so a
/// choice question can never lose its options and still look answerable.
fn parse_option_list(
    value: &serde_json::Value,
    path: &str,
    question_index: Option<usize>,
    errors: &mut ValidationErrors,
) -> Option<Vec<String>> {
    let Some(items) = value.as_array() else {
        errors.push(
            question_index,
            "invalid_option_type",
            format!(
                "{path} must be an array of strings (got {})",
                json_type_name(value)
            ),
        );
        return None;
    };
    let mut options = Vec::with_capacity(items.len());
    let mut valid = true;
    for (index, item) in items.iter().enumerate() {
        let Some(raw) = item.as_str() else {
            valid = false;
            errors.push(
                question_index,
                "invalid_option_type",
                format!(
                    "{path}[{index}] must be a string (got {}); each option is a plain choice \
                     label, not an object",
                    json_type_name(item)
                ),
            );
            continue;
        };
        let label = raw.trim();
        if label.is_empty() {
            valid = false;
            errors.push(
                question_index,
                "blank_option",
                format!("{path}[{index}] must not be blank"),
            );
            continue;
        }
        let chars = label.chars().count();
        if chars > USER_INPUT_MAX_OPTION_CHARS {
            valid = false;
            errors.push(
                question_index,
                "option_too_long",
                format!(
                    "{path}[{index}] exceeds {USER_INPUT_MAX_OPTION_CHARS} characters \
                     ({chars} given)"
                ),
            );
            continue;
        }
        if let Some(previous) = options.iter().position(|existing| existing == label) {
            valid = false;
            errors.push(
                question_index,
                "duplicate_option",
                format!("{path}[{index}] duplicates {path}[{previous}]"),
            );
            continue;
        }
        options.push(label.to_string());
    }
    valid.then_some(options)
}

/// Parse `min_choices` / `max_choices`. `Some(None)` means omitted;
/// `Some(Some(n))` is a valid JSON integer in `u32`; `None` is a
/// field-addressed refusal. Any other type or out-of-range value is rejected
/// rather than replaced by a silent default.
fn optional_u32_field(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    index: usize,
    errors: &mut ValidationErrors,
) -> Option<Option<u32>> {
    let value = object.get(field)?;
    match value.as_u64().and_then(|n| u32::try_from(n).ok()) {
        Some(n) => Some(Some(n)),
        None => {
            errors.push(
                Some(index),
                "invalid_field_type",
                format!(
                    "questions[{index}].{field} must be a non-negative integer no larger than \
                     {} (got {})",
                    u32::MAX,
                    json_type_name(value)
                ),
            );
            None
        }
    }
}

/// Validate one `questions[i]` item against the shared injected-tool schema.
/// Unknown fields and every wrong type are refused; the only compatibility
/// default is a missing `kind`, which the pre-kind callers relied on.
fn parse_question_item(
    index: usize,
    item: &serde_json::Value,
    errors: &mut ValidationErrors,
) -> Option<ClarificationQuestion> {
    let Some(object) = item.as_object() else {
        errors.push(
            Some(index),
            "invalid_question_item",
            format!(
                "questions[{index}] must be an object (got {})",
                json_type_name(item)
            ),
        );
        return None;
    };
    let before = errors.messages.len();
    let unknown: Vec<&str> = object
        .keys()
        .filter(|key| !QUESTION_FIELDS.contains(&key.as_str()))
        .map(String::as_str)
        .collect();
    if !unknown.is_empty() {
        errors.push_fields(
            Some(index),
            "unknown_field",
            unknown.len(),
            format!(
                "questions[{index}] has unknown field(s) {}; allowed fields are {}",
                unknown
                    .iter()
                    .map(|key| format!("`{key}`"))
                    .collect::<Vec<_>>()
                    .join(", "),
                QUESTION_FIELDS.join(", ")
            ),
        );
    }
    let question = match object.get("question") {
        Some(serde_json::Value::String(text)) if !text.trim().is_empty() => text.trim().to_string(),
        Some(serde_json::Value::String(_)) => {
            errors.push(
                Some(index),
                "missing_required",
                format!("questions[{index}].question must not be blank"),
            );
            String::new()
        }
        Some(other) => {
            errors.push(
                Some(index),
                "invalid_field_type",
                format!(
                    "questions[{index}].question must be a string (got {})",
                    json_type_name(other)
                ),
            );
            String::new()
        }
        None => {
            errors.push(
                Some(index),
                "missing_required",
                format!("questions[{index}].question is required"),
            );
            String::new()
        }
    };
    let header = match object.get("header") {
        None => String::new(),
        Some(serde_json::Value::String(text)) => text.trim().to_string(),
        Some(other) => {
            errors.push(
                Some(index),
                "invalid_field_type",
                format!(
                    "questions[{index}].header must be a string (got {})",
                    json_type_name(other)
                ),
            );
            String::new()
        }
    };
    // Compatibility: pre-kind callers omitted `kind` and asked one choice
    // question, so absence defaults to `single` (the schema marks it required).
    // An explicit unknown kind is different and must be refused.
    let kind = match object.get("kind") {
        None => Some(ClarificationQuestionKind::Single),
        Some(serde_json::Value::String(text)) => match text.as_str() {
            "single" => Some(ClarificationQuestionKind::Single),
            "multi" => Some(ClarificationQuestionKind::Multi),
            "text" => Some(ClarificationQuestionKind::Text),
            other => {
                errors.push(
                    Some(index),
                    "invalid_kind",
                    format!(
                        "questions[{index}].kind is {other:?}; expected \"single\", \"multi\" or \
                         \"text\""
                    ),
                );
                None
            }
        },
        Some(other) => {
            errors.push(
                Some(index),
                "invalid_field_type",
                format!(
                    "questions[{index}].kind must be a string (got {})",
                    json_type_name(other)
                ),
            );
            None
        }
    };
    let kind_label = match kind {
        Some(ClarificationQuestionKind::Single) => "single",
        Some(ClarificationQuestionKind::Multi) => "multi",
        Some(ClarificationQuestionKind::Text) => "text",
        None => "",
    };
    let mut options = Vec::new();
    match object.get("options") {
        None => {
            if matches!(
                kind,
                Some(ClarificationQuestionKind::Single) | Some(ClarificationQuestionKind::Multi)
            ) {
                errors.push(
                    Some(index),
                    "missing_required",
                    format!(
                        "questions[{index}].options is required for kind \"{kind_label}\" and \
                         must be a non-empty array of strings"
                    ),
                );
            }
        }
        Some(value) => {
            let path = format!("questions[{index}].options");
            if let Some(parsed) = parse_option_list(value, &path, Some(index), errors) {
                if parsed.is_empty() {
                    if matches!(
                        kind,
                        Some(ClarificationQuestionKind::Single)
                            | Some(ClarificationQuestionKind::Multi)
                    ) {
                        errors.push(
                            Some(index),
                            "empty_options",
                            format!(
                                "questions[{index}].options must contain at least one option for \
                                 kind \"{kind_label}\""
                            ),
                        );
                    }
                } else if kind == Some(ClarificationQuestionKind::Text) {
                    errors.push(
                        Some(index),
                        "options_not_allowed",
                        format!(
                            "questions[{index}].options is only valid for kind \"single\" or \
                             \"multi\", not \"text\""
                        ),
                    );
                } else {
                    options = parsed;
                }
            }
        }
    }
    let allow_other = match object.get("allow_other") {
        None => false,
        Some(serde_json::Value::Bool(value)) => *value,
        Some(other) => {
            errors.push(
                Some(index),
                "invalid_field_type",
                format!(
                    "questions[{index}].allow_other must be a boolean (got {})",
                    json_type_name(other)
                ),
            );
            false
        }
    };
    let min = optional_u32_field(object, "min_choices", index, errors);
    let max = optional_u32_field(object, "max_choices", index, errors);
    if let (Some(Some(min)), Some(Some(max))) = (min, max)
        && min > max
    {
        errors.push(
            Some(index),
            "invalid_choices_range",
            format!("questions[{index}].min_choices ({min}) exceeds max_choices ({max})"),
        );
    }
    let min_choices = min.flatten().unwrap_or(0);
    let max_choices = max.flatten();
    if errors.messages.len() != before || kind.is_none() {
        return None;
    }
    Some(ClarificationQuestion {
        header,
        question,
        kind: kind.unwrap_or_default(),
        options,
        allow_other,
        min_choices,
        max_choices,
    })
}

/// Validate a complete `request_user_input` / `ask_user` argument object
/// against the shared injected-tool schema. Every violation is collected into
/// one refusal; a partially valid call is never opened as an interaction.
fn parse_user_input_arguments(
    arguments: &serde_json::Value,
) -> Result<ParsedUserInput, ArgumentRejection> {
    let mut errors = ValidationErrors::default();
    let Some(root) = arguments.as_object() else {
        errors.push(
            None,
            "invalid_arguments",
            format!(
                "arguments must be a JSON object (got {})",
                json_type_name(arguments)
            ),
        );
        return Err(errors.into_rejection());
    };
    let unknown: Vec<&str> = root
        .keys()
        .filter(|key| !matches!(key.as_str(), "question" | "options" | "questions"))
        .map(String::as_str)
        .collect();
    if !unknown.is_empty() {
        errors.push_fields(
            None,
            "unknown_field",
            unknown.len(),
            format!(
                "unknown top-level field(s) {}; allowed fields are question, options, questions",
                unknown
                    .iter()
                    .map(|key| format!("`{key}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        );
    }
    let mut question = String::new();
    if let Some(value) = root.get("question") {
        match value.as_str() {
            Some(text) => question = text.trim().to_string(),
            None => errors.push(
                None,
                "invalid_field_type",
                format!(
                    "`question` must be a string (got {})",
                    json_type_name(value)
                ),
            ),
        }
    }
    let mut options = Vec::new();
    let options_present = root.contains_key("options");
    if let Some(value) = root.get("options")
        && let Some(parsed) = parse_option_list(value, "options", None, &mut errors)
    {
        options = parsed;
    }
    let mut questions = Vec::new();
    match root.get("questions") {
        None => {
            if question.is_empty() && options.is_empty() && errors.is_empty() {
                errors.push(
                    None,
                    "nothing_asked",
                    "needs a non-empty `question`, `options`, or a usable `questions` item"
                        .to_string(),
                );
            }
        }
        Some(raw) => {
            let items = match raw.as_array() {
                Some(items) => Some(items),
                None => {
                    errors.push(
                        None,
                        "invalid_questions",
                        format!(
                            "`questions` must be an array of question objects (got {})",
                            json_type_name(raw)
                        ),
                    );
                    None
                }
            };
            if let Some(items) = items {
                if items.is_empty() {
                    errors.push(
                        None,
                        "empty_questions",
                        "`questions` was an empty array. Provide at least one question, or use \
                         the top-level `question` field"
                            .to_string(),
                    );
                } else if items.len() > USER_INPUT_MAX_QUESTIONS {
                    errors.push(
                        None,
                        "too_many_questions",
                        format!(
                            "`questions` carries {} items; at most {USER_INPUT_MAX_QUESTIONS} \
                             can be asked in one interaction",
                            items.len()
                        ),
                    );
                } else {
                    if options_present && !options.is_empty() {
                        errors.push(
                            None,
                            "conflicting_shape",
                            "`options` belongs to the single-question shape and cannot be \
                             combined with `questions`; put options on each question"
                                .to_string(),
                        );
                    }
                    for (index, item) in items.iter().enumerate() {
                        if let Some(parsed) = parse_question_item(index, item, &mut errors) {
                            questions.push(parsed);
                        }
                    }
                }
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors.into_rejection());
    }
    Ok(ParsedUserInput {
        question,
        options,
        questions,
    })
}

/// Write the refusal to the controlled developer trace. Only structural facts
/// (indices, kinds, counts and field-addressed text) are recorded — never the
/// user's answer, credentials, or option bodies.
fn log_argument_rejection(
    call: &ToolCall,
    request_id: &ClarificationId,
    rejection: &ArgumentRejection,
) {
    tracing::warn!(
        event = "clarification_arguments_rejected",
        tool = %call.name,
        schema_version = USER_INPUT_SCHEMA_VERSION,
        request_id = %request_id,
        call_id = %call.id,
        error_kind = rejection.error_kind,
        question_index = ?rejection.question_index,
        rejected_fields = rejection.rejected_fields,
        outcome = "rejected",
        detail = %rejection.message
    );
}

/// Plain words for why a run ended, for a parent model rather than a log.
/// A budget stop names the limit that fired; one without a resource
/// dimension is the run's own round window.
fn stop_reason_wording(reason: StopReason, exhaustion: Option<&BudgetExhaustion>) -> String {
    match reason {
        StopReason::BudgetExhausted => match exhaustion.map(|e| e.dimension) {
            Some(BudgetDimension::Duration) => "its wall-clock duration limit ran out",
            Some(BudgetDimension::ModelTokens) => "its model token budget ran out",
            Some(BudgetDimension::Cost) => "its cost budget ran out",
            Some(BudgetDimension::Domain("commands")) => "its command budget ran out",
            Some(BudgetDimension::Domain("modified_files")) => "its modified-file budget ran out",
            Some(BudgetDimension::Domain(_)) => "its resource budget ran out",
            None => "it reached its round limit",
        },
        StopReason::TurnLimitReached => "it hit the round ceiling",
        StopReason::Blocked => "it declared the task blocked",
        StopReason::Yielded => "it ended its work window with work still owed",
        StopReason::Stalled => "it went quiet without resolving the task",
        StopReason::Cancelled => "it was cancelled",
        StopReason::Incomplete => "it stopped without finishing",
        StopReason::Completed | StopReason::Answered => "",
    }
    .to_string()
}

/// The mechanical class of a child run that returned on its own.
fn child_stop(reason: StopReason) -> leveler_lifecycle::ChildStop {
    use leveler_lifecycle::ChildStop;
    match reason {
        StopReason::Completed | StopReason::Answered => ChildStop::Completed,
        StopReason::BudgetExhausted | StopReason::TurnLimitReached => ChildStop::Budget,
        StopReason::Blocked
        | StopReason::Stalled
        | StopReason::Incomplete
        | StopReason::Yielded => ChildStop::Incomplete,
        StopReason::Cancelled => ChildStop::Cancelled,
    }
}

/// Which bound stopped a child whose stop is [`ChildStop::Budget`](leveler_lifecycle::ChildStop::Budget).
fn child_limit(
    reason: StopReason,
    exhaustion: Option<&BudgetExhaustion>,
) -> Option<leveler_lifecycle::ChildLimit> {
    use leveler_lifecycle::ChildLimit;
    match reason {
        StopReason::BudgetExhausted => Some(match exhaustion.map(|e| e.dimension) {
            Some(BudgetDimension::Duration) => ChildLimit::Duration,
            Some(BudgetDimension::ModelTokens) => ChildLimit::ModelTokens,
            Some(BudgetDimension::Cost) => ChildLimit::Cost,
            Some(BudgetDimension::Domain("commands")) => ChildLimit::Commands,
            Some(BudgetDimension::Domain("modified_files")) => ChildLimit::ModifiedFiles,
            Some(BudgetDimension::Domain(_)) => return None,
            None => ChildLimit::RoundWindow,
        }),
        StopReason::TurnLimitReached => Some(ChildLimit::RoundCeiling),
        _ => None,
    }
}

/// What one clarification call produced: the model-facing result and, when a
/// person actually answered, the user-authored text with its provenance.
///
/// The two travel together because only this layer sees the outcome. Reading
/// the result text back later cannot tell an answer from a skip note or from
/// any other tool output.
pub(crate) struct AskUserReply {
    pub content: String,
    pub answer: Option<super::ClarificationAnswer>,
    /// Pictures the person attached to the answer. They join the model
    /// context right after the tool result, under their own user row; the
    /// result text stays words only.
    pub images: Vec<leveler_model::ContentPart>,
    /// The request was structurally unusable and no interaction was opened.
    /// The content is the refusal, not a user answer.
    pub is_error: bool,
}

impl Executor {
    /// Why a child pinned to `model` cannot run, if it cannot: the runtime
    /// does not resolve the model, or a cost cap is in force and the model
    /// carries no price to enforce it with. Checked before the child exists,
    /// so the refusal reaches the model instead of a child that fails before
    /// its first call — and the cap is never quietly dropped to let it run.
    pub(crate) async fn pinned_model_refusal(
        &self,
        model: &leveler_model::ModelRef,
    ) -> Option<String> {
        match self.runtime.profile(model).await {
            Err(error) => Some(format!(
                "model `{model}` pinned for this sub-agent is not available: {error}"
            )),
            Ok(profile)
                if profile.pricing.is_none() && self.step_limits.max_cost_usd_micros.is_some() =>
            {
                Some(format!(
                    "model `{model}` pinned for this sub-agent has no pricing, and this task \
                     runs under a cost limit that cannot be enforced without it"
                ))
            }
            Ok(_) => None,
        }
    }

    /// Answer a `request_user_input` / `ask_user` tool call via the clarifier.
    pub(crate) async fn handle_ask_user(
        &self,
        call: &ToolCall,
        cancellation: &CancellationToken,
    ) -> Result<AskUserReply, AgentError> {
        if cancellation.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        let request_id = ClarificationId::generate();
        let ParsedUserInput {
            mut question,
            options,
            questions,
        } = match parse_user_input_arguments(&call.arguments) {
            Ok(parsed) => parsed,
            Err(rejection) => {
                // A schema violation is a real tool error the model must repair;
                // it never opens an interaction and never becomes an adjustment
                // note glued onto a user answer. Developers keep the structured
                // facts in the controlled trace.
                log_argument_rejection(call, &request_id, &rejection);
                return Ok(AskUserReply {
                    content: rejection.message,
                    answer: None,
                    images: Vec::new(),
                    is_error: true,
                });
            }
        };
        // A multi-question call may omit the headline. The interaction still
        // needs one: it is the transcript row's summary and the engine's
        // record of what was asked. Derive it from the tab labels rather than
        // leaving the record blank.
        if question.is_empty() && !questions.is_empty() {
            question = questions
                .iter()
                .map(|q| {
                    if q.header.trim().is_empty() {
                        q.question.trim()
                    } else {
                        q.header.trim()
                    }
                })
                .filter(|label| !label.is_empty())
                .collect::<Vec<_>>()
                .join(" / ");
        }
        let request = ClarificationRequest {
            id: request_id,
            turn_id: None,
            tool: call.name.clone(),
            call_id: call.id.to_string(),
            action_fingerprint: action_fingerprint(call),
            question,
            options,
            questions,
        };
        let outcome = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(AgentError::Cancelled),
            outcome = self.clarifier.clarify(&request) => outcome,
        };
        // Only `Answered` speaks for the user. Everything else must be
        // reported as the absence of a user, so the model cannot mistake an
        // unattended run or a timeout for "the user said nothing is needed".
        // The TUI recognizes these notes by their opening words to show the
        // user what happened (`unanswered_question_note`); keep them.
        let (content, answer, images) = match outcome {
            crate::executor::ClarifyOutcome::Answered(reply) if reply.has_content() => {
                let text = reply.text.clone();
                // An answer made only of pictures still carries a truthful
                // one-sentence result; the pictures themselves follow as user
                // content for providers that cannot nest images in a tool
                // result. The user's words are the entire result: no internal
                // validation or adjustment text is appended to them.
                let content = leveler_execution::answered_result_text(&text, reply.images.len());
                let images = reply
                    .images
                    .into_iter()
                    .map(|image| leveler_model::ContentPart::Image {
                        source: leveler_model::ImageSource::Base64 {
                            media_type: image.media_type,
                            data: image.data,
                        },
                    })
                    .collect();
                // Authority is words the person wrote. An image-only answer
                // remains a real answer for the transcript and the model, but
                // it cannot authorize a text quote.
                let answer = (!text.trim().is_empty()).then(|| super::ClarificationAnswer {
                    id: request.id,
                    call_id: request.call_id,
                    turn_id: self.turn_id.as_ref().map(ToString::to_string),
                    text: text.clone(),
                });
                (content, answer, images)
            }
            crate::executor::ClarifyOutcome::Answered(_)
            | crate::executor::ClarifyOutcome::Skipped => {
                // One spelling of the skip note, shared with the durable
                // recovery path that replays it.
                (
                    leveler_execution::SKIPPED_NOTE.to_string(),
                    None,
                    Vec::new(),
                )
            }
            crate::executor::ClarifyOutcome::Unattended => (
                leveler_execution::UNATTENDED_NOTE.to_string(),
                None,
                Vec::new(),
            ),
            crate::executor::ClarifyOutcome::TimedOut => (
                leveler_execution::TIMED_OUT_NOTE.to_string(),
                None,
                Vec::new(),
            ),
            crate::executor::ClarifyOutcome::Cancelled => return Err(AgentError::Cancelled),
        };
        Ok(AskUserReply {
            content,
            answer,
            images,
            is_error: false,
        })
    }

    /// Handle a `request_permissions` call: ask the user to approve elevated
    /// network and/or filesystem access.
    pub(crate) async fn handle_request_permissions(
        &self,
        call: &ToolCall,
        cancellation: &CancellationToken,
    ) -> Result<crate::injected_tools::PermissionRequestOutcome, AgentError> {
        let (action, reason, grants) =
            crate::injected_tools::parse_permission_request(&call.arguments);
        self.decide_permission(
            call,
            &action,
            &reason,
            grants,
            crate::injected_tools::GrantScope::Turn,
            cancellation,
        )
        .await
    }

    /// Ask the user to approve one elevation.
    ///
    /// Shared by `request_permissions` and by a command call's `escalate`, so
    /// the two spell the same prompt, the same risk level, and the same
    /// human-vs-headless distinction. Only the grant's LIFETIME differs, and
    /// that belongs to the caller: `request_permissions` merges into the turn,
    /// `escalate` applies to its own call and nothing else.
    pub(crate) async fn decide_permission(
        &self,
        call: &ToolCall,
        action: &str,
        reason: &str,
        grants: crate::injected_tools::TurnPermissionGrants,
        scope: crate::injected_tools::GrantScope,
        cancellation: &CancellationToken,
    ) -> Result<crate::injected_tools::PermissionRequestOutcome, AgentError> {
        use crate::injected_tools::{
            PermissionRequestOutcome, permission_denied_by_user_message,
            permission_denied_unattended_message, permission_grant_message,
            permission_request_description,
        };
        if cancellation.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        if grants.is_empty() {
            return Ok(PermissionRequestOutcome::Invalid {
                message:
                    "未请求任何可识别权限:请设置 network、filesystem=git、filesystem=unrestricted 或 full_access。"
                        .to_string(),
            });
        }
        // 完全访问 means no prompts at all. This path calls the approver
        // directly, so without this check it bypasses `ApprovalPolicy::evaluate`
        // — which returns Auto for FullAccess before anything else — and
        // interrupts a user who opted out of prompting, to grant a permission
        // they already hold.
        if self.tool_context.policy.mode() == leveler_execution::PermissionProfile::FullAccess {
            return Ok(PermissionRequestOutcome::Granted {
                message: permission_grant_message(true, grants),
                grants,
                for_turn: false,
            });
        }
        // The effect-oriented Auto already holds every axis this tool can
        // request: ordinary writes are not fenced, the network is on by
        // default, and there is no workspace Git seal to lift. Asking here
        // would be a prompt for access the call already has.
        if self.tool_context.policy.policy_kind() == leveler_execution::PolicyKind::EffectAuto {
            return Ok(PermissionRequestOutcome::Granted {
                message: "当前「替我审批」已默认持有文件与网络权限，无需批准。".to_string(),
                grants,
                for_turn: false,
            });
        }
        for _ in 0..super::host::MAX_SUPERSEDE_RETRIES {
            // The profile may change while a question waits. Re-check it here so
            // a request superseded by a switch to Full is answered by Full's
            // own policy instead of being re-asked under a profile that would.
            if self.tool_context.policy.mode() == leveler_execution::PermissionProfile::FullAccess {
                return Ok(PermissionRequestOutcome::Granted {
                    message: permission_grant_message(true, grants),
                    grants,
                    for_turn: false,
                });
            }
            let description = permission_request_description(action, reason, grants, scope);
            // Risk: filesystem elevation is at least as sensitive as network.
            let risk = if grants.repository_git || grants.unrestricted_fs {
                RiskLevel::Privileged
            } else {
                RiskLevel::Network
            };
            let rule_paths: Vec<std::path::PathBuf> = Vec::new();
            if grants.repository_git
                && !grants.unrestricted_fs
                && self
                    .permission_rules
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .evaluate(&call.name, Some(action), &rule_paths)
                    == leveler_execution::RuleDecision::Allow
            {
                return Ok(PermissionRequestOutcome::Granted {
                    message: permission_grant_message(true, grants),
                    grants,
                    for_turn: false,
                });
            }
            // A permission request is a risky ACTION, not a question — it is exactly
            // the yes/no an Approver exists to answer. Routing it to the Clarifier
            // instead put it outside the approval policy, so `--auto-approve` (whose
            // whole purpose is unattended driving) still stopped dead on a human.
            let request = ApprovalRequest {
                grant: None,
                id: ApprovalId::generate(),
                turn_id: None,
                call_id: call.id.to_string(),
                agent_id: self.agent_id.clone(),
                action_fingerprint: action_fingerprint(call),
                tool: call.name.clone(),
                risk,
                description,
                command: Some(action.to_string()),
                paths: Vec::new(),
                // The description already names the filesystem grant this
                // request asks for; a second generic bullet would repeat it.
                write_scope_expanded: false,
                reason_code: Some("request.permissions".to_string()),
                exact_call_only: false,
            };
            // Through the host's one ask path (PR 5): the reviewer, the human, and
            // the human-vs-headless distinction mean the same here as for a tool
            // call. The grant's lifetime is still the caller's business.
            let pending = leveler_execution::PendingApproval {
                signature: action_fingerprint(call),
                write: self.tool_context.write_scope(),
                network_scope: self.tool_context.policy.network_scope(),
                command_line: Some(action.to_string()),
                scoped_paths: Vec::new(),
                widens_write: grants.unrestricted_fs,
                request,
            };
            match self.ask(&pending, None, None, cancellation).await {
                super::host::AskOutcome::Allowed(evidence) => {
                    if grants.repository_git
                        && !grants.unrestricted_fs
                        && evidence == leveler_execution::AuthorizationEvidence::ApprovedAlways
                    {
                        self.remember_always(&call.name, Some(action), &[]);
                    }
                    return Ok(PermissionRequestOutcome::Granted {
                        message: permission_grant_message(true, grants),
                        grants,
                        for_turn: matches!(
                            evidence,
                            leveler_execution::AuthorizationEvidence::SessionGrant { .. }
                                | leveler_execution::AuthorizationEvidence::ApprovedAlways
                        ),
                    });
                }
                super::host::AskOutcome::DeniedByUser => {
                    return Ok(PermissionRequestOutcome::DeniedByUser {
                        requested: grants,
                        message: permission_denied_by_user_message(),
                    });
                }
                super::host::AskOutcome::DeniedUnattended(_) => {
                    return Ok(PermissionRequestOutcome::DeniedUnattended {
                        requested: grants,
                        message: permission_denied_unattended_message(),
                    });
                }
                super::host::AskOutcome::Cancelled => return Err(AgentError::Cancelled),
                // The permission profile changed while this question waited;
                // re-decide it under the profile now in force.
                super::host::AskOutcome::Superseded => continue,
            }
        }
        Err(AgentError::Model(leveler_model::ModelError::new(
            leveler_model::ModelErrorKind::InvalidRequest,
            format!(
                "permission profile changed {} times while `{}` waited for a decision; \
                 request permissions again once the profile is settled",
                super::host::MAX_SUPERSEDE_RETRIES,
                call.name
            ),
        )))
    }

    /// Run one independent reviewer child.
    ///
    /// R007b N7: this is the second entrance to the same child primitive the
    /// `spawn_agent` tool uses — same lifecycle, registry, limits, cancellation
    /// and event attribution. It exists because the reviewer designation was
    /// only honoured when a model chose to delegate, which R008 and R009 both
    /// declined to do. `AgentRole::parse` deliberately does not accept
    /// "reviewer", so this role can only be entered from here.
    ///
    /// The caller owns the `SubAgentStarted` / `SubAgentFinished` pair, exactly
    /// as `drive.rs` does for the model-facing entrance; the transient
    /// progress/activity events are forwarded while the child runs; each
    /// invocation is persisted by its sink before it can issue another.
    pub async fn run_reviewer_child(
        &self,
        id: String,
        brief: String,
        files: Vec<String>,
        // How much of the task's wall budget is already spent when the review
        // starts. The review is a tail of the task, not a fresh task: it gets
        // the residual minus the settlement reserve, like any other child.
        parent_elapsed: std::time::Duration,
        observer: &mut (dyn FnMut(AgentEvent) + Send),
        cancellation: CancellationToken,
    ) -> DelegatedChildResult {
        // R013r: an unbounded reviewer burned the full 100-round turn ceiling
        // reading a repo it was only asked to judge. The bound lives on the
        // role's capability profile; a reviewer that has not concluded by then
        // returns what it has (INCOMPLETE_PARTIAL keeps its findings).
        let reviewer_rounds = crate::sub_agent::ChildProfile::resolve(AgentRole::Reviewer)
            .max_rounds()
            .unwrap_or(0);
        self.run_reviewer_child_with_rounds(
            id,
            brief,
            files,
            parent_elapsed,
            reviewer_rounds,
            None,
            observer,
            cancellation,
        )
        .await
    }

    /// The manual-review entrance to the same child primitive.
    ///
    /// A closure reviewer is the tail of someone else's task, so its 20-round
    /// profile bound is right there. A user-requested review owns its own
    /// investigation and gets an explicit, finite budget from the caller —
    /// larger than the closure tail, never unbounded. Everything else (read-
    /// only registry, lifecycle, event attribution, cancellation, findings)
    /// is the reviewer contract, unchanged.
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_arguments)]
    pub async fn run_manual_review_child(
        &self,
        id: String,
        brief: String,
        files: Vec<String>,
        review_revision: Option<String>,
        max_rounds: u32,
        observer: &mut (dyn FnMut(AgentEvent) + Send),
        cancellation: CancellationToken,
    ) -> DelegatedChildResult {
        self.run_reviewer_child_with_rounds(
            id,
            brief,
            files,
            std::time::Duration::ZERO,
            max_rounds,
            review_revision,
            observer,
            cancellation,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_reviewer_child_with_rounds(
        &self,
        id: String,
        brief: String,
        files: Vec<String>,
        parent_elapsed: std::time::Duration,
        reviewer_rounds: u32,
        review_revision: Option<String>,
        observer: &mut (dyn FnMut(AgentEvent) + Send),
        cancellation: CancellationToken,
    ) -> DelegatedChildResult {
        let (progress_tx, mut progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let parent_wall = reviewer_wall_budget(&self.step_limits, parent_elapsed);
        let run = self.run_one_sub_agent_on(
            id,
            AgentRole::Reviewer,
            leveler_coding_workflow::ChildSpawnSpec {
                files,
                max_rounds: reviewer_rounds,
                ..Default::default()
            },
            None,
            brief,
            Arc::new(tokio::sync::Semaphore::new(1)),
            progress_tx,
            self.step_limits,
            cancellation,
            parent_wall,
            review_revision,
        );
        tokio::pin!(run);
        let result = loop {
            tokio::select! {
                result = &mut run => break result,
                Some(event) = progress_rx.recv() => observer(event),
            }
        };
        // The sender was moved into the call, so the channel is closed by now
        // and this drains what the child emitted while it ran.
        while let Ok(event) = progress_rx.try_recv() {
            observer(event);
        }
        DelegatedChildResult {
            ok: result.result.status.completed(),
            stop: result.stop,
            limit: result.limit,
            result: result.result,
            progress: result.progress,
            modified_files: result.modified_files,
            findings: result.findings,
            review: result.review,
            investigation: result.investigation,
            evidence_revision: result.evidence_revision,
        }
    }

    /// Run one spawned sub-agent to completion on its own fresh conversation,
    /// returning text + ok + spend for parent rollup. A permit from the shared
    /// semaphore bounds how many run at once. The child streams silently —
    /// only its start/finish bubbles to the parent observer (see the batch in
    /// `drive`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run_one_sub_agent_on(
        &self,
        id: String,
        role: AgentRole,
        spec: leveler_coding_workflow::ChildSpawnSpec,
        brief: Option<String>,
        task: String,
        permit: Arc<tokio::sync::Semaphore>,
        progress: tokio::sync::mpsc::UnboundedSender<AgentEvent>,
        residual_limits: StepLimits,
        cancellation: CancellationToken,
        parent_wall: ParentWallBudget,
        review_revision: Option<String>,
    ) -> impl std::future::Future<Output = SubAgentRunResult> + Send + '_ {
        // A child's state machine is as large as the parent's. Polling it
        // inline makes nesting consume another full stack frame, which
        // overflows a 2 MiB test or worker thread at depth two. Box it so the
        // nesting costs a pointer instead.
        Box::pin(async move {
            self.sub_agent_run_future(
                id,
                role,
                spec,
                brief,
                task,
                permit,
                progress,
                residual_limits,
                cancellation,
                parent_wall,
                review_revision,
            )
            .await
        })
    }

    /// Build the child's run as an OWNED `'static` future, so a background
    /// delegation can be `tokio::spawn`ed and keep executing while the parent's
    /// model loop continues (V2 background-first). The child executor and every
    /// capture it needs are constructed here, synchronously, from `&self`; the
    /// returned future borrows nothing from the parent.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sub_agent_run_future(
        &self,
        id: String,
        role: AgentRole,
        spec: leveler_coding_workflow::ChildSpawnSpec,
        brief: Option<String>,
        task: String,
        permit: Arc<tokio::sync::Semaphore>,
        progress: tokio::sync::mpsc::UnboundedSender<AgentEvent>,
        residual_limits: StepLimits,
        cancellation: CancellationToken,
        parent_wall: ParentWallBudget,
        review_revision: Option<String>,
    ) -> impl std::future::Future<Output = SubAgentRunResult> + Send + 'static {
        let prepared_child = self
            .child_for_spec(role, &spec, brief, review_revision)
            .with_agent_id(id.clone());
        let hook_runner = self.hook_runner.clone();
        run_prepared_sub_agent(
            prepared_child,
            hook_runner,
            id,
            role,
            spec,
            ChildStart::Task(task),
            permit,
            progress,
            residual_limits,
            cancellation,
            parent_wall,
        )
    }

    /// The owned future of a NEW activation of an interrupted child: the same
    /// id, rebuilt from its spec, continuing its restored transcript after the
    /// recovery note. Everything else — permit, budgets, cancellation, spend
    /// capture, settlement — is the spawn path's, unchanged.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sub_agent_resume_future(
        &self,
        child: &crate::sub_agent::ResumableChild,
        permit: Arc<tokio::sync::Semaphore>,
        progress: tokio::sync::mpsc::UnboundedSender<AgentEvent>,
        residual_limits: StepLimits,
        cancellation: CancellationToken,
        parent_wall: ParentWallBudget,
    ) -> impl std::future::Future<Output = SubAgentRunResult> + Send + 'static {
        // The spawn-time brief is persisted on the durable child spec, so the
        // definition's files are never read again and an edited definition
        // cannot change a running child. `None` only for a child recorded
        // before the brief was persisted (legacy), which then runs without one.
        let brief = child
            .spec
            .agent
            .as_ref()
            .and_then(|agent| agent.brief.clone());
        let prepared_child = self
            .child_for_spec(child.role, &child.spec, brief, None)
            .with_agent_id(child.id.clone());
        run_prepared_sub_agent(
            prepared_child,
            self.hook_runner.clone(),
            child.id.clone(),
            child.role,
            child.spec.clone(),
            ChildStart::Resume {
                prior: child.prior.clone(),
                note: child.note.clone(),
            },
            permit,
            progress,
            residual_limits,
            cancellation,
            parent_wall,
        )
    }
}

/// How an activation begins: a fresh task, or a restored child session.
enum ChildStart {
    Task(String),
    Resume {
        prior: Vec<leveler_model::Message>,
        /// Persisted to the child's transcript before it runs, so a second
        /// interruption restores it too.
        note: leveler_model::Message,
    },
}

/// The owned body of one sub-agent run (see [`Executor::sub_agent_run_future`]).
#[allow(clippy::too_many_arguments)]
async fn run_prepared_sub_agent(
    mut child: Executor,
    hook_runner: leveler_execution::HookRunner,
    id: String,
    role: AgentRole,
    spec: leveler_coding_workflow::ChildSpawnSpec,
    start: ChildStart,
    permit: Arc<tokio::sync::Semaphore>,
    progress: tokio::sync::mpsc::UnboundedSender<AgentEvent>,
    mut residual_limits: StepLimits,
    cancellation: CancellationToken,
    parent_wall: ParentWallBudget,
) -> SubAgentRunResult {
    let _slot = match permit.acquire().await {
        Ok(slot) => slot,
        Err(_) => {
            return SubAgentRunResult {
                result: ChildResult::new(false, "", "no concurrency slot was available to run it"),
                stop: leveler_lifecycle::ChildStop::Failed,
                limit: None,
                progress: ProgressLedger::default(),
                modified_files: Vec::new(),
                findings: Vec::new(),
                review: None,
                investigation: None,
                evidence_revision: 0,
            };
        }
    };
    // Refresh wall residual after queue wait. A child that waited behind
    // others would otherwise keep a pre-queue residual past the parent
    // deadline and continue running after the parent budget is exhausted.
    if let Some(parent_max) = parent_wall.cap {
        let elapsed = parent_wall
            .epoch_duration_at_start
            .saturating_add(parent_wall.run_started.elapsed());
        let residual = parent_max.saturating_sub(elapsed);
        // Hand the child the residual MINUS what the parent still needs to
        // finish: fold the result in, reconcile, and write the outcome down.
        // Handing over the whole remainder let an optional reviewer spend the
        // last second of a task it had already been told was done — a Phase C
        // run settled with 115s of a 3600s budget left, behind a reviewer that
        // returned nothing. A child is a tail, not a claim on the deadline.
        let for_child = residual.saturating_sub(CHILD_SETTLEMENT_RESERVE);
        let sub_cap = crate::sub_agent::SUB_AGENT_MAX_DURATION;
        residual_limits.max_duration = Some(sub_cap.min(for_child));
    }
    let _ = progress.send(AgentEvent::SubAgentProgress {
        id: id.clone(),
        active: true,
        input_tokens: 0,
        output_tokens: 0,
        cached_input_tokens: 0,
    });
    // Sub-agents run concurrently and silently; without an event here there
    // is no way to observe what a fleet of them is doing.
    if hook_runner.has_lifecycle() {
        hook_runner
            .run_lifecycle(
                leveler_execution::LifecycleEvent::SubagentStart,
                &format!(r#"{{"id":"{id}","role":"{}"}}"#, role.label()),
                &cancellation,
            )
            .await;
    }
    // The child runs on a model other than its parent's, so it is priced from
    // that model's own profile. Pricing that cannot be read records no cost:
    // the parent's rate would be a wrong number, not an estimate.
    if spec.model.is_some() {
        // Admission already refused a model it could not price under a cap;
        // this read is the child's own, and a failure here is reported, never
        // replaced by the parent's rate or by running without the cap.
        match child.runtime.profile(&child.model).await {
            Ok(profile) => child.pricing = profile.pricing,
            Err(error) => {
                return SubAgentRunResult {
                    result: ChildResult::new(
                        false,
                        "",
                        format!("its model profile could not be read: {error}"),
                    ),
                    stop: leveler_lifecycle::ChildStop::Failed,
                    limit: None,
                    progress: ProgressLedger::default(),
                    modified_files: Vec::new(),
                    findings: Vec::new(),
                    review: None,
                    investigation: None,
                    evidence_revision: 0,
                };
            }
        }
    }
    // A definition that declares its own tools / round budget binds every
    // spawn of it — otherwise the field is decoration.
    child.apply_agent_policy(&spec.tools, spec.max_rounds);
    // A declarative agent's own wall-clock bound only ever shortens the
    // child's; it never extends past what the parent can give.
    if let Some(secs) = spec.agent.as_ref().and_then(|a| a.max_duration_secs) {
        let own = std::time::Duration::from_secs(secs);
        residual_limits.max_duration =
            Some(residual_limits.max_duration.map_or(own, |d| d.min(own)));
    }
    // Every child gets a finalization reserve from its own cap. Applied here,
    // the one body every child run passes through, so a harness-launched
    // reviewer inherits it exactly like a model-spawned worker; a spawn that
    // set its own reserve keeps it.
    residual_limits.finalization_grace.get_or_insert_with(|| {
        std::time::Duration::from_secs(crate::child_profile::CHILD_FINALIZATION_GRACE_SECS)
    });
    // Task-level residual budgets: child cannot spend more than its share
    // of the parent remainder (Some(0) hard-blocks that dimension).
    child.step_limits = residual_limits;
    // Capture ProgressUpdated even when the child is cancelled mid-run so
    // partial spend still rolls up to the parent. Also re-emit tool
    // start/finish as attributed SubAgentActivity for the UI.
    let partial = std::sync::Arc::new(std::sync::Mutex::new(ProgressLedger::default()));
    let partial_obs = partial.clone();
    // R007b N1: a child stopped by its budget used to hand back only the
    // stop string, throwing away everything it had already established.
    // Keep its last report so an interrupted run is partial, not empty.
    let said = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let said_obs = said.clone();
    // Typed findings the child has reported so far. Captured from every
    // ledger snapshot — not just a terminal one — so an interrupted child
    // still hands over what it had established (the same principle as
    // `said` above).
    let findings = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let findings_obs = findings.clone();
    let review = std::sync::Arc::new(std::sync::Mutex::new(None));
    let review_obs = review.clone();
    let investigation = std::sync::Arc::new(std::sync::Mutex::new(None));
    let investigation_obs = investigation.clone();
    let evidence_revision = std::sync::Arc::new(std::sync::Mutex::new(0u64));
    let evidence_revision_obs = evidence_revision.clone();
    let activity_id = id.clone();
    let activity_tx = progress.clone();
    let mut capture = move |event: AgentEvent| match &event {
        AgentEvent::ProgressUpdated { ledger } => {
            if let Ok(mut guard) = partial_obs.lock() {
                *guard = ledger.clone();
            }
        }
        AgentEvent::EvidenceLedgerUpdated { ledger } => {
            if let Ok(mut guard) = findings_obs.lock() {
                *guard = ledger.findings.clone();
            }
            if let Ok(mut guard) = review_obs.lock() {
                *guard = ledger.review.clone();
            }
            if let Ok(mut guard) = investigation_obs.lock() {
                *guard = ledger.investigation.clone();
            }
            if let Ok(mut guard) = evidence_revision_obs.lock() {
                *guard = ledger.evidence_revision;
            }
        }
        AgentEvent::AssistantText { text, .. } if !text.trim().is_empty() => {
            if let Ok(mut guard) = said_obs.lock() {
                *guard = text.clone();
            }
        }
        AgentEvent::ToolCall {
            name, arguments, ..
        } => {
            let _ = activity_tx.send(AgentEvent::SubAgentActivity {
                id: activity_id.clone(),
                phase: "tool_started".to_string(),
                tool: name.clone(),
                preview: cap_activity_preview(arguments),
                is_error: false,
            });
        }
        AgentEvent::ToolResult {
            name,
            is_error,
            preview,
            ..
        } => {
            let _ = activity_tx.send(AgentEvent::SubAgentActivity {
                id: activity_id.clone(),
                phase: "tool_finished".to_string(),
                tool: name.clone(),
                preview: cap_activity_preview(preview),
                is_error: *is_error,
            });
        }
        // An ownership transition decides what this child may mutate, and
        // child activity is transient — forward it verbatim so it lands on
        // the parent's DURABLE delegation channel. Without this an offline
        // audit cannot distinguish an authorized write from a bypass (the M7
        // measurement failure).
        AgentEvent::DelegationStage { action, .. } if action.starts_with("ownership_") => {
            let _ = activity_tx.send(event.clone());
        }
        // A review child may launch independent investigations. Their
        // lifecycle is a fact the review UI and the parent's settlement
        // accounting need; the ordinary capture closure otherwise drops
        // nested child events. Usage records must travel too: the review's
        // durable spend is the sum of every request it caused.
        //
        // Activity and cumulative progress travel with them. Both already
        // carry the child's own id, so the projection attributes them to the
        // grandchild instead of the executor that forwarded them. Without
        // this, a running investigation showed no tool and zero tokens while
        // it was really reading files and spending model calls.
        AgentEvent::SubAgentStarted { .. }
        | AgentEvent::SubAgentFinished { .. }
        | AgentEvent::SubAgentModelRequest { .. }
        | AgentEvent::SubAgentProgress { .. }
        | AgentEvent::SubAgentActivity { .. } => {
            let _ = activity_tx.send(event.clone());
        }
        _ => {}
    };
    let mut sink = SubAgentProgressSink::new(id, progress, child.event_barrier.clone());
    sink.model_request_store = child.model_request_store.clone();
    // Box the recursive future (agent → spawn_agent → agent) so its size is
    // finite.
    let hook_token = cancellation.clone();
    let mut outcome = match start {
        ChildStart::Task(task) => {
            Box::pin(child.run(&task, &mut capture, &mut sink, cancellation)).await
        }
        ChildStart::Resume { mut prior, note } => {
            match leveler_engine::TranscriptSink::append(&mut sink, std::slice::from_ref(&note))
                .await
            {
                Ok(()) => {
                    prior.push(note);
                    Box::pin(child.resume(prior, &mut capture, &mut sink, cancellation)).await
                }
                Err(error) => Err(error.into()),
            }
        }
    };
    if let Some(tasks) = &child.background_tasks
        && let Err(error) = tasks
            .settle_writer(
                child.tool_context.session_scope(),
                child.tool_context.writer_scope(),
            )
            .await
    {
        outcome = Err(leveler_engine::PortError::Persistence(format!(
            "child background processes did not settle: {error}"
        ))
        .into());
    }
    if hook_runner.has_lifecycle() {
        let ok = outcome.is_ok();
        hook_runner
            .run_lifecycle(
                leveler_execution::LifecycleEvent::SubagentStop,
                &format!(r#"{{"ok":{ok}}}"#),
                &hook_token,
            )
            .await;
    }
    // A finished child no longer holds browser instances or temporary
    // profiles; its own scope is released while the parent and siblings keep
    // theirs. This is a no-op when the host supplied no browser handle.
    if let Some(cleanup) = &child.browser_scope_cleanup {
        cleanup(child.tool_context.browser_scope().to_string()).await;
    }
    let said_before_stopping = || said.lock().map(|g| g.clone()).unwrap_or_default();
    let reported_findings = findings.lock().map(|g| g.clone()).unwrap_or_default();
    let reported_review = review.lock().ok().and_then(|g| g.clone());
    let reported_investigation = investigation.lock().ok().and_then(|g| g.clone());
    match outcome {
        Ok(outcome) => {
            let completed = matches!(
                outcome.stop_reason,
                StopReason::Completed | StopReason::Answered
            );
            // A non-clean stop's `final_text` is usually the SYNTHETIC stop
            // sentence ("reached the N-round ceiling…"), not the child's
            // findings — R013r lost a voiced finding to exactly that. For
            // interrupted runs, prefer what the child actually said; the
            // stop reason is carried separately.
            let mut findings = if completed {
                outcome.final_text
            } else {
                let said = said_before_stopping();
                if said.trim().is_empty() {
                    outcome.final_text
                } else {
                    said
                }
            };
            // Typed findings ARE a result. An empty prose wrap-up must
            // not be classified COMPLETED_NO_FINDINGS when the child
            // already recorded structured findings.
            if findings.trim().is_empty() && !reported_findings.is_empty() {
                findings = format!(
                    "{} structured finding(s) reported.",
                    reported_findings.len()
                );
            } else if findings.trim().is_empty()
                && let Some(investigation) = &reported_investigation
            {
                // A structured investigation IS a result even when it found
                // no candidate defect. Calling it "nothing to report" would
                // tell the Lead Reviewer the opposite of what it established.
                findings = format!(
                    "Structured investigation recorded: {} observed fact(s), {} business \
                     constraint(s), {} examined-scope entr(ies), {} unresolved question(s).",
                    investigation.observed_facts.len(),
                    investigation.business_constraints.len(),
                    investigation.examined_scope.len(),
                    investigation.unresolved_questions.len()
                );
            }
            let stop_reason = if completed {
                String::new()
            } else {
                // The mechanical class goes first; the runtime's own reason
                // follows it. Dropping the detail left the parent with "it
                // stopped without finishing" and no way to tell a refusal
                // bound from an unanswered question.
                let class =
                    stop_reason_wording(outcome.stop_reason, outcome.budget_exhaustion.as_ref());
                match outcome
                    .stop_detail
                    .as_deref()
                    .map(str::trim)
                    .filter(|detail| !detail.is_empty())
                {
                    Some(detail) => format!("{class}: {detail}"),
                    None => class,
                }
            };
            SubAgentRunResult {
                result: ChildResult::new(completed, &findings, stop_reason),
                stop: child_stop(outcome.stop_reason),
                limit: child_limit(outcome.stop_reason, outcome.budget_exhaustion.as_ref()),
                progress: outcome.progress,
                modified_files: outcome.modified_files,
                findings: reported_findings,
                review: reported_review.clone(),
                investigation: reported_investigation.clone(),
                evidence_revision: evidence_revision.lock().map(|guard| *guard).unwrap_or(0),
            }
        }
        Err(AgentError::Cancelled) => {
            // Partial ProgressUpdated still rolls up so cancel cannot erase
            // commands/files/tokens already spent by the child.
            let ledger = partial.lock().map(|g| g.clone()).unwrap_or_default();
            let paths = ledger.cumulative_modified_paths.clone();
            SubAgentRunResult {
                result: ChildResult::new(
                    false,
                    &said_before_stopping(),
                    "stopped before it could finish",
                ),
                stop: leveler_lifecycle::ChildStop::Cancelled,
                limit: None,
                progress: ledger,
                modified_files: paths,
                findings: reported_findings,
                review: reported_review.clone(),
                investigation: reported_investigation.clone(),
                evidence_revision: evidence_revision.lock().map(|guard| *guard).unwrap_or(0),
            }
        }
        Err(e) => {
            let ledger = partial.lock().map(|g| g.clone()).unwrap_or_default();
            let paths = ledger.cumulative_modified_paths.clone();
            SubAgentRunResult {
                result: ChildResult::new(false, &said_before_stopping(), e.to_string()),
                stop: leveler_lifecycle::ChildStop::Failed,
                limit: None,
                progress: ledger,
                modified_files: paths,
                findings: reported_findings,
                review: reported_review.clone(),
                investigation: reported_investigation.clone(),
                evidence_revision: evidence_revision.lock().map(|guard| *guard).unwrap_or(0),
            }
        }
    }
}

/// Outcome of a child the **harness** launched, rather than one a model asked
/// for with `spawn_agent`.
#[derive(Debug, Clone)]
pub struct DelegatedChildResult {
    /// Whether the child reached a clean terminal state.
    pub ok: bool,
    /// How the activation ended, mechanically.
    pub stop: leveler_lifecycle::ChildStop,
    /// Which bound fired when `stop` is `Budget`.
    pub limit: Option<leveler_lifecycle::ChildLimit>,
    /// What the child established, and how its run ended.
    pub result: ChildResult,
    /// The child's own spend (rounds, tokens, cost, commands, paths), for the
    /// caller to fold into whatever ledger it answers to.
    pub progress: ProgressLedger,
    /// Files the child touched (a reviewer is read-only, so normally empty).
    pub modified_files: Vec<String>,
    /// Typed findings the child reported (partial ones survive an abnormal
    /// stop). Still keyed by the CHILD's ids — the consumer adopts them.
    pub findings: Vec<leveler_coding_workflow::FindingRecord>,
    /// The reviewer's structured coverage/limitations/conclusion, when it
    /// declared one. `None` is the honest "not declared"; it is never derived
    /// from findings or prose.
    pub review: Option<leveler_coding_workflow::ReviewVerdict>,
    /// An investigator's structured facts, scope, questions and limitations,
    /// when it declared them. `None` means it declared nothing; it is never
    /// inferred from prose.
    pub investigation: Option<leveler_coding_workflow::InvestigationRecord>,
    /// The reviewer ledger's evidence revision when it stopped. The review
    /// service compares this with the revision the submitted report was bound
    /// to, so late settlements are visible instead of silently ignored.
    pub evidence_revision: u64,
}

/// Spend + structured result from one sub-agent so the parent can roll up
/// budgets and read what actually happened.
#[derive(Debug, Clone)]
pub(crate) struct SubAgentRunResult {
    pub result: ChildResult,
    /// How the activation ended, mechanically.
    pub stop: leveler_lifecycle::ChildStop,
    /// Which bound fired when `stop` is `Budget`.
    pub limit: Option<leveler_lifecycle::ChildLimit>,
    pub progress: ProgressLedger,
    pub modified_files: Vec<String>,
    /// Typed findings captured from the child's ledger snapshots.
    pub findings: Vec<leveler_coding_workflow::FindingRecord>,
    /// Structured review declaration captured from the same snapshots.
    pub review: Option<leveler_coding_workflow::ReviewVerdict>,
    /// Structured investigation declaration captured from the same snapshots.
    pub investigation: Option<leveler_coding_workflow::InvestigationRecord>,
    /// The child ledger's evidence revision at its last snapshot. A review
    /// binds its formal report to this number.
    pub evidence_revision: u64,
}

/// Cap UI previews so concurrent sub-agent activity cannot flood the event bus.
fn cap_activity_preview(s: &str) -> String {
    const MAX: usize = 160;
    leveler_core::truncate_head_bytes(s.trim(), MAX, "…")
}

/// Wall time held back from a child so the parent can still settle.
///
/// Settlement is not free: the parent folds the child's result into its
/// ledger and writes the outcome. A child
/// granted the parent's entire remainder leaves none of that, and the run ends
/// on a deadline rather than on a decision.
pub(crate) const CHILD_SETTLEMENT_RESERVE: std::time::Duration = std::time::Duration::from_secs(60);

/// Parent wall-clock budget context for refreshing a child's residual duration
/// after it finishes waiting on the concurrency semaphore.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ParentWallBudget {
    pub cap: Option<std::time::Duration>,
    pub epoch_duration_at_start: std::time::Duration,
    pub run_started: std::time::Instant,
}

/// The wall budget a harness-launched reviewer runs under: the task's cap,
/// with the task's elapsed time already counted, so the child is granted the
/// residual (minus the settlement reserve) and never a fresh full cap.
pub(crate) fn reviewer_wall_budget(
    limits: &StepLimits,
    parent_elapsed: std::time::Duration,
) -> ParentWallBudget {
    ParentWallBudget {
        cap: limits.max_duration,
        epoch_duration_at_start: parent_elapsed,
        run_started: std::time::Instant::now(),
    }
}

#[cfg(test)]
mod reviewer_wall_budget_tests {
    use super::reviewer_wall_budget;
    use crate::StepLimits;
    use std::time::Duration;

    /// exp9/c3: a reviewer launched 79 rounds into a run started its clock at
    /// zero and saw the whole cap as its own.
    #[test]
    fn the_reviewer_starts_its_clock_where_the_task_left_it() {
        let limits = StepLimits {
            max_duration: Some(Duration::from_secs(3600)),
            ..StepLimits::default()
        };
        let wall = reviewer_wall_budget(&limits, Duration::from_secs(3000));
        assert_eq!(wall.cap, Some(Duration::from_secs(3600)));
        assert_eq!(wall.epoch_duration_at_start, Duration::from_secs(3000));
    }
}

#[cfg(test)]
mod clarification_question_tests {
    use super::{USER_INPUT_MAX_OPTION_CHARS, parse_user_input_arguments};
    use leveler_execution::{ClarificationQuestion, ClarificationQuestionKind};
    use serde_json::json;

    fn rejected(args: &serde_json::Value) -> super::ArgumentRejection {
        parse_user_input_arguments(args).expect_err("this argument shape must be refused")
    }

    #[test]
    fn legacy_single_shape_keeps_string_options_in_order() {
        let args = json!({"question": "选哪个？", "options": ["  B  ", "A"]});
        let parsed = parse_user_input_arguments(&args).unwrap();
        assert!(parsed.questions.is_empty());
        assert_eq!(parsed.question, "选哪个？");
        assert_eq!(parsed.options, vec!["B".to_string(), "A".to_string()]);
    }

    #[test]
    fn legacy_single_free_text_needs_no_options() {
        let parsed = parse_user_input_arguments(&json!({"question": "你的名字？"})).unwrap();
        assert_eq!(parsed.question, "你的名字？");
        assert!(parsed.options.is_empty());
        assert!(parsed.questions.is_empty());
    }

    #[test]
    fn a_full_question_keeps_its_kind_options_and_limits() {
        let args = json!({
            "questions": [{
                "header": "验证范围",
                "question": "需要跑哪些验证？",
                "kind": "multi",
                "options": ["单元测试", "TUI 测试"],
                "allow_other": true,
                "min_choices": 1,
                "max_choices": 2,
            }],
        });
        assert_eq!(
            parse_user_input_arguments(&args).unwrap().questions,
            vec![ClarificationQuestion {
                header: "验证范围".into(),
                question: "需要跑哪些验证？".into(),
                kind: ClarificationQuestionKind::Multi,
                options: vec!["单元测试".into(), "TUI 测试".into()],
                allow_other: true,
                min_choices: 1,
                max_choices: Some(2),
            }]
        );
    }

    #[test]
    fn multiple_questions_keep_their_own_option_groups() {
        let args = json!({
            "question": "需要你的选择",
            "questions": [
                {"header": "一", "question": "第一问", "kind": "single", "options": ["A", "B"]},
                {"header": "二", "question": "第二问", "kind": "multi", "options": ["C", "D", "E"]},
                {"header": "三", "question": "第三问", "kind": "text"}
            ],
        });
        let parsed = parse_user_input_arguments(&args).unwrap();
        assert_eq!(parsed.question, "需要你的选择");
        assert_eq!(parsed.questions.len(), 3);
        assert_eq!(parsed.questions[0].options, vec!["A", "B"]);
        assert_eq!(parsed.questions[1].options, vec!["C", "D", "E"]);
        assert_eq!(parsed.questions[2].kind, ClarificationQuestionKind::Text);
        assert!(parsed.questions[2].options.is_empty());
    }

    /// A missing kind is the compatibility case: pre-kind callers asked a
    /// choice question and omitted the label. An explicit unknown kind is a
    /// different fact and is refused.
    #[test]
    fn a_missing_kind_reads_as_single_and_unknown_kind_is_refused() {
        let args = json!({"questions": [{"question": "选哪个？", "options": ["A"]}]});
        assert_eq!(
            parse_user_input_arguments(&args).unwrap().questions[0].kind,
            ClarificationQuestionKind::Single
        );
        let error = rejected(&json!({
            "questions": [{"question": "选哪个？", "kind": "checkbox", "options": ["A"]}],
        }));
        assert!(error.message.contains("checkbox"), "{}", error.message);
        assert!(error.message.contains("questions[0]"), "{}", error.message);
    }

    /// The real session shape: the model sent three option objects with a
    /// `question` field instead of plain strings. Dropping all three opened a
    /// question that silently lost the choices the model asked for, and the
    /// diagnostic note later appeared inside the user's answer.
    #[test]
    fn object_options_are_refused_instead_of_silently_removed() {
        let args = json!({
            "questions": [{
                "header": "拉取方式",
                "kind": "single",
                "question": "本地有未提交改动，你希望如何处理？",
                "options": [
                    {"question": "临时 stash 本地改动，快进拉取后再恢复？"},
                    {"question": "先提交本地改动，再 pull 远端？"},
                    {"question": "放弃本地未提交改动，直接快进？"}
                ]
            }],
        });
        let rejection = rejected(&args);
        assert!(
            rejection.message.contains("questions[0].options[0]"),
            "{rejection:?}"
        );
        assert!(
            rejection.message.contains("must be a string"),
            "{rejection:?}"
        );
        assert!(
            rejection.message.contains("nothing was asked"),
            "{rejection:?}"
        );
        assert_eq!(rejection.error_kind, "invalid_option_type");
        assert_eq!(rejection.question_index, Some(0));
        assert_eq!(rejection.rejected_fields, 3);
        assert!(
            !rejection.message.contains("were adjusted") && !rejection.message.contains("Note:"),
            "the refusal must be a tool error, not a user-facing diagnostic: {rejection:?}"
        );
    }

    /// A formal object option shape is still outside the authoritative string
    /// contract. Refuse it with the field path rather than coercing it.
    #[test]
    fn label_value_object_option_is_refused_with_its_field_path() {
        let args = json!({
            "question": "Merge or cancel?",
            "options": [
                {"label": "Merge", "value": "merge"},
                {"label": "Cancel", "value": "cancel"}
            ]
        });
        let rejection = rejected(&args);
        assert!(rejection.message.contains("options[0]"), "{rejection:?}");
        assert!(
            rejection.message.contains("must be a string"),
            "{rejection:?}"
        );
        assert_eq!(rejection.rejected_fields, 2);
    }

    /// A single/multi choice with no options would silently become a text
    /// question in the client. That changes what the model asked for.
    #[test]
    fn choice_question_without_options_is_refused() {
        for args in [
            json!({"questions": [{"question": "选哪个？", "kind": "single"}]}),
            json!({"questions": [{"question": "选哪些？", "kind": "multi", "options": []}]}),
        ] {
            let rejection = rejected(&args);
            assert!(rejection.message.contains("options"), "{rejection:?}");
            assert!(
                rejection.message.contains("nothing was asked"),
                "{rejection:?}"
            );
        }
    }

    /// The schema declares `additionalProperties: false`; an unknown field
    /// that could change the interaction must not be silently ignored.
    #[test]
    fn unknown_fields_are_refused_at_both_levels() {
        let error = rejected(&json!({
            "questions": [{
                "question": "选哪个？",
                "kind": "single",
                "options": ["A", "B"],
                "multi_select": true
            }],
        }));
        assert!(error.message.contains("multi_select"), "{}", error.message);
        let root = rejected(&json!({
            "question": "选哪个？",
            "options": ["A", "B"],
            "extra": true
        }));
        assert!(root.message.contains("`extra`"), "{}", root.message);
        assert_eq!(root.error_kind, "unknown_field");
    }

    #[test]
    fn missing_or_wrong_typed_fields_are_refused() {
        for args in [
            json!({"questions": [{"question": "选哪个？", "kind": "single", "options": ["A"], "header": 7}]}),
            json!({"questions": [{"question": "选哪个？", "kind": "single", "options": ["A"], "allow_other": "yes"}]}),
            json!({"questions": [{"question": "选哪个？", "kind": "single", "options": ["A"], "min_choices": "one"}]}),
            json!({"questions": [{"question": "选哪个？", "kind": "single", "options": ["A"], "max_choices": -1}]}),
            json!({"questions": [{"question": 7, "kind": "single", "options": ["A"]}]}),
            json!({"questions": [{"kind": "single", "options": ["A"]}]}),
            json!({"questions": [{"question": "选哪个？", "kind": "text", "options": ["A"]}]}),
            json!({"questions": [{"question": "选哪个？", "kind": "multi", "options": ["A", "B"], "min_choices": 2, "max_choices": 1}]}),
            json!({"questions": ["not an object"]}),
            json!({"questions": [{"question": "选哪个？", "kind": "single", "options": "A,B"}]}),
        ] {
            let rejection = rejected(&args);
            assert!(
                rejection.message.starts_with("request_user_input:"),
                "{rejection:?}"
            );
            assert!(
                rejection.message.contains("nothing was asked"),
                "{rejection:?}"
            );
        }
    }

    #[test]
    fn blank_duplicate_and_oversized_options_are_refused() {
        let blank = rejected(&json!({
            "questions": [{"question": "选哪个？", "kind": "single", "options": ["A", "", "B"]}],
        }));
        assert!(blank.message.contains("options[1]"), "{}", blank.message);

        let duplicate = rejected(&json!({
            "questions": [{"question": "选哪个？", "kind": "single", "options": ["A", " A ", "B"]}],
        }));
        assert!(
            duplicate
                .message
                .contains("duplicates questions[0].options[0]"),
            "{}",
            duplicate.message
        );

        let long = "x".repeat(USER_INPUT_MAX_OPTION_CHARS + 1);
        let oversized = rejected(&json!({
            "questions": [{"question": "选哪个？", "kind": "single", "options": ["A", long]}],
        }));
        assert!(
            oversized.message.contains("exceeds"),
            "{}",
            oversized.message
        );
    }

    /// Nothing usable is a refusal, not an empty interaction. Each shape names
    /// the field so the model can repair it without guessing.
    #[test]
    fn unusable_shapes_are_refused_with_nothing_asked() {
        for args in [
            json!({}),
            json!({"questions": "two"}),
            json!({"questions": []}),
            json!({"questions": [1, 2]}),
            json!({"questions": [{"kind": "text"}]}),
            json!([]),
        ] {
            let rejection = rejected(&args);
            assert!(
                rejection.message.contains("request_user_input"),
                "the refusal names the tool: {rejection:?}"
            );
            assert!(
                rejection.message.contains("nothing was asked"),
                "{rejection:?}"
            );
        }
    }

    /// One invalid item refuses the whole interaction: the user never sees a
    /// subset of the questions the model thought it asked.
    #[test]
    fn one_invalid_item_refuses_the_whole_call() {
        let rejection = rejected(&json!({
            "questions": [
                {"question": "保留吗？", "kind": "single", "options": ["是", "否"]},
                {"kind": "text"}
            ],
        }));
        assert!(rejection.message.contains("questions[1]"), "{rejection:?}");
        assert!(
            rejection.message.contains("nothing was asked"),
            "{rejection:?}"
        );
    }
}
