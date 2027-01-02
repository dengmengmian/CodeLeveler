use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
#[cfg(test)]
use tokio::sync::broadcast;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use leveler_agent::{ClarificationQuestionKind, ClarificationRequest, Clarifier, ClarifyOutcome};
use leveler_coding_grants::{Capability, GrantBinding, ResourceIdentity};
use leveler_core::{ApprovalId, ClarificationId, SessionId, TurnId};
use leveler_execution::{ApprovalDecision, ApprovalOutcome, ApprovalRequest, Approver, RiskLevel};

use leveler_client_protocol::bot::{BotInteractionKind, BotInteractionState};
use leveler_client_protocol::{
    ClientError, CommandSource, RuntimeEvent, UiApprovalRequest, UiClarificationQuestion,
    UiClarificationRequest,
};

/// How often a parked question or approval checks that somebody is still
/// there to answer it.
///
/// A deadline was the wrong shape: it denied commands and skipped questions
/// after five minutes, punishing the person who went to read the code the
/// prompt is about. What actually ends the wait is nobody being left to
/// answer — an approval only has the safe refusal to fall back to. A question
/// has a durable pending state, so a missing client never ends it.
#[cfg(not(test))]
fn control_liveness_tick() -> std::time::Duration {
    std::time::Duration::from_secs(10)
}

#[cfg(test)]
fn control_liveness_tick() -> std::time::Duration {
    std::time::Duration::from_millis(10)
}

/// Pending approvals keyed by id: the approver parks a oneshot sender here and
/// the client resolves it when the UI answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingBinding {
    pub(crate) session_id: SessionId,
    pub(crate) turn_id: Option<TurnId>,
    pub(crate) tool: String,
    pub(crate) tool_call_id: String,
    pub(crate) action_fingerprint: String,
}

impl PendingBinding {
    fn for_approval(session_id: SessionId, request: &ApprovalRequest) -> Self {
        Self {
            session_id,
            turn_id: request.turn_id.clone(),
            tool: request.tool.clone(),
            tool_call_id: request.call_id.clone(),
            action_fingerprint: request.action_fingerprint.clone(),
        }
    }

    fn for_clarification(session_id: SessionId, request: &ClarificationRequest) -> Self {
        Self {
            session_id,
            turn_id: request.turn_id.clone(),
            tool: request.tool.clone(),
            tool_call_id: request.call_id.clone(),
            action_fingerprint: request.action_fingerprint.clone(),
        }
    }
}

/// Host-owned durable projection for Bot sessions' pending interactions.
///
/// Recording is observability, not authority: the Runtime's live waiter still
/// decides. A failure to record is logged by the implementation and never
/// fabricates an approval or rejection.
pub(crate) trait InteractionRecorder: Send + Sync {
    fn record_pending(
        &self,
        session_id: &SessionId,
        kind: BotInteractionKind,
        request_id: &str,
        tool: Option<&str>,
        summary: &str,
    );
    fn record_resolved(
        &self,
        session_id: &SessionId,
        kind: BotInteractionKind,
        request_id: &str,
        state: BotInteractionState,
    );
}

pub(crate) struct PendingApproval {
    pub(crate) binding: PendingBinding,
    pub(crate) request: UiApprovalRequest,
    pub(crate) reply: oneshot::Sender<PendingReply>,
}

/// What a parked approval waiter is told.
///
/// `Superseded` is not a decision: the permission profile changed while the
/// question was open, so the caller must re-resolve under the profile now in
/// force instead of granting or refusing. It never persists a grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PendingReply {
    Decided(ApprovalDecision),
    Superseded,
}

pub(crate) type PendingApprovals = Arc<Mutex<HashMap<ApprovalId, PendingApproval>>>;

/// Pending clarifications keyed by id (spec §35).
pub(crate) struct PendingClarification {
    pub(crate) binding: PendingBinding,
    pub(crate) request: UiClarificationRequest,
    pub(crate) reply: oneshot::Sender<leveler_execution::ClarificationReply>,
}
pub(crate) type PendingClarifications = Arc<Mutex<HashMap<ClarificationId, PendingClarification>>>;

/// The awaiting future owns the waiter lifetime. Outer cancellation may drop
/// that future before its select branch runs, so cleanup must happen on Drop.
enum PendingWaiterGuard {
    Approval {
        pending: PendingApprovals,
        events: crate::event_bridge::RuntimeEventSender,
        id: ApprovalId,
        session_id: SessionId,
        recorder: Option<Arc<dyn InteractionRecorder>>,
    },
    Clarification {
        pending: PendingClarifications,
        events: crate::event_bridge::RuntimeEventSender,
        id: ClarificationId,
        session_id: SessionId,
        recorder: Option<Arc<dyn InteractionRecorder>>,
    },
}
impl Drop for PendingWaiterGuard {
    fn drop(&mut self) {
        match self {
            Self::Approval {
                pending,
                events,
                id,
                session_id,
                recorder,
            } => {
                pending.lock().unwrap().remove(id);
                if let Some(recorder) = recorder {
                    recorder.record_resolved(
                        session_id,
                        BotInteractionKind::Approval,
                        id.as_str(),
                        BotInteractionState::Cancelled,
                    );
                }
                let _ = events.send(RuntimeEvent::ApprovalResolved { id: id.clone() });
            }
            Self::Clarification {
                pending,
                events,
                id,
                session_id,
                recorder,
            } => {
                pending.lock().unwrap().remove(id);
                if let Some(recorder) = recorder {
                    recorder.record_resolved(
                        session_id,
                        BotInteractionKind::Clarification,
                        id.as_str(),
                        BotInteractionState::Cancelled,
                    );
                }
                let _ = events.send(RuntimeEvent::ClarificationResolved { id: id.clone() });
            }
        }
    }
}

/// Resolve an approval only from the session that owns the waiter.
///
/// The request id alone is not authority: it is an identity that many
/// clients of one runtime can observe. The binding check and the removal
/// happen under one lock, so a concurrent decision for another session
/// cannot inspect a waiter this call is about to consume.
/// Whether `decision` is an offered answer to `request` from `source`.
///
/// The runtime is the authority for this check, not the client UI or the HTTP
/// adapter. Human-only consent is offered only as once-or-deny and can be
/// answered only from a trusted local interactive surface; service tokens,
/// remote transports and automated clients cannot impersonate the person.
pub(crate) fn approval_decision_allowed(
    request: &UiApprovalRequest,
    decision: ApprovalDecision,
    source: CommandSource,
) -> Result<(), String> {
    if request.requires_human_consent {
        if !source.allows_human_consent() {
            return Err(
                "human-only consent requires a trusted local interactive surface".to_string(),
            );
        }
        return match decision {
            ApprovalDecision::ApproveOnce | ApprovalDecision::Deny => Ok(()),
            ApprovalDecision::ApproveSession
            | ApprovalDecision::ApproveProject
            | ApprovalDecision::ApproveAlways => {
                Err("human-only consent offers only once or deny".to_string())
            }
        };
    }
    match decision {
        ApprovalDecision::ApproveOnce
        | ApprovalDecision::ApproveSession
        | ApprovalDecision::Deny => Ok(()),
        ApprovalDecision::ApproveProject => {
            if request.project_available() {
                Ok(())
            } else {
                Err("project approval is not available for this request".to_string())
            }
        }
        ApprovalDecision::ApproveAlways => {
            if request.always_persists {
                Ok(())
            } else {
                Err("standing approval is not available for this request".to_string())
            }
        }
    }
}

/// Resolve an in-process approval waiter from a trusted local surface.
pub(crate) fn resolve_approval_for_session(
    pending: &PendingApprovals,
    request_id: &ApprovalId,
    decision: ApprovalDecision,
    session_id: &SessionId,
) -> Result<(), ClientError> {
    resolve_approval_for_session_from(
        pending,
        request_id,
        decision,
        session_id,
        CommandSource::TrustedLocalInteractive,
    )
}

pub(crate) fn resolve_approval_for_session_from(
    pending: &PendingApprovals,
    request_id: &ApprovalId,
    decision: ApprovalDecision,
    session_id: &SessionId,
    source: CommandSource,
) -> Result<(), ClientError> {
    let request = {
        let mut map = pending.lock().unwrap();
        match map.get(request_id) {
            Some(entry) if &entry.binding.session_id == session_id => {}
            Some(_) => {
                // Do not name the owner: a caller that guessed a request id
                // from another session learns only that it is not theirs.
                return Err(ClientError::Runtime(
                    "approval does not belong to this session".to_string(),
                ));
            }
            None => {
                return Err(ClientError::Runtime(
                    "pending approval not found or already resolved".to_string(),
                ));
            }
        }
        let entry = map.get(request_id).expect("checked above");
        approval_decision_allowed(&entry.request, decision, source)
            .map_err(ClientError::Runtime)?;
        map.remove(request_id).expect("checked above")
    };
    request
        .reply
        .send(PendingReply::Decided(decision))
        .map_err(|_| {
            ClientError::Runtime("pending approval is no longer waiting for a response".to_string())
        })
}

/// Void every parked permission approval belonging to `session_id`.
///
/// This is what a permission-profile change means for a question already
/// waiting: the question's premise is gone. The waiter is woken with
/// [`PendingReply::Superseded`] so the tool call is re-resolved under the new
/// profile — on Full that is `Allow` — instead of being answered under a mode
/// the user has left. Returns how many waiters were superseded.
///
/// Clarifications are deliberately untouched: `request_user_input` is not a
/// permission approval, and Full does not take away the model's ability to ask
/// the user a question.
pub(crate) fn supersede_pending_approvals(
    pending: &PendingApprovals,
    session_id: &SessionId,
) -> usize {
    // Collect first, send after releasing the lock: `send` wakes the waiter,
    // whose `PendingWaiterGuard::drop` takes the same lock.
    let mut superseded = Vec::new();
    {
        let mut map = pending.lock().unwrap();
        let ids: Vec<ApprovalId> = map
            .iter()
            .filter(|(_, entry)| entry.binding.session_id == *session_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            if let Some(entry) = map.remove(&id) {
                superseded.push(entry);
            }
        }
    }
    let count = superseded.len();
    for entry in superseded {
        // A closed receiver means the waiter already ended; nothing to wake.
        let _ = entry.reply.send(PendingReply::Superseded);
    }
    count
}

pub(crate) fn resolve_clarification(
    pending: &PendingClarifications,
    request_id: &ClarificationId,
    answer: leveler_execution::ClarificationReply,
) -> Result<(), ClientError> {
    let request = pending.lock().unwrap().remove(request_id).ok_or_else(|| {
        ClientError::Runtime("pending clarification not found or already resolved".to_string())
    })?;
    request.reply.send(answer).map_err(|_| {
        ClientError::Runtime(
            "pending clarification is no longer waiting for a response".to_string(),
        )
    })
}

pub(crate) fn validate_pending_session(
    envelope_session: &SessionId,
    pending_session: Option<SessionId>,
) -> Result<(), ClientError> {
    let target = pending_session.ok_or_else(|| {
        ClientError::Runtime("pending request not found or already resolved".to_string())
    })?;
    if &target != envelope_session {
        return Err(ClientError::Runtime(format!(
            "envelope/pending-request session mismatch: envelope targets {}, request belongs to {}",
            envelope_session.as_str(),
            target.as_str()
        )));
    }
    Ok(())
}

/// A [`Clarifier`] that asks the UI over the protocol and awaits the answer.
pub(crate) struct ChannelClarifier {
    pub(crate) events: crate::event_bridge::RuntimeEventSender,
    pub(crate) pending: PendingClarifications,
    /// The current turn's cancel token, so a pending question is released (with
    /// the safe default) when the turn is cancelled instead of hanging forever.
    pub(crate) cancel: CancellationToken,
    pub(crate) session_id: SessionId,
    /// Durable Bot interaction projection; `None` for ordinary Chat.
    pub(crate) recorder: Option<Arc<dyn InteractionRecorder>>,
}

/// Build the UI shape of a clarification from its durable fields.
///
/// One conversion for the live ask and for the snapshot restored from the
/// event log, so a question re-read after a restart is identical to the one
/// first shown — same id, wording, options and multi-question kinds.
pub(crate) fn ui_clarification_request(
    id: ClarificationId,
    question: String,
    options: Vec<String>,
    questions: &[leveler_execution::ClarificationQuestion],
) -> UiClarificationRequest {
    UiClarificationRequest {
        id,
        question,
        options,
        questions: questions
            .iter()
            .map(|q| UiClarificationQuestion {
                header: q.header.clone(),
                question: q.question.clone(),
                kind: match q.kind {
                    ClarificationQuestionKind::Single => {
                        leveler_client_protocol::ClarificationQuestionKind::Single
                    }
                    ClarificationQuestionKind::Multi => {
                        leveler_client_protocol::ClarificationQuestionKind::Multi
                    }
                    ClarificationQuestionKind::Text => {
                        leveler_client_protocol::ClarificationQuestionKind::Text
                    }
                },
                options: q.options.clone(),
                allow_other: q.allow_other,
                min_choices: q.min_choices,
                max_choices: q.max_choices,
            })
            .collect(),
    }
}

#[async_trait]
impl Clarifier for ChannelClarifier {
    fn has_human(&self) -> bool {
        // The interactive runtime attaches this clarifier because a UI client
        // is the intended answerer. A client that is only restarting does not
        // turn the run into a headless one: the request is durable, the
        // snapshot restores it on reconnect, and it stays pending until a
        // person answers or the turn is cancelled.
        true
    }

    async fn clarify(&self, request: &ClarificationRequest) -> ClarifyOutcome {
        let ui = ui_clarification_request(
            request.id.clone(),
            request.question.clone(),
            request.options.clone(),
            &request.questions,
        );
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(
            request.id.clone(),
            PendingClarification {
                binding: PendingBinding::for_clarification(self.session_id.clone(), request),
                request: ui.clone(),
                reply: tx,
            },
        );
        if let Some(recorder) = &self.recorder {
            recorder.record_pending(
                &self.session_id,
                BotInteractionKind::Clarification,
                request.id.as_str(),
                Some(request.tool.as_str()),
                &ui.question,
            );
        }
        let _waiter = PendingWaiterGuard::Clarification {
            pending: self.pending.clone(),
            events: self.events.clone(),
            id: request.id.clone(),
            session_id: self.session_id.clone(),
            recorder: self.recorder.clone(),
        };
        // A delivery failure means no client is attached right now — not that
        // the user declined to answer. The request is already durable, the
        // waiter stays parked, and a client that attaches later restores the
        // question from the snapshot and answers this same waiter.
        let _ = self
            .events
            .send(RuntimeEvent::ClarificationRequested { request: ui });
        // A question ends only on a real decision or a cancelled turn. Client
        // disconnects, daemon restarts and long silences are gaps in the
        // realtime channel; they never settle the request.
        let mut rx = rx;
        let outcome = tokio::select! {
            answer = &mut rx => match answer {
                // An empty reply with no pictures is the user's explicit
                // skip (Esc / empty submit). Pictures alone are a real answer.
                Ok(reply) if !reply.has_content() => ClarifyOutcome::Skipped,
                Ok(reply) => ClarifyOutcome::Answered(reply),
                // The waiter was removed without an answer; nobody can answer
                // it any more. Never a fabricated empty reply.
                Err(_) => ClarifyOutcome::Unattended,
            },
            _ = self.cancel.cancelled() => ClarifyOutcome::Cancelled,
        };
        if let Some(recorder) = &self.recorder {
            let state = match &outcome {
                ClarifyOutcome::Answered(_) => BotInteractionState::Answered,
                ClarifyOutcome::Skipped => BotInteractionState::Skipped,
                ClarifyOutcome::Cancelled
                | ClarifyOutcome::Unattended
                | ClarifyOutcome::TimedOut => BotInteractionState::Cancelled,
            };
            recorder.record_resolved(
                &self.session_id,
                BotInteractionKind::Clarification,
                request.id.as_str(),
                state,
            );
        }
        outcome
    }
}

/// An [`Approver`] that asks the UI over the protocol and awaits the answer.
pub(crate) struct ChannelApprover {
    pub(crate) events: crate::event_bridge::RuntimeEventSender,
    pub(crate) pending: PendingApprovals,
    /// The current turn's cancel token, so a pending approval is released (as a
    /// Deny) when the turn is cancelled instead of hanging the blocking thread.
    pub(crate) cancel: CancellationToken,
    pub(crate) session_id: SessionId,
    /// Durable Bot interaction projection; `None` for ordinary Chat.
    pub(crate) recorder: Option<Arc<dyn InteractionRecorder>>,
    /// A Bot approval remains parked while no client is attached: a person can
    /// reconnect and answer the same live request. Ordinary Chat keeps the
    /// existing no-receiver safe-deny policy.
    pub(crate) wait_without_clients: bool,
}

#[async_trait]
impl Approver for ChannelApprover {
    async fn decide(&self, request: &ApprovalRequest) -> ApprovalDecision {
        // A superseded question is not a decision. The only callers left on this
        // plain entry point are ones without a re-resolution loop, so treat it
        // as the safe refusal rather than inventing a grant.
        match self.decide_or_supersede(request).await {
            ApprovalOutcome::Decided(decision) => decision,
            ApprovalOutcome::Superseded => ApprovalDecision::Deny,
        }
    }

    async fn decide_or_supersede(&self, request: &ApprovalRequest) -> ApprovalOutcome {
        let mut ui = ui_approval_request(request);
        if self.recorder.is_some() {
            // A Bot's tool approval is human-only consent for this exact
            // action: only a trusted local interactive surface may answer,
            // and only Once or Deny can widen nothing for later calls.
            ui.requires_human_consent = true;
        }
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(
            request.id.clone(),
            PendingApproval {
                binding: PendingBinding::for_approval(self.session_id.clone(), request),
                request: ui.clone(),
                reply: tx,
            },
        );
        if let Some(recorder) = &self.recorder {
            recorder.record_pending(
                &self.session_id,
                BotInteractionKind::Approval,
                request.id.as_str(),
                Some(request.tool.as_str()),
                &ui.summary,
            );
        }
        let _waiter = PendingWaiterGuard::Approval {
            pending: self.pending.clone(),
            events: self.events.clone(),
            id: request.id.clone(),
            session_id: self.session_id.clone(),
            recorder: self.recorder.clone(),
        };
        if self
            .events
            .send(RuntimeEvent::ApprovalRequested { request: ui })
            .is_err()
            && !self.wait_without_clients
        {
            self.pending.lock().unwrap().remove(&request.id);
            if let Some(recorder) = &self.recorder {
                recorder.record_resolved(
                    &self.session_id,
                    BotInteractionKind::Approval,
                    request.id.as_str(),
                    BotInteractionState::Denied,
                );
            }
            return ApprovalOutcome::Decided(ApprovalDecision::Deny);
        }
        // If the turn is cancelled, or the UI that could answer is gone,
        // default to the safe (Deny) decision instead of waiting forever.
        let mut rx = rx;
        let reply = loop {
            tokio::select! {
                reply = &mut rx => break reply.unwrap_or(PendingReply::Decided(ApprovalDecision::Deny)),
                _ = self.cancel.cancelled() => break PendingReply::Decided(ApprovalDecision::Deny),
                _ = tokio::time::sleep(control_liveness_tick()) => {
                    if !self.wait_without_clients && self.events.receiver_count() == 0 {
                        break PendingReply::Decided(ApprovalDecision::Deny);
                    }
                }
            }
        };
        let (outcome, state) = match reply {
            PendingReply::Decided(decision) => {
                let state = match decision {
                    ApprovalDecision::ApproveOnce
                    | ApprovalDecision::ApproveSession
                    | ApprovalDecision::ApproveProject
                    | ApprovalDecision::ApproveAlways => BotInteractionState::Approved,
                    ApprovalDecision::Deny => BotInteractionState::Denied,
                };
                (ApprovalOutcome::Decided(decision), state)
            }
            PendingReply::Superseded => {
                (ApprovalOutcome::Superseded, BotInteractionState::Cancelled)
            }
        };
        if let Some(recorder) = &self.recorder {
            recorder.record_resolved(
                &self.session_id,
                BotInteractionKind::Approval,
                request.id.as_str(),
                state,
            );
        }
        outcome
    }
}

/// The approval as a client shows it.
fn ui_approval_request(request: &ApprovalRequest) -> UiApprovalRequest {
    UiApprovalRequest {
        grant: request.grant.clone(),
        requires_human_consent: request.requires_human_consent(),
        id: request.id.clone(),
        tool: request.tool.clone(),
        summary: request.description.clone(),
        command: request.command.clone(),
        risks: consent_bullets(request),
        reason_code: request.reason_code.clone(),
        // The call this decision is holding, so the UI can stop painting it
        // as work in progress while it waits on the human.
        call_id: Some(request.call_id.clone()),
        always_persists: request.always_persists(),
    }
}

/// The bullets the approval prompt shows: the action's risk level, the paths
/// it names, and — when the action is bound to resolved resources — what it
/// will do to them.
///
/// This is where an approval stops being engine data and becomes a prompt. A
/// [`Capability`]/[`ResourceIdentity`] pair is an authorization match key: it
/// carries a project hash, a credential incarnation and an object identity,
/// and its names are a policy vocabulary. The bindings stay on the wire for the
/// clients that must decide which options to offer, but no surface renders them
/// — the consequence is projected here, once, instead of in every renderer.
fn consent_bullets(request: &ApprovalRequest) -> Vec<String> {
    let mut bullets = Vec::new();
    match request.risk {
        RiskLevel::Network => bullets.push("将访问网络".to_string()),
        RiskLevel::Destructive => bullets.push("可能造成破坏性变更".to_string()),
        RiskLevel::Privileged => bullets.push("需要提升权限".to_string()),
        RiskLevel::Safe | RiskLevel::WorkspaceWrite => {}
    }
    for path in &request.paths {
        bullets.push(format!("涉及路径 {}", path.display()));
    }
    if let Some(grant) = &request.grant {
        for binding in &grant.bindings {
            // The human-only stop summary already names the terminal and
            // explains the risk. Keep its binding for execution and audit.
            if request.reason_code.as_deref()
                == Some(leveler_execution::approval::USER_TERMINAL_STOP)
                && binding.capability == Capability::BackgroundTaskControl
            {
                continue;
            }
            bullets.extend(effect_lines(binding));
        }
    }
    if request.write_scope_expanded {
        // The approval is about to lift a fence the user may not know exists.
        // Say it in the prompt, not only in the source.
        bullets.push("批准后本次执行不受工作区写入围栏限制（可写入任意路径）".to_string());
    }
    bullets
}

/// One binding as the lines a person reads: what the action does, then the
/// destination when the resource names one a person can recognise.
fn effect_lines(binding: &GrantBinding) -> Vec<String> {
    let described = |verb: &str, detail: &str| format!("{verb} {detail}");
    match (&binding.capability, &binding.resource) {
        // A remote's name is what the command itself uses; its destination is
        // what makes the consequence concrete.
        (Capability::RemoteRead, ResourceIdentity::ConfiguredRemote { remote_name, .. }) => {
            vec![described("读取远端仓库", remote_name)]
        }
        (
            Capability::RemoteMutate,
            ResourceIdentity::ConfiguredRemote {
                remote_name,
                canonical_url,
                ..
            },
        ) => remote_lines("修改远端仓库", remote_name, canonical_url),
        (
            Capability::RemoteForce,
            ResourceIdentity::ConfiguredRemote {
                remote_name,
                canonical_url,
                ..
            },
        ) => remote_lines(
            "强制修改远端仓库（可能覆盖他人提交）",
            remote_name,
            canonical_url,
        ),
        (Capability::FilesystemRead, ResourceIdentity::FilesystemPath { canonical_path, .. }) => {
            vec![described("读取文件", canonical_path)]
        }
        (Capability::FilesystemWrite, ResourceIdentity::FilesystemPath { canonical_path, .. }) => {
            vec![described("写入文件", canonical_path)]
        }
        (Capability::FilesystemDelete, ResourceIdentity::FilesystemPath { canonical_path, .. }) => {
            vec![described("删除文件", canonical_path)]
        }
        (Capability::BackgroundTaskObserve, ResourceIdentity::BackgroundTask { task_id, .. }) => {
            vec![described("观察后台任务", task_id)]
        }
        (Capability::BackgroundTaskControl, ResourceIdentity::BackgroundTask { task_id, .. }) => {
            vec![described("控制后台任务", task_id)]
        }
        (Capability::ExternalProcessControl, ResourceIdentity::ExternalProcess { pid, .. }) => {
            vec![described("控制外部进程", &pid.to_string())]
        }
        // A credential is named by the destination it authenticates to; its
        // incarnation identity is a hash and never part of the prompt.
        (Capability::CredentialUse, ResourceIdentity::Credential { host, .. }) => {
            vec![format!("使用 {host} 的 Git 凭据")]
        }
        (Capability::CredentialRawRead, ResourceIdentity::Credential { host, .. }) => {
            vec![format!("读取 {host} 的凭据原文")]
        }
        (Capability::CredentialRawWrite, ResourceIdentity::Credential { host, .. }) => {
            vec![format!("更换 {host} 的凭据来源")]
        }
        // A repository identity is a hash, so the capability's own wording is
        // the whole line — and the same fallback keeps a pair the engine does
        // not bind today from dropping its consequence.
        (capability, _) => vec![capability_line(*capability).to_string()],
    }
}

fn remote_lines(verb: &str, remote_name: &str, canonical_url: &str) -> Vec<String> {
    let mut lines = vec![format!("{verb} {remote_name}")];
    if let Some(target) = remote_target(canonical_url) {
        lines.push(format!("目标 {target}"));
    }
    lines
}

/// A remote URL as a person reads a destination: host and path, without the
/// scheme, the userinfo or the `.git` suffix. Anything unreadable is shown as
/// it is rather than silently dropped.
fn remote_target(canonical_url: &str) -> Option<String> {
    let trimmed = canonical_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    // `git@host:owner/repo` is the scp form; its colon separates host and path,
    // which only holds when there is no scheme in front of it.
    let (rest, scp_form) = match trimmed.split_once("://") {
        Some((_, rest)) => (rest, false),
        None => (trimmed, true),
    };
    let rest = rest.rsplit_once('@').map_or(rest, |(_, rest)| rest);
    let rest = match rest.split_once(':') {
        Some((host, path)) if scp_form && !host.is_empty() && !host.contains('/') => {
            format!("{host}/{path}")
        }
        _ => rest.to_string(),
    };
    let rest = rest.strip_suffix(".git").unwrap_or(&rest);
    Some(rest.trim_end_matches('/').to_string())
}

/// One capability in the words a person consents to, for a resource that
/// contributes no readable detail.
fn capability_line(capability: Capability) -> &'static str {
    match capability {
        Capability::RepositoryRead => "读取仓库",
        Capability::RepositoryMutate => "修改仓库内容",
        Capability::RepositoryMetadataWrite => "修改仓库元数据（不改变工作区内容）",
        Capability::RepositoryConfigWrite => "修改仓库配置",
        Capability::RepositoryDestroy => "删除仓库或工作区数据",
        Capability::RemoteRead => "读取远端仓库",
        Capability::RemoteMutate => "修改远端仓库",
        Capability::RemoteForce => "强制修改远端仓库",
        Capability::FilesystemRead => "读取文件",
        Capability::FilesystemWrite => "写入文件",
        Capability::FilesystemDelete => "删除文件",
        Capability::BackgroundTaskObserve => "观察后台任务",
        Capability::BackgroundTaskControl => "控制后台任务",
        Capability::ExternalProcessControl => "控制外部进程",
        Capability::CredentialUse => "使用 Git 凭据",
        Capability::CredentialRawRead => "读取凭据原文",
        Capability::CredentialRawWrite => "更换凭据来源",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_terminal_stop_names_the_target_once_and_accepts_only_local_consent() {
        let mut request = approval_request();
        request.tool = "kill_task".into();
        request.command = None;
        request.reason_code = Some(leveler_execution::approval::USER_TERMINAL_STOP.into());
        request.risk = RiskLevel::WorkspaceWrite;
        request.description = "将停止当前会话的用户终端 host-test，可能丢失未保存的工作。".into();
        request.grant = Some(leveler_coding_grants::GrantRequest {
            project_identity: String::new(),
            bindings: vec![GrantBinding {
                capability: Capability::BackgroundTaskControl,
                resource: ResourceIdentity::BackgroundTask {
                    runtime: "fixture".into(),
                    owner: "owner".into(),
                    task_id: "host-test".into(),
                    process_identity: "fixture-process".into(),
                },
            }],
        });
        let ui = ui_approval_request(&request);
        assert!(ui.requires_human_consent);
        assert!(!ui.project_available() && !ui.always_persists);
        assert!(ui.summary.contains("host-test"));
        assert!(
            ui.risks.is_empty(),
            "the summary already names this terminal"
        );
        for decision in [ApprovalDecision::ApproveOnce, ApprovalDecision::Deny] {
            assert!(
                approval_decision_allowed(&ui, decision, CommandSource::TrustedLocalInteractive)
                    .is_ok()
            );
            assert!(
                approval_decision_allowed(&ui, decision, CommandSource::RemoteService).is_err()
            );
        }
        for decision in [
            ApprovalDecision::ApproveProject,
            ApprovalDecision::ApproveSession,
            ApprovalDecision::ApproveAlways,
        ] {
            assert!(
                approval_decision_allowed(&ui, decision, CommandSource::TrustedLocalInteractive)
                    .is_err()
            );
        }
    }

    #[test]
    fn approval_projection_preserves_typed_resource_and_human_only_semantics() {
        let mut request = approval_request();
        request.grant = Some(leveler_coding_grants::GrantRequest {
            project_identity: "project-a".into(),
            bindings: vec![leveler_coding_grants::GrantBinding {
                capability: leveler_coding_grants::Capability::FilesystemWrite,
                resource: leveler_coding_grants::ResourceIdentity::FilesystemPath {
                    canonical_path: "/fixture/file".into(),
                    object_identity: "object-a".into(),
                },
            }],
        });
        let projected = ui_approval_request(&request);
        assert_eq!(projected.grant, request.grant);
        assert!(projected.project_available());
        assert!(!projected.always_persists);
        request.tool = "save_skill".into();
        let projected = ui_approval_request(&request);
        assert!(projected.requires_human_consent);
        assert!(!projected.project_available());
    }

    /// An approval that lifts the workspace write fence must say so. A person
    /// consents to the action they were shown, not to an unstated filesystem
    /// boundary change.
    #[test]
    fn an_approval_that_widens_the_write_fence_says_so() {
        let mut request = approval_request();
        request.risk = RiskLevel::Safe;
        request.write_scope_expanded = true;
        assert_eq!(
            consent_bullets(&request),
            vec!["批准后本次执行不受工作区写入围栏限制（可写入任意路径）".to_string()]
        );

        request.write_scope_expanded = false;
        assert!(consent_bullets(&request).is_empty());
    }

    /// A prompt with no resolved resource shows the risk level and the paths,
    /// and nothing only the engine can read.
    #[test]
    fn a_plain_command_prompt_names_no_authorization_data() {
        let mut destructive = approval_request();
        destructive.risk = RiskLevel::Destructive;
        destructive.command = None;
        assert_eq!(
            consent_bullets(&destructive),
            vec!["可能造成破坏性变更".to_string()]
        );

        let mut paths = approval_request();
        paths.risk = RiskLevel::Safe;
        paths.paths = vec![std::path::PathBuf::from("src/lib.rs")];
        let bullets = consent_bullets(&paths);
        assert_eq!(bullets, vec!["涉及路径 src/lib.rs".to_string()]);
        assert_no_authorization_data(&bullets);
    }

    /// The git-push prompt: the remote it writes to, the destination a person
    /// can read, and the credential it authenticates with — never the hashes the
    /// bindings match on, and never a serialized resource.
    #[test]
    fn a_remote_write_prompt_states_the_destination_and_the_credential() {
        let mut request = approval_request();
        request.risk = RiskLevel::Network;
        request.command = Some("git push github main".into());
        request.grant = Some(leveler_coding_grants::GrantRequest {
            project_identity: "sha256:project-identity".into(),
            bindings: vec![
                leveler_coding_grants::GrantBinding {
                    capability: leveler_coding_grants::Capability::RemoteMutate,
                    resource: leveler_coding_grants::ResourceIdentity::ConfiguredRemote {
                        repository: "sha256:repository-identity".into(),
                        remote_name: "github".into(),
                        canonical_url: "https://github.com/dengmengmian/devorder.git".into(),
                        transport: "https".into(),
                    },
                },
                leveler_coding_grants::GrantBinding {
                    capability: leveler_coding_grants::Capability::CredentialUse,
                    resource: leveler_coding_grants::ResourceIdentity::Credential {
                        project: "sha256:project-identity".into(),
                        host: "github.com".into(),
                        identity: "sha256:credential-incarnation".into(),
                        transport: "https".into(),
                    },
                },
            ],
        });
        let bullets = consent_bullets(&request);
        assert_eq!(
            bullets,
            vec![
                "将访问网络".to_string(),
                "修改远端仓库 github".to_string(),
                "目标 github.com/dengmengmian/devorder".to_string(),
                "使用 github.com 的 Git 凭据".to_string(),
            ]
        );
        assert_no_authorization_data(&bullets);
    }

    /// A repository identity is a hash, so the capability's own wording is the
    /// whole line rather than an identity nobody can decide with.
    #[test]
    fn a_repository_prompt_states_the_capability_without_its_identity() {
        for (capability, expected) in [
            (
                leveler_coding_grants::Capability::RepositoryRead,
                "读取仓库",
            ),
            (
                leveler_coding_grants::Capability::RepositoryMetadataWrite,
                "修改仓库元数据（不改变工作区内容）",
            ),
            (
                leveler_coding_grants::Capability::RepositoryDestroy,
                "删除仓库或工作区数据",
            ),
        ] {
            let mut request = approval_request();
            request.risk = RiskLevel::Safe;
            request.grant = Some(leveler_coding_grants::GrantRequest {
                project_identity: "sha256:project-identity".into(),
                bindings: vec![leveler_coding_grants::GrantBinding {
                    capability,
                    resource: leveler_coding_grants::ResourceIdentity::Repository {
                        identity: "sha256:repository-identity".into(),
                    },
                }],
            });
            let bullets = consent_bullets(&request);
            assert_eq!(bullets, vec![expected.to_string()], "{capability:?}");
            assert_no_authorization_data(&bullets);
        }
    }

    #[test]
    fn a_remote_destination_drops_the_scheme_userinfo_and_git_suffix() {
        for (url, expected) in [
            (
                "https://github.com/owner/repo.git",
                Some("github.com/owner/repo"),
            ),
            (
                "git@github.com:owner/repo.git",
                Some("github.com/owner/repo"),
            ),
            (
                "ssh://git@github.com/owner/repo",
                Some("github.com/owner/repo"),
            ),
            // A port belongs to the destination: only the scheme form carries it.
            (
                "https://github.com:8443/owner/repo.git",
                Some("github.com:8443/owner/repo"),
            ),
            ("  ", None),
        ] {
            assert_eq!(remote_target(url).as_deref(), expected, "{url}");
        }
    }

    /// No bullet of a consent prompt may carry an authorization match key: a
    /// project or credential hash, a raw capability name, or a serialized
    /// resource.
    fn assert_no_authorization_data(bullets: &[String]) {
        for bullet in bullets {
            for leaked in ["Project:", "Capability:", "Resource:", "sha256", "{", "_"] {
                assert!(!bullet.contains(leaked), "{leaked} leaked in {bullet}");
            }
        }
    }

    fn approval_request() -> ApprovalRequest {
        ApprovalRequest {
            grant: None,
            id: ApprovalId::new("approval-disconnect"),
            turn_id: Some(leveler_core::TurnId::new("turn-a")),
            agent_id: None,
            call_id: "call-a".to_string(),
            action_fingerprint: "fingerprint-a".to_string(),
            tool: "run_command".to_string(),
            risk: RiskLevel::Destructive,
            description: "dangerous".to_string(),
            command: Some("rm file".to_string()),
            paths: Vec::new(),
            write_scope_expanded: false,
            reason_code: None,
            exact_call_only: false,
        }
    }

    /// "Always allow" is offered only where the runtime would write a rule for
    /// it: a client must not show a choice whose promised effect never happens.
    #[test]
    fn always_is_offered_only_when_the_runtime_would_persist_a_rule() {
        let request = |tool: &str, command: Option<&str>, paths: &[&str]| ApprovalRequest {
            tool: tool.to_string(),
            command: command.map(str::to_string),
            paths: paths.iter().map(std::path::PathBuf::from).collect(),
            ..approval_request()
        };
        for (tool, command, paths, persists) in [
            ("command", Some("cargo test"), &[][..], true),
            ("edit", None, &["src/lib.rs"][..], true),
            ("edit", None, &[][..], false),
            ("write", None, &["src/lib.rs"][..], true),
            ("save_skill", None, &[][..], false),
            ("delete_skill", None, &[][..], false),
        ] {
            assert_eq!(
                ui_approval_request(&request(tool, command, paths)).always_persists,
                persists,
                "{tool} {command:?} {paths:?}"
            );
        }
    }

    #[test]
    fn pending_binding_captures_turn_tool_call_and_action() {
        let request = approval_request();
        let binding = PendingBinding::for_approval(SessionId::new("session-a"), &request);
        assert_eq!(binding.turn_id.as_ref().unwrap().as_str(), "turn-a");
        assert_eq!(binding.tool, "run_command");
        assert_eq!(binding.tool_call_id, "call-a");
        assert_eq!(binding.action_fingerprint, "fingerprint-a");
    }

    #[tokio::test]
    async fn only_the_first_approval_answer_is_accepted() {
        let pending: PendingApprovals = Arc::new(Mutex::new(HashMap::new()));
        let request = approval_request();
        let (reply, answer) = oneshot::channel();
        pending.lock().unwrap().insert(
            request.id.clone(),
            PendingApproval {
                binding: PendingBinding::for_approval(SessionId::new("session-a"), &request),
                request: UiApprovalRequest {
                    grant: None,
                    requires_human_consent: false,
                    id: request.id.clone(),
                    tool: request.tool.clone(),
                    summary: request.description.clone(),
                    command: request.command.clone(),
                    reason_code: request.reason_code.clone(),
                    risks: vec![],
                    call_id: Some(request.call_id.clone()),
                    always_persists: true,
                },
                reply,
            },
        );

        resolve_approval_for_session(
            &pending,
            &request.id,
            ApprovalDecision::ApproveOnce,
            &SessionId::new("session-a"),
        )
        .unwrap();
        assert_eq!(
            answer.await.unwrap(),
            PendingReply::Decided(ApprovalDecision::ApproveOnce)
        );
        let second = resolve_approval_for_session(
            &pending,
            &request.id,
            ApprovalDecision::Deny,
            &SessionId::new("session-a"),
        )
        .unwrap_err();
        assert!(second.to_string().contains("already resolved"));
    }

    #[tokio::test]
    async fn an_approval_is_only_answerable_by_the_session_that_owns_it() {
        let pending: PendingApprovals = Arc::new(Mutex::new(HashMap::new()));
        let request = approval_request();
        let (reply, answer) = oneshot::channel();
        pending.lock().unwrap().insert(
            request.id.clone(),
            PendingApproval {
                binding: PendingBinding::for_approval(SessionId::new("session-a"), &request),
                request: UiApprovalRequest {
                    grant: None,
                    requires_human_consent: false,
                    id: request.id.clone(),
                    tool: request.tool.clone(),
                    summary: request.description.clone(),
                    command: request.command.clone(),
                    reason_code: request.reason_code.clone(),
                    risks: vec![],
                    call_id: Some(request.call_id.clone()),
                    always_persists: true,
                },
                reply,
            },
        );

        // Another session cannot answer by knowing the request id. The waiter
        // must survive the refusal so the owning session can still decide.
        let wrong_session = resolve_approval_for_session(
            &pending,
            &request.id,
            ApprovalDecision::ApproveOnce,
            &SessionId::new("session-b"),
        )
        .unwrap_err();
        assert!(
            wrong_session
                .to_string()
                .contains("does not belong to this session")
        );
        assert!(pending.lock().unwrap().contains_key(&request.id));

        resolve_approval_for_session(
            &pending,
            &request.id,
            ApprovalDecision::Deny,
            &SessionId::new("session-a"),
        )
        .unwrap();
        assert_eq!(
            answer.await.unwrap(),
            PendingReply::Decided(ApprovalDecision::Deny)
        );

        // The id is one-shot: a replay by the right session is not a second
        // decision and does not resurrect the waiter.
        let replay = resolve_approval_for_session(
            &pending,
            &request.id,
            ApprovalDecision::ApproveOnce,
            &SessionId::new("session-a"),
        )
        .unwrap_err();
        assert!(replay.to_string().contains("already resolved"));
    }

    #[tokio::test]
    async fn supersede_wakes_only_the_target_session_and_removes_the_waiter() {
        let pending: PendingApprovals = Arc::new(Mutex::new(HashMap::new()));
        let target = SessionId::new("session-a");
        let other = SessionId::new("session-b");
        let request = approval_request();
        let (reply, answer) = oneshot::channel();
        pending.lock().unwrap().insert(
            request.id.clone(),
            PendingApproval {
                binding: PendingBinding::for_approval(target.clone(), &request),
                request: UiApprovalRequest {
                    grant: None,
                    requires_human_consent: false,
                    id: request.id.clone(),
                    tool: request.tool.clone(),
                    summary: request.description.clone(),
                    command: request.command.clone(),
                    reason_code: request.reason_code.clone(),
                    risks: vec![],
                    call_id: Some(request.call_id.clone()),
                    always_persists: true,
                },
                reply,
            },
        );
        // A second waiter on another session must be untouched.
        let mut second_request = approval_request();
        second_request.id = ApprovalId::new("other-approval");
        let (other_reply, _other_answer) = oneshot::channel();
        pending.lock().unwrap().insert(
            second_request.id.clone(),
            PendingApproval {
                binding: PendingBinding::for_approval(other.clone(), &second_request),
                request: UiApprovalRequest {
                    grant: None,
                    requires_human_consent: false,
                    id: second_request.id.clone(),
                    tool: second_request.tool.clone(),
                    summary: second_request.description.clone(),
                    command: second_request.command.clone(),
                    reason_code: second_request.reason_code.clone(),
                    risks: vec![],
                    call_id: Some(second_request.call_id.clone()),
                    always_persists: true,
                },
                reply: other_reply,
            },
        );

        assert_eq!(supersede_pending_approvals(&pending, &target), 1);
        assert_eq!(answer.await.unwrap(), PendingReply::Superseded);
        let remaining = pending.lock().unwrap();
        assert!(
            remaining.contains_key(&second_request.id),
            "another session's question must survive"
        );
        assert!(!remaining.contains_key(&request.id));
    }

    #[test]
    fn pending_request_is_bound_to_its_session() {
        let a = SessionId::new("session-a");
        let b = SessionId::new("session-b");
        assert!(validate_pending_session(&a, Some(a.clone())).is_ok());
        let mismatch = validate_pending_session(&a, Some(b)).unwrap_err();
        assert!(mismatch.to_string().contains("session mismatch"));
        let missing = validate_pending_session(&a, None).unwrap_err();
        assert!(missing.to_string().contains("not found"));
    }

    #[tokio::test]
    async fn disconnected_client_denies_approval_without_hanging() {
        let (events, receiver) = broadcast::channel(1);
        drop(receiver);
        let pending: PendingApprovals = Arc::new(Mutex::new(HashMap::new()));
        let approver = ChannelApprover {
            events: events.into(),
            pending: pending.clone(),
            cancel: CancellationToken::new(),
            session_id: SessionId::new("session-a"),
            recorder: None,
            wait_without_clients: false,
        };

        let decision = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            approver.decide(&approval_request()),
        )
        .await
        .expect("disconnected approval must resolve");
        assert_eq!(decision, ApprovalDecision::Deny);
        assert!(pending.lock().unwrap().is_empty());
    }

    /// No client is attached when the question is raised. That is a gap in the
    /// realtime channel, not a user decision: the waiter stays parked on its
    /// durable request and the answer that arrives later still reaches it.
    #[tokio::test]
    async fn a_disconnected_client_leaves_the_question_durable() {
        let (events, receiver) = broadcast::channel(1);
        drop(receiver);
        let pending: PendingClarifications = Arc::new(Mutex::new(HashMap::new()));
        let clarifier = ChannelClarifier {
            events: events.into(),
            pending: pending.clone(),
            cancel: CancellationToken::new(),
            session_id: SessionId::new("session-a"),
            recorder: None,
        };
        let request = ClarificationRequest {
            id: ClarificationId::new("clarification-disconnect"),
            turn_id: Some(leveler_core::TurnId::new("turn-a")),
            tool: "ask_user".to_string(),
            call_id: "call-a".to_string(),
            action_fingerprint: "fingerprint-a".to_string(),
            question: "which?".to_string(),
            options: vec![],
            questions: Vec::new(),
        };
        let id = request.id.clone();
        let ask = tokio::spawn(async move { clarifier.clarify(&request).await });

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(
            !ask.is_finished(),
            "an undelivered question must not settle as a user decision"
        );
        assert_eq!(
            pending.lock().unwrap().len(),
            1,
            "the request stays answerable"
        );

        resolve_clarification(
            &pending,
            &id,
            leveler_execution::ClarificationReply::text("green"),
        )
        .unwrap();
        let outcome = tokio::time::timeout(std::time::Duration::from_millis(200), ask)
            .await
            .expect("the question resolves once a client answers")
            .unwrap();
        assert_eq!(
            outcome,
            ClarifyOutcome::Answered(leveler_execution::ClarificationReply::text("green"))
        );
        assert!(pending.lock().unwrap().is_empty());
    }

    /// Someone is reading the prompt. Denying it on a clock turned "I stepped
    /// away for five minutes" into a refused command the user never refused.
    #[tokio::test]
    async fn a_watched_approval_waits_instead_of_denying_itself() {
        let (events, mut receiver) = broadcast::channel(4);
        let pending: PendingApprovals = Arc::new(Mutex::new(HashMap::new()));
        let approver = ChannelApprover {
            events: events.into(),
            pending: pending.clone(),
            cancel: CancellationToken::new(),
            session_id: SessionId::new("session-a"),
            recorder: None,
            wait_without_clients: false,
        };
        let request = approval_request();
        let id = request.id.clone();
        let decide = tokio::spawn(async move { approver.decide(&request).await });
        let _ = receiver.recv().await;

        // Many deadlines later, still waiting for the person.
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        assert!(!decide.is_finished(), "a watched approval waits");

        resolve_approval_for_session(
            &pending,
            &id,
            ApprovalDecision::ApproveOnce,
            &SessionId::new("session-a"),
        )
        .unwrap();
        let decision = tokio::time::timeout(std::time::Duration::from_millis(200), decide)
            .await
            .expect("an answered approval resolves")
            .unwrap();
        assert_eq!(decision, ApprovalDecision::ApproveOnce);
        assert!(pending.lock().unwrap().is_empty());
    }

    /// The client goes away while the prompt is open: nobody can answer, so it
    /// stops waiting — quickly, and as a denial.
    #[tokio::test]
    async fn an_approval_nobody_watches_any_more_denies() {
        let (events, mut receiver) = broadcast::channel(4);
        let pending: PendingApprovals = Arc::new(Mutex::new(HashMap::new()));
        let approver = ChannelApprover {
            events: events.into(),
            pending: pending.clone(),
            cancel: CancellationToken::new(),
            session_id: SessionId::new("session-a"),
            recorder: None,
            wait_without_clients: false,
        };
        let decide = tokio::spawn(async move { approver.decide(&approval_request()).await });
        let _ = receiver.recv().await;
        drop(receiver);

        let decision = tokio::time::timeout(std::time::Duration::from_millis(200), decide)
            .await
            .expect("an unwatched approval resolves")
            .unwrap();
        assert_eq!(decision, ApprovalDecision::Deny);
        assert!(pending.lock().unwrap().is_empty());
    }

    /// A question is asked because the answer matters; while a client is
    /// attached it waits for one. It used to expire after five minutes, so an
    /// answer typed at 5m01s arrived after the model had moved on alone.
    #[tokio::test]
    async fn a_watched_question_waits_for_its_answer() {
        let (events, mut receiver) = broadcast::channel(4);
        let pending: PendingClarifications = Arc::new(Mutex::new(HashMap::new()));
        let clarifier = ChannelClarifier {
            events: events.into(),
            pending: pending.clone(),
            cancel: CancellationToken::new(),
            session_id: SessionId::new("session-a"),
            recorder: None,
        };
        let request = ClarificationRequest {
            id: ClarificationId::new("clarification-watched"),
            turn_id: Some(leveler_core::TurnId::new("turn-a")),
            tool: "ask_user".to_string(),
            call_id: "call-a".to_string(),
            action_fingerprint: "fingerprint-a".to_string(),
            question: "which?".to_string(),
            options: vec![],
            questions: Vec::new(),
        };
        let id = request.id.clone();
        let ask = tokio::spawn(async move { clarifier.clarify(&request).await });
        let _ = receiver.recv().await;

        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        assert!(!ask.is_finished(), "a watched question waits");

        resolve_clarification(
            &pending,
            &id,
            leveler_execution::ClarificationReply::text("第二个"),
        )
        .unwrap();
        let outcome = tokio::time::timeout(std::time::Duration::from_millis(200), ask)
            .await
            .expect("an answered question resolves")
            .unwrap();
        assert_eq!(
            outcome,
            ClarifyOutcome::Answered(leveler_execution::ClarificationReply::text("第二个"))
        );
        assert!(pending.lock().unwrap().is_empty());
    }

    /// Long after the watching client vanished, the question is still pending
    /// — and still answerable by the client that comes back. Absence of a
    /// reader is never reported as the user skipping or refusing.
    #[tokio::test]
    async fn a_question_outlives_the_client_that_was_watching() {
        let (events, mut receiver) = broadcast::channel(4);
        let sender = events.clone();
        let pending: PendingClarifications = Arc::new(Mutex::new(HashMap::new()));
        let clarifier = ChannelClarifier {
            events: events.into(),
            pending: pending.clone(),
            cancel: CancellationToken::new(),
            session_id: SessionId::new("session-a"),
            recorder: None,
        };
        let request = ClarificationRequest {
            id: ClarificationId::new("clarification-abandoned"),
            turn_id: Some(leveler_core::TurnId::new("turn-a")),
            tool: "ask_user".to_string(),
            call_id: "call-a".to_string(),
            action_fingerprint: "fingerprint-a".to_string(),
            question: "which?".to_string(),
            options: vec![],
            questions: Vec::new(),
        };
        let id = request.id.clone();
        let ask = tokio::spawn(async move { clarifier.clarify(&request).await });
        let _ = receiver.recv().await;
        drop(receiver);

        // Several liveness ticks with nobody attached: still pending.
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        assert!(
            !ask.is_finished(),
            "a question without a reader is not a question the user skipped"
        );
        assert_eq!(pending.lock().unwrap().len(), 1);

        let _reconnected = sender.subscribe();
        resolve_clarification(
            &pending,
            &id,
            leveler_execution::ClarificationReply::text("late but real"),
        )
        .unwrap();
        let outcome = tokio::time::timeout(std::time::Duration::from_millis(200), ask)
            .await
            .expect("the recovered client can still answer")
            .unwrap();
        assert_eq!(
            outcome,
            ClarifyOutcome::Answered(leveler_execution::ClarificationReply::text("late but real"))
        );
        assert!(pending.lock().unwrap().is_empty());
    }

    /// A UI restart is a gap in subscribers, not an answer and not an
    /// abandonment: the pending question is restored from the snapshot once
    /// the client reconnects, so a brief absence must not settle it.
    #[tokio::test]
    async fn a_question_survives_a_client_that_reconnects() {
        let (events, mut receiver) = broadcast::channel(4);
        let sender = events.clone();
        let pending: PendingClarifications = Arc::new(Mutex::new(HashMap::new()));
        let clarifier = ChannelClarifier {
            events: events.into(),
            pending: pending.clone(),
            cancel: CancellationToken::new(),
            session_id: SessionId::new("session-a"),
            recorder: None,
        };
        let request = ClarificationRequest {
            id: ClarificationId::new("clarification-restart"),
            turn_id: Some(leveler_core::TurnId::new("turn-a")),
            tool: "ask_user".to_string(),
            call_id: "call-a".to_string(),
            action_fingerprint: "fingerprint-a".to_string(),
            question: "which?".to_string(),
            options: vec![],
            questions: Vec::new(),
        };
        let id = request.id.clone();
        let ask = tokio::spawn(async move { clarifier.clarify(&request).await });
        let _ = receiver.recv().await;

        // The UI process goes away; at least one liveness tick sees no client.
        drop(receiver);
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        assert!(!ask.is_finished(), "a restart gap is not an abandonment");

        // It comes back before the absence grace expires.
        let mut reconnected = sender.subscribe();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(
            !ask.is_finished(),
            "the reconnected client resets the absence"
        );

        resolve_clarification(
            &pending,
            &id,
            leveler_execution::ClarificationReply::text("restored"),
        )
        .unwrap();
        let outcome = tokio::time::timeout(std::time::Duration::from_millis(200), ask)
            .await
            .expect("the restored question is answerable")
            .unwrap();
        assert_eq!(
            outcome,
            ClarifyOutcome::Answered(leveler_execution::ClarificationReply::text("restored"))
        );
        assert!(pending.lock().unwrap().is_empty());
        let _ = reconnected.try_recv();
    }

    #[tokio::test]
    async fn only_the_first_clarification_answer_is_accepted() {
        let pending: PendingClarifications = Arc::new(Mutex::new(HashMap::new()));
        let insert = |id: &str| {
            let request = ClarificationRequest {
                id: ClarificationId::new(id),
                turn_id: Some(TurnId::new("turn-a")),
                tool: "ask_user".into(),
                call_id: id.into(),
                action_fingerprint: id.into(),
                question: "which?".into(),
                options: vec![],
                questions: vec![],
            };
            let (reply, answer) = oneshot::channel();
            pending.lock().unwrap().insert(
                request.id.clone(),
                PendingClarification {
                    binding: PendingBinding::for_clarification(
                        SessionId::new("session-a"),
                        &request,
                    ),
                    request: UiClarificationRequest::single(request.id.clone(), "which?", vec![]),
                    reply,
                },
            );
            (request.id, answer)
        };
        let (first_id, first_answer) = insert("clarification-first");
        resolve_clarification(
            &pending,
            &first_id,
            leveler_execution::ClarificationReply::text("first choice"),
        )
        .unwrap();
        assert_eq!(first_answer.await.unwrap().text, "first choice");

        let (next_id, mut next_answer) = insert("clarification-next");
        let duplicate = resolve_clarification(
            &pending,
            &first_id,
            leveler_execution::ClarificationReply::text("late choice"),
        )
        .unwrap_err();
        assert!(duplicate.to_string().contains("already resolved"));
        assert!(matches!(
            next_answer.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        resolve_clarification(
            &pending,
            &next_id,
            leveler_execution::ClarificationReply::text("next choice"),
        )
        .unwrap();
        assert_eq!(next_answer.await.unwrap().text, "next choice");
        assert!(pending.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn answered_and_skipped_clarifications_stay_distinct() {
        for (wire_answer, expected) in [
            (
                leveler_execution::ClarificationReply::text("用第二个方案"),
                ClarifyOutcome::Answered(leveler_execution::ClarificationReply::text(
                    "用第二个方案",
                )),
            ),
            (
                leveler_execution::ClarificationReply::default(),
                ClarifyOutcome::Skipped,
            ),
        ] {
            let (events, mut receiver) = broadcast::channel(4);
            let pending: PendingClarifications = Arc::new(Mutex::new(HashMap::new()));
            let clarifier = ChannelClarifier {
                events: events.into(),
                pending: pending.clone(),
                cancel: CancellationToken::new(),
                session_id: SessionId::new("session-a"),
                recorder: None,
            };
            let request = ClarificationRequest {
                id: ClarificationId::new("clarification-answered"),
                turn_id: Some(leveler_core::TurnId::new("turn-a")),
                tool: "ask_user".to_string(),
                call_id: "call-a".to_string(),
                action_fingerprint: "fingerprint-a".to_string(),
                question: "which?".to_string(),
                options: vec![],
                questions: Vec::new(),
            };
            let pending_for_reply = pending.clone();
            let id = request.id.clone();
            let replier = tokio::spawn(async move {
                // Wait for the request event, then answer over the wire shape.
                let _ = receiver.recv().await;
                resolve_clarification(&pending_for_reply, &id, wire_answer).unwrap();
            });
            let outcome = tokio::time::timeout(
                std::time::Duration::from_millis(200),
                clarifier.clarify(&request),
            )
            .await
            .expect("answered clarification must resolve");
            replier.await.unwrap();
            assert_eq!(outcome, expected);
            assert!(pending.lock().unwrap().is_empty());
        }
    }

    fn pending_request_with(
        id: &str,
        requires_human_consent: bool,
        always_persists: bool,
    ) -> UiApprovalRequest {
        UiApprovalRequest {
            id: ApprovalId::new(id),
            tool: "save_skill".to_string(),
            summary: "consent".to_string(),
            command: None,
            risks: Vec::new(),
            reason_code: None,
            call_id: Some("call".to_string()),
            always_persists,
            grant: None,
            requires_human_consent,
        }
    }

    #[test]
    fn human_only_consent_cannot_be_answered_by_a_service_or_remote_source() {
        let request = pending_request_with("human", true, false);
        for decision in [
            ApprovalDecision::ApproveOnce,
            ApprovalDecision::Deny,
            ApprovalDecision::ApproveSession,
        ] {
            let refused =
                approval_decision_allowed(&request, decision, CommandSource::RemoteService)
                    .unwrap_err();
            assert!(refused.contains("trusted local interactive"), "{refused}");
        }
        for decision in [ApprovalDecision::ApproveOnce, ApprovalDecision::Deny] {
            approval_decision_allowed(&request, decision, CommandSource::TrustedLocalInteractive)
                .unwrap();
        }
        for decision in [
            ApprovalDecision::ApproveSession,
            ApprovalDecision::ApproveProject,
            ApprovalDecision::ApproveAlways,
        ] {
            let refused = approval_decision_allowed(
                &request,
                decision,
                CommandSource::TrustedLocalInteractive,
            )
            .unwrap_err();
            assert!(refused.contains("only once or deny"), "{refused}");
        }
    }

    #[test]
    fn offered_decisions_are_enforced_by_the_runtime_authority() {
        let request = pending_request_with("ordinary", false, false);
        for decision in [
            ApprovalDecision::ApproveOnce,
            ApprovalDecision::ApproveSession,
            ApprovalDecision::Deny,
        ] {
            approval_decision_allowed(&request, decision, CommandSource::RemoteService).unwrap();
        }
        assert!(
            approval_decision_allowed(
                &request,
                ApprovalDecision::ApproveProject,
                CommandSource::RemoteService
            )
            .is_err()
        );
        assert!(
            approval_decision_allowed(
                &request,
                ApprovalDecision::ApproveAlways,
                CommandSource::RemoteService
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn a_remote_decision_is_refused_without_consuming_the_human_waiter() {
        let pending: PendingApprovals = Arc::new(Mutex::new(HashMap::new()));
        let request = UiApprovalRequest {
            requires_human_consent: true,
            ..pending_request_with("human-waiter", true, false)
        };
        let (reply, mut answer) = oneshot::channel();
        pending.lock().unwrap().insert(
            request.id.clone(),
            PendingApproval {
                binding: PendingBinding {
                    session_id: SessionId::new("session-a"),
                    turn_id: None,
                    tool: "save_skill".to_string(),
                    tool_call_id: "call".to_string(),
                    action_fingerprint: "fp".to_string(),
                },
                request: request.clone(),
                reply,
            },
        );
        let refused = resolve_approval_for_session_from(
            &pending,
            &request.id,
            ApprovalDecision::ApproveOnce,
            &SessionId::new("session-a"),
            CommandSource::RemoteService,
        )
        .unwrap_err();
        assert!(
            refused.to_string().contains("trusted local interactive"),
            "{refused}"
        );
        assert!(pending.lock().unwrap().contains_key(&request.id));
        resolve_approval_for_session_from(
            &pending,
            &request.id,
            ApprovalDecision::ApproveOnce,
            &SessionId::new("session-a"),
            CommandSource::TrustedLocalInteractive,
        )
        .unwrap();
        assert_eq!(
            answer.try_recv().unwrap(),
            PendingReply::Decided(ApprovalDecision::ApproveOnce)
        );
    }
}
