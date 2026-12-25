//! Session, message, goal, plan, settings and control endpoints.

use std::time::{Duration, Instant};

use axum::Extension;
use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use leveler_client_protocol::{
    ApprovalDecision, ClarificationId, ClientCommand, CommandId, DefinitionTrustDecision,
    InteractiveRuntimeClient as _, MessageId, ModelRef, PermissionContract, RuntimeEvent,
    SessionId, ThinkingLevel, ToolCallId, UiPendingInteraction,
};
use leveler_core::{CheckpointId, DefinitionTrustRequestId};
use leveler_local_transport::{
    CollaborationMode, CreateSessionRequest, CreateWorkspaceSelection, LocalRuntimeService as _,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::auth::Scope;

use super::error::{ApiError, from_client_error};
use super::request::{
    AuthContext, RequestContext, ensure_empty_body, extract_json, extract_optional_json,
    idempotency_key, parse_permission_mode, require_expected_version, sanitize_attachments,
    validate_id, validate_text,
};
use super::{
    accepted_response, authorize_command_or_error, deliver_command, parse_path, policy_to_api,
    respond, sanitize_value,
};

#[derive(Debug, Deserialize)]
pub struct SessionPath {
    pub session_id: String,
}

#[derive(Debug, Deserialize)]
pub struct ApprovalPath {
    pub session_id: String,
    pub approval_id: String,
}

#[derive(Debug, Deserialize)]
pub struct ClarificationPath {
    pub session_id: String,
    pub clarification_id: String,
}

#[derive(Debug, Deserialize)]
pub struct DefinitionTrustPath {
    pub session_id: String,
    pub request_id: String,
}

#[derive(Debug, Deserialize)]
pub struct CheckpointPath {
    pub session_id: String,
    pub checkpoint_id: String,
}

#[derive(Debug, Deserialize)]
pub struct ChildPath {
    pub session_id: String,
    pub child_id: String,
}

#[derive(Debug, Deserialize)]
pub struct ToolCallPath {
    pub session_id: String,
    pub call_id: String,
}

#[derive(Debug, Deserialize)]
pub struct BackgroundTaskPath {
    pub session_id: String,
    pub task_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateSessionBody {
    goal: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    collaboration: Option<String>,
    #[serde(default)]
    permission_contract: Option<String>,
    #[serde(default)]
    workspace: Option<WorkspaceBody>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum WorkspaceBody {
    Default(String),
    Path(WorkspacePathBody),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspacePathBody {
    path: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MessageBody {
    content: String,
    #[serde(default)]
    attachments: Vec<leveler_client_protocol::AttachmentRef>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GoalBody {
    objective: String,
    #[serde(default)]
    attachments: Vec<leveler_client_protocol::AttachmentRef>,
    #[serde(default)]
    require_new_turn: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResumeBody {
    content: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SteerBody {
    content: String,
    #[serde(default)]
    attachments: Vec<leveler_client_protocol::AttachmentRef>,
    #[serde(default)]
    message_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InterruptBody {
    #[serde(default = "default_true")]
    start_next: bool,
}

impl Default for InterruptBody {
    fn default() -> Self {
        Self { start_next: true }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApprovalBody {
    decision: ApprovalDecision,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClarificationBody {
    answer: String,
    #[serde(default)]
    attachments: Vec<leveler_client_protocol::AttachmentRef>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DefinitionTrustBody {
    decision: DefinitionTrustDecision,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectModelBody {
    model: String,
    #[serde(default)]
    expected_version: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ThinkingBody {
    level: ThinkingLevelField,
    #[serde(default)]
    expected_version: Option<i64>,
}

#[derive(Debug, Clone, Copy)]
enum ThinkingLevelField {
    Set(ThinkingLevel),
    Clear,
}

impl<'de> Deserialize<'de> for ThinkingLevelField {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        match value {
            Value::Null => Ok(Self::Clear),
            other => serde_json::from_value::<ThinkingLevel>(other)
                .map(Self::Set)
                .map_err(serde::de::Error::custom),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PermissionBody {
    mode: String,
    #[serde(default)]
    contract: Option<String>,
    #[serde(default)]
    expected_version: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CollaborationBody {
    collaboration: String,
    #[serde(default)]
    expected_version: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfirmPlanBody {
    content: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RenameBody {
    name: String,
    #[serde(default)]
    expected_version: Option<i64>,
}

fn parse_collaboration(raw: &str) -> Result<CollaborationMode, ApiError> {
    raw.parse::<CollaborationMode>()
        .map_err(|_| ApiError::invalid_request("collaboration must be chat, plan or goal"))
}

fn parse_contract(raw: &str) -> Result<PermissionContract, ApiError> {
    match raw {
        "v1" => Ok(PermissionContract::V1),
        "v2" => Ok(PermissionContract::V2),
        _ => Err(ApiError::invalid_request(
            "permission_contract must be v1 or v2",
        )),
    }
}

fn parse_model(raw: &str) -> Result<ModelRef, ApiError> {
    ModelRef::parse(raw).ok_or_else(|| ApiError::invalid_request("model must be `provider/model`"))
}

pub async fn list_sessions(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
) -> Response {
    respond(&context, list_sessions_inner(state, auth).await)
}

async fn list_sessions_inner(
    state: std::sync::Arc<crate::state::ServerState>,
    auth: AuthContext,
) -> Result<Response, ApiError> {
    auth.require(Scope::Read)?;
    let mut events = state.runtime.subscribe();
    state
        .runtime
        .send(ClientCommand::RequestSessionList)
        .await
        .map_err(|error| from_client_error(&state, error))?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(ApiError::query_timeout());
        }
        match tokio::time::timeout(remaining, events.recv()).await {
            Err(_) => return Err(ApiError::query_timeout()),
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                let _ = state.runtime.send(ClientCommand::RequestSessionList).await;
            }
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                return Err(ApiError::internal_error());
            }
            Ok(Ok(RuntimeEvent::SessionList { sessions })) => {
                let mut value = json!({ "sessions": sessions });
                sanitize_value(&mut value);
                return Ok(Json(value).into_response());
            }
            Ok(Ok(_)) => {}
        }
    }
}

pub async fn create_session(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let respond_context = context.clone();
    respond(
        &respond_context,
        create_session_inner(state, auth, context, headers, body).await,
    )
}

async fn create_session_inner(
    state: std::sync::Arc<crate::state::ServerState>,
    auth: AuthContext,
    context: RequestContext,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, ApiError> {
    auth.require(Scope::Write)?;
    let key = idempotency_key(&headers)?;
    let body: CreateSessionBody = extract_json(&context, &headers, body)?;
    validate_text(&body.goal, "goal", false)?;
    let model = match body.model.as_deref() {
        Some(raw) => {
            let model = parse_model(raw)?;
            if !state.app.model_refs().contains(&model) {
                return Err(ApiError::runtime_rejected(format!(
                    "model `{model}` is not configured"
                )));
            }
            Some(model)
        }
        None => None,
    };
    let mode = match body.mode.as_deref() {
        Some(raw) => parse_permission_mode(raw)?,
        None => state.default_mode,
    };
    state.policy.check_mode(mode).map_err(policy_to_api)?;
    let contract = match body.permission_contract.as_deref() {
        Some(raw) => parse_contract(raw)?,
        None => state.default_contract,
    };
    let collaboration = match body.collaboration.as_deref() {
        Some(raw) => parse_collaboration(raw)?,
        None => CollaborationMode::default(),
    };
    let workspace = match body.workspace {
        None => CreateWorkspaceSelection::RuntimeDefault,
        Some(WorkspaceBody::Default(value)) if value == "default" => {
            CreateWorkspaceSelection::RuntimeDefault
        }
        Some(WorkspaceBody::Default(_)) => {
            return Err(ApiError::invalid_request(
                "workspace string must be \"default\" or an object {\"path\": ...}",
            ));
        }
        Some(WorkspaceBody::Path(path)) => {
            let canonical =
                std::fs::canonicalize(&path.path).map_err(|_| ApiError::workspace_mismatch())?;
            if canonical != state.workspace {
                return Err(ApiError::workspace_mismatch());
            }
            CreateWorkspaceSelection::Workspace {
                path: canonical.display().to_string(),
            }
        }
    };
    let request = CreateSessionRequest {
        request_id: Some(CommandId::new(key.as_str())),
        workspace,
        goal: body.goal,
        model,
        mode,
        permission_contract: Some(contract),
        approval_policy: state.policy.approval_policy(),
        collaboration,
    };
    let bootstrap = state
        .runtime
        .create_session(request)
        .await
        .map_err(|error| from_client_error(&state, error))?;
    let mut value = serde_json::to_value(&bootstrap).map_err(|_| ApiError::internal_error())?;
    sanitize_value(&mut value);
    Ok((StatusCode::CREATED, Json(value)).into_response())
}

pub async fn get_session(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    path: Result<Path<SessionPath>, PathRejection>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Read)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            let snapshot = state
                .runtime
                .snapshot(&SessionId::new(path.session_id))
                .await
                .map_err(|error| from_client_error(&state, error))?;
            let mut value =
                serde_json::to_value(&snapshot).map_err(|_| ApiError::internal_error())?;
            sanitize_value(&mut value);
            Ok(Json(value).into_response())
        }
        .await,
    )
}

pub async fn submit_message(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<SessionPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Write)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            let key = idempotency_key(&headers)?;
            let body: MessageBody = extract_json(&context, &headers, body)?;
            validate_text(&body.content, "content", false)?;
            let attachments = sanitize_attachments(body.attachments)?;
            let session_id = SessionId::new(path.session_id);
            let command = ClientCommand::SubmitMessage {
                session_id: session_id.clone(),
                content: body.content,
                attachments,
            };
            deliver_command(&state, &auth, &session_id, key.clone(), None, command).await?;
            Ok(accepted_response(StatusCode::ACCEPTED, &key, &session_id))
        }
        .await,
    )
}

pub async fn run_goal(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<SessionPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Write)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            let key = idempotency_key(&headers)?;
            let body: GoalBody = extract_json(&context, &headers, body)?;
            validate_text(&body.objective, "objective", false)?;
            let attachments = sanitize_attachments(body.attachments)?;
            let session_id = SessionId::new(path.session_id);
            let command = ClientCommand::RunGoal {
                session_id: session_id.clone(),
                content: body.objective,
                attachments,
                require_new_turn: body.require_new_turn,
            };
            deliver_command(&state, &auth, &session_id, key.clone(), None, command).await?;
            Ok(accepted_response(StatusCode::ACCEPTED, &key, &session_id))
        }
        .await,
    )
}

pub async fn resume_task(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<SessionPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Write)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            let key = idempotency_key(&headers)?;
            let body: ResumeBody = extract_json(&context, &headers, body)?;
            validate_text(&body.content, "content", false)?;
            let session_id = SessionId::new(path.session_id);
            let command = ClientCommand::ResumeTask {
                session_id: session_id.clone(),
                content: body.content,
            };
            deliver_command(&state, &auth, &session_id, key.clone(), None, command).await?;
            Ok(accepted_response(StatusCode::ACCEPTED, &key, &session_id))
        }
        .await,
    )
}

pub async fn steer_turn(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<SessionPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Write)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            let key = idempotency_key(&headers)?;
            let body: SteerBody = extract_json(&context, &headers, body)?;
            validate_text(&body.content, "content", false)?;
            if let Some(message_id) = body.message_id.as_deref() {
                validate_id(message_id, "message_id")?;
            }
            let attachments = sanitize_attachments(body.attachments)?;
            let session_id = SessionId::new(path.session_id);
            let command = ClientCommand::SteerCurrentTurn {
                session_id: session_id.clone(),
                content: body.content,
                attachments,
                message_id: body.message_id.map(MessageId::new),
            };
            deliver_command(&state, &auth, &session_id, key.clone(), None, command).await?;
            Ok(accepted_response(StatusCode::ACCEPTED, &key, &session_id))
        }
        .await,
    )
}

pub async fn cancel_turn(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<SessionPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Write)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            let key = idempotency_key(&headers)?;
            ensure_empty_body(body)?;
            let session_id = SessionId::new(path.session_id);
            let command = ClientCommand::CancelCurrentTurn {
                session_id: session_id.clone(),
            };
            deliver_command(&state, &auth, &session_id, key.clone(), None, command).await?;
            Ok(accepted_response(StatusCode::ACCEPTED, &key, &session_id))
        }
        .await,
    )
}

pub async fn interrupt_turn(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<SessionPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Write)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            let key = idempotency_key(&headers)?;
            let body: Option<InterruptBody> = extract_optional_json(&context, &headers, body)?;
            let start_next = body.map(|body| body.start_next).unwrap_or(true);
            let session_id = SessionId::new(path.session_id);
            let command = ClientCommand::InterruptCurrentTurn {
                session_id: session_id.clone(),
                start_next,
            };
            deliver_command(&state, &auth, &session_id, key.clone(), None, command).await?;
            Ok(accepted_response(StatusCode::ACCEPTED, &key, &session_id))
        }
        .await,
    )
}

pub async fn cancel_task(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<SessionPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Write)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            let key = idempotency_key(&headers)?;
            ensure_empty_body(body)?;
            let session_id = SessionId::new(path.session_id);
            let command = ClientCommand::CancelTask {
                session_id: session_id.clone(),
            };
            deliver_command(&state, &auth, &session_id, key.clone(), None, command).await?;
            Ok(accepted_response(StatusCode::ACCEPTED, &key, &session_id))
        }
        .await,
    )
}

pub async fn approval_decision(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<ApprovalPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Write)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            validate_id(&path.approval_id, "approval_id")?;
            let key = idempotency_key(&headers)?;
            let body: ApprovalBody = extract_json(&context, &headers, body)?;
            let session_id = SessionId::new(path.session_id.clone());
            let command = ClientCommand::ApprovalDecision {
                request_id: leveler_client_protocol::ApprovalId::new(path.approval_id.clone()),
                decision: body.decision,
                session_id: session_id.clone(),
            };
            authorize_command_or_error(&state.policy, &command, auth.scope)?;
            verify_approval_decision(&state, &session_id, &path.approval_id, body.decision)
                .await?;
            deliver_command(&state, &auth, &session_id, key.clone(), None, command).await?;
            Ok(accepted_response(StatusCode::ACCEPTED, &key, &session_id))
        }
        .await,
    )
}

/// Validate a decision against the pending request before delivery. The HTTP
/// service token is never a human interactive surface: human-only consent is
/// refused for every decision. The runtime repeats this authority check with
/// the transport-assigned source.
async fn verify_approval_decision(
    state: &crate::state::ServerState,
    session_id: &SessionId,
    approval_id: &str,
    decision: ApprovalDecision,
) -> Result<(), ApiError> {
    let snapshot = state
        .runtime
        .snapshot(session_id)
        .await
        .map_err(|error| from_client_error(state, error))?;
    let request = snapshot
        .pending_interactions
        .iter()
        .find_map(|item| match item {
            UiPendingInteraction::Approval(request) if request.id.as_str() == approval_id => {
                Some(request)
            }
            _ => None,
        });
    let Some(request) = request else {
        // The runtime is the authority for receipts and pending bindings. An
        // identical completed command retry must stay idempotent; a fresh id
        // with no pending request is refused by delivery as runtime_rejected.
        return Ok(());
    };
    if request.requires_human_consent {
        return Err(ApiError::policy_denied(
            "human-only consent requires a trusted local interactive surface",
        ));
    }
    match decision {
        ApprovalDecision::ApproveProject if !request.project_available() => {
            return Err(ApiError::policy_denied(
                "project approval is not available for this request",
            ));
        }
        ApprovalDecision::ApproveAlways if !request.always_persists => {
            return Err(ApiError::policy_denied(
                "standing approval is not available for this request",
            ));
        }
        _ => {}
    }
    Ok(())
}

pub async fn answer_clarification(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<ClarificationPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Write)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            validate_id(&path.clarification_id, "clarification_id")?;
            let key = idempotency_key(&headers)?;
            let body: ClarificationBody = extract_json(&context, &headers, body)?;
            validate_text(&body.answer, "answer", true)?;
            let attachments = sanitize_attachments(body.attachments)?;
            let session_id = SessionId::new(path.session_id);
            let command = ClientCommand::AnswerClarification {
                request_id: ClarificationId::new(path.clarification_id),
                answer: body.answer,
                attachments,
                session_id: Some(session_id.clone()),
            };
            deliver_command(&state, &auth, &session_id, key.clone(), None, command).await?;
            Ok(accepted_response(StatusCode::ACCEPTED, &key, &session_id))
        }
        .await,
    )
}

pub async fn definition_trust_decision(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<DefinitionTrustPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Write)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            validate_id(&path.request_id, "request_id")?;
            let key = idempotency_key(&headers)?;
            let body: DefinitionTrustBody = extract_json(&context, &headers, body)?;
            let session_id = SessionId::new(path.session_id);
            let command = ClientCommand::DefinitionTrustDecision {
                request_id: DefinitionTrustRequestId::new(path.request_id),
                decision: body.decision,
                session_id: Some(session_id.clone()),
            };
            deliver_command(&state, &auth, &session_id, key.clone(), None, command).await?;
            Ok(accepted_response(StatusCode::ACCEPTED, &key, &session_id))
        }
        .await,
    )
}

pub async fn put_model(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<SessionPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Write)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            let key = idempotency_key(&headers)?;
            let body: SelectModelBody = extract_json(&context, &headers, body)?;
            let version = require_expected_version(body.expected_version)?;
            let model = parse_model(&body.model)?;
            if !state.app.model_refs().contains(&model) {
                return Err(ApiError::runtime_rejected(format!(
                    "model `{model}` is not configured"
                )));
            }
            let session_id = SessionId::new(path.session_id);
            let command = ClientCommand::SelectModel {
                session_id: session_id.clone(),
                model,
            };
            deliver_command(
                &state,
                &auth,
                &session_id,
                key.clone(),
                Some(version),
                command,
            )
            .await?;
            Ok(accepted_response(StatusCode::OK, &key, &session_id))
        }
        .await,
    )
}

pub async fn put_thinking(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<SessionPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Write)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            let key = idempotency_key(&headers)?;
            let body: ThinkingBody = extract_json(&context, &headers, body)?;
            let version = require_expected_version(body.expected_version)?;
            let level = match body.level {
                ThinkingLevelField::Set(level) => Some(level),
                ThinkingLevelField::Clear => None,
            };
            let session_id = SessionId::new(path.session_id);
            let command = ClientCommand::SetThinkingLevel {
                session_id: session_id.clone(),
                level,
            };
            deliver_command(
                &state,
                &auth,
                &session_id,
                key.clone(),
                Some(version),
                command,
            )
            .await?;
            Ok(accepted_response(StatusCode::OK, &key, &session_id))
        }
        .await,
    )
}

pub async fn put_permission(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<SessionPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Write)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            let key = idempotency_key(&headers)?;
            let body: PermissionBody = extract_json(&context, &headers, body)?;
            let version = require_expected_version(body.expected_version)?;
            let mode = parse_permission_mode(&body.mode)?;
            state.policy.check_mode(mode).map_err(policy_to_api)?;
            let contract = match body.contract.as_deref() {
                Some(raw) => Some(parse_contract(raw)?),
                None => None,
            };
            let session_id = SessionId::new(path.session_id);
            let command = ClientCommand::SetPermissionProfile {
                session_id: session_id.clone(),
                mode,
                contract,
            };
            deliver_command(
                &state,
                &auth,
                &session_id,
                key.clone(),
                Some(version),
                command,
            )
            .await?;
            Ok(accepted_response(StatusCode::OK, &key, &session_id))
        }
        .await,
    )
}

pub async fn put_collaboration(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<SessionPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Write)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            let key = idempotency_key(&headers)?;
            let body: CollaborationBody = extract_json(&context, &headers, body)?;
            let version = require_expected_version(body.expected_version)?;
            let collaboration = parse_collaboration(&body.collaboration)?;
            let session_id = SessionId::new(path.session_id);
            let command = ClientCommand::SetProductAxes {
                session_id: session_id.clone(),
                work_profile: "single".into(),
                collaboration: collaboration.as_str().to_string(),
            };
            deliver_command(
                &state,
                &auth,
                &session_id,
                key.clone(),
                Some(version),
                command,
            )
            .await?;
            Ok(accepted_response(StatusCode::OK, &key, &session_id))
        }
        .await,
    )
}

pub async fn confirm_plan(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<SessionPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Write)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            let key = idempotency_key(&headers)?;
            let body: ConfirmPlanBody = extract_json(&context, &headers, body)?;
            validate_text(&body.content, "content", false)?;
            let session_id = SessionId::new(path.session_id);
            let command = ClientCommand::ConfirmPlan {
                session_id: session_id.clone(),
                content: body.content,
            };
            deliver_command(&state, &auth, &session_id, key.clone(), None, command).await?;
            Ok(accepted_response(StatusCode::ACCEPTED, &key, &session_id))
        }
        .await,
    )
}

pub async fn compact_context(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<SessionPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    simple_control(state, auth, context, headers, path, body, |session_id| {
        ClientCommand::CompactContext { session_id }
    })
    .await
}

pub async fn acknowledge_recovery(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<SessionPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    simple_control(state, auth, context, headers, path, body, |session_id| {
        ClientCommand::AcknowledgeCrashWindow { session_id }
    })
    .await
}

pub async fn archive_session(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<SessionPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    simple_control(state, auth, context, headers, path, body, |session_id| {
        ClientCommand::ArchiveSession { session_id }
    })
    .await
}

pub async fn unarchive_session(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<SessionPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    simple_control(state, auth, context, headers, path, body, |session_id| {
        ClientCommand::UnarchiveSession { session_id }
    })
    .await
}

pub async fn fork_session(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<SessionPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    simple_control(state, auth, context, headers, path, body, |session_id| {
        ClientCommand::ForkSession { session_id }
    })
    .await
}

pub async fn delete_session(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<SessionPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    simple_control(state, auth, context, headers, path, body, |session_id| {
        ClientCommand::DeleteSession { session_id }
    })
    .await
}

async fn simple_control<F>(
    state: std::sync::Arc<crate::state::ServerState>,
    auth: AuthContext,
    context: RequestContext,
    headers: HeaderMap,
    path: Result<Path<SessionPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
    build: F,
) -> Response
where
    F: FnOnce(SessionId) -> ClientCommand,
{
    respond(
        &context,
        async {
            auth.require(Scope::Write)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            let key = idempotency_key(&headers)?;
            ensure_empty_body(body)?;
            let session_id = SessionId::new(path.session_id);
            let command = build(session_id.clone());
            deliver_command(&state, &auth, &session_id, key.clone(), None, command).await?;
            Ok(accepted_response(StatusCode::ACCEPTED, &key, &session_id))
        }
        .await,
    )
}

pub async fn rename_session(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<SessionPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Write)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            let key = idempotency_key(&headers)?;
            let body: RenameBody = extract_json(&context, &headers, body)?;
            let version = require_expected_version(body.expected_version)?;
            validate_text(&body.name, "name", false)?;
            let session_id = SessionId::new(path.session_id);
            let command = ClientCommand::RenameSession {
                session_id: session_id.clone(),
                name: body.name,
            };
            deliver_command(
                &state,
                &auth,
                &session_id,
                key.clone(),
                Some(version),
                command,
            )
            .await?;
            Ok(accepted_response(StatusCode::OK, &key, &session_id))
        }
        .await,
    )
}

pub async fn restore_checkpoint(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<CheckpointPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Write)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            validate_id(&path.checkpoint_id, "checkpoint_id")?;
            let key = idempotency_key(&headers)?;
            ensure_empty_body(body)?;
            let session_id = SessionId::new(path.session_id);
            let command = ClientCommand::RestoreCheckpoint {
                session_id: session_id.clone(),
                checkpoint_id: CheckpointId::new(path.checkpoint_id),
            };
            deliver_command(&state, &auth, &session_id, key.clone(), None, command).await?;
            Ok(accepted_response(StatusCode::ACCEPTED, &key, &session_id))
        }
        .await,
    )
}

pub async fn cancel_child(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<ChildPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Write)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            validate_id(&path.child_id, "child_id")?;
            let key = idempotency_key(&headers)?;
            ensure_empty_body(body)?;
            let session_id = SessionId::new(path.session_id);
            let command = ClientCommand::CancelChild {
                session_id: session_id.clone(),
                child_id: path.child_id,
            };
            deliver_command(&state, &auth, &session_id, key.clone(), None, command).await?;
            Ok(accepted_response(StatusCode::ACCEPTED, &key, &session_id))
        }
        .await,
    )
}

pub async fn cancel_tool_call(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<ToolCallPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Write)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            validate_id(&path.call_id, "call_id")?;
            let key = idempotency_key(&headers)?;
            ensure_empty_body(body)?;
            let session_id = SessionId::new(path.session_id);
            let command = ClientCommand::CancelToolCall {
                session_id: session_id.clone(),
                call_id: ToolCallId::new(path.call_id),
            };
            deliver_command(&state, &auth, &session_id, key.clone(), None, command).await?;
            Ok(accepted_response(StatusCode::ACCEPTED, &key, &session_id))
        }
        .await,
    )
}

pub async fn cancel_background_task(
    State(state): State<std::sync::Arc<crate::state::ServerState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(context): Extension<RequestContext>,
    headers: HeaderMap,
    path: Result<Path<BackgroundTaskPath>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    respond(
        &context,
        async {
            auth.require(Scope::Write)?;
            let path = parse_path(path)?;
            validate_id(&path.session_id, "session_id")?;
            validate_id(&path.task_id, "task_id")?;
            let key = idempotency_key(&headers)?;
            ensure_empty_body(body)?;
            let session_id = SessionId::new(path.session_id);
            let command = ClientCommand::CancelBackgroundTask {
                session_id: session_id.clone(),
                task_id: path.task_id,
            };
            deliver_command(&state, &auth, &session_id, key.clone(), None, command).await?;
            Ok(accepted_response(StatusCode::ACCEPTED, &key, &session_id))
        }
        .await,
    )
}
