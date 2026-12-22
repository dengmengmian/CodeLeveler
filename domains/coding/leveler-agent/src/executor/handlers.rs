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
use crate::sub_agent::{AgentRole, ChildResult};

/// Read the structured `questions` array of a `request_user_input` call.
///
/// The tool input is model-authored. A question that names neither a prompt
/// nor options cannot be shown; it is collected as a dropped item so the model
/// is told, never silently discarded. A call with nothing usable at all is a
/// refusal: opening an empty interaction would ask the person a blank tab.
fn parse_clarification_questions(arguments: &serde_json::Value) -> Result<ParsedQuestions, String> {
    let Some(raw) = arguments.get("questions") else {
        return Ok(ParsedQuestions::default());
    };
    let Some(items) = raw.as_array() else {
        return Err(
            "request_user_input: `questions` must be an array of question objects — nothing was \
             asked."
                .to_string(),
        );
    };
    if items.is_empty() {
        return Err(
            "request_user_input: `questions` was an empty array — nothing was asked. Provide at \
             least one question, or use the top-level `question` field."
                .to_string(),
        );
    }
    if items.len() > 16 {
        return Err(format!(
            "request_user_input: `questions` carries {} items; at most 16 can be asked in one \
             interaction — nothing was asked.",
            items.len()
        ));
    }
    let mut parsed = ParsedQuestions::default();
    for (index, item) in items.iter().enumerate() {
        let Some(object) = item.as_object() else {
            parsed
                .dropped
                .push(format!("questions[{index}] is not an object"));
            continue;
        };
        let question = object
            .get("question")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        // A present-but-malformed options value is not "no options": falling
        // back to free text would silently change the interaction the model
        // asked for.
        let options_value = object.get("options");
        if options_value.is_some_and(|value| !value.is_array()) {
            parsed.dropped.push(format!(
                "questions[{index}] has an `options` value that is not an array"
            ));
            continue;
        }
        let mut malformed_options = 0usize;
        let options: Vec<String> = options_value
            .and_then(|value| value.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| match item.as_str() {
                        Some(text) => {
                            let text = text.trim();
                            (!text.is_empty()).then(|| text.to_string())
                        }
                        None => {
                            malformed_options += 1;
                            None
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        if malformed_options > 0 {
            parsed.adjusted.push(format!(
                "questions[{index}] had {malformed_options} non-string option(s) removed"
            ));
        }
        if question.is_empty() && options.is_empty() {
            parsed.dropped.push(format!(
                "questions[{index}] has neither a non-empty `question` nor any `options`"
            ));
            continue;
        }
        // A missing kind is the compatibility case (single). An explicit but
        // unknown kind is not: defaulting it would change the interaction.
        let kind = match object.get("kind").and_then(|v| v.as_str()) {
            None => ClarificationQuestionKind::Single,
            Some("single") => ClarificationQuestionKind::Single,
            Some("multi") => ClarificationQuestionKind::Multi,
            Some("text") => ClarificationQuestionKind::Text,
            Some(other) => {
                parsed.dropped.push(format!(
                    "questions[{index}] has unknown kind {other:?} (expected single, multi or text)"
                ));
                continue;
            }
        };
        let min_choices = object
            .get("min_choices")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            .min(u32::MAX as u64) as u32;
        let max_choices = object
            .get("max_choices")
            .and_then(|v| v.as_u64())
            .map(|n| n.min(u32::MAX as u64) as u32);
        parsed.questions.push(ClarificationQuestion {
            header: object
                .get("header")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string(),
            question,
            kind,
            options,
            allow_other: object
                .get("allow_other")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            min_choices,
            max_choices,
        });
    }
    if parsed.questions.is_empty() {
        return Err(format!(
            "request_user_input: none of the {} question item(s) was usable — nothing was asked. {}",
            items.len(),
            parsed.dropped.join("; ")
        ));
    }
    Ok(parsed)
}

/// What one `questions` array yielded, including the items that could not be
/// shown. The caller reports the dropped items in the tool result so the model
/// can correct or repeat them.
#[derive(Debug, Default)]
struct ParsedQuestions {
    questions: Vec<ClarificationQuestion>,
    dropped: Vec<String>,
    adjusted: Vec<String>,
}

impl ParsedQuestions {
    /// A model-facing note naming every item that was not shown and every
    /// field that had to be repaired. `None` when every item was usable as
    /// sent.
    fn dropped_note(&self) -> Option<String> {
        if self.dropped.is_empty() && self.adjusted.is_empty() {
            return None;
        }
        let mut note = String::new();
        if !self.dropped.is_empty() {
            note.push_str(&format!(
                "Note: {} question item(s) were NOT shown to the user: {}. If one of them was \
                 essential, ask it again with non-empty `question`/`kind` fields.",
                self.dropped.len(),
                self.dropped.join("; ")
            ));
        }
        if !self.adjusted.is_empty() {
            if !note.is_empty() {
                note.push(' ');
            }
            note.push_str(&format!(
                "Note: {} question field(s) were adjusted: {}.",
                self.adjusted.len(),
                self.adjusted.join("; ")
            ));
        }
        Some(note)
    }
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
        let mut question = call
            .arguments
            .get("question")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let options: Vec<String> = call
            .arguments
            .get("options")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let questions = match parse_clarification_questions(&call.arguments) {
            Ok(parsed) => parsed,
            Err(message) => {
                return Ok(AskUserReply {
                    content: message,
                    answer: None,
                    images: Vec::new(),
                    is_error: true,
                });
            }
        };
        if question.is_empty() && options.is_empty() && questions.questions.is_empty() {
            return Ok(AskUserReply {
                content: "request_user_input needs a non-empty `question`, `options`, or a usable \
                          `questions` item — nothing was asked."
                    .to_string(),
                answer: None,
                images: Vec::new(),
                is_error: true,
            });
        }
        let dropped_note = questions.dropped_note();
        let questions = questions.questions;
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
            id: ClarificationId::generate(),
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
                // result.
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
            crate::executor::ClarifyOutcome::Answered(_) | crate::executor::ClarifyOutcome::Skipped => {
                // One spelling of the skip note, shared with the durable
                // recovery path that replays it.
                (
                    leveler_execution::SKIPPED_NOTE.to_string(),
                    None,
                    Vec::new(),
                )
            }
            crate::executor::ClarifyOutcome::Unattended => (
                "No user is available to answer in this unattended run — this is NOT a user reply. \
                 Continue only if the task can be completed without this information; otherwise \
                 finish what is safely possible and state explicitly what is missing instead of guessing."
                    .to_string(),
                None,
                Vec::new(),
            ),
            crate::executor::ClarifyOutcome::TimedOut => (
                "The user did not respond in time — this is NOT a user reply. Continue only if the \
                 task can proceed without the answer; otherwise state explicitly what is missing."
                    .to_string(),
                None,
                Vec::new(),
            ),
            crate::executor::ClarifyOutcome::Cancelled => return Err(AgentError::Cancelled),
        };
        let content = match dropped_note {
            Some(note) => format!("{content}\n\n{note}"),
            None => content,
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
    use super::parse_clarification_questions;
    use leveler_execution::{ClarificationQuestion, ClarificationQuestionKind};
    use serde_json::json;

    #[test]
    fn no_questions_key_is_the_legacy_single_question_shape() {
        let args = json!({"question": "选哪个？", "options": ["A", "B"]});
        let parsed = parse_clarification_questions(&args).unwrap();
        assert!(parsed.questions.is_empty());
        assert!(parsed.dropped.is_empty());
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
            parse_clarification_questions(&args).unwrap().questions,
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

    /// A missing kind is the compatibility case: the model asked a choice
    /// question and omitted the label, so it reads as single. An explicit but
    /// unknown kind is not the same fact — mapping `checkbox` to single would
    /// silently change the interaction the model asked for.
    #[test]
    fn a_missing_kind_reads_as_single() {
        let args = json!({"questions": [{"question": "选哪个？", "options": ["A"]}]});
        let parsed = parse_clarification_questions(&args).unwrap();
        assert_eq!(parsed.questions[0].kind, ClarificationQuestionKind::Single);
    }

    #[test]
    fn an_unknown_kind_is_dropped_with_a_visible_note() {
        let args = json!({
            "questions": [{"question": "选哪个？", "kind": "checkbox", "options": ["A"]}],
        });
        let error = parse_clarification_questions(&args)
            .expect_err("an unusable item must be refused, not asked");
        assert!(error.contains("checkbox"), "{error}");
        assert!(error.contains("questions[0]"), "{error}");
        assert!(error.contains("nothing was asked"), "{error}");
    }

    /// A malformed options value is not "no options": the user would silently
    /// receive a free-text tab where the model asked for choices.
    #[test]
    fn a_non_array_options_value_is_dropped_with_a_visible_note() {
        let args = json!({
            "questions": [
                {"question": "选哪个？", "kind": "single", "options": "A,B"},
                {"question": "保留吗？", "kind": "single", "options": ["是", "否"]},
            ],
        });
        let parsed = parse_clarification_questions(&args).unwrap();
        assert_eq!(parsed.questions.len(), 1);
        assert_eq!(parsed.questions[0].question, "保留吗？");
        let note = parsed.dropped_note().expect("the drop is reported");
        assert!(note.contains("questions[0]"), "{note}");
        assert!(note.contains("options"), "{note}");
    }

    /// A non-string option cannot be shown. It is removed visibly; the usable
    /// choices stay, so one malformed entry does not discard the question.
    #[test]
    fn a_non_string_option_is_reported_while_valid_choices_stay() {
        let args = json!({
            "questions": [{"question": "选哪个？", "kind": "single", "options": ["A", 7, "B"]}],
        });
        let parsed = parse_clarification_questions(&args).unwrap();
        assert_eq!(
            parsed.questions[0].options,
            vec!["A".to_string(), "B".to_string()]
        );
        let note = parsed.dropped_note().expect("the removal is reported");
        assert!(note.contains("option"), "{note}");
        assert!(note.contains("questions[0]"), "{note}");
    }

    /// A question with neither a prompt nor options is not shown, but the
    /// model is told which item was dropped. Silence is the defect; an empty
    /// tab is the other failure this avoids.
    #[test]
    fn an_empty_question_is_dropped_with_a_visible_note() {
        let args = json!({
            "questions": [
                {"header": "空", "kind": "single"},
                {"header": "真", "question": "有内容吗？", "kind": "text"},
            ],
        });
        let parsed = parse_clarification_questions(&args).unwrap();
        assert_eq!(parsed.questions.len(), 1);
        assert_eq!(parsed.questions[0].header, "真");
        let note = parsed.dropped_note().expect("the drop is reported");
        assert!(note.contains("questions[0]"), "{note}");
        assert!(note.contains("NOT shown"), "{note}");
    }

    /// Options are model-authored: blank entries are not choices.
    #[test]
    fn blank_options_are_dropped_and_trimmed() {
        let args = json!({
            "questions": [{"question": "选哪个？", "options": ["  A  ", "", "   ", "B"]}],
        });
        assert_eq!(
            parse_clarification_questions(&args).unwrap().questions[0].options,
            vec!["A".to_string(), "B".to_string()]
        );
    }

    /// Nothing usable is a refusal, not an empty interaction. Each shape names
    /// the field so the model can repair it without guessing.
    #[test]
    fn a_questions_value_with_nothing_usable_is_refused() {
        for args in [
            json!({"questions": "two"}),
            json!({"questions": []}),
            json!({"questions": [1, 2]}),
            json!({"questions": [{"kind": "text"}]}),
        ] {
            let error = parse_clarification_questions(&args)
                .expect_err("an unusable questions value must be refused");
            assert!(
                error.contains("request_user_input"),
                "the refusal names the tool: {error}"
            );
            assert!(error.contains("nothing was asked"), "{error}");
        }
    }

    /// A single malformed item among valid ones is reported, not fatal: the
    /// user can still answer the usable questions, and the model learns what
    /// was left out.
    #[test]
    fn a_partial_drop_keeps_the_usable_questions() {
        let args = json!({
            "questions": [
                {"question": "保留吗？", "kind": "single", "options": ["是", "否"]},
                {"kind": "text"},
            ],
        });
        let parsed = parse_clarification_questions(&args).unwrap();
        assert_eq!(parsed.questions.len(), 1);
        assert_eq!(parsed.dropped.len(), 1);
        assert!(parsed.dropped[0].contains("questions[1]"));
    }
}
