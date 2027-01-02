//! JSONL desktop adapter; runtime host owns daemon lifetime and session truth.
use leveler_client_protocol::mcp::{McpRequest, McpServerSpec, McpTransport};
use leveler_client_protocol::mindspace::WORKSPACE_CHANNEL;
use leveler_client_protocol::schedule::{
    ScheduleActionWire, ScheduleDraft, SchedulePatch, ScheduleRequest, ScheduleTriggerWire,
};
use leveler_client_protocol::{
    ClientCommand, ClientError, CommandEnvelope, InteractiveRuntimeClient, RuntimeLinkState,
    SessionId, UiGlobalTaskSummary, UiTaskStatus,
};
use leveler_local_transport::{
    CreateSessionRequest, CreateWorkspaceSelection, LocalRuntimeService, LocalSocketRuntimeClient,
};
use leveler_project::Layout;
use leveler_runtime_host::{
    DaemonReviver, DetachedRuntimeLaunch, EnsureError, HandoffAction, HandoffEvent, HandoffUi,
    RuntimeLifecycleState, ensure_desktop_runtime,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::mpsc,
    task::JoinHandle,
};

#[derive(Deserialize)]
struct Request {
    id: Value,
    method: String,
    #[serde(default)]
    params: Value,
}

struct DesktopHandoff(mpsc::Sender<Value>);
impl HandoffUi for DesktopHandoff {
    fn emit(&self, event: HandoffEvent) {
        // The typed event travels as itself. The Desktop is a shell that cannot
        // ask a human here, so the only thing it can do with a handover is show
        // it — and a `Debug` rendering is prose that silently drifts the moment
        // a variant is renamed. A client branches on `kind`.
        let _ = self.0.try_send(json!({"event": "handoff", "data": event}));
    }
    fn input(&self) -> Option<mpsc::UnboundedReceiver<HandoffAction>> {
        None
    }
}

fn validate_command(session: &SessionId, command: &ClientCommand) -> anyhow::Result<()> {
    match command {
        ClientCommand::SubmitMessage { attachments, .. }
            if attachments.len() <= 16 && attachments.iter().all(valid_desktop_image) => {}
        // Main constructs this only from bounded, native-picker-selected
        // immutable bytes. No ambient path upload is accepted by the adapter.
        ClientCommand::AddAttachmentData {
            name, data_base64, ..
        } if !name.is_empty()
            && name.len() <= 1024
            && data_base64.len() <= (20 * 1024 * 1024_usize).div_ceil(3) * 4 => {}
        ClientCommand::QueryContext { query_id, .. } if valid_desktop_query_id(query_id) => {}
        // The same usage command and DTO the terminal page reads, so the two
        // surfaces cannot compute different numbers. Read-only, session-scoped,
        // and the calendar-day offset is bounded exactly as the runtime bounds
        // it.
        ClientCommand::QueryUsage {
            query_id,
            utc_offset_minutes,
            ..
        } if valid_desktop_query_id(query_id) && (-1440..=1440).contains(utc_offset_minutes) => {}
        // The same epoch-budget projection the runtime computes for any
        // client: durable spend plus the configured caps. Read-only and
        // session-scoped.
        ClientCommand::QueryBudget { query_id, .. } if valid_desktop_query_id(query_id) => {}
        // Skill reads are the runtime's registry, not a Desktop discovery
        // path. The bridge bounds the request shape; names, trust state and
        // the loaded content are the runtime's answer.
        ClientCommand::ListSkills { query_id, .. } if valid_desktop_query_id(query_id) => {}
        ClientCommand::GetSkill { query_id, name, .. }
            if valid_desktop_query_id(query_id) && valid_desktop_skill_name(name) => {}
        ClientCommand::QueryObservability {
            query_id,
            center_seq,
            before,
            after,
            ..
        } if valid_desktop_query_id(query_id)
            && center_seq.is_none_or(|seq| (0..=9_007_199_254_740_991).contains(&seq))
            && *before <= 100
            && *after <= 100 => {}
        ClientCommand::RequestDiff { query_id, .. }
            if query_id
                .as_ref()
                .is_none_or(|id| !id.as_str().trim().is_empty() && id.as_str().len() <= 256) => {}
        // Scheduled automation is a structured adapter over the schedule store:
        // the runtime answers `ScheduleManaged` on the requester session's
        // stream, and the bridge only bounds the payload. Definition semantics
        // (empty name, unknown rule, stale revision) stay owned by the
        // schedule manager so every client sees the same refusal.
        ClientCommand::ManageSchedule {
            query_id, request, ..
        } if valid_desktop_command_id(query_id) && valid_desktop_schedule_request(request) => {}
        // MCP management is the runtime's one authority. The bridge bounds the
        // declaration and binds it to the selected session; names, references,
        // URLs and transport semantics are validated again by the runtime.
        ClientCommand::ManageMcp {
            requester_session_id,
            query_id,
            request,
        } if requester_session_id == session
            && valid_desktop_command_id(query_id)
            && valid_desktop_mcp_request(request) => {}
        ClientCommand::QueryToolOutput {
            query_id,
            call_id,
            index,
            offset,
            max_bytes,
            ..
        } if valid_desktop_command_id(query_id)
            && valid_desktop_tool_call_id(call_id)
            && index.is_none_or(|index| index <= 1024)
            && *offset <= 1024 * 1024 * 1024
            && (1..=leveler_client_protocol::TOOL_OUTPUT_PAGE_MAX_BYTES).contains(max_bytes) => {}
        ClientCommand::ResumeTask { content, .. }
            if !content.is_empty() && content.chars().count() <= 100_000 => {}
        ClientCommand::CancelBackgroundTask { task_id, .. }
            if !task_id.trim().is_empty() && task_id.len() <= 256 => {}
        // A trust answer must name the session that owns the waiter and a
        // bounded request identity. The runtime still refuses a request it no
        // longer holds; the bridge refuses an unroutable answer earlier.
        ClientCommand::DefinitionTrustDecision {
            request_id,
            session_id: Some(_),
            ..
        } if !request_id.as_str().trim().is_empty() && request_id.as_str().len() <= 256 => {}
        // Credentials travel through the one admission transform every client
        // uses. The bridge checks shape and bounds; the runtime owns custody,
        // placeholder replacement and the plaintext acknowledgement.
        ClientCommand::SubmitUserInput {
            content,
            attachments,
            secret_captures,
            plaintext_secret_ack,
            ..
        } if content.chars().count() <= 100_000
            && attachments.len() <= 16
            && attachments.iter().all(valid_desktop_image)
            && valid_desktop_secret_captures(content, secret_captures, *plaintext_secret_ack)
            && (!content.is_empty() || !attachments.is_empty()) => {}
        ClientCommand::SteerUserInput {
            content,
            attachments,
            secret_captures,
            plaintext_secret_ack,
            message_id,
            ..
        } if !content.is_empty()
            && content.chars().count() <= 100_000
            && attachments.len() <= 16
            && attachments.iter().all(valid_desktop_image)
            && valid_desktop_secret_captures(content, secret_captures, *plaintext_secret_ack)
            && message_id
                .as_ref()
                .is_none_or(|id| !id.as_str().trim().is_empty() && id.as_str().len() <= 256) => {}
        ClientCommand::CaptureSecret {
            request_id,
            value,
            key_hint,
            ..
        } if !request_id.as_str().trim().is_empty()
            && request_id.as_str().len() <= 256
            && !value.is_empty()
            && value.len() <= MAX_DESKTOP_SECRET_BYTES
            && key_hint.as_ref().is_none_or(|hint| {
                !hint.is_empty() && hint.len() <= MAX_DESKTOP_SECRET_HINT_BYTES
            }) => {}
        ClientCommand::RevokeSecret { secret_ref, .. } if valid_desktop_secret_ref(secret_ref) => {}
        // The product collaboration axis is the same typed command the
        // terminal sends. `work_profile` is the deprecated wire field every
        // current client fills with `single`; it carries no product meaning and
        // the runtime ignores it. The axis itself is the runtime's to validate
        // again — the bridge only refuses values that are not representable.
        ClientCommand::SetProductAxes {
            work_profile,
            collaboration,
            ..
        } if !work_profile.is_empty()
            && work_profile.len() <= 64
            && matches!(collaboration.as_str(), "chat" | "plan" | "goal") => {}
        // Review is the one manual, read-only investigation. The bridge admits
        // the object the selected session can actually name; the runtime
        // resolves files, diff and revision and revalidates the focus, the
        // paths and the revision. A review of a DIFFERENT stored session is
        // refused here: its workspace must be this runtime's workspace, and a
        // Desktop client only ever presents the selected session.
        ClientCommand::RunReview {
            focus,
            scope,
            model,
            ..
        } if focus.len() <= MAX_DESKTOP_REVIEW_FOCUS_BYTES
            && valid_desktop_review_scope(scope)
            && model.as_ref().is_none_or(valid_desktop_model_ref) => {}
        ClientCommand::CancelReview { review_id, .. } if valid_desktop_review_id(review_id) => {}
        ClientCommand::QueryReviewReport {
            review_id,
            query_id,
            ..
        } if valid_desktop_review_id(review_id) && valid_desktop_query_id(query_id) => {}
        ClientCommand::ListReviews { query_id, .. }
        | ClientCommand::QueryReviewScopes { query_id, .. }
            if valid_desktop_query_id(query_id) => {}
        // An explicit goal objective is user text; the runtime owns the goal
        // lifecycle. `require_new_turn` is a typed flag, never inferred.
        ClientCommand::RunGoal {
            content,
            attachments,
            ..
        } if !content.trim().is_empty()
            && content.len() <= 100_000
            && attachments.len() <= 16
            && attachments.iter().all(valid_desktop_image) => {}
        // The side question runs beside the main turn. Its text is user text;
        // the runtime owns the read-only surface and the answer lifecycle.
        ClientCommand::ConfirmPlan { content, .. }
            if !content.trim().is_empty() && content.chars().count() <= 100_000 => {}
        ClientCommand::Btw { question, .. }
            if !question.trim().is_empty() && question.chars().count() <= 100_000 => {}
        ClientCommand::CancelBtw { .. } => {}
        ClientCommand::Recap { .. } => {}
        ClientCommand::RestoreCheckpoint { checkpoint_id, .. }
            if !checkpoint_id.as_str().trim().is_empty() && checkpoint_id.as_str().len() <= 256 => {
        }
        ClientCommand::AcknowledgeCrashWindow { .. } => {}
        // A diagnostics request names the session it is asked from and a query
        // id the answer echoes. The runtime composes the report; the bridge
        // only bounds the request.
        ClientCommand::QueryDiagnostics {
            requester_session_id,
            query_id,
            locale,
        } if requester_session_id == session
            && !query_id.as_str().trim().is_empty()
            && query_id.as_str().len() <= 256
            && locale
                .as_ref()
                .is_none_or(|locale| matches!(locale.as_str(), "zh" | "en")) => {}
        // Cross-session memory. Reads are content-free projections and one-file
        // previews; the path is the scope-relative spelling the runtime listed.
        // Writes are the runtime's own typed commands; the bridge only bounds
        // their shape, and the store revalidates the scope, path and hash.
        ClientCommand::QueryMemory { query_id, .. } if valid_desktop_query_id(query_id) => {}
        ClientCommand::ReadMemoryFile {
            query_id,
            scope,
            path,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_desktop_memory_scope(scope)
            && valid_desktop_memory_path(path) => {}
        ClientCommand::RememberMemory {
            query_id, content, ..
        } if valid_desktop_query_id(query_id)
            && !content.trim().is_empty()
            && content.len() <= MAX_DESKTOP_MEMORY_NOTE_BYTES => {}
        ClientCommand::RunMemoryDream { query_id, .. } if valid_desktop_query_id(query_id) => {}
        ClientCommand::FlushMemory { query_id, .. } if valid_desktop_query_id(query_id) => {}
        ClientCommand::ToggleMemory { query_id, .. } if valid_desktop_query_id(query_id) => {}
        ClientCommand::ForgetMemory {
            query_id,
            scope,
            path,
            content_hash,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_desktop_memory_scope(scope)
            && valid_desktop_memory_path(path)
            && valid_desktop_memory_hash(content_hash) => {}
        ClientCommand::CorrectMemoryFact {
            query_id,
            path,
            fact,
            new_fact,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_desktop_memory_path(path)
            && valid_desktop_memory_fact(fact)
            && valid_desktop_memory_fact(new_fact) => {}
        ClientCommand::ForgetMemoryFact {
            query_id,
            scope,
            path,
            content_hash,
            fact,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_desktop_memory_scope(scope)
            && valid_desktop_memory_path(path)
            && valid_desktop_memory_hash(content_hash)
            && valid_desktop_memory_fact(fact) => {}
        ClientCommand::ArchiveMemory { query_id, path, .. }
        | ClientCommand::RestoreMemory { query_id, path, .. }
            if valid_desktop_query_id(query_id) && valid_desktop_memory_path(path) => {}
        ClientCommand::PromoteMemory {
            query_id,
            paths,
            title,
            content,
            directory,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_desktop_memory_promotion(paths, title, content, directory.as_deref()) => {}
        ClientCommand::ControlMemoryDream { query_id, .. }
        | ClientCommand::ReindexMemory { query_id, .. }
            if valid_desktop_query_id(query_id) => {}
        ClientCommand::SteerCurrentTurn {
            content,
            attachments,
            message_id,
            ..
        } if content.chars().count() <= 100_000
            && attachments.len() <= 16
            && attachments.iter().all(valid_desktop_image)
            && (!content.is_empty() || !attachments.is_empty())
            && message_id
                .as_ref()
                .is_none_or(|id| !id.as_str().trim().is_empty() && id.as_str().len() <= 256) => {}
        ClientCommand::AnswerClarification {
            request_id,
            answer,
            attachments,
            ..
        } if !request_id.as_str().trim().is_empty()
            && request_id.as_str().len() <= 256
            && answer.chars().count() <= 100_000
            && attachments.len() <= 16
            && attachments.iter().all(valid_desktop_image) => {}
        ClientCommand::CancelCurrentTurn { .. }
        | ClientCommand::InterruptCurrentTurn { .. }
        | ClientCommand::CancelTask { .. }
        | ClientCommand::QuerySessionHistory { .. }
        | ClientCommand::SelectModel { .. }
        | ClientCommand::SetPermissionProfile { .. }
        | ClientCommand::SetThinkingLevel { .. }
        | ClientCommand::RenameSession { .. }
        | ClientCommand::ArchiveSession { .. }
        | ClientCommand::UnarchiveSession { .. }
        | ClientCommand::ForkSession { .. }
        | ClientCommand::CompactContext { .. }
        | ClientCommand::ApprovalDecision { .. } => {}
        // USER-ORIGINATED DIRECT EXECUTION from the Desktop composer. The
        // Runtime owns admission, cwd, host safety and the one foreground
        // slot; the adapter only refuses a command that is empty, oversized,
        // or bound to another session. `RunInteractiveShell` additionally
        // requires a real window so the PTY is never created at 0x0.
        ClientCommand::RunUserShell { command, .. }
            if !command.trim().is_empty() && command.len() <= MAX_DESKTOP_USER_SHELL_BYTES => {}
        ClientCommand::RunInteractiveShell {
            command,
            cols,
            rows,
            ..
        } if !command.trim().is_empty()
            && command.len() <= MAX_DESKTOP_USER_SHELL_BYTES
            && (1..=1000).contains(cols)
            && (1..=1000).contains(rows) => {}
        _ => validate_mindspace_command(session, command)?,
    }
    if command.session_id().is_some_and(|id| id != session) {
        anyhow::bail!("command session does not match envelope");
    }
    Ok(())
}

fn validate_mindspace_command(session: &SessionId, command: &ClientCommand) -> anyhow::Result<()> {
    match command {
        ClientCommand::ConfigureMindSpace {
            query_id,
            create,
            name,
            vault_path,
            state_path,
            ..
        } if session.as_str() == WORKSPACE_CHANNEL
            && valid_desktop_query_id(query_id)
            && (!create || !name.trim().is_empty())
            && name.chars().count() <= 128
            && !name.chars().any(char::is_control)
            && valid_mindspace_asset_path(vault_path)
            && valid_mindspace_asset_path(state_path) => {}
        // MindSpace Knowledge Space. The bridge bounds every identity, hash,
        // pagination value and content length; authorization, state transitions,
        // CAS and filesystem paths stay with the runtime.
        ClientCommand::QueryMindSpace {
            query_id, space_id, ..
        } if valid_desktop_query_id(query_id) && valid_mindspace_space(space_id) => {}
        ClientCommand::ListMindSpaceNodes {
            query_id,
            space_id,
            directory,
            limit,
            offset,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_directory(directory)
            && limit.is_none_or(|value| {
                (1..=leveler_client_protocol::MINDSPACE_NODE_PAGE_MAX).contains(&value)
            })
            && offset.is_none_or(|value| value <= 1_000_000) => {}
        ClientCommand::ReadMindSpaceNode {
            query_id,
            space_id,
            node_id,
            max_content_bytes,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(node_id)
            && max_content_bytes.is_none_or(|value| {
                (1..=leveler_client_protocol::MINDSPACE_CONTENT_MAX_BYTES).contains(&value)
            }) => {}
        ClientCommand::ReadMindSpaceRevision {
            query_id,
            space_id,
            node_id,
            revision_id,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(node_id)
            && valid_mindspace_id(revision_id) => {}
        ClientCommand::SearchMindSpace {
            query_id,
            space_id,
            query,
            limit,
            offset,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && !query.trim().is_empty()
            && query.chars().count()
                <= leveler_client_protocol::MINDSPACE_SEARCH_QUERY_MAX_CHARS as usize
            && limit.is_none_or(|value| {
                (1..=leveler_client_protocol::MINDSPACE_SEARCH_LIMIT_MAX).contains(&value)
            })
            && offset.is_none_or(|value| value <= 100_000) => {}
        ClientCommand::QueryMindSpaceGraph {
            query_id,
            space_id,
            max_nodes,
            max_edges,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && max_nodes.is_none_or(|value| {
                (1..=leveler_client_protocol::MINDSPACE_GRAPH_NODE_MAX).contains(&value)
            })
            && max_edges.is_none_or(|value| {
                (1..=leveler_client_protocol::MINDSPACE_GRAPH_EDGE_MAX).contains(&value)
            }) => {}
        ClientCommand::ListMindSpaceProposals {
            query_id,
            space_id,
            state,
            limit,
            offset,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_filter(state)
            && limit.is_none_or(|value| {
                (1..=leveler_client_protocol::MINDSPACE_PROPOSAL_PAGE_MAX).contains(&value)
            })
            && offset.is_none_or(|value| value <= 1_000_000) => {}
        ClientCommand::ReadMindSpaceProposal {
            query_id,
            space_id,
            proposal_id,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(proposal_id) => {}
        ClientCommand::DecideMindSpaceProposal {
            query_id,
            space_id,
            proposal_id,
            expected_content_hash,
            reason,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(proposal_id)
            && valid_mindspace_hash(expected_content_hash)
            && valid_mindspace_reason(reason) => {}
        ClientCommand::CommitMindSpaceProposal {
            query_id,
            space_id,
            proposal_id,
            expected_content_hash,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(proposal_id)
            && valid_mindspace_hash(expected_content_hash) => {}
        ClientCommand::ListMindSpaceIssues {
            query_id,
            space_id,
            status,
            kind,
            limit,
            offset,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_filter(status)
            && valid_mindspace_filter(kind)
            && limit.is_none_or(|value| {
                (1..=leveler_client_protocol::MINDSPACE_ISSUE_PAGE_MAX).contains(&value)
            })
            && offset.is_none_or(|value| value <= 1_000_000) => {}
        ClientCommand::ReadMindSpaceIssue {
            query_id,
            space_id,
            issue_id,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(issue_id) => {}
        ClientCommand::DecideMindSpaceIssue {
            query_id,
            space_id,
            issue_id,
            issue_revision,
            reason,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(issue_id)
            && *issue_revision > 0
            && valid_mindspace_reason(reason) => {}
        ClientCommand::ReassessMindSpaceIssue {
            query_id,
            space_id,
            issue_id,
            issue_revision,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(issue_id)
            && *issue_revision > 0 => {}
        ClientCommand::CreateMindSpaceNote {
            query_id,
            space_id,
            directory,
            filename,
            title,
            content,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_directory(directory)
            && valid_mindspace_filename(filename)
            && !title.trim().is_empty()
            && title.chars().count()
                <= leveler_client_protocol::MINDSPACE_TITLE_MAX_CHARS as usize
            && !content.trim().is_empty()
            && content.len() <= leveler_client_protocol::MINDSPACE_NOTE_MAX_BYTES as usize => {}
        ClientCommand::UpdateMindSpaceNote {
            query_id,
            space_id,
            node_id,
            content,
            expected_content_hash,
            expected_revision_id,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(node_id)
            && !content.is_empty()
            && content.len() <= leveler_client_protocol::MINDSPACE_NOTE_MAX_BYTES as usize
            && valid_mindspace_hash(expected_content_hash)
            && valid_mindspace_id(expected_revision_id) => {}
        ClientCommand::RestoreMindSpaceRevision {
            query_id,
            space_id,
            node_id,
            revision_id,
            expected_content_hash,
            expected_revision_id,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(node_id)
            && valid_mindspace_id(revision_id)
            && valid_mindspace_hash(expected_content_hash)
            && valid_mindspace_id(expected_revision_id) => {}
        ClientCommand::CreateMindSpaceDirectory {
            query_id,
            space_id,
            parent,
            name,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_directory(parent)
            && !name.trim().is_empty()
            && name.len() <= 128
            && !name.chars().any(|character| {
                character.is_control() || character == '/' || character == '\\'
            }) => {}
        ClientCommand::RenameMindSpaceNode {
            query_id,
            space_id,
            node_id,
            new_name,
            expected_content_hash,
            expected_revision_id,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(node_id)
            && !new_name.trim().is_empty()
            && new_name.len() <= 256
            && !new_name.chars().any(|character| {
                character.is_control() || character == '/' || character == '\\'
            })
            && expected_content_hash
                .as_deref()
                .is_none_or(valid_mindspace_hash)
            && expected_revision_id
                .as_deref()
                .is_none_or(valid_mindspace_id) => {}
        ClientCommand::MoveMindSpaceNode {
            query_id,
            space_id,
            node_id,
            target_directory,
            expected_content_hash,
            expected_revision_id,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(node_id)
            && !target_directory.trim().is_empty()
            && target_directory.len() <= 512
            && !target_directory.chars().any(char::is_control)
            && expected_content_hash
                .as_deref()
                .is_none_or(valid_mindspace_hash)
            && expected_revision_id
                .as_deref()
                .is_none_or(valid_mindspace_id) => {}
        ClientCommand::RenameMindSpaceDirectory {
            query_id,
            space_id,
            directory,
            new_name,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && !directory.trim().is_empty()
            && directory.len() <= 512
            && !directory.chars().any(char::is_control)
            && !new_name.trim().is_empty()
            && new_name.len() <= 128
            && !new_name.chars().any(|character| {
                character.is_control() || character == '/' || character == '\\'
            }) => {}
        ClientCommand::MoveMindSpaceDirectory {
            query_id,
            space_id,
            directory,
            target_parent,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && !directory.trim().is_empty()
            && directory.len() <= 512
            && !directory.chars().any(char::is_control)
            && !target_parent.trim().is_empty()
            && target_parent.len() <= 512
            && !target_parent.chars().any(char::is_control) => {}
        ClientCommand::DeleteMindSpaceNode {
            query_id,
            space_id,
            node_id,
            expected_content_hash,
            expected_revision_id,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(node_id)
            && expected_content_hash
                .as_deref()
                .is_none_or(valid_mindspace_hash)
            && expected_revision_id
                .as_deref()
                .is_none_or(valid_mindspace_id) => {}
        ClientCommand::DeleteMindSpaceDirectory {
            query_id,
            space_id,
            directory,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && !directory.trim().is_empty()
            && directory.len() <= 512
            && !directory.chars().any(char::is_control) => {}
        ClientCommand::RestoreMindSpaceTrash {
            query_id,
            space_id,
            trash_id,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && leveler_mindspace::ids::validate_id("op", trash_id).is_ok() => {}
        ClientCommand::SetMindSpaceAutoCommit {
            query_id, space_id, ..
        } if valid_desktop_query_id(query_id) && valid_mindspace_space(space_id) => {}
        ClientCommand::QueryMindSpaceHealth {
            query_id, space_id, ..
        } if valid_desktop_query_id(query_id) && valid_mindspace_space(space_id) => {}
        ClientCommand::PreviewMindSpaceLayoutMigration {
            query_id, space_id, ..
        } if valid_desktop_query_id(query_id) && valid_mindspace_space(space_id) => {}
        ClientCommand::ApplyMindSpaceLayoutMigration {
            query_id,
            space_id,
            expected_plan_hash,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_hash(expected_plan_hash) => {}
        ClientCommand::ReassessMindSpaceProposal {
            query_id,
            space_id,
            proposal_id,
            expected_content_hash,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(proposal_id)
            && valid_mindspace_hash(expected_content_hash) => {}
        ClientCommand::ListMindSpaceAssets {
            query_id,
            space_id,
            parse_status,
            limit,
            offset,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_filter(parse_status)
            && limit.is_none_or(|value| (1..=200).contains(&value))
            && offset.is_none_or(|value| value <= 1_000_000) => {}
        ClientCommand::ReadMindSpaceAsset {
            query_id,
            space_id,
            asset_id,
            max_original_bytes,
            max_chunks,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(asset_id)
            && max_original_bytes.is_none_or(|value| value <= 8 * 1024 * 1024)
            && max_chunks.is_none_or(|value| (1..=200).contains(&value)) => {}
        ClientCommand::SearchMindSpaceAssets {
            query_id,
            space_id,
            query,
            limit,
            offset,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && !query.trim().is_empty()
            && query.chars().count()
                <= leveler_client_protocol::MINDSPACE_SEARCH_QUERY_MAX_CHARS as usize
            && limit.is_none_or(|value| (1..=100).contains(&value))
            && offset.is_none_or(|value| value <= 100_000) => {}
        ClientCommand::ImportMindSpaceAsset {
            query_id,
            space_id,
            path,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_asset_path(path) => {}
        ClientCommand::RetryMindSpaceAsset {
            query_id,
            space_id,
            asset_id,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(asset_id) => {}
        ClientCommand::ExtractMindSpaceAsset {
            query_id,
            space_id,
            asset_id,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(asset_id) => {}
        ClientCommand::ForgetMindSpaceAsset {
            query_id,
            space_id,
            asset_id,
            expected_content_hash,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(asset_id)
            && valid_mindspace_hash(expected_content_hash) => {}
        ClientCommand::ProposeMindSpaceAsset {
            query_id,
            space_id,
            asset_id,
            focus,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(asset_id)
            && focus.as_ref().is_none_or(|value| {
                value.chars().count() <= 200 && !value.chars().any(char::is_control)
            }) => {}
        ClientCommand::RequestMindSpaceVisualAnalysis {
            query_id,
            space_id,
            asset_id,
            expected_content_hash,
            kind,
            pages,
            page_range,
            model,
            question,
            operation_id,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(asset_id)
            && valid_mindspace_hash(expected_content_hash)
            && matches!(kind.as_str(), "ocr" | "understand")
            && pages.as_ref().is_none_or(|values| {
                values.len()
                    <= usize::from(leveler_client_protocol::MINDSPACE_VISUAL_PAGES_HARD_MAX)
                    && values.iter().all(|page| (1..=2000).contains(page))
            })
            && page_range.as_ref().is_none_or(|range| {
                range.start >= 1
                    && range.end >= range.start
                    && range.end <= 2000
                    && range.end - range.start
                        < u32::from(leveler_client_protocol::MINDSPACE_VISUAL_PAGES_HARD_MAX)
            })
            && model.as_ref().is_none_or(|value| {
                value.len() <= 128 && value.contains('/') && !value.chars().any(char::is_control)
            })
            && question.as_ref().is_none_or(|value| {
                value.chars().count()
                    <= leveler_client_protocol::MINDSPACE_VISUAL_QUESTION_MAX_CHARS as usize
                    && !value.chars().any(char::is_control)
            })
            && operation_id.as_ref().is_none_or(|value| {
                !value.is_empty()
                    && value.len() <= 128
                    && value.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
                    })
            }) => {}
        ClientCommand::ConsentMindSpaceVisualAnalysis {
            query_id,
            space_id,
            asset_id,
            task_id,
            expected_content_hash,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(asset_id)
            && leveler_mindspace::ids::validate_id("vst", task_id).is_ok()
            && valid_mindspace_hash(expected_content_hash) => {}
        ClientCommand::CancelMindSpaceVisualAnalysis {
            query_id,
            space_id,
            asset_id,
            task_id,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_id(asset_id)
            && task_id
                .as_ref()
                .is_none_or(|value| leveler_mindspace::ids::validate_id("vst", value).is_ok()) => {}
        ClientCommand::QueryMindSpaceBackups {
            query_id, space_id, ..
        } if valid_desktop_query_id(query_id) && valid_mindspace_space(space_id) => {}
        ClientCommand::CreateMindSpaceBackup {
            query_id, space_id, ..
        } if valid_desktop_query_id(query_id) && valid_mindspace_space(space_id) => {}
        ClientCommand::VerifyMindSpaceBackup {
            query_id,
            space_id,
            backup_id,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_backup_id(backup_id) => {}
        ClientCommand::PreviewMindSpaceRestore {
            query_id,
            space_id,
            backup_id,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_backup_id(backup_id) => {}
        ClientCommand::ApplyMindSpaceRestore {
            query_id,
            space_id,
            backup_id,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_space(space_id)
            && valid_mindspace_backup_id(backup_id) => {}
        ClientCommand::QueryMindSpaceCutover { query_id, .. }
        | ClientCommand::ApplyMindSpaceCutover { query_id, .. }
            if valid_desktop_query_id(query_id) => {}
        ClientCommand::QueryMindSpaceUsage {
            query_id,
            since,
            until,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_mindspace_timestamp(since)
            && valid_mindspace_timestamp(until) => {}
        // Memory management from the MindSpace window uses the same typed
        // runtime memory commands as the chat overlay; the bridge only bounds
        // their shape. Scope, path, hash, authorization and storage stay with
        // the runtime.
        ClientCommand::QueryMemory { query_id, .. } if valid_desktop_query_id(query_id) => {}
        ClientCommand::ReadMemoryFile {
            query_id,
            scope,
            path,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_desktop_memory_scope(scope)
            && valid_desktop_memory_path(path) => {}
        ClientCommand::RememberMemory {
            query_id, content, ..
        } if valid_desktop_query_id(query_id)
            && !content.trim().is_empty()
            && content.len() <= MAX_DESKTOP_MEMORY_NOTE_BYTES => {}
        ClientCommand::RunMemoryDream { query_id, .. } if valid_desktop_query_id(query_id) => {}
        ClientCommand::FlushMemory { query_id, .. } if valid_desktop_query_id(query_id) => {}
        ClientCommand::ToggleMemory { query_id, .. } if valid_desktop_query_id(query_id) => {}
        ClientCommand::ForgetMemory {
            query_id,
            scope,
            path,
            content_hash,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_desktop_memory_scope(scope)
            && valid_desktop_memory_path(path)
            && valid_desktop_memory_hash(content_hash) => {}
        ClientCommand::CorrectMemoryFact {
            query_id,
            path,
            fact,
            new_fact,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_desktop_memory_path(path)
            && valid_desktop_memory_fact(fact)
            && valid_desktop_memory_fact(new_fact) => {}
        ClientCommand::ForgetMemoryFact {
            query_id,
            scope,
            path,
            content_hash,
            fact,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_desktop_memory_scope(scope)
            && valid_desktop_memory_path(path)
            && valid_desktop_memory_hash(content_hash)
            && valid_desktop_memory_fact(fact) => {}
        ClientCommand::ArchiveMemory { query_id, path, .. }
        | ClientCommand::RestoreMemory { query_id, path, .. }
            if valid_desktop_query_id(query_id) && valid_desktop_memory_path(path) => {}
        ClientCommand::PromoteMemory {
            query_id,
            paths,
            title,
            content,
            directory,
            ..
        } if valid_desktop_query_id(query_id)
            && valid_desktop_memory_promotion(paths, title, content, directory.as_deref()) => {}
        ClientCommand::ControlMemoryDream { query_id, .. }
        | ClientCommand::ReindexMemory { query_id, .. }
            if valid_desktop_query_id(query_id) => {}
        _ => anyhow::bail!("command is outside supported desktop scope"),
    }
    if command.session_id().is_some_and(|id| id != session) {
        anyhow::bail!("command session does not match envelope");
    }
    Ok(())
}

fn valid_desktop_query_id(id: &Option<leveler_core::CommandId>) -> bool {
    id.as_ref().is_some_and(valid_desktop_command_id)
}

fn valid_mindspace_backup_id(value: &str) -> bool {
    (1..=96).contains(&value.len())
        && !value.starts_with('.')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn valid_mindspace_timestamp(value: &Option<String>) -> bool {
    value.as_ref().is_none_or(|text| {
        text.len() <= 64
            && !text.chars().any(char::is_control)
            && chrono::DateTime::parse_from_rfc3339(text).is_ok()
    })
}

fn valid_mindspace_id(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

fn valid_mindspace_space(value: &Option<String>) -> bool {
    value.as_ref().is_none_or(|value| valid_mindspace_id(value))
}

fn valid_mindspace_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn valid_mindspace_reason(value: &Option<String>) -> bool {
    value.as_ref().is_none_or(|value| {
        value.chars().count() <= leveler_client_protocol::MINDSPACE_REASON_MAX_CHARS as usize
    })
}

fn valid_mindspace_asset_path(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 4096
        && !trimmed
            .chars()
            .any(|character| character == '\0' || character.is_control())
        && std::path::Path::new(trimmed).is_absolute()
}

fn valid_mindspace_filter(value: &Option<String>) -> bool {
    value.as_ref().is_none_or(|value| {
        value.len() <= 32
            && value
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    })
}

fn valid_mindspace_directory(value: &Option<String>) -> bool {
    value.as_ref().is_none_or(|value| {
        value.len() <= leveler_client_protocol::MINDSPACE_PATH_MAX_BYTES as usize
            && !value.chars().any(|character| character.is_control())
    })
}

fn valid_mindspace_filename(value: &Option<String>) -> bool {
    value.as_ref().is_none_or(|value| {
        !value.trim().is_empty()
            && value.chars().count()
                <= leveler_client_protocol::MINDSPACE_FILENAME_MAX_CHARS as usize
            && value.len() <= leveler_client_protocol::MINDSPACE_PATH_MAX_BYTES as usize
            && !value.chars().any(|character| character.is_control())
    })
}

/// A user shell execution id is the Runtime's own `ush-<uuid>` identity. The
/// adapter never invents one; it only refuses a shape the Runtime could not
/// have issued.
fn valid_desktop_user_shell_execution(value: &str) -> bool {
    value.starts_with("ush-")
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn desktop_user_shell_identity(
    params: &Value,
) -> anyhow::Result<(SessionId, leveler_core::UserShellId)> {
    let object = params
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("user shell request must be an object"))?;
    anyhow::ensure!(
        object.len() == 2
            && object.contains_key("session_id")
            && object.contains_key("execution_id"),
        "invalid user shell request fields"
    );
    let session = SessionId::new(required_string(params, "session_id")?);
    let execution = required_string(params, "execution_id")?;
    anyhow::ensure!(
        valid_desktop_user_shell_execution(execution),
        "invalid user shell execution id"
    );
    Ok((session, leveler_core::UserShellId::new(execution)))
}

/// Parse one interactive terminal input step. Bytes are validated for the
/// wire bound and forwarding shape only; they are never inspected as text,
/// logged, or persisted.
fn parse_user_shell_input(
    params: &Value,
) -> anyhow::Result<(
    SessionId,
    leveler_core::UserShellId,
    leveler_client_protocol::UserShellPtyInput,
)> {
    let object = params
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("user shell input must be an object"))?;
    anyhow::ensure!(
        object.len() == 3
            && object.contains_key("session_id")
            && object.contains_key("execution_id")
            && object.contains_key("input"),
        "invalid user shell input fields"
    );
    let (session, execution) = {
        let identity = json!({
            "session_id": object["session_id"].clone(),
            "execution_id": object["execution_id"].clone(),
        });
        desktop_user_shell_identity(&identity)?
    };
    let input = object["input"]
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("user shell input must be an object"))?;
    let operation = input
        .get("operation")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("user shell input operation is required"))?;
    let typed = match operation {
        "write" => {
            use base64::Engine as _;
            anyhow::ensure!(
                input.len() == 2 && input.contains_key("data_base64"),
                "invalid user shell write fields"
            );
            let encoded = input["data_base64"]
                .as_str()
                .filter(|value| !value.is_empty() && value.len() <= 90 * 1024)
                .ok_or_else(|| anyhow::anyhow!("invalid user shell input bytes"))?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(encoded.as_bytes())
                .map_err(|_| anyhow::anyhow!("invalid user shell input encoding"))?;
            anyhow::ensure!(
                (1..=MAX_DESKTOP_USER_SHELL_INPUT_BYTES).contains(&bytes.len()),
                "user shell input must be 1..65536 bytes"
            );
            leveler_client_protocol::UserShellPtyInput::Write {
                data_base64: encoded.to_string(),
            }
        }
        "resize" => {
            anyhow::ensure!(
                input.len() == 3 && input.contains_key("cols") && input.contains_key("rows"),
                "invalid user shell resize fields"
            );
            let dimension = |key: &str| -> anyhow::Result<u16> {
                input
                    .get(key)
                    .and_then(Value::as_u64)
                    .and_then(|value| u16::try_from(value).ok())
                    .filter(|value| (1..=1000).contains(value))
                    .ok_or_else(|| anyhow::anyhow!("{key} must be an integer in 1..=1000"))
            };
            leveler_client_protocol::UserShellPtyInput::Resize {
                cols: dimension("cols")?,
                rows: dimension("rows")?,
            }
        }
        _ => anyhow::bail!("unknown user shell input operation"),
    };
    Ok((session, execution, typed))
}

/// The loose shape a discovered skill directory must have to be addressable.
/// This mirrors `leveler_skills::validate_read_name`'s boundary (a single,
/// non-hidden, referenceable component) without importing the registry into
/// the bridge; the runtime validates the exact name again.
fn valid_desktop_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
        })
}

/// A tool-call identity is a provider/host token, not free prose: the query
/// only ever looks it up, but bounding it keeps an answer from being built
/// around a meaningless key.
fn valid_desktop_tool_call_id(call_id: &str) -> bool {
    !call_id.trim().is_empty()
        && call_id.len() <= 256
        && call_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':'))
}

fn valid_desktop_command_id(id: &leveler_core::CommandId) -> bool {
    !id.as_str().trim().is_empty() && id.as_str().len() <= 256
}

/// The memory store's own accept budget for one `/remember` note. The store
/// refuses a larger observation; refusing here names the field earlier.
const MAX_DESKTOP_MEMORY_NOTE_BYTES: usize = 64 * 1024;

/// One user shell command, in bytes. The composer already bounds its own
/// input; this is the adapter's own refusal at the trust boundary.
const MAX_DESKTOP_USER_SHELL_BYTES: usize = 64 * 1024;
/// One interactive input step. The Runtime accepts at most 64 KiB of decoded
/// terminal bytes; base64 of that is at most 87384 bytes.
const MAX_DESKTOP_USER_SHELL_INPUT_BYTES: usize = 64 * 1024;

/// The two scope names the runtime projects. Anything else is not a memory
/// scope rather than a path the store might resolve.
fn valid_desktop_memory_scope(scope: &str) -> bool {
    matches!(scope, "global" | "workspace")
}

/// A memory path is the scope-relative `/`-separated spelling the runtime's
/// listing produced. The runtime revalidates with its own `safe_relative`; this
/// boundary refuses shapes a listing can never contain (absolute, traversal,
/// empty or doubled segments, control characters).
fn valid_desktop_memory_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 1024
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path
            .chars()
            .any(|character| character == '\0' || character.is_control())
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// A forget binds to the BLAKE3 hex digest the preview was read with. The
/// store compares it to the file's current bytes and refuses a changed file.
fn valid_desktop_memory_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// A fact line (or its replacement) is one line of user text inside a memory
/// note. The store matches whole lines and refuses newlines; this boundary
/// bounds the shape before the runtime resolves the target.
const MAX_DESKTOP_MEMORY_FACT_BYTES: usize = 8 * 1024;

fn valid_desktop_memory_fact(fact: &str) -> bool {
    !fact.trim().is_empty()
        && fact.len() <= MAX_DESKTOP_MEMORY_FACT_BYTES
        && !fact.contains('\n')
        && !fact.contains('\r')
        && !fact.contains('\0')
}

/// A promotion target directory is a relative Vault directory like the
/// default `03-Knowledge`. The runtime validates the layout again.
fn valid_desktop_memory_directory(directory: &str) -> bool {
    !directory.is_empty()
        && directory.len() <= 512
        && !directory.starts_with('/')
        && !directory.contains('\\')
        && !directory
            .chars()
            .any(|character| character == '\0' || character.is_control())
        && directory
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

fn valid_desktop_memory_promotion(
    paths: &[String],
    title: &str,
    content: &str,
    directory: Option<&str>,
) -> bool {
    !paths.is_empty()
        && paths.len() <= 32
        && paths.iter().all(|path| valid_desktop_memory_path(path))
        && !title.trim().is_empty()
        && title.chars().count() <= 200
        && !title.chars().any(char::is_control)
        && !content.trim().is_empty()
        && content.len() <= MAX_DESKTOP_MEMORY_NOTE_BYTES
        && directory.is_none_or(valid_desktop_memory_directory)
}

/// The runtime's own focus bound (`FOCUS_MAX_BYTES`). The Desktop composer is
/// the only producer; refusing an over-long focus here means the refusal names
/// the field instead of failing after scope resolution has already run.
const MAX_DESKTOP_REVIEW_FOCUS_BYTES: usize = 8 * 1024;

/// A review id is the runtime's durable identity (`review-<uuid>`). Desktop
/// only echoes ids it received; the boundary refuses a name of the client's
/// own choosing without duplicating the runtime's exact generator.
fn valid_desktop_review_id(id: &str) -> bool {
    id.len() <= 128
        && id.len() > "review-".len()
        && id.starts_with("review-")
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':'))
}

/// A model override names one configured model; the runtime resolves it and
/// fails if it is unknown. The boundary only refuses an unaddressable shape.
fn valid_desktop_model_ref(model: &leveler_model::ModelRef) -> bool {
    !model.provider.trim().is_empty()
        && model.provider.len() <= 256
        && !model.model.trim().is_empty()
        && model.model.len() <= 256
}

/// The review objects a Desktop client may request.
///
/// `Session { session_id: Some(..) }` is deliberately excluded: reviewing
/// another stored session requires that session's workspace to be this
/// runtime's workspace, and the Desktop only presents the selected session.
/// Paths stay workspace-relative; the runtime canonicalizes and revalidates
/// them, and `..` is refused here so a traversal is never even representable.
fn valid_desktop_review_scope(scope: &leveler_client_protocol::UiReviewScope) -> bool {
    use leveler_client_protocol::UiReviewScope;
    match scope {
        UiReviewScope::Auto
        | UiReviewScope::CurrentTask
        | UiReviewScope::Workspace
        | UiReviewScope::Project => true,
        UiReviewScope::Session { session_id } => session_id.is_none(),
        UiReviewScope::Commit { rev } | UiReviewScope::Branch { base: rev } => {
            valid_desktop_rev(rev)
        }
        UiReviewScope::Paths { paths } => {
            !paths.is_empty()
                && paths.len() <= 50
                && paths.iter().all(|path| {
                    !path.is_empty()
                        && path.len() <= 500
                        && !path.starts_with('/')
                        && !path.starts_with('\\')
                        && !path.contains('\0')
                        && !path.split('/').any(|part| part == "..")
                })
        }
    }
}

/// Mirrors the runtime's revision boundary: a rev is a Git name, never an
/// option or free prose.
fn valid_desktop_rev(rev: &str) -> bool {
    let rev = rev.trim();
    !rev.is_empty()
        && rev.len() <= 200
        && !rev.starts_with('-')
        && !rev.chars().any(char::is_control)
}

const MAX_DESKTOP_MCP_COMMAND: usize = 4096;
const MAX_DESKTOP_MCP_ARG: usize = 8192;
const MAX_DESKTOP_MCP_ARGS: usize = 256;
const MAX_DESKTOP_MCP_REFS: usize = 64;
const MAX_DESKTOP_MCP_REF: usize = 256;
const MAX_DESKTOP_MCP_URL: usize = 2048;

fn valid_desktop_mcp_name(name: &str) -> bool {
    leveler_app::mcp_config::validate_name(name).is_ok()
}

fn valid_desktop_mcp_ref(reference: &leveler_client_protocol::mcp::McpNameRef) -> bool {
    !reference.key.is_empty()
        && reference.key.len() <= MAX_DESKTOP_MCP_REF
        && !reference.source.is_empty()
        && reference.source.len() <= MAX_DESKTOP_MCP_REF
}

fn valid_desktop_mcp_spec(spec: &McpServerSpec) -> bool {
    if !valid_desktop_mcp_name(&spec.name) {
        return false;
    }
    match spec.transport {
        McpTransport::Stdio => {
            spec.command.as_deref().is_some_and(|command| {
                !command.trim().is_empty() && command.len() <= MAX_DESKTOP_MCP_COMMAND
            }) && spec.args.len() <= MAX_DESKTOP_MCP_ARGS
                && spec
                    .args
                    .iter()
                    .all(|argument| argument.len() <= MAX_DESKTOP_MCP_ARG)
                && spec.env.len() <= MAX_DESKTOP_MCP_REFS
                && spec.env.iter().all(valid_desktop_mcp_ref)
                && spec.url.is_none()
                && spec.headers.is_empty()
                && spec.bearer_token_env.is_none()
        }
        McpTransport::StreamableHttp => {
            let url = spec.url.as_deref().unwrap_or("");
            !url.trim().is_empty()
                && url.len() <= MAX_DESKTOP_MCP_URL
                && leveler_app::mcp_config::validate_streamable_http_url(url).is_ok()
                && spec.command.is_none()
                && spec.args.is_empty()
                && spec.env.is_empty()
                && spec.headers.len() <= MAX_DESKTOP_MCP_REFS
                && spec.headers.iter().all(valid_desktop_mcp_ref)
                && spec
                    .bearer_token_env
                    .as_ref()
                    .is_none_or(|source| !source.is_empty() && source.len() <= MAX_DESKTOP_MCP_REF)
        }
    }
}

fn valid_desktop_mcp_request(request: &McpRequest) -> bool {
    match request {
        McpRequest::List | McpRequest::Reload => true,
        McpRequest::Reconnect { server } | McpRequest::Remove { server } => {
            valid_desktop_mcp_name(server)
        }
        McpRequest::SetEnabled { server, .. } => valid_desktop_mcp_name(server),
        McpRequest::Add { spec } => valid_desktop_mcp_spec(spec),
        McpRequest::Update {
            original_name,
            spec,
        } => valid_desktop_mcp_name(original_name) && valid_desktop_mcp_spec(spec),
    }
}

const MAX_DESKTOP_SCHEDULE_ID: usize = 256;
const MAX_DESKTOP_SCHEDULE_NAME: usize = 1_024;
const MAX_DESKTOP_SCHEDULE_PATH: usize = 4_096;
const MAX_DESKTOP_SCHEDULE_FIELD: usize = 256;
const MAX_DESKTOP_SCHEDULE_TEXT: usize = 100_000;
const MAX_DESKTOP_SCHEDULE_RUNS: u32 = 500;

fn valid_desktop_schedule_id(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= MAX_DESKTOP_SCHEDULE_ID
}

fn valid_desktop_schedule_field(value: Option<&str>) -> bool {
    value.is_none_or(|value| value.len() <= MAX_DESKTOP_SCHEDULE_FIELD)
}

fn valid_desktop_schedule_action(action: &ScheduleActionWire) -> bool {
    match action {
        ScheduleActionWire::Agent { goal } => {
            !goal.trim().is_empty() && goal.len() <= MAX_DESKTOP_SCHEDULE_TEXT
        }
        ScheduleActionWire::Shell { command } => {
            !command.trim().is_empty() && command.len() <= MAX_DESKTOP_SCHEDULE_TEXT
        }
        ScheduleActionWire::Native { action, input } => {
            !action.trim().is_empty()
                && action.len() <= MAX_DESKTOP_SCHEDULE_FIELD
                && input.len() <= MAX_DESKTOP_SCHEDULE_TEXT
        }
        ScheduleActionWire::Notify { title, body } => {
            !title.trim().is_empty()
                && title.len() <= 120
                && body.len() <= 2_000
                && !title.contains('\0')
                && !body.contains('\0')
        }
        ScheduleActionWire::Email {
            from,
            provider,
            to,
            subject,
            body,
        } => {
            !to.trim().is_empty()
                && to.len() <= 320
                && from.len() <= 320
                && provider.len() <= 64
                && subject.chars().count() <= 512
                && body.len() <= 256 * 1024
                && !to.contains('\0')
                && !from.contains('\0')
                && !subject.contains('\0')
                && !body.contains('\0')
        }
        // R3 Bot automation schedules are managed through the Bot automation
        // surface; the generic Desktop schedule editor does not create them.
        ScheduleActionWire::Bot { .. } => false,
    }
}

fn valid_desktop_schedule_trigger(trigger: &ScheduleTriggerWire) -> bool {
    match trigger {
        ScheduleTriggerWire::Once { at } => {
            !at.trim().is_empty() && at.len() <= MAX_DESKTOP_SCHEDULE_FIELD
        }
        ScheduleTriggerWire::Every { every_secs, anchor } => {
            *every_secs > 0 && valid_desktop_schedule_field(anchor.as_deref())
        }
        ScheduleTriggerWire::Daily { time, timezone } => {
            !time.trim().is_empty()
                && time.len() <= MAX_DESKTOP_SCHEDULE_FIELD
                && valid_desktop_schedule_field(timezone.as_deref())
        }
        ScheduleTriggerWire::Weekly {
            weekdays,
            time,
            timezone,
        } => {
            !weekdays.trim().is_empty()
                && weekdays.len() <= MAX_DESKTOP_SCHEDULE_FIELD
                && !time.trim().is_empty()
                && time.len() <= MAX_DESKTOP_SCHEDULE_FIELD
                && valid_desktop_schedule_field(timezone.as_deref())
        }
        ScheduleTriggerWire::Cron {
            expression,
            timezone,
        } => {
            !expression.trim().is_empty()
                && expression.len() <= MAX_DESKTOP_SCHEDULE_FIELD
                && valid_desktop_schedule_field(timezone.as_deref())
        }
    }
}

fn valid_desktop_schedule_draft(draft: &ScheduleDraft) -> bool {
    !draft.name.trim().is_empty()
        && draft.name.len() <= MAX_DESKTOP_SCHEDULE_NAME
        && !draft.workspace.trim().is_empty()
        && draft.workspace.len() <= MAX_DESKTOP_SCHEDULE_PATH
        && valid_desktop_schedule_action(&draft.action)
        && valid_desktop_schedule_trigger(&draft.trigger)
        && valid_desktop_schedule_field(draft.session_policy.as_deref())
        && valid_desktop_schedule_field(draft.overlap.as_deref())
        && valid_desktop_schedule_field(draft.mode.as_deref())
        && valid_desktop_schedule_field(draft.model.as_deref())
        && valid_desktop_schedule_field(draft.misfire.as_deref())
}

fn valid_desktop_schedule_patch(patch: &SchedulePatch) -> bool {
    patch
        .name
        .as_ref()
        .is_none_or(|name| name.len() <= MAX_DESKTOP_SCHEDULE_NAME)
        && patch
            .workspace
            .as_ref()
            .is_none_or(|workspace| workspace.len() <= MAX_DESKTOP_SCHEDULE_PATH)
        && patch
            .action
            .as_ref()
            .is_none_or(valid_desktop_schedule_action)
        && patch
            .trigger
            .as_ref()
            .is_none_or(valid_desktop_schedule_trigger)
        && valid_desktop_schedule_field(patch.session_policy.as_deref())
        && valid_desktop_schedule_field(patch.overlap.as_deref())
        && valid_desktop_schedule_field(patch.mode.as_deref())
        && valid_desktop_schedule_field(patch.model.as_deref())
        && valid_desktop_schedule_field(patch.misfire.as_deref())
}

fn valid_desktop_schedule_request(request: &ScheduleRequest) -> bool {
    match request {
        ScheduleRequest::List { .. }
        | ScheduleRequest::Status
        | ScheduleRequest::WakeupEnable
        | ScheduleRequest::WakeupDisable
        | ScheduleRequest::WakeupDoctor => true,
        ScheduleRequest::Show { id }
        | ScheduleRequest::Pause { id }
        | ScheduleRequest::Resume { id }
        | ScheduleRequest::RunNow { id }
        | ScheduleRequest::Cancel { id }
        | ScheduleRequest::Remove { id }
        | ScheduleRequest::RevokeGrant { id }
        | ScheduleRequest::Grant { id, .. } => valid_desktop_schedule_id(id),
        ScheduleRequest::Create { draft } => valid_desktop_schedule_draft(draft),
        ScheduleRequest::Update {
            id,
            expected_revision,
            patch,
        } => {
            valid_desktop_schedule_id(id)
                && expected_revision.as_ref().is_none_or(|revision| {
                    !revision.trim().is_empty() && revision.len() <= MAX_DESKTOP_SCHEDULE_FIELD
                })
                && valid_desktop_schedule_patch(patch)
        }
        ScheduleRequest::Runs { definition, limit } => {
            definition
                .as_ref()
                .is_none_or(|id| valid_desktop_schedule_id(id))
                && limit.is_none_or(|limit| (1..=MAX_DESKTOP_SCHEDULE_RUNS).contains(&limit))
        }
        ScheduleRequest::TestNotification { id } => {
            id.as_ref().is_none_or(|id| valid_desktop_schedule_id(id))
        }
        ScheduleRequest::RequestNotificationPermission
        | ScheduleRequest::NotificationPermission => true,
        ScheduleRequest::EmailAuthorize { id, from, provider } => {
            valid_desktop_schedule_id(id)
                && !from.trim().is_empty()
                && from.len() <= 320
                && provider.len() <= 64
                && !from.contains('\0')
                && !provider.contains('\0')
        }
        ScheduleRequest::EmailPreflight {
            from,
            to,
            subject,
            body,
            ..
        } => {
            !to.trim().is_empty()
                && to.len() <= 320
                && from.len() <= 320
                && subject.chars().count() <= 512
                && body.len() <= 256 * 1024
                && !to.contains('\0')
                && !from.contains('\0')
                && !subject.contains('\0')
                && !body.contains('\0')
        }
        ScheduleRequest::ConvertToNotification {
            id,
            expected_revision,
        } => {
            valid_desktop_schedule_id(id)
                && expected_revision.as_ref().is_none_or(|revision| {
                    !revision.trim().is_empty() && revision.len() <= MAX_DESKTOP_SCHEDULE_FIELD
                })
        }
    }
}

fn valid_desktop_image(attachment: &leveler_client_protocol::AttachmentRef) -> bool {
    attachment.kind == leveler_client_protocol::AttachmentKind::Image
        && attachment.mime_type == "image/png"
        && !attachment.id.as_str().is_empty()
        && attachment.id.as_str().len() <= 256
        && !attachment.name.is_empty()
        && attachment.name.len() <= 1024
        && attachment.size_bytes <= 20 * 1024 * 1024
        && attachment.sha256.len() == 64
        && attachment
            .sha256
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        && attachment
            .width
            .is_some_and(|width| (1..=2048).contains(&width))
        && attachment
            .height
            .is_some_and(|height| (1..=2048).contains(&height))
}

/// One message may hand at most this many credentials. A message with more is
/// a data dump, not a request (mirrors the runtime's admission bound).
const MAX_DESKTOP_CAPTURES: usize = 16;
const MAX_DESKTOP_PLACEHOLDER_BYTES: usize = 256;
const MAX_DESKTOP_SECRET_BYTES: usize = 64 * 1024;
const MAX_DESKTOP_SECRET_HINT_BYTES: usize = 128;

/// A capture is well-formed only when every placeholder occupies exactly one
/// span of the message and no two captures share one. The runtime revalidates;
/// this boundary refuses malformed shapes before they can reach the vault.
fn valid_desktop_secret_captures(
    content: &str,
    captures: &[leveler_client_protocol::secret::SecretCapture],
    plaintext_ack: bool,
) -> bool {
    // Capture and plaintext are different decisions for the same bytes; the
    // runtime refuses the combination, so the adapter does too.
    if plaintext_ack && !captures.is_empty() {
        return false;
    }
    if captures.len() > MAX_DESKTOP_CAPTURES {
        return false;
    }
    let mut seen = std::collections::BTreeSet::new();
    for capture in captures {
        if capture.placeholder.is_empty()
            || capture.placeholder.len() > MAX_DESKTOP_PLACEHOLDER_BYTES
            || capture.value.is_empty()
            || capture.value.len() > MAX_DESKTOP_SECRET_BYTES
            || capture
                .key_hint
                .as_ref()
                .is_some_and(|hint| hint.is_empty() || hint.len() > MAX_DESKTOP_SECRET_HINT_BYTES)
            || !seen.insert(capture.placeholder.as_str())
            || content.matches(capture.placeholder.as_str()).count() != 1
        {
            return false;
        }
    }
    true
}

/// `sec_` plus 128 random bits as lowercase hex — the vault's one reference
/// spelling. Anything else is not a reference this host may ask to revoke.
fn valid_desktop_secret_ref(value: &str) -> bool {
    let Some(hex) = value.strip_prefix("sec_") else {
        return false;
    };
    hex.len() == 32
        && hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// The configured model refs, read through the same config authority the
/// runtime uses. No session and no runtime process are created.
fn model_list_payload(layout: Layout) -> anyhow::Result<Value> {
    let project_workspace = layout.primary_workspace().map(std::path::Path::to_path_buf);
    let config = leveler_app::ConfigManager::load(layout)?;
    let snapshot = config.snapshot();
    let mut models = snapshot.registry.model_refs();
    models.sort_by_key(|model| model.to_string());
    let configured_default = snapshot
        .loaded
        .default_model
        .as_deref()
        .and_then(leveler_model::ModelRef::parse);
    let default_model = match project_workspace.as_deref() {
        Some(workspace) => match snapshot.project_default_model(Some(workspace)) {
            Ok(Some(model)) => Some(model),
            Ok(None) => effective_default_model(configured_default, &models),
            Err(_) => None,
        },
        None => effective_default_model(configured_default, &models),
    };
    let thinking = models
        .iter()
        .map(|model| {
            let profile = snapshot.registry.profile_snapshot(model)?;
            let state = leveler_app::ui_thinking_state(Some(&profile), None);
            Ok::<_, anyhow::Error>(json!({"model": model, "state": state}))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(json!({
        "models": models,
        "default_model": default_model,
        "thinking": thinking,
    }))
}

/// The deterministic effective default for new sessions: the configured
/// default when this environment resolves it, else the first configured model
/// in stable order.
fn effective_default_model(
    configured: Option<leveler_model::ModelRef>,
    sorted_models: &[leveler_model::ModelRef],
) -> Option<leveler_model::ModelRef> {
    if let Some(preferred) = configured
        && sorted_models.contains(&preferred)
    {
        return Some(preferred);
    }
    sorted_models.first().cloned()
}

/// The host-side credential scan the Desktop UI uses for its review. It reuses
/// the exact detector the TUI and the runtime admission use, and returns only
/// masks, names and spans — never the value.
fn secret_scan_payload(content: &str) -> Value {
    use leveler_core::SecretLevel;
    let findings = leveler_core::detect_secrets(content);
    // The value is not an instruction: blank its span before deriving the use
    // scope, exactly as the runtime does.
    let mut scope_text = content.to_string();
    for finding in findings.iter().rev() {
        if finding.start < finding.end && finding.end <= scope_text.len() {
            scope_text.replace_range(
                finding.start..finding.end,
                &" ".repeat(finding.end - finding.start),
            );
        }
    }
    let items = findings
        .iter()
        .map(|finding| {
            // Byte offsets are Rust-side; the renderer slices UTF-16. Both are
            // reported so a client never has to convert one into the other.
            let start_utf16 = content[..finding.start].encode_utf16().count();
            let end_utf16 = content[..finding.end].encode_utf16().count();
            json!({
                "start": finding.start,
                "end": finding.end,
                "start_utf16": start_utf16,
                "end_utf16": end_utf16,
                "level": match finding.level {
                    SecretLevel::HighConfidence => "high_confidence",
                    SecretLevel::Ambiguous => "ambiguous",
                },
                "kind": format!("{:?}", finding.kind),
                "key": finding.key,
                "masked": leveler_core::masked_secret(finding.value(content)),
            })
        })
        .collect::<Vec<_>>();
    json!({
        "findings": items,
        "use_targets": leveler_core::dotenv_targets_in(&scope_text),
        "use_fields": leveler_core::dotenv_fields_in(&scope_text),
    })
}

/// Read the authoritative session snapshot, retrying only the liveness
/// timeout of this read-only request. A slow runtime did not fail and its
/// work did not stop; the client keeps retrying until the runtime answers, so
/// a lagged stream converges on its own without restarting anything.
async fn snapshot_with_retry(
    client: &leveler_local_transport::LocalSocketRuntimeClient,
    session: &SessionId,
) -> Result<leveler_client_protocol::UiSessionSnapshot, leveler_client_protocol::ClientError> {
    let mut delay = std::time::Duration::from_millis(250);
    let mut reported = false;
    loop {
        match client.snapshot_detailed(session).await {
            Ok(snapshot) => return Ok(snapshot),
            Err(leveler_local_transport::SnapshotError::Timeout { timeout_ms }) => {
                if !reported {
                    tracing::warn!(
                        session = %session,
                        timeout_ms,
                        "local runtime snapshot read timed out; retrying as a read-only request"
                    );
                    reported = true;
                }
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(std::time::Duration::from_secs(5));
            }
            Err(leveler_local_transport::SnapshotError::Failed(error)) => return Err(error),
        }
    }
}

struct Bridge {
    home: leveler_core::LevelerHome,
    config_dir: Option<PathBuf>,
    client: Option<Arc<LocalSocketRuntimeClient>>,
    layout: Option<Layout>,
    selected: Option<SessionId>,
    knowledge: Option<Arc<LocalSocketRuntimeClient>>,
    terminal_clients: std::collections::HashMap<(SessionId, String), Arc<LocalSocketRuntimeClient>>,
    subscription: Option<JoinHandle<()>>,
    bot_subscription: Option<JoinHandle<()>>,
    /// The identity the attached runtime reported at install time. It is a
    /// diagnostic snapshot, not liveness: readiness is re-proven by the
    /// request or snapshot that follows the attach.
    runtime_info: Option<leveler_client_protocol::RuntimeInfo>,
    output: mpsc::Sender<Value>,
    storage: Arc<tokio::sync::Mutex<crate::desktop_storage::StorageMaintenance>>,
    /// Shared browser verification handle for settings view/test connections.
    browser: Arc<leveler_browser::Browser>,
    browser_tests: crate::desktop_browser::BrowserTests,
}
impl Drop for Bridge {
    fn drop(&mut self) {
        self.clear_subscription();
        self.clear_bot_subscription();
        // Cancel in-flight test connections; dropping their futures reaps the
        // probe process group and removes the temporary isolated profile.
        for (_, token) in self
            .browser_tests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
        {
            token.cancel();
        }
    }
}
impl Bridge {
    /// Publish one connection-plane fact to the Desktop.
    ///
    /// The child process owning this bridge is NOT evidence of a usable
    /// runtime: the renderer only enables work when the runtime state says it
    /// answered a handshake and a real operation. These frames are the one
    /// path that state travels on.
    fn emit_connection(&self, runtime: Value) {
        let _ = self
            .output
            .try_send(json!({"event": "connection", "runtime": runtime}));
    }

    /// State the evidence a Desktop needs: which runtime answered, with which
    /// build, protocol and process identity.
    fn emit_ready(&self, resumed: bool) {
        let (Some(info), Some(layout)) = (&self.runtime_info, &self.layout) else {
            return;
        };
        self.emit_connection(ready_report(info, layout, resumed));
    }

    /// State a failed attach with a typed cause. The request that failed also
    /// returns an error; this frame exists so the connection surface can stay
    /// terminal after the toast/error is dismissed, and so a retry has real
    /// facts to check.
    fn emit_ensure_failure(&self, error: &anyhow::Error, next_step: &'static str) {
        let report = ensure_failure_report(error);
        let mut frame = json!({
            "state": report.0,
            "failure": report.1,
            "next_step": next_step,
        });
        if let Some(ensure) = error.downcast_ref::<EnsureError>() {
            let lifecycle = RuntimeLifecycleState::from_ensure_error(ensure);
            frame["lifecycle"] = json!(lifecycle.as_str());
            frame["lifecycle_next_step"] = json!(lifecycle.next_step().as_str());
        }
        self.emit_connection(frame);
    }

    fn clear_subscription(&mut self) {
        if let Some(handle) = self.subscription.take() {
            handle.abort();
        }
        self.selected = None;
    }
    fn launch(&self) -> anyhow::Result<DetachedRuntimeLaunch> {
        Ok(DetachedRuntimeLaunch {
            executable: std::env::current_exe()?,
            ready_prefix: "leveler-desktop-ready".into(),
        })
    }
    fn layout_for(&self, workspace: Option<&str>) -> anyhow::Result<Layout> {
        match workspace {
            None => Ok(Layout::no_workspace(
                self.home.clone(),
                self.config_dir.clone(),
            )),
            Some(path) => {
                let root = std::fs::canonicalize(path)?;
                anyhow::ensure!(root.is_dir(), "workspace must be a directory");
                Ok(Layout::ephemeral(
                    root,
                    self.config_dir.clone(),
                    self.home.root(),
                ))
            }
        }
    }
    async fn install(
        &mut self,
        client: LocalSocketRuntimeClient,
        layout: Layout,
    ) -> anyhow::Result<Value> {
        let info = LocalRuntimeService::runtime_info(&client).await?;
        client.set_reviver(Arc::new(DaemonReviver::new(
            layout.clone(),
            self.launch()?,
            Arc::new(DesktopHandoff(self.output.clone())),
        )));
        self.clear_subscription();
        self.client = Some(Arc::new(client));
        self.layout = Some(layout.clone());
        self.runtime_info = Some(info.clone());
        if self.bot_subscription.is_some() {
            self.clear_bot_subscription();
            let reason = match self.subscribe_bots().await {
                Ok(()) => "resync",
                Err(_) => "disconnected",
            };
            let _ = self
                .output
                .send(json!({"event":"bots_changed","data":{"reason":reason}}))
                .await;
        }
        Ok(json!({"runtime_info": info, "source_id": layout.database_path().display().to_string()}))
    }
    fn clear_bot_subscription(&mut self) {
        if let Some(task) = self.bot_subscription.take() {
            task.abort();
        }
    }

    async fn subscribe_bots(&mut self) -> anyhow::Result<()> {
        if self
            .bot_subscription
            .as_ref()
            .is_some_and(|task| !task.is_finished())
        {
            return Ok(());
        }
        let client = match self.client() {
            Ok(client) => client,
            Err(_) => self.knowledge_client().await?,
        };
        let mut events = client.subscribe_bots().await?;
        let output = self.output.clone();
        self.bot_subscription = Some(tokio::spawn(async move {
            use leveler_client_protocol::RuntimeEvent;
            use tokio::sync::broadcast::error::RecvError;
            loop {
                let event = events.recv().await;
                let closed = matches!(event, Err(RecvError::Closed));
                let reason = match event {
                    Ok(RuntimeEvent::BotProjectionChanged { .. }) => "changed",
                    Ok(RuntimeEvent::RuntimeReconnected { .. }) => "reconnected",
                    Ok(RuntimeEvent::RuntimeLinkChanged { .. }) | Err(RecvError::Closed) => {
                        "disconnected"
                    }
                    Err(RecvError::Lagged(_)) => "resync",
                    _ => continue,
                };
                if output
                    .send(json!({"event":"bots_changed","data":{"reason":reason}}))
                    .await
                    .is_err()
                    || closed
                {
                    break;
                }
            }
        }));
        Ok(())
    }

    /// Forward one typed `ManageBots` request and wait for the matching
    /// `BotManaged` answer on the trusted-local Bot stream. No Bot state is
    /// cached or interpreted in the bridge; domain validation stays in Host.
    async fn bot_manage(&mut self, params: Value) -> anyhow::Result<Value> {
        let request: leveler_client_protocol::bot::BotRequest =
            serde_json::from_value(params.get("request").cloned().unwrap_or(Value::Null))?;
        let query_id = params
            .get("query_id")
            .and_then(Value::as_str)
            .map(leveler_client_protocol::CommandId::new)
            .unwrap_or_else(leveler_client_protocol::CommandId::generate);
        let client = match self.client() {
            Ok(client) => client,
            Err(_) => self.knowledge_client().await?,
        };
        let requester = SessionId::new(leveler_client_protocol::bot::WORKSPACE_CHANNEL);
        let mut events = client
            .subscribe_bots()
            .await
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        client
            .send(ClientCommand::ManageBots {
                requester_session_id: requester,
                query_id: query_id.clone(),
                request: Box::new(request),
            })
            .await?;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                anyhow::bail!("Bot request timed out; refresh before retrying");
            }
            match tokio::time::timeout(remaining, events.recv()).await {
                Ok(Ok(leveler_client_protocol::RuntimeEvent::BotManaged {
                    query_id: answered,
                    response,
                    ..
                })) if answered == query_id => {
                    return Ok(serde_json::to_value(*response)?);
                }
                Ok(Ok(_)) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                    continue;
                }
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                    anyhow::bail!("Bot response stream closed");
                }
                Err(_) => anyhow::bail!("Bot request timed out; refresh before retrying"),
            }
        }
    }

    fn client(&self) -> anyhow::Result<Arc<LocalSocketRuntimeClient>> {
        self.client
            .clone()
            .ok_or_else(|| anyhow::anyhow!("connect a runtime first"))
    }
    fn watch(&mut self, session: SessionId) -> anyhow::Result<()> {
        self.clear_subscription();
        let client = self.client()?;
        let mut events = client.subscribe_session(&session);
        let output = self.output.clone();
        let layout = self.layout.clone();
        self.selected = Some(session.clone());
        self.subscription = Some(tokio::spawn(async move {
            loop {
                let payload = match events.recv().await {
                    Ok(mut event) => {
                        // Desktop submits opaque refs; local preview paths are
                        // terminal-only metadata, never renderer authority.
                        if let leveler_client_protocol::RuntimeEvent::AttachmentAdded {
                            attachment,
                            ..
                        } = &mut event
                        {
                            attachment.source_path = None;
                            attachment.preview_path = None;
                        }
                        // Link-level facts travel on the connection plane, not
                        // as session runtime events: the renderer has exactly
                        // one place that decides whether work is allowed.
                        match &event {
                            leveler_client_protocol::RuntimeEvent::RuntimeLinkChanged { link } => {
                                json!({"event":"connection", "runtime": link_report(link)})
                            }
                            leveler_client_protocol::RuntimeEvent::RuntimeReconnected {
                                runtime_build,
                                runtime_restarted,
                            } => {
                                // A reconnect is Ready only with fresh facts: the
                                // runtime that answered may be a new process on
                                // a new build. Re-read its identity instead of
                                // presenting install-time values as current.
                                let mut report = match client.runtime_info().await {
                                    Ok(info) => match &layout {
                                        Some(layout) => ready_report(&info, layout, true),
                                        None => json!({
                                            "state": "ready",
                                            "resumed": true,
                                            "build": runtime_build,
                                        }),
                                    },
                                    Err(_) => json!({
                                        "state": "ready",
                                        "resumed": true,
                                        "build": runtime_build,
                                    }),
                                };
                                report["runtime_restarted"] = json!(runtime_restarted);
                                json!({"event":"connection", "runtime": report, "session_id": session})
                            }
                            leveler_client_protocol::RuntimeEvent::SessionResyncFailed {
                                error,
                                retryable,
                            } => {
                                if *retryable {
                                    // The runtime missed the read bound; the
                                    // transport keeps retrying and the UI says
                                    // the state is syncing, not failed.
                                    json!({"event":"session_syncing", "session_id": session, "data": {
                                        "error": error,
                                    }})
                                } else {
                                    json!({"event":"connection", "runtime": {
                                        "state": "restore_failed",
                                        "message": error,
                                    }, "session_id": session})
                                }
                            }
                            _ => json!({"event":"runtime", "session_id":session, "data":event}),
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        // Events were dropped in-process. The view is stale
                        // immediately: say so, then retry the read-only
                        // snapshot until canonical state is recovered.
                        let _ = output.send(json!({
                            "event":"session_syncing",
                            "session_id": session,
                            "data": {"error": format!("event stream lagged ({skipped} events); resynchronizing authoritative state")},
                        })).await;
                        match snapshot_with_retry(&client, &session).await {
                            Ok(snapshot) => {
                                json!({"event":"snapshot", "session_id":session, "data":snapshot})
                            }
                            Err(error) => {
                                json!({"event":"error", "session_id":session, "error":{"message":error.to_string(),"kind":"resync"}})
                            }
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                if output.send(payload).await.is_err() {
                    break;
                }
            }
        }));
        Ok(())
    }
    // Keep the global knowledge subscription independent of chat selection.
    // The no-workspace layout uses the same local Runtime Host as other clients.
    async fn knowledge_client(&mut self) -> anyhow::Result<Arc<LocalSocketRuntimeClient>> {
        if let Some(client) = &self.knowledge {
            return Ok(client.clone());
        }
        let layout = self.layout_for(None)?;
        let launch = self.launch()?;
        let handoff = Arc::new(DesktopHandoff(self.output.clone()));
        let client = ensure_desktop_runtime(&layout, &launch, handoff.clone()).await?;
        client.set_reviver(Arc::new(DaemonReviver::new(layout, launch, handoff)));
        let mut events = client.subscribe_mindspace().await?;
        let output = self.output.clone();
        output
            .send(json!({"event":"mindspace_connection","runtime":{"state":"ready"}}))
            .await?;
        tokio::spawn(async move {
            use leveler_client_protocol::RuntimeEvent;
            use tokio::sync::broadcast::error::RecvError;
            loop {
                let frame = match events.recv().await {
                    Ok(RuntimeEvent::RuntimeLinkChanged { link }) => {
                        json!({"event":"mindspace_connection","runtime":link_report(&link)})
                    }
                    Ok(RuntimeEvent::RuntimeReconnected { .. }) => {
                        json!({"event":"mindspace_connection","runtime":{"state":"ready"}})
                    }
                    Ok(event) => {
                        json!({"event":"runtime","session_id":WORKSPACE_CHANNEL,"data":event})
                    }
                    Err(RecvError::Lagged(n)) => {
                        // A lagged receiver is still subscribed. Polling can recover reads,
                        // and pending writes keep their unknown-outcome timeout.
                        json!({"event":"runtime","session_id":WORKSPACE_CHANNEL,"data":{"error":format!("Knowledge event stream lagged by {n}")}})
                    }
                    Err(RecvError::Closed) => break,
                };
                if output.send(frame).await.is_err() {
                    break;
                }
            }
        });
        let client = Arc::new(client);
        self.knowledge = Some(client.clone());
        Ok(client)
    }

    async fn terminal_client(
        &mut self,
        session: &SessionId,
        terminal_id: &str,
    ) -> anyhow::Result<Arc<LocalSocketRuntimeClient>> {
        let key = (session.clone(), terminal_id.to_owned());
        if let Some(client) = self.terminal_clients.get(&key) {
            return Ok(client.clone());
        }
        // The index locates an existing owner; it cannot grant execution. The
        // runtime revalidates the durable session and the host checks PTY ownership.
        // No install/watch call here: terminal I/O must not change UI selection.
        let index = leveler_app::global_task_index::query_global_tasks(&self.home, true).await;
        anyhow::ensure!(
            index.source_errors.is_empty(),
            "terminal source discovery is incomplete"
        );
        let mut sources = index.tasks.iter().filter(|task| &task.id == session);
        let source = sources
            .next()
            .ok_or_else(|| anyhow::anyhow!("terminal session is not registered"))?;
        anyhow::ensure!(
            sources.next().is_none(),
            "terminal session has ambiguous source ownership"
        );
        // The terminal is another Desktop surface on the same source. It must
        // use the Desktop attachment policy: a strict generation handover here
        // could retire the very runtime the main window adopted after an
        // upgrade.
        let layout = leveler_runtime_host::resolve_global_task_layout(
            &self.home,
            &source.source_id,
            session,
            self.config_dir.clone(),
        )
        .await?;
        let client = ensure_desktop_runtime(
            &layout,
            &self.launch()?,
            Arc::new(DesktopHandoff(self.output.clone())),
        )
        .await?;
        client.set_reviver(Arc::new(DaemonReviver::new(
            layout,
            self.launch()?,
            Arc::new(DesktopHandoff(self.output.clone())),
        )));
        let client = Arc::new(client);
        self.terminal_clients.insert(key, client.clone());
        Ok(client)
    }
    /// Start one delivery without blocking the bridge's read loop.
    ///
    /// A command can be interactive: an explicit `/skill` send parks inside
    /// `SubmitMessage` until the same client answers its definition-trust
    /// request. The bridge is the only path that answer can travel, so awaiting
    /// the send on the read loop would deadlock the waiter it is waiting for.
    /// The runtime remains the authority for ordering and ownership; this only
    /// lets the bridge relay the next line while an earlier command is open.
    async fn spawn_delivery(
        &mut self,
        request: Request,
        output: mpsc::Sender<Value>,
    ) -> anyhow::Result<()> {
        let id = request.id;
        let envelope: CommandEnvelope = serde_json::from_value(request.params["envelope"].clone())?;
        let knowledge = request.method == "mindspace";
        let client = if knowledge {
            anyhow::ensure!(
                envelope.session_id.as_str() == WORKSPACE_CHANNEL
                    && envelope.expected_version.is_none(),
                "invalid knowledge channel"
            );
            validate_mindspace_command(&envelope.session_id, &envelope.command)?;
            self.knowledge_client().await?
        } else {
            anyhow::ensure!(
                self.selected.as_ref() == Some(&envelope.session_id),
                "session is not selected"
            );
            validate_command(&envelope.session_id, &envelope.command)?;
            self.client()?
        };
        tokio::spawn(async move {
            let result = if knowledge {
                // Knowledge commands have no chat row for a delivery receipt.
                client.send(envelope.command).await
            } else {
                client.deliver(envelope).await
            };
            let response = match result {
                Ok(()) => json!({"id": id, "ok": true, "result": Value::Null}),
                Err(error) => json!({
                    "id": id,
                    "ok": false,
                    "error": error_payload(&anyhow::Error::new(error)),
                }),
            };
            let _ = output.send(response).await;
        });
        Ok(())
    }

    async fn handle(&mut self, method: &str, params: Value) -> anyhow::Result<Value> {
        match method {
            // Trusted-local Bot management for the Desktop Bots page. The
            // bridge is a local socket peer of the Runtime; host-side handlers
            // still enforce trusted-local, workspace and human-only gates.
            "bots" => self.bot_manage(params).await,
            "bots_subscribe" => {
                self.subscribe_bots().await?;
                Ok(json!({"subscribed":true}))
            }
            "bots_unsubscribe" => {
                self.clear_bot_subscription();
                Ok(json!({"subscribed":false}))
            }
            // Transport liveness only. Desktop uses it to prove a respawned
            // bridge answers before announcing a connection; it touches no
            // runtime, session or durable state.
            "ping" => Ok(json!({"ok": true})),
            "mindspace_reconnect" => {
                self.knowledge = None;
                self.knowledge_client().await?;
                Ok(json!({"ok":true}))
            }
            // Read-only credential review for the Desktop composer. It reuses
            // the runtime's detector and never sends the value back.
            "secret_scan" => {
                let content = required_string(&params, "content")?;
                anyhow::ensure!(
                    content.chars().count() <= 100_000,
                    "content exceeds the message limit"
                );
                Ok(secret_scan_payload(content))
            }
            // A session-less read of the configured models for the composer's
            // picker. The list is the same registry the snapshot advertises;
            // selecting one only becomes a fact when a session is created.
            "models" => {
                let workspace = workspace_param(&params)?;
                model_list_payload(self.layout_for(workspace)?)
            }
            // Provider management is host-side user configuration, not
            // runtime state: the same file `leveler login` edits, read and
            // written through the one shared service. The renderer only ever
            // receives masked facts; a key it sends is written and forgotten.
            "providers" => {
                let layout = self.layout_for(workspace_param(&params)?)?;
                crate::desktop_provider::view(layout, self.client.as_ref(), self.layout.as_ref())
                    .await
            }
            "provider_save" => {
                let layout = self.layout_for(workspace_param(&params)?)?;
                crate::desktop_provider::save(
                    layout,
                    self.client.as_ref(),
                    self.layout.as_ref(),
                    &params,
                )
                .await
            }
            "provider_remove" => {
                let layout = self.layout_for(workspace_param(&params)?)?;
                crate::desktop_provider::remove(
                    layout,
                    self.client.as_ref(),
                    self.layout.as_ref(),
                    &params,
                )
                .await
            }
            // A saved provider or a not-yet-saved draft: first-run must be
            // able to verify a key before it is written anywhere.
            "provider_models" => {
                let layout = self.layout_for(workspace_param(&params)?)?;
                crate::desktop_provider::models(&layout, &params).await
            }
            // A real text + streaming request through the configured route.
            "provider_test" => {
                let layout = self.layout_for(workspace_param(&params)?)?;
                crate::desktop_provider::test(&layout, &params).await
            }
            "default_model_set" => {
                let layout = self.layout_for(workspace_param(&params)?)?;
                crate::desktop_provider::set_default_model(
                    layout,
                    self.client.as_ref(),
                    self.layout.as_ref(),
                    &params,
                )
                .await
            }
            // Explicit apply of the current files to the attached runtime.
            "runtime_reload" => Ok(crate::desktop_provider::reload(self.client.as_ref()).await),
            // Search is a global user setting independent of the session's
            // model. The renderer only ever receives masked facts; a key it
            // sends is written through the shared config transaction.
            "agent_options" => crate::desktop_options::view(&self.home),
            "agent_options_save" => {
                crate::desktop_options::save(&self.home, self.client.as_ref(), &params).await
            }
            "search_settings" => crate::desktop_search::view(&self.home),
            "search_save" => {
                crate::desktop_search::save(&self.home, self.client.as_ref(), &params).await
            }
            // The global Thinking default and the Agent browser product are
            // host config facts. A save goes through the one locked config
            // transaction and reports whether the runtime was asked to reload;
            // the browser adds its real restart scope.
            "thinking_settings" => crate::desktop_thinking::view(&self.home),
            "thinking_settings_save" => {
                crate::desktop_thinking::save(&self.home, self.client.as_ref(), &params).await
            }
            // Goal resource budget: the same global `[limits]` contract the
            // runtime resolves for a run, with project overrides reported
            // read-only. A save is in force from the next run.
            "budget_settings" => crate::desktop_budget::view(self.layout.as_ref()),
            "budget_save" => {
                crate::desktop_budget::save(self.layout.as_ref(), self.client.as_ref(), &params)
                    .await
            }
            "browser_settings" => crate::desktop_browser::view(&self.home, &self.browser),
            "browser_settings_save" => {
                crate::desktop_browser::save(
                    &self.home,
                    self.client.as_ref(),
                    &self.browser,
                    &params,
                )
                .await
            }
            "browser_custom_add" => {
                crate::desktop_browser::add_custom(
                    &self.home,
                    self.client.as_ref(),
                    &self.browser,
                    &params,
                )
                .await
            }
            "browser_custom_remove" => {
                crate::desktop_browser::remove_custom(
                    &self.home,
                    self.client.as_ref(),
                    &self.browser,
                    &params,
                )
                .await
            }
            "browser_test_start" => crate::desktop_browser::start_test(
                &self.home,
                &self.browser,
                &self.browser_tests,
                self.output.clone(),
                &params,
            ),
            "browser_test_cancel" => {
                crate::desktop_browser::cancel_test(&self.browser_tests, &params)
            }
            "browser_profiles" => {
                crate::desktop_browser::profiles_view(&self.home, &self.browser).await
            }
            "browser_profile_create" => {
                crate::desktop_browser::profiles_create(
                    &self.home,
                    self.client.as_ref(),
                    &self.browser,
                    &params,
                )
                .await
            }
            "browser_profile_update" => {
                crate::desktop_browser::profiles_update(
                    &self.home,
                    self.client.as_ref(),
                    &self.browser,
                    &params,
                )
                .await
            }
            "browser_profile_remove" => {
                crate::desktop_browser::profiles_remove(
                    &self.home,
                    self.client.as_ref(),
                    &self.browser,
                    &params,
                )
                .await
            }
            "browser_profile_delete_data" => {
                crate::desktop_browser::profiles_delete_data(&self.home, &self.browser, &params)
                    .await
            }
            "browser_profile_open" => {
                crate::desktop_browser::profiles_open(&self.home, &self.browser, &params).await
            }
            "browser_profile_close" => {
                crate::desktop_browser::profiles_close(&self.home, &self.browser, &params).await
            }
            "browser_profiles_settings" => {
                crate::desktop_browser::profiles_settings(
                    &self.home,
                    self.client.as_ref(),
                    &self.browser,
                    &params,
                )
                .await
            }
            "browser_profile_enable_legacy" => {
                crate::desktop_browser::profiles_enable_legacy(
                    &self.home,
                    self.client.as_ref(),
                    &self.browser,
                    &params,
                )
                .await
            }
            "delete_session" => {
                let source = required_string(&params, "source_id")?;
                let session = SessionId::new(required_string(&params, "session_id")?);
                let (database, workspace) =
                    leveler_app::global_task_index::resolve_global_task_source(
                        &self.home, source, &session,
                    )
                    .await
                    .map_err(|_| anyhow::anyhow!("无法读取会话来源。请刷新会话列表后重试。"))?;
                let connected = self
                    .layout
                    .as_ref()
                    .is_some_and(|layout| layout.database_path() == database);
                let client = if connected {
                    self.client()?
                } else {
                    let layout = self.layout_for(workspace.as_deref()).map_err(|_| {
                        anyhow::anyhow!("会话的工作区文件夹不可用。请恢复该文件夹后删除会话。")
                    })?;
                    anyhow::ensure!(
                        layout.database_path() == database,
                        "无法确认会话的工作区归属。"
                    );
                    Arc::new(
                        leveler_runtime_host::ensure_desktop_runtime(
                            &layout,
                            &self.launch()?,
                            Arc::new(DesktopHandoff(self.output.clone())),
                        )
                        .await?,
                    )
                };
                // Deleting a session also deletes its delivery receipts.
                // Use the existing delete command and confirm against its source.
                let acknowledged = match client
                    .send(ClientCommand::DeleteSession {
                        session_id: session.clone(),
                    })
                    .await
                {
                    Ok(()) => true,
                    Err(ClientError::OutcomeUnknown(_)) => false,
                    Err(error) => return Err(error.into()),
                };
                match leveler_app::global_task_index::resolve_global_task_source(
                    &self.home, source, &session,
                )
                .await
                {
                    Err(ClientError::SessionNotFound(_)) => {
                        if connected && self.selected.as_ref() == Some(&session) {
                            self.clear_subscription();
                        }
                        Ok(Value::Null)
                    }
                    Ok(_) if acknowledged => {
                        anyhow::bail!("会话仍然存在。请确认当前任务和后台任务已停止后重试。")
                    }
                    _ => Err(ClientError::OutcomeUnknown(
                        "无法确认删除结果。请刷新会话列表后查看。".into(),
                    )
                    .into()),
                }
            }
            "connect" => {
                let layout = self.layout_for(workspace_param(&params)?)?;
                // Remember the intended source even if the attach fails, so
                // the user's Retry can re-handshake the same workspace.
                self.layout = Some(layout.clone());
                self.emit_connection(json!({"state": "handshaking"}));
                let client = match ensure_desktop_runtime(
                    &layout,
                    &self.launch()?,
                    Arc::new(DesktopHandoff(self.output.clone())),
                )
                .await
                {
                    Ok(client) => client,
                    Err(error) => {
                        self.emit_ensure_failure(&error, "retry");
                        return Err(error);
                    }
                };
                let result = match self.install(client, layout).await {
                    Ok(result) => result,
                    Err(error) => {
                        self.emit_ensure_failure(&error, "retry");
                        return Err(error);
                    }
                };
                self.emit_ready(false);
                Ok(result)
            }
            "open" => {
                let source = required_string(&params, "source_id")?;
                let session = SessionId::new(required_string(&params, "session_id")?);
                let layout = leveler_runtime_host::resolve_global_task_layout(
                    &self.home,
                    source,
                    &session,
                    self.config_dir.clone(),
                )
                .await?;
                // Keep the intended source for Retry even when this attach
                // fails; a failed handshake must not remove the recovery path.
                self.layout = Some(layout.clone());
                self.emit_connection(json!({"state": "handshaking"}));
                let client = match ensure_desktop_runtime(
                    &layout,
                    &self.launch()?,
                    Arc::new(DesktopHandoff(self.output.clone())),
                )
                .await
                {
                    Ok(client) => client,
                    Err(error) => {
                        self.emit_ensure_failure(&error, "retry");
                        return Err(error);
                    }
                };
                let mut result = match self.install(client, layout).await {
                    Ok(result) => result,
                    Err(error) => {
                        self.emit_ensure_failure(&error, "retry");
                        return Err(error);
                    }
                };
                self.watch(session.clone())?;
                // A session that cannot be read is not a Ready link: the
                // caller must not show a conversation it could not verify.
                let snapshot = match self.client()?.snapshot(&session).await {
                    Ok(snapshot) => snapshot,
                    Err(error) => {
                        self.emit_connection(json!({
                            "state": "restore_failed",
                            "message": error.to_string(),
                        }));
                        return Err(error.into());
                    }
                };
                result["session"] = serde_json::to_value(snapshot)?;
                self.emit_ready(false);
                Ok(result)
            }
            "reconnect_runtime" => {
                // The user-visible retry: a real re-handshake and re-watch,
                // never a timer reset. A session that is still selected is
                // re-read and published as `restored` so the view is
                // authoritative again.
                let layout = self
                    .layout
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("connect a runtime first"))?;
                let selected = self.selected.clone();
                self.emit_connection(json!({"state": "handshaking", "resumed": true}));
                let client = match ensure_desktop_runtime(
                    &layout,
                    &self.launch()?,
                    Arc::new(DesktopHandoff(self.output.clone())),
                )
                .await
                {
                    Ok(client) => client,
                    Err(error) => {
                        self.emit_ensure_failure(&error, "retry");
                        return Err(error);
                    }
                };
                if let Err(error) = self.install(client, layout.clone()).await {
                    self.emit_ensure_failure(&error, "retry");
                    return Err(error);
                }
                if let Some(session) = selected {
                    self.watch(session.clone())?;
                    let snapshot = match self.client()?.snapshot(&session).await {
                        Ok(snapshot) => snapshot,
                        Err(error) => {
                            self.emit_connection(json!({
                                "state": "restore_failed",
                                "message": error.to_string(),
                            }));
                            return Err(error.into());
                        }
                    };
                    let _ = self.output.try_send(json!({
                        "event": "restored",
                        "data": {
                            "source_id": layout.database_path().display().to_string(),
                            "session": snapshot,
                        },
                    }));
                }
                self.emit_ready(true);
                Ok(json!({"ok": true}))
            }
            "create" | "create_identified" => {
                let request_id = params
                    .get("request_id")
                    .filter(|v| !v.is_null())
                    .cloned()
                    .map(serde_json::from_value::<leveler_client_protocol::CommandId>)
                    .transpose()?;
                if method == "create_identified"
                    && request_id.as_ref().is_none_or(|id| id.as_str().is_empty())
                {
                    anyhow::bail!("identified creation requires a nonempty request_id");
                }
                let client = self.client()?;
                let workspace = self
                    .layout
                    .as_ref()
                    .and_then(|layout| layout.primary_workspace());
                let managed_base = params
                    .get("managed_workspace_base")
                    .map(|value| {
                        value.as_str().ok_or_else(|| {
                            anyhow::anyhow!("managed_workspace_base must be a string")
                        })
                    })
                    .transpose()?;
                let workspace = match (workspace, managed_base) {
                    (None, Some(base)) if request_id.is_some() => {
                        CreateWorkspaceSelection::Managed { base: base.into() }
                    }
                    (None, Some(_)) | (Some(_), Some(_)) => {
                        anyhow::bail!("managed workspace requires identified no-project creation")
                    }
                    (None, None) => CreateWorkspaceSelection::None,
                    (Some(root), None) => CreateWorkspaceSelection::Workspace {
                        path: root.display().to_string(),
                    },
                };
                let request = CreateSessionRequest {
                    request_id,
                    permission_contract: None,
                    collaboration: requested_collaboration(&params)?,
                    workspace,
                    goal: params["goal"].as_str().unwrap_or("New task").to_owned(),
                    model: params
                        .get("model")
                        .filter(|value| !value.is_null())
                        .cloned()
                        .map(serde_json::from_value)
                        .transpose()?,
                    mode: params
                        .get("mode")
                        .cloned()
                        .map(serde_json::from_value)
                        .transpose()?
                        .unwrap_or(leveler_client_protocol::PermissionProfile::Assisted),
                    approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
                };
                let bootstrap = client.create_session(request).await?;
                self.watch(bootstrap.session.id.clone())?;
                self.emit_ready(false);
                Ok(serde_json::to_value(bootstrap)?)
            }
            "snapshot" => {
                let session = SessionId::new(required_string(&params, "session_id")?);
                anyhow::ensure!(
                    self.selected.as_ref() == Some(&session),
                    "session is not selected"
                );
                Ok(serde_json::to_value(
                    self.client()?.snapshot(&session).await?,
                )?)
            }
            "create_terminal" | "write_terminal" | "resize_terminal" | "observe_terminal"
            | "close_terminal" => {
                use base64::Engine as _;
                use leveler_client_protocol::{TerminalOperation, TerminalRequest};
                let session_id = SessionId::new(required_string(&params, "session_id")?);
                let dimension = |key: &str| -> anyhow::Result<u16> {
                    params[key]
                        .as_u64()
                        .and_then(|n| u16::try_from(n).ok())
                        .ok_or_else(|| anyhow::anyhow!("{key} must be an integer"))
                };
                let operation = match method {
                    "create_terminal" => TerminalOperation::Create {
                        cols: dimension("cols")?,
                        rows: dimension("rows")?,
                    },
                    "resize_terminal" => TerminalOperation::Resize {
                        cols: dimension("cols")?,
                        rows: dimension("rows")?,
                    },
                    "write_terminal" => {
                        let encoded = required_string(&params, "data_base64")?;
                        anyhow::ensure!(encoded.len() <= 87384, "terminal input exceeds limit");
                        TerminalOperation::Write {
                            data: base64::engine::general_purpose::STANDARD.decode(encoded)?,
                        }
                    }
                    "observe_terminal" => TerminalOperation::Observe {
                        cursor: params["cursor"]
                            .as_u64()
                            .ok_or_else(|| anyhow::anyhow!("cursor must be an unsigned integer"))?,
                        max_bytes: params["max_bytes"]
                            .as_u64()
                            .and_then(|n| usize::try_from(n).ok())
                            .ok_or_else(|| {
                                anyhow::anyhow!("max_bytes must be an unsigned integer")
                            })?,
                    },
                    _ => TerminalOperation::Close,
                };
                let request = TerminalRequest {
                    session_id: session_id.clone(),
                    terminal_id: required_string(&params, "terminal_id")?.into(),
                    operation,
                };
                request.validate().map_err(anyhow::Error::msg)?;
                let client = self
                    .terminal_client(&request.session_id, &request.terminal_id)
                    .await?;
                match client.terminal(request).await? {
                    None => Ok(Value::Null),
                    Some(mut state) => {
                        if method == "close_terminal"
                            && matches!(state.status.as_str(), "exited" | "killed")
                        {
                            self.terminal_clients
                                .remove(&(session_id, state.terminal_id.clone()));
                        }
                        let bytes = std::mem::take(&mut state.data);
                        let mut response = serde_json::to_value(state)?;
                        response.as_object_mut().unwrap().remove("data");
                        response["data_base64"] =
                            Value::String(base64::engine::general_purpose::STANDARD.encode(bytes));
                        Ok(response)
                    }
                }
            }
            // Interactive user shell input. Unlike the session commands this
            // travels as a raw `send`: it is one terminal step, not a durable
            // request, so it gets no command receipt and is never replayed.
            "user_shell_input" => {
                let (session_id, execution_id, input) = parse_user_shell_input(&params)?;
                anyhow::ensure!(
                    self.selected.as_ref() == Some(&session_id),
                    "session is not selected"
                );
                self.client()?
                    .send(ClientCommand::UserShellInput {
                        session_id,
                        execution_id,
                        input,
                    })
                    .await?;
                Ok(json!({"ok": true}))
            }
            "cancel_user_shell" => {
                let (session_id, execution_id) = desktop_user_shell_identity(&params)?;
                anyhow::ensure!(
                    self.selected.as_ref() == Some(&session_id),
                    "session is not selected"
                );
                self.client()?
                    .send(ClientCommand::CancelUserShell {
                        session_id,
                        execution_id,
                    })
                    .await?;
                Ok(json!({"ok": true}))
            }
            "runtime_info" => Ok(serde_json::to_value(
                LocalRuntimeService::runtime_info(self.client()?.as_ref()).await?,
            )?),
            // Resolve a content-addressed image the client was shown a ref for
            // (a user attachment or a tool-returned image). The renderer never
            // receives a path; the runtime's media store owns the bytes, and a
            // malformed key is refused before it touches disk.
            "fetch_attachment" => {
                use base64::Engine as _;
                let sha256 = required_string(&params, "sha256")?;
                anyhow::ensure!(
                    sha256.len() == 64
                        && sha256
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                    "sha256 must be 64 lowercase hex characters"
                );
                let blob = self.client()?.fetch_attachment(sha256).await?;
                Ok(json!({
                    "mime_type": blob.mime_type,
                    "data_base64": base64::engine::general_purpose::STANDARD.encode(&blob.bytes),
                }))
            }
            _ => anyhow::bail!("unknown desktop method: {method}"),
        }
    }
}
fn required_string<'a>(params: &'a Value, key: &str) -> anyhow::Result<&'a str> {
    params[key]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow::anyhow!("{key} must be a nonempty string"))
}

pub(crate) async fn run(config_dir: Option<PathBuf>) -> anyhow::Result<std::process::ExitCode> {
    let (output, mut receiver) = mpsc::channel::<Value>(256);
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(value) = receiver.recv().await {
            let mut line = serde_json::to_vec(&value)?;
            line.push(b'\n');
            stdout.write_all(&line).await?;
            stdout.flush().await?;
        }
        Ok::<_, anyhow::Error>(())
    });
    let home = leveler_core::LevelerHome::resolve(leveler_core::environment());
    let browser = crate::desktop_browser::probe_browser(&home);
    let bridge = Bridge {
        home,
        config_dir,
        client: None,
        layout: None,
        selected: None,
        knowledge: None,
        terminal_clients: Default::default(),
        subscription: None,
        bot_subscription: None,
        runtime_info: None,
        output: output.clone(),
        storage: Default::default(),
        browser: browser.clone(),
        browser_tests: Default::default(),
    };
    let served = serve_requests(bridge, BufReader::new(tokio::io::stdin())).await;
    // Always close any manually opened browser gracefully before the bridge
    // process exits, including protocol/IO error paths.
    browser.shutdown().await;
    drop(output);
    writer.await??;
    served?;
    Ok(std::process::ExitCode::SUCCESS)
}
// Only the owning source can distinguish a running turn from an approval
// wait. Discovery must not write an owner marker, attach, subscribe, or start
// a daemon. Validate the persisted workspace against the discovered store
// before deriving its socket (including the long-home fallback).
fn directory_socket(
    home: &leveler_core::LevelerHome,
    task: &UiGlobalTaskSummary,
) -> Option<PathBuf> {
    let mut layout = Layout::no_workspace(home.clone(), None);
    if let Some(workspace) = &task.primary_workspace {
        let root = std::path::Path::new(workspace);
        if !root.is_absolute() {
            return None;
        }
        let root = root.canonicalize().ok()?;
        layout.state_dir =
            home.project_state_dir(&leveler_project::layout::encode_repo_path(&root));
        layout.repo_root = Some(root);
    }
    (layout.database_path() == std::path::Path::new(&task.source_id)).then(|| layout.socket_path())
}

// Settled facts already take precedence over live waiters in project_task.
// A trust prompt can precede the first turn; clarification can survive it.
fn needs_live_status(status: UiTaskStatus) -> bool {
    matches!(
        status,
        UiTaskStatus::Running
            | UiTaskStatus::WaitingUser
            | UiTaskStatus::Unknown
            | UiTaskStatus::Interrupted
            | UiTaskStatus::Idle
    )
}

async fn directory_statuses(
    home: &leveler_core::LevelerHome,
    tasks: &[UiGlobalTaskSummary],
) -> std::collections::HashMap<(String, SessionId), UiTaskStatus> {
    use std::collections::HashMap;
    let mut sources: HashMap<String, (Option<PathBuf>, Vec<SessionId>)> = HashMap::new();
    for task in tasks {
        if needs_live_status(task.status) {
            let (_, ids) = sources
                .entry(task.source_id.clone())
                .or_insert_with(|| (directory_socket(home, task), Vec::new()));
            ids.push(task.id.clone());
        }
    }
    let mut sources = sources.into_iter();
    let mut reads = tokio::task::JoinSet::new();
    let mut statuses = HashMap::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(1500);
    loop {
        while reads.len() < 4 {
            let Some((source, (socket, ids))) = sources.next() else {
                break;
            };
            let Some(socket) = socket else { continue };
            reads.spawn(async move {
                let mut results = Vec::new();
                for chunk in ids.chunks(leveler_local_transport::MAX_TASK_STATUS_IDS) {
                    let Ok(rows) =
                        leveler_local_transport::query_task_statuses(&socket, chunk).await
                    else {
                        // An offline or older source still has useful durable rows.
                        break;
                    };
                    results.extend(rows);
                }
                (source, results)
            });
        }
        let Ok(Some(result)) = tokio::time::timeout_at(deadline, reads.join_next()).await else {
            break;
        };
        if let Ok((source, rows)) = result {
            statuses.extend(
                rows.into_iter()
                    .map(|(id, status)| ((source.clone(), id), status)),
            );
        }
    }
    statuses
}

// EOF releases this attachment; dropping Bridge never sends Quit to the daemon.
async fn serve_requests(
    mut bridge: Bridge,
    input: impl tokio::io::AsyncBufRead + Unpin,
) -> anyhow::Result<()> {
    let output = bridge.output.clone();
    let mut lines = input.lines();
    let mut directory_reads = tokio::task::JoinSet::<Value>::new();
    let storage_sessions = Arc::new(crate::desktop_storage::StorageSessions::default());
    const MAX_DIRECTORY_READS: usize = 4;
    loop {
        let line = tokio::select! {
            completed = directory_reads.join_next(), if !directory_reads.is_empty() => {
                let Some(completed) = completed else { continue; };
                let response = completed?;
                if output.send(response).await.is_err() { break; }
                continue;
            }
            line = lines.next_line() => match line? {
                Some(line) => line,
                None => break,
            },
        };
        let response = match serde_json::from_str::<Request>(&line) {
            Ok(request) if request.method == "storage_export_session" => {
                if directory_reads.len() >= MAX_DIRECTORY_READS {
                    json!({"id":request.id,"ok":false,"error":{"kind":"busy","message":"会话读取繁忙，请稍后重试"}})
                } else {
                    let home = bridge.home.clone();
                    directory_reads.spawn(async move {
                        match crate::desktop_storage_export::export(&home, request.params).await {
                            Ok(result) => json!({"id":request.id,"ok":true,"result":result}),
                            Err(error) => {
                                json!({"id":request.id,"ok":false,"error":error_payload(&error)})
                            }
                        }
                    });
                    continue;
                }
            }
            Ok(request)
                if matches!(
                    request.method.as_str(),
                    "storage_usage" | "storage_clean_safe"
                ) =>
            {
                if let Ok(mut maintenance) = bridge.storage.clone().try_lock_owned() {
                    let home = bridge.home.clone();
                    directory_reads.spawn(async move {
                        let result = if request.method == "storage_usage" {
                            maintenance.usage(home, request.params).await
                        } else {
                            maintenance.clean_safe(home, request.params).await
                        };
                        match result {
                            Ok(result) => json!({"id":request.id,"ok":true,"result":result}),
                            Err(error) => {
                                json!({"id":request.id,"ok":false,"error":error_payload(&error)})
                            }
                        }
                    });
                    continue;
                }
                json!({"id":request.id,"ok":false,"error":{"kind":"busy","message":"存储维护正在运行，请稍后重试"}})
            }
            Ok(request) if request.method == "storage_sessions" => {
                if directory_reads.len() >= MAX_DIRECTORY_READS {
                    json!({"id":request.id,"ok":false,"error":{"kind":"busy","message":"会话列表读取繁忙，请等待当前读取完成后重试"}})
                } else {
                    let home = bridge.home.clone();
                    let sessions = storage_sessions.clone();
                    directory_reads.spawn(async move {
                        match sessions.list(&home, request.params).await {
                            Ok(result) => json!({"id":request.id,"ok":true,"result":result}),
                            Err(error) => {
                                json!({"id":request.id,"ok":false,"error":error_payload(&error)})
                            }
                        }
                    });
                    continue;
                }
            }
            Ok(request) if request.method == "list_tasks" => {
                if directory_reads.len() >= MAX_DIRECTORY_READS {
                    json!({"id":request.id,"ok":false,"error":{"kind":"busy","message":"会话列表读取繁忙，请等待当前读取完成后重试"}})
                } else {
                    // Discovery owns no session selection. Keep its bounded reads
                    // off the lane used for attachment and interactive commands.
                    let home = bridge.home.clone();
                    let include_archived = request.params["include_archived"]
                        .as_bool()
                        .unwrap_or(false);
                    directory_reads.spawn(async move {
                        let (index, identities) = leveler_app::global_task_index::query_global_tasks_with_identities(
                            &home,
                            include_archived,
                        )
                        .await;
                        let statuses = directory_statuses(&home, &index.tasks).await;
                        match serde_json::to_value(&index) {
                            Ok(mut payload) => {
                                if let Some(rows) = payload["tasks"].as_array_mut() {
                                    for (row, task) in rows.iter_mut().zip(index.tasks) {
                                        let key = (task.source_id, task.id);
                                        if let Some(status) = statuses.get(&key) {
                                            row["status"] = json!(status);
                                        } else if needs_live_status(task.status) {
                                            row["status_confirmed"] = json!(false);
                                        }
                                        if let Some(kind) = identities.get(&key) {
                                            row["identity_kind"] = json!(kind);
                                        }
                                    }
                                }
                                json!({"id":request.id,"ok":true,"result":payload})
                            }
                            Err(error) => json!({"id":request.id,"ok":false,"error":error_payload(&anyhow::Error::new(error))}),
                        }
                    });
                    continue;
                }
            }
            Ok(request) if matches!(request.method.as_str(), "deliver" | "mindspace") => {
                let id = request.id.clone();
                match bridge.spawn_delivery(request, output.clone()).await {
                    // The task writes this request's response when the runtime
                    // settles it; keep reading so an interactive command can
                    // receive the decision it is waiting for.
                    Ok(()) => continue,
                    Err(error) => json!({"id":id,"ok":false,"error":error_payload(&error)}),
                }
            }
            Ok(request) => match bridge.handle(&request.method, request.params).await {
                Ok(result) => json!({"id":request.id,"ok":true,"result":result}),
                Err(error) => json!({"id":request.id,"ok":false,"error":error_payload(&error)}),
            },
            Err(error) => {
                json!({"id":null,"ok":false,"error":{"message":error.to_string(),"kind":"invalid_request"}})
            }
        };
        if output.send(response).await.is_err() {
            break;
        }
    }
    // Release the session attachment immediately, but finish admitted reads so
    // a one-shot JSONL caller still receives its response before stdout closes.
    drop(bridge);
    while let Some(completed) = directory_reads.join_next().await {
        if output.send(completed?).await.is_err() {
            break;
        }
    }
    Ok(())
}

/// The typed lifecycle state of a failed request, when the failure is a runtime
/// lifecycle fact rather than a protocol error.
fn lifecycle_state(error: &anyhow::Error) -> Option<leveler_runtime_host::RuntimeLifecycleState> {
    error
        .downcast_ref::<leveler_runtime_host::EnsureError>()
        .map(leveler_runtime_host::RuntimeLifecycleState::from_ensure_error)
}

/// The facts a Desktop shows for a runtime that has proven it serves this
/// protocol. `build_differs` is informational: a compatible runtime of another
/// build is normal after an upgrade and must not read as a failure.
fn ready_report(
    info: &leveler_client_protocol::RuntimeInfo,
    layout: &Layout,
    resumed: bool,
) -> Value {
    let current = leveler_core::BuildIdentity::current();
    json!({
        "state": "ready",
        "resumed": resumed,
        "version": info.version,
        "build": info.build,
        "build_differs": info.build.is_known()
            && current.is_known()
            && !info.build.matches(&current),
        "pid": info.pid,
        "protocol": info.protocol,
        "capabilities": info.capabilities,
        "health": {
            "accepting_work": info.health.accepting_work,
            "active_turns": info.health.active_turns,
            "shutting_down": info.health.shutting_down,
        },
        "socket": layout.socket_path().display().to_string(),
        "source_id": layout.database_path().display().to_string(),
    })
}

/// The typed cause of a failed attach: `(state, failure)`. The state is the
/// only thing the UI branches on; `detail` is diagnostic.
fn ensure_failure_report(error: &anyhow::Error) -> (&'static str, Value) {
    match error.downcast_ref::<EnsureError>() {
        Some(EnsureError::ProtocolIncompatible { ours, peer }) => (
            "incompatible",
            json!({
                "kind": "protocol_incompatible",
                "detail": error.to_string(),
                "expected_protocol": {"major": ours},
                "observed_protocol": {"major": peer},
            }),
        ),
        // A runtime that cannot state which generation it is cannot be driven
        // safely by this build. The shell has to change the runtime.
        Some(EnsureError::UnknownGeneration | EnsureError::LegacyMigrationRefused { .. }) => (
            "incompatible",
            json!({
                "kind": "runtime_generation_unverified",
                "detail": error.to_string(),
            }),
        ),
        Some(EnsureError::ReadyTimeout { .. }) => (
            "unavailable",
            json!({"kind": "startup_timeout", "detail": error.to_string()}),
        ),
        Some(EnsureError::StartupFailed { .. }) => (
            "unavailable",
            json!({"kind": "startup_failed", "detail": error.to_string()}),
        ),
        _ => (
            "unavailable",
            json!({"kind": "runtime_unavailable", "detail": error.to_string()}),
        ),
    }
}

/// A transport-observed link state, shaped for the Desktop connection frame.
fn link_report(link: &RuntimeLinkState) -> Value {
    match link {
        RuntimeLinkState::Reconnecting {
            attempt,
            retry_in_ms,
            max_attempts,
        } => json!({
            "state": "reconnecting",
            "attempt": attempt,
            "retry_in_ms": retry_in_ms,
            "max_attempts": max_attempts,
        }),
        RuntimeLinkState::Incompatible { failure } => json!({
            "state": "incompatible",
            "failure": serde_json::to_value(failure).unwrap_or(Value::Null),
        }),
        RuntimeLinkState::Unavailable { failure } => json!({
            "state": "unavailable",
            "failure": serde_json::to_value(failure).unwrap_or(Value::Null),
        }),
    }
}

/// The structured error a Desktop client receives.
///
/// `kind` is the protocol error class; `state` and `next_step` are present only
/// for a lifecycle failure, and they come from the SAME vocabulary the terminal
/// uses — so a Desktop client can offer the actionable next step
/// instead of a generic "connect failed".
fn error_payload(error: &anyhow::Error) -> Value {
    let mut payload = json!({"message": error.to_string(), "kind": error_kind(error)});
    if let Some(code) = error_code(error) {
        payload["code"] = json!(code);
    }
    if let Some(state) = lifecycle_state(error) {
        payload["state"] = json!(state.as_str());
        payload["next_step"] = json!(state.next_step().as_str());
    }
    payload
}

/// Stable machine code for failures whose source is structured (an explicit
/// [`ClientError::Coded`] refusal or an OS `io::Error`). Desktop clients
/// branch on this instead of matching diagnostic prose.
fn error_code(error: &anyhow::Error) -> Option<String> {
    use leveler_client_protocol::ClientError;
    for cause in error.chain() {
        if let Some(ClientError::Coded { code, .. }) = cause.downcast_ref::<ClientError>() {
            return Some(code.clone());
        }
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            match io.kind() {
                std::io::ErrorKind::NotFound => return Some("ENOENT".into()),
                std::io::ErrorKind::PermissionDenied => return Some("EACCES".into()),
                _ => {}
            }
        }
    }
    None
}

fn error_kind(error: &anyhow::Error) -> &'static str {
    use leveler_client_protocol::ClientError;
    match error.downcast_ref::<ClientError>() {
        Some(ClientError::OutcomeUnknown(_)) => "outcome_unknown",
        Some(ClientError::RecoveryRequired(_)) => "recovery_required",
        Some(ClientError::Unresolvable(_)) => "unresolvable",
        Some(ClientError::OwnershipConflict(_)) => "ownership_conflict",
        Some(ClientError::SteerConflict(_)) => "steer_conflict",
        Some(ClientError::SessionNotFound(_)) => "session_not_found",
        Some(ClientError::Coded { code, .. }) if code == "version_conflict" => "version_conflict",
        Some(ClientError::Runtime(_))
        | Some(ClientError::Rejected(_))
        | Some(ClientError::CredentialNotAdmitted(_))
        | Some(ClientError::Coded { .. }) => "rejected",
        None if matches!(
            error.downcast_ref::<EnsureError>(),
            Some(
                EnsureError::ProtocolIncompatible { .. }
                    | EnsureError::UnknownGeneration
                    | EnsureError::LegacyMigrationRefused { .. }
            )
        ) =>
        {
            "incompatible"
        }
        None if error
            .downcast_ref::<leveler_local_transport::TransportError>()
            .is_some() =>
        {
            "transport"
        }
        None => "request",
    }
}
fn workspace_param(params: &Value) -> anyhow::Result<Option<&str>> {
    match params.get("workspace") {
        Some(Value::Null) => Ok(None),
        Some(Value::String(path)) if !path.is_empty() => Ok(Some(path)),
        _ => anyhow::bail!("workspace must be null or a nonempty string"),
    }
}
/// The axis a Desktop create request asks for.
///
/// The Desktop has no axis selector yet, and it is an INTERACTIVE host: a task
/// that states no axis is a conversation — the ONE statement every interactive
/// entry point consumes
/// ([`leveler_local_transport::CollaborationMode::interactive_session`]).
/// The named statement keeps that intent even if the product default moves, so
/// an omitted axis can never turn into a Goal session while the UI says
/// `chat`. A stated axis is honored as-is (a client that asked for the goal
/// lifecycle gets it).
fn requested_collaboration(
    params: &serde_json::Value,
) -> Result<leveler_local_transport::CollaborationMode, serde_json::Error> {
    match params.get("collaboration") {
        Some(value) if !value.is_null() => serde_json::from_value(value.clone()),
        _ => Ok(leveler_local_transport::CollaborationMode::interactive_session()),
    }
}

#[cfg(test)]
mod tests {
    fn directory_bridge(home: leveler_core::LevelerHome, output: mpsc::Sender<Value>) -> Bridge {
        let browser = crate::desktop_browser::probe_browser(&home);
        Bridge {
            home,
            config_dir: None,
            client: None,
            layout: None,
            selected: None,
            knowledge: None,
            terminal_clients: Default::default(),
            subscription: None,
            bot_subscription: None,
            runtime_info: None,
            output,
            storage: Default::default(),
            browser,
            browser_tests: Default::default(),
        }
    }

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn directory_status_uses_only_the_owning_live_source() {
        let temp = tempfile::tempdir().unwrap();
        let home = leveler_core::LevelerHome::from_root(temp.path());
        let layout = Layout::no_workspace(home.clone(), None);
        let runtime = Arc::new(SlowSnapshotRuntime::new());
        let server = leveler_local_transport::LocalSocketServer::bind(
            &layout.socket_path(),
            runtime.clone(),
        )
        .await
        .unwrap();
        let shutdown = tokio_util::sync::CancellationToken::new();
        let serve = tokio::spawn(server.serve(shutdown.clone()));
        let task = UiGlobalTaskSummary {
            id: SessionId::new("s1"),
            source_id: layout.database_path().display().to_string(),
            status: UiTaskStatus::Running,
            primary_workspace: None,
            workspace_available: None,
            title: String::new(),
            last_activity_at: String::new(),
            archived_at: None,
            model: String::new(),
        };
        let root = temp.path().canonicalize().unwrap();
        let store = home.project_state_dir(&leveler_project::layout::encode_repo_path(&root));
        std::fs::create_dir_all(&store).unwrap();
        let mut other = task.clone();
        other.source_id = store.join("sessions.db").display().to_string();
        assert!(directory_socket(&home, &other).is_none());
        other.primary_workspace = Some(root.display().to_string());
        assert_ne!(
            directory_socket(&home, &other).unwrap(),
            layout.socket_path()
        );
        let statuses = directory_statuses(&home, &[task.clone(), other]).await;
        assert_eq!(statuses.len(), 1);
        assert_eq!(
            statuses[&(task.source_id, task.id)],
            UiTaskStatus::WaitingUser
        );
        assert_eq!(runtime.calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(std::fs::read_dir(store).unwrap().count(), 0);
        shutdown.cancel();
        serve.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn directory_identity_kind_is_specific_to_its_source() {
        let temp = tempfile::tempdir().unwrap();
        let home = leveler_core::LevelerHome::from_root(temp.path());
        let record = leveler_storage::SessionRecord::without_workspace(
            "Same title",
            "m",
            leveler_core::now(),
        );
        let owned_path = home.projects_dir().join("owned").join("sessions.db");
        for path in [
            &owned_path,
            &home.no_workspace_state_dir().join("sessions.db"),
        ] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let db = leveler_storage::Database::connect(path).await.unwrap();
            let sessions = leveler_storage::SessionRepository::new(&db);
            sessions.create(&record).await.unwrap();
            if path == &owned_path {
                sessions
                    .set_identity(
                        &SessionId::new(record.id.clone()),
                        &leveler_storage::SessionIdentity {
                            kind: "bot".into(),
                            id: "private-id".into(),
                        },
                        leveler_core::now(),
                    )
                    .await
                    .unwrap();
            }
        }
        let (output, mut responses) = mpsc::channel(16);
        let bridge = directory_bridge(home, output);
        let request = br#"{"id":"index","method":"list_tasks"}
"#;
        serve_requests(bridge, BufReader::new(&request[..]))
            .await
            .unwrap();
        let response = responses.recv().await.unwrap();
        let tasks = response["result"]["tasks"].as_array().unwrap();
        assert_eq!(tasks.len(), 2);
        for task in tasks {
            if task["source_id"] == owned_path.to_string_lossy().as_ref() {
                assert_eq!(task["identity_kind"], "bot");
                assert!(!task.to_string().contains("private-id"));
            } else {
                assert!(
                    task.get("identity_kind").is_none(),
                    "non-owner task leaked identity kind: {task}"
                );
            }
        }
    }

    #[tokio::test]
    async fn directory_scan_does_not_block_ping() {
        use super::*;
        use sqlx::{Connection, Executor};
        let temp = tempfile::tempdir().unwrap();
        let home = leveler_core::LevelerHome::from_root(temp.path());
        std::fs::create_dir_all(home.no_workspace_state_dir()).unwrap();
        let path = home.no_workspace_state_dir().join("sessions.db");
        let database = leveler_storage::Database::connect(&path).await.unwrap();
        drop(database);
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&path)
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Delete);
        let mut writer = sqlx::SqliteConnection::connect_with(&options)
            .await
            .unwrap();
        writer.execute("BEGIN EXCLUSIVE").await.unwrap();
        let (output, mut responses) = mpsc::channel(16);
        let bridge = directory_bridge(home, output);
        let (mut input, reader) = tokio::io::duplex(4096);
        let task = tokio::spawn(serve_requests(bridge, BufReader::new(reader)));
        input.write_all(b"{\"id\":\"index\",\"method\":\"list_tasks\"}\n{\"id\":\"ping\",\"method\":\"ping\"}\n").await.unwrap();
        let first = tokio::time::timeout(std::time::Duration::from_secs(5), responses.recv())
            .await
            .unwrap()
            .unwrap();
        writer.execute("ROLLBACK").await.unwrap();
        let second = tokio::time::timeout(std::time::Duration::from_secs(5), responses.recv())
            .await
            .unwrap()
            .unwrap();
        writer.execute("BEGIN EXCLUSIVE").await.unwrap();
        for id in 0..5 {
            input
                .write_all(
                    format!("{{\"id\":\"burst-{id}\",\"method\":\"list_tasks\"}}\n").as_bytes(),
                )
                .await
                .unwrap();
        }
        input
            .write_all(b"{\"id\":\"burst-ping\",\"method\":\"ping\"}\n")
            .await
            .unwrap();
        let busy = tokio::time::timeout(std::time::Duration::from_secs(5), responses.recv())
            .await
            .unwrap()
            .unwrap();
        let ping = tokio::time::timeout(std::time::Duration::from_secs(5), responses.recv())
            .await
            .unwrap()
            .unwrap();
        writer.execute("ROLLBACK").await.unwrap();
        assert_eq!(busy["id"], "burst-4");
        assert_eq!(busy["error"]["kind"], "busy");
        assert_eq!(ping["id"], "burst-ping");
        for _ in 0..4 {
            let reply = tokio::time::timeout(std::time::Duration::from_secs(5), responses.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(reply["ok"], true);
        }
        writer.execute("BEGIN EXCLUSIVE").await.unwrap();
        input
            .write_all(b"{\"id\":\"eof-index\",\"method\":\"list_tasks\"}\n")
            .await
            .unwrap();
        drop(input);
        task.await.unwrap().unwrap();
        writer.execute("ROLLBACK").await.unwrap();
        let last = responses.recv().await;
        assert_eq!(
            first["id"], "ping",
            "a read-only index scan held the request lane"
        );
        assert_eq!(second["id"], "index");
        assert_eq!(
            last.as_ref().map(|value| &value["id"]),
            Some(&json!("eof-index")),
            "stdin EOF must not discard an admitted directory read"
        );
    }
    use super::*;

    #[test]
    fn tool_output_queries_are_bounded_and_session_scoped() {
        let session = SessionId::new("desktop-session");
        let command = |call_id: &str, index: Option<u32>, offset: u64, max_bytes: u32| {
            ClientCommand::QueryToolOutput {
                session_id: session.clone(),
                query_id: leveler_core::CommandId::new("q1"),
                call_id: call_id.to_string(),
                index,
                offset,
                max_bytes,
            }
        };
        assert!(validate_command(&session, &command("call_abc-1", None, 0, 65_536)).is_ok());
        assert!(validate_command(&session, &command("call_abc-1", Some(3), 1024, 262_144)).is_ok());
        for bad in [
            command("", None, 0, 1024),
            command("a b", None, 0, 1024),
            command("../../etc/passwd", None, 0, 1024),
            command("call", None, 0, 0),
            command("call", None, 0, 262_145),
            command("call", Some(1025), 0, 1024),
            command("call", None, 1024 * 1024 * 1024 + 1, 1024),
        ] {
            assert!(validate_command(&session, &bad).is_err(), "{bad:?}");
        }
        let mut other_session = command("call", None, 0, 1024);
        if let ClientCommand::QueryToolOutput { session_id, .. } = &mut other_session {
            *session_id = SessionId::new("another");
        }
        assert!(validate_command(&session, &other_session).is_err());
    }

    #[test]
    fn desktop_user_shell_commands_are_exact_bounded_and_selected_session_only() {
        let session = SessionId::new("desktop-shell");
        let plain = |command: &str| ClientCommand::RunUserShell {
            session_id: session.clone(),
            command: command.to_string(),
        };
        assert!(validate_command(&session, &plain("git status")).is_ok());
        assert!(validate_command(&session, &plain("sudo -v")).is_ok());
        for bad in [
            plain(""),
            plain("   "),
            plain(&"x".repeat(64 * 1024 + 1)),
            ClientCommand::RunUserShell {
                session_id: SessionId::new("another"),
                command: "pwd".into(),
            },
        ] {
            assert!(validate_command(&session, &bad).is_err(), "{bad:?}");
        }
        let interactive =
            |command: &str, cols: u16, rows: u16| ClientCommand::RunInteractiveShell {
                session_id: session.clone(),
                command: command.to_string(),
                cols,
                rows,
            };
        assert!(validate_command(&session, &interactive("vim README.md", 100, 30)).is_ok());
        for bad in [
            interactive("", 100, 30),
            interactive("vim", 0, 30),
            interactive("vim", 100, 0),
            interactive("vim", 1001, 30),
            interactive("vim", 100, 1001),
            ClientCommand::RunInteractiveShell {
                session_id: SessionId::new("another"),
                command: "vim".into(),
                cols: 100,
                rows: 30,
            },
        ] {
            assert!(validate_command(&session, &bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn desktop_user_shell_input_is_typed_bounded_and_exact() {
        let execution = "ush-3f1a2b3c-4d5e-6f70-8192-a3b4c5d6e7f8";
        let write = json!({
            "session_id": "s1",
            "execution_id": execution,
            "input": {"operation": "write", "data_base64": "cMOkCg=="}
        });
        let (session, id, input) = parse_user_shell_input(&write).unwrap();
        assert_eq!(session.as_str(), "s1");
        assert_eq!(id.as_str(), execution);
        assert!(matches!(
            input,
            leveler_client_protocol::UserShellPtyInput::Write { .. }
        ));
        let resize = json!({
            "session_id": "s1",
            "execution_id": execution,
            "input": {"operation": "resize", "cols": 120, "rows": 40}
        });
        assert!(matches!(
            parse_user_shell_input(&resize).unwrap().2,
            leveler_client_protocol::UserShellPtyInput::Resize {
                cols: 120,
                rows: 40
            }
        ));
        for bad in [
            json!({}),
            json!({"session_id": "", "execution_id": execution, "input": {"operation":"write","data_base64":"YQ=="}}),
            json!({"session_id": "s1", "execution_id": "not-a-shell", "input": {"operation":"write","data_base64":"YQ=="}}),
            json!({"session_id": "s1", "execution_id": execution, "input": {"operation":"write","data_base64":"not base64"}}),
            json!({"session_id": "s1", "execution_id": execution, "input": {"operation":"write","data_base64":""}}),
            json!({"session_id": "s1", "execution_id": execution, "input": {"operation":"write","data_base64":"YQ==","extra":1}}),
            json!({"session_id": "s1", "execution_id": execution, "input": {"operation":"resize","cols":0,"rows":40}}),
            json!({"session_id": "s1", "execution_id": execution, "input": {"operation":"resize","cols":120,"rows":1001}}),
            json!({"session_id": "s1", "execution_id": execution, "input": {"operation":"signal"}}),
            json!({"session_id": "s1", "execution_id": execution, "input": {"operation":"write","data_base64":"YQ=="},"extra":1}),
        ] {
            assert!(parse_user_shell_input(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn memory_commands_admit_only_listed_shapes_and_the_selected_session() {
        let session = SessionId::new("desktop-session");
        let query = || leveler_core::CommandId::new("memory-q1");
        let hash = "a".repeat(64);
        let read = |scope: &str, path: &str| ClientCommand::ReadMemoryFile {
            session_id: session.clone(),
            query_id: Some(query()),
            scope: scope.to_owned(),
            path: path.to_owned(),
        };
        let forget = |scope: &str, path: &str, hash: &str| ClientCommand::ForgetMemory {
            session_id: session.clone(),
            query_id: Some(query()),
            scope: scope.to_owned(),
            path: path.to_owned(),
            content_hash: hash.to_owned(),
        };
        // Every command the Desktop can issue passes on the selected session.
        for command in [
            ClientCommand::QueryMemory {
                session_id: session.clone(),
                query_id: Some(query()),
            },
            read("global", "topics/preferences.md"),
            read("workspace", "observations/_inbox/observation-1.md"),
            ClientCommand::RememberMemory {
                session_id: session.clone(),
                query_id: Some(query()),
                content: "使用 pnpm，不要用 npm".to_owned(),
            },
            ClientCommand::RunMemoryDream {
                session_id: session.clone(),
                query_id: Some(query()),
                batch: true,
            },
            ClientCommand::FlushMemory {
                session_id: session.clone(),
                query_id: Some(query()),
            },
            ClientCommand::ToggleMemory {
                session_id: session.clone(),
                query_id: Some(query()),
                enabled: false,
            },
            forget("workspace", "topics/build.md", &hash),
        ] {
            assert!(validate_command(&session, &command).is_ok(), "{command:?}");
            assert!(
                validate_command(&SessionId::new("other-session"), &command).is_err(),
                "{command:?}"
            );
        }
        // Scopes are a closed vocabulary; paths are exactly what a listing can
        // spell; a forget carries the preview's 64-hex digest.
        for path in [
            "",
            "/etc/passwd",
            "../global/MEMORY.md",
            "topics/../MEMORY.md",
            "topics//build.md",
            "topics\\build.md",
            "topics/build.md\u{0}",
            &"a".repeat(1025),
        ] {
            assert!(
                validate_command(&session, &read("global", path)).is_err(),
                "{path:?}"
            );
            assert!(
                validate_command(&session, &forget("global", path, &hash)).is_err(),
                "{path:?}"
            );
        }
        for scope in ["", "Global", "project", "global/../workspace"] {
            assert!(
                validate_command(&session, &read(scope, "topics/build.md")).is_err(),
                "{scope:?}"
            );
        }
        for hash in ["", "abc", &"a".repeat(63), &"g".repeat(64), &"a".repeat(65)] {
            assert!(
                validate_command(&session, &forget("global", "topics/build.md", hash)).is_err(),
                "{hash:?}"
            );
        }
        // A query id is the answer's correlation token: one must be present.
        for command in [
            ClientCommand::QueryMemory {
                session_id: session.clone(),
                query_id: None,
            },
            ClientCommand::FlushMemory {
                session_id: session.clone(),
                query_id: None,
            },
            ClientCommand::RunMemoryDream {
                session_id: session.clone(),
                query_id: None,
                batch: false,
            },
        ] {
            assert!(validate_command(&session, &command).is_err(), "{command:?}");
        }
        // A note is bounded by the store's own accept budget and never empty.
        for content in [String::new(), "   \n".to_owned(), "a".repeat(64 * 1024 + 1)] {
            assert!(
                validate_command(
                    &session,
                    &ClientCommand::RememberMemory {
                        session_id: session.clone(),
                        query_id: Some(query()),
                        content
                    }
                )
                .is_err()
            );
        }
        assert!(
            validate_command(
                &session,
                &ClientCommand::RememberMemory {
                    session_id: session.clone(),
                    query_id: Some(query()),
                    content: "a".repeat(64 * 1024)
                }
            )
            .is_ok()
        );
    }

    #[test]
    fn knowledge_window_admits_typed_memory_commands_without_a_space_id() {
        use leveler_client_protocol::MemoryDreamControl;
        let channel = SessionId::new(WORKSPACE_CHANNEL);
        let query = || leveler_core::CommandId::new("knowledge-memory-q1");
        let hash = "a".repeat(64);
        let commands = vec![
            ClientCommand::QueryMemory {
                session_id: channel.clone(),
                query_id: Some(query()),
            },
            ClientCommand::ReadMemoryFile {
                session_id: channel.clone(),
                query_id: Some(query()),
                scope: "global".into(),
                path: "06-Memory/Preferences/a.md".into(),
            },
            ClientCommand::RememberMemory {
                session_id: channel.clone(),
                query_id: Some(query()),
                content: "回答简洁".into(),
            },
            ClientCommand::RunMemoryDream {
                session_id: channel.clone(),
                query_id: Some(query()),
                batch: false,
            },
            ClientCommand::FlushMemory {
                session_id: channel.clone(),
                query_id: Some(query()),
            },
            ClientCommand::ForgetMemory {
                session_id: channel.clone(),
                query_id: Some(query()),
                scope: "global".into(),
                path: "06-Memory/Preferences/a.md".into(),
                content_hash: hash.clone(),
            },
            ClientCommand::CorrectMemoryFact {
                session_id: channel.clone(),
                query_id: Some(query()),
                path: "06-Memory/Preferences/a.md".into(),
                fact: "旧事实".into(),
                new_fact: "新事实".into(),
            },
            ClientCommand::ForgetMemoryFact {
                session_id: channel.clone(),
                query_id: Some(query()),
                scope: "global".into(),
                path: "06-Memory/Preferences/a.md".into(),
                content_hash: hash.clone(),
                fact: "旧事实".into(),
            },
            ClientCommand::ArchiveMemory {
                session_id: channel.clone(),
                query_id: Some(query()),
                path: "06-Memory/Preferences/a.md".into(),
            },
            ClientCommand::RestoreMemory {
                session_id: channel.clone(),
                query_id: Some(query()),
                path: "06-Memory/Preferences/a.md".into(),
            },
            ClientCommand::PromoteMemory {
                session_id: channel.clone(),
                query_id: Some(query()),
                paths: vec!["06-Memory/Preferences/a.md".into()],
                title: "知识标题".into(),
                content: "知识正文".into(),
                directory: None,
            },
            ClientCommand::PromoteMemory {
                session_id: channel.clone(),
                query_id: Some(query()),
                paths: vec!["06-Memory/Preferences/a.md".into()],
                title: "知识标题".into(),
                content: "知识正文".into(),
                directory: Some("03-Knowledge".into()),
            },
            ClientCommand::ControlMemoryDream {
                session_id: channel.clone(),
                query_id: Some(query()),
                action: MemoryDreamControl::Status,
            },
            ClientCommand::ControlMemoryDream {
                session_id: channel.clone(),
                query_id: Some(query()),
                action: MemoryDreamControl::Pause,
            },
            ClientCommand::ReindexMemory {
                session_id: channel.clone(),
                query_id: Some(query()),
            },
        ];
        for command in &commands {
            assert!(
                validate_mindspace_command(&channel, command).is_ok(),
                "{command:?}"
            );
            // Only the knowledge channel; a chat session cannot borrow them.
            assert!(
                validate_mindspace_command(&SessionId::new("chat-session"), command).is_err(),
                "{command:?}"
            );
        }
        // Shapes stay bounded on the knowledge channel too.
        for bad in [
            ClientCommand::RememberMemory {
                session_id: channel.clone(),
                query_id: Some(query()),
                content: "   ".into(),
            },
            ClientCommand::RememberMemory {
                session_id: channel.clone(),
                query_id: None,
                content: "x".into(),
            },
            ClientCommand::ReadMemoryFile {
                session_id: channel.clone(),
                query_id: Some(query()),
                scope: "project".into(),
                path: "06-Memory/Preferences/a.md".into(),
            },
            ClientCommand::ReadMemoryFile {
                session_id: channel.clone(),
                query_id: Some(query()),
                scope: "global".into(),
                path: "../a.md".into(),
            },
            ClientCommand::ForgetMemory {
                session_id: channel.clone(),
                query_id: Some(query()),
                scope: "global".into(),
                path: "06-Memory/Preferences/a.md".into(),
                content_hash: "abc".into(),
            },
            ClientCommand::CorrectMemoryFact {
                session_id: channel.clone(),
                query_id: Some(query()),
                path: "06-Memory/Preferences/a.md".into(),
                fact: "多行\n事实".into(),
                new_fact: "新事实".into(),
            },
            ClientCommand::ForgetMemoryFact {
                session_id: channel.clone(),
                query_id: Some(query()),
                scope: "global".into(),
                path: "06-Memory/Preferences/a.md".into(),
                content_hash: hash.clone(),
                fact: " ".into(),
            },
            ClientCommand::PromoteMemory {
                session_id: channel.clone(),
                query_id: Some(query()),
                paths: Vec::new(),
                title: "标题".into(),
                content: "正文".into(),
                directory: None,
            },
            ClientCommand::PromoteMemory {
                session_id: channel.clone(),
                query_id: Some(query()),
                paths: vec!["06-Memory/Preferences/a.md".into()],
                title: "标题".into(),
                content: "正文".into(),
                directory: Some("../escape".into()),
            },
            ClientCommand::ArchiveMemory {
                session_id: channel.clone(),
                query_id: None,
                path: "06-Memory/Preferences/a.md".into(),
            },
            ClientCommand::ControlMemoryDream {
                session_id: channel.clone(),
                query_id: None,
                action: MemoryDreamControl::Resume,
            },
        ] {
            assert!(
                validate_mindspace_command(&channel, &bad).is_err(),
                "{bad:?}"
            );
        }
        // The chat Desktop path keeps its own session scope and cannot address
        // the knowledge channel through validate_command.
        assert!(validate_command(&SessionId::new("chat-session"), &commands[0]).is_err());
    }

    #[test]
    fn desktop_existing_task_commands_validate_scope_and_resume_content() {
        let session = SessionId::new("desktop-session");
        for command in [
            ClientCommand::CancelTask {
                session_id: session.clone(),
            },
            ClientCommand::ResumeTask {
                session_id: session.clone(),
                content: "继续".into(),
            },
        ] {
            assert!(validate_command(&session, &command).is_ok());
            assert!(validate_command(&SessionId::new("other-session"), &command).is_err());
        }
        for content in [String::new(), "a".repeat(100_001)] {
            assert!(
                validate_command(
                    &session,
                    &ClientCommand::ResumeTask {
                        session_id: session.clone(),
                        content
                    }
                )
                .is_err()
            );
        }
        assert!(
            validate_command(
                &session,
                &ClientCommand::ResumeTask {
                    session_id: session.clone(),
                    content: "a".repeat(100_000)
                }
            )
            .is_ok()
        );
    }

    #[test]
    fn definition_trust_decisions_are_scoped_to_the_selected_session() {
        let session = SessionId::new("desktop-session");
        let decision = || leveler_client_protocol::DefinitionTrustDecision::AllowOnce;
        for (id, expected) in [
            (session.clone(), true),
            (SessionId::new("other-session"), false),
        ] {
            let command = ClientCommand::DefinitionTrustDecision {
                request_id: leveler_core::DefinitionTrustRequestId::new("trust-1"),
                decision: decision(),
                session_id: Some(id),
            };
            assert_eq!(validate_command(&session, &command).is_ok(), expected);
        }
        // The runtime refuses a decision that does not name its session; the
        // bridge refuses it earlier instead of forwarding an unroutable answer.
        for session_id in [None, Some(SessionId::new(" "))] {
            let command = ClientCommand::DefinitionTrustDecision {
                request_id: leveler_core::DefinitionTrustRequestId::new("trust-1"),
                decision: decision(),
                session_id,
            };
            assert!(validate_command(&session, &command).is_err());
        }
        let empty = ClientCommand::DefinitionTrustDecision {
            request_id: leveler_core::DefinitionTrustRequestId::new(""),
            decision: decision(),
            session_id: Some(session.clone()),
        };
        assert!(validate_command(&session, &empty).is_err());
    }

    #[test]
    fn secret_scan_returns_utf16_spans_and_never_the_value() {
        let text = "请把 .env 的 API_KEY=sk-abcdefghijklmnop1234 写入";
        let payload = secret_scan_payload(text);
        let findings = payload["findings"].as_array().unwrap();
        assert_eq!(findings.len(), 1, "{payload}");
        let finding = &findings[0];
        let value = "sk-abcdefghijklmnop1234";
        let start = finding["start_utf16"].as_u64().unwrap() as usize;
        let end = finding["end_utf16"].as_u64().unwrap() as usize;
        let sliced: String = text
            .encode_utf16()
            .skip(start)
            .take(end - start)
            .map(|unit| char::from_u32(u32::from(unit)).unwrap())
            .collect();
        assert_eq!(sliced, value);
        assert_eq!(
            finding["masked"].as_str().unwrap(),
            leveler_core::masked_secret(value)
        );
        assert!(!payload.to_string().contains(value));
        assert!(
            !payload["use_targets"].as_array().unwrap().is_empty(),
            "the scan describes the declared dotenv target: {payload}"
        );
    }

    #[test]
    fn desktop_secret_commands_validate_shape_bounds_and_session() {
        use leveler_client_protocol::secret::{SecretCapture, SecretValue};
        let capture = SecretCapture::new("{{s}}", "sk-x");
        assert!(valid_desktop_secret_captures(
            "use {{s}}",
            std::slice::from_ref(&capture),
            false
        ));
        assert!(!valid_desktop_secret_captures(
            "no placeholder",
            std::slice::from_ref(&capture),
            false
        ));
        assert!(!valid_desktop_secret_captures(
            "{{s}} and {{s}}",
            std::slice::from_ref(&capture),
            false
        ));
        assert!(!valid_desktop_secret_captures(
            "use {{s}}",
            &[capture.clone(), capture.clone()],
            false
        ));
        assert!(!valid_desktop_secret_captures(
            "use {{s}}",
            std::slice::from_ref(&capture),
            true
        ));
        assert!(valid_desktop_secret_ref(
            "sec_00000000000000000000000000000000"
        ));
        assert!(!valid_desktop_secret_ref("sec_xyz"));

        let session = SessionId::new("desktop-session");
        let submit = |id: SessionId| ClientCommand::SubmitUserInput {
            session_id: id,
            content: "hello".into(),
            attachments: vec![],
            secret_captures: vec![],
            plaintext_secret_ack: false,
        };
        assert!(validate_command(&session, &submit(session.clone())).is_ok());
        assert!(validate_command(&session, &submit(SessionId::new("other"))).is_err());
        let capture = ClientCommand::CaptureSecret {
            session_id: session.clone(),
            request_id: leveler_core::CommandId::new("r1"),
            value: SecretValue::new("sk-x"),
            key_hint: None,
        };
        assert!(validate_command(&session, &capture).is_ok());
        let revoke = ClientCommand::RevokeSecret {
            session_id: session.clone(),
            secret_ref: "sec_00000000000000000000000000000000".into(),
        };
        assert!(validate_command(&session, &revoke).is_ok());
        let bad_ref = ClientCommand::RevokeSecret {
            session_id: session.clone(),
            secret_ref: "not-a-reference".into(),
        };
        assert!(validate_command(&session, &bad_ref).is_err());
    }

    #[test]
    fn model_list_reads_configured_models_without_a_session() {
        let dir =
            std::env::temp_dir().join(format!("leveler-desktop-models-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let config_dir = dir.join("configs");
        std::fs::create_dir_all(config_dir.join("providers")).unwrap();
        std::fs::create_dir_all(config_dir.join("models")).unwrap();
        std::fs::write(
            config_dir.join("providers/mock.yaml"),
            "id: mock\nprotocol: openai_chat\nbase_url: http://127.0.0.1:9\n",
        )
        .unwrap();
        std::fs::write(
            config_dir.join("models/m.yaml"),
            r#"
id: m
provider: mock
model_id: mock-model
protocol: openai_chat
thinking: high
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: false }
limits: { context_window: 131072, reliable_context: 65536, max_output_tokens: 1024, max_tool_schema_bytes: 8192, max_parallel_tool_calls: 1 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
"#,
        )
        .unwrap();
        let layout = Layout::no_workspace(
            leveler_core::LevelerHome::from_root(dir.join("home")),
            Some(config_dir),
        );
        let payload = model_list_payload(layout).unwrap();
        assert!(
            payload.get("bot_tools").is_none() && payload.get("bot_controls").is_none(),
            "retired Bot capability catalogs are not served: {payload}"
        );
        let mut keys: Vec<String> = payload
            .as_object()
            .expect("the model list payload is an object")
            .keys()
            .cloned()
            .collect();
        keys.sort();
        assert_eq!(
            keys,
            vec![
                "default_model".to_owned(),
                "models".to_owned(),
                "thinking".to_owned()
            ],
            "the payload carries models, default_model and thinking: {payload}"
        );
        let models = payload["models"].as_array().unwrap();
        assert!(
            models
                .iter()
                .any(|model| model["provider"] == "mock" && model["model"] == "m"),
            "the configured model must be listed: {payload}"
        );
        let thinking = payload["thinking"].as_array().unwrap();
        assert_eq!(
            thinking.len(),
            models.len(),
            "every listed model has one thinking entry: {payload}"
        );
        let entry = thinking
            .iter()
            .find(|entry| entry["model"]["provider"] == "mock" && entry["model"]["model"] == "m")
            .unwrap_or_else(|| panic!("mock/m thinking entry missing: {payload}"));
        let state = &entry["state"];
        assert_eq!(state["configured"], "high", "{state}");
        assert_eq!(state["effective"], "auto", "{state}");
        assert_eq!(state["access"], "unsupported", "{state}");
        assert!(
            state.get("choices").is_none(),
            "a non-reasoning model offers no choices: {state}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_list_thinking_choices_come_from_the_host_projection() {
        let dir =
            std::env::temp_dir().join(format!("leveler-desktop-thinking-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let config_dir = dir.join("configs");
        std::fs::create_dir_all(config_dir.join("providers")).unwrap();
        std::fs::create_dir_all(config_dir.join("models")).unwrap();
        std::fs::write(
            config_dir.join("providers/mock.yaml"),
            "id: mock\nprotocol: openai_chat\nbase_url: http://127.0.0.1:9\n",
        )
        .unwrap();
        std::fs::write(
            config_dir.join("models/r.yaml"),
            r#"
id: r
provider: mock
model_id: reasoning-model
protocol: openai_chat
thinking: low
capabilities: { streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: true, vision: false }
reasoning:
  style: open_ai_effort
  supported_efforts: [low, high]
  default_effort: low
limits: { context_window: 131072, reliable_context: 65536, max_output_tokens: 1024, max_tool_schema_bytes: 8192, max_parallel_tool_calls: 1 }
compatibility: { synthesize_tool_call_ids: true, drop_unsupported_fields: true }
"#,
        )
        .unwrap();
        let layout = Layout::no_workspace(
            leveler_core::LevelerHome::from_root(dir.join("home")),
            Some(config_dir),
        );
        let payload = model_list_payload(layout).unwrap();
        let entry = payload["thinking"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["model"]["provider"] == "mock" && entry["model"]["model"] == "r")
            .unwrap_or_else(|| panic!("mock/r thinking entry missing: {payload}"));
        let state = &entry["state"];
        assert_eq!(state["configured"], "low", "{state}");
        assert_eq!(state["current"], "low", "{state}");
        assert_eq!(state["effective"], "low", "{state}");
        assert_eq!(state["access"], "adjustable", "{state}");
        assert_eq!(
            state["choices"],
            json!(["auto", "low", "max"]),
            "choices are the host's distinct projected effects: {state}"
        );
        assert!(
            payload.get("default_model").is_some(),
            "default_model is always present: {payload}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_list_default_prefers_a_resolvable_default_then_the_first_model() {
        use leveler_model::ModelRef;
        let first = ModelRef::new("aaa", "first");
        let default = ModelRef::new("mock", "m");
        assert_eq!(
            effective_default_model(Some(default.clone()), &[first.clone(), default.clone()]),
            Some(default.clone())
        );
        assert_eq!(
            effective_default_model(
                Some(ModelRef::new("missing", "gone")),
                std::slice::from_ref(&first)
            ),
            Some(first.clone())
        );
        assert_eq!(
            effective_default_model(None, std::slice::from_ref(&first)),
            Some(first)
        );
        assert_eq!(effective_default_model(None, &[]), None);
    }

    #[test]
    fn model_list_default_uses_the_primary_project_and_fails_closed_when_invalid() {
        let dir = std::env::temp_dir().join(format!(
            "leveler-desktop-project-default-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let project = dir.join("project");
        let config_dir = dir.join("configs");
        std::fs::create_dir_all(project.join(".leveler")).unwrap();
        std::fs::create_dir_all(config_dir.join("providers")).unwrap();
        std::fs::create_dir_all(config_dir.join("models")).unwrap();
        std::fs::write(
            config_dir.join("providers/a09.yaml"),
            "id: a09\nprotocol: openai_chat\nbase_url: http://127.0.0.1:9\n",
        )
        .unwrap();
        for id in ["a", "b"] {
            std::fs::write(
                config_dir.join(format!("models/{id}.yaml")),
                format!(
                    r#"
id: {id}
provider: a09
model_id: a09-{id}
protocol: openai_chat
capabilities: {{ streaming: true, tool_calling: true, parallel_tool_calls: false, structured_output: true, reasoning: false, vision: false }}
limits: {{ context_window: 131072, reliable_context: 65536, max_output_tokens: 1024, max_tool_schema_bytes: 8192, max_parallel_tool_calls: 1 }}
compatibility: {{ synthesize_tool_call_ids: true, drop_unsupported_fields: true }}
"#
                ),
            )
            .unwrap();
        }
        std::fs::write(project.join(".leveler/config.yaml"), "model: \"a09/b\"\n").unwrap();
        let layout = Layout::from_parts(project.clone(), config_dir.clone(), dir.join("state"));
        let payload = model_list_payload(layout).unwrap();
        assert_eq!(payload["default_model"]["provider"], "a09", "{payload}");
        assert_eq!(payload["default_model"]["model"], "b", "{payload}");
        let models = payload["models"].as_array().unwrap();
        let thinking = payload["thinking"].as_array().unwrap();
        assert!(
            models
                .iter()
                .any(|model| model["provider"] == "a09" && model["model"] == "a")
                && models
                    .iter()
                    .any(|model| model["provider"] == "a09" && model["model"] == "b"),
            "configured models stay listed: {payload}"
        );
        assert_eq!(
            thinking.len(),
            models.len(),
            "the project default adds no inferred thinking entries: {payload}"
        );

        for yaml in ["model: \"not-a-model-reference\"\n", "model: [unclosed\n"] {
            std::fs::write(project.join(".leveler/config.yaml"), yaml).unwrap();
            let layout = Layout::from_parts(project.clone(), config_dir.clone(), dir.join("state"));
            let payload = model_list_payload(layout).unwrap();
            assert!(
                payload["default_model"].is_null(),
                "an unusable project default must not silently fall back to the global default: {payload}"
            );
            let models = payload["models"].as_array().unwrap();
            assert!(
                models
                    .iter()
                    .any(|model| model["provider"] == "a09" && model["model"] == "b"),
                "available models remain usable for repair: {payload}"
            );
            assert_eq!(payload["thinking"].as_array().unwrap().len(), models.len());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn uncertain_delivery_retains_error_semantics_and_invalid_workspace_fails() {
        let error = anyhow::Error::new(leveler_client_protocol::ClientError::OutcomeUnknown(
            "lost response".into(),
        ));
        assert_eq!(error_kind(&error), "outcome_unknown");
        assert!(workspace_param(&json!({"workspace":42})).is_err());
        assert!(
            workspace_param(&json!({"workspace":null}))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn desktop_review_commands_admit_only_the_selected_sessions_own_objects() {
        use leveler_client_protocol::UiReviewScope;
        let session = SessionId::new("desktop-review");
        let review = |focus: &str, scope: UiReviewScope| ClientCommand::RunReview {
            session_id: session.clone(),
            focus: focus.to_string(),
            scope,
            model: None,
        };
        let query = Some("query-1".into());
        for scope in [
            UiReviewScope::Auto,
            UiReviewScope::CurrentTask,
            UiReviewScope::Workspace,
            UiReviewScope::Project,
            UiReviewScope::Session { session_id: None },
            UiReviewScope::Commit {
                rev: "HEAD~1".into(),
            },
            UiReviewScope::Branch {
                base: "origin/main".into(),
            },
            UiReviewScope::Paths {
                paths: vec!["src/lib.rs".into()],
            },
        ] {
            assert!(
                validate_command(&session, &review("检查这份改动", scope.clone())).is_ok(),
                "{scope:?}"
            );
        }
        for command in [
            ClientCommand::ListReviews {
                session_id: session.clone(),
                query_id: query.clone(),
            },
            ClientCommand::QueryReviewScopes {
                session_id: session.clone(),
                query_id: query.clone(),
            },
            ClientCommand::QueryReviewReport {
                session_id: session.clone(),
                review_id: "review-01234567-89ab-cdef-0123-456789abcdef".into(),
                query_id: query.clone(),
            },
            ClientCommand::CancelReview {
                session_id: session.clone(),
                review_id: "review-01234567-89ab-cdef-0123-456789abcdef".into(),
            },
        ] {
            assert!(validate_command(&session, &command).is_ok(), "{command:?}");
        }

        // Another stored session is not an object this client can name.
        assert!(
            validate_command(
                &session,
                &review(
                    "检查",
                    UiReviewScope::Session {
                        session_id: Some(SessionId::new("other-session")),
                    }
                )
            )
            .is_err()
        );
        // A path that escapes the workspace, an option-shaped rev, an
        // unbounded path list and an over-long focus are refused before the
        // runtime resolves anything.
        for bad in [
            UiReviewScope::Paths {
                paths: vec!["../etc/passwd".into()],
            },
            UiReviewScope::Paths {
                paths: vec!["/etc/passwd".into()],
            },
            UiReviewScope::Paths { paths: Vec::new() },
            UiReviewScope::Paths {
                paths: vec!["a".into(); 51],
            },
            UiReviewScope::Commit {
                rev: "--upload-pack=x".into(),
            },
            UiReviewScope::Branch {
                base: String::new(),
            },
        ] {
            assert!(
                validate_command(&session, &review("检查", bad.clone())).is_err(),
                "{bad:?}"
            );
        }
        assert!(
            validate_command(
                &session,
                &review(&"a".repeat(8 * 1024 + 1), UiReviewScope::Workspace)
            )
            .is_err()
        );
        // A review id is the runtime's identity, not client-chosen prose.
        for id in [
            "",
            "review-",
            "attack",
            &format!("review-{}", "x".repeat(200)),
        ] {
            assert!(
                validate_command(
                    &session,
                    &ClientCommand::CancelReview {
                        session_id: session.clone(),
                        review_id: id.to_string(),
                    }
                )
                .is_err(),
                "{id}"
            );
        }
        let mut other = review("检查", UiReviewScope::Workspace);
        if let ClientCommand::RunReview { session_id, .. } = &mut other {
            *session_id = SessionId::new("another");
        }
        assert!(validate_command(&session, &other).is_err());
    }

    #[test]
    fn desktop_product_commands_keep_selected_session_scope() {
        let session = SessionId::new("desktop-session");
        for id in [session.clone(), SessionId::new("other-session")] {
            let commands = [
                ClientCommand::SelectModel {
                    session_id: id.clone(),
                    model: leveler_model::ModelRef::new("fixture", "model"),
                },
                ClientCommand::RenameSession {
                    session_id: id.clone(),
                    name: "Renamed task".into(),
                },
                ClientCommand::ArchiveSession {
                    session_id: id.clone(),
                },
                ClientCommand::UnarchiveSession {
                    session_id: id.clone(),
                },
            ];
            for command in commands {
                assert_eq!(validate_command(&session, &command).is_ok(), id == session);
            }
        }
        assert!(
            validate_command(
                &session,
                &ClientCommand::SetDefaultModel {
                    session_id: session.clone(),
                    model: leveler_model::ModelRef::new("fixture", "model"),
                }
            )
            .is_err()
        );
    }

    #[test]
    fn desktop_recovery_and_diagnostics_commands_are_session_scoped() {
        let session = SessionId::new("desktop-recovery");
        let commands = vec![
            ClientCommand::Btw {
                session_id: session.clone(),
                question: "为什么这里用队列？".into(),
            },
            ClientCommand::CancelBtw {
                session_id: session.clone(),
            },
            ClientCommand::Recap {
                session_id: session.clone(),
            },
            ClientCommand::RestoreCheckpoint {
                session_id: session.clone(),
                checkpoint_id: leveler_core::CheckpointId::new("chk-1"),
            },
            ClientCommand::AcknowledgeCrashWindow {
                session_id: session.clone(),
            },
        ];
        for command in &commands {
            assert!(validate_command(&session, command).is_ok());
        }
        let other = SessionId::new("other");
        for command in [
            ClientCommand::Btw {
                session_id: other.clone(),
                question: "x".into(),
            },
            ClientCommand::CancelBtw {
                session_id: other.clone(),
            },
            ClientCommand::Recap {
                session_id: other.clone(),
            },
            ClientCommand::RestoreCheckpoint {
                session_id: other.clone(),
                checkpoint_id: leveler_core::CheckpointId::new("chk-1"),
            },
            ClientCommand::AcknowledgeCrashWindow { session_id: other },
        ] {
            assert!(validate_command(&session, &command).is_err());
        }
        assert!(
            validate_command(
                &session,
                &ClientCommand::Btw {
                    session_id: session.clone(),
                    question: "   ".into(),
                }
            )
            .is_err()
        );
        assert!(
            validate_command(
                &session,
                &ClientCommand::RestoreCheckpoint {
                    session_id: session.clone(),
                    checkpoint_id: leveler_core::CheckpointId::new(""),
                }
            )
            .is_err()
        );
        let query = ClientCommand::QueryDiagnostics {
            requester_session_id: session.clone(),
            query_id: leveler_client_protocol::CommandId::new("q1"),
            locale: Some("zh".into()),
        };
        assert!(validate_command(&session, &query).is_ok());
        assert!(validate_command(&SessionId::new("other"), &query).is_err());
        assert!(
            validate_command(
                &session,
                &ClientCommand::QueryDiagnostics {
                    requester_session_id: session.clone(),
                    query_id: leveler_client_protocol::CommandId::new("q1"),
                    locale: Some("fr".into()),
                }
            )
            .is_err()
        );
    }

    #[test]
    fn desktop_settings_reads_keep_selected_session_and_bounded_query_scope() {
        let session = SessionId::new("desktop-settings");
        let id = Some("query-1".into());
        let commands = [
            ClientCommand::QueryContext {
                session_id: session.clone(),
                query_id: id.clone(),
            },
            ClientCommand::QueryObservability {
                session_id: session.clone(),
                query_id: id.clone(),
                center_seq: None,
                before: 0,
                after: 100,
            },
            ClientCommand::QueryUsage {
                session_id: session.clone(),
                query_id: id.clone(),
                scope: leveler_client_protocol::UiUsageScope::Session,
                utc_offset_minutes: 480,
            },
        ];
        for command in commands {
            assert!(validate_command(&session, &command).is_ok());
            assert!(validate_command(&SessionId::new("other"), &command).is_err());
        }
        for id in [
            None,
            Some("".into()),
            Some(" ".into()),
            Some("a".repeat(257).into()),
        ] {
            assert!(
                validate_command(
                    &session,
                    &ClientCommand::QueryContext {
                        session_id: session.clone(),
                        query_id: id
                    }
                )
                .is_err()
            );
        }
        for (center_seq, before, after) in [
            (Some(-1), 0, 0),
            (Some(9007199254740992), 0, 0),
            (None, 101, 0),
            (None, 0, 101),
        ] {
            assert!(
                validate_command(
                    &session,
                    &ClientCommand::QueryObservability {
                        session_id: session.clone(),
                        query_id: Some("q".into()),
                        center_seq,
                        before,
                        after
                    }
                )
                .is_err()
            );
        }
    }

    #[test]
    fn desktop_skill_reads_are_session_scoped_and_bounded() {
        let session = SessionId::new("desktop-skills");
        let list = ClientCommand::ListSkills {
            session_id: session.clone(),
            query_id: Some("q".into()),
        };
        assert!(validate_command(&session, &list).is_ok());
        assert!(validate_command(&SessionId::new("other"), &list).is_err());

        for name in ["deploy", "pdf2", "my_skill", "a.b-c_1"] {
            let get = ClientCommand::GetSkill {
                session_id: session.clone(),
                name: name.into(),
                query_id: Some("q".into()),
            };
            assert!(validate_command(&session, &get).is_ok(), "{name}");
            assert!(validate_command(&SessionId::new("other"), &get).is_err());
        }
        for name in ["", " ", "../escape", ".hidden", "a/b", &"a".repeat(65)] {
            assert!(
                validate_command(
                    &session,
                    &ClientCommand::GetSkill {
                        session_id: session.clone(),
                        name: (*name).to_string(),
                        query_id: Some("q".into()),
                    }
                )
                .is_err(),
                "{name}"
            );
        }
        for id in [
            None,
            Some("".into()),
            Some(" ".into()),
            Some("a".repeat(257).into()),
        ] {
            assert!(
                validate_command(
                    &session,
                    &ClientCommand::ListSkills {
                        session_id: session.clone(),
                        query_id: id
                    }
                )
                .is_err()
            );
        }
    }

    #[test]
    fn desktop_background_cancel_is_scoped_and_bounded() {
        let session = SessionId::new("desktop-background");
        let cancel = ClientCommand::CancelBackgroundTask {
            session_id: session.clone(),
            task_id: "host-1".into(),
        };
        assert!(validate_command(&session, &cancel).is_ok());
        assert!(validate_command(&SessionId::new("other"), &cancel).is_err());
        for task_id in ["", " ", &"a".repeat(257)] {
            assert!(
                validate_command(
                    &session,
                    &ClientCommand::CancelBackgroundTask {
                        session_id: session.clone(),
                        task_id: (*task_id).to_string(),
                    }
                )
                .is_err()
            );
        }
    }

    #[test]
    fn desktop_diff_query_keeps_selected_session_scope() {
        let session = SessionId::new("desktop-diff");
        for query_id in [None, Some("query-1".into())] {
            let command = ClientCommand::RequestDiff {
                session_id: session.clone(),
                query_id,
            };
            assert!(validate_command(&session, &command).is_ok());
            assert!(validate_command(&SessionId::new("other"), &command).is_err());
        }
        for id in ["".to_string(), " ".to_string(), "a".repeat(257)] {
            let command = ClientCommand::RequestDiff {
                session_id: session.clone(),
                query_id: Some(id.into()),
            };
            assert!(validate_command(&session, &command).is_err());
        }
    }

    #[test]
    fn desktop_permission_selection_is_existing_typed_session_mode_only() {
        use leveler_client_protocol::PermissionProfile;
        let session = SessionId::new("permission-session");
        for mode in [
            PermissionProfile::FullAccess,
            PermissionProfile::Assisted,
            PermissionProfile::RequestApproval,
        ] {
            let command = ClientCommand::SetPermissionProfile {
                session_id: session.clone(),
                mode,
                contract: None,
            };
            assert!(validate_command(&session, &command).is_ok());
            assert!(validate_command(&SessionId::new("other"), &command).is_err());
        }
        for mode in [
            "full",
            "auto",
            "restricted",
            "auto_approve",
            "FullAccess",
            "",
        ] {
            assert!(
                serde_json::from_value::<ClientCommand>(
                    json!({"type":"set_permission_profile","session_id":session,"mode":mode})
                )
                .is_err()
            );
        }
    }

    /// R2b: the Desktop's mode picker writes the SAME typed axis command the
    /// terminal does, bound to the selected session. Values the runtime cannot
    /// represent are refused here; anything else stays the runtime's decision.
    #[test]
    fn desktop_collaboration_switch_is_the_existing_typed_axis_command() {
        let session = SessionId::new("mode-session");
        for collaboration in ["chat", "plan", "goal"] {
            let command = ClientCommand::SetProductAxes {
                session_id: session.clone(),
                work_profile: "single".to_string(),
                collaboration: collaboration.to_string(),
            };
            assert!(validate_command(&session, &command).is_ok());
            assert!(validate_command(&SessionId::new("other"), &command).is_err());
        }
        for collaboration in ["Chat", "Goal", "plan ", "", "auto", "orchestrate"] {
            let command = ClientCommand::SetProductAxes {
                session_id: session.clone(),
                work_profile: "single".to_string(),
                collaboration: collaboration.to_string(),
            };
            assert!(
                validate_command(&session, &command).is_err(),
                "`{collaboration}` must not be representable as an axis"
            );
        }
        let long_profile = ClientCommand::SetProductAxes {
            session_id: session.clone(),
            work_profile: "x".repeat(65),
            collaboration: "chat".to_string(),
        };
        assert!(validate_command(&session, &long_profile).is_err());
    }

    /// DESKTOP-SESSION-1: an ordinary Desktop task is a CONVERSATION.
    ///
    /// The bridge used to fill an omitted axis with `CollaborationMode::default()`
    /// (the coding-session default, Goal), so a task the reader started from a
    /// UI that said `chat` ran the goal lifecycle and ended
    /// `goal_unresolved`.
    #[test]
    fn a_desktop_task_without_a_stated_axis_is_a_conversation() {
        use leveler_local_transport::CollaborationMode;
        assert_eq!(
            requested_collaboration(&json!({"goal": "new task"})).unwrap(),
            CollaborationMode::Chat
        );
        assert_eq!(
            requested_collaboration(&json!({"goal": "new task", "collaboration": null})).unwrap(),
            CollaborationMode::Chat
        );
        // A stated axis is the client's request, not this host's default.
        assert_eq!(
            requested_collaboration(&json!({"goal": "g", "collaboration": "goal"})).unwrap(),
            CollaborationMode::Goal
        );
        assert_eq!(
            requested_collaboration(&json!({"goal": "g", "collaboration": "plan"})).unwrap(),
            CollaborationMode::Plan
        );
        // The interactive statement and the product default are one intent:
        // an unstated axis is a conversation everywhere.
        assert_eq!(
            CollaborationMode::interactive_session(),
            CollaborationMode::default()
        );
    }

    #[test]
    fn desktop_schedule_management_is_session_scoped_and_bounded() {
        use leveler_client_protocol::schedule::{
            ScheduleActionWire, ScheduleDraft, SchedulePatch, ScheduleRequest, ScheduleTriggerWire,
        };
        let session = SessionId::new("desktop-schedule");
        let command = |requester: &SessionId, query_id: &str, request: ScheduleRequest| {
            ClientCommand::ManageSchedule {
                requester_session_id: requester.clone(),
                query_id: query_id.into(),
                request: Box::new(request),
            }
        };
        let draft = ScheduleDraft {
            name: "morning report".into(),
            workspace: "/repo".into(),
            action: ScheduleActionWire::Agent {
                goal: "summarize the night".into(),
            },
            trigger: ScheduleTriggerWire::Daily {
                time: "09:00".into(),
                timezone: Some("Asia/Shanghai".into()),
            },
            session_policy: None,
            overlap: None,
            mode: Some("assisted".into()),
            model: None,
            timeout_secs: None,
            misfire: None,
            misfire_grace_secs: None,
            grant_unattended: false,
            allow_external_side_effects: false,
            projectless: false,
        };
        for request in [
            ScheduleRequest::List { filter: None },
            ScheduleRequest::Status,
            ScheduleRequest::WakeupDoctor,
            ScheduleRequest::Show {
                id: "schedule-1".into(),
            },
            ScheduleRequest::Create {
                draft: draft.clone(),
            },
            ScheduleRequest::Update {
                id: "schedule-1".into(),
                expected_revision: Some("rev-1".into()),
                patch: SchedulePatch {
                    name: Some("renamed".into()),
                    // A one-off retime must reach the same manager; the
                    // bridge validates shape and leaves the store decision
                    // to the schedule domain.
                    trigger: Some(ScheduleTriggerWire::Once {
                        at: "2026-11-06T10:30:00Z".into(),
                    }),
                    ..SchedulePatch::default()
                },
            },
            ScheduleRequest::Runs {
                definition: Some("schedule-1".into()),
                limit: Some(50),
            },
        ] {
            assert!(
                validate_command(&session, &command(&session, "query-1", request.clone())).is_ok()
            );
            assert!(
                validate_command(
                    &SessionId::new("other-session"),
                    &command(&session, "query-1", request.clone())
                )
                .is_err()
            );
        }
        for query_id in ["", " ", &"a".repeat(257)] {
            assert!(
                validate_command(
                    &session,
                    &command(&session, query_id, ScheduleRequest::Status)
                )
                .is_err()
            );
        }
        for id in [String::new(), " ".into(), "a".repeat(257)] {
            assert!(
                validate_command(
                    &session,
                    &command(&session, "query-1", ScheduleRequest::Show { id })
                )
                .is_err()
            );
        }
        assert!(
            validate_command(
                &session,
                &command(
                    &session,
                    "query-1",
                    ScheduleRequest::Runs {
                        definition: None,
                        limit: Some(501),
                    }
                )
            )
            .is_err()
        );
        let too_long = "a".repeat(100_001);
        for action in [
            ScheduleActionWire::Agent {
                goal: too_long.clone(),
            },
            ScheduleActionWire::Shell {
                command: too_long.clone(),
            },
            ScheduleActionWire::Native {
                action: "open".into(),
                input: too_long.clone(),
            },
        ] {
            let mut bad = draft.clone();
            bad.action = action;
            assert!(
                validate_command(
                    &session,
                    &command(&session, "query-1", ScheduleRequest::Create { draft: bad })
                )
                .is_err()
            );
        }
    }

    #[test]
    fn desktop_commands_cannot_shutdown_runtime_or_cross_sessions() {
        let session = leveler_core::SessionId::new("desktop-session");
        assert!(validate_command(&session, &leveler_client_protocol::ClientCommand::Quit).is_err());
        assert!(
            validate_command(
                &session,
                &leveler_client_protocol::ClientCommand::SubmitMessage {
                    session_id: leveler_core::SessionId::new("other"),
                    content: "hello".into(),
                    attachments: vec![],
                }
            )
            .is_err()
        );
        assert!(
            validate_command(
                &session,
                &leveler_client_protocol::ClientCommand::SubmitMessage {
                    session_id: session.clone(),
                    content: "hello".into(),
                    attachments: vec![],
                }
            )
            .is_ok()
        );
    }

    #[test]
    fn desktop_upload_and_image_submission_keep_selected_session_scope() {
        use leveler_client_protocol::{AttachmentId, AttachmentKind, AttachmentRef};
        let session = SessionId::new("desktop-upload");
        let upload = ClientCommand::AddAttachmentData {
            session_id: session.clone(),
            name: "note.txt".into(),
            data_base64: "aGVsbG8=".into(),
        };
        assert!(validate_command(&session, &upload).is_ok());
        assert!(validate_command(&SessionId::new("other"), &upload).is_err());
        let image = AttachmentRef {
            id: AttachmentId::new("image"),
            kind: AttachmentKind::Image,
            name: "image.png".into(),
            mime_type: "image/png".into(),
            size_bytes: 20,
            sha256: "a".repeat(64),
            width: Some(4),
            height: Some(3),
            source_path: None,
            preview_path: None,
        };
        assert!(
            validate_command(
                &session,
                &ClientCommand::SubmitMessage {
                    session_id: session.clone(),
                    content: String::new(),
                    attachments: vec![image.clone()],
                }
            )
            .is_ok()
        );
        assert!(
            validate_command(
                &SessionId::new("other"),
                &ClientCommand::SubmitMessage {
                    session_id: session.clone(),
                    content: "read".into(),
                    attachments: vec![image.clone()],
                }
            )
            .is_err()
        );
        let mut unsupported = image.clone();
        unsupported.kind = AttachmentKind::TextFile;
        assert!(
            validate_command(
                &session,
                &ClientCommand::SubmitMessage {
                    session_id: session.clone(),
                    content: "read".into(),
                    attachments: vec![unsupported],
                }
            )
            .is_err()
        );
        let mut forged = image;
        forged.sha256 = "../secret".into();
        assert!(
            validate_command(
                &session,
                &ClientCommand::SubmitMessage {
                    session_id: session.clone(),
                    content: "read".into(),
                    attachments: vec![forged],
                }
            )
            .is_err()
        );
        assert!(
            validate_command(
                &session,
                &ClientCommand::AddAttachment {
                    session_id: session.clone(),
                    path: "/arbitrary/path".into(),
                    name: None,
                }
            )
            .is_err()
        );
    }

    /// MCP management is the existing runtime command; the desktop adapter
    /// only binds it to the selected session and bounds the declaration.
    #[test]
    fn desktop_mcp_management_is_session_scoped_and_bounded() {
        let session = SessionId::new("desktop-mcp");
        let command = |requester: &SessionId, request: McpRequest| ClientCommand::ManageMcp {
            requester_session_id: requester.clone(),
            query_id: leveler_core::CommandId::new("mcp-q1"),
            request: Box::new(request),
        };
        let stdio = McpServerSpec {
            name: "echo".into(),
            transport: McpTransport::Stdio,
            command: Some("/usr/bin/python3".into()),
            args: vec!["-u".into(), "/tmp/echo.py".into()],
            env: vec![leveler_client_protocol::mcp::McpNameRef {
                key: "API_KEY".into(),
                source: "API_KEY".into(),
            }],
            url: None,
            headers: Vec::new(),
            bearer_token_env: None,
            enabled: true,
        };
        assert!(
            validate_command(
                &session,
                &command(
                    &session,
                    McpRequest::Add {
                        spec: stdio.clone()
                    }
                )
            )
            .is_ok()
        );
        assert!(
            validate_command(
                &session,
                &command(
                    &SessionId::new("other"),
                    McpRequest::Add {
                        spec: stdio.clone()
                    }
                )
            )
            .is_err(),
            "the request must name the envelope's session"
        );
        for request in [McpRequest::List, McpRequest::Reload] {
            assert!(validate_command(&session, &command(&session, request)).is_ok());
        }
        for server in ["", "../escape", "bad name", &"a".repeat(65)] {
            assert!(
                validate_command(
                    &session,
                    &command(
                        &session,
                        McpRequest::Reconnect {
                            server: server.into()
                        }
                    )
                )
                .is_err()
            );
        }
        let mut mixed = stdio.clone();
        mixed.url = Some("https://example.com/mcp".into());
        assert!(
            validate_command(
                &session,
                &command(&session, McpRequest::Add { spec: mixed })
            )
            .is_err()
        );
        let mut missing = stdio.clone();
        missing.command = None;
        assert!(
            validate_command(
                &session,
                &command(&session, McpRequest::Add { spec: missing })
            )
            .is_err()
        );
        let http = McpServerSpec {
            name: "remote".into(),
            transport: McpTransport::StreamableHttp,
            command: None,
            args: Vec::new(),
            env: Vec::new(),
            url: Some("https://example.com/mcp".into()),
            headers: vec![leveler_client_protocol::mcp::McpNameRef {
                key: "X-API-Key".into(),
                source: "SERVICE_API_KEY".into(),
            }],
            bearer_token_env: Some("SERVICE_TOKEN".into()),
            enabled: true,
        };
        assert!(
            validate_command(
                &session,
                &command(&session, McpRequest::Add { spec: http.clone() })
            )
            .is_ok()
        );
        let mut credentialed = http.clone();
        credentialed.url = Some("https://user:secret@example.com/mcp".into());
        assert!(
            validate_command(
                &session,
                &command(&session, McpRequest::Add { spec: credentialed })
            )
            .is_err()
        );
        let mut with_command = http;
        with_command.command = Some("npx".into());
        assert!(
            validate_command(
                &session,
                &command(&session, McpRequest::Add { spec: with_command })
            )
            .is_err()
        );
    }

    /// The Desktop branches on `(state, failure.kind)`, never on a sentence.
    /// Every attach failure must land in that vocabulary.
    #[test]
    fn attach_failures_map_to_typed_connection_states() {
        let protocol = anyhow::Error::new(EnsureError::ProtocolIncompatible { ours: 1, peer: 2 });
        let (state, failure) = ensure_failure_report(&protocol);
        assert_eq!(state, "incompatible");
        assert_eq!(failure["kind"], "protocol_incompatible");
        assert_eq!(failure["observed_protocol"]["major"], 2);

        let startup = anyhow::Error::new(EnsureError::StartupFailed {
            log_path: PathBuf::from("/tmp/daemon.log"),
            tail: "boom".into(),
        });
        let (state, failure) = ensure_failure_report(&startup);
        assert_eq!(state, "unavailable");
        assert_eq!(failure["kind"], "startup_failed");

        let timeout = anyhow::Error::new(EnsureError::ReadyTimeout {
            seconds: 30,
            log_path: PathBuf::from("/tmp/daemon.log"),
            observation: leveler_runtime_host::StartupObservation::ChildExited,
        });
        let (state, failure) = ensure_failure_report(&timeout);
        assert_eq!(state, "unavailable");
        assert_eq!(failure["kind"], "startup_timeout");

        let spawn = anyhow::Error::new(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "runtime executable is missing",
        ));
        let (state, failure) = ensure_failure_report(&spawn);
        assert_eq!(state, "unavailable");
        assert_eq!(failure["kind"], "runtime_unavailable");
    }

    #[cfg(any(unix, windows))]
    struct SlowSnapshotRuntime {
        events:
            std::sync::Mutex<tokio::sync::broadcast::Sender<leveler_client_protocol::RuntimeEvent>>,
        snapshot: std::sync::Mutex<leveler_client_protocol::UiSessionSnapshot>,
        delayed: std::sync::atomic::AtomicUsize,
        delay_ms: std::sync::atomic::AtomicU64,
        calls: std::sync::atomic::AtomicUsize,
        fail: std::sync::atomic::AtomicBool,
    }

    #[cfg(any(unix, windows))]
    impl SlowSnapshotRuntime {
        fn new() -> Self {
            let (events, _) = tokio::sync::broadcast::channel(64);
            Self {
                events: std::sync::Mutex::new(events),
                snapshot: std::sync::Mutex::new(leveler_client_protocol::UiSessionSnapshot {
                    identity: None,
                    history: None,
                    id: leveler_client_protocol::SessionId::new("s1"),
                    execution_workspace: None,
                    repository: Some("/repo".to_string()),
                    task_status: None,
                    task_terminal: None,
                    goal: "snapshot timeout".to_string(),
                    title: None,
                    model: Some(leveler_model::ModelRef::new("mock", "m")),
                    configured_model: None,
                    model_switch: None,
                    mode: leveler_client_protocol::PermissionProfile::Assisted,
                    permission_contract: leveler_client_protocol::PermissionContract::V2,
                    branch: None,
                    status: "running".to_string(),
                    finalization_stage: None,
                    messages: Vec::new(),
                    pending_interactions: Vec::new(),
                    available_models: vec![leveler_model::ModelRef::new("mock", "m")],
                    vision: false,
                    last_sequence: None,
                    latest_turn_ordinal: None,
                    active_tools: Vec::new(),
                    interrupted_tool_calls: Vec::new(),
                    active_background_tasks: Vec::new(),
                    background_tasks: Vec::new(),
                    plan: None,
                    diff: None,
                    checkpoints: Vec::new(),
                    recaps: Vec::new(),
                    user_shells: Vec::new(),
                    completion_report: None,
                    thinking: None,
                    work_profile: None,
                    collaboration: None,
                    execution_task: None,
                    children: Vec::new(),
                    foreign_origin: None,
                    startup_recovery: None,
                }),
                delayed: std::sync::atomic::AtomicUsize::new(0),
                delay_ms: std::sync::atomic::AtomicU64::new(0),
                calls: std::sync::atomic::AtomicUsize::new(0),
                fail: std::sync::atomic::AtomicBool::new(false),
            }
        }

        fn delay_next(&self, count: usize, delay_ms: u64) {
            self.delayed
                .store(count, std::sync::atomic::Ordering::SeqCst);
            self.delay_ms
                .store(delay_ms, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[cfg(any(unix, windows))]
    #[async_trait::async_trait]
    impl leveler_client_protocol::InteractiveRuntimeClient for SlowSnapshotRuntime {
        async fn send(
            &self,
            _command: leveler_client_protocol::ClientCommand,
        ) -> Result<(), leveler_client_protocol::ClientError> {
            Ok(())
        }

        fn subscribe(
            &self,
        ) -> tokio::sync::broadcast::Receiver<leveler_client_protocol::RuntimeEvent> {
            self.events.lock().unwrap().subscribe()
        }

        async fn snapshot(
            &self,
            _session_id: &leveler_client_protocol::SessionId,
        ) -> Result<leveler_client_protocol::UiSessionSnapshot, leveler_client_protocol::ClientError>
        {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(leveler_client_protocol::ClientError::Runtime(
                    "snapshot store unavailable".into(),
                ));
            }
            let delayed = self
                .delayed
                .fetch_update(
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                    |remaining| remaining.checked_sub(1),
                )
                .is_ok();
            if delayed {
                let delay = self.delay_ms.load(std::sync::atomic::Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            Ok(self.snapshot.lock().unwrap().clone())
        }
    }

    #[cfg(any(unix, windows))]
    #[async_trait::async_trait]
    impl leveler_local_transport::LocalRuntimeService for SlowSnapshotRuntime {
        async fn task_statuses(
            &self,
            ids: &[SessionId],
        ) -> Result<Vec<(SessionId, UiTaskStatus)>, ClientError> {
            Ok(ids
                .iter()
                .filter(|id| id.as_str() == "s1")
                .map(|id| (id.clone(), UiTaskStatus::WaitingUser))
                .collect())
        }

        async fn create_session(
            &self,
            _request: leveler_local_transport::CreateSessionRequest,
        ) -> Result<leveler_local_transport::SessionBootstrap, leveler_client_protocol::ClientError>
        {
            Err(leveler_client_protocol::ClientError::Runtime(
                "not used in this test".into(),
            ))
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    #[ignore = "child helper for deterministic IPC timeout injection"]
    fn child_snapshot_with_retry_under_timeout() {
        if std::env::var("LEVELER_CLI_SNAPSHOT_CHILD").ok().as_deref() != Some("1") {
            return;
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("runtime.sock");
            let mock = std::sync::Arc::new(SlowSnapshotRuntime::new());
            let server = leveler_local_transport::LocalSocketServer::bind(&path, mock.clone())
                .await
                .unwrap();
            let shutdown = tokio_util::sync::CancellationToken::new();
            let serve = tokio::spawn(server.serve(shutdown.clone()));
            let client = leveler_local_transport::LocalSocketRuntimeClient::connect(&path)
                .await
                .unwrap();
            mock.snapshot.lock().unwrap().status = "completed".to_string();
            mock.delay_next(2, 1400);
            let started = std::time::Instant::now();
            let snapshot = tokio::time::timeout(
                std::time::Duration::from_secs(15),
                snapshot_with_retry(&client, &leveler_client_protocol::SessionId::new("s1")),
            )
            .await
            .expect("retry loop must finish")
            .expect("snapshot must converge");
            assert_eq!(snapshot.status, "completed");
            assert!(
                started.elapsed() >= std::time::Duration::from_secs(2),
                "the bounded timeouts must have elapsed before convergence: {:?}",
                started.elapsed()
            );
            assert!(
                mock.calls.load(std::sync::atomic::Ordering::SeqCst) >= 3,
                "two timed-out reads plus the successful read"
            );
            mock.fail.store(true, std::sync::atomic::Ordering::SeqCst);
            let before = mock.calls.load(std::sync::atomic::Ordering::SeqCst);
            let error = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                snapshot_with_retry(&client, &leveler_client_protocol::SessionId::new("s1")),
            )
            .await
            .expect("a definitive failure returns promptly")
            .expect_err("a definitive failure is not retried");
            assert!(error.to_string().contains("snapshot store unavailable"));
            assert_eq!(
                mock.calls.load(std::sync::atomic::Ordering::SeqCst),
                before + 1,
                "definitive failures are not retried"
            );
            drop(client);
            shutdown.cancel();
            let _ = serve.await;
        });
    }

    #[test]
    fn snapshot_retry_recovers_from_a_bounded_timeout_without_replaying() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "desktop_bridge::tests::child_snapshot_with_retry_under_timeout",
                "--ignored",
                "--nocapture",
            ])
            .env("LEVELER_IPC_REQUEST_TIMEOUT_SECS", "1")
            .env("LEVELER_CLI_SNAPSHOT_CHILD", "1")
            .output()
            .expect("spawn timeout child");
        assert!(
            output.status.success(),
            "snapshot retry child failed; stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn structured_error_payload_exposes_machine_codes() {
        let missing = anyhow::Error::new(std::io::Error::new(std::io::ErrorKind::NotFound, "gone"));
        assert_eq!(error_payload(&missing)["code"], "ENOENT");
        let denied = anyhow::Error::new(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "denied",
        ));
        assert_eq!(error_payload(&denied)["code"], "EACCES");
        let conflict = anyhow::Error::new(leveler_client_protocol::ClientError::Coded {
            code: "version_conflict".into(),
            message: "version conflict: resync required".into(),
        });
        let payload = error_payload(&conflict);
        assert_eq!(payload["code"], "version_conflict");
        assert_eq!(payload["kind"], "version_conflict");
    }
}
