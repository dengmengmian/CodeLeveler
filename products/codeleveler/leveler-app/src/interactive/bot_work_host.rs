//! Host-side Bot business tasks and persistent Workers.
//!
//! The Bot domain store owns durable task/worker intent and results; the
//! existing Runtime owns every session, turn, approval, cancellation and
//! recovery fact. This module wires the two: it creates Workers as independent
//! root sessions through the ordinary session-creation path, drives their work
//! through the ordinary submission path, observes their durable terminals, and
//! delivers structured internal events back to the owning Bot conversation.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use leveler_client_protocol::InteractiveRuntimeClient;
use leveler_client_protocol::UiTaskStatus;
use leveler_client_protocol::bot::{BotId, BotLifecycle, BotRequest, BotResponse, BotRuntimeState};
use leveler_client_protocol::bot_automation::{
    BotAutomationRunId, BotAutomationSource, BotAutomationUsage,
};
use leveler_client_protocol::bot_work::{
    BOT_TASK_ACCEPTANCE_DESCRIPTION_MAX_CHARS, BOT_TASK_ACCEPTANCE_MAX_ITEMS,
    BOT_TASK_DESCRIPTION_MAX_CHARS, BOT_TASK_EVIDENCE_MAX_ITEMS, BOT_TASK_TITLE_MAX_CHARS,
    BOT_WORKER_BRIEF_MAX_CHARS, BOT_WORKER_CONTINUE_MAX_CHARS, BOT_WORKER_REASON_MAX_CHARS,
    BOT_WORKER_TIMEOUT_MAX_SECS, BOT_WORKER_TITLE_MAX_CHARS, BOT_WORKER_WAIT_MAX_MS,
    BotTaskAcceptance, BotTaskCheck, BotTaskCheckResult, BotTaskCompletionView, BotTaskCreate,
    BotTaskEvidence, BotTaskEvidenceView, BotTaskId, BotTaskState, BotTaskUpdate, BotTaskView,
    BotWorkerCreate, BotWorkerId, BotWorkerResultView, BotWorkerState, BotWorkerView,
    BotWorkerWorkspaceKind, BotWorkerWorkspaceRequest, BotWorkerWorkspaceView,
};
use leveler_client_protocol::{ClientError, CommandId, RuntimeEvent, SessionId};
use leveler_local_transport::{
    CollaborationMode, CreateSessionRequest, CreateWorkspaceSelection, LocalRuntimeService as _,
};
use leveler_model::{Message, Role, TranscriptOrigin};
use leveler_storage::{EventRepository, MessageRepository, ModelRequestRepository};
use leveler_vcs::GitWorkflow;
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use super::InProcessRuntimeClient;
use crate::bot::BotError;
use crate::bot::store::BotRecord;
use crate::bot::work_store::{
    BotEventRecord, BotTaskRecord, BotWorkerAttemptRecord, BotWorkerRecord, NewBotWorker,
    WorkerPatch,
};

const USER_ACTOR: &str = "user:local";

#[cfg(test)]
mod workspace_tests;

fn is_human(actor: &str) -> bool {
    actor == USER_ACTOR
}

fn authorize_actor(record: &BotRecord, actor: &str) -> Result<(), BotError> {
    if is_human(actor) || actor == format!("bot:{}", record.id.as_str()) {
        return Ok(());
    }
    Err(BotError::invalid("untrusted Bot work actor"))
}

fn clip_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

fn validate_title(raw: &str, label: &str) -> Result<String, BotError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(BotError::invalid(format!("{label} must not be empty")));
    }
    if trimmed.chars().any(|c| c == '\n' || c == '\r' || c == '\0') {
        return Err(BotError::invalid(format!(
            "{label} must be a single line without control characters"
        )));
    }
    if trimmed.chars().count() > BOT_TASK_TITLE_MAX_CHARS {
        return Err(BotError::invalid(format!(
            "{label} is too long (at most {BOT_TASK_TITLE_MAX_CHARS} characters)"
        )));
    }
    Ok(trimmed.to_owned())
}

fn validate_multiline(
    raw: &str,
    label: &str,
    max_chars: usize,
    required: bool,
) -> Result<String, BotError> {
    if raw.contains('\0') {
        return Err(BotError::invalid(format!("{label} contains a NUL byte")));
    }
    let trimmed = raw.trim();
    if required && trimmed.is_empty() {
        return Err(BotError::invalid(format!("{label} must not be empty")));
    }
    if trimmed.chars().count() > max_chars {
        return Err(BotError::invalid(format!(
            "{label} is too long (at most {max_chars} characters)"
        )));
    }
    Ok(trimmed.to_owned())
}

fn validate_reason(raw: &str, label: &str, required: bool) -> Result<Option<String>, BotError> {
    let trimmed = raw.trim();
    if required && trimmed.is_empty() {
        return Err(BotError::invalid(format!("{label} must not be empty")));
    }
    if trimmed.chars().count() > BOT_WORKER_REASON_MAX_CHARS {
        return Err(BotError::invalid(format!(
            "{label} is too long (at most {BOT_WORKER_REASON_MAX_CHARS} characters)"
        )));
    }
    Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
}

fn validate_identifier(raw: &str, label: &str, max: usize) -> Result<String, BotError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max {
        return Err(BotError::invalid(format!("{label} is invalid")));
    }
    if !trimmed
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(BotError::invalid(format!(
            "{label} may contain only ASCII letters, digits, '-', '_' and '.'"
        )));
    }
    Ok(trimmed.to_owned())
}

fn validate_relative_path(raw: &str) -> Result<(), String> {
    if raw.trim().is_empty() || raw.len() > 1024 || raw.contains('\0') {
        return Err(
            "file path must be a non-empty workspace-relative path (at most 1024 bytes)".into(),
        );
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return Err("file path must be relative to the Worker workspace".into());
    }
    for component in path.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("file path must stay inside the Worker workspace".into());
            }
        }
    }
    Ok(())
}

fn validate_acceptance(acceptance: &[BotTaskAcceptance]) -> Result<(), BotError> {
    if acceptance.len() > BOT_TASK_ACCEPTANCE_MAX_ITEMS {
        return Err(BotError::invalid(format!(
            "a task may declare at most {BOT_TASK_ACCEPTANCE_MAX_ITEMS} acceptance requirements"
        )));
    }
    let mut seen = HashSet::new();
    for item in acceptance {
        let id = validate_identifier(&item.id, "acceptance requirement id", 64)?;
        if !seen.insert(id) {
            return Err(BotError::invalid(format!(
                "duplicate acceptance requirement id `{}`",
                item.id
            )));
        }
        let description = validate_multiline(
            &item.description,
            "acceptance requirement description",
            BOT_TASK_ACCEPTANCE_DESCRIPTION_MAX_CHARS,
            true,
        )?;
        match &item.check {
            Some(BotTaskCheck::WorkerCompleted { worker_id }) => {
                validate_identifier(worker_id.as_str(), "acceptance worker id", 128)?;
            }
            Some(BotTaskCheck::DeliverableFile {
                worker_id,
                path,
                min_bytes,
            }) => {
                validate_identifier(worker_id.as_str(), "acceptance worker id", 128)?;
                validate_relative_path(path).map_err(|message| {
                    BotError::invalid(format!("acceptance deliverable file: {message}"))
                })?;
                if *min_bytes > 1024 * 1024 * 1024 {
                    return Err(BotError::invalid(
                        "acceptance `min_bytes` is unreasonably large",
                    ));
                }
            }
            Some(BotTaskCheck::WorkspaceFile { path, min_bytes }) => {
                validate_relative_path(path).map_err(|message| {
                    BotError::invalid(format!("acceptance workspace file: {message}"))
                })?;
                if *min_bytes > 1024 * 1024 * 1024 {
                    return Err(BotError::invalid(
                        "acceptance `min_bytes` is unreasonably large",
                    ));
                }
            }
            Some(BotTaskCheck::Manual {
                description: detail,
            }) => {
                let _ = description;
                if detail.trim().is_empty() {
                    return Err(BotError::invalid(
                        "manual acceptance check description must not be empty",
                    ));
                }
            }
            None => {}
        }
    }
    Ok(())
}

fn validate_evidence(evidence: &[BotTaskEvidence]) -> Result<(), BotError> {
    if evidence.len() > BOT_TASK_EVIDENCE_MAX_ITEMS {
        return Err(BotError::invalid(format!(
            "at most {BOT_TASK_EVIDENCE_MAX_ITEMS} evidence items are accepted"
        )));
    }
    for item in evidence {
        match item {
            BotTaskEvidence::Worker { worker_id } => {
                validate_identifier(worker_id.as_str(), "evidence worker id", 128)?;
            }
            BotTaskEvidence::File { worker_id, path } => {
                validate_identifier(worker_id.as_str(), "evidence worker id", 128)?;
                validate_relative_path(path)
                    .map_err(|message| BotError::invalid(format!("evidence file: {message}")))?;
            }
            BotTaskEvidence::WorkspaceFile { path } => {
                validate_relative_path(path).map_err(|message| {
                    BotError::invalid(format!("evidence workspace file: {message}"))
                })?;
            }
        }
    }
    Ok(())
}

fn canonical_existing_dir(path: &Path, label: &str) -> Result<PathBuf, BotError> {
    if !path.is_absolute() {
        return Err(BotError::invalid(format!(
            "{label} must be an absolute directory path"
        )));
    }
    let canonical = dunce::canonicalize(path).map_err(|error| {
        BotError::invalid(format!(
            "{label} {} is not accessible: {error}",
            path.display()
        ))
    })?;
    if !canonical.is_dir() {
        return Err(BotError::invalid(format!(
            "{label} {} is not a directory",
            canonical.display()
        )));
    }
    if canonical.parent().is_none() {
        return Err(BotError::invalid(format!(
            "{label} must not be the filesystem root"
        )));
    }
    Ok(canonical)
}

fn sha256_file(mut file: &std::fs::File) -> Result<(u64, String), String> {
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("cannot read file: {error}"))?;
        if read == 0 {
            break;
        }
        total = total.saturating_add(read as u64);
        hasher.update(&buffer[..read]);
    }
    Ok((total, format!("{:x}", hasher.finalize())))
}

fn transition_state(state: BotTaskState) -> Result<(), String> {
    // Manual non-terminal transitions accepted by TaskSetState; lifecycle
    // commands Start/Complete/Cancel/Reopen own their own transitions.
    match state {
        BotTaskState::Working
        | BotTaskState::Waiting
        | BotTaskState::NeedsUser
        | BotTaskState::Blocked
        | BotTaskState::Failed => Ok(()),
        other => Err(format!(
            "state `{}` must be changed through its dedicated task command",
            other.as_str()
        )),
    }
}

fn worker_root_for(bot_workspace: &Path) -> Result<PathBuf, BotError> {
    let parent = bot_workspace.parent().ok_or_else(|| {
        BotError::blocked(format!(
            "Bot workspace {} has no parent directory for isolated Worker workspaces",
            bot_workspace.display()
        ))
    })?;
    let name = bot_workspace
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("workspace");
    Ok(parent.join(format!("{name}-leveler-workers")))
}

fn worker_marker(worker_id: &BotWorkerId) -> String {
    format!(".leveler-worker-{worker_id}")
}

/// Integration-test-only crash barriers (inert in default builds). The test
/// builds the daemon with `--features test-crash-barrier` and kills it at the
/// named boundary, then verifies restart reconciliation.
#[cfg(feature = "test-crash-barrier")]
pub(super) fn hit_worker_crash_barrier(variable: &str, marker: &[u8]) {
    use std::io::Write as _;
    let Some(raw_path) = std::env::var_os(variable) else {
        return;
    };
    let Some(raw_home) = std::env::var_os("LEVELER_HOME") else {
        return;
    };
    let path = PathBuf::from(raw_path);
    let home = PathBuf::from(raw_home);
    let valid_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(".test-crash-barrier-"));
    if path.parent() != Some(home.as_path()) || !valid_name {
        tracing::warn!(path = %path.display(), "ignored invalid Worker crash barrier path");
        return;
    }
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .and_then(|mut file| file.write_all(marker));
    if let Err(error) = written {
        tracing::warn!(%error, path = %path.display(), "could not announce Worker crash barrier");
        return;
    }
    loop {
        std::thread::park();
    }
}

#[cfg(not(feature = "test-crash-barrier"))]
pub(super) fn hit_worker_crash_barrier(_variable: &str, _marker: &[u8]) {}

#[derive(Debug, Default)]
struct WorkspaceInspection {
    head_commit: Option<String>,
    branch: Option<String>,
    dirty: Option<bool>,
    modified_files: Vec<String>,
    commits: Vec<String>,
    error: Option<String>,
}

struct ActiveWorkspace {
    kind: BotWorkerWorkspaceKind,
    path: String,
    branch: Option<String>,
    base_ref: Option<String>,
    base_commit: Option<String>,
    repo: Option<String>,
    managed: bool,
}

enum AttemptDeliveryOutcome {
    Running,
    Settled,
    Deferred,
}

impl InProcessRuntimeClient {
    /// Entry used by model-facing Bot tools: only the Bot work request family
    /// is reachable, and only with a recognized actor identity.
    pub(crate) async fn bot_work_request(
        &self,
        actor: &str,
        session: Option<&SessionId>,
        request: BotRequest,
    ) -> Result<BotResponse, BotError> {
        let session = session.ok_or_else(|| BotError::blocked("missing Bot execution session"))?;
        let store = self.bot_store()?;
        let bot = actor
            .strip_prefix("bot:")
            .map(BotId::new)
            .ok_or_else(|| BotError::blocked("missing Bot identity"))?;
        if let Some(id) = store.group_for_session(session)? {
            if self.app.local_group(&id)?.sessions.get(&bot) != Some(session) {
                return Err(BotError::blocked("group membership has changed"));
            }
            if matches!(&request, BotRequest::TaskCreate { .. }) {
                let db = self
                    .app
                    .open_database()
                    .await
                    .map_err(|e| BotError::internal(e.to_string()))?;
                store.require_user_group_root(&db, session).await?;
            }
            // A follow-up group turn that operates on a task is charged to
            // that task once, to its first task-scoped tool call.
            let task_id = match &request {
                BotRequest::TaskGet { task_id, .. }
                | BotRequest::TaskUpdate { task_id, .. }
                | BotRequest::TaskStart { task_id, .. }
                | BotRequest::TaskSetState { task_id, .. }
                | BotRequest::TaskComplete { task_id, .. }
                | BotRequest::TaskCancel { task_id, .. }
                | BotRequest::TaskReopen { task_id, .. } => Some(task_id.clone()),
                BotRequest::WorkerCreate { create, .. } => Some(create.task_id.clone()),
                BotRequest::WorkerList {
                    task_id: Some(task_id),
                    ..
                } => Some(task_id.clone()),
                BotRequest::WorkerGet { worker_id, .. }
                | BotRequest::WorkerResult { worker_id, .. }
                | BotRequest::WorkerContinue { worker_id, .. }
                | BotRequest::WorkerCancel { worker_id, .. }
                | BotRequest::WorkerTakeover { worker_id, .. }
                | BotRequest::WorkerDismiss { worker_id, .. }
                | BotRequest::WorkerCleanup { worker_id, .. } => {
                    store.worker(worker_id)?.map(|worker| worker.task_id)
                }
                _ => None,
            };
            if let Some(task_id) = task_id.as_ref()
                && let Ok(turn) = self.bot_tool_turn(session).await
            {
                store.bind_group_turn_id(session, task_id, &turn)?;
            }
            // Check observed usage before every Bot-issued task operation. The
            // exhaustion flag is persistent once set; prompts that only read
            // the task can proceed, while new dispatch, state changes and
            // completion are refused by the task guards below.
            if !is_human(actor)
                && let Some(task_id) = task_id.as_ref()
                && let Some(task) = store.task(task_id)?
            {
                self.group_budget_exhausted(&store, &task, false).await?;
            }
        }
        let visible = store.visible_work(&bot, session, &request)?;
        if matches!(
            request,
            BotRequest::WorkerCreate { .. }
                | BotRequest::WorkerContinue { .. }
                | BotRequest::TaskStart { .. }
        ) {
            let task_id = match &request {
                BotRequest::WorkerCreate { create, .. } => create.task_id.clone(),
                BotRequest::WorkerContinue { worker_id, .. } => {
                    store
                        .worker(worker_id)?
                        .ok_or_else(|| BotError::not_found("Worker not found"))?
                        .task_id
                }
                BotRequest::TaskStart { task_id, .. } => task_id.clone(),
                _ => unreachable!(),
            };
            let task = store
                .task(&task_id)?
                .ok_or_else(|| BotError::not_found("task not found"))?;
            let run = store.automation_for_session(session)?;
            if run.as_ref().map(|run| run.id.as_str()) != task.origin_run_id.as_deref() {
                return Err(BotError::blocked(
                    "an automation can dispatch only within its own run; use its assigned task",
                ));
            }
            if let Some(run) = run {
                let db = self
                    .app
                    .open_database()
                    .await
                    .map_err(|e| BotError::internal(e.to_string()))?;
                self.enforce_run_budget(&store, &db, session, &run).await?;
                self.require_dispatchable_run(&store, run.id.as_str())
                    .await?;
            }
        }
        let mut result = self.handle_bot_work_request(actor, request).await?;
        match &mut result {
            BotResponse::Tasks { tasks } => tasks.retain(|t| visible.contains(&t.id)),
            BotResponse::Workers { workers } => workers.retain(|w| visible.contains(&w.task_id)),
            _ => {}
        }
        Ok(result)
    }

    pub(super) async fn handle_bot_work_request(
        &self,
        actor: &str,
        request: BotRequest,
    ) -> Result<BotResponse, BotError> {
        match request {
            BotRequest::TaskCreate {
                bot_ref,
                request_id,
                create,
            } => {
                self.work_task_create(actor, &bot_ref, request_id, create)
                    .await
            }
            BotRequest::TaskList {
                bot_ref,
                include_closed,
            } => self.work_task_list(actor, &bot_ref, include_closed).await,
            BotRequest::TaskGet { bot_ref, task_id } => {
                self.work_task_get(actor, &bot_ref, &task_id).await
            }
            BotRequest::TaskUpdate {
                bot_ref,
                task_id,
                expected_version,
                update,
                session_id,
            } => {
                self.work_task_update(
                    actor,
                    &bot_ref,
                    &task_id,
                    expected_version,
                    update,
                    session_id.as_ref(),
                )
                .await
            }
            BotRequest::TaskStart {
                bot_ref,
                task_id,
                expected_version,
                session_id,
            } => {
                self.work_task_start(
                    actor,
                    &bot_ref,
                    &task_id,
                    expected_version,
                    session_id.as_ref(),
                )
                .await
            }
            BotRequest::TaskSetState {
                bot_ref,
                task_id,
                expected_version,
                state,
                reason,
                session_id,
            } => {
                self.work_task_set_state(
                    actor,
                    &bot_ref,
                    &task_id,
                    expected_version,
                    state,
                    reason,
                    session_id.as_ref(),
                )
                .await
            }
            BotRequest::TaskComplete {
                bot_ref,
                task_id,
                expected_version,
                evidence,
                user_acceptance,
                session_id,
            } => {
                self.work_task_complete(
                    actor,
                    &bot_ref,
                    &task_id,
                    expected_version,
                    evidence,
                    user_acceptance,
                    session_id.as_ref(),
                )
                .await
            }
            BotRequest::TaskCancel {
                bot_ref,
                task_id,
                expected_version,
                reason,
            } => {
                self.work_task_cancel(actor, &bot_ref, &task_id, expected_version, reason)
                    .await
            }
            BotRequest::TaskReopen {
                bot_ref,
                task_id,
                expected_version,
                reason,
            } => {
                self.work_task_reopen(actor, &bot_ref, &task_id, expected_version, reason)
                    .await
            }
            BotRequest::WorkerCreate {
                bot_ref,
                request_id,
                create,
            } => {
                self.work_worker_create(actor, &bot_ref, request_id, create, None)
                    .await
            }
            BotRequest::WorkerList {
                bot_ref,
                task_id,
                include_closed,
            } => {
                self.work_worker_list(actor, &bot_ref, task_id.as_ref(), include_closed)
                    .await
            }
            BotRequest::WorkerGet { bot_ref, worker_id } => {
                self.work_worker_get(actor, &bot_ref, &worker_id).await
            }
            BotRequest::WorkerResult { bot_ref, worker_id } => {
                self.work_worker_get(actor, &bot_ref, &worker_id).await
            }
            BotRequest::WorkerContinue {
                bot_ref,
                worker_id,
                request_id,
                content,
            } => {
                self.work_worker_continue(actor, &bot_ref, &worker_id, request_id, content)
                    .await
            }
            BotRequest::WorkerCancel {
                bot_ref,
                worker_id,
                request_id,
            } => {
                self.work_worker_cancel(actor, &bot_ref, &worker_id, request_id)
                    .await
            }
            BotRequest::WorkerWait {
                bot_ref,
                worker_ids,
                timeout_ms,
            } => {
                self.work_worker_wait(actor, &bot_ref, worker_ids, timeout_ms)
                    .await
            }
            BotRequest::WorkerTakeover {
                bot_ref,
                worker_id,
                release,
                expected_version,
            } => {
                self.work_worker_takeover(actor, &bot_ref, &worker_id, release, expected_version)
                    .await
            }
            BotRequest::WorkerDismiss {
                bot_ref,
                worker_id,
                reason,
                expected_version,
            } => {
                self.work_worker_dismiss(actor, &bot_ref, &worker_id, reason, expected_version)
                    .await
            }
            BotRequest::WorkerCleanup {
                bot_ref,
                worker_id,
                discard_changes,
                expected_version,
            } => {
                self.work_worker_cleanup(
                    actor,
                    &bot_ref,
                    &worker_id,
                    discard_changes,
                    expected_version,
                )
                .await
            }
            _ => Err(BotError::invalid(
                "request is not a Bot task or Worker operation",
            )),
        }
    }

    async fn work_deps(
        &self,
        bot_ref: &str,
        actor: &str,
        action: &str,
    ) -> Result<(Arc<crate::bot::BotStore>, BotRecord), BotError> {
        let store = self.bot_store()?;
        let record = super::bot_host::resolve_bot(&store, bot_ref)?;
        authorize_actor(&record, actor)?;
        self.require_accessible(&record, action)?;
        Ok((store, record))
    }

    // ── Task handlers ───────────────────────────────────────────────────────

    async fn work_task_create(
        &self,
        actor: &str,
        bot_ref: &str,
        request_id: Option<CommandId>,
        create: BotTaskCreate,
    ) -> Result<BotResponse, BotError> {
        let (store, record) = self.work_deps(bot_ref, actor, "create a task").await?;
        store.read_soul(&record)?;
        let title = validate_title(&create.title, "task title")?;
        let description = validate_multiline(
            &create.description,
            "task description",
            BOT_TASK_DESCRIPTION_MAX_CHARS,
            false,
        )?;
        validate_acceptance(&create.acceptance)?;
        let workspace = match create.workspace.as_deref() {
            Some(raw) => {
                if !is_human(actor) {
                    return Err(BotError::invalid(
                        "only a trusted local user may choose a task workspace path",
                    ));
                }
                let path = canonical_existing_dir(Path::new(raw), "task workspace")?;
                let app_home = dunce::canonicalize(self.app.layout.home().root())
                    .unwrap_or_else(|_| self.app.layout.home().root().to_path_buf());
                if path.starts_with(&app_home) {
                    return Err(BotError::invalid(format!(
                        "task workspace {} must be outside CodeLeveler's application data",
                        path.display()
                    )));
                }
                Some(path.to_string_lossy().into_owned())
            }
            None => None,
        };
        let fingerprint = if request_id.is_some() {
            Some(super::bot_host::command_fingerprint(&serde_json::json!({
                "action": "task_create",
                "bot_id": record.id,
                "title": title,
                "description": description,
                "acceptance": create.acceptance,
                "workspace": workspace,
                "session_id": create.session_id.as_ref().map(SessionId::as_str),
            }))?)
        } else {
            None
        };
        if let Some(session) = &create.session_id {
            self.validate_direct_task_session(&store, &record, session)
                .await?;
        }
        let (task, created) = store.insert_task_with_receipt(
            &record.id,
            &title,
            &description,
            &create.acceptance,
            workspace
                .as_deref()
                .or(Some(record.config.workspace.as_str())),
            create.session_id.as_ref(),
            actor,
            request_id
                .as_ref()
                .zip(fingerprint.as_deref())
                .map(|(id, fingerprint)| (id.as_str(), fingerprint)),
        )?;
        if created
            && !is_human(actor)
            && let Some(sid) = &task.execution_session_id
            && store.group_for_session(sid)?.is_some()
        {
            let db = self
                .app
                .open_database()
                .await
                .map_err(|e| BotError::internal(e.to_string()))?;
            store.bind_group_turn(&db, sid, &task.id).await?;
        }
        self.app.bot_work_notify().notify_one();
        Ok(BotResponse::Task {
            task: Box::new(self.build_task_view(&store, &record, &task, true).await?),
        })
    }

    async fn work_task_list(
        &self,
        actor: &str,
        bot_ref: &str,
        include_closed: bool,
    ) -> Result<BotResponse, BotError> {
        let (store, record) = self.work_deps(bot_ref, actor, "list tasks").await?;
        let tasks = store.tasks_for_bot(&record.id, include_closed)?;
        let mut views = Vec::with_capacity(tasks.len());
        for task in &tasks {
            views.push(self.build_task_view(&store, &record, task, false).await?);
        }
        Ok(BotResponse::Tasks { tasks: views })
    }

    async fn work_task_get(
        &self,
        actor: &str,
        bot_ref: &str,
        task_id: &BotTaskId,
    ) -> Result<BotResponse, BotError> {
        let (store, record) = self.work_deps(bot_ref, actor, "read a task").await?;
        let task = require_task(&store, &record.id, task_id)?;
        Ok(BotResponse::Task {
            task: Box::new(self.build_task_view(&store, &record, &task, true).await?),
        })
    }

    async fn work_task_update(
        &self,
        actor: &str,
        bot_ref: &str,
        task_id: &BotTaskId,
        expected_version: u64,
        update: BotTaskUpdate,
        session_id: Option<&SessionId>,
    ) -> Result<BotResponse, BotError> {
        let (store, record) = self.work_deps(bot_ref, actor, "update a task").await?;
        let task = require_task(&store, &record.id, task_id)?;
        self.validate_task_caller(&store, &record, &task, session_id, actor)
            .await?;
        if update.title.is_none() && update.description.is_none() && update.acceptance.is_none() {
            return Err(BotError::invalid(
                "task update needs at least one of title, description or acceptance",
            ));
        }
        let mut normalized = update;
        if let Some(title) = &normalized.title {
            normalized.title = Some(validate_title(title, "task title")?);
        }
        if let Some(description) = &normalized.description {
            normalized.description = Some(validate_multiline(
                description,
                "task description",
                BOT_TASK_DESCRIPTION_MAX_CHARS,
                false,
            )?);
        }
        if let Some(acceptance) = &normalized.acceptance {
            validate_acceptance(acceptance)?;
        }
        let updated = store.update_task(task_id, expected_version, &normalized, actor)?;
        self.app.bot_work_notify().notify_one();
        Ok(BotResponse::Task {
            task: Box::new(
                self.build_task_view(&store, &record, &updated, true)
                    .await?,
            ),
        })
    }

    async fn work_task_start(
        &self,
        actor: &str,
        bot_ref: &str,
        task_id: &BotTaskId,
        expected_version: u64,
        session_id: Option<&SessionId>,
    ) -> Result<BotResponse, BotError> {
        let (store, record) = self.work_deps(bot_ref, actor, "start a task").await?;
        let task = require_task(&store, &record.id, task_id)?;
        if task.version != expected_version {
            return Err(BotError::conflict(
                format!(
                    "task {task_id} changed concurrently (expected version {expected_version}, current {})",
                    task.version
                ),
                Some(task.version),
            ));
        }
        if !is_human(actor) && store.group_task_exhausted(task_id)? {
            return Err(BotError::blocked(format!(
                "task {task_id} group budget is exhausted; only a trusted user can start its execution"
            )));
        }
        self.validate_task_caller(&store, &record, &task, session_id, actor)
            .await?;
        let updated = match task.state {
            BotTaskState::Working
                if task.execution_session_id.is_some() || session_id.is_none() =>
            {
                task
            }
            BotTaskState::Working | BotTaskState::Planned if !task.cancel_requested => {
                store.start_task(task_id, expected_version, session_id, actor)?
            }
            other => {
                return Err(BotError::blocked(format!(
                    "task {task_id} is {} and cannot be started",
                    other.as_str()
                )));
            }
        };
        self.app.bot_work_notify().notify_one();
        Ok(BotResponse::Task {
            task: Box::new(
                self.build_task_view(&store, &record, &updated, true)
                    .await?,
            ),
        })
    }

    async fn work_task_set_state(
        &self,
        actor: &str,
        bot_ref: &str,
        task_id: &BotTaskId,
        expected_version: u64,
        state: BotTaskState,
        reason: Option<String>,
        session_id: Option<&SessionId>,
    ) -> Result<BotResponse, BotError> {
        let (store, record) = self
            .work_deps(bot_ref, actor, "change a task state")
            .await?;
        transition_state(state).map_err(BotError::invalid)?;
        let task = require_task(&store, &record.id, task_id)?;
        if task.version != expected_version {
            return Err(BotError::conflict(
                format!(
                    "task {task_id} changed concurrently (expected version {expected_version}, current {})",
                    task.version
                ),
                Some(task.version),
            ));
        }
        let reason = match reason.as_deref() {
            Some(raw) => validate_reason(
                raw,
                "task reason",
                matches!(state, BotTaskState::Failed | BotTaskState::Blocked),
            )?,
            None => None,
        };
        if task.state.is_terminal()
            || task.state == BotTaskState::Cancelling
            || task.cancel_requested
        {
            return Err(BotError::blocked(format!(
                "task {task_id} is {} and its lifecycle is closed; reopen it before setting a state",
                task.state.as_str()
            )));
        }
        if !is_human(actor) && store.group_task_exhausted(task_id)? {
            return Err(BotError::blocked(format!(
                "task {task_id} group budget is exhausted; only a trusted user can change its state"
            )));
        }
        self.validate_task_caller(&store, &record, &task, session_id, actor)
            .await?;
        if state == task.state {
            return Ok(BotResponse::Task {
                task: Box::new(self.build_task_view(&store, &record, &task, true).await?),
            });
        }
        let allowed = match task.state {
            BotTaskState::Planned => false,
            BotTaskState::Working => matches!(
                state,
                BotTaskState::Waiting
                    | BotTaskState::NeedsUser
                    | BotTaskState::Blocked
                    | BotTaskState::Failed
            ),
            BotTaskState::Waiting => matches!(
                state,
                BotTaskState::Working
                    | BotTaskState::NeedsUser
                    | BotTaskState::Blocked
                    | BotTaskState::Failed
            ),
            BotTaskState::NeedsUser => matches!(
                state,
                BotTaskState::Working | BotTaskState::Waiting | BotTaskState::Blocked
            ),
            BotTaskState::Blocked => {
                matches!(
                    state,
                    BotTaskState::Working | BotTaskState::Waiting | BotTaskState::Failed
                )
            }
            _ => false,
        };
        if !allowed {
            return Err(BotError::invalid(format!(
                "illegal task transition {} -> {}; use the dedicated start/complete/cancel/reopen command where defined",
                task.state.as_str(),
                state.as_str()
            )));
        }
        if state == BotTaskState::Failed {
            let workers = store.workers_for_task(task_id)?;
            if workers.iter().any(|worker| worker.state.is_active()) {
                return Err(BotError::blocked(format!(
                    "task {task_id} still has active Workers; cancel or settle them before marking it failed"
                )));
            }
        }
        let updated = store.transition_task(
            task_id,
            expected_version,
            state,
            reason.as_deref(),
            None,
            None,
            actor,
            "task_state_set",
        )?;
        if state == BotTaskState::Failed {
            store.ignore_events_for_task(task_id)?;
        }
        self.app.bot_work_notify().notify_one();
        Ok(BotResponse::Task {
            task: Box::new(
                self.build_task_view(&store, &record, &updated, true)
                    .await?,
            ),
        })
    }

    /// Validate that a session is a durable Bot main session for this Bot,
    /// never a Worker session and never a session owned by another Bot.
    async fn validate_direct_task_session(
        &self,
        store: &Arc<crate::bot::BotStore>,
        record: &BotRecord,
        session: &SessionId,
    ) -> Result<(), BotError> {
        if store.worker_for_session(session)?.is_some() {
            return Err(BotError::invalid(
                "Worker sessions cannot bind direct workspace evidence; use Worker file evidence instead",
            ));
        }
        let identity = self
            .app
            .session_identity_ref(session)
            .await
            .map_err(|error| BotError::internal(error.to_string()))?
            .ok_or_else(|| {
                BotError::blocked(format!(
                    "session {session} has no durable Bot identity and cannot own direct evidence"
                ))
            })?;
        if identity.kind != "bot" || identity.id != record.id.as_str() {
            return Err(BotError::blocked(format!(
                "session {session} does not belong to Bot {}",
                record.id
            )));
        }
        self.app
            .session_bot_record(session)
            .await
            .map_err(|error| BotError::blocked(error.to_string()))?
            .ok_or_else(|| {
                BotError::blocked(format!(
                    "session {session} is not runnable as Bot {}",
                    record.id
                ))
            })?;
        Ok(())
    }

    /// An edit may verify an existing binding but cannot establish ownership.
    async fn validate_task_caller(
        &self,
        store: &Arc<crate::bot::BotStore>,
        record: &BotRecord,
        task: &BotTaskRecord,
        session_id: Option<&SessionId>,
        actor: &str,
    ) -> Result<(), BotError> {
        let Some(session_id) = session_id else {
            return Ok(());
        };
        if let Some(existing) = &task.execution_session_id {
            if is_human(actor) && existing != session_id {
                return Err(BotError::conflict(
                    format!(
                        "task {} execution is already bound to a Bot session",
                        task.id
                    ),
                    None,
                ));
            }
            if !is_human(actor) && existing != session_id {
                return Err(BotError::blocked(format!(
                    "task {} is bound to another Bot session; this session cannot execute or complete it",
                    task.id
                )));
            }
        }
        self.validate_direct_task_session(store, record, session_id)
            .await
    }

    /// Verify the task's trusted direct-execution session.
    async fn ensure_task_direct_session(
        &self,
        store: &Arc<crate::bot::BotStore>,
        record: &BotRecord,
        task: &BotTaskRecord,
        session_id: Option<&SessionId>,
        actor: &str,
    ) -> Result<BotTaskRecord, BotError> {
        if let Some(existing) = &task.execution_session_id {
            self.validate_direct_task_session(store, record, existing)
                .await?;
            if (session_id.is_some() || !is_human(actor)) && session_id != Some(existing) {
                return Err(BotError::blocked(
                    "direct workspace evidence must be submitted from the task's bound Bot session",
                ));
            }
            return Ok(task.clone());
        }
        if is_human(actor) {
            return Err(BotError::blocked(
                "task has no bound execution session; use explicit user acceptance or Worker evidence",
            ));
        }
        Err(BotError::blocked(
            "task has no bound execution session; start the task from the executing Bot session before submitting direct workspace evidence",
        ))
    }

    async fn work_task_complete(
        &self,
        actor: &str,
        bot_ref: &str,
        task_id: &BotTaskId,
        expected_version: u64,
        evidence: Vec<BotTaskEvidence>,
        user_acceptance: bool,
        session_id: Option<&SessionId>,
    ) -> Result<BotResponse, BotError> {
        let (store, record) = self.work_deps(bot_ref, actor, "complete a task").await?;
        if user_acceptance && !is_human(actor) {
            return Err(BotError::invalid(
                "only a trusted local user may provide manual task acceptance",
            ));
        }
        validate_evidence(&evidence)?;
        let task = require_task(&store, &record.id, task_id)?;
        if task.version != expected_version {
            return Err(BotError::conflict(
                format!(
                    "task {task_id} changed concurrently (expected version {expected_version}, current {})",
                    task.version
                ),
                Some(task.version),
            ));
        }
        if !is_human(actor) && store.group_task_exhausted(task_id)? {
            return Err(BotError::blocked(format!(
                "task {task_id} group budget is exhausted; a trusted user must resolve the budget before a Bot can complete it"
            )));
        }
        if task.cancel_requested
            || !matches!(
                task.state,
                BotTaskState::Working | BotTaskState::Waiting | BotTaskState::NeedsUser
            )
        {
            return Err(BotError::blocked(format!(
                "task {task_id} is {}; only a working, waiting or needs-user task can be completed",
                task.state.as_str()
            )));
        }
        let needs_direct = evidence
            .iter()
            .any(|item| matches!(item, BotTaskEvidence::WorkspaceFile { .. }))
            || task
                .acceptance
                .iter()
                .any(|item| matches!(item.check, Some(BotTaskCheck::WorkspaceFile { .. })));
        let task = if needs_direct {
            self.ensure_task_direct_session(&store, &record, &task, session_id, actor)
                .await?
        } else {
            task
        };
        let before_refresh = task.clone();
        self.refresh_task_active_workers(&store, &record, task_id)
            .await?;
        let task = store.task(task_id)?.unwrap_or(task);
        if task.version != expected_version {
            // The Host's own mechanical projection (Worker presence changed)
            // runs inside this call and bumps the version. Adopt that version
            // only when nothing else about the task moved; an external edit,
            // cancellation or terminal transition still fails CAS.
            let host_projection = !task.cancel_requested
                && matches!(
                    task.state,
                    BotTaskState::Working | BotTaskState::Waiting | BotTaskState::NeedsUser
                )
                && task.id == before_refresh.id
                && task.bot_id == before_refresh.bot_id
                && task.title == before_refresh.title
                && task.description == before_refresh.description
                && task.acceptance == before_refresh.acceptance
                && task.workspace == before_refresh.workspace
                && task.execution_session_id == before_refresh.execution_session_id
                && task.origin_run_id == before_refresh.origin_run_id
                && task.origin_automation_id == before_refresh.origin_automation_id
                && task.created_by == before_refresh.created_by
                && task.created_at == before_refresh.created_at
                && task.cancel_requested == before_refresh.cancel_requested;
            if !host_projection {
                return Err(BotError::conflict(
                    "task changed during completion",
                    Some(task.version),
                ));
            }
        }
        let workers = store.workers_for_task(task_id)?;
        let mut blockers: Vec<String> = Vec::new();
        let active: Vec<&BotWorkerRecord> = workers
            .iter()
            .filter(|worker| worker.state.is_active())
            .collect();
        if !active.is_empty() {
            blockers.push(format!(
                "active Workers remain: {}",
                active
                    .iter()
                    .map(|worker| format!("{} ({})", worker.id, worker.state.as_str()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        for worker in &workers {
            if let Some(session) = &worker.session_id {
                let pending = self.session_live_pending_count(session).await?;
                if pending > 0 {
                    blockers.push(format!(
                        "Worker {} session {session} has {pending} pending approval/clarification item(s)",
                        worker.id
                    ));
                }
            }
        }
        if !active.is_empty() {
            return Err(BotError::blocked(format!(
                "task {task_id} cannot be completed: {}",
                blockers.join("; ")
            )));
        }
        for worker in &workers {
            if worker.dismissed {
                continue;
            }
            if matches!(
                worker.state,
                BotWorkerState::Failed
                    | BotWorkerState::Cancelled
                    | BotWorkerState::Interrupted
                    | BotWorkerState::Unknown
            ) {
                blockers.push(format!(
                    "Worker {} is {} and must be resolved or explicitly dismissed before completion",
                    worker.id,
                    worker.state.as_str()
                ));
            }
        }
        if !blockers.is_empty() {
            return Err(BotError::blocked(format!(
                "task {task_id} cannot be completed: {}",
                blockers.join("; ")
            )));
        }
        // Completion is the final delivery check, so it must enforce the same
        // delegated-Worker delivery contract the blocker projection names.
        // Otherwise a main-workspace file requirement whose size check passes
        // on an unrelated pre-existing file would accept `workspace_file`
        // evidence without proving the delegated Worker's delivery.
        if !(is_human(actor) && user_acceptance) {
            for worker in &workers {
                if worker.dismissed || worker.state != BotWorkerState::Completed {
                    continue;
                }
                if let Err(error) = self.verify_group_delivery(&store, &record, &task, worker) {
                    return Err(BotError::blocked(format!(
                        "task {task_id} cannot be completed: delivery evidence for Worker {}: {error}",
                        worker.id
                    )));
                }
            }
        }

        let mut evidence_views = Vec::with_capacity(evidence.len());
        for item in &evidence {
            evidence_views.push(
                self.verify_task_evidence(&store, &record, &task, item)
                    .await?,
            );
        }
        let mut check_results = Vec::with_capacity(task.acceptance.len());
        for item in &task.acceptance {
            let result = self
                .verify_acceptance_item(&store, &record, &task, item, actor, user_acceptance)
                .await?;
            check_results.push(result);
        }
        let failed_checks: Vec<String> = check_results
            .iter()
            .filter(|check| !check.passed)
            .map(|check| format!("[{}] {}", check.id, check.detail))
            .collect();
        if !failed_checks.is_empty() {
            return Err(BotError::blocked(format!(
                "task {task_id} cannot be completed: acceptance requirements failed: {}",
                failed_checks.join("; ")
            )));
        }
        let has_structured = task
            .acceptance
            .iter()
            .any(|item| !matches!(item.check, Some(BotTaskCheck::Manual { .. }) | None));
        let structured_file = task.acceptance.iter().any(|item| {
            matches!(
                item.check,
                Some(BotTaskCheck::DeliverableFile { .. })
                    | Some(BotTaskCheck::WorkspaceFile { .. })
            )
        }) && check_results.iter().all(|check| check.passed);
        let has_file_evidence = evidence_views
            .iter()
            .any(|item| matches!(item.kind.as_str(), "file" | "workspace_file") && item.verified);
        // A Worker terminal (or its self-reported success) is execution fact,
        // not delivery proof. Unless a trusted person explicitly accepts the
        // task, completion needs a host-verified deliverable file — either
        // offered as evidence or declared as a passing acceptance check. This
        // blocks "Worker said it finished but nothing exists on disk".
        if !(is_human(actor) && user_acceptance) && !structured_file && !has_file_evidence {
            return Err(BotError::blocked(format!(
                "task {task_id} cannot be completed without a host-verified deliverable file; a Worker terminal or model summary alone is not proof of delivery (a trusted user may pass explicit user acceptance)"
            )));
        }
        if !is_human(actor) && evidence.is_empty() && !has_structured {
            return Err(BotError::blocked(format!(
                "task {task_id} cannot be completed by the Bot without host-verifiable evidence or structured acceptance checks"
            )));
        }
        if is_human(actor) && !user_acceptance && !has_structured && evidence.is_empty() {
            return Err(BotError::blocked(format!(
                "task {task_id} declares manual acceptance requirements; pass explicit user acceptance (user_acceptance=true) to complete it"
            )));
        }
        let now = leveler_core::now().to_rfc3339();
        let completion = BotTaskCompletionView {
            completed_by: actor.to_owned(),
            completed_at: now,
            user_acceptance: user_acceptance && is_human(actor),
            evidence: evidence_views,
            checks: check_results,
        };
        let updated = store.transition_task(
            task_id,
            task.version,
            BotTaskState::Done,
            None,
            Some(false),
            Some(&completion),
            actor,
            "task_completed",
        )?;
        store.ignore_events_for_task(task_id)?;
        self.app.bot_work_notify().notify_one();
        Ok(BotResponse::Task {
            task: Box::new(
                self.build_task_view(&store, &record, &updated, true)
                    .await?,
            ),
        })
    }

    async fn work_task_cancel(
        &self,
        actor: &str,
        bot_ref: &str,
        task_id: &BotTaskId,
        expected_version: u64,
        reason: Option<String>,
    ) -> Result<BotResponse, BotError> {
        let (store, record) = self.work_deps(bot_ref, actor, "cancel a task").await?;
        let reason = match reason.as_deref() {
            Some(raw) => validate_reason(raw, "cancel reason", false)?,
            None => None,
        };
        let task = require_task(&store, &record.id, task_id)?;
        if task.version != expected_version {
            return Err(BotError::conflict(
                format!(
                    "task {task_id} changed concurrently (expected version {expected_version}, current {})",
                    task.version
                ),
                Some(task.version),
            ));
        }
        match task.state {
            BotTaskState::Done | BotTaskState::Failed => {
                return Err(BotError::blocked(format!(
                    "task {task_id} is {}; reopen it before cancelling",
                    task.state.as_str()
                )));
            }
            BotTaskState::Cancelled => {
                return Ok(BotResponse::Task {
                    task: Box::new(self.build_task_view(&store, &record, &task, true).await?),
                });
            }
            _ => {}
        }
        self.refresh_task_active_workers(&store, &record, task_id)
            .await?;
        let task = require_task(&store, &record.id, task_id)?;
        let workers = store.workers_for_task(task_id)?;
        let active: Vec<BotWorkerRecord> = workers
            .into_iter()
            .filter(|worker| worker.state.is_active())
            .collect();
        // Reject the entire cascade before publishing cancellation. A later
        // takeover changes the Worker version checked by request_worker_cancel.
        if !is_human(actor)
            && let Some(worker) = active.iter().find(|worker| worker.takeover_by.is_some())
        {
            return Err(BotError::conflict(
                format!(
                    "Worker {} is under user control; the Bot cannot cancel its task",
                    worker.id
                ),
                Some(task.version),
            ));
        }
        let reason_text = reason.unwrap_or_else(|| "task cancelled".to_owned());
        let updated = if active.is_empty() {
            let updated = store.transition_task(
                task_id,
                expected_version,
                BotTaskState::Cancelled,
                Some(&reason_text),
                Some(true),
                None,
                actor,
                "task_cancelled",
            )?;
            store.ignore_events_for_task(task_id)?;
            updated
        } else {
            let updated = if task.state == BotTaskState::Cancelling && !task.cancel_requested {
                task.clone()
            } else if task.state == BotTaskState::Cancelling {
                task.clone()
            } else {
                store.transition_task(
                    task_id,
                    expected_version,
                    BotTaskState::Cancelling,
                    Some(&reason_text),
                    Some(true),
                    None,
                    actor,
                    "task_cancel_requested",
                )?
            };
            for worker in &active {
                self.request_worker_cancel(&store, worker, &reason_text, actor)
                    .await?;
            }
            for worker in &active {
                let _ = self.reconcile_worker(&store, &worker.id).await;
            }
            self.reconcile_task_from_workers(&store, &record.id, task_id)
                .await?;
            store.task(task_id)?.unwrap_or(updated)
        };
        self.app.bot_work_notify().notify_one();
        Ok(BotResponse::Task {
            task: Box::new(
                self.build_task_view(&store, &record, &updated, true)
                    .await?,
            ),
        })
    }

    async fn work_task_reopen(
        &self,
        actor: &str,
        bot_ref: &str,
        task_id: &BotTaskId,
        expected_version: u64,
        reason: Option<String>,
    ) -> Result<BotResponse, BotError> {
        let (store, record) = self.work_deps(bot_ref, actor, "reopen a task").await?;
        let reason = match reason.as_deref() {
            Some(raw) => validate_reason(raw, "reopen reason", false)?,
            None => None,
        };
        let task = require_task(&store, &record.id, task_id)?;
        if task.version != expected_version {
            return Err(BotError::conflict(
                format!(
                    "task {task_id} changed concurrently (expected version {expected_version}, current {})",
                    task.version
                ),
                Some(task.version),
            ));
        }
        if !matches!(task.state, BotTaskState::Done | BotTaskState::Failed) {
            return Err(BotError::blocked(format!(
                "task {task_id} is {}; only a Done or Failed task can be reopened",
                task.state.as_str()
            )));
        }
        let updated = store.transition_task(
            task_id,
            expected_version,
            BotTaskState::Planned,
            reason.as_deref(),
            Some(false),
            None,
            actor,
            "task_reopened",
        )?;
        self.app.bot_work_notify().notify_one();
        Ok(BotResponse::Task {
            task: Box::new(
                self.build_task_view(&store, &record, &updated, true)
                    .await?,
            ),
        })
    }

    // ── Worker handlers ─────────────────────────────────────────────────────

    async fn require_dispatchable_run(
        &self,
        store: &crate::bot::BotStore,
        run: &str,
    ) -> Result<(), BotError> {
        let current = store
            .automation_run(&BotAutomationRunId::new(run.to_owned()))?
            .ok_or_else(|| BotError::blocked("automation run no longer exists"))?;
        if !current.state.is_active() || current.cancel_requested {
            return Err(BotError::blocked(
                "automation run is stopping or already terminal",
            ));
        }
        // A scheduled turn's original admission is not authority to start
        // another Worker after revocation or a change of execution scope.
        if matches!(current.source, BotAutomationSource::Schedule { .. }) {
            let owner = store
                .get(&current.bot_id)?
                .ok_or_else(|| BotError::blocked("owning Bot is unavailable"))?;
            let rule = store
                .automation(&current.automation_id)?
                .filter(|rule| rule.bot_id == owner.id && rule.enabled)
                .ok_or_else(|| BotError::blocked("scheduled automation is disabled or missing"))?;
            self.verify_schedule_link(&owner, &rule, Some(&current.source))
                .await?;
        }
        Ok(())
    }

    // A group conversation is shared across user requests. Charge its
    // attributed turns only, and stop only work owned by this task.
    async fn group_budget_exhausted(
        &self,
        store: &Arc<crate::bot::BotStore>,
        task: &BotTaskRecord,
        bind: bool,
    ) -> Result<bool, BotError> {
        let Some(source) = task.execution_session_id.as_ref() else {
            return Ok(false);
        };
        if task.origin_run_id.is_some() || store.group_for_session(source)?.is_none() {
            return Ok(false);
        }
        let db = self
            .app
            .open_database()
            .await
            .map_err(|e| BotError::internal(e.to_string()))?;
        if bind {
            store.bind_group_turn(&db, source, &task.id).await?;
        }
        if !store.group_usage(&db, &task.id).await?.exhausted {
            return Ok(false);
        }
        store.mark_group_exhausted(&task.id)?;
        store.ignore_events_for_task(&task.id)?;
        for worker in store.workers_for_task(&task.id)? {
            if worker.state.is_active() && worker.takeover_by.is_none() && !worker.cancel_requested
            {
                self.request_worker_cancel(store, &worker, "group_budget_exhausted", "host")
                    .await?;
            }
        }
        // Exhaustion also ends the group turn that is still executing for this
        // task (for example a Worker wait that moved on to a clarification).
        // Refusing later task operations alone would leave that turn alive;
        // an answer arriving afterwards could then run workspace tools and
        // provider rounds outside the exhausted budget.
        let linked_running = store
            .linked_running_group_turns(&db, source, &task.id)
            .await?;
        if !linked_running.is_empty() && self.active.is_running(source) {
            self.cancel_active(source);
        }
        Ok(true)
    }

    pub(crate) async fn delegate_worker(
        &self,
        route: &crate::bot::groups::GroupRoute,
        session: &SessionId,
        target: &BotId,
        actor: &str,
        request_id: CommandId,
        create: BotWorkerCreate,
    ) -> Result<BotResponse, BotError> {
        let store = self.bot_store()?;
        let record = self
            .app
            .session_bot_record(session)
            .await
            .map_err(|e| BotError::blocked(e.to_string()))?
            .ok_or_else(|| BotError::blocked("missing group session owner"))?;
        self.validate_direct_task_session(&store, &record, session)
            .await?;
        let task = require_task(&store, &record.id, &create.task_id)?;
        if task.execution_session_id.as_ref() != Some(session)
            || task.origin_run_id.is_some()
            || store.automation_for_session(session)?.is_some()
            || is_human(actor)
            || !route.targets.contains(target)
            || !crate::bot::policy::tool_in_scope("worker_create", &record.config)
        {
            return Err(BotError::blocked(
                "handoffs require a task owned by the current group session",
            ));
        }
        let (delegation, _) =
            self.app
                .resolve_delegation(&route.group_id, session, &record.id, target)?;
        if delegation.version != route.version {
            return Err(BotError::conflict(
                "group changed before delegation",
                Some(delegation.version),
            ));
        }
        if create.model.is_some() {
            return Err(BotError::invalid(
                "omit model for a group handoff; the member profile supplies it",
            ));
        }
        self.work_worker_create(
            actor,
            record.id.as_str(),
            Some(request_id),
            create,
            Some(delegation),
        )
        .await
    }

    async fn work_worker_create(
        &self,
        actor: &str,
        bot_ref: &str,
        request_id: Option<CommandId>,
        create: BotWorkerCreate,
        delegation: Option<crate::bot::groups::Delegation>,
    ) -> Result<BotResponse, BotError> {
        let (store, record) = self.work_deps(bot_ref, actor, "create a Worker").await?;
        let title = validate_title(&create.title, "worker title")?;
        if title.chars().count() > BOT_WORKER_TITLE_MAX_CHARS {
            return Err(BotError::invalid(format!(
                "worker title is too long (at most {BOT_WORKER_TITLE_MAX_CHARS} characters)"
            )));
        }
        let brief = validate_multiline(
            &create.brief,
            "worker brief",
            BOT_WORKER_BRIEF_MAX_CHARS,
            true,
        )?;
        if let Some(timeout) = create.timeout_secs
            && (timeout == 0 || timeout > BOT_WORKER_TIMEOUT_MAX_SECS)
        {
            return Err(BotError::invalid(format!(
                "worker timeout_secs must be between 1 and {BOT_WORKER_TIMEOUT_MAX_SECS}"
            )));
        }
        let task = require_task(&store, &record.id, &create.task_id)?;
        match &create.workspace {
            BotWorkerWorkspaceRequest::Directory { .. } | BotWorkerWorkspaceRequest::Shared
                if !is_human(actor) =>
            {
                return Err(BotError::invalid(
                    "only a trusted local user may select a Worker directory or shared workspace",
                ));
            }
            _ => {}
        }
        let fingerprint = if request_id.is_some() {
            let mut payload = serde_json::json!({
                "action": "worker_create",
                "bot_id": record.id,
                "task_id": create.task_id,
                "title": title,
                "brief": brief,
                "workspace": create.workspace,
                "model": create.model,
                "read_only": create.read_only,
                "timeout_secs": create.timeout_secs,
            });
            if let Some(d) = &delegation {
                payload["handoff"] = serde_json::json!([d.group_id, d.source, d.recipient.id]);
            }
            Some(super::bot_host::command_fingerprint(&payload)?)
        } else {
            None
        };
        let receipt = request_id
            .as_ref()
            .zip(fingerprint.as_deref())
            .map(|(id, fp)| (id.as_str(), fp));
        let replay = receipt
            .map(|(key, fingerprint)| store.lookup_worker_create_receipt(key, actor, fingerprint))
            .transpose()?
            .flatten();
        // A settled receipt is a read. Reopening a failed task, enabling a
        // paused Bot or re-running workspace preparation must not be required.
        if let Some((existing, completed)) = &replay
            && (*completed || !existing.state.is_preparing())
        {
            return Ok(BotResponse::Worker {
                worker: Box::new(self.build_worker_view(&store, existing).await?),
            });
        }
        if record.lifecycle != BotLifecycle::Active {
            return Err(BotError::blocked(format!(
                "Bot {} is {}; resume it before creating a Worker",
                record.name,
                record.lifecycle.as_str()
            )));
        }
        store.read_soul(&record)?;
        if !matches!(
            task.state,
            BotTaskState::Planned
                | BotTaskState::Working
                | BotTaskState::Waiting
                | BotTaskState::NeedsUser
        ) || task.cancel_requested
        {
            return Err(BotError::blocked(format!(
                "task {} is {} and cannot accept a new Worker; reopen or resume the task first",
                task.id,
                task.state.as_str()
            )));
        }
        if let Some(model) = &create.model
            && !self.app.model_refs().contains(model)
        {
            return Err(BotError::invalid(format!(
                "model `{model}` is not configured in this environment"
            )));
        }
        if let Some((existing, _)) = replay {
            let worker = self
                .advance_worker_creation(&store, &record, &existing)
                .await?;
            self.notify_worker_active(&store, &worker);
            return Ok(BotResponse::Worker {
                worker: Box::new(self.build_worker_view(&store, &worker).await?),
            });
        }
        if let Some(run) = task.origin_run_id.as_deref() {
            self.require_dispatchable_run(&store, run).await?;
        }
        if self
            .group_budget_exhausted(&store, &task, !is_human(actor))
            .await?
        {
            return Err(BotError::blocked("group task budget exhausted"));
        }
        // The store checks concurrency in the Worker insertion transaction.
        if matches!(create.workspace, BotWorkerWorkspaceRequest::Shared)
            && store.has_active_shared_worker(&record.id)?
        {
            return Err(BotError::blocked(
                "another Worker already shares this Bot's workspace; a shared workspace admits one active Worker at a time",
            ));
        }
        let worker_id = BotWorkerId::generate();
        let bot_workspace = self.worker_bot_workspace(&record)?;
        let plan = self
            .resolve_worker_workspace(&record, &bot_workspace, &create, actor, &worker_id)
            .await?;
        let snapshot = match &delegation {
            Some(d) => {
                store.read_soul(&d.recipient)?;
                let mut config = crate::bot::policy::effective_worker_config(
                    &record.config,
                    &d.recipient.config,
                    create.read_only,
                );
                // An unset member model follows the host default, including
                // when the task owner explicitly selected another provider.
                config.model = d.recipient.config.model.clone();
                config
            }
            None => record.config.clone(),
        };
        let mode = snapshot.permission_mode;
        let model = create.model.clone().or_else(|| snapshot.model.clone());
        let new = NewBotWorker {
            id: worker_id.clone(),
            bot_id: record.id.clone(),
            task_id: create.task_id.clone(),
            title,
            brief,
            session_request_id: format!("bot-worker-session-{worker_id}"),
            workspace_kind: plan.kind,
            workspace_path: plan.path.clone(),
            workspace_managed: plan.managed,
            workspace_branch: plan.branch.clone(),
            workspace_base_ref: plan.base_ref.clone(),
            workspace_base_commit: plan.base_commit.clone(),
            workspace_repo: plan.repo.clone(),
            model,
            permission_mode: mode,
            config_snapshot: snapshot,
            read_only: create.read_only,
            timeout_secs: create.timeout_secs,
            created_by: actor.to_owned(),
            create_request_id: request_id.as_ref().map(ToString::to_string),
            create_fingerprint: fingerprint.clone(),
        };
        let (worker, created) =
            store.insert_worker_with_receipt(&new, delegation.as_ref(), receipt)?;
        let worker = if created {
            self.reconcile_task_from_workers(&store, &record.id, &create.task_id)
                .await?;
            self.advance_worker_creation(&store, &record, &worker)
                .await?
        } else if worker.state.is_preparing() {
            self.advance_worker_creation(&store, &record, &worker)
                .await?
        } else {
            self.maybe_reconcile_worker(&store, &worker.id)
                .await?
                .unwrap_or(worker)
        };
        self.notify_worker_active(&store, &worker);
        self.app.bot_work_notify().notify_one();
        Ok(BotResponse::Worker {
            worker: Box::new(self.build_worker_view(&store, &worker).await?),
        })
    }

    async fn work_worker_list(
        &self,
        actor: &str,
        bot_ref: &str,
        task_id: Option<&BotTaskId>,
        include_closed: bool,
    ) -> Result<BotResponse, BotError> {
        let (store, record) = self.work_deps(bot_ref, actor, "list Workers").await?;
        if let Some(task_id) = task_id {
            let _ = require_task(&store, &record.id, task_id)?;
        }
        let workers = store.workers_for_bot(&record.id, task_id, include_closed)?;
        let mut views = Vec::with_capacity(workers.len());
        for worker in &workers {
            views.push(self.build_worker_view(&store, worker).await?);
        }
        Ok(BotResponse::Workers { workers: views })
    }

    async fn work_worker_get(
        &self,
        actor: &str,
        bot_ref: &str,
        worker_id: &BotWorkerId,
    ) -> Result<BotResponse, BotError> {
        let (store, record) = self.work_deps(bot_ref, actor, "read a Worker").await?;
        let worker = require_worker(&store, &record.id, worker_id)?;
        Ok(BotResponse::Worker {
            worker: Box::new(self.build_worker_view(&store, &worker).await?),
        })
    }

    async fn work_worker_continue(
        &self,
        actor: &str,
        bot_ref: &str,
        worker_id: &BotWorkerId,
        request_id: Option<CommandId>,
        content: String,
    ) -> Result<BotResponse, BotError> {
        let (store, record) = self.work_deps(bot_ref, actor, "continue a Worker").await?;
        if record.lifecycle != BotLifecycle::Active {
            return Err(BotError::blocked(format!(
                "Bot {} is {}; resume it before continuing a Worker",
                record.name,
                record.lifecycle.as_str()
            )));
        }
        store.read_soul(&record)?;
        let content = validate_multiline(
            &content,
            "worker continuation content",
            BOT_WORKER_CONTINUE_MAX_CHARS,
            true,
        )?;
        let fingerprint = if request_id.is_some() {
            Some(super::bot_host::command_fingerprint(&serde_json::json!({
                "action": "worker_continue",
                "bot_id": record.id,
                "worker_id": worker_id,
                "content": content,
            }))?)
        } else {
            None
        };
        let mut pending_receipt = false;
        if let (Some(request_id), Some(fingerprint)) = (request_id.as_ref(), fingerprint.as_deref())
        {
            match store.begin_command(request_id.as_str(), actor, "worker_continue", fingerprint)? {
                crate::bot::store::BotCommandClaim::Completed(_) => {
                    let worker = require_worker(&store, &record.id, worker_id)?;
                    let fresh = self
                        .maybe_reconcile_worker(&store, worker_id)
                        .await?
                        .unwrap_or(worker);
                    return Ok(BotResponse::Worker {
                        worker: Box::new(self.build_worker_view(&store, &fresh).await?),
                    });
                }
                crate::bot::store::BotCommandClaim::Pending => pending_receipt = true,
                crate::bot::store::BotCommandClaim::Fresh => {}
            }
        }
        let worker = require_worker(&store, &record.id, worker_id)?;
        if worker.dismissed {
            return Err(BotError::blocked(format!(
                "Worker {worker_id} was dismissed; create a new Worker instead"
            )));
        }
        if worker.takeover_by.is_none()
            && let Some(task) = store.task(&worker.task_id)?
            && let Some(run) = task.origin_run_id.as_deref()
        {
            if store.automation_worker_usage_snapshot(worker_id)?.is_some() {
                return Err(BotError::blocked(
                    "this Worker has completed its automation handoff; take control to continue independently or dispatch a new Worker",
                ));
            }
            self.require_dispatchable_run(&store, run).await?;
        }
        if !is_human(actor) && worker.takeover_by.is_some() {
            return Err(BotError::conflict(
                format!(
                    "Worker {worker_id} is under user control ({}); the Bot cannot continue it until released",
                    worker.controlled_by()
                ),
                Some(worker.version),
            ));
        }
        let fresh = self
            .maybe_reconcile_worker(&store, worker_id)
            .await?
            .unwrap_or(worker);
        if fresh.workspace_state != "ready" || fresh.workspace_released_at.is_some() {
            return Err(BotError::blocked(format!(
                "Worker {worker_id} workspace is {} and cannot accept new work",
                fresh.workspace_state
            )));
        }
        if !Path::new(&fresh.workspace_path).is_dir() {
            return Err(BotError::blocked(format!(
                "Worker {worker_id} workspace {} is missing",
                fresh.workspace_path
            )));
        }
        if fresh.state.is_active() {
            return Err(BotError::conflict(
                format!(
                    "Worker {worker_id} is still {}; wait for it to settle or cancel it first",
                    fresh.state.as_str()
                ),
                Some(fresh.version),
            ));
        }
        if fresh.state == BotWorkerState::Unknown && !is_human(actor) {
            return Err(BotError::blocked(format!(
                "Worker {worker_id} outcome is unknown; only a trusted local user can explicitly continue it"
            )));
        }
        let Some(session) = fresh.session_id.clone() else {
            return Err(BotError::blocked(format!(
                "Worker {worker_id} has no Runtime session"
            )));
        };
        if self.active.is_running(&session) {
            return Err(BotError::conflict(
                format!("Worker {worker_id} session {session} has an active turn"),
                Some(fresh.version),
            ));
        }
        if self.session_live_pending_count(&session).await? > 0 {
            return Err(BotError::blocked(format!(
                "Worker {worker_id} session {session} has a pending approval/clarification; resolve it before continuing"
            )));
        }
        let snapshot = self.snapshot(&session).await.map_err(|error| {
            BotError::internal(format!("could not read Worker session: {error}"))
        })?;
        if !snapshot.interrupted_tool_calls.is_empty() {
            return Err(BotError::blocked(format!(
                "Worker {worker_id} session {session} is behind the crash-recovery gate; acknowledge the interrupted tool calls in the session before continuing"
            )));
        }
        // A retried continuation whose original handler died before completing
        // its receipt is bound to the attempt it already created. Resume that
        // attempt and finish the receipt; never add a second attempt for the
        // same command id, even if the attempt has already settled.
        if pending_receipt
            && let (Some(request_id), Some(fingerprint)) =
                (request_id.as_ref(), fingerprint.as_deref())
            && let Some(existing) =
                store.worker_attempt_for_command(worker_id, request_id.as_str())?
        {
            let worker_now = if fresh.state.is_preparing() {
                self.advance_worker_creation(&store, &record, &fresh)
                    .await?
            } else {
                fresh
            };
            let _ = store.complete_command(
                request_id.as_str(),
                Some(&record.id),
                actor,
                "worker_continue",
                fingerprint,
                &serde_json::json!({
                    "worker_id": worker_id,
                    "attempt": existing.attempt
                }),
            );
            self.notify_worker_active(&store, &worker_now);
            self.app.bot_work_notify().notify_one();
            return Ok(BotResponse::Worker {
                worker: Box::new(self.build_worker_view(&store, &worker_now).await?),
            });
        }
        // Takeover changes cancellation and attribution, never membership.
        if let Some((group, source, target)) = store.delegated_worker(&fresh.id)? {
            self.app
                .resolve_delegation(&group, &source, &record.id, &target)?;
        }
        if fresh.takeover_by.is_none() {
            let task = require_task(&store, &record.id, &fresh.task_id)?;
            if self
                .group_budget_exhausted(&store, &task, !is_human(actor))
                .await?
            {
                return Err(BotError::blocked("group task budget exhausted"));
            }
        }
        // A Pending receipt with the worker already Preparing or Running is a
        // resumed command; advance the existing attempt instead of adding one.
        let next_attempt = fresh.attempt.saturating_add(1);
        let next_attempt_id = format!("{}-a{next_attempt}", fresh.id.as_str());
        let existing_attempt = store.worker_attempt(&next_attempt_id)?;
        let updated = if existing_attempt.is_some() {
            if fresh.state.is_preparing() || fresh.attempt >= next_attempt {
                self.advance_worker_creation(&store, &record, &fresh)
                    .await?
            } else {
                // Attempt row exists but the worker record was not moved yet
                // (crash between insertion and state update).
                let moved = store.update_worker(
                    &fresh.id,
                    Some(fresh.version),
                    true,
                    &WorkerPatch {
                        state: Some(BotWorkerState::Preparing),
                        expected_states: Some(vec![fresh.state]),
                        attempt: Some(next_attempt),
                        clear_finished: true,
                        cancel_requested: Some(false),
                        clear_cancel_reason: true,
                        ..WorkerPatch::default()
                    },
                    Some((actor, "worker_continued", "resumed attempt")),
                )?;
                self.advance_worker_creation(&store, &record, &moved)
                    .await?
            }
        } else {
            let db = self
                .app
                .open_database()
                .await
                .map_err(|error| BotError::internal(error.to_string()))?;
            let baseline_count = MessageRepository::new(&db)
                .count(&session)
                .await
                .map_err(|error| BotError::internal(error.to_string()))?;
            let attempt_request = format!("bot-worker-submit-{next_attempt_id}");
            store.insert_worker_attempt(
                &fresh.id,
                next_attempt,
                &attempt_request,
                baseline_count,
                Some(&content),
                request_id.as_ref().map(CommandId::as_str),
            )?;
            let moved = store.update_worker(
                &fresh.id,
                Some(fresh.version),
                true,
                &WorkerPatch {
                    state: Some(BotWorkerState::Preparing),
                    expected_states: Some(vec![fresh.state]),
                    attempt: Some(next_attempt),
                    clear_finished: true,
                    cancel_requested: Some(false),
                    clear_cancel_reason: true,
                    ..WorkerPatch::default()
                },
                Some((actor, "worker_continued", "new attempt")),
            )?;
            self.advance_worker_creation(&store, &record, &moved)
                .await?
        };
        if let (Some(request_id), Some(fingerprint)) = (request_id.as_ref(), fingerprint.as_deref())
        {
            let _ = store.complete_command(
                request_id.as_str(),
                Some(&record.id),
                actor,
                "worker_continue",
                fingerprint,
                &serde_json::json!({"worker_id": worker_id, "attempt": updated.attempt}),
            );
        }
        self.notify_worker_active(&store, &updated);
        self.app.bot_work_notify().notify_one();
        Ok(BotResponse::Worker {
            worker: Box::new(self.build_worker_view(&store, &updated).await?),
        })
    }

    async fn work_worker_cancel(
        &self,
        actor: &str,
        bot_ref: &str,
        worker_id: &BotWorkerId,
        request_id: Option<CommandId>,
    ) -> Result<BotResponse, BotError> {
        let (store, record) = self.work_deps(bot_ref, actor, "cancel a Worker").await?;
        let fingerprint = if request_id.is_some() {
            Some(super::bot_host::command_fingerprint(&serde_json::json!({
                "action": "worker_cancel",
                "bot_id": record.id,
                "worker_id": worker_id,
            }))?)
        } else {
            None
        };
        if let (Some(request_id), Some(fingerprint)) = (request_id.as_ref(), fingerprint.as_deref())
        {
            if let crate::bot::store::BotCommandClaim::Completed(_) =
                store.begin_command(request_id.as_str(), actor, "worker_cancel", fingerprint)?
            {
                let worker = require_worker(&store, &record.id, worker_id)?;
                let fresh = self
                    .maybe_reconcile_worker(&store, worker_id)
                    .await?
                    .unwrap_or(worker);
                return Ok(BotResponse::Worker {
                    worker: Box::new(self.build_worker_view(&store, &fresh).await?),
                });
            }
        }
        let worker = require_worker(&store, &record.id, worker_id)?;
        if !is_human(actor) && worker.takeover_by.is_some() {
            return Err(BotError::conflict(
                format!(
                    "Worker {worker_id} is under user control ({}); the Bot cannot cancel it",
                    worker.controlled_by()
                ),
                Some(worker.version),
            ));
        }
        let fresh = self
            .maybe_reconcile_worker(&store, worker_id)
            .await?
            .unwrap_or(worker);
        let reason = format!("cancelled by {actor}");
        let updated = if fresh.state.is_active() {
            self.request_worker_cancel(&store, &fresh, &reason, actor)
                .await?;
            let _ = self.reconcile_worker(&store, &fresh.id).await;
            let _ = self
                .reconcile_task_from_workers(&store, &record.id, &fresh.task_id)
                .await;
            store.worker(worker_id)?.unwrap_or(fresh)
        } else {
            fresh
        };
        if let (Some(request_id), Some(fingerprint)) = (request_id.as_ref(), fingerprint.as_deref())
        {
            let _ = store.complete_command(
                request_id.as_str(),
                Some(&record.id),
                actor,
                "worker_cancel",
                fingerprint,
                &serde_json::json!({"worker_id": worker_id}),
            );
        }
        self.app.bot_work_notify().notify_one();
        Ok(BotResponse::Worker {
            worker: Box::new(self.build_worker_view(&store, &updated).await?),
        })
    }

    async fn work_worker_wait(
        &self,
        actor: &str,
        bot_ref: &str,
        worker_ids: Vec<BotWorkerId>,
        timeout_ms: u32,
    ) -> Result<BotResponse, BotError> {
        let (store, record) = self.work_deps(bot_ref, actor, "wait for Workers").await?;
        if worker_ids.is_empty() || worker_ids.len() > 16 {
            return Err(BotError::invalid("worker wait needs 1..=16 worker_ids"));
        }
        for worker_id in &worker_ids {
            let _ = require_worker(&store, &record.id, worker_id)?;
        }
        let timeout = Duration::from_millis(u64::from(timeout_ms.min(BOT_WORKER_WAIT_MAX_MS)));
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let mut workers = Vec::with_capacity(worker_ids.len());
            let mut any_settled = false;
            for worker_id in &worker_ids {
                let worker = require_worker(&store, &record.id, worker_id)?;
                let fresh = self
                    .maybe_reconcile_worker(&store, worker_id)
                    .await?
                    .unwrap_or(worker);
                if fresh.state.is_settled() {
                    any_settled = true;
                }
                workers.push(fresh);
            }
            if any_settled || tokio::time::Instant::now() >= deadline {
                let mut views = Vec::with_capacity(workers.len());
                for worker in &workers {
                    views.push(self.build_worker_view(&store, worker).await?);
                }
                return Ok(BotResponse::Workers { workers: views });
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }

    async fn work_worker_takeover(
        &self,
        actor: &str,
        bot_ref: &str,
        worker_id: &BotWorkerId,
        release: bool,
        expected_version: Option<u64>,
    ) -> Result<BotResponse, BotError> {
        if !is_human(actor) {
            return Err(BotError::invalid(
                "only a trusted local user may take over or release a Worker",
            ));
        }
        let (store, record) = self.work_deps(bot_ref, actor, "take over a Worker").await?;
        let worker = require_worker(&store, &record.id, worker_id)?;
        if let Some(expected) = expected_version
            && worker.version != expected
        {
            return Err(BotError::conflict(
                format!(
                    "worker {worker_id} changed concurrently (expected version {expected}, current {})",
                    worker.version
                ),
                Some(worker.version),
            ));
        }
        if release {
            self.freeze_automation_worker_usage(&store, &worker).await?;
        }
        let updated = if release {
            if worker.takeover_by.is_none() {
                worker.clone()
            } else {
                store.update_worker(
                    worker_id,
                    expected_version,
                    false,
                    &WorkerPatch {
                        takeover: Some(None),
                        ..WorkerPatch::default()
                    },
                    Some((actor, "worker_released", "control returned to Bot")),
                )?
            }
        } else if worker.takeover_by.as_deref() == Some(actor) {
            worker.clone()
        } else {
            store.update_worker(
                worker_id,
                expected_version,
                false,
                &WorkerPatch {
                    takeover: Some(Some(actor.to_owned())),
                    ..WorkerPatch::default()
                },
                Some((actor, "worker_taken_over", "user control")),
            )?
        };
        if !release {
            self.freeze_automation_worker_usage(&store, &updated)
                .await?;
        }
        self.app.bot_work_notify().notify_one();
        Ok(BotResponse::Worker {
            worker: Box::new(self.build_worker_view(&store, &updated).await?),
        })
    }

    async fn work_worker_dismiss(
        &self,
        actor: &str,
        bot_ref: &str,
        worker_id: &BotWorkerId,
        reason: String,
        expected_version: Option<u64>,
    ) -> Result<BotResponse, BotError> {
        let (store, record) = self.work_deps(bot_ref, actor, "dismiss a Worker").await?;
        let reason = validate_reason(&reason, "dismiss reason", true)?.unwrap_or_default();
        let worker = require_worker(&store, &record.id, worker_id)?;
        if let Some(expected) = expected_version
            && worker.version != expected
        {
            return Err(BotError::conflict(
                format!(
                    "worker {worker_id} changed concurrently (expected version {expected}, current {})",
                    worker.version
                ),
                Some(worker.version),
            ));
        }
        let fresh = self
            .maybe_reconcile_worker(&store, worker_id)
            .await?
            .unwrap_or(worker);
        if fresh.state.is_active() {
            return Err(BotError::blocked(format!(
                "Worker {worker_id} is still {}; cancel it before dismissing",
                fresh.state.as_str()
            )));
        }
        let updated = if fresh.dismissed {
            fresh
        } else {
            store.update_worker(
                worker_id,
                None,
                false,
                &WorkerPatch {
                    dismissed: Some(true),
                    dismissed_reason: Some(reason),
                    ..WorkerPatch::default()
                },
                Some((actor, "worker_dismissed", "excluded from completion")),
            )?
        };
        Ok(BotResponse::Worker {
            worker: Box::new(self.build_worker_view(&store, &updated).await?),
        })
    }

    async fn work_worker_cleanup(
        &self,
        actor: &str,
        bot_ref: &str,
        worker_id: &BotWorkerId,
        discard_changes: bool,
        expected_version: Option<u64>,
    ) -> Result<BotResponse, BotError> {
        if !is_human(actor) {
            return Err(BotError::invalid(
                "only a trusted local user may release Worker workspace resources",
            ));
        }
        let (store, record) = self.work_deps(bot_ref, actor, "clean up a Worker").await?;
        let worker = require_worker(&store, &record.id, worker_id)?;
        if let Some(expected) = expected_version
            && worker.version != expected
        {
            return Err(BotError::conflict(
                format!(
                    "worker {worker_id} changed concurrently (expected version {expected}, current {})",
                    worker.version
                ),
                Some(worker.version),
            ));
        }
        let fresh = self
            .maybe_reconcile_worker(&store, worker_id)
            .await?
            .unwrap_or(worker);
        if fresh.state.is_active() {
            return Err(BotError::blocked(format!(
                "Worker {worker_id} is still {}; cancel and settle it before releasing its workspace",
                fresh.state.as_str()
            )));
        }
        if fresh.takeover_by.is_some() {
            return Err(BotError::blocked(format!(
                "Worker {worker_id} is under user control; release control before cleaning its workspace"
            )));
        }
        if let Some(session) = &fresh.session_id {
            if self.active.is_running(session) {
                return Err(BotError::blocked(format!(
                    "Worker {worker_id} session {session} still has a live turn"
                )));
            }
            if self.session_live_pending_count(session).await? > 0 {
                return Err(BotError::blocked(format!(
                    "Worker {worker_id} session {session} still has a pending approval/clarification"
                )));
            }
        }
        if fresh.workspace_state == "released" {
            return Ok(BotResponse::Worker {
                worker: Box::new(self.build_worker_view(&store, &fresh).await?),
            });
        }
        if fresh.workspace_state != "ready" {
            return Err(BotError::blocked(format!(
                "Worker {worker_id} workspace is {}; nothing safe can be released",
                fresh.workspace_state
            )));
        }
        match fresh.workspace_kind {
            BotWorkerWorkspaceKind::Shared => {
                return Err(BotError::blocked(
                    "a shared Bot workspace is never deleted or released by Worker cleanup",
                ));
            }
            BotWorkerWorkspaceKind::Directory if fresh.workspace_managed => {
                let path = Path::new(&fresh.workspace_path);
                let canonical = dunce::canonicalize(path).map_err(|error| {
                    BotError::blocked(format!(
                        "Worker {worker_id} managed workspace is missing: {error}"
                    ))
                })?;
                let marker = canonical.join(worker_marker(worker_id));
                if !marker.is_file() {
                    return Err(BotError::blocked(format!(
                        "Worker {worker_id} workspace {} has no ownership marker; refusing to delete",
                        canonical.display()
                    )));
                }
                let mut entries = std::fs::read_dir(&canonical).map_err(|error| {
                    BotError::blocked(format!("cannot read workspace: {error}"))
                })?;
                let non_marker = entries
                    .by_ref()
                    .flatten()
                    .any(|entry| entry.file_name().to_string_lossy() != worker_marker(worker_id));
                if non_marker && !discard_changes {
                    return Err(BotError::blocked(format!(
                        "Worker {worker_id} managed workspace {} contains files; pass discard_changes to delete them",
                        canonical.display()
                    )));
                }
                std::fs::remove_dir_all(&canonical).map_err(|error| {
                    BotError::blocked(format!(
                        "could not remove managed workspace {}: {error}",
                        canonical.display()
                    ))
                })?;
            }
            BotWorkerWorkspaceKind::Directory => {
                // User-provided directory: never delete user data; release ownership only.
            }
            BotWorkerWorkspaceKind::Worktree => {
                let repo = fresh
                    .workspace_repo
                    .clone()
                    .unwrap_or_else(|| record.config.workspace.clone());
                let repo_workflow = GitWorkflow::with_environment(
                    PathBuf::from(&repo),
                    self.app.environment.clone(),
                );
                let token = CancellationToken::new();
                let path = PathBuf::from(&fresh.workspace_path);
                let branch = fresh.workspace_branch.clone().unwrap_or_default();
                let wt_workflow =
                    GitWorkflow::with_environment(path.clone(), self.app.environment.clone());
                let dirty = path.is_dir()
                    && wt_workflow.has_changes(&token).await.map_err(|error| {
                        BotError::blocked(format!("git status failed: {error}"))
                    })?;
                if dirty && !discard_changes {
                    return Err(BotError::blocked(format!(
                        "Worker {worker_id} worktree has uncommitted changes; commit them or pass discard_changes to delete them"
                    )));
                }
                let commits = if let Some(base) = fresh.workspace_base_commit.as_deref()
                    && path.is_dir()
                {
                    wt_workflow
                        .inspect(&["rev-list", &format!("{base}..HEAD")], token.clone())
                        .await
                        .map(|output| {
                            output
                                .stdout
                                .lines()
                                .map(str::trim)
                                .filter(|line| !line.is_empty())
                                .map(str::to_owned)
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                if !commits.is_empty() && !discard_changes {
                    return Err(BotError::blocked(format!(
                        "Worker {worker_id} branch {branch} has {} commit(s) not integrated into the base; pass discard_changes to delete them",
                        commits.len()
                    )));
                }
                if path.is_dir() {
                    if branch.is_empty() {
                        return Err(BotError::blocked(format!(
                            "Worker {worker_id} worktree has no recorded branch; refusing to delete"
                        )));
                    }
                    repo_workflow
                        .remove_worktree(&path, &branch, &token)
                        .await
                        .map_err(|error| {
                            BotError::blocked(format!(
                                "could not remove Worker worktree {}: {error}",
                                path.display()
                            ))
                        })?;
                } else if !branch.is_empty() {
                    let exists = repo_workflow
                        .inspect(&["branch", "--list", &branch], token.clone())
                        .await
                        .map(|output| !output.stdout.trim().is_empty())
                        .unwrap_or(false);
                    if exists {
                        repo_workflow
                            .delete_branch(&branch, &token)
                            .await
                            .map_err(|error| {
                                BotError::blocked(format!(
                                    "could not delete Worker branch {branch}: {error}"
                                ))
                            })?;
                    }
                }
            }
        }
        let now = leveler_core::now().to_rfc3339();
        let updated = store.update_worker(
            worker_id,
            expected_version,
            false,
            &WorkerPatch {
                workspace_state: Some("released".to_owned()),
                workspace_released_at: Some(now),
                ..WorkerPatch::default()
            },
            Some((actor, "worker_workspace_released", "cleanup")),
        )?;
        Ok(BotResponse::Worker {
            worker: Box::new(self.build_worker_view(&store, &updated).await?),
        })
    }

    // ── Views ───────────────────────────────────────────────────────────────

    async fn build_task_view(
        &self,
        store: &Arc<crate::bot::BotStore>,
        record: &BotRecord,
        task: &BotTaskRecord,
        include_blockers: bool,
    ) -> Result<BotTaskView, BotError> {
        let workers = store.workers_for_task(&task.id)?;
        let mut worker_views = Vec::with_capacity(workers.len());
        let mut worker_sessions = HashSet::new();
        for worker in &workers {
            if let Some(session) = &worker.session_id {
                worker_sessions.insert(session.clone());
            }
            worker_views.push(self.build_worker_view(store, worker).await?);
        }
        let bot = self.bot_view(store, record).await?;
        let pending: Vec<_> = bot
            .pending
            .into_iter()
            .filter(|item| worker_sessions.contains(&item.session_id))
            .collect();
        Ok(BotTaskView {
            id: task.id.clone(),
            bot_id: task.bot_id.clone(),
            title: task.title.clone(),
            description: task.description.clone(),
            acceptance: task.acceptance.clone(),
            state: task.state,
            version: task.version,
            cancel_requested: task.cancel_requested,
            reason: task.reason.clone(),
            created_by: task.created_by.clone(),
            created_at: task.created_at.clone(),
            updated_at: task.updated_at.clone(),
            started_at: task.started_at.clone(),
            completed_at: task.completed_at.clone(),
            workspace: task.workspace.clone(),
            completion: task.completion.clone(),
            workers: worker_views,
            pending,
            execution_session_id: task.execution_session_id.clone(),
            origin_run_id: task.origin_run_id.clone(),
            origin_automation_id: task.origin_automation_id.clone(),
            completion_blockers: if include_blockers {
                Some(self.task_completion_blockers(store, record, task).await?)
            } else {
                None
            },
        })
    }

    /// Host-known facts that currently prevent a Bot-driven completion. This
    /// is a read-only projection over the same authorities completion checks
    /// at call time; it never mutates a task or substitutes for the final
    /// verification.
    async fn task_completion_blockers(
        &self,
        store: &Arc<crate::bot::BotStore>,
        record: &BotRecord,
        task: &BotTaskRecord,
    ) -> Result<Vec<String>, BotError> {
        if task.state.is_terminal() {
            return Ok(Vec::new());
        }
        let mut blockers = Vec::new();
        if task.cancel_requested || task.state == BotTaskState::Cancelling {
            blockers.push(
                "task cancellation is requested or in progress; a cancelled task cannot complete"
                    .into(),
            );
            return Ok(blockers);
        }
        match task.state {
            BotTaskState::Planned => blockers.push(
                "task is planned; start it from the executing Bot session (task_manage start with expected_version) before completing, or ask a trusted user to accept it"
                    .into(),
            ),
            BotTaskState::Blocked => blockers.push(format!(
                "task is blocked{}; resolve the blocking condition first (a trusted user must change its state)",
                task.reason
                    .as_deref()
                    .map(|reason| format!(": {reason}"))
                    .unwrap_or_default()
            )),
            BotTaskState::Working | BotTaskState::Waiting | BotTaskState::NeedsUser => {}
            _ => {}
        }
        let workers = store.workers_for_task(&task.id)?;
        let active: Vec<&BotWorkerRecord> = workers
            .iter()
            .filter(|worker| worker.state.is_active())
            .collect();
        if !active.is_empty() {
            blockers.push(format!(
                "active Workers remain: {}",
                active
                    .iter()
                    .map(|worker| format!("{} ({})", worker.id, worker.state.as_str()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        for worker in &workers {
            if let Some(session) = &worker.session_id {
                let pending = self.session_live_pending_count(session).await?;
                if pending > 0 {
                    blockers.push(format!(
                        "Worker {} session {session} has {pending} pending approval/clarification item(s)",
                        worker.id
                    ));
                }
            }
        }
        for worker in &workers {
            if !worker.dismissed
                && matches!(
                    worker.state,
                    BotWorkerState::Failed
                        | BotWorkerState::Cancelled
                        | BotWorkerState::Interrupted
                        | BotWorkerState::Unknown
                )
            {
                blockers.push(format!(
                    "Worker {} is {} and must be resolved or explicitly dismissed (worker_control dismiss) before completion",
                    worker.id,
                    worker.state.as_str()
                ));
            }
        }
        for worker in &workers {
            if worker.dismissed || worker.state != BotWorkerState::Completed {
                continue;
            }
            if let Err(error) = self.verify_group_delivery(store, record, task, worker) {
                let text = format!("delivery evidence for Worker {}: {error}", worker.id);
                if !blockers.contains(&text) {
                    blockers.push(text);
                }
            }
        }
        let actor = format!("bot:{}", record.id.as_str());
        for item in &task.acceptance {
            match self
                .verify_acceptance_item(store, record, task, item, &actor, false)
                .await
            {
                Ok(result) if result.passed => {}
                Ok(result) => blockers.push(format!(
                    "acceptance [{}] {}: {}",
                    result.id, result.description, result.detail
                )),
                Err(error) => blockers.push(format!(
                    "acceptance [{}] {}: {error}",
                    item.id, item.description
                )),
            }
        }
        let structured_file = task.acceptance.iter().any(|item| {
            matches!(
                item.check,
                Some(BotTaskCheck::DeliverableFile { .. })
                    | Some(BotTaskCheck::WorkspaceFile { .. })
            )
        });
        if !structured_file {
            blockers.push(
                "completion also needs host-verified deliverable file evidence: `file` {worker_id, path} inside a completed Worker's workspace, or `workspace_file` {path} in the task's bound main session workspace (a Worker terminal or model summary alone is not delivery proof)"
                    .into(),
            );
        }
        Ok(blockers)
    }

    async fn build_worker_view(
        &self,
        store: &Arc<crate::bot::BotStore>,
        worker: &BotWorkerRecord,
    ) -> Result<BotWorkerView, BotError> {
        let pending_count = match &worker.session_id {
            Some(session) => self.session_live_pending_count(session).await? as u32,
            None => 0,
        };
        let state = if pending_count > 0 && worker.state.is_active() {
            BotWorkerState::WaitingUser
        } else {
            worker.state
        };
        let live = worker
            .session_id
            .as_ref()
            .is_some_and(|session| self.active.is_running(session));
        let runtime_state = if pending_count > 0 {
            BotRuntimeState::NeedsUser
        } else if live {
            BotRuntimeState::Running
        } else if worker.state.is_active() {
            BotRuntimeState::Unknown
        } else {
            BotRuntimeState::Idle
        };
        let result = worker
            .result
            .as_ref()
            .map(|value| serde_json::from_value::<BotWorkerResultView>(value.clone()))
            .transpose()
            .map_err(|error| BotError::internal(format!("corrupt Worker result record: {error}")))?
            .map(Box::new);
        let usage = if let Some(session) = &worker.session_id {
            let db = self
                .app
                .open_database()
                .await
                .map_err(|e| BotError::internal(e.to_string()))?;
            let ledger = ModelRequestRepository::new(&db);
            let total = ledger
                .reconcile_session(session)
                .await
                .map_err(|error| BotError::internal(error.to_string()))?
                .total;
            Some(BotAutomationUsage {
                requests: total.requests,
                input_tokens: total.input_tokens,
                cached_input_tokens: total.cached_input_tokens.min(total.input_tokens),
                output_tokens: total.output_tokens,
                reasoning_tokens: total.reasoning_tokens.min(total.output_tokens),
                estimated_tokens: total.estimated_tokens,
                unmeasured_requests: total.unmeasured_requests,
                unknown_requests: store.worker_unknown_requests(&worker.id, None)?,
            })
        } else {
            None
        };
        let attributed_usage = if store
            .task(&worker.task_id)?
            .is_some_and(|task| task.origin_run_id.is_some())
        {
            store
                .automation_worker_usage_snapshot(&worker.id)?
                .or_else(|| usage.clone())
        } else {
            None
        };
        Ok(BotWorkerView {
            usage,
            attributed_usage,
            id: worker.id.clone(),
            bot_id: worker.bot_id.clone(),
            task_id: worker.task_id.clone(),
            title: worker.title.clone(),
            brief: worker.brief.clone(),
            state,
            version: worker.version,
            attempt: worker.attempt,
            session_id: worker.session_id.clone(),
            model: worker.model.clone(),
            permission_mode: worker.permission_mode,
            read_only: worker.read_only,
            timeout_secs: worker.timeout_secs,
            workspace: BotWorkerWorkspaceView {
                kind: worker.workspace_kind,
                path: worker.workspace_path.clone(),
                branch: worker.workspace_branch.clone(),
                base_ref: worker.workspace_base_ref.clone(),
                base_commit: worker.workspace_base_commit.clone(),
                repo_root: worker.workspace_repo.clone(),
                state: worker.workspace_state.clone(),
                released_at: worker.workspace_released_at.clone(),
            },
            cancel_requested: worker.cancel_requested,
            cancel_reason: worker.cancel_reason.clone(),
            controlled_by: worker.controlled_by(),
            taken_over_at: worker.taken_over_at.clone(),
            dismissed: worker.dismissed,
            dismissed_reason: worker.dismissed_reason.clone(),
            pending_count,
            runtime_state,
            result,
            created_by: worker.created_by.clone(),
            created_at: worker.created_at.clone(),
            updated_at: worker.updated_at.clone(),
            started_at: worker.started_at.clone(),
            finished_at: worker.finished_at.clone(),
        })
    }

    async fn refresh_task_active_workers(
        &self,
        store: &Arc<crate::bot::BotStore>,
        record: &BotRecord,
        task_id: &BotTaskId,
    ) -> Result<(), BotError> {
        let workers = store.workers_for_task(task_id)?;
        for worker in workers {
            if worker.state.is_active() {
                let _ = self.maybe_reconcile_worker(store, &worker.id).await;
            }
        }
        self.reconcile_task_from_workers(store, &record.id, task_id)
            .await
    }

    // ── Task projection & completion verification ───────────────────────────

    /// Mechanical task projection after Worker presence changed. It never
    /// overrides an explicitly Blocked task or a closed task.
    pub(super) async fn reconcile_task_from_workers(
        &self,
        store: &Arc<crate::bot::BotStore>,
        bot_id: &BotId,
        task_id: &BotTaskId,
    ) -> Result<(), BotError> {
        let Some(task) = store.task(task_id)? else {
            return Ok(());
        };
        if task.bot_id != *bot_id {
            return Ok(());
        }
        if task.state.is_terminal() {
            return Ok(());
        }
        let workers = store.workers_for_task(task_id)?;
        let active: Vec<&BotWorkerRecord> = workers
            .iter()
            .filter(|worker| worker.state.is_active())
            .collect();
        if task.cancel_requested || task.state == BotTaskState::Cancelling {
            if active.is_empty() {
                store.project_task_state(
                    task_id,
                    BotTaskState::Cancelled,
                    Some("all Workers settled after cancellation"),
                )?;
                store.ignore_events_for_task(task_id)?;
            } else if task.state != BotTaskState::Cancelling {
                store.project_task_state(
                    task_id,
                    BotTaskState::Cancelling,
                    Some("cancellation in progress"),
                )?;
            }
            return Ok(());
        }
        if task.state == BotTaskState::Blocked {
            return Ok(());
        }
        let mut pending = false;
        for worker in &active {
            if let Some(session) = &worker.session_id
                && self.session_live_pending_count(session).await? > 0
            {
                pending = true;
                break;
            }
        }
        let target = if pending {
            BotTaskState::NeedsUser
        } else if !active.is_empty() {
            BotTaskState::Working
        } else if !workers.is_empty() {
            BotTaskState::Waiting
        } else {
            // No Worker exists: never undo an explicit Working/Waiting state.
            task.state
        };
        if target != task.state {
            store.project_task_state(task_id, target, Some("Worker activity changed"))?;
        }
        Ok(())
    }

    fn verify_group_delivery(
        &self,
        store: &crate::bot::BotStore,
        record: &BotRecord,
        task: &BotTaskRecord,
        worker: &BotWorkerRecord,
    ) -> Result<(), BotError> {
        if store.delegated_worker(&worker.id)?.is_none() {
            return Ok(());
        }
        for item in &task.acceptance {
            let path = match &item.check {
                Some(BotTaskCheck::WorkspaceFile { path, .. }) => path,
                Some(BotTaskCheck::DeliverableFile { path, .. }) => path,
                _ => continue,
            };
            let settled = worker
                .result
                .as_ref()
                .and_then(|r| r.get("delivery_sha256"))
                .and_then(|files| files.get(path))
                .and_then(serde_json::Value::as_str);
            match &item.check {
                Some(BotTaskCheck::WorkspaceFile { path, .. }) => {
                    let delivery = match verify_file_in_workspace(
                        &self.direct_workspace_root(record, task)?,
                        path,
                        "the task main workspace",
                    ) {
                        Ok(file) => file,
                        Err(message) => {
                            return Err(BotError::blocked(format!(
                                "acceptance [{}] workspace_file `{path}` cannot be completed from Worker {}: main workspace verification failed ({message}). A delegated group Worker edits its own isolated workspace: either place the Worker's settled file at the same relative path in the task main workspace with identical bytes, or update the task acceptance to Worker-scoped checks (`deliverable_file`/`worker_completed` with worker_id `{}`) and complete with `worker` + `file` evidence",
                                item.id, worker.id, worker.id
                            )));
                        }
                    };
                    match settled {
                        None => {
                            return Err(BotError::blocked(format!(
                                "acceptance [{}] workspace_file `{path}`: Worker {} settled without a recorded digest at this path (the acceptance changed after settlement). Either update the task acceptance to Worker-scoped checks (`deliverable_file`/`worker_completed` with worker_id `{}`) and complete with `worker` + `file` evidence, or run a new attempt (worker_control continue) so the declared path is captured at settlement",
                                item.id, worker.id, worker.id
                            )));
                        }
                        Some(tested) if tested != delivery.sha256 => {
                            return Err(BotError::blocked(format!(
                                "acceptance [{}] workspace_file `{path}`: the main workspace file (sha256 {}) differs from Worker {}'s settled delivery (sha256 {}). Completion requires identical bytes at the same relative path in the task main workspace. Either bring the Worker's settled version into the main workspace (copy `{path}` from the Worker workspace shown by worker_inspect) or update the task acceptance to Worker-scoped checks (`deliverable_file`/`worker_completed` with worker_id `{}`) and complete with `worker` + `file` evidence. A new Worker attempt does not change the main workspace file",
                                item.id, delivery.sha256, worker.id, tested, worker.id
                            )));
                        }
                        Some(_) => {}
                    }
                }
                Some(BotTaskCheck::DeliverableFile {
                    worker_id, path, ..
                }) => {
                    let source = store
                        .worker(worker_id)?
                        .filter(|w| w.task_id == task.id && !w.dismissed)
                        .ok_or_else(|| BotError::blocked(format!(
                            "acceptance [{}] deliverable_file `{path}`: Worker {worker_id} is unavailable or dismissed",
                            item.id
                        )))?;
                    let delivery = verify_workspace_file(&source, path).map_err(|message| {
                        BotError::blocked(format!(
                            "acceptance [{}] deliverable_file `{path}` in Worker {worker_id}: {message}",
                            item.id
                        ))
                    })?;
                    match settled {
                        None => {
                            return Err(BotError::blocked(format!(
                                "acceptance [{}] deliverable_file `{path}`: Worker {} settled without a recorded digest at this path (the requirement was added or changed after settlement). Run a new attempt (worker_control continue) so the current version is settled and captured",
                                item.id, source.id
                            )));
                        }
                        Some(tested) if tested != delivery.sha256 => {
                            return Err(BotError::blocked(format!(
                                "acceptance [{}] deliverable_file `{path}` in Worker {} changed after settlement (settled sha256 {}, current {}). Run a new attempt (worker_control continue) to settle the current version, or restore the settled file",
                                item.id, source.id, tested, delivery.sha256
                            )));
                        }
                        Some(_) => {}
                    }
                }
                _ => continue,
            }
        }
        Ok(())
    }

    async fn verify_task_evidence(
        &self,
        store: &Arc<crate::bot::BotStore>,
        record: &BotRecord,
        task: &BotTaskRecord,
        evidence: &BotTaskEvidence,
    ) -> Result<BotTaskEvidenceView, BotError> {
        match evidence {
            BotTaskEvidence::Worker { worker_id } => {
                let worker = store.worker(worker_id)?.ok_or_else(|| {
                    BotError::invalid(format!("evidence names unknown Worker {worker_id}"))
                })?;
                if worker.task_id != task.id {
                    return Err(BotError::invalid(format!(
                        "evidence Worker {worker_id} belongs to task {}, not {}",
                        worker.task_id, task.id
                    )));
                }
                if worker.dismissed {
                    return Err(BotError::invalid(format!(
                        "evidence Worker {worker_id} was dismissed"
                    )));
                }
                if worker.state != BotWorkerState::Completed || worker.result.is_none() {
                    return Err(BotError::blocked(format!(
                        "evidence Worker {worker_id} is {} with {}; a Runtime success terminal is required",
                        worker.state.as_str(),
                        if worker.result.is_some() {
                            "a result record"
                        } else {
                            "no result record"
                        }
                    )));
                }
                self.verify_group_delivery(store, record, task, &worker)?;
                Ok(BotTaskEvidenceView {
                    kind: "worker".into(),
                    worker_id: Some(worker_id.clone()),
                    path: None,
                    sha256: None,
                    size_bytes: None,
                    verified: true,
                    detail: format!(
                        "Worker {} completed at attempt {}",
                        worker.id, worker.attempt
                    ),
                })
            }
            BotTaskEvidence::File { worker_id, path } => {
                let worker = store.worker(worker_id)?.ok_or_else(|| {
                    BotError::invalid(format!("evidence names unknown Worker {worker_id}"))
                })?;
                if worker.task_id != task.id {
                    return Err(BotError::invalid(format!(
                        "evidence Worker {worker_id} belongs to task {}, not {}",
                        worker.task_id, task.id
                    )));
                }
                if worker.dismissed {
                    return Err(BotError::invalid(format!(
                        "evidence Worker {worker_id} was dismissed"
                    )));
                }
                let verified = verify_workspace_file(&worker, path).map_err(BotError::blocked)?;
                Ok(BotTaskEvidenceView {
                    kind: "file".into(),
                    worker_id: Some(worker_id.clone()),
                    path: Some(path.clone()),
                    sha256: Some(verified.sha256.clone()),
                    size_bytes: Some(verified.size),
                    verified: true,
                    detail: format!(
                        "file {} exists in Worker {} workspace ({} bytes)",
                        path, worker.id, verified.size
                    ),
                })
            }
            BotTaskEvidence::WorkspaceFile { path } => {
                if task.execution_session_id.is_none() {
                    return Err(BotError::blocked(
                        "task has no bound direct-execution Bot session",
                    ));
                }
                let root = self.direct_workspace_root(record, task)?;
                let verified = verify_file_in_workspace(&root, path, "the task main workspace")
                    .map_err(BotError::blocked)?;
                Ok(BotTaskEvidenceView {
                    kind: "workspace_file".into(),
                    worker_id: None,
                    path: Some(path.clone()),
                    sha256: Some(verified.sha256.clone()),
                    size_bytes: Some(verified.size),
                    verified: true,
                    detail: format!(
                        "file {} exists in the task main workspace ({} bytes) and is bound to the task's Bot session",
                        path, verified.size
                    ),
                })
            }
        }
    }

    fn direct_workspace_root(
        &self,
        record: &BotRecord,
        task: &BotTaskRecord,
    ) -> Result<PathBuf, BotError> {
        // Both paths were canonicalized at admission. Re-resolving both
        // before comparing them would let one redirected root match itself.
        let bot_workspace = PathBuf::from(&record.config.workspace);
        if let Some(task_workspace) = &task.workspace {
            let task_workspace = Path::new(task_workspace);
            if task_workspace != bot_workspace {
                return Err(BotError::blocked(format!(
                    "task workspace {} differs from Bot workspace {}; direct workspace evidence is unavailable (use Worker evidence)",
                    task_workspace.display(),
                    bot_workspace.display()
                )));
            }
        }
        Ok(bot_workspace)
    }

    async fn verify_acceptance_item(
        &self,
        store: &Arc<crate::bot::BotStore>,
        record: &BotRecord,
        task: &BotTaskRecord,
        item: &BotTaskAcceptance,
        actor: &str,
        user_acceptance: bool,
    ) -> Result<BotTaskCheckResult, BotError> {
        let pass = |detail: String| BotTaskCheckResult {
            id: item.id.clone(),
            description: item.description.clone(),
            passed: true,
            detail,
        };
        let fail = |detail: String| BotTaskCheckResult {
            id: item.id.clone(),
            description: item.description.clone(),
            passed: false,
            detail,
        };
        match &item.check {
            Some(BotTaskCheck::WorkerCompleted { worker_id }) => {
                let Some(worker) = store.worker(worker_id)? else {
                    return Ok(fail(format!("Worker {worker_id} does not exist")));
                };
                if worker.task_id != task.id {
                    return Ok(fail(format!("Worker {worker_id} belongs to another task")));
                }
                if worker.dismissed {
                    return Ok(fail(format!("Worker {worker_id} was dismissed")));
                }
                if worker.state == BotWorkerState::Completed && worker.result.is_some() {
                    self.verify_group_delivery(store, record, task, &worker)?;
                    Ok(pass(format!(
                        "Worker {} reached a Runtime success terminal",
                        worker.id
                    )))
                } else {
                    Ok(fail(format!(
                        "Worker {} is {} (a Runtime success terminal is required)",
                        worker.id,
                        worker.state.as_str()
                    )))
                }
            }
            Some(BotTaskCheck::DeliverableFile {
                worker_id,
                path,
                min_bytes,
            }) => {
                let Some(worker) = store.worker(worker_id)? else {
                    return Ok(fail(format!("Worker {worker_id} does not exist")));
                };
                if worker.task_id != task.id {
                    return Ok(fail(format!("Worker {worker_id} belongs to another task")));
                }
                if worker.dismissed {
                    return Ok(fail(format!("Worker {worker_id} was dismissed")));
                }
                match verify_workspace_file(&worker, path) {
                    Ok(verified) if verified.size < *min_bytes => Ok(fail(format!(
                        "file {path} in Worker {worker_id} workspace is {} bytes (at least {min_bytes} required)",
                        verified.size
                    ))),
                    Ok(verified) => Ok(pass(format!(
                        "file {path} exists in Worker {worker_id} workspace ({} bytes)",
                        verified.size
                    ))),
                    Err(message) => Ok(fail(message)),
                }
            }
            Some(BotTaskCheck::WorkspaceFile { path, min_bytes }) => {
                if task.execution_session_id.is_none() {
                    return Ok(fail(
                        "task has no bound direct-execution Bot session".into(),
                    ));
                }
                let root = match self.direct_workspace_root(record, task) {
                    Ok(root) => root,
                    Err(error) => return Ok(fail(error.to_string())),
                };
                match verify_file_in_workspace(&root, path, "the task main workspace") {
                    Ok(verified) if verified.size < *min_bytes => Ok(fail(format!(
                        "file {path} in the task main workspace is {} bytes (at least {min_bytes} required)",
                        verified.size
                    ))),
                    Ok(verified) => Ok(pass(format!(
                        "file {path} exists in the task main workspace ({} bytes)",
                        verified.size
                    ))),
                    Err(message) => Ok(fail(message)),
                }
            }
            Some(BotTaskCheck::Manual { description }) => {
                if is_human(actor) && user_acceptance {
                    Ok(pass(format!("accepted by trusted user: {description}")))
                } else {
                    Ok(fail(format!(
                        "requires explicit trusted-user acceptance: {description}"
                    )))
                }
            }
            None => {
                if is_human(actor) && user_acceptance {
                    Ok(pass("accepted by trusted user".into()))
                } else {
                    Ok(fail(
                        "requirement has no structured check; requires explicit trusted-user acceptance".into(),
                    ))
                }
            }
        }
    }

    // ── Worker creation and attempt delivery ────────────────────────────────

    fn worker_bot_workspace(&self, record: &BotRecord) -> Result<PathBuf, BotError> {
        canonical_existing_dir(Path::new(&record.config.workspace), "Bot workspace")
    }

    async fn resolve_worker_workspace(
        &self,
        _record: &BotRecord,
        bot_workspace: &Path,
        create: &BotWorkerCreate,
        actor: &str,
        worker_id: &BotWorkerId,
    ) -> Result<ActiveWorkspace, BotError> {
        let kind = match &create.workspace {
            BotWorkerWorkspaceRequest::Default => {
                if self.is_git_repo(bot_workspace).await? {
                    BotWorkerWorkspaceKind::Worktree
                } else {
                    BotWorkerWorkspaceKind::Directory
                }
            }
            BotWorkerWorkspaceRequest::Worktree { .. } => BotWorkerWorkspaceKind::Worktree,
            BotWorkerWorkspaceRequest::Directory { .. } => BotWorkerWorkspaceKind::Directory,
            BotWorkerWorkspaceRequest::Shared => BotWorkerWorkspaceKind::Shared,
        };
        match kind {
            BotWorkerWorkspaceKind::Shared => Ok(ActiveWorkspace {
                kind,
                path: bot_workspace.to_string_lossy().into_owned(),
                branch: None,
                base_ref: None,
                base_commit: None,
                repo: None,
                managed: false,
            }),
            BotWorkerWorkspaceKind::Directory => {
                let request = match &create.workspace {
                    BotWorkerWorkspaceRequest::Directory { path } => Some(path.clone()),
                    _ => None,
                };
                match request {
                    Some(raw) => {
                        if !is_human(actor) {
                            return Err(BotError::invalid(
                                "only a trusted local user may select a Worker directory",
                            ));
                        }
                        let dir = canonical_existing_dir(Path::new(&raw), "Worker directory")?;
                        let app_home = dunce::canonicalize(self.app.layout.home().root())
                            .unwrap_or_else(|_| self.app.layout.home().root().to_path_buf());
                        if dir.starts_with(&app_home) {
                            return Err(BotError::invalid(format!(
                                "Worker directory {} must be outside CodeLeveler's application data",
                                dir.display()
                            )));
                        }
                        if dir.starts_with(bot_workspace) {
                            return Err(BotError::invalid(format!(
                                "Worker directory {} is inside the Bot workspace; choose an isolated directory or an explicit worktree",
                                dir.display()
                            )));
                        }
                        Ok(ActiveWorkspace {
                            kind,
                            path: dir.to_string_lossy().into_owned(),
                            branch: None,
                            base_ref: None,
                            base_commit: None,
                            repo: None,
                            managed: false,
                        })
                    }
                    None => {
                        let root = worker_root_for(bot_workspace)?;
                        Ok(ActiveWorkspace {
                            kind,
                            path: root.join(worker_id.as_str()).to_string_lossy().into_owned(),
                            branch: None,
                            base_ref: None,
                            base_commit: None,
                            repo: None,
                            managed: true,
                        })
                    }
                }
            }
            BotWorkerWorkspaceKind::Worktree => {
                if !self.is_git_repo(bot_workspace).await? {
                    return Err(BotError::invalid(format!(
                        "Bot workspace {} is not a git repository; a git worktree cannot be created",
                        bot_workspace.display()
                    )));
                }
                let requested_ref = match &create.workspace {
                    BotWorkerWorkspaceRequest::Worktree { base_ref } => base_ref.clone(),
                    _ => None,
                };
                let ref_text = match requested_ref {
                    Some(raw) => {
                        let trimmed = raw.trim();
                        if trimmed.is_empty()
                            || trimmed.len() > 256
                            || trimmed.starts_with('-')
                            || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
                        {
                            return Err(BotError::invalid(format!(
                                "base_ref `{raw}` is not a valid git reference"
                            )));
                        }
                        trimmed.to_owned()
                    }
                    None => "HEAD".to_owned(),
                };
                let base_commit = self.resolve_git_commit(bot_workspace, &ref_text).await?;
                let root = worker_root_for(bot_workspace)?;
                Ok(ActiveWorkspace {
                    kind,
                    path: root.join(worker_id.as_str()).to_string_lossy().into_owned(),
                    branch: Some(format!("leveler/worker-{worker_id}")),
                    base_ref: Some(ref_text),
                    base_commit: Some(base_commit),
                    repo: Some(bot_workspace.to_string_lossy().into_owned()),
                    managed: true,
                })
            }
        }
    }

    async fn is_git_repo(&self, dir: &Path) -> Result<bool, BotError> {
        let workflow =
            GitWorkflow::with_environment(dir.to_path_buf(), self.app.environment.clone());
        match workflow
            .inspect(
                &["rev-parse", "--is-inside-work-tree"],
                CancellationToken::new(),
            )
            .await
        {
            Ok(output) => Ok(output.success() && output.stdout.trim() == "true"),
            Err(error) => Err(BotError::blocked(format!(
                "could not inspect git status of {}: {error}",
                dir.display()
            ))),
        }
    }

    async fn resolve_git_commit(&self, dir: &Path, reference: &str) -> Result<String, BotError> {
        let workflow =
            GitWorkflow::with_environment(dir.to_path_buf(), self.app.environment.clone());
        let spec = format!("{reference}^{{commit}}");
        let output = workflow
            .inspect(
                &["rev-parse", "--verify", "--quiet", &spec],
                CancellationToken::new(),
            )
            .await
            .map_err(|error| BotError::blocked(format!("git rev-parse failed: {error}")))?;
        let sha = output.stdout.trim();
        if !output.success()
            || !(sha.len() == 40 || sha.len() == 64)
            || !sha.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(BotError::invalid(format!(
                "base_ref `{reference}` does not resolve to a commit in {}",
                dir.display()
            )));
        }
        Ok(sha.to_ascii_lowercase())
    }

    /// Advance a Worker creation/continuation intent through its idempotent
    /// steps. Every step is recoverable by inspection; no step is blindly
    /// replayed when its effect cannot be ruled out.
    async fn advance_worker_creation(
        &self,
        store: &Arc<crate::bot::BotStore>,
        bot: &BotRecord,
        worker: &BotWorkerRecord,
    ) -> Result<BotWorkerRecord, BotError> {
        let _transition = self.bot_worker_transition.lock().await;
        self.advance_worker_creation_inner(store, bot, worker).await
    }

    async fn advance_worker_creation_inner(
        &self,
        store: &Arc<crate::bot::BotStore>,
        bot: &BotRecord,
        worker: &BotWorkerRecord,
    ) -> Result<BotWorkerRecord, BotError> {
        let mut current = store
            .worker(&worker.id)?
            .ok_or_else(|| BotError::not_found(format!("worker {} not found", worker.id)))?;
        for _ in 0..6 {
            if current.state.is_settled()
                || matches!(
                    current.state,
                    BotWorkerState::Running | BotWorkerState::WaitingUser
                )
            {
                break;
            }
            if current.cancel_requested {
                let stage = if current.session_id.is_some() {
                    "before-start"
                } else {
                    "before-session"
                };
                let settled = self
                    .settle_worker_outcome(
                        store,
                        &current,
                        None,
                        BotWorkerState::Cancelled,
                        "cancelled".into(),
                        None,
                        Some("cancelled by request".into()),
                        Vec::new(),
                        Some(format!("Worker cancelled {stage}")),
                        None,
                        None,
                        None,
                    )
                    .await?;
                current = settled;
                break;
            }
            if current.state == BotWorkerState::Created {
                current = store.update_worker(
                    &current.id,
                    Some(current.version),
                    true,
                    &WorkerPatch {
                        state: Some(BotWorkerState::Preparing),
                        expected_states: Some(vec![BotWorkerState::Created]),
                        ..WorkerPatch::default()
                    },
                    Some((
                        &current.created_by.clone(),
                        "worker_preparing",
                        "ensuring workspace",
                    )),
                )?;
            }
            if current.workspace_state == "pending" {
                match self.prepare_worker_workspace(bot, &current).await {
                    Ok(()) => {
                        current = store.update_worker(
                            &current.id,
                            Some(current.version),
                            true,
                            &WorkerPatch {
                                workspace_state: Some("ready".to_owned()),
                                expected_states: Some(vec![BotWorkerState::Preparing]),
                                ..WorkerPatch::default()
                            },
                            Some((
                                &current.created_by.clone(),
                                "worker_workspace_ready",
                                "workspace prepared",
                            )),
                        )?;
                        hit_worker_crash_barrier(
                            "LEVELER_TEST_AFTER_WORKER_WORKSPACE_BARRIER",
                            b"after_worker_workspace\n",
                        );
                    }
                    Err(detail) => {
                        current = self
                            .settle_worker_outcome(
                                store,
                                &current,
                                None,
                                BotWorkerState::Failed,
                                "prepare_failed".into(),
                                None,
                                Some("workspace preparation failed".into()),
                                Vec::new(),
                                Some(detail),
                                None,
                                None,
                                None,
                            )
                            .await?;
                        break;
                    }
                }
            }
            if current.session_id.is_none() {
                match self.create_worker_session(bot, &current).await {
                    Ok(session) => {
                        self.mark_bot_session(&session, &bot.id);
                        let _ = self.runtime_config(&session).await;
                        current = store.update_worker(
                            &current.id,
                            Some(current.version),
                            true,
                            &WorkerPatch {
                                session_id: Some(session),
                                expected_states: Some(vec![BotWorkerState::Preparing]),
                                ..WorkerPatch::default()
                            },
                            Some((
                                &current.created_by.clone(),
                                "worker_session_created",
                                "root session attached",
                            )),
                        )?;
                        hit_worker_crash_barrier(
                            "LEVELER_TEST_AFTER_WORKER_SESSION_BARRIER",
                            b"after_worker_session\n",
                        );
                    }
                    Err(detail) => {
                        current = self
                            .settle_worker_outcome(
                                store,
                                &current,
                                None,
                                BotWorkerState::Failed,
                                "session_failed".into(),
                                None,
                                Some("Worker session creation failed".into()),
                                Vec::new(),
                                Some(detail),
                                None,
                                None,
                                None,
                            )
                            .await?;
                        break;
                    }
                }
            }
            if current.attempt == 0 {
                let session = current.session_id.clone().ok_or_else(|| {
                    BotError::internal("worker session missing after creation step")
                })?;
                let db = self
                    .app
                    .open_database()
                    .await
                    .map_err(|error| BotError::internal(error.to_string()))?;
                let baseline_count = MessageRepository::new(&db)
                    .count(&session)
                    .await
                    .map_err(|error| BotError::internal(error.to_string()))?;
                let attempt_request = format!("bot-worker-submit-{}-a1", current.id);
                store.insert_worker_attempt(
                    &current.id,
                    1,
                    &attempt_request,
                    baseline_count,
                    None,
                    None,
                )?;
                current = store.update_worker(
                    &current.id,
                    Some(current.version),
                    true,
                    &WorkerPatch {
                        attempt: Some(1),
                        expected_states: Some(vec![BotWorkerState::Preparing]),
                        ..WorkerPatch::default()
                    },
                    Some((
                        &current.created_by.clone(),
                        "worker_attempt_prepared",
                        "attempt 1",
                    )),
                )?;
            }
            let attempt_id = format!("{}-a{}", current.id.as_str(), current.attempt);
            let Some(attempt) = store.worker_attempt(&attempt_id)? else {
                break;
            };
            match attempt.state.as_str() {
                "prepared" | "delivering" => {
                    let outcome = self
                        .deliver_worker_attempt(store, bot, &current, &attempt)
                        .await?;
                    current = store.worker(&current.id)?.unwrap_or(current);
                    if matches!(outcome, AttemptDeliveryOutcome::Deferred) {
                        break;
                    }
                }
                "running" => {
                    if current.state == BotWorkerState::Preparing {
                        let ordinal = attempt.turn_ordinal.unwrap_or(0);
                        let _ = ordinal;
                        current = store.update_worker(
                            &current.id,
                            Some(current.version),
                            true,
                            &WorkerPatch {
                                state: Some(BotWorkerState::Running),
                                started: true,
                                expected_states: Some(vec![BotWorkerState::Preparing]),
                                ..WorkerPatch::default()
                            },
                            Some((
                                &current.created_by.clone(),
                                "worker_started",
                                "resumed running attempt",
                            )),
                        )?;
                    }
                    break;
                }
                "settled" | "delivery_unknown" => {
                    break;
                }
                _ => break,
            }
        }
        if (current.state == BotWorkerState::Running || current.state.is_settled())
            && let (Some(request_id), Some(fingerprint)) = (
                current.create_request_id.as_deref(),
                current.create_fingerprint.as_deref(),
            )
        {
            let _ = store.complete_worker_create_command(
                request_id,
                &current.created_by,
                fingerprint,
                &current.id,
                current.state.as_str(),
            );
        }
        let _ = self
            .reconcile_task_from_workers(store, &bot.id, &current.task_id)
            .await;
        self.app.bot_work_notify().notify_one();
        Ok(current)
    }

    async fn prepare_worker_workspace(
        &self,
        bot: &BotRecord,
        worker: &BotWorkerRecord,
    ) -> Result<(), String> {
        let bot_workspace =
            canonical_existing_dir(Path::new(&bot.config.workspace), "Bot workspace")
                .map_err(|error| error.to_string())?;
        let path = PathBuf::from(&worker.workspace_path);
        match worker.workspace_kind {
            BotWorkerWorkspaceKind::Shared => {
                if !path.is_dir() {
                    return Err(format!("Bot workspace {} is missing", path.display()));
                }
                Ok(())
            }
            BotWorkerWorkspaceKind::Directory if worker.workspace_managed => {
                let root = worker_root_for(&bot_workspace).map_err(|error| error.to_string())?;
                std::fs::create_dir_all(&root).map_err(|error| {
                    format!("cannot create Worker root {}: {error}", root.display())
                })?;
                if path.exists() {
                    let marker = path.join(worker_marker(&worker.id));
                    if marker.is_file() {
                        return Ok(());
                    }
                    let empty = std::fs::read_dir(&path)
                        .map_err(|error| format!("cannot inspect {}: {error}", path.display()))?
                        .next()
                        .is_none();
                    if !empty {
                        return Err(format!(
                            "isolated Worker workspace {} already exists with unexpected content; refusing to overwrite",
                            path.display()
                        ));
                    }
                } else {
                    std::fs::create_dir(&path).map_err(|error| {
                        format!("cannot create Worker workspace {}: {error}", path.display())
                    })?;
                }
                let marker = path.join(worker_marker(&worker.id));
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&marker)
                    .and_then(|mut file| {
                        use std::io::Write as _;
                        file.write_all(format!("worker {}\n", worker.id).as_bytes())
                    })
                    .map_err(|error| format!("cannot write workspace ownership marker: {error}"))?;
                Ok(())
            }
            BotWorkerWorkspaceKind::Directory => {
                if !path.is_dir() {
                    return Err(format!("Worker directory {} is missing", path.display()));
                }
                Ok(())
            }
            BotWorkerWorkspaceKind::Worktree => {
                let repo = worker
                    .workspace_repo
                    .clone()
                    .unwrap_or_else(|| bot_workspace.to_string_lossy().into_owned());
                let workflow = GitWorkflow::with_environment(
                    PathBuf::from(&repo),
                    self.app.environment.clone(),
                );
                let branch = worker
                    .workspace_branch
                    .clone()
                    .ok_or_else(|| "Worker worktree has no branch recorded".to_owned())?;
                let base = worker
                    .workspace_base_commit
                    .clone()
                    .ok_or_else(|| "Worker worktree has no base commit recorded".to_owned())?;
                let token = CancellationToken::new();
                if path.exists() {
                    let listed = workflow
                        .inspect(&["worktree", "list", "--porcelain"], token.clone())
                        .await
                        .map_err(|error| format!("git worktree list failed: {error}"))?;
                    let expected = path
                        .canonicalize()
                        .map(|canonical| canonical.to_string_lossy().into_owned())
                        .unwrap_or_else(|_| path.to_string_lossy().into_owned());
                    let contains_path = listed.stdout.lines().any(|line| {
                        line.strip_prefix("worktree ").is_some_and(|listed_path| {
                            listed_path.trim() == expected
                                || Path::new(listed_path.trim())
                                    .canonicalize()
                                    .is_ok_and(|canonical| canonical == Path::new(&expected))
                        })
                    });
                    let has_git = path.join(".git").exists();
                    if contains_path && has_git {
                        return Ok(());
                    }
                    return Err(format!(
                        "Worker workspace path {} already exists and is not this Worker's worktree; refusing to overwrite",
                        path.display()
                    ));
                }
                let branches = workflow
                    .inspect(&["branch", "--list", &branch], token.clone())
                    .await
                    .map_err(|error| format!("git branch inspection failed: {error}"))?;
                if !branches.stdout.trim().is_empty() {
                    return Err(format!(
                        "Worker branch {branch} already exists without its worktree; refusing to overwrite"
                    ));
                }
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|error| {
                        format!("cannot create Worker root {}: {error}", parent.display())
                    })?;
                }
                tokio::time::timeout(
                    Duration::from_secs(60),
                    workflow.add_worktree(&path, &branch, &base, &token),
                )
                .await
                .map_err(|_| "git worktree add timed out".to_owned())?
                .map_err(|error| format!("git worktree add failed: {error}"))?;
                if !path.is_dir() || !path.join(".git").exists() {
                    return Err(format!(
                        "git reported success but worktree {} is incomplete",
                        path.display()
                    ));
                }
                Ok(())
            }
        }
    }

    async fn create_worker_session(
        &self,
        bot: &BotRecord,
        worker: &BotWorkerRecord,
    ) -> Result<SessionId, String> {
        let request = CreateSessionRequest {
            request_id: Some(CommandId::new(worker.session_request_id.clone())),
            workspace: CreateWorkspaceSelection::RuntimeDefault,
            goal: clip_chars(&format!("Worker: {}", worker.title), 200),
            model: worker.model.clone(),
            mode: worker.permission_mode,
            permission_contract: Some(leveler_client_protocol::PermissionContract::V2),
            approval_policy: leveler_client_protocol::ApprovalPolicy::Interactive,
            collaboration: CollaborationMode::Goal,
        };
        let bootstrap = self
            .create_session(request)
            .await
            .map_err(|error| format!("could not create Worker session: {error}"))?;
        let session = bootstrap.session.id;
        match self.attach_bot_identity(&session, &bot.id).await {
            Ok(()) => Ok(session),
            Err(BotError::Blocked(message)) => Err(format!(
                "Worker session {session} already belongs to another identity: {message}"
            )),
            Err(other) => {
                self.discard_session(&session).await;
                Err(format!("could not attach Worker session: {other}"))
            }
        }
    }

    fn worker_attempt_content(
        &self,
        worker: &BotWorkerRecord,
        attempt_id: &str,
        attempt: u32,
        continuation: Option<&str>,
    ) -> String {
        let header = format!("[worker-attempt:{attempt_id}]");
        match continuation {
            Some(content) => format!(
                "{header}\nWorker continuation (attempt {attempt}) for Worker {} in workspace {}:\n\n{}\n\n\
                 Continue to work within this workspace and your granted permissions. Report completion through \
                 the Runtime goal declaration; do not claim that a deliverable exists or that a human approved \
                 anything without real evidence.",
                worker.id, worker.workspace_path, content
            ),
            None => format!(
                "{header}\nWorker assignment (attempt {attempt}): {}\n\n{}\n\n\
                 Workspace: {}\n\
                 Execute this assignment directly in the workspace. Stay within the workspace and your granted \
                 permissions; approvals and questions go to the human. Declare completion honestly through \
                 the Runtime goal mechanism only when the acceptance requirements are actually satisfied in \
                 the workspace; otherwise declare blocked with the real obstacle.",
                worker.title, worker.brief, worker.workspace_path
            ),
        }
    }

    async fn deliver_worker_attempt(
        &self,
        store: &Arc<crate::bot::BotStore>,
        bot: &BotRecord,
        worker: &BotWorkerRecord,
        attempt: &BotWorkerAttemptRecord,
    ) -> Result<AttemptDeliveryOutcome, BotError> {
        if bot.lifecycle != BotLifecycle::Active {
            return Ok(AttemptDeliveryOutcome::Deferred);
        }
        let Some(session) = worker.session_id.clone() else {
            return Err(BotError::internal(
                "attempt delivery requires a Worker session",
            ));
        };
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| BotError::internal(error.to_string()))?;
        let marker = format!("[worker-attempt:{}]", attempt.attempt_id);
        let mut attempt = attempt.clone();
        if attempt.state == "prepared" {
            let facts = db
                .session_facts_for(&session)
                .await
                .map_err(|error| BotError::internal(error.to_string()))?;
            let baseline_turn_ordinal = facts
                .as_ref()
                .and_then(|facts| facts.turns.last().map(|turn| turn.ordinal));
            let baseline_sequence = EventRepository::new(&db)
                .latest_sequence(&session)
                .await
                .map_err(|error| BotError::internal(error.to_string()))?
                .unwrap_or(0);
            let baseline_messages = MessageRepository::new(&db)
                .count(&session)
                .await
                .map_err(|error| BotError::internal(error.to_string()))?
                .max(attempt.baseline_message_count.unwrap_or(0));
            attempt = store.record_worker_attempt_baseline(
                &attempt.attempt_id,
                baseline_sequence,
                baseline_turn_ordinal,
                baseline_messages,
            )?;
        }
        let (observed, latest_ordinal) = self
            .attempt_observation(&db, &session, &attempt, &marker)
            .await?;
        if observed {
            return self
                .finalize_worker_admission(store, worker, &attempt, latest_ordinal)
                .await;
        }
        if attempt.state == "prepared" {
            attempt = store.update_worker_attempt(
                &attempt.attempt_id,
                "delivering",
                None,
                None,
                false,
                None,
            )?;
        }
        if self.active.is_running(&session) {
            let reset = store.worker_attempt(&attempt.attempt_id)?;
            if let Some(reset) = reset
                && reset.state == "delivering"
            {
                store.update_worker_attempt(
                    &reset.attempt_id,
                    "prepared",
                    None,
                    None,
                    false,
                    None,
                )?;
            }
            return Ok(AttemptDeliveryOutcome::Deferred);
        }
        if let Some(reason) = self.app.bot_submission_blocker(&session).await {
            let lowered = reason.to_lowercase();
            if lowered.contains("paused") || lowered.contains("archived") {
                store.update_worker_attempt(
                    &attempt.attempt_id,
                    "prepared",
                    None,
                    None,
                    false,
                    None,
                )?;
                return Ok(AttemptDeliveryOutcome::Deferred);
            }
            let settled = self
                .settle_worker_outcome(
                    store,
                    worker,
                    Some(&attempt),
                    BotWorkerState::Failed,
                    "rejected".into(),
                    None,
                    Some("submission refused".into()),
                    Vec::new(),
                    Some(reason),
                    None,
                    None,
                    None,
                )
                .await?;
            let _ = settled;
            return Ok(AttemptDeliveryOutcome::Settled);
        }
        let rtc = match self.runtime_config(&session).await {
            Ok(config) => config,
            Err(error) => {
                self.settle_worker_outcome(
                    store,
                    worker,
                    Some(&attempt),
                    BotWorkerState::Failed,
                    "rejected".into(),
                    None,
                    Some("Runtime configuration unavailable".into()),
                    Vec::new(),
                    Some(format!(
                        "could not resolve Worker session configuration: {error}"
                    )),
                    None,
                    None,
                    None,
                )
                .await?;
                return Ok(AttemptDeliveryOutcome::Settled);
            }
        };
        if rtc.model.is_none() {
            self.settle_worker_outcome(
                store,
                worker,
                Some(&attempt),
                BotWorkerState::Failed,
                "rejected".into(),
                None,
                Some("no model configured".into()),
                Vec::new(),
                Some("no model is configured for this Worker session".into()),
                None,
                None,
                None,
            )
            .await?;
            return Ok(AttemptDeliveryOutcome::Settled);
        }
        hit_worker_crash_barrier(
            "LEVELER_TEST_BEFORE_WORKER_SUBMIT_BARRIER",
            b"before_worker_submit\n",
        );
        // The driver recovers prepared Workers before reconciling parent
        // runs. A crash after persisting the parent stop may have left the
        // Worker itself untouched. Check only after observing any prior
        // admission, and serialize a new submission with that stop intent.
        let parent = store
            .task(&worker.task_id)?
            .and_then(|task| task.origin_run_id);
        let admission = if let Some(run) = parent {
            let guard = self.bot_automation_lock.lock().await;
            let current = require_worker(store, &worker.bot_id, &worker.id)?;
            if current.takeover_by.is_none()
                && let Err(error) = self.require_dispatchable_run(store, &run).await
            {
                drop(guard);
                let BotError::Blocked(reason) = error else {
                    return Err(error);
                };
                self.settle_worker_outcome(
                    store,
                    &current,
                    Some(&attempt),
                    BotWorkerState::Cancelled,
                    "cancelled".into(),
                    None,
                    Some(reason),
                    Vec::new(),
                    None,
                    None,
                    None,
                    None,
                )
                .await?;
                return Ok(AttemptDeliveryOutcome::Settled);
            }
            Some(guard)
        } else {
            None
        };
        let content = self.worker_attempt_content(
            worker,
            &attempt.attempt_id,
            attempt.attempt,
            attempt.instruction.as_deref(),
        );
        let command_id = CommandId::new(attempt.request_id.clone());
        let delivered = self
            .handle_submit_message(
                session.clone(),
                content,
                Vec::new(),
                Some(&command_id),
                None,
                Vec::new(),
                false,
            )
            .await;
        drop(admission);
        let latest = {
            let facts = db
                .session_facts_for(&session)
                .await
                .map_err(|error| BotError::internal(error.to_string()))?;
            facts.and_then(|facts| facts.turns.last().map(|turn| turn.ordinal))
        };
        match delivered {
            Ok(()) => {
                hit_worker_crash_barrier(
                    "LEVELER_TEST_AFTER_WORKER_ADMISSION_BARRIER",
                    b"after_worker_admission\n",
                );
                self.finalize_worker_admission(store, worker, &attempt, latest)
                    .await
            }
            Err(error) => {
                let (observed, latest_after) = self
                    .attempt_observation(&db, &session, &attempt, &marker)
                    .await?;
                if observed {
                    return self
                        .finalize_worker_admission(store, worker, &attempt, latest_after)
                        .await;
                }
                let definite_refusal = matches!(
                    error,
                    ClientError::Rejected(_) | ClientError::RecoveryRequired(_)
                );
                if !definite_refusal && self.active.is_running(&session) {
                    store.update_worker_attempt(
                        &attempt.attempt_id,
                        "prepared",
                        None,
                        None,
                        false,
                        None,
                    )?;
                    return Ok(AttemptDeliveryOutcome::Deferred);
                }
                if !definite_refusal && !matches!(bot.lifecycle, BotLifecycle::Active) {
                    store.update_worker_attempt(
                        &attempt.attempt_id,
                        "prepared",
                        None,
                        None,
                        false,
                        None,
                    )?;
                    return Ok(AttemptDeliveryOutcome::Deferred);
                }
                let message = error.to_string();
                store.update_worker_attempt(
                    &attempt.attempt_id,
                    "failed",
                    None,
                    None,
                    false,
                    Some(&message),
                )?;
                self.settle_worker_outcome(
                    store,
                    worker,
                    Some(&attempt),
                    BotWorkerState::Failed,
                    "rejected".into(),
                    None,
                    Some("turn submission refused".into()),
                    Vec::new(),
                    Some(message),
                    None,
                    None,
                    None,
                )
                .await?;
                Ok(AttemptDeliveryOutcome::Settled)
            }
        }
    }

    async fn attempt_observation(
        &self,
        db: &leveler_storage::Database,
        session: &SessionId,
        attempt: &BotWorkerAttemptRecord,
        marker: &str,
    ) -> Result<(bool, Option<i64>), BotError> {
        let facts = db
            .session_facts_for(session)
            .await
            .map_err(|error| BotError::internal(error.to_string()))?;
        let latest = facts
            .as_ref()
            .and_then(|facts| facts.turns.last().map(|turn| turn.ordinal));
        let ordinal_advanced = latest.is_some_and(|ordinal| {
            ordinal > attempt.baseline_turn_ordinal.unwrap_or(0)
                || (attempt.baseline_turn_ordinal.is_none() && ordinal >= 1)
        });
        let from = attempt.baseline_message_count.unwrap_or(0);
        let payloads = MessageRepository::new(db)
            .load_from(session, from)
            .await
            .map_err(|error| BotError::internal(error.to_string()))?;
        let marker_seen = payloads.iter().any(|payload| payload.contains(marker));
        Ok((marker_seen || ordinal_advanced, latest))
    }

    async fn finalize_worker_admission(
        &self,
        store: &Arc<crate::bot::BotStore>,
        worker: &BotWorkerRecord,
        attempt: &BotWorkerAttemptRecord,
        latest_ordinal: Option<i64>,
    ) -> Result<AttemptDeliveryOutcome, BotError> {
        let expected = attempt
            .baseline_turn_ordinal
            .map_or(1, |ordinal| ordinal.saturating_add(1));
        if latest_ordinal == Some(expected) {
            store.mark_worker_attempt_running(&attempt.attempt_id, expected)?;
            let current = store
                .worker(&worker.id)?
                .ok_or_else(|| BotError::not_found(format!("worker {} not found", worker.id)))?;
            if current.state == BotWorkerState::Preparing {
                let started = store.update_worker(
                    &current.id,
                    Some(current.version),
                    true,
                    &WorkerPatch {
                        state: Some(BotWorkerState::Running),
                        started: true,
                        expected_states: Some(vec![BotWorkerState::Preparing]),
                        ..WorkerPatch::default()
                    },
                    Some((
                        &attempt.request_id,
                        "worker_started",
                        "Runtime admitted the Worker turn",
                    )),
                )?;
                let _ = started;
            }
            self.app.bot_work_notify().notify_one();
            return Ok(AttemptDeliveryOutcome::Running);
        }
        // The delivery was observed but its turn identity cannot be attributed
        // to exactly one new turn. Never guess and never resubmit.
        let detail = format!(
            "Worker turn identity could not be established (expected ordinal {expected}, observed {latest_ordinal:?}); the outcome is unknown and will not be resubmitted"
        );
        store.update_worker_attempt(
            &attempt.attempt_id,
            "delivery_unknown",
            None,
            None,
            true,
            Some(&detail),
        )?;
        let current = store.worker(&worker.id)?.unwrap_or_else(|| worker.clone());
        self.settle_worker_outcome(
            store,
            &current,
            Some(attempt),
            BotWorkerState::Unknown,
            "unknown".into(),
            None,
            Some("turn identity unknown".into()),
            Vec::new(),
            Some(detail),
            None,
            None,
            None,
        )
        .await?;
        Ok(AttemptDeliveryOutcome::Settled)
    }

    // ── Observation, reconciliation and settlement ──────────────────────────

    async fn maybe_reconcile_worker(
        &self,
        store: &Arc<crate::bot::BotStore>,
        worker_id: &BotWorkerId,
    ) -> Result<Option<BotWorkerRecord>, BotError> {
        match self.reconcile_worker(store, worker_id).await {
            // Another reconciler (driver / watcher / request) advanced the same
            // Worker first. The stored row is the truth; readers re-read it
            // instead of surfacing a transient optimistic-concurrency error.
            Err(BotError::Conflict { .. }) => store.worker(worker_id),
            other => other,
        }
    }

    async fn reconcile_worker(
        &self,
        store: &Arc<crate::bot::BotStore>,
        worker_id: &BotWorkerId,
    ) -> Result<Option<BotWorkerRecord>, BotError> {
        let _transition = self.bot_worker_transition.lock().await;
        let updated = self.reconcile_worker_inner(store, worker_id).await?;
        if let Some(worker) = &updated {
            self.freeze_automation_worker_usage(store, worker).await?;
        }
        Ok(updated)
    }

    async fn reconcile_worker_inner(
        &self,
        store: &Arc<crate::bot::BotStore>,
        worker_id: &BotWorkerId,
    ) -> Result<Option<BotWorkerRecord>, BotError> {
        let Some(worker) = store.worker(worker_id)? else {
            return Ok(None);
        };
        if worker.state.is_settled() {
            return Ok(None);
        }
        if worker.state.is_preparing() {
            let Some(bot) = store.get(&worker.bot_id)? else {
                let settled = self
                    .settle_worker_outcome(
                        store,
                        &worker,
                        None,
                        BotWorkerState::Failed,
                        "bot_missing".into(),
                        None,
                        Some("Bot record is missing".into()),
                        Vec::new(),
                        Some("the owning Bot no longer exists".into()),
                        None,
                        None,
                        None,
                    )
                    .await?;
                return Ok(Some(settled));
            };
            return self
                .advance_worker_creation_inner(store, &bot, &worker)
                .await
                .map(Some);
        }
        self.observe_worker_attempt(store, &worker).await
    }

    async fn observe_worker_attempt(
        &self,
        store: &Arc<crate::bot::BotStore>,
        worker: &BotWorkerRecord,
    ) -> Result<Option<BotWorkerRecord>, BotError> {
        let Some(session) = worker.session_id.clone() else {
            let settled = self
                .settle_worker_outcome(
                    store,
                    worker,
                    None,
                    BotWorkerState::Unknown,
                    "unknown".into(),
                    None,
                    Some("Worker has no Runtime session".into()),
                    Vec::new(),
                    Some("active Worker record has no session to observe".into()),
                    None,
                    None,
                    None,
                )
                .await?;
            return Ok(Some(settled));
        };
        let attempt_id = format!("{}-a{}", worker.id.as_str(), worker.attempt);
        let Some(mut attempt) = store.worker_attempt(&attempt_id)? else {
            let settled = self
                .settle_worker_outcome(
                    store,
                    worker,
                    None,
                    BotWorkerState::Unknown,
                    "unknown".into(),
                    None,
                    Some("attempt record missing".into()),
                    Vec::new(),
                    Some(format!("Worker attempt {attempt_id} record is missing")),
                    None,
                    None,
                    None,
                )
                .await?;
            return Ok(Some(settled));
        };
        if attempt.worker_id != worker.id || attempt.attempt != worker.attempt {
            return Err(BotError::internal(format!(
                "Worker attempt record {attempt_id} does not belong to Worker {} attempt {}",
                worker.id, worker.attempt
            )));
        }
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| BotError::internal(error.to_string()))?;
        let pending = self.session_live_pending_count(&session).await?;
        let live = self.active.is_running(&session);
        let facts = db
            .session_facts_for(&session)
            .await
            .map_err(|error| BotError::internal(error.to_string()))?
            .ok_or_else(|| BotError::not_found(format!("session {session} not found")))?;
        let probe = crate::runtime_boot::StateDirBootLiveness::new(&self.app.layout.state_dir);
        let (status, terminal) =
            crate::session_projection::project_task(&facts, &probe, live, pending > 0)
                .map_err(|error| BotError::internal(error.to_string()))?;
        let latest_ordinal = facts.turns.last().map(|turn| turn.ordinal);
        // Adopt an ordinal that was not established at admission time.
        if attempt.turn_ordinal.is_none()
            && matches!(attempt.state.as_str(), "running" | "delivering")
        {
            let expected = attempt
                .baseline_turn_ordinal
                .map_or(1, |ordinal| ordinal.saturating_add(1));
            if latest_ordinal == Some(expected) {
                attempt = store.mark_worker_attempt_running(&attempt.attempt_id, expected)?;
            }
        }
        let owns_turn = attempt.turn_ordinal.is_some() && attempt.turn_ordinal == latest_ordinal;
        let superseded = latest_ordinal.is_some_and(|latest| {
            attempt.turn_ordinal.is_some_and(|owned| latest > owned)
                || (attempt.turn_ordinal.is_none()
                    && latest > attempt.baseline_turn_ordinal.unwrap_or(0).saturating_add(1))
        });
        if superseded {
            return self
                .settle_unattributed_attempt(store, worker, &attempt, &session)
                .await
                .map(Some);
        }
        if let Some(terminal) = terminal.as_ref() {
            let owns_terminal = owns_turn
                && attempt
                    .baseline_sequence
                    .is_some_and(|baseline| terminal.sequence > baseline)
                && facts
                    .terminal_turn_ordinal
                    .is_none_or(|ordinal| attempt.turn_ordinal == Some(ordinal));
            if owns_terminal {
                let mut state = map_runtime_status(status);
                if state == BotWorkerState::Interrupted
                    && worker.cancel_requested
                    && terminal.stop.as_deref() == Some("cancelled")
                {
                    // A graceful turn cancel requested for this Worker is its
                    // business cancellation; other interruptions stay separate.
                    state = BotWorkerState::Cancelled;
                }
                let reason = if state == BotWorkerState::Cancelled {
                    worker
                        .cancel_reason
                        .clone()
                        .or_else(|| terminal.reason.clone())
                } else {
                    terminal.reason.clone()
                };
                let verification = facts
                    .terminal
                    .as_ref()
                    .and_then(|row| leveler_engine::EngineEvent::from_payload(&row.payload).ok())
                    .and_then(|event| match event {
                        leveler_engine::EngineEvent::TaskFinished { verification, .. } => {
                            verification
                        }
                        _ => None,
                    })
                    .and_then(|report| serde_json::to_value(report).ok());
                let settled = self
                    .settle_worker_outcome(
                        store,
                        worker,
                        Some(&attempt),
                        state,
                        terminal.outcome.clone(),
                        terminal.stop.clone(),
                        reason,
                        terminal.warnings.clone(),
                        None,
                        verification,
                        None,
                        None,
                    )
                    .await?;
                return Ok(Some(settled));
            }
            // A terminal older than this attempt's baseline belongs to an
            // earlier turn; keep observing this attempt.
        }
        if pending > 0 && worker.state.is_active() {
            if worker.state == BotWorkerState::WaitingUser {
                return Ok(None);
            }
            let current = store.update_worker(
                &worker.id,
                Some(worker.version),
                true,
                &WorkerPatch {
                    state: Some(BotWorkerState::WaitingUser),
                    expected_states: Some(vec![
                        BotWorkerState::Preparing,
                        BotWorkerState::Running,
                        BotWorkerState::WaitingUser,
                    ]),
                    ..WorkerPatch::default()
                },
                None,
            )?;
            {
                store.enqueue_event(
                    &format!("worker_waiting:{}:{}", worker.id, attempt.attempt_id),
                    &worker.bot_id,
                    &worker.task_id,
                    Some(&worker.id),
                    Some(&attempt.attempt_id),
                    "worker_waiting_user",
                    &serde_json::json!({
                        "worker_id": worker.id,
                        "task_id": worker.task_id,
                        "attempt": attempt.attempt,
                        "attempt_id": attempt.attempt_id,
                        "state": "waiting_user",
                    }),
                )?;
                let actor = format!("bot:{}", worker.bot_id);
                let _ = store.audit(
                    &worker.bot_id,
                    &actor,
                    "worker_waiting_user",
                    serde_json::json!({"worker_id": worker.id, "attempt": attempt.attempt}),
                );
                self.app.bot_work_notify().notify_one();
            }
            let _ = self
                .reconcile_task_from_workers(store, &worker.bot_id, &worker.task_id)
                .await;
            return Ok(Some(current));
        }
        if worker.state == BotWorkerState::WaitingUser && pending == 0 {
            let current = store.update_worker(
                &worker.id,
                Some(worker.version),
                true,
                &WorkerPatch {
                    state: Some(BotWorkerState::Running),
                    expected_states: Some(vec![BotWorkerState::WaitingUser]),
                    ..WorkerPatch::default()
                },
                Some(("host", "worker_resumed", "human interaction resolved")),
            )?;
            let _ = self
                .reconcile_task_from_workers(store, &worker.bot_id, &worker.task_id)
                .await;
            return Ok(Some(current));
        }
        match status {
            UiTaskStatus::Running if owns_turn || live => {
                // Timeout enforcement: request cancellation once, then observe
                // the real Runtime terminal.
                if let Some(timeout) = worker.timeout_secs
                    && !worker.cancel_requested
                    && let Some(submitted) = attempt.submitted_at.as_deref()
                {
                    let started_at = chrono::DateTime::parse_from_rfc3339(submitted)
                        .ok()
                        .map(|value| value.with_timezone(&chrono::Utc));
                    if let Some(started_at) = started_at
                        && leveler_core::now() - started_at
                            >= chrono::Duration::seconds(timeout.min(i64::MAX as u64) as i64)
                    {
                        let reason = format!("worker timeout after {timeout}s");
                        let _ = self
                            .request_worker_cancel(store, worker, &reason, "host")
                            .await;
                    }
                }
                if worker.state != BotWorkerState::Running {
                    let current = store.update_worker(
                        &worker.id,
                        Some(worker.version),
                        true,
                        &WorkerPatch {
                            state: Some(BotWorkerState::Running),
                            expected_states: Some(vec![
                                BotWorkerState::Preparing,
                                BotWorkerState::WaitingUser,
                            ]),
                            ..WorkerPatch::default()
                        },
                        None,
                    )?;
                    let _ = self
                        .reconcile_task_from_workers(store, &worker.bot_id, &worker.task_id)
                        .await;
                    return Ok(Some(current));
                }
                return Ok(None);
            }
            UiTaskStatus::WaitingUser if owns_turn || live => return Ok(None),
            UiTaskStatus::Interrupted if owns_turn => {
                // A graceful Runtime turn cancel settles as `interrupted` with
                // stop `cancelled`; when this Worker's cancellation was
                // requested, the business state is Cancelled. Any other
                // interruption (owner loss / crash) remains Interrupted.
                let cancelled_by_request = worker.cancel_requested
                    && terminal
                        .as_ref()
                        .is_some_and(|terminal| terminal.stop.as_deref() == Some("cancelled"));
                let (state, reason) = if cancelled_by_request {
                    (
                        BotWorkerState::Cancelled,
                        worker
                            .cancel_reason
                            .clone()
                            .unwrap_or_else(|| "Worker turn was cancelled".into()),
                    )
                } else {
                    (
                        BotWorkerState::Interrupted,
                        "Worker turn was interrupted".into(),
                    )
                };
                let settled = self
                    .settle_worker_outcome(
                        store,
                        worker,
                        Some(&attempt),
                        state,
                        "interrupted".into(),
                        Some("cancelled".into()),
                        Some(reason),
                        Vec::new(),
                        None,
                        None,
                        None,
                        None,
                    )
                    .await?;
                return Ok(Some(settled));
            }
            UiTaskStatus::Cancelled if owns_turn => {
                let settled = self
                    .settle_worker_outcome(
                        store,
                        worker,
                        Some(&attempt),
                        BotWorkerState::Cancelled,
                        "cancelled".into(),
                        None,
                        Some(
                            worker
                                .cancel_reason
                                .clone()
                                .unwrap_or_else(|| "Worker turn was cancelled".into()),
                        ),
                        Vec::new(),
                        None,
                        None,
                        None,
                        None,
                    )
                    .await?;
                return Ok(Some(settled));
            }
            UiTaskStatus::Failed | UiTaskStatus::Blocked | UiTaskStatus::Incomplete
                if owns_turn =>
            {
                let settled = self
                    .settle_worker_outcome(
                        store,
                        worker,
                        Some(&attempt),
                        BotWorkerState::Failed,
                        status_outcome(status),
                        None,
                        Some("Runtime task ended without success".into()),
                        Vec::new(),
                        None,
                        None,
                        None,
                        None,
                    )
                    .await?;
                return Ok(Some(settled));
            }
            UiTaskStatus::Unknown if owns_turn && !live && pending == 0 => {
                // Wait a short grace for the terminal to land before declaring
                // the attempt unobservable.
                let grace = attempt
                    .submitted_at
                    .as_deref()
                    .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
                    .map(|value| value.with_timezone(&chrono::Utc))
                    .map(|started| leveler_core::now() - started < chrono::Duration::seconds(15))
                    .unwrap_or(false)
                    || attempt.turn_ordinal.is_none();
                if !grace {
                    return self
                        .settle_unattributed_attempt(store, worker, &attempt, &session)
                        .await
                        .map(Some);
                }
                return Ok(None);
            }
            _ => return Ok(None),
        }
    }

    async fn settle_unattributed_attempt(
        &self,
        store: &Arc<crate::bot::BotStore>,
        worker: &BotWorkerRecord,
        attempt: &BotWorkerAttemptRecord,
        session: &SessionId,
    ) -> Result<BotWorkerRecord, BotError> {
        let detail = format!(
            "Worker attempt {} in session {session} could not be attributed to a Runtime terminal (latest turn {}, owned turn {:?}); the outcome is unknown and was not resubmitted",
            attempt.attempt_id,
            attempt.turn_ordinal.is_none(),
            attempt.turn_ordinal
        );
        store.update_worker_attempt(
            &attempt.attempt_id,
            "delivery_unknown",
            None,
            None,
            false,
            Some(&detail),
        )?;
        self.settle_worker_outcome(
            store,
            worker,
            Some(attempt),
            BotWorkerState::Unknown,
            "unknown".into(),
            None,
            Some("terminal could not be attributed".into()),
            Vec::new(),
            Some(detail),
            None,
            None,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn settle_worker_outcome(
        &self,
        store: &Arc<crate::bot::BotStore>,
        worker: &BotWorkerRecord,
        attempt: Option<&BotWorkerAttemptRecord>,
        state: BotWorkerState,
        outcome: String,
        stop: Option<String>,
        reason: Option<String>,
        warnings: Vec<String>,
        error: Option<String>,
        verification: Option<serde_json::Value>,
        summary_override: Option<String>,
        finished_at: Option<String>,
    ) -> Result<BotWorkerRecord, BotError> {
        let session = worker.session_id.clone();
        let now = leveler_core::now().to_rfc3339();
        let mut summary = summary_override;
        if summary.is_none()
            && let (Some(session), Some(attempt)) = (&session, attempt)
        {
            summary = self
                .worker_summary(session, attempt.baseline_message_count.unwrap_or(0))
                .await;
        }
        let inspection = self.inspect_workspace(worker).await;
        let mut delivery_sha256 = std::collections::BTreeMap::new();
        // Keep settlement possible even when an assignment was revoked or a
        // declared file is missing. Missing proof fails closed at acceptance.
        if state == BotWorkerState::Completed
            && worker.takeover_by.is_none()
            && matches!(store.delegated_worker(&worker.id), Ok(Some(_)))
        {
            let task = require_task(store, &worker.bot_id, &worker.task_id)?;
            for item in &task.acceptance {
                if let Some(
                    BotTaskCheck::WorkspaceFile { path, .. }
                    | BotTaskCheck::DeliverableFile { path, .. },
                ) = &item.check
                    && let Ok(file) = verify_workspace_file(worker, path)
                {
                    delivery_sha256.insert(path.clone(), file.sha256);
                }
            }
        }
        let result = BotWorkerResultView {
            delivery_sha256,
            worker_id: worker.id.clone(),
            task_id: worker.task_id.clone(),
            attempt: attempt.map_or(worker.attempt, |attempt| attempt.attempt),
            attempt_id: attempt
                .map(|attempt| attempt.attempt_id.clone())
                .unwrap_or_default(),
            session_id: session.clone(),
            state,
            outcome: outcome.clone(),
            stop,
            reason,
            warnings,
            summary,
            error: error.clone(),
            verification,
            workspace_kind: Some(worker.workspace_kind),
            workspace_path: Some(worker.workspace_path.clone()),
            branch: inspection
                .branch
                .clone()
                .or_else(|| worker.workspace_branch.clone()),
            base_commit: worker.workspace_base_commit.clone(),
            head_commit: inspection.head_commit.clone(),
            workspace_dirty: inspection.dirty,
            modified_files: inspection.modified_files.clone(),
            commits: inspection.commits.clone(),
            workspace_error: inspection.error.clone(),
            finished_at: Some(finished_at.unwrap_or_else(|| now.clone())),
        };
        let result_value = serde_json::to_value(&result)
            .map_err(|error| BotError::internal(format!("serialize Worker result: {error}")))?;
        let attempt_number = result.attempt;
        let (stored, changed) = store.settle_worker(
            &worker.id,
            attempt_number,
            state,
            &result_value,
            error.as_deref(),
        )?;
        if changed {
            if let Some(attempt) = attempt {
                store.settle_worker_attempt(
                    &attempt.attempt_id,
                    "settled",
                    Some(&outcome),
                    error.as_deref(),
                    Some(&result_value),
                )?;
            }
            let event_id = format!(
                "worker_terminal:{}:{}",
                worker.id,
                attempt
                    .map(|attempt| attempt.attempt_id.clone())
                    .unwrap_or_else(|| "prepare".to_owned())
            );
            let payload = serde_json::json!({
                "worker_id": worker.id,
                "task_id": worker.task_id,
                "attempt": attempt_number,
                "attempt_id": result.attempt_id,
                "state": state.as_str(),
                "outcome": outcome,
                "summary": result.summary.as_deref().map(|text| clip_chars(text, 400)),
                "error": error.as_deref().map(|text| clip_chars(text, 400)),
            });
            store.enqueue_event(
                &event_id,
                &worker.bot_id,
                &worker.task_id,
                Some(&worker.id),
                attempt.map(|attempt| attempt.attempt_id.as_str()),
                "worker_terminal",
                &payload,
            )?;
            let _ = store.audit(
                &worker.bot_id,
                "host",
                "worker_result_recorded",
                serde_json::json!({
                    "worker_id": worker.id,
                    "task_id": worker.task_id,
                    "attempt": attempt_number,
                    "state": state.as_str(),
                    "outcome": outcome,
                }),
            );
            let _ = self
                .reconcile_task_from_workers(store, &worker.bot_id, &worker.task_id)
                .await;
            self.app.bot_work_notify().notify_one();
        }
        Ok(stored)
    }

    async fn worker_summary(&self, session: &SessionId, from: u64) -> Option<String> {
        let db = self.app.open_database().await.ok()?;
        let payloads = MessageRepository::new(&db)
            .load_from(session, from)
            .await
            .ok()?;
        for payload in payloads.iter().rev() {
            let Ok(message) = serde_json::from_str::<Message>(payload) else {
                continue;
            };
            if message.role != Role::Assistant || message.is_protocol_repair() {
                continue;
            }
            let text = message.text_content();
            if !text.trim().is_empty() {
                return Some(clip_chars(text.trim(), 4000));
            }
        }
        None
    }

    async fn inspect_workspace(&self, worker: &BotWorkerRecord) -> WorkspaceInspection {
        let mut inspection = WorkspaceInspection::default();
        if worker.workspace_released_at.is_some() {
            inspection.error = Some("workspace was released".into());
            return inspection;
        }
        let path = Path::new(&worker.workspace_path);
        if !path.is_dir() {
            inspection.error = Some(format!("workspace {} is missing", path.display()));
            return inspection;
        }
        let workflow =
            GitWorkflow::with_environment(path.to_path_buf(), self.app.environment.clone());
        let token = CancellationToken::new();
        let inside = match workflow
            .inspect(&["rev-parse", "--is-inside-work-tree"], token.clone())
            .await
        {
            Ok(output) if output.success() && output.stdout.trim() == "true" => true,
            Ok(_) => false,
            Err(error) => {
                inspection.error = Some(format!("git inspection failed: {error}"));
                return inspection;
            }
        };
        if !inside {
            if worker.workspace_managed
                && worker.workspace_kind == BotWorkerWorkspaceKind::Directory
            {
                // A host-provisioned isolated directory starts empty; every
                // regular file in it was produced by this Worker.
                let files = collect_workspace_files(path, &worker_marker(&worker.id), 200);
                inspection.dirty = Some(!files.is_empty());
                inspection.modified_files = files;
            }
            return inspection;
        }
        if let Ok(output) = workflow
            .inspect(&["rev-parse", "HEAD"], token.clone())
            .await
            && output.success()
        {
            inspection.head_commit = Some(output.stdout.trim().to_owned());
        }
        if let Ok(output) = workflow
            .inspect(&["rev-parse", "--abbrev-ref", "HEAD"], token.clone())
            .await
            && output.success()
        {
            inspection.branch = Some(output.stdout.trim().to_owned());
        }
        if let Ok(output) = workflow
            .inspect(&["status", "--porcelain"], token.clone())
            .await
            && output.success()
        {
            let files = parse_porcelain(&output.stdout);
            inspection.dirty = Some(!files.is_empty());
            for file in files {
                if !inspection.modified_files.contains(&file) {
                    inspection.modified_files.push(file);
                }
            }
            inspection.modified_files.truncate(200);
        }
        if let (Some(base), Some(head)) = (
            worker.workspace_base_commit.as_deref(),
            inspection.head_commit.as_deref(),
        ) {
            if let Ok(output) = workflow
                .inspect(&["rev-list", &format!("{base}..{head}")], token.clone())
                .await
                && output.success()
            {
                inspection.commits = output
                    .stdout
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .take(50)
                    .map(str::to_owned)
                    .collect();
            }
            if let Ok(output) = workflow
                .inspect(&["diff", "--name-only", base], token)
                .await
                && output.success()
            {
                for file in output
                    .stdout
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                {
                    if !inspection
                        .modified_files
                        .iter()
                        .any(|existing| existing == file)
                    {
                        inspection.modified_files.push(file.to_owned());
                    }
                }
                inspection.modified_files.truncate(200);
            }
        }
        inspection
    }

    /// Freeze the observed usage of a user-taken-over automation Worker once
    /// it is settled. While a takeover happens mid-turn, in-flight requests
    /// remain attributed to the automation run until that Worker settles.
    async fn freeze_automation_worker_usage(
        &self,
        store: &Arc<crate::bot::BotStore>,
        worker: &BotWorkerRecord,
    ) -> Result<(), BotError> {
        if worker.takeover_by.is_none() {
            return Ok(());
        }
        if worker.state.is_active()
            || store
                .automation_worker_usage_snapshot(&worker.id)?
                .is_some()
        {
            return Ok(());
        }
        let Some(task) = store.task(&worker.task_id)? else {
            return Ok(());
        };
        let Some(run_id) = task.origin_run_id.as_deref() else {
            return Ok(());
        };
        let Some(session) = worker.session_id.as_ref() else {
            return Ok(());
        };
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| BotError::internal(error.to_string()))?;
        let totals = ModelRequestRepository::new(&db)
            .reconcile_session(session)
            .await
            .map_err(|error| BotError::internal(error.to_string()))?
            .total;
        let usage = BotAutomationUsage {
            requests: totals.requests,
            input_tokens: totals.input_tokens,
            cached_input_tokens: totals.cached_input_tokens.min(totals.input_tokens),
            output_tokens: totals.output_tokens,
            reasoning_tokens: totals.reasoning_tokens.min(totals.output_tokens),
            estimated_tokens: totals.estimated_tokens,
            unmeasured_requests: totals.unmeasured_requests,
            unknown_requests: store.worker_unknown_requests(&worker.id, None)?,
        };
        store.record_automation_worker_usage_snapshot(&worker.id, run_id, &usage)?;
        Ok(())
    }

    /// Cancel one attributed, Bot-controlled automation Worker. User-owned
    /// Workers are never cancelled by automation budget/cancel paths.
    pub(super) async fn cancel_automation_worker(
        &self,
        store: &Arc<crate::bot::BotStore>,
        worker: &BotWorkerRecord,
        reason: &str,
        actor: &str,
    ) -> Result<(), BotError> {
        if worker.takeover_by.is_some() || !worker.state.is_active() {
            return Ok(());
        }
        let _ = self
            .request_worker_cancel(store, worker, reason, actor)
            .await?;
        let _ = self.reconcile_worker(store, &worker.id).await;
        let _ = self
            .reconcile_task_from_workers(store, &worker.bot_id, &worker.task_id)
            .await;
        Ok(())
    }

    async fn request_worker_cancel(
        &self,
        store: &Arc<crate::bot::BotStore>,
        worker: &BotWorkerRecord,
        reason: &str,
        actor: &str,
    ) -> Result<BotWorkerRecord, BotError> {
        let mut worker = worker.clone();
        if !worker.cancel_requested {
            worker = store.update_worker(
                &worker.id,
                Some(worker.version),
                true,
                &WorkerPatch {
                    cancel_requested: Some(true),
                    cancel_reason: Some(reason.to_owned()),
                    expected_states: Some(vec![
                        BotWorkerState::Created,
                        BotWorkerState::Preparing,
                        BotWorkerState::Running,
                        BotWorkerState::WaitingUser,
                    ]),
                    ..WorkerPatch::default()
                },
                Some((actor, "worker_cancel_requested", reason)),
            )?;
        } else if worker.cancel_reason.is_none() {
            worker = store.update_worker(
                &worker.id,
                Some(worker.version),
                true,
                &WorkerPatch {
                    cancel_reason: Some(reason.to_owned()),
                    ..WorkerPatch::default()
                },
                None,
            )?;
        }
        if let Some(session) = &worker.session_id {
            let _ = self
                .cancel_pending_inputs(session, "Worker cancelled")
                .await;
            if !self.cancel_active(session)
                && let Err(error) = self.cancel_orphaned(session).await
            {
                tracing::warn!(%error, session = %session, worker = %worker.id, "could not settle orphan while cancelling Worker");
            }
        }
        Ok(worker)
    }

    /// Pause with `cancel_active=true`: request cancellation of every active
    /// Worker of this Bot so the Runtime terminal settles as Cancelled rather
    /// than an unexplained interruption.
    pub(super) async fn cancel_bot_workers_for_pause(
        &self,
        record: &BotRecord,
    ) -> Result<(), BotError> {
        let store = self.bot_store()?;
        let workers = store.active_workers_for_bot(&record.id)?;
        for worker in workers {
            let _ = self
                .request_worker_cancel(
                    &store,
                    &worker,
                    "Bot paused: active Worker cancelled",
                    USER_ACTOR,
                )
                .await?;
        }
        Ok(())
    }

    fn notify_worker_active(&self, _store: &Arc<crate::bot::BotStore>, worker: &BotWorkerRecord) {
        if worker.state.is_active() {
            self.app.bot_work_notify().notify_one();
        }
    }

    // ── Driver, watchers and internal event delivery ────────────────────────

    /// Install this runtime host for Bot work tools and start the single Bot
    /// work driver. Call once per interactive host.
    pub fn install_bot_orchestration(self: &Arc<Self>) {
        self.app.set_bot_work_host(Arc::downgrade(self));
        self.spawn_bot_work_driver();
    }

    pub fn spawn_bot_work_driver(self: &Arc<Self>) {
        if self
            .bot_work_driver_started
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return;
        }
        let weak = Arc::downgrade(self);
        let notify = self.app.bot_work_notify();
        tokio::spawn(async move {
            loop {
                let Some(host) = weak.upgrade() else {
                    break;
                };
                host.drive_bot_work().await;
                host.notify_bot_projection();
                drop(host);
                tokio::select! {
                    _ = notify.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(20)) => {}
                }
            }
        });
    }

    async fn drive_bot_work(self: &Arc<Self>) {
        let Some(workspace) = self.app.bot_workspace_key() else {
            return;
        };
        let store = match self.bot_store() {
            Ok(store) => store,
            Err(error) => {
                tracing::warn!(%error, "Bot work driver: Bot store unavailable");
                return;
            }
        };
        match store.active_workers(&workspace) {
            Ok(active) => {
                let mut observed = HashSet::new();
                for worker in active {
                    if worker.takeover_by.is_none() && !worker.cancel_requested {
                        if observed.insert(worker.task_id.clone())
                            && let Ok(Some(task)) = store.task(&worker.task_id)
                            && let Err(error) =
                                self.group_budget_exhausted(&store, &task, false).await
                        {
                            tracing::warn!(%error,"could not reconcile group budget");
                        }
                        if let Err(BotError::Blocked(reason)) = store.delegated_worker(&worker.id)
                            && let Err(error) = self
                                .request_worker_cancel(&store, &worker, &reason, "host")
                                .await
                        {
                            tracing::warn!(%error,"could not cancel expired group assignment");
                        }
                    }
                    match self.reconcile_worker(&store, &worker.id).await {
                        Ok(Some(updated)) => {
                            if updated.state.is_active()
                                && let Some(session) = updated.session_id.clone()
                                && self.ensure_session_watcher(&session)
                            {
                                // Re-check once after subscribing: a terminal
                                // emitted between the reconcile read and the
                                // subscription would otherwise wait for the
                                // fallback tick.
                                self.app.bot_work_notify().notify_one();
                            }
                        }
                        Ok(None) => {
                            if worker.state.is_active()
                                && let Some(session) = worker.session_id.clone()
                                && self.ensure_session_watcher(&session)
                            {
                                self.app.bot_work_notify().notify_one();
                            }
                        }
                        Err(error) => tracing::warn!(
                            %error,
                            worker = %worker.id,
                            "Bot work driver could not reconcile Worker"
                        ),
                    }
                }
            }
            Err(error) => tracing::warn!(%error, "Bot work driver: could not list active Workers"),
        }
        match store.pending_event_bots(&workspace) {
            Ok(bots) => {
                for bot_id in bots {
                    if let Err(error) = self.deliver_pending_events_for_bot(&store, &bot_id).await {
                        tracing::warn!(
                            %error,
                            bot = %bot_id,
                            "Bot work driver could not deliver pending internal events"
                        );
                    }
                }
            }
            Err(error) => tracing::warn!(%error, "Bot work driver: could not list pending events"),
        }
        if let Err(error) = self.drive_bot_automations(&store, &workspace).await {
            tracing::warn!(%error, "Bot work driver: automation pass failed");
        }
    }

    /// Watch one session's Runtime event stream for settlement and poke the
    /// driver. One watcher per session; it holds only a Weak host handle.
    ///
    /// Returns `true` when this call installed a new watcher. The broadcast
    /// subscription is created synchronously before the task is spawned: a
    /// terminal emitted between a caller's liveness read and a later
    /// subscription would otherwise be missed until the 20-second fallback
    /// tick (observed as multi-second Worker-wake delays).
    pub(super) fn ensure_session_watcher(self: &Arc<Self>, session_id: &SessionId) -> bool {
        let mut receiver = self.events_for(session_id).subscribe();
        {
            let mut watchers = self
                .bot_worker_watchers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !watchers.insert(session_id.clone()) {
                return false;
            }
        }
        let weak = Arc::downgrade(self);
        let notify = self.app.bot_work_notify();
        let watchers = self.bot_worker_watchers.clone();
        let session = session_id.clone();
        tokio::spawn(async move {
            let Some(host) = weak.upgrade() else {
                watchers
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&session);
                return;
            };
            drop(host);
            loop {
                let outcome = tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(20)) => {
                        notify.notify_one();
                        break;
                    }
                    event = receiver.recv() => event,
                };
                match outcome {
                    Ok(RuntimeEvent::TokenUsage { .. })
                    | Ok(RuntimeEvent::TurnUsage { .. })
                    | Ok(RuntimeEvent::ToolCallStarted { .. })
                    | Ok(RuntimeEvent::ToolCallCompleted { .. }) => {
                        notify.notify_one();
                        continue;
                    }
                    Ok(RuntimeEvent::TurnCompleted)
                    | Ok(RuntimeEvent::TurnCompletedWithWarnings { .. })
                    | Ok(RuntimeEvent::TurnCompletedPartiallyUnverified { .. })
                    | Ok(RuntimeEvent::TurnAnswered)
                    | Ok(RuntimeEvent::TurnPaused { .. })
                    | Ok(RuntimeEvent::TurnYielded { .. })
                    | Ok(RuntimeEvent::TurnTruncated { .. })
                    | Ok(RuntimeEvent::TurnIncomplete { .. })
                    | Ok(RuntimeEvent::TurnBlocked { .. })
                    | Ok(RuntimeEvent::TurnFailed { .. })
                    | Ok(RuntimeEvent::TurnCancelled)
                    | Ok(RuntimeEvent::TurnInterrupted)
                    | Ok(RuntimeEvent::TaskCancelled)
                    | Ok(RuntimeEvent::ApprovalResolved { .. })
                    | Ok(RuntimeEvent::ClarificationResolved { .. }) => {
                        watchers
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .remove(&session);
                        notify.notify_one();
                        return;
                    }
                    Ok(_) => continue,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        watchers
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .remove(&session);
                        notify.notify_one();
                        return;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            watchers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&session);
        });
        true
    }

    async fn deliver_pending_events_for_bot(
        self: &Arc<Self>,
        store: &Arc<crate::bot::BotStore>,
        bot_id: &BotId,
    ) -> Result<(), BotError> {
        let _serial = self.bot_event_delivery.lock().await;
        let Some(bot) = store.get(bot_id)? else {
            return Ok(());
        };
        if bot.lifecycle != BotLifecycle::Active {
            return Ok(());
        }
        let events = store.pending_events_for_bot(bot_id)?;
        if events.is_empty() {
            return Ok(());
        }
        // A group session remains identifiable after a member is removed
        // or the group dissolves. Never fall back to Home for such a task.
        let home = self.default_bot_session(bot_id).await?;
        let mut batches: HashMap<SessionId, Vec<BotEventRecord>> = HashMap::new();
        for event in events {
            let Some(task) = store.task(&event.task_id)? else {
                store.ignore_events_for_task(&event.task_id)?;
                continue;
            };
            let session = match task.execution_session_id {
                Some(session) if store.group_for_session(&session)?.is_some() => session,
                _ => {
                    let Some(session) = home.clone() else {
                        continue;
                    };
                    session
                }
            };
            batches.entry(session).or_default().push(event);
        }
        for (session, batch) in batches {
            self.deliver_event_batch(store, &bot, session, batch)
                .await?;
        }
        Ok(())
    }

    async fn deliver_event_batch(
        self: &Arc<Self>,
        store: &Arc<crate::bot::BotStore>,
        bot: &BotRecord,
        main_session: SessionId,
        events: Vec<BotEventRecord>,
    ) -> Result<(), BotError> {
        let bot_id = &bot.id;
        // Resolve events left delivering by a crash or failed process: only a
        // durable transcript marker proves delivery; otherwise they are safe to
        // retry because the wake turn was never admitted/recorded.
        let mut delivering: HashMap<String, Vec<String>> = HashMap::new();
        for event in &events {
            if event.state == "delivering" {
                if let Some(request_id) = &event.delivery_request_id {
                    delivering
                        .entry(request_id.clone())
                        .or_default()
                        .push(event.id.clone());
                }
            }
        }
        let mut retry = HashSet::new();
        for (request_id, ids) in delivering {
            let marker = ids
                .first()
                .map(|id| format!("[bot-event:{id}]"))
                .unwrap_or_default();
            let delivered = if store.group_for_session(&main_session)?.is_some() {
                let first = events
                    .iter()
                    .find(|e| request_id == format!("bot-event-{}", e.id))
                    .ok_or_else(|| BotError::blocked("missing group notification identity"))?;
                let db = self
                    .app
                    .open_database()
                    .await
                    .map_err(|e| BotError::internal(e.to_string()))?;
                store
                    .recover_group_wake(&db, &main_session, &first.id, &first.task_id)
                    .await?
            } else {
                self.session_has_marker(&main_session, &marker).await?
            };
            if delivered {
                store.mark_events_delivered(&request_id)?;
            } else {
                store.reset_events_pending(&ids, &request_id)?;
                retry.extend(ids);
            }
        }
        let origin = if let Some(group) = store.group_for_session(&main_session)? {
            if self.app.bot_workspace_key().as_deref() != Some(bot.config.workspace.as_str()) {
                return Ok(());
            }
            let active = store
                .groups(&bot.config.workspace, Some(&group))?
                .iter()
                .any(|g| g.sessions.get(bot_id) == Some(&main_session));
            if !active {
                for event in events {
                    store.ignore_events_for_task(&event.task_id)?;
                }
                return Ok(());
            }
            TranscriptOrigin::DomainNotice {
                tag: "codeleveler.bot_worker_event"
                    .to_string()
                    .try_into()
                    .expect("qualified Bot worker event tag"),
            }
        } else {
            TranscriptOrigin::UserInput
        };
        let mut deliverable = Vec::new();
        let mut stale_tasks: HashSet<BotTaskId> = HashSet::new();
        for event in events {
            match store.task(&event.task_id)? {
                Some(task) if !task.state.is_terminal() && !task.cancel_requested => {
                    if matches!(&origin, TranscriptOrigin::DomainNotice { .. }) {
                        let expired = if let Some(worker) = &event.worker_id {
                            match store.delegated_worker(worker) {
                                Ok(_) => store
                                    .worker(worker)?
                                    .is_none_or(|w| w.takeover_by.is_some()),
                                Err(BotError::Blocked(_)) => true,
                                Err(error) => return Err(error),
                            }
                        } else {
                            false
                        };
                        if expired {
                            store.ignore_group_event(&event.id)?;
                            continue;
                        }
                        if self.group_budget_exhausted(store, &task, false).await? {
                            continue;
                        }
                    }
                    if event.state == "pending" || retry.contains(&event.id) {
                        deliverable.push(event);
                    }
                }
                _ => {
                    stale_tasks.insert(event.task_id.clone());
                }
            }
        }
        for task_id in stale_tasks {
            store.ignore_events_for_task(&task_id)?;
        }
        if deliverable.is_empty() {
            return Ok(());
        }
        if self.active.is_running(&main_session)
            || self.session_live_pending_count(&main_session).await? > 0
        {
            let installed = self.ensure_session_watcher(&main_session);
            // The liveness read above raced any terminal that landed before
            // the synchronous subscription. Re-check now that the watcher is
            // subscribed; an idle session retries immediately, never after
            // the fallback tick.
            if installed
                && !self.active.is_running(&main_session)
                && self.session_live_pending_count(&main_session).await? == 0
            {
                self.app.bot_work_notify().notify_one();
            }
            return Ok(());
        }
        let grouped = matches!(&origin, TranscriptOrigin::DomainNotice { .. });
        if grouped {
            let root = deliverable[0].task_id.clone();
            deliverable.retain(|event| event.task_id == root);
        }
        let ids: Vec<String> = deliverable.iter().map(|event| event.id.clone()).collect();
        let request_id = format!("bot-event-{}", ids[0]);
        if !store.claim_event_delivery(&ids, &request_id)? {
            return Ok(());
        }
        let mut lines = String::from(
            "[BOT INTERNAL EVENT] System-generated Bot coordination notice. This is not a user \
             message and is not business completion evidence by itself.\n",
        );
        for event in &deliverable {
            lines.push_str(&format!(
                "[bot-event:{}] kind={} task={} worker={} attempt={} state={} outcome={} summary={} error={}\n",
                event.id,
                event.kind,
                event.task_id,
                event
                    .worker_id
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "-".into()),
                event.payload.get("attempt").and_then(serde_json::Value::as_u64).unwrap_or(0),
                event
                    .payload
                    .get("state")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("unknown"),
                event
                    .payload
                    .get("outcome")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("-"),
                serde_json::to_string(
                    &event.payload.get("summary").cloned().unwrap_or(serde_json::Value::Null)
                )
                .unwrap_or_else(|_| "null".into()),
                serde_json::to_string(
                    &event.payload.get("error").cloned().unwrap_or(serde_json::Value::Null)
                )
                .unwrap_or_else(|_| "null".into()),
            ));
        }
        lines.push_str(
            "Review these structured execution facts with task_inspect / worker_inspect / \
             worker_result. A Worker's terminal state is execution fact, not proof the BotTask is \
             done: verify deliverables and acceptance requirements before task_manage complete, \
             and do not repeat work whose current Worker state already records it.",
        );
        hit_worker_crash_barrier("LEVELER_TEST_BEFORE_BOT_WAKE_BARRIER", b"before_bot_wake\n");
        let result = self
            .submit_content_with_origin(
                main_session.clone(),
                lines,
                Vec::new(),
                origin,
                None,
                Vec::new(),
                false,
            )
            .await;
        match result {
            Ok(()) => {
                hit_worker_crash_barrier(
                    "LEVELER_TEST_AFTER_BOT_WAKE_ADMITTED_BARRIER",
                    b"after_bot_wake\n",
                );
                if grouped {
                    let db = self
                        .app
                        .open_database()
                        .await
                        .map_err(|e| BotError::internal(e.to_string()))?;
                    store
                        .bind_group_turn(&db, &main_session, &deliverable[0].task_id)
                        .await?;
                }
                store.mark_events_delivered(&request_id)?;
                self.ensure_session_watcher(&main_session);
            }
            Err(error) => {
                // Bounded retry with backoff: the event stays pending until
                // the delivery-attempt bound, then becomes `failed` with its
                // error instead of waking a model every tick forever.
                let (deferred, failed) =
                    store.defer_events_after_failure(&ids, &request_id, &error.to_string())?;
                tracing::warn!(
                    %error,
                    bot = %bot_id,
                    deferred,
                    failed,
                    "Bot internal event wake was not admitted; delivery deferred or recorded failed"
                );
                self.ensure_session_watcher(&main_session);
            }
        }
        Ok(())
    }

    async fn session_has_marker(
        &self,
        session: &SessionId,
        marker: &str,
    ) -> Result<bool, BotError> {
        let db = self
            .app
            .open_database()
            .await
            .map_err(|error| BotError::internal(error.to_string()))?;
        let payloads = MessageRepository::new(&db)
            .load(session)
            .await
            .map_err(|error| BotError::internal(error.to_string()))?;
        if payloads.iter().any(|payload| payload.contains(marker)) {
            return Ok(true);
        }
        // A crash between durable turn admission and transcript projection
        // leaves no message row yet, but the turn row already carries the
        // canonical input. Treat that as delivered so recovery projects the
        // admitted turn instead of submitting the same wake a second time.
        let turns = leveler_storage::TurnRepository::new(&db)
            .list(session)
            .await
            .map_err(|error| BotError::internal(error.to_string()))?;
        Ok(turns.iter().any(|turn| {
            turn.payload
                .as_deref()
                .is_some_and(|payload| payload.contains(marker))
        }))
    }
}

fn require_task(
    store: &crate::bot::BotStore,
    bot_id: &BotId,
    task_id: &BotTaskId,
) -> Result<BotTaskRecord, BotError> {
    let task = store
        .task(task_id)?
        .ok_or_else(|| BotError::not_found(format!("task {task_id} not found")))?;
    if &task.bot_id != bot_id {
        return Err(BotError::not_found(format!(
            "task {task_id} not found for this Bot"
        )));
    }
    Ok(task)
}

fn require_worker(
    store: &crate::bot::BotStore,
    bot_id: &BotId,
    worker_id: &BotWorkerId,
) -> Result<BotWorkerRecord, BotError> {
    let worker = store
        .worker(worker_id)?
        .ok_or_else(|| BotError::not_found(format!("worker {worker_id} not found")))?;
    if &worker.bot_id != bot_id {
        return Err(BotError::not_found(format!(
            "worker {worker_id} not found for this Bot"
        )));
    }
    Ok(worker)
}

struct VerifiedFile {
    size: u64,
    sha256: String,
}

fn verify_workspace_file(worker: &BotWorkerRecord, relative: &str) -> Result<VerifiedFile, String> {
    verify_file_in_workspace(
        Path::new(&worker.workspace_path),
        relative,
        &format!("Worker {} workspace", worker.id),
    )
}

fn same_file(left: &std::fs::Metadata, right: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        left.dev() == right.dev()
            && left.ino() == right.ino()
            && left.ctime() == right.ctime()
            && left.ctime_nsec() == right.ctime_nsec()
    }
    #[cfg(not(unix))]
    {
        left.len() == right.len()
            && left.created().ok() == right.created().ok()
            && left.modified().ok() == right.modified().ok()
    }
}

fn verify_file_in_workspace(
    workspace: &Path,
    relative: &str,
    label: &str,
) -> Result<VerifiedFile, String> {
    validate_relative_path(relative)?;
    let canonical_workspace = dunce::canonicalize(workspace)
        .map_err(|error| format!("{label} {} is unavailable: {error}", workspace.display()))?;
    if canonical_workspace != workspace {
        return Err(format!(
            "{label} was redirected; file evidence is unavailable"
        ));
    }
    if !canonical_workspace.is_dir() {
        return Err(format!(
            "{label} {} is not a directory",
            canonical_workspace.display()
        ));
    }
    let candidate = canonical_workspace.join(relative);
    let mut parent = canonical_workspace.clone();
    if let Some(prefix) = Path::new(relative).parent() {
        for component in prefix.components() {
            parent.push(component);
            let entry = std::fs::symlink_metadata(&parent)
                .map_err(|_| format!("file {relative} does not exist in {label}"))?;
            if entry.is_symlink() || !entry.is_dir() {
                return Err(format!(
                    "file {relative} has a symlink or non-directory parent"
                ));
            }
        }
    }
    let metadata = std::fs::symlink_metadata(&candidate)
        .map_err(|_| format!("file {relative} does not exist in {label}"))?;
    if metadata.file_type().is_symlink() {
        return Err(format!(
            "file {relative} is a symlink; redirecting file evidence is refused"
        ));
    }
    if !metadata.is_file() {
        return Err(format!("path {relative} in {label} is not a regular file"));
    }
    let root = leveler_execution::Workspace::new(&canonical_workspace)
        .map_err(|_| format!("cannot access {label}"))?;
    let file = root
        .open_confined(&candidate)
        .ok_or_else(|| format!("file {relative} cannot be opened safely inside {label}"))?;
    let opened = file
        .metadata()
        .map_err(|_| format!("cannot inspect file {relative}"))?;
    if !opened.is_file() || !same_file(&metadata, &opened) {
        return Err(format!("file {relative} changed during verification"));
    }
    let (size, sha256) = sha256_file(&file)?;
    let after = std::fs::symlink_metadata(&candidate)
        .map_err(|_| format!("file {relative} disappeared during verification"))?;
    if !same_file(&opened, &after)
        || !after.is_file()
        || after.len() != size
        || opened.modified().ok() != after.modified().ok()
        || !dunce::canonicalize(&candidate).is_ok_and(|path| path.starts_with(&canonical_workspace))
    {
        return Err(format!("file {relative} changed during verification"));
    }
    Ok(VerifiedFile { size, sha256 })
}

fn collect_workspace_files(root: &Path, skip_name: &str, limit: usize) -> Vec<String> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if files.len() >= limit {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut names: Vec<_> = entries.flatten().collect();
        names.sort_by_key(|entry| entry.file_name());
        for entry in names {
            if files.len() >= limit {
                break;
            }
            let name = entry.file_name();
            if name.to_string_lossy() == skip_name || name.to_string_lossy() == ".git" {
                continue;
            }
            let Ok(metadata) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if metadata.file_type().is_symlink() {
                continue;
            }
            if metadata.is_dir() {
                stack.push(entry.path());
                continue;
            }
            if metadata.is_file()
                && let Ok(relative) = entry.path().strip_prefix(root)
            {
                files.push(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    files.sort();
    files.truncate(limit);
    files
}

fn parse_porcelain(stdout: &str) -> Vec<String> {
    let mut files = Vec::new();
    for line in stdout.lines() {
        if line.len() < 4 {
            continue;
        }
        let raw = &line[3..];
        let path = raw.rsplit(" -> ").next().unwrap_or(raw).trim();
        let path = path.trim_matches('"').to_owned();
        if !path.is_empty() && !files.contains(&path) {
            files.push(path);
        }
    }
    files
}

fn map_runtime_status(status: UiTaskStatus) -> BotWorkerState {
    match status {
        UiTaskStatus::Completed | UiTaskStatus::Answered => BotWorkerState::Completed,
        UiTaskStatus::Cancelled => BotWorkerState::Cancelled,
        UiTaskStatus::Interrupted => BotWorkerState::Interrupted,
        UiTaskStatus::Failed | UiTaskStatus::Blocked | UiTaskStatus::Incomplete => {
            BotWorkerState::Failed
        }
        UiTaskStatus::Unknown
        | UiTaskStatus::Running
        | UiTaskStatus::WaitingUser
        | UiTaskStatus::Idle => BotWorkerState::Unknown,
    }
}

fn status_outcome(status: UiTaskStatus) -> String {
    match status {
        UiTaskStatus::Completed => "completed",
        UiTaskStatus::Answered => "answered",
        UiTaskStatus::Cancelled => "cancelled",
        UiTaskStatus::Interrupted => "interrupted",
        UiTaskStatus::Failed => "failed",
        UiTaskStatus::Blocked => "blocked",
        UiTaskStatus::Incomplete => "incomplete",
        UiTaskStatus::Unknown => "unknown",
        UiTaskStatus::Running => "running",
        UiTaskStatus::WaitingUser => "waiting_user",
        UiTaskStatus::Idle => "idle",
    }
    .to_owned()
}
