//! Server-side command and permission policy.
//!
//! The HTTP adapter calls the in-process runtime directly, bypassing the local
//! transport's trusted-local gate. This module is therefore the authoritative
//! allowlist: everything not explicitly named is denied.

use leveler_client_protocol::{
    ApprovalDecision, ApprovalPolicy, ClientCommand, DefinitionTrustDecision, PermissionProfile,
};

use crate::auth::Scope;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Policy {
    pub allow_full_access: bool,
    pub auto_approve: bool,
    pub deny_network: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyError {
    /// The caller's token lacks the scope for this action.
    Forbidden(String),
    /// Deployment policy refuses the action even for an authorized caller.
    Denied(String),
}

impl Policy {
    /// Refuse a requested permission tier that exceeds deployment policy.
    pub fn check_mode(&self, mode: PermissionProfile) -> Result<(), PolicyError> {
        match mode {
            PermissionProfile::FullAccess if !self.allow_full_access => Err(PolicyError::Denied(
                "full_access is disabled by server policy".into(),
            )),
            _ => Ok(()),
        }
    }

    /// The approval policy attached to sessions created by this server.
    pub fn approval_policy(&self) -> ApprovalPolicy {
        if self.auto_approve {
            ApprovalPolicy::AutoApprove
        } else {
            ApprovalPolicy::Interactive
        }
    }

    /// Central command allowlist. Every command the HTTP adapter may deliver
    /// passes through here before it reaches the runtime.
    pub fn authorize_command(
        &self,
        command: &ClientCommand,
        scope: Scope,
    ) -> Result<(), PolicyError> {
        let write_required = |detail: &str| {
            if scope < Scope::Write {
                Err(PolicyError::Forbidden(format!(
                    "{} requires write scope",
                    scope.as_str()
                )))
            } else {
                let _ = detail;
                Ok(())
            }
        };
        match command {
            ClientCommand::ApprovalDecision { decision, .. } => {
                write_required("approval decision")?;
                match decision {
                    ApprovalDecision::ApproveAlways | ApprovalDecision::ApproveProject => {
                        if scope < Scope::Admin {
                            Err(PolicyError::Denied(
                                "persistent approval decisions require admin scope".into(),
                            ))
                        } else {
                            Ok(())
                        }
                    }
                    ApprovalDecision::ApproveOnce
                    | ApprovalDecision::ApproveSession
                    | ApprovalDecision::Deny => Ok(()),
                }
            }
            ClientCommand::DefinitionTrustDecision { decision, .. } => {
                write_required("definition trust decision")?;
                match decision {
                    DefinitionTrustDecision::TrustCurrentVersion => {
                        if scope < Scope::Admin {
                            Err(PolicyError::Denied(
                                "persistent definition trust requires admin scope".into(),
                            ))
                        } else {
                            Ok(())
                        }
                    }
                    DefinitionTrustDecision::AllowOnce | DefinitionTrustDecision::Deny => Ok(()),
                }
            }
            ClientCommand::SetPermissionProfile { mode, .. } => {
                write_required("permission profile change")?;
                self.check_mode(*mode)
            }
            ClientCommand::SubmitMessage { .. }
            | ClientCommand::RunGoal { .. }
            | ClientCommand::ResumeTask { .. }
            | ClientCommand::SteerCurrentTurn { .. }
            | ClientCommand::CancelCurrentTurn { .. }
            | ClientCommand::InterruptCurrentTurn { .. }
            | ClientCommand::CancelTask { .. }
            | ClientCommand::CancelChild { .. }
            | ClientCommand::CancelToolCall { .. }
            | ClientCommand::AcknowledgeCrashWindow { .. }
            | ClientCommand::AnswerClarification { .. }
            | ClientCommand::SelectModel { .. }
            | ClientCommand::SetThinkingLevel { .. }
            | ClientCommand::SetProductAxes { .. }
            | ClientCommand::ConfirmPlan { .. }
            | ClientCommand::CompactContext { .. }
            | ClientCommand::AddAttachmentData { .. }
            | ClientCommand::ManageSteer { .. }
            | ClientCommand::RenameSession { .. }
            | ClientCommand::ArchiveSession { .. }
            | ClientCommand::UnarchiveSession { .. }
            | ClientCommand::ForkSession { .. }
            | ClientCommand::DeleteSession { .. }
            | ClientCommand::RestoreCheckpoint { .. }
            | ClientCommand::CancelBackgroundTask { .. } => write_required("session mutation"),
            _ => Err(PolicyError::Denied(
                "command not permitted by server policy".into(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use leveler_client_protocol::{ApprovalId, ClarificationId, CommandId, SessionId, SteerAction};

    use super::*;

    fn sid() -> SessionId {
        SessionId::new("s1")
    }

    #[test]
    fn full_access_is_denied_by_default_and_allowed_only_by_deployment_switch() {
        let closed = Policy::default();
        assert!(matches!(
            closed.check_mode(PermissionProfile::FullAccess),
            Err(PolicyError::Denied(_))
        ));
        assert!(closed.check_mode(PermissionProfile::Assisted).is_ok());
        assert!(
            closed
                .check_mode(PermissionProfile::RequestApproval)
                .is_ok()
        );

        let open = Policy {
            allow_full_access: true,
            ..Policy::default()
        };
        assert!(open.check_mode(PermissionProfile::FullAccess).is_ok());
    }

    #[test]
    fn approval_policy_is_interactive_unless_deployment_enables_auto() {
        assert_eq!(
            Policy::default().approval_policy(),
            ApprovalPolicy::Interactive
        );
        assert_eq!(
            Policy {
                auto_approve: true,
                ..Policy::default()
            }
            .approval_policy(),
            ApprovalPolicy::AutoApprove
        );
    }

    #[test]
    fn allowed_session_commands_pass_with_write_scope() {
        let policy = Policy::default();
        let commands = vec![
            ClientCommand::SubmitMessage {
                session_id: sid(),
                content: "hi".into(),
                attachments: vec![],
            },
            ClientCommand::RunGoal {
                session_id: sid(),
                content: "goal".into(),
                attachments: vec![],
                require_new_turn: false,
            },
            ClientCommand::ResumeTask {
                session_id: sid(),
                content: "go".into(),
            },
            ClientCommand::SteerCurrentTurn {
                session_id: sid(),
                content: "more".into(),
                attachments: vec![],
                message_id: None,
            },
            ClientCommand::CancelCurrentTurn { session_id: sid() },
            ClientCommand::InterruptCurrentTurn {
                session_id: sid(),
                start_next: true,
            },
            ClientCommand::CancelTask { session_id: sid() },
            ClientCommand::CancelChild {
                session_id: sid(),
                child_id: "c1".into(),
            },
            ClientCommand::CancelToolCall {
                session_id: sid(),
                call_id: leveler_client_protocol::ToolCallId::new("t1"),
            },
            ClientCommand::AcknowledgeCrashWindow { session_id: sid() },
            ClientCommand::SelectModel {
                session_id: sid(),
                model: leveler_client_protocol::ModelRef::new("p", "m"),
            },
            ClientCommand::SetThinkingLevel {
                session_id: sid(),
                level: None,
            },
            ClientCommand::SetProductAxes {
                session_id: sid(),
                work_profile: "single".into(),
                collaboration: "chat".into(),
            },
            ClientCommand::ConfirmPlan {
                session_id: sid(),
                content: "plan".into(),
            },
            ClientCommand::CompactContext { session_id: sid() },
            ClientCommand::AddAttachmentData {
                session_id: sid(),
                name: "a.png".into(),
                data_base64: "AA==".into(),
            },
            ClientCommand::ManageSteer {
                session_id: sid(),
                action: SteerAction::List,
            },
            ClientCommand::RenameSession {
                session_id: sid(),
                name: "n".into(),
            },
            ClientCommand::ArchiveSession { session_id: sid() },
            ClientCommand::UnarchiveSession { session_id: sid() },
            ClientCommand::ForkSession { session_id: sid() },
            ClientCommand::DeleteSession { session_id: sid() },
            ClientCommand::RestoreCheckpoint {
                session_id: sid(),
                checkpoint_id: leveler_client_protocol::CheckpointId::new("cp1"),
            },
            ClientCommand::CancelBackgroundTask {
                session_id: sid(),
                task_id: "b1".into(),
            },
            ClientCommand::ApprovalDecision {
                request_id: ApprovalId::new("a1"),
                decision: ApprovalDecision::ApproveOnce,
                session_id: sid(),
            },
            ClientCommand::AnswerClarification {
                request_id: ClarificationId::new("c1"),
                answer: "yes".into(),
                attachments: vec![],
                session_id: Some(sid()),
            },
            ClientCommand::DefinitionTrustDecision {
                request_id: leveler_core::DefinitionTrustRequestId::new("d1"),
                decision: DefinitionTrustDecision::AllowOnce,
                session_id: Some(sid()),
            },
        ];
        for command in &commands {
            assert!(
                policy.authorize_command(command, Scope::Write).is_ok(),
                "expected allowed: {command:?}"
            );
            assert!(
                policy.authorize_command(command, Scope::Admin).is_ok(),
                "admin implies write: {command:?}"
            );
            assert!(
                matches!(
                    policy.authorize_command(command, Scope::Read),
                    Err(PolicyError::Forbidden(_))
                ),
                "read must not write: {command:?}"
            );
        }
    }

    #[test]
    fn privileged_and_forbidden_commands_are_never_exposed() {
        let policy = Policy {
            allow_full_access: true,
            auto_approve: true,
            deny_network: false,
        };
        let forbidden = vec![
            ClientCommand::RunUserShell {
                session_id: sid(),
                command: "id".into(),
            },
            ClientCommand::RunInteractiveShell {
                session_id: sid(),
                command: "bash".into(),
                cols: 80,
                rows: 24,
            },
            ClientCommand::UserShellInput {
                session_id: sid(),
                execution_id: leveler_client_protocol::UserShellId::new("u1"),
                input: leveler_client_protocol::UserShellPtyInput::Write {
                    data_base64: "eA==".into(),
                },
            },
            ClientCommand::BackgroundUserShell {
                session_id: sid(),
                execution_id: leveler_client_protocol::UserShellId::new("u1"),
            },
            ClientCommand::CancelUserShell {
                session_id: sid(),
                execution_id: leveler_client_protocol::UserShellId::new("u1"),
            },
            ClientCommand::Quit,
            ClientCommand::ShutdownWhenIdle {
                reason: leveler_client_protocol::RestartReason::RestartRequested,
            },
            ClientCommand::ForceRetire {
                reason: leveler_client_protocol::RestartReason::RestartRequested,
            },
            ClientCommand::SetDefaultModel {
                session_id: sid(),
                model: leveler_client_protocol::ModelRef::new("p", "m"),
            },
            ClientCommand::AddAttachment {
                session_id: sid(),
                path: "/etc/passwd".into(),
                name: None,
            },
            ClientCommand::AddClipboardImage { session_id: sid() },
            ClientCommand::SubmitUserInput {
                session_id: sid(),
                content: "x".into(),
                attachments: vec![],
                secret_captures: vec![],
                plaintext_secret_ack: false,
            },
            ClientCommand::SteerUserInput {
                session_id: sid(),
                content: "x".into(),
                attachments: vec![],
                secret_captures: vec![],
                plaintext_secret_ack: false,
                message_id: None,
            },
            ClientCommand::CaptureSecret {
                session_id: sid(),
                request_id: CommandId::new("c1"),
                value: leveler_client_protocol::secret::SecretValue::new("s"),
                key_hint: None,
            },
            ClientCommand::RevokeSecret {
                session_id: sid(),
                secret_ref: "sec_1".into(),
            },
            ClientCommand::ClearConversation { session_id: sid() },
            ClientCommand::QueryDiagnostics {
                requester_session_id: sid(),
                query_id: CommandId::new("q1"),
                locale: None,
            },
            ClientCommand::QuerySettings {
                requester_session_id: sid(),
                query_id: CommandId::new("q2"),
            },
            ClientCommand::QueryGlobalTasks {
                requester_session_id: sid(),
                query_id: "q3".into(),
                include_archived: false,
            },
            ClientCommand::ManageMcp {
                requester_session_id: sid(),
                query_id: CommandId::new("q4"),
                request: Box::new(leveler_client_protocol::mcp::McpRequest::List),
            },
            ClientCommand::ManageSchedule {
                requester_session_id: sid(),
                query_id: CommandId::new("q5"),
                request: Box::new(leveler_client_protocol::schedule::ScheduleRequest::List {
                    filter: None,
                }),
            },
            ClientCommand::RequestSessionList,
            ClientCommand::RunReview {
                session_id: sid(),
                focus: "review".into(),
                scope: leveler_client_protocol::UiReviewScope::Workspace,
                model: None,
            },
            ClientCommand::CancelReview {
                session_id: sid(),
                review_id: "review-01234567-89ab-cdef-0123-456789abcdef".into(),
            },
            ClientCommand::QueryReviewReport {
                session_id: sid(),
                review_id: "review-01234567-89ab-cdef-0123-456789abcdef".into(),
                query_id: Some(CommandId::new("q6")),
            },
            ClientCommand::ListReviews {
                session_id: sid(),
                query_id: Some(CommandId::new("q7")),
            },
            ClientCommand::QueryReviewScopes {
                session_id: sid(),
                query_id: Some(CommandId::new("q8")),
            },
        ];
        for command in &forbidden {
            assert!(
                matches!(
                    policy.authorize_command(command, Scope::Admin),
                    Err(PolicyError::Denied(_))
                ),
                "expected denied: {command:?}"
            );
        }
    }

    #[test]
    fn persistent_approval_and_trust_require_admin() {
        let policy = Policy::default();
        for decision in [
            ApprovalDecision::ApproveAlways,
            ApprovalDecision::ApproveProject,
        ] {
            let command = ClientCommand::ApprovalDecision {
                request_id: ApprovalId::new("a1"),
                decision,
                session_id: sid(),
            };
            assert!(policy.authorize_command(&command, Scope::Admin).is_ok());
            assert!(matches!(
                policy.authorize_command(&command, Scope::Write),
                Err(PolicyError::Denied(_))
            ));
        }
        let trust = ClientCommand::DefinitionTrustDecision {
            request_id: leveler_core::DefinitionTrustRequestId::new("d1"),
            decision: DefinitionTrustDecision::TrustCurrentVersion,
            session_id: Some(sid()),
        };
        assert!(policy.authorize_command(&trust, Scope::Admin).is_ok());
        assert!(matches!(
            policy.authorize_command(&trust, Scope::Write),
            Err(PolicyError::Denied(_))
        ));
    }

    #[test]
    fn service_tokens_cannot_manage_bots() {
        let command = ClientCommand::ManageBots {
            requester_session_id: SessionId::new(leveler_client_protocol::bot::WORKSPACE_CHANNEL),
            query_id: CommandId::new("bots-1"),
            request: Box::new(leveler_client_protocol::bot::BotRequest::List),
        };
        for scope in [Scope::Read, Scope::Write, Scope::Admin] {
            assert!(matches!(
                Policy {
                    allow_full_access: true,
                    auto_approve: true,
                    deny_network: false,
                }
                .authorize_command(&command, scope),
                Err(PolicyError::Denied(_))
            ));
        }
    }

    #[test]
    fn set_permission_profile_honours_full_access_policy() {
        let command = ClientCommand::SetPermissionProfile {
            session_id: sid(),
            mode: PermissionProfile::FullAccess,
            contract: None,
        };
        assert!(matches!(
            Policy::default().authorize_command(&command, Scope::Write),
            Err(PolicyError::Denied(_))
        ));
        assert!(
            Policy {
                allow_full_access: true,
                ..Policy::default()
            }
            .authorize_command(&command, Scope::Write)
            .is_ok()
        );
    }
}
